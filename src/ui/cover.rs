//! The album cover beside the player.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::RgbImage;

use super::view::SUBTLE;
use super::{Cmds, Model, Msg, run};
use crate::ansi;
use crate::api;

/// Selects how the album cover is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverMode {
    /// Picks ITerm2 in iTerm2 and Kitty in Ghostty or kitty, both outside
    /// tmux, else Blocks.
    Auto,
    /// Draws the cover image with iTerm2's inline image protocol.
    ITerm2,
    /// Draws the cover image with the kitty graphics protocol's Unicode
    /// placeholders, as Ghostty and kitty support.
    Kitty,
    /// Draws the cover in coloured half blocks, in any terminal with 24-bit
    /// colour.
    Blocks,
    /// Never draws a cover.
    Off,
}

impl CoverMode {
    /// Parses auto, iterm2, kitty, blocks or off.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "auto" | "" => Ok(Self::Auto),
            "iterm2" => Ok(Self::ITerm2),
            "kitty" => Ok(Self::Kitty),
            "blocks" => Ok(Self::Blocks),
            "off" => Ok(Self::Off),
            _ => Err(format!(
                "unknown cover mode {s:?} (want auto, iterm2, kitty, blocks or off)"
            )),
        }
    }

    /// Turns Auto into a concrete mode for the terminal the environment
    /// describes.
    pub fn resolve(self, var: impl Fn(&str) -> Option<String>) -> Self {
        if self != Self::Auto {
            return self;
        }
        let var = |name: &str| var(name).unwrap_or_default();
        if !var("TMUX").is_empty() {
            return Self::Blocks;
        }
        let (program, term) = (var("TERM_PROGRAM"), var("TERM"));
        if program == "iTerm.app" || var("LC_TERMINAL") == "iTerm2" {
            return Self::ITerm2;
        }
        if program == "ghostty"
            || term == "xterm-ghostty"
            || term == "xterm-kitty"
            || !var("KITTY_WINDOW_ID").is_empty()
        {
            return Self::Kitty;
        }
        Self::Blocks
    }
}

/// The cover's height in cells, as spotify_player's default.
pub(super) const COVER_ROWS: usize = 5;
/// A cell's height over its width when the terminal does not report its
/// pixel size.
const DEFAULT_CELL_ASPECT: f64 = 2.0;
/// Bounds how many covers are kept.
const COVER_CACHE_SIZE: usize = 16;
/// Bounds a downloaded cover.
const COVER_MAX_BYTES: u64 = 4 << 20;
/// The one image the kitty protocol shows: a new cover replaces it, so the
/// terminal never holds more than one.
const KITTY_IMAGE_ID: u32 = 1;
/// Bounds the side of the image sent to the terminal; the cover is a few
/// cells, so a full size cover would only cost bandwidth.
const KITTY_MAX_PIXELS: u32 = 256;
/// The most base64 bytes one kitty graphics escape carries.
const KITTY_CHUNK_SIZE: usize = 4096;
/// The character kitty draws a virtual placement's image over.
const KITTY_PLACEHOLDER: char = '\u{10EEEE}';
/// Smaller windows hide the cover.
pub(super) const COVER_MIN_HEIGHT: usize = 20;
const COVER_MIN_WIDTH: usize = 60;
/// How long a cover may take to download.
const COVER_TIMEOUT: Duration = Duration::from_secs(10);

/// A downloaded cover.
pub struct CoverImage {
    /// As downloaded, sent to iTerm2 as is.
    data: Vec<u8>,
    img: RgbImage,

    /// The half block rendering, and the columns it was made for.
    blocks: RefCell<Option<(usize, Vec<String>)>>,
    /// The kitty transmission, and the columns it was made for.
    kitty: RefCell<Option<(usize, String)>>,
}

impl CoverImage {
    fn new(data: Vec<u8>, img: RgbImage) -> Self {
        Self {
            data,
            img,
            blocks: RefCell::new(None),
            kitty: RefCell::new(None),
        }
    }
}

/// Caches downloaded covers by URL.
#[derive(Default)]
pub(super) struct Covers {
    images: HashMap<String, CoverImage>,
    order: Vec<String>,
    pub(super) pending: HashSet<String>,
    failed: HashSet<String>,
}

impl Covers {
    fn get(&self, url: &str) -> Option<&CoverImage> {
        self.images.get(url)
    }

