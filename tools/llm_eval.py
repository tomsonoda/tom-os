#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Has the phone's model write the same twelve apps and tries each one: the
way to tell whether a change to the model's files, the engine, the agent's
description or the ready-made parts made the apps better or worse. One
program for each request says little (the model writes without chance, so
a small change anywhere gives another program): look at all twelve.

  llm_eval.py write OUT [--fine N] [--only calc,snake] [--tokens 4096]
      Writes OUT/<request>.lua with the engine on this computer in the
      phone's configuration (the same output as the phone's, bit for bit)
      and the agent's description and tools as they are in this tree: the
      first answer only. Then tries them (below).
  llm_eval.py try OUT
      Tries OUT/*.lua as the agent does when a program is written (read
      through, then a test run in QEMU) and prints what was found.
  llm_eval.py blind TO NAME=OUT [NAME=OUT ...]
      Copies the programs of several runs to TO under letters, shuffled
      for each request, with TO/key.json: to have them read by somebody
      (or a model) who does not know which is which.

Needs build/llm_run_libm (tests/host/llm_run.rs built with --cfg host
--cfg host_libm, see docs/phone-llm.md), the model in build/llm/model and,
to try, the kernel (`make`) and QEMU."""
import json
import os
import random
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MODEL = os.path.join(ROOT, "build/llm/model/qwen4-256e-padded.gguf")
FINE = os.path.join(ROOT, "build/llm/model/fine2000.bin")
RUN = os.path.join(ROOT, "build/llm_run_libm")
PROMPTS = os.path.join(ROOT, "rust/src/prompts")
GRAPHICAL = "\n\nGraphical mode is ON: gfx is available and apps run in windows.\n\n"

REQUESTS = {
    "calc": "make a calculator",
    "mario": "make a super mario like game",
    "breakout": "make a breakout",
    "snake": "make a snake game",
    "ttt": "make a tic-tac-toe game for two players",
    "memo": "日本語でメモ帳アプリを作ってください",
    "piano": "make a piano",
    "stopwatch": "make a stopwatch",
    "todo": "make a to-do list",
    "paint": "make a drawing app",
    "pairs": "make a memory card game",
    "pong": "make a pong game for two players",
}
PARTS = ["ui.button", "ui.held", "ui.label", "ui.input", "ui.message", "ui.pad", "game.move", "game.hit", "gfx.touches"]


RECIPE_HEAD = "\n\nAn app of this kind that works on this machine, to start from: keep what fits, and change and add what the request needs.\n```lua\n"


def recipe(text):
    """The recipe the agent adds to a request (rust/src/agent.rs, `recipe`)."""
    there = os.path.join(PROMPTS, "recipes")
    for line in open(os.path.join(there, "index.txt"), encoding="utf-8"):
        name, _, words = line.partition(":")
        if any(all(p.replace("_", " ") in text.lower() for p in w.split("+")) for w in words.split()):
            return RECIPE_HEAD + open(os.path.join(there, name + ".lua"), encoding="utf-8").read() + "```"
    return ""


def request(text):
    """What the agent on the phone sends for a first request."""
    read = lambda name: open(os.path.join(PROMPTS, name), encoding="utf-8").read()
    if "--no-recipes" not in sys.argv:
        text += recipe(text)
    system = read("system.txt").rstrip("\n") + GRAPHICAL + read("phone.txt").strip()
    asked = {"model": "default", "stream": False, "tools": json.loads(read("tools.json")),
             "messages": [{"role": "system", "content": system}, {"role": "user", "content": text}]}
    if "--effort" in sys.argv:
        asked["reasoning_effort"] = sys.argv[sys.argv.index("--effort") + 1]
    return asked


def program(raw):
    """The file's contents in the answer's first write_file call, and
    whether the answer ended before the call did."""
    raw = raw.split("</think>", 1)[-1]
    m = re.search(r"<parameter=content>\n(.*?)(\n</parameter>|\Z)", raw, re.S)
    return (m.group(1) + "\n", not m.group(2)) if m else (None, False)


def write(out, fine, only, tokens):
    os.makedirs(out, exist_ok=True)
    env = dict(os.environ, LLM_FINE_FILE=FINE, LLM_FINE_N=str(fine))
    if fine == 0:
        del env["LLM_FINE_FILE"], env["LLM_FINE_N"]
    # --sample "temperature,top_k,top_p,presence,repeat,window,seed"; --think-t: the temperature of the thoughts
    for flag, name in (("--sample", "LLM_SAMPLE"), ("--think-t", "LLM_THINK_T")):
        if flag in sys.argv:
            env[name] = sys.argv[sys.argv.index(flag) + 1]
    summary = {}
    for name, text in REQUESTS.items():
        if only and name not in only:
            continue
        req = os.path.join(out, name + ".request.json")
        json.dump(request(text), open(req, "w", encoding="utf-8"), ensure_ascii=False)
        t0 = time.time()
        done = subprocess.run([RUN, MODEL, "chat", req, str(tokens), "8"], env=env, capture_output=True, text=True)
        raw = done.stdout.split("--- raw\n", 1)[-1]
        open(os.path.join(out, name + ".raw.txt"), "w", encoding="utf-8").write(done.stdout + "\n=== stderr\n" + done.stderr)
        code, cut = program(raw)
        speed = re.search(r"generated (\d+) tokens in ([\d.]+) s", done.stderr)
        read = re.search(r"prompt: (\d+) tokens", done.stderr)
        summary[name] = {"prompt_tokens": int(read.group(1)) if read else None, "tokens": int(speed.group(1)) if speed else None,
                         "seconds": round(time.time() - t0), "cut_off": cut, "wrote": code is not None}
        if code is not None:
            open(os.path.join(out, name + ".lua"), "w", encoding="utf-8").write(code)
        print("%-10s %s tokens%s" % (name, summary[name]["tokens"], "" if code is not None else "  (no write_file call)"), flush=True)
    json.dump(summary, open(os.path.join(out, "written.json"), "w"), indent=1)


def tried(out):
    """Each OUT/*.lua through the agent's own check; returns name -> what
    was found ("" for nothing)."""
    sys.path.insert(0, os.path.join(ROOT, "tools"))
    sys.path.insert(0, os.path.join(ROOT, "tests"))
    import boot_test
    import mock_llm
    names = sorted(f[:-4] for f in os.listdir(out) if f.endswith(".lua"))
    there = os.path.join(ROOT, "tests", "rehearsal")
    found = {}
    _, port = mock_llm.start()
    vm = boot_test.VM(port, gui=True)
    try:
        vm.expect("network up", 90)
        vm.expect(boot_test.PROMPT)
        for n in names:
            # (the mock model answers "rehearse X" by writing tests/rehearsal/X.lua)
            shutil.copy(os.path.join(out, n + ".lua"), os.path.join(there, "eval_tmp.lua"))
            vm.send("rehearse eval_tmp\n")
            vm.expect("result: wrote", 90)
            vm.expect(boot_test.PROMPT)
            with vm.lock:
                said = vm.raw.decode("utf-8", "replace").split("result: wrote")[-1]
            said = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", said)
            m = re.search(r"it stopped with an error: (.*?)\nCorrect the place", said, re.S)
            found[n] = m.group(1).strip() if m else ""
            assert m or "found no error" in said, said
    finally:
        vm.proc.kill()
        if os.path.exists(os.path.join(there, "eval_tmp.lua")):
            os.remove(os.path.join(there, "eval_tmp.lua"))
    return found


def report(out):
    found = tried(out)
    written = {}
    if os.path.exists(os.path.join(out, "written.json")):
        written = json.load(open(os.path.join(out, "written.json")))
    fine = 0
    print("%-10s %6s %5s  %-34s %s" % ("request", "tokens", "lines", "parts", "tried"))
    for n in sorted(set(found) | set(written)):
        w = written.get(n, {})
        if n not in found:
            print("%-10s %6s %5s  %-34s %s" % (n, w.get("tokens"), "-", "", "NO PROGRAM"))
            continue
        code = open(os.path.join(out, n + ".lua"), encoding="utf-8").read()
        parts = " ".join(p.split(".")[1] for p in PARTS if p + "(" in code)
        what = found[n].replace("\n", " ")
        fine += not what and not w.get("cut_off")
        print("%-10s %6s %5d  %-34s %s" % (n, w.get("tokens", ""), code.count("\n"), parts, ("cut off; " if w.get("cut_off") else "") + (what[:110] or "nothing found")))
    print("nothing found in %d of %d" % (fine, len(set(found) | set(written))))
    json.dump(found, open(os.path.join(out, "tried.json"), "w"), indent=1, ensure_ascii=False)


def blind(to, runs):
    os.makedirs(to, exist_ok=True)
    key, rng = {}, random.Random(len(runs))
    for name in REQUESTS:
        have = [(run, os.path.join(out, name + ".lua")) for run, out in runs if os.path.exists(os.path.join(out, name + ".lua"))]
        rng.shuffle(have)
        for letter, (run, path) in zip("ABCDEFGH", have):
            shutil.copy(path, os.path.join(to, "%s_%s.lua" % (name, letter)))
            key["%s_%s.lua" % (name, letter)] = run
    json.dump(key, open(os.path.join(to, "key.json"), "w"), indent=1)
    print("%d programs in %s; which is which: key.json (keep it from the reader)" % (len(key), to))


def main():
    a = sys.argv[1:]
    if len(a) >= 2 and a[0] == "write":
        opt = lambda flag, default: a[a.index(flag) + 1] if flag in a else default
        only = opt("--only", "")
        write(a[1], int(opt("--fine", "1838")), only.split(",") if only else None, int(opt("--tokens", "4096")))
        report(a[1])
    elif len(a) == 2 and a[0] == "try":
        report(a[1])
    elif len(a) >= 3 and a[0] == "blind":
        blind(a[1], [tuple(r.split("=", 1)) for r in a[2:]])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
