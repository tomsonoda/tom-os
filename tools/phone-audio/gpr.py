# SPDX-License-Identifier: GPL-2.0-only
"""GPR packets for the Qualcomm ADSP (AudioReach / SPF firmware), built and
parsed byte for byte as the Linux AudioReach driver does (Linux master:
sound/soc/qcom/qdsp6/{audioreach,q6apm,q6prm,q6apm-dai,q6apm-lpass-dais}.c,
include/linux/soc/qcom/apr.h). Only the packet layer: no transport.

One job: play 16-bit stereo 48 kHz PCM from a shared-memory buffer out of
the Primary MI2S port (I2S sink). The device (I2S) side defaults to 32-bit,
because the phone's Android config (resourcemanager_volcano_qrd.xml) runs the
speaker back end "MI2S-LPAIF-RX-PRIMARY" at 48000 Hz, 2 ch, 32 bit (NXP TFA9873
amps on I2S). PCM_CNV converts 16 -> 32 bit. The bit clock is
48000 * 32 * 2 = 3.072 MHz (it would be 1.536 MHz at 16 bit).

Ports and domains
-----------------
Header src_domain = 3 (APPS), dest_domain = 2 (ADSP).
  APM commands  : dest_port 1 (APM instance id), src_port 1 (GPR_APM_MODULE_IID;
                  audioreach_alloc_apm_cmd_pkt, audioreach.c:302). Replies come
                  back with dest_port 1.
  PRM commands  : dest_port 2 (PRM instance id), src_port 2 (gdev->svc.id of the
                  q6prm device = 2; q6prm.c:84). Replies to port 2.
  graph port    : Linux allocates one dynamic port per open graph, from
                  0x10000000 up (gpr_alloc_port, apr.c:24/110). It is the
                  src_port of data commands and of the WR_SHARED_MEM_EP media
                  format; the DSP replies (buffer done, EOS rendered, basic
                  results for these) to that port. Use GRAPH_PORT below.
  data commands : dest_port = WR_SHARED_MEM_EP module *instance* id (0x6001 here).

Command order (q6apm probe + q6prm + DPCM FE q6apm-dai + BE q6apm-lpass-dais)
---------------------------------------------------------------------------
 1. get_spf_state()            -> APM. Wait for APM_CMD_RSP_GET_SPF_STATE
                                  (0x02001007); payload word 0 is the state,
                                  1 = ready. Repeat until 1 (q6apm.c:145).
 2. prm_lpass_core_vote()      -> PRM. Wait PRM_CMD_RSP_REQUEST_HW_RSC
                                  (0x02001002), status (word 1) == 0.
                                  (LPASS_HW_MACRO_VOTE -> Q6PRM_HW_CORE_ID_LPASS)
 3. prm_request_clock(PRI_MI2S_IBIT, 3072000)  -> PRM. Same response.
                                  (machine driver set_sysclk -> q6i2s_set_sysclk
                                  -> clk -> q6prm_set_lpass_clock)
 4. map_memory(phys, size)     -> APM, token = graph id. Wait
                                  APM_CMD_RSP_SHARED_MEM_MAP_REGIONS
                                  (0x02001001): payload word 0 = mem_map_handle.
                                  (q6apm_dai_pcm_new -> q6apm_map_memory_fixed_region)
 5. graph_open_stream()        -> APM. Wait GPR_BASIC_RSP_RESULT for 0x01001000.
                                  (FE pcm open: stream SG first, "source graph
                                  first" q6apm-lpass-dais.c:242)
 6. graph_open_device()        -> APM. Same. Carries the FE->BE connection
                                  PCM_CNV(op 1) -> I2S_SINK(ip 2), as
                                  audioreach_connect_sub_graphs (topology.c)
                                  puts it in the BE graph.
 7. set_cfg_i2s_sink()         -> APM. Wait basic result for 0x01001006.
 8. graph_prepare([SG_DEVICE]) -> APM. Basic result for 0x01001001.
                                  (BE prepare runs before FE prepare in DPCM)
 9. set_cfg_pcm_dec(), set_cfg_pcm_cnv() -> APM, basic result each.
10. set_cfg_wr_shmem()         -> dest_port 0x6001, src_port GRAPH_PORT.
                                  Basic result for 0x01001006 to GRAPH_PORT.
11. graph_prepare([SG_STREAM]), graph_start([SG_STREAM]) -> APM, basic results.
                                  (q6apm_dai_prepare starts the FE graph)
12. graph_start([SG_DEVICE])   -> APM. (BE trigger START)
13. write_buffer(...) for each period (Linux queues periods as the app fills
    them; q6apm_dai_ack). Each comes back as
    DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE_V2 (0x05001004) to GRAPH_PORT;
    its token is the one you sent (period index | len << 16). Refill and resend.
Stop: graph_stop([SG_STREAM]), graph_stop([SG_DEVICE]), graph_close for each
(device first or stream first both happen in Linux; close the graph that holds
the connection, the device one, before the stream one to be safe),
unmap_memory(handle), prm_release_clock(), prm_lpass_core_unvote().

Alternatively graph_open_combined() opens both sub-graphs in one packet; then
prepare/start/stop/close take [SG_STREAM, SG_DEVICE] together.

Every function below returns (opcode, payload) where payload is everything
after the 24-byte GPR header; gpr_packet() wraps it. packet(cmd, ports, token)
does both, with ports = PORTS_APM, PORTS_PRM or ports_shmem().

Shared memory address: Linux hands the DSP `phys | (sid << 32)` when the
q6apm-dais node has an `iommus` entry (sid = arg & 0xF; q6apm-dai.c:670); the
same tagged address goes in write_buffer. Without an SMMU, plain phys.
On the modem-DSP path Linux also hyp-assigns the buffer to HLOS+MSS+LPASS
(q6apm_dai_scm_assign); for the ADSP path it does not.
"""
import struct

# --- GPR (include/dt-bindings/soc/qcom,gpr.h, include/linux/soc/qcom/apr.h) --
GPR_DOMAIN_ID_MODEM, GPR_DOMAIN_ID_ADSP, GPR_DOMAIN_ID_APPS = 1, 2, 3
GPR_APM_MODULE_IID, GPR_PRM_MODULE_IID = 1, 2
GPR_PKT_VER = 0
GPR_HDR_SIZE = 24                  # sizeof(struct gpr_hdr), apr.h:78
# (sizeof(struct gpr_pkt) + 3) >> 2: gpr_pkt is gpr_hdr + u32 payload[] (flexible,
# size 0), so (24 + 3) >> 2 = 6 words.
GPR_PKT_HEADER_WORD_SIZE = 6
GPR_BASIC_RSP_RESULT = 0x02001005
GPR_BASIC_EVT_ACCEPTED = 0x02001006
GPR_DYNAMIC_PORT_START = 0x10000000  # apr.c:24
GRAPH_PORT = GPR_DYNAMIC_PORT_START  # our stand-in for the Linux per-graph port

