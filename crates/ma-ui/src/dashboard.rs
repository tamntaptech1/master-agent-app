//! The dashboard board (pure: no App, no Manager, no PTY): five lanes of cards, laid out from a window rectangle and
//! drawn into a ratatui [`Buffer`].
//!
//! * [`Model`]: the cards of each lane (workers from [`board::lanes`], open items as given by the caller).
//! * [`split`]: where the board sits next to the master pane.
//! * [`arrange`]: one lane arranger with two geometries (five lanes side by side from 79 cells, stacked bands below).
//!   Per lane the card density follows the lane's own height: bordered 4 rows, flat 2 rows, flat 1 row, then the lane scrolls.
//! * [`Model::step`], [`reveal`], [`wheel`]: cursor moves and per-lane scroll; the scroll offsets live in the caller ([`Scroll`]).
//! * [`render`]: draw an [`Arranged`] board; the selected card is heavy-bordered and reversed.
use crate::board::{self, Lane, Worker};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Narrowest lane: panel border 2 + card border 2 leaves 11 cells of text.
pub const MIN_LANE: u16 = 15;
/// Five lanes and four gaps at the narrowest.
pub const MIN_BOARD: u16 = 5 * MIN_LANE + 4;
/// The master pane never gets less than this in the split.
pub const MIN_MASTER: u16 = 40;
/// From this window width the master and the board sit side by side; below it the board takes the whole window.
pub const DASH_SPLIT_MIN: u16 = 120;
/// Bands (window narrower than [`MIN_BOARD`]) need this many rows and columns, else one line says the window is too small.
pub const BANDS_MIN_ROWS: u16 = 12;
pub const BANDS_MIN_COLS: u16 = 20;
/// A card's word (`you`, `wait`, `later`) needs a card this wide.
const WORD_MIN_CARD: u16 = 16;

// ---------------------------------------------------------------------------------------------------------------------
// Split

/// Master width and board width side by side; the divider is the one cell between them (at x = master).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    pub master: u16,
    pub board: u16,
}

/// `master = clamp(pct% of width, 40, width - 80)`, `board = max(79, width - 1 - master)`; None below [`DASH_SPLIT_MIN`].
pub fn split(width: u16, master_pct: u16) -> Option<Split> {
    if width < DASH_SPLIT_MIN {
        return None;
    }
    let wanted = (width as u32 * master_pct as u32 / 100).min(u16::MAX as u32) as u16;
    let master = clamp_master(width, wanted);
    Some(Split { master, board: width.saturating_sub(1 + master).max(MIN_BOARD) })
}

/// A master width (a dragged divider included) clamped so the master keeps [`MIN_MASTER`] and the board keeps [`MIN_BOARD`].
pub fn clamp_master(width: u16, wanted: u16) -> u16 {
    wanted.min(width.saturating_sub(MIN_BOARD + 1)).max(MIN_MASTER)
}

/// Widths of the five lanes in a board of `width` cells (four 1-cell gaps); they differ by at most 1, the remainder goes to the left lanes.
pub fn lane_widths(width: u16) -> [u16; 5] {
    let room = width.saturating_sub(4);
    let (base, rem) = (room / 5, (room % 5) as usize);
    std::array::from_fn(|i| base + u16::from(i < rem))
}

// ---------------------------------------------------------------------------------------------------------------------
// Cards

/// What an open item waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// waiting on you
    Ask,
    /// waiting on something else
    Wait,
    /// parked
    Later,
}

impl ItemKind {
    fn glyph(self) -> char {
        match self {
            ItemKind::Ask => '?',
            ItemKind::Wait => '~',
            ItemKind::Later => '-',
        }
    }
    fn word(self) -> &'static str {
        match self {
            ItemKind::Ask => "you",
            ItemKind::Wait => "wait",
            ItemKind::Later => "later",
        }
    }
}

/// One open item as the board draws it (lane B supplies the real `OpenItem`; `ItemCard::new` is the only place it is converted).
/// The caller sorts them (overdue, kind, oldest first); the lane keeps the order given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemCard {
    pub id: String,
    pub kind: ItemKind,
    pub text: String,
    /// ready to show: `17:00` today, `12-19` another day, empty when none
    pub due: String,
    pub overdue: bool,
}

impl ItemCard {
    /// `kind` is the notes' word: `ask`, `wait`, `later` (anything else is parked).
    pub fn new(id: &str, kind: &str, text: &str, due: &str, overdue: bool) -> ItemCard {
        let kind = match kind {
            "ask" => ItemKind::Ask,
            "wait" => ItemKind::Wait,
            _ => ItemKind::Later,
        };
        ItemCard { id: id.into(), kind, text: text.into(), due: due.into(), overdue }
    }
}

/// A worker that was stopped with a summary and has no pane any more, as the Done column draws it (`Card::ended`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndedCard {
    pub name: String,
    /// time since it ended
    pub age_ms: u64,
    /// what the master said it did; the card shows the first line
    pub summary: String,
}

/// Which card the cursor is on: a worker by pane id, an item by item id, an ended worker (no pane) by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cursor {
    Worker(u32),
    Item(String),
    Ended(String),
}

/// A card ready to draw (the model of a worker or of an item).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub key: Cursor,
    pub glyph: char,
    pub glyph_color: Color,
    /// worker name or item id
    pub name: String,
    /// items: `you`/`wait`/`later`; workers: empty
    pub word: &'static str,
    /// right-aligned in row 1: time since last output, or the due
    pub right: String,
    /// the right part is red and bold (an overdue item)
    pub alert: bool,
    /// row 2
    pub line2: String,
}

impl Card {
    pub fn worker(w: &Worker, last_line: &str) -> Card {
        let (glyph, glyph_color) = board::glyph(w);
        Card {
            key: Cursor::Worker(w.id),
            glyph,
            glyph_color,
            name: w.name.clone(),
            word: "",
            right: board::age(w.age_ms()),
            alert: false,
            line2: board::line2(w, last_line),
        }
    }

    pub fn ended(e: &EndedCard) -> Card {
        Card {
            key: Cursor::Ended(e.name.clone()),
            glyph: '✓',
            glyph_color: Color::Green,
            name: e.name.clone(),
            word: "",
            right: board::age(e.age_ms),
            alert: false,
            line2: e.summary.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string(),
        }
    }

    pub fn item(i: &ItemCard) -> Card {
        Card {
            key: Cursor::Item(i.id.clone()),
            glyph: i.kind.glyph(),
            glyph_color: Lane::Items.color(),
            name: i.id.clone(),
            word: i.kind.word(),
            right: i.due.clone(),
            alert: i.overdue,
            line2: i.text.clone(),
        }
    }
}

fn ix(lane: Lane) -> usize {
    Lane::ALL.iter().position(|l| *l == lane).unwrap_or(0)
}

/// The cards of every lane, in lane order `Lane::ALL`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub lanes: [Vec<Card>; 5],
    /// hand-written legacy rows, counted not shown (a last dim line of the Items lane)
    pub legacy: usize,
    /// `items.json` could not be read (the Items lane says so)
    pub unreadable: bool,
    /// ended workers (panes and records) the Done column does not show: older than the last ten
    pub done_hidden: usize,
}

impl Model {
    /// `last_lines[i]` is the last output line of `workers[i]` ("" when not read); the Done cap and the worker order are `board::lanes`.
    pub fn build(workers: &[Worker], last_lines: &[String], items: &[ItemCard], ended: &[EndedCard], legacy: usize, unreadable: bool) -> Model {
        let times: Vec<(&str, u64)> = ended.iter().map(|e| (e.name.as_str(), e.age_ms)).collect();
        let placed = board::lanes_with(workers, &times);
        let mut m = Model { legacy, unreadable, done_hidden: placed.done_total - placed.done_order.len(), ..Model::default() };
        m.lanes[0] = items.iter().map(Card::item).collect();
        let worker_card = |i: usize| Card::worker(&workers[i], last_lines.get(i).map(String::as_str).unwrap_or(""));
        m.lanes[ix(Lane::Done)] = placed
            .done_order
            .iter()
            .map(|d| match *d {
                board::DoneRef::Worker(i) => worker_card(i),
                board::DoneRef::Ended(j) => Card::ended(&ended[j]),
            })
            .collect();
        for lane in [Lane::Working, Lane::NeedsYou, Lane::Idle] {
            m.lanes[ix(lane)] = placed
                .of(lane)
                .iter()
                .map(|&i| Card::worker(&workers[i], last_lines.get(i).map(String::as_str).unwrap_or("")))
                .collect();
        }
        m
    }

    pub fn cards(&self, lane: Lane) -> &[Card] {
        &self.lanes[ix(lane)]
    }

    pub fn total(&self) -> usize {
        self.lanes.iter().map(Vec::len).sum()
    }

    /// (lane index, row) of a card, None when it is not on the board (any more).
    pub fn locate(&self, c: &Cursor) -> Option<(usize, usize)> {
        self.lanes.iter().enumerate().find_map(|(l, cards)| cards.iter().position(|k| &k.key == c).map(|r| (l, r)))
    }

