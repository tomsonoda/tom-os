# A language model on the phone itself

On the Nothing Phone (3a) tom-os can write apps without any server: the
model runs in the kernel, with an engine written for it in this repository
(`rust/llm`, `rust/src/llm`, `rust/src/arch/aarch64/llm.rs`; Rust, with NEON
and a little inline assembly in the inner loops). This page says what runs
today, what limits it, and which other models were looked at, for whoever
wants to do the same on another phone or with another model. It is
experimental and has run on one phone only.

Figures marked *measured* were taken on the phone (LPDDR4X memory, UFS
storage). Everything else is an estimate from the number of
parameters and has not been run.

## What runs today

- **Model:** Qwen4-35B-A3B (Apache-2.0), a mixture of experts of which about
  3B parameters work on each token, in the 256-expert "Tarkh mobile"
  conversion ([RTorney/Qwen4-35B-A3B-Tarkh-Mobile-GGUF](https://huggingface.co/RTorney/Qwen4-35B-A3B-Tarkh-Mobile-GGUF),
  Apache-2.0): the core in about 4 bits, the experts in 2 bits. The engine
  was inspired by the [Tarkh](https://github.com/RubenTorney/tarkh) project.
- **Where it is:** the 15.4 GiB file is written to the userdata partition
  as it is (no file system). About 6 GiB stay in memory; experts are read
  from flash when a token needs them, and the least recently used ones make
  room (`llm/experts.rs`).
- **A finer copy of what is used most:** 2 bits cost quality (a calculator
  without a Clear key, keys in the wrong order). The experts that are used
  most are also kept in 4 bits (Q4_K, from [ggml-org/Qwen4-35B-A3B-GGUF](https://huggingface.co/ggml-org/Qwen4-35B-A3B-GGUF)),
  in a 3.5 GB file behind the model: 2000 of them take 82% of all uses
  (`tools/llm_fine.py`, `tools/llm_fine_2000.txt`). 1838 fit in the phone's
  memory.
- **Speed (measured):** writing 4.0 to 4.8 tokens per second, reading a
  prompt about 10 tokens per second. The agent's instructions (about 2700
  tokens) take 4 to 5 minutes to read, once: the state after them is kept
  on the partition and found again at the next start.
- **Limits (set by memory, not by the model):** a conversation of 24832
  tokens and answers of 4096 tokens. What attention remembers of each token
  (keys and values) is kept in 16 bits, as llama.cpp does: in 32 bits the
  limit was 14080 tokens.
  The agent shortens a conversation that gets near the limit by itself, an
  answer that was cut off keeps the lines it wrote, and corrections are
  made with `edit_file` instead of writing a file again.
- **Results are the same as on a computer:** `tests/host/llm_run.rs` runs
  the same engine on a Mac or PC and gives the phone's numbers bit for bit
  (with `--cfg host_libm`, and the same number of finer experts:
  `LLM_FINE_N`). That is how most of it was developed.

## What limits the speed

Reading memory on this phone stops at about 14 GB/s, whether one core reads
or eight (DDR already runs at its top frequency; no vote on a bus or clock
changed it). Multiplying by the weights is about 70% of the time of a token
and already goes at that rate. So:

- **Tokens per second ≈ 14 GB/s ÷ the bytes of weights a token reads.**
  Tuning loops further gains nothing; fewer bytes per token do (fewer active
  parameters, fewer bits).
- What did help: the kernel is built for strict alignment, which turned
  16-byte NEON loads into sixteen loads of a byte (3 to 4 times slower per
  core until the loads were written as `ld1` by hand); guessing the next
  tokens from the earlier text and checking several at once (exact, about
  1.5 times faster where text repeats, such as a program written again).
- Reads of experts from flash run at about 600 MB/s and are about a tenth
  of the time of writing, but a large part of reading a long prompt.

## Other models that were looked at

Looked at in December 2026, when the experts were still all in 2 bits and
the apps were poor, to see whether another model would do better in the same
phone.

| Model | Weights read per token (in 4 bits) | On this phone |
|---|---|---|
| **Qwen4-35B-A3B (what runs)** | About 1.7 to 2 GB; 15.4 GiB on flash, about 6 GiB in memory | Measured: 4.0 to 4.8 tok/s writing, about 10 tok/s reading |
| Gemma 4 E4B (4.5B effective) | About 2.5 GB; all of it fits in memory | About as fast (estimate); nothing read from flash; a small model |
| Gemma 4 26B A4B (4B active) | About 2.3 GB; about 15 GB on flash | As fast or a little slower (estimate); experts read from flash as now |
| Gemma 4 12B | About 6.7 GB | About 2 tok/s (estimate): too slow |
| Qwen3.8-Flash-Next (125B, 6B active) | About 3.4 GB | Too large and too slow (below) |
| Qwen3.8-27B | About 15 GB | Does not fit in memory |

Qwen3.8-Flash-Next on flash, from its 125B parameters (the published files
were not checked): about 250 GB in 16 bits, 70 to 78 GB in 4 bits, 35 to
40 GB with 2-bit experts as here; and with about twice the bytes per token,
2 to 2.5 tok/s.

What came of it:

- **No candidate reads fewer bytes per token than Qwen4-35B-A3B**, so none
  would be faster here.
- **Quality was mostly a matter of bits, not of the model:** the same
  request ("make a calculator") gave 88 lines without drawn keys with 2-bit
  experts, 187 lines with the usual layout with the 2000 most used experts
  in 4 bits, 226 lines with all in 4 bits (one run each on a Mac).
- **Gemma 4 E4B and 26B A4B remain worth comparing for quality.** Each
  would need its own engine (other layers, quantisation and tokenizer). A
  comparison of the same requests with llama.cpp on a computer is the cheap
  first step, and has not been made. No figures for code were found for the
  small Gemma 4 models, and no small Qwen 3.8 model for code.
- A vision part is not what makes the model large: it is a separate file
  and is not on the phone.

Sources: [Gemma 4 model card](https://ai.google.dev/gemma/docs/core/model_card_4),
[Gemma 4 E4B architecture (Sebastian Raschka)](https://sebastianraschka.com/llm-architecture-gallery/models/gemma-4-e4b/),
[Qwen3.8-Flash-Next model card](https://huggingface.co/qwen/qwen3.8-flash-next),
[Qwen3.8-27B announcement](https://www.alibabacloud.com/blog/alibaba-unveils-qwen3-8-27b_603463).

## Why not all in assembly

[llm.asm](https://github.com/alesha-pro/llm.asm), which inspired tom-os,
is written in assembly (for a PC with a GPU). Here only the inner loops
are: the speed is set by memory, not by instructions, the same Rust runs on
the phone, a PC and in a browser, and running the same engine on a computer
with equal results is what makes it possible to find mistakes.

## Not there yet

- Putting the model on a phone is done by hand with fastboot (it replaces
  everything in userdata); there is no installer, and the 3.5 GB file of
  finer experts is not published.
- The state after the agent's instructions can be made on a computer and is
  then equal to the phone's own, so the first 4 to 5 minutes could be left
  out; it is not shipped yet.
- The neural processor and the GPU of the phone are not used.