    fn put(&mut self, url: String, img: CoverImage) {
        if self.images.insert(url.clone(), img).is_none() {
            self.order.push(url);
        }
        while self.order.len() > COVER_CACHE_SIZE {
            let oldest = self.order.remove(0);
            self.images.remove(&oldest);
        }
    }
}

/// The cover of a track, or "".
fn cover_url(t: Option<&api::Track>) -> &str {
    t.and_then(|t| t.album_cover_url.as_deref()).unwrap_or("")
}

pub(super) fn fetch_cover(url: &str) -> Cmds {
    let url = url.to_string();
    run(move || {
        let res = download_cover(&url);
        Msg::Cover { url, res }
    })
}

fn download_cover(url: &str) -> Result<CoverImage, String> {
    let data = api::download(url, COVER_TIMEOUT, COVER_MAX_BYTES)?;
    let img = image::load_from_memory(&data)
        .map_err(|e| e.to_string())?
        .to_rgb8();
    Ok(CoverImage::new(data, img))
}

impl Model {
    /// Reports whether the player shows the cover.
    pub(super) fn show_cover(&self) -> bool {
        self.cover_mode != CoverMode::Off
            && !self.cover_off
            && self.height >= COVER_MIN_HEIGHT
            && self.width >= COVER_MIN_WIDTH
    }

    /// The cover's width in cells, so that COVER_ROWS rows make a square on
    /// this terminal's cells.
    pub(super) fn cover_cols(&self) -> usize {
        let aspect = if self.cell_aspect > 0.0 {
            self.cell_aspect
        } else {
            DEFAULT_CELL_ASPECT
        };
        ((COVER_ROWS as f64 * aspect).round() as usize).max(4)
    }

    /// Loads the covers of the playing and the upcoming track that are
    /// neither cached, loading nor failed before.
    pub(super) fn fetch_covers(&mut self) -> Cmds {
        if self.cover_mode == CoverMode::Off || self.cover_off {
            return vec![];
        }
        let Some(st) = &self.status else {
            return vec![];
        };
        let urls = [
            cover_url(st.track.as_deref()),
            cover_url(st.next_track.as_deref()),
        ];
        let mut cmds = vec![];
        for url in urls
            .into_iter()
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
        {
            let covers = &mut self.covers;
            if covers.get(&url).is_some()
                || covers.pending.contains(&url)
                || covers.failed.contains(&url)
            {
                continue;
            }
            cmds.extend(fetch_cover(&url));
            covers.pending.insert(url);
        }
        cmds
    }

    pub(super) fn apply_cover(&mut self, url: String, res: Result<CoverImage, String>) {
        self.covers.pending.remove(&url);
        match res {
            Ok(cover) => self.covers.put(url, cover),
            Err(_) => {
                self.covers.failed.insert(url);
            }
        }
    }

    /// Returns the cover's rows, each exactly cover_cols cells wide.
    ///
    /// With kitty the first row also carries the image, sent once per cover
    /// and width, and every row is placeholder text the terminal draws the
    /// image over; the renderer treats it as any other text. The
    /// transmission only changes with the cover, so it is resent only then.
    ///
    /// With iTerm2 the first row carries the image: it clears the cell box
    /// and draws the image into it, both with the cursor saved and restored,
    /// and every row then skips the box with a cursor movement instead of
    /// writing into it. The renderer rewrites a changed row from its start,
    /// so writing spaces there would erase the image; a cursor movement
    /// leaves the cells alone. The image escape only changes with the track,
    /// so it is resent only then.
    pub(super) fn cover_cells(&self) -> Vec<String> {
        let cols = self.cover_cols();
        let Some(cover) = self
            .covers
            .get(cover_url(self.current_track().map(|t| t.as_ref())))
        else {
            return cover_placeholder(cols);
        };

        match self.cover_mode {
            CoverMode::Kitty => {
                let mut cached = cover.kitty.borrow_mut();
                if cached
                    .as_ref()
                    .is_none_or(|(for_cols, _)| *for_cols != cols)
                {
                    let tmux = std::env::var("TMUX").is_ok_and(|v| !v.is_empty());
                    *cached = Some((cols, kitty_transmit(&cover.img, cols, COVER_ROWS, tmux)));
                }
                let mut rows = kitty_placeholders(KITTY_IMAGE_ID, cols, COVER_ROWS);
                if let Some((_, transmission)) = cached.as_ref() {
                    rows[0].insert_str(0, transmission);
                }
                rows
            }
            CoverMode::ITerm2 => {
                let skip = cursor_forward(cols);
                let mut rows = vec![skip.clone(); COVER_ROWS];
                rows[0] = iterm2_image(&cover.data, cols, COVER_ROWS) + &skip;
                rows
            }
            _ => {
                let mut cached = cover.blocks.borrow_mut();
                if cached
                    .as_ref()
                    .is_none_or(|(for_cols, _)| *for_cols != cols)
                {
                    *cached = Some((cols, render_half_blocks(&cover.img, cols, COVER_ROWS)));
                }
                cached
                    .as_ref()
                    .map(|(_, rows)| rows.clone())
                    .unwrap_or_default()
            }
        }
    }
}

