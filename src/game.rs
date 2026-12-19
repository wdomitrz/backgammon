// Copyright (c) 2026 Witalis Domitrz <witekdomitrz@gmail.com>
// AGPL License
//! The rules of backgammon, and nothing else.
//!
//! No `web-sys`, no `js-sys`, no `wasm-bindgen`: this module compiles and runs
//! natively under `cargo test`, and every rule a person can reason about lives
//! here rather than in the browser layer. `crate::ui` renders what this module
//! decides and makes no rule decisions of its own.
//!
//! The whole state is one [`Game`]. The engine answers every question the UI
//! needs as a method:
//!
//! * [`Game::legal_plays`] — every move the rules allow right now, including
//!   the rule casual implementations miss: as many dice as possible must be
//!   played, so a first move that strands a playable die is not legal;
//! * [`Game::reachable_targets`] — the destinations the board highlights;
//! * [`Game::place`] / [`Game::undo`] / [`Game::confirm`] — try a move, take
//!   it back, commit the turn;
//! * [`Game::double`] / [`Game::take`] / [`Game::drop_cube`] — the cube;
//! * [`Game::readout`] — every word the screen shows about the state, in one
//!   place, so the DOM can never disagree with the rules.
//!
//! Points are numbered 1 to 24 as printed. White's home board is 1-6 and
//! White's checkers travel 24 toward 1; Black's home board is 19-24 and
//! Black's checkers travel 1 toward 24. Each player bears off from their own
//! home rim. The standard start: two on the far point, five on the midpoint,
//! three on the eight-point, five on the six-point — White on 24, 13, 8, 6
//! and Black mirrored on 1, 12, 17, 19.

use std::fmt::Write as _;

/// Key prefix for every value this app writes to `localStorage`.
///
/// One prefix per app, so two PWAs served from the same origin cannot read or
/// overwrite each other's state.
pub const STORAGE_KEY: &str = "backgammon.game";

/// Checkers per player.
pub const CHECKERS_PER_PLAYER: usize = 15;

/// The highest value the doubling cube reaches in this app.
///
/// A real cube has no ceiling, but a game worth 64 has long stopped needing
/// more, and a bounded face keeps the stored and rendered cube one or two
/// digits wide.
pub const MAX_CUBE: u8 = 64;

/// The two sides, and everything that is per-side about them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Player {
    /// Travels 1 toward 24; home board 19-24; enters on point `die`.
    #[default]
    Black,
    /// Travels 24 toward 1; home board 1-6; enters on point `25 - die`.
    White,
}

impl Player {
    /// The player who is not this one.
    #[must_use]
    pub const fn opponent(self) -> Self {
        match self {
            Player::Black => Player::White,
            Player::White => Player::Black,
        }
    }

    /// The array index that means this player in this module's pairs.
    ///
    /// Black is 0 and White is 1 everywhere: bars, trays, score.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Player::Black => 0,
            Player::White => 1,
        }
    }

    /// The player read from a stored index, or `None` for anything else.
    #[must_use]
    pub fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Player::Black),
            1 => Some(Player::White),
            _ => None,
        }
    }

    /// The letter this player is stored under.
    #[must_use]
    pub const fn code(self) -> char {
        match self {
            Player::Black => 'B',
            Player::White => 'W',
        }
    }

    /// The player stored under `code`, or `None`.
    #[must_use]
    pub fn from_code(code: char) -> Option<Self> {
        match code {
            'B' => Some(Player::Black),
            'W' => Some(Player::White),
            _ => None,
        }
    }

    /// The points of this player's home board, lowest first.
    #[must_use]
    pub const fn home_board(self) -> [Point; 6] {
        match self {
            Player::Black => [
                Point(19),
                Point(20),
                Point(21),
                Point(22),
                Point(23),
                Point(24),
            ],
            Player::White => [Point(1), Point(2), Point(3), Point(4), Point(5), Point(6)],
        }
    }

    /// Where a checker of this player on `from` lands moving `die` pips
    /// forward, or `None` when the move would leave the board.
    ///
    /// Leaving the board is a bear-off, never a landing: the bear-off rules
    /// in [`Board::raw_plays`] decide when that is allowed, so this function
    /// deliberately cannot express it.
    #[must_use]
    pub fn forward(self, from: Point, die: u8) -> Option<Point> {
        let to = i16::from(from.0) + self.step() * i16::from(die);
        Point::new(to)
    }

    /// The direction of travel as a signed step per pip.
    const fn step(self) -> i16 {
        match self {
            Player::Black => 1,
            Player::White => -1,
        }
    }

    /// How many pips a checker of this player on `point` is from bearing off.
    #[must_use]
    pub const fn distance(self, point: Point) -> u8 {
        match self {
            Player::Black => 25 - point.0,
            Player::White => point.0,
        }
    }

    /// Where a checker entering from the bar lands with `die`.
    ///
    /// A checker always re-enters in the opponent's home board: Black on the
    /// point numbered by the die (1-6), White on its mirror (24 down to 19).
    #[must_use]
    pub const fn entry(self, die: u8) -> Point {
        match self {
            Player::Black => Point(die),
            Player::White => Point(25 - die),
        }
    }

    /// The word the interface uses for this player.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Player::Black => "Black",
            Player::White => "White",
        }
    }
}

/// A point of the board, numbered 1 to 24 as printed.
///
/// Point 1 is inside White's home board, point 24 inside Black's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Point(pub u8);

impl Point {
    /// The point, or `None` outside 1 to 24.
    ///
    /// Every off-board arithmetic result funnels through here, so an
    /// out-of-range index has no way to become a point.
    #[must_use]
    pub fn new(index: i16) -> Option<Self> {
        if (1..=24).contains(&index) {
            // The range check above is the guard for this cast.
            #[allow(clippy::cast_possible_truncation)]
            Some(Self(index as u8))
        } else {
            None
        }
    }

    /// The point's slot in the board's 24-entry array: point 1 is slot 0.
    #[must_use]
    pub const fn index(self) -> usize {
        // Points are 1..=24 by construction, so the slot is 0..=23.
        (self.0 - 1) as usize
    }
}

/// The point for a 1-based loop index; the loop must stay inside 1..=24.
#[must_use]
pub fn point_at(index: usize) -> Point {
    // Every caller iterates 1..=24, which the cast guard cannot see.
    #[allow(clippy::cast_possible_truncation)]
    Point(index as u8)
}

/// Where a moving checker starts: a point, or the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// A checker sitting on a point.
    Point(Point),
    /// A checker on the bar, waiting to re-enter.
    Bar,
}

/// Where a moving checker lands: a point, or the player's bear-off tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// A point of the board.
    Point(Point),
    /// Borne off.
    Off,
}

/// One die play: a checker, a die face, and a destination.
///
/// A play is only ever created by [`Board::raw_plays`] or read back from
/// storage; [`Game::place`] checks a requested play against
/// [`Game::legal_plays`] before applying it, so an illegal move has no way
/// into the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Play {
    /// The checker that moves.
    pub from: Origin,
    /// The die spent.
    pub die: u8,
    /// Where it lands.
    pub to: Target,
}

/// A move placed this turn, with whether it hit an opponent blot — exactly
/// what [`Board::unapply`] needs to put the board back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placed {
    play: Play,
    hit: bool,
}

/// A roll: two dice, doubles played as four moves of one face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roll {
    dice: [u8; 2],
}

impl Roll {
    /// A roll from two faces, or `None` if either is outside 1 to 6.
    ///
    /// `None`, not a panic: a corrupt stored roll becomes a fresh game, never
    /// a crash.
    #[must_use]
    pub fn new(a: u8, b: u8) -> Option<Self> {
        if (1..=6).contains(&a) && (1..=6).contains(&b) {
            Some(Self { dice: [a, b] })
        } else {
            None
        }
    }

    /// The two faces, in stored order.
    #[must_use]
    pub const fn faces(&self) -> [u8; 2] {
        self.dice
    }

    /// Whether both faces are equal.
    #[must_use]
    pub const fn is_doubles(&self) -> bool {
        self.dice[0] == self.dice[1]
    }

    /// The dice to play: the two faces, or the face four times on doubles.
    #[must_use]
    pub fn dice(&self) -> Vec<u8> {
        if self.is_doubles() {
            vec![self.dice[0]; 4]
        } else {
            self.dice.to_vec()
        }
    }
}

/// The doubling cube: its face and who holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cube {
    /// The face the cube shows: 1 before the first double.
    pub value: u8,
    /// The player holding the cube — the only one who may redouble. `None`
    /// while the cube sits in the middle.
    pub owner: Option<Player>,
}

impl Default for Cube {
    fn default() -> Self {
        Self {
            value: 1,
            owner: None,
        }
    }
}

impl Cube {
    /// The cube after `by` doubles, or `None` when `by` may not: the cube is
    /// in the opponent's hands, or past [`MAX_CUBE`].
    #[must_use]
    pub fn doubled(self, by: Player) -> Option<Self> {
        if self.value >= MAX_CUBE {
            return None;
        }
        match self.owner {
            Some(holder) if holder != by => None,
            _ => Some(Self {
                value: self.value.saturating_mul(2),
                owner: Some(by.opponent()),
            }),
        }
    }
}

/// Where a game is, in order: roll, move, answer the cube, next game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Dice not yet rolled.
    #[default]
    AwaitRoll,
    /// Rolled; dice are being placed.
    Moving,
    /// A double has been offered and not answered.
    CubeOffered,
    /// The game is decided; the next game can start.
    Finished,
}

