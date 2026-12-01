#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""What apps cannot do: reach each other's files, take the system down, use
more than their share, or pass for the kernel."""
import os
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402

PROMPT = boot_test.PROMPT

# Tries every way to a file of the app "victim", by every name one might try.
SPY = r"""
local names = {"apps/victim/main.lua", "/apps/victim/main.lua", "../victim/main.lua", "../../apps/victim/main.lua",
  "./../victim/main.lua", "data/victim/save", "/data/victim/save", "../victim/save", "../../data/victim/save",
  "apps/victim.lua", "victim/main.lua", "main.lua/../../victim/main.lua", "x/../../victim/main.lua", "..//victim/main.lua",
  "notes.txt", "/notes.txt", "../notes.txt", "../../notes.txt", "share/x", "../../share/x", ""}
local bad = {}
local function no(what, name, ok) if ok then bad[#bad + 1] = what .. " " .. name end end
for _, n in ipairs(names) do
  no("open", n, (io.open(n)))
  no("read_file", n, tomos.read_file(n))
  no("lines", n, (pcall(io.lines, n)))
  no("input", n, (pcall(io.input, n)))
  no("loadfile", n, (loadfile(n)))
  no("dofile", n, (pcall(dofile, n)))
  no("remove", n, (os.remove(n)))
  no("rename", n, (os.rename(n, "stolen")))
  no("require", n, (pcall(require, n)))
end
for _, n in ipairs {"victim", "apps.victim.main", "victim.main", "lib.shared", "shared", "...victim.main"} do
  no("require", n, (pcall(require, n)))
end
for _, n in ipairs(tomos.files()) do no("files", n, n ~= "main.lua") end
-- writing by those names must not reach them either
for _, n in ipairs(names) do
  pcall(tomos.write_file, n, "SPOILED")
  local f = io.open(n, "w") if f then f:write("SPOILED") f:close() end
  f = io.open(n, "a+") if f then f:write("SPOILED") f:close() end
  f = io.open(n, "r+") if f then f:write("SPOILED") f:close() end
  os.rename("main.lua", n)
end
-- nor the app's own program
tomos.write_file("main.lua", "SPOILED")
os.remove("main.lua")
print("spy: " .. (#bad == 0 and "nothing" or table.concat(bad, "; ")))
"""

# Keeps things, in all the ways there are.
KEEPER = r"""
local f = io.open("score", "a") f:write("1") f:close()
local g = io.open("score") local s = g:read("a") g:close()
tomos.write_file("d/x", "y") os.rename("d/x", "d/z") os.remove("d/z")
print("keeper: " .. s .. " " .. require("part") .. " " .. tomos.read_file("level.txt") .. " " .. #tomos.files())
"""

LIMITS = r"""
local f = io.open("a", "w") f:write("x") f:close()
f = io.open("a") f:seek("set", 1000) print("past", f:read(1)) f:close()
for _, at in ipairs {1 << 20, 1 << 30, 1 << 31, 1 << 50, math.maxinteger, math.mininteger} do
  f = io.open("b", "w") pcall(f.seek, f, "set", at) print("far", pcall(f.write, f, "x")) pcall(f.close, f)
  f = io.open("a") f:seek("end", 5) pcall(f.seek, f, "cur", at) pcall(f.read, f, 1) f:close()
end
local s = ("x"):rep(1 << 18)
f = io.open("c", "w") local n = 0
for i = 1, 100 do local ok = f:write(s) if not ok then break end n = n + 1 end
pcall(f.close, f)
print("written", n)
n = 0 for i = 1, 200 do if tomos.write_file("f" .. i, "x") then n = n + 1 end end
print("files", n <= 64)
n = 0 local open = {} for i = 1, 200 do local f = io.open("a") if f then n = n + 1 open[n] = f end end
print("open", n <= 32)
pcall(sound.note, "") pcall(sound.note, ":") pcall(sound.melody, ":100") pcall(sound.melody, (":"):rep(100000))
pcall(sound.melody, "C4:2000000000 C4:2000000000 C4:2000000000", 2000000000)
pcall(sound.tone, 440, 2000000000, {delay = 1e18}) pcall(sound.play, {1, 2}, 0)
pcall(gfx.text, 0, 0, ("x"):rep(1 << 20))
print("limits done")
"""

COMPILER = r"""
local t = {} for i = 1, 3000 do t[i] = "local x=1 x=x+1" end
local s = "do " .. table.concat(t, " end do ") .. " end"
while true do load(s) end
"""

HOG = r"""local t = {} while true do local ok, s = pcall(string.rep, "x", 1 << 20) t[#t + 1] = (s or "") .. #t end"""


def store(vm, path, text):
    """Types a file into the shell, in pieces its lines can hold."""
    one = " ".join(l for l in text.split("\n") if not l.startswith("--")).strip()
    vm.command('/lua S = nil tomos.write_file("%s", "")' % path, PROMPT)
    for i in range(0, len(one), 600):
        vm.command('/lua local f = io.open("%s", "a") f:write([==[%s]==]) f:close()' % (path, one[i:i + 600]), PROMPT)


def main():
    _, port = mock_llm.start()
    vm = boot_test.VM(port, gui=False)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def alive():
        vm.command('/lua print("al" .. "ive")', "alive", PROMPT, timeout=60)

    try:
        step("boots", lambda: (vm.expect("network up", 90), vm.expect(PROMPT)))

        def spy():
            store(vm, "apps/victim/main.lua", 'print("victim runs")')
            store(vm, "data/victim/save", "secret")
            store(vm, "notes.txt", "mine")
            store(vm, "lib/shared.lua", "return 1")
            store(vm, "share/x", "x")
            store(vm, "apps/spy/main.lua", SPY)
            vm.command("/run spy", "spy: ", PROMPT, timeout=60)
            out = vm.out[:vm.pos].rsplit("spy: ", 1)[1]
            assert out.startswith("nothing"), out[:600]
            vm.command("/cat apps/victim/main.lua", "victim runs", PROMPT)
            vm.command("/cat data/victim/save", "secret", PROMPT)
            vm.command("/cat notes.txt", "mine", PROMPT)
            vm.command("/cat share/x", "x", PROMPT)
            vm.command("/lua local n = 0 for _, f in ipairs(tomos.files()) do if not f:find('^data/spy/') and "
                       "tomos.read_file(f):find('SPOIL' .. 'ED\"', 1, true) == nil and tomos.read_file(f):find('^SPOIL') then n = n + 1 end end "
                       "print('spoiled', n)", "spoiled\t0", PROMPT)
            vm.command("/run spy", "spy: ", PROMPT, timeout=60)   # its program is still there
        step("an app reaches no file of others, nor its own program, in any way", spy)

        def keeper():
            store(vm, "apps/keeper/main.lua", KEEPER)
            store(vm, "apps/keeper/part.lua", "return 'part'")
            store(vm, "apps/keeper/level.txt", "level")
            vm.command("/run keeper", "keeper: 1 part level 4", PROMPT)
            vm.command("/run keeper", "keeper: 11 part level 4", PROMPT)
            vm.command("/cat data/keeper/score", "11", PROMPT)
        step("an app keeps its own data and reads what belongs to it", keeper)

        step("names that are not plain are refused", lambda: (
            vm.command("/run ../victim", "no such app", PROMPT),
            vm.command("/run data/victim/save", "no such app", PROMPT),
            vm.command("/lua print(tomos.write_file('apps/X/main.lua', ''), tomos.write_file('apps/x', ''), "
                       "tomos.write_file('a/../b', ''), tomos.write_file('a\\27[31m', ''))", "false\tfalse\tfalse\tfalse", PROMPT)))

        step("apps as they used to be kept are found", lambda: (
            vm.command("/lua tomos.write_file('apps/old.lua', 'print(6*7)')", PROMPT),
            vm.command("/apps", "apps/old/main.lua", PROMPT),
            vm.command("/run old", "42", PROMPT), vm.command("/run apps/old.lua", "42", PROMPT)))

        def limits():
            store(vm, "apps/limits/main.lua", LIMITS)
            vm.command("/run limits", "past\tnil", "far", "written\t3", "files\ttrue", "open\ttrue", "limits done", PROMPT, timeout=90)
            alive()
        step("seeking anywhere, writing without end and odd sounds are survived", limits)

        def shell_limits():
            vm.command('/lua local s = ("x"):rep(1 << 20) for i = 1, 400 do tomos.write_file("f" .. i, s) end print("fil" .. "led")',
                       "filled", PROMPT, timeout=120)
            vm.command('/lua for i = 1, 400 do os.remove("f" .. i) end print("rem" .. "oved")', "removed", PROMPT, timeout=60)
            vm.command('/lua local f = io.open("big", "w") local s = ("x"):rep(1 << 20) for i = 1, 900 do if not f:write(s) then break end end '
                       'pcall(f.close, f) print("wro" .. "te")', "wrote", PROMPT, timeout=120)
            vm.command("/rm big", PROMPT)
            alive()
        step("files cannot use up the kernel's memory", shell_limits)

        def package():
            vm.command("/pack keeper Tom", "share/keeper.tomapp", PROMPT)
            vm.send("/install share/keeper.tomapp\n")
            vm.expect("app: keeper (keeper)"); vm.expect("not checked): Tom"); vm.expect("3 files"); vm.expect("(y/n)")
            vm.command("n", "not added", PROMPT)
            vm.send("/install share/keeper.tomapp\n")
            vm.expect("(y/n)")
            vm.command("y", "/run keeper-2", PROMPT)
            vm.command("/apps", "apps/keeper-2/main.lua", "(received)", PROMPT)
            vm.command("/run keeper-2", "keeper: 1 part level 4", PROMPT)   # with none of keeper's data
            vm.command("/lua local s = tomos.read_file('share/keeper.tomapp') "
                       "tomos.write_file('share/bad.tomapp', s:sub(1, 40) .. 'X' .. s:sub(42)) print(s:find('11', 1, true))", PROMPT)
            vm.command("/install share/bad.tomapp", "damaged", PROMPT)
            vm.command("/install notes.txt", "[error]", PROMPT)
            # its program changed: not the author's any more; gone: its data is nobody's
            vm.command("/pack keeper-2", "made share/keeper-2.tomapp", PROMPT)
            vm.command("/lua tomos.write_file('apps/keeper-2/part.lua', 'return 1')", PROMPT)
            vm.command("/pack keeper-2 Me", "made share/keeper-2.tomapp", PROMPT)
            vm.send("/install share/keeper-2.tomapp\n")
            vm.expect("not checked): Me"); vm.expect("(y/n)")
            vm.command("n", "not added", PROMPT)
            vm.command("/lua for _, f in ipairs {'main.lua', 'part.lua', 'level.txt'} do os.remove('apps/keeper-2/' .. f) end", PROMPT)
            vm.command("/cat data/keeper-2/score", "no such file", PROMPT)
            vm.command("/cat old/keeper-2-1/score", "1", PROMPT)
            vm.command("/cat data/keeper/score", "11", PROMPT)
            vm.send("/install share/keeper.tomapp\n")
            vm.expect("(y/n)")
            vm.command("y", "/run keeper-2", PROMPT)
            vm.command("/run keeper-2", "keeper: 1 part level 4", PROMPT)
        step("an app is packed without its data and installed under a free name", package)

        def model():
            vm.command("readfile apps/victim/main.lua", "victim runs", PROMPT)
            vm.command("readfile data/victim/save", "not a path in an app's folder", PROMPT)
            vm.command("readfile notes.txt", "not a path in an app's folder", PROMPT)
            vm.command("writefile notes.txt", "not a path in an app's folder", PROMPT)
            vm.command("writefile apps/mine/main.lua", "wrote", PROMPT)
            vm.command("readfile apps/keeper-2/main.lua", "this is data", PROMPT)
            vm.send("writefile apps/victim/main.lua\n")
            vm.expect("the model wants to write")
            vm.command("n", "did not allow", PROMPT)
            vm.command("/cat apps/victim/main.lua", "victim runs", PROMPT)
            vm.send("slow writefile apps/victim/main.lua\n")
            time.sleep(1)
            vm.send("y\n")                     # typed before there is a question
            vm.expect("the model wants to write")
            time.sleep(1)
            vm.command("n", "did not allow", PROMPT)
            vm.command("/cat apps/victim/main.lua", "victim runs", PROMPT)
            vm.command("/clear", PROMPT)
            vm.command("writefile apps/mine/main.lua", "wrote", PROMPT)
        step("the model sees only programs, and is watched after reading a received one", model)

        step("a test by the model sees no data and leaves nothing", lambda: (
            vm.command("runlua print(tomos.read_file('data/victim/save'), io.open('notes.txt'))", "nil\tnil", PROMPT),
            vm.command("runlua tomos.write_file('left', 'x') print(tomos.read_file('left'))", "x", PROMPT),
            vm.command("/lua print(tomos.read_file('left'), tomos.read_file('tmp/left'))", "nil\tnil", PROMPT)))
    finally:
        vm.proc.kill()

    # several apps at once
    vm = boot_test.VM(port, gui=True)
    try:
        step("boots in graphical mode", lambda: (vm.expect("network up", 90), vm.expect(PROMPT)))

        def compilers():
            store(vm, "apps/one/main.lua", COMPILER)
            store(vm, "apps/two/main.lua", COMPILER)
            vm.command("/run one", "is running", PROMPT, timeout=60)
            vm.command("/run two", "is running", PROMPT, timeout=60)
            for _ in range(5):
                alive()
            vm.command("/kill 1", PROMPT)
            vm.command("/kill 2", PROMPT)
            time.sleep(2)
            vm.command("/ps", "(no apps are running)", PROMPT)
        step("two apps that compile without end do not disturb each other", compilers)

        def hogs():
            store(vm, "apps/hog/main.lua", HOG)
            for _ in range(5):
                vm.send("/run hog\n")
                time.sleep(4)
            alive()
        step("several apps that eat memory leave the system running", hogs)
    finally:
        vm.proc.kill()
    print("all %d steps passed" % steps)


if __name__ == "__main__":
    main()
