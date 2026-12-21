//! Text with ANSI escapes: measuring, cutting and styling it.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Ends every style.
pub const RESET: &str = "\x1b[0m";

/// A piece of text: an escape sequence, or one printable grapheme.
enum Piece<'a> {
    Escape(&'a str),
    Text(&'a str),
}

/// Returns the length in bytes of the escape sequence s starts with.
fn escape_len(s: &str) -> usize {
    let b = s.as_bytes();
    if b.len() < 2 {
        return b.len();
    }
    match b[1] {
        // CSI: parameters, then a final byte.
        b'[' => {
            for (i, &c) in b.iter().enumerate().skip(2) {
                if (0x40..=0x7e).contains(&c) {
                    return i + 1;
                }
            }
            b.len()
        }
        // OSC, DCS, APC, PM and SOS run to a string terminator; OSC also
        // ends with a bell.
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let mut i = 2;
            while i < b.len() {
                if b[i] == 0x07 && b[1] == b']' {
                    return i + 1;
                }
                if b[i] == 0x1b && b.get(i + 1) == Some(&b'\\') {
                    return i + 2;
                }
                i += 1;
            }
            b.len()
        }
        // Two byte escapes such as save and restore cursor.
        _ => 1 + s[1..].chars().next().map_or(0, char::len_utf8),
    }
}

/// Splits s into escape sequences and graphemes.
fn pieces(s: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = s;
    let mut pending: Vec<&str> = Vec::new();
    std::iter::from_fn(move || {
        loop {
            if let Some(g) = pending.pop() {
                return Some(Piece::Text(g));
            }
            if rest.is_empty() {
                return None;
            }
            if rest.starts_with('\x1b') {
                let (esc, tail) = rest.split_at(escape_len(rest));
                rest = tail;
                return Some(Piece::Escape(esc));
            }
            let end = rest.find('\x1b').unwrap_or(rest.len());
            let (text, tail) = rest.split_at(end);
            rest = tail;
            pending = text.graphemes(true).rev().collect();
        }
    })
}

/// Returns s without its escape sequences.
#[cfg(test)]
pub fn strip(s: &str) -> String {
    pieces(s)
        .filter_map(|p| match p {
            Piece::Text(g) => Some(g),
            Piece::Escape(_) => None,
        })
        .collect()
}

/// Returns how many cells s takes, escape sequences taking none.
pub fn width(s: &str) -> usize {
    pieces(s)
        .map(|p| match p {
            Piece::Text(g) => g.width(),
            Piece::Escape(_) => 0,
        })
        .sum()
}

/// Cuts s to at most `max` cells, ending it with tail when something was
/// cut. Escape sequences after the cut are kept, so styles still end.
pub fn truncate(s: &str, max: usize, tail: &str) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let room = max.saturating_sub(width(tail));
    let mut out = String::with_capacity(s.len());
    let mut used = 0;
    let mut cut = false;
    for p in pieces(s) {
        match p {
            Piece::Escape(e) => out.push_str(e),
            Piece::Text(_) if cut => {}
            Piece::Text(g) => {
                if used + g.width() > room {
                    cut = true;
                    out.push_str(tail);
                } else {
                    used += g.width();
                    out.push_str(g);
                }
            }
        }
    }
    out
}

/// Drops the first n cells of s. Escape sequences of the dropped part are
/// kept, so the rest keeps its style.
pub fn truncate_left(s: &str, n: usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skipped = 0;
    for p in pieces(s) {
        match p {
            Piece::Escape(e) => out.push_str(e),
            Piece::Text(g) if skipped < n => skipped += g.width(),
            Piece::Text(g) => out.push_str(g),
        }
    }
    out
}

/// Pads s with spaces on the right to w cells.
pub fn pad_right(s: &str, w: usize) -> String {
    let mut out = s.to_string();
    out.push_str(&" ".repeat(w.saturating_sub(width(s))));
    out
}

