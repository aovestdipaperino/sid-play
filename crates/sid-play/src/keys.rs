//! Keyboard control while a tune plays live: up and down change the volume,
//! a short press on left or right moves to the previous or next song, holding
//! one for 750 ms or more rewinds or fast-forwards until it is let go, space
//! pauses and resumes, and q, Esc or Ctrl-C stop the tune.
//!
//! Reading single key presses needs the terminal in raw mode, which also stops
//! Ctrl-C from raising a signal; that is why Ctrl-C is handled here as a key.
//! [`Keys`] is a guard: dropping it puts the terminal back, on every exit path
//! including an error or a panic.
//!
//! Telling a short press from a long one needs to know when a key is let go.
//! Terminals that speak the kitty keyboard protocol are asked to report
//! releases, and the Windows console always does, but a terminal's answer to
//! that request is not trusted: some say yes and never send one. Until a
//! release has actually arrived, a key counts as down while the keyboard's
//! auto-repeat keeps coming (a second press after the repeat delay, then a
//! quick stream). [`Arrows`] reads both.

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
    /// A short press on left: back to the start of the song, or to the song
    /// before (see `run`).
    Previous,
    /// A short press on right.
    Next,
    /// An arrow held past 750 ms: rewind or fast-forward until `ScrubEnd`.
    Scrub(Direction),
    /// The held arrow was let go.
    ScrubEnd,
    Pause,
    Stop,
}

/// A press held this long is a long press.
const LONG_PRESS: Duration = Duration::from_millis(750);
/// Without release reports: how long after the last press with no other
/// before a short press is acted on. It has to outlast the keyboard's repeat
/// delay, or the first auto-repeat of a held key would read as a second
/// press; 660 ms is X11's default, the longest in common use. Once a held key
/// has shown the real delay this shrinks to fit it (see `Arrows::learn`).
const TAP_SETTLE: Duration = Duration::from_millis(700);
/// The shortest settle `learn` allows.
const MIN_SETTLE: Duration = Duration::from_millis(250);
/// Presses this close together after the first are auto-repeat. Repeats come
/// every 30-100 ms; the extra allows for presses being read in batches.
const REPEAT_GAP: Duration = Duration::from_millis(200);
/// Without release reports: a held key is let go once its repeats have
/// stopped for this long.
const RELEASE_GAP: Duration = Duration::from_millis(250);

/// Where the left and right arrows stand between key events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrowState {
    Idle,
    /// Pressed, not yet known to be held. `presses` counts quick presses not
    /// yet acted on; `first` and `last` are when the first and the latest
    /// arrived, and `second` how long after the first the second did.
    Pressed {
        direction: Direction,
        presses: u32,
        first: Instant,
        last: Instant,
        second: Option<Duration>,
    },
    /// Known to be held down since `since`, not yet for `LONG_PRESS`; `last`
    /// is when the latest repeat arrived.
    Held {
        direction: Direction,
        since: Instant,
        last: Instant,
    },
    /// Held past `LONG_PRESS`: scrubbing until the key comes up. `last` is
    /// when the latest repeat arrived.
    Scrubbing {
        direction: Direction,
        last: Instant,
    },
}

/// Turns arrow key events, with the times they were read, into short and
/// long presses.
#[derive(Debug)]
struct Arrows {
    state: ArrowState,
    /// Whether a release has ever arrived: only then is a key known to be
    /// down until its release, rather than while it repeats.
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
                let streaming = presses >= 2 && now.saturating_duration_since(last) <= REPEAT_GAP;
                if repeat || streaming {
                    if let (2, Some(delay)) = (presses, second) {
                        self.learn(delay);
                    }
                    ArrowState::Held {
                        direction,
                        since: first,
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
            ArrowState::Held {
                direction: d,
                since,
                ..
            } if d == direction => {
                // Without release reports, still repeating past the mark is
                // what shows the key was not let go before it.
                if !self.releases && now.saturating_duration_since(since) >= LONG_PRESS {
                    out.push(Command::Scrub(direction));
                    ArrowState::Scrubbing {
                        direction,
                        last: now,
                    }
                } else {
                    ArrowState::Held {
                        direction,
                        since,
                        last: now,
                    }
                }
            }
            ArrowState::Scrubbing { direction: d, .. } if d == direction => ArrowState::Scrubbing {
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

    /// The arrow came up: from here on the terminal is known to say so.
    fn release(&mut self, direction: Direction, out: &mut Vec<Command>) {
        self.releases = true;
        match self.state {
            ArrowState::Pressed { direction: d, .. }
            | ArrowState::Held { direction: d, .. }
            | ArrowState::Scrubbing { direction: d, .. }
                if d == direction =>
            {
                self.settle_now(out);
            }
            _ => {}
        }
    }

    /// Time passed with no arrow event: a key down for `LONG_PRESS` starts a
    /// scrub, and without release reports a quiet spell settles short
    /// presses and lets go of a key whose repeats stopped.
    fn tick(&mut self, now: Instant, out: &mut Vec<Command>) {
        let since = |t: Instant| now.saturating_duration_since(t);
        match self.state {
            ArrowState::Idle => {}
            ArrowState::Pressed {
                direction,
                first,
                last,
                ..
            } => {
                if self.releases {
                    if since(first) >= LONG_PRESS {
                        self.long(direction, now, out);
                    }
                } else if since(last) >= self.settle {
                    self.settle_now(out);
                }
            }
            ArrowState::Held {
                direction,
                since: from,
                last,
            } => {
                if self.releases {
                    if since(from) >= LONG_PRESS {
                        self.long(direction, now, out);
                    }
                } else if since(last) >= RELEASE_GAP {
                    // Let go before it was long.
                    self.settle_now(out);
                }
            }
            ArrowState::Scrubbing { last, .. } => {
                if !self.releases && since(last) >= RELEASE_GAP {
                    self.settle_now(out);
                }
            }
        }
    }

    fn long(&mut self, direction: Direction, now: Instant, out: &mut Vec<Command>) {
        out.push(Command::Scrub(direction));
        self.state = ArrowState::Scrubbing {
            direction,
            last: now,
        };
    }

    /// Act on the arrows now, as another key is about to be: pending short
    /// presses are taken, a held key that was not yet long is one more, and
    /// a scrub ends.
    fn settle_now(&mut self, out: &mut Vec<Command>) {
        let tap = |direction| match direction {
            Direction::Back => Command::Previous,
            Direction::Forward => Command::Next,
        };
        match self.state {
            ArrowState::Idle => {}
            ArrowState::Scrubbing { .. } => out.push(Command::ScrubEnd),
            ArrowState::Pressed {
                direction, presses, ..
            } => out.extend(std::iter::repeat_n(tap(direction), presses as usize)),
            ArrowState::Held { direction, .. } => out.push(tap(direction)),
        }
        self.state = ArrowState::Idle;
    }

    /// A held key just showed the keyboard's repeat delay: settle short
    /// presses a little after it rather than after the longest delay in use.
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
        // Windows always reports releases; elsewhere ask for them, though the
        // answer is not relied on (see `Arrows::releases`).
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
            arrows: Arrows::new(cfg!(windows)),
            enhanced,
        })
    }

