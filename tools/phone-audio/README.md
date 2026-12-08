# Speaker bring-up on the Nothing Phone (3a), from the Mac

Python scripts that drove the phone's speakers over the USB cable, with
the phone booted from `make phone-debug` (see `tools/phone_debug.py`).
They are a working record for the Rust driver still to be written, not
part of tom-os itself.

What they do, in order:

1. `adsp.py`: starts the audio DSP (ADSP) through the secure monitor
   (PAS 1, with its device-tree firmware 0x24 first).
2. `glink.py`, `qrtr.py`: GLINK channels over SMEM; QRTR on IPCRTR.
3. `daemon.py`: holds the session, answers the DSP as pd-mapper, and
   starts the audio PD over FastRPC (`audiopd.py`, INIT_CREATE_STATIC
   with a hyp-assigned remote heap). `cmd.py` sends it Python to run.
4. `gpr.py`: AudioReach GPR/APM packets: a graph from shared memory to
   Primary MI2S RX (48 kHz, 2 channels, 32 bit, data on line 1 = GPIO 17).
5. `pins.py`, `tfa9873.py`: I2C by hand on GPIO 59/60, and the start of
   the two TFA9873 amplifiers (0x34, 0x35) from the phone's own
   `tfa98xx.cnt`.
6. `keys.py`: the volume buttons over SPMI.

State: a tone was heard from the phone's speaker (amplifier 0x34; 0x35
not yet switched on); volume up was read, volume down untested after a
fix (RESIN is bit 6 on this PMIC).

Firmware, the amplifier container and session state are read from
`build/audio-bringup/` (ignored by git). They come from the phone's own
partitions and are not redistributed here.
