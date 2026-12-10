//! A player window in the style of a classic desktop MP3 player, drawn on a
//! terminal. A black LCD on the left carries a large clock and a small
//! spectrum analyser, both built from Unicode braille; on the right sit a
//! scrolling title, the playback facts in little lit boxes, the state of the
//! chip's three voices and filter, and a pair of LED-style VU meters for the
//! output, one with VU ballistics and one for peaks. A seek groove runs along
//! the bottom, and under it, when the volume can be changed, a volume bar.
//!
//! Everything is drawn in 256-colour ANSI on stderr and redrawn in place.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use crate::display::{Analyzer, BRAILLE, LEFT, Length, RIGHT, spectrum_rows};

/// The chip's 25 writable registers, $D400 to $D418, as last written.
pub type Regs = [u8; 25];

/// Visible columns of every line of the window.
const WIDTH: usize = 72;
/// Braille cells across the inside of the LCD.
const LCD_CELLS: usize = 20;
/// Columns of the right-hand panel.
const PANEL: usize = WIDTH - 1 - (LCD_CELLS + 2) - 2 - 1;
/// Spectrum bands: one dot column each, with an empty column between bands.
const BANDS: usize = LCD_CELLS;
/// Spectrum height in braille rows.
const SPECTRUM_ROWS: usize = 3;
/// Characters per second the title scrolls by.
const SCROLL_PER_SECOND: f64 = 4.0;

/// The quietest level the VU meters show, in dBFS; the top is 0 dBFS.
const METER_FLOOR_DB: f32 = -48.0;
/// The meter zones: yellow from here up, red from `METER_RED_DB` up.
const METER_YELLOW_DB: f32 = -18.0;
const METER_RED_DB: f32 = -6.0;
/// The RMS meter's integration time: a VU meter's 300 ms.
const VU_SECONDS: f32 = 0.3;
/// How fast the peak meter falls, and how fast its hold marker sinks after
/// holding for `PEAK_HOLD_SECONDS`, in dB per second.
const PEAK_FALL_DB_PER_SECOND: f32 = 24.0;
const HOLD_FALL_DB_PER_SECOND: f32 = 12.0;
const PEAK_HOLD_SECONDS: f32 = 1.0;

// The palette, as 256-colour indices.
const FRAME_BG: u8 = 238;
const LCD_BG: u8 = 16;
const LCD_GREEN: u8 = 46;
const LABEL: u8 = 252;
const UNLIT: u8 = 242;
const GOLD: u8 = 178;
const SILVER: u8 = 253;
const GROOVE_BG: u8 = 234;
/// Spectrum rows, top first: orange, yellow, green.
const SPECTRUM_COLOURS: [u8; SPECTRUM_ROWS] = [208, 184, 40];
/// Meter segments, lit and unlit, for the green, yellow and red zones.
const METER_LIT: [u8; 3] = [46, 226, 196];
const METER_UNLIT: [u8; 3] = [22, 58, 52];
const METER_HOLD: u8 = 231;
/// Volume bar cells, each one step of `VOLUME_STEP` percent.
const VOLUME_CELLS: usize = 20;
/// How far one key press moves the volume, in percent.
pub const VOLUME_STEP: u8 = 5;

/// Foreground and background, with bold and dim cleared.
fn style(fg: u8, bg: u8) -> String {
    format!("\x1b[0;38;5;{fg};48;5;{bg}m")
}

/// A grid of braille cells addressed by dot: `2 * width` dots across and
/// `4 * height` down.
#[derive(Debug, Clone)]
pub struct Canvas {
    width: usize,
    height: usize,
    cells: Vec<u8>,
}

impl Canvas {
    /// A blank canvas `width` cells wide and `height` cells tall.
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![0; width * height],
        }
    }

    /// Light the dot at column `x`, row `y`. Dots off the canvas are ignored.
    pub fn set(&mut self, x: usize, y: usize) {
        if x >= 2 * self.width || y >= 4 * self.height {
            return;
        }
        let cell = (y / 4) * self.width + x / 2;
        self.cells[cell] |= if x % 2 == 0 { LEFT } else { RIGHT }[y % 4];
    }

    /// The canvas as one string per row of cells, top first.
    pub fn rows(&self) -> Vec<String> {
        self.cells
            .chunks(self.width)
            .map(|row| {
                row.iter()
                    .map(|&bits| char::from_u32(BRAILLE + u32::from(bits)).unwrap_or(' '))
                    .collect()
            })
            .collect()
    }
}

