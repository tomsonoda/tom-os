#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""TFA9873 bring-up: container parser + DSP-less start/stop, mirroring the vendor driver.

Python 3, stdlib only.  I2C is abstracted: every function that touches the chip takes

    read(addr7, reg)        -> int   (16-bit value, big-endian on the wire)
    write(addr7, reg, val)  -> None

and the caller does the bus.

What this mirrors
-----------------
Sources: Goodix/NXP tfa98xx driver (GPL), files under
  .../audio/tfa/goodix/src/{tfa98xx.c,tfa_dsp.c,tfa_init.c,tfa_container.c}
Cross-checked against the phone's binary tfa98xx_dlkm.ko (disassembled), which is an
OLDER release of the same code.  Where the two differ, this module follows the binary
(that is what runs on the phone) and says so in a comment marked [ko].  The differences
that matter for a TFA9873:
  * tfa9873_specific() in the .ko does NOT do the irq-mask / tfa_irq_init() block
    (tfa_init.c:812-823); it goes straight from the revision table to FSSYNCEN=0.
  * tfaRunSpeakerStartup() in the .ko does NOT call tfaGetFwApiVersion() (which in the
    Goodix source would fail with Not_Supported on a 9873 and abort the start).
  * tfa_dsp_patch() in the .ko skips tfaRunColdboot() for "probus" devices (9873 is one).
  * tfaRunStartup() in the .ko does not lock key1/key2 at the end.
  * tfa_dev_start() in the .ko sets state OPERATING (not OPERATING|MUTE), so AMPE goes
    to 1 right there; the separate UNMUTE afterwards is then a no-op write-wise.
  * tfa98xx_probe() in the .ko does NOT pre-start TFA9873 at boot (preload is only for
    family-2 devices that are not "probus"), so the first real start happens on the
    first playback stream, i.e. with the I2S clock already running.

How the phone gets to "playing" (TFA9873 @0x34/0x35, ext_dsp=-1, profile 0 = "speaker"):
  boot   : tfa98xx_probe: read REV (reg 0x03); if MANSCONF==1 (warm) -> tfa_reset()
  stream : tfa98xx_mute(unmute) -> tfa98xx_dsp_init -> tfa_dev_start(profile, vstep 0)
             tfaRunSpeakerBoost -> (cold) tfaRunSpeakerStartup
               tfaRunStartup: I2CR, RST(0x90), tfa9873_specific, AUDFS/FRACTDEL restore,
                              device items, profile items, state INIT_CF (MANSCONF=1,
                              PWDN=0, poll CLKS)
               tfaRunStartDSP: dummy patch (needs CLKS=1 and REV==0x0b73), XMEM write,
                              RST=0
               (files: none for this container/profile)
             SWPROFIL/SWVSTEP, state OPERATING (PWDN=0, MANSCONF=1, AMPE=1)
           when every amp has started: tfa_dev_set_state(UNMUTE) -> AMPE=1
  stop   : tfa98xx_mute(mute) -> tfa_dev_stop: PWDN=1, AMPE=0

