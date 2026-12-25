// Copyright (c) 2026 Witalis Domitrz <witekdomitrz@gmail.com>
// AGPL License
# backgammon

Backgammon for two players on one device, in the family of small Rust PWAs:
all logic, state and rendering in Rust, a static HTML shell, `cargo build`
produces the whole site in `dist/`, no server and no binary. Fork of
`github.com/wdomitrz/backgammon` (upstream, whose history this repository
carries); development happens here, on the public fork, on `master` alone.

AGPL-3.0-only: see `LICENSE`.

## Build and run

Two builds, because there are two targets. Nothing generated is committed.

```
# 1. the site: compile the crate to wasm and generate the JS bindings
rustup target add wasm32-unknown-unknown
cargo build --locked --lib --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir dist --out-name app \
  target/wasm32-unknown-unknown/release/backgammon.wasm

# 2. the rest of the site
touch build.rs
cargo build --release --locked
```

The order matters: step 2 hashes every file in `dist/` (wasm included) into
the service worker's cache name, so running it first pins the cache to the
previous build; and the `touch` is not redundant, because `build.rs` writes
into the source tree and cargo would skip the second, otherwise identical
build without it. `build.rs` writes in place, under a scratch name, and
never replaces `dist/` — the two wasm artefacts live there and are not its
to delete.

`wasm-bindgen` must be the version `Cargo.lock` records (read it out of the
lock; on this host it is currently 0.2.130). A mismatched generator produces
bindings the page will not load, and the page says only "could not start".

There is **no run step and no server**: the build is the whole story. Any
static file host can publish `dist/`; this box mounts it from `apps.json`.

## Verification

```
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --lib --target wasm32-unknown-unknown -- -D warnings
```

Both clippy passes are required: the crate denies warnings, but only per
target, so a clean host build says nothing about the wasm one. No compiler
flag is needed and none should be added: the crate uses no unstable web-sys
API, and carrying `--cfg=web_sys_unstable_apis` without needing it makes the
wasm clippy run lint a different program from the one that ships.

The release gate does not build the wasm target, so **a green release does
not update the served bytes**: after a release, run both build steps again
in the main worktree (see `release-a-pwa-repo-with-cobalt` notes) and check
`dist/app_bg.wasm` is newer than `src/ui.rs` before calling it deployed.

## Code map

- `game.rs`: the rules engine — board as signed point counts, bars, trays;
  raw per-die plays; `max_usage` search behind the play-as-many-as-possible
  rule; exact and overshoot bear-offs; cube with take/drop; gammon and
  backgammon settle; a compact `to_stored`/`from_stored` that rejects every
  malformed input and starts fresh instead of crashing. 29 unit tests.
- `relay.rs`: the relay fallback's protocol, plain Rust and host-tested (15
  tests): the room code (round trip, refusals, order independence), the
  topic/key derivation, AES-GCM sealing and opening, and the MQTT 3.1.1
  packet codec. `mqtt.rs`: the wasm side — one WebSocket MQTT session
  (`Broker`) and the relay session (`RelayLink`: hello, heartbeat, peer
  timeout).
- `link.rs`: the two-device protocol, plain Rust and host-tested (16 tests):
  the connection-code format — ICE ufrag/pwd, DTLS SHA-256 fingerprint and
  IPv4/mDNS candidates packed to ~120 bytes and base64url-encoded (~170
  characters) — the minimal SDP rebuilt from a code (`sdp_for`), and the one
  wire message, `State`, which is the engine's own stored string.
- `rtc.rs`: wasm-only browser side — one `RtcPeerConnection` + data channel,
  the ICE wait (settles on `complete`, on the null candidate, or after 4s),
  the code exchange and the connection log. No DOM.
- `ui.rs`: the browser layer and the only DOM access. Renders the whole page
  from `Readout` + the legal-play lists every state change; one `act` path
  mutates, renders, persists, and (linked) sends the whole state to the
  other device. The service-worker plumbing (register with an explicit
  scope, ask-and-reload updates, stale-registration release) is the
  template's, unchanged in shape.
- `ui.html`: the shell. 24 point divs, two bar stacks, two trays, the cube
  button, the dice row, controls, the take/drop decision. One script tag,
  the template's dynamic import with the app's own failure text.
- `style.css`: the family palette (dark first, light via media query) and
  the board's fixed colours — the felt and triangles are the same in both
  schemes; the chrome around them follows the reader's scheme.
- `service-worker.js`: install/activate/fetch on an allowlist, cache prefix
  `backgammon-`, one `__VERSION__`, `skipWaiting` only on the page's ask.
- `build.rs`: copies the shell, rasterizes the icon to 192/512 PNGs, hashes
  the two wasm artefacts already in `dist/` into the worker's cache version
  (without them a Rust-only change ships under the same cache name and
  browsers keep serving the old cached app),
  assembles the manifest (no `id`, relative `start_url`/`scope`), versions
  the worker's cache.
- `assets/icon.svg`: the board-and-triangles glyph, `#444444` on
  transparent, sha256 pinned in `tests/shell.rs` and both workflows (the
  three are asserted equal, so they cannot drift).
- `tests/shell.rs`: the shell's executable specification — one script tag,
  the loader shape, the nine-file site derived from `build.rs` and the
  worker's allowlist, the link dialog's side buttons and its parallel
  code-making path, the workflow assertions (generator version from the
  lock, master-and-not-fork deploy gate, artifact handoff, icon digest,
  skipWaiting inside the message handler).

## Two devices