/// Seven-segment patterns for 0 to 9, bits `gfedcba`.
const SEGMENTS: [u8; 10] = [
    0b011_1111, 0b000_0110, 0b101_1011, 0b100_1111, 0b110_0110, 0b110_1101, 0b111_1101, 0b000_0111,
    0b111_1111, 0b110_1111,
];
/// Cells a digit takes: five dots of glyph and one of spacing.
const DIGIT_CELLS: usize = 3;

/// Draw `digit` as seven segments five dots wide and seven tall, its top-left
/// dot at (`x`, 0).
fn draw_digit(canvas: &mut Canvas, x: usize, digit: u8) {
    let on = SEGMENTS[usize::from(digit % 10)];
    let lit = |segment: u8| on & (1 << segment) != 0;
    for i in 0..5 {
        for (segment, y) in [(0, 0), (6, 3), (3, 6)] {
            if lit(segment) {
                canvas.set(x + i, y);
            }
        }
    }
    for y in 0..=3 {
        for (segment, dx) in [(1, 4), (5, 0)] {
            if lit(segment) {
                canvas.set(x + dx, y);
            }
        }
    }
    for y in 3..=6 {
        for (segment, dx) in [(2, 4), (4, 0)] {
            if lit(segment) {
                canvas.set(x + dx, y);
            }
        }
    }
}

/// `mm:ss` in large seven-segment digits: two rows of braille, 13 cells wide.
/// Minutes past 99 show as 99.
pub fn big_clock(seconds: f64) -> [String; 2] {
    let s = seconds.max(0.0).floor() as u64;
    let (m, s) = ((s / 60).min(99) as u8, (s % 60) as u8);
    let mut canvas = Canvas::new(4 * DIGIT_CELLS + 1, 2);
    let cell = |c: usize| 2 * c;
    draw_digit(&mut canvas, cell(0), m / 10);
    draw_digit(&mut canvas, cell(DIGIT_CELLS), m % 10);
    // The colon takes one cell of its own.
    canvas.set(cell(2 * DIGIT_CELLS), 1);
    canvas.set(cell(2 * DIGIT_CELLS), 5);
    draw_digit(&mut canvas, cell(2 * DIGIT_CELLS + 1), s / 10);
    draw_digit(&mut canvas, cell(3 * DIGIT_CELLS + 1), s % 10);
    let mut rows = canvas.rows().into_iter();
    [
        rows.next().unwrap_or_default(),
        rows.next().unwrap_or_default(),
    ]
}

/// `width` characters of `text`, scrolled `offset` characters to the left and
/// wrapping round. Text that fits is left still.
pub fn marquee(text: &str, width: usize, offset: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= width {
        return format!("{text:<width$}");
    }
    (0..width)
        .map(|i| chars[(offset + i) % chars.len()])
        .collect()
}

/// Decibels relative to full scale, floored well below the meters' range.
fn dbfs(linear: f32) -> f32 {
    20.0 * linear.max(1e-6).log10()
}

/// The loudness of a stretch of output, in linear full-scale units.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Loudness {
    pub rms: f32,
    pub peak: f32,
}

impl Loudness {
    pub fn of(samples: &[f32]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        Self {
            rms: power.sqrt(),
            peak,
        }
    }

    fn max(self, other: Self) -> Self {
        Self {
            rms: self.rms.max(other.rms),
            peak: self.peak.max(other.peak),
        }
    }
}

/// The two meters' needles: an RMS level with VU ballistics, a peak level
/// that jumps up and falls back, and a peak-hold marker that waits before it
/// sinks. All in dBFS.
#[derive(Debug, Clone)]
pub struct Meters {
    rms: f32,
    peak_db: f32,
    hold_db: f32,
    hold_age: f32,
}

impl Default for Meters {
    fn default() -> Self {
        Self {
            rms: 0.0,
            peak_db: METER_FLOOR_DB,
            hold_db: METER_FLOOR_DB,
            hold_age: 0.0,
        }
    }
}