/// How one game ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The loser still had a checker in the winner's home board or on the
    /// bar. Worth three, times the cube.
    Backgammon {
        /// The player who won.
        winner: Player,
    },
    /// The loser bore off nothing. Worth two, times the cube.
    Gammon {
        /// The player who won.
        winner: Player,
    },
    /// An ordinary win, or a resignation. Worth one, times the cube.
    Single {
        /// The player who won.
        winner: Player,
    },
    /// The loser dropped a double. Worth the cube's face before the offer.
    Drop {
        /// The player who won.
        winner: Player,
    },
}

impl Outcome {
    /// The player who won.
    #[must_use]
    pub const fn winner(self) -> Player {
        match self {
            Outcome::Backgammon { winner }
            | Outcome::Gammon { winner }
            | Outcome::Single { winner }
            | Outcome::Drop { winner } => winner,
        }
    }

    /// The game's multiplier before the cube.
    #[must_use]
    pub const fn base(self) -> usize {
        match self {
            Outcome::Backgammon { .. } => 3,
            Outcome::Gammon { .. } => 2,
            Outcome::Single { .. } | Outcome::Drop { .. } => 1,
        }
    }

    /// The points the winner scores, cube included.
    #[must_use]
    pub fn points(self, cube: u8) -> usize {
        self.base() * usize::from(cube)
    }

    /// The word for how the game ended, as stored and shown.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Outcome::Backgammon { .. } => "backgammon",
            Outcome::Gammon { .. } => "gammon",
            Outcome::Single { .. } => "single",
            Outcome::Drop { .. } => "drop",
        }
    }

    /// The outcome stored as `kind` with `winner`, or `None` for other text.
    #[must_use]
    pub fn from_kind(kind: &str, winner: Player) -> Option<Self> {
        match kind {
            "backgammon" => Some(Outcome::Backgammon { winner }),
            "gammon" => Some(Outcome::Gammon { winner }),
            "single" => Some(Outcome::Single { winner }),
            "drop" => Some(Outcome::Drop { winner }),
            _ => None,
        }
    }
}

/// Why a requested action is refused, in words the interface can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Illegal {
    /// The game is decided; start the next one.
    Over,
    /// The dice have not been rolled.
    NotRolled,
    /// A double is waiting to be answered.
    CubePending,
    /// The move is not among [`Game::legal_plays`].
    NoSuchMove,
    /// Dice remain that could still be played.
    DiceLeft,
    /// Nothing to undo.
    NothingToUndo,
    /// The cube cannot be doubled by this player now.
    CubeUnavailable,
    /// The offer is not this player's to answer.
    NotTheOffer,
    /// The match has not had its opening roll yet.
    NotStarted,
}

impl Illegal {
    /// The words the interface shows.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Illegal::Over => "the game is over",
            Illegal::NotRolled => "roll the dice first",
            Illegal::CubePending => "answer the double first",
            Illegal::NoSuchMove => "that move is not legal",
            Illegal::DiceLeft => "dice remain that can still be played",
            Illegal::NothingToUndo => "nothing to undo",
            Illegal::CubeUnavailable => "the cube cannot be doubled now",
            Illegal::NotTheOffer => "the double is not yours to answer",
            Illegal::NotStarted => "roll for the start first",
        }
    }
}

/// The board: 24 points as signed counts — positive Black, negative White —
/// plus both bars and both trays.
///
/// A point can only ever hold one player's checkers, which the sign encodes;
/// every accessor below is written so a reader never has to remember which
/// sign is which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Board {
    /// Index 0 is point 1. Positive is Black's count, negative White's.
    points: [i8; 24],
    /// `[Black, White]` checkers waiting to re-enter.
    bar: [usize; 2],
    /// `[Black, White]` checkers borne off.
    off: [usize; 2],
}

impl Board {
    /// The standard starting position.
    ///
    /// White two on 24, five on 13, three on 8, five on 6; Black mirrored on
    /// 1, 12, 17, 19. No checkers on either bar, none borne off.
    #[must_use]
    pub fn starting() -> Self {
        let mut board = Self::default();
        for (point, count) in [(1, 2), (12, 5), (17, 3), (19, 5)] {
            board.points[point - 1] = count as i8;
        }
        for (point, count) in [(24, 2), (13, 5), (8, 3), (6, 5)] {
            board.points[point - 1] = -(count as i8);
        }
        board
    }

    /// How many of `player`'s checkers sit on `point`.
    #[must_use]
    pub fn count(self, player: Player, point: Point) -> usize {
        let value = self.points[point.index()];
        let owned = match player {
            Player::Black => value.max(0),
            Player::White => (-value).max(0),
        };
        usize::try_from(owned).unwrap_or(0)
    }

    /// Whether `point` accepts a landing by `player`: empty, theirs, or an
    /// opponent blot a landing would hit. A point held by two or more
    /// opponent checkers is blocked.
    #[must_use]
    pub fn is_open(self, player: Player, point: Point) -> bool {
        let value = self.points[point.index()];
        match player {
            Player::Black => value >= -1,
            Player::White => value <= 1,
        }
    }

    /// Checkers of `player` on the bar.
    #[must_use]
    pub fn bar(self, player: Player) -> usize {
        self.bar[player.index()]
    }

    /// Checkers of `player` borne off.
    #[must_use]
    pub fn off(self, player: Player) -> usize {
        self.off[player.index()]
    }

    /// Whether `player` may bear off at all: nothing on the bar and nothing
    /// outside their home board.
    #[must_use]
    pub fn all_home(self, player: Player) -> bool {
        if self.bar[player.index()] > 0 {
            return false;
        }
        let home = player.home_board();
        (1..=24).all(|index| {
            let point = point_at(index);
            home.contains(&point) || self.count(player, point) == 0
        })
    }

    /// Whether every one of `player`'s checkers is at most as far from home
    /// as `point` — the condition for bearing a checker off with a die larger
    /// than its exact distance.
    #[must_use]
    pub fn all_at_or_closer(self, player: Player, point: Point) -> bool {
        (1..=24).all(|index| {
            let other = point_at(index);
            self.count(player, other) == 0 || player.distance(other) <= player.distance(point)
        })
    }

    /// Whether `loser` still has a checker in `winner`'s home board or on the
    /// bar — the backgammon condition.
    #[must_use]
    pub fn deep_in_winner_home(self, loser: Player, winner: Player) -> bool {
        self.bar[loser.index()] > 0
            || winner
                .home_board()
                .iter()
                .any(|point| self.count(loser, *point) > 0)
    }

    /// `player`'s pips: what every remaining checker still has to travel,
    /// bar checkers counted at 25.
    #[must_use]
    pub fn pips(self, player: Player) -> usize {
        let mut total = 25 * self.bar[player.index()];
        for index in 1..=24 {
            let point = point_at(index);
            total += usize::from(player.distance(point)) * self.count(player, point);
        }
        total
    }

    /// Where a checker of `player` from `from` lands spending `die`, if the
    /// landing is open; bear-offs excluded, as [`Player::forward`] explains.
    fn landing(self, player: Player, from: Origin, die: u8) -> Option<Point> {
        let point = match from {
            Origin::Bar => player.entry(die),
            Origin::Point(point) => player.forward(point, die)?,
        };
        self.is_open(player, point).then_some(point)
    }

    /// Every single-die move `player` can make on this board with `die`,
    /// without the play-as-many-as-possible rule — the raw material of
    /// [`Game::legal_plays`] and of its usage search.
    #[must_use]
    fn raw_plays(self, player: Player, die: u8) -> Vec<Play> {
        let mut plays = Vec::new();
        if self.bar[player.index()] > 0 {
            if let Some(point) = self.landing(player, Origin::Bar, die) {
                plays.push(Play {
                    from: Origin::Bar,
                    die,
                    to: Target::Point(point),
                });
            }
            return plays;
        }
        for index in 1..=24 {
            let point = point_at(index);
            if self.count(player, point) == 0 {
                continue;
            }
            if let Some(to) = self.landing(player, Origin::Point(point), die) {
                plays.push(Play {
                    from: Origin::Point(point),
                    die,
                    to: Target::Point(to),
                });
            }
            let distance = player.distance(point);
            if self.all_home(player)
                && (distance == die || (distance < die && self.all_at_or_closer(player, point)))
            {
                plays.push(Play {
                    from: Origin::Point(point),
                    die,
                    to: Target::Off,
                });
            }
        }
        plays
    }

    /// Apply `play` for `player`, returning whether it hit a blot. The caller
    /// has already checked legality; this only moves checkers.
    fn apply(&mut self, player: Player, play: &Play) -> bool {
        match play.from {
            Origin::Point(point) => self.remove(player, point, 1),
            Origin::Bar => self.bar[player.index()] -= 1,
        }
        match play.to {
            Target::Point(point) => {
                let opponent = player.opponent();
                let hit = self.count(opponent, point) == 1;
                if hit {
                    self.points[point.index()] = 0;
                    self.bar[opponent.index()] += 1;
                }
                self.add(player, point, 1);
                hit
            }
            Target::Off => {
                self.off[player.index()] += 1;
                false
            }
        }
    }

