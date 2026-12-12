#!/usr/bin/env node
// SPDX-License-Identifier: GPL-2.0-only
// Tests the browser version (web/): loads the page in headless Chromium
// through Playwright and drives it with the keyboard, the pointer and
// touch. The demo "model" built into the page answers, so no key is needed.
//
//   make web && node tests/web_test.js
const http = require("http");
const fs = require("fs");
const path = require("path");
const { chromium, devices } = require("playwright");

const ROOT = path.join(__dirname, "..", "web");
const TYPES = {
  ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".png": "image/png",
  ".webmanifest": "application/manifest+json",
};

function serve() {
  const server = http.createServer((request, response) => {
    const file = path.join(ROOT, request.url === "/" ? "index.html" : path.normalize(request.url.split("?")[0]));
    if (!file.startsWith(ROOT) || !fs.existsSync(file)) return response.writeHead(404).end();
    response.writeHead(200, { "Content-Type": TYPES[path.extname(file)] || "application/octet-stream" });
    fs.createReadStream(file).pipe(response);
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server)));
}

let count = 0, failed = 0;
async function step(name, run) {
  count++;
  try {
    await run();
    console.log(`ok ${String(count).padStart(2)} - ${name}`);
  } catch (error) {
    failed++;
    console.log(`not ok ${String(count).padStart(2)} - ${name}\n    ${String(error.message || error).split("\n").join("\n    ")}`);
  }
}

// One page with tom-os in it, and what its serial console has printed.
async function open(browser, url, options) {
  const page = await (await browser.newContext(options)).newPage();
  const session = { page, log: "", errors: [] };
  page.on("console", (m) => { session.log += m.text() + "\n"; });
  page.on("pageerror", (e) => session.errors.push(String(e)));
  session.expect = async (text, timeout = 20000) => {
    const end = Date.now() + timeout;
    while (!session.log.includes(text)) {
      if (session.errors.length) throw new Error("page error: " + session.errors[0]);
      if (Date.now() > end) throw new Error(`did not see "${text}"; console:\n${session.log.slice(-800)}`);
      await page.waitForTimeout(50);
    }
    session.log = session.log.slice(session.log.indexOf(text) + text.length);
  };
  // the colour of the canvas at a point given in CSS pixels
  session.pixel = (x, y) => page.evaluate(([x, y]) => {
    const c = document.getElementById("screen"), box = c.getBoundingClientRect();
    const d = c.getContext("2d").getImageData(Math.floor(x * c.width / box.width), Math.floor(y * c.height / box.height), 1, 1).data;
    return (d[0] << 16) | (d[1] << 8) | d[2];
  }, [x, y]);
  session.until = async (what, check, timeout = 15000) => {
    const end = Date.now() + timeout;
    while (!(await check())) {
      if (Date.now() > end) throw new Error("timed out waiting for " + what);
      await page.waitForTimeout(100);
    }
  };
  await page.goto(url);
  return session;
}