# --- APM opcodes (audioreach.h) ---------------------------------------------
APM_CMD_GET_SPF_STATE = 0x01001021
APM_CMD_RSP_GET_SPF_STATE = 0x02001007
APM_CMD_GRAPH_OPEN = 0x01001000
APM_CMD_GRAPH_PREPARE = 0x01001001
APM_CMD_GRAPH_START = 0x01001002
APM_CMD_GRAPH_STOP = 0x01001003
APM_CMD_GRAPH_CLOSE = 0x01001004
APM_CMD_GRAPH_FLUSH = 0x01001005
APM_CMD_SET_CFG = 0x01001006
APM_CMD_GET_CFG = 0x01001007
APM_CMD_SHARED_MEM_MAP_REGIONS = 0x0100100C
APM_CMD_SHARED_MEM_UNMAP_REGIONS = 0x0100100D
APM_CMD_REGISTER_MODULE_EVENTS = 0x0100100E
APM_EVENT_MODULE_TO_CLIENT = 0x03001000
APM_CMD_RSP_SHARED_MEM_MAP_REGIONS = 0x02001001
APM_CMD_RSP_GET_CFG = 0x02001000
APM_MMAP_TOKEN_MAP_TYPE_POS_BUF = 1 << 16
APM_MEMORY_MAP_SHMEM8_4K_POOL = 3

APM_MODULE_INSTANCE_ID = 1
PRM_MODULE_INSTANCE_ID = 2

# APM param / property ids
APM_PARAM_ID_CONTAINER_CONFIG = 0x08001000
APM_PARAM_ID_SUB_GRAPH_CONFIG = 0x08001001
APM_PARAM_ID_MODULE_LIST = 0x08001002
APM_PARAM_ID_MODULE_PROP = 0x08001003
APM_PARAM_ID_MODULE_CONN = 0x08001004
APM_PARAM_ID_SUB_GRAPH_LIST = 0x08001005
APM_SUB_GRAPH_PROP_ID_PERF_MODE = 0x0800100E
APM_SUB_GRAPH_PROP_ID_DIRECTION = 0x0800100F
APM_SUB_GRAPH_PROP_ID_SCENARIO_ID = 0x08001010
APM_CONTAINER_PROP_ID_CAPABILITY_LIST = 0x08001011
APM_CONTAINER_PROP_ID_CAPABILITY_SIZE = 8
APM_CONTAINER_PROP_ID_GRAPH_POS = 0x08001012
APM_CONTAINER_PROP_ID_STACK_SIZE = 0x08001013
APM_CONTAINER_PROP_ID_PROC_DOMAIN = 0x08001014
APM_MODULE_PROP_ID_PORT_INFO = 0x08001015
APM_MODULE_PROP_ID_PORT_INFO_SZ = 8

# include/uapi/sound/snd_ar_tokens.h
APM_SUB_GRAPH_PERF_MODE_LOW_POWER = 1
APM_SUB_GRAPH_PERF_MODE_LOW_LATENCY = 2
APM_SUB_GRAPH_DIRECTION_TX = 1
APM_SUB_GRAPH_DIRECTION_RX = 2
APM_SUB_GRAPH_SID_AUDIO_PLAYBACK = 1
# The firmware's SPF reads prop 0x08001011 as {version=1, container type}
# (audioreach-engine apm_container_api.h), not as Linux's capability list.
APM_CONTAINER_TYPE_ID_SC = 0x0B001000
APM_CONTAINER_TYPE_ID_GC = 0x0B001001
APM_CONTAINER_CAP_ID_PP = 1
APM_CONTAINER_CAP_ID_CD = 2
APM_CONTAINER_CAP_ID_EP = 3
APM_CONT_GRAPH_POS_STREAM = 1
APM_CONT_GRAPH_POS_PER_STR_PER_DEV = 2
APM_CONT_GRAPH_POS_STR_DEV = 3
APM_CONT_GRAPH_POS_GLOBAL_DEV = 4
APM_PROC_DOMAIN_ID_ADSP = 2
PCM_INTERLEAVED = 1

# Modules
MODULE_ID_WR_SHARED_MEM_EP = 0x07001000
MODULE_ID_PCM_CNV = 0x07001003
MODULE_ID_PCM_DEC = 0x07001005
MODULE_ID_I2S_SINK = 0x0700100A
MODULE_ID_MFC = 0x07001015

# Module params
PARAM_ID_PCM_OUTPUT_FORMAT_CFG = 0x08001008
PARAM_ID_MEDIA_FORMAT = 0x0800100C
PARAM_ID_HW_EP_MF_CFG = 0x08001017
PARAM_ID_HW_EP_FRAME_SIZE_FACTOR = 0x08001018
PARAM_ID_I2S_INTF_CFG = 0x08001019
DATA_FORMAT_FIXED_POINT = 1
MEDIA_FMT_ID_PCM = 0x09001000
PCM_LSB_ALIGNED = 1
PCM_LITTLE_ENDIAN = 1
PCM_CHANNEL_FL, PCM_CHANNEL_FR = 1, 2
CONFIG_I2S_WS_SRC_EXTERNAL = 0
CONFIG_I2S_WS_SRC_INTERNAL = 1
I2S_INTF_TYPE_PRIMARY = 0
I2S_SD0 = 1
LPAIF_TYPE_LPAIF = 0   # snd_ar_tokens.h HW_IF_TYPE: LPAIF=0, RXTX=1, WSA=2, VA=3, AXI=4

# Data path
DATA_CMD_WR_SH_MEM_EP_DATA_BUFFER = 0x04001000
DATA_CMD_WR_SH_MEM_EP_DATA_BUFFER_V2 = 0x0400100A
DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE = 0x05001000
DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE_V2 = 0x05001004
DATA_CMD_WR_SH_MEM_EP_MEDIA_FORMAT = 0x04001001
DATA_CMD_WR_SH_MEM_EP_EOS = 0x04001002
DATA_CMD_WR_SH_MEM_EP_EOS_RENDERED = 0x05001001
WR_SH_MEM_EP_EOS_POLICY_LAST = 1
WR_SH_MEM_EP_TIMESTAMP_VALID_FLAG = 1 << 31
WR_SH_MEM_EP_LAST_BUFFER_FLAG = 1 << 30
WR_SH_MEM_EP_TS_CONTINUE_FLAG = 1 << 29
WR_SH_MEM_EP_EOF_FLAG = 1 << 4
NO_TIMESTAMP = 0xFF00          # q6apm.h:51, the flags q6apm_dai_ack sends
APM_WRITE_TOKEN_LEN_SHIFT = 16

# --- PRM (q6prm.c / q6prm.h / qcom,q6dsp-lpass-ports.h) -----------------------
PRM_CMD_REQUEST_HW_RSC = 0x0100100F
PRM_CMD_RSP_REQUEST_HW_RSC = 0x02001002
PRM_CMD_RELEASE_HW_RSC = 0x01001010
PRM_CMD_RSP_RELEASE_HW_RSC = 0x02001003
PARAM_ID_RSC_HW_CORE = 0x08001032
PARAM_ID_RSC_LPASS_CORE = 0x0800102B
PARAM_ID_RSC_AUDIO_HW_CLK = 0x0800102C
PARAM_ID_RSC_CPU_LPR = 0x08001A6E
Q6PRM_LPASS_CLK_ID_PRI_MI2S_IBIT = 0x100
Q6PRM_LPASS_CLK_ID_PRI_MI2S_EBIT = 0x101
Q6PRM_LPASS_CLK_SRC_INTERNAL = 1
Q6PRM_LPASS_CLK_ROOT_DEFAULT = 0
Q6PRM_HW_CORE_ID_LPASS = 1
Q6PRM_HW_CORE_ID_DCODEC = 2
LPASS_CLK_ATTRIBUTE_COUPLE_NO = 1

