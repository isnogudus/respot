//! Drawing the model as lines of text.

use super::cover::COVER_ROWS;
use super::library::library_err_text;
use super::login::conn_problem;
use super::menu::overlay;
use super::nav::{PageKind, RowKind, scroll_to};
use super::search::{SearchKind, search_count};
use super::{InputMode, Model};
use crate::ansi::{self, Color, Style};
use crate::api::{self, ApiError};

pub(super) const MAX_WIDTH: usize = 100;
/// The message line plus the key line.
const FOOTER_HEIGHT: usize = 2;
/// What the player does with the track it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlayState {
    Playing,
    Paused,
    Buffering,
    Stopped,
}

pub(super) const GREEN: Color = Color::same(0x1DB954);
const SUBTLE_COLOR: Color = Color::adaptive(0x9A9A9A, 0x5C5C5C);
const MUTED_COLOR: Color = Color::adaptive(0x6B6B6B, 0xA0A0A0);
const RED: Color = Color::same(0xE5534B);

pub(super) const TITLE: Style = Style::new().bold();
pub(super) const ACCENT: Style = Style::new().fg(GREEN);
const BOLD_ACCENT: Style = Style::new().fg(GREEN).bold();
pub(super) const MUTED: Style = Style::new().fg(MUTED_COLOR);
pub(super) const SUBTLE: Style = Style::new().fg(SUBTLE_COLOR);
const ERR: Style = Style::new().fg(RED);
pub(super) const CURSOR: Style = Style::new().bg(Color::adaptive(0xE4F6EA, 0x23352A));
const KEY: Style = Style::new().fg(GREEN).bold();

impl Model {
    pub(super) fn content_width(&self) -> usize {
        self.width.min(MAX_WIDTH)
    }

    /// The player, the rule and the breadcrumb: the device line and either
    /// the cover's rows or two compact lines.
    fn header_height(&self) -> usize {
        if self.show_cover() {
            1 + COVER_ROWS + 2
        } else {
            3 + 2
        }
    }

    /// How many rows a page shows.
    pub(super) fn list_height(&self) -> usize {
        self.height
            .saturating_sub(self.header_height() + FOOTER_HEIGHT)
            .max(3)
    }

    /// Draws the whole screen, one string per line.
    pub fn view(&self) -> Vec<String> {
        if self.width == 0 {
            return vec![];
        }
        let w = self.content_width();

        let mut lines = self.render_player(w);
        lines.push(SUBTLE.render(&"─".repeat(w)));
        lines.push(self.render_breadcrumb(w));
        lines.extend(self.render_page(w));

        let body_height = self.height.saturating_sub(FOOTER_HEIGHT);
        lines.resize(body_height, String::new());

        let overlay_box = if self.show_help {
            self.render_help(w)
        } else if self.menu.is_some() {
            self.render_menu()
        } else {
            String::new()
        };
        if !overlay_box.is_empty() {
            // Overlays stay below the player: drawing over the cover's cells
            // would cut through the image escape of its first row.
            let box_width = overlay_box.split('\n').map(ansi::width).max().unwrap_or(0);
            let box_height = overlay_box.split('\n').count();
            let x = w.saturating_sub(box_width) / 2;
            let y = (body_height.saturating_sub(box_height) / 2).max(self.header_height());
            lines = overlay(lines, &overlay_box, x, y);
        }

        lines.push(self.render_message_line());
        lines.push(self.render_key_line());
        lines
    }