impl Meters {
    /// Move the needles towards `level`, `dt` seconds after the last update.
    pub fn update(&mut self, level: Loudness, dt: f32) {
        let follow = 1.0 - (-dt / VU_SECONDS).exp();
        self.rms += (level.rms - self.rms) * follow;
        let peak = dbfs(level.peak).max(METER_FLOOR_DB);
        self.peak_db = peak.max(self.peak_db - PEAK_FALL_DB_PER_SECOND * dt);
        if self.peak_db >= self.hold_db {
            self.hold_db = self.peak_db;
            self.hold_age = 0.0;
        } else {
            self.hold_age += dt;
            if self.hold_age > PEAK_HOLD_SECONDS {
                self.hold_db = (self.hold_db - HOLD_FALL_DB_PER_SECOND * dt).max(self.peak_db);
            }
        }
    }

    pub fn rms_db(&self) -> f32 {
        dbfs(self.rms).max(METER_FLOOR_DB)
    }

    pub fn peak_db(&self) -> f32 {
        self.peak_db
    }

    pub fn hold_db(&self) -> f32 {
        self.hold_db
    }
}

/// Where `db` falls along a meter, from 0 at the floor to 1 at 0 dBFS.
fn meter_fraction(db: f32) -> f32 {
    ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// An LED-style meter `cells` wide on the LCD background: every segment shows,
/// dim when unlit, in the colour of its zone; the level fills half a cell at a
/// time, and an optional hold marker sits as a bright half-cell above it.
pub fn vu_bar(level_db: f32, hold_db: Option<f32>, cells: usize) -> String {
    let halves = (meter_fraction(level_db) * (2 * cells) as f32).round() as usize;
    let hold = hold_db.map(|h| {
        let at = (meter_fraction(h) * cells as f32).ceil() as usize;
        at.clamp(1, cells) - 1
    });
    let mut out = String::new();
    for i in 0..cells {
        let top_db = METER_FLOOR_DB * (1.0 - (i + 1) as f32 / cells as f32);
        let zone = if top_db > METER_RED_DB {
            2
        } else if top_db > METER_YELLOW_DB {
            1
        } else {
            0
        };
        let (colour, glyph) = match halves.saturating_sub(2 * i).min(2) {
            2 => (METER_LIT[zone], '⣿'),
            1 => (METER_LIT[zone], '⡇'),
            _ if hold == Some(i) && 2 * i >= halves => (METER_HOLD, '⡇'),
            _ => (METER_UNLIT[zone], '⣿'),
        };
        out.push_str(&style(colour, LCD_BG));
        out.push(glyph);
    }
    out
}

/// The volume bar: one cell per step, coloured from green through yellow to
/// red along its length, with the percentage and the keys that move it.
pub fn volume_bar(percent: u8) -> String {
    let filled = usize::from(percent.min(100)) * VOLUME_CELLS / 100;
    let mut out = String::new();
    for i in 0..VOLUME_CELLS {
        let along = (i + 1) as f32 / VOLUME_CELLS as f32;
        let zone = if along > 0.85 {
            2
        } else if along > 0.6 {
            1
        } else {
            0
        };
        if i < filled {
            out.push_str(&style(METER_LIT[zone], GROOVE_BG));
            out.push('⣿');
        } else {
            out.push_str(&style(UNLIT, GROOVE_BG));
            out.push('⣀');
        }
    }
    out
}

fn volume_row(percent: u8) -> String {
    let frame = style(LABEL, FRAME_BG);
    let mut row = Row::default();
    row.put(&frame, " VOL ")
        .put_styled(&volume_bar(percent), VOLUME_CELLS)
        .put(&style(LCD_GREEN, LCD_BG), &format!("{percent:>4}%"))
        .put(&style(UNLIT, FRAME_BG), "   ↑→ louder  ↓← softer  q stop");
    row.pad_to(&frame, WIDTH);
    row.text
}

/// A line under construction that knows how many columns it shows.
#[derive(Default)]
struct Row {
    text: String,
    width: usize,
}

impl Row {
    fn put(&mut self, style: &str, text: &str) -> &mut Self {
        self.text.push_str(style);
        self.text.push_str(text);
        self.width += text.chars().count();
        self
    }

    /// Text whose styling is already embedded, showing `width` columns.
    fn put_styled(&mut self, text: &str, width: usize) -> &mut Self {
        self.text.push_str(text);
        self.width += width;
        self
    }

    fn pad_to(&mut self, style: &str, width: usize) -> &mut Self {
        let gap = width.saturating_sub(self.width);
        self.put(style, &" ".repeat(gap))
    }

    fn append(&mut self, other: Row) -> &mut Self {
        self.put_styled(&other.text, other.width)
    }
}

/// What the window says about the tune, fixed for the whole run.
#[derive(Debug, Clone)]
pub struct TuneInfo {
    /// `Author - Name`, or the file name when the header has neither.
    pub title: String,
    pub released: String,
    /// 1-based.
    pub song: u8,
    pub songs: u8,
    pub pal: bool,
    pub sample_rate: f32,
}

/// What the transport is doing, shown by the mark beside the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    Playing,
    Paused,
    Rewinding,
    FastForwarding,
    /// Finished or stopped; the last frame.
    Stopped,
}