/// Moves the cursor n cells to the right.
fn cursor_forward(n: usize) -> String {
    format!("\x1b[{n}C")
}

/// Clears a cols × rows cell box at the cursor and draws data into it with
/// iTerm2's inline image protocol, leaving the cursor where it was.
fn iterm2_image(data: &[u8], cols: usize, rows: usize) -> String {
    const SAVE_CURSOR: &str = "\x1b7";
    const RESTORE_CURSOR: &str = "\x1b8";
    let mut s = String::from(SAVE_CURSOR);
    for i in 0..rows {
        if i > 0 {
            s.push_str("\x1b[B"); // cursor down
        }
        s.push_str(&format!("\x1b[{cols}X")); // erase characters
    }
    s.push_str(RESTORE_CURSOR);
    s.push_str(SAVE_CURSOR);
    s.push_str(&format!(
        "\x1b]1337;File=size={};width={cols};height={rows};inline=1:{}\x07",
        data.len(),
        BASE64.encode(data)
    ));
    s.push_str(RESTORE_CURSOR);
    s
}

/// Sends img to the terminal as the kitty image KITTY_IMAGE_ID, with a
/// virtual placement of cols × rows cells that kitty_placeholders shows. The
/// terminal answers nothing (q=2), so no reply lands in respot's input. In
/// tmux every chunk is passed through to the outer terminal.
fn kitty_transmit(img: &RgbImage, cols: usize, rows: usize, tmux: bool) -> String {
    let mut png = Vec::new();
    if shrink(img, KITTY_MAX_PIXELS)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .is_err()
    {
        return String::new();
    }
    let payload = BASE64.encode(png);

    // Every chunk but the last is full; the last says no more follow.
    let mut chunks: Vec<&str> = Vec::new();
    let mut rest = payload.as_str();
    while rest.len() >= KITTY_CHUNK_SIZE {
        let (chunk, tail) = rest.split_at(KITTY_CHUNK_SIZE);
        chunks.push(chunk);
        rest = tail;
    }
    chunks.push(rest);

    let mut out = String::new();
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.into_iter().enumerate() {
        let mut opts = if i == 0 {
            format!("f=100,q=2,i={KITTY_IMAGE_ID},U=1,c={cols},r={rows},a=T")
        } else {
            "q=2".to_string()
        };
        if last > 0 {
            opts.push_str(if i == last { ",m=0" } else { ",m=1" });
        }
        let mut escape = format!("\x1b_G{opts}");
        if !chunk.is_empty() {
            escape.push(';');
            escape.push_str(chunk);
        }
        escape.push_str("\x1b\\");
        out.push_str(&if tmux {
            tmux_passthrough(&escape)
        } else {
            escape
        });
    }
    out
}

/// Wraps an escape sequence so that tmux hands it to the outer terminal.
fn tmux_passthrough(seq: &str) -> String {
    format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
}

include!("diacritics.rs");

fn diacritic(i: usize) -> char {
    DIACRITICS.get(i).copied().unwrap_or(DIACRITICS[0])
}

/// Returns rows of cols cells that show the image with id through its
/// virtual placement: each cell is the placeholder character with its row
/// and column as diacritics, coloured with the image id.
fn kitty_placeholders(id: u32, cols: usize, rows: usize) -> Vec<String> {
    let fg = format!(
        "\x1b[38;2;{};{};{}m",
        id >> 16 & 0xff,
        id >> 8 & 0xff,
        id & 0xff
    );
    (0..rows)
        .map(|y| {
            let mut line = fg.clone();
            for x in 0..cols {
                line.extend([KITTY_PLACEHOLDER, diacritic(y), diacritic(x)]);
            }
            line.push_str("\x1b[39m");
            line
        })
        .collect()
}