Bitfield codes are (reg << 8) | (pos << 4) | (width - 1), as in the headers.
FIELDS_B0 below is generated from inc/tfa9873_tfafieldnames_B0.h (datasheet names and
the BITNAMETABLE names); the phone's chips are N1B0 (REV 0x0b73, see the dummy patch).
"""

import struct
import sys
import time
import zlib

# ---------------------------------------------------------------------------
# Bitfield table, generated from inc/tfa9873_tfafieldnames_B0.h
#   code: (datasheet name, bit name, description)
# ---------------------------------------------------------------------------
FIELDS_B0 = {
    0x0000: ('PWDN', 'powerdown', 'Powerdown selection'),
    0x0010: ('I2CR', 'reset', 'I2C reset - auto clear'),
    0x0030: ('AMPE', 'enbl_amplifier', 'Activate amplifier'),
    0x0040: ('DCA', 'enbl_boost', 'Activate DC-to-DC converter'),
    0x0071: ('INTP', 'int_pad_io', 'Interrupt config'),
    0x0090: ('FSSSEL', 'fs_pulse_sel', 'Audio sample reference'),
    0x00b0: ('BYPOCP', 'bypass_ocp', 'Bypass OCP'),
    0x00c0: ('TSTOCP', 'test_ocp', 'OCP testing control'),
    0x00e0: ('ENPLLSYNC', 'enbl_pll_synchronisation', 'Manager control for enabling synchronisation with PLL FS'),
    0x0101: ('AMPINSEL', 'vamp_sel1', 'Amplifier input selection'),
    0x0120: ('MANSCONF', 'src_set_configured', 'I2C configured'),
    0x0160: ('MUTETO', 'disable_mute_time_out', 'Time out SB mute sequence'),
    0x01e0: ('OPENMTP', 'unprotect_faim', 'Control for FAIM protection'),
    0x01f0: ('DISFCRBST', 'disable_frcbst', 'Disable boost control with FRCBST'),
    0x0203: ('AUDFS', 'audio_fs', 'Sample rate (fs)'),
    0x0240: ('INPLEV', 'input_level', 'TDM output attenuation'),
    0x0255: ('FRACTDEL', 'cs_frac_delay', 'V/I Fractional delay'),
    0x030f: ('REV', 'device_rev', 'Device revision information'),
    0x0401: ('REFCKEXT', 'pll_clkin_sel', 'PLL external ref clock'),
    0x0420: ('REFCKSEL', 'pll_clkin_sel_osc', 'PLL internal ref clock'),
    0x0460: ('MANAOOSC', 'enbl_osc_auto_off', 'Internal osc off in power down mode'),
    0x0480: ('FSSYNCEN', 'enbl_fs_sync', 'Enable FS synchronisation for clock divider'),
    0x0490: ('CLKREFSYNCEN', 'enbl_clkref_sync', 'Enable PLL reference clock synchronisation for clock divider'),
    0x04a0: ('AUTOFROSEL', 'override_auto_sel_osc', 'Override automatic OSC selection mechanism'),
    0x0500: ('CGUSYNCDCG', 'disable_cgu_sync_cgate', 'Clock gating control for CGU synchronisation module'),
    0x0510: ('FRCCLKSPKR', 'force_spkr_clk', 'Force active the speaker sub-system clock when in idle power'),
    0x0520: ('BSTCLKLP', 'ctrl_bst_clk_lp1', 'Boost clock control in low power mode1'),
    0x05c0: ('SSFAIME', 'enbl_faim_ss', 'Sub-system FAIM'),
    0x0707: ('CLKCHKLO', 'clkchk_th_lo', 'Clock check low threshold'),
    0x0787: ('CLKCHKHI', 'clkchk_th_hi', 'Clock check higher threshold'),
    0x0802: ('AMPOCRT', 'ctrl_on2off_criterion', 'Amplifier on-off criteria for shutdown'),
    0x1000: ('VDDS', 'flag_por', 'POR'),
    0x1010: ('DCOCPOK', 'flag_bst_ocpok', 'DCDC OCP nmos (sticky register, clear on read)'),
    0x1020: ('OTDS', 'flag_otpok', 'OTP alarm (sticky register, clear on read)'),
    0x1030: ('OCDS', 'flag_ocp_alarm', 'OCP amplifier (sticky register, clear on read)'),
    0x1040: ('UVDS', 'flag_uvpok', 'UVP alarm (sticky register, clear on read)'),
    0x1050: ('MANALARM', 'flag_man_alarm_state', 'Alarm state'),
    0x1060: ('CLKS', 'flag_clocks_stable', 'Clocks stable'),
    0x1070: ('MTPB', 'flag_mtp_busy', 'MTP busy'),
    0x1080: ('NOCLK', 'flag_lost_clk', 'Lost clock (sticky register, clear on read)'),
    0x10a0: ('TDMERR', 'flag_tdm_error', 'TDM error'),
    0x1100: ('DCIL', 'flag_bst_bstcur', 'DCDC current limiting'),
    0x1110: ('DCDCA', 'flag_bst_hiz', 'DCDC active (sticky register, clear on read)'),
    0x1120: ('DCDCPC', 'flag_bst_peakcur', 'Indicates current is max in DC-to-DC converter'),
    0x1130: ('DCHVBAT', 'flag_bst_voutcomp', 'DCDC level 1x'),
    0x1140: ('DCH114', 'flag_bst_voutcomp86', 'DCDC level 1.14x'),
    0x1150: ('DCH107', 'flag_bst_voutcomp93', 'DCDC level 1.07x'),
    0x1160: ('PLLS', 'flag_pll_lock', 'PLL lock'),
    0x1180: ('TDMLUTER', 'flag_tdm_lut_error', 'TDM LUT error'),
    0x11c0: ('CLKOOR', 'flag_clk_out_of_range', 'External clock status'),
    0x11d0: ('SWS', 'flag_engage', 'Amplifier engage'),
    0x11e0: ('AMPS', 'flag_enbl_amp', 'Amplifier enable'),
    0x11f0: ('AREFS', 'flag_enbl_ref', 'References enable'),
    0x1300: ('OCPOAP', 'flag_ocpokap', 'OCPOK pmos A'),
    0x1310: ('OCPOAN', 'flag_ocpokan', 'OCPOK nmos A'),
    0x1320: ('OCPOBP', 'flag_ocpokbp', 'OCPOK pmos B'),
    0x1330: ('OCPOBN', 'flag_ocpokbn', 'OCPOK nmos B'),
    0x1380: ('OVDS', 'flag_ovpok', 'OVP alarm'),
    0x1390: ('CLIPS', 'flag_clip', 'Amplifier clipping'),
    0x13a0: ('ADCCR', 'flag_adc10_ready', 'Control ADC'),
    0x13c0: ('MANWAIT1', 'flag_man_wait_src_settings', 'Wait HW I2C settings'),
    0x13e0: ('MANMUTE', 'flag_man_start_mute_audio', 'Audio mute sequence'),
    0x13f0: ('MANOPER', 'flag_man_operating_state', 'Operating state'),
    0x1402: ('TDMSTAT', 'flag_tdm_status', 'TDM status bits'),
    0x1433: ('MANSTATE', 'man_state', 'Device manager status'),
    0x1473: ('AMPSTE', 'amp_ctrl_state', 'Amplifier control status'),
    0x14b1: ('DCMODE', 'status_bst_mode', 'DCDC mode status bits'),
    0x14d0: ('WAITSYNC', 'flag_waiting_for_sync', 'CGU and PLL synchronisation status flag from CGU'),
    0x1509: ('BATS', 'bat_adc', 'Battery voltage (V)'),
    0x1608: ('TEMPS', 'temp_adc', 'IC Temperature (C)'),
    0x1709: ('VDDPS', 'vddp_adc', 'IC VDDP voltage ( 1023*VDDP/13 V)'),
    0x2000: ('TDME', 'tdm_enable', 'Enable interface'),
    0x2013: ('TDMSLOTS', 'tdm_nb_of_slots', 'N-slots in Frame'),
    0x2060: ('TDMCLINV', 'tdm_clk_inversion', 'Reception data to BCK clock'),
    0x2073: ('TDMFSLN', 'tdm_fs_ws_length', 'FS length'),
    0x20b0: ('TDMFSPOL', 'tdm_fs_ws_polarity', 'FS polarity'),
    0x20c3: ('TDMNBCK', 'tdm_nbck', "N-BCK's in FS"),
    0x2144: ('TDMSLLN', 'tdm_slot_length', 'N-bits in slot'),
    0x2194: ('TDMBRMG', 'tdm_bits_remaining', 'N-bits remaining'),
    0x21e0: ('TDMDEL', 'tdm_data_delay', 'Data delay to FS'),
    0x21f0: ('TDMADJ', 'tdm_data_adjustment', 'Data adjustment'),
    0x2201: ('TDMOOMP', 'tdm_audio_sample_compression', 'Received audio compression'),
    0x2224: ('TDMSSIZE', 'tdm_sample_size', 'Sample size per slot'),
    0x2271: ('TDMTXDFO', 'tdm_txdata_format', 'Format unused bits'),
    0x2291: ('TDMTXUS0', 'tdm_txdata_format_unused_slot_sd0', 'Format unused slots DATAO'),
    0x2300: ('TDMSPKE', 'tdm_sink0_enable', 'Control audio TDM channel in 0'),
    0x2310: ('TDMDCE', 'tdm_sink1_enable', 'Control audio TDM channel in 1'),
    0x2330: ('TDMCSE', 'tdm_source0_enable', 'current sense vbat temperature and vddp feedback'),
    0x2340: ('TDMVSE', 'tdm_source1_enable', 'Voltage sense vbat temperature and vddp feedback'),
    0x2603: ('TDMSPKS', 'tdm_sink0_slot', 'TDM slot for sink 0'),
    0x2643: ('TDMDCS', 'tdm_sink1_slot', 'TDM slot for sink 1'),
    0x26c3: ('TDMCSS', 'tdm_source0_slot', 'Slot Position of current sense vbat temperature and vddp feedback'),
    0x2703: ('TDMVSS', 'tdm_source1_slot', 'Slot Position of Voltage sense vbat temperature and vddp feedback'),
    0x4000: ('ISTVDDS', 'int_out_flag_por', 'Status POR'),
    0x4010: ('ISTBSTOC', 'int_out_flag_bst_ocpok', 'Status DCDC OCP'),
    0x4020: ('ISTOTDS', 'int_out_flag_otpok', 'Status OTP alarm'),
    0x4030: ('ISTOCPR', 'int_out_flag_ocp_alarm', 'Status OCP alarm'),
    0x4040: ('ISTUVDS', 'int_out_flag_uvpok', 'Status UVP alarm'),
    0x4050: ('ISTMANALARM', 'int_out_flag_man_alarm_state', 'Status manager alarm state'),
    0x4060: ('ISTTDMER', 'int_out_flag_tdm_error', 'Status TDM error'),
    0x4070: ('ISTNOCLK', 'int_out_flag_lost_clk', 'Status lost clock'),
    0x4400: ('ICLVDDS', 'int_in_flag_por', 'Clear POR'),
    0x4410: ('ICLBSTOC', 'int_in_flag_bst_ocpok', 'Clear DCDC OCP'),
    0x4420: ('ICLOTDS', 'int_in_flag_otpok', 'Clear OTP alarm'),
    0x4430: ('ICLOCPR', 'int_in_flag_ocp_alarm', 'Clear OCP alarm'),
    0x4440: ('ICLUVDS', 'int_in_flag_uvpok', 'Clear UVP alarm'),
    0x4450: ('ICLMANALARM', 'int_in_flag_man_alarm_state', 'Clear manager alarm state'),
    0x4460: ('ICLTDMER', 'int_in_flag_tdm_error', 'Clear TDM error'),
    0x4470: ('ICLNOCLK', 'int_in_flag_lost_clk', 'Clear lost clk'),
    0x4800: ('IEVDDS', 'int_enable_flag_por', 'Enable POR'),
    0x4810: ('IEBSTOC', 'int_enable_flag_bst_ocpok', 'Enable DCDC OCP'),
    0x4820: ('IEOTDS', 'int_enable_flag_otpok', 'Enable OTP alarm'),
    0x4830: ('IEOCPR', 'int_enable_flag_ocp_alarm', 'Enable OCP alarm'),
    0x4840: ('IEUVDS', 'int_enable_flag_uvpok', 'Enable UVP alarm'),
    0x4850: ('IEMANALARM', 'int_enable_flag_man_alarm_state', 'Enable manager alarm state'),
    0x4860: ('IETDMER', 'int_enable_flag_tdm_error', 'Enable TDM error'),
    0x4870: ('IENOCLK', 'int_enable_flag_lost_clk', 'Enable lost clk'),
    0x4c00: ('IPOVDDS', 'int_polarity_flag_por', 'Polarity POR'),
    0x4c10: ('IPOBSTOC', 'int_polarity_flag_bst_ocpok', 'Polarity DCDC OCP'),
    0x4c20: ('IPOOTDS', 'int_polarity_flag_otpok', 'Polarity OTP alarm'),
    0x4c30: ('IPOOCPR', 'int_polarity_flag_ocp_alarm', 'Polarity OCP alarm'),
    0x4c40: ('IPOUVDS', 'int_polarity_flag_uvpok', 'Polarity UVP alarm'),
    0x4c50: ('IPOMANALARM', 'int_polarity_flag_man_alarm_state', 'Polarity manager alarm state'),
    0x4c60: ('IPOTDMER', 'int_polarity_flag_tdm_error', 'Polarity TDM error'),
    0x4c70: ('IPONOCLK', 'int_polarity_flag_lost_clk', 'Polarity lost clk'),
    0x5001: ('BSSCR', 'vbat_prot_attack_time', 'Battery safeguard attack time'),
    0x5023: ('BSST', 'vbat_prot_thlevel', 'Battery safeguard threshold voltage level'),
    0x5061: ('BSSRL', 'vbat_prot_max_reduct', 'Battery safeguard maximum reduction'),
    0x50e0: ('BSSR', 'sel_vbat', 'Battery voltage read out'),
    0x50f0: ('BSSBY', 'bypass_clipper', 'Bypass battery safeguard'),
    0x5100: ('BSSS', 'batsense_steepness', 'Vbat prot steepness'),
    0x5150: ('HPFBYP', 'bypass_hp', 'Bypass HPF'),
    0x5170: ('DPSA', 'enbl_dpsa', 'Enable DPSA'),
    0x5240: ('BYHWCLIP', 'bypasshwclip', 'Bypass hardware clipper'),
    0x5257: ('AMPGAIN', 'gain', 'Amplifier gain'),
    0x52f0: ('BYPDLYLINE', 'bypass_dly_line', 'Bypass the interpolator delay line'),
    0x55a0: ('SLOPEE', 'ctrl_slopectrl', 'Enables slope control'),
    0x55b0: ('SLOPESET', 'ctrl_slope', 'Slope speed setting'),
    0x5900: ('PWMFREQ', 'sel_pwm_freq', 'Control for selection for PWM switching frequency'),
    0x5f63: ('TDMSPKG', 'ctrl_attr', 'Total gain depending on INPLEV setting (channel 0)'),
    0x60e1: ('IPM', 'idle_power_mode', 'Idle power mode control'),
    0x62e1: ('LNMODE', 'lownoisegain_mode', 'Ctrl select mode'),
    0x64e1: ('LPM1MODE', 'lpm1_mode', 'Low power mode control'),
    0x6802: ('TDMSRCMAP', 'tdm_source_mapping', 'TDM source mapping'),
    0x6831: ('TDMSRCAS', 'tdm_sourcea_frame_sel', 'Sensed value A'),
    0x6851: ('TDMSRCBS', 'tdm_sourceb_frame_sel', 'Sensed value B'),
    0x6871: ('TDMSRCACLIP', 'tdm_source0_clip_sel', 'Clip information (analog /digital) for source0'),
    0x6891: ('TDMSRCBCLIP', 'tdm_source1_clip_sel', 'Clip information (analog /digital) for source1'),
    0x6e00: ('LP0', 'flag_idle_power_mode', 'Idle power mode'),
    0x6e10: ('LP1', 'flag_lp_detect_mode1', 'Low power mode 1 detection'),
    0x6e20: ('LA', 'flag_low_amplitude', 'Low amplitude detection'),
    0x6e30: ('VDDPH', 'flag_vddp_gt_vbat', 'Vddp greater than Vbat'),
    0x6f02: ('DELCURCOMP', 'cursense_comp_delay', 'Delay to allign compensation signal with current sense signal'),
    0x6f40: ('SIGCURCOMP', 'cursense_comp_sign', 'Polarity of compensation for current sense'),
    0x6f50: ('ENCURCOMP', 'enbl_cursense_comp', 'Enable current sense compensation'),
    0x6f72: ('LVLCLPPWM', 'pwms_clip_lvl', 'Set the amount of pwm pulse that may be skipped before clip-flag is triggered'),
    0x7003: ('DCMCC', 'boost_cur', 'Max coil current'),
    0x7041: ('DCCV', 'bst_slpcmplvl', 'Slope compensation current, represents LxF (inductance x frequency)'),
    0x7060: ('DCIE', 'boost_intel', 'Adaptive boost mode'),
    0x7070: ('DCSR', 'boost_speed', 'Soft ramp up/down'),
    0x7085: ('DCOVL', 'overshoot_correction_lvl', 'Threshold level to activate active overshoot control'),
    0x70e0: ('DCDIS', 'dcdcoff_mode', 'DCDC on/off'),
    0x70f0: ('DCPWM', 'dcdc_pwmonly', 'DCDC PWM only mode'),
    0x7420: ('DCDYFSW', 'disable_dynamic_freq', 'Disables the dynamic frequency switching due to flag_voutcomp86/93'),
    0x7430: ('DCTRACK', 'boost_track', 'Boost algorithm selection, effective only when boost_intelligent is set to 1'),
    0x7444: ('DCTRIP', 'boost_trip_lvl_1st', '1st Adaptive boost trip levels, effective only when DCIE is set to 1'),
    0x7494: ('DCHOLD', 'boost_hold_time', 'Hold time for DCDC booster, effective only when boost_intelligent is set to 1'),
    0x74e0: ('DCINT', 'sel_dcdc_envelope_8fs', 'Selection of data for adaptive boost algorithm, effective only when boost_intelligent is set to 1'),
    0x7534: ('DCTRIP2', 'boost_trip_lvl_2nd', '2nd Adaptive boost trip levels, effective only when DCIE is set to 1'),
    0x7584: ('DCTRIPT', 'boost_trip_lvl_track', 'Track Adaptive boost trip levels, effective only when boost_intelligent is set to 1'),
    0x75f0: ('DCTRIPHYSTE', 'enbl_trip_hyst', 'Enable hysteresis on booster trip levels'),
    0x7620: ('ENBSTFLT', 'enbl_bst_filter', 'Enable the boost filter'),
    0x7635: ('DCVOF', 'frst_boost_voltage', 'First boost voltage level'),
    0x7695: ('DCVOS', 'scnd_boost_voltage', 'Second boost voltage level'),
    0xa107: ('MTPK', 'mtpkey2', 'MTP KEY2 register'),
    0xa200: ('KEY1LOCKED', 'key01_locked', 'Indicates KEY1 is locked'),
    0xa210: ('KEY2LOCKED', 'key02_locked', 'Indicates KEY2 is locked'),
    0xa302: ('MTPADDR', 'mtp_man_address_in', 'MTP address from I2C register for read/writing mtp in manual single word mode'),
    0xa50f: ('MTPRDMSB', 'mtp_man_data_out_msb', 'MSB word of MTP manual read data'),
    0xa60f: ('MTPRDLSB', 'mtp_man_data_out_lsb', 'LSB word of MTP manual read data'),
    0xa70f: ('MTPWRMSB', 'mtp_man_data_in_msb', 'MSB word of write data for MTP manual write'),
    0xa80f: ('MTPWRLSB', 'mtp_man_data_in_lsb', 'LSB word of write data for MTP manual write'),
    0xb108: ('EXTTS', 'ext_temp', 'External temperature (C)'),
    0xb190: ('TROS', 'ext_temp_sel', 'Select temp Speaker calibration'),
    0xcd05: ('PLLINSI', 'pll_inseli', 'PLL INSELI - PLL direct bandwidth control mode, only with pll_bandsel set to 1'),
    0xcd64: ('PLLINSP', 'pll_inselp', 'PLL INSELP - PLL direct bandwidth control mode only with pll_bandsel set to 1'),
    0xcdb3: ('PLLINSR', 'pll_inselr', 'PLL INSELR - PLL direct bandwidth control mode only with pll_bandsel set to 1'),
    0xcdf0: ('PLLBDSEL', 'pll_bandsel', 'PLL bandwidth selection control, USE WITH CAUTION'),
    0xce09: ('PLLNDEC', 'pll_ndec', 'PLL NDEC in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xcea0: ('PLLMDECM', 'pll_mdec_msb', 'MSB of PLL MDEC in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xceb0: ('PLLBP', 'pll_bypass', 'PLL bypass control during functional mode'),
    0xcec0: ('PLLDI', 'pll_directi', 'PLL directi control in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xced0: ('PLLDO', 'pll_directo', 'PLL directo control in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xcee0: ('PLLCLKSTB', 'pll_frm_clockstable', 'PLL FRM clock stable control in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xcef0: ('PLLFRM', 'pll_frm', 'PLL free running mode control in functional mode'),
    0xcf0f: ('PLLMDECL', 'pll_mdec_lsb', 'Bits 15 to 0 of PLL MDEC in direct control mode, use_direct_pll_ctrl set to 1'),
    0xd006: ('PLLPDEC', 'pll_pdec', 'PLL PDEC in direct control mode only, use_direct_pll_ctrl set to 1'),
    0xd070: ('PLLDCTRL', 'use_direct_pll_ctrl', 'Enabled PLL direct control mode, overrules the PLL LUT with I2C register values'),
    0xd090: ('PLLLIMOFF', 'pll_limup_off', 'PLL up limiter control in PLL direct bandwidth control mode, pll_bandsel set to 1'),
    0xd0a2: ('PLLSTRTM', 'sel_pll_startup_time', 'PLL startup time selection control'),
    0xe00f: ('SWPROFIL', 'sw_profile', 'Software profile data'),
    0xe10f: ('SWVSTEP', 'sw_vstep', 'Software vstep information'),
    0xf000: ('MTPOTC', 'calibration_onetime', 'Calibration schedule'),
    0xf010: ('MTPEX', 'calibr_ron_done', 'Calibration Ron executed'),
    0xf020: ('DCMCCAPI', 'calibr_dcdc_api_calibrate', 'Calibration current limit DCDC'),
    0xf030: ('DCMCCSB', 'calibr_dcdc_delta_sign', 'Sign bit for delta calibration current limit DCDC'),
    0xf042: ('USERDEF', 'calibr_dcdc_delta', 'Calibration delta current limit DCDC'),
    0xf078: ('CUSTINFO', 'calibr_speaker_info', 'Reserved space for allowing customer to store speaker information'),
    0xf50f: ('R25C', 'calibr_R25C_R', 'Ron resistance of speaker coil'),
    0x00d0: ('', 'sel_man_wait_time', '(hidden bit, BITNAMETABLE only)'),
    0x0e07: ('', 'ctrl_digtoana', '(hidden bit, BITNAMETABLE only)'),
    0x0f0f: ('', 'hidden_code', '(hidden bit, BITNAMETABLE only)'),
    0x50d0: ('', 'rst_min_vbat', '(hidden bit, BITNAMETABLE only)'),
    0x5301: ('', 'dpsa_level', '(hidden bit, BITNAMETABLE only)'),
    0x5321: ('', 'dpsa_release', '(hidden bit, BITNAMETABLE only)'),
    0x5350: ('', 'bypass_lp', '(hidden bit, BITNAMETABLE only)'),
    0x5430: ('', 'icomp_engage', '(hidden bit, BITNAMETABLE only)'),
    0x5440: ('', 'ctrl_kickback', '(hidden bit, BITNAMETABLE only)'),
    0x5450: ('', 'icomp_engage_overrule', '(hidden bit, BITNAMETABLE only)'),
    0x5463: ('', 'ctrl_dem', '(hidden bit, BITNAMETABLE only)'),
    0x54a1: ('', 'ref_amp_irefdist_set_ctrl', '(hidden bit, BITNAMETABLE only)'),
    0x5500: ('', 'bypass_ctrlloop', '(hidden bit, BITNAMETABLE only)'),
    0x5513: ('', 'ctrl_dem_mismatch', '(hidden bit, BITNAMETABLE only)'),
    0x5552: ('', 'dpsa_drive', '(hidden bit, BITNAMETABLE only)'),
    0x5581: ('', 'ctrlloop_vstress_select', '(hidden bit, BITNAMETABLE only)'),
    0x5600: ('', 'ref_iref_enbl', '(hidden bit, BITNAMETABLE only)'),
    0x5652: ('', 'ref_irefdist_test_enbl', '(hidden bit, BITNAMETABLE only)'),
    0x570a: ('', 'enbl_amp', '(hidden bit, BITNAMETABLE only)'),
    0x57b0: ('', 'enbl_engage', '(hidden bit, BITNAMETABLE only)'),
    0x57c0: ('', 'enbl_engage_pst', '(hidden bit, BITNAMETABLE only)'),
    0x5810: ('', 'hard_mute', '(hidden bit, BITNAMETABLE only)'),
    0x5844: ('', 'pwm_delay', '(hidden bit, BITNAMETABLE only)'),
    0x5890: ('', 'reclock_pwm', '(hidden bit, BITNAMETABLE only)'),
    0x58c0: ('', 'enbl_pwm_phase_shift', '(hidden bit, BITNAMETABLE only)'),
    0x5910: ('', 'sel_pwm_delay_src', '(hidden bit, BITNAMETABLE only)'),
    0x6005: ('', 'idle_power_cal_offset', '(hidden bit, BITNAMETABLE only)'),
    0x6065: ('', 'idle_power_zero_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x6105: ('', 'idle_power_threshold_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x6165: ('', 'idle_power_hold_time', '(hidden bit, BITNAMETABLE only)'),
    0x61c0: ('', 'disable_idle_power_mode', '(hidden bit, BITNAMETABLE only)'),
    0x6265: ('', 'zero_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x62c1: ('', 'ctrl_fb_resistor', '(hidden bit, BITNAMETABLE only)'),
    0x6305: ('', 'threshold_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x6365: ('', 'hold_time', '(hidden bit, BITNAMETABLE only)'),
    0x6405: ('', 'lpm1_cal_offset', '(hidden bit, BITNAMETABLE only)'),
    0x6465: ('', 'lpm1_zero_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x6505: ('', 'lpm1_threshold_lvl', '(hidden bit, BITNAMETABLE only)'),
    0x6565: ('', 'lpm1_hold_time', '(hidden bit, BITNAMETABLE only)'),
    0x65c0: ('', 'disable_low_power_mode', '(hidden bit, BITNAMETABLE only)'),
    0x6611: ('', 'dcdc_ctrl_maxzercnt', '(hidden bit, BITNAMETABLE only)'),
    0x6656: ('', 'dcdc_vbat_delta_detect', '(hidden bit, BITNAMETABLE only)'),
    0x66c0: ('', 'dcdc_ignore_vbat', '(hidden bit, BITNAMETABLE only)'),
    0x66d2: ('', 'pfmfreq_limit', '(hidden bit, BITNAMETABLE only)'),
    0x6700: ('', 'enbl_minion', '(hidden bit, BITNAMETABLE only)'),
    0x6713: ('', 'vth_vddpvbat', '(hidden bit, BITNAMETABLE only)'),
    0x6750: ('', 'lpen_vddpvbat', '(hidden bit, BITNAMETABLE only)'),
    0x6761: ('', 'ctrl_rfb', '(hidden bit, BITNAMETABLE only)'),
    0x6a02: ('', 'rst_min_vbat_delay', '(hidden bit, BITNAMETABLE only)'),
    0x6b00: ('', 'disable_auto_engage', '(hidden bit, BITNAMETABLE only)'),
    0x6b10: ('', 'disable_engage', '(hidden bit, BITNAMETABLE only)'),
    0x6c02: ('', 'ns_hp2ln_criterion', '(hidden bit, BITNAMETABLE only)'),
    0x6c32: ('', 'ns_ln2hp_criterion', '(hidden bit, BITNAMETABLE only)'),
    0x6c69: ('', 'spare_out', '(hidden bit, BITNAMETABLE only)'),
    0x6d0f: ('', 'spare_in', '(hidden bit, BITNAMETABLE only)'),
    0x7104: ('', 'bst_drive', '(hidden bit, BITNAMETABLE only)'),
    0x7151: ('', 'bst_scalecur', '(hidden bit, BITNAMETABLE only)'),
    0x7174: ('', 'bst_slopecur', '(hidden bit, BITNAMETABLE only)'),
    0x71c1: ('', 'bst_slope', '(hidden bit, BITNAMETABLE only)'),
    0x71e0: ('', 'bst_bypass_bstcur', '(hidden bit, BITNAMETABLE only)'),
    0x71f0: ('', 'bst_bypass_bstfoldback', '(hidden bit, BITNAMETABLE only)'),
    0x7200: ('', 'enbl_bst_engage', '(hidden bit, BITNAMETABLE only)'),
    0x7210: ('', 'enbl_bst_hizcom', '(hidden bit, BITNAMETABLE only)'),
    0x7220: ('', 'enbl_bst_peak2avg', '(hidden bit, BITNAMETABLE only)'),
    0x7230: ('', 'enbl_bst_peakcur', '(hidden bit, BITNAMETABLE only)'),
    0x7240: ('', 'enbl_bst_power', '(hidden bit, BITNAMETABLE only)'),
    0x7250: ('', 'enbl_bst_slopecur', '(hidden bit, BITNAMETABLE only)'),
    0x7260: ('', 'enbl_bst_voutcomp', '(hidden bit, BITNAMETABLE only)'),
    0x7270: ('', 'enbl_bst_voutcomp86', '(hidden bit, BITNAMETABLE only)'),
    0x7280: ('', 'enbl_bst_voutcomp93', '(hidden bit, BITNAMETABLE only)'),
    0x7290: ('', 'enbl_bst_windac', '(hidden bit, BITNAMETABLE only)'),
    0x72a5: ('', 'bst_windac', '(hidden bit, BITNAMETABLE only)'),
    0x7300: ('', 'boost_alg', '(hidden bit, BITNAMETABLE only)'),
    0x7311: ('', 'boost_loopgain', '(hidden bit, BITNAMETABLE only)'),
    0x7331: ('', 'bst_freq', '(hidden bit, BITNAMETABLE only)'),
    0x7350: ('', 'disable_artf654484_fix', '(hidden bit, BITNAMETABLE only)'),
    0x7360: ('', 'disable_artf676996_fix', '(hidden bit, BITNAMETABLE only)'),
    0x7371: ('', 'ref_bst_irefdist_set_ctrl', '(hidden bit, BITNAMETABLE only)'),
    0x74f0: ('', 'ignore_flag_voutcomp86', '(hidden bit, BITNAMETABLE only)'),
    0x8050: ('', 'cs_gain_control', '(hidden bit, BITNAMETABLE only)'),
    0x8060: ('', 'cs_bypass_gc', '(hidden bit, BITNAMETABLE only)'),
    0x8087: ('', 'cs_gain', '(hidden bit, BITNAMETABLE only)'),
    0x8210: ('', 'invertpwm', '(hidden bit, BITNAMETABLE only)'),
    0x8305: ('', 'cs_ktemp', '(hidden bit, BITNAMETABLE only)'),
    0x8364: ('', 'cs_ktemp2', '(hidden bit, BITNAMETABLE only)'),
    0x8400: ('', 'cs_adc_bsoinv', '(hidden bit, BITNAMETABLE only)'),
    0x8440: ('', 'cs_adc_nortz', '(hidden bit, BITNAMETABLE only)'),
    0x8490: ('', 'cs_adc_slowdel', '(hidden bit, BITNAMETABLE only)'),
    0x8510: ('', 'cs_classd_tran_skip', '(hidden bit, BITNAMETABLE only)'),
    0x8530: ('', 'cs_inn_short', '(hidden bit, BITNAMETABLE only)'),
    0x8540: ('', 'cs_inp_short', '(hidden bit, BITNAMETABLE only)'),
    0x8550: ('', 'cs_ldo_bypass', '(hidden bit, BITNAMETABLE only)'),
    0x8560: ('', 'cs_ldo_pulldown', '(hidden bit, BITNAMETABLE only)'),
    0x8574: ('', 'cs_ldo_voset', '(hidden bit, BITNAMETABLE only)'),
    0x8700: ('', 'enbl_cs_adc', '(hidden bit, BITNAMETABLE only)'),
    0x8710: ('', 'enbl_cs_inn1', '(hidden bit, BITNAMETABLE only)'),
    0x8720: ('', 'enbl_cs_inn2', '(hidden bit, BITNAMETABLE only)'),
    0x8730: ('', 'enbl_cs_inp1', '(hidden bit, BITNAMETABLE only)'),
    0x8740: ('', 'enbl_cs_inp2', '(hidden bit, BITNAMETABLE only)'),
    0x8750: ('', 'enbl_cs_ldo', '(hidden bit, BITNAMETABLE only)'),
    0x8780: ('', 'enbl_cs_vbatldo', '(hidden bit, BITNAMETABLE only)'),
    0x8790: ('', 'enbl_dc_filter', '(hidden bit, BITNAMETABLE only)'),
    0x8850: ('', 'vs_gain_control', '(hidden bit, BITNAMETABLE only)'),
    0x8860: ('', 'vs_bypass_gc', '(hidden bit, BITNAMETABLE only)'),
    0x8887: ('', 'vs_gain', '(hidden bit, BITNAMETABLE only)'),
    0x8c00: ('', 'vs_adc_bsoinv', '(hidden bit, BITNAMETABLE only)'),
    0x8c40: ('', 'vs_adc_nortz', '(hidden bit, BITNAMETABLE only)'),
    0x8c90: ('', 'vs_adc_slowdel', '(hidden bit, BITNAMETABLE only)'),
    0x8d30: ('', 'vs_inn_short', '(hidden bit, BITNAMETABLE only)'),
    0x8d40: ('', 'vs_inp_short', '(hidden bit, BITNAMETABLE only)'),
    0x8d50: ('', 'vs_ldo_bypass', '(hidden bit, BITNAMETABLE only)'),
    0x8d60: ('', 'vs_ldo_pulldown', '(hidden bit, BITNAMETABLE only)'),
    0x8d74: ('', 'vs_ldo_voset', '(hidden bit, BITNAMETABLE only)'),
    0x8f00: ('', 'enbl_vs_adc', '(hidden bit, BITNAMETABLE only)'),
    0x8f10: ('', 'enbl_vs_inn1', '(hidden bit, BITNAMETABLE only)'),
    0x8f20: ('', 'enbl_vs_inn2', '(hidden bit, BITNAMETABLE only)'),
    0x8f30: ('', 'enbl_vs_inp1', '(hidden bit, BITNAMETABLE only)'),
    0x8f40: ('', 'enbl_vs_inp2', '(hidden bit, BITNAMETABLE only)'),
    0x8f50: ('', 'enbl_vs_ldo', '(hidden bit, BITNAMETABLE only)'),
    0x8f80: ('', 'enbl_vs_vbatldo', '(hidden bit, BITNAMETABLE only)'),
    0xa007: ('', 'mtpkey1', '(hidden bit, BITNAMETABLE only)'),
    0xa330: ('', 'man_copy_mtp_to_iic', '(hidden bit, BITNAMETABLE only)'),
    0xa340: ('', 'man_copy_iic_to_mtp', '(hidden bit, BITNAMETABLE only)'),
    0xa350: ('', 'auto_copy_mtp_to_iic', '(hidden bit, BITNAMETABLE only)'),
    0xa360: ('', 'auto_copy_iic_to_mtp', '(hidden bit, BITNAMETABLE only)'),
    0xa400: ('', 'faim_set_clkws', '(hidden bit, BITNAMETABLE only)'),
    0xa410: ('', 'faim_sel_evenrows', '(hidden bit, BITNAMETABLE only)'),
    0xa420: ('', 'faim_sel_oddrows', '(hidden bit, BITNAMETABLE only)'),
    0xa430: ('', 'faim_program_only', '(hidden bit, BITNAMETABLE only)'),
    0xa440: ('', 'faim_erase_only', '(hidden bit, BITNAMETABLE only)'),
    0xb010: ('', 'bypass_ocpcounter', '(hidden bit, BITNAMETABLE only)'),
    0xb020: ('', 'bypass_glitchfilter', '(hidden bit, BITNAMETABLE only)'),
    0xb030: ('', 'bypass_ovp', '(hidden bit, BITNAMETABLE only)'),
    0xb040: ('', 'bypass_uvp', '(hidden bit, BITNAMETABLE only)'),
    0xb050: ('', 'bypass_otp', '(hidden bit, BITNAMETABLE only)'),
    0xb060: ('', 'bypass_lost_clk', '(hidden bit, BITNAMETABLE only)'),
    0xb070: ('', 'ctrl_vpalarm', '(hidden bit, BITNAMETABLE only)'),
    0xb087: ('', 'ocp_threshold', '(hidden bit, BITNAMETABLE only)'),
    0xb200: ('', 'bypass_ovpglitchfilter', '(hidden bit, BITNAMETABLE only)'),
    0xb210: ('', 'enbl_ovp_alarm_state', '(hidden bit, BITNAMETABLE only)'),
    0xb220: ('', 'amp_in_tristate_when_ovp', '(hidden bit, BITNAMETABLE only)'),
    0xc000: ('', 'use_direct_ctrls', '(hidden bit, BITNAMETABLE only)'),
    0xc010: ('', 'rst_datapath', '(hidden bit, BITNAMETABLE only)'),
    0xc020: ('', 'rst_cgu', '(hidden bit, BITNAMETABLE only)'),
    0xc038: ('', 'enbl_ref', '(hidden bit, BITNAMETABLE only)'),
    0xc0c0: ('', 'use_direct_vs_ctrls', '(hidden bit, BITNAMETABLE only)'),
    0xc0d0: ('', 'enbl_ringo', '(hidden bit, BITNAMETABLE only)'),
    0xc0e0: ('', 'enbl_pll', '(hidden bit, BITNAMETABLE only)'),
    0xc0f0: ('', 'enbl_fro', '(hidden bit, BITNAMETABLE only)'),
    0xc100: ('', 'enbl_tsense', '(hidden bit, BITNAMETABLE only)'),
    0xc110: ('', 'tsense_hibias', '(hidden bit, BITNAMETABLE only)'),
    0xc120: ('', 'enbl_flag_vbg', '(hidden bit, BITNAMETABLE only)'),
    0xc20f: ('', 'abist_offset', '(hidden bit, BITNAMETABLE only)'),
    0xc300: ('', 'bypasslatch', '(hidden bit, BITNAMETABLE only)'),
    0xc311: ('', 'sourcea', '(hidden bit, BITNAMETABLE only)'),
    0xc331: ('', 'sourceb', '(hidden bit, BITNAMETABLE only)'),
    0xc350: ('', 'inverta', '(hidden bit, BITNAMETABLE only)'),
    0xc360: ('', 'invertb', '(hidden bit, BITNAMETABLE only)'),
    0xc376: ('', 'pulselength', '(hidden bit, BITNAMETABLE only)'),
    0xc3e0: ('', 'tdm_enable_loopback', '(hidden bit, BITNAMETABLE only)'),
    0xc400: ('', 'bst_bypasslatch', '(hidden bit, BITNAMETABLE only)'),
    0xc411: ('', 'bst_source', '(hidden bit, BITNAMETABLE only)'),
    0xc430: ('', 'bst_invertb', '(hidden bit, BITNAMETABLE only)'),
    0xc444: ('', 'bst_pulselength', '(hidden bit, BITNAMETABLE only)'),
    0xc490: ('', 'test_bst_ctrlsthv', '(hidden bit, BITNAMETABLE only)'),
    0xc4a0: ('', 'test_bst_iddq', '(hidden bit, BITNAMETABLE only)'),
    0xc4b0: ('', 'test_bst_rdson', '(hidden bit, BITNAMETABLE only)'),
    0xc4c0: ('', 'test_bst_cvi', '(hidden bit, BITNAMETABLE only)'),
    0xc4d0: ('', 'test_bst_ocp', '(hidden bit, BITNAMETABLE only)'),
    0xc4e0: ('', 'test_bst_sense', '(hidden bit, BITNAMETABLE only)'),
    0xc500: ('', 'test_cvi', '(hidden bit, BITNAMETABLE only)'),
    0xc510: ('', 'test_discrete', '(hidden bit, BITNAMETABLE only)'),
    0xc520: ('', 'test_iddq', '(hidden bit, BITNAMETABLE only)'),
    0xc540: ('', 'test_rdson', '(hidden bit, BITNAMETABLE only)'),
    0xc550: ('', 'test_sdelta', '(hidden bit, BITNAMETABLE only)'),
    0xc570: ('', 'test_enbl_cs', '(hidden bit, BITNAMETABLE only)'),
    0xc580: ('', 'test_enbl_vs', '(hidden bit, BITNAMETABLE only)'),
    0xc600: ('', 'enbl_pwm_dcc', '(hidden bit, BITNAMETABLE only)'),
    0xc613: ('', 'pwm_dcc_cnt', '(hidden bit, BITNAMETABLE only)'),
    0xc650: ('', 'enbl_ldo_stress', '(hidden bit, BITNAMETABLE only)'),
    0xc707: ('', 'digimuxa_sel', '(hidden bit, BITNAMETABLE only)'),
    0xc787: ('', 'digimuxb_sel', '(hidden bit, BITNAMETABLE only)'),
    0xc807: ('', 'digimuxc_sel', '(hidden bit, BITNAMETABLE only)'),
    0xc981: ('', 'int_ehs', '(hidden bit, BITNAMETABLE only)'),
    0xc9c0: ('', 'hs_mode', '(hidden bit, BITNAMETABLE only)'),
    0xca00: ('', 'enbl_anamux1', '(hidden bit, BITNAMETABLE only)'),
    0xca10: ('', 'enbl_anamux2', '(hidden bit, BITNAMETABLE only)'),
    0xca20: ('', 'enbl_anamux3', '(hidden bit, BITNAMETABLE only)'),
    0xca30: ('', 'enbl_anamux4', '(hidden bit, BITNAMETABLE only)'),
    0xca74: ('', 'anamux1', '(hidden bit, BITNAMETABLE only)'),
    0xcb04: ('', 'anamux2', '(hidden bit, BITNAMETABLE only)'),
    0xcb53: ('', 'anamux3', '(hidden bit, BITNAMETABLE only)'),
    0xcba3: ('', 'anamux4', '(hidden bit, BITNAMETABLE only)'),
    0xd10f: ('', 'tsig_freq_lsb', '(hidden bit, BITNAMETABLE only)'),
    0xd202: ('', 'tsig_freq_msb', '(hidden bit, BITNAMETABLE only)'),
    0xd230: ('', 'inject_tsig', '(hidden bit, BITNAMETABLE only)'),
    0xd283: ('', 'tsig_gain', '(hidden bit, BITNAMETABLE only)'),
    0xd300: ('', 'adc10_reset', '(hidden bit, BITNAMETABLE only)'),
    0xd311: ('', 'adc10_test', '(hidden bit, BITNAMETABLE only)'),
    0xd332: ('', 'adc10_sel', '(hidden bit, BITNAMETABLE only)'),
    0xd364: ('', 'adc10_prog_sample', '(hidden bit, BITNAMETABLE only)'),
    0xd3b0: ('', 'adc10_enbl', '(hidden bit, BITNAMETABLE only)'),
    0xd3c0: ('', 'bypass_lp_vbat', '(hidden bit, BITNAMETABLE only)'),
    0xd409: ('', 'data_adc10_tempbat', '(hidden bit, BITNAMETABLE only)'),
    0xd507: ('', 'ctrl_digtoana_hidden', '(hidden bit, BITNAMETABLE only)'),
    0xd580: ('', 'enbl_clk_out_of_range', '(hidden bit, BITNAMETABLE only)'),
    0xd721: ('', 'datao_ehs', '(hidden bit, BITNAMETABLE only)'),
    0xd740: ('', 'bck_ehs', '(hidden bit, BITNAMETABLE only)'),
    0xd750: ('', 'datai_ehs', '(hidden bit, BITNAMETABLE only)'),
    0xd800: ('', 'source_in_testmode', '(hidden bit, BITNAMETABLE only)'),
    0xd810: ('', 'gainatt_tdm_feedback', '(hidden bit, BITNAMETABLE only)'),
    0xd822: ('', 'test_parametric_io', '(hidden bit, BITNAMETABLE only)'),
    0xd861: ('', 'test_spare_out1', '(hidden bit, BITNAMETABLE only)'),
    0xd880: ('', 'bst_dcmbst', '(hidden bit, BITNAMETABLE only)'),
    0xd8c3: ('', 'test_spare_out2', '(hidden bit, BITNAMETABLE only)'),
    0xd900: ('', 'enbl_frocal', '(hidden bit, BITNAMETABLE only)'),
    0xd910: ('', 'start_fro_calibration', '(hidden bit, BITNAMETABLE only)'),
    0xd920: ('', 'enbl_irefcal', '(hidden bit, BITNAMETABLE only)'),
    0xd930: ('', 'start_iref_calibration', '(hidden bit, BITNAMETABLE only)'),
    0xda00: ('', 'fro_calibration_done', '(hidden bit, BITNAMETABLE only)'),
    0xda15: ('', 'fro_auto_trim_val', '(hidden bit, BITNAMETABLE only)'),
    0xda80: ('', 'iref_calibration_done', '(hidden bit, BITNAMETABLE only)'),
    0xda94: ('', 'iref_auto_trim_val', '(hidden bit, BITNAMETABLE only)'),
    0xdae0: ('', 'iref_calibration_error', '(hidden bit, BITNAMETABLE only)'),
    0xf105: ('', 'calibr_vout_offset', '(hidden bit, BITNAMETABLE only)'),
    0xf203: ('', 'calibr_gain', '(hidden bit, BITNAMETABLE only)'),
    0xf245: ('', 'calibr_offset', '(hidden bit, BITNAMETABLE only)'),
    0xf307: ('', 'calibr_gain_vs1', '(hidden bit, BITNAMETABLE only)'),
    0xf387: ('', 'calibr_gain_vs2', '(hidden bit, BITNAMETABLE only)'),
    0xf407: ('', 'vs_trim1', '(hidden bit, BITNAMETABLE only)'),
    0xf487: ('', 'vs_trim2', '(hidden bit, BITNAMETABLE only)'),
    0xf607: ('', 'calibr_gain_cs', '(hidden bit, BITNAMETABLE only)'),
    0xf706: ('', 'ctrl_offset_a', '(hidden bit, BITNAMETABLE only)'),
    0xf786: ('', 'ctrl_offset_b', '(hidden bit, BITNAMETABLE only)'),
    0xf806: ('', 'htol_iic_addr', '(hidden bit, BITNAMETABLE only)'),
    0xf870: ('', 'htol_iic_addr_en', '(hidden bit, BITNAMETABLE only)'),
    0xf884: ('', 'calibr_temp_offset', '(hidden bit, BITNAMETABLE only)'),
    0xf8d2: ('', 'calibr_temp_gain', '(hidden bit, BITNAMETABLE only)'),
    0xf900: ('', 'mtp_lock_dcdcoff_mode', '(hidden bit, BITNAMETABLE only)'),
    0xf910: ('', 'mtp_pll_lut_sel', '(hidden bit, BITNAMETABLE only)'),
    0xf920: ('', 'mtp_lock_bypass_clipper', '(hidden bit, BITNAMETABLE only)'),
    0xf930: ('', 'mtp_lock_max_dcdc_voltage', '(hidden bit, BITNAMETABLE only)'),
    0xf943: ('', 'calibr_vbg_trim', '(hidden bit, BITNAMETABLE only)'),
    0xf990: ('', 'mtp_enbl_pwm_delay_clock_gating', '(hidden bit, BITNAMETABLE only)'),
    0xf9a0: ('', 'mtp_enbl_ocp_clock_gating', '(hidden bit, BITNAMETABLE only)'),
    0xfa0f: ('', 'mtpdataA', '(hidden bit, BITNAMETABLE only)'),
    0xfb0f: ('', 'mtpdataB', '(hidden bit, BITNAMETABLE only)'),
    0xfc0f: ('', 'mtpdataC', '(hidden bit, BITNAMETABLE only)'),
    0xfd0f: ('', 'mtpdataD', '(hidden bit, BITNAMETABLE only)'),
    0xfe0f: ('', 'mtpdataE', '(hidden bit, BITNAMETABLE only)'),
    0xff05: ('', 'fro_trim', '(hidden bit, BITNAMETABLE only)'),
    0xff61: ('', 'fro_shortnwell', '(hidden bit, BITNAMETABLE only)'),
    0xff81: ('', 'fro_boost', '(hidden bit, BITNAMETABLE only)'),
    0xffa4: ('', 'calibr_iref_trim', '(hidden bit, BITNAMETABLE only)'),
}

_BY_NAME = {}
for _c, (_n, _b, _d) in FIELDS_B0.items():
    if _n:
        _BY_NAME.setdefault(_n.upper(), _c)
    if _b:
        _BY_NAME.setdefault(_b.upper(), _c)


def bf_reg(bf):
    return (bf >> 8) & 0xFF


def bf_pos(bf):
    return (bf >> 4) & 0x0F


def bf_width(bf):
    return (bf & 0x0F) + 1


def bf_mask(bf):
    return (((1 << bf_width(bf)) - 1) << bf_pos(bf)) & 0xFFFF


def bf_lookup(name_or_code):
    """'TDMSPKG', 'ctrl_attr' or 0x5f63 -> 0x5f63."""
    if isinstance(name_or_code, int):
        return name_or_code
    c = _BY_NAME.get(str(name_or_code).upper())
    if c is None:
        raise KeyError("unknown TFA9873 bitfield %r" % (name_or_code,))
    return c


def bf_name(bf):
    """Human name of a bitfield code, e.g. 'TDMSPKG/ctrl_attr 0x5f[9:6]'."""
    n, b, _ = FIELDS_B0.get(bf, ("", "", ""))
    lo = bf_pos(bf)
    hi = lo + bf_width(bf) - 1
    where = "0x%02x[%d]" % (bf_reg(bf), lo) if hi == lo else "0x%02x[%d:%d]" % (bf_reg(bf), hi, lo)
    if n and b:
        label = "%s/%s" % (n, b)
    else:
        label = n or b or "bf_0x%04x(not in TFA9873 B0 map)" % bf
    return "%s %s" % (label, where)


def bf_desc(bf):
    return FIELDS_B0.get(bf, ("", "", ""))[2]


# Fields the driver addresses through the generic TFA2_BF_* names (TFA_FAM(), tfa_service.h:880).
# They coincide with the 9873 map except the CoolFlux/DSP ones, which do not exist on a 9873.
TFA2_BF_RST = 0x9000      # tfa2_tfafieldnames_N1C.h:368  (reg 0x90 is not in the 9873 map)
TFA2_BF_DMEM = 0x9011     # :369
TFA2_BF_MADD = 0x910F     # :382
TFA2_BF_MEMA = 0x920F     # :383
TFA2_BF_KEY1 = 0xA007     # tfa98xx_tfafieldnames.h:75
TFA2_BF_MTPK = 0xA107     # MTPKEY2 == MTPK, tfa98xx_tfafieldnames.h:80
TFA2_BF_CFE = 0x0020      # read only (tfa_dev_start), reg0 bit2 is undefined on 9873
TFA2_BF_MTPOTC = 0xF000   # read only (tfa_dev_set_state OPERATING)

PWDN = 0x0000
I2CR = 0x0010
AMPE = 0x0030
DCA = 0x0040
MANSCONF = 0x0120
AUDFS = 0x0203
FRACTDEL = 0x0255
REV = 0x030F
FSSYNCEN = 0x0480
CLKS = 0x1060
NOCLK = 0x1080
PLLS = 0x1160
SWS = 0x11D0
AMPS = 0x11E0
AREFS = 0x11F0
MANSTATE = 0x1433
TDMSPKG = 0x5F63
SWPROFIL = 0xE00F
SWVSTEP = 0xE10F

# tfa_show_current_state(), tfa_dsp.c:2875-2899
MANSTATE_NAMES = {
    0: "power_down", 1: "wait_for_source_settings", 2: "connect_pll_input",
    3: "disconnect_pll_input", 4: "enable_pll", 5: "enable_cgu", 6: "init_cf",
    7: "enable_amplifier", 8: "alarm", 9: "operating", 10: "mute_audio",
    11: "disable_cgu_pll",
}

# The dummy patch in the phone's container (TFA9873N1B0_dummy.patch) only carries the
# device id: lsb 0x73, msb 0x0b -> tfa_dsp_patch() fails unless REV == 0x0b73.
EXPECTED_REV = 0x0B73
KNOWN_REVS = {0x0A73: "N1A (A0)", 0x0B73: "N1B (B0)", 0x1A73: "N1A1?"}

# ---------------------------------------------------------------------------
# Container (tfa98xx_parameters.h / tfa_container.h layouts)
# ---------------------------------------------------------------------------
DSC_NAMES = [
    "Device", "Profile", "Register", "String", "File", "Patch", "Marker", "Mode",
    "SetInputSelect", "SetOutputSelect", "SetProgramConfig", "SetLagW", "SetGains",
    "SetvBatFactors", "SetSensesCal", "SetSensesDelay", "Bitfield", "Default",
    "LiveData", "LiveDataString", "Group", "Cmd", "SetMBDrc", "Filter", "NoInit",
    "Features", "CfMem", "SetFwkUseCase", "SetVddpConfig", "Reserved1", "Reserved2",
    "Reserved3", "Reserved4", "Revid",
]
(dscDevice, dscProfile, dscRegister, dscString, dscFile, dscPatch, dscMarker, dscMode,
 dscSetInputSelect, dscSetOutputSelect, dscSetProgramConfig, dscSetLagW, dscSetGains,
 dscSetvBatFactors, dscSetSensesCal, dscSetSensesDelay, dscBitfield, dscDefault,
 dscLiveData, dscLiveDataString, dscGroup, dscCmd, dscSetMBDrc, dscFilter, dscNoInit,
 dscFeatures, dscCfMem, dscSetFwkUseCase, dscSetVddpConfig) = range(29)
dscRevid = 33
DSP_MSG_TYPES = {dscSetInputSelect, dscSetOutputSelect, dscSetProgramConfig, dscSetLagW,
                 dscSetGains, dscSetvBatFactors, dscSetSensesCal, dscSetSensesDelay,
                 dscSetMBDrc, dscSetFwkUseCase, dscSetVddpConfig}
FILE_TYPES = {"PM": "container", "VP": "volstep", "PA": "patch", "SP": "speaker",
              "PR": "preset", "CO": "config", "EQ": "equalizer", "DR": "drc",
              "MG": "dsp message", "IN": "info"}
HDR_LEN = 36          # sizeof(TfaHeader_t)
CNT_HDR_LEN = 46      # offsetof(TfaContainer_t, index)


class ContainerError(Exception):
    pass


class Item(object):
    """One TfaDescPtr_t and what it points to."""

    def __init__(self, type_, offset, data):
        self.type = type_
        self.offset = offset
        self.data = data          # decoded payload, dict

    @property
    def type_name(self):
        return DSC_NAMES[self.type] if self.type < len(DSC_NAMES) else "type%d" % self.type

    def describe(self):
        t, d = self.type, self.data
        if t == dscBitfield:
            return "bitfield %s = 0x%x (%d)   ; %s" % (bf_name(d["field"]), d["value"], d["value"], bf_desc(d["field"]))
        if t == dscRegister:
            return "register 0x%02x = 0x%04x mask 0x%04x (read-modify-write)" % (d["reg"], d["value"], d["mask"])
        if t == dscString:
            return "string %r" % d["text"]
        if t in (dscFile, dscPatch):
            return "%s %r, %d bytes: %s" % ("patch" if t == dscPatch else "file", d["name"], d["size"], d["summary"])
        if t == dscDefault:
            return "---- default section: items below are written when LEAVING this profile ----"
        if t == dscMode:
            return "mode %d" % d["value"]
        if t == dscNoInit:
            return "noinit %d (skip tfa98xx_init)" % d["value"]
        if t == dscFeatures:
            return "features %s" % ["0x%04x" % v for v in d["value"]]
        if t == dscCfMem:
            return "CoolFlux mem type %d addr 0x%04x words %s" % (d["memtype"], d["address"], d["words"])
        if t == dscRevid:
            return "revid 0x%06x" % d["value"]
        if t == dscCmd:
            return "raw dsp cmd, %d bytes: %s" % (len(d["bytes"]), d["bytes"][:12].hex())
        if t in DSP_MSG_TYPES or t == dscFilter:
            return "dsp item %s @0x%x raw %s" % (self.type_name, self.offset, d.get("raw", b"").hex())
        if t == dscProfile:
            return "profile list @0x%x" % self.offset
        return "%s @0x%x" % (self.type_name, self.offset)


class Profile(object):
    def __init__(self, offset, name, group, pid, items):
        self.offset, self.name, self.group, self.id, self.items = offset, name, group, pid, items

    def items_before_default(self):
        out = []
        for it in self.items:
            if it.type == dscDefault:
                break
            out.append(it)
        return out

    def default_items(self):
        seen, out = False, []
        for it in self.items:
            if seen:
                out.append(it)
            elif it.type == dscDefault:
                seen = True
        return out


class Device(object):
    def __init__(self, offset, name, bus, addr, func, devid, items, profiles):
        self.offset, self.name, self.bus, self.addr = offset, name, bus, addr
        self.func, self.devid, self.items, self.profiles = func, devid, items, profiles

    def profile_index(self, name):
        for i, p in enumerate(self.profiles):
            if p.name == name:
                return i
        raise KeyError("profile %r not in container for device %s (have %s)"
                       % (name, self.name, [p.name for p in self.profiles]))


class Container(object):
    def __init__(self, raw, header, devices):
        self.raw, self.header, self.devices = raw, header, devices

    def device_by_addr(self, addr):
        for i, d in enumerate(self.devices):
            if d.addr == addr:
                return i, d
        raise KeyError("no device with i2c address 0x%02x in container" % addr)


def _cstr(raw, off, maxlen=None):
    end = raw.index(b"\0", off) if maxlen is None else off + maxlen
    s = raw[off:end]
    if maxlen is not None and b"\0" in s:
        s = s[:s.index(b"\0")]
    return s.decode("latin1")


def _dsc(raw, off):
    v = struct.unpack_from("<I", raw, off)[0]
    return v >> 24, v & 0xFFFFFF          # type, offset  (TfaDescPtr_t: offset:24, type:8)


def _file_header(raw, off):
    (hid, ver, sub, size, crc) = struct.unpack_from("<H2s2sHI", raw, off)
    cust = raw[off + 12:off + 20]
    app = raw[off + 20:off + 28]
    typ = raw[off + 28:off + 36]
    return {"id": raw[off:off + 2].decode("latin1"), "version": ver.decode("latin1"),
            "subversion": sub.decode("latin1"), "size": size, "crc": crc,
            "customer": cust, "application": app, "type": typ}


def _clean(b):
    return b.split(b"\0")[0].decode("latin1")


def _decode_file(raw, off, is_patch):
    """TfaFileDsc_t {name dsc, u32 size, data[]} whose data starts with a TfaHeader_t."""
    ntype, noff = _dsc(raw, off)
    name = _cstr(raw, noff) if ntype == dscString else "?"
    size = struct.unpack_from("<I", raw, off + 4)[0]
    data_off = off + 8
    h = _file_header(raw, data_off)
    kind = FILE_TYPES.get(h["id"], "unknown")
    payload = raw[data_off + HDR_LEN:data_off + h["size"]]
    summary = "%s%s%s %s, hdr.size %d, crc 0x%08x" % (h["id"], h["version"], h["subversion"],
                                                       kind, h["size"], h["crc"])
    info = {"name": name, "size": size, "header": h, "payload": payload}
    if h["id"] == "PA":
        # patch header (tfa_dsp.c:1333): revid lsb, xmem addr BE16, value BE24 (low byte = revid msb)
        if len(payload) >= 6:
            lsb, addr = payload[0], (payload[1] << 8) | payload[2]
            val = (payload[3] << 16) | (payload[4] << 8) | payload[5]
            devid = (payload[5] << 8) | payload[0] if addr == 0xFFFF and val not in (0, 0xFFFFFF) else lsb
            info.update(patch_lsb=lsb, patch_addr=addr, patch_val=val, patch_devid=devid,
                        patch_body=payload[6:])
            summary += "; device check: revid 0x%04x%s; %d bytes of I2C writes after the 6-byte header%s" % (
                devid, " (addr 0xffff = no ROM check)" if addr == 0xFFFF else " (ROM check @0x%04x)" % addr,
                len(payload) - 6, " -> dummy patch, writes nothing" if len(payload) == 6 else "")
    elif h["id"] == "MG":
        cust = h["customer"]
        if cust[:4] == b"APIV":
            summary += "; for FW API %d.%d.%d.%d" % tuple(cust[4:8])
        if len(payload) >= 3:
            summary += "; first cmd id 0x%02x%02x%02x; DSP message, needs a CoolFlux/ADSP (not sent DSP-less)" % (
                payload[0], payload[1], payload[2])
    info["summary"] = summary
    return info


def _decode_item(raw, t, off):
    if t == dscBitfield:
        v, f = struct.unpack_from("<HH", raw, off)
        return {"value": v, "field": f}
    if t == dscRegister:
        a, v, m = struct.unpack_from("<BHH", raw, off)
        return {"reg": a, "value": v, "mask": m}
    if t == dscString:
        return {"text": _cstr(raw, off)}
    if t in (dscFile, dscPatch):
        return _decode_file(raw, off, t == dscPatch)
    if t == dscMode:
        return {"value": struct.unpack_from("<i", raw, off)[0]}
    if t == dscNoInit:
        return {"value": raw[off]}
    if t == dscFeatures:
        return {"value": list(struct.unpack_from("<3H", raw, off))}
    if t == dscCfMem:
        mt, addr, n = struct.unpack_from("<BHB", raw, off)
        return {"memtype": mt, "address": addr, "words": list(struct.unpack_from("<%di" % n, raw, off + 4))}
    if t == dscRevid:
        return {"value": off}                       # "offset already point at payload"
    if t == dscCmd:
        n = struct.unpack_from("<H", raw, off)[0]
        return {"bytes": raw[off + 2:off + 2 + n]}
    if t in (dscDefault, dscMarker, dscProfile, dscDevice):
        return {}
    return {"raw": raw[off:off + 16] if off < len(raw) else b""}


def parse_container(raw):
    """Parse a TFA .cnt file (tfa_container.c: tfa_load_cnt, tfaContGetDevList, ...)."""
    raw = bytes(raw)
    if len(raw) < CNT_HDR_LEN:
        raise ContainerError("file too short")
    cid, ver, sub = raw[0:2], raw[2:4], raw[4:6]
    size, crc, rev = struct.unpack_from("<IIH", raw, 6)
    customer, application, ctype = (_cstr(raw, 16, 8), _cstr(raw, 24, 8), _cstr(raw, 32, 8))
    ndev, nprof, nlive = struct.unpack_from("<HHH", raw, 40)
    # tfa_load_cnt checks (tfa_container.c:54)
    if cid != b"PM":
        raise ContainerError("wrong header type %r (want 'PM')" % cid)
    if size == 0 or size > len(raw):
        raise ContainerError("bad size %d (file %d)" % (size, len(raw)))
    calc = zlib.crc32(raw[14:size]) & 0xFFFFFFFF   # ~crc32_le(~0, ...) == zlib crc32
    if sub[1:2] != b"1" and sub[0:1] != b"0":
        raise ContainerError("container sub-version %r not supported" % sub)
    header = {"id": cid.decode(), "version": ver.decode("latin1"), "subversion": sub.decode("latin1"),
              "size": size, "crc": crc, "crc_ok": calc == crc, "rev": rev, "customer": customer,
              "application": application, "type": ctype, "ndev": ndev, "nprof": nprof,
              "nlivedata": nlive}
    if calc != crc:
        raise ContainerError("CRC error: file 0x%08x, computed 0x%08x" % (crc, calc))
    prof_cache = {}
    devices = []
    for i in range(ndev):
        t, off = _dsc(raw, CNT_HDR_LEN + 4 * i)
        if t != dscDevice:
            raise ContainerError("index[%d] is %s, not a device list" % (i, DSC_NAMES[t]))
        length, bus, dev, func, devid = struct.unpack_from("<BBBBI", raw, off)
        nt, no = _dsc(raw, off + 8)
        name = _cstr(raw, no) if nt == dscString else "?"
        items, profiles = [], []
        for k in range(length):
            it_t, it_off = _dsc(raw, off + 12 + 4 * k)
            items.append(Item(it_t, it_off, _decode_item(raw, it_t, it_off)))
            if it_t == dscProfile:
                if it_off not in prof_cache:
                    prof_cache[it_off] = _parse_profile(raw, it_off)
                profiles.append(prof_cache[it_off])
        devices.append(Device(off, name, bus, dev, func, devid, items, profiles))
    return Container(raw, header, devices)


def _parse_profile(raw, off):
    w = struct.unpack_from("<I", raw, off)[0]
    length, group, pid = w & 0xFF, (w >> 8) & 0xFF, w >> 16
    nt, no = _dsc(raw, off + 4)
    name = _cstr(raw, no) if nt == dscString else "?"
    items = []
    # TfaProfileList_t.length counts the name too -> length-1 list entries.
    # (The driver loops i < length in a few places and reads one entry past the end; it is
    # harmless there because that entry is never a bitfield/register before dscDefault.)
    for k in range(length - 1):
        t, ioff = _dsc(raw, off + 8 + 4 * k)
        items.append(Item(t, ioff, _decode_item(raw, t, ioff)))
    return Profile(off, name, group, pid, items)


def dump_container(cnt, out=print):
    h = cnt.header
    out("Container: id %s version %s%s, size %d, CRC 0x%08x (%s)" % (
        h["id"], h["version"], h["subversion"], h["size"], h["crc"], "ok" if h["crc_ok"] else "BAD"))
    out("  customer %r application %r type %r; %d devices, %d profiles, %d livedata" % (
        h["customer"], h["application"], h["type"], h["ndev"], h["nprof"], h["nlivedata"]))
    shown = {}
    for di, d in enumerate(cnt.devices):
        out("")
        out("Device %d: name %r  i2c 0x%02x  bus %d  func %d  devid 0x%08x  (%d items, list @0x%x)" % (
            di, d.name, d.addr, d.bus, d.func, d.devid, len(d.items), d.offset))
        for k, it in enumerate(d.items):
            if it.type == dscProfile:
                p = [x for x in d.profiles if x.offset == it.offset][0]
                out("  [%2d] %-8s -> profile %r" % (k, it.type_name, p.name))
            else:
                out("  [%2d] %-8s %s" % (k, it.type_name, it.describe()))
        for pi, p in enumerate(d.profiles):
            out("  Profile %d %r  (group %d, id 0x%04x, list @0x%x, %d items)%s" % (
                pi, p.name, p.group, p.id, p.offset, len(p.items),
                "  -- same list as device %d, see above" % shown[p.offset] if p.offset in shown else ""))
            if p.offset in shown:
                continue
            shown[p.offset] = di
            for k, it in enumerate(p.items):
                out("      [%2d] %-8s %s" % (k, it.type_name, it.describe()))


# ---------------------------------------------------------------------------
# Device access, mirroring tfa_set_bf / tfa_set_bf_volatile / tfa_get_bf
# ---------------------------------------------------------------------------
class TfaError(Exception):
    def __init__(self, step, msg):
        Exception.__init__(self, "%s: %s" % (step, msg))
        self.step, self.msg = step, msg


class _Amp(object):
    def __init__(self, read, write, addr, log, write_raw=None, sleep=time.sleep, log_reads=False):
        self._r, self._w, self.addr, self.log = read, write, addr, log
        self.write_raw, self.sleep, self.log_reads = write_raw, sleep, log_reads
        self.writes = []                 # (reg, value, why)
        self.rev = None

    # --- raw ---
    def rd(self, reg):
        v = self._r(self.addr, reg) & 0xFFFF
        if self.log_reads:
            self.log("      r 0x%02x -> 0x%04x" % (reg, v))
        return v

    def wr(self, reg, val, why=""):
        val &= 0xFFFF
        self.log("    W 0x%02x: reg 0x%02x <- 0x%04x   %s" % (self.addr, reg, val, why))
        self.writes.append((reg, val, why))
        self._w(self.addr, reg, val)

    # --- bitfields ---
    def get_bf(self, bf):
        return (self.rd(bf_reg(bf)) & bf_mask(bf)) >> bf_pos(bf)

    def _new(self, bf, value):
        if value >> bf_width(bf):
            raise ValueError("value 0x%x does not fit %s" % (value, bf_name(bf)))
        old = self.rd(bf_reg(bf))
        return old, (old & ~bf_mask(bf) & 0xFFFF) | (value << bf_pos(bf))

    def set_bf(self, bf, value, why=""):
        """tfa_set_bf (tfa_dsp.c:2626): read-modify-write, skipped if nothing changes."""
        old, new = self._new(bf, value)
        if new != old:
            self.wr(bf_reg(bf), new, "%s=%d (was 0x%04x) %s" % (bf_name(bf), value, old, why))
        else:
            self.log("    - 0x%02x: %s already %d, no write (tfa_set_bf skips) %s" % (self.addr, bf_name(bf), value, why))

    def set_bf_volatile(self, bf, value, why=""):
        """tfa_set_bf_volatile (tfa_dsp.c:2664): read-modify-write, always written."""
        old, new = self._new(bf, value)
        self.wr(bf_reg(bf), new, "%s=%d (was 0x%04x, volatile) %s" % (bf_name(bf), value, old, why))

    def reg_patch(self, reg, value, mask, why=""):
        """tfaRunWriteRegister (tfa_container.c:1121)."""
        old = self.rd(reg)
        self.wr(reg, (old & ~mask) | (value & mask), "regpatch 0x%04x/0x%04x (was 0x%04x) %s" % (value, mask, old, why))

    def poll(self, fn, timeout_s, interval_s=0.002):
        end = time.monotonic() + timeout_s
        while True:
            v = fn()
            if v:
                return True
            if time.monotonic() >= end:
                return False
            self.sleep(interval_s)

    def status_text(self):
        try:
            r10, r11, r13, r14 = self.rd(0x10), self.rd(0x11), self.rd(0x13), self.rd(0x14)
        except Exception as e:                       # noqa: BLE001 - diagnostic only
            return "status unreadable (%s)" % e
        bits = []
        for code in (0x1000, 0x1010, 0x1020, 0x1030, 0x1040, 0x1050, CLKS, 0x1070, NOCLK, 0x10A0,
                     0x1100, 0x1110, PLLS, 0x1180, 0x11C0, SWS, AMPS, AREFS, 0x1380, 0x1390,
                     0x13C0, 0x13E0, 0x13F0):
            reg = {0x10: r10, 0x11: r11, 0x13: r13}[bf_reg(code)]
            if (reg >> bf_pos(code)) & 1:
                bits.append(FIELDS_B0[code][0])
        ms = (r14 & bf_mask(MANSTATE)) >> bf_pos(MANSTATE)
        return ("STATUS 0x10=0x%04x 0x11=0x%04x 0x13=0x%04x 0x14=0x%04x; set: %s; MANSTATE=%d (%s)"
                % (r10, r11, r13, r14, " ".join(bits) or "-", ms, MANSTATE_NAMES.get(ms, "?")))


def _load_container(container):
    if isinstance(container, Container):
        return container
    if isinstance(container, (bytes, bytearray)):
        return parse_container(container)
    with open(container, "rb") as f:
        return parse_container(f.read())


DEFAULT_CNT = __import__("os").path.join(__import__("os").path.dirname(__file__), "../../build/audio-bringup/tfa98xx.cnt")


# ---------------------------------------------------------------------------
# Driver steps
# ---------------------------------------------------------------------------
def _probe(a, expect_rev):
    """tfa_dev_probe (tfa_dsp.c:4079): REV is register 3 read raw for a 9873."""
    a.log("  [probe] tfa_dev_probe: read REV (reg 0x03)  (tfa_dsp.c:4079)")
    try:
        rev = a.rd(0x03)
    except Exception as e:                           # noqa: BLE001
        raise TfaError("probe", "no I2C answer from 0x%02x reading REV: %s" % (a.addr, e))
    if (rev >> 8) in (0x98, 0x10):
        # new-family devices put the revision in reg 6; never true for a 9873
        raise TfaError("probe", "REV 0x%04x looks like a TFA986x/TFD10xx, not a TFA9873" % rev)
    if rev & 0xFF != 0x73:
        raise TfaError("probe", "REV 0x%04x is not a TFA9873 (low byte must be 0x73)" % rev)
    a.rev = rev
    a.log("      REV = 0x%04x (%s)" % (rev, KNOWN_REVS.get(rev, "unknown 9873 revision")))
    if expect_rev is not None and rev != expect_rev:
        # tfa_dsp_patch() (ko) compares (patch[5]<<8 | patch[0]) with tfa->rev and fails with
        # Not_Supported -> the vendor driver gives up on the device (dsp_fw_state = FAIL).
        raise TfaError("probe", "REV 0x%04x but the container patch is for 0x%04x; the vendor driver "
                                "would refuse this chip (tfa_dsp_patch device check)" % (rev, expect_rev))


def _is_cold(a):
    """tfa_is_cold (tfa_dsp.c:3849): probus device, ext_dsp=-1 -> cold == (MANSCONF == 0)."""
    return a.get_bf(MANSCONF) == 0


def _dev_get_state(a):
    """tfa_dev_get_state (tfa_dsp.c:4248) for family 2: 0->POWERDOWN, 8->INIT_CF/FW, 9->OPERATING."""
    ms = a.get_bf(MANSTATE)
    return ms


def _powerdown(a, on, why):
    """tfa98xx_powerdown (tfa_dsp.c:2588): PWDN via tfa_set_bf; on powerdown also AMPE=0 volatile."""
    a.set_bf(PWDN, 1 if on else 0, why + " [tfa98xx_powerdown]")
    if on:
        a.set_bf_volatile(AMPE, 0, "(PLMA5337 workaround, tfa_dsp.c:2598)")


def _reset(a):
    """tfa_reset (tfa_dsp.c:3574), family-2 / probus branch (3612-3634)."""
    a.log("  [reset] tfa_reset: device is warm (MANSCONF=1)  (tfa_dsp.c:3574, called from probe tfa98xx.c:2177)")
    ms = _dev_get_state(a)
    if ms != 0:
        a.set_bf_volatile(AMPE, 0, "(tfa_dsp.c:3615 probus: state != POWERDOWN)")
        _powerdown(a, True, "(tfa_dsp.c:3618)")
    a.set_bf_volatile(I2CR, 1, "(tfa_dsp.c:3623: reset all I2C registers to POR)")
    a.set_bf_volatile(MANSCONF, 0, "(tfa_dsp.c:3628: restore MANSCONF POR)")
    # ext_dsp = -1 -> no tfa98xx_init_dsp


def _key2(a, lock):
    """tfa98xx_key2 (tfa_dsp.c:1006), family 2, advance_keys_handling=1 -> lock regs stay visible."""
    a.wr(0x0F, 0x5A6B, "unhide key registers (tfa98xx_key2, tfa_dsp.c:1009)")
    a.wr(bf_reg(TFA2_BF_MTPK), 0 if lock else 0x5A, "MTPK/key2 %s (tfa_dsp.c:1011)" % ("lock" if lock else "unlock"))
    # advance_keys_handling (set for 0x73 in tfa_set_query_info, tfa_dsp.c:462) -> no hide write


def _tfa9873_specific(a):
    """tfa9873_specific (tfa_init.c:751) as compiled in the phone's .ko."""
    a.log("    tfa9873_specific  (tfa_init.c:751)")
    a.wr(0x0F, 0x5A6B, "unhide key registers (tfa_init.c:761)")
    v = a.rd(0xFB)
    a.wr(bf_reg(TFA2_BF_KEY1), (v ^ 0x005A) & 0xFFFF,
         "KEY1 unlock = reg0xFB(0x%04x) ^ 0x5A (tfa_init.c:762-764)" % v)
    _key2(a, False)                                   # tfa_init.c:765
    rev = a.rev
    if rev == 0x0A73:                                 # tfa_init.c:768, "version 28"
        table = [(0x02, 0x0628), (0x4C, 0x00E9), (0x52, 0x17D0), (0x56, 0x0011), (0x58, 0x0200),
                 (0x59, 0x0001), (0x5F, 0x0180), (0x61, 0x0183), (0x63, 0x055A), (0x65, 0x0542),
                 (0x6F, 0x00A3), (0x70, 0xA3FB), (0x71, 0x007E), (0x83, 0x009A), (0x84, 0x0211),
                 (0x85, 0x0382), (0x8C, 0x0210), (0xD5, 0x0000)]
    elif rev == 0x0B73:                               # tfa_init.c:791, "version 20"
        table = [(0x02, 0x0628), (0x61, 0x0183), (0x63, 0x005A), (0x6F, 0x0082), (0x70, 0xA3EB),
                 (0x71, 0x107E), (0x73, 0x0187), (0x83, 0x071C), (0x85, 0x0380), (0xD5, 0x004D)]
    else:                                             # 0x1a73: nothing; other: warning only
        table = []
        a.log("      (rev 0x%04x: no optimal-settings table, tfa_init.c:805-809)" % rev)
    for reg, val in table:
        a.wr(reg, val, "optimal setting for rev 0x%04x (tfa_init.c generated table)" % rev)
    # [ko] the irqmask/tfa_irq_init block of tfa_init.c:811-823 is not in the phone's binary.
    a.set_bf_volatile(FSSYNCEN, 0, "disable FS synchronisation (tfa_init.c:825)")


