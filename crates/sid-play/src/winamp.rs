//! A player window in the style of a classic desktop MP3 player, drawn on a
//! terminal. A black LCD on the left carries a large clock and a small
//! spectrum analyser, both built from Unicode braille; on the right sit a
//! scrolling title, the playback facts in little lit boxes, the state of the
//! chip's three voices and filter, and two sliders that follow the tune's own
//! master volume and filter cutoff. A seek groove runs along the bottom.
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

/// A slider `width` cells wide at `fraction` of its travel: gold up to the
/// thumb, grey beyond it.
fn slider(fraction: f32, width: usize) -> String {
    let thumb = (fraction.clamp(0.0, 1.0) * (width - 1) as f32).round() as usize;
    let mut out = style(GOLD, FRAME_BG);
    out.push_str(&"━".repeat(thumb));
    out.push_str(&style(SILVER, FRAME_BG));
    out.push('█');
    out.push_str(&style(UNLIT, FRAME_BG));
    out.push_str(&"━".repeat(width - 1 - thumb));
    out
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

/// The player window, redrawn in place on stderr.
pub struct Window {
    info: TuneInfo,
    analyzer: Analyzer,
    /// Register snapshots, each tagged with the sample count fed when it was
    /// taken, so the panel can show what the chip was doing at the moment
    /// being heard rather than at the moment being rendered.
    regs: VecDeque<(usize, Regs)>,
    fed: usize,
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
            regs: VecDeque::new(),
            fed: 0,
            drawn_lines: 0,
            last: None,
            interval: Duration::from_millis(40),
        }
    }

    /// The next rendered samples, and the chip's registers after them.
    pub fn feed(&mut self, samples: &[f32], regs: Regs) {
        self.analyzer.feed(samples);
        self.fed += samples.len();
        self.regs.push_back((self.fed, regs));
    }

    /// The registers as they stood at sample `at`.
    fn regs_at(&mut self, at: usize) -> Regs {
        while self.regs.len() > 1 && self.regs[0].0 < at {
            self.regs.pop_front();
        }
        self.regs.front().map(|r| r.1).unwrap_or([0; 25])
    }

    /// Redraw, unless the previous redraw was too recent and `force` is false.
    /// `played` is in seconds; `stopped` swaps the play mark for a stop mark.
    pub fn draw(
        &mut self,
        played: f64,
        length: Length,
        stopped: bool,
        force: bool,
    ) -> io::Result<()> {
        let now = Instant::now();
        let dt = match self.last {
            Some((t, _)) if !force && now.duration_since(t) < self.interval => return Ok(()),
            Some((_, before)) => (played - before).max(0.0) as f32,
            None => 0.0,
        };
        self.last = Some((now, played));
        self.analyzer.update(dt.min(0.25));
        let regs = self.regs_at((played * f64::from(self.info.sample_rate)) as usize);

        let lines = self.render(played, length, stopped, &regs);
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
    fn render(&self, played: f64, length: Length, stopped: bool, regs: &Regs) -> Vec<String> {
        let frame = style(LABEL, FRAME_BG);
        let blank = || {
            let mut r = Row::default();
            r.pad_to(&frame, WIDTH);
            r.text
        };
        let mut lines = vec![self.title_bar(), blank()];

        let lcd = self.lcd(played, stopped);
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
    fn lcd(&self, played: f64, stopped: bool) -> Vec<Row> {
        let green = style(LCD_GREEN, LCD_BG);
        let mut rows = Vec::new();
        let clock = big_clock(played);
        let mark = if stopped { "■" } else { "▶" };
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

        // The master volume and the filter cutoff.
        let volume = f32::from(mode & 0x0f) / 15.0;
        let cutoff = f32::from(u16::from(regs[21] & 7) | (u16::from(regs[22]) << 3)) / 2047.0;
        let slider_cells = 14;
        let mut sliders = Row::default();
        sliders
            .put(&frame, "VOL ")
            .put_styled(&slider(volume, slider_cells), slider_cells)
            .put(&frame, "   CUT ")
            .put_styled(&slider(cutoff, slider_cells), slider_cells)
            .put(&frame, "  RES ")
            .put(&lcd, &format!("{:X}", regs[23] >> 4));

        let mut rows = vec![title, facts, voices, Row::default(), sliders];
        for row in &mut rows {
            row.pad_to(&frame, PANEL);
        }
        rows
    }

    /// The seek groove: braille track, gold where played, a silver thumb.
    fn seek_bar(&self, played: f64, length: Length) -> String {
        let cells = WIDTH - 2;
        let fraction = match length {
            Length::Known(t) | Length::UntilSilence(t) => played / t,
        };
        let thumb_cells = 3;
        let travel = cells - thumb_cells;
        let at = (fraction.clamp(0.0, 1.0) * travel as f64).round() as usize;
        let frame = style(LABEL, FRAME_BG);
        let mut row = Row::default();
        row.put(&frame, " ")
            .put(&style(GOLD, GROOVE_BG), &"⠶".repeat(at))
            .put(&style(SILVER, GROOVE_BG), &"⣿".repeat(thumb_cells))
            .put(&style(UNLIT, GROOVE_BG), &"⠤".repeat(travel - at))
            .put(&frame, " ");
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
        let lines = w.render(51.0, Length::Known(198.0), false, &regs);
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
        assert_eq!(w.regs_at(50)[24], 0x05);
        assert_eq!(w.regs_at(150)[24], 0x0f);
    }
}
