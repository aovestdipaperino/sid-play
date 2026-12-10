<p align="center">
  <img src="assets/logo.svg" alt="sid-play: a singing 6581 chip" width="480">
</p>

# sid-play

Plays C64 PSID and RSID tunes through the [`mos6581`](https://crates.io/crates/mos6581) SID emulator. The 6510
code runs on the cycle-exact [`mos6510`](https://crates.io/crates/mos6510) crate
and the chip output plays live through the default audio device, or is
written to a WAV file. RSID
tunes play when they need only the interrupt hardware (CIA 1 and CIA 2 timer A,
the VIC-II raster interrupt) and the KERNAL's IRQ and NMI entry points; an RSID
that calls other ROM routines or runs BASIC does not, because there are no ROMs.

Licence: MIT OR Apache-2.0.

## Usage

```sh
cargo install sid-play
sid-play tune.sid                                  # play it, from the first song
sid-play tune.sid --seconds 20 --out out.wav       # render 20 s to a file
```

With no `--out` the tune plays live through the default output device; with
one it is rendered to that file (`--sink wav|audio` chooses explicitly, and a
WAV render with no `--out` goes to `out.wav`). Live output is the `playback`
feature, on by default, which pulls in `cpal` for the device and `crossterm`
for the keyboard. With `--no-default-features` the player only renders WAV
files and the crate needs nothing besides `mos6510` and `mos6581`; a library
user who wants only the loader, the WAV writer or the display pieces can turn
the default off the same way.

Without `--seconds` a tune plays to its end. The length comes from HVSC's
`DOCUMENTS/Songlengths.md5`, found in the directories above the tune or named
with `--songlengths FILE`. Failing both, `sid-play` uses a copy in the user's
cache directory (`$XDG_CACHE_HOME`, `%LOCALAPPDATA%` or `~/.cache`, under
`sid-play/`). With none there, it asks once at the terminal whether to fetch
it from hvsc.c64.org with the system's `curl`, and keeps the answer in
`sid-play/download-answer`; a yes also refreshes the copy once it is 120 days
old. `--download-lengths` fetches without asking; `--no-download-lengths` or
`SIDPLAY_NO_DOWNLOAD` never fetches, and neither does a run with no terminal
to ask at. The database carries no licence, so it is not bundled. For a tune
it does not list, a second copy of the
tune runs flat out with no audio while a `looping::Recorder` takes a snapshot
of each voice's pitch (to the nearest semitone), waveform and gate at every
play call; the length is where the snapshots start repeating (for a tune with
an intro, the loop point) or freeze on a held note. Pulse width and the filter
are ignored, as many players sweep them without resetting, and pitches may
differ by a semitone, for vibratos that do not restart with the song. A repeat
is believed once it has gone on for a further period (30 to 60 s) into its
third time through, so a section played two or three times in a row is not
taken for the loop. Live, the scan runs on its own thread and the clock shows
`?:??` until it reports; a WAV render waits for it. `--measure` prints only the
scan's answer. A tune that neither loops nor freezes within an hour plays until
it has been silent for three seconds: with no other limit when played live,
and for at most ten minutes when rendered to a WAV file.

Live, without `--seconds`, a multi-song file plays on to its last song: while
one song fades out, the next is set up and run alongside, fading in under it
with the complementary gain, so the two always sum to full scale.

A set end (a listed or measured length, or the WAV cap) fades out over the
last two seconds, the gain falling as the square of the time left; `--fade S`
sets the length and `--fade 0` turns it off. A `--seconds` excerpt is cut
exactly unless `--fade` is given, and a fade never covers more than half the
render. A tune that ends on silence has nothing to fade.

Live playback queues two seconds of audio (`sink::LIVE_BUFFER_SECONDS`), enough
to ride out a stall; stopping drops the queue rather than playing it out.

Against the HVSC database, on 18 local test tunes it lists, the scan lands
within 0.4 s on eleven and within 1.1 s on two more, within 2.1 s on the three
that freeze (HVSC adds a second or two of release), and is off on two:
`Tetris`, a 25:42 tune it puts at 27:19, and `All_Terrain_Vehicle_Simulator`,
whose notes repeat every 46 s although HVSC lists 3:08.

`--subsong N` selects a subsong (0-based); without it the first song plays,
whatever the file names as its start song. `--trace` prints diagnostics about
where the tune ran, what it read and which chip registers it wrote. `--ntsc`
uses the 60 Hz frame clock. `--poweron FILE` starts the tune from a 1024-byte
RAM image read from FILE instead of the built-in one. `--probe` prints the
resolved header and exits.

## The player window

<p align="center">
  <img src="https://raw.githubusercontent.com/aovestdipaperino/sid-play/main/docs/images/player.gif" alt="The sid-play terminal window playing The Last Ninja" width="720">
</p>

On a terminal, `sid-play` draws a player window on stderr in the style of a
classic desktop MP3 player, most of it in Unicode braille: a large
seven-segment clock and a 20-band spectrum analyser on a black LCD, a scrolling
title, the rate, chip, video standard and song in lit boxes, each voice's gate
and waveforms, the filter mode, LED-style VU meters for the output (RMS with VU
ballistics, peak with a hold marker) and a seek groove. Under `--sink audio` it
lags the render by the output buffer, so it shows what is being heard, and it
adds a volume bar. Up and down change the volume in 5% steps. A short press
(under 750 ms) on right or left moves to the next or previous song of the file
(next from the last song goes to the first), left restarting the current song
instead once more than three seconds of it have been heard. A long press on
right starts a fast-forward and on left a rewind (8x real time for two
seconds, then 30x), the clock and seek groove following the position and the
play mark turning to » or «. It runs on after the key comes up, until a long
press on the same arrow or a short press on either stops it, or it reaches
the start or end of the song; a long press on the other arrow turns it round.
The song resumes where it stopped, or stays paused if it was. Space pauses and
resumes; q, Esc or Ctrl-C stop the tune. The keys act through a
`sink::Transport`, which the device callback reads, so the volume and pause
skip the two-second queue, and a seek or song change empties it.

A fast-forward runs the emulation ahead without rendering the chip, which is
most of its cost, and every ten seconds of song keeps a snapshot of the
processor, RAM, CIAs, VIC-II and chip registers. A rewind restores the latest
snapshot before the target and runs forward from there. `mos6581` does not
expose the chip's analogue state, so after either jump its registers are
written into a reset chip and the last 0.1 s before the target is rendered and
dropped, which lets the envelopes and filter settle before anything is heard.

Telling a short press from a long one needs key releases. With a terminal
that speaks the kitty keyboard protocol the player asks for them, and the
Windows console always sends them, but a terminal's yes is not taken on
trust: some say yes and never send one. Until a release has actually arrived,
only presses count. A held key then shows as the keyboard's auto-repeat, a
second press after the repeat delay and then a quick stream (two presses
within 0.2 s after the first). It is long when a repeat arrives 750 ms or more
after the first press, and was let go once the repeats stop for 0.25 s. A
short press is acted on 0.7 s after it if nothing follows (X11's default
repeat delay is 660 ms); the first held key shows the real repeat delay, and
short presses settle 150 ms after it from then on. Once releases are seen, a
short press acts on release and a key still down at 750 ms is long. The window needs a
terminal at least 72 columns wide; `--quiet` turns it off, and it is never
drawn when stderr is not a terminal.

## Fidelity

The build has no GPL code or data and no optional GPL path. The chip uses
clean-room models for the filter cutoff, the combined waveforms and the chip
constants, and the player starts each tune from a clean-room power-on RAM image
built from documentation. See the "Clean-room defaults" and "Known fidelity
gaps" sections of [`docs/provenance.md`](https://github.com/aovestdipaperino/mos6581/blob/main/docs/provenance.md).

The 0.3.0 sound changes come from mos6581's DC model and output stage, which
came out of a round against a reference player (VICE `vsid`, ReSID 6581). The
method, the per-tune distances and the known gaps of that round are in the
"Fidelity against a reference player" section of
[`HANDSOFF.md`](https://github.com/aovestdipaperino/sid-play/blob/main/HANDSOFF.md).

## Tonality on real tunes

`scripts/tonality.py out.wav` (in the workspace checkout only; it is not shipped
in the published crate) prints the median autocorrelation peak of a render: 0.00
is silence, higher is more tonal. Over 10 s renders of the 17 tunes in the
workspace's `data/` directory (rendered 2026-11-12, sid-play 0.3.0 against
mos6581 0.3.0):

```
tune                                  tonality
05-09-87                                 0.69
4_Soccer_Sims_Soccer_Skills              0.69
5_Title_Tunes                            0.74
64_Dwarfs_on_XTC                         0.86
720_Degrees                              0.83
Acceleration-mix                         0.38
ACE_II                                   0.77
Action_Biker                             0.77
All_Points_Bulletin                      0.76
All_Terrain_Vehicle_Simulator            0.67
Alternative_World_Games                  0.72
Antics                                   0.83
Ark_Pandora                              0.47
Artura                                   0.82
Athena                                   0.60
Axel_F                                   0.25
last_ninja                               0.58
```

No tune is silent and none is below 0.20; the lowest are `Axel_F` at 0.25 and
`Acceleration-mix` at 0.38. Tonality shows that a tune plays, not that it sounds
right.
