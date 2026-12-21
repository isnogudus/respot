//! The cover as the model shows it.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use super::daemon::serve_bytes;
use super::*;
use crate::ui::cover::tests::quadrants;
use crate::ui::cover::{COVER_MIN_HEIGHT, COVER_ROWS, fetch_cover};

/// Serves the quadrants image and returns its URL.
fn serve_cover() -> String {
    let mut png = Vec::new();
    quadrants()
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    format!("{}/cover.png", serve_bytes(png))
}

fn status_with_cover(url: &str) -> Msg {
    let mut st = status_of(TEST_CTX, Some(1));
    st.track = Some(Arc::new(api::Track {
        album_cover_url: Some(url.to_string()),
        ..test_track(1)
    }));
    Msg::Status(Ok(Some(st)))
}

/// Makes m play track 1 with the cover at url, fetched.
fn play_with_cover(m: &mut Model, url: &str) {
    m.update(status_with_cover(url));
    assert!(
        m.covers.pending.contains(url),
        "a new cover must be fetched"
    );
    assert!(
        m.fetch_covers().is_empty(),
        "a pending cover must not be fetched twice"
    );
    let fetched = answer(fetch_cover(url));
    m.update(fetched);
}

/// The image row must stay the same while the track plays, so that it is not
/// resent: only the rows beside the image change every second.
fn assert_image_row_stays(m: &mut Model) {
    let first = m.view()[1].clone();
    m.status_at -= Duration::from_secs(5);
    assert_eq!(
        m.view()[1],
        first,
        "the image row changed with the position"
    );
}

#[test]
fn blocks_cover() {
    let mut m = new_test_model();
    play_with_cover(&mut m, &serve_cover());
    let rows = m.cover_cells();
    assert_eq!(rows.len(), COVER_ROWS);
    assert_eq!(ansi::width(&rows[0]), m.cover_cols());
    assert!(
        view(&m).contains("\x1b[38;2;255;0;0m"),
        "the player must show the cover"
    );
}

#[test]
fn iterm2_cover() {
    let mut m = new_test_model();
    m.cover_mode = CoverMode::ITerm2;
    play_with_cover(&mut m, &serve_cover());
    let cols = m.cover_cols();

    let rows = m.cover_cells();
    assert!(
        rows[0].contains("\x1b]1337;File="),
        "the first row must draw the image"
    );
    assert!(
        rows[0].contains(&format!("width={cols};height={COVER_ROWS};inline=1")),
        "the image must fill the cover's cells"
    );
    let skip = format!("\x1b[{cols}C");
    for (i, r) in rows.iter().enumerate() {
        assert!(r.ends_with(&skip), "row {i} must skip the image cells");
        assert!(
            !ansi::strip(r).contains(['░', '▀', ' ']),
            "row {i} must not write into the image cells: {:?}",
            ansi::strip(r)
        );
        assert!(
            i == 0 || !r.contains("1337"),
            "only the first row may carry the image"
        );
    }
    assert_image_row_stays(&mut m);
}

#[test]
fn kitty_cover() {
    let mut m = new_test_model();
    m.cover_mode = CoverMode::Kitty;
    play_with_cover(&mut m, &serve_cover());
    let cols = m.cover_cols();

    let rows = m.cover_cells();
    assert_eq!(rows.len(), COVER_ROWS);
    for opt in [
        "a=T",
        "U=1",
        "q=2",
        "i=1",
        "f=100",
        &format!("c={cols}"),
        &format!("r={COVER_ROWS}"),
    ] {
        assert!(
            rows[0].contains(opt),
            "the first row must send the image as a virtual placement with {opt}"
        );
    }
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(ansi::width(r), cols, "row {i}");
        assert!(
            i == 0 || !r.contains("\x1b_G"),
            "only the first row may carry the image"
        );
    }
    assert_image_row_stays(&mut m);
}

#[test]
fn cover_cols_follow_cell_aspect() {
    let mut m = new_test_model();
    m.cell_aspect = 0.0;
    assert_eq!(m.cover_cols(), 10, "default");
    m.cell_aspect = 17.0 / 8.0;
    assert_eq!(m.cover_cols(), 11, "8×17 px cells");
}

#[test]
fn cover_toggle_and_small_windows() {
    let mut m = new_test_model(); // 100 × 30
    assert!(m.show_cover(), "the cover shows in a 100 × 30 window");
    let full = m.list_height();
    key(&mut m, "i");
    assert!(
        !m.show_cover() && m.list_height() > full,
        "i hides the cover and gives the rows to the list"
    );
    key(&mut m, "i");
    m.update(Msg::Resize {
        width: 100,
        height: COVER_MIN_HEIGHT - 1,
        cell_aspect: 0.0,
    });
    assert!(!m.show_cover(), "a small window hides the cover");
}

#[test]
fn failed_cover_is_not_retried() {
    let mut m = new_test_model();
    let url = "http://127.0.0.1:1/cover.jpg";
    m.update(Msg::Cover {
        url: url.into(),
        res: Err("refused".into()),
    });
    m.update(status_with_cover(url));
    assert!(
        !m.covers.pending.contains(url),
        "a failed cover must not be fetched again"
    );
}