- **One message, the whole match.** Whoever acts sends `link::state_of` (the
  engine's stored string) and the other device adopts it whole; the stored
  parser re-validates every field, so a corrupt or half-understood message
  is refused and the old state stays. There is no host authority and no
  request/answer round trip — backgammon is turn-based, so only one side can
  act at a time.
- **Both codes at once; the DTLS role is fixed by seat.** Each player picks a
  side (Play White = host, Play Black = guest) and *both* immediately make
  their own code: each browser creates an offer, gathers, and encodes its
  endpoints (~120 bytes, base64url, ~171 characters). Neither code depends on
  the other and neither player waits: a pasted code is applied as the
  **answer** to this side's offer (`rtc::Transport::accept`), with the far
  seat's DTLS role — `link::Setup::Active` for the guest (client),
  `Setup::Passive` for the host (server). Both sides create a data channel;
  sending goes on this side's own and both channels carry messages.
- **No withheld host candidates any more.** The earlier sequential flow had
  to leave host candidates out of the offer because a browser seeing one in
  a remote *offer* pruned its own gathering (lost STUN, `.local`-only code).
  Here both sides finish gathering before either code is applied, so the
  prune cannot happen and the rebuilt answer carries every candidate.
- **IPv6 candidates are carried too.** Phones are often IPv6-only or
  IPv6-preferred, and dropping IPv6 leaves a device with no reachable
  address at all. The SDP's `c=` line names the family of the first
  candidate (`IP6 ::` or `IP4 0.0.0.0`).
- **Two STUN servers** (Google and Cloudflare) so one being unreachable
  still gets a public address.
- **Relay fallback for phones that cannot reach each other.** Two phones on
  mobile data sit behind symmetric carrier NAT — every destination gets a
  fresh port, so each ICE pair ends `sent N, recv 0` and no direct path
  exists. Then the same game messages go through a **public MQTT-over-WebSocket
  broker** instead (`broker.hivemq.com:8884`, `broker.emqx.io:8084`, both
  free and account-less; WebSocket over TLS, so NAT does not care). The
  *room* is derived from the two connection codes both players already hold
  (`relay::Room::from_codes`, sorted so order does not matter): a SHA-256
  topic (the broker never sees the codes) and an AES-256-GCM key, fresh
  random nonce per message (`relay::seal`/`open`). Envelopes carry side +
  kind (hello / ping / message). `src/relay.rs` is the pure protocol (host
  tests: room round trip, seal/open + refusals, the MQTT packet codec);
  `src/mqtt.rs` is the wasm side (`Broker` = one WebSocket MQTT session;
  `RelayLink` = room + hello/heartbeat/timeout on a 1 s tick). It starts when
  the player taps **Use relay instead** (shown once both codes are in) or
  automatically when the direct link fails or is still "Connecting" after
  `DIRECT_WAIT_MS` (15 s) — UDP blocked leaves ICE stuck at checking rather
  than failed, hence the deadline. The dialog says "Connected through a
  relay". Both paths reuse `on_message`/`on_open`; the link state is an
  enum `Live::{Direct, Relay}` with one send/details/close surface.
  Verified in two Chromium instances with UDP blocked: the fallback fires
  after ~15 s, the opening roll and a move flow over the relay.
- **The dialog has a Details box.** It shows the connection's own log
  (candidates, state changes) and ends with the
  live states, refreshed every 400 ms while open, with "Copy details" — a
  stuck connection can be reported without a browser console.
- **Seats gate the controls.** Host = White, guest = Black (`App::seat`,
  `App::may_act`). The side not on turn sees its turn controls greyed; the
  opening roll is the host's alone (it has no turn owner yet, so two rolls
  would race); New game and Reset match are the host's; either side may
  resign at any time (`Game::resign(seat)`), and a standing double is
  answered only by the seat that must answer it.
- **A reload loses the link, not the position.** The game is stored locally
  as usual; a mid-link reload comes back as a shared-board game.

## Decisions worth remembering

- Points are numbered as printed: 1 at White's six-point rim, 24 at Black's.
  White travels 24→1 and bears off from 1–6; Black travels 1→24 and bears
  off from 19–24. Every direction question goes through `Player::forward`,
  `Player::entry` and `Player::distance` so the two never drift apart.
- The board is `[i8; 24]` of signed counts (positive Black, negative
  White). A point can only ever hold one player's checkers, and the sign
  encodes whose; every accessor hides the convention from its caller.
- Opening roll: one die each, higher die begins and plays both dice rolled —
  the common rule, and the reason `started` exists as its own flag: later
  games begin with the previous winner rolling normal dice.
- Doubling is allowed only before rolling, by the player on turn, and only
  by the holder (or either player while the cube is in the middle). A drop
  scores the face *before* the offer, as the cube is played in person.
- A dropped-double game and a resignation both end the game immediately and
  are recorded as `Outcome::Drop`/`Outcome::Single`; the next game hands the
  dice to the previous winner.
- Storage: a match that was never touched writes nothing at all
  (`to_stored` returns `None`); a touched one stores the whole state, and
  the parser requires fifteen checkers per side, dice-consistent placed
  moves, a phase that agrees with the offer/roll/result fields, and a
  power-of-two cube — anything else is a fresh match.
- `INSTRUCTIONS.md` (the template's contract) was deleted on purpose: the
  app inherited the rules by following them, and the file itself was the
  template's to carry.

## Known limitations

- No threefold-repetition or fifty-move-style draw rules — backgammon has
  neither, but the match has no score cap and no match-length play-to-N.
- Dice come from `Math.random`; there is no seed, no roll history, no
  fairness audit beyond the browser's own generator.
- No engine opponent, no network play, no hint system: the app is a board
  for two people in the room, by design.