def _tfa98xx_init(a, vendor_cf_writes):
    """tfa98xx_init (tfa_dsp.c:786)."""
    a.log("    tfa98xx_init  (tfa_dsp.c:786)")
    a.wr(bf_reg(I2CR), 1 << bf_pos(I2CR), "I2CR=1, whole register written (tfa_dsp.c:797-798)")
    _dsp_reset(a, 1, vendor_cf_writes, "(tfa_dsp.c:801, pairs with tfaRunStartDSP)")
    _tfa9873_specific(a)                              # dev_ops.tfa_init, tfa_dsp.c:806


def _dsp_reset(a, state, vendor_cf_writes, why):
    """tfa_dsp_reset (tfa_init.c:101): TFA2_BF_RST = reg 0x90 bit 0; 0x90 does not exist on a 9873."""
    if vendor_cf_writes:
        a.set_bf_volatile(TFA2_BF_RST, state, "RST (CoolFlux reset; reg not in 9873 map) " + why)
    else:
        a.log("    - skipped RST=%d on reg 0x90 (CoolFlux reg, absent on 9873) %s" % (state, why))


def _write_regs_dev(a, dev):
    """tfaContWriteRegsDev (tfa_container.c:1143): bitfields/registers until patch/file/profile."""
    a.log("    tfaContWriteRegsDev: device %r items  (tfa_container.c:1143)" % dev.name)
    for it in dev.items:
        if it.type in (dscPatch, dscFile, dscProfile):
            break
        _write_reg_item(a, it)