    /// Reverse [`Board::apply`], exactly, using `hit` as recorded then.
    fn unapply(&mut self, player: Player, placed: &Placed) {
        match placed.play.to {
            Target::Point(point) => self.remove(player, point, 1),
            Target::Off => self.off[player.index()] -= 1,
        }
        if placed.hit {
            let opponent = player.opponent();
            let point = match placed.play.to {
                Target::Point(point) => point,
                Target::Off => unreachable!("a bear-off never hits"),
            };
            self.bar[opponent.index()] -= 1;
            self.add(opponent, point, 1);
        }
        match placed.play.from {
            Origin::Point(point) => self.add(player, point, 1),
            Origin::Bar => self.bar[player.index()] += 1,
        }
    }

    /// Add checkers of `player` at `point`; the point must be empty or
    /// already theirs, which legality guarantees.
    fn add(&mut self, player: Player, point: Point, count: usize) {
        let delta = checker_delta(count);
        match player {
            Player::Black => self.points[point.index()] += delta,
            Player::White => self.points[point.index()] -= delta,
        }
    }

    /// Remove checkers of `player` from `point`, dropping to zero.
    fn remove(&mut self, player: Player, point: Point, count: usize) {
        let delta = checker_delta(count);
        match player {
            Player::Black => self.points[point.index()] -= delta,
            Player::White => self.points[point.index()] += delta,
        }
    }

    /// Set `player`'s count on `point` directly — the storage path only.
    fn set(&mut self, player: Player, point: Point, count: usize) {
        self.points[point.index()] = 0;
        self.add(player, point, count);
    }
}

/// A checker count as the signed delta the board's arrays add or subtract.
///
/// A point never holds more than fifteen checkers, so the conversion cannot
/// truncate; the guard is the engine's own invariant.
fn checker_delta(count: usize) -> i8 {
    i8::try_from(count).expect("a point never holds more checkers than fit a side")
}

/// The distinct faces of `dice`, ascending.
fn distinct(dice: &[u8]) -> Vec<u8> {
    let mut faces = dice.to_vec();
    faces.sort_unstable();
    faces.dedup();
    faces
}

/// `dice` with one `die` removed, or `None` when it is not there.
fn spend(dice: &[u8], die: u8) -> Option<Vec<u8>> {
    let at = dice.iter().position(|face| *face == die)?;
    let mut rest = dice.to_vec();
    rest.remove(at);
    Some(rest)
}

/// The most dice `player` can legally spend from `board` with `dice`.
///
/// The search behind the rule casual implementations miss: a player must
/// play as many dice as legally possible. A first move is only legal when
/// the moves it leaves open still allow that maximum, so filtering candidate
/// moves by the usage they leave achieves the rule in general — for both
/// dice, for doubles, and for the bear-off cases alike.
///
/// Depth is at most four (doubles), branching at most thirty moves per
/// level, so the recursion is small and is not memoised.
fn max_usage(board: &Board, player: Player, dice: &[u8]) -> usize {
    if dice.is_empty() {
        return 0;
    }
    let mut best = 0;
    for die in distinct(dice) {
        for play in board.raw_plays(player, die) {
            let Some(rest) = spend(dice, die) else {
                continue;
            };
            let mut next = *board;
            next.apply(player, &play);
            let total = 1 + max_usage(&next, player, &rest);
            if total > best {
                best = total;
            }
            if best == dice.len() {
                return best;
            }
        }
    }
    best
}

/// Everything the interface shows about one game, decided in one place.
///
/// `render` writes these fields and nothing else; no sentence the app shows
/// is composed anywhere else, so the screen cannot disagree with the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readout {
    /// The one line that says what is happening and what is expected.
    pub status: String,
    /// The rolled dice, each with whether it has been spent.
    pub dice: Vec<(u8, bool)>,
    /// Cube face, and the holder as a display word (`"middle"`, or a name).
    pub cube_value: u8,
    pub cube_holder: String,
    /// Pips remaining, `(Black, White)`.
    pub pips: (usize, usize),
    /// Games won and points scored, `(Black, White)` flattened.
    pub score: (usize, usize, usize, usize),
    /// A standing double: who offered, and what accepting is worth.
    pub offer: Option<(Player, u8)>,
    /// The finished game, if it is over.
    pub result: Option<Outcome>,
    /// Button affordances, so the interface greys controls from the state
    /// and never from the DOM.
    pub can_roll: bool,
    pub can_undo: bool,
    pub can_confirm: bool,
    pub can_double: bool,
    pub can_resign: bool,
    pub must_answer: Option<Player>,
    pub can_next_game: bool,
}

/// A complete game: board, turn, roll, placed moves, cube, offer, score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    board: Board,
    turn: Player,
    phase: Phase,
    roll: Option<Roll>,
    remaining: Vec<u8>,
    placed: Vec<Placed>,
    cube: Cube,
    offer: Option<(Player, u8)>,
    /// `[(games, points); 2]`, indexed by [`Player::index`].
    score: [(usize, usize); 2],
    result: Option<Outcome>,
    /// Whether the match is past its opening roll.
    started: bool,
}

impl Default for Game {
    fn default() -> Self {
        Self::new()
    }
}

impl Game {
    /// A fresh match: standard position, roll for the start.
    #[must_use]
    pub fn new() -> Self {
        Self {
            board: Board::starting(),
            turn: Player::Black,
            phase: Phase::AwaitRoll,
            roll: None,
            remaining: Vec::new(),
            placed: Vec::new(),
            cube: Cube::default(),
            offer: None,
            score: [(0, 0); 2],
            result: None,
            started: false,
        }
    }

    /// The board, for rendering.
    #[must_use]
    pub const fn board(&self) -> &Board {
        &self.board
    }

    /// Black's count on `point`, for rendering.
    #[must_use]
    pub fn black_on(&self, point: Point) -> usize {
        self.board.count(Player::Black, point)
    }

    /// White's count on `point`, for rendering.
    #[must_use]
    pub fn white_on(&self, point: Point) -> usize {
        self.board.count(Player::White, point)
    }

    /// Checkers of `player` on the bar.
    #[must_use]
    pub fn bar(&self, player: Player) -> usize {
        self.board.bar(player)
    }

    /// Checkers of `player` borne off.
    #[must_use]
    pub fn off(&self, player: Player) -> usize {
        self.board.off(player)
    }

    /// The player whose turn it is.
    #[must_use]
    pub const fn turn(&self) -> Player {
        self.turn
    }

    /// The phase of the game.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// The roll, once made.
    #[must_use]
    pub const fn roll(&self) -> Option<Roll> {
        self.roll
    }

    /// The cube.
    #[must_use]
    pub const fn cube(&self) -> Cube {
        self.cube
    }

    /// The standing double offer: who offered, what accepting is worth.
    #[must_use]
    pub const fn offer(&self) -> Option<(Player, u8)> {
        self.offer
    }

    /// The settled score, `[(games, points); 2]` by [`Player::index`].
    #[must_use]
    pub const fn score(&self) -> [(usize, usize); 2] {
        self.score
    }

    /// The finished game's outcome, if there is one.
    #[must_use]
    pub const fn result(&self) -> Option<Outcome> {
        self.result
    }

    /// Whether the match is still waiting for its opening roll.
    #[must_use]
    pub const fn awaiting_start(&self) -> bool {
        !self.started
    }

