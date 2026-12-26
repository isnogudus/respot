//! Running the UI in the terminal: reading keys, doing the model's work off
//! the UI thread and drawing what changed.

use std::io::{self, Write};
use std::sync::mpsc::{self, Sender};
use std::thread;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal;

use crate::ansi;
use crate::api::Client;
use crate::ui::{Cmd, Cmds, Model, Msg};

/// Enters the alternate screen, hides the cursor, turns off line wrapping
/// and asks for pastes in brackets.
const ENTER: &str = "\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?2004h\x1b[2J";
/// Undoes ENTER.
const LEAVE: &str = "\x1b[?2004l\x1b[?7h\x1b[?25h\x1b[?1049l";

/// Puts the terminal back as it was when dropped.
struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        out.write_all(ENTER.as_bytes())?;
        out.flush()?;
        Ok(Self)
    }

    fn restore() {
        let mut out = io::stdout();
        let _ = out.write_all(LEAVE.as_bytes());
        let _ = out.flush();
        let _ = terminal::disable_raw_mode();
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        Self::restore();
    }
}

/// Draws frames, rewriting only the lines that changed. A changed line is
/// rewritten from its start and cleared after its end, which the cover
/// relies on, see `Model::cover_cells`.
#[derive(Default)]
struct Renderer {
    last: Vec<String>,
}

impl Renderer {
    /// Forgets what is on screen, so that the next frame draws every line.
    fn reset(&mut self) {
        self.last.clear();
    }

    /// Returns what to write to turn the last frame into lines.
    fn diff(&mut self, lines: Vec<String>) -> String {
        const ERASE_TO_END: &str = "\x1b[K";
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            if self.last.get(i) != Some(line) {
                out.push_str(&format!(
                    "\x1b[{};1H{line}{}{ERASE_TO_END}",
                    i + 1,
                    ansi::RESET
                ));
            }
        }
        for i in lines.len()..self.last.len() {
            out.push_str(&format!("\x1b[{};1H{ERASE_TO_END}", i + 1));
        }
        self.last = lines;
        out
    }

    fn draw(&mut self, lines: Vec<String>) -> io::Result<()> {
        let changes = self.diff(lines);
        if changes.is_empty() {
            return Ok(());
        }
        // Synchronized output keeps a half drawn frame off the screen.
        let mut out = io::stdout().lock();
        write!(out, "\x1b[?2026h{changes}\x1b[?2026l")?;
        out.flush()
    }
}

/// Names a key as the model knows it: "a", "enter", "shift+left", "ctrl+r".
fn key_name(key: KeyEvent) -> Option<String> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let (ctrl, alt, shift) = (
        key.modifiers.contains(KeyModifiers::CONTROL),
        key.modifiers.contains(KeyModifiers::ALT),
        key.modifiers.contains(KeyModifiers::SHIFT),
    );
    let name = match key.code {
        KeyCode::Char(c) if ctrl => return Some(format!("ctrl+{}", c.to_ascii_lowercase())),
        KeyCode::Char(c) if alt => return Some(format!("alt+{c}")),
        KeyCode::Char(c) => return Some(c.to_string()),
        KeyCode::Enter => "enter",
        KeyCode::Esc => "esc",
        KeyCode::Backspace if alt => return Some("alt+backspace".into()),
        KeyCode::Backspace => "backspace",
        KeyCode::Delete => "delete",
        KeyCode::Tab => "tab",
        KeyCode::Up => "up",
        KeyCode::Down => "down",
        KeyCode::Left => "left",
        KeyCode::Right => "right",
        KeyCode::Home => "home",
        KeyCode::End => "end",
        KeyCode::PageUp => "pgup",
        KeyCode::PageDown => "pgdown",
        _ => return None,
    };
    Some(if shift {
        format!("shift+{name}")
    } else {
        name.to_string()
    })
}

/// The window's size, with a cell's height over its width in pixels, or 0
/// when the terminal does not report its pixel size.
fn resize_msg() -> Msg {
    let (cols, rows) = terminal::size().unwrap_or((80, 24));
    let cell_aspect = match terminal::window_size() {
        Ok(ws) if ws.rows > 0 && ws.columns > 0 && ws.width > 0 && ws.height > 0 => {
            (f64::from(ws.height) / f64::from(ws.rows))
                / (f64::from(ws.width) / f64::from(ws.columns))
        }
        _ => 0.0,
    };
    Msg::Resize {
        width: usize::from(cols),
        height: usize::from(rows),
        cell_aspect,
    }
}

/// Starts the model's commands, each on a thread of its own. Reports
/// whether one of them ends the program.
fn start(cmds: Cmds, tx: &Sender<Msg>) -> bool {
    let mut quit = false;
    for cmd in cmds {
        let tx = tx.clone();
        match cmd {
            Cmd::Quit => quit = true,
            Cmd::Run(work) => {
                thread::spawn(move || {
                    let _ = tx.send(work());
                });
            }
            Cmd::After(wait, msg) => {
                thread::spawn(move || {
                    thread::sleep(wait);
                    let _ = tx.send(*msg);
                });
            }
        }
    }
    quit
}