def _write_regs_prof(a, prof):
    """tfaContWriteRegsProf (tfa_container.c:1175): bitfields/registers until dscDefault."""
    a.log("    tfaContWriteRegsProf: profile %r items  (tfa_container.c:1175)" % prof.name)
    for it in prof.items:
        if it.type == dscDefault:
            break
        _write_reg_item(a, it)


def _write_reg_item(a, it):
    if it.type == dscBitfield:
        # tfaRunWriteBitfield -> dev_ops.tfa_set_bitfield = tfa_set_bf (tfa_container.c:959, tfa_init.c:155)
        a.set_bf(it.data["field"], it.data["value"], "[cnt]")
    elif it.type == dscRegister:
        a.reg_patch(it.data["reg"], it.data["value"], it.data["mask"], "[cnt]")


def _wait_clocks(a, timeout_s, step):
    """tfa9873_dsp_system_stable (tfa_init.c:727): ready = CLKS.  The driver polls 51 times
    without sleeping (tfa_dev_set_state INIT_CF) and then fails in tfa_dsp_patch with NoClock;
    here we poll with a real timeout and fail with a readable message."""
    ok = a.poll(lambda: a.get_bf(CLKS) == 1, timeout_s)
    if ok:
        a.log("      CLKS=1 (clocks stable) -- %s" % step)
        return
    plls = a.get_bf(PLLS)
    if plls == 0:
        msg = "no clock on I2S: PLL not locked (CLKS=0, PLLS=0 after %.0f ms). Start BCK/WS first." % (timeout_s * 1000)
    else:
        msg = "PLL locked but clocks not stable (CLKS=0, PLLS=1 after %.0f ms); check AUDFS/TDM settings vs the real I2S rate" % (timeout_s * 1000)
    raise TfaError(step, msg + "  " + a.status_text())


