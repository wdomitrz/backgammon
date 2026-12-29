// Copyright (c) 2026 Witalis Domitrz <witekdomitrz@gmail.com>
// AGPL License
//! The browser layer: the only file that talks to the DOM.
//!
//! Every decision — what a tap means, which moves exist, what the status
//! line says, what is worth storing — was made in [`crate::game`] and is
//! unit tested there. What is left here is `get_element_by_id`,
//! `set_text_content`, `add_event_listener`, and nothing that could have
//! been written down as a rule.
//!
//! The entry point is `#[wasm_bindgen(start)]`, so the loader in `ui.html`
//! needs no argument list, no callback name and no glue: importing the
//! module runs the app.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, HtmlButtonElement, Window};

use crate::game::{Game, Origin, Phase, Player, Point, Target, STORAGE_KEY};
use crate::link;
use crate::mqtt::RelayLink;
use crate::relay::{Room, Side as RelaySide};
use crate::rtc::{Seat, Transport};

/// The app's mutable state: the game, plus which checker is picked up.
///
/// `Rc<RefCell<_>>` because wasm has no threads and the event handlers below
/// are plain closures, not `'static` Rust threads. The rule that keeps this
/// honest: a handler borrows, mutates, drops the borrow, and then renders.
/// It never renders from inside a borrow.
type State = Rc<RefCell<App>>;

/// The game plus the player's in-progress pick: which checker is lifted.
struct App {
    game: Game,
    selected: Option<Origin>,
    /// The direct link to the other player's device, when there is one.
    link: Link,
}

/// Which end of a direct link this page is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The page that made the offer. It plays White.
    Host,
    /// The page that answered. It plays Black.
    Guest,
}

/// A live channel to the other player: the direct WebRTC link, or the relay
/// fallback that carries the same messages through a public broker when no
/// direct path can be opened (two phones behind carrier NAT).
#[derive(Clone)]
enum Live {
    /// The direct WebRTC data channel.
    Direct(Rc<Transport>),
    /// The relay fallback.
    Relay(Rc<RelayLink>),
}

impl Live {
    /// Send one message text, if the channel is ready.
    fn send(&self, text: &str) -> bool {
        match self {
            Self::Direct(transport) => transport.send(text),
            Self::Relay(relay) => relay.send(text),
        }
    }

    /// The channel's own log, for the Details box.
    fn details(&self) -> String {
        match self {
            Self::Direct(transport) => transport.details(),
            Self::Relay(relay) => relay.details(),
        }
    }

    /// The channel's state as a word.
    fn connection_state(&self) -> &'static str {
        match self {
            Self::Direct(transport) => transport.connection_state(),
            Self::Relay(relay) => relay.connection_state(),
        }
    }

    /// Whether the channel is the relay.
    fn is_relay(&self) -> bool {
        matches!(self, Self::Relay(_))
    }

    /// Hang up.
    fn close(&self) {
        match self {
            Self::Direct(transport) => transport.close(),
            Self::Relay(relay) => relay.close(),
        }
    }
}

/// The link this page has, if any.
struct Link {
    role: Option<Role>,
    live: Option<Live>,
    connected: bool,
    /// This side's own connection code (direct link), kept so the relay
    /// room can be derived from the two codes.
    own_code: Option<String>,
    /// The other side's code, once pasted.
    peer_code: Option<String>,
    /// The relay fallback was started (so the failure path starts it once).
    fallback_started: bool,
    /// When the peer's code was accepted (`now_ms()`), so a direct link that
    /// never comes up can be given up on after a while.
    connect_started_ms: f64,
}

impl Link {
    const fn none() -> Self {
        Self {
            role: None,
            live: None,
            connected: false,
            own_code: None,
            peer_code: None,
            fallback_started: false,
            connect_started_ms: 0.0,
        }
    }
}

impl App {
    /// The colour this device plays, or `None` on a shared board where the
    /// two players take turns at the same screen.
    fn seat(&self) -> Option<Player> {
        match self.link.role {
            Some(Role::Host) => Some(Player::White),
            Some(Role::Guest) => Some(Player::Black),
            None => None,
        }
    }

    /// Whether this device may act now: no link (shared board), or the turn
    /// belongs to this device's seat — which for a standing double means the
    /// side that must answer it. The opening roll is the host's: it has no
    /// turn owner yet (the roll decides that), so only one device may make
    /// it or the two rolls would race to overwrite each other.
    fn may_act(&self) -> bool {
        let Some(seat) = self.seat() else {
            return true;
        };
        if self.game.awaiting_start() {
            return self.link.role == Some(Role::Host);
        }
        if let Some((doubler, _)) = self.game.offer() {
            return doubler.opponent() == seat;
        }
        self.game.turn() == seat
    }

    /// Whether the link is up and messages can be sent.
    fn linked(&self) -> bool {
        self.link.connected && self.link.live.is_some()
    }

    /// Send `text` over the link if there is an open one.
    fn send(&self, text: &str) -> bool {
        match &self.link.live {
            Some(live) if self.link.connected => live.send(text),
            _ => false,
        }
    }
}

/// The scope this app's worker is registered for.
///
/// Stated rather than inherited, and it is the one string that has to agree
/// with `src/service-worker.js`: the worker resolves its own directory the
/// same way, from `self.location`.
const SCOPE: &str = "./";

/// How long to wait for the direct link before trying the relay instead.
/// Longer than any working WebRTC connection takes to come up, short enough
/// that two players do not sit staring at "Connecting…".
const DIRECT_WAIT_MS: f64 = 15_000.0;

/// The current time in milliseconds since the epoch, for the direct link's
/// deadline (an elapsed span, never a calendar time).
fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// Start the app.
///
/// Runs automatically when the page's dynamic import resolves, because the
/// loader in `ui.html` is `import('./app.js').then(m => m.default())` and
/// `default` is this start function.
///
/// # Errors
///
/// When there is no window or no document to build the app in — a headless
/// or non-browser context. The rejection is what the loader's `.catch`
/// reports; there is nothing else to do with it.
#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("no document"))?;

    let state: State = Rc::new(RefCell::new(App {
        game: load(&window),
        selected: None,
        link: Link::none(),
    }));

    render(&document, &state);
    bind(&window, &document, &state);
    // Owned clones, because the spawned future outlives this function.
    let offline: Window = window.clone();
    spawn_local(announce_offline(offline));
    Ok(())
}

