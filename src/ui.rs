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
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{Document, Element, HtmlButtonElement, Window};

use crate::game::{Game, Origin, Phase, Player, Point, Target, STORAGE_KEY};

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
}

/// The scope this app's worker is registered for.
///
/// Stated rather than inherited, and it is the one string that has to agree
/// with `src/service-worker.js`: the worker resolves its own directory the
/// same way, from `self.location`.
const SCOPE: &str = "./";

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

    set_text(document, "status", &readout.status);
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

    // The controls, greyed from the state and never from the DOM.
    if let Some(roll) = button(document, "action-roll") {
        let label = if game.awaiting_start() {
            "Roll for start"
        } else {
            "Roll"
        };
        roll.set_text_content(Some(label));
        roll.set_disabled(!readout.can_roll);
    }
    if let Some(undo) = button(document, "action-undo") {
        undo.set_disabled(!readout.can_undo);
    }
    if let Some(confirm) = button(document, "action-confirm") {
        confirm.set_disabled(!readout.can_confirm);
    }
    if let Some(resign) = button(document, "action-resign") {
        resign.set_hidden(readout.can_next_game);
    }
    if let Some(next) = button(document, "action-next") {
        next.set_hidden(!readout.can_next_game);
    }
    if let Some(reset) = button(document, "action-reset") {
        reset.set_hidden(game.untouched());
    }

    // The take-or-drop decision, only while a double stands.
    set_hidden(document, "decision", readout.must_answer.is_none());
    if let Some((_, value)) = readout.offer {
        set_text(document, "action-take", &format!("Take {value}"));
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
                app.selected = None;
                let turn = app.game.turn();
                let _ = app.game.resign(turn);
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
        let handler = Closure::<dyn FnMut()>::new(move || {
            act(&document, &window, &state, |app| {
                mutate(app);
                true
            });
        });
        listen(&node, handler);
    }
}

/// A tap on board point `index`.
///
/// Tapping the lifted checker puts it down; tapping a highlighted
/// destination plays the largest die that lands there; tapping another
/// movable checker lifts it instead. Anything else is nothing at all.
fn point_tapped(app: &mut App, index: u8) -> bool {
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
    if app.game.turn() != player {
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
    if app.game.turn() != player {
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