    /// The device line and the player, with the cover beside it when there
    /// is room, else two compact lines.
    pub(super) fn render_player(&self, w: usize) -> Vec<String> {
        let mut left = BOLD_ACCENT.render(" ♫ respot");
        if let Some(st) = &self.status {
            left += &MUTED.render(&format!(
                "  {} · {}",
                st.device_name,
                st.device_type.to_lowercase()
            ));
        }
        let right = if !self.reachable {
            ERR.render("● offline ")
        } else if self.ws_up {
            ACCENT.render("● live ")
        } else {
            SUBTLE.render("● polling ")
        };
        let gap = w
            .saturating_sub(ansi::width(&left) + ansi::width(&right))
            .max(1);
        let device = format!("{left}{}{right}", " ".repeat(gap));

        if !self.show_cover() {
            let mut lines = vec![device];
            lines.extend(self.compact_player(w));
            return lines;
        }

        let cover = self.cover_cells();
        let info_w = w.saturating_sub(self.cover_cols() + 3);
        let info = self.player_info(info_w);
        let mut lines = vec![device];
        for (i, cells) in cover.iter().enumerate().take(COVER_ROWS) {
            let mut line = format!(" {cells}  ");
            if let Some(text) = info.get(i) {
                line += &ansi::truncate(text, info_w, "…");
            }
            lines.push(line);
        }
        lines
    }

    /// Explains why nothing plays, or None when a track is there.
    fn state_lines(&self) -> Option<Vec<String>> {
        if !self.loaded {
            return Some(vec![
                MUTED.render(&format!("Connecting to {} …", self.client.base())),
            ]);
        }
        if !self.reachable {
            let (headline, hint) = match &self.conn_err {
                Some(e) => conn_problem(e, self.client.is_embedded()),
                None => conn_problem(
                    &ApiError::Other("no answer".into()),
                    self.client.is_embedded(),
                ),
            };
            return Some(vec![
                ERR.render(&format!("{headline} at {}", self.client.base())),
                SUBTLE.render(&hint),
            ]);
        }
        let Some(st) = &self.status else {
            return Some(self.login_lines());
        };
        if st.track.is_none() {
            return Some(vec![
                MUTED.render("Nothing playing."),
                SUBTLE.render("Pick something below and press enter."),
            ]);
        }
        None
    }

    /// What the player does with the track it has.
    pub(super) fn play_state(&self) -> PlayState {
        match &self.status {
            Some(st) if st.buffering => PlayState::Buffering,
            Some(st) if st.stopped => PlayState::Stopped,
            Some(st) if st.paused => PlayState::Paused,
            Some(_) => PlayState::Playing,
            None => PlayState::Stopped,
        }
    }

    /// The mark in front of the playing track's row and of the row of the
    /// context that plays: the pause sign while playback is paused.
    fn play_mark(&self) -> String {
        let sign = match self.play_state() {
            PlayState::Paused => "⏸",
            _ => "▶",
        };
        format!("{} ", ACCENT.render(sign))
    }

    fn title_with_heart(&self, t: &api::Track) -> String {
        let icon = match self.play_state() {
            PlayState::Buffering => "…",
            PlayState::Stopped => "■",
            PlayState::Paused => "⏸",
            PlayState::Playing => "▶",
        };
        let mut title = format!("{} {}", ACCENT.render(icon), TITLE.render(&t.name));
        if self.is_liked(&t.uri) {
            title += &ACCENT.render(" ♥");
        }
        title
    }

    fn progress_line(&self, t: &api::Track, bar_w: usize) -> String {
        let pos = self.position();
        let frac = if t.duration > 0 {
            pos as f64 / t.duration as f64
        } else {
            0.0
        };
        format!(
            "{} {}",
            bar(frac, bar_w),
            MUTED.render(&format!("{} / {}", fmt_dur(pos), fmt_dur(t.duration)))
        )
    }

    /// The text beside the cover.
    fn player_info(&self, w: usize) -> Vec<String> {
        if let Some(lines) = self.state_lines() {
            let mut out = vec![String::new()];
            out.extend(lines);
            return out;
        }
        let (Some(st), Some(t)) = (&self.status, self.current_track()) else {
            return vec![];
        };
        let mut artists = MUTED.render(&t.artist_names.join(", "));
        let album = album_line(t);
        if !album.is_empty() {
            artists += &SUBTLE.render(&format!(" · {album}"));
        }
        vec![
            self.title_with_heart(t),
            artists,
            SUBTLE.render(&self.playing_from()),
            self.progress_line(t, w.saturating_sub(16).max(10)),
            self.controls(st),
        ]
    }