    pub fn key_at(&self, lane: usize, row: usize) -> Option<Cursor> {
        self.lanes.get(lane)?.get(row).map(|c| c.key.clone())
    }

    /// First / last card in reading order (lane by lane, top to bottom).
    pub fn first(&self) -> Option<Cursor> {
        self.lanes.iter().find_map(|l| l.first()).map(|c| c.key.clone())
    }
    pub fn last(&self) -> Option<Cursor> {
        self.lanes.iter().rev().find_map(|l| l.last()).map(|c| c.key.clone())
    }

    /// The cursor after a key. A cursor that is no longer on the board (or none) goes to the first card, Shift-Tab to the last.
    pub fn step(&self, cur: Option<&Cursor>, mv: Move) -> Moved {
        let Some(first) = self.first() else { return Moved::Leave };
        let Some((l, r)) = cur.and_then(|c| self.locate(c)) else {
            return Moved::To(if mv == Move::Prev { self.last().unwrap_or(first) } else { first });
        };
        let to = |lane: usize, row: usize| match self.key_at(lane, row) {
            Some(k) => Moved::To(k),
            None => Moved::To(self.key_at(l, r).unwrap_or_else(|| first.clone())),
        };
        let stay = || to(l, r);
        match mv {
            Move::Up => to(l, r.saturating_sub(1)),
            Move::Down => to(l, (r + 1).min(self.lanes[l].len() - 1)),
            Move::Home => to(l, 0),
            Move::End => to(l, self.lanes[l].len() - 1),
            Move::Left | Move::Right => {
                let order: Vec<usize> = if mv == Move::Left { (0..l).rev().collect() } else { (l + 1..5).collect() };
                match order.into_iter().find(|&k| !self.lanes[k].is_empty()) {
                    Some(k) => to(k, r.min(self.lanes[k].len() - 1)),
                    None => stay(),
                }
            }
            Move::Next => {
                if r + 1 < self.lanes[l].len() {
                    to(l, r + 1)
                } else {
                    match (l + 1..5).find(|&k| !self.lanes[k].is_empty()) {
                        Some(k) => to(k, 0),
                        None => Moved::Leave,
                    }
                }
            }
            Move::Prev => {
                if r > 0 {
                    to(l, r - 1)
                } else {
                    match (0..l).rev().find(|&k| !self.lanes[k].is_empty()) {
                        Some(k) => to(k, self.lanes[k].len() - 1),
                        None => Moved::Leave,
                    }
                }
            }
        }
    }
}

/// A key on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    /// Tab
    Next,
    /// Shift-Tab
    Prev,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Moved {
    To(Cursor),
    /// Tab past the last card (or Shift-Tab before the first, or no card at all): the keyboard goes back to the master
    Leave,
}

// ---------------------------------------------------------------------------------------------------------------------
// Arranging

/// Scroll offset (index of the first visible card) of each lane; kept by the caller, clamped by [`arrange`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll(pub [usize; 5]);