impl Status {
    fn mark(self) -> &'static str {
        match self {
            Status::Playing => "▶",
            Status::Paused => "‖",
            Status::Rewinding => "«",
            Status::FastForwarding => "»",
            Status::Stopped => "■",
        }
    }
}

/// The player window, redrawn in place on stderr.
pub struct Window {
    info: TuneInfo,
    analyzer: Analyzer,
    /// Register snapshots and block loudness, each tagged with the sample
    /// count fed when it was taken, so the panel can show what the chip was
    /// doing at the moment being heard rather than at the moment being
    /// rendered.
    blocks: VecDeque<(usize, Regs, Loudness)>,
    meters: Meters,
    /// The playback volume in percent, when the keys can change it.
    volume: Option<u8>,
    status: Status,
    /// The most the listener can lag the render, in samples.
    delay: usize,
    fed: usize,
    /// How many samples were fed before the current song's first, so a
    /// position in the song can be found among the blocks.
    base: usize,
    drawn_lines: usize,
    last: Option<(Instant, f64)>,
    interval: Duration,
}

impl Window {
    /// `delay` is how many rendered samples sit between the render and the
    /// listener; everything shown lags the render by that much.
    pub fn new(info: TuneInfo, delay: usize) -> Self {
        let analyzer = Analyzer::new(info.sample_rate, BANDS, 60.0, 14_000.0, delay);
        Self {
            info,
            analyzer,
            blocks: VecDeque::new(),
            meters: Meters::default(),
            volume: None,
            status: Status::Playing,
            delay,
            fed: 0,
            base: 0,
            drawn_lines: 0,
            last: None,
            interval: Duration::from_millis(40),
        }
    }

    /// Show a volume bar at `percent`, or none.
    pub fn set_volume(&mut self, percent: Option<u8>) {
        self.volume = percent;
    }

    /// Show what the transport is doing.
    pub fn set_status(&mut self, status: Status) {
        self.status = status;
    }

    /// Show the pause mark instead of the play mark.
    #[deprecated(since = "1.1.0", note = "use `set_status`")]
    pub fn set_paused(&mut self, paused: bool) {
        self.status = if paused {
            Status::Paused
        } else {
            Status::Playing
        };
    }

    /// Jump to `position` samples into the current song, as a rewind or
    /// fast-forward does: what was fed before is no longer what is coming, so
    /// the spectrum starts again; the meters run on.
    pub fn seek(&mut self, position: usize) {
        self.analyzer = Analyzer::new(self.info.sample_rate, BANDS, 60.0, 14_000.0, self.delay);
        self.blocks.clear();
        self.fed = self.base + position;
        self.last = None;
    }

    /// Start over on another song, or the same one from the top: the clock,
    /// spectrum and meters begin again, drawn over the window in place.
    pub fn change_song(&mut self, info: TuneInfo) {
        self.analyzer = Analyzer::new(info.sample_rate, BANDS, 60.0, 14_000.0, self.delay);
        self.info = info;
        self.blocks.clear();
        self.meters = Meters::default();
        self.fed = 0;
        self.base = 0;
        self.last = None;
    }

    /// Carry on into another song with no break in the sound, as when one
    /// song cross-fades into the next: the song's first `rendered` samples
    /// have already been fed, mixed into the end of the one before. The
    /// spectrum and meters run on; the clock starts from the new song's top.
    pub fn continue_song(&mut self, info: TuneInfo, rendered: usize) {
        self.info = info;
        self.base = self.fed.saturating_sub(rendered);
        self.last = None;
    }