def _set_state_init_cf(a, clock_timeout_s):
    """tfa_dev_set_state(TFA_STATE_INIT_CF) (tfa_dsp.c:4134)."""
    a.log("    tfa_dev_set_state(INIT_CF)  (tfa_dsp.c:4134)")
    # probus: no SBSL (4137); family 2: leave Wait4SrcSettings
    a.set_bf(MANSCONF, 1, "leave wait_for_source_settings (tfa_dsp.c:4141)")
    a.set_bf(PWDN, 0, "leave powerdown (tfa_dsp.c:4144)")
    _wait_clocks(a, clock_timeout_s, "INIT_CF wait for CLKS (tfa_dsp.c:4147-4153)")
    # FAIM protect only for calibration on non-probus, or rev 0x13 -> skipped


def _start_dsp(a, dev, vendor_cf_writes):
    """tfaRunStartDSP (tfa_dsp.c:3140) with ext_dsp = -1."""
    a.log("    tfaRunStartDSP  (tfa_dsp.c:3140)")
    # tfaContWritePatch (tfa_container.c:1208) -> tfa_dsp_patch (tfa_dsp.c:1410, [ko] version)
    for it in dev.items:
        if it.type != dscPatch:
            continue
        d = it.data
        a.log("      tfa_dsp_patch %r" % d["name"])
        lsb = d.get("patch_lsb", 0xFF)
        if lsb != 0xFF and lsb != (a.rev & 0xFF):
            raise TfaError("patch", "patch is for xx%02x, chip REV 0x%04x" % (lsb, a.rev))
        if d.get("patch_addr") == 0xFFFF and d.get("patch_val") not in (0, 0xFFFFFF, None):
            if d["patch_devid"] != a.rev:
                raise TfaError("patch", "patch device check: expects REV 0x%04x, chip is 0x%04x"
                                        % (d["patch_devid"], a.rev))
        elif d.get("patch_addr") not in (0xFFFF, None):
            raise TfaError("patch", "patch wants a CoolFlux ROM check (XMEM 0x%04x); a 9873 has no DSP"
                                    % d["patch_addr"])
        # system_stable must be 1 here or the ko returns error 4 (NoClock)
        if a.get_bf(CLKS) != 1:
            raise TfaError("patch", "no clock on I2S: CLKS=0 at tfa_dsp_patch (driver returns NoClock). "
                                    + a.status_text())
        # probus -> no tfaRunColdboot ([ko]); process body as raw I2C writes
        body = d.get("patch_body", b"")
        idx = 0
        while idx < len(body):
            n = body[idx] | (body[idx + 1] << 8)
            chunk = body[idx + 2:idx + 2 + n]
            idx += 2 + n
            if a.write_raw is None:
                raise TfaError("patch", "patch contains raw I2C writes but no write_raw callback given")
            a.log("    W 0x%02x: raw %s (patch)" % (a.addr, chunk.hex()))
            a.write_raw(a.addr, bytes(chunk))
        if not body:
            a.log("      dummy patch: header check passed, no writes")
    # "Clear count_boot": tfa_mem_write(512, 0, XMEM) -> tfa98xx_dsp_write_mem_word (tfa_dsp.c:2099)
    if vendor_cf_writes:
        a.set_bf(TFA2_BF_DMEM, 1, "DMEM=XMEM (tfa98xx_dsp_write_mem_word; reg absent on 9873)")
        a.wr(bf_reg(TFA2_BF_MADD), 512, "MADD=512 count_boot (tfa_dsp.c:3149; reg absent on 9873)")
        data = bytes([bf_reg(TFA2_BF_MEMA), 0, 0, 0])
        if a.write_raw is not None:
            a.log("    W 0x%02x: raw %s (MEMA <- 0x000000, 3-byte DSP word)" % (a.addr, data.hex()))
            a.write_raw(a.addr, data)
        else:
            a.log("    - skipped raw 3-byte write 0x92 <- 00 00 00 (no write_raw callback; reg absent on 9873)")
    else:
        a.log("    - skipped XMEM count_boot write to regs 0x90-0x92 (CoolFlux regs, absent on 9873)")
    _dsp_reset(a, 0, vendor_cf_writes, "(tfa_dsp.c:3154)")
    a.get_bf(AUDFS)      # tfa98xx_dsp_write_tables(AUDFS): no-op for 9873
    # auto_copy_mtp_to_iic: no-op; tfaContWriteFiles / tfaContWriteFilesProf: the device list
    # holds no File/Cmd/CfMem items and the selected profile holds none either (checked by caller).


