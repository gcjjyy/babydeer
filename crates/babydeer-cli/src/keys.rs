//! Single key presses.

use std::{io, time::Duration};

use babydeer_core::CancelToken;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Up,
    Down,
    Home,
    End,
    Escape,
}

/// Turns off echo and line editing for as long as it exists.
#[derive(Debug)]
pub struct Keys<'a> {
    cancel: &'a CancelToken,
}

impl<'a> Keys<'a> {
    pub fn new(cancel: &'a CancelToken) -> io::Result<Self> {
        enable_raw_mode()?;
        Ok(Keys { cancel })
    }

    /// Wait for a key. `None` means that the user has pressed Ctrl+C or that the
    /// program is to stop for another reason.
    pub fn next(&self) -> io::Result<Option<Key>> {
        loop {
            if self.cancel.is_cancelled() {
                return Ok(None);
            }
            if !event::poll(Duration::from_millis(200))? {
                continue;
            }
            let Event::Key(key) = event::read()? else {
                continue;
            };
            // Windows also reports when keys are released.
            if key.kind == KeyEventKind::Release {
                continue;
            }
            let control = key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT);
            return Ok(Some(match key.code {
                KeyCode::Char('c' | 'C' | 'd' | 'D') if control => {
                    self.cancel.cancel();
                    return Ok(None);
                }
                // What some terminals send for Enter and Backspace
                KeyCode::Char('m' | 'j') if control => Key::Enter,
                KeyCode::Char('h') if control => Key::Backspace,
                KeyCode::Char(_) if control => continue,
                KeyCode::Char(c) => Key::Char(c),
                KeyCode::Enter => Key::Enter,
                KeyCode::Backspace => Key::Backspace,
                KeyCode::Up | KeyCode::BackTab => Key::Up,
                KeyCode::Down | KeyCode::Tab => Key::Down,
                KeyCode::Home | KeyCode::PageUp => Key::Home,
                KeyCode::End | KeyCode::PageDown => Key::End,
                KeyCode::Esc => Key::Escape,
                _ => continue,
            }));
        }
    }
}

impl Drop for Keys<'_> {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

/// The letter on the same key of an English keyboard, for people who are typing
/// Korean at the moment.
pub fn latin(c: char) -> char {
    const KOREAN: &str = "ㅁㅠㅊㅇㄷㄹㅎㅗㅑㅓㅏㅣㅡㅜㅐㅔㅂㄱㄴㅅㅕㅍㅈㅌㅛㅋ";
    // With Shift. The other letters stay the same.
    const DOUBLED: [(char, char); 7] = [
        ('ㄸ', 'E'),
        ('ㅃ', 'Q'),
        ('ㄲ', 'R'),
        ('ㅆ', 'T'),
        ('ㅉ', 'W'),
        ('ㅒ', 'O'),
        ('ㅖ', 'P'),
    ];
    if let Some(letter) = KOREAN
        .chars()
        .zip('a'..='z')
        .find(|(korean, _)| *korean == c)
    {
        return letter.1;
    }
    let doubled = DOUBLED.iter().find(|(korean, _)| *korean == c);
    doubled.map_or(c, |(_, letter)| *letter)
}

#[cfg(test)]
mod tests {
    use super::latin;

    #[test]
    fn korean_keyboards_have_the_same_keys() {
        let typed: String = "ㅏㄱㄴㅂㅛㅜㄲkY한".chars().map(latin).collect();
        assert_eq!(typed, "krsqynRkY한");
    }
}