    /// The player in two lines, without the cover.
    fn compact_player(&self, w: usize) -> Vec<String> {
        if let Some(lines) = self.state_lines() {
            let mut lines: Vec<String> = lines.into_iter().map(|l| format!(" {l}")).collect();
            lines.resize(2, String::new());
            return lines;
        }
        let (Some(st), Some(t)) = (&self.status, self.current_track()) else {
            return vec![String::new(); 2];
        };
        let mut title = format!(
            " {}{}",
            self.title_with_heart(t),
            MUTED.render(&format!(" — {}", t.artist_names.join(", ")))
        );
        let album = album_line(t);
        if !album.is_empty() {
            title += &SUBTLE.render(&format!(" · {album}"));
        }
        let progress = format!("   {}", self.progress_line(t, 24));
        let controls = format!("{} ", self.controls(st));
        let used = ansi::width(&progress) + ansi::width(&controls);
        let line2 = if w >= used + 2 {
            format!("{progress}{}{controls}", " ".repeat(w - used))
        } else {
            ansi::truncate(&progress, w, "…")
        };
        vec![ansi::truncate(&title, w, "…"), line2]
    }

    /// Volume, shuffle, repeat and the audio format.
    pub(super) fn controls(&self, st: &api::Status) -> String {
        let steps = st.volume_steps.max(1);
        let mut parts = vec![MUTED.render(&format!("vol {}%", st.volume * 100 / steps))];

        // Shuffle and repeat always show their state, next to the key that
        // changes it.
        let shuffle = if st.shuffle_context {
            ACCENT.render("⤮ shuffle")
        } else {
            MUTED.render("→ in order")
        };
        parts.push(format!("{} {shuffle}", KEY.render("s")));

        let repeat = if st.repeat_track {
            ACCENT.render("⟳ track")
        } else if st.repeat_context {
            ACCENT.render("⟳ all")
        } else {
            MUTED.render("⟳ off")
        };
        parts.push(format!("{} {repeat}", KEY.render("r")));
        if let Some(t) = &st.track {
            let q = audio_info(t);
            if !q.is_empty() {
                parts.push(SUBTLE.render(&q));
            }
        }
        parts.join("   ")
    }

    /// Shows where the page sits, its size and filter.
    pub(super) fn render_breadcrumb(&self, w: usize) -> String {
        let mut crumbs: Vec<String> = self
            .stack
            .iter()
            .map(|p| {
                if p.now_playing() {
                    self.now_playing_label()
                } else {
                    p.title.clone()
                }
            })
            .collect();
        let last = crumbs.pop().unwrap_or_default();
        let mut left = format!(" {}", SUBTLE.render(&crumbs.join(" › ")));
        if !crumbs.is_empty() {
            left += &SUBTLE.render(" › ");
        }
        left += &TITLE.render(&last);

        let p = self.page();
        let mut info = String::new();
        let n = self.rows_of(p).len();
        if n > 0 {
            info = n.to_string();
            if !p.filter.is_empty() {
                info = format!("{} of {n}", self.rows().len());
            } else if !p.sets.is_empty() {
                info = format!("{n} of {}", self.track_rows_all().len());
            }
        }
        if p.kind == PageKind::Search {
            info.clear();
            if let Some(l) = self
                .search_list(p)
                .filter(|l| p.search != SearchKind::Top && !l.rows.is_empty())
            {
                info = format!("{} of {}", l.rows.len(), search_count(l));
            }
        }
        let mut right = SUBTLE.render(&info);
        if !p.filter.is_empty() {
            right = SUBTLE.render(&format!(
                "{info}{}",
                ACCENT.render(&format!("  /{}", p.filter))
            ));
        }
        right.push(' ');
        let used = ansi::width(&left) + ansi::width(&right);
        if w < used + 2 {
            return ansi::truncate(&left, w, "…");
        }
        format!("{left}{}{right}", " ".repeat(w - used))
    }

