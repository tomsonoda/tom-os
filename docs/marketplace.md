# Selling apps and things in apps: what the design has, and what it needs

Nothing here sells anything yet. These are the decisions that would be hard
to change once packages are in other people's hands.

## What cannot be had

tom-os is free software on a device its owner controls. Its owner can read,
copy and change any app, and any file. So **nothing on the device can be the
proof that something was paid for**, and no copy protection is attempted.
What can be had: honest people are treated right, the shop knows what each
account has bought, and what is worth money in an app (shared high scores,
downloads, online play) is decided by a server.

## In place

| Decision | Where |
|---|---|
| An app has an identity apart from its folder's name: the SHA-256 of its content, and an `id` a shop can assign | `package.rs` |
| Version, title in any language, author, least API, "not to be passed on"; later facts can be added, and ones that must be understood are refused by older systems (`!`) | `package.rs` |
| Seals (a publisher's or shop's signature, a receipt) can be added without changing what identifies the app | `package.rs` |
| Passing an app on unchanged keeps its identity; one that was changed loses it and names what it was made from | `apps::pack`, `fs::Origin` |
| Where an app came from is kept by the kernel, not in files: apps and the model cannot forge it | `fs.rs`, `store.rs` |
| An app's data belongs to that app: one with the same name later does not find it | `fs::program_changed` |
| What a later version keeps (purchases) survives starting an older one | `store.rs`, `OTHERS` |
| Questions are asked by the kernel at the prompt, apps cannot write there, and keys typed before a question do not answer it | `shell::console_yes` |
| The model sees no data, and has no way to answer a question | `vault.rs`, `agent.rs` |
| Apps may be under any terms | README, License |

## Needed before anything is sold

1. **Checking signatures.** There are signatures now (ML-DSA-87 with
   Ed25519, a key per device, updates from the same key keep the data), but
   written here (`rust/src/mldsa.rs`, `rust/src/curve25519.rs`), checked only
   against OpenSSL's results and not
   reviewed by anybody else; for money, a reviewed implementation (or a review
   of this one) comes first. Still missing: the shop's key in the kernel, and a
   way to replace and to revoke keys.
2. **Connections nobody can read or change** (TLS) to the shop, and for that
   the right time. Random numbers come from hardware sources now
   (`rust/src/random.rs`).
   Plain HTTP must never carry an account or a purchase.
3. **A place for the account's secret.** The storage is not encrypted, so
   nothing that can spend money may be kept in it. Prefer paying on another
   device: the phone shows a code, the buyer pays in their own browser, the
   shop records it. No card numbers in tom-os.
4. **A purchase screen that apps cannot imitate.** An app can draw anything
   below the status bar. Paying on another device solves most of this; what
   remains is a screen of the kernel's, reached by a gesture apps do not get,
   with the price and the seller as the shop has them, not the app.
5. **What the app may ask:** "does this user have item X?", answered by the
   kernel from a receipt the shop signed (a record of a new kind beside `F`,
   `S` and `A`), never from the app's data, which its user can edit; and
   "offer item X", which only opens the kernel's screen. No app, and no
   model, completes a purchase; limits and a switch for children.
6. **The server:** accounts, purchases that can be restored on a new device,
   refunds, payouts, checking apps before they are listed, reporting and
   taking down. For private, honest selling between friends this is needed
   too: a receipt is only worth something if somebody trusted signed it.
7. **Room:** 512 KiB per app and 16 MiB in all are for small games; images
   and sound files are not supported. The numbers are in `vault.rs` and
   `package.rs`.

## To ask people who know

- Japanese law, for a start: 特定商取引法 (what sellers must state),
  資金決済法 (points or coins bought in advance; passing money on to
  sellers), purchases by minors, consumption tax, and who the seller is, the
  author or the shop. Other countries have their own.
- The terms of the LLM's provider on selling what it helped make, and that
  each user needs their own access to it.
- Apps that resemble somebody's game: names, characters, pictures, music.
- Contributions to tom-os: without an agreement with contributors, its
  license cannot be changed or supplemented later.
