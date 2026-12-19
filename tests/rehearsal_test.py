#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""An app's program is tried out of sight when the LLM writes it, and what
is wrong with it goes back to the LLM: a program that ends by itself, and
shapes that stay over an edge of the canvas. (tests/rehearsal/*.lua)

    make && python3 tests/rehearsal_test.py
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
sys.path.insert(0, os.path.join(ROOT, "tests"))
import mock_llm  # noqa: E402
import boot_test  # noqa: E402

PROMPT = boot_test.PROMPT
FINE = "found no error"


def main():
    _, port = mock_llm.start()
    vm = boot_test.VM(port, gui=True)
    steps = 0

    def step(name, fn):
        nonlocal steps
        fn()
        steps += 1
        print("ok %2d - %s" % (steps, name))

    def tried(which, *needles):
        vm.send("rehearse %s\n" % which)
        vm.expect("result: wrote", 60)
        for n in needles:
            vm.expect(n, 30)
        vm.expect(PROMPT)

    try:
        vm.expect("network up", 90)
        vm.expect(PROMPT)
        step("a program that keeps drawing passes", lambda: tried("good", FINE))
        step("one that ends by itself is sent back", lambda: tried("ends", "does not work yet", "ended by itself"))
        step("one whose frames are slow is not taken to end by itself", lambda: tried("slow", FINE))
        step("a value of the wrong kind: the lines that give it are shown", lambda: tried(
            "wrongkind", "attempt to concatenate a table value", "The lines that give moves a value",
            "line 5: chosen, matched, moves, win = {}, {}, {}, 0, false"))
        step("a block closed with } instead of end: its lines are shown, the error marked", lambda: tried(
            "unclosed", "'end' expected", "The lines it is about",
            "line 4: local function make(level)", "line 8: }  <-- the error is here"))
        step("a screen with nothing drawn on it is sent back",
             lambda: tried("blank", "does not work yet", "drew nothing but gfx.clear"))
        step("a button too small for a finger is sent back",
             lambda: tried("tiny", "does not work yet", 'the button "x" is 20 x 20 pixels', "too small"))
        step("a game drawn partly under a button is sent back",
             lambda: tried("under", "does not work yet", 'a rectangle at x = ', 'lies partly under the button "FIRE"'))
        step("text just above the stick's band passes (the stick covers only where it is drawn)",
             lambda: tried("stickhint", FINE))
        step("text over the stick is sent back, with where the stick is and the line that writes it",
             lambda: tried("onstick", "does not work yet", 'lies partly under the button ":stick", which covers x = 20 to 148',
                           "The text is written by:", 'line 12: gfx.text(10, SY - 8, "Collect rupees"'))
        step("a 3D game whose camera follows a hero that is not drawn is sent back",
             lambda: tried("herohidden", "does not work yet", "the camera follows the hero (g3d.follow), but"))
        step("an error inside the kit is told at the app's line that called it, with the call's form",
             lambda: tried("keycall", "does not work yet", "main.lua:13: the call of g3d.key(x, y, z, color, size) on this line failed inside it",
                           "a nil value", "not nil"))
        step("text cut off at the left edge is sent back",
             lambda: tried("cutleft", "does not work yet", 'the text "SCORE 120"'))
        step("Japanese text is measured as it is drawn (16 dots a letter): one that fits passes",
             lambda: tried("kana", FINE))
        step("a game whose pad changes nothing is sent back",
             lambda: tried("deadpad", "does not work yet", 'a finger held on each of the buttons ":left", ":right" and ":jump" (ui.held)',
                           "changed nothing", "None of its buttons answers"))
        step("the same game, whose player runs and jumps with the pad, passes", lambda: tried("livepad", FINE))
        step("a level with a pipe higher than a jump is sent back",
             lambda: tried("tallpipe", "does not work yet", "a wall the player cannot get over", "x=300", "stands 120 dots", "rises only about 76"))
        step("one whose pipe a jump clears passes", lambda: tried("lowpipe", FINE))
        step("a game written on the phone, whose characters float above the ground, is sent back",
             lambda: tried("floating", "does not work yet", "the player's picture is 8 x 10 dots, but its box", "floats 14 dots above", "art.on("))
        step("drawn on their boxes, its last pipe is still higher than a jump, and is sent back",
             lambda: tried("lastpipe", "does not work yet", "a wall the player cannot get over", "x=1500", "stands 80 dots"))
        def recipes():
            # (the apps a model starts from are held to the same checks)
            here = os.path.join(ROOT, "rust", "src", "prompts", "recipes")
            failed = []
            for name in sorted(f[:-4] for f in os.listdir(here) if f.endswith(".lua")):
                vm.send("rehearse %s\n" % name)
                vm.expect("result: wrote", 60)
                at = vm.pos
                vm.expect(PROMPT, 60)
                said = vm.out[at:vm.pos]
                if not (FINE in said or "test run" not in said):
                    failed.append("%s: %s" % (name, said.split("stopped with an error: ")[-1].split("\n")[0][:400]))
            assert not failed, "\n".join(failed)
        step("every app to start from passes its test run (2D and 3D)", recipes)
        step("bricks over the right edge are sent back",
             lambda: tried("wide", "does not work yet", "a rectangle drawn at x =", "the canvas goes only from 0 to"))
        step("a level wider than the screen, drawn at x - cam, passes",
             lambda: tried("world", FINE))
        step("a row above the top is sent back",
             lambda: tried("high", "does not work yet", "a rectangle drawn at y = -", "y grows downwards"))
        def meant():
            # (a world that scrolls: things pass the edges by design)
            # (the note comes before the tool's answer)
            vm.send("rehearse high\n")
            vm.expect("taken as meant", 60)
            vm.expect(FINE, 30)
            vm.expect(PROMPT)
            tried("high", FINE)
            # (after a program that stays inside, it is told anew)
            tried("good", FINE)
            tried("high", "does not work yet", "this is said once")
        step("over the same edge again is taken as meant, until a program stays inside", meant)
        step("a quit button that a tap finds is no fault", lambda: tried("quit", FINE))
        step("a ball that falls out and comes back is no fault", lambda: tried("falls", FINE))
        step("a game made of the ready-made parts (ui, game) passes", lambda: tried("kit", FINE))
        step("a function used above the line that makes it is found by reading",
             lambda: tried("later", "does not work yet", "line 6 uses calculate", "only made on line 9"))
        step("a part of gfx that does not exist is found by reading",
             lambda: tried("nopart", "does not work yet", "line 8 uses gfx.wait, which does not exist", "gfx has: box, circle"))
        step("a function nothing calls is found by reading",
             lambda: tried("unused", "does not work yet", "line 4 makes the function launch_ball, but nothing ever calls it"))
        step("music that is the melody of a known song (Tetris's) is found by reading, in any key",
             lambda: tried("song", "does not work yet", "line 5: the notes of this music are the melody of Korobeiniki", "Compose a new melody"))
        step("words wider than their button are sent back",
             lambda: tried("longlabel", "does not work yet", 'the text "INCREASEBYONE" is 104 dots wide', "ui.icons"))
        step("words that stick out of a box of the app's own are sent back",
             lambda: tried("ownbutton", "does not work yet", 'is 128 dots wide, but the rectangle it is written on', "sticks out of it on both sides"))
        step("pictures in buttons of any size, and words on two lines, pass",
             lambda: tried("icons", FINE))
        def silent():
            tried("loud", FINE)
            vm.command("/lua print(sound.playing())", "false", PROMPT)
        step("sounds of a program that is tried are not played", silent)
        def stuck():
            vm.command("/clear", PROMPT)
            vm.command("stuck", "going round in circles", "UNSTUCK: 1 steps left, told before True, tried listed True", PROMPT, timeout=120)
        step("changes that leave the same mistake again and again are taken out, and the model told what did not help", stuck)

        print("all %d steps passed" % steps)
    finally:
        vm.proc.kill()


if __name__ == "__main__":
    main()