def _set_swprof_vstep(a, profile_idx, vstep):
    """tfa_dev_set_swprof/swvstep (tfa_dsp.c:3824-3838) -> tfa9873_set_swprofile/_swvstep (tfa_init.c:689/707)."""
    a.get_bf(SWPROFIL)
    a.set_bf_volatile(SWPROFIL, profile_idx + 1, "software profile record (tfa_init.c:697)")
    a.set_bf_volatile(SWVSTEP, vstep + 1, "software vstep record (tfa_init.c:714)")


def _set_state_operating(a):
    """tfa_dev_set_state(TFA_STATE_OPERATING) (tfa_dsp.c:4165), [ko]: no MUTE modifier."""
    a.log("    tfa_dev_set_state(OPERATING)  (tfa_dsp.c:4165; tfa_dev_start passes OPERATING only in the ko)")
    a.set_bf(PWDN, 0, "(tfa_dsp.c:4167)")
    # amp_idle_not lookup returns 0xffff for 0x73 -> skipped
    a.set_bf(MANSCONF, 1, "(tfa_dsp.c:4182)")
    a.set_bf(AMPE, 1, "probus: no SBSL, enable amplifier (tfa_dsp.c:4186)")
    a.get_bf(TFA2_BF_MTPOTC)   # read; MTPEX wait only for non-probus