# --- Our topology (Linux reads these from the topology file) -----------------
# Ids are in the ranges audioreach.h reserves for topologies:
# sub-graphs 0x4000.., containers 0x5000.., modules 0x6000..
GRAPH_ID_STREAM = 1      # Linux: FE cpu dai id (MultiMedia1)
GRAPH_ID_DEVICE = 16     # Linux: BE dai id PRIMARY_MI2S_RX = 16
SG_STREAM, SG_DEVICE = 0x4001, 0x4002
CONT_STREAM, CONT_DEVICE = 0x5001, 0x5002
IID_WR_SHMEM, IID_PCM_DEC, IID_PCM_CNV, IID_I2S_SINK = 0x6001, 0x6002, 0x6003, 0x6004
STACK_SIZE = 8192        # chosen; audioreach.h has I2S_STACK_SIZE 2048, 8 KiB is roomier

STREAM_RATE, STREAM_CH, STREAM_BITS = 48000, 2, 16
DEVICE_RATE, DEVICE_CH, DEVICE_BITS = 48000, 2, 32


def align(n, a):
    return (n + a - 1) // a * a


def pad_to(b, n):
    assert len(b) <= n, (len(b), n)
    return b + bytes(n - len(b))


# =============================================================================
# GPR header
# =============================================================================

# struct gpr_hdr (include/linux/soc/qcom/apr.h:78), __packed, 24 bytes:
#   u32 version:4, hdr_size:4, pkt_size:24;
#   u32 dest_domain:8, src_domain:8, reserved:16;
#   u32 src_port, dest_port, token, opcode;
# GCC on little endian fills bitfields from bit 0 up.
def gpr_packet(opcode, payload, src_port, dest_port, token=0,
               src_domain=GPR_DOMAIN_ID_APPS, dest_domain=GPR_DOMAIN_ID_ADSP):
    """Header + payload, as __audioreach_alloc_pkt (audioreach.c:244) builds it."""
    pkt_size = GPR_HDR_SIZE + len(payload)
    w0 = (GPR_PKT_VER & 0xF) | (GPR_PKT_HEADER_WORD_SIZE & 0xF) << 4 | (pkt_size & 0xFFFFFF) << 8
    w1 = (dest_domain & 0xFF) | (src_domain & 0xFF) << 8
    return struct.pack("<IIIIII", w0, w1, src_port, dest_port, token, opcode) + bytes(payload)


# struct apm_cmd_header (audioreach.h:413), 16 bytes:
#   u32 payload_address_lsw, payload_address_msw, mem_map_handle, payload_size
# All zero except payload_size: in-band payload (audioreach.c:270).
APM_CMD_HDR_SIZE = 16


def apm_cmd_header(payload_size):
    return struct.pack("<IIII", 0, 0, 0, payload_size)


def with_cmd_hdr(body, payload_size=None):
    """Packets made by audioreach_alloc_(apm_)cmd_pkt: cmd header + body."""
    return apm_cmd_header(len(body) if payload_size is None else payload_size) + body


# struct apm_module_param_data (audioreach.h:422), 16 bytes:
#   u32 module_instance_id, param_id, param_size, error_code
APM_MODULE_PARAM_DATA_SIZE = 16


def param_data(iid, param_id, param_size):
    return struct.pack("<IIII", iid, param_id, param_size, 0)


# Where each command goes: (src_port, dest_port).
PORTS_APM = (GPR_APM_MODULE_IID, APM_MODULE_INSTANCE_ID)
PORTS_PRM = (GPR_PRM_MODULE_IID, GPR_PRM_MODULE_IID)


def ports_shmem(graph_port=GRAPH_PORT, iid=IID_WR_SHMEM):
    return (graph_port, iid)


def packet(cmd, ports, token=0):
    """cmd = (opcode, payload) from the builders; ports = (src, dest)."""
    opcode, payload = cmd
    return gpr_packet(opcode, payload, ports[0], ports[1], token)


# =============================================================================
# APM: state, memory
# =============================================================================

def get_spf_state():
    """q6apm_get_apm_state (q6apm.c:145): alloc_apm_cmd_pkt(0, ...) ->
    just a 16-byte cmd header with payload_size 0. Reply: APM_CMD_RSP_GET_SPF_STATE,
    word 0 = state (1 ready)."""
    return APM_CMD_GET_SPF_STATE, with_cmd_hdr(b"")


# struct apm_cmd_shared_mem_map_regions (audioreach.h:121), 8 bytes:
#   u16 mem_pool_id, u16 num_regions, u32 property_flag
# struct apm_shared_map_region_payload (audioreach.h:127), 12 bytes:
#   u32 shm_addr_lsw, shm_addr_msw, mem_size_bytes
def map_memory(phys_addr, size, is_pos_buf=False):
    """__q6apm_map_memory_fixed_region (q6apm.c:210).

    Send to APM with token = graph_id | (APM_MMAP_TOKEN_MAP_TYPE_POS_BUF if
    pos buffer); see map_memory_token(). The DSP answers
    APM_CMD_RSP_SHARED_MEM_MAP_REGIONS with the same token and payload
    struct apm_cmd_rsp_shared_mem_map_regions { u32 mem_map_handle }; Linux
    files that handle under graph_id (token & 0xFFFF). The handle goes into
    every write_buffer and into unmap_memory. Size is rounded up to 4 KiB
    ("DSP expects size should be aligned to 4K"). Linux maps the whole PCM
    buffer once (BUFFER_BYTES_MAX = 8 * 64 KiB), at pcm_new.

    Byte quirk kept from Linux: the packet is allocated with an apm_cmd_header
    (payload_size 20 -> 24 + 16 + 20 = 60 bytes) but the map command is written
    at GPR_HDR_SIZE, over the cmd header; so the body is cmd(8) + region(12)
    followed by 16 zero bytes. (The cmd_header.payload_size word at offset 12
    of the body is overwritten by shm_addr_msw.)"""
    cmd = struct.pack("<HHI", APM_MEMORY_MAP_SHMEM8_4K_POOL, 1, 0x2 if is_pos_buf else 0x0)
    region = struct.pack("<III", phys_addr & 0xFFFFFFFF, phys_addr >> 32, align(size, 4096))
    body = cmd + region                       # 20 = payload_size
    return APM_CMD_SHARED_MEM_MAP_REGIONS, body + bytes(APM_CMD_HDR_SIZE)


def map_memory_token(graph_id, is_pos_buf=False):
    return graph_id | (APM_MMAP_TOKEN_MAP_TYPE_POS_BUF if is_pos_buf else 0)


# struct apm_cmd_shared_mem_unmap_regions (audioreach.h:133): u32 mem_map_handle
def unmap_memory(mem_map_handle):
    """__q6apm_unmap_memory_fixed_region (q6apm.c:325). Same quirk as map:
    allocated with a cmd header (payload_size 4) and the handle written at
    GPR_HDR_SIZE; the remaining cmd-header words stay, so the body is
    handle, 0, 0, payload_size(4). Reply: GPR_BASIC_RSP_RESULT for 0x0100100D."""
    body = bytearray(with_cmd_hdr(bytes(4)))   # 16 bytes: 0,0,0,4 ... + 4 zero
    struct.pack_into("<I", body, 0, mem_map_handle)
    return APM_CMD_SHARED_MEM_UNMAP_REGIONS, bytes(body)