/// Breaks plain text into lines of at most w cells, at spaces where it can.
pub fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let sep = usize::from(!line.is_empty());
        if !line.is_empty() && line.width() + sep + word.width() > w {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        // A word longer than the line is cut wherever the line ends.
        while line.width() > w {
            let mut head = String::new();
            let mut used = 0;
            let mut rest = String::new();
            for g in line.graphemes(true) {
                if rest.is_empty() && used + g.width() <= w {
                    used += g.width();
                    head.push_str(g);
                } else {
                    rest.push_str(g);
                }
            }
            lines.push(head);
            line = rest;
        }
    }
    lines.push(line);
    lines
}

/// How many colours the terminal shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// No colours at all.
    Plain = 0,
    /// The 256 colour palette.
    Ansi256 = 1,
    /// 24-bit colour.
    TrueColor = 2,
}

static PROFILE: AtomicU8 = AtomicU8::new(Profile::TrueColor as u8);
static DARK: AtomicBool = AtomicBool::new(true);

/// Sets what the styles render for from here on.
pub fn set_terminal(profile: Profile, dark_background: bool) {
    PROFILE.store(profile as u8, Ordering::Relaxed);
    DARK.store(dark_background, Ordering::Relaxed);
}

fn profile() -> Profile {
    match PROFILE.load(Ordering::Relaxed) {
        0 => Profile::Plain,
        1 => Profile::Ansi256,
        _ => Profile::TrueColor,
    }
}

/// Picks the colour profile from the environment, as terminals announce it.
pub fn detect_profile(var: impl Fn(&str) -> Option<String>) -> Profile {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    let term = set("TERM").unwrap_or_default();
    if set("NO_COLOR").is_some() || term == "dumb" {
        return Profile::Plain;
    }
    let colorterm = set("COLORTERM").unwrap_or_default().to_lowercase();
    let program = set("TERM_PROGRAM").unwrap_or_default();
    if colorterm == "truecolor"
        || colorterm == "24bit"
        || matches!(program.as_str(), "iTerm.app" | "ghostty" | "WezTerm")
        || matches!(
            term.as_str(),
            "xterm-kitty" | "xterm-ghostty" | "alacritty" | "wezterm"
        )
        || term.ends_with("-direct")
    {
        return Profile::TrueColor;
    }
    Profile::Ansi256
}

/// A 24-bit colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Parses 0xRRGGBB.
    pub const fn hex(v: u32) -> Self {
        Self((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// The nearest colour of the 256 colour palette's cube and grey ramp.
    fn ansi256(self) -> u8 {
        let Self(r, g, b) = self;
        let cube = |v: u8| -> (u8, i32) {
            let levels = [0, 95, 135, 175, 215, 255];
            let i = levels
                .iter()
                .enumerate()
                .min_by_key(|(_, l)| (i32::from(v) - **l).abs())
                .map_or(0, |(i, _)| i);
            (i as u8, levels[i])
        };
        let ((ri, rv), (gi, gv), (bi, bv)) = (cube(r), cube(g), cube(b));
        let dist = |x: i32, y: i32, z: i32| {
            (i32::from(r) - x).pow(2) + (i32::from(g) - y).pow(2) + (i32::from(b) - z).pow(2)
        };
        let avg = (i32::from(r) + i32::from(g) + i32::from(b)) / 3;
        let grey_i = ((avg - 8).clamp(0, 230) + 5) / 10;
        let grey_v = 8 + grey_i * 10;
        if dist(grey_v, grey_v, grey_v) < dist(rv, gv, bv) {
            232 + grey_i.min(23) as u8
        } else {
            16 + 36 * ri + 6 * gi + bi
        }
    }
}

/// A colour that may differ between light and dark backgrounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub light: Rgb,
    pub dark: Rgb,
}

impl Color {
    pub const fn same(c: u32) -> Self {
        Self {
            light: Rgb::hex(c),
            dark: Rgb::hex(c),
        }
    }

    pub const fn adaptive(light: u32, dark: u32) -> Self {
        Self {
            light: Rgb::hex(light),
            dark: Rgb::hex(dark),
        }
    }

    fn sgr(self, ground: u8) -> Option<String> {
        let rgb = if DARK.load(Ordering::Relaxed) {
            self.dark
        } else {
            self.light
        };
        match profile() {
            Profile::Plain => None,
            Profile::Ansi256 => Some(format!("{ground};5;{}", rgb.ansi256())),
            Profile::TrueColor => Some(format!("{ground};2;{};{};{}", rgb.0, rgb.1, rgb.2)),
        }
    }
}

/// How a piece of text is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
}