    /// The next rendered samples, and the chip's registers after them.
    pub fn feed(&mut self, samples: &[f32], regs: Regs) {
        self.analyzer.feed(samples);
        self.fed += samples.len();
        self.blocks
            .push_back((self.fed, regs, Loudness::of(samples)));
    }

    /// Catch up to sample `at`: the registers as they stood there, and the
    /// loudest of the blocks heard since the previous call.
    fn advance(&mut self, at: usize) -> (Regs, Loudness) {
        let mut loudness = Loudness::default();
        while self.blocks.len() > 1 && self.blocks[0].0 < at {
            if let Some((_, _, l)) = self.blocks.pop_front() {
                loudness = loudness.max(l);
            }
        }
        match self.blocks.front() {
            Some(&(_, regs, l)) => (regs, loudness.max(l)),
            None => ([0; 25], loudness),
        }
    }

    /// Redraw, unless the previous redraw was too recent and `force` is false;
    /// `stopped` shows the stop mark. The 1.0 form of [`Window::redraw`]
    /// with [`Window::set_status`].
    #[deprecated(since = "1.1.0", note = "use `set_status` and `redraw`")]
    pub fn draw(
        &mut self,
        played: f64,
        length: Length,
        stopped: bool,
        force: bool,
    ) -> io::Result<()> {
        if stopped {
            self.status = Status::Stopped;
        } else if self.status == Status::Stopped {
            self.status = Status::Playing;
        }
        self.redraw(played, length, force)
    }

    /// Redraw, unless the previous redraw was too recent and `force` is false.
    /// `played` is how far into the song the listener is, in seconds.
    pub fn redraw(&mut self, played: f64, length: Length, force: bool) -> io::Result<()> {
        let now = Instant::now();
        let dt = match self.last {
            Some((t, _)) if !force && now.duration_since(t) < self.interval => return Ok(()),
            Some((_, before)) => (played - before).max(0.0) as f32,
            None => 0.0,
        };
        self.last = Some((now, played));
        let heard = self.base + (played * f64::from(self.info.sample_rate)) as usize;
        // The spectrum is taken from the samples being heard: as far behind
        // the newest fed as the listener is, which is less than the whole
        // buffer just after the queue was dropped.
        self.analyzer
            .set_delay(self.fed.saturating_sub(heard).min(self.delay));
        self.analyzer.update(dt.min(0.25));
        let (regs, loudness) = self.advance(heard);
        self.meters.update(loudness, dt.min(0.25));

        let lines = self.render(played, length, &regs);
        let mut out = String::new();
        if self.drawn_lines > 0 {
            write!(out, "\x1b[{}A", self.drawn_lines).ok();
        }
        for line in &lines {
            out.push_str("\r\x1b[2K");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        }
        self.drawn_lines = lines.len();
        let mut err = io::stderr().lock();
        err.write_all(out.as_bytes())?;
        err.flush()
    }

    /// Every line of the window, styled.
    fn render(&self, played: f64, length: Length, regs: &Regs) -> Vec<String> {
        let frame = style(LABEL, FRAME_BG);
        let blank = || {
            let mut r = Row::default();
            r.pad_to(&frame, WIDTH);
            r.text
        };
        let mut lines = vec![self.title_bar(), blank()];

        let lcd = self.lcd(played);
        let panel = self.panel(played, length, regs);
        for (left, right) in lcd.into_iter().zip(panel) {
            let mut row = Row::default();
            row.put(&frame, " ")
                .append(left)
                .put(&frame, "  ")
                .append(right);
            row.pad_to(&frame, WIDTH);
            lines.push(row.text);
        }

        lines.push(blank());
        lines.push(self.seek_bar(played, length));
        if let Some(percent) = self.volume {
            lines.push(volume_row(percent));
        }
        lines.push(blank());
        lines
    }