(async () => {
  const server = await serve();
  const url = `http://127.0.0.1:${server.address().port}/`;
  const browser = await chromium.launch();
  const HOME = 0xF2F6F5, BALLS = 0x10202A, WHITE = 0xFFFFFF;

  const desk = await open(browser, url, { viewport: { width: 1024, height: 768 } });
  await step("the first visit shows only the choice of model; tom-os starts after it", async () => {
    await desk.page.waitForSelector("dialog[open]");
    await desk.page.waitForTimeout(500);
    if (desk.log.includes("tom-os")) throw new Error("tom-os started before the choice was made");
    if (await desk.page.isVisible("#gear")) throw new Error("the settings button is shown behind the dialog");
    await desk.page.click("#save");
    await desk.expect("tom-os 0.1");
    await desk.expect("through the browser");
    await desk.until("the home screen", async () => (await desk.pixel(20, 300)) === HOME);
  });
  await step("keys reach the shell; commands work", async () => {
    await desk.page.keyboard.type("/lua print(6*7, #'tom-os')", { delay: 10 });
    await desk.page.keyboard.press("Enter");
    await desk.expect("42\t6");
  });
  await step("the demo starts nothing that was not asked for", async () => {
    await desk.page.keyboard.type("hello", { delay: 10 });
    await desk.page.keyboard.press("Enter");
    await desk.expect("choose Claude or another server");
    await desk.page.waitForTimeout(800);
    if (desk.log.includes("launch_app")) throw new Error("an app was started");
    if ((await desk.pixel(20, 300)) !== HOME) throw new Error("the home screen is not shown");
  });
  await step("asked for it, the agent builds an app and runs it on its own thread", async () => {
    await desk.page.keyboard.type("balls", { delay: 10 });
    await desk.page.keyboard.press("Enter");
    await desk.expect("[write_file] apps/balls/main.lua");
    await desk.expect("[launch_app] apps/balls/main.lua");
    await desk.expect("It is running.");
    await desk.until("the app's picture", async () => (await desk.pixel(20, 300)) === BALLS);
  });
  await step("the shell stays usable while the app runs", async () => {
    await desk.page.evaluate(() => { for (const c of "/ps\n") window.tomos.serial.push(c.charCodeAt(0)); });
    await desk.expect("  balls");
  });
  await step("keys reach the app: Esc ends it and the home screen is back", async () => {
    await desk.page.keyboard.down("Escape"); // held for a moment, as a finger does
    await desk.page.waitForTimeout(200);
    await desk.page.keyboard.up("Escape");
    await desk.until("the home screen", async () => (await desk.pixel(20, 300)) === HOME);
  });

  await step("can be installed and starts without a connection", async () => {
    const manifest = await desk.page.evaluate(async () => (await fetch(document.querySelector("link[rel=manifest]").href)).json());
    if (manifest.display !== "standalone" || manifest.icons.length < 2) throw new Error("manifest: " + JSON.stringify(manifest));
    await desk.page.evaluate(() => navigator.serviceWorker.ready);
    await desk.page.reload(); // now everything has passed through the service worker
    await desk.expect("tom-os 0.1");
    await desk.page.context().setOffline(true);
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await desk.page.context().setOffline(false);
  });

  // ------------------------------------------------------------ storage
  // types a line into the shell (through the serial console)
  const shell = (session, text) => session.page.evaluate((t) => { for (const b of new TextEncoder().encode(t + "\n")) window.tomos.serial.push(b); }, text);
  // waits until a save has reached IndexedDB with `text` in it
  const kept = (session, text) => session.until(`"${text}" to be kept`, () => session.page.evaluate((text) => new Promise((resolve) => {
    const request = indexedDB.open("tom-os /");
    request.onsuccess = () => {
      const all = request.result.transaction("blocks").objectStore("blocks").getAll();
      all.onsuccess = () => {
        request.result.close();
        resolve(all.result.some((bytes) => new TextDecoder("latin1").decode(bytes).includes(text)));
      };
    };
  }), text));

  await step("apps and what they save are still there when the page is loaded again", async () => {
    await shell(desk, `/lua tomos.write_file("data/note/a.txt", "kept-" .. 41 + 1)`);
    await kept(desk, "kept-42");
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await shell(desk, "/apps");
    await desk.expect("balls");
    await desk.expect("made here");
    await shell(desk, "/cat data/note/a.txt");
    await desk.expect("kept-42");
    await shell(desk, "/info");
    await desk.expect("of 31 MiB");
  });
  await step("also after a new version of a file, and without what was deleted", async () => {
    for (let i = 0; i < 4; i++) {
      await shell(desk, `/lua tomos.write_file("data/note/a.txt", "again-" .. ${i}) tomos.write_file("data/note/b.txt", "b" .. ${i})`);
      await kept(desk, "again-" + i);
    }
    await shell(desk, `/lua os.remove("data/note/b.txt") tomos.write_file("data/note/c.txt", "after-" .. "removal")`);
    await kept(desk, "after-removal");
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await shell(desk, "/cat data/note/a.txt");
    await desk.expect("again-3");
    await shell(desk, `/lua print("b:" .. tostring(tomos.read_file("data/note/b.txt")))`);
    await desk.expect("b:nil");
  });
  await step("/reboot saves what has just been made", async () => {
    await shell(desk, `/lua tomos.write_file("data/note/d.txt", "just-" .. "now")`);
    await shell(desk, "/reboot");
    await desk.expect("tom-os 0.1");
    await shell(desk, "/cat data/note/d.txt");
    await desk.expect("just-now");
  });
  const keyCode = async (session) => {
    await shell(session, "/key");
    await session.expect("this device's key: ");
    return session.log.slice(0, 24);
  };
  await step("the browser gives random numbers; this device's key stays from visit to visit", async () => {
    await shell(desk, "/info");
    await desk.expect("random : from the browser (crypto.getRandomValues)");
    const key = await keyCode(desk);
    if (!/^([a-z0-9]{4}-){4}[a-z0-9]{4}$/.test(key)) throw new Error("not a key code: " + key);
    await kept(desk, "signing");
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    const again = await keyCode(desk);
    if (again !== key) throw new Error(`another key after a reload: ${key} ${again}`);
  });
  await step("a save that fails is reported, keeps nothing by halves and is tried again", async () => {
    await desk.page.evaluate(() => {
      const put = IDBObjectStore.prototype.put;
      let n = 0;
      IDBObjectStore.prototype.put = function (...args) {
        if (++n >= 2) throw new DOMException("no room", "QuotaExceededError");
        return put.apply(this, args);
      };
      window.restorePut = () => { IDBObjectStore.prototype.put = put; };
    });
    await shell(desk, `/lua tomos.write_file("data/note/e.txt", ("e"):rep(9000))`);
    await desk.page.waitForTimeout(2500);
    await shell(desk, "/info");
    await desk.expect("not saved (no room)");
    await desk.page.evaluate(() => window.restorePut());
    await kept(desk, "eeeeeeeeeeeeeeee");
    await shell(desk, "/info");
    await desk.expect("of 31 MiB");
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await shell(desk, `/lua print("e:" .. #tomos.read_file("data/note/e.txt"))`);
    await desk.expect("e:9000");
    await shell(desk, "/cat data/note/d.txt");
    await desk.expect("just-now");
  });
  await step("a page that is gone in the middle of a save leaves the one before", async () => {
    await shell(desk, `/lua tomos.write_file("data/note/f.txt", "before")`);
    await kept(desk, "before");
    await desk.page.evaluate(() => {
      // the transaction never finishes: the page goes first
      IDBObjectStore.prototype.put = function () {
        const spin = () => { this.get(0).onsuccess = spin; };
        spin();
      };
    });
    await shell(desk, `/lua tomos.write_file("data/note/f.txt", "cut" .. "-short")`);
    await desk.page.waitForTimeout(2000);
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await shell(desk, "/cat data/note/f.txt");
    await desk.expect("before");
  });
  await step("a second tab says that it saves nothing, and changes nothing", async () => {
    const second = { page: await desk.page.context().newPage() };
    let log = "";
    second.page.on("console", (m) => { log += m.text() + "\n"; });
    await second.page.goto(url);
    await desk.until("the note", async () => log.includes("already open in another tab"));
    await shell(second, `/lua tomos.write_file("data/note/f.txt", "from the second")`);
    await second.page.waitForTimeout(2500);
    await second.page.close();
    await desk.page.reload();
    await desk.expect("tom-os 0.1");
    await shell(desk, "/cat data/note/f.txt");
    await desk.expect("before");
  });
  await step("everything can be erased", async () => {
    desk.page.once("dialog", (d) => d.accept());
    await desk.page.click("#gear");
    const loaded = desk.page.waitForEvent("load");
    await desk.page.click("#erase");
    await loaded;
    await desk.page.waitForSelector("dialog[open]"); // as on the first visit
    const keys = await desk.page.evaluate(() => Object.keys(localStorage).length);
    if (keys) throw new Error(keys + " settings are left");
    await desk.page.click("#save");
    await desk.expect("tom-os 0.1");
    await shell(desk, "/apps");
    await shell(desk, `/lua print("left:" .. tostring(tomos.read_file("data/note/f.txt")))`);
    await desk.expect("left:nil");
  });

  // ------------------------------------------------------------- files
  const maker = await open(browser, url, { viewport: { width: 1024, height: 768 }, acceptDownloads: true });
  const friend = await open(browser, url, { viewport: { width: 1024, height: 768 } });
  let file; // the package, as the maker's browser saved it
  // answers /install's file dialog
  const choose = async (session, buffer) => {
    await session.page.waitForSelector("#file[open]");
    const [chooser] = await Promise.all([session.page.waitForEvent("filechooser"), session.page.click("#file-choose")]);
    await chooser.setFiles({ name: "x.tomapp", mimeType: "application/octet-stream", buffer });
  };
  await step("/pack offers an app as a file", async () => {
    for (const s of [maker, friend]) { await s.page.click("#save"); await s.expect("tom-os 0.1"); }
    await shell(maker, `/lua tomos.write_file("apps/gift/main.lua", "print('a gift ' .. 6 * 7)") tomos.write_file("data/gift/mine.txt", "pri" .. "vate")`);
    const key = await keyCode(maker);
    await shell(maker, "/pack gift Ada");
    await maker.expect("signed with this device's key: " + key);
    maker.key = key;
    await maker.page.waitForSelector("#file[open]");
    const [download] = await Promise.all([maker.page.waitForEvent("download"), maker.page.click("#file-save")]);
    if (download.suggestedFilename() !== "gift.tomapp") throw new Error(download.suggestedFilename());
    file = fs.readFileSync(await download.path());
    if (!file.includes("a gift") || file.includes("private")) throw new Error("the file's contents are wrong");
    if (await maker.page.isVisible("#file")) throw new Error("the dialog is still open");
  });
  await step("a friend adds it, having been asked, and runs it", async () => {
    await shell(friend, "/install");
    await choose(friend, file);
    await friend.expect("author, as the sender wrote it (not checked): Ada");
    await friend.expect(`signed with key ${maker.key} (no app here has this key yet)`);
    await friend.expect("1 files, "); // (the question after it ends no line)
    await friend.page.waitForTimeout(300);
    await shell(friend, "y");
    await friend.expect("added; start it with /run gift");
    await shell(friend, "/apps");
    await friend.expect("gift             received version 1, key " + maker.key);
    await shell(friend, `/lua print("data:" .. tostring(tomos.read_file("data/gift/mine.txt")))`);
    await friend.expect("data:nil");
  });
  await step("nothing is added by: no, a damaged file, a changed signed file, a file that is too big, closing the dialog, Ctrl-C", async () => {
    await shell(friend, "/install");
    await choose(friend, file);
    await friend.expect("1 files, "); // (the question after it ends no line)
    await friend.page.waitForTimeout(300);
    await shell(friend, "n");
    await friend.expect("not added");
    for (const at of [0, 40, file.length >> 1, file.length - 1]) {
      const damaged = Buffer.from(file);
      damaged[at] ^= 1;
      await shell(friend, "/install");
      await choose(friend, damaged);
      await friend.expect("[error]");
    }
    for (const part of [Buffer.alloc(0), file.subarray(0, 20), Buffer.concat([file, Buffer.alloc(9)])]) {
      await shell(friend, "/install");
      await choose(friend, part);
      await friend.expect("[error]");
    }
    // changed after it was signed, with the check values made again: only
    // the signature finds it
    const sha = (b) => require("crypto").createHash("sha256").update(b).digest();
    // (one seal, "ml-dsa-87+ed25519": the Ed25519 and ML-DSA-87 public keys
    // and signatures, package.rs)
    const seals = 4 + 4 + 17 + 4 + (32 + 2592 + 64 + 4627);
    const content = Buffer.from(file.subarray(0, file.length - 32 - seals - 32));
    if (!sha(content).equals(file.subarray(content.length, content.length + 32))) throw new Error("not one signature as expected");
    content[content.indexOf("6 * 7")] = "7".charCodeAt(0);
    const resigned = Buffer.concat([content, sha(content), file.subarray(file.length - 32 - seals, file.length - 32)]);
    await shell(friend, "/install");
    await choose(friend, Buffer.concat([resigned, sha(resigned)]));
    await friend.expect("its signature is not right");
    await shell(friend, "/install");
    await choose(friend, Buffer.alloc(700 << 10));
    await friend.until("the refusal", async () => (await friend.page.textContent("#file-text")).includes("too big"));
    await friend.page.click("#file-close");
    await friend.expect("not added");
    await shell(friend, "/install");
    await friend.page.waitForSelector("#file[open]");
    await friend.page.evaluate(() => window.tomos.serial.push(3));
    await friend.expect("not added");
    await friend.until("the dialog to close", async () => !(await friend.page.isVisible("#file")));
    await shell(friend, `/lua local n = 0 for _, f in ipairs(tomos.files()) do if tostring(type(f) == "table" and f.name or f):find("^apps/") then n = n + 1 end end print("apps:" .. n)`);
    await friend.expect("apps:1");
  });
  await step("keys typed before the question do not answer it", async () => {
    await shell(friend, "/install");
    await shell(friend, "y");
    await choose(friend, file);
    await friend.expect("1 files, "); // (the question after it ends no line)
    await friend.page.waitForTimeout(800);
    if (friend.log.includes("added;")) throw new Error("it was added by the early y");
    await shell(friend, "n");
    await friend.expect("not added");
  });

  const phone = await open(browser, url, devices["Pixel 7"]);
  await step("starts at phone size, drawn at the display's density", async () => {
    await phone.page.click("#save");
    await phone.expect("tom-os 0.1");
    const size = await phone.page.evaluate(() => [document.getElementById("screen").width, window.innerWidth, window.devicePixelRatio]);
    if (size[0] !== size[1] * Math.round(size[2])) throw new Error("canvas is " + size[0] + " wide for " + size[1] + " x " + size[2]);
  });
  await step("text from an on-screen keyboard or input method is typed", async () => {
    await phone.page.locator("#typing").focus();
    await phone.page.keyboard.insertText("paint");
    await phone.page.keyboard.insertText("\n");
    await phone.expect("[launch_app] apps/paint/main.lua");
    await phone.until("the drawing pad", async () => (await phone.pixel(200, 400)) === WHITE);
  });
  await step("touch draws in the app", async () => {
    await phone.page.touchscreen.tap(200, 400);
    await phone.until("a dot where the finger was", async () => (await phone.pixel(200, 400)) !== WHITE);
  });

  await browser.close();
  server.close();
  console.log(failed ? `${failed} of ${count} steps failed` : `all ${count} steps passed`);
  process.exit(failed ? 1 : 0);
})();
