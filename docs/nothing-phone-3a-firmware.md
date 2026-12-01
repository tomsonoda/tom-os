# The Wi-Fi firmware of the Nothing Phone (3a)

The radio of this phone (a Qualcomm part like the WCN6750) runs a program of
its own, the firmware. It belongs to the phone's maker and its suppliers. It
is **not** in this repository, nor in the image published for download;
without it tom-os runs with its network over the USB cable.

If you own the phone, you can build an image with the firmware from your own
phone for your own use.

**Do not pass on** the files, the pack, or an image with `-wifi` in its name,
and do not commit them: `build/` is ignored by git, keep them there.
`tools/check_public_image.py` is run before an image is published and fails
if one is inside.

## What is needed

From the folder `image/qca6750/` of the phone's modem partition (a FAT file
system):

| File | What it is |
|---|---|
| `wpss.mdt`, `wpss.b00` ... `wpss.b12` | the firmware, in pieces, with the maker's signature (not every number exists) |
| `bdwlan.elf` | data about this phone's radio and antennas |
| `regdb.bin` | which channels are allowed in which country |

Take them from the firmware of the **same build** as the phone has: the
phone's own software checks the signature, and may refuse an older one. The
modem partition is `modem.img` in the maker's firmware for that build. The
README names where firmware is archived.

To get at the files, mount `modem.img` (macOS: `hdiutil attach -readonly
modem.img`; Linux: `sudo mount -o ro,loop modem.img /mnt`) and copy them out.
(Tried with the files of one phone; reading the partition on the phone itself
has not been tried.)

## Building

```sh
python3 tools/phone_firmware.py <folder with the files> build/firmware.pack
make phone FIRMWARE=build/firmware.pack
fastboot boot build/aarch64/tomos-nothing-phone-3a-wifi.img
```

`phone_firmware.py` puts the files one after another behind a table of names
(the format is described in `rust/src/arch/aarch64/wifi/firmware.rs`); the
linker script puts the pack into the kernel's `.firmware` section. With an
empty section, `firmware::present()` is false and `/wifi` says so.

## The country

`COUNTRY` in `rust/src/arch/aarch64/wifi/station.rs` is `JP`. Which channels
may be used, and how strongly, depends on where you are: **set it to your
country before you use the radio anywhere else.** The approval a phone has
for its radio (in Japan 技適) was given for it as it was sold, with the
maker's software. Whether it covers other software is for you to find out.

## How it works

1. `spmi.rs`: the sleep clock (pin 5 of the PMK8550) and a supply. Without
   the clock the firmware stops with an assertion in its receive code.
2. `wpss.rs`: copies the firmware's pieces to the memory set aside for it,
   has the phone's secure software check and start it (the PAS calls), and
   talks to it: SMEM, SMP2P, GLINK, QRTR, then QMI service 69, over which
   `bdwlan.elf` and `regdb.bin` are sent.
3. `radio.rs`: the rings shared with the radio, HTC, the WMI commands and
   events, and Ethernet frames.
4. `station.rs`: the country, scanning, joining (WPA2 with a password; 5 GHz
   tried), addresses. `rust/src/wpa.rs` has the cryptography.

## Other phones

Much is particular to this phone: the addresses of the radio's registers and
of the firmware's memory, the pins for clock and supply, the stream numbers
at the SMMU, the interrupt numbers between processors. The phone's device
tree, which the boot loader passes to the kernel, has most of them, and
Linux's drivers (see [origins.md](origins.md)) show what they are for. A way
to begin is `make phone-debug`: with it, registers can be read and the
firmware can be started from Python over the cable (`tools/phone_debug.py`).
Never read registers of a part whose clock is off, and never write to the
phone's storage: both can stop a phone.
