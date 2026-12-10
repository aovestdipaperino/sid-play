//! Keyboard control while a tune plays live: up and down change the volume,
//! left and right move to the previous and next song when tapped and rewind
//! or fast-forward while held, space pauses and resumes, and q, Esc or Ctrl-C
//! stop the tune.
//!
//! Reading single key presses needs the terminal in raw mode, which also stops
//! Ctrl-C from raising a signal; that is why Ctrl-C is handled here as a key.
//! [`Keys`] is a guard: dropping it puts the terminal back, on every exit path
//! including an error or a panic.
//!
//! Telling a tap from a hold needs to know when a key is let go. A terminal
//! that speaks the kitty keyboard protocol (kitty, WezTerm, Ghostty, foot,
//! recent iTerm2) and the Windows console report releases. Most others,
//! Terminal.app among them, report only presses, so there a hold shows as the
//! keyboard's auto-repeat: a second press after the repeat delay, then a quick
//! stream of them. [`Arrows`] reads both.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, Event, KeyCode, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::{execute, terminal};

/// Which way an arrow points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

/// What the keys ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Louder,
    Quieter,
    /// A tap on left: back to the start of the song, or to the song before
    /// (see `run`).
    Previous,
    /// A tap on right.
    Next,
    /// An arrow is being held: rewind or fast-forward until `ScrubEnd`.
    Scrub(Direction),
    ScrubEnd,
    Pause,
    Stop,
}

/// Without release reports: how long after the last press with no other
/// before taps are acted on. It has to outlast the keyboard's repeat delay,
/// or the first auto-repeat of a hold would read as a second tap; 660 ms is
/// X11's default, the longest in common use. Once a hold has been seen the
/// real delay is known and this shrinks to fit it (see `Arrows::learn`).
const TAP_SETTLE: Duration = Duration::from_millis(700);
/// The shortest settle `learn` allows.
const MIN_SETTLE: Duration = Duration::from_millis(250);
/// Presses this close together after the first are auto-repeat. Repeats come
/// every 30-100 ms; the extra allows for presses being read in batches.
const REPEAT_GAP: Duration = Duration::from_millis(200);
/// Without release reports: a hold ends when the repeats stop for this long.
const RELEASE_GAP: Duration = Duration::from_millis(250);
/// With release reports: a key down this long is held, repeats or not.
const HOLD_AFTER: Duration = Duration::from_millis(400);

/// Where the left and right arrows stand between key events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrowState {
    Idle,
    /// Pressed, not yet known to be a tap or a hold. `presses` counts quick
    /// taps not yet acted on; `first` and `last` are when the first and the
    /// latest arrived, and `second` how long after the first the second did.
    Pressed {
        direction: Direction,
        presses: u32,
        first: Instant,
        last: Instant,
        second: Option<Duration>,
    },
    /// Held: scrubbing. `last` is when the latest press or repeat arrived.
    Held {
        direction: Direction,
        last: Instant,
    },
}

/// Turns arrow key events, with the times they were read, into taps and
/// holds.
#[derive(Debug)]
struct Arrows {
    state: ArrowState,
    /// Whether the terminal reports releases (and marks repeats).
    releases: bool,
    settle: Duration,
}

impl Arrows {
    fn new(releases: bool) -> Self {
        Self {
            state: ArrowState::Idle,
            releases,
            settle: TAP_SETTLE,
        }
    }

    /// The arrow went down, or auto-repeated (`repeat` is only ever true when
    /// the terminal says so).
    fn press(&mut self, direction: Direction, repeat: bool, now: Instant, out: &mut Vec<Command>) {
        self.state = match self.state {
            ArrowState::Pressed {
                direction: d,
                presses,
                first,
                last,
                second,
            } if d == direction => {
                let streaming = !self.releases
                    && presses >= 2
                    && now.saturating_duration_since(last) <= REPEAT_GAP;
                if repeat || streaming {
                    if let (false, 2, Some(delay)) = (self.releases, presses, second) {
                        self.learn(delay);
                    }
                    out.push(Command::Scrub(direction));
                    ArrowState::Held {
                        direction,
                        last: now,
                    }
                } else {
                    ArrowState::Pressed {
                        direction,
                        presses: presses + 1,
                        first,
                        last: now,
                        second: second.or(Some(now.saturating_duration_since(first))),
                    }
                }
            }
            ArrowState::Held { direction: d, .. } if d == direction => ArrowState::Held {
                direction,
                last: now,
            },
            _ => {
                self.settle_now(out);
                ArrowState::Pressed {
                    direction,
                    presses: 1,
                    first: now,
                    last: now,
                    second: None,
                }
            }
        };
    }

