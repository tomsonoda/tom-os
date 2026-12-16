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
- **Limits (set by memory, not by the model):** a conversation of 32768
  tokens and answers of 16384 tokens. What attention remembers of each
  token (keys and values, in 16 bits, as llama.cpp does: 26,880 bytes a
  token) is kept outside the 2 GiB heap, in memory the experts would
  otherwise have (about 840 MiB). 102400 tokens were tried and tom-os fell
  while an app was written: the experts had been given five eighths of the
  heap to make up for it, and the rest of the system no longer fitted.
  The agent shortens a conversation that gets near the limit by itself, an
  answer that was cut off keeps the lines it wrote, and corrections are
  made with `edit_file` instead of writing a file again.
- **Not reading a long conversation again:** the recurrent layers cannot
  forget the last tokens, so a prompt that differs from what was read even
  in one token used to be read again from the end of the system message
  (20000 tokens are half an hour). The engine now keeps a mark at the start
  of each prompt's last message (the recurrent layers' state, about 60 MiB;
  attention is cut back to it) and goes back there instead. The review of a
  new program is asked at the end of the conversation of the work, not in
  one of its own, and the model then goes back to the mark.
- **No time limit while it works:** an answer is given up on only when no
  token (or piece of the prompt) has come for five minutes; a long program
  takes more than an hour.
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
| Gemma 4 E4B (4.5B effective) | At most 3.1 GB (from the file's tensors; the output table alone is 0.55 GB); 5.4 GB in all, fits in memory | Slower (estimate); nothing read from flash |
| Gemma 4 26B A4B (4B active) | About 2.8 GB (1.9 GB always, and 8 of 128 experts); 17 GB on flash | Slower (estimate); experts read from flash as now |
| Nanbeige4.3-3B | About 4.3 GB: its 22 layers are gone through twice | About half as fast (estimate); about 180 KB kept per token of conversation, 7 times as much |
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
- **The first experts in 4 bits mattered; more of them did not** (below):
  the same request ("make a calculator") gave 88 lines without drawn keys
  with all experts in 2 bits and 187 lines with the usual layout with the
  2000 most used in 4 bits (one run each on a Mac).
- **No other model wrote better apps** when the same requests were given
  to each (below). Each would also need its own engine (other layers,
  quantisation and tokenizer). No small Qwen 3.8 model for code was found.
- A vision part is not what makes the model large: it is a separate file
  and is not on the phone.

Sources: the files measured were bartowski's `google_gemma-4-E4B-it-GGUF`,
`google_gemma-4-26B-A4B-it-GGUF` and a GGUF of Nanbeige4.3-3B (all Q4_K_M).
[Gemma 4 model card](https://ai.google.dev/gemma/docs/core/model_card_4),
[Gemma 4 E4B architecture (Sebastian Raschka)](https://sebastianraschka.com/llm-architecture-gallery/models/gemma-4-e4b/),
[Qwen3.8-Flash-Next model card](https://huggingface.co/qwen/qwen3.8-flash-next),
[Qwen3.8-27B announcement](https://www.alibabacloud.com/blog/alibaba-unveils-qwen3-8-27b_603463).

## The same requests, written by each

Six requests ("make a calculator", "make a super mario like game", "make a
breakout", "make a snake game", "make a tic-tac-toe game for two players",
and a notepad asked for in Japanese), each with the agent's description
and tools as they were at commit 3015c19, the first answer only, written
without chance (the most likely token every time), at most 4096 tokens.
Qwen4 with tom-os's own engine on a Mac (the same output as the phone's,
bit for bit, in the phone's configuration), the others with llama.cpp from
4-bit files (Q4_K_M). The programs were then read with the names of their
makers hidden and sorted into: works or has small flaws / a central part
is wrong / broken (does not load, stops with an error, or cannot do its
task). One program for each cell: small differences mean nothing.

| Model | Works or small flaws | A central part wrong | Broken |
|---|---|---|---|
| Qwen4-35B-A3B, 1838 experts in 4 bits (the phone) | 3 | 1 | 2 |
| the same, 4000 experts in 4 bits | 2 | 3 | 1 |
| the same, 6000 experts in 4 bits | 2 | 1 | 3 |
| the same, all 10240 experts in 4 bits | 3 | 0 | 3 |
| Gemma 4 26B A4B | 3 | 2 | 1 |
| Gemma 4 E4B | 0 | 1 | 5 |

- **More experts in 4 bits did not help.** All of them in 4 bits would
  take about 30 GB of flash and cost speed, for the same number of apps
  that work.
- **Gemma 4 26B A4B was about as good as Qwen4**, with shorter programs
  (75 to 125 lines against 107 to 234); **Gemma 4 E4B was not**: other
  languages' syntax (`[1, 2]` for a table, `a ? b : c`) and functions used
  before they were defined.
- **Nanbeige4.3-3B** was given two of the requests (the calculator and the
  platform game), in 4 and in 8 bits, without and with thinking: all eight
  programs failed to load (`+=`, `continue`, the description's `[color]`
  copied into a call), and with thinking it used 8000 tokens before
  writing anything.
- **What all of them failed at was a matter of the parts, not of the
  model:** no notepad could take text, because nothing in the description
  let an app that draws ask for text; and games began again under the
  finger that had ended them. `ui.input` and `ui.message` were added for
  these: the next notepad Qwen4 wrote took text and saved it.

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