/// Read the persisted game, falling back to a fresh match.
///
/// A `localStorage` that throws — Safari in private mode, a browser with
/// site data blocked — is a normal condition, not an error worth failing
/// startup over. The game's own parser rejects everything malformed.
fn load(window: &Window) -> Game {
    window
        .local_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.get_item(STORAGE_KEY).ok().flatten())
        .map(|raw| Game::from_stored(Some(&raw)))
        .unwrap_or_default()
}

/// Persist the game, or clear the key when the match is untouched again.
///
/// Clearing rather than writing a fresh-match blob is what
/// [`Game::to_stored`] asks for: a match reset to its first visit leaves
/// nothing behind.
fn store(window: &Window, game: &Game) {
    let Some(storage) = window.local_storage().ok().flatten() else {
        return;
    };
    let result = match game.to_stored() {
        Some(value) => storage.set_item(STORAGE_KEY, &value),
        None => storage.remove_item(STORAGE_KEY),
    };
    if let Err(error) = result {
        warn("could not save the game", &error);
    }
}

/// Run one interaction: mutate the state, and when it changed, render and
/// save. The whole application loop is this one function; there is no
/// framework, no virtual DOM and no diffing.
fn act<F>(document: &Document, window: &Window, state: &State, mutate: F)
where
    F: FnOnce(&mut App) -> bool,
{
    let changed = {
        let mut app = state.borrow_mut();
        mutate(&mut app)
    };
    if changed {
        render(document, state);
        store(window, &state.borrow().game);
        // Over a link the acting device tells the other one the whole match
        // as it stands now; the other side adopts it.
        let app = state.borrow();
        if app.linked() {
            let message = link::state_of(&app.game).to_text();
            let _ = app.send(&message);
        }
    }
}

/// Draw the whole page from the state.
///
/// Every text node and every class this app owns is written here, from the
/// state, on every change. Nothing in the DOM is a source of truth.
fn render(document: &Document, state: &State) {
    let app = state.borrow();
    let game = &app.game;
    let readout = game.readout();
    let mover = game.turn();
    let moving = game.phase() == Phase::Moving;

    // The moves possible right now, and — when a checker is lifted — the
    // destinations it can reach. These two lists are the whole interaction
    // model: everything clickable is in one of them.
    let plays = if moving {
        game.legal_plays()
    } else {
        Vec::new()
    };
    let mut movable: Vec<Origin> = plays.iter().map(|play| play.from).collect();
    movable.sort();
    movable.dedup();
    let targets: Vec<Target> = match app.selected {
        Some(from) if moving => game.reachable_targets(from),
        _ => Vec::new(),
    };
    let off_is_target = targets.contains(&Target::Off);

    // The state line: the engine's own words, plus the seat this device is
    // playing when the match is linked, so each player can tell whose turn
    // the words are about.
    let mut status = readout.status.clone();
    if let Some(seat) = app.seat() {
        let _ = write!(status, " — you play {}", seat.name());
    }
    set_text(document, "status", &status);
    let may_act = app.may_act();
    let (black_games, black_points, white_games, white_points) = readout.score;
    set_text(
        document,
        "match",
        &format!("{black_games}–{white_games} games · {black_points}–{white_points} pts"),
    );

    // The 24 points. Each stack is cleared and rebuilt: a backgammon board
    // is small enough that diffing would be more state, not less.
    for index in 1..=24 {
        let Some(point) = Point::new(i16::try_from(index).ok().unwrap_or(0)) else {
            continue;
        };
        let black = game.black_on(point);
        let white = game.white_on(point);
        let (count, player) = if black > 0 {
            (black, Player::Black)
        } else {
            (white, Player::White)
        };
        let origin = Origin::Point(point);
        let is_target = targets.contains(&Target::Point(point));
        let is_source = movable.contains(&origin);
        let is_selected = app.selected == Some(origin);

        let Some(point_element) = element(document, &format!("point-{index}")) else {
            continue;
        };
        point_element.set_class_name(if is_target { "point target" } else { "point" });
        if let Some(stack) = point_element.last_element_child() {
            fill_stack(
                document,
                &stack,
                count,
                player,
                is_source && !is_selected,
                is_selected,
                5,
            );
        }
    }

    // The bar: White re-enters through the top half, Black through the
    // bottom, each stack beside the home board it enters into.
    let bar_selectable = moving && movable.contains(&Origin::Bar);
    if let Some(stack) = element(document, "bar-stack-white") {
        fill_stack(
            document,
            &stack,
            game.bar(Player::White),
            Player::White,
            bar_selectable && app.selected != Some(Origin::Bar),
            app.selected == Some(Origin::Bar),
            3,
        );
    }
    if let Some(stack) = element(document, "bar-stack-black") {
        fill_stack(
            document,
            &stack,
            game.bar(Player::Black),
            Player::Black,
            bar_selectable && app.selected != Some(Origin::Bar),
            app.selected == Some(Origin::Bar),
            3,
        );
    }

    // The bear-off trays.
    set_text(document, "off-black", &game.off(Player::Black).to_string());
    set_text(document, "off-white", &game.off(Player::White).to_string());
    if let Some(tray) = element(document, "tray-black") {
        let mine = off_is_target && mover == Player::Black;
        tray.set_class_name(if mine { "tray target" } else { "tray" });
    }
    if let Some(tray) = element(document, "tray-white") {
        let mine = off_is_target && mover == Player::White;
        tray.set_class_name(if mine { "tray target" } else { "tray" });
    }

    // The doubling cube: its face, and whether the player on turn may lift
    // it now.
    if let Some(cube) = button(document, "cube") {
        cube.set_text_content(Some(&readout.cube_value.to_string()));
        cube.set_disabled(!readout.can_double);
    }

    // The dice of the turn, spent faces dimmed.
    if let Some(dice) = element(document, "dice") {
        dice.set_inner_html("");
        for (face, spent) in &readout.dice {
            let Ok(die) = document.create_element("div") else {
                break;
            };
            die.set_class_name(if *spent { "die spent" } else { "die" });
            die.set_text_content(Some(&face.to_string()));
            if dice.append_child(&die).is_err() {
                break;
            }
        }
    }

    // The controls, greyed from the state and never from the DOM. Across a
    // link the controls that belong to the turn are only live on the device
    // whose turn it is: the other device sees them greyed rather than
    // acting out of turn.
    if let Some(roll) = button(document, "action-roll") {
        let label = if game.awaiting_start() {
            "Roll for start"
        } else {
            "Roll"
        };
        roll.set_text_content(Some(label));
        roll.set_disabled(!(readout.can_roll && may_act));
    }
    if let Some(undo) = button(document, "action-undo") {
        undo.set_disabled(!(readout.can_undo && may_act));
    }
    if let Some(confirm) = button(document, "action-confirm") {
        confirm.set_disabled(!(readout.can_confirm && may_act));
    }
    if let Some(resign) = button(document, "action-resign") {
        // Resigning is not a turn action: a player may give up at any time.
        resign.set_hidden(readout.can_next_game);
    }
    // Starting the next game and resetting the match belong to the host: on
    // a link the guest would otherwise see a control that does nothing.
    let manages = app.link.role != Some(Role::Guest);
    if let Some(next) = button(document, "action-next") {
        next.set_hidden(!readout.can_next_game || !manages);
        next.set_disabled(!manages);
    }
    if let Some(reset) = button(document, "action-reset") {
        reset.set_hidden(game.untouched() || !manages);
        reset.set_disabled(!manages);
    }
    if let Some(cube) = button(document, "cube") {
        cube.set_disabled(!(readout.can_double && may_act));
    }

    // The take-or-drop decision, only while a double stands — and only on
    // the device that has to answer it.
    set_hidden(document, "decision", readout.must_answer.is_none());
    if let Some((_, value)) = readout.offer {
        set_text(document, "action-take", &format!("Take {value}"));
    }
    if let Some(answer) = button(document, "action-take") {
        answer.set_disabled(!may_act);
    }
    if let Some(answer) = button(document, "action-drop") {
        answer.set_disabled(!may_act);
    }
}