def _set_mute(a, mute, why):
    """tfa98xx_set_mute_tfa2 (tfa_dsp.c:1203): set_mute op is a no-op (nodsp), then AMPE."""
    a.set_bf(AMPE, 0 if mute else 1, why + " (tfa98xx_set_mute_tfa2, tfa_dsp.c:1203)")


def _apply_overrides(a, overrides):
    if not overrides:
        return
    a.log("    [tom-os addition, not in the driver] overrides after the profile items:")
    for k, v in overrides.items():
        a.set_bf(bf_lookup(k), v, "[override]")


def start(read, write, addr, profile="speaker", log=print, container=DEFAULT_CNT,
          vstep=0, first_boot=True, expect_rev=EXPECTED_REV, clock_timeout_s=1.0,
          wait_operating=True, operating_timeout_s=1.0, overrides=None,
          vendor_cf_writes=True, write_raw=None, sleep=time.sleep, log_reads=False):
    """Bring one TFA9873 from reset to playing I2S audio, in the vendor driver's order.

    The I2S/TDM clocks (BCK + WS, 48 kHz, 2 x 32-bit slots) must be running before the
    INIT_CF step; data may be silence.  Returns the list of (reg, value, why) written.

    first_boot     : do what tfa98xx_probe does first (REV check, tfa_reset if warm).
    overrides      : {bitfield name/code: value} applied right after the profile items,
                     e.g. {"TDMSPKG": 0, "DCA": 0} for a quiet first try (NOT in the driver).
    vendor_cf_writes: also do the driver's writes to the CoolFlux registers 0x90/0x91
                     (RST, DMEM, MADD) that do not exist on a 9873.  The phone does them;
                     set False to leave those registers alone.
    write_raw      : optional (addr7, bytes) callback for the driver's 3-byte DSP-memory
                     write to 0x92 and for non-dummy patch bodies.
    wait_operating : after enabling, poll MANSTATE == 9 (operating).  NOT in the driver,
                     which never waits for the manager state; added to fail loudly.
    """
    cnt = _load_container(container)
    dev_idx, dev = cnt.device_by_addr(addr)
    pidx = dev.profile_index(profile)
    prof = dev.profiles[pidx]
    a = _Amp(read, write, addr, log, write_raw=write_raw, sleep=sleep, log_reads=log_reads)
    log("=== TFA9873 @0x%02x start: device %r, profile %d %r, vstep %d ===" % (addr, dev.name, pidx, profile, vstep))
    for it in prof.items_before_default():
        if it.type in (dscFile, dscPatch, dscCmd, dscCfMem, dscFilter) or it.type in DSP_MSG_TYPES:
            raise TfaError("profile", "profile %r has DSP item %s; DSP-less start would skip it"
                                      " (it is meant for the ADSP/CoolFlux)" % (profile, it.type_name))
    if ".standby" in profile:
        raise TfaError("profile", "standby profile: the driver powers the amp down for it; use stop()")
    if any(it.type == dscNoInit for it in dev.items):
        raise TfaError("profile", "container has NoInit for this device; not handled")

    # ---- boot-time part of tfa98xx_probe ----
    if first_boot:
        log("  -- tfa98xx_probe (boot) --")
        _probe(a, expect_rev)
        if not _is_cold(a):
            _reset(a)
    else:
        a.rev = a.rd(0x03)

    # ---- tfa98xx_mute(unmute) -> tfa98xx_dsp_init -> tfa_dev_start (tfa_dsp.c:3435) ----
    log("  -- tfa_dev_start(profile %d, vstep %d)  (tfa_dsp.c:3435) --" % (pidx, vstep))
    active = a.get_bf(SWPROFIL) - 1                    # tfa9873_get_swprofile
    cold = _is_cold(a)                                  # tfaRunSpeakerBoost -> tfa_is_cold
    if not cold and active != pidx:
        # The driver would run tfaContWriteProfile (profile switch with SBSL handshakes that
        # are CoolFlux-only).  Simpler and safe: reset and cold start.  (Deviation.)
        log("  device warm with profile %d, want %d: tfa_reset + cold start (deviation: no in-place switch)" % (active, pidx))
        _reset(a)
        cold = True
    if cold:
        log("  tfaRunSpeakerBoost: cold start  (tfa_dsp.c:2992)")
        log("   tfaRunSpeakerStartup -> tfaRunStartup  (tfa_dsp.c:3025, 3170)")
        audfs = a.get_bf(AUDFS)                         # tfa_dsp.c:3191-3192 read before (re)init
        fractdel = a.get_bf(FRACTDEL)
        _tfa98xx_init(a, vendor_cf_writes)              # tfa_dsp.c:3194
        a.set_bf(AUDFS, audfs, "restore pre-init AUDFS (tfa_dsp.c:3199)")
        a.set_bf(FRACTDEL, fractdel, "restore pre-init FRACTDEL (tfa_dsp.c:3200)")
        # dynamicTDMmode == 3 path not taken (pcm_sample_format=1 in the phone's module)
        _write_regs_dev(a, dev)                         # tfa_dsp.c:3216
        _write_regs_prof(a, prof)                       # tfa_dsp.c:3220
        _apply_overrides(a, overrides)
        # tfa98xx_factory_trimmer: no-op for 9873
        _set_state_init_cf(a, clock_timeout_s)          # tfa_dsp.c:3233
        # [ko] no key2/key1 lock here
        # tfa_cf_enabled(): probus -> ext_dsp(-1) != 0 -> true; ext_dsp == -1 -> tfaRunStartDSP
        _start_dsp(a, dev, vendor_cf_writes)            # tfa_dsp.c:3040-3043
        log("   tfaRunSpeakerBoost: record profile/vstep  (tfa_dsp.c:3012-3013)")
        _set_swprof_vstep(a, pidx, 0)
    else:
        log("  tfaRunSpeakerBoost: warm start (MANSCONF=1), startup skipped  (tfa_dsp.c:3007)")
        _apply_overrides(a, overrides)
    # set_osc_powerdown(0): no-op for 9873
    _set_state_operating(a)                             # tfa_dsp.c:3473
    # active profile == next profile -> no tfaContWriteProfile; not standby
    a.get_bf(TFA2_BF_CFE)                               # tfa_dsp.c:3496 (vstep unchanged -> nothing)
    a.get_bf(PWDN)                                      # tfa_set_filters: no Filter items
    log("   tfa_dev_start tail: record profile/vstep  (tfa_dsp.c:3507-3508)")
    _set_swprof_vstep(a, pidx, vstep)

    # ---- tfa98xx_dsp_init: once all amps started -> UNMUTE (tfa98xx.c:2325) ----
    log("  -- tfa_dev_set_state(UNMUTE)  (tfa98xx.c:2325 -> tfa_dsp.c:4232) --")
    _set_mute(a, False, "unmute")

    if wait_operating:
        log("  -- [tom-os check, not in the driver] wait for MANSTATE=9 operating --")
        st = {}

        def _op():
            st["ms"] = a.get_bf(MANSTATE)
            return st["ms"] == 9
        if not a.poll(_op, operating_timeout_s, 0.005):
            ms = st.get("ms", -1)
            raise TfaError("operating", "manager stuck in state %d (%s) after %.0f ms. %s" % (
                ms, MANSTATE_NAMES.get(ms, "?"), operating_timeout_s * 1000, a.status_text()))
        log("      MANSTATE=9 operating; %s" % a.status_text())
    log("=== 0x%02x started: %d register writes ===" % (addr, len(a.writes)))
    return a.writes


