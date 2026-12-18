//! The state dot of a session (status bar, pane headers, cards): one mapping from state to glyph and colour, and the animation.
//!
//! Colours are mid-tones picked to read on both a black and a white background (WCAG contrast of at least 3:1 on each; the tests below hold them to it):
//! the bar and the selected card are reverse video, so the dot lands on the terminal's own foreground colour, which is black on a light theme and
//! white on a dark one, and the plain rows land on the opposite. A 16-colour terminal has no such mid-tones (its palette is the user's), so there
//! only the colours that pass keep a hue and the others fall back to the terminal's own text colour (the glyph shape still tells the state).
//!
//! Colour goes on the glyph only. The status bar and the selected card are drawn in reverse video, where the terminal swaps the two colours of a
//! cell: a state colour set as the foreground there would paint the whole cell as a block, so `style` sets it as the background of a reversed
//! cell (which the terminal shows as the glyph's colour) and as the foreground of any other.
//!
//! Busy runs a braille spinner, a dialog (the session needs the user) blinks, everything else is still. Every frame is one cell wide, so
//! nothing next to a dot moves. The frame comes from a clock the window advances on its 100 ms tick, and only while a dot is animated.
use crate::caps::Depth;
use crate::render;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use std::time::Duration;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Busy,
    Idle,
    /// trust / dialog / permission / held: the session waits for the user
    Dialog,
    Dead,
    /// ended with status 0 or stopped on purpose (cards)
    Done,
    /// starting, or no claude yet
    Other,
}

impl State {
    pub fn of(ui: &str, dead: bool, done: bool) -> State {
        if dead {
            return if done { State::Done } else { State::Dead };
        }
        match ui {
            "busy" => State::Busy,
            "idle" => State::Idle,
            "trust" | "dialog" | "permission" | "held" => State::Dialog,
            _ => State::Other,
        }
    }

    pub fn animated(self) -> bool {
        matches!(self, State::Busy | State::Dialog)
    }

    /// The state's colour as a 256-colour index (an amber, a green, a crimson and a grey, all between 3:1 and 5.5:1 against black and against white).
    fn index(self) -> u8 {
        match self {
            State::Busy => 130,
            State::Idle | State::Done => 28,
            State::Dialog | State::Dead => 161,
            State::Other => 243,
        }
    }

    /// Never RGB, whatever the depth: the chrome stays out of 24-bit colour (colors.rs chrome_has_no_hard_coded_rgb), and every terminal that has
    /// true colour has the 256-colour cube. None: the terminal's own text colour (a 16-colour terminal, for the states with no readable named colour).
    fn color(self, depth: Depth) -> Option<Color> {
        match depth {
            Depth::True | Depth::C256 => Some(Color::Indexed(self.index())),
            Depth::C16 => match self {
                State::Busy => Some(Color::Magenta),
                State::Dialog | State::Dead => Some(Color::Red),
                State::Other => Some(Color::DarkGray),
                State::Idle | State::Done => None,
            },
        }
    }
}

/// How the dot is drawn: the clock's frame, and the terminal's wishes (NO_COLOR, reduced motion, colour depth).
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub frame: u64,
    pub motion: bool,
    pub color: bool,
    pub depth: Depth,
}

pub const FRAME_MS: u64 = 100;
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
/// the dialog's blink: this many frames lit, then as many dimmed (0.5 s each)
const BLINK_FRAMES: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dot {
    pub glyph: char,
    /// None: the terminal's own colour (NO_COLOR, or the dimmed half of a blink)
    pub color: Option<Color>,
    pub mods: Modifier,
}