    /// Every command the keys gave since the last call, without waiting for
    /// more. Call it often (every 100 ms or so) even when nothing is typed:
    /// short and long presses are only known once time has passed.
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

    #[derive(Clone, Copy)]
    enum Ev {
        Down(Direction),
        Repeat(Direction),
        Up(Direction),
    }

    /// Feeds `Arrows` a script of (milliseconds, event), ticking every 10 ms
    /// as the player's loop does; returns what came out and when.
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

    #[test]
    fn a_short_press_without_release_reports_waits_out_the_repeat_delay() {
        let seen = run(false, &[(0, Ev::Down(Forward))], 1000);
        assert_eq!(seen, vec![(700, Next)]);
    }

    #[test]
    fn a_held_key_without_release_reports_scrubs_from_750_ms_until_let_go() {
        // Confirmed by the first repeat after the mark, at 825.
        let seen = run(false, &held(Back, 0, 3000, 375, 90), 4000);
        // The last repeat is at 2985; the end follows the release gap.
        assert_eq!(seen, vec![(830, Scrub(Back)), (3240, ScrubEnd)]);
    }

    #[test]
    fn a_key_held_under_750_ms_is_a_short_press() {
        // Repeats at 375, 465, 555, 645; let go before 750.
        let seen = run(false, &held(Forward, 0, 700, 375, 90), 1500);
        assert_eq!(seen, vec![(900, Next)]);
    }

    #[test]
    fn a_double_tap_is_two_steps() {
        let seen = run(false, &[(0, Ev::Down(Back)), (300, Ev::Down(Back))], 1500);
        assert_eq!(seen, vec![(1000, Previous), (1000, Previous)]);
    }

    #[test]
    fn after_a_held_key_short_presses_settle_sooner() {
        let mut script = held(Back, 0, 2000, 375, 90);
        script.push((3000, Ev::Down(Forward)));
        let seen = run(false, &script, 4000);
        // 375 ms delay + 150 ms margin.
        assert_eq!(
            seen,
            vec![(830, Scrub(Back)), (2250, ScrubEnd), (3530, Next)]
        );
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
    fn a_terminal_that_promises_releases_and_sends_none_still_works() {
        // Arrows start out not relying on releases, whatever the terminal
        // said, so this is the auto-repeat path.
        let seen = run(
            false,
            &[(0, Ev::Down(Forward)), (2000, Ev::Down(Back))],
            3000,
        );
        assert_eq!(seen, vec![(700, Next), (2700, Previous)]);
    }

    #[test]
    fn with_releases_a_short_press_acts_on_release() {
        let seen = run(
            false,
            &[(0, Ev::Down(Forward)), (120, Ev::Up(Forward))],
            1000,
        );
        assert_eq!(seen, vec![(120, Next)]);
    }

    #[test]
    fn once_releases_are_seen_a_key_down_750_ms_is_long_with_no_repeats() {
        let script = [
            (0, Ev::Down(Back)),
            (100, Ev::Up(Back)),
            (1000, Ev::Down(Forward)),
            (3000, Ev::Up(Forward)),
        ];
        let seen = run(false, &script, 3500);
        assert_eq!(
            seen,
            vec![(100, Previous), (1750, Scrub(Forward)), (3000, ScrubEnd)]
        );
    }

    #[test]
    fn with_releases_a_scrub_runs_through_repeats_until_release() {
        let script = [
            (0, Ev::Down(Back)),
            (300, Ev::Repeat(Back)),
            (330, Ev::Repeat(Back)),
            (900, Ev::Repeat(Back)),
            (1200, Ev::Up(Back)),
        ];
        let seen = run(true, &script, 2000);
        assert_eq!(seen, vec![(750, Scrub(Back)), (1200, ScrubEnd)]);
    }

    #[test]
    fn another_key_settles_pending_presses_first() {
        let mut arrows = Arrows::new(false);
        let mut out = Vec::new();
        arrows.press(Forward, false, Instant::now(), &mut out);
        arrows.settle_now(&mut out);
        assert_eq!(out, vec![Next]);
        assert_eq!(arrows.state, ArrowState::Idle);
    }
}