# =============================================================================
# APM: graph open
# =============================================================================

class Module:
    def __init__(self, module_id, iid, max_ip, max_op, links=()):
        self.module_id, self.iid = module_id, iid
        self.max_ip, self.max_op = max_ip, max_op
        self.links = list(links)   # [(src_op_port, dst_iid, dst_ip_port)]


class Container:
    def __init__(self, cid, capability, graph_pos, modules,
                 stack_size=STACK_SIZE, proc_domain=APM_PROC_DOMAIN_ID_ADSP):
        self.cid, self.capability, self.graph_pos = cid, capability, graph_pos
        self.stack_size, self.proc_domain = stack_size, proc_domain
        self.modules = modules


class SubGraph:
    def __init__(self, sgid, containers, perf_mode=APM_SUB_GRAPH_PERF_MODE_LOW_POWER,
                 direction=APM_SUB_GRAPH_DIRECTION_RX,
                 scenario=APM_SUB_GRAPH_SID_AUDIO_PLAYBACK):
        self.sgid, self.containers = sgid, containers
        self.perf_mode, self.direction, self.scenario = perf_mode, direction, scenario


def stream_subgraph():
    """WR_SHARED_MEM_EP -> PCM_DEC -> PCM_CNV. Port ids: outputs are odd
    (first = 1), inputs even (first = 2), as audioreach_connect_sub_graphs
    (topology.c) uses (op 1 -> ip 2)."""
    mods = [
        Module(MODULE_ID_WR_SHARED_MEM_EP, IID_WR_SHMEM, 0, 1, [(1, IID_PCM_DEC, 2)]),
        Module(MODULE_ID_PCM_DEC, IID_PCM_DEC, 1, 1, [(1, IID_PCM_CNV, 2)]),
        Module(MODULE_ID_PCM_CNV, IID_PCM_CNV, 1, 1),   # its output goes to the device SG
    ]
    return SubGraph(SG_STREAM, [Container(CONT_STREAM, APM_CONTAINER_TYPE_ID_GC,
                                          APM_CONT_GRAPH_POS_STREAM, mods)])


def device_subgraph():
    mods = [Module(MODULE_ID_I2S_SINK, IID_I2S_SINK, 1, 0)]
    return SubGraph(SG_DEVICE, [Container(CONT_DEVICE, APM_CONTAINER_TYPE_ID_GC,
                                          APM_CONT_GRAPH_POS_GLOBAL_DEV, mods)])


FE_BE_LINK = (IID_PCM_CNV, 1, IID_I2S_SINK, 2)   # src iid, src op port, dst iid, dst ip port


# struct apm_sub_graph_data (audioreach.c:16), __packed, 44 bytes:
#   apm_sub_graph_cfg {u32 sub_graph_id, num_sub_graph_prop}        8
#   apm_prop_data {u32 prop_id, prop_size} + u32 perf_mode         12
#   apm_prop_data + u32 direction                                  12
#   apm_prop_data + u32 scenario_id                                12
def _sg_data(sg):
    return struct.pack("<II" "III" "III" "III", sg.sgid, 3,
                       APM_SUB_GRAPH_PROP_ID_PERF_MODE, 4, sg.perf_mode,
                       APM_SUB_GRAPH_PROP_ID_DIRECTION, 4, sg.direction,
                       APM_SUB_GRAPH_PROP_ID_SCENARIO_ID, 4, sg.scenario)


# struct apm_container_obj (audioreach.c:38), __packed, 60 bytes:
#   apm_container_cfg {u32 container_id, num_prop}                  8
#   apm_prop_data + u32 num_capability_id + u32 capability_id      16
#   apm_prop_data + u32 graph_pos                                  12
#   apm_prop_data + u32 stack_size                                 12
#   apm_prop_data + u32 proc_domain                                12
def _container_obj(c):
    return struct.pack("<II" "IIII" "III" "III" "III", c.cid, 4,
                       APM_CONTAINER_PROP_ID_CAPABILITY_LIST,
                       APM_CONTAINER_PROP_ID_CAPABILITY_SIZE, 1, c.capability,
                       APM_CONTAINER_PROP_ID_GRAPH_POS, 4, c.graph_pos,
                       APM_CONTAINER_PROP_ID_STACK_SIZE, 4, c.stack_size,
                       APM_CONTAINER_PROP_ID_PROC_DOMAIN, 4, c.proc_domain)


# struct apm_mod_list_obj (audioreach.c:67), __packed:
#   u32 sub_graph_id, container_id, num_modules;            12
#   struct apm_module_obj {u32 module_id, instance_id}[n]    8n
def _mod_list_obj(sgid, c):
    b = struct.pack("<III", sgid, c.cid, len(c.modules))
    for m in c.modules:
        b += struct.pack("<II", m.module_id, m.iid)
    return b


# struct apm_mod_prop_obj (audioreach.c:86), __packed, 24 bytes:
#   u32 instance_id, num_props(1); apm_prop_data{PORT_INFO, 8}; u32 max_ip, max_op
def _mod_prop_obj(m):
    return struct.pack("<IIIIII", m.iid, 1, APM_MODULE_PROP_ID_PORT_INFO,
                       APM_MODULE_PROP_ID_PORT_INFO_SZ, m.max_ip, m.max_op)


def graph_open(subgraphs, fe_be_link=None):
    """APM_CMD_GRAPH_OPEN as audioreach_alloc_graph_pkt (audioreach.c:482) lays
    it out: cmd header, then five param blocks, each starting with
    apm_module_param_data (iid = APM 1) and padded to 8 bytes:

      SUB_GRAPH_CONFIG  struct apm_sub_graph_params  {pd; u32 n; sg_data[n]}
      CONTAINER_CONFIG  struct apm_container_params  {pd; u32 n; cont_obj[n]}
      MODULE_LIST       struct apm_module_list_params {pd; u32 n; mod_list_obj...}
      MODULE_PROP       struct apm_prop_list_params  {pd; u32 n; mod_prop_obj[n]}
      MODULE_CONN       struct apm_mod_conn_list_params {pd; u32 n; conn_obj[n]}

    param_size = block size - 16. The FE-BE link (graph info src/dst) comes
    first in the connection list, then each module's links, in order.

    Byte quirk kept: Linux sizes MODULE_LIST as the sum over containers of
    (sizeof(struct apm_module_list_params) = 20) + (12 + 8 * nmod), aligned to
    8, which is more than the 16 + 4 + sum(12 + 8n) it fills; the rest is zero
    and param_size counts it."""
    containers = [(sg, c) for sg in subgraphs for c in sg.containers]
    modules = [m for _, c in containers for m in c.modules]
    conns = []
    if fe_be_link:
        conns.append(fe_be_link)
    for m in modules:
        for (op, dst, ip) in m.links[:m.max_op]:
            conns.append((m.iid, op, dst, ip))

    sg_sz = align(20 + 44 * len(subgraphs), 8)
    cont_sz = align(20 + 60 * len(containers), 8)
    ml_sz = align(sum(20 + 12 + 8 * len(c.modules) for _, c in containers), 8)
    mp_sz = align(20 + 24 * len(modules), 8)
    mc_sz = align(20 + 16 * len(conns), 8)

    def block(param_id, size, count, body):
        return pad_to(param_data(APM_MODULE_INSTANCE_ID, param_id, size - 16)
                      + struct.pack("<I", count) + body, size)

    body = block(APM_PARAM_ID_SUB_GRAPH_CONFIG, sg_sz, len(subgraphs),
                 b"".join(_sg_data(sg) for sg in subgraphs))
    body += block(APM_PARAM_ID_CONTAINER_CONFIG, cont_sz, len(containers),
                  b"".join(_container_obj(c) for _, c in containers))
    body += block(APM_PARAM_ID_MODULE_LIST, ml_sz, len(containers),
                  b"".join(_mod_list_obj(sg.sgid, c) for sg, c in containers))
    body += block(APM_PARAM_ID_MODULE_PROP, mp_sz, len(modules),
                  b"".join(_mod_prop_obj(m) for m in modules))
    # struct apm_module_conn_obj (audioreach.h:167), 16 bytes:
    #   u32 src_mod_inst_id, src_mod_op_port_id, dst_mod_inst_id, dst_mod_ip_port_id
    body += block(APM_PARAM_ID_MODULE_CONN, mc_sz, len(conns),
                  b"".join(struct.pack("<IIII", *c) for c in conns))
    return APM_CMD_GRAPH_OPEN, with_cmd_hdr(body)