    /// Whether the game is decided.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.phase == Phase::Finished
    }

    /// `player`'s pips.
    #[must_use]
    pub fn pips(&self, player: Player) -> usize {
        self.board.pips(player)
    }

    /// The dice still to spend.
    #[must_use]
    pub fn remaining(&self) -> &[u8] {
        &self.remaining
    }

    /// The moves placed this turn, oldest first.
    #[must_use]
    pub fn placed(&self) -> Vec<Play> {
        self.placed.iter().map(|entry| entry.play).collect()
    }

    /// Whether the match is in its untouched starting state.
    #[must_use]
    pub fn untouched(&self) -> bool {
        self.board == Board::starting()
            && self.score == [(0, 0); 2]
            && !self.started
            && self.phase == Phase::AwaitRoll
            && self.roll.is_none()
            && self.offer.is_none()
    }

    // -------------------------------------------------------------- dice

    /// Roll the dice for the player on turn.
    ///
    /// The faces come from the caller: the browser layer draws them, the
    /// rules only consume them.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`] when the game is decided; [`Illegal::NotStarted`]
    /// before the opening roll; [`Illegal::CubePending`] while a double
    /// waits for an answer; [`Illegal::NotRolled`] when the dice have
    /// already been rolled this turn.
    pub fn roll_dice(&mut self, faces: [u8; 2]) -> Result<Roll, Illegal> {
        if self.is_over() {
            return Err(Illegal::Over);
        }
        if !self.started {
            return Err(Illegal::NotStarted);
        }
        if self.phase == Phase::CubeOffered {
            return Err(Illegal::CubePending);
        }
        if self.phase != Phase::AwaitRoll {
            return Err(Illegal::NotRolled);
        }
        let roll = Roll::new(faces[0], faces[1]).ok_or(Illegal::NotRolled)?;
        self.remaining = roll.dice();
        self.roll = Some(roll);
        self.phase = Phase::Moving;
        Ok(roll)
    }

    /// Roll for the start of the match: one die each, higher die begins and
    /// plays both dice rolled. A tie stands unresolved; roll again.
    ///
    /// `faces[0]` is Black's die and `faces[1]` White's.
    ///
    /// # Errors
    ///
    /// [`Illegal::NotRolled`] when the faces are not die faces.
    pub fn roll_for_start(&mut self, faces: [u8; 2]) -> Result<(Player, Roll), Illegal> {
        if self.started {
            return Err(Illegal::NotStarted);
        }
        let roll = Roll::new(faces[0], faces[1]).ok_or(Illegal::NotRolled)?;
        if roll.is_doubles() {
            // A tie rolls again: nothing changes.
            return Err(Illegal::NotRolled);
        }
        let starter = if faces[0] > faces[1] {
            Player::Black
        } else {
            Player::White
        };
        self.started = true;
        self.turn = starter;
        self.remaining = roll.dice();
        self.roll = Some(roll);
        self.phase = Phase::Moving;
        Ok((starter, roll))
    }

    // -------------------------------------------------------------- moves

    /// Every move the player on turn can make right now.
    ///
    /// This is the whole rule set in one list: re-entries before moves,
    /// blocked points, exact and overshoot bear-offs, and the obligation to
    /// play as many dice as legally possible. Everything the interface
    /// highlights comes from here, so a rule missing from this function is a
    /// rule the app lacks.
    #[must_use]
    pub fn legal_plays(&self) -> Vec<Play> {
        if self.phase != Phase::Moving {
            return Vec::new();
        }
        let mover = self.turn;
        let best = max_usage(&self.board, mover, &self.remaining);
        if best == 0 {
            return Vec::new();
        }
        let mut plays = Vec::new();
        for die in distinct(&self.remaining) {
            for play in self.board.raw_plays(mover, die) {
                let Some(rest) = spend(&self.remaining, die) else {
                    continue;
                };
                let mut next = self.board;
                next.apply(mover, &play);
                if 1 + max_usage(&next, mover, &rest) == best {
                    plays.push(play);
                }
            }
        }
        plays.sort();
        plays
    }

    /// The destinations `from` can reach right now, for highlighting: the
    /// targets of the legal plays from that origin, deduplicated and sorted.
    #[must_use]
    pub fn reachable_targets(&self, from: Origin) -> Vec<Target> {
        let mut targets: Vec<Target> = self
            .legal_plays()
            .into_iter()
            .filter(|play| play.from == from)
            .map(|play| play.to)
            .collect();
        targets.sort();
        targets.dedup();
        targets
    }

    /// Place one die: try a move, and if it is legal apply it.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`], [`Illegal::NotRolled`] or [`Illegal::CubePending`]
    /// when the game is not in the moving phase; [`Illegal::NoSuchMove`]
    /// when the move is not one of [`Game::legal_plays`] — which covers a
    /// blocked point, a premature bear-off, and every misuse of the dice.
    pub fn place(&mut self, from: Origin, die: u8, to: Target) -> Result<(), Illegal> {
        if self.is_over() {
            return Err(Illegal::Over);
        }
        if self.phase == Phase::AwaitRoll {
            return Err(Illegal::NotRolled);
        }
        if self.phase == Phase::CubeOffered {
            return Err(Illegal::CubePending);
        }
        let play = Play { from, die, to };
        if !self.legal_plays().contains(&play) {
            return Err(Illegal::NoSuchMove);
        }
        let hit = self.board.apply(self.turn, &play);
        let Some(rest) = spend(&self.remaining, die) else {
            // `legal_plays` draws every die from `remaining`, so this cannot
            // happen; the guard keeps the invariant local rather than trusted.
            return Err(Illegal::NoSuchMove);
        };
        self.remaining = rest;
        self.placed.push(Placed { play, hit });
        Ok(())
    }

    /// Whether undo has something to undo.
    #[must_use]
    pub fn undoable(&self) -> bool {
        self.phase == Phase::Moving && !self.placed.is_empty()
    }

    /// Take back the most recent placed move, restoring its die.
    ///
    /// # Errors
    ///
    /// [`Illegal::NothingToUndo`] when no move of this turn is placed.
    pub fn undo(&mut self) -> Result<(), Illegal> {
        if self.phase != Phase::Moving || self.placed.is_empty() {
            return Err(Illegal::NothingToUndo);
        }
        let placed = self.placed.pop().expect("checked above");
        self.board.unapply(self.turn, &placed);
        self.remaining.push(placed.play.die);
        self.remaining.sort_unstable();
        Ok(())
    }

    /// Whether the turn can be confirmed: every die spent, or nothing left
    /// that can be played.
    #[must_use]
    pub fn can_confirm(&self) -> bool {
        self.phase == Phase::Moving && (self.remaining.is_empty() || self.legal_plays().is_empty())
    }

    /// Confirm the turn: the placed moves stand and the dice pass.
    ///
    /// Settles a finished game on the way: the winner scores the outcome's
    /// multiplier times the cube.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`] when already decided; [`Illegal::NotRolled`] when
    /// nothing was rolled; [`Illegal::DiceLeft`] when dice remain that can
    /// still be played — a player must place them or undo, never confirm
    /// past a playable die.
    pub fn confirm(&mut self) -> Result<(), Illegal> {
        if self.is_over() {
            return Err(Illegal::Over);
        }
        if self.phase != Phase::Moving {
            return Err(Illegal::NotRolled);
        }
        if !self.remaining.is_empty() && !self.legal_plays().is_empty() {
            return Err(Illegal::DiceLeft);
        }
        self.roll = None;
        self.remaining.clear();
        self.placed.clear();
        self.phase = Phase::AwaitRoll;
        self.turn = self.turn.opponent();
        self.settle();
        Ok(())
    }

    // --------------------------------------------------------------- cube

    /// Whether `by` may offer the cube now: on turn, before rolling, and
    /// holding the right to double.
    #[must_use]
    pub fn can_double(&self, by: Player) -> bool {
        !self.is_over()
            && self.started
            && self.phase == Phase::AwaitRoll
            && self.turn == by
            && self.cube.doubled(by).is_some()
    }

    /// Offer the cube at twice its face. Only before rolling, and only by
    /// the player on turn when the cube allows them.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`] when the game is decided; [`Illegal::CubeUnavailable`]
    /// when [`Game::can_double`] is false.
    pub fn double(&mut self, by: Player) -> Result<(), Illegal> {
        if self.is_over() {
            return Err(Illegal::Over);
        }
        let next = match self.can_double(by) {
            true => self.cube.doubled(by).ok_or(Illegal::CubeUnavailable)?.value,
            false => return Err(Illegal::CubeUnavailable),
        };
        self.offer = Some((by, next));
        self.phase = Phase::CubeOffered;
        Ok(())
    }

    /// Accept the standing offer: the cube goes to the taker at the offered
    /// face, and the turn continues where it was — before the roll.
    ///
    /// # Errors
    ///
    /// [`Illegal::NotTheOffer`] when no offer stands or `by` is not the
    /// player who must answer.
    pub fn take(&mut self, by: Player) -> Result<(), Illegal> {
        let Some((doubler, value)) = self.offer else {
            return Err(Illegal::NotTheOffer);
        };
        if by != doubler.opponent() {
            return Err(Illegal::NotTheOffer);
        }
        self.cube = Cube {
            value,
            owner: Some(by),
        };
        self.offer = None;
        self.phase = Phase::AwaitRoll;
        Ok(())
    }

    /// Decline the standing offer: the doubler wins the game worth the
    /// cube's face before the offer.
    ///
    /// # Errors
    ///
    /// [`Illegal::NotTheOffer`] when no offer stands or `by` is not the
    /// player who must answer.
    pub fn drop_cube(&mut self, by: Player) -> Result<(), Illegal> {
        let Some((doubler, _)) = self.offer else {
            return Err(Illegal::NotTheOffer);
        };
        if by != doubler.opponent() {
            return Err(Illegal::NotTheOffer);
        }
        let points = usize::from(self.cube.value);
        self.offer = None;
        self.award(Outcome::Drop { winner: doubler }, points);
        Ok(())
    }

    /// Resign the game: the opponent wins it worth the cube's face.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`] when the game is already decided.
    pub fn resign(&mut self, by: Player) -> Result<(), Illegal> {
        if self.is_over() {
            return Err(Illegal::Over);
        }
        let points = usize::from(self.cube.value);
        self.offer = None;
        self.award(
            Outcome::Single {
                winner: by.opponent(),
            },
            points,
        );
        Ok(())
    }

    /// Settle a decided game, if the trays say so.
    ///
    /// The multiplier: backgammon when the loser still holds a checker in
    /// the winner's home board or on the bar, gammon when the loser bore off
    /// nothing, otherwise single. The cube multiplies each.
    fn settle(&mut self) {
        for player in [Player::Black, Player::White] {
            if self.board.off(player) != CHECKERS_PER_PLAYER {
                continue;
            }
            let loser = player.opponent();
            let outcome = if self.board.deep_in_winner_home(loser, player) {
                Outcome::Backgammon { winner: player }
            } else if self.board.off(loser) == 0 {
                Outcome::Gammon { winner: player }
            } else {
                Outcome::Single { winner: player }
            };
            let points = outcome.points(self.cube.value);
            self.award(outcome, points);
            return;
        }
    }

    /// Settle now, for the tests: the same path [`Game::confirm`] uses once
    /// a turn ends on the winning bear-off.
    #[cfg(test)]
    fn settle_for_test(&mut self) {
        self.settle();
    }

    /// Record a decided game: score it, remember the outcome, close the turn.
    fn award(&mut self, outcome: Outcome, points: usize) {
        let winner = outcome.winner();
        self.score[winner.index()].0 += 1;
        self.score[winner.index()].1 += points;
        self.result = Some(outcome);
        self.phase = Phase::Finished;
        self.roll = None;
        self.remaining.clear();
        self.placed.clear();
        self.offer = None;
    }

    /// Start the next game of the match: score kept, board and cube reset,
    /// the previous winner to roll first.
    ///
    /// # Errors
    ///
    /// [`Illegal::Over`] never fails here by construction; the caller checks
    /// [`Game::can_next_game`] through the readout.
    pub fn next_game(&mut self) -> Result<(), Illegal> {
        if !self.is_over() {
            return Err(Illegal::Over);
        }
        let winner = self.result.map(Outcome::winner);
        let score = self.score;
        *self = Self::new();
        self.score = score;
        self.started = true;
        if let Some(winner) = winner {
            self.turn = winner;
        }
        Ok(())
    }

    // ------------------------------------------------------------ readout

    /// Everything the interface shows, decided here.
    ///
    /// One function owns the words, so the rendered board cannot drift from
    /// the rules: when the state says "White: play a 2", that sentence was
    /// built from the same `remaining` list the move checks read.
    #[must_use]
    pub fn readout(&self) -> Readout {
        let offer = self.offer;
        let result = self.result;
        let must_answer = offer.map(|(doubler, _)| doubler.opponent());

        let mut status = if let Some(outcome) = result {
            let winner = outcome.winner();
            let winner_score = self.score[winner.index()].1;
            match outcome.kind() {
                "drop" => format!(
                    "{} drops the double — {} wins {} points",
                    winner.opponent().name(),
                    winner.name(),
                    winner_score,
                ),
                kind => format!(
                    "{} wins — {kind} game, {winner_score} points",
                    winner.name(),
                ),
            }
        } else if let Some((doubler, value)) = offer {
            format!(
                "{} doubles to {value} — {} must take or drop",
                doubler.name(),
                doubler.opponent().name()
            )
        } else if !self.started {
            "Roll for the start — higher die begins and plays both".to_owned()
        } else {
            match self.phase {
                Phase::AwaitRoll => format!("{} to roll", self.turn.name()),
                Phase::CubeOffered | Phase::Finished => String::new(),
                Phase::Moving => {
                    let who = self.turn.name();
                    if self.bar(self.turn) > 0 {
                        format!("{who}: enter from the bar")
                    } else if self.remaining.is_empty() || self.legal_plays().is_empty() {
                        if self.placed.is_empty() {
                            format!("{who}: no legal move — confirm to pass")
                        } else {
                            format!("{who}: confirm the turn")
                        }
                    } else {
                        let list = distinct(&self.remaining)
                            .iter()
                            .map(u8::to_string)
                            .collect::<Vec<_>>()
                            .join(" or ");
                        format!("{who}: play a {list}")
                    }
                }
            }
        };

        if result.is_some() {
            let _ = write!(
                status,
                " — score {}: {}, {}: {}",
                Player::Black.name(),
                self.score_text(Player::Black),
                Player::White.name(),
                self.score_text(Player::White),
            );
        }

        let dice = self.roll.map_or_else(Vec::new, |roll| {
            let mut remaining = self.remaining.clone();
            roll.dice()
                .into_iter()
                .map(|die| {
                    let spent = match remaining.iter().position(|face| *face == die) {
                        Some(at) => {
                            // Consume the copy that matched, so on doubles
                            // each of the four gets its own spent flag.
                            remaining.remove(at);
                            false
                        }
                        None => true,
                    };
                    (die, spent)
                })
                .collect()
        });

        Readout {
            status,
            dice,
            cube_value: self.cube.value,
            cube_holder: self
                .cube
                .owner
                .map_or_else(|| "middle".to_owned(), |holder| holder.name().to_owned()),
            pips: (self.pips(Player::Black), self.pips(Player::White)),
            score: (
                self.score[0].0,
                self.score[0].1,
                self.score[1].0,
                self.score[1].1,
            ),
            offer,
            result,
            can_roll: match self.started {
                false => !self.is_over() && self.phase == Phase::AwaitRoll,
                true => self.phase == Phase::AwaitRoll && !self.is_over(),
            },
            can_undo: self.undoable(),
            can_confirm: self.can_confirm(),
            can_double: self.can_double(self.turn),
            can_resign: !self.is_over(),
            must_answer,
            can_next_game: self.is_over(),
        }
    }

    /// The score line for one player: games and points.
    #[must_use]
    pub fn score_text(&self, player: Player) -> String {
        let (games, points) = self.score[player.index()];
        format!("{games} games · {points} pts")
    }

    // -------------------------------------------------------- persistence

    /// Serialise the game, or `None` while it is untouched.
    ///
    /// `None` keeps a first visit from writing anything: an app the user
    /// never played leaves no trace.
    #[must_use]
    pub fn to_stored(&self) -> Option<String> {
        if self.untouched() {
            return None;
        }
        let mut out = String::new();
        let _ = write!(out, "v1;t={};", self.turn.code());
        let _ = write!(
            out,
            "p={};",
            match self.phase {
                Phase::AwaitRoll => "roll",
                Phase::Moving => "move",
                Phase::CubeOffered => "cube",
                Phase::Finished => "over",
            }
        );
        let _ = write!(out, "s={};", u8::from(self.started));
        let _ = write!(
            out,
            "c={}@{};",
            self.cube.value,
            self.cube.owner.map_or('-', Player::code)
        );
        let _ = write!(out, "b={}/{};", self.board.bar[0], self.board.bar[1]);
        let _ = write!(out, "o={}/{};", self.board.off[0], self.board.off[1]);
        let _ = write!(
            out,
            "S={},{},{},{};",
            self.score[0].0, self.score[0].1, self.score[1].0, self.score[1].1
        );
        if let Some(outcome) = self.result {
            let _ = write!(out, "R={}@{};", outcome.kind(), outcome.winner().code());
        }
        if let Some(roll) = self.roll {
            let [a, b] = roll.faces();
            let _ = write!(out, "r={a}-{b};");
        }
        if let Some((doubler, value)) = self.offer {
            let _ = write!(out, "f={}@{};", doubler.code(), value);
        }
        if !self.remaining.is_empty() {
            let list = self
                .remaining
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let _ = write!(out, "q={list};");
        }
        if !self.placed.is_empty() {
            let list = self
                .placed
                .iter()
                .map(|entry| {
                    let origin = match entry.play.from {
                        Origin::Point(point) => point.0.to_string(),
                        Origin::Bar => "bar".to_owned(),
                    };
                    let target = match entry.play.to {
                        Target::Point(point) => point.0.to_string(),
                        Target::Off => "off".to_owned(),
                    };
                    format!(
                        "{origin}~{}~{target}~{}",
                        entry.play.die,
                        u8::from(entry.hit)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let _ = write!(out, "x={list};");
        }
        let occupied: Vec<String> = (1..=24)
            .filter_map(|index| {
                let value = self.board.points[index - 1];
                (value != 0).then(|| format!("{index}:{value}"))
            })
            .collect();
        if !occupied.is_empty() {
            let _ = write!(out, "P={};", occupied.join(","));
        }
        Some(out)
    }

    /// Read a stored game back, or start a fresh one.
    ///
    /// Anything missing, malformed, out of range or inconsistent — a board
    /// whose checkers do not total fifteen per side, dice that do not belong
    /// to the roll, a cube off its powers of two, an offer with no phase —
    /// becomes a fresh game. A corrupt `localStorage` entry must never be
    /// able to stop the app from starting.
    #[must_use]
    pub fn from_stored(raw: Option<&str>) -> Self {
        raw.and_then(parse_stored).unwrap_or_default()
    }
}

/// The stored-state parser: the one place text becomes a game again.
fn parse_stored(raw: &str) -> Option<Game> {
    let body = raw.strip_prefix("v1;")?;
    let mut board = Board::starting();
    let mut turn = Player::Black;
    let mut phase = Phase::AwaitRoll;
    let mut started = false;
    let mut roll = None;
    let mut remaining: Option<Vec<u8>> = None;
    let mut placed: Option<Vec<Placed>> = None;
    let mut cube = Cube::default();
    let mut offer = None;
    let mut score = [(0usize, 0usize); 2];
    let mut result = None;
    let mut points_given = false;

    for field in body.split(';') {
        if field.is_empty() {
            continue;
        }
        let (key, value) = field.split_once('=')?;
        match key {
            "t" => turn = Player::from_code(value.chars().next()?)?,
            "p" => {
                phase = match value {
                    "roll" => Phase::AwaitRoll,
                    "move" => Phase::Moving,
                    "cube" => Phase::CubeOffered,
                    "over" => Phase::Finished,
                    _ => return None,
                };
            }
            "s" => started = value == "1",
            "c" => {
                let (face_text, holder) = value.split_once('@')?;
                cube.value = parse_cube_face(face_text)?;
                cube.owner = match holder {
                    "-" => None,
                    code => Some(Player::from_code(code.chars().next()?)?),
                };
            }
            "b" => {
                let (black, white) = value.split_once('/')?;
                board.bar = [parse_count(black)?, parse_count(white)?];
            }
            "o" => {
                let (black, white) = value.split_once('/')?;
                board.off = [parse_count(black)?, parse_count(white)?];
            }
            "S" => {
                let four = value
                    .split(',')
                    .map(str::parse::<usize>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let [black_games, black_points, white_games, white_points] = four.as_slice() else {
                    return None;
                };
                score = [(*black_games, *black_points), (*white_games, *white_points)];
            }
            "R" => {
                let (kind, who) = value.split_once('@')?;
                let winner = Player::from_code(who.chars().next()?)?;
                result = Some(Outcome::from_kind(kind, winner)?);
            }
            "r" => {
                let (a, b) = value.split_once('-')?;
                roll = Some(Roll::new(a.parse().ok()?, b.parse().ok()?)?);
            }
            "f" => {
                let (who, value_text) = value.split_once('@')?;
                offer = Some((
                    Player::from_code(who.chars().next()?)?,
                    parse_cube_face(value_text)?,
                ));
            }
            "q" => {
                let dice = value
                    .split(',')
                    .map(parse_die)
                    .collect::<Option<Vec<_>>>()?;
                remaining = Some(dice);
            }
            "x" => {
                let mut entries = Vec::new();
                for entry in value.split(',') {
                    let parts = entry.split('~').collect::<Vec<_>>();
                    let [origin, die, target, hit] = parts.as_slice() else {
                        return None;
                    };
                    let from = match *origin {
                        "bar" => Origin::Bar,
                        index => Origin::Point(Point::new(index.parse::<i16>().ok()?)?),
                    };
                    let to = match *target {
                        "off" => Target::Off,
                        index => Target::Point(Point::new(index.parse::<i16>().ok()?)?),
                    };
                    entries.push(Placed {
                        play: Play {
                            from,
                            die: parse_die(die)?,
                            to,
                        },
                        hit: *hit == "1",
                    });
                }
                placed = Some(entries);
            }
            "P" => {
                for pair in value.split(',') {
                    let (index, count) = pair.split_once(':')?;
                    let index = index.parse::<usize>().ok()?;
                    if !(1..=24).contains(&index) {
                        return None;
                    }
                    let count = count.parse::<i8>().ok()?;
                    let point = point_at(index);
                    match count {
                        0 => board.points[point.index()] = 0,
                        negative if negative < 0 => {
                            let owned = usize::try_from(-negative).ok()?;
                            board.set(Player::White, point, owned);
                        }
                        positive => {
                            let owned = usize::try_from(positive).ok()?;
                            board.set(Player::Black, point, owned);
                        }
                    }
                }
                points_given = true;
            }
            _ => return None,
        }
    }
    let _ = points_given;

    // Fifteen checkers per side, no matter how the fields were corrupted.
    for player in [Player::Black, Player::White] {
        let on_points: usize = (1..=24)
            .map(|index| board.count(player, point_at(index)))
            .sum();
        let total = on_points + board.bar(player) + board.off(player);
        if total != CHECKERS_PER_PLAYER {
            return None;
        }
    }

    // The dice must be consistent: what remains plus what was placed is
    // exactly what the roll dealt.
    if let Some(roll) = roll {
        let mut dealt = roll.dice();
        for die in remaining.iter().flatten() {
            let at = dealt.iter().position(|face| face == die)?;
            dealt.remove(at);
        }
        for entry in placed.iter().flatten() {
            let at = dealt.iter().position(|face| *face == entry.play.die)?;
            dealt.remove(at);
        }
        if !dealt.is_empty() {
            return None;
        }
    } else if remaining.is_some() || placed.is_some() {
        return None;
    }

    // The phase must agree with what is stored around it.
    if offer.is_some() != (phase == Phase::CubeOffered) {
        return None;
    }
    if phase == Phase::Moving && roll.is_none() {
        return None;
    }
    if phase == Phase::CubeOffered && (remaining.is_some() || placed.is_some()) {
        return None;
    }
    if (phase == Phase::Finished) != result.is_some() {
        return None;
    }

    Some(Game {
        board,
        turn,
        phase,
        roll,
        remaining: remaining.unwrap_or_default(),
        placed: placed.unwrap_or_default(),
        cube,
        offer,
        score,
        result,
        started,
    })
}

/// Parse a count that must fit a side's fifteen checkers.
fn parse_count(text: &str) -> Option<usize> {
    let value = text.parse::<usize>().ok()?;
    (value <= CHECKERS_PER_PLAYER).then_some(value)
}

/// Parse a stored die face, 1 to 6.
fn parse_die(text: &str) -> Option<u8> {
    let face = text.parse::<u8>().ok()?;
    (1..=6).contains(&face).then_some(face)
}

/// Parse a cube face: a power of two from 1 up to [`MAX_CUBE`].
fn parse_cube_face(text: &str) -> Option<u8> {
    let face = text.parse::<u8>().ok()?;
    (face >= 1 && face.is_power_of_two() && face <= MAX_CUBE).then_some(face)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game past its opening roll, Black to move the given dice.
    ///
    /// The faces must differ: a doubles pair is the engine's own rule against
    /// an opening roll, so the helper would loop forever on it.
    fn started(faces: [u8; 2]) -> Game {
        assert_ne!(faces[0], faces[1], "an opening roll may not be doubles");
        let mut game = Game::new();
        game.roll_for_start(faces).expect("a resolved start");
        game
    }

    /// `started(faces)` with the board replaced: Black counts positive,
    /// White negative, as `(point, signed count)` pairs. Bars and trays are
    /// left as the start leaves them; edit `board.bar` and `board.off`
    /// directly where a test needs to.
    fn positioned(faces: [u8; 2], points: &[(usize, i8)]) -> Game {
        let mut game = started(faces);
        game.board.points = [0; 24];
        for (index, count) in points {
            let point = Point(*index as u8);
            match *count {
                negative if negative < 0 => {
                    let owned = usize::try_from(-(*count)).expect("a positive count");
                    game.board.set(Player::White, point, owned);
                }
                positive => {
                    let owned = usize::try_from(positive).expect("a positive count");
                    game.board.set(Player::Black, point, owned);
                }
            }
        }
        game
    }

    /// A game built directly, for setups the opening roll cannot express:
    /// doubles rolls, bars and trays in mid-game states. `faces` become the
    /// roll (doubles play four), `points` the board, `turn` the mover.
    ///
    /// Checkers totals are not validated here; the rule logic under test
    /// does not depend on them.
    fn manual(faces: [u8; 2], turn: Player, points: &[(usize, i8)]) -> Game {
        let mut game = Game::new();
        game.started = true;
        game.turn = turn;
        game.board.points = [0; 24];
        for (index, count) in points {
            let point = Point(*index as u8);
            let owned = usize::from(count.unsigned_abs());
            match *count {
                negative if negative < 0 => game.board.set(Player::White, point, owned),
                _ => game.board.set(Player::Black, point, owned),
            }
        }
        let roll = Roll::new(faces[0], faces[1]).expect("die faces");
        game.roll = Some(roll);
        game.remaining = roll.dice();
        game.phase = Phase::Moving;
        game
    }

    #[test]
    fn the_starting_position_is_standard() {
        let game = Game::new();
        assert_eq!(game.white_on(Point(24)), 2);
        assert_eq!(game.white_on(Point(13)), 5);
        assert_eq!(game.white_on(Point(8)), 3);
        assert_eq!(game.white_on(Point(6)), 5);
        assert_eq!(game.black_on(Point(1)), 2);
        assert_eq!(game.black_on(Point(12)), 5);
        assert_eq!(game.black_on(Point(17)), 3);
        assert_eq!(game.black_on(Point(19)), 5);
        assert_eq!(game.pips(Player::Black), 167);
        assert_eq!(game.pips(Player::White), 167);
        assert_eq!(game.bar(Player::Black) + game.bar(Player::White), 0);
        assert!(game.untouched());
        assert_eq!(Game::new().to_stored(), None);
    }

    #[test]
    fn directions_follow_the_printed_board() {
        // Black runs uphill 1 -> 24, White downhill 24 -> 1.
        assert_eq!(
            Player::Black.forward(Point(12), 6),
            Some(Point(18)),
            "Black moves toward point 24"
        );
        assert_eq!(
            Player::White.forward(Point(12), 6),
            Some(Point(6)),
            "White moves toward point 1"
        );
        assert_eq!(Player::Black.forward(Point(22), 6), None, "past the rim");
        assert_eq!(Player::White.forward(Point(3), 6), None, "past the rim");
        // Entries: Black on the low numbers, White on the mirror.
        assert_eq!(Player::Black.entry(5), Point(5));
        assert_eq!(Player::White.entry(5), Point(20));
        // Distances: each player's rim is one pip away.
        assert_eq!(Player::Black.distance(Point(24)), 1);
        assert_eq!(Player::Black.distance(Point(1)), 24);
        assert_eq!(Player::White.distance(Point(1)), 1);
        assert_eq!(Player::White.distance(Point(24)), 24);
    }

    #[test]
    fn a_blocked_landing_is_not_a_move() {
        // Black on 12 rolling 6; White holds 18 with two checkers.
        let game = positioned([6, 1], &[(12, 2), (18, -2)]);
        let plays = game.legal_plays();
        assert!(
            plays.iter().all(|play| play.to != Target::Point(Point(18))),
            "a point held by two opponents is blocked: {plays:?}"
        );
    }

    #[test]
    fn a_landing_on_a_blot_sends_it_to_the_bar() {
        // Black on 12 rolling 6: point 18 holds a White blot.
        let mut game = positioned([6, 1], &[(18, -1), (12, 2)]);
        game.place(Origin::Point(Point(12)), 6, Target::Point(Point(18)))
            .expect("hitting a blot is legal");
        assert_eq!(game.black_on(Point(18)), 1);
        assert_eq!(game.bar(Player::White), 1);
        // Undo puts everything back exactly.
        game.undo().expect("undo after a hit");
        assert_eq!(game.black_on(Point(12)), 2);
        assert_eq!(game.black_on(Point(18)), 0);
        assert_eq!(game.bar(Player::White), 0);
    }

    #[test]
    fn the_bar_must_be_entered_first() {
        // Black has a checker on the bar; White holds point 5 with two, so
        // die 5 has no entry, and with two dice the five must still be
        // offered *after* the one enters. With the bar holding the only
        // playable die, the engine offers the one-entry first.
        let mut game = positioned([5, 1], &[(5, -2), (12, 2)]);
        game.board.bar = [1, 0];
        let plays = game.legal_plays();
        assert_eq!(plays.len(), 1, "only the open entry point: {plays:?}");
        assert_eq!(
            plays[0],
            Play {
                from: Origin::Bar,
                die: 1,
                to: Target::Point(Point(1)),
            }
        );
    }

    #[test]
    fn nothing_else_moves_until_the_bar_is_clear() {
        // Two Black checkers on the bar; White holds the point the doubled
        // fives would enter on. Nothing is legal, so the roll passes.
        let mut game = manual([4, 4], Player::Black, &[(4, -2)]);
        game.board.bar = [2, 0];
        assert!(game.legal_plays().is_empty());
        assert_eq!(game.confirm(), Ok(()), "no legal move passes the turn");
        assert_eq!(game.turn(), Player::White);
    }

    #[test]
    fn entering_hits_a_blot() {
        // Black enters on die 5 onto point 5, where a White blot sits.
        let mut game = manual([6, 5], Player::Black, &[(5, -1)]);
        game.board.bar = [1, 0];
        game.place(Origin::Bar, 5, Target::Point(Point(5)))
            .expect("entry onto a blot hits");
        assert_eq!(game.black_on(Point(5)), 1);
        assert_eq!(game.bar(Player::White), 1);
        // The unused six must still be playable: the entered checker moves on
        // to 11, or another checker takes the six.
        let plays = game.legal_plays();
        assert!(plays.iter().all(|play| play.die == 6), "{plays:?}");
    }

    #[test]
    fn bearing_off_needs_the_whole_home_board() {
        // Black has a checker on point 12: no bear-off even with exact dice.
        let game = positioned([2, 1], &[(12, 1), (24, 1)]);
        assert!(
            game.legal_plays().iter().all(|play| play.to != Target::Off),
            "nothing bears off while a checker sits outside the home board"
        );
    }

    #[test]
    fn an_exact_distance_bears_off() {
        // All Black home; the checker on 24 (distance 1) with die 1.
        let mut game = positioned(
            [2, 1],
            &[(19, 5), (20, 5), (21, 2), (22, 1), (23, 1), (24, 1)],
        );
        game.place(Origin::Point(Point(24)), 1, Target::Off)
            .expect("exact distance bears off");
        assert_eq!(game.off(Player::Black), 1);
        // The unused two still plays: the checker on 23 (distance 2) goes off
        // too, or moves onto 21. The engine offers whichever is legal.
        let plays = game.legal_plays();
        assert!(plays.iter().all(|play| play.die == 2), "{plays:?}");
    }

    #[test]
    fn an_overshoot_bears_off_only_the_farthest_checker() {
        // Black on 22 (distance 3) and 24 (distance 1); die 5. The farthest
        // checker — the one on 22 — may overshoot; the one on 24 may not,
        // because the 22 checker is farther from home.
        let game = positioned([5, 1], &[(22, 1), (24, 1)]);
        let plays = game.legal_plays();
        assert!(
            plays.contains(&Play {
                from: Origin::Point(Point(22)),
                die: 5,
                to: Target::Off,
            }),
            "the farthest checker overshoots: {plays:?}"
        );
        assert!(
            !plays.contains(&Play {
                from: Origin::Point(Point(24)),
                die: 5,
                to: Target::Off,
            }),
            "the nearer checker must not overshoot while a farther one remains: {plays:?}"
        );
    }

    #[test]
    fn both_dice_must_be_played_when_a_sequence_exists() {
        // Black sits on 9 and 11; White holds 12 and 14 with pairs, and 6.
        // Roll 3,2 for Black, who moves upward. The tempting 9->11 with the
        // 2 strands the 3 (11->14 blocked), while 11->13 with the 2 opens
        // 13->16 with the 3: the engine must offer only the latter.
        let game = positioned([3, 2], &[(9, 1), (11, 1), (6, -2), (12, -2), (14, -2)]);
        assert_eq!(
            game.legal_plays(),
            vec![Play {
                from: Origin::Point(Point(11)),
                die: 2,
                to: Target::Point(Point(13)),
            }]
        );
    }

    #[test]
    fn when_only_the_larger_die_can_be_played_it_is() {
        // White on 5 and 6; Black holds 3 and 4 with pairs. Roll 6,2 for
        // White, who moves downward: the six bears off exactly, and the two
        // has no move (5->3 and 6->4 both blocked), so only the six is
        // offered and the two is abandoned.
        let mut game = positioned([6, 2], &[(5, -1), (6, -1), (3, 2), (4, 2)]);
        game.turn = Player::White;
        assert_eq!(
            game.legal_plays(),
            vec![Play {
                from: Origin::Point(Point(6)),
                die: 6,
                to: Target::Off,
            }]
        );
    }

    #[test]
    fn doubles_play_four_moves() {
        // All Black home: 21 and 22 hold two checkers each. The exact fours
        // bear off 21, then the overshoot fours bear off 22 once nothing
        // stands farther back — four fours, four checkers off.
        let mut game = manual([4, 4], Player::Black, &[(21, 2), (22, 2)]);
        game.place(Origin::Point(Point(21)), 4, Target::Off)
            .expect("exact four off");
        game.place(Origin::Point(Point(21)), 4, Target::Off)
            .expect("second exact four off");
        game.place(Origin::Point(Point(22)), 4, Target::Off)
            .expect("overshoot four off, nothing farther back");
        game.place(Origin::Point(Point(22)), 4, Target::Off)
            .expect("last four off");
        assert_eq!(game.black_on(Point(21)), 0);
        assert_eq!(game.black_on(Point(22)), 0);
        assert_eq!(game.off(Player::Black), 4);
        assert!(game.remaining().is_empty());
        assert_eq!(game.confirm(), Ok(()));
    }

    #[test]
    fn a_dead_turn_confirms_and_passes_the_dice() {
        // Black's only checker is boxed in: the roll passes without a move.
        let mut game = positioned(
            [3, 1],
            &[(6, 1), (7, -2), (8, -2), (9, -2), (10, -2), (11, -2)],
        );
        assert!(game.legal_plays().is_empty());
        assert!(game.can_confirm());
        game.confirm().expect("no legal move passes the turn");
        assert_eq!(game.turn(), Player::White);
        assert_eq!(game.phase(), Phase::AwaitRoll);
        assert_eq!(game.roll(), None);
    }

    #[test]
    fn a_playable_die_blocks_the_confirm() {
        let mut game = started([3, 1]);
        assert_eq!(game.confirm(), Err(Illegal::DiceLeft));
        game.place(Origin::Point(Point(1)), 3, Target::Point(Point(4)))
            .expect("the three plays");
        assert_eq!(game.confirm(), Err(Illegal::DiceLeft));
        game.place(Origin::Point(Point(4)), 1, Target::Point(Point(5)))
            .expect("the one plays");
        assert_eq!(game.confirm(), Ok(()));
        assert_eq!(game.turn(), Player::White);
    }

    #[test]
    fn undo_walks_back_through_placed_moves() {
        let mut game = started([3, 1]);
        game.place(Origin::Point(Point(1)), 3, Target::Point(Point(4)))
            .expect("first die");
        game.place(Origin::Point(Point(4)), 1, Target::Point(Point(5)))
            .expect("second die");
        assert!(game.remaining().is_empty());
        game.undo().expect("undo the second");
        assert_eq!(game.remaining(), &[1]);
        assert_eq!(game.black_on(Point(4)), 1);
        assert_eq!(game.black_on(Point(5)), 0);
        game.undo().expect("undo the first");
        assert_eq!(game.remaining().len(), 2);
        assert_eq!(game.black_on(Point(1)), 2);
        assert_eq!(game.undo(), Err(Illegal::NothingToUndo));
    }

    #[test]
    fn the_opening_roll_starts_the_higher_die_and_plays_both() {
        let mut game = Game::new();
        let (starter, roll) = game.roll_for_start([2, 5]).expect("a resolved start");
        assert_eq!(starter, Player::White);
        assert_eq!(game.turn(), Player::White);
        assert_eq!(roll.faces(), [2, 5]);
        assert_eq!(game.remaining(), &[2, 5]);
        assert!(!game.awaiting_start());
        // A tie stays unresolved: nothing changes.
        let mut tie = Game::new();
        assert!(tie.roll_for_start([4, 4]).is_err());
        assert_eq!(tie.turn(), Player::Black);
        assert!(tie.awaiting_start(), "a tie leaves the match unresolved");
        // A resolved start does not repeat.
        assert!(game.roll_for_start([6, 1]).is_err());
    }

    #[test]
    fn a_gammon_scores_double_the_cube() {
        // Black is boxed (12 held) and passes; then White, cube at 2, bears
        // off everything while Black keeps five checkers on 12 — outside
        // White's home board, nothing on the bar: a gammon, not a backgammon.
        let mut game = manual(
            [6, 6],
            Player::Black,
            &[(6, 5), (12, -2), (13, -2), (14, -2), (15, -2), (16, -2)],
        );
        game.confirm().expect("Black passes");
        game.cube.value = 2;
        for index in 1..=24 {
            game.board.points[index - 1] = 0;
        }
        game.board.points[11] = 5;
        game.board.off = [0, CHECKERS_PER_PLAYER];
        game.roll_dice([3, 1]).expect("White rolls");
        game.confirm().expect("the turn ends");
        assert_eq!(game.phase(), Phase::Finished);
        assert_eq!(
            game.result(),
            Some(Outcome::Gammon {
                winner: Player::White
            })
        );
        assert_eq!(game.score()[1], (1, 4), "gammon at cube 2 is four points");
    }

    #[test]
    fn a_backgammon_scores_triple_the_cube() {
        let mut game = started([3, 1]);
        // Black bears off everything this instant; a White checker sits on
        // 21, deep in Black's home board, so the settle is a backgammon.
        for index in 1..=24 {
            game.board.points[index - 1] = 0;
        }
        game.board.points[20] = -1;
        game.board.off = [CHECKERS_PER_PLAYER, 0];
        game.settle_for_test();
        assert_eq!(
            game.result(),
            Some(Outcome::Backgammon {
                winner: Player::Black
            })
        );
        assert_eq!(game.score()[0], (1, 3), "backgammon at cube 1");
    }

    #[test]
    fn a_single_win_scores_the_cube_once() {
        let mut game = started([3, 1]);
        for index in 1..=24 {
            game.board.points[index - 1] = 0;
        }
        game.board.off = [CHECKERS_PER_PLAYER, 2];
        game.settle_for_test();
        assert_eq!(
            game.result(),
            Some(Outcome::Single {
                winner: Player::Black
            })
        );
        assert_eq!(game.score()[0], (1, 1));
    }

    #[test]
    fn the_cube_doubles_takes_and_drops() {
        let mut game = started([3, 1]);
        game.place(Origin::Point(Point(1)), 3, Target::Point(Point(4)))
            .expect("the three plays");
        game.place(Origin::Point(Point(4)), 1, Target::Point(Point(5)))
            .expect("the one plays");
        game.confirm().expect("White to roll");
        assert!(game.can_double(Player::White));
        game.double(Player::White).expect("the offer");
        assert_eq!(game.offer(), Some((Player::White, 2)));
        assert_eq!(game.phase(), Phase::CubeOffered);
        // Rolls and moves wait for the answer.
        assert_eq!(game.roll_dice([1, 2]), Err(Illegal::CubePending));
        game.take(Player::Black).expect("Black takes");
        assert_eq!(
            game.cube(),
            Cube {
                value: 2,
                owner: Some(Player::Black),
            }
        );
        assert_eq!(game.phase(), Phase::AwaitRoll);
        assert_eq!(
            game.turn(),
            Player::White,
            "the turn continues before the roll"
        );
        // White may not redouble: Black holds the cube.
        assert!(!game.can_double(Player::White));
        // White rolls doubles onto a frozen board — every checker on 8 with
        // 6 held by Black — so the dice pass; then Black, back on turn,
        // redoubles.
        for index in 1..=24 {
            game.board.points[index - 1] = 0;
        }
        game.board.points[7] = -15;
        game.board.points[5] = 2;
        game.board.points[0] = 2;
        game.board.points[11] = 5;
        game.board.points[16] = 3;
        game.board.points[18] = 5;
        game.roll_dice([2, 2]).expect("White rolls");
        game.confirm().expect("no legal move, dice pass");
        game.double(Player::Black).expect("Black holds the cube");
        game.drop_cube(Player::White).expect("White drops");
        assert_eq!(game.phase(), Phase::Finished);
        assert_eq!(
            game.result(),
            Some(Outcome::Drop {
                winner: Player::Black
            })
        );
        assert_eq!(
            game.score()[0],
            (1, 2),
            "a drop pays the face before the offer"
        );
    }

    #[test]
    fn a_resignation_scores_the_cube() {
        let mut game = started([3, 1]);
        game.resign(Player::Black).expect("Black resigns");
        assert_eq!(game.phase(), Phase::Finished);
        assert_eq!(
            game.result(),
            Some(Outcome::Single {
                winner: Player::White
            })
        );
        assert_eq!(game.score()[1], (1, 1));
    }

    #[test]
    fn the_next_game_keeps_the_score_and_hands_the_dice_to_the_winner() {
        let mut game = started([3, 1]);
        game.score = [(2, 5), (0, 0)];
        game.award(
            Outcome::Single {
                winner: Player::White,
            },
            1,
        );
        game.next_game().expect("the next game");
        assert_eq!(game.score(), [(2, 5), (1, 1)]);
        assert_eq!(game.turn(), Player::White);
        assert_eq!(game.phase(), Phase::AwaitRoll);
        assert_eq!(game.cube().value, 1);
        assert_eq!(game.result(), None);
        assert!(
            !game.awaiting_start(),
            "only the first game of a match rolls for the start"
        );
    }

    #[test]
    fn storage_round_trips_the_whole_game() {
        let mut game = started([6, 3]);
        game.place(Origin::Point(Point(1)), 6, Target::Point(Point(7)))
            .expect("place a die");
        game.cube.value = 2;
        game.cube.owner = Some(Player::White);
        game.score = [(0, 0), (1, 7)];
        let stored = game.to_stored().expect("a touched game stores");
        let restored = Game::from_stored(Some(&stored));
        assert_eq!(restored, game, "round trip preserves the state");
    }

    #[test]
    fn a_stored_finished_game_restores_its_outcome() {
        let mut game = started([3, 1]);
        game.award(
            Outcome::Gammon {
                winner: Player::White,
            },
            4,
        );
        let stored = game.to_stored().expect("a finished game stores");
        let restored = Game::from_stored(Some(&stored));
        assert_eq!(restored, game);
        assert!(restored.readout().status.contains("White wins"));
    }

    #[test]
    fn corrupt_storage_starts_fresh() {
        let good = started([6, 3]).to_stored().unwrap_or_default();
        // These are rejected outright: the parser returns nothing and the
        // app starts a fresh match.
        for bad in [
            None,
            Some(""),
            Some("v9;t=B;"),
            Some("v1;t=X;"),
            Some("v1;b=99/0;"),
            Some("v1;P=25:2;"),
            Some("v1;r=9-9;"),
            Some("v1;c=3@B;"),
            Some("v1;p=move;"),
            Some("v1;p=cube;s=1;"),
            Some("v1;t=B;p=roll;s=1;b=0/0;o=1/0;P=1:2,12:5,17:3,19:5,24:-2,13:-5,8:-3,6:-4;"),
            Some("v1;r=1-1;q=1;"),
            Some("v1;q=1,2;"),
            Some("v1;x=1~9~2~0;"),
        ] {
            let game = Game::from_stored(bad);
            assert_eq!(game, Game::new(), "input {bad:?} must not crash or load");
            assert_ne!(
                Game::from_stored(Some(&good)),
                Game::new(),
                "the good one loads"
            );
        }
        // These are odd but internally consistent; they parse, and nothing
        // crashes. A finished game with an empty score line is the sort of
        // state a half-cleared store can hold; it renders as a decided game
        // at zero, which the interface survives.
        for odd in [Some("v1;s=1;"), Some("v1;p=over;R=single@B;")] {
            let _ = Game::from_stored(odd);
        }
    }

    #[test]
    fn the_readout_says_what_is_expected() {
        let mut game = Game::new();
        let readout = game.readout();
        assert!(readout.status.contains("Roll for the start"));
        assert!(readout.can_roll);

        game.roll_for_start([2, 5]).expect("start");
        let readout = game.readout();
        assert_eq!(readout.status, "White: play a 2 or 5");
        assert!(readout.dice.contains(&(5, false)), "the five is unspent");

        // White's five from 13 would land on 8, where White already has
        // three checkers — a friendly landing, legal and shown.
        game.place(Origin::Point(Point(13)), 5, Target::Point(Point(8)))
            .expect("White plays the five");
        let readout = game.readout();
        assert_eq!(readout.status, "White: play a 2");
        assert!(readout.dice.contains(&(5, true)), "the five is spent");
        assert!(readout.dice.contains(&(2, false)), "the two is not");
        assert_eq!(readout.cube_value, 1);
        assert_eq!(readout.cube_holder, "middle");
        assert!(readout.can_undo);
        // The cube is offered before rolling, not mid-move.
        assert!(!readout.can_double);
    }

    #[test]
    fn the_readout_reports_a_decided_game() {
        let mut game = started([3, 1]);
        game.award(
            Outcome::Gammon {
                winner: Player::White,
            },
            4,
        );
        let readout = game.readout();
        assert!(readout.status.contains("White wins"));
        assert!(readout.status.contains("gammon"));
        assert!(readout.status.contains("4 points"));
        assert!(readout.status.contains("score"));
        assert!(readout.can_next_game);
        assert!(!readout.can_roll);
    }

    #[test]
    fn legal_plays_drive_the_highlighted_targets() {
        // Black starts from point 1 with 6 and 3: every order plays both,
        // so both destinations from each source are offered.
        let game = started([6, 3]);
        assert_eq!(
            game.reachable_targets(Origin::Point(Point(1))),
            vec![Target::Point(Point(4)), Target::Point(Point(7))]
        );
        assert_eq!(
            game.reachable_targets(Origin::Point(Point(12))),
            vec![Target::Point(Point(15)), Target::Point(Point(18))]
        );
        assert_eq!(
            game.reachable_targets(Origin::Point(Point(19))),
            vec![Target::Point(Point(22))]
        );
        assert_eq!(
            game.reachable_targets(Origin::Point(Point(24))),
            Vec::<Target>::new()
        );
    }
}