    /// The visible rows of the page, or why there are none.
    pub(super) fn render_page(&self, w: usize) -> Vec<String> {
        let p = self.page();
        let rows = self.rows();
        if rows.is_empty() {
            return vec![SUBTLE.render(&format!(" {}", self.empty_text()))];
        }

        let height = self.list_height();
        let mut offset = p.offset;
        scroll_to(p.cursor, &mut offset, height);
        let (playing_ctx, playing_track) = (self.context_uri(), self.current_uri());
        let num_w = self.rows_of(p).len().to_string().len();

        // The play order can hold the playing track twice: only the entry
        // that plays is marked.
        let order_at = self.shows_order().then(|| self.order_position());

        let mut out = Vec::new();
        for (i, r) in rows.iter().enumerate().skip(offset).take(height) {
            let playing = match r.kind {
                // The playing track is marked wherever it is listed, also
                // in a list it does not play from.
                RowKind::Track => r.uri == playing_track && order_at.is_none_or(|at| at == r.index),
                RowKind::Link => !r.uri.is_empty() && r.uri == playing_ctx,
            };
            let mark = if playing {
                self.play_mark()
            } else {
                "  ".to_string()
            };

            let (lead, info) = match r.kind {
                RowKind::Track => {
                    let lead = SUBTLE.render(&format!("{:>num_w$} ", r.index + 1));
                    let heart = if self.is_liked(&r.uri) {
                        ACCENT.render("♥ ")
                    } else {
                        "  ".to_string()
                    };
                    let dur = r
                        .track
                        .as_ref()
                        .map(|t| fmt_dur(t.duration))
                        .unwrap_or_default();
                    (lead, heart + &MUTED.render(&dur))
                }
                RowKind::Link => (
                    format!("{} ", ACCENT.render(r.icon)),
                    MUTED.render(&r.info) + &SUBTLE.render(" ›"),
                ),
            };

            let prefix = format!(" {mark}{lead}");
            let (prefix_w, info_w) = (ansi::width(&prefix), ansi::width(&info));
            let avail = w.saturating_sub(prefix_w + info_w + 2).max(5);
            let mut label = ansi::truncate(&r.label, avail, "…");
            let label_w = ansi::width(&label);
            if playing {
                label = ACCENT.render(&label);
            }
            let pad = w.saturating_sub(1 + prefix_w + label_w + info_w).max(1);
            let mut line = format!("{prefix}{label}{}{info} ", " ".repeat(pad));
            if i == p.cursor {
                line = highlight(&line, w);
            }
            out.push(line);
        }
        out
    }

    /// Explains an empty page.
    pub(super) fn empty_text(&self) -> String {
        let p = self.page();
        if !p.filter.is_empty() {
            return format!("Nothing matches /{} — esc clears the filter.", p.filter);
        }
        let lib = &self.library;
        let state = |s: &super::library::LoadState, what: &str| match &s.err {
            Some(e) => library_err_text(e),
            None if !s.loaded => format!("Loading {what} …"),
            None => format!("No {what} in your library."),
        };
        match p.kind {
            PageKind::Home => String::new(),
            PageKind::Playlists => state(&lib.playlists_state, "playlists"),
            PageKind::Albums => state(&lib.albums_state, "albums"),
            PageKind::Artists => state(&lib.artists_state, "artists"),
            PageKind::Search => self.search_empty_text(p),
            PageKind::Tracks => {
                let uri = self.list_uri();
                if uri.is_empty() {
                    return "Nothing is playing from a playlist, album or Liked Songs.".into();
                }
                let ls = self.lists.get(&uri);
                match ls.map(|ls| (&ls.err, &ls.ct)) {
                    None | Some((None, None)) => return "Loading tracks …".into(),
                    Some((None, Some(ct))) if !ct.ready => return "Loading tracks …".into(),
                    Some((Some(ApiError::ContextTracksUnavailable), _)) => {
                        return "Track listing needs `metadata: { enabled: true }` in the daemon's config.yml.".into();
                    }
                    Some((Some(e), _)) => return e.to_string(),
                    Some((None, Some(_))) => {}
                }
                if let Some(op) = self.pending_set(p) {
                    if let Some(e) = self.lists.get(&op.uri).and_then(|ls| ls.err.as_ref()) {
                        return format!("{}: {e}", op.name);
                    }
                    return format!("Loading {} to compare with …", op.name);
                }
                if !p.sets.is_empty() && !self.track_rows_all().is_empty() {
                    return "No tracks are left — ← goes back.".into();
                }
                "No tracks.".into()
            }
        }
    }