/// Finds out what the terminal can show, before the UI takes it over.
fn detect_terminal() {
    use terminal_colorsaurus::{QueryOptions, ThemeMode, theme_mode};
    let profile = ansi::detect_profile(|name| std::env::var(name).ok());
    // Without an answer, as in a terminal that does not tell, assume dark.
    let dark = !matches!(theme_mode(QueryOptions::default()), Ok(ThemeMode::Light));
    ansi::set_terminal(profile, dark);
}

/// Runs the UI until the user quits. events is a client for the event
/// stream, which blocks on its own connection.
pub fn run(mut model: Model, events: Client) -> io::Result<()> {
    detect_terminal();

    let (tx, rx) = mpsc::channel::<Msg>();

    let default_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The player catches and reports what goes wrong in there.
        if crate::engine::output::opening() {
            return;
        }
        Screen::restore();
        default_panic(info);
    }));
    let _screen = Screen::enter()?;

    let keys = tx.clone();
    thread::spawn(move || {
        loop {
            let msg = match event::read() {
                Ok(Event::Key(key)) => key_name(key).map(Msg::Key),
                Ok(Event::Paste(text)) => Some(Msg::Paste(text)),
                Ok(Event::Resize(..)) => Some(resize_msg()),
                Ok(_) => None,
                Err(_) => return,
            };
            if let Some(msg) = msg
                && keys.send(msg).is_err()
            {
                return;
            }
        }
    });

    let (on_event, on_conn) = (tx.clone(), tx.clone());
    thread::spawn(move || {
        events.stream_events(
            move |ev| {
                let _ = on_event.send(Msg::Event(ev));
            },
            move |up| {
                let _ = on_conn.send(Msg::WsState(up));
            },
        );
    });

    let mut renderer = Renderer::default();
    model.update(resize_msg());
    start(model.init(), &tx);
    renderer.draw(model.view())?;

    while let Ok(first) = rx.recv() {
        // Take in everything that is waiting before drawing once.
        let mut next = Some(first);
        while let Some(msg) = next {
            if matches!(msg, Msg::Resize { .. }) {
                renderer.reset();
                let mut out = io::stdout().lock();
                out.write_all(b"\x1b[2J")?;
            }
            if start(model.update(msg), &tx) {
                return Ok(());
            }
            next = rx.try_recv().ok();
        }
        renderer.draw(model.view())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_changed_lines_are_rewritten() {
        let mut r = Renderer::default();
        let first = r.diff(lines(&["one", "two", "three"]));
        assert!(first.contains("\x1b[1;1Hone") && first.contains("\x1b[3;1Hthree"));

        let second = r.diff(lines(&["one", "TWO", "three"]));
        assert_eq!(
            second, "\x1b[2;1HTWO\x1b[0m\x1b[K",
            "an unchanged line, as the cover's image row, is not resent"
        );

        assert_eq!(r.diff(lines(&["one", "TWO", "three"])), "");
    }

    #[test]
    fn lines_that_went_are_cleared() {
        let mut r = Renderer::default();
        r.diff(lines(&["one", "two"]));
        assert_eq!(r.diff(lines(&["one"])), "\x1b[2;1H\x1b[K");
    }

    #[test]
    fn a_reset_draws_everything_again() {
        let mut r = Renderer::default();
        r.diff(lines(&["one"]));
        r.reset();
        assert!(r.diff(lines(&["one"])).contains("one"));
    }

    #[test]
    fn keys_are_named_as_the_model_knows_them() {
        let key = |code, modifiers| key_name(KeyEvent::new(code, modifiers));
        assert_eq!(
            key(KeyCode::Char('q'), KeyModifiers::NONE).as_deref(),
            Some("q")
        );
        assert_eq!(
            key(KeyCode::Char('A'), KeyModifiers::SHIFT).as_deref(),
            Some("A")
        );
        assert_eq!(
            key(KeyCode::Char(' '), KeyModifiers::NONE).as_deref(),
            Some(" ")
        );
        assert_eq!(
            key(KeyCode::Char('r'), KeyModifiers::CONTROL).as_deref(),
            Some("ctrl+r")
        );
        assert_eq!(
            key(KeyCode::Left, KeyModifiers::SHIFT).as_deref(),
            Some("shift+left")
        );
        assert_eq!(
            key(KeyCode::PageDown, KeyModifiers::NONE).as_deref(),
            Some("pgdown")
        );
        assert_eq!(
            key(KeyCode::Enter, KeyModifiers::NONE).as_deref(),
            Some("enter")
        );
        assert_eq!(key(KeyCode::F(5), KeyModifiers::NONE), None);
    }
}
