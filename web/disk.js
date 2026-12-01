// SPDX-License-Identifier: GPL-2.0-only
// The disk of the browser version: what tom-os keeps is in this browser's
// IndexedDB, as blocks (those that are not blank). The kernel reads and
// writes a copy in memory, at once; a save reaches IndexedDB as a single
// transaction, so either all of it is kept or none of it.

export const BLOCK = 4096;
const BLOCKS = 16384; // 64 MiB: must stay what it is, or old disks are refused

// The browser keeps data for a whole site; several pages of one site (other
// projects on GitHub Pages) must not take each other's for their own.
const NAME = "tom-os " + new URL(".", location.href).pathname;

const kept = new Map(); // block number -> its bytes
const dirty = new Set(); // written and not yet in IndexedDB
let db = null;
let busy = false, again = false; // a transaction is under way; another is wanted
let trouble = ""; // why nothing is kept, or the last save failed
let onSettled = () => {};
let askedToPersist = false;

const result = (request) => new Promise((resolve, reject) => {
  request.onsuccess = () => resolve(request.result);
  request.onerror = () => reject(request.error);
});

// Only one page at a time may write: two would overwrite each other's work.
// (A page that is being reloaded gives the lock up a moment late.)
function lock() {
  return new Promise((resolve, reject) => {
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), 2000);
    navigator.locks.request(NAME, { signal: abort.signal }, () => {
      clearTimeout(timer);
      resolve();
      return new Promise(() => {}); // held for as long as the page lives
    }).catch(reject);
  });
}

function openDatabase() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(NAME, 1);
    const timer = setTimeout(() => reject(new Error("the browser's storage does not answer")), 5000);
    request.onupgradeneeded = () => request.result.createObjectStore("blocks");
    request.onsuccess = () => { clearTimeout(timer); resolve(request.result); };
    request.onerror = () => { clearTimeout(timer); reject(request.error); };
  });
}

// Reads what is kept. Never fails: without a disk tom-os runs all the same.
export async function open(settled) {
  onSettled = settled;
  if (!navigator.locks || !globalThis.indexedDB) {
    trouble = "this browser or page (not https) has no storage for it";
    return;
  }
  try {
    await lock();
  } catch {
    trouble = "tom-os is already open in another tab or window";
    return;
  }
  try {
    const opened = await openDatabase();
    const store = opened.transaction("blocks").objectStore("blocks");
    const [keys, values] = await Promise.all([result(store.getAllKeys()), result(store.getAll())]);
    keys.forEach((key, i) => kept.set(key, values[i]));
    opened.onversionchange = () => opened.close(); // it is being erased
    db = opened;
  } catch (error) {
    kept.clear();
    trouble = String(error?.message || error);
  }
}

function commit() {
  if (dirty.size === 0) { trouble = ""; return; }
  const writing = [...dirty];
  dirty.clear();
  busy = true;
  let finished = false;
  const done = (error) => {
    if (finished) return;
    finished = true;
    busy = false;
    trouble = error ? String(error.message || error) : "";
    if (error) for (const at of writing) dirty.add(at); // next time
    if (again && !error) { again = false; commit(); }
    again = false;
    onSettled();
  };
  try {
    const transaction = db.transaction("blocks", "readwrite", { durability: "strict" });
    transaction.oncomplete = () => done(null);
    transaction.onabort = () => done(transaction.error || new Error("the browser did not save"));
    const store = transaction.objectStore("blocks");
    try {
      for (const at of writing) {
        const bytes = kept.get(at);
        if (bytes) store.put(bytes, at); else store.delete(at);
      }
    } catch (error) {
      transaction.abort(); // all or nothing
      throw error;
    }
  } catch (error) {
    done(error);
  }
  if (!askedToPersist) {
    askedToPersist = true; // ask the browser not to clear it by itself
    navigator.storage?.persist?.().catch(() => {});
  }
}

export const blocks = () => (db ? BLOCKS : 0);
export const why = () => trouble;
/** 0: everything is kept, 1: being written, 2: the last save failed */
export const state = () => (busy || again ? 1 : trouble ? 2 : 0);

/** Copies `count` blocks from `at` on into `out`. */
export function read(at, out, count) {
  for (let i = 0; i < count; i++) {
    const bytes = kept.get(at + i);
    const place = out.subarray(i * BLOCK, (i + 1) * BLOCK);
    if (bytes) place.set(bytes); else place.fill(0);
  }
}

export function write(at, data, count) {
  for (let i = 0; i < count; i++) {
    const bytes = data.slice(i * BLOCK, (i + 1) * BLOCK);
    if (bytes.some((b) => b !== 0)) kept.set(at + i, bytes); else kept.delete(at + i);
    dirty.add(at + i);
  }
}

// The kernel writes several times for one save without giving up control;
// the transaction starts once it has, and holds all of it.
export function flush() {
  if (again) return;
  again = true;
  if (!busy) queueMicrotask(() => { if (!busy && again) { again = false; commit(); } });
}

/** Removes everything that is kept; the page must be loaded anew after it. */
export async function erase() {
  if (!db) throw new Error(trouble || "nothing is kept");
  db.close();
  await new Promise((resolve, reject) => {
    const request = indexedDB.deleteDatabase(NAME);
    request.onsuccess = resolve;
    request.onerror = () => reject(request.error);
    // (it may have to wait for a save that is under way)
  });
}