pub fn dot(s: State, a: Anim) -> Dot {
    let (glyph, lit) = match s {
        State::Busy if a.motion => (SPINNER[(a.frame % SPINNER.len() as u64) as usize], true),
        State::Busy => ('●', true),
        State::Idle => ('○', true),
        State::Dialog => ('!', !a.motion || a.frame / BLINK_FRAMES % 2 == 0),
        State::Dead => ('✗', true),
        State::Done => ('✓', true),
        State::Other => ('◌', true),
    };
    // dimmed half of a blink: the glyph stays, only its colour and weight go
    let mods = if lit { Modifier::BOLD } else { Modifier::DIM };
    Dot { glyph, color: if lit && a.color { s.color(a.depth) } else { None }, mods }
}

/// `base` with the dot's colour on the glyph and no background block, whether `base` is reverse video or not.
pub fn style(base: Style, d: &Dot) -> Style {
    let mut st = base.remove_modifier(Modifier::DIM | Modifier::BOLD).add_modifier(d.mods);
    if let Some(c) = d.color {
        let reversed = base.add_modifier.contains(Modifier::REVERSED) && !base.sub_modifier.contains(Modifier::REVERSED);
        st = if reversed { st.bg(c) } else { st.fg(c) };
    }
    st
}

/// The dot at (x, y); returns the next x.
pub fn put(buf: &mut Buffer, x: u16, y: u16, max_x: u16, base: Style, d: &Dot) -> u16 {
    render::put(buf, x, y, max_x, d.glyph.encode_utf8(&mut [0; 4]), style(base, d))
}

/// A session in the status bar.
pub struct Tab<'a> {
    pub name: &'a str,
    /// "(dead)", "(trust)": drawn right after the name
    pub extra: String,
    pub state: State,
    pub focused: bool,
}

impl Tab<'_> {
    /// Cells drawn: the opening mark or space, the dot, the text, the closing mark or space.
    fn width(&self) -> u16 {
        let text: usize = self.name.chars().chain(self.extra.chars()).map(|c| c.width().unwrap_or(0)).sum(); // as render::put counts
        (3 + text).min(u16::MAX as usize) as u16
    }
}

/// How many of `tabs` are drawn from `x` to `max_x`: the ones that fit whole, counting the blank cell that ends each (so a gap stays before whatever
/// is right of `max_x`). A name is never cut in the middle; only when not even the first fits, it is drawn as far as it goes.
fn shown(x: u16, max_x: u16, tabs: &[Tab]) -> usize {
    let mut end = x;
    for (n, t) in tabs.iter().enumerate() {
        end = end.saturating_add(t.width());
        if end > max_x && n > 0 {
            return n;
        }
    }
    tabs.len()
}

/// Where each tab of `tabs` is drawn: (x0, x1) of its cells; a tab that is left out (it does not fit whole) has none. Clicks are tested by this.
pub fn tab_spans(mut x: u16, max_x: u16, tabs: &[Tab]) -> Vec<(u16, u16)> {
    let shown = shown(x, max_x, tabs);
    tabs.iter()
        .enumerate()
        .map(|(n, t)| {
            let x0 = x.min(max_x);
            if n < shown {
                x = x.saturating_add(t.width());
            }
            (x0, x.min(max_x))
        })
        .collect()
}

/// The status bar's session list: ` ●name ` for each, `[●name]` for the focused one; the ones that do not fit whole are left out. Returns the next x.
pub fn tabs(buf: &mut Buffer, mut x: u16, y: u16, max_x: u16, bar: Style, tabs: &[Tab], a: Anim) -> u16 {
    for t in &tabs[..shown(x, max_x, tabs)] {
        let name = if t.focused { bar.add_modifier(Modifier::BOLD) } else { bar };
        x = render::put(buf, x, y, max_x, if t.focused { "[" } else { " " }, bar);
        x = put(buf, x, y, max_x, bar, &dot(t.state, a));
        x = render::put(buf, x, y, max_x, &format!("{}{}", t.name, t.extra), name);
        x = render::put(buf, x, y, max_x, if t.focused { "]" } else { " " }, bar);
    }
    x
}

