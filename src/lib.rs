// Copyright (c) 2026 Witalis Domitrz <witekdomitrz@gmail.com>
// AGPL License
//! Backgammon for two players on one device.
//!
//! The split this family of apps is built on:
//!
//! * [`game`] — the rules: board, dice, bar, bear-off, cube, score. No
//!   `web-sys`, no `js-sys`, no `wasm-bindgen`, so plain `cargo test` runs
//!   the whole rule set natively.
//! * `ui` — the browser layer, compiled only for `wasm32-unknown-unknown`.
//!   Every `document`, `localStorage` and service-worker call lives here,
//!   and nothing else does.
//!
//! `cargo build --release` writes the whole site to `dist/` through `build.rs`.
//! There is no server, no binary and no run step: the build is the product.

#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

pub mod game;
pub mod link;
pub mod relay;

#[cfg(target_arch = "wasm32")]
pub mod mqtt;

#[cfg(target_arch = "wasm32")]
pub mod rtc;

#[cfg(target_arch = "wasm32")]
pub mod ui;

pub use game::{
    Cube, Game, Illegal, Origin, Outcome, Phase, Play, Player, Point, Readout, Roll, Target,
    CHECKERS_PER_PLAYER, STORAGE_KEY,
};
