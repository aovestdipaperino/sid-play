//! Finding how long a tune with no listed length really runs.
//!
//! Most C64 tunes never stop: the player reaches the end of its song data and
//! jumps back to the start, or to a loop point after an intro. Others play
//! once and then sit on a frozen chip state forever, which the silence check
//! can miss when the last note is held. The HVSC songlength database records
//! where each one ends or starts over, but a tune it does not list gives no
//! hint. This module recovers that length by watching the chip: the emulator
//! runs the tune flat out with no audio, a [`Recorder`] takes a snapshot of
//! what each voice is playing every time the player is called, and
//! [`Recorder::find_length`] looks for the point where the snapshots freeze or
//! start repeating.
//!
//! A snapshot keeps only what the ear follows: each voice's pitch to the
//! nearest semitone, its waveform and its gate. Pulse width and the filter are
//! left out because many players sweep them freely and never reset them when
//! the song restarts. A voice whose gate is off counts as idle whatever its
//! registers still hold, because on the first time through an unused voice
//! still holds its power-on values and on the second it holds the last note of
//! the first pass. Two snapshots match when every voice does, with pitches up
//! to a semitone apart: a vibrato that does not restart with the song rounds
//! to the neighbouring semitone at different moments on each pass.

/// The shortest repeat taken for a loop, in seconds. A shorter one that goes
/// on is a tune stuck on one riff, which has no length to find.
const MIN_PERIOD_SECONDS: f64 = 4.0;
/// How long a repeat shorter than that must go on before the tune is taken
/// to be stuck on it rather than vamping for a while.
const RIFF_SECONDS: f64 = 90.0;
/// How long the end of the recording is compared against the stretch one
/// period earlier, and how long a frozen state must last to count as the end.
const TAIL_SECONDS: f64 = 15.0;
/// The share of snapshots in that tail that must match for a repeat.
const AGREEMENT: f64 = 0.98;
/// Walking back to where the repeat begins: the window, and the share of it
/// that must still match.
const START_WINDOW_SECONDS: f64 = 8.0;
const START_AGREEMENT: f64 = 0.6;
/// How far into its third time through a repeat must have played before it
/// is believed: one more period, between these bounds. Songs often play a
/// section two or three times in a row, which would otherwise pass for a
/// loop.
const CONFIRM_MIN_SECONDS: f64 = 30.0;
const CONFIRM_MAX_SECONDS: f64 = 60.0;

/// One voice in a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Voice {
    /// Semitones above the chip's lowest pitch; 0 when idle.
    semitone: i16,
    waveform: u8,
    gate: bool,
    /// The raw frequency, kept so a frozen state is told from a vibrato.
    frequency: u16,
}

impl Voice {
    fn from_regs(regs: &[u8; 32], base: usize) -> Self {
        let control = regs[base + 4];
        if control & 1 == 0 {
            return Self::default();
        }
        let frequency = u16::from_le_bytes([regs[base], regs[base + 1]]);
        let semitone = if frequency == 0 {
            0
        } else {
            (12.0 * f64::from(frequency).log2()).round() as i16
        };
        Self {
            semitone,
            waveform: control & 0xf0,
            gate: true,
            frequency,
        }
    }

    fn sounds_like(&self, other: &Self) -> bool {
        self.gate == other.gate
            && self.waveform == other.waveform
            && (self.semitone - other.semitone).abs() <= 1
    }
}

type Snapshot = [Voice; 3];

fn sounds_like(a: &Snapshot, b: &Snapshot) -> bool {
    a.iter().zip(b).all(|(x, y)| x.sounds_like(y))
}

/// How a tune ends, as far as the recording shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ending {
    /// It starts over at this many seconds in.
    Loops(f64),
    /// It freezes on a held note at this many seconds in and never changes
    /// again.
    Stops(f64),
    /// It has gone quiet: the player's silence check ends it, with its own
    /// allowance for the release to die away.
    Silent,
    /// It has been stuck on a riff shorter than `MIN_PERIOD_SECONDS` for
    /// `RIFF_SECONDS`, and has no length to find.
    Riff,
}