/// Whether any of these dots moves: the window redraws on its timer only then.
pub fn animated(states: impl IntoIterator<Item = State>, motion: bool) -> bool {
    motion && states.into_iter().any(State::animated)
}

/// The animation clock: frames of FRAME_MS since the window started.
#[derive(Default)]
pub struct Clock {
    pub frame: u64,
}

impl Clock {
    /// A timer tick at `elapsed` since the start. True when the screen must be drawn again: a dot is animated and the frame changed.
    /// With nothing animated the clock stands still and the window draws nothing for it.
    pub fn tick(&mut self, elapsed: Duration, animated: bool) -> bool {
        let f = elapsed.as_millis() as u64 / FRAME_MS;
        animated && std::mem::replace(&mut self.frame, f) != f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps;
    use ratatui::buffer::Cell;
    use ratatui::layout::Rect;
    use unicode_width::UnicodeWidthChar;

    const ALL: [State; 6] = [State::Busy, State::Idle, State::Dialog, State::Dead, State::Done, State::Other];
    const A0: Anim = Anim { frame: 0, motion: true, color: true, depth: Depth::True };
    const DEPTHS: [Depth; 3] = [Depth::True, Depth::C256, Depth::C16];

    fn bar() -> Style {
        Style::default().add_modifier(Modifier::REVERSED)
    }

    /// (glyph colour, background) as the terminal shows the cell: reverse video swaps the two.
    fn shown(c: &Cell) -> (Color, Color) {
        if c.modifier.contains(Modifier::REVERSED) { (c.bg, c.fg) } else { (c.fg, c.bg) }
    }

    fn row(w: u16) -> Buffer {
        Buffer::empty(Rect { x: 0, y: 0, width: w, height: 1 })
    }

    fn text(b: &Buffer) -> String {
        (0..b.area.width).map(|x| b[(x, 0)].symbol().to_string()).collect()
    }

    /// sRGB of a colour as the terminal shows it; Reset is the theme's own `default`.
    fn rgb(c: Color, default: (u8, u8, u8)) -> (u8, u8, u8) {
        match c {
            Color::Reset => default,
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Indexed(i) => caps::idx_to_rgb(i),
            named => caps::idx_to_rgb((0..16).find(|i| caps::named(*i) == named).unwrap_or_else(|| panic!("{named:?} is not a named colour"))),
        }
    }

    /// WCAG 2.x relative luminance and contrast ratio.
    fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
        let lin = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The glyph colour and the background of a drawn cell on a terminal whose default colours are (fg, bg): reverse video swaps the two.
    fn seen(c: &Cell, fg: (u8, u8, u8), bg: (u8, u8, u8)) -> ((u8, u8, u8), (u8, u8, u8)) {
        let (f, b) = (rgb(c.fg, fg), rgb(c.bg, bg));
        if c.modifier.contains(Modifier::REVERSED) { (b, f) } else { (f, b) }
    }

    const BLACK: (u8, u8, u8) = (0, 0, 0);
    const WHITE: (u8, u8, u8) = (255, 255, 255);

    /// Every way a dot is placed: the status bar and the selected card (reverse video), the focused header (reverse + bold), the other cards and
    /// the unfocused header (the terminal's own colours, the header dimmed).
    fn places() -> [(&'static str, Style); 5] {
        [
            ("status bar", bar()),
            ("selected card", Style::default().add_modifier(Modifier::REVERSED)),
            ("focused header", Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)),
            ("plain card", Style::default()),
            ("unfocused header", Style::default().add_modifier(Modifier::DIM)),
        ]
    }

    #[test]
    fn every_state_has_its_colour_at_every_depth_and_dead_is_not_idle() {
        for s in ALL {
            assert_eq!(dot(s, A0).color, s.color(Depth::True), "{s:?}");
            assert!(matches!(dot(s, A0).color, Some(Color::Indexed(16..))), "{s:?}: the 256-colour cube, never RGB and never a theme colour");
            assert_eq!(s.color(Depth::True), s.color(Depth::C256), "{s:?}");
            assert_eq!(dot(s, Anim { color: false, ..A0 }).color, None, "NO_COLOR: no colour at any depth");
        }
        for d in [Depth::True, Depth::C256] {
            let c = |s: State| s.color(d);
            assert_ne!(c(State::Busy), c(State::Idle), "busy and idle differ");
            assert_ne!(c(State::Idle), c(State::Dialog), "idle and dialog differ");
            assert_ne!(c(State::Idle), c(State::Other), "idle and starting differ");
            assert_eq!(c(State::Dialog), c(State::Dead), "both ask for the user");
            assert_eq!(c(State::Idle), c(State::Done));
        }
    }

    #[test]
    fn every_dot_has_at_least_3_to_1_contrast_on_black_white_and_the_selected_card() {
        // Terminal default (fg, bg): a dark theme, a light theme; the bar and the selected card are reverse video, so on a dark theme they are white,
        // on a light theme black. Reading it the other way round, the dot meets black and white in either theme, in a bar and in a plain row.
        let themes = [("dark", WHITE, BLACK), ("light", BLACK, WHITE)];
        for depth in DEPTHS {
            for s in ALL {
                for frame in [0, 1, 4, 9] {
                    let d = dot(s, Anim { frame, depth, ..A0 });
                    if d.mods.contains(Modifier::DIM) {
                        continue; // the off half of a dialog's blink: the terminal's own text colour, dimmed
                    }
                    let Some(_) = d.color else {
                        assert!(depth == Depth::C16 && matches!(s, State::Idle | State::Done), "{s:?} at {depth:?} has a colour");
                        continue;
                    };
                    for (place, base) in places() {
                        for (theme, fg, bg) in themes {
                            let mut b = row(3);
                            let a = b.area;
                            render::fill(&mut b, a, base);
                            put(&mut b, 1, 0, 3, base, &d);
                            let (glyph, behind) = seen(&b[(1, 0)], fg, bg);
                            let ratio = contrast(glyph, behind);
                            assert!(ratio >= 3.0, "{s:?} {depth:?} in the {place} on a {theme} theme: {glyph:?} on {behind:?} is {ratio:.2}:1");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_true_and_256_palettes_also_hold_on_soft_themes() {
        // themes that are not pure black and white: a near-black on light grey, light grey on near-black
        for depth in [Depth::True, Depth::C256] {
            for s in ALL {
                let d = dot(s, Anim { depth, ..A0 });
                for (place, base) in places() {
                    for (fg, bg) in [((229, 229, 229), (30, 30, 30)), ((30, 30, 30), (229, 229, 229))] {
                        let mut b = row(3);
                        let a = b.area;
                        render::fill(&mut b, a, base);
                        put(&mut b, 1, 0, 3, base, &d);
                        let (glyph, behind) = seen(&b[(1, 0)], fg, bg);
                        assert!(contrast(glyph, behind) >= 3.0, "{s:?} {depth:?} in the {place}: {glyph:?} on {behind:?} is {:.2}:1", contrast(glyph, behind));
                    }
                }
            }
        }
    }

    #[test]
    fn the_contrast_check_can_fail() {
        // the old palette: yellow busy on a white bar, green idle and grey starting on a white selected card
        let weak = [(State::Busy, Color::Yellow), (State::Idle, Color::Green), (State::Other, Color::Gray)];
        for (s, c) in weak {
            let mut b = row(3);
            let a = b.area;
            render::fill(&mut b, a, bar());
            let mut d = dot(s, Anim { depth: Depth::C16, ..A0 });
            d.color = Some(c);
            put(&mut b, 1, 0, 3, bar(), &d);
            let (glyph, behind) = seen(&b[(1, 0)], WHITE, BLACK); // dark theme: the bar is white
            assert!(contrast(glyph, behind) < 3.0, "{s:?}: {:.2}", contrast(glyph, behind));
        }
        assert!((contrast(BLACK, WHITE) - 21.0).abs() < 1e-9);
    }

    #[test]
    fn the_dot_is_a_coloured_glyph_on_the_bars_own_background_never_a_block() {
        // the bug: the colour went to the foreground of a reverse-video cell, which the terminal shows as the cell's background
        for s in ALL {
            for (base, reversed) in [(bar(), true), (Style::default(), false), (Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD), true), (Style::default().add_modifier(Modifier::DIM), false)] {
                let mut b = row(3);
                let a = b.area;
                render::fill(&mut b, a, base);
                put(&mut b, 1, 0, 3, base, &dot(s, A0));
                let (neighbour, cell) = (&b[(0, 0)], &b[(1, 0)]);
                let (nfg, nbg) = shown(neighbour);
                let (fg, bg) = shown(cell);
                assert_eq!(bg, nbg, "{s:?} reversed={reversed}: the dot cell shows the bar's own background");
                assert_eq!(fg, s.color(A0.depth).unwrap(), "{s:?} reversed={reversed}: the glyph has the state colour");
                assert_ne!(fg, nfg, "{s:?}: and differs from the bar's text");
                assert_eq!(cell.modifier.contains(Modifier::REVERSED), reversed, "the cell keeps its base's reverse video");
                if !reversed {
                    assert_eq!((cell.bg, cell.fg), (Color::Reset, s.color(A0.depth).unwrap()), "{s:?}: a plain row has the default background");
                }
            }
        }
    }

    #[test]
    fn the_status_bar_tabs_draw_every_dot_that_way_and_mark_the_focus() {
        let tabs = [
            Tab { name: "master", extra: String::new(), state: State::Idle, focused: true },
            Tab { name: "fix-ci", extra: String::new(), state: State::Busy, focused: false },
            Tab { name: "ask", extra: "(trust)".into(), state: State::Dialog, focused: false },
        ];
        let mut b = row(60);
        let a = b.area;
        render::fill(&mut b, a, bar());
        let end = super::tabs(&mut b, 0, 0, 60, bar(), &tabs, A0);
        assert_eq!(text(&b).trim_end(), "[○master] ⠋fix-ci  !ask(trust)");
        assert_eq!(end, "[○master] ⠋fix-ci  !ask(trust) ".chars().count() as u16);
        let bar_bg = shown(&b[(59, 0)]).1;
        for (x, want) in [(1, State::Idle), (10, State::Busy), (19, State::Dialog)] {
            let c = &b[(x, 0)];
            assert_eq!(shown(c), (want.color(A0.depth).unwrap(), bar_bg), "x={x} {:?}", c.symbol());
        }
        assert!(b[(2, 0)].modifier.contains(Modifier::BOLD), "the focused name is bold");
        assert!(b[(0, 0)].symbol() == "[" && b[(8, 0)].symbol() == "]", "and bracketed");
        assert!(!b[(11, 0)].modifier.contains(Modifier::BOLD), "the others are not");
    }

    #[test]
    fn tab_spans_are_exactly_the_cells_the_tabs_are_drawn_in() {
        let t = |name: &'static str, extra: &str, state, focused| Tab { name, extra: extra.into(), state, focused };
        let tabs = [t("master", "", State::Idle, true), t("fix-ci", "", State::Busy, false), t("ask", "(trust)", State::Dialog, false), t("日本語", "(dead)", State::Dead, false), t("last", "", State::Other, false)];
        for max_x in [0, 1, 5, 9, 10, 20, 31, 40, 60, 80] {
            for x0 in [0, 3] {
                let mut b = row(80);
                let a = b.area;
                render::fill(&mut b, a, bar());
                let end = super::tabs(&mut b, x0, 0, max_x.max(x0), bar(), &tabs, A0);
                let spans = tab_spans(x0, max_x.max(x0), &tabs);
                assert_eq!(spans.len(), tabs.len());
                // consecutive, starting at x0, never past max_x, and ending where the drawing ended
                let mut at = x0;
                for (s, (a, z)) in tabs.iter().zip(&spans) {
                    assert_eq!(*a, at.min(max_x.max(x0)), "{} starts where the one before ended (max_x {max_x})", s.name);
                    at = *z;
                    assert!(*z <= max_x.max(x0) && a <= z);
                }
                if end <= max_x {
                    assert_eq!(at, end, "max_x {max_x}: everything fits, the last span ends where the drawing ended");
                }
                // no cell outside the spans was touched by a tab
                for x in 0..80 {
                    if !spans.iter().any(|(a, z)| x >= *a && x < *z) {
                        assert_eq!(b[(x, 0)].symbol(), " ", "max_x {max_x}: cell {x} is drawn outside every span");
                    }
                }
            }
        }
        // the first tab's cells hold "[", the dot, the name and "]"
        let mut b = row(30);
        let end = super::tabs(&mut b, 0, 0, 30, bar(), &tabs[..2], A0);
        assert_eq!(tab_spans(0, 30, &tabs[..2]), vec![(0, 9), (9, 18)]);
        assert_eq!(end, 18);
        assert_eq!(text(&b).chars().take(9).collect::<String>(), "[○master]");
    }

    #[test]
    fn a_session_that_does_not_fit_is_left_out_whole_not_cut_in_the_middle() {
        let t = |name: &'static str, extra: &str, state, focused| Tab { name, extra: extra.into(), state, focused };
        let tabs = [t("master", "", State::Idle, true), t("fin", "(done)", State::Done, false), t("bad", "(dead)", State::Dead, false), t("ana", "", State::Idle, false)];
        let alone = |tab: &Tab| {
            let mut b = row(40);
            super::tabs(&mut b, 0, 0, 40, bar(), std::slice::from_ref(tab), A0);
            text(&b).chars().take(tab.width() as usize).collect::<String>()
        };
        let whole: Vec<String> = (0..=tabs.len()).map(|k| tabs[..k].iter().map(alone).collect::<String>().trim_end().to_string()).collect();
        // (the focused tab is bracketed and the others are padded: what each draws alone, joined, is what a wide bar shows)
        for max_x in 9..=50u16 {
            let mut b = row(60);
            let a = b.area;
            render::fill(&mut b, a, bar());
            let end = super::tabs(&mut b, 0, 0, max_x, bar(), &tabs, A0);
            let drawn = text(&b).trim_end().to_string();
            let k = (1..=tabs.len()).take_while(|k| tabs[..*k].iter().map(Tab::width).sum::<u16>() <= max_x).count().max(1);
            assert_eq!(drawn, whole[k], "max_x {max_x}: the tabs that fit whole, and nothing of the next one");
            assert!(end <= max_x, "max_x {max_x}: drawing ends at {end}");
            let spans = tab_spans(0, max_x, &tabs);
            let shown = spans.iter().filter(|(a, z)| z > a).count();
            assert_eq!(shown, k, "max_x {max_x}: the clickable cells are those of the tabs drawn: {spans:?}");
        }
    }

    #[test]
    fn a_busy_dot_moves_every_frame_and_nothing_next_to_it_does() {
        let tab = |s| [Tab { name: "fix-ci", extra: String::new(), state: s, focused: false }, Tab { name: "ana", extra: String::new(), state: State::Idle, focused: true }];
        let mut seen = std::collections::HashSet::new();
        let mut rest = None;
        for frame in 0..30 {
            let mut b = row(30);
            super::tabs(&mut b, 0, 0, 30, bar(), &tab(State::Busy), Anim { frame, ..A0 });
            let t = text(&b);
            let g = t.chars().nth(1).unwrap();
            assert_eq!(g.width(), Some(1), "frame {frame}: {g:?} is one cell wide");
            seen.insert(g);
            let after: String = t.chars().skip(2).collect();
            assert_eq!(*rest.get_or_insert(after.clone()), after, "frame {frame}: the text after the dot stays put");
        }
        assert_eq!(seen.len(), 10, "a spinner of ten frames: {seen:?}");
        let (mut a, mut c) = (row(30), row(30));
        super::tabs(&mut a, 0, 0, 30, bar(), &tab(State::Busy), Anim { frame: 0, ..A0 });
        super::tabs(&mut c, 0, 0, 30, bar(), &tab(State::Busy), Anim { frame: 1, ..A0 });
        assert_ne!(a, c, "two ticks draw two different screens for a busy worker");
        // 10 frames per second: a full turn of the spinner takes a second
        assert_eq!(FRAME_MS * SPINNER.len() as u64, 1000);
    }

    #[test]
    fn a_dialog_blinks_in_place_and_an_idle_dot_never_changes() {
        let on = dot(State::Dialog, Anim { frame: 0, ..A0 });
        let off = dot(State::Dialog, Anim { frame: BLINK_FRAMES, ..A0 });
        assert_eq!((on.glyph, off.glyph), ('!', '!'));
        assert_ne!((on.color, on.mods), (off.color, off.mods), "lit and dimmed halves differ");
        assert_eq!(dot(State::Dialog, Anim { frame: 2 * BLINK_FRAMES, ..A0 }), on, "and it comes back");
        for s in [State::Idle, State::Dead, State::Done, State::Other] {
            let first = dot(s, A0);
            assert!((0..50).all(|f| dot(s, Anim { frame: f, ..A0 }) == first), "{s:?} is still");
        }
    }

    #[test]
    fn reduced_motion_freezes_the_dots_and_no_color_drops_the_colour() {
        for s in ALL {
            let still: Vec<Dot> = (0..50).map(|f| dot(s, Anim { frame: f, motion: false, ..A0 })).collect();
            assert!(still.iter().all(|d| *d == still[0]), "{s:?}: no motion, no change");
        }
        assert_eq!(dot(State::Busy, Anim { frame: 3, motion: false, ..A0 }).glyph, '●');
        assert_eq!(dot(State::Dialog, Anim { frame: BLINK_FRAMES, motion: false, ..A0 }).color, State::Dialog.color(A0.depth), "a dialog stays lit");
        for s in ALL {
            for f in [0, BLINK_FRAMES] {
                assert_eq!(dot(s, Anim { frame: f, motion: true, color: false, ..A0 }).color, None, "{s:?}");
            }
        }
        let mut b = row(3);
        put(&mut b, 0, 0, 3, bar(), &dot(State::Busy, Anim { color: false, ..A0 }));
        assert_eq!((b[(0, 0)].fg, b[(0, 0)].bg), (Color::Reset, Color::Reset));
    }

    #[test]
    fn the_timer_redraws_only_while_a_dot_is_animated() {
        let ms = Duration::from_millis;
        let mut c = Clock::default();
        assert!((0..100).all(|i| !c.tick(ms(i * 100), false)), "idle window: no tick asks for a redraw");
        assert_eq!(c.frame, 0, "and the clock stands still");
        let mut c = Clock::default();
        assert!(c.tick(ms(100), true), "a busy worker: the next frame");
        assert!(!c.tick(ms(150), true), "the same frame is not drawn twice");
        assert!(c.tick(ms(200), true));
        assert!(!c.tick(ms(300), false), "the worker went idle: stop");
        assert!(!animated([State::Idle, State::Dead, State::Done, State::Other], true));
        assert!(animated([State::Idle, State::Busy], true));
        assert!(animated([State::Dialog], true));
        assert!(!animated([State::Busy, State::Dialog], false), "reduced motion: never");
    }
}