/// Fill one stack container with `count` checkers of `player`.
///
/// Beyond `max_visible` the pile collapses into one counted checker, which
/// is how a printed board shows fifteen on a point. `pickable` rings the
/// checker the player on turn may lift; `selected` rings the lifted one.
/// Only the outermost checker carries a ring: one per origin, not one per
/// checker in the pile.
fn fill_stack(
    document: &Document,
    stack: &Element,
    count: usize,
    player: Player,
    pickable: bool,
    selected: bool,
    max_visible: usize,
) {
    stack.set_inner_html("");
    if count == 0 {
        return;
    }
    let visible = count.min(max_visible);
    for position in 0..visible {
        let Ok(checker) = document.create_element("div") else {
            return;
        };
        let side = match player {
            Player::Black => "black",
            Player::White => "white",
        };
        let outermost = position + 1 == visible;
        let mut class = format!("checker {side}");
        if pickable && outermost {
            class.push_str(" movable");
        }
        if selected && outermost {
            class.push_str(" selected");
        }
        checker.set_class_name(&class);
        if count > max_visible && outermost {
            checker.set_text_content(Some(&count.to_string()));
        }
        if stack.append_child(&checker).is_err() {
            return;
        }
    }
}

/// A die face in 1 to 6. `random` returns 0 or more, below 1; the multiply
/// and floor land in 0 to 5, and the plus-one makes it a die face.
fn draw_face() -> u8 {
    let roll = js_sys::Math::random();
    (1.0 + roll * 6.0).floor() as u8
}