def graph_open_stream():
    return graph_open([stream_subgraph()])


def graph_open_device():
    return graph_open([device_subgraph()], FE_BE_LINK)


def graph_open_combined():
    return graph_open([stream_subgraph(), device_subgraph()], FE_BE_LINK)


# =============================================================================
# APM: graph management
# =============================================================================

# struct apm_graph_mgmt_cmd (q6apm.c:22), __packed:
#   apm_module_param_data; u32 num_sub_graphs; u32 sub_graph_id_list[n]
# size = ALIGN(20 + 4n, 8)
def _graph_mgmt(opcode, sub_graph_ids):
    """audioreach_graph_mgmt_cmd (q6apm.c:97). Reply: basic result for opcode."""
    n = len(sub_graph_ids)
    size = align(20 + 4 * n, 8)
    body = param_data(APM_MODULE_INSTANCE_ID, APM_PARAM_ID_SUB_GRAPH_LIST, size - 16)
    body += struct.pack("<I", n) + b"".join(struct.pack("<I", s) for s in sub_graph_ids)
    return opcode, with_cmd_hdr(pad_to(body, size))


def graph_prepare(sub_graph_ids):
    return _graph_mgmt(APM_CMD_GRAPH_PREPARE, sub_graph_ids)


def graph_start(sub_graph_ids):
    return _graph_mgmt(APM_CMD_GRAPH_START, sub_graph_ids)


def graph_stop(sub_graph_ids):
    return _graph_mgmt(APM_CMD_GRAPH_STOP, sub_graph_ids)


def graph_flush(sub_graph_ids):
    return _graph_mgmt(APM_CMD_GRAPH_FLUSH, sub_graph_ids)


def graph_close(sub_graph_ids):
    return _graph_mgmt(APM_CMD_GRAPH_CLOSE, sub_graph_ids)


# =============================================================================
# APM_CMD_SET_CFG: media formats
# =============================================================================

def _ch_map(num_channels):
    """audioreach_set_default_channel_mapping (audioreach.c:309)."""
    return {1: [PCM_CHANNEL_FL], 2: [PCM_CHANNEL_FL, PCM_CHANNEL_FR],
            4: [PCM_CHANNEL_FL, PCM_CHANNEL_FR, 4, 5]}[num_channels]


def _bits_per_sample(bit_width):
    return 32 if bit_width == 24 else bit_width   # audioreach.c:1224


# struct apm_pcm_module_media_fmt_cmd (audioreach.c:121), __packed:
#   apm_module_param_data                                   16
#   param_id_pcm_output_format_cfg {u32 data_format, fmt_id, payload_size} 12
#   payload_pcm_output_format_cfg {u16 bit_width, alignment, bits_per_sample,
#     q_factor, endianness, interleaved, reserved, num_channels; u8 map[]} 16+ch
# size = ALIGN(44 + ch, 8)
def set_cfg_pcm(iid, rate, channels, bit_width, interleave=PCM_INTERLEAVED):
    """audioreach_pcm_set_media_format (audioreach.c:1177), for PCM_DEC /
    PCM_CNV. Note it carries no sample rate: PCM_CNV changes width/channels only.
    To APM; reply basic result for 0x01001006."""
    size = align(44 + channels, 8)
    inner = align(16 + channels, 4)   # APM_PCM_OUT_FMT_CFG_PSIZE
    body = param_data(iid, PARAM_ID_PCM_OUTPUT_FORMAT_CFG, size - 16)
    body += struct.pack("<III", DATA_FORMAT_FIXED_POINT, MEDIA_FMT_ID_PCM, inner)
    body += struct.pack("<8H", bit_width, PCM_LSB_ALIGNED, _bits_per_sample(bit_width),
                        bit_width - 1, PCM_LITTLE_ENDIAN, interleave, 0, channels)
    body += bytes(_ch_map(channels))
    return APM_CMD_SET_CFG, with_cmd_hdr(pad_to(body, size))


def set_cfg_pcm_dec(rate=STREAM_RATE, channels=STREAM_CH, bit_width=STREAM_BITS):
    """Linux sets the FE graph's PCM_DEC from the FE (stream) config."""
    return set_cfg_pcm(IID_PCM_DEC, rate, channels, bit_width)


def set_cfg_pcm_cnv(rate=DEVICE_RATE, channels=DEVICE_CH, bit_width=DEVICE_BITS):
    """PCM_CNV output = what the device side wants (32 bit by default), so the
    16-bit stream is widened here. (In Linux the FE PCM_CNV gets the FE config;
    a topology that wants 32 bit at the port puts a converter/MFC in the BE graph.
    Pass bit_width=16 to mirror the plain FE behaviour.)"""
    return set_cfg_pcm(IID_PCM_CNV, rate, channels, bit_width)


# struct apm_sh_module_media_fmt_cmd (audioreach.c:132):
#   media_format {u32 data_format, fmt_id, payload_size}                12
#   payload_media_fmt_pcm {u32 sample_rate; u16 bit_width, alignment,
#     bits_per_sample, q_factor, endianness, num_channels; u8 map[]}    16+ch
# APM_SHMEM_FMT_CFG_PSIZE(ch) = ALIGN(28 + ch, 8); payload = that + 16 (param data)
def set_cfg_wr_shmem(rate=STREAM_RATE, channels=STREAM_CH, bit_width=STREAM_BITS,
                     iid=IID_WR_SHMEM):
    """audioreach_shmem_set_media_format (audioreach.c:1271). Built with
    audioreach_alloc_cmd_pkt(.., src = graph port, dest = module iid), so send
    with ports_shmem(); reply (basic result 0x01001006) to the graph port.
    Quirk kept: media_format.payload_size = payload_size - 12 (Linux)."""
    size = align(28 + channels, 8) + APM_MODULE_PARAM_DATA_SIZE
    body = param_data(iid, PARAM_ID_MEDIA_FORMAT, size - 16)
    body += struct.pack("<III", DATA_FORMAT_FIXED_POINT, MEDIA_FMT_ID_PCM, size - 12)
    body += struct.pack("<I6H", rate, bit_width, PCM_LSB_ALIGNED, _bits_per_sample(bit_width),
                        bit_width - 1, PCM_LITTLE_ENDIAN, channels)
    body += bytes(_ch_map(channels))
    return APM_CMD_SET_CFG, with_cmd_hdr(pad_to(body, size))


