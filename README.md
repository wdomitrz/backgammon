// Copyright (c) 2026 Witalis Domitrz <witekdomitrz@gmail.com>
// AGPL License
# Backgammon

Backgammon for two players on one device, or on two: a full-rules board
with the doubling cube, a running match score, and offline play. Two people
with their own phones or laptops can also play each other directly, without
an account and without a server of this app's: press **Link game**, swap one
short code each way through whatever chat they already share, and the two
browsers talk to each other. All the logic, state and rendering are Rust;
the HTML is a static shell; `cargo build` writes a publishable site into
`dist/`.

## Rules

The complete two-player game: points, the bar and re-entry, hitting blots,
blocked points, bear-off (exact and overshoot), the play-as-many-dice-as-
possible rule with the larger-die fallback, the doubling cube with take and
drop, gammon and backgammon scoring, cube-multiplied, and the opening
roll (higher die begins and plays both; a tie rolls again). Dice are the
browser's own randomness; there is no engine opponent — the app is the
board between two people.

## Build

Two steps, because there are two targets. Nothing generated is committed.

```bash
rustup target add wasm32-unknown-unknown
# the generator must be the version Cargo.lock records
cargo install wasm-bindgen-cli --locked \
  --version "$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"

# 1. the site: compile to wasm and generate the JS bindings
cargo build --locked --lib --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir dist --out-name app \
  target/wasm32-unknown-unknown/release/backgammon.wasm

# 2. the rest of the site
touch build.rs
cargo build --release --locked
```

That leaves a publishable `dist/` of nine files. **The order matters**: step
2 derives the service worker's cache name from the wasm, so running it first
would pin that to the previous build. The `touch` matters too — `build.rs`
writes into the source tree, so cargo would otherwise skip the second build
and copy nothing.

`cargo test --locked` needs none of the above: the rules engine is
web-free by construction and its tests run natively.

## Playing

Tap your checker: the points it can reach are outlined. Tap a destination to
move (the largest die that lands there is spent), tap the outlined tray to
bear off, tap the checker again to put it back. Undo takes the turn's moves
back one at a time; Confirm passes the dice once everything playable is
spent. The cube button offers the double before you roll; the other player
takes or drops. The game, the cube and the match score survive a reload.

## Two devices

**Link game** opens a panel with two choices: **Play White** and **Play
Black**. Each player taps one — a short code appears at once, with a **Copy
code** button, to send to the other player by message or email. Both players
can do this at the same time: paste the code you were sent into **The code
they sent you** and tap **Connect**. The panel then says who plays which
colour; close it and the board is live on both sides.

White is the host and Black the guest. The host rolls the opening roll; after that each device may only act on its own turn — a
roll, a move, a confirm, a double, or the take/drop answer to a double — and
the other device's controls for that turn sit greyed. Either player may
resign at any time. New game and Reset match belong to the host.
Every change goes straight from the acting device to the other as the whole
match, so both boards, the cube and the score always agree.

The game travels directly between the two browsers over an encrypted
peer-to-peer connection, so there is no server in the middle and no account
to make. A public STUN server is asked only for each device's address; if it
cannot answer, the two devices on the same network still connect. Connection
codes are under 180 characters, and they are made for one game: closing the
page ends the connection.

On many mobile networks the two phones sit behind carrier NAT that gives
every connection a different public port, so no direct path exists. When
that happens — the direct link fails, or has not come up after a few seconds
— the page switches to a **relay**: the same messages, sealed with a key
derived from your two codes (so the relay cannot read them), go through a
free public broker instead. You can also tap **Use relay instead** directly
once both codes are in. The room is derived from the two codes you already
exchanged — nothing extra to send — and the status line says "Connected
through a relay".

If a connection will not come up, open **Link game** again and unfold
**Details** in the panel: it lists what the attempt has done so far, and
**Copy details** puts that on the clipboard to send on.

## Layout

    src/game.rs            the rules: board, dice, cube, score, storage
    src/link.rs            the two-device protocol: the code format, the message
    src/rtc.rs             the browser side of the link (wasm only)
    src/ui.rs              the browser layer: the only file that touches the DOM
    src/ui.html            the static shell: the board, ids, one script tag
    src/style.css          the family palette and the board's own colours
    src/service-worker.js  install, activate, fetch; one __VERSION__ placeholder
    build.rs               writes the shell files, rasterizes icons, versions the cache
    assets/icon.svg        the icon, committed and authoritative
    dist/                  build output — the site itself, gitignored
    tests/shell.rs         invariants of the committed shell

## Gotchas

- `wasm-bindgen` is **not** on `PATH` in a non-login shell. Call it by
  absolute path, or add `~/.cargo/bin`.
- The generator must be the `wasm-bindgen` version `Cargo.lock` records —
  the `cargo install` line above reads it from there. A mismatch produces
  bindings the page will not load, and it fails with "could not start".
- After changing anything in `src/`, run both build steps again. The wasm is
  not committed, so nothing reminds you.
- Both clippy passes are required (`--all-targets` and
  `--lib --target wasm32-unknown-unknown`): the crate denies warnings, but
  only per target.

## Licence

AGPL-3.0-only. See `LICENSE`.

## Screens

One screen at every size: the board keeps its own ratio, the checkers stay
round, and the controls never reflow the page — in landscape they stand in
a panel beside the board.

<p align="center">
  <img src="docs/screens-phone-before.png" width="200" alt="Portrait before: the board stretched past its ratio and the buttons wrapped">
  <img src="docs/screens-phone-after.png" width="200" alt="Portrait after: a deep board, round checkers, one line of controls">
  <img src="docs/screens-landscape-after.png" width="420" alt="Landscape after: wide board with the controls in a side panel">
  <img src="docs/screens-desktop.png" width="420" alt="Desktop: wide board, controls beside it">
</p>