impl Scroll {
    pub fn of(&self, lane: Lane) -> usize {
        self.0[ix(lane)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Geometry {
    /// five lanes side by side
    Lanes,
    /// five full-width sections one above the other
    Bands,
    /// nothing fits: one line says so
    TooSmall,
}

/// Rows per card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    /// rounded border, two text rows: 4 rows
    Bordered,
    /// no border, two text rows
    Two,
    /// one row
    One,
}

impl Density {
    pub fn rows(self) -> u16 {
        match self {
            Density::Bordered => 4,
            Density::Two => 2,
            Density::One => 1,
        }
    }
}

/// Density from the lane's own height: the roomiest that holds every card, else 1-row cards (which scroll when still too many).
pub fn density(cards: usize, rows: u16) -> Density {
    let (n, h) = (cards, rows as usize);
    if n * 4 <= h {
        Density::Bordered
    } else if n * 2 <= h {
        Density::Two
    } else {
        Density::One
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedCard {
    /// index into `Model::lanes[lane]`
    pub row: usize,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneView {
    pub lane: Lane,
    /// the panel (lanes) or the band (header row plus body)
    pub rect: Rect,
    /// where the cards go
    pub body: Rect,
    pub density: Density,
    pub total: usize,
    /// first visible card (0 unless the lane scrolls)
    pub scroll: usize,
    /// cards that fit when the lane scrolls (1-row cards)
    pub slots: usize,
    pub cards: Vec<PlacedCard>,
    /// the dim line "+N legacy rows" (Items lane)
    pub foot: Option<Rect>,
    /// the dim line of an empty Items lane ("none open", "items unreadable")
    pub note: Option<Rect>,
}

impl LaneView {
    /// Cards hidden above / below the visible ones.
    pub fn above(&self) -> usize {
        self.scroll
    }
    pub fn below(&self) -> usize {
        if self.density == Density::One { self.total.saturating_sub(self.scroll + self.cards.len()) } else { 0 }
    }
    /// The largest scroll offset (0 when every card is placed).
    pub fn max_scroll(&self) -> usize {
        if self.density == Density::One { self.total.saturating_sub(self.slots) } else { 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arranged {
    pub area: Rect,
    pub geometry: Geometry,
    pub lanes: Vec<LaneView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Card(Cursor),
    /// the lane, not a card
    Lane(Lane),
    None,
}

impl Arranged {
    pub fn lane(&self, lane: Lane) -> Option<&LaneView> {
        self.lanes.iter().find(|v| v.lane == lane)
    }

    /// What is under a cell (for the mouse).
    pub fn hit(&self, model: &Model, x: u16, y: u16) -> Hit {
        let inside = |r: Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        for v in &self.lanes {
            if !inside(v.rect) {
                continue;
            }
            for c in &v.cards {
                if inside(c.rect) {
                    if let Some(k) = model.key_at(ix(v.lane), c.row) {
                        return Hit::Card(k);
                    }
                }
            }
            return Hit::Lane(v.lane);
        }
        Hit::None
    }
}

/// The rows a lane gets in bands: one header each, the rest max-min fair (a small lane is served in full, big ones share).
fn band_rows(need: [usize; 5], spare: usize) -> [usize; 5] {
    let mut got = [0usize; 5];
    for _ in 0..spare {
        match (0..5).filter(|&i| got[i] < need[i]).min_by_key(|&i| (got[i], i)) {
            Some(i) => got[i] += 1,
            None => break,
        }
    }
    got
}

fn view(lane: Lane, rect: Rect, body: Rect, model: &Model, scroll: usize, bands: bool) -> LaneView {
    let cards = model.cards(lane);
    let n = cards.len();
    let items = lane == Lane::Items;
    // the legacy line takes the last body row, but never the only one
    let foot_row = items && model.legacy > 0 && body.height >= 2;
    let h = body.height - u16::from(foot_row);
    let d = if bands { Density::One } else { density(n, h) };
    let slots = if d == Density::One { h as usize } else { n };
    let first = if d == Density::One && n > slots { scroll.min(n - slots) } else { 0 };
    let shown = if d == Density::One { n.saturating_sub(first).min(slots) } else { n };
    let placed = (0..shown)
        .map(|k| PlacedCard {
            row: first + k,
            rect: Rect::new(body.x, body.y + k as u16 * d.rows(), body.width, d.rows()),
        })
        .collect();
    let note_row = items && n == 0 && !bands && body.height >= 1;
    LaneView {
        lane,
        rect,
        body: Rect::new(body.x, body.y, body.width, h),
        density: d,
        total: n,
        scroll: first,
        slots,
        cards: placed,
        foot: foot_row.then(|| Rect::new(body.x, body.y + body.height - 1, body.width, 1)),
        note: note_row.then(|| Rect::new(body.x, body.y, body.width, 1)),
    }
}

/// Lay the board out in `area`. Pure: the same model, scroll and area always give the same placement.
pub fn arrange(area: Rect, model: &Model, scroll: &Scroll) -> Arranged {
    let geometry = if area.width >= MIN_BOARD && area.height >= 4 {
        Geometry::Lanes
    } else if area.width >= BANDS_MIN_COLS && area.height >= BANDS_MIN_ROWS {
        Geometry::Bands
    } else {
        Geometry::TooSmall
    };
    let mut lanes = vec![];
    match geometry {
        Geometry::Lanes => {
            let mut x = area.x;
            for (i, w) in lane_widths(area.width).into_iter().enumerate() {
                let rect = Rect::new(x, area.y, w, area.height);
                let body = Rect::new(x + 1, area.y + 2, w - 2, area.height - 3);
                lanes.push(view(Lane::ALL[i], rect, body, model, scroll.0[i], false));
                x += w + 1;
            }
        }
        Geometry::Bands => {
            let need: [usize; 5] = std::array::from_fn(|i| model.lanes[i].len() + usize::from(i == 0 && model.legacy > 0));
            let got = band_rows(need, (area.height - 5) as usize);
            let mut y = area.y;
            for (i, rows) in got.into_iter().enumerate() {
                let rect = Rect::new(area.x, y, area.width, 1 + rows as u16);
                let body = Rect::new(area.x, y + 1, area.width, rows as u16);
                lanes.push(view(Lane::ALL[i], rect, body, model, scroll.0[i], true));
                y += 1 + rows as u16;
            }
        }
        Geometry::TooSmall => {}
    }
    Arranged { area, geometry, lanes }
}

/// Scroll the cursor's lane just enough that its card is on screen.
pub fn reveal(area: Rect, model: &Model, scroll: &mut Scroll, cur: &Cursor) {
    let Some((l, row)) = model.locate(cur) else { return };
    let a = arrange(area, model, scroll);
    let Some(v) = a.lanes.get(l) else { return };
    if v.density != Density::One || v.slots == 0 {
        scroll.0[l] = 0;
        return;
    }
    let s = if row < v.scroll { row } else if row >= v.scroll + v.slots { row + 1 - v.slots } else { v.scroll };
    scroll.0[l] = s.min(v.max_scroll());
}

/// The wheel: scroll a lane by `delta` rows, kept inside its range.
pub fn wheel(area: Rect, model: &Model, scroll: &mut Scroll, lane: Lane, delta: isize) {
    let a = arrange(area, model, scroll);
    let Some(v) = a.lane(lane) else { return };
    let s = (v.scroll as isize + delta).max(0) as usize;
    scroll.0[ix(lane)] = s.min(v.max_scroll());
}

// ---------------------------------------------------------------------------------------------------------------------
// Text

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Display width of the longest prefix of `s` that ends between two glyphs and is at most `w` wide: a combining mark, a
/// variation selector or a joiner stays with its base, and the prefix never ends on a joiner.
fn cut_at(s: &str, w: usize) -> usize {
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(1).chain([s.len()]).collect();
    for &k in ends.iter().rev() {
        let next_joins = s[k..].chars().next().is_some_and(|c| c.width() == Some(0));
        let ends_on_joiner = s[..k].ends_with('\u{200d}');
        if !next_joins && !ends_on_joiner && s[..k].width() <= w {
            return k;
        }
    }
    0
}

/// `s` cut with `…` so it is at most `w` cells wide (control characters become spaces).
pub fn fit(s: &str, w: usize) -> String {
    let s = clean(s);
    if s.width() <= w {
        return s;
    }
    if w == 0 {
        return String::new();
    }
    let k = cut_at(&s, w - 1);
    format!("{}…", &s[..k])
}

fn put(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style) -> u16 {
    if w == 0 {
        return 0;
    }
    let t = fit(s, w as usize);
    let used = t.width() as u16;
    buf.set_stringn(x, y, &t, w as usize, style);
    used
}

fn put_right(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style) {
    let t = fit(s, w as usize);
    let used = t.width() as u16;
    buf.set_stringn(x + w - used, y, &t, w as usize, style);
}

fn hline(buf: &mut Buffer, x: u16, y: u16, w: u16, ch: char, style: Style) {
    for i in 0..w {
        buf[(x + i, y)].set_char(ch).set_style(style);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Drawing

/// How row 1 of a card reads in `w` cells, after the glyph and its space: (left text, right text).
/// Items drop the word first, then the due; the id is never dropped, only cut. A worker keeps its time while the name keeps 3 cells.
fn row1(c: &Card, card_w: u16, w: u16) -> (String, String) {
    let w = w as usize;
    let right = c.right.as_str();
    let rw = right.width();
    let with_word = format!("{} {}", c.name, c.word);
    let mut options = vec![];
    if !c.word.is_empty() && card_w >= WORD_MIN_CARD {
        options.push(with_word.as_str());
    }
    options.push(c.name.as_str());
    if rw > 0 {
        for o in &options {
            if o.width() + 1 + rw <= w {
                return (o.to_string(), right.to_string());
            }
        }
        if w >= rw + 4 {
            return (fit(&c.name, w - rw - 1), right.to_string());
        }
        return (fit(&c.name, w), String::new());
    }
    for o in &options {
        if o.width() <= w {
            return (o.to_string(), String::new());
        }
    }
    (fit(&c.name, w), String::new())
}

struct Look {
    /// the quiet lane: its cards are dim
    dim: bool,
    /// the cursor is on this card
    selected: bool,
    /// the board has the keyboard (else the selected card is only marked)
    focused: bool,
    /// line 2 is dim (not for Needs you: its dialog title is the point)
    dim2: bool,
}

/// (glyph, name, right part, row 2). The reverse video of the selected row is set on the whole row first (`mark`), and the
/// text styles add to it.
fn row_styles(c: &Card, l: &Look) -> (Style, Style, Style, Style) {
    let base = if l.dim { Style::new().add_modifier(Modifier::DIM) } else { Style::new() };
    let right = if c.alert { Style::new().fg(Color::Red).add_modifier(Modifier::BOLD) } else { base };
    let two = if l.dim2 { Style::new().add_modifier(Modifier::DIM) } else { base };
    (base.fg(c.glyph_color), base, right, two)
}

/// Reverse video over a whole row when the card is selected and the board has the keyboard.
fn mark(buf: &mut Buffer, r: Rect, l: &Look) {
    if l.selected && l.focused {
        buf.set_style(r, Style::new().add_modifier(Modifier::REVERSED));
    }
}

/// Row 1 of a 2-row or bordered card: `glyph name        right`.
fn draw_row1(buf: &mut Buffer, c: &Card, r: Rect, card_w: u16, l: &Look) {
    let (sg, sn, sr, _) = row_styles(c, l);
    mark(buf, r, l);
    buf[(r.x, r.y)].set_char(c.glyph).set_style(sg);
    let (left, right) = row1(c, card_w, r.width.saturating_sub(2));
    put(buf, r.x + 2, r.y, r.width.saturating_sub(2), &left, sn);
    if !right.is_empty() {
        put_right(buf, r.x + 2, r.y, r.width.saturating_sub(2), &right, sr);
    }
}

/// The one-row card: `glyph name  line 2        right`.
fn draw_one(buf: &mut Buffer, c: &Card, r: Rect, l: &Look) {
    let (sg, sn, sr, s2) = row_styles(c, l);
    mark(buf, r, l);
    buf[(r.x, r.y)].set_char(c.glyph).set_style(sg);
    let w = r.width.saturating_sub(2) as usize;
    let rw = c.right.width();
    let keep_right = rw > 0 && w >= rw + 1 + 3;
    let body_w = if keep_right { w - rw - 1 } else { w };
    let name = fit(&c.name, body_w);
    let nw = name.width();
    put(buf, r.x + 2, r.y, body_w as u16, &name, sn);
    if body_w >= nw + 2 + 4 && !c.line2.is_empty() {
        put(buf, r.x + 2 + (nw + 2) as u16, r.y, (body_w - nw - 2) as u16, &c.line2, s2);
    }
    if keep_right {
        put_right(buf, r.x + 2, r.y, w as u16, &c.right, sr);
    }
}

fn draw_card(buf: &mut Buffer, c: &Card, r: Rect, d: Density, l: &Look) {
    match d {
        Density::One => draw_one(buf, c, r, l),
        Density::Two => {
            draw_row1(buf, c, Rect::new(r.x, r.y, r.width, 1), r.width, l);
            let (_, _, _, s2) = row_styles(c, l);
            put(buf, r.x + 2, r.y + 1, r.width.saturating_sub(2), &c.line2, s2);
        }
        Density::Bordered => {
            let (tl, tr, bl, br, h, v) = if l.selected { ('┏', '┓', '┗', '┛', '━', '┃') } else { ('╭', '╮', '╰', '╯', '─', '│') };
            let bs = if l.dim { Style::new().add_modifier(Modifier::DIM) } else { Style::new() };
            let bs = if l.selected && !l.focused { bs.add_modifier(Modifier::BOLD) } else { bs };
            let (x1, y1) = (r.x + r.width - 1, r.y + 3);
            hline(buf, r.x, r.y, r.width, h, bs);
            hline(buf, r.x, y1, r.width, h, bs);
            for y in [r.y + 1, r.y + 2] {
                buf[(r.x, y)].set_char(v).set_style(bs);
                buf[(x1, y)].set_char(v).set_style(bs);
            }
            buf[(r.x, r.y)].set_char(tl);
            buf[(x1, r.y)].set_char(tr);
            buf[(r.x, y1)].set_char(bl);
            buf[(x1, y1)].set_char(br);
            let inner = Rect::new(r.x + 1, r.y + 1, r.width - 2, 1);
            draw_row1(buf, c, inner, r.width, l);
            let (_, _, _, s2) = row_styles(c, l);
            put(buf, r.x + 1, r.y + 2, r.width - 2, &c.line2, s2);
        }
    }
}

/// The lane header: `● Needs you      2` (count right-aligned in a panel, after the name in a band); the short name when the full one does not fit.
fn draw_header(buf: &mut Buffer, v: &LaneView, r: Rect, count_right: bool) {
    let dim = if v.lane == Lane::Done { Modifier::DIM } else { Modifier::empty() };
    let n = v.total.to_string();
    let name = if 2 + v.lane.name().width() + 1 + n.len() <= r.width as usize { v.lane.name() } else { v.lane.short() };
    buf[(r.x, r.y)].set_char('●').set_style(Style::new().fg(v.lane.color()));
    let nw = put(buf, r.x + 2, r.y, r.width.saturating_sub(2), name, Style::new().add_modifier(Modifier::BOLD | dim));
    let cs = Style::new().add_modifier(dim);
    if count_right {
        put_right(buf, r.x + 2, r.y, r.width.saturating_sub(2), &n, cs);
    } else {
        put(buf, r.x + 3 + nw, r.y, r.width.saturating_sub(3 + nw), &n, cs);
    }
}

fn marker(buf: &mut Buffer, r: Rect, y: u16, arrow: char, n: usize, style: Style) {
    if n == 0 {
        return;
    }
    let t = format!("{arrow} {n}");
    let w = t.width() as u16;
    if r.width > w + 3 {
        put(buf, r.x + r.width - 1 - w - 1, y, w, &t, style);
    }
}

/// Draw the board. `cursor` is the selected card; `focused` says the board has the keyboard (reverse video), else the
/// selection is only marked (bold border, or nothing on a flat card).
pub fn render(buf: &mut Buffer, a: &Arranged, model: &Model, cursor: Option<&Cursor>, focused: bool) {
    let quiet = Style::new().add_modifier(Modifier::DIM);
    if a.geometry == Geometry::TooSmall {
        if a.area.width > 0 && a.area.height > 0 {
            put(buf, a.area.x, a.area.y, a.area.width, "window too small: prefix l for the grid", quiet);
        }
        return;
    }
    for v in &a.lanes {
        let li = ix(v.lane);
        let panel = a.geometry == Geometry::Lanes;
        let border = if v.lane == Lane::Done { quiet } else { Style::new() };
        if panel {
            let r = v.rect;
            hline(buf, r.x, r.y, r.width, '─', border);
            hline(buf, r.x, r.y + r.height - 1, r.width, '─', border);
            for y in r.y + 1..r.y + r.height - 1 {
                buf[(r.x, y)].set_char('│').set_style(border);
                buf[(r.x + r.width - 1, y)].set_char('│').set_style(border);
            }
            buf[(r.x, r.y)].set_char('╭');
            buf[(r.x + r.width - 1, r.y)].set_char('╮');
            buf[(r.x, r.y + r.height - 1)].set_char('╰');
            buf[(r.x + r.width - 1, r.y + r.height - 1)].set_char('╯');
            marker(buf, r, r.y, '▲', v.above(), border);
            marker(buf, r, r.y + r.height - 1, '▼', v.below(), border);
            draw_header(buf, v, Rect::new(r.x + 1, r.y + 1, r.width - 2, 1), true);
        } else {
            draw_header(buf, v, Rect::new(v.rect.x, v.rect.y, v.rect.width, 1), false);
            let mut t = String::new();
            if v.above() > 0 {
                t.push_str(&format!("▲{}", v.above()));
            }
            if v.below() > 0 {
                t.push_str(&format!("{}▼{}", if t.is_empty() { "" } else { " " }, v.below()));
            }
            if !t.is_empty() {
                put_right(buf, v.rect.x, v.rect.y, v.rect.width, &t, border);
            }
        }
        for p in &v.cards {
            let c = &model.lanes[li][p.row];
            let look = Look {
                dim: v.lane == Lane::Done,
                selected: cursor == Some(&c.key),
                focused,
                dim2: v.lane != Lane::NeedsYou,
            };
            draw_card(buf, c, p.rect, v.density, &look);
        }
        if let Some(r) = v.note {
            let t = if model.unreadable { "items unreadable" } else { "none open" };
            put(buf, r.x, r.y, r.width, t, quiet);
        }
        if let Some(r) = v.foot {
            put(buf, r.x, r.y, r.width, &format!("+{} legacy rows", model.legacy), quiet);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- fixtures --------------------------------------------------------------------------------------------------

    fn card(name: &str) -> Card {
        Card {
            key: Cursor::Item(name.into()),
            glyph: '●',
            glyph_color: Color::Yellow,
            name: name.into(),
            word: "",
            right: "1s".into(),
            alert: false,
            line2: format!("line of {name}"),
        }
    }

    /// A model with raw cards (no Done cap): `n[i]` cards in lane i.
    fn raw(n: [usize; 5]) -> Model {
        let mut m = Model::default();
        for (i, k) in n.into_iter().enumerate() {
            m.lanes[i] = (0..k).map(|j| card(&format!("c{i}_{j}"))).collect();
        }
        m
    }

    fn worker(id: u32, name: &str, ui: &str, quiet_ms: u64) -> Worker {
        Worker { id, name: name.into(), ui: ui.into(), quiet_ms, ..Worker::default() }
    }

    /// The scene of the plan's mock: 8 workers (3 working, a trust dialog and a crash needing you, 2 idle, 1 done) and 3 items.
    fn scene() -> (Vec<Worker>, Vec<String>, Vec<ItemCard>) {
        let mut ws = vec![
            worker(1, "r01", "busy", 12_000),
            worker(2, "api", "busy", 180_000),
            worker(3, "docs", "busy", 40_000),
            worker(4, "dlg", "trust", 120_000),
            Worker { id: 5, name: "bad".into(), dead: true, exit_status: Some(1), ended_ms: Some(540_000), quiet_ms: 540_000, ..Worker::default() },
            worker(6, "ana", "idle", 300_000),
            worker(7, "bob", "idle", 1_200_000),
            Worker { id: 8, name: "fin".into(), dead: true, exit_status: Some(0), ended_ms: Some(3_600_000), quiet_ms: 3_600_000, ..Worker::default() },
        ];
        ws[3].title = "Is this a project you created or one you trust?".into();
        let lines = ["Edited main.rs", "running tests", "Read CHANGELOG", "", "", "done: 3 files", "all green", ""].map(String::from).to_vec();
        let items = vec![
            ItemCard::new("i3", "ask", "ship 0.3 notes", "17:00", false),
            ItemCard::new("i5", "ask", "reply North...", "", false),
            ItemCard::new("i8", "wait", "CI fix on pr", "12-19", false),
        ];
        (ws, lines, items)
    }

    fn scene_model() -> Model {
        let (ws, lines, items) = scene();
        Model::build(&ws, &lines, &items, &[], 0, false)
    }

    /// The window of the plan's mocks: split (master left, board right) from 120 columns, else a tab bar and the board full width.
    fn window(w: u16, h: u16, m: &Model, scroll: &Scroll, cur: Option<&Cursor>) -> (Buffer, Arranged) {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        let area = match split(w, 55) {
            Some(s) => {
                buf.set_string(1, 0, format!("master ({} cells)", s.master), Style::new());
                for y in 0..h - 1 {
                    buf[(s.master, y)].set_char('│');
                }
                Rect::new(s.master + 1, 0, s.board, h - 1)
            }
            None => {
                buf.set_string(1, 0, "master | board", Style::new());
                Rect::new(0, 1, w, h - 2)
            }
        };
        buf.set_string(0, h - 1, "status bar", Style::new());
        let a = arrange(area, m, scroll);
        render(&mut buf, &a, m, cur, true);
        (buf, a)
    }

    /// The buffer as text (a wide glyph covers its second cell), trailing blanks cut.
    fn dump(buf: &Buffer) -> String {
        let a = buf.area;
        (0..a.height)
            .map(|y| {
                let (mut s, mut skip) = (String::new(), 0);
                for x in 0..a.width {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    let sym = buf[(x, y)].symbol();
                    skip = sym.width().saturating_sub(1);
                    s.push_str(sym);
                }
                s.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }
    fn within(r: Rect, o: Rect) -> bool {
        r.x >= o.x && r.y >= o.y && r.x + r.width <= o.x + o.width && r.y + r.height <= o.y + o.height
    }

    /// The board area of a window of `w` x `h` (the status bar takes a row).
    fn board_area(w: u16, h: u16) -> Rect {
        match split(w, 55) {
            Some(s) => Rect::new(s.master + 1, 0, s.board, h - 1),
            None => Rect::new(0, 0, w, h - 1),
        }
    }

    const SIZES: [(u16, u16); 6] = [(60, 20), (79, 24), (80, 24), (120, 40), (200, 50), (300, 80)];

    // ---- split and widths ------------------------------------------------------------------------------------------

    #[test]
    fn split_rule() {
        // the table of section 5.1
        assert_eq!(split(119, 55), None);
        assert_eq!(split(60, 55), None);
        for (w, master, board) in [(120, 40, 79), (160, 80, 79), (200, 110, 89), (240, 132, 107), (300, 165, 134)] {
            assert_eq!(split(w, 55), Some(Split { master, board }), "width {w}");
        }
        for pct in [10, 30, 55, 70, 90] {
            for w in 120..=420u16 {
                let s = split(w, pct).unwrap();
                assert!(s.master >= MIN_MASTER, "{w} {pct}: {s:?}");
                assert!(s.board >= MIN_BOARD, "{w} {pct}: {s:?}");
                assert_eq!(s.master + 1 + s.board, w, "master, divider and board fill the window: {w} {pct}");
            }
        }
        // a dragged divider keeps both
        assert_eq!(clamp_master(160, 5), 40);
        assert_eq!(clamp_master(160, 120), 80);
        assert_eq!(clamp_master(160, 60), 60);
        // 5 lanes + 4 gaps, widths within 1 of each other, the remainder on the left
        assert_eq!(lane_widths(79), [15; 5]);
        assert_eq!(lane_widths(80), [16, 15, 15, 15, 15]);
        assert_eq!(lane_widths(89), [17, 17, 17, 17, 17]);
        for w in 79..=400u16 {
            let l = lane_widths(w);
            assert_eq!(l.iter().sum::<u16>() + 4, w);
            assert!(l.iter().max().unwrap() - l.iter().min().unwrap() <= 1 && l.windows(2).all(|p| p[0] >= p[1]), "{w}: {l:?}");
            assert!(l[4] >= MIN_LANE);
        }
    }

    #[test]
    fn geometry_follows_the_window() {
        let m = raw([1; 5]);
        let g = |w, h| arrange(Rect::new(0, 0, w, h), &m, &Scroll::default()).geometry;
        assert_eq!(g(79, 24), Geometry::Lanes);
        assert_eq!(g(78, 24), Geometry::Bands);
        assert_eq!(g(60, 12), Geometry::Bands);
        assert_eq!(g(60, 11), Geometry::TooSmall);
        assert_eq!(g(19, 40), Geometry::TooSmall);
        assert_eq!(g(20, 12), Geometry::Bands);
        assert_eq!(g(200, 3), Geometry::TooSmall);
        assert_eq!(g(200, 4), Geometry::Lanes);
        assert_eq!(g(0, 0), Geometry::TooSmall);
    }

    // ---- placement -------------------------------------------------------------------------------------------------

    #[test]
    fn every_card_is_placed_or_scrollable() {
        for (w, h) in SIZES {
            let area = board_area(w, h);
            for lane in 0..5 {
                for n in 0..=60usize {
                    for legacy in [0, 3] {
                        let mut counts = [3usize; 5];
                        counts[lane] = n;
                        let mut m = raw(counts);
                        m.legacy = legacy;
                        let a0 = arrange(area, &m, &Scroll::default());
                        assert_eq!(a0.lanes.len(), 5, "{w}x{h}");
                        // lanes never overlap and stay in the area; widths differ by at most 1 side by side
                        for (i, v) in a0.lanes.iter().enumerate() {
                            assert!(within(v.rect, area), "{w}x{h} lane {i}: {:?} in {area:?}", v.rect);
                            for u in &a0.lanes[i + 1..] {
                                assert!(!overlap(v.rect, u.rect), "{w}x{h}: lanes overlap");
                            }
                        }
                        if a0.geometry == Geometry::Lanes {
                            let ws: Vec<u16> = a0.lanes.iter().map(|v| v.rect.width).collect();
                            assert!(ws.iter().max().unwrap() - ws.iter().min().unwrap() <= 1, "{ws:?}");
                        }
                        let v0 = &a0.lanes[lane];
                        let mut seen = vec![false; n];
                        for s in 0..=v0.max_scroll() {
                            let mut sc = Scroll::default();
                            sc.0[lane] = s;
                            let a = arrange(area, &m, &sc);
                            let v = &a.lanes[lane];
                            assert_eq!(v.scroll, s, "{w}x{h} n={n}");
                            // placed cards: consecutive rows from the scroll offset, inside the body, none on another
                            for (k, p) in v.cards.iter().enumerate() {
                                assert_eq!(p.row, s + k);
                                assert!(within(p.rect, v.body), "{w}x{h} n={n} s={s}: {:?} in {:?}", p.rect, v.body);
                                assert!(within(p.rect, v.rect));
                                for q in &v.cards[k + 1..] {
                                    assert!(!overlap(p.rect, q.rect));
                                }
                                if let Some(f) = v.foot {
                                    assert!(!overlap(p.rect, f) && within(f, v.rect));
                                }
                                seen[p.row] = true;
                            }
                            if v.max_scroll() == 0 {
                                assert_eq!(v.cards.len(), n, "{w}x{h} n={n}: no scroll means every card is placed");
                            }
                            assert_eq!(v.above(), s);
                            assert_eq!(v.above() + v.cards.len() + v.below(), n);
                        }
                        assert!(seen.iter().all(|s| *s), "{w}x{h} lane {lane} n={n}: some card can never be reached");
                        // an offset past the end is clamped, not an empty lane
                        let mut far = Scroll::default();
                        far.0[lane] = 10_000;
                        assert_eq!(arrange(area, &m, &far).lanes[lane].scroll, v0.max_scroll());
                    }
                }
            }
        }
    }

    #[test]
    fn done_never_scrolls_at_13_rows() {
        // the Done cap is 10: 10 cards, header and borders need 13 body rows at the most
        let ws: Vec<Worker> = (0..14).map(|i| Worker { id: i, name: format!("w{i}"), dead: true, exit_status: Some(0), ended_ms: Some(1000 * (i as u64 + 1)), ..Worker::default() }).collect();
        let m = Model::build(&ws, &[], &[], &[], 0, false);
        assert_eq!(m.cards(Lane::Done).len(), board::DONE_MAX);
        for (w, h) in [(80, 24), (120, 40), (200, 50), (79, 16)] {
            let a = arrange(board_area(w, h), &m, &Scroll::default());
            let v = a.lane(Lane::Done).unwrap();
            assert_eq!((v.cards.len(), v.max_scroll(), v.above(), v.below()), (10, 0, 0, 0), "{w}x{h}");
            let (buf, _) = window(w, h, &m, &Scroll::default(), None);
            let text = dump(&buf);
            assert!(!text.contains('▲') && !text.contains('▼'), "{w}x{h}:\n{text}");
        }
    }

    #[test]
    fn density_ladder() {
        // 1 card: 4 rows bordered, then 2, then 1
        let ladder = |n: usize, h: &[u16]| h.iter().map(|&h| density(n, h)).collect::<Vec<_>>();
        use Density::*;
        assert_eq!(ladder(1, &[4, 3, 2, 1, 0]), [Bordered, Two, Two, One, One]);
        assert_eq!(ladder(3, &[12, 11, 6, 5, 3, 2]), [Bordered, Two, Two, One, One, One]);
        assert_eq!(ladder(10, &[40, 39, 20, 19, 10, 9]), [Bordered, Two, Two, One, One, One]);
        assert_eq!(ladder(0, &[0, 1]), [Bordered, Bordered]);
        assert_eq!(Bordered.rows() + Two.rows() + One.rows(), 7);
        // each lane picks its own: 80x24 lanes have 19 body rows
        let m = raw([1, 4, 5, 10, 30]);
        let a = arrange(Rect::new(0, 0, 80, 22), &m, &Scroll::default());
        let d: Vec<Density> = a.lanes.iter().map(|v| v.density).collect();
        assert_eq!(d, [Bordered, Bordered, Two, One, One]);
        // 4 cards of 4 rows = 16 <= 19; 5 cards: 20 > 19 so flat 2-row cards
        let v = &a.lanes[2];
        assert_eq!(v.body.height, 19);
        assert_eq!(v.cards.iter().map(|p| (p.rect.y - v.body.y, p.rect.height)).collect::<Vec<_>>(), [(0, 2), (2, 2), (4, 2), (6, 2), (8, 2)]);
        // 30 cards in 19 rows: 1-row cards that scroll
        let v = &a.lanes[4];
        assert_eq!((v.cards.len(), v.max_scroll(), v.below()), (19, 11, 11));
        // a lane with 2 cards stays roomy at any height that holds them
        let a = arrange(Rect::new(0, 0, 80, 12), &raw([2, 2, 2, 2, 2]), &Scroll::default());
        assert!(a.lanes.iter().all(|v| v.density == Bordered), "9 body rows hold 2 bordered cards? no: 8 <= 9");
    }

    #[test]
    fn bands_share_the_rows_fairly() {
        // 20 rows: 5 headers + 15 body rows; needs 1, 2, 30, 0, 30 => the small ones are served in full, the big ones split the rest
        let m = raw([1, 2, 30, 0, 30]);
        let a = arrange(Rect::new(0, 0, 60, 20), &m, &Scroll::default());
        assert_eq!(a.geometry, Geometry::Bands);
        let rows: Vec<u16> = a.lanes.iter().map(|v| v.rect.height - 1).collect();
        assert_eq!(rows, [1, 2, 6, 0, 6]);
        assert_eq!(rows.iter().sum::<u16>() + 5, 20);
        // every band holds 1-row cards and starts right under the previous one
        assert!(a.lanes.iter().all(|v| v.density == Density::One));
        assert!(a.lanes.windows(2).all(|p| p[0].rect.y + p[0].rect.height == p[1].rect.y));
        // all lanes full at the smallest size: every lane that has a card still shows one
        let a = arrange(Rect::new(0, 0, 20, 12), &raw([9, 9, 9, 9, 9]), &Scroll::default());
        assert!(a.lanes.iter().all(|v| !v.cards.is_empty()), "{:?}", a.lanes.iter().map(|v| v.cards.len()).collect::<Vec<_>>());
        // the legacy line needs its own row but never takes the only one
        let mut m = raw([3, 0, 0, 0, 0]);
        m.legacy = 2;
        let a = arrange(Rect::new(0, 0, 60, 12), &m, &Scroll::default());
        assert_eq!((a.lanes[0].cards.len(), a.lanes[0].foot.is_some()), (3, true));
        // 9 cards each, 2 rows for the Items band: one card and the legacy line
        let a = arrange(Rect::new(0, 0, 60, 12), &raw([9, 9, 9, 9, 9]).tap(|m| m.legacy = 2), &Scroll::default());
        assert_eq!((a.lanes[0].cards.len(), a.lanes[0].foot.is_some()), (1, true));
        // a lane with a single body row keeps it for the card
        let a = arrange(Rect::new(0, 0, 80, 4), &raw([5, 0, 0, 0, 0]).tap(|m| m.legacy = 2), &Scroll::default());
        assert_eq!((a.lanes[0].cards.len(), a.lanes[0].foot.is_none()), (1, true));
    }

    trait Tap: Sized {
        fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self {
            f(&mut self);
            self
        }
    }
    impl Tap for Model {}

    // ---- cursor and scroll -----------------------------------------------------------------------------------------

    fn at(m: &Model, mv: Move, from: Option<&Cursor>) -> Moved {
        m.step(from, mv)
    }
    fn key(lane: usize, row: usize) -> Cursor {
        Cursor::Item(format!("c{lane}_{row}"))
    }

    #[test]
    fn cursor_moves() {
        // lanes: Items 3, Working 2, Needs you 0, Idle 4, Done 1
        let m = raw([3, 2, 0, 4, 1]);
        let to = |l, r| Moved::To(key(l, r));
        // left / right skip the empty lane and clamp the row
        assert_eq!(at(&m, Move::Right, Some(&key(1, 1))), to(3, 1));
        assert_eq!(at(&m, Move::Left, Some(&key(3, 3))), to(1, 1));
        assert_eq!(at(&m, Move::Right, Some(&key(3, 3))), to(4, 0));
        assert_eq!(at(&m, Move::Left, Some(&key(1, 1))), to(0, 1));
        // at the edge: stays
        assert_eq!(at(&m, Move::Right, Some(&key(4, 0))), to(4, 0));
        assert_eq!(at(&m, Move::Left, Some(&key(0, 2))), to(0, 2));
        // up / down clamp
        assert_eq!(at(&m, Move::Down, Some(&key(0, 0))), to(0, 1));
        assert_eq!(at(&m, Move::Down, Some(&key(0, 2))), to(0, 2));
        assert_eq!(at(&m, Move::Up, Some(&key(3, 0))), to(3, 0));
        assert_eq!(at(&m, Move::Up, Some(&key(3, 2))), to(3, 1));
        // home / end of the lane
        assert_eq!(at(&m, Move::Home, Some(&key(3, 2))), to(3, 0));
        assert_eq!(at(&m, Move::End, Some(&key(3, 1))), to(3, 3));
        // Tab = reading order, lane by lane; Shift-Tab the reverse; the ends leave
        let order: Vec<Cursor> = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (3, 0), (3, 1), (3, 2), (3, 3), (4, 0)].into_iter().map(|(l, r)| key(l, r)).collect();
        let mut cur = order[0].clone();
        for want in &order[1..] {
            cur = match at(&m, Move::Next, Some(&cur)) {
                Moved::To(k) => k,
                Moved::Leave => panic!("left early at {cur:?}"),
            };
            assert_eq!(&cur, want);
        }
        assert_eq!(at(&m, Move::Next, Some(&cur)), Moved::Leave);
        for want in order.iter().rev().skip(1) {
            cur = match at(&m, Move::Prev, Some(&cur)) {
                Moved::To(k) => k,
                Moved::Leave => panic!("left early at {cur:?}"),
            };
            assert_eq!(&cur, want);
        }
        assert_eq!(at(&m, Move::Prev, Some(&cur)), Moved::Leave);
        // no cursor, or a card that left the board: the first card (Shift-Tab: the last)
        assert_eq!(at(&m, Move::Down, None), to(0, 0));
        assert_eq!(at(&m, Move::Next, Some(&Cursor::Worker(99))), to(0, 0));
        assert_eq!(at(&m, Move::Prev, None), to(4, 0));
        // nothing on the board: the keyboard has nowhere to go
        for mv in [Move::Left, Move::Right, Move::Up, Move::Down, Move::Home, Move::End, Move::Next, Move::Prev] {
            assert_eq!(at(&Model::default(), mv, None), Moved::Leave);
        }
        // a lone card: every move stays on it, Tab leaves
        let one = raw([0, 0, 0, 0, 1]);
        for mv in [Move::Left, Move::Right, Move::Up, Move::Down, Move::Home, Move::End] {
            assert_eq!(at(&one, mv, Some(&key(4, 0))), to(4, 0), "{mv:?}");
        }
        assert_eq!(at(&one, Move::Next, Some(&key(4, 0))), Moved::Leave);
        // workers and items are told apart by their key, not by the name
        let (ws, lines, items) = scene();
        let m = Model::build(&ws, &lines, &items, &[], 0, false);
        assert_eq!(m.locate(&Cursor::Worker(4)), Some((2, 0)));
        assert_eq!(m.locate(&Cursor::Item("i8".into())), Some((0, 2)));
        assert_eq!(m.locate(&Cursor::Item("r01".into())), None);
        assert_eq!(at(&m, Move::Right, Some(&Cursor::Worker(1))), Moved::To(Cursor::Worker(4)));
        assert_eq!(at(&m, Move::Left, Some(&Cursor::Worker(1))), Moved::To(Cursor::Item("i3".into())));
    }

    #[test]
    fn scroll_keeps_cursor_visible() {
        let area = Rect::new(0, 0, 80, 22);
        for n in [30usize, 60] {
            let m = raw([0, n, 0, 0, 0]);
            let mut sc = Scroll::default();
            let mut cur = key(1, 0);
            let seen = |sc: &Scroll, cur: &Cursor| {
                let a = arrange(area, &m, sc);
                let v = &a.lanes[1];
                let row = m.locate(cur).unwrap().1;
                assert!(v.cards.iter().any(|p| p.row == row), "n={n}: card {row} off screen at scroll {} ({} slots)", v.scroll, v.slots);
                // the markers say exactly how many are hidden
                assert_eq!(v.above(), v.scroll);
                assert_eq!(v.below(), n - v.scroll - v.cards.len());
            };
            reveal(area, &m, &mut sc, &cur);
            seen(&sc, &cur);
            // all the way down, then all the way up, one key at a time
            for _ in 1..n {
                cur = match m.step(Some(&cur), Move::Down) {
                    Moved::To(k) => k,
                    Moved::Leave => unreachable!(),
                };
                reveal(area, &m, &mut sc, &cur);
                seen(&sc, &cur);
            }
            assert_eq!(cur, key(1, n - 1));
            let last = arrange(area, &m, &sc);
            assert_eq!((last.lanes[1].below(), last.lanes[1].scroll), (0, n - 19));
            for _ in 1..n {
                cur = match m.step(Some(&cur), Move::Up) {
                    Moved::To(k) => k,
                    Moved::Leave => unreachable!(),
                };
                reveal(area, &m, &mut sc, &cur);
                seen(&sc, &cur);
            }
            assert_eq!((cur.clone(), sc.of(Lane::Working)), (key(1, 0), 0));
            // End / Home jump and still show it
            for mv in [Move::End, Move::Home, Move::End] {
                if let Moved::To(k) = m.step(Some(&cur), mv) {
                    cur = k;
                }
                reveal(area, &m, &mut sc, &cur);
                seen(&sc, &cur);
            }
        }
        // the cursor in a scrolled band too, and across lanes: moving right does not touch another lane's offset
        let m = raw([0, 40, 0, 40, 0]);
        let area = Rect::new(0, 0, 60, 20);
        let (mut sc, mut cur) = (Scroll::default(), key(1, 39));
        reveal(area, &m, &mut sc, &cur);
        let keep = sc.of(Lane::Working);
        assert!(keep > 0);
        cur = match m.step(Some(&cur), Move::Right) {
            Moved::To(k) => k,
            Moved::Leave => unreachable!(),
        };
        reveal(area, &m, &mut sc, &cur);
        assert_eq!(sc.of(Lane::Working), keep);
        assert!(arrange(area, &m, &sc).lanes[3].cards.iter().any(|p| p.row == m.locate(&cur).unwrap().1));
        // the wheel scrolls 3 rows and stops at both ends
        let m = raw([0, 30, 0, 0, 0]);
        let area = Rect::new(0, 0, 80, 22);
        let mut sc = Scroll::default();
        wheel(area, &m, &mut sc, Lane::Working, 3);
        assert_eq!(sc.of(Lane::Working), 3);
        wheel(area, &m, &mut sc, Lane::Working, -9);
        assert_eq!(sc.of(Lane::Working), 0);
        wheel(area, &m, &mut sc, Lane::Working, 300);
        assert_eq!(sc.of(Lane::Working), 11);
        wheel(area, &m, &mut sc, Lane::Idle, 3);
        assert_eq!(sc.of(Lane::Idle), 0);
    }

    #[test]
    fn markers_and_hits() {
        let m = raw([0, 30, 0, 0, 0]);
        let area = Rect::new(0, 0, 80, 22);
        let sc = Scroll([0, 5, 0, 0, 0]);
        let (buf, a) = window(80, 24, &m, &sc, None);
        let text = dump(&buf);
        let lane = a.lanes[1].rect;
        let top: String = (lane.x..lane.x + lane.width).map(|x| buf[(x, lane.y)].symbol().to_string()).collect();
        let bottom: String = (lane.x..lane.x + lane.width).map(|x| buf[(x, lane.y + lane.height - 1)].symbol().to_string()).collect();
        assert!(top.contains("▲ 5") && bottom.contains("▼ 6"), "{top} / {bottom}\n{text}");
        assert!(text.contains("c1_5") && !text.contains("c1_4 ") && text.contains("c1_23"));
        // a click on a card finds it; on the lane border or between lanes it does not
        let a = arrange(area, &m, &sc);
        let p = &a.lanes[1].cards[2];
        assert_eq!(a.hit(&m, p.rect.x + 3, p.rect.y), Hit::Card(key(1, 7)));
        assert_eq!(a.hit(&m, a.lanes[1].rect.x, 5), Hit::Lane(Lane::Working));
        assert_eq!(a.hit(&m, a.lanes[0].rect.x + a.lanes[0].rect.width, 5), Hit::None);
        assert_eq!(a.hit(&m, 500, 500), Hit::None);
    }

    // ---- text ------------------------------------------------------------------------------------------------------

    #[test]
    fn truncation() {
        let w = |s: &str| s.width();
        assert_eq!(fit("hello", 5), "hello");
        assert_eq!(fit("hello world", 8), "hello w…");
        assert_eq!(fit("hello", 1), "…");
        assert_eq!(fit("hello", 0), "");
        // wide chars (2 cells) are cut between glyphs, never in half; the result is never wider than asked
        assert_eq!(fit("日本語のテキスト", 7), "日本語…");
        assert_eq!(fit("日本語のテキスト", 6), "日本…");
        assert_eq!(fit("日本語", 6), "日本語");
        assert_eq!(fit("日本語", 5), "日本…");
        assert_eq!(fit("a日本", 3), "a…");
        // a combining mark stays with its base
        assert_eq!(fit("e\u{301}e\u{301}e\u{301}x", 3), "e\u{301}e\u{301}…");
        assert_eq!(fit("e\u{301}e\u{301}e\u{301}", 3), "e\u{301}e\u{301}e\u{301}");
        // emoji, a joined family (zero-width joiners), a flag, a heart with a variation selector
        for s in ["🚀 launch the thing", "👨\u{200d}👩\u{200d}👧 family", "🇻🇳🇻🇳 flags", "❤\u{fe0f} love", "ok ✅ done ✅ done ✅ done"] {
            for width in 0..=24usize {
                let t = fit(s, width);
                assert!(w(&t) <= width, "{s:?} in {width}: {t:?} is {} wide", w(&t));
                if let Some(body) = t.strip_suffix('…').filter(|_| t != s) {
                    assert!(s.starts_with(body));
                    assert!(!body.ends_with('\u{200d}'), "cut on a joiner: {t:?}");
                    let next = s[body.len()..].chars().next().unwrap();
                    assert_ne!(UnicodeWidthChar::width(next), Some(0), "cut before a mark that belongs to the glyph: {t:?}");
                }
            }
        }
        // control characters become blanks
        assert_eq!(fit("a\tb\nc", 9), "a b c");

        // drawn: wide, emoji and combining text in names, lines and due never leaves its card or lane
        let mut ws = vec![];
        for (i, name) in ["日本語の名前です", "🚀rocket🚀", "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}", "👨\u{200d}👩\u{200d}👧👨\u{200d}👩\u{200d}👧👨\u{200d}👩\u{200d}👧"].into_iter().enumerate() {
            ws.push(worker(i as u32 + 1, name, "busy", 5_000));
        }
        let lines: Vec<String> = ["日本語日本語日本語日本語日本語", "🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀", "plain ascii line that is far too long", "❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}"].map(String::from).to_vec();
        let items = vec![ItemCard::new("日本", "ask", "予定を確認する予定を確認する", "12-19", false), ItemCard::new("i😀", "wait", "😀😀😀😀😀😀😀😀😀😀", "17:00", true)];
        let m = Model::build(&ws, &lines, &items, &[], 0, false);
        for (width, height) in [(80, 24), (79, 12), (120, 40), (60, 20), (200, 50)] {
            let (buf, a) = window(width, height, &m, &Scroll::default(), Some(&Cursor::Worker(1)));
            for v in &a.lanes {
                for p in &v.cards {
                    for y in p.rect.y..p.rect.y + p.rect.height {
                        // the cells right of the card (a border, a gap or the window edge) were not written over
                        let edge = p.rect.x + p.rect.width;
                        if a.geometry == Geometry::Lanes && edge < buf.area.width {
                            let s = buf[(edge, y)].symbol();
                            assert!(s == "│" || s == " ", "{width}x{height}: wide glyph spilled into {s:?} at ({edge},{y})\n{}", dump(&buf));
                        }
                    }
                }
                if a.geometry == Geometry::Lanes {
                    // the panel borders stand where the arranger put them on every row
                    for y in v.rect.y + 1..v.rect.y + v.rect.height - 1 {
                        for x in [v.rect.x, v.rect.x + v.rect.width - 1] {
                            assert_eq!(buf[(x, y)].symbol(), "│", "{width}x{height}: border broken at ({x},{y})\n{}", dump(&buf));
                        }
                    }
                }
            }
            for line in dump(&buf).lines() {
                assert!(w(line) <= width as usize, "{width}x{height}: line wider than the window: {line:?}");
            }
        }
    }

    // ---- drawing ---------------------------------------------------------------------------------------------------

    #[test]
    fn render_snapshots() {
        let m = scene_model();
        let sel = Cursor::Worker(1);
        for (w, h, name) in [(80, 24, "dashboard_80x24"), (120, 40, "dashboard_120x40"), (200, 50, "dashboard_200x50"), (60, 20, "dashboard_60x20_bands")] {
            let (buf, _) = window(w, h, &m, &Scroll::default(), Some(&sel));
            insta::assert_snapshot!(name, dump(&buf));
        }
        // nothing at all: five empty lanes, the Items lane says "none open"
        let (buf, _) = window(80, 24, &Model::default(), &Scroll::default(), None);
        insta::assert_snapshot!("dashboard_empty", dump(&buf));
        // the legacy line and an unreadable items file
        let (ws, lines, items) = scene();
        let m2 = Model::build(&ws, &lines, &items, &[], 4, false);
        let (buf, _) = window(80, 24, &m2, &Scroll::default(), None);
        insta::assert_snapshot!("dashboard_legacy_rows", dump(&buf));
        let m3 = Model::build(&ws[..2], &lines, &[], &[], 2, true);
        let (buf, _) = window(80, 24, &m3, &Scroll::default(), None);
        insta::assert_snapshot!("dashboard_items_unreadable", dump(&buf));
        // a busy lane: 1-row cards, scrolled, with the hidden counts on the borders
        let many: Vec<Worker> = (0..40).map(|i| worker(i, &format!("w{i:02}"), "busy", 1000 * i as u64)).collect();
        let mm = Model::build(&many, &[], &items, &[], 0, false);
        let sc = Scroll([0, 7, 0, 0, 0]);
        let (buf, _) = window(80, 24, &mm, &sc, Some(&Cursor::Worker(10)));
        insta::assert_snapshot!("dashboard_80x24_scrolled", dump(&buf));
        // too small: one line, nothing else
        let (buf, _) = window(30, 8, &m, &Scroll::default(), None);
        insta::assert_snapshot!("dashboard_too_small", dump(&buf));
        // a 300 column window: lanes of 26, the dialog title is cut late
        let (buf, _) = window(300, 40, &m, &Scroll::default(), Some(&Cursor::Worker(4)));
        insta::assert_snapshot!("dashboard_300x40", dump(&buf));
    }

    /// The colours stay in the 16 of every terminal, and what the plan says is drawn how it says.
    #[test]
    fn render_16color_styles() {
        let (ws, lines, mut items) = scene();
        items[0].overdue = true;
        let m = Model::build(&ws, &lines, &items, &[], 0, false);
        let find = |buf: &Buffer, needle: &str| -> Vec<(u16, u16)> {
            let mut out = vec![];
            for y in 0..buf.area.height {
                let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                let line = row.concat();
                if let Some(at) = line.find(needle) {
                    out.push((line[..at].chars().count() as u16, y));
                }
            }
            out
        };

        let (buf, a) = window(120, 40, &m, &Scroll::default(), Some(&Cursor::Worker(1)));
        // only the 16 named colours (or the terminal's own)
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                for c in [buf[(x, y)].fg, buf[(x, y)].bg] {
                    assert!(!matches!(c, Color::Rgb(..) | Color::Indexed(_)), "({x},{y}) uses {c:?}");
                }
            }
        }
        // the selected card: heavy border and its first row reversed, edge to edge; no other card is reversed
        let r = a.lanes[1].cards[0].rect;
        assert!((r.x + 1..r.x + r.width - 1).all(|x| buf[(x, r.y + 1)].modifier.contains(Modifier::REVERSED)));
        assert_eq!(buf[(r.x, r.y)].symbol(), "┏");
        let reversed = (0..40).flat_map(|y| (0..120).map(move |x| (x, y))).filter(|&(x, y)| buf[(x, y)].modifier.contains(Modifier::REVERSED)).count();
        assert_eq!(reversed as u16, r.width - 2, "only the selected row");
        assert!(!buf[(r.x + 1, r.y + 2)].modifier.contains(Modifier::REVERSED), "row 2 is not reversed");
        // the board without the keyboard: the cursor is marked (heavy, bold border) but nothing is reversed
        let mut idle = Buffer::empty(buf.area);
        render(&mut idle, &a, &m, Some(&Cursor::Worker(1)), false);
        assert!((0..40).all(|y| (0..120).all(|x| !idle[(x, y)].modifier.contains(Modifier::REVERSED))));
        assert_eq!(idle[(r.x, r.y)].symbol(), "┏");
        assert!(idle[(r.x, r.y)].modifier.contains(Modifier::BOLD));
        // an overdue due is red and bold; a due on time is not
        let i3 = a.lanes[0].cards[0].rect;
        let due = (i3.x..i3.x + i3.width).find(|&x| buf[(x, i3.y + 1)].symbol() == "0" && buf[(x - 4, i3.y + 1)].symbol() == "1").map(|x| x - 4).expect("due 17:00 on row 1");
        for x in due..due + 5 {
            let c = &buf[(x, i3.y + 1)];
            assert_eq!((c.fg, c.modifier.contains(Modifier::BOLD)), (Color::Red, true), "overdue due at {x}");
        }
        let i8 = a.lanes[0].cards[2].rect;
        assert!((i8.x..i8.x + i8.width).all(|x| buf[(x, i8.y + 1)].fg != Color::Red || buf[(x, i8.y + 1)].symbol() == " "), "an item that is not overdue has no red");
        // lane dots, glyph colours
        for (i, lane) in Lane::ALL.iter().enumerate() {
            let r = a.lanes[i].rect;
            assert_eq!((buf[(r.x + 1, r.y + 1)].symbol(), buf[(r.x + 1, r.y + 1)].fg), ("●", lane.color()), "{lane:?}");
        }
        let dlg = a.lanes[2].cards[0].rect;
        assert_eq!((buf[(dlg.x + 1, dlg.y + 1)].symbol(), buf[(dlg.x + 1, dlg.y + 1)].fg), ("!", Color::Red));
        let bad = a.lanes[2].cards[1].rect;
        assert_eq!((buf[(bad.x + 1, bad.y + 1)].symbol(), buf[(bad.x + 1, bad.y + 1)].fg), ("✗", Color::Red));
        // the Done lane is quiet: dim card, dim header name; the Needs-you dialog title is not dim
        let fin = a.lanes[4].cards[0].rect;
        assert!(buf[(fin.x + 1, fin.y + 1)].modifier.contains(Modifier::DIM) && buf[(fin.x + 3, fin.y + 1)].modifier.contains(Modifier::DIM));
        assert!(!buf[(dlg.x + 1, dlg.y + 2)].modifier.contains(Modifier::DIM), "the dialog title is the point of the card");
        let r01 = a.lanes[1].cards[0].rect;
        assert!(buf[(r01.x + 1, r01.y + 2)].modifier.contains(Modifier::DIM), "a last output line is quiet");

        // the dialog title is shown (here whole: lanes of 59 cells)
        let mut wide = Buffer::empty(Rect::new(0, 0, 300, 40));
        render(&mut wide, &arrange(Rect::new(0, 0, 300, 40), &m, &Scroll::default()), &m, None, true);
        assert!(!find(&wide, "Is this a project you created or one you trust?").is_empty(), "{}", dump(&wide));
        // and cut with an ellipsis where it does not fit
        let (narrow, _) = window(120, 40, &m, &Scroll::default(), None);
        assert!(dump(&narrow).contains("Is this a …"), "{}", dump(&narrow));
    }

    #[test]
    fn row_1_drops_the_word_then_the_due_never_the_id() {
        let it = |name: &str| Card::item(&ItemCard::new(name, "ask", "t", "17:00", false));
        let r = |c: &Card, card_w: u16| row1(c, card_w, card_w - 2);
        // wide enough: id, word, due
        assert_eq!(r(&it("i3"), 16), ("i3 you".into(), "17:00".into()));
        // under 16 cells there is no word
        assert_eq!(r(&it("i3"), 15), ("i3".into(), "17:00".into()));
        // too narrow for the due: it goes, the id stays
        assert_eq!(r(&it("i3"), 6), ("i3".into(), String::new()));
        // an id longer than the card is cut, not dropped
        assert_eq!(r(&it("item-1234567"), 8), ("item-…".into(), String::new()));
        // a worker keeps its time while the name keeps 3 cells, then loses the time
        let w = Card::worker(&worker(1, "reviewer", "busy", 12_000), "x");
        assert_eq!(r(&w, 15), ("reviewer".into(), "12s".into()));
        assert_eq!(r(&w, 11), ("revi…".into(), "12s".into()));
        assert_eq!(r(&w, 8), ("revie…".into(), String::new()));
    }

    // ---- cards of workers stopped with a summary ---------------------------------------------------------------------

    #[test]
    fn an_ended_worker_is_a_done_card_with_the_first_line_of_its_summary_and_the_cursor_walks_through_it() {
        let ws = vec![worker(1, "ana", "idle", 5_000), Worker { id: 2, name: "fin".into(), dead: true, exit_status: Some(0), ended_ms: Some(30_000), quiet_ms: 30_000, ..Worker::default() }];
        let ended = vec![
            EndedCard { name: "api".into(), age_ms: 90_000, summary: "Fixed the parser.\nAll 12 tests pass.".into() },
            EndedCard { name: "web".into(), age_ms: 10_000, summary: "Shipped it.".into() },
        ];
        let m = Model::build(&ws, &["".into(), "".into()], &[], &ended, 0, false);
        let done: Vec<(&str, &str, &str, char)> = m.cards(Lane::Done).iter().map(|c| (c.name.as_str(), c.line2.as_str(), c.right.as_str(), c.glyph)).collect();
        assert_eq!(done, [("web", "Shipped it.", "10s", '✓'), ("fin", "ended (status 0)", "30s", '✓'), ("api", "Fixed the parser.", "1m", '✓')]);
        assert_eq!(m.cards(Lane::Done)[0].key, Cursor::Ended("web".into()));
        assert_eq!(m.cards(Lane::Done)[0].glyph_color, Color::Green);
        assert_eq!(m.done_hidden, 0);
        // Down inside Done and Tab out of Idle reach the record cards like any others
        assert_eq!(m.step(Some(&Cursor::Worker(2)), Move::Down), Moved::To(Cursor::Ended("api".into())));
        assert_eq!(m.step(Some(&Cursor::Worker(1)), Move::Next), Moved::To(Cursor::Ended("web".into())));
        assert_eq!(m.locate(&Cursor::Ended("api".into())), Some((4, 2)));
        // twelve records: ten shown, the count that is not says so
        let many: Vec<EndedCard> = (0..12).map(|i| EndedCard { name: format!("r{i}"), age_ms: i * 1000, summary: "s".into() }).collect();
        let m = Model::build(&[], &[], &[], &many, 0, false);
        assert_eq!((m.cards(Lane::Done).len(), m.done_hidden), (10, 2));
    }
}