# struct apm_i2s_module_intf_cfg (audioreach.c:148): param data +
#   struct param_id_i2s_intf_cfg (audioreach.h:528) {u32 lpaif_type, intf_idx;
#   u16 sd_line_idx, ws_src}                  16 + 12 = 28 -> ALIGN 8 = 32
# struct apm_module_hw_ep_mf_cfg (audioreach.c:162): param data +
#   struct param_id_hw_ep_mf (audioreach.h:627) {u32 sample_rate; u16 bit_width,
#   num_channels; u32 data_format}            16 + 12 = 28 -> 32
# struct apm_module_frame_size_factor_cfg (audioreach.c:171): param data +
#   u32 frame_size_factor                     16 + 4 = 20 -> 24
def set_cfg_i2s_sink(rate=DEVICE_RATE, channels=DEVICE_CH, bit_width=DEVICE_BITS,
                     lpaif_type=LPAIF_TYPE_LPAIF, intf_idx=I2S_INTF_TYPE_PRIMARY,
                     sd_line_idx=I2S_SD0, ws_src=CONFIG_I2S_WS_SRC_INTERNAL,
                     data_format=DATA_FORMAT_FIXED_POINT, iid=IID_I2S_SINK):
    """audioreach_i2s_set_media_format (audioreach.c:1005): three params in one
    SET_CFG: I2S_INTF_CFG, HW_EP_MF_CFG, HW_EP_FRAME_SIZE_FACTOR (=1).
    ws_src INTERNAL = the SoC is clock master (DAI fmt BP_FP), which matches
    requesting the internal bit clock PRI_MI2S_IBIT. To APM."""
    b = pad_to(param_data(iid, PARAM_ID_I2S_INTF_CFG, 32 - 16)
               + struct.pack("<IIHH", lpaif_type, intf_idx, sd_line_idx, ws_src), 32)
    b += pad_to(param_data(iid, PARAM_ID_HW_EP_MF_CFG, 32 - 16)
                + struct.pack("<IHHI", rate, bit_width, channels, data_format), 32)
    b += pad_to(param_data(iid, PARAM_ID_HW_EP_FRAME_SIZE_FACTOR, 24 - 16)
                + struct.pack("<I", 1), 24)
    return APM_CMD_SET_CFG, with_cmd_hdr(b)


# =============================================================================
# Data path (WR_SHARED_MEM_EP)
# =============================================================================

# struct apm_data_cmd_wr_sh_mem_ep_data_buffer_v2 (audioreach.h:246), 44 bytes:
#   u32 buf_addr_lsw, buf_addr_msw, mem_map_handle, buf_size,
#       timestamp_lsw, timestamp_msw, flags,
#       md_addr_lsw, md_addr_msw, md_map_handle, md_buf_size
def write_buffer(mem_map_handle, phys_addr, size, timestamp=0, flags=NO_TIMESTAMP,
                 last=False, timestamp_valid=False):
    """q6apm_write_async (q6apm.c:477). No cmd header. Send with
    ports_shmem() and token = period_index | (size << 16) (write_token()).
    phys_addr must lie inside the mapped region (same SID tag as map_memory).
    flags: Linux PCM sends NO_TIMESTAMP (0xFF00); compress sends 0 or
    LAST_BUFFER (bit 30). last=True / timestamp_valid=True OR in bits 30 / 31.
    Reply: DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE_V2 with this token."""
    if last:
        flags |= WR_SH_MEM_EP_LAST_BUFFER_FLAG
    if timestamp_valid:
        flags |= WR_SH_MEM_EP_TIMESTAMP_VALID_FLAG
    body = struct.pack("<11I", phys_addr & 0xFFFFFFFF, phys_addr >> 32, mem_map_handle, size,
                       timestamp & 0xFFFFFFFF, (timestamp >> 32) & 0xFFFFFFFF, flags,
                       0, 0, 0, 0)
    return DATA_CMD_WR_SH_MEM_EP_DATA_BUFFER_V2, body


def write_token(period_index, size):
    return (period_index & 0xFFFF) | (size << APM_WRITE_TOKEN_LEN_SHIFT)


# struct data_cmd_wr_sh_mem_ep_eos (audioreach.h:334): u32 policy
def write_eos():
    """audioreach_shared_memory_send_eos (audioreach.c:1609). Allocated with a
    cmd header (payload_size 4), policy after it. ports_shmem(). Reply
    DATA_CMD_WR_SH_MEM_EP_EOS_RENDERED when the last sample has played."""
    return DATA_CMD_WR_SH_MEM_EP_EOS, with_cmd_hdr(struct.pack("<I", WR_SH_MEM_EP_EOS_POLICY_LAST))


# =============================================================================
# PRM
# =============================================================================

# struct prm_cmd_request_rsc (q6prm.c:46), __packed:
#   apm_module_param_data 16; u32 num_clk_id 4;
#   struct audio_hw_clk_cfg (audioreach.h:785) {u32 clock_id, clock_freq,
#   clock_attri, clock_root} 16                                 = 36
def prm_request_clock(clock_id=Q6PRM_LPASS_CLK_ID_PRI_MI2S_IBIT,
                      freq=DEVICE_RATE * DEVICE_BITS * DEVICE_CH,
                      attri=LPASS_CLK_ATTRIBUTE_COUPLE_NO,
                      root=Q6PRM_LPASS_CLK_ROOT_DEFAULT):
    """q6prm_request_lpass_clock (q6prm.c:119). To PRM (ports 2 -> 2).
    Reply PRM_CMD_RSP_REQUEST_HW_RSC; word 1 = status."""
    body = param_data(GPR_PRM_MODULE_IID, PARAM_ID_RSC_AUDIO_HW_CLK, 36 - 16)
    body += struct.pack("<IIIII", 1, clock_id, freq, attri, root)
    return PRM_CMD_REQUEST_HW_RSC, with_cmd_hdr(body)


# struct prm_cmd_release_rsc (q6prm.c:52): pd 16; u32 num_clk_id;
#   struct audio_hw_clk_rel_cfg {u32 clock_id}                  = 24
def prm_release_clock(clock_id=Q6PRM_LPASS_CLK_ID_PRI_MI2S_IBIT):
    """q6prm_release_lpass_clock (q6prm.c:151). Reply PRM_CMD_RSP_RELEASE_HW_RSC."""
    body = param_data(GPR_PRM_MODULE_IID, PARAM_ID_RSC_AUDIO_HW_CLK, 24 - 16)
    body += struct.pack("<II", 1, clock_id)
    return PRM_CMD_RELEASE_HW_RSC, with_cmd_hdr(body)