impl Style {
    pub const fn new() -> Self {
        Self {
            fg: None,
            bg: None,
            bold: false,
        }
    }

    pub const fn fg(mut self, c: Color) -> Self {
        self.fg = Some(c);
        self
    }

    pub const fn bg(mut self, c: Color) -> Self {
        self.bg = Some(c);
        self
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// The escape sequence that turns the style on, "" without colours.
    pub fn on(&self) -> String {
        if profile() == Profile::Plain {
            return String::new();
        }
        let mut codes: Vec<String> = Vec::new();
        if self.bold {
            codes.push("1".to_string());
        }
        codes.extend(self.fg.and_then(|c| c.sgr(38)));
        codes.extend(self.bg.and_then(|c| c.sgr(48)));
        if codes.is_empty() {
            return String::new();
        }
        format!("\x1b[{}m", codes.join(";"))
    }

    /// Draws s in the style.
    pub fn render(&self, s: &str) -> String {
        let on = self.on();
        if on.is_empty() || s.is_empty() {
            return s.to_string();
        }
        format!("{on}{s}{RESET}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_skips_escapes_and_counts_wide_cells() {
        assert_eq!(width("\x1b[1;38;2;1;2;3mab\x1b[0m"), 2);
        assert_eq!(width("日本"), 4);
        assert_eq!(width("\x1b]1337;File=inline=1:AAAA\x07x"), 1);
        assert_eq!(width("\x1b_Gq=2;AAAA\x1b\\x"), 1);
        assert_eq!(width("\x1b7\x1b[5C\x1b8"), 0);
        // A kitty placeholder with its row and column diacritics is one cell.
        assert_eq!(width("\u{10EEEE}\u{0305}\u{030D}"), 1);
    }

    #[test]
    fn truncate_keeps_styles_closed() {
        let s = "\x1b[1mhello world\x1b[0m";
        assert_eq!(truncate(s, 8, "…"), "\x1b[1mhello w…\x1b[0m");
        assert_eq!(truncate(s, 20, "…"), s);
        assert_eq!(truncate("abcdef", 3, ""), "abc");
    }

    #[test]
    fn truncate_left_drops_cells_not_styles() {
        assert_eq!(
            truncate_left("\x1b[1mhello\x1b[0m world", 3),
            "\x1b[1mlo\x1b[0m world"
        );
    }

    #[test]
    fn strip_removes_escapes() {
        assert_eq!(strip("\x1b[38;5;1ma\x1b[0mb"), "ab");
    }

    #[test]
    fn wrap_breaks_at_spaces() {
        assert_eq!(wrap("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrap("", 5), vec![""]);
    }

    #[test]
    fn profile_follows_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            detect_profile(env(&[("TERM", "xterm-256color"), ("NO_COLOR", "1")])),
            Profile::Plain
        );
        assert_eq!(
            detect_profile(env(&[
                ("TERM", "xterm-256color"),
                ("COLORTERM", "truecolor")
            ])),
            Profile::TrueColor
        );
        assert_eq!(
            detect_profile(env(&[("TERM", "xterm-256color")])),
            Profile::Ansi256
        );
        assert_eq!(detect_profile(env(&[("TERM", "dumb")])), Profile::Plain);
    }

    #[test]
    fn nearest_palette_colour() {
        assert_eq!(Rgb::hex(0x000000).ansi256(), 16);
        assert_eq!(Rgb::hex(0xffffff).ansi256(), 231);
        assert_eq!(Rgb::hex(0x808080).ansi256(), 244);
    }
}