/// The mutation a simple control performs, and the id it is bound to.
type SimpleBinding = (&'static str, Box<dyn Fn(&mut App)>);

/// Bind every control.
///
/// The closures capture owned `Rc` clones, not the borrowed handles above:
/// a closure passed to `Closure::new` must be `'static`, and a listener
/// that outlives the call to `bind` is exactly the point. `forget` is the
/// correct owner: the closure must outlive `bind` or the listener dangles.
fn bind(window: &Window, document: &Document, state: &State) {
    let window: Rc<Window> = Rc::new(window.clone());
    let document: Rc<Document> = Rc::new(document.clone());

    for index in 1..=24 {
        let Some(point_index) = u8::try_from(index)
            .ok()
            .filter(|index| (1..=24).contains(index))
        else {
            continue;
        };
        let Some(node) = element(&document, &format!("point-{index}")) else {
            continue;
        };
        let state = Rc::clone(state);
        let document = Rc::clone(&document);
        let window = Rc::clone(&window);
        let handler = Closure::<dyn FnMut()>::new(move || {
            act(&document, &window, &state, |app| {
                point_tapped(app, point_index)
            });
        });
        listen(&node, handler);
    }

    let bar = [
        ("bar-stack-white", Player::White),
        ("bar-stack-black", Player::Black),
    ];
    for (id, player) in bar {
        let Some(node) = element(&document, id) else {
            continue;
        };
        let state = Rc::clone(state);
        let document = Rc::clone(&document);
        let window = Rc::clone(&window);
        let handler = Closure::<dyn FnMut()>::new(move || {
            act(&document, &window, &state, |app| bar_tapped(app, player));
        });
        listen(&node, handler);
    }

    let tray = [("tray-white", Player::White), ("tray-black", Player::Black)];
    for (id, player) in tray {
        let Some(node) = element(&document, id) else {
            continue;
        };
        let state = Rc::clone(state);
        let document = Rc::clone(&document);
        let window = Rc::clone(&window);
        let handler = Closure::<dyn FnMut()>::new(move || {
            act(&document, &window, &state, |app| tray_tapped(app, player));
        });
        listen(&node, handler);
    }

    let simple: [SimpleBinding; 9] = [
        (
            "cube",
            Box::new(|app: &mut App| {
                app.selected = None;
                let turn = app.game.turn();
                let _ = app.game.double(turn);
            }),
        ),
        (
            "action-roll",
            Box::new(|app: &mut App| {
                app.selected = None;
                let faces = [draw_face(), draw_face()];
                let _ = if app.game.awaiting_start() {
                    app.game.roll_for_start(faces)
                } else {
                    app.game
                        .roll_dice(faces)
                        .map(|roll| (app.game.turn(), roll))
                };
            }),
        ),
        (
            "action-undo",
            Box::new(|app: &mut App| {
                if app.game.undo().is_ok() {
                    app.selected = None;
                }
            }),
        ),
        (
            "action-confirm",
            Box::new(|app: &mut App| {
                app.selected = None;
                let _ = app.game.confirm();
            }),
        ),
        (
            "action-resign",
            Box::new(|app: &mut App| {
                // A shared board resigns the side to move, which is the one
                // holding the checkers; a linked device resigns its own seat,
                // even when the other side is to move.
                let Some(seat) = app.seat() else {
                    app.selected = None;
                    let turn = app.game.turn();
                    let _ = app.game.resign(turn);
                    return;
                };
                if !app.linked() {
                    return;
                }
                app.selected = None;
                let _ = app.game.resign(seat);
            }),
        ),
        (
            "action-next",
            Box::new(|app: &mut App| {
                app.selected = None;
                let _ = app.game.next_game();
            }),
        ),
        (
            "action-reset",
            Box::new(|app: &mut App| {
                app.game = Game::new();
                app.selected = None;
            }),
        ),
        (
            "action-take",
            Box::new(|app: &mut App| {
                let Some((doubler, _)) = app.game.offer() else {
                    return;
                };
                app.selected = None;
                let _ = app.game.take(doubler.opponent());
            }),
        ),
        (
            "action-drop",
            Box::new(|app: &mut App| {
                let Some((doubler, _)) = app.game.offer() else {
                    return;
                };
                app.selected = None;
                let _ = app.game.drop_cube(doubler.opponent());
            }),
        ),
    ];
    for (id, mutate) in simple {
        let Some(node) = element(&document, id) else {
            continue;
        };
        let state = Rc::clone(state);
        let document = Rc::clone(&document);
        let window = Rc::clone(&window);
        let gated = !matches!(id, "action-resign" | "action-next" | "action-reset");
        let host_only = matches!(id, "action-next" | "action-reset");
        let handler = Closure::<dyn FnMut()>::new(move || {
            act(&document, &window, &state, |app| {
                if gated && !app.may_act() {
                    return false;
                }
                if host_only && app.link.role == Some(Role::Guest) {
                    return false;
                }
                mutate(app);
                true
            });
        });
        listen(&node, handler);
    }

    bind_link(&window, &document, state);
}

/// Bind the link dialog's controls and the button that opens it.
///
/// The dialog is a small copy-paste exchange: the host makes a code, the
/// guest answers it with one of their own, the host pastes that back, and
/// the channel opens. Every step writes its status line into
/// `#link-status` and shows the one block of the dialog that step needs.
fn bind_link(window: &Rc<Window>, document: &Rc<Document>, state: &State) {
    // The button that opens the dialog.
    if let Some(node) = element(document, "link-open") {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        let handler = Closure::<dyn FnMut()>::new(move || {
            let connected = state.borrow().linked();
            let status = if connected {
                "Already connected. Each player moves their own checkers."
            } else {
                "Pick a side to make your code. Both codes can be sent at the same time."
            };
            link_panel(&document, &state, status, None, None, Some(true));
            if let Some(dialog) = dialog(&document) {
                let _ = dialog.show_modal();
            }
        });
        listen(&node, handler);
    }

    if let Some(node) = element(document, "link-close") {
        let document = Rc::clone(document);
        let handler = Closure::<dyn FnMut()>::new(move || {
            if let Some(dialog) = dialog(&document) {
                dialog.close();
            }
        });
        listen(&node, handler);
    }

    if let Some(node) = element(document, "link-create") {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        let window = Rc::clone(window);
        let handler = Closure::<dyn FnMut()>::new(move || {
            start_side(&document, &state, &window, Role::Host);
        });
        listen(&node, handler);
    }

    if let Some(node) = element(document, "link-join") {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        let window = Rc::clone(window);
        let handler = Closure::<dyn FnMut()>::new(move || {
            start_side(&document, &state, &window, Role::Guest);
        });
        listen(&node, handler);
    }

    if let Some(node) = element(document, "link-copy") {
        let document = Rc::clone(document);
        let handler = Closure::<dyn FnMut()>::new(move || {
            let Some(code) = text_area(&document, "link-code") else {
                return;
            };
            let value = code.value();
            if value.is_empty() {
                return;
            }
            code.select();
            let Some(window) = web_sys::window() else {
                return;
            };
            let navigator = window.navigator();
            let promise = navigator.clipboard().write_text(&value);
            let document = Rc::clone(&document);
            spawn_local(async move {
                if JsFuture::from(promise).await.is_err() {
                    set_text(
                        &document,
                        "link-status",
                        "Could not copy automatically — the code is selected, copy it by hand.",
                    );
                    if let Some(code) = text_area(&document, "link-code") {
                        code.select();
                    }
                } else {
                    set_text(
                        &document,
                        "link-status",
                        "Code copied. Send it to the other player.",
                    );
                }
            });
        });
        listen(&node, handler);
    }

    // "Copy details": put the connection log on the clipboard, selecting it
    // instead when the clipboard is refused.
    if let Some(node) = element(document, "link-copy-log") {
        let document = Rc::clone(document);
        let handler = Closure::<dyn FnMut()>::new(move || {
            let Some(log) = text_area(&document, "link-log") else {
                return;
            };
            let text = log.value();
            if text.is_empty() {
                return;
            }
            log.select();
            let Some(window) = web_sys::window() else {
                return;
            };
            let navigator = window.navigator();
            let promise = navigator.clipboard().write_text(&text);
            spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        });
        listen(&node, handler);
    }

    // Refresh the details box while the dialog is open, so the log and the
    // live states keep up as the attempt progresses.
    {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        thread_local! {
            static RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if !RUNNING.with(std::cell::Cell::get) {
            RUNNING.with(|running| running.set(true));
            let callback = Closure::<dyn FnMut()>::new(move || {
                // The relay fallback must switch whether or not the dialog
                // is still on screen; the dialog's own boxes are only
                // touched while it is.
                report_failure(&document, &state);
                if dialog(&document).is_some_and(|dialog| dialog.open()) {
                    refresh_stats(&state);
                    refresh_log(&document, &state);
                }
            });
            if let Some(window) = web_sys::window() {
                let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(
                    callback.as_ref().unchecked_ref(),
                    400,
                );
            }
            callback.forget();
        }
    }

    if let Some(node) = element(document, "link-via-relay") {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        let handler = Closure::<dyn FnMut()>::new(move || {
            let (own, peer) = {
                let app = state.borrow();
                (app.link.own_code.clone(), app.link.peer_code.clone())
            };
            if let (Some(own), Some(peer)) = (own, peer) {
                if !state.borrow().link.fallback_started {
                    start_relay(&document, &state, &own, &peer, false);
                }
            }
        });
        listen(&node, handler);
    }

    if let Some(node) = element(document, "link-send") {
        let document = Rc::clone(document);
        let state = Rc::clone(state);
        let handler = Closure::<dyn FnMut()>::new(move || {
            let Some(entry) = text_area(&document, "link-entry") else {
                return;
            };
            let code = entry.value().trim().to_owned();
            if code.is_empty() {
                return;
            }
            accept_code(&document, &state, &code);
        });
        listen(&node, handler);
    }
}

/// The link dialog element, if the shell has it.
fn dialog(document: &Document) -> Option<web_sys::HtmlDialogElement> {
    element(document, "link-dialog")?.dyn_into().ok()
}

/// A text area the shell promises.
fn text_area(document: &Document, id: &str) -> Option<web_sys::HtmlTextAreaElement> {
    element(document, id)?.dyn_into().ok()
}

/// Put the connection's own log into the dialog's "Details" box.
///
/// Nothing is recorded for a page that never tried to link, so the box stays
/// empty and the step shows nothing to read.
fn refresh_log(document: &Document, state: &State) {
    let mut text = state
        .borrow()
        .link
        .live
        .as_ref()
        .map_or_else(String::new, Live::details);
    let pairs = PAIRS.with(|pairs| pairs.borrow().clone());
    if !pairs.is_empty()
        && state
            .borrow()
            .link
            .live
            .as_ref()
            .is_some_and(|live| !live.is_relay())
    {
        text.push_str("\npairs:\n");
        text.push_str(&pairs);
    }
    if let Some(area) = text_area(document, "link-log") {
        area.set_value(&text);
    }
}

thread_local! {
    /// The latest ICE candidate-pair summary. Kept outside `App` because it
    /// is fetched asynchronously and read by the synchronous repaint.
    static PAIRS: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Refresh the ICE candidate-pair summary in the background while the
/// dialog is open: whether a pair was ever tried, and whether any answer
/// came back.
fn refresh_stats(state: &State) {
    let live = state.borrow().link.live.clone();
    let Some(Live::Direct(transport)) = live else {
        return;
    };
    spawn_local(async move {
        let summary = transport.stats_summary().await;
        if !summary.is_empty() {
            PAIRS.with(|pairs| *pairs.borrow_mut() = summary);
        }
    });
}

/// The direct link has given up: try the relay instead.
///
/// Two phones on mobile data cannot open a direct WebRTC path between them
/// (symmetric carrier NAT answers every destination with a fresh port, so
/// every ICE pair ends `sent N, recv 0`). Both players already hold the two
/// connection codes, so the relay room is derived from them — no extra
/// secret and no new instruction. If the relay is already running, or the
/// other player's code is not in yet, this only reports the failure.
fn report_failure(document: &Document, state: &State) {
    let (live, own, peer, started, connected, since) = {
        let app = state.borrow();
        (
            app.link.live.clone(),
            app.link.own_code.clone(),
            app.link.peer_code.clone(),
            app.link.fallback_started,
            app.link.connected,
            app.link.connect_started_ms,
        )
    };
    let Some(live) = live else {
        return;
    };
    if connected || live.is_relay() {
        return;
    }
    // A link that cannot be punched through does not always reach
    // "failed": with UDP blocked ICE stays at "checking" indefinitely, so
    // give it a deadline as well — a quarter minute is far longer than a
    // working direct connection needs.
    let elapsed = now_ms() - since;
    let failed = matches!(live.connection_state(), "failed" | "disconnected")
        || (since > 0.0 && elapsed > DIRECT_WAIT_MS);
    if !failed {
        return;
    }
    if !started {
        if let (Some(own), Some(peer)) = (own, peer) {
            start_relay(document, state, &own, &peer, true);
            return;
        }
    }
    let status = element(document, "link-status")
        .and_then(|element| element.text_content())
        .unwrap_or_default();
    if status.starts_with("Connecting") {
        set_text(
            document,
            "link-status",
            "Could not reach the other device. Both players can retry with a new code, and Details below says what happened.",
        );
    }
}

/// Switch this link to the relay: a sealed-envelope session on the room
/// derived from the two connection codes, through a public broker.
fn start_relay(document: &Document, state: &State, own: &str, peer: &str, automatic: bool) {
    let Some(role) = state.borrow().link.role else {
        return;
    };
    let room = Room::from_codes(own, peer);
    let side = match role {
        Role::Host => RelaySide::Host,
        Role::Guest => RelaySide::Guest,
    };
    {
        let mut app = state.borrow_mut();
        app.link.fallback_started = true;
        app.link.connected = false;
    }

    let weak = Rc::downgrade(state);
    let document_message = Rc::new(document.clone());
    let window_message = web_sys::window();
    let on_message = Rc::new(move |text: String| {
        if let (Some(state), Some(window)) = (weak.upgrade(), &window_message) {
            on_message(&document_message, &state, window, &text);
        }
    });
    let document_open = Rc::new(document.clone());
    let state_open = Rc::clone(state);
    let on_open = Rc::new(move || {
        if let Some(window) = web_sys::window() {
            on_open(&document_open, &state_open, &window);
        }
    });
    let document_closed = Rc::new(document.clone());
    let state_closed = Rc::clone(state);
    let on_closed = Rc::new(move || {
        set_text(
            &document_closed,
            "link-status",
            "The other device dropped off the relay.",
        );
        state_closed.borrow_mut().link.connected = false;
    });
    let relay = Rc::new(RelayLink::open(room, side, on_message, on_open, on_closed));
    {
        let mut app = state.borrow_mut();
        if let Some(previous) = &app.link.live {
            previous.close();
        }
        app.link.live = Some(Live::Relay(Rc::clone(&relay)));
    }
    set_text(
        document,
        "link-status",
        if automatic {
            "No direct path between the devices could be opened. Waiting for the other player on the relay…"
        } else {
            "Waiting for the other player on the relay…"
        },
    );
    refresh_log(document, state);
}

/// Write the dialog's current step: its status line, the code block if this
/// step shows one, the paste block if it asks for one, and the start row.
fn link_panel(
    document: &Document,
    state: &State,
    status: &str,
    code: Option<(&str, &str)>,
    paste: Option<(&str, &str)>,
    start: Option<bool>,
) {
    refresh_log(document, state);
    set_text(document, "link-status", status);
    if let Some(visible) = start {
        set_hidden(document, "link-start", !visible);
    }
    match code {
        Some((label, text)) => {
            set_text(document, "link-show-label", label);
            if let Some(area) = text_area(document, "link-code") {
                area.set_value(text);
            }
            set_hidden(document, "link-show", false);
        }
        None => {
            if let Some(area) = text_area(document, "link-code") {
                area.set_value("");
            }
            set_hidden(document, "link-show", true);
        }
    }
    match paste {
        Some((label, action)) => {
            set_text(document, "link-paste-label", label);
            if let Some(button) = button(document, "link-send") {
                button.set_text_content(Some(action));
            }
            set_hidden(document, "link-paste", false);
        }
        None => {
            if let Some(area) = text_area(document, "link-entry") {
                area.set_value("");
            }
            set_hidden(document, "link-paste", true);
        }
    }
    // The relay button is shown by `sync_relay_button` once both codes are
    // in; every call that redraws the dialog from scratch hides it again.
    if start.is_some() || code.is_none() && paste.is_none() {
        set_hidden(document, "link-relay", true);
    }
}

/// Make this side's code: create the peer connection for `role`, make the
/// offer, wait for its candidates, and show the code to send. Both seats do
/// this at the same time; neither waits for the other's code.
fn start_side(document: &Document, state: &State, window: &Rc<Window>, role: Role) {
    link_panel(
        document,
        state,
        "Preparing your code…",
        None,
        None,
        Some(false),
    );
    let weak = Rc::downgrade(state);
    let document_message = Rc::new(document.clone());
    let window_message = Rc::clone(window);
    let document_open = Rc::new(document.clone());
    let state_open = Rc::clone(state);
    let window_open = Rc::clone(window);
    let document_closed = Rc::new(document.clone());
    let state_closed = Rc::clone(state);
    let seat = match role {
        Role::Host => Seat::Host,
        Role::Guest => Seat::Guest,
    };
    let transport = Transport::new(
        seat,
        Rc::new(move |text: String| {
            if let Some(state) = weak.upgrade() {
                on_message(&document_message, &state, &window_message, &text);
            }
        }),
        Rc::new(move || {
            on_open(&document_open, &state_open, &window_open);
        }),
        Rc::new(move || {
            // A direct link that dies after the fallback took over must not
            // overwrite the relay's status line.
            let relay = state_closed
                .borrow()
                .link
                .live
                .as_ref()
                .is_some_and(Live::is_relay);
            if !relay {
                set_text(
                    &document_closed,
                    "link-status",
                    "The other device disconnected.",
                );
            }
        }),
    );
    let transport = match transport {
        Ok(transport) => Rc::new(transport),
        Err(error) => {
            warn("could not start the connection", &error);
            link_panel(
                document,
                state,
                "This browser could not open a connection.",
                None,
                None,
                Some(true),
            );
            return;
        }
    };
    {
        let mut app = state.borrow_mut();
        if let Some(previous) = &app.link.live {
            previous.close();
        }
        app.link = Link {
            role: Some(role),
            live: Some(Live::Direct(Rc::clone(&transport))),
            connected: false,
            own_code: None,
            peer_code: None,
            fallback_started: false,
            connect_started_ms: 0.0,
        };
    }
    let document = Rc::new(document.clone());
    let tapped = Rc::clone(state);
    spawn_local(async move {
        match transport.offer().await {
            Ok(code) => {
                tapped.borrow_mut().link.own_code = Some(code.clone());
                link_panel(
                    &document,
                    &tapped,
                    "Send your code to the other player, and paste the code they send you.",
                    Some(("Your code", &code)),
                    Some(("The code they sent you", "Connect")),
                    Some(false),
                );
                sync_relay_button(&document, &tapped);
            }
            Err(error) => {
                warn("could not make a connection code", &error);
                link_panel(
                    &document,
                    &tapped,
                    "Could not make a code. Try again.",
                    None,
                    None,
                    Some(true),
                );
            }
        }
    });
}

/// Take the code in the paste box.
///
/// Both seats do the same thing now: apply the other player's code as the
/// answer to this side's own offer. Neither waits for the other to go first.
fn accept_code(document: &Document, state: &State, code: &str) {
    let code = code.to_owned();
    let live = state.borrow().link.live.clone();
    let Some(Live::Direct(transport)) = live else {
        return;
    };
    let document = Rc::new(document.clone());
    let tapped = Rc::clone(state);
    spawn_local(async move {
        match transport.accept(&code).await {
            Ok(()) => {
                {
                    let mut app = tapped.borrow_mut();
                    app.link.peer_code = Some(code);
                    app.link.connect_started_ms = now_ms();
                }
                set_text(&document, "link-status", "Connecting…");
                sync_relay_button(&document, &tapped);
            }
            Err(error) => {
                warn("could not use that code", &error);
                set_text(
                    &document,
                    "link-status",
                    "That is not a code from the other player. Check it and try again.",
                );
            }
        }
    });
}

/// The channel opened: both devices are connected.
fn on_open(document: &Document, state: &State, window: &Window) {
    let (role, relay) = {
        let mut app = state.borrow_mut();
        app.link.connected = true;
        (
            app.link.role,
            app.link.live.as_ref().is_some_and(Live::is_relay),
        )
    };
    let seat = match role {
        Some(Role::Host) => "White",
        Some(Role::Guest) => "Black",
        None => return,
    };
    set_text(
        document,
        "link-status",
        &if relay {
            format!("Connected through a relay. You play {seat}. Close this and play.")
        } else {
            format!("Connected. You play {seat}. Close this and play.")
        },
    );
    // The host announces the match as it stands; the guest adopts it.
    let app = state.borrow();
    if app.linked() && app.link.role == Some(Role::Host) {
        let message = link::state_of(&app.game).to_text();
        let _ = app.send(&message);
    }
    drop(app);
    render(document, state);
    store(window, &state.borrow().game);
}

/// One message from the other device.
fn on_message(document: &Document, state: &State, window: &Window, text: &str) {
    let Some(message) = link::State::parse(text) else {
        return;
    };
    let rebuilt = message.rebuild();
    {
        let mut app = state.borrow_mut();
        // A state produced by the other device is adopted whole. The only
        // guard is that this device does not act on a turn that is no longer
        // anyone's: the engine validated the state's consistency already.
        if app.game != rebuilt {
            app.game = rebuilt;
            app.selected = None;
        } else {
            return;
        }
    }
    render(document, state);
    store(window, &state.borrow().game);
}

/// A tap on board point `index`.
///
/// Tapping the lifted checker puts it down; tapping a highlighted
/// destination plays the largest die that lands there; tapping another
/// movable checker lifts it instead. Anything else is nothing at all.
fn point_tapped(app: &mut App, index: u8) -> bool {
    if !app.may_act() {
        return false;
    }
    let Some(point) = Point::new(i16::from(index)) else {
        return false;
    };
    let origin = Origin::Point(point);
    let moving = app.game.phase() == Phase::Moving;
    let plays = if moving {
        app.game.legal_plays()
    } else {
        Vec::new()
    };
    let mut movable: Vec<Origin> = plays.iter().map(|play| play.from).collect();
    movable.sort();
    movable.dedup();
    let targets: Vec<Target> = match app.selected {
        Some(from) if moving => app.game.reachable_targets(from),
        _ => Vec::new(),
    };

    if app.selected == Some(origin) {
        app.selected = None;
        return true;
    }
    if let Some(from) = app.selected {
        if targets.contains(&Target::Point(point)) {
            let die = plays
                .iter()
                .filter(|play| play.from == from && play.to == Target::Point(point))
                .map(|play| play.die)
                .max();
            if let Some(die) = die {
                app.selected = None;
                return app.game.place(from, die, Target::Point(point)).is_ok();
            }
        }
    }
    if movable.contains(&origin) {
        app.selected = Some(origin);
        return true;
    }
    false
}

/// A tap on one bar stack: lift, put down, or enter onto a highlight.
fn bar_tapped(app: &mut App, player: Player) -> bool {
    if app.game.turn() != player || !app.may_act() {
        return false;
    }
    let origin = Origin::Bar;
    if app.selected == Some(origin) {
        app.selected = None;
        return true;
    }
    let moving = app.game.phase() == Phase::Moving;
    let plays = if moving {
        app.game.legal_plays()
    } else {
        Vec::new()
    };
    if !plays.iter().any(|play| play.from == origin) {
        return false;
    }
    if let Some(from) = app.selected {
        // A lifted point checker tapped while the bar is the mover's own
        // origin: switch the lift to the bar.
        if from != origin {
            app.selected = Some(origin);
            return true;
        }
    }
    app.selected = Some(origin);
    true
}

/// A tap on one bear-off tray: bear the lifted checker off.
fn tray_tapped(app: &mut App, player: Player) -> bool {
    if app.game.turn() != player || !app.may_act() {
        return false;
    }
    let Some(from) = app.selected else {
        return false;
    };
    let plays = app.game.legal_plays();
    let die = plays
        .iter()
        .filter(|play| play.from == from && play.to == Target::Off)
        .map(|play| play.die)
        .max();
    let Some(die) = die else {
        return false;
    };
    app.selected = None;
    app.game.place(from, die, Target::Off).is_ok()
}

/// Register the service worker, and release any stale registration.
///
/// Deliberately silent. The worker is a background concern: either it works
/// and the user notices nothing, or it does not and the app still runs.
/// Nothing is lost that the reader can act on.
///
/// Registration is awaited, but not before the app is interactive: offline
/// support is not worth a blank screen.
async fn announce_offline(window: Window) {
    let container = window.navigator().service_worker();

    // The scope is stated rather than inherited. Left to itself, a
    // registration's scope is the directory of the page that registered it:
    // right today, and silently wrong once the app is published somewhere
    // else. Naming the scope keeps that claim as small as the app.
    let options = web_sys::RegistrationOptions::new();
    options.set_scope(SCOPE);
    let registered =
        JsFuture::from(container.register_with_options("./service-worker.js", &options)).await;
    let Ok(registered) = registered else {
        return;
    };

    if let Ok(registration) = registered.dyn_into::<web_sys::ServiceWorkerRegistration>() {
        nudge_worker_update(&registration).await;
    }

    release_stale_registrations(&window).await;
}

/// Ask this app's service worker to update as soon as it can take over.
///
/// The worker never swaps itself in unasked: an update waits for every page
/// it controls to close, because a live app must not run half old code
/// under half new. This page asks, and reloads exactly as the swap happens,
/// so no client ever straddles the two versions.
async fn nudge_worker_update(registration: &web_sys::ServiceWorkerRegistration) {
    let Some(window) = web_sys::window() else {
        return;
    };

    // One reload per swap: the flag keeps a late `updatefound` from the same
    // registration from reloading again underneath an in-flight reload.
    watch_for_controller_change(&window);

    if let Some(worker) = registration.waiting() {
        if worker.state() == web_sys::ServiceWorkerState::Installed {
            ask_worker_in(&worker);
            return;
        }
    }

    let installing = match registration.installing() {
        Some(worker) => Some(worker),
        None => update_found(registration).await,
    };
    let Some(worker) = installing else {
        return;
    };
    if wait_for_state_change(&worker).await.is_err() {
        warn("could not wait for the worker to install", &JsValue::NULL);
        return;
    }
    if worker.state() == web_sys::ServiceWorkerState::Installed {
        ask_worker_in(&worker);
    }
}

/// Send the message the worker answers with `skipWaiting`.
fn ask_worker_in(worker: &web_sys::ServiceWorker) {
    worker.post_message(&JsValue::from_str("SKIP_WAITING")).ok();
}

/// Reload once when the worker in charge changes.
fn watch_for_controller_change(window: &web_sys::Window) {
    thread_local! {
        static WATCHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if WATCHING.with(std::cell::Cell::get) {
        return;
    }
    WATCHING.with(|watching| watching.set(true));

    let container = window.navigator().service_worker();
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |_event: JsValue| {
        if let Some(window) = web_sys::window() {
            window.location().reload().ok();
        }
    });
    let _ = container
        .add_event_listener_with_callback("controllerchange", handler.as_ref().unchecked_ref());
    // Never dropped: exactly one listener for the page's lifetime, and the
    // guard above makes re-registering a no-op.
    handler.forget();
}

/// The worker this registration announces through `updatefound`, if one
/// arrives while the page stands.
async fn update_found(
    registration: &web_sys::ServiceWorkerRegistration,
) -> Option<web_sys::ServiceWorker> {
    let event = JsFuture::from(js_sys::Promise::new(&mut |resolve, _reject| {
        let resolved = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
            resolve.call1(&JsValue::NULL, &value).ok();
        });
        let _ = registration
            .add_event_listener_with_callback("updatefound", resolved.as_ref().unchecked_ref());
        // Never dropped: the promise settles at most once, and the
        // registration outlives the page anyway.
        resolved.forget();
    }))
    .await
    .ok()?;
    let event = event.dyn_into::<web_sys::Event>().ok()?;
    let announced = event
        .target()?
        .dyn_into::<web_sys::ServiceWorkerRegistration>()
        .ok()?;
    announced.installing()
}

/// Resolve at the worker's next state change, whichever it is.
async fn wait_for_state_change(worker: &web_sys::ServiceWorker) -> Result<(), JsValue> {
    JsFuture::from(js_sys::Promise::new(&mut |resolve, _reject| {
        let resolved = Closure::<dyn FnMut(JsValue)>::new(move |value: JsValue| {
            resolve.call1(&JsValue::NULL, &value).ok();
        });
        let _ = worker
            .add_event_listener_with_callback("statechange", resolved.as_ref().unchecked_ref());
        // Never dropped, like the one above: at most one state change is
        // waited for here, and the worker outlives the page.
        resolved.forget();
    }))
    .await
    .map(|_| ())
}

/// Hand this app's own URLs back to the current worker.
///
/// A registration is kept by the browser, not the tab, so it outlives the
/// page that made it and keeps answering for its scope until something
/// explicitly unregisters it. So: unregister any registration whose scope
/// covers this app's directory but is not this app's directory. Failures
/// are ignored — this is best-effort cleanup of state this app did not
/// create.
async fn release_stale_registrations(window: &Window) {
    let container = window.navigator().service_worker();
    let Ok(registrations) = JsFuture::from(container.get_registrations()).await else {
        return;
    };
    let Ok(array) = registrations.dyn_into::<js_sys::Array>() else {
        return;
    };

    // This app's own directory, as an absolute URL with a trailing slash.
    let Ok(home) = window.location().href() else {
        return;
    };
    let Ok(ours) = web_sys::Url::new_with_base(&home, "./") else {
        return;
    };
    let ours = ours.href();

    for entry in array.iter() {
        let Ok(registration) = entry.dyn_into::<web_sys::ServiceWorkerRegistration>() else {
            continue;
        };
        let scope = registration.scope();
        // Leave alone any scope that is this app's own, or narrower: a
        // sibling app mounted inside this directory is legitimate and
        // separate, and nothing there can intercept us.
        if ours.starts_with(&scope) {
            continue;
        }
        // What is left is a scope that is a *strict* prefix of ours: a
        // worker that would be consulted for this app's URLs while
        // registered for more of the origin. Only our own worker qualifies.
        let script = registration
            .active()
            .map(|worker| worker.script_url())
            .unwrap_or_default();
        if script_belongs_to_app(&script, &ours) {
            match registration.unregister() {
                Ok(promise) => {
                    let _ = JsFuture::from(promise).await;
                }
                Err(error) => warn("stale service worker could not be released", &error),
            }
        }
    }
}

/// Whether a worker script at `script` is this app's own worker.
///
/// `strip_suffix`, not `trim_end_matches` — the latter strips a *set of
/// characters*, so it would eat a directory named `...e-worker.js` and call
/// it ours.
fn script_belongs_to_app(script: &str, ours: &str) -> bool {
    match web_sys::Url::new(script) {
        Ok(url) => url.href().strip_suffix("service-worker.js") == Some(ours),
        Err(_) => false,
    }
}

/// A document element, or `None`.
///
/// Never panics: the shell is a separate file that someone will edit, and a
/// missing id should degrade the app, not abort it.
fn element(document: &Document, id: &str) -> Option<Element> {
    document.get_element_by_id(id)
}

/// The typed form of [`element`], so button methods are available.
fn button(document: &Document, id: &str) -> Option<HtmlButtonElement> {
    element(document, id)?.dyn_into().ok()
}

/// Replace an element's text.
fn set_text(document: &Document, id: &str, text: &str) {
    if let Some(element) = element(document, id) {
        element.set_text_content(Some(text));
    }
}

/// Show the "Use relay instead" row once both connection codes are known:
/// the relay room is derived from the two, so it can only start then.
fn sync_relay_button(document: &Document, state: &State) {
    let ready = {
        let app = state.borrow();
        app.link.own_code.is_some() && app.link.peer_code.is_some()
    };
    set_hidden(document, "link-relay", !ready);
}

/// Show or hide an element with the `hidden` attribute.
fn set_hidden(document: &Document, id: &str, hidden: bool) {
    if let Some(element) = element(document, id) {
        // `hidden` is an `HTMLElement` attribute, not an `Element` one.
        if let Ok(html) = element.dyn_into::<web_sys::HtmlElement>() {
            html.set_hidden(hidden);
        }
    }
}

/// Attach a click listener the app never takes back.
///
/// `forget` is the correct owner here: the closure must outlive `bind` or
/// the listener becomes a dangling function pointer, and forgetting takes
/// ownership — which is why this function receives the closure by value.
fn listen(target: &Element, listener: Closure<dyn FnMut()>) {
    if let Err(error) =
        target.add_event_listener_with_callback("click", listener.as_ref().unchecked_ref())
    {
        warn("could not bind a control", &error);
    }
    listener.forget();
}

/// Report something recoverable. Never a panic, never silent.
fn warn(context: &str, error: &JsValue) {
    web_sys::console::warn_2(&JsValue::from_str(context), error);
}
