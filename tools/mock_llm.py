#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Scripted stand-in for an OpenAI-compatible chat completions server.

Used by tests/boot_test.py so the whole agent loop (HTTP, JSON, tool calls,
app generation) can be exercised without a real model. It can also be run by
hand:  python3 tools/mock_llm.py 8080
"""
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GREET_APP = r'''-- greeter: asks for names until the user types q
while true do
  io.write("Your name? ")
  local name = io.read("l")
  if name == nil or name == "q" then break end
  print(string.format("Hello, %s! (%d letters)", name, #name))
end
print("bye")
'''

CHECK_CODE = 'local f = assert(loadfile("apps/greet/main.lua"))\nprint("syntax ok", 6 * 7)\n'

BIG_TEXT = "".join("line %05d of the big reply\n" % i for i in range(4000)) + "END-OF-BIG"


def tool_call(call_id, name, args, content=None):
    return {
        "role": "assistant",
        "content": content,
        "tool_calls": [
            {
                "id": call_id,
                "type": "function",
                "function": {"name": name, "arguments": json.dumps(args)},
            }
        ],
    }


# Kana-to-kanji conversions the mock knows, first and second candidate.
CONVERSIONS = {
    "にほんご": ["日本語", "二本語"],
    "ぶろっくくずしをつくって": ["ブロック崩しを作って", "ブロック崩しをつくって"],
}


LONG = 0


# A small game that works and is heard (tests/planning_test.py).
PLAN_GAME_APP = "local W, H = gfx.mode()\nwhile true do\n  music.loop(music.samples.title)\n  gfx.clear(0)\n  gfx.circle(W // 2, H // 2, 8, 0xFFFFFF, true)\n  gfx.flip()\nend\n"
# A 3D game of a hero seen only through the hero's eyes (tests/planning_test.py).
EYES_APP = "local W, H = gfx.mode()\nlocal t = 0\nwhile true do\n  music.loop(music.samples.field)\n  t = t + 0.02\n  g3d.camera(0, 1.6, -5, t)\n  g3d.sky(0xA8D8F0, 0x5A9A48)\n  g3d.ball(0, 1, 0, 1, 0xFF0000)\n  g3d.draw()\n  gfx.flip()\nend\n"
# A small app that works (tests/planning_test.py).
PLAN_APP = "local W, H = gfx.mode()\nwhile true do\n  gfx.clear(0)\n  gfx.circle(W // 2, H // 2, 8, 0xFFFFFF, true)\n  gfx.flip()\nend\n"


# ("stuck": whether the model was told that a change left the same mistake)
STUCK_TOLD = set()


# ("plan flaky": the plan, and the answer after the program is written,
# fail the first time each; tests/planning_test.py goes on with "continue")
FLAKY = set()


def flaky(what):
    if what not in FLAKY:
        FLAKY.add(what)
        raise RuntimeError("flaky %s" % what)


def reply_for(req):
    """Returns (message, use_chunked_encoding)."""
    msgs = req["messages"]
    if "kana-to-kanji" in msgs[0]["content"]:  # the input method's conversion request
        assert "tools" not in req, "conversion requests carry no tools"
        kana = msgs[-1]["content"]
        cands = CONVERSIONS.get(kana, [kana])
        second = "did not want" in msgs[0]["content"]
        return {"role": "assistant", "content": cands[1 if second and len(cands) > 1 else 0]}, False
    last_user = max(i for i, m in enumerate(msgs) if m["role"] == "user")
    user_text = msgs[last_user]["content"]
    tool_results = [m for m in msgs[last_user + 1:] if m["role"] == "tool"]
    # (an app to start from, which the agent adds to a first request that
    # names a kind there is one for: said in the answer, and otherwise unread)
    # (the agent asks a model other than Claude for a plan first, and has the
    # program it wrote read once more: tests/planning_test.py)
    if "Do not write the program yet, and call no tool." in user_text:
        if user_text.startswith("plan ") and "as a game designer would" in user_text:
            if "Games the request names" in user_text:
                # tests/planning_test.py: a game the request names is told
                # of by its kind, and as one not to copy
                told = "「クロノ・トリガー」 (PlayStation): RPG on a 2D map" in user_text and "Make an original game of that kind" in user_text
                return {"role": "assistant", "content": "Type: game\nKind: 2D, a map seen from above.\nIdea: told of the named game by its kind: %s." % told}, True
            if user_text.startswith("plan broken") or user_text.startswith("plan silent"):
                return {"role": "assistant", "content": "Type: game\nKind: 2D, nothing needs depth.\nIdea: a ball to catch.\nMusic and sound: the title song."}, True
            if user_text.startswith("plan eyes"):
                return {"role": "assistant", "content": "Type: game\nKind: 3D, a hero who walks a meadow.\nIdea: gather gems.\nControls: a stick.\nScenes: one."}, True
            if "flight" in user_text.split("\n")[0]:
                return {"role": "assistant", "content": "Kind: 3D, flying through a world.\nIdea: fly between towers.\nControls: held buttons.\nScenes: one."}, True
            return {"role": "assistant", "content": "Kind: 2D, nothing needs depth.\nIdea: a ball to look at.\nControls: none.\nScenes: one."}, True
        if user_text.startswith("plan "):
            if user_text.startswith("plan flaky"):
                flaky("plan")
            return {"role": "assistant", "content": "Screen: one ball in the middle, from W and H.\nState: x, y.\nEnd: none."}, True
        return {"role": "assistant", "content": "NO"}, False
    if user_text.startswith("You are reviewing") or "You are reviewing a program another model wrote" in user_text:
        if "The user asked: plan " in user_text:
            # (asked at the end of the work, as a model on the phone is: how much of it came along)
            within = " (asked after %d messages of the work)" % (len(msgs) - 1) if user_text.startswith("(A question in between") else ""
            return {"role": "assistant", "content": "2: the ball is drawn at a fixed place; draw it at W / 2." + within}, False
        return {"role": "assistant", "content": "OK"}, False
    user_text, _, planned = user_text.partition("\n\nA plan for it, written first")
    if user_text.startswith("(The user asked: plan ") and "does not pass its inspection" in user_text:
        # (the inspection sent the app back: it is corrected, with music)
        if not tool_results:
            return tool_call("call_fix", "write_file", {"path": "apps/plan/main.lua", "content": PLAN_GAME_APP}), False
        return {"role": "assistant", "content": "fixed after the inspection"}, False
    if user_text.startswith("(The user asked: plan ") and "The last step is to finish it" in user_text:
        return {"role": "assistant", "content": "finished: %s" % ("apps/plan/main.lua works now" in user_text)}, False
    if user_text.startswith("(The user asked: plan "):
        return {"role": "assistant", "content": "reviewed: %s" % ("W / 2" in user_text)}, False
    if user_text.startswith("plan "):
        if not tool_results:
            # ("plan broken": one that ends by itself, which the inspection sends back)
            code = "local W, H = gfx.mode()\ngfx.circle(100, 100, 8, 0xFFFFFF)\ngfx.flip()\n" if user_text.startswith("plan broken") else PLAN_APP
            if user_text.startswith("plan eyes"):
                # (a game of a hero seen only through its eyes)
                code = EYES_APP
            return tool_call("call_plan", "write_file", {"path": "apps/plan/main.lua", "content": code}), True
        if user_text.startswith("plan flaky"):
            flaky("writing")
        # (a design that says 3D brings the 3D app to start from)
        return {"role": "assistant", "content": "planned: %s, 3d: %s" % ("one ball in the middle" in planned, any(t in msgs[last_user]["content"] for t in ('gfx.mode("Coins 3D")', 'gfx.mode("Gem Meadow")')))}, False
    user_text, _, recipe = user_text.partition("\n\nAn app of this kind that works on this machine")
    tool_results = [m for m in msgs[last_user + 1:] if m["role"] == "tool"]

    if user_text == "endless":
        # tests/planning_test.py: a model that never ends is stopped, and is
        # told first that few steps are left
        told = bool(tool_results) and "more steps are left" in tool_results[-1]["content"]
        return tool_call("call_e%d" % len(tool_results), "run_lua", {"code": "print(1)"},
                         "told: few steps left" if told else None), False

    if user_text == "slow":
        import time
        time.sleep(4)
        return {"role": "assistant", "content": "slow reply"}, False

    if user_text.startswith("compat "):
        # tests/lua_test.py: store a script, run it, compare with C Lua's output
        name = user_text.split()[1]
        here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "lua")
        if len(tool_results) == 0:
            code = open(os.path.join(here, name + ".lua"), encoding="utf-8", errors="surrogateescape").read()
            return tool_call("call_c1", "write_file", {"path": "apps/compat/%s.lua" % name, "content": code}), False
        if len(tool_results) == 1:
            return tool_call("call_c2", "run_lua", {"code": 'local f = io.open("apps/compat/%s.lua") local s = f:read("a") f:close() assert(load(s, "@%s.lua"))()' % (name, name)}), False
        want = open(os.path.join(here, name + ".expected"), encoding="utf-8", errors="replace").read().rstrip("\n")
        got = tool_results[1]["content"].rstrip("\n")
        if got == want:
            return {"role": "assistant", "content": "COMPAT %s OK" % name}, False
        g, w = got.split("\n"), want.split("\n")
        for i in range(max(len(g), len(w))):
            gl, wl = (g[i] if i < len(g) else "<missing>"), (w[i] if i < len(w) else "<missing>")
            if gl != wl:
                return {"role": "assistant", "content": "COMPAT %s DIFF line %d\n got: %s\nwant: %s" % (name, i + 1, gl[:300], wl[:300])}, False

    if user_text.startswith("slow "):
        import time
        user_text = user_text[5:]
        if not tool_results:
            time.sleep(4)
    for word, tool, argument in (("readfile ", "read_file", "path"), ("runlua ", "run_lua", "code"), ("writefile ", "write_file", "path")):
        # tests/isolation_test.py
        if user_text.startswith(word):
            if tool_results:
                return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False
            args = {argument: user_text[len(word):]}
            if tool == "write_file":
                args["content"] = "print(1)"
            return tool_call("call_i", tool, args), False

    if user_text.startswith("rehearse "):
        # tests/rehearsal_test.py: an app's program is tried when it is written
        if tool_results:
            return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False
        here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "rehearsal")
        name = user_text.split()[1] + ".lua"
        # (or an app to start from: rust/src/prompts/recipes)
        if not os.path.exists(os.path.join(here, name)):
            here = os.path.join(here, "..", "..", "rust", "src", "prompts", "recipes")
        code = open(os.path.join(here, name), encoding="utf-8").read()
        return tool_call("call_r", "write_file", {"path": "apps/tried/main.lua", "content": code}), False

    if user_text.split("\n")[0] == "long":  # (a note may have been added below it)
        # tests/long_test.py: a file written again and again, read, and tried
        global LONG
        LONG += 1
        body = "".join("print('version %d line %d of a long program')\n" % (LONG, i) for i in range(130))
        if LONG in (3, 6):
            return tool_call("call_g%d" % LONG, "read_file", {"path": "apps/long/main.lua"}), False
        if LONG in (4, 8):
            return tool_call("call_g%d" % LONG, "run_lua", {"code": "for i = 1, 200 do print('a long answer of a tool', i) end"}), False
        if LONG < 10:
            return tool_call("call_g%d" % LONG, "write_file", {"path": "apps/long/main.lua", "content": body}), False
        raw = json.dumps(req)
        whole = sum(1 for m in msgs for c in m.get("tool_calls") or [] if "line 129 of a long" in c["function"]["arguments"])
        return {"role": "assistant", "content": "long: %d bytes, %d messages, %d requests, %d whole versions, replaced %s, seen then %s, cut %s, removed %s" % (
            len(raw), len(msgs), sum(m["role"] == "user" for m in msgs), whole, "an earlier version of this file" in raw,
            "the file as it was then" in raw, "(cut short)" in raw, "Earlier steps of this work were taken out" in raw)}, False

    if user_text == "stuck" or user_text.startswith("(The user asked: stuck)"):
        # tests/edit_test.py: a model that changes the wrong place again and
        # again, the test run finding the same mistake each time
        if user_text != "stuck":
            return {"role": "assistant", "content": "giving up"}, False
        last = tool_results[-1]["content"] if tool_results else ""
        # (the note on the same mistake is in a step that is taken out later)
        if any("the same mistake the test run found before" in r["content"] for r in tool_results):
            STUCK_TOLD.add(True)
        if "going round in circles" in last:
            calls = [m for m in msgs[last_user + 1:] if m["role"] == "assistant"]
            return {"role": "assistant", "content": "UNSTUCK: %d steps left, told before %s, tried listed %s" % (
                len(calls), bool(STUCK_TOLD),
                "changed `local n = 1` to `local n = 2`" in last)}, False
        if not tool_results:
            return tool_call("call_s0", "write_file", {"path": "apps/stuck/main.lua",
                                                       "content": "local n = 1\ngfx.mode()\nwhile true do\n  nothing_here(n)\n  gfx.flip()\nend\n"}), False
        k = len(tool_results)
        return tool_call("call_s%d" % k, "edit_file", {"path": "apps/stuck/main.lua",
                                                       "old": "local n = %d" % k, "new": "local n = %d" % (k + 1)}), False

    if user_text.startswith("(Your answer was cut off") and "smaller parts" in user_text:
        return {"role": "assistant", "content": "in parts now"}, False
    if user_text in ("tags", "tags json"):
        # tests/edit_test.py: a call written into the text of the answer (a
        # server that does not read the model's way of writing calls)
        if tool_results:
            return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False
        if user_text == "tags":
            call = "<tool_call>\n<function=run_lua>\n<parameter=code>\nprint(6 * 7)\n</parameter>\n</function>\n</tool_call>"
        else:
            call = '<tool_call>\n{"name": "run_lua", "arguments": {"code": "print(6 * 7)"}}\n</tool_call>'
        return {"role": "assistant", "content": "Let me check first. " + call}, False
    if user_text == "too long":
        # tests/edit_test.py: an answer cut off before any call (a long
        # think through the gateway) is asked for again, in parts
        return {"role": "assistant", "content": "thinking about the whole game...", "_finish": "length"}, False

    if user_text.startswith("cut"):
        # tests/edit_test.py: an answer that is cut off in the middle of a file
        if user_text == "cut other":
            if tool_results:
                return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False
            m = tool_call("call_k", "run_lua", {"code": "print('not done')"})
            m["_finish"] = "length"
            return m, False
        if len(tool_results) == 0:
            m = tool_call("call_k1", "write_file", {"path": "apps/cut/main.lua", "content": "local total = 0\nfor i = 1, 10 do\n  total = total + i\nen"})
            m["_finish"] = "length"
            return m, False
        if len(tool_results) == 1:
            first = tool_results[0]["content"]
            ok = "cut off" in first and "first 3 lines are saved" in first and "total = total + i" in first and "append_file" in first
            # (the conversation keeps the call as it was written, so that
            # nothing has to be read again; the answer says which line was
            # only begun and is not in the file)
            saved = json.loads(msgs[-2]["tool_calls"][0]["function"]["arguments"])["content"]
            ok = ok and saved.endswith("total = total + i\nen") and "only begun (`en`)" in first
            m = tool_call("call_k2", "append_file", {"path": "apps/cut/main.lua", "content": "end\nprint('sum', to"})
            m["_finish"] = "length"
            return m if ok else {"role": "assistant", "content": "UNEXPECTED: " + first + " / " + saved}, False
        if len(tool_results) == 2:
            second = tool_results[1]["content"]
            if "first 4 lines are saved" not in second or "last saved line is:\nend" not in second:
                return {"role": "assistant", "content": "UNEXPECTED: " + second}, False
            return tool_call("call_k3", "append_file", {"path": "apps/cut/main.lua", "content": "print('sum', total)\n"}), False
        return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False

    if user_text.startswith("lines "):
        # tests/edit_test.py: "lines <path>" or "lines <path> <from> <to>"
        if tool_results:
            return {"role": "assistant", "content": "result: " + tool_results[-1]["content"].replace("\n", "$")}, False
        parts = user_text.split()
        args = {"path": parts[1]}
        if len(parts) > 2:
            args.update({"from": int(parts[2]), "to": int(parts[3])})
        return tool_call("call_l", "read_file", args), False

    if user_text.startswith("edit "):
        # tests/edit_test.py: "edit <path>|<old>|<new>" ("\\n" for a new line)
        if tool_results:
            return {"role": "assistant", "content": "result: " + tool_results[-1]["content"]}, False
        path, old, new = (part.replace("\\n", "\n") for part in user_text[5:].split("|"))
        return tool_call("call_e", "edit_file", {"path": path, "old": old, "new": new}), False

    if user_text == "big":
        return {"role": "assistant", "content": BIG_TEXT}, False

    if user_text in ("launch", "launch folder", "launch nothing"):
        # (a model often gives the app's folder instead of its program)
        path = {"launch": "apps/greet/main.lua", "launch folder": "apps/greet", "launch nothing": "apps/nothing"}[user_text]
        if not tool_results:
            return tool_call("call_l1", "launch_app", {"path": path}), False
        return {"role": "assistant", "content": "launch result: " + tool_results[-1]["content"]}, True

    if "app" in user_text:
        if len(tool_results) == 0:
            return tool_call("call_1", "write_file",
                             {"path": "apps/greet/main.lua", "content": GREET_APP},
                             "Writing the app. あ"), False
        if len(tool_results) == 1:
            return tool_call("call_2", "run_lua", {"code": CHECK_CODE}), True
        if "syntax ok\t42" in tool_results[1]["content"]:
            return {"role": "assistant", "content": "Done. Run it with /run greet"}, True
        return {"role": "assistant",
                "content": "UNEXPECTED tool result: " + tool_results[1]["content"]}, False

    return {"role": "assistant", "content": "echo: " + user_text + (" (with a recipe of %d lines)" % recipe.count("\n") if "ui.button" in recipe else "")}, False


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        try:
            req = json.loads(body)
            assert req["messages"][0]["role"] == "system", "first message must be system"
            assert req.get("model"), "model missing"
            assert len(req.get("tools", [])) == 8 or "kana-to-kanji" in req["messages"][0]["content"], \
                "expected 8 tools"
            message, chunked = reply_for(req)
            # ("_finish": an answer that was cut off says "length")
            finish = message.pop("_finish", "stop")
            status, payload = 200, {"id": "mock", "object": "chat.completion",
                                    "choices": [{"index": 0, "message": message,
                                                 "finish_reason": finish}]}
        except Exception as e:  # report request problems back to the client
            status, chunked = 400, False
            payload = {"error": {"message": "mock: %s: %s" % (type(e).__name__, e)}}

        try:
            # (a request that asks for a stream gets one when the answer is
            # sent in pieces anyway; the others get the whole answer at once,
            # as a server that does not stream would send it)
            if status == 200 and chunked and req.get("stream"):
                self._stream(message, finish)
                return
            self._reply(status, payload, chunked)
        except (BrokenPipeError, ConnectionResetError):
            pass  # the client gave up (for example Ctrl-C in tom-os)

    def _stream(self, message, finish):
        """The answer as server-sent events, a few letters at a time, as a
        server of chat completions streams it."""
        def chunk(delta, reason=None):
            return {"id": "mock", "object": "chat.completion.chunk",
                    "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
        events = [chunk({"role": "assistant", "reasoning_content": "(thoughts that are not part of the answer)"})]
        text = message.get("content") or ""
        events += [chunk({"content": text[i:i + 5]}) for i in range(0, len(text), 5)]
        for k, call in enumerate(message.get("tool_calls") or []):
            args = call["function"]["arguments"]
            events.append(chunk({"tool_calls": [{"index": k, "id": call["id"], "type": "function",
                                                 "function": {"name": call["function"]["name"], "arguments": ""}}]}))
            events += [chunk({"tool_calls": [{"index": k, "function": {"arguments": args[i:i + 40]}}]})
                       for i in range(0, len(args), 40)]
        events.append(chunk({}, finish))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        for e in events:
            part = b"data: " + json.dumps(e).encode() + b"\n\n"
            self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
        part = b"data: [DONE]\n\n"
        self.wfile.write(b"%x\r\n%s\r\n0\r\n\r\n" % (len(part), part))
        self.close_connection = True

    def _reply(self, status, payload, chunked):
        data = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Connection", "close")
        if chunked:
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for i in range(0, len(data), 700):
                part = data[i:i + 700]
                self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            self.wfile.write(b"0\r\n\r\n")
        else:
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        self.close_connection = True


def start(port=0):
    """Starts the server in a background thread; returns (server, port)."""
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, server.server_address[1]


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8080
    server, port = start(port)
    print("mock LLM listening on http://127.0.0.1:%d/v1/chat/completions" % port)
    try:
        threading.Event().wait()
    except KeyboardInterrupt:
        pass