impl Ending {
    /// The length to play, in seconds, if the recording sets one.
    pub fn seconds(self) -> Option<f64> {
        match self {
            Self::Loops(s) | Self::Stops(s) => Some(s),
            Self::Silent | Self::Riff => None,
        }
    }
}

/// Watches the chip as a tune runs.
#[derive(Debug, Clone)]
pub struct Recorder {
    clock_hz: f64,
    regs: [u8; 32],
    snapshots: Vec<Snapshot>,
    /// The cycle each snapshot was taken on.
    times: Vec<u64>,
}

impl Recorder {
    /// `clock_hz` is the chip clock, for turning cycles into seconds.
    pub fn new(clock_hz: f64) -> Self {
        Self {
            clock_hz,
            regs: [0; 32],
            snapshots: Vec::new(),
            times: Vec::new(),
        }
    }

    /// A write of `value` to chip register `reg`.
    pub fn note(&mut self, reg: u8, value: u8) {
        if let Some(slot) = self.regs.get_mut(usize::from(reg)) {
            *slot = value;
        }
    }

    /// Take a snapshot on cycle `at`: when the player is called, or once a
    /// frame for a tune that drives itself.
    pub fn snapshot(&mut self, at: u64) {
        self.snapshots
            .push([0, 7, 14].map(|base| Voice::from_regs(&self.regs, base)));
        self.times.push(at);
    }