    fn title_bar(&self) -> String {
        let name = " SID·PLAY ";
        let side = WIDTH - name.chars().count() - 2;
        let mut row = Row::default();
        row.put(&style(GOLD, FRAME_BG), " ")
            .put(&style(GOLD, FRAME_BG), &"═".repeat(side / 2))
            .put(&format!("{}\x1b[1m", style(SILVER, FRAME_BG)), name)
            .put(&style(GOLD, FRAME_BG), &"═".repeat(side - side / 2))
            .put(&style(GOLD, FRAME_BG), " ");
        row.text
    }

    /// The LCD: a play mark and the clock over the spectrum, one `Row` per
    /// line, each `LCD_CELLS + 2` columns.
    fn lcd(&self, played: f64) -> Vec<Row> {
        let green = style(LCD_GREEN, LCD_BG);
        let mut rows = Vec::new();
        let clock = big_clock(played);
        let mark = self.status.mark();
        for (i, digits) in clock.iter().enumerate() {
            let mut row = Row::default();
            row.put(&green, if i == 0 { " " } else { "  " });
            if i == 0 {
                row.put(&format!("{green}\x1b[1m"), mark).put(&green, " ");
            } else {
                row.put(&green, " ");
            }
            row.put(&green, digits).pad_to(&green, LCD_CELLS + 2);
            rows.push(row);
        }
        // One band per cell, in the cell's left dot column.
        let gapped =
            |values: &[f32]| -> Vec<f32> { values.iter().flat_map(|&v| [v, 0.0]).collect() };
        let spectrum = spectrum_rows(
            &gapped(self.analyzer.levels()),
            &gapped(self.analyzer.peaks()),
            SPECTRUM_ROWS,
        );
        for (line, colour) in spectrum.iter().zip(SPECTRUM_COLOURS) {
            let mut row = Row::default();
            row.put(&style(colour, LCD_BG), " ")
                .put(&style(colour, LCD_BG), line)
                .pad_to(&style(colour, LCD_BG), LCD_CELLS + 2);
            rows.push(row);
        }
        rows
    }

    /// The right-hand panel, one `Row` per LCD line, each `PANEL` columns.
    fn panel(&self, played: f64, length: Length, regs: &Regs) -> Vec<Row> {
        let frame = style(LABEL, FRAME_BG);
        let lcd = style(LCD_GREEN, LCD_BG);
        let lit = |on: bool| style(if on { LCD_GREEN } else { UNLIT }, FRAME_BG);

        // The scrolling title.
        let total = match length {
            Length::Known(t) => crate::display::clock(t),
            Length::UntilSilence(_) => "?:??".to_owned(),
        };
        let mut text = format!("{}. {}", self.info.song, self.info.title);
        if !self.info.released.is_empty() {
            write!(text, " ({})", self.info.released).ok();
        }
        write!(text, " ({total})  ***  ").ok();
        let offset = (played * SCROLL_PER_SECOND) as usize;
        let mut title = Row::default();
        title
            .put(&lcd, " ")
            .put(&lcd, &marquee(&text, PANEL - 2, offset))
            .put(&lcd, " ");

        // The facts, in lit boxes.
        let kilohertz = format!(" {} ", (self.info.sample_rate / 1000.0).round());
        let song = format!(" {}/{} ", self.info.song, self.info.songs);
        let mut facts = Row::default();
        facts
            .put(&lcd, &kilohertz)
            .put(&frame, " kHz  ")
            .put(&lcd, " 6581 ")
            .put(&frame, " chip  ")
            .put(&lcd, if self.info.pal { " PAL " } else { " NTSC " })
            .put(&frame, "  song ")
            .put(&lcd, &song);

        // Each voice: its gate and which waveforms it has selected.
        let mut voices = Row::default();
        for v in 0..3 {
            let control = regs[7 * v + 4];
            voices
                .put(&frame, &format!("{}", v + 1))
                .put(&lit(control & 1 != 0), "●");
            for (bit, letter) in [(4, "T"), (5, "S"), (6, "P"), (7, "N")] {
                voices.put(&lit(control & (1 << bit) != 0), letter);
            }
            voices.put(&frame, "  ");
        }
        let mode = regs[24];
        voices.put(&frame, " ");
        for (bit, name) in [(4, "LP"), (5, "BP"), (6, "HP")] {
            voices
                .put(&lit(mode & (1 << bit) != 0), name)
                .put(&frame, " ");
        }
        voices.put(&lit(mode & 0x80 != 0), "3OFF");

        // The output level: an RMS meter with VU ballistics over a peak
        // meter with a hold marker, each with its reading in dB.
        let meter_cells = PANEL - 4 - 1 - 6;
        let meter = |label: &str, level: f32, hold: Option<f32>, reading: f32| {
            let mut row = Row::default();
            row.put(&frame, label)
                .put_styled(&vu_bar(level, hold, meter_cells), meter_cells)
                .put(&frame, " ")
                .put(&lcd, &format!("{:>3.0} dB", reading.max(METER_FLOOR_DB)));
            row
        };
        let rms = meter("RMS ", self.meters.rms_db(), None, self.meters.rms_db());
        let peak = meter(
            "PK  ",
            self.meters.peak_db(),
            Some(self.meters.hold_db()),
            self.meters.hold_db(),
        );

        let mut rows = vec![title, facts, voices, rms, peak];
        for row in &mut rows {
            row.pad_to(&frame, PANEL);
        }
        rows
    }

