//! A one line text input.

use unicode_width::UnicodeWidthChar;

use crate::ansi::{self, Style};

/// The most characters an input takes.
const CHAR_LIMIT: usize = 256;

/// A line of text being typed, with its prompt.
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub prompt: String,
    pub placeholder: String,
    /// How many cells of the text show at once.
    pub width: usize,
    value: Vec<char>,
    cursor: usize,
}

impl TextInput {
    pub fn new() -> Self {
        Self {
            width: 40,
            ..Self::default()
        }
    }

    pub fn value(&self) -> String {
        self.value.iter().collect()
    }

    /// Replaces the text and puts the cursor at its end.
    pub fn set_value(&mut self, s: &str) {
        self.value = s.chars().take(CHAR_LIMIT).collect();
        self.cursor = self.value.len();
    }

    /// Types text at the cursor; control characters are left out.
    pub fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.value.len() >= CHAR_LIMIT {
                break;
            }
            self.value.insert(self.cursor, c);
            self.cursor += 1;
        }
    }

    /// Handles an editing key and reports whether it was one.
    pub fn key(&mut self, key: &str) -> bool {
        match key {
            "left" | "ctrl+b" => self.cursor = self.cursor.saturating_sub(1),
            "right" | "ctrl+f" => self.cursor = (self.cursor + 1).min(self.value.len()),
            "home" | "ctrl+a" => self.cursor = 0,
            "end" | "ctrl+e" => self.cursor = self.value.len(),
            "backspace" | "ctrl+h" => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.value.remove(self.cursor);
                }
            }
            "delete" | "ctrl+d" => {
                if self.cursor < self.value.len() {
                    self.value.remove(self.cursor);
                }
            }
            "ctrl+u" => {
                self.value.drain(..self.cursor);
                self.cursor = 0;
            }
            "ctrl+k" => self.value.truncate(self.cursor),
            "ctrl+w" | "alt+backspace" => {
                let mut start = self.cursor;
                while start > 0 && self.value[start - 1] == ' ' {
                    start -= 1;
                }
                while start > 0 && self.value[start - 1] != ' ' {
                    start -= 1;
                }
                self.value.drain(start..self.cursor);
                self.cursor = start;
            }
            _ => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() => self.insert(key),
                    _ => return false,
                }
            }
        }
        true
    }

    /// Draws the prompt, the text and the cursor.
    pub fn view(&self, placeholder_style: Style) -> String {
        const CURSOR_ON: &str = "\x1b[7m";
        if self.value.is_empty() {
            let mut rest = self.placeholder.chars();
            let first = rest.next().unwrap_or(' ');
            return format!(
                "{}{CURSOR_ON}{first}{}{}",
                self.prompt,
                ansi::RESET,
                placeholder_style.render(rest.as_str())
            );
        }

        // Show the window of the text that holds the cursor.
        let cell = |c: &char| c.width().unwrap_or(0);
        let room = self.width.max(1);
        let mut start = 0;
        let before = |start: usize| {
            self.value[start..self.cursor]
                .iter()
                .map(cell)
                .sum::<usize>()
        };
        while start < self.cursor && before(start) >= room {
            start += 1;
        }
        let mut out = self.prompt.clone();
        let mut used = 0;
        for (i, c) in self.value.iter().enumerate().skip(start) {
            if used + cell(c) > room {
                break;
            }
            used += cell(c);
            if i == self.cursor {
                out.push_str(&format!("{CURSOR_ON}{c}{}", ansi::RESET));
            } else {
                out.push(*c);
            }
        }
        if self.cursor >= self.value.len() {
            out.push_str(&format!("{CURSOR_ON} {}", ansi::RESET));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_editing() {
        let mut input = TextInput::new();
        for k in [
            "a",
            "b",
            "c",
            "left",
            "X",
            "home",
            "delete",
            "end",
            "backspace",
        ] {
            assert!(input.key(k), "{k} is an editing key");
        }
        assert_eq!(input.value(), "bX");
        assert!(!input.key("enter"));
        input.set_value("one two  ");
        input.key("ctrl+w");
        assert_eq!(input.value(), "one ");
    }

    #[test]
    fn view_shows_the_placeholder_until_something_is_typed() {
        let mut input = TextInput::new();
        input.prompt = "/".into();
        input.placeholder = "filter this page".into();
        assert_eq!(ansi::strip(&input.view(Style::new())), "/filter this page");
        input.insert("ab");
        assert_eq!(ansi::strip(&input.view(Style::new())), "/ab ");
    }

    #[test]
    fn long_text_scrolls_with_the_cursor() {
        let mut input = TextInput::new();
        input.width = 5;
        input.set_value("abcdefghij");
        assert_eq!(ansi::strip(&input.view(Style::new())), "ghij ");
    }
}