    /// The arrow came up (only from a terminal that reports releases).
    fn release(&mut self, direction: Direction, out: &mut Vec<Command>) {
        match self.state {
            ArrowState::Pressed { direction: d, .. } | ArrowState::Held { direction: d, .. }
                if d == direction =>
            {
                self.settle_now(out);
            }
            _ => {}
        }
    }

    /// Time passed with no arrow event: a quiet spell settles taps and ends a
    /// hold whose repeats stopped; with release reports, a key down long
    /// enough becomes a hold.
    fn tick(&mut self, now: Instant, out: &mut Vec<Command>) {
        match self.state {
            ArrowState::Idle => {}
            ArrowState::Pressed {
                direction,
                first,
                last,
                ..
            } => {
                if self.releases {
                    if now.saturating_duration_since(first) >= HOLD_AFTER {
                        out.push(Command::Scrub(direction));
                        self.state = ArrowState::Held {
                            direction,
                            last: now,
                        };
                    }
                } else if now.saturating_duration_since(last) >= self.settle {
                    self.settle_now(out);
                }
            }
            ArrowState::Held { last, .. } => {
                if !self.releases && now.saturating_duration_since(last) >= RELEASE_GAP {
                    self.settle_now(out);
                }
            }
        }
    }

    /// Act on the arrows now, as another key is about to be: pending taps
    /// are taken, a hold ends.
    fn settle_now(&mut self, out: &mut Vec<Command>) {
        match self.state {
            ArrowState::Idle => {}
            ArrowState::Pressed {
                direction, presses, ..
            } => {
                let tap = match direction {
                    Direction::Back => Command::Previous,
                    Direction::Forward => Command::Next,
                };
                out.extend(std::iter::repeat_n(tap, presses as usize));
            }
            ArrowState::Held { .. } => out.push(Command::ScrubEnd),
        }
        self.state = ArrowState::Idle;
    }

    /// A hold just showed the keyboard's repeat delay: settle taps a little
    /// after it rather than after the longest delay in use.
    fn learn(&mut self, delay: Duration) {
        self.settle = (delay + Duration::from_millis(150)).clamp(MIN_SETTLE, TAP_SETTLE);
    }
}

/// The terminal in raw mode, for as long as this lives.
pub struct Keys {
    arrows: Arrows,
    /// Whether the kitty keyboard flags were pushed and need popping.
    enhanced: bool,
}

