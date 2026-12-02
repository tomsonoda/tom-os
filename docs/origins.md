# Where things come from

tom-os is under the GNU General Public License, version 2 only (`LICENSE`),
except for the parts named here.

| Part | Origin | Terms |
|---|---|---|
| `third_party/remedy-lua` | RemedyLua 0.1.2 by Ahmi Darrow, changed (see its README) | MIT or Apache-2.0; used here under MIT |
| the `hashbrown` and `libm` crates (downloaded by cargo) | the Rust project | MIT or Apache-2.0 / MIT; used here under MIT |
| `rust/assets/font_*.bin` | the Shinonome fonts | public domain |
| the Wi-Fi firmware | the phone's maker | not part of tom-os, see [nothing-phone-3a-firmware.md](nothing-phone-3a-firmware.md) |

## Drivers written with Linux's as the reference

These were written in Rust for tom-os; what to do with the hardware was
learned from the following drivers, among them register addresses, the order
of steps, and the layout of messages. No file was copied.

| File in `rust/src/arch/aarch64/` | Linux driver | Its terms |
|---|---|---|
| `wifi/radio.rs`, `wifi/station.rs` | `drivers/net/wireless/ath/ath11k` (Qualcomm) | BSD-3-Clause-Clear |
| `wifi/wpss.rs` | `qcom_smem`, `smp2p`, `rpmsg/qcom_glink_*`, `net/qrtr`, `qcom_q6v5_pas`, ath11k's `qmi.c` | GPL-2.0 (ath11k: BSD-3-Clause-Clear) |
| `wifi/spmi.rs` | `spmi-pmic-arb`; the device trees of the Fairphone (6) and this phone | GPL-2.0; device trees: see each file |
| `ufs.rs` | `drivers/ufs` | GPL-2.0 |
| `usb.rs` | `drivers/usb/dwc3` | GPL-2.0 |
| `touch.rs`, `qcom.rs` | `spi-geni-qcom`, `gpi`, `pinctrl-milos`, `gcc-milos`, `rpmh-rsc`, `cmd-db`, `arm-smmu`; Nothing's published FocalTech driver | GPL-2.0 |
| `qcom.rs` (`random`) | `drivers/char/hw_random/qcom-rng.c`; the phone's device tree (`qcom,msm-rng`) | GPL-2.0 |

The cryptography in `rust/src/` (`sha256.rs`, `sha512.rs`, `curve25519.rs`,
`cipher.rs`) was written from the standards (FIPS 180-4, RFC 8032, RFC 7748,
RFC 8439, RFC 2104, RFC 5869); no code was copied. `tests/host/curve_vectors.py`
compares it with OpenSSL.

This table was put together from the notes in the source files, not from a
line-by-line comparison. Whether a file counts as derived from its reference
in the sense of the law has not been examined. Version 2 of the GPL was
chosen so that it would not matter for the GPL-2.0 ones. For ath11k, its
terms (`LICENSES/BSD-3-Clause-Clear.txt`) ask that its copyright notice be
kept, so it is at the top of those files.