    /// The seek groove: braille track, gold where played, a silver thumb.
    /// With no end in sight there is nothing to measure against, so the
    /// groove stays empty.
    fn seek_bar(&self, played: f64, length: Length) -> String {
        let cells = WIDTH - 2;
        let frame = style(LABEL, FRAME_BG);
        let mut row = Row::default();
        row.put(&frame, " ");
        let end = match length {
            Length::Known(t) | Length::UntilSilence(Some(t)) => Some(t),
            Length::UntilSilence(None) => None,
        };
        match end {
            Some(t) => {
                let thumb_cells = 3;
                let travel = cells - thumb_cells;
                let at = ((played / t).clamp(0.0, 1.0) * travel as f64).round() as usize;
                row.put(&style(GOLD, GROOVE_BG), &"⠶".repeat(at))
                    .put(&style(SILVER, GROOVE_BG), &"⣿".repeat(thumb_cells))
                    .put(&style(UNLIT, GROOVE_BG), &"⠤".repeat(travel - at));
            }
            None => {
                row.put(&style(UNLIT, GROOVE_BG), &"⠤".repeat(cells));
            }
        }
        row.put(&frame, " ");
        row.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strip ANSI escapes, leaving what the terminal shows.
    fn visible(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn window() -> Window {
        Window::new(
            TuneInfo {
                title: "Ben Daglish & Anthony Lees - The Last Ninja".into(),
                released: "1987 System 3".into(),
                song: 1,
                songs: 11,
                pal: true,
                sample_rate: 44_100.0,
            },
            0,
        )
    }

    #[test]
    fn the_volume_bar_fills_one_cell_per_step() {
        let bar = |p| visible(&volume_bar(p));
        assert_eq!(bar(0), "⣀".repeat(VOLUME_CELLS));
        assert_eq!(bar(100), "⣿".repeat(VOLUME_CELLS));
        assert_eq!(bar(25), format!("{}{}", "⣿".repeat(5), "⣀".repeat(15)));
    }

    #[test]
    fn the_canvas_maps_dots_to_braille_bits() {
        let mut c = Canvas::new(2, 1);
        c.set(0, 0);
        c.set(3, 3);
        c.set(9, 9);
        assert_eq!(c.rows(), vec!["⠁⢀".to_owned()]);
    }

    #[test]
    fn the_big_clock_draws_eight_and_the_colon() {
        let [top, bottom] = big_clock(8.0 * 60.0 + 8.0);
        assert_eq!(top.chars().count(), 13);
        assert_eq!(bottom.chars().count(), 13);
        // 0 then 8: an 8 has its middle bar, a 0 does not.
        let top: Vec<char> = top.chars().collect();
        assert_eq!(top[0], '⡏'); // left column of a 0: rows 0..3 and bar on top
        assert_eq!(top[3], '⣏'); // left column of an 8: adds the middle bar
        assert_eq!(top[6], '⠂'); // the colon's upper dot
    }

    #[test]
    fn minutes_stop_at_ninety_nine() {
        assert_eq!(big_clock(200.0 * 60.0), big_clock(99.0 * 60.0));
    }

    #[test]
    fn short_titles_stand_still_and_long_ones_wrap() {
        assert_eq!(marquee("abc", 5, 7), "abc  ");
        assert_eq!(marquee("abcdef", 4, 0), "abcd");
        assert_eq!(marquee("abcdef", 4, 4), "efab");
    }

    #[test]
    fn every_line_is_the_window_width() {
        let mut w = window();
        let mut regs = [0u8; 25];
        regs[4] = 0x41;
        regs[24] = 0x1f;
        w.feed(&vec![0.1; 9000], regs);
        let lines = w.render(51.0, Length::Known(198.0), &regs);
        let endless = w.render(51.0, Length::UntilSilence(None), &regs);
        assert_eq!(visible(&endless[8]).chars().count(), WIDTH);
        w.set_volume(Some(35));
        let with_volume = w.render(51.0, Length::Known(198.0), &regs);
        assert_eq!(with_volume.len(), 11);
        let row = visible(&with_volume[9]);
        assert_eq!(row.chars().count(), WIDTH, "{row:?}");
        assert!(row.contains("35%"));
        assert_eq!(lines.len(), 10);
        for line in &lines {
            assert_eq!(visible(line).chars().count(), WIDTH, "{:?}", visible(line));
        }
        let all: String = lines.iter().map(|l| visible(l)).collect();
        assert!(all.contains("SID·PLAY"));
        assert!(all.contains("1/11"));
    }

    #[test]
    fn the_panel_follows_the_registers_at_the_moment_heard() {
        let mut w = window();
        let mut first = [0u8; 25];
        first[24] = 0x05;
        let mut second = [0u8; 25];
        second[24] = 0x0f;
        w.feed(&[0.0; 100], first);
        w.feed(&[0.0; 100], second);
        assert_eq!(w.advance(50).0[24], 0x05);
        assert_eq!(w.advance(150).0[24], 0x0f);
    }

    #[test]
    fn advancing_reports_the_loudest_block_passed() {
        let mut w = window();
        w.feed(&[0.5; 100], [0; 25]);
        w.feed(&[0.1; 100], [0; 25]);
        w.feed(&[0.0; 100], [0; 25]);
        let (_, l) = w.advance(250);
        assert_eq!(l.peak, 0.5);
        // Nothing louder since: only the current, silent block.
        assert_eq!(w.advance(250).1, Loudness::default());
    }

    #[test]
    fn loudness_of_a_square_wave() {
        let l = Loudness::of(&[0.5, -0.5, 0.5, -0.5]);
        assert!((l.rms - 0.5).abs() < 1e-6 && l.peak == 0.5);
        assert_eq!(Loudness::of(&[]), Loudness::default());
    }

    #[test]
    fn the_rms_needle_takes_about_a_vu_time_constant_to_rise() {
        let mut m = Meters::default();
        m.update(
            Loudness {
                rms: 1.0,
                peak: 1.0,
            },
            VU_SECONDS,
        );
        // One time constant: 63% of the way there.
        assert!((m.rms - 0.632).abs() < 0.01, "{}", m.rms);
        assert_eq!(m.peak_db(), 0.0);
    }

    #[test]
    fn the_peak_falls_and_the_hold_waits_before_sinking() {
        let mut m = Meters::default();
        m.update(
            Loudness {
                rms: 0.0,
                peak: 1.0,
            },
            0.1,
        );
        m.update(Loudness::default(), 0.5);
        assert!((m.peak_db() + 12.0).abs() < 1e-3, "{}", m.peak_db());
        assert_eq!(m.hold_db(), 0.0);
        m.update(Loudness::default(), 0.6);
        assert!(m.hold_db() < 0.0 && m.hold_db() >= m.peak_db());
    }

    #[test]
    fn the_meter_lights_half_cells_and_marks_the_hold() {
        let glyphs = |s: String| -> String { visible(&s) };
        // Four cells over 48 dB: 12 dB a cell, 6 dB a half.
        assert_eq!(glyphs(vu_bar(METER_FLOOR_DB, None, 4)), "⣿⣿⣿⣿");
        assert_eq!(glyphs(vu_bar(-30.0, None, 4)), "⣿⡇⣿⣿");
        assert_eq!(glyphs(vu_bar(-30.0, Some(-3.0), 4)), "⣿⡇⣿⡇");
        let full = vu_bar(0.0, None, 4);
        assert!(full.contains(&format!("38;5;{}", METER_LIT[2])));
    }
}