# struct prm_cmd_request_hw_core (q6prm.c:38): pd 16; union {u32 hw_clk_id;
#   u32 lpr_state}                                              = 20
def prm_lpass_core_vote(hw_block_id=Q6PRM_HW_CORE_ID_LPASS, enable=True):
    """q6prm_set_hw_core_req (q6prm.c:66): PARAM_ID_RSC_HW_CORE with the core id
    (LPASS_HW_MACRO_VOTE -> Q6PRM_HW_CORE_ID_LPASS = 1, DCODEC = 2).
    enable=False sends PRM_CMD_RELEASE_HW_RSC. Reply PRM_CMD_RSP_(REQUEST|RELEASE)_HW_RSC."""
    body = param_data(GPR_PRM_MODULE_IID, PARAM_ID_RSC_HW_CORE, 20 - 16)
    body += struct.pack("<I", hw_block_id)
    return (PRM_CMD_REQUEST_HW_RSC if enable else PRM_CMD_RELEASE_HW_RSC), with_cmd_hdr(body)


def prm_lpass_core_unvote(hw_block_id=Q6PRM_HW_CORE_ID_LPASS):
    return prm_lpass_core_vote(hw_block_id, enable=False)


# =============================================================================
# Parsing
# =============================================================================

NAMES = {v: k for k, v in list(globals().items())
         if isinstance(v, int) and v > 0xFFFF and (k.startswith(("APM_CMD", "APM_EVENT", "DATA_CMD", "PRM_CMD"))
                                    or k in ("GPR_BASIC_RSP_RESULT", "GPR_BASIC_EVT_ACCEPTED"))}


def parse(data):
    """Parse one GPR packet (as gpr_do_rx_callback, apr.c:262: payload starts at
    hdr_size * 4, the remote may send a longer header)."""
    data = bytes(data)
    if len(data) < GPR_HDR_SIZE:
        raise ValueError("short packet: %d bytes" % len(data))
    w0, w1, src_port, dest_port, token, opcode = struct.unpack_from("<6I", data)
    version, hdr_words, pkt_size = w0 & 0xF, (w0 >> 4) & 0xF, w0 >> 8
    if pkt_size != len(data):
        raise ValueError("pkt_size %d != %d bytes" % (pkt_size, len(data)))
    payload = data[hdr_words * 4:]
    r = dict(version=version, hdr_size=hdr_words, pkt_size=pkt_size,
             dest_domain=w1 & 0xFF, src_domain=(w1 >> 8) & 0xFF,
             src_port=src_port, dest_port=dest_port, token=token,
             opcode=opcode, name=NAMES.get(opcode, hex(opcode)), payload=payload)

    def words(n):
        return struct.unpack_from("<%dI" % n, payload) if len(payload) >= 4 * n else None

    if opcode == GPR_BASIC_RSP_RESULT and words(2):
        # struct gpr_ibasic_rsp_result_t {u32 opcode, status} (apr.h:109)
        op, st = words(2)
        r["result"] = dict(opcode=op, name=NAMES.get(op, hex(op)), status=st)
    elif opcode == GPR_BASIC_EVT_ACCEPTED and words(1):
        r["accepted"] = dict(opcode=words(1)[0])
    elif opcode == APM_CMD_RSP_GET_SPF_STATE and words(1):
        r["state"] = words(1)[0]          # q6apm.c:961, 1 = ready
    elif opcode == APM_CMD_RSP_SHARED_MEM_MAP_REGIONS and words(1):
        # struct apm_cmd_rsp_shared_mem_map_regions {u32 mem_map_handle}
        r["mem_map_handle"] = words(1)[0]
        r["graph_id"] = token & 0xFFFF
        r["is_pos_buf"] = bool(token & APM_MMAP_TOKEN_MAP_TYPE_POS_BUF)
    elif opcode in (PRM_CMD_RSP_REQUEST_HW_RSC, PRM_CMD_RSP_RELEASE_HW_RSC) and words(2):
        # q6prm.c:203 reads it as gpr_ibasic_rsp_result_t; status = word 1
        op, st = words(2)
        r["result"] = dict(opcode=op, status=st)
    elif opcode == DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE_V2 and words(8):
        # struct data_cmd_rsp_wr_sh_mem_ep_data_buffer_done_v2 (audioreach.h:272)
        w = words(8)
        r["done"] = dict(buf_addr=w[0] | w[1] << 32, mem_map_handle=w[2], status=w[3],
                         md_buf_addr=w[4] | w[5] << 32, md_mem_map_handle=w[6], md_status=w[7],
                         period_index=token & 0xFFFF, length=token >> 16)
    elif opcode == DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE and words(4):
        # struct data_cmd_rsp_wr_sh_mem_ep_data_buffer_done (audioreach.h:262)
        w = words(4)
        r["done"] = dict(buf_addr=w[0] | w[1] << 32, mem_map_handle=w[2], status=w[3])
    elif opcode == DATA_CMD_WR_SH_MEM_EP_EOS_RENDERED and words(2):
        # struct data_cmd_wr_sh_mem_ep_eos_rendered {u32 module_instance_id, render_status}
        r["eos"] = dict(module_instance_id=words(2)[0], render_status=words(2)[1])
    elif opcode == APM_EVENT_MODULE_TO_CLIENT and words(2):
        # struct apm_module_event {u32 event_id, event_payload_size}
        r["event"] = dict(event_id=words(2)[0], size=words(2)[1], data=payload[8:])
    return r


# =============================================================================
# Self-test
# =============================================================================

def hexdump(b, indent="    "):
    out = []
    for i in range(0, len(b), 16):
        chunk = b[i:i + 16]
        words = " ".join(chunk[j:j + 4].hex() for j in range(0, len(chunk), 4))
        out.append("%s%04x  %s" % (indent, i, words))
    return "\n".join(out)