    /// How many snapshots have been taken.
    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }

    fn seconds(&self, cycles: u64) -> f64 {
        cycles as f64 / self.clock_hz
    }

    /// How the tune ends, if what has been recorded so far shows it;
    /// `None` means keep recording.
    ///
    /// A loop is measured to the moment its first repeat begins, so a tune
    /// with an intro that loops back past it is measured to the loop point,
    /// as the HVSC database does. `None` means neither an end nor a confirmed
    /// repeat yet, or a tune stuck on a riff shorter than
    /// `MIN_PERIOD_SECONDS`.
    pub fn find_length(&self) -> Option<Ending> {
        let n = self.snapshots.len();
        let last = *self.times.last()?;
        if n < 2 || last == 0 {
            return None;
        }
        // Snapshots per second, for turning durations into counts.
        let rate = n as f64 / self.seconds(last);
        let count = |seconds: f64| (seconds * rate).round() as usize;
        let s = &self.snapshots;

        // Frozen: the same state, exactly, for the whole tail.
        let mut frozen_from = n - 1;
        while frozen_from > 0 && s[frozen_from - 1] == s[n - 1] {
            frozen_from -= 1;
        }
        if self.seconds(last - self.times[frozen_from]) >= TAIL_SECONDS {
            // With every voice released the tune has gone quiet. A frozen
            // note that still sounds is not silence, and would otherwise
            // play forever.
            let sounding = s[n - 1].iter().any(|v| v.gate);
            return Some(if sounding {
                Ending::Stops(self.seconds(self.times[frozen_from]))
            } else {
                Ending::Silent
            });
        }

        let tail = count(TAIL_SECONDS).max(1);
        let window = count(START_WINDOW_SECONDS).max(1);
        let min_period = count(MIN_PERIOD_SECONDS).max(1);
        let matches = |p: usize, from: usize, to: usize| {
            (from..to)
                .filter(|&j| sounds_like(&s[j], &s[j - p]))
                .count()
        };
        // Held or slowly sliding notes, each snapshot within a semitone of the
        // one before: such a stretch matches itself at every lag and says
        // nothing about where the song repeats. Wait for it to pass.
        if (matches(1, n - tail.min(n - 1), n) as f64) >= AGREEMENT * tail.min(n - 1) as f64 {
            return None;
        }
        for p in 1..=n / 2 {
            if n < tail + p {
                break;
            }
            // A cheap look at a few snapshots before the full comparison.
            let probes = 24;
            let step = (tail / probes).max(1);
            let hits = (0..probes)
                .filter(|k| {
                    let j = n - 1 - k * step;
                    sounds_like(&s[j], &s[j - p])
                })
                .count();
            if (hits as f64) < (AGREEMENT - 0.1) * probes as f64 {
                continue;
            }
            if (matches(p, n - tail, n) as f64) < AGREEMENT * tail as f64 {
                continue;
            }
            // Walk back to where the repeat begins: the earliest point from
            // which each snapshot matches the one a period later, allowing
            // for scattered differences. The walk stops once a window holds
            // too many differences, or at the start of the recording.
            let mut start = n - p;
            let mut run = vec![true; window];
            let mut ok = window;
            while start > 0 {
                start -= 1;
                let m = sounds_like(&s[start], &s[start + p]);
                let slot = start % window;
                ok = ok + usize::from(m) - usize::from(run[slot]);
                run[slot] = m;
                if (ok as f64) < START_AGREEMENT * window as f64 {
                    break;
                }
            }
            // The repeat begins somewhere in the last window: at the split
            // with the most differences before it and matches after it.
            let vote = |k: usize| if sounds_like(&s[k], &s[k + p]) { 1 } else { -1 };
            let end = (start + window).min(n - p);
            let mut score: isize = 0;
            let (mut best, mut best_at) = (0, start);
            for k in start..end {
                score -= vote(k);
                if score > best {
                    (best, best_at) = (score, k + 1);
                }
            }
            start = best_at;
            let restart = self.times[start + p];
            let period = self.seconds(restart - self.times[start]);
            if p < min_period || period < MIN_PERIOD_SECONDS {
                // A short repeat fills the tail. Songs often vamp on a riff
                // for a while, so only one that has gone on for
                // `RIFF_SECONDS` is taken for a tune stuck on it; until then,
                // wait for the song to move on.
                let lasted = self.seconds(last - self.times[start]);
                return (lasted >= RIFF_SECONDS).then_some(Ending::Riff);
            }
            let third = self.times.get(start + 2 * p).copied();
            let confirmed = third.map_or(0.0, |t| self.seconds(last.saturating_sub(t)));
            let needed = period.clamp(CONFIRM_MIN_SECONDS, CONFIRM_MAX_SECONDS);
            // The shortest repeat decides: if it is not confirmed yet, wait
            // rather than settle for one of its multiples.
            return (confirmed >= needed).then_some(Ending::Loops(self.seconds(restart)));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 50 snapshots a second.
    const FRAME: u64 = 1000;
    const HZ: f64 = 50_000.0;

    /// `frames` pseudo-random pitches, with no repeat of their own.
    fn melody(frames: usize, seed: u32) -> Vec<u16> {
        let mut x = seed.wrapping_mul(2_654_435_761) | 1;
        (0..frames)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                // Whole semitones apart, so neighbours differ audibly.
                (1000.0 * 2f64.powf(f64::from(x % 36) / 12.0)) as u16
            })
            .collect()
    }

    struct Player {
        r: Recorder,
        at: u64,
    }

    impl Player {
        fn new() -> Self {
            Self {
                r: Recorder::new(HZ),
                at: 0,
            }
        }

        /// One frame with voice 1 on `pitch`, then a snapshot.
        fn frame(&mut self, pitch: u16) {
            let [lo, hi] = pitch.to_le_bytes();
            self.r.note(0, lo);
            self.r.note(1, hi);
            self.r.note(4, 0x41);
            self.at += FRAME;
            self.r.snapshot(self.at);
        }

        fn play(&mut self, notes: &[u16]) {
            for &n in notes {
                self.frame(n);
            }
        }
    }

    fn approx(found: Option<Ending>, want: f64) {
        match found {
            Some(Ending::Loops(s)) => assert!((s - want).abs() < 0.1, "loops at {s}, want {want}"),
            other => panic!("{other:?}, want a loop at {want}"),
        }
    }

    #[test]
    fn a_song_that_restarts_from_the_top_is_measured_to_the_restart() {
        let song = melody(500, 3); // 10 s
        let mut p = Player::new();
        for _ in 0..6 {
            p.play(&song);
        }
        approx(p.r.find_length(), 10.0);
    }

    #[test]
    fn an_intro_is_included_up_to_the_loop_point() {
        let mut p = Player::new();
        p.play(&melody(150, 99)); // 3 s
        let song = melody(400, 7); // 8 s
        for _ in 0..7 {
            p.play(&song);
        }
        approx(p.r.find_length(), 11.0);
    }

    #[test]
    fn a_repeat_is_not_believed_until_it_has_held_a_while_longer() {
        // A song can play a section two or three times before moving on, so
        // a repeat must last 30 s into its third time through.
        let song = melody(500, 3); // 10 s
        let mut p = Player::new();
        p.play(&song);
        p.play(&song);
        assert_eq!(p.r.find_length(), None);
        for _ in 0..2 {
            p.play(&song);
        }
        p.play(&song[..400]);
        assert_eq!(p.r.find_length(), None, "28 s into the third pass");
        p.play(&song[400..]);
        p.play(&song[..250]);
        approx(p.r.find_length(), 10.0);
    }

    #[test]
    fn a_vibrato_that_does_not_restart_still_matches() {
        let song = melody(500, 3);
        let mut p = Player::new();
        for pass in 0..6 {
            // Each pass bends some notes by a quarter tone, on a phase of its own.
            for (i, &n) in song.iter().enumerate() {
                let bend = if (i + pass * 7) % 5 == 0 { 1.03 } else { 1.0 };
                p.frame((f64::from(n) * bend) as u16);
            }
        }
        approx(p.r.find_length(), 10.0);
    }

    #[test]
    fn a_short_riff_is_not_a_loop() {
        let riff = melody(50, 1); // 1 s
        let mut p = Player::new();
        for _ in 0..40 {
            p.play(&riff);
        }
        assert_eq!(p.r.find_length(), None, "40 s may be a vamp; wait");
        for _ in 0..60 {
            p.play(&riff);
        }
        assert_eq!(p.r.find_length(), Some(Ending::Riff));
    }

    #[test]
    fn a_slow_drone_is_not_taken_for_a_riff() {
        let mut p = Player::new();
        p.play(&melody(500, 5));
        // Two minutes sliding up a few semitones, never two frames a
        // semitone apart.
        for i in 0..6000 {
            p.frame((1000.0 * 2f64.powf(f64::from(i) / 1500.0 / 12.0)) as u16);
        }
        assert_eq!(p.r.find_length(), None);
    }

    #[test]
    fn a_tune_that_freezes_stops_where_the_freeze_began() {
        let mut p = Player::new();
        p.play(&melody(1000, 5)); // 20 s
        let held = melody(1, 9)[0];
        for _ in 0..(16 * 50) {
            p.frame(held);
        }
        match p.r.find_length() {
            Some(Ending::Stops(s)) => assert!((s - 20.0).abs() < 0.1, "{s}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_tune_that_falls_silent_is_left_to_the_silence_check() {
        let mut p = Player::new();
        p.play(&melody(1000, 5));
        p.r.note(4, 0x40); // gate off
        for _ in 0..(16 * 50) {
            p.at += FRAME;
            p.r.snapshot(p.at);
        }
        assert_eq!(p.r.find_length(), Some(Ending::Silent));
    }

    #[test]
    fn an_idle_voice_does_not_count_whatever_it_holds() {
        let mut regs = [0u8; 32];
        regs[0] = 0x34;
        regs[1] = 0x12;
        regs[4] = 0x40; // pulse, gate off
        assert_eq!(Voice::from_regs(&regs, 0), Voice::default());
        regs[4] = 0x41;
        assert!(Voice::from_regs(&regs, 0).gate);
    }
}