def stop(read, write, addr, log=print, sleep=time.sleep):
    """tfa_dev_stop (tfa_dsp.c:3529) as called from tfa98xx_mute(mute) (tfa98xx.c:2607)."""
    a = _Amp(read, write, addr, log, sleep=sleep)
    log("=== TFA9873 @0x%02x stop: tfa_dev_stop  (tfa_dsp.c:3529) ===" % addr)
    # amp_idle_not lookup -> 0xffff for 0x73 -> skipped
    # tfaRunMute: family 1 only -> nothing for a 9873 (tfa_dsp.c:3282)
    # set_osc_powerdown(1): no-op
    _powerdown(a, True, "power down (tfa_dsp.c:3553)")
    # aec_output(0): family 1 only.  probus -> no wait for MANSTATE < 4 ([ko]).
    return a.writes


# ---------------------------------------------------------------------------
# Fake chip for dry runs
# ---------------------------------------------------------------------------
class FakeTFA9873(object):
    """Register file with just enough behaviour for start()/stop() to run.

    POR values come from the //POR= comments in tfa9873_specific (rev B0) where known;
    everything else starts at 0 except reg 0x00 = 0x0001 (PWDN=1, assumed) and REV.
    Clocks/PLL report locked as soon as PWDN=0; MANSTATE follows PWDN/MANSCONF/AMPE.
    """
    POR = {0x00: 0x0001, 0x02: 0x0008, 0x03: 0x0B73, 0x61: 0x0182, 0x63: 0x055A,
           0x6F: 0x00A5, 0x70: 0x23FB, 0x71: 0x007E, 0x73: 0x0107, 0x83: 0x0799,
           0x85: 0x0382, 0xD5: 0x014D, 0xFB: 0x00C3}

    def __init__(self, rev=0x0B73, clocks=True):
        self.rev, self.clocks = rev, clocks
        self.regs = {}
        self._por()

    def _por(self):
        self.regs = dict(self.POR)
        self.regs[0x03] = self.rev

    def read(self, addr, reg):
        r = self.regs
        pwdn = r.get(0x00, 0) & 1
        mansconf = (r.get(0x01, 0) >> 2) & 1
        ampe = (r.get(0x00, 0) >> 3) & 1
        clk = self.clocks and not pwdn
        if reg == 0x10:
            return (0x0001 | (0x40 if clk else 0))                    # VDDS, CLKS
        if reg == 0x11:
            v = 0
            if clk:
                v |= (1 << 6) | (1 << 15)                              # PLLS, AREFS
                if ampe and mansconf:
                    v |= (1 << 13) | (1 << 14)                         # SWS, AMPS
            return v
        if reg == 0x14:
            if pwdn:
                ms = 0
            elif not mansconf:
                ms = 1
            elif not clk:
                ms = 2
            elif not ampe:
                ms = 6
            else:
                ms = 9
            return ms << 3
        return r.get(reg, 0)

    def write(self, addr, reg, val):
        if reg == 0x00 and val & 0x0002:                                # I2CR: reset, auto clear
            self._por()
            return
        self.regs[reg] = val & 0xFFFF


def _dry_run(cnt):
    for addr in [d.addr for d in cnt.devices]:
        fake = FakeTFA9873()
        print("")
        start(fake.read, fake.write, addr, "speaker", container=cnt, sleep=lambda s: None)
        print("")
        stop(fake.read, fake.write, addr, sleep=lambda s: None)


if __name__ == "__main__":
    path = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_CNT
    with open(path, "rb") as f:
        c = parse_container(f.read())
    print("##### container dump: %s" % path)
    dump_container(c)
    print("")
    print("##### dry run against a fake register file (REV 0x0b73, clocks present)")
    _dry_run(c)