    /// Shows the input prompt, the last error or a note; it is blank
    /// otherwise.
    fn render_message_line(&self) -> String {
        let w = self.content_width();
        if self.mode != InputMode::None {
            return format!(
                " {}{}",
                self.input.view(SUBTLE),
                SUBTLE.render("   enter ok · esc cancel")
            );
        }
        if let Some(e) = &self.err {
            return ansi::truncate(&ERR.render(&format!(" ✗ {e}")), w, "…");
        }
        if !self.note.is_empty() {
            return ansi::truncate(&ACCENT.render(&format!(" ✓ {}", self.note)), w, "…");
        }
        String::new()
    }

    /// The always-visible line of the essential keys.
    fn render_key_line(&self) -> String {
        const KEYS: [(&str, &str); 9] = [
            ("↑↓", "move"),
            ("→", "open"),
            ("←", "back"),
            ("⏎", "play"),
            ("space", "pause"),
            ("⇧←→", "seek"),
            ("/", "filter"),
            ("?", "help"),
            ("q", "quit"),
        ];
        let parts: Vec<String> = KEYS
            .iter()
            .map(|(key, what)| format!("{} {}", KEY.render(key), SUBTLE.render(what)))
            .collect();
        ansi::truncate(&format!(" {}", parts.join("  ")), self.content_width(), "…")
    }

    fn render_help(&self, w: usize) -> String {
        const SECTIONS: [(&str, &[(&str, &str)]); 3] = [
            (
                "Browse",
                &[
                    ("↑ ↓  j k", "move (pgup pgdn g G)"),
                    ("→  l", "open · on a track: actions"),
                    ("←  h", "back"),
                    ("enter", "play the row"),
                    ("/", "filter this page (esc clears)"),
                    ("m", "start page"),
                    ("c", "now playing, on the playing track"),
                    ("ctrl+r", "reload the library"),
                    ("i", "show / hide the cover"),
                ],
            ),
            (
                "Player",
                &[
                    ("space", "play / pause"),
                    ("n  p", "next / previous track"),
                    ("⇧← ⇧→", "seek ±10 s"),
                    ("+  -", "volume ±5 %"),
                    ("s", "shuffle ⤮ / play in order →"),
                    ("r", "repeat off → all → track"),
                ],
            ),
            (
                "Tracks",
                &[
                    ("f", "add to / remove from Liked Songs"),
                    ("A", "add to Liked Songs or a playlist"),
                    ("e", "add selected track to the queue"),
                    (
                        "x",
                        "remove selected track from your playlist, or delete the selected playlist",
                    ),
                    ("N", "new playlist, at the top of your library"),
                    (
                        "F",
                        "filter the track list by a playlist: without its tracks, or only those also in it",
                    ),
                    (
                        "S",
                        "search Spotify for tracks, artists, albums and playlists",
                    ),
                    ("o  a", "play / queue a Spotify URI or link"),
                ],
            ),
        ];
        const KEY_WIDTH: usize = 10;
        let content = w
            .saturating_sub(4)
            .min(56)
            .saturating_sub(2)
            .max(KEY_WIDTH + 1);

        let mut lines = Vec::new();
        for (i, (title, rows)) in SECTIONS.iter().enumerate() {
            if i > 0 {
                lines.push(String::new());
            }
            lines.push(TITLE.render(title));
            for (key, what) in *rows {
                // A long description carries on below, from the left edge.
                let plain = format!("{}{what}", ansi::pad_right(key, KEY_WIDTH));
                for (n, part) in ansi::wrap(&plain, content).iter().enumerate() {
                    if n > 0 {
                        lines.push(MUTED.render(part));
                        continue;
                    }
                    let split = part
                        .char_indices()
                        .nth(KEY_WIDTH)
                        .map_or(part.len(), |(at, _)| at);
                    let (key_part, rest) = part.split_at(split);
                    lines.push(KEY.render(key_part) + &MUTED.render(rest));
                }
            }
        }
        lines.push(String::new());
        lines.push(SUBTLE.render("any key closes"));
        boxed(&lines, content, GREEN)
    }
}