impl Keys {
    pub fn open() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        // Windows always reports releases; elsewhere ask for them.
        let enhanced = !cfg!(windows) && terminal::supports_keyboard_enhancement().unwrap_or(false);
        if enhanced {
            execute!(
                io::stderr(),
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                )
            )?;
        }
        Ok(Self {
            arrows: Arrows::new(enhanced || cfg!(windows)),
            enhanced,
        })
    }

    /// Every command the keys gave since the last call, without waiting for
    /// more. Call it often (every 100 ms or so) even when nothing is typed:
    /// taps and the end of a hold are only known once time has passed.
    pub fn poll(&mut self) -> io::Result<Vec<Command>> {
        let mut commands = Vec::new();
        while event::poll(Duration::ZERO)? {
            let Event::Key(key) = event::read()? else {
                continue;
            };
            let now = Instant::now();
            let arrow = match key.code {
                KeyCode::Left => Some(Direction::Back),
                KeyCode::Right => Some(Direction::Forward),
                _ => None,
            };
            if let Some(direction) = arrow {
                match key.kind {
                    KeyEventKind::Release => self.arrows.release(direction, &mut commands),
                    kind => self.arrows.press(
                        direction,
                        kind == KeyEventKind::Repeat,
                        now,
                        &mut commands,
                    ),
                }
                continue;
            }
            // Other keys act on presses and repeats, so a held up or down
            // keeps turning the volume.
            if key.kind == KeyEventKind::Release {
                continue;
            }
            let command = match key.code {
                KeyCode::Up => Command::Louder,
                KeyCode::Down => Command::Quieter,
                KeyCode::Char(' ') => Command::Pause,
                KeyCode::Char('q' | 'Q') | KeyCode::Esc => Command::Stop,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Command::Stop
                }
                _ => continue,
            };
            self.arrows.settle_now(&mut commands);
            commands.push(command);
        }
        self.arrows.tick(Instant::now(), &mut commands);
        Ok(commands)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        // Nothing useful can be done if these fail while unwinding.
        if self.enhanced {
            let _ = execute!(io::stderr(), PopKeyboardEnhancementFlags);
        }
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;
    use Direction::*;

    /// Feeds `Arrows` a script of (milliseconds, event) and ticks every 20 ms
    /// in between, as the player's loop does; returns what came out and when.
    #[derive(Clone, Copy)]
    enum Ev {
        Down(Direction),
        Repeat(Direction),
        Up(Direction),
    }

    fn run(releases: bool, script: &[(u64, Ev)], until: u64) -> Vec<(u64, Command)> {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut arrows = Arrows::new(releases);
        let mut seen = Vec::new();
        let mut events = script.iter().peekable();
        for ms in (0..=until).step_by(10) {
            let mut out = Vec::new();
            while let Some(&&(when, ev)) = events.peek() {
                if when > ms {
                    break;
                }
                match ev {
                    Ev::Down(d) => arrows.press(d, false, at(when), &mut out),
                    Ev::Repeat(d) => arrows.press(d, true, at(when), &mut out),
                    Ev::Up(d) => arrows.release(d, &mut out),
                }
                events.next();
            }
            arrows.tick(at(ms), &mut out);
            seen.extend(out.into_iter().map(|c| (ms, c)));
        }
        seen
    }

    /// A key held from `from` for `len` ms on a terminal without release
    /// reports: the press, then auto-repeat after `delay` every `every`.
    fn held(d: Direction, from: u64, len: u64, delay: u64, every: u64) -> Vec<(u64, Ev)> {
        let mut v = vec![(from, Ev::Down(d))];
        let mut t = from + delay;
        while t < from + len {
            v.push((t, Ev::Down(d)));
            t += every;
        }
        v
    }

    fn commands(seen: &[(u64, Command)]) -> Vec<Command> {
        seen.iter().map(|&(_, c)| c).collect()
    }

    #[test]
    fn a_tap_without_release_reports_waits_out_the_repeat_delay() {
        let seen = run(false, &[(0, Ev::Down(Forward))], 1000);
        assert_eq!(seen, vec![(700, Next)]);
    }

    #[test]
    fn a_hold_without_release_reports_scrubs_until_the_repeats_stop() {
        let seen = run(false, &held(Forward, 0, 1500, 375, 90), 2500);
        assert_eq!(commands(&seen), vec![Scrub(Forward), ScrubEnd]);
        // Two repeats in: the press and its first repeat cannot yet tell.
        assert_eq!(seen[0].0, 470);
        // The last repeat is at 1455; the end follows the release gap.
        assert_eq!(seen[1].0, 1710);
    }

    #[test]
    fn a_double_tap_is_two_steps() {
        let seen = run(false, &[(0, Ev::Down(Back)), (300, Ev::Down(Back))], 1500);
        assert_eq!(commands(&seen), vec![Previous, Previous]);
    }

    #[test]
    fn after_a_hold_taps_settle_sooner() {
        let mut script = held(Back, 0, 1000, 375, 90);
        script.push((2000, Ev::Down(Forward)));
        let seen = run(false, &script, 3000);
        assert_eq!(commands(&seen), vec![Scrub(Back), ScrubEnd, Next]);
        // 375 ms delay + 150 ms margin.
        assert_eq!(seen[2].0, 2530);
    }

    #[test]
    fn the_other_arrow_settles_the_first() {
        let seen = run(
            false,
            &[(0, Ev::Down(Back)), (100, Ev::Down(Forward))],
            1000,
        );
        assert_eq!(seen, vec![(100, Previous), (800, Next)]);
    }

    #[test]
    fn with_release_reports_a_tap_acts_on_release() {
        let seen = run(
            true,
            &[(0, Ev::Down(Forward)), (120, Ev::Up(Forward))],
            1000,
        );
        assert_eq!(seen, vec![(120, Next)]);
    }

    #[test]
    fn with_release_reports_a_repeat_starts_the_hold_and_release_ends_it() {
        let script = [
            (0, Ev::Down(Back)),
            (300, Ev::Repeat(Back)),
            (330, Ev::Repeat(Back)),
            (900, Ev::Up(Back)),
        ];
        let seen = run(true, &script, 1500);
        assert_eq!(seen, vec![(300, Scrub(Back)), (900, ScrubEnd)]);
    }

    #[test]
    fn with_release_reports_a_long_press_is_a_hold_even_without_repeats() {
        let seen = run(
            true,
            &[(0, Ev::Down(Forward)), (1000, Ev::Up(Forward))],
            1500,
        );
        assert_eq!(seen, vec![(400, Scrub(Forward)), (1000, ScrubEnd)]);
    }

    #[test]
    fn another_key_settles_pending_taps_first() {
        let mut arrows = Arrows::new(false);
        let mut out = Vec::new();
        arrows.press(Forward, false, Instant::now(), &mut out);
        arrows.settle_now(&mut out);
        assert_eq!(out, vec![Next]);
        assert_eq!(arrows.state, ArrowState::Idle);
    }
}