/// Scales img down so that neither side exceeds limit pixels.
fn shrink(img: &RgbImage, limit: u32) -> RgbImage {
    let (iw, ih) = img.dimensions();
    if iw <= limit && ih <= limit {
        return img.clone();
    }
    let (w, h) = if iw > ih {
        (limit, (ih * limit / iw).max(1))
    } else {
        ((iw * limit / ih).max(1), limit)
    };
    let px = downscale(img, w as usize, h as usize);
    RgbImage::from_fn(w, h, |x, y| image::Rgb(px[y as usize][x as usize]))
}

/// Averages img into a w × h grid of pixels.
fn downscale(img: &RgbImage, w: usize, h: usize) -> Vec<Vec<[u8; 3]>> {
    let (iw, ih) = (img.width() as usize, img.height() as usize);
    let mut out = vec![vec![[0u8; 3]; w]; h];
    if iw == 0 || ih == 0 {
        return out;
    }
    for (y, row) in out.iter_mut().enumerate() {
        let y0 = (y * ih / h).min(ih - 1);
        let y1 = ((y + 1) * ih / h).clamp(y0 + 1, ih);
        for (x, cell) in row.iter_mut().enumerate() {
            let x0 = (x * iw / w).min(iw - 1);
            let x1 = ((x + 1) * iw / w).clamp(x0 + 1, iw);
            let mut sum = [0u64; 3];
            for py in y0..y1 {
                for px in x0..x1 {
                    let p = img.get_pixel(px as u32, py as u32).0;
                    for (total, channel) in sum.iter_mut().zip(p) {
                        *total += u64::from(channel);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            *cell = sum.map(|total| (total / n) as u8);
        }
    }
    out
}

/// Draws img in cols × rows cells: every cell is an upper half block whose
/// foreground is the upper pixel and background the lower.
fn render_half_blocks(img: &RgbImage, cols: usize, rows: usize) -> Vec<String> {
    let px = downscale(img, cols, rows * 2);
    px.chunks(2)
        .map(|pair| {
            let mut line = String::new();
            for ([tr, tg, tb], [br, bg, bb]) in pair[0].iter().zip(&pair[1]) {
                line.push_str(&format!(
                    "\x1b[38;2;{tr};{tg};{tb}m\x1b[48;2;{br};{bg};{bb}m▀"
                ));
            }
            line.push_str(ansi::RESET);
            line
        })
        .collect()
}

/// Fills the cover's cells while there is no cover.
fn cover_placeholder(cols: usize) -> Vec<String> {
    vec![SUBTLE.render(&"░".repeat(cols)); COVER_ROWS]
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A 4×4 image: red top half, blue bottom half.
    pub fn quadrants() -> RgbImage {
        RgbImage::from_fn(4, 4, |_, y| {
            image::Rgb(if y >= 2 { [0, 0, 255] } else { [255, 0, 0] })
        })
    }

    /// An image of noise, so that its PNG needs several chunks.
    fn noise(w: u32, h: u32) -> RgbImage {
        let mut seed: u32 = 1;
        RgbImage::from_fn(w, h, |_, _| {
            let mut next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            };
            image::Rgb([next(), next(), next()])
        })
    }

    #[test]
    fn downscale_averages() {
        let px = downscale(&quadrants(), 1, 2);
        assert_eq!(
            (px[0][0], px[1][0]),
            ([255, 0, 0], [0, 0, 255]),
            "want red over blue"
        );
        let [r, _, b] = downscale(&quadrants(), 1, 1)[0][0];
        assert!(
            (120..=135).contains(&r) && (120..=135).contains(&b),
            "one pixel must average both halves"
        );
    }

    #[test]
    fn half_blocks_are_the_upper_pixel_over_the_lower() {
        let lines = render_half_blocks(&quadrants(), 2, 1);
        assert_eq!(lines.len(), 1);
        assert_eq!(ansi::width(&lines[0]), 2);
        assert!(
            lines[0].contains("\x1b[38;2;255;0;0m\x1b[48;2;0;0;255m▀"),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn the_cache_is_bounded() {
        let mut c = Covers::default();
        for i in 0..COVER_CACHE_SIZE + 3 {
            c.put(
                format!("cover {i}"),
                CoverImage::new(vec![], RgbImage::new(1, 1)),
            );
        }
        assert_eq!(c.images.len(), COVER_CACHE_SIZE);
        assert!(
            c.get("cover 0").is_none(),
            "the oldest cover must be dropped"
        );
        assert!(c.get("cover 3").is_some());
    }

    #[test]
    fn cover_modes_parse() {
        for (s, want) in [
            ("auto", CoverMode::Auto),
            ("iterm2", CoverMode::ITerm2),
            ("kitty", CoverMode::Kitty),
            ("blocks", CoverMode::Blocks),
            ("off", CoverMode::Off),
        ] {
            assert_eq!(CoverMode::parse(s), Ok(want));
        }
        assert!(
            CoverMode::parse("sixel").is_err(),
            "unknown modes must be rejected"
        );
    }

    #[test]
    fn auto_picks_the_mode_for_the_terminal() {
        let resolve = |env: &[(&str, &str)]| {
            CoverMode::Auto.resolve(|name| {
                env.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            })
        };
        assert_eq!(resolve(&[("TERM_PROGRAM", "iTerm.app")]), CoverMode::ITerm2);
        assert_eq!(
            resolve(&[
                ("TERM_PROGRAM", "iTerm.app"),
                ("TMUX", "/tmp/tmux-501/default,1,0")
            ]),
            CoverMode::Blocks,
            "inside tmux the images would not pass through"
        );
        assert_eq!(
            resolve(&[("TERM_PROGRAM", "Apple_Terminal")]),
            CoverMode::Blocks
        );
        assert_eq!(
            resolve(&[("TERM_PROGRAM", "ghostty"), ("TERM", "xterm-ghostty")]),
            CoverMode::Kitty
        );
        assert_eq!(resolve(&[("TERM", "xterm-kitty")]), CoverMode::Kitty);
        assert_eq!(
            resolve(&[
                ("TERM", "xterm-kitty"),
                ("TMUX", "/tmp/tmux-501/default,1,0")
            ]),
            CoverMode::Blocks,
            "inside tmux, where passthrough may be off, blocks are the safe default"
        );
        assert_eq!(CoverMode::Kitty.resolve(|_| None), CoverMode::Kitty);
    }

    #[test]
    fn placeholders_name_their_row_and_column() {
        let rows = kitty_placeholders(0x01_02_03, 3, 2);
        assert!(
            rows[0].starts_with("\x1b[38;2;1;2;3m"),
            "the image id is the foreground colour"
        );
        let cell: String = [KITTY_PLACEHOLDER, diacritic(1), diacritic(2)]
            .iter()
            .collect();
        assert!(
            rows[1].contains(&cell),
            "a cell names its row and column with diacritics"
        );
        assert_eq!(ansi::width(&rows[1]), 3);
    }

    #[test]
    fn a_large_image_is_sent_in_chunks_and_through_tmux() {
        let img = noise(256, 256);
        let sent = kitty_transmit(&img, 10, 5, false);
        let chunks: Vec<&str> = sent.split("\x1b_G").skip(1).collect();
        assert!(
            chunks.len() >= 2,
            "a large image must be sent in chunks, got {}",
            chunks.len()
        );
        assert!(
            chunks[0].starts_with("f=100,q=2,i=1,U=1,c=10,r=5,a=T,m=1;"),
            "{:?}",
            &chunks[0][..40]
        );
        assert!(
            chunks[chunks.len() - 1].starts_with("q=2,m=0"),
            "the last chunk must say no more follow"
        );

        let wrapped = kitty_transmit(&img, 10, 5, true);
        assert!(wrapped.starts_with("\x1bPtmux;"));
        assert_eq!(
            wrapped.matches("\x1bPtmux;").count(),
            chunks.len(),
            "every chunk must be passed through"
        );
    }

    #[test]
    fn a_small_image_is_sent_in_one_piece() {
        let sent = kitty_transmit(&quadrants(), 10, 5, false);
        assert_eq!(sent.matches("\x1b_G").count(), 1);
        assert!(
            !sent.contains("m="),
            "a single chunk says nothing about more"
        );
    }

    #[test]
    fn shrink_bounds_the_longer_side() {
        assert_eq!(
            shrink(&RgbImage::new(640, 320), 256).dimensions(),
            (256, 128)
        );
        assert_eq!(
            shrink(&RgbImage::new(100, 100), 256).dimensions(),
            (100, 100)
        );
    }
}