fn album_line(t: &api::Track) -> String {
    let mut album = t.album_name.clone();
    if let Some(year) = release_year(&t.release_date) {
        album += &format!(" ({year})");
    }
    album
}

/// Finds the year in a release date such as "year:2019 month:5 day:3".
fn release_year(release_date: &str) -> Option<&str> {
    release_date.match_indices("year:").find_map(|(at, tag)| {
        let digits = release_date.get(at + tag.len()..at + tag.len() + 4)?;
        digits.bytes().all(|b| b.is_ascii_digit()).then_some(digits)
    })
}

fn audio_info(t: &api::Track) -> String {
    let mut parts = Vec::new();
    if !t.codec.is_empty() && t.codec != "unknown" {
        parts.push(t.codec.clone());
    }
    if let Some(bitrate) = t.bitrate {
        parts.push(format!("{bitrate} kbps"));
    }
    parts.join(" ")
}

fn bar(frac: f64, width: usize) -> String {
    let filled = ((frac.clamp(0.0, 1.0) * width as f64 + 0.5) as usize).min(width);
    ACCENT.render(&"━".repeat(filled)) + &SUBTLE.render(&"─".repeat(width - filled))
}

pub(super) fn fmt_dur(ms: i64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        return format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    }
    format!("{}:{:02}", s / 60, s % 60)
}

/// Gives a rendered line the cursor's background across the width w.
pub(super) fn highlight(line: &str, w: usize) -> String {
    highlight_with(&CURSOR.on(), line, w)
}

/// Gives a rendered line the background that `on` turns on, across the width
/// w. The styled parts inside it each end with a reset, which would end the
/// background with them, so it is set again after every one.
fn highlight_with(on: &str, line: &str, w: usize) -> String {
    let line = ansi::pad_right(line, w);
    if on.is_empty() {
        return line; // no colours to set
    }
    let mut line = line;
    for reset in [ansi::RESET, "\x1b[m"] {
        line = line.replace(reset, &format!("{reset}{on}"));
    }
    format!("{on}{line}{}", ansi::RESET)
}

/// Frames lines in a rounded border of the colour, each padded to content
/// cells with a space either side.
pub(super) fn boxed(lines: &[String], content: usize, color: Color) -> String {
    let border = Style::new().fg(color);
    let rule = "─".repeat(content + 2);
    let side = border.render("│");
    let mut out = vec![border.render(&format!("╭{rule}╮"))];
    for line in lines {
        out.push(format!("{side} {} {side}", ansi::pad_right(line, content)));
    }
    out.push(border.render(&format!("╰{rule}╯")));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(fmt_dur(0), "0:00");
        assert_eq!(fmt_dur(200_000), "3:20");
        assert_eq!(fmt_dur(3_725_000), "1:02:05");
    }

    #[test]
    fn the_year_comes_from_the_release_date() {
        assert_eq!(release_year("year:2019 month:5 day:3"), Some("2019"));
        assert_eq!(release_year("year:19"), None);
        assert_eq!(release_year(""), None);
    }

    #[test]
    fn highlight_keeps_the_background_through_resets() {
        let on = "\x1b[48;2;35;53;42m";
        let line = format!(" {}x{} y", "\x1b[38;2;1;2;3m", ansi::RESET);
        let got = highlight_with(on, &line, 8);
        assert!(got.starts_with(on) && got.ends_with(ansi::RESET));
        assert_eq!(ansi::width(&got), 8, "the highlight spans the whole width");
        assert!(
            got.contains(&format!("{}{on}", ansi::RESET)),
            "the background is set again after a reset"
        );
    }

    #[test]
    fn highlight_without_colours_only_pads() {
        assert_eq!(highlight_with("", "ab", 4), "ab  ");
    }

    #[test]
    fn a_box_frames_its_lines() {
        let got = ansi::strip(&boxed(&["ab".to_string(), String::new()], 4, GREEN));
        assert_eq!(got, "╭──────╮\n│ ab   │\n│      │\n╰──────╯");
    }
}