def _selftest():
    H, C = GPR_HDR_SIZE, APM_CMD_HDR_SIZE   # 24, 16
    phys, handle = 0x9_8000_0000 | 0x1234_5000, 0xCAFE0001
    # name, packet, expected total size (arithmetic = sizeof() of the C structs)
    cases = [
        # 24 hdr + 16 cmd hdr, no body
        ("get_spf_state", packet(get_spf_state(), PORTS_APM), H + C),
        # q6prm_set_hw_core_req: 24 + 16 + sizeof(prm_cmd_request_hw_core)=16+4
        ("prm_lpass_core_vote", packet(prm_lpass_core_vote(), PORTS_PRM), H + C + 20),
        # 24 + 16 + sizeof(prm_cmd_request_rsc) = 16 + 4 + 16 = 36
        ("prm_request_clock", packet(prm_request_clock(), PORTS_PRM), H + C + 36),
        # 24 + 16 + sizeof(prm_cmd_release_rsc) = 16 + 4 + 4 = 24
        ("prm_release_clock", packet(prm_release_clock(), PORTS_PRM), H + C + 24),
        ("prm_lpass_core_unvote", packet(prm_lpass_core_unvote(), PORTS_PRM), H + C + 20),
        # 24 + 16 + (sizeof map_regions 8 + region 12 = 20)
        ("map_memory", packet(map_memory(phys, 512 * 1024), PORTS_APM,
                              map_memory_token(GRAPH_ID_STREAM)), H + C + 20),
        # 24 + 16 + 4
        ("unmap_memory", packet(unmap_memory(handle), PORTS_APM,
                                map_memory_token(GRAPH_ID_STREAM)), H + C + 4),
        # stream: sg ALIGN(20+44,8)=64; cont ALIGN(20+60,8)=80;
        # mlist ALIGN(20+12+8*3=56,8)=56; mprop ALIGN(20+24*3=92,8)=96;
        # conn 2 links ALIGN(20+32=52,8)=56  -> 352
        ("graph_open_stream", packet(graph_open_stream(), PORTS_APM), H + C + 64 + 80 + 56 + 96 + 56),
        # device: sg 64; cont 80; mlist ALIGN(20+12+8=40,8)=40; mprop ALIGN(20+24=44,8)=48;
        # conn 1 (FE-BE) ALIGN(36,8)=40 -> 272
        ("graph_open_device", packet(graph_open_device(), PORTS_APM), H + C + 64 + 80 + 40 + 48 + 40),
        # both: sg ALIGN(20+88=108,8)=112; cont ALIGN(20+120=140,8)=144;
        # mlist ALIGN(56+40=96,8)=96; mprop ALIGN(20+96=116,8)=120;
        # conn 3 ALIGN(20+48=68,8)=72 -> 544
        ("graph_open_combined", packet(graph_open_combined(), PORTS_APM),
         H + C + 112 + 144 + 96 + 120 + 72),
        # apm_graph_mgmt_cmd: ALIGN(16+4+4*1=24,8)=24
        ("graph_prepare(device)", packet(graph_prepare([SG_DEVICE]), PORTS_APM), H + C + 24),
        ("graph_start(stream)", packet(graph_start([SG_STREAM]), PORTS_APM), H + C + 24),
        # ALIGN(16+4+8=28,8)=32
        ("graph_stop(both)", packet(graph_stop([SG_STREAM, SG_DEVICE]), PORTS_APM), H + C + 32),
        ("graph_close(both)", packet(graph_close([SG_STREAM, SG_DEVICE]), PORTS_APM), H + C + 32),
        # I2S: ALIGN(16+12,8)=32 + ALIGN(16+12,8)=32 + ALIGN(16+4,8)=24 = 88
        ("set_cfg_i2s_sink", packet(set_cfg_i2s_sink(), PORTS_APM), H + C + 88),
        # PCM: APM_PCM_MODULE_FMT_CMD_PSIZE(2) = ALIGN(16+12+16+2=46,8) = 48
        ("set_cfg_pcm_dec", packet(set_cfg_pcm_dec(), PORTS_APM), H + C + 48),
        ("set_cfg_pcm_cnv", packet(set_cfg_pcm_cnv(), PORTS_APM), H + C + 48),
        # shmem: ALIGN(12+16+2=30,8)=32 + 16 param data = 48
        ("set_cfg_wr_shmem", packet(set_cfg_wr_shmem(), ports_shmem()), H + C + 48),
        # 24 + sizeof(apm_data_cmd_wr_sh_mem_ep_data_buffer_v2) = 11*4 = 44
        ("write_buffer", packet(write_buffer(handle, phys, 3840), ports_shmem(),
                                write_token(0, 3840)), H + 44),
        # 24 + 16 + sizeof(data_cmd_wr_sh_mem_ep_eos) 4
        ("write_eos", packet(write_eos(), ports_shmem()), H + C + 4),
    ]
    for name, pkt, want in cases:
        assert len(pkt) == want, (name, len(pkt), want)
        p = parse(pkt)
        assert p["pkt_size"] == want and p["hdr_size"] == 6
        assert p["src_domain"] == 3 and p["dest_domain"] == 2
        print("%-24s %3d bytes  opcode %08x  src %08x dest %08x token %08x"
              % (name, want, p["opcode"], p["src_port"], p["dest_port"], p["token"]))
        print(hexdump(pkt))

    # header word 0 for a 40-byte packet: ver 0 | hdr 6 << 4 | 40 << 8 = 0x2860
    assert struct.unpack_from("<I", packet(get_spf_state(), PORTS_APM))[0] == 0x2860
    # param_size checks inside graph open (combined)
    body = graph_open_combined()[1][C:]
    sizes = []
    off = 0
    while off < len(body):
        iid, pid, psz, _ = struct.unpack_from("<4I", body, off)
        assert iid == APM_MODULE_INSTANCE_ID
        sizes.append((hex(pid), psz))
        off += 16 + psz
    assert off == len(body), (off, len(body))
    assert sizes == [("0x8001001", 96), ("0x8001000", 128), ("0x8001002", 80),
                     ("0x8001003", 104), ("0x8001004", 56)], sizes
    # map body: pool 3, 1 region, flag 0, addr, size 512 KiB
    mb = map_memory(phys, 512 * 1024)[1]
    assert struct.unpack_from("<HHIIII", mb) == (3, 1, 0, phys & 0xFFFFFFFF, phys >> 32, 0x80000)
    assert mb[20:] == bytes(16)
    # clock 48000 * 32 * 2
    assert struct.unpack_from("<I", prm_request_clock()[1], C + 16 + 8)[0] == 3072000

    # Replies the DSP sends
    print("\nparsed replies:")
    rsp = [
        gpr_packet(APM_CMD_RSP_GET_SPF_STATE, struct.pack("<I", 1), 1, 1, 0, 2, 3),
        gpr_packet(GPR_BASIC_RSP_RESULT, struct.pack("<II", APM_CMD_GRAPH_OPEN, 0), 1, 1, 0, 2, 3),
        gpr_packet(APM_CMD_RSP_SHARED_MEM_MAP_REGIONS, struct.pack("<I", handle), 1, 1,
                   map_memory_token(GRAPH_ID_STREAM), 2, 3),
        gpr_packet(PRM_CMD_RSP_REQUEST_HW_RSC, struct.pack("<II", PARAM_ID_RSC_AUDIO_HW_CLK, 0),
                   2, 2, 0, 2, 3),
        gpr_packet(DATA_CMD_RSP_WR_SH_MEM_EP_DATA_BUFFER_DONE_V2,
                   struct.pack("<8I", phys & 0xFFFFFFFF, phys >> 32, handle, 0, 0, 0, 0, 0),
                   IID_WR_SHMEM, GRAPH_PORT, write_token(3, 3840), 2, 3),
        gpr_packet(DATA_CMD_WR_SH_MEM_EP_EOS_RENDERED, struct.pack("<II", IID_WR_SHMEM, 0),
                   IID_WR_SHMEM, GRAPH_PORT, 0, 2, 3),
    ]
    for b in rsp:
        p = parse(b)
        extra = {k: v for k, v in p.items() if k in ("result", "state", "mem_map_handle",
                                                     "graph_id", "done", "eos")}
        print("  %-48s %s" % (p["name"], extra))
    assert parse(rsp[0])["state"] == 1
    assert parse(rsp[1])["result"] == dict(opcode=APM_CMD_GRAPH_OPEN, name="APM_CMD_GRAPH_OPEN", status=0)
    assert parse(rsp[2])["mem_map_handle"] == handle and parse(rsp[2])["graph_id"] == 1
    assert parse(rsp[4])["done"]["period_index"] == 3 and parse(rsp[4])["done"]["length"] == 3840
    print("\nall sizes match")


if __name__ == "__main__":
    _selftest()
