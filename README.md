# tom-os

A very small bare-metal operating system built for one thing: running an LLM agent.

There are no pre-installed applications. The system boots straight into an agent prompt. Ask for something ("make me a calculator") and the LLM writes the app in Lua on the spot, checks it, and hands it to you to use.

```
tom-os> make a number guessing game
  [write_file] apps/guess/main.lua (612 bytes)
  [run_lua] 58 bytes ... ok
  [launch_app] apps/guess/main.lua
Guess a number from 1 to 100: _
```

tom-os does not use Linux or any other existing kernel. Console, memory management, networking (virtio-net / ARP / IPv4 / TCP / HTTP), JSON, the window system and the agent loop are all written in this repository, in Rust; only the boot code and the thread switch are assembly (about 200 lines for the PC in `arch/x86_64/boot.asm`, about 150 for ARM inside `rust/src/arch/aarch64`). There is no C. Apps run on a Lua 5.4 interpreter written in safe Rust (RemedyLua, in `third_party/remedy-lua`, ported to run without an operating system). The kernel is about 2 MiB and boots instantly.

The project was inspired by [llm.asm](https://github.com/alesha-pro/llm.asm) but goes in a different direction. llm.asm is a chat REPL that runs model inference inside the kernel. tom-os starts with an agent that can use tools and a way to run the apps it creates.

## Status

Runs under QEMU as a PC (x86-64) and as a 64-bit ARM machine (aarch64, QEMU's `virt` machine), and in a web browser (the kernel compiled to WebAssembly; see [In a browser](#in-a-browser)). The ARM version is the first step towards Android devices; it also runs natively on one phone, the Nothing Phone (3a), experimentally (see below).

| Works | Not yet |
|---|---|
| Boot in QEMU, on x86-64 and on aarch64, and talk to the agent | Real Android devices (boot loaders, displays, touch screens and network hardware differ per device) |
| The LLM writes, checks and launches Lua apps | Local inference inside the OS (the LLM is reached over HTTP) |
| Serial and VGA text consoles; Japanese text on screen and Japanese input (romaji, kanji conversion by the LLM) in graphical mode | Other non-ASCII scripts on screen; Japanese on the VGA text screen (text mode) |
| Graphical desktop: a chat-style home screen for the prompt and full-screen apps on top (switched by dragging the bottom bar), or overlapping windows; mouse; apps that draw pixels | GPU acceleration, touch gestures from a trackpad |
| Sound: a synthesizer (tones, melodies, samples) for apps, played by an AC'97 driver (PC version) or on the computer the screen is mirrored to (also from the phone) | The phone's own speakers; recording, sound files (WAV/MP3) |
| Screen size and 2x/3x/4x scaling, at boot or with `/display` | Following the host window size automatically (QEMU scales the picture instead) |
| Several apps running at once, kept apart from each other by the Lua runtime ([Apps from others](#apps-from-others)) | Isolation by the CPU (user mode); sending apps between devices |
| Booting from an ISO (BIOS) | UEFI boot, installing to disk |
| In-memory filesystem; kept across restarts on the Nothing Phone (3a) if chosen when building | Storage on other machines |
| LLM access over plain HTTP, and Claude directly over TLS 1.3 with post-quantum key exchange ([below](#claude-directly-without-a-computer)) | TLS to other servers, IPv6 |

## Requirements

- Rust through [rustup](https://rustup.rs) (on macOS: `brew install rustup`, then `rustup-init`). The build uses the nightly toolchain named in `rust/rust-toolchain.toml`; rustup downloads it on the first `make`.
- `nasm`, `binutils` (the GNU linker) and `make` (Linux), or on macOS:
  `brew install nasm x86_64-elf-binutils qemu`
- No C compiler is needed.
- `qemu-system-x86_64`
- For the ARM version only rustup and `qemu-system-aarch64` are needed (no `nasm`, no binutils).
- Python 3 (for the tests and the host-side gateways)

## Build and test

```sh
make          # builds build/tomos.elf
make test     # boots in QEMU and runs the whole flow against a mock LLM
make iso      # builds build/tomos.iso (CD image, BIOS boot via GRUB)
make test-iso # runs the same test booting from the ISO
```

The ARM version is built and run with `ARCH=aarch64` on every command:

```sh
make ARCH=aarch64          # builds build/aarch64/Image
make ARCH=aarch64 test     # the same tests on QEMU's ARM "virt" machine (no sound test)
make ARCH=aarch64 run      # text mode in this terminal
make ARCH=aarch64 run-gui  # graphical mode in a QEMU window
```

It is the same kernel: only `rust/src/arch/aarch64` (about 1,500 lines) differs from the PC version. The image has the header of a Linux arm64 kernel and can be loaded at any address, so a boot loader that can start Linux can start it. Devices are found through the device tree the boot loader passes. Supported: a PL011 or 16550 serial port, the ARM generic timer, GICv2 or GICv3, virtio devices with memory-mapped registers or on PCI (network, keyboard, tablet), and QEMU's `ramfb` or virtio-gpu for the picture. There is no ISO for ARM.

`DEVICES=pci` (with `ARCH=aarch64`, on `run`, `run-gui` and `test`) starts QEMU with the kind of machine that other virtual machine monitors provide, such as crosvm, which the Android Virtualization Framework uses: GICv3, virtio on PCI, virtio-gpu. All tests pass in that configuration too. tom-os has not yet been run under crosvm or on an Android device; the 16550 serial port is written for crosvm but untested.

Building the ISO also needs `grub-pc-bin`, `xorriso` and `mtools`. A prebuilt ISO can be downloaded from the GitHub Actions runs of this repository (artifact `tomos-iso`).

`make test` does not use a real LLM. `tests/lua_test.py` runs the scripts in `tests/lua` inside tom-os and compares their output with what C Lua 5.4 prints, and checks that an app cannot exhaust memory or ignore `Ctrl-C`. `tests/sound_test.py` records what QEMU plays (its WAV backend) and checks pitches and timing. `tests/gateway_test.py` runs the Claude gateway against a fake, slow Claude (it needs `pip install anthropic`, but no key). `tools/mock_llm.py` returns scripted replies, including tool calls. `tests/boot_test.py` covers text mode (boot, HTTP, app generation, running the app interactively, command history, power-off). `tests/gui_test.py` (windows layout) and `tests/phone_test.py` (full-screen layout) cover graphical mode: they send key presses and absolute mouse movement through QEMU and check pixels in screenshots (switching apps by dragging, the card view, clicks reaching apps, a graphics app reacting to held keys).

## In a browser

The same kernel also builds for WebAssembly, with a web page as its machine: the page's canvas is the screen, its events are the keyboard, pointer and touch screen, and the page carries the requests to the LLM. Nothing is installed and nothing runs on a server; it works on phones too.

```sh
make web        # builds web/tomos.wasm (needs wasm-opt: apt or brew install binaryen)
make run-web    # serves it on http://localhost:8000
make test-web   # drives it in headless Chromium (needs Node.js and Playwright)
```

The files in `web/` are a static site. `.github/workflows/pages.yml` publishes them to GitHub Pages whenever `main` changes, once Pages is switched on for the repository (Settings -> Pages -> Source: "GitHub Actions").

On the first visit the page asks which model writes the apps, before anything else is shown; the gear button changes it later:

- **Demo** (the default): no model. It can show two ready-made apps (type `balls` or `paint`), so that the page shows what tom-os does; it starts nothing else.
- **Claude**: your own Anthropic API key. The page calls the API directly from your browser through the official SDK (loaded from esm.sh); the key is stored only in the browser's local storage. Use a key you are willing to keep in that browser.
- **Another server**: the URL of an OpenAI-compatible chat completions endpoint that allows requests from web pages (for example Ollama started with `OLLAMA_ORIGINS=*`).

Apps, what they save, and what `/set` changed are kept in the browser's storage (IndexedDB) and are there when the page is opened again; `/info` shows how much. They are in that browser on that device only, nothing is sent anywhere. Only one tab at a time keeps things; a second one says that it does not. The browser may still remove them: when its site data is cleared, in a private window, when space is short, or (Safari) after a while without a visit. Other pages of the same site (the same host name) can read them. The gear button has "Erase everything".

The page can be installed like an app: in the browser's menu choose "Add to Home screen" (Android) or "Install" (desktop Chrome and Edge). It then opens without the browser's bars and also starts without a connection (the demo works offline; a real model needs the network).

How it works: WebAssembly has a single call stack and cannot block, while the kernel switches between threads and waits for input. The build is therefore passed through Binaryen's "asyncify", which lets a call out to the page unwind the stack into a buffer and rewind it later; the page (`web/tomos.js`) uses that to switch threads and to give the browser time to deliver events and repaint. The machine layer is `rust/src/arch/wasm32` (about 450 lines). The browser version has no sound yet, text is English, and Japanese is typed with the input method of the browser's own system.

## On an Android phone

Two ways, neither of which needs root:

**In the browser** (any phone): open the published page, or install it as described under [In a browser](#in-a-browser). This is the WebAssembly version.

**The ARM kernel in QEMU, inside Termux**: the real aarch64 kernel, emulated, so slow, but on the phone itself.

1. Install [Termux](https://termux.dev) from F-Droid (the version on Google Play is restricted and may not work).
2. In Termux:

   ```sh
   curl -fLO https://tomsonoda.github.io/tom-os/downloads/android-termux.sh
   sh android-termux.sh          # text mode in the terminal
   sh android-termux.sh gui      # graphical mode
   ```

   The script installs QEMU (`qemu-system-aarch64-headless`, about 100 MB with its dependencies) and Python, downloads the kernel image, and starts it.
3. For graphical mode, install a VNC viewer app (for example AVNC, from F-Droid or Google Play) and connect it to `127.0.0.1:5900` while the script is running. The password is `tomos` (some viewers refuse servers without one; `TOMOS_VNC_PASSWORD` changes it). The screen is upright, like the phone (720x1600 drawn at twice the size); `TOMOS_RES=1024x768 TOMOS_SCALE=1` gives a landscape one.

   Typing: a VNC viewer sends key presses, not text, so the phone keyboard's own input method (Japanese conversion, swiping) does not reach tom-os through it; tom-os's own romaji input method (`Alt+Space`) does. Text typed in the Termux window, where the script runs, goes to the tom-os prompt with the phone's own keyboard, Japanese included, because that window is tom-os's serial console. Android's split screen shows both side by side.

Without further settings the script starts a small stand-in for the LLM on the phone, which needs no key: it echoes what you say and writes a little app when the request contains the word "app". For a real model, run a gateway on a computer in the same network (`python3 tools/claude_gateway.py --bind 0.0.0.0`) and start the script with `TOMOS_LLM=<that computer's IP>:8080`.

The script has been tried on Linux with the same QEMU options, not on a phone: expect the Termux packages or the speed to need adjusting.

**Natively on the Nothing Phone (3a)** (experimental): tom-os instead of Android, started with `fastboot boot`, which installs nothing on the phone (unless the image is made to keep data, see "Storage" below, tom-os writes nothing either): holding the power button until it restarts brings Android back.

What works so far, tried on the phone: tom-os starts and shows its home screen on the phone's own display (it draws into the framebuffer the boot loader leaves on), the touch screen works, and a keyboard on the screen types into the shell and into apps. Dragging scrolls the conversation. The network is the USB cable: the phone appears as a network card (CDC Ethernet) of the computer it is plugged into, so the computer runs the LLM gateway (step 3). Wi-Fi works in an image built with the radio's firmware (below). Apps and settings can outlive a restart (below). The CPU does not sleep between events yet, so the phone gets warm. A band at the bottom of the screen fills up during start-up, and a fatal error shows a red screen with the message, because a phone has no serial port to report on.

1. Unlock the boot loader. This erases everything on the phone. Before doing it, download the firmware matching the phone's current Nothing OS build from the community [Nothing OS Firmware Archive](https://spike0en.github.io/nothing_archive/docs/firmware), to be able to restore the phone later. In Android: Settings -> About phone -> tap the build number 7 times; Settings -> System -> Developer options -> turn on "OEM unlocking" and "USB debugging". Then, with the phone connected to a computer that has the Android platform tools (`brew install android-platform-tools` on a Mac):

   ```sh
   adb reboot bootloader
   fastboot flashing unlock        # confirm on the phone with the volume and power keys
   ```

2. Each time you want to start tom-os (from the phone in fastboot mode: power off, then hold Volume Down and Power):

   ```sh
   curl -fLO https://tomsonoda.github.io/tom-os/downloads/tomos-nothing-phone-3a.img
   fastboot boot tomos-nothing-phone-3a.img
   ```

   `make phone` builds the same image (`build/aarch64/tomos-nothing-phone-3a.img`).

3. With the cable connected, the computer gets the address 10.0.2.2 from the phone (a Mac may ask whether to allow the accessory). Run the gateway there, so that the phone can reach it:

   ```sh
   python3 tools/claude_gateway.py --bind 10.0.2.2
   ```

   `/info` on the phone shows the state of the cable.

4. To go back to Android, hold the power button until the phone restarts. To restore it completely and lock the boot loader again, flash the stock firmware first (see the archive's guides) and only then run `fastboot flashing lock`; locking a phone that is not fully stock can make it unbootable.

Facts this relies on (found to hold on a phone with Nothing OS build B4.1-260928-1204): the boot loader accepts an unsigned image with `fastboot boot`, enters the kernel at EL1 with the MMU off, passes its device tree in `x0`, and leaves the splash screen at `0xe3940000`, 1080x2392, 4 bytes per pixel. To avoid resetting the phone, tom-os maps only the memory the boot loader lists (the firmware's own memory is not in that list) and never touches anything else. `tests/native_phone_test.py` imitates this start in QEMU.

The touch screen (`rust/src/arch/aarch64/touch.rs`) is a FocalTech FT3683G on an SPI bus of the Qualcomm chip. Getting to it takes more than the bus: the controller's two power supplies are switched on through the power controller (RPMh); the firmware has closed the bus's queues to the CPU, so bytes go through the chip's DMA engine for serial engines (GSI); and the unit in front of memory (the SMMU) restarts the phone when a device it has no entry for touches memory, so both the DMA engine and the serial engines get an entry and a translation table that maps two pages for them. The on-screen keyboard is in the window manager and is tested in QEMU (`tests/osk_test.py`, with `osk=1`). Its `stop` key does what Ctrl-C does (ends `/send`, `/receive`, an app, a request to the LLM). Its bottom row has `esc` and the arrows: left and right move in the line, up and down go through the lines typed before. A key stays pressed for as long as the finger is on it, so games see it held (`gfx.key`), and a short tap is never missed.

**Wi-Fi.** The radio's firmware is the phone maker's and is not part of tom-os. To build an image with it for your own phone (do not pass such an image on), take the files of `image/qca6750/` from the modem partition (`modem.img`, a FAT file system) of the firmware that matches the phone, and:

```
python3 tools/phone_firmware.py <directory> build/firmware.pack
make phone FIRMWARE=build/firmware.pack
fastboot boot build/aarch64/tomos-nothing-phone-3a-wifi.img
```

[docs/nothing-phone-3a-firmware.md](docs/nothing-phone-3a-firmware.md) explains the files, how the driver works, and what to change for another country or phone.

On the phone, `/wifi` lists the networks and `/wifi <name>` joins one; it asks for the password. Networks with WPA2 and a password can be used (tried: 5 GHz; not WPA3-only ones, not ones without a password), at the rates of 802.11a/g, and the radio is set up for Japan (`COUNTRY` in `wifi/station.rs`). A lost connection is made again. The LLM gateway then has to be reachable on that network (`/set llm <ip:port>`); tom-os talks plain HTTP to it, and the gateway asks nobody for a password, so let only the phone reach it.

**Showing the screen on a computer** (for a demonstration). On the computer, in the same network as the phone (Wi-Fi, or the USB cable):

```sh
python3 tools/mirror_view.py --phone <the phone's IP>
```

A browser page opens with the phone's screen in a phone frame; `F` or a double click makes it fill the screen. On the phone, `/mirror <the computer's IP>` starts sending, `/mirror off` stops it (it also stops with a restart). Where the finger touches the screen, the page shows a circle, and a ring when it taps. The screen is sent at half size (540x1196) as UDP datagrams to port 7850. The phone keeps a copy of what it sent, so only pixels that really changed go out: a game draws its whole window every frame, but only the ball and the paddle are sent. Every row is sent again within about 3 seconds as well, so a lost datagram is made good.

The sound of the phone's apps plays on the computer as well (the phone itself has no sound driver yet): click the page once, since browsers play sound only after that. It goes as 24 kHz mono, numbered by its place in time, and is played about 0.12 s after it arrives; silence is not sent. While mirroring, `sound.available()` is true on the phone.

Without Wi-Fi, the USB cable does it: there the computer is `10.0.2.2` and the phone `10.0.2.15` (see step 3 above), so run `python3 tools/mirror_view.py --phone 10.0.2.15` and type `/mirror 10.0.2.2` on the phone. `/mirror <ip> <KB/s>` changes how much it may send (1500 KB/s unless told). `/mirror <ip>:<port>` sends to another port (`--udp` of the viewer). The viewer only watches: nothing goes back to the phone. The datagrams are not encrypted, so whoever is in the same network can see the screen too. `tests/mirror_test.py` tries it in QEMU.

**Storage.** Files (apps), what `/set` changed, and the name and key of the Wi-Fi network joined last are saved a second or so after a change; `/info` shows how much. They are in 64 MiB of the phone's storage (UFS) that belong to no partition: blocks 1030144 to 1046527 (of 4096 bytes) of logical unit 4. This was found free on one phone; another one, or another version of its software, may have something there. So at every start tom-os reads the partition table and uses the place only if the table is intact and leaves it free, and the first time only if all of it is blank; otherwise nothing is saved, and a note says why. The only function that writes (`write` in `ufs.rs`) refuses anything outside. Even so it is off unless the image is made with `make phone STORAGE=1` (the kernel argument `storage=1`); use that only on a phone whose contents you can lose. The image published for download does not have it. Two copies are written in turn (`snapshot.rs`), so that the previous one remains if the power goes meanwhile. Nothing is encrypted: whoever can start something of their own on the phone can read the Wi-Fi key. `/wifi forget` removes it and overwrites the old copies; flash memory may keep remains that software cannot reach. Settings are not files, so apps and the LLM do not see them.

The USB port (`usb.rs`) is a DWC3 controller the boot loader leaves powered and stopped; its accesses to memory go through the translation the boot loader set up for it, which lets them through as they are. `make phone-debug` makes an image in which the computer at the other end of the cable can read and write the phone's memory and call its firmware (`debug.rs`, `tools/phone_debug.py`), for writing drivers. Whoever is at the other end of the cable then controls the phone, so it is off in the ordinary image.

**A model on the phone itself.** With a model written to the phone's userdata partition, tom-os writes apps without a server: Qwen4-35B-A3B runs in the kernel with an engine of this repository, at 4 to 5 tokens per second (choose it at the first start, or `/llm`, or `/set llm phone`). How it works, what limits it, and which other models (Gemma 4, Qwen 3.8) were looked at: [docs/phone-llm.md](docs/phone-llm.md).

Running the ARM kernel at full speed needs the Android Virtualization Framework, which only some devices offer for custom virtual machines; the kernel supports that kind of machine (`DEVICES=pci` above) but has not been tried there.

## Running

tom-os calls the LLM over plain HTTP. The server is chosen with the kernel arguments `llm=IP:port` and `model=name` (`LLM=` and `MODEL=` for `make run`). Under QEMU user networking the host is reachable as `10.0.2.2`.

When no model was given at boot and none was chosen before (as on the phone), tom-os asks before the first prompt which one writes the apps: (1) Qwen4-35B-A3B on the phone itself: its model (about 20 GB) is first downloaded on a computer and written to the phone's userdata partition with fastboot ([docs/phone-llm.md](docs/phone-llm.md)), and after that it needs no network or account; (2) Claude, by the Anthropic API directly over TLS ([below](#claude-directly-without-a-computer); it asks for the API key if none is kept: typed, or given by a computer with `/apikey`); (3) an LLM server in the same network that speaks chat completions (llama.cpp, Ollama, LM Studio, or `tools/claude_gateway.py`, which keeps the API key on the computer). The answer is kept with the settings; `/llm` asks again. Where nothing can be kept, it is asked at every start.

For (3) it asks for the server's address and port and then the model's name, as the server lists it (`curl http://<server>/v1/models`). With LM Studio, for example: turn on "Serve on Local Network" in its Developer tab (otherwise it answers only the computer itself), then give the computer's address in the network, such as `192.168.1.20:1234`, and the model's API identifier shown there, such as `qwen/qwen3.8-27b`. Ollama takes a name that `ollama list` shows (and `OLLAMA_HOST=0.0.0.0` to answer the network); llama.cpp (`llama-server --host 0.0.0.0`) takes any name. A phone on Wi-Fi reaches a server in the same network directly, not through the USB cable.

A model other than Claude (the phone's own, or one on a server) gets more help than Claude. Before a new app is written, it is asked for a plan in words: what is on the screen, the state, what each tap does, how a game ends, what is easy to get wrong (`rust/src/prompts/plan.txt`); the plan goes with the request. When the model is done, the program is read once more by the same model in a conversation of its own, as if somebody else had written it (`prompts/review.txt`); what it finds goes back to the model that wrote it, once. A server is asked for answers without thinking (`"reasoning_effort": "none"`: a model that thinks writes the whole program in its thoughts first, and then again), streamed (so only a server that says nothing for ten minutes is given up on, and the status line counts the tokens), and of at most 32000 tokens (so that an answer nobody waits for any more does not keep it busy).

### With Claude

Through a small gateway on the host, the API key stays on the host and never enters the VM. (tom-os can also call Claude itself, with the key on the device: see the next section.)

```sh
pip install anthropic
export ANTHROPIC_API_KEY=...          # or: ant auth login
python3 tools/claude_gateway.py       # listens on 127.0.0.1:8080
```

In another terminal:

```sh
make run-gui      # graphical desktop in a QEMU window
make run          # or: text mode in this terminal
```

The default model is `claude-opus-5-5`. Change it with `--model` and `--effort`.

The gateway prints a line when a request arrives, a progress line every 15 seconds while Claude is writing, and a line when the reply is sent. Writing a whole app can take a minute or two per reply; tom-os shows the seconds that have passed (`thinking... 42 s`). Pressing `Ctrl-C` cancels the request.

The gateway streams Claude's reply and sends tom-os a space every few seconds while it waits, so a long reply never looks like a dead connection. If something fails, tom-os says at which step (connecting, sending the request, waiting for the reply) and the gateway prints the error from the Claude API.

### Claude directly, without a computer

tom-os can call the Messages API at `api.anthropic.com` itself, over TLS, so a phone on Wi-Fi (an iPhone's hotspot, for example) needs no computer:

```
/set llm anthropic         # or choose 2 with /llm
/apikey new                # the key, given by a computer (python3 tools/give_key.py there)
/set key sk-ant-...        # or typed (an API key from console.anthropic.com)
```

Both keep the same key. `/info` shows the settings (only the key's last four characters); `/set llm 10.0.2.2:8080` goes back to a gateway and `/apikey forget` (or `/set key off`) removes the key. Under QEMU the same works with user networking, which reaches the internet.

What the connection uses, and nothing else (`rust/src/tls.rs`): TLS 1.3; the key exchange X25519MLKEM768, in which ML-KEM-768 (FIPS 203) is combined with X25519, so that what is recorded now cannot be decrypted by a quantum computer later, nor if one of the two turns out to be broken; ChaCha20-Poly1305; and the server's key and certificates in RSA, checked up to Google Trust Services' RSA roots (`rust/src/roots.rs`, written by `tools/make_roots.py`). Certificates on elliptic curves of 256 bits (P-256) are refused on purpose: in December 2026 the NSA, CISA and the ONCD advised moving off elliptic curves other than P-384 and P-521 after AI labs reported new results, and did not name RSA; api.anthropic.com offers both kinds, and tom-os asks for RSA. A server that cannot do this is refused rather than met halfway. All of it is written in this repository (`keccak.rs`, `mlkem.rs`, `rsa.rs`, `x509.rs`, `dns.rs`), and checked against OpenSSL by `make test-host`; `make test-host-online` also connects to api.anthropic.com and to `openssl s_server` (OpenSSL 3.5 or later).

Things to know:

- The key is kept in tom-os's settings. With storage (`make phone STORAGE=1`) it is saved on the phone, unencrypted, so anyone who can start their own software on the phone can read it. Use a key of its own with a low spending limit (Console -> Limits), and remove it with `/apikey forget`.
- The phone has no clock. Certificates are then checked against the day the image was built: an expired one is still refused, but not one that is not valid yet.
- Replies are streamed (server-sent events) and put together when complete; the model is `claude-opus-5-5` unless `/set model` names another, with adaptive thinking at medium effort.

### With a local LLM on the host

Servers that speak the chat completions format (with tool calls) over plain HTTP, such as llama.cpp's `llama-server` or Ollama, can be used directly.

```sh
make run LLM=10.0.2.2:11434 MODEL=qwen3     # Ollama example
```

### Other endpoints that require HTTPS

```sh
export RELAY_API_KEY=...
python3 tools/http_relay.py --upstream https://example.com/v1/chat/completions
make run MODEL=<model name>
```

### Using it

There are two modes, chosen at boot:

| | Start with | What you get |
|---|---|---|
| Graphical | `make run-gui`, or the first entry of the ISO menu | A desktop in the QEMU window. The shell is a window; every app opens in its own window. |
| Text | `make run`, `make run-vga`, the second ISO entry, or the kernel argument `gui=0` | One console. An app takes over the console until it exits. |

Graphical mode is used whenever a suitable display is found and `gui=0` is not given.

In both modes the terminal that started QEMU is connected to the shell over the serial port. Quit QEMU with `Ctrl-A` then `X`. `Ctrl-C` goes to tom-os and interrupts a running app or a pending LLM request.

You can write to the agent in any language from that terminal. In graphical mode the screen also shows Japanese, and you can type Japanese in the QEMU window with the built-in input method (below). The VGA text screen of text mode shows ASCII only. The keyboard in the QEMU window uses the US layout.

### Japanese input

The input method of your computer does not reach the QEMU window, so tom-os has its own. It works wherever a line is typed: the prompt, and apps that read text.

| Key | |
|---|---|
| `Option+Space` (Mac) / `Alt+Space`, `Ctrl+Space` | Switch Japanese input on and off. The status bar shows `あ` or `A`. The 変換/無変換/ひらがな keys of a Japanese PC keyboard also work. |
| letters | Romaji become hiragana as you type (`nihongo` → にほんご, `kka` → っか, `n'` / `nn` → ん). `-` `,` `.` `[` `]` become ー 、 。 「 」. |
| `Space` | Convert to kanji. The LLM does the conversion (tom-os has no dictionary), so it takes a moment; press `Space` again for another candidate. |
| `Enter` | Accept. Press `Enter` again to send the line. |
| `Ctrl+K` | Katakana. |
| `Backspace`, `Esc` | Back to the kana / delete. |

Lines that start with `/` are commands and stay in plain letters. The LLM understands hiragana too, so converting is optional when you write to the agent. Typing in the terminal that started QEMU (with your computer's own input method) also works.

The line you type can be edited, at the prompt and in apps that read a line:

| Key | |
|---|---|
| `←` `→` or `Ctrl-B` `Ctrl-F` | Move the cursor |
| `Home` `End` or `Ctrl-A` `Ctrl-E` | Jump to the start or end |
| `Backspace`, `Delete` or `Ctrl-D` | Remove the character before or at the cursor |
| `Ctrl-K`, `Ctrl-U`, `Ctrl-W` | Cut to the end, cut to the start, remove the word before the cursor |
| `↑` `↓` or `Ctrl-P` `Ctrl-N` | Earlier and later lines (at the `tom-os>` prompt) |

In the terminal that started QEMU, `Ctrl-A` is QEMU's own command key: press `Ctrl-A` twice there, or use `Home`. Lines longer than the terminal is wide are not redrawn correctly there while editing; the graphical home screen wraps them properly.

### Sound

tom-os has its own driver for the AC'97 sound card that QEMU emulates; QEMU plays the sound through your computer. The `make` targets add the card:

- macOS: sound goes to the Mac's speakers (CoreAudio) automatically.
- Linux: choose your sound system, for example `make run-gui AUDIO=pa` (PulseAudio or PipeWire) or `AUDIO=alsa`. The default `none` keeps the card but plays nothing.
- By hand: add `-audiodev coreaudio,id=snd -device AC97,audiodev=snd` (or another QEMU audio backend instead of `coreaudio`).

`/info` shows whether a sound card was found. Apps play sound with the `sound` library below; ask the agent for a game "with sound effects" or "that plays a melody".

### Screen size

The graphical desktop starts at 1024x768. Larger screens are available at boot or at any time:

| | At boot | While running |
|---|---|---|
| More room | `make run-gui RES=1920x1080` | `/display 1920x1080` |
| Everything twice as big | `make run-gui RES=2048x1536` | `/display 2048x1536` |
| Choose the scale | `make run-gui RES=2560x1600 SCALE=2` | `/display 2560x1600 2` |

The scale (1 to 4) enlarges everything, so text stays sharp on large or high-resolution displays. Screens of 2048x1200 and larger use scale 2 unless another scale is given. After scaling, at least 800x600 must remain. The kernel arguments are `res=WIDTHxHEIGHT` and `scale=N`, and the ISO menu has entries for the large and wide sizes.

Sizes above 1920x1080 need more video memory than QEMU gives by default. The `make` targets start QEMU with `-vga none -device VGA,vgamem_mb=64`; add the same options when starting QEMU by hand.

On macOS, `make run-gui` also starts QEMU with `-display cocoa,zoom-to-fit=on`, so the picture is enlarged to fill the QEMU window when you resize or maximize it. Scaling by QEMU makes text a little blurry; for the sharpest picture, pick a size with `/display` that matches the window. Override the QEMU display options with `QEMU_DISPLAY=...`.

### The graphical desktop

Graphical mode has two layouts. Switch with `/layout full` and `/layout windows`, or boot with `layout=windows`.

**Full screen (default)**, like a phone. The home screen is the prompt, shown as a chat: your requests appear in bubbles on the right, the agent's answers on the left, and the steps it takes (writing a file, testing it, starting the app) as quiet notes in between. You type in the rounded box at the bottom; `Enter` or the round button sends. Before the first request, the home screen shows a greeting. The mouse wheel or `PageUp` / `PageDown` scroll back through the conversation. Apps open on top of the home screen, one at a time, filling the screen.

- Click the bar at the bottom of the screen, or drag it up, to go back to the home screen (`Alt+H`). Apps keep running.
- In an app, drag the bottom bar sideways to switch to the app that was started before or after it. A short drag springs back. The `<` and `>` at the top and `Alt+Left` / `Alt+Right` do the same.
- On the home screen, click the bottom bar (or the status bar, or press `Alt+Up`) to see the running apps as cards. Drag the row sideways, click a card to open that app, drag a card up or click its `x` to close it. `Esc` goes back.
- `Alt+Q` closes the current app and returns to the home screen; so does an app that finishes. `Alt+Tab` on the home screen opens the first running app.
- Apps that ask for a small canvas are shown enlarged; `gfx.mode()` without a size gives an app the whole screen.

**Windows**: overlapping windows with title bars.

- Click a window to bring it to the front, drag its title bar to move it, click the red box to close an app.
- `Alt+Tab` switches to the next window, `Alt+Q` closes the focused app, `Alt+arrows` move the focused window.

In both layouts:

- On a Mac, `Alt` is the Option key.
- The pointer follows the host's mouse exactly (QEMU's absolute "vmmouse" pointer), so there is nothing to capture or release, and clicks land where you click, also when the QEMU window is zoomed. `/info` shows `absolute pointer` when this works. Without it, tom-os falls back to the PS/2 mouse, which QEMU captures when you click in its window.
- Apps keep running while you type in the shell or wait for the LLM.
- A text app's screen stays after it finishes, so its output can be read; press a key to close it. If an app fails, the error is shown there.

### Screen size

The graphical desktop starts at 1024x768. Larger screens are available at boot or at any time:

| | At boot | While running |
|---|---|---|
| More room | `make run-gui RES=1920x1080` | `/display 1920x1080` |
| Everything twice as big | `make run-gui RES=2048x1536` | `/display 2048x1536` |
| Choose the scale | `make run-gui RES=2560x1600 SCALE=2` | `/display 2560x1600 2` |

The scale (1 to 4) enlarges everything, so text stays sharp on large or high-resolution displays. Screens of 2048x1200 and larger use scale 2 unless another scale is given. After scaling, at least 800x600 must remain. The kernel arguments are `res=WIDTHxHEIGHT` and `scale=N`, and the ISO menu has entries for the large and wide sizes.

Sizes above 1920x1080 need more video memory than QEMU gives by default. The `make` targets start QEMU with `-vga none -device VGA,vgamem_mb=64`; add the same options when starting QEMU by hand.

On macOS, `make run-gui` also starts QEMU with `-display cocoa,zoom-to-fit=on`, so the picture is enlarged to fill the QEMU window when you resize or maximize it. Scaling by QEMU makes text a little blurry; for the sharpest picture, pick a size with `/display` that matches the window. Override the QEMU display options with `QEMU_DISPLAY=...`.

### The desktop (graphical mode)

- Click a window to bring it to the front. Drag its title bar to move it. Click the red box to close an app.
- `Alt+Tab` switches to the next window, `Alt+Q` closes the focused app, `Alt+arrows` move the focused window. On a Mac, `Alt` is the Option key.
- QEMU captures the mouse when you click in its window; the title bar of the QEMU window shows the key combination that releases it.
- Apps keep running while you type in the shell or wait for the LLM.
- A text app's window stays open after it finishes, so its output can be read; press a key to close it. If an app fails, the error is shown in its window.

| Command | What it does |
|---|---|
| (plain text) | Ask the agent |
| `/apps` | List files (an app is `apps/<name>/main.lua`) |
| `/run <name>` | Start an app (graphical mode: on its own screen or window) |
| `/ps` `/kill <id>` | List and stop running apps (graphical mode) |
| `/display <w>x<h> [scale]` | Change the screen size (graphical mode) |
| `/layout full` `/layout windows` | One app at a time, or overlapping windows (graphical mode) |
| `/cat <path>` `/rm <path>` | Show or delete a file |
| `/lua <code>` | Run one line of Lua |
| `/pack <name> [author]` `/install <path>` | Make one file of an app, to pass on; add an app from such a file (asks first). In a browser, `/pack` offers the file to save or share, and `/install` alone lets you choose one |
| `/send <name> [author]` `/receive [address]` | Offer an app to people on the same Wi-Fi for five minutes; fetch one that is offered there (asks first) |
| `/key` | The code of this device's key, with which apps made here are signed when they are passed on |
| `/clear` | Forget the conversation |
| `/info` | Memory, network, storage, the source of random numbers, and LLM settings |
| `/llm` | Choose which model writes the apps: the phone's own, Claude directly, or a server in the network (asked at the first start) |
| `/set llm <IP:port>` `/set model <name>` `/set path <path>` | Change the LLM server and model after boot |
| `/halt` `/reboot` | Power off, reboot |

## Trying it on a Mac (macOS)

tom-os is emulated as an x86-64 machine, so both Apple Silicon and Intel Macs work.

The steps in this section are based on testing with QEMU on Linux. They have not been verified on macOS.

### Build and run from source

The kernel is linked with the GNU linker, which macOS does not have, so install the cross binutils. The Makefile uses them automatically on macOS.

```sh
brew install nasm x86_64-elf-binutils qemu rustup
rustup-init    # once; accept the defaults, then open a new terminal
make
make test      # optional
make run-gui   # graphical desktop; or: make run for text mode in the terminal
```

`make run` loads the kernel directly, so no ISO is needed. `make iso` is not set up for macOS; download the ISO from GitHub Actions as described above if you want one (for UTM, for example).

### QEMU with the ISO

```sh
brew install qemu
qemu-system-x86_64 -m 256M -cdrom tomos.iso -boot d \
  -vga none -device VGA,vgamem_mb=64 -display cocoa,zoom-to-fit=on \
  -audiodev coreaudio,id=snd -device AC97,audiodev=snd \
  -netdev user,id=n0 -device virtio-net-pci,netdev=n0 -serial mon:stdio
```

The ISO menu offers graphical mode (default) and text mode. The terminal is connected to the shell in both.

### UTM

UTM is a virtual machine app for macOS that puts a settings UI on top of QEMU. Create a new machine with "Emulate" and "Other", then set:

- Architecture: x86_64
- Boot: disable UEFI boot (use BIOS)
- Memory: 256 MB or more
- Display: the default card works up to 1920x1080; for larger sizes, add `-device VGA,vgamem_mb=64` under QEMU arguments (and remove the default display device)
- Network: "Emulated VLAN" with a virtio-net-pci card (the default "Shared Network" will not connect)
- CD/DVD: `tomos.iso`

### Running the LLM on the Mac

From inside the VM the Mac is `10.0.2.2`. The default server is port 8080; `/set` changes the server and model after boot.

```sh
# Ollama (needs a model that supports tool calls)
ollama serve
#   tom-os> /set llm 10.0.2.2:11434
#   tom-os> /set model <a model you have pulled>

# LM Studio (start its local server; the model id is listed by
# curl http://localhost:1234/v1/models)
#   tom-os> /set llm 10.0.2.2:1234
#   tom-os> /set model <model id>

# Claude
pip install anthropic && export ANTHROPIC_API_KEY=...
python3 tools/claude_gateway.py
```

### What to check

1. The ISO boots to a prompt
2. Keyboard input works (US layout only; symbols are in different places on other layouts)
3. `/info` shows the network device
4. One chat round trip with the LLM works
5. "Make me a ... app" produces an app, and `/run <name>` starts it
6. In graphical mode: "make a breakout game" opens a playable game full screen; clicks work where you click; clicking the bottom bar goes back to the prompt, and the card view brings the game back
7. Japanese: `Option+Space` shows あ in the status bar; typing `nihongo` and `Space` turns into 日本語
8. Sound: `/info` shows the sound card; `/lua sound.melody("C4 E4 G4 C5")` plays from the Mac's speakers

## How it works

```
+------------------------------------------------------------------+
| shell (rust/src/shell.rs) prompt, / commands                      |
| agent (rust/src/agent.rs) conversation, LLM calls, tool execution |
|   tools: write_file edit_file append_file read_file list_files    |
|          delete_file run_lua (captured, for checks) launch_app    |
| apps  (rust/src/apps.rs)  one thread + terminal + window per app  |
+-------------------------------+----------------------------------+
| Lua 5.4 in Rust (rust/,       | rust/src/http.rs  HTTP/1.1 client |
|  third_party/remedy-lua)      |          tcp.rs   TCP (one        |
|   io / os / tomos / gfx /     |     connection, retransmission)   |
|   sound                       |          net.rs   Ethernet, ARP,  |
| rust/src/fs.rs  in-memory FS  |                   IPv4            |
| rust/src/wm.rs  windows,      |          virtio_net.rs, virtio.rs |
|            focus, compositor  |                   network card    |
| rust/src/gfx.rs  framebuffer, |                                   |
|            fonts, 2D drawing  |                                   |
+-------------------------------+----------------------------------+
| rust/src/console.rs  terminals, keyboard decoding, line editor,   |
|          Japanese input                                           |
|   sched.rs  cooperative threads      mem.rs    heap               |
|   json.rs   JSON                     start.rs  start-up           |
+------------------------------------------------------------------+
| rust/src/arch/  what differs between machines                     |
|   x86_64/   Multiboot, PIC/PIT/RTC, COM1, PS/2, VGA + BGA display,|
|             PCI, AC'97          (+ arch/x86_64/boot.asm)          |
|   wasm32/   the browser: canvas, events, fetch (with web/tomos.js)|
|   aarch64/  device tree, GIC + generic timer, PL011/16550, virtio |
|             (mmio and PCI) keyboard and tablet, ramfb, virtio-gpu |
+------------------------------------------------------------------+
```

- Memory safety: the kernel is Rust, and `unsafe` is confined to the code that touches hardware or raw memory: the machine-specific modules under `rust/src/arch` (port and register access, the interrupt table, boot information, the thread switch, the display and sound hardware), the heap allocator (`mem.rs`), the rings and buffers shared with virtio devices (`virtio.rs`), the framebuffer surface (`gfx.rs`), and a few lines in `sched.rs`, `start.rs` and `rt.rs`. The agent, the shell, HTTP, JSON, TCP/IP, the file system, the window manager, the home screen, the console, app management and the Lua bindings contain no `unsafe` at all. Windows, terminals and threads are named by ids that are never reused, so code that holds a stale one finds nothing instead of touching freed memory.
- The home screen's chat view (`rust/src/home.rs`) reads the shell's ordinary output. Private escape sequences, which terminals ignore, mark what each piece of text is (an answer, a step, an error, the waiting indicator, or something to leave out), so the serial console and the windows layout still show the plain text.
- Single address space. Threads are cooperative: an app gives up the CPU whenever it waits for input, sleeps or shows a frame, and the Lua runtime also yields every few thousand instructions, so a busy app slows the others down but does not stop them (a single call of a library function runs to its end, and those are limited in size).
- All devices are polled; interrupts are only used to wake the CPU from `HLT`, so the system does not spin while idle.
- Graphics use the linear framebuffer of QEMU's standard display adapter (1024x768). The window manager keeps one buffer per window and redraws only the part of the screen that changed. The 8x16 font is read from the VGA adapter at boot.
- Every app run gets a fresh Lua state with a memory limit. `Ctrl-C`, closing the window and time limits stop it, the next time the interpreter looks; a script cannot catch that stop with `pcall`. The interpreter contains no `unsafe` code, so a bug in it cannot corrupt kernel memory the way a bug in a C interpreter could.
- The LLM protocol is chat completions JSON with `tools`. Responses with `Content-Length` and with chunked encoding are both handled.

### API available to apps

In addition to Lua's `string`, `table`, `math`, `utf8` and `coroutine`:

- `io.write` `io.read` `io.lines` `io.open` (the app's own files: paths start in its folder)
- `os.time` `os.date` `os.clock` `os.remove` `os.rename` `os.exit`
- `tomos.cls()` `tomos.getkey([timeout_ms])` `tomos.sleep(ms)` `tomos.readline([prompt])` `tomos.time_ms()` `tomos.files()` `tomos.read_file(path)` `tomos.write_file(path, data)`
- `require('name')` (looks for `name.lua` and `lib/name.lua` in the app's folder)
- Text screen control through ANSI escape sequences (colors, cursor movement, clearing)

Sound (when `sound.available()` is true). Every call except `wait` returns at once, and sounds mix:

- `sound.tone(hz, ms [, wave, volume])`: waves `"square"` (default), `"sine"`, `"triangle"`, `"saw"`, `"noise"`; volume 0..1
- `sound.note("C5", ms [, wave, volume])`, `sound.melody("C4:200 E4 G4:400 R:100 C5" [, default_ms [, wave, volume]])` (`R` is a rest, `#` and `b` raise and lower)
- `sound.play(samples, rate [, volume])` plays a table of numbers between -1 and 1
- `sound.beep()`, `sound.stop()`, `sound.playing()`, `sound.wait()`
- `sound.freq(note)`: the exact frequency of a note, by name (`"C#5"`, `"Eb3"`) or MIDI number (60 is middle C, 69 is A4 at 440 Hz)
- The wave `'piano'` is a struck note: a tone and its octaves, fading to half every 0.35 s. Only octaves, so that a phone's small speaker, which loses low tones, still plays the same note (a third overtone, a fifth higher, would be heard instead). Sums of loud voices are squeezed rather than cut flat.

Graphics (graphical mode only; `tomos.gui` tells an app whether it is available):

- `gfx.mode([title])` turns the app's screen into a pixel canvas as large as possible; `gfx.mode(width, height [, title])` asks for a size (small canvases are shown enlarged in full-screen layout)
- `gfx.clear([color])` `gfx.rect(x, y, w, h, color)` `gfx.box(x, y, w, h, color)` `gfx.line(x1, y1, x2, y2, color)` `gfx.circle(x, y, r, color [, filled])` `gfx.pixel(x, y, color)` `gfx.text(x, y, string, color [, scale])`
- `gfx.landscape([title])` is `gfx.mode` for the phone held sideways: the canvas is wider than tall (W is the screen's long side) and shown turned a quarter, with touches turned to match. On a screen that is itself wide it is an ordinary wide canvas.
- `gfx.flip([fps])` shows the frame and waits for the next one (60 per second by default)
- `gfx.key(name)` is true while a key is held (`'left'`, `'space'`, `'a'`, ...); `gfx.mouse()` returns x, y and the two buttons in canvas coordinates (a short click counts as down for at least one call)
- `gfx.rgb(r, g, b)` `gfx.size()`; colors are integers `0xRRGGBB`

Ready-made parts (graphical mode; written in Lua, `rust/src/prelude/kit.lua`). They are what a small model gets wrong most often when it writes them itself:

- `ui.button(x, y, w, h, text [, color])` draws a button and returns true once when it is pressed; `ui.held(...)` is true while it is held; `ui.label(x, y, w, h, text [, color, scale])` centres text. They are drawn at `gfx.flip`, on top, whenever in the frame they were called.
- `ui.input(x, y, w, h, text [, hint])` is a box of text the user can change: a tap on it brings the on-screen keyboard and a box with the line over the app (the same line editor as the shell's, Japanese input included), and the new text is returned. It is `tomos.readline(hint, text)`, which now works in apps that draw.
- `ui.message(text, button)` is a panel with one button for the end of a game; true once, for a new touch.
- `gfx.touches()` returns every finger on the app as a list of `{x = , y = }` (the phone's touch screen tells ten apart); `ui.button`, `ui.held` and `ui.pad` go by all of them, so two thumbs work on a game pad and chords on a piano. `gfx.mouse()` and the system's own gestures follow the finger that came down first.
- `ui.pad()` draws a game pad along the bottom (`ui.pad_height` pixels) and returns `{left, right, jump, jumped}`; one finger is enough, and the arrow keys and space do the same.
- `ui.gamepad(kinds)` draws a game controller laid out as on a console (`ui.gamepad_height` pixels): a cross of arrows on the left, round buttons A and B on the right, each showing the picture `kinds` gives (`{ up = ":turn", a = ":drop" }`, `false` where nothing is). It returns what is held, `.pressed` (the frame each is pressed) and `.again` (pressed, then repeated while held); `kinds.hint` makes buttons glow until they are tried.
- `ui.stick(cx, cy, r)` is an analog stick for 3D games (x, y from -1 to 1), and `g3d.follow(x, y, z, yaw)` a camera behind and above a character.
- `game.hit(a, b)`: whether two boxes (`x, y, w, h`) overlap. `game.move(o, dx, dy, solids)` moves a box and stops it at what is solid (a list of boxes, or a function of a point), setting `o.on_ground`, `o.hit_head`, `o.hit_wall`.

Apps to start from: when the first request names a kind of app or game there is one for, the agent puts a whole working program of that kind after it, for the model to change rather than write from nothing (`rust/src/prompts/recipes/`, chosen by the words in `index.txt`). There are 27: a piano (on the phone held sideways, as many keys as fit, chords with several fingers), and one for each kind of screen that Famicom games have (all 1,052 of them were sorted; see `docs/game-screens.md`): a level wider than the screen seen from the side, a map larger than the screen in every direction with menu battles, rooms seen from above, a road going into the distance, a dungeon seen with one's own eyes, shooters, fights, puzzles, strategy on a map, an adventure in pictures and words, sports, cards, a slot machine, pinball, a rhythm game, and the calculator, list, board game and pong from before. A request that names a game ("クロノトリガーみたいなRPG") gets what tom-os knows of its kind of play, from 13,365 games of the Famicom, Game Boy, PlayStation 1 to 5, Wii and Switch (its screen, scrolling, scenes and play; `docs/game-screens.md`), for an original game of that kind, and the app to start from that the kind has. A program with a camera (a name like `cam` or `scroll`) draws its world beyond the screen's edges, and the test run takes that as meant.

```lua
gfx.mode(640, 480, "Demo")
local x = 320
while not gfx.key("escape") do
  if gfx.key("left") then x = x - 4 end
  if gfx.key("right") then x = x + 4 end
  gfx.clear(0x101830)
  gfx.rect(x - 40, 440, 80, 10, 0xFFFFFF)
  gfx.text(10, 10, "arrows move, escape quits", 0xFFE040)
  gfx.flip()
end
```

## Apps from others

An app somebody gave you should not be able to do more than be a good or a bad app. What tom-os does for that:

- **Files.** An app's program is in `apps/<name>/` and what it keeps in `data/<name>/`. An app sees only these two, as one folder, and can change only the second. Every path goes through `rust/src/vault.rs`, which refuses what is not plain (`..`, empty parts, control characters) instead of repairing it.
- **What there is no function for.** Network, the LLM, settings, the Wi-Fi key, other apps, starting programs, native code. `load` takes source text only.
- **Limits.** 1 MiB and 64 files of data per app, 512 KiB and 64 files of program, 16 MiB in all; 12 to 64 MiB of memory per running app; 32 open files; sounds of at most a minute.
- **Looks.** The status bar begins with the name the kernel knows the app by, and says `(received)` for one that came with `/install`. An app can paint anything below the bar, including something that looks like the home screen: type passwords only when the bar says `tom-os`.
- **Passing on.** Only the program is passed on, never what the app has kept. With `/send` a device answers questions from its own network, and with `/receive` another one asks; the port (UDP 7843) is open only while one of the two runs, and nothing can be pushed onto a device. Each question carries new ML-KEM-768 and X25519 keys, the answer a ciphertext for the first and an X25519 key, and what is passed on is encrypted (ChaCha20) and checked (HMAC-SHA256) with keys made from both secrets (`rust/src/pass.rs`): the same combination as the TLS connection to Claude, so that a recording made now cannot be decrypted by a quantum computer later. Others on the network can still see that something was passed on, between which devices, and about how big it was, and they can offer apps of their own. Both screens show a code that follows from the contents and from both keys: compare them before answering `y`. If somebody stands in between, the two codes differ. The code says that it is the app your friend means; it does not say who wrote it or that it is harmless (that is what the isolation is for). Networks that keep devices apart (guest Wi-Fi, schools, shops) do not let this through; pass on a file then.
- **Signatures.** Each device makes a signing key the first time it needs one: an ML-DSA-87 key (FIPS 204, which a quantum computer cannot forge; `rust/src/mldsa.rs`) and an Ed25519 key beside it, and an app is signed with both (`rust/src/package.rs`). Apps signed by older versions with Ed25519 alone are still checked and shown as signed with an "old Ed25519 key"; they update only apps that came with that same old key, and a device that had such a key keeps it inside its new one (its code changes). The key is made from the device's source of random numbers (`/info` names it: the CPU, the phone's random number generator, the browser, or a virtual machine's entropy device; without one, no key is made and nothing is passed on over the network). Apps made or changed on a device are signed with its key when they are packed; an app passed on unchanged keeps its author's signature. When adding an app, tom-os shows the code of the key it was signed with and which apps here came with the same key; an app whose signature is not right is refused. A newer version (a higher `version`) of an app that came with the same key replaces its program and keeps what it has kept. `/key` shows a device's own code, for friends to compare once. The key is kept with the settings (on the phone only with `STORAGE=1`, in a browser in its storage); without storage, a restart makes another key. A signature shows that the app comes from the device with that key, not who that is or that the app is harmless.
- **The model** sees programs (not data) and can write to `apps/` only. What comes from a received app is marked as data for it, and from then on until `/clear` you are asked before the model writes, deletes or starts anything.
- **Packages** (`/pack`, `rust/src/package.rs`) carry the program and never the data. A package has a SHA-256 check value, which finds damage and identifies the program, and the signature described above. An author can ask that an app not be passed on (`share`), which `/pack` respects; nothing can enforce that on a device its owner controls.

[docs/marketplace.md](docs/marketplace.md) has what selling apps would need.

`tests/isolation_test.py` tries to get around this. What it does not protect from: bugs in the Lua interpreter or the kernel, an app that is slow on purpose, and an app that shows you something untrue.

## Limitations

- Apps are kept apart by the Lua runtime and the kernel's checks, not by the CPU: there is no user mode or memory protection, so a bug in either could let an app out.
- Files live in memory and are lost on reboot, except on the Nothing Phone (3a) with an image made with `STORAGE=1`, where they are saved (the conversation is not).
- The IP address is static (default `10.0.2.15`, gateway `10.0.2.2`; change with the kernel arguments `ip=`, `gw=`, `mask=`).
- The conversation history is never trimmed. Use `/clear` when it gets long.
- The ARM version has no sound, and runs only on QEMU's `virt` machine and the Nothing Phone (3a) (not tried on other virtual machine monitors).
- Booting on real PC hardware has not been tested. virtio-net is the only network driver, and graphical mode needs the display interface of QEMU's standard VGA adapter.
- The mode is chosen at boot; switching between graphical and text mode needs a reboot.
- Windows cannot be resized by the user, and the screen size does not follow the host window by itself (QEMU scales the picture; `/display` changes the real size).

## Possible next steps

1. Persistent storage (virtio-blk) so apps survive a reboot
2. Streaming display of LLM responses
3. Local inference inside the kernel with a small model
4. Android devices: the ARM version supports the devices that Android's virtual machine framework (crosvm) offers; next is trying it on a device that allows custom virtual machines, and packaging it as an app
5. Other scripts on screen (a larger Unicode font), keyboard layouts other than US, a local kana-kanji dictionary
6. Images, sound files, and a richer widget set for apps
7. Sending apps to devices nearby; isolation by the CPU (user mode, memory protection)

## License

tom-os is free software under the GNU General Public License, version 2 only ([LICENSE](LICENSE)), except for the parts below; [docs/origins.md](docs/origins.md) says where things come from.

Apps are their authors': a program that runs on tom-os by using what is described under "API available to apps" is not considered a work derived from tom-os, and may be under any terms, also sold. (This says how the license is meant by tom-os's author; it does not change the license of tom-os itself or of the parts of others.)

`third_party/remedy-lua` is RemedyLua 0.1.2 by Ahmi Darrow, licensed MIT OR Apache-2.0, with the changes described in `third_party/remedy-lua/README.md`. It depends on the `hashbrown` (MIT OR Apache-2.0) and `libm` (MIT) crates, which cargo downloads.

`rust/assets/font_ja.bin` is converted by `tools/make_font.py` from the Shinonome (東雲) 16-dot gothic font (`shnmk16`, Debian package `xfonts-shinonome`), which its authors placed in the public domain.
