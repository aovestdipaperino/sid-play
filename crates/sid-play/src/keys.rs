//! Keyboard control while a tune plays live: up and down change the volume,
//! left and right move to the previous and next song, space pauses and
//! resumes, and q, Esc or Ctrl-C stop the tune.
//!
//! Reading single key presses needs the terminal in raw mode, which also stops
//! Ctrl-C from raising a signal; that is why Ctrl-C is handled here as a key.
//! [`Keys`] is a guard: dropping it puts the terminal back, on every exit path
//! including an error or a panic.

use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;

/// What a key press asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Louder,
    Quieter,
    /// Back to the start of the song, or to the song before (see `run`).
    Previous,
    Next,
    Pause,
    Stop,
}

/// The terminal in raw mode, for as long as this lives.
pub struct Keys(());

impl Keys {
    pub fn open() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self(()))
    }

    /// Every command typed since the last call, without waiting for more.
    pub fn poll(&mut self) -> io::Result<Vec<Command>> {
        let mut commands = Vec::new();
        while event::poll(Duration::ZERO)? {
            let Event::Key(key) = event::read()? else {
                continue;
            };
            // Some terminals also report releases and repeats; act on presses.
            if key.kind == KeyEventKind::Release {
                continue;
            }
            let command = match key.code {
                KeyCode::Up => Command::Louder,
                KeyCode::Down => Command::Quieter,
                KeyCode::Left => Command::Previous,
                KeyCode::Right => Command::Next,
                KeyCode::Char(' ') => Command::Pause,
                KeyCode::Char('q' | 'Q') | KeyCode::Esc => Command::Stop,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Command::Stop
                }
                _ => continue,
            };
            commands.push(command);
        }
        Ok(commands)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        // Nothing useful can be done if this fails while unwinding.
        let _ = terminal::disable_raw_mode();
    }
}
