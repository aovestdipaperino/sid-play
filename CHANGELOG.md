# Changelog

## 1.2.3 - 2026-12-10

### Changed

- The spectrum analyzer keeps its FFT scratch buffers instead of allocating
  two 32 KB vectors on every redraw, taking that heap churn off the thread
  that renders audio.

## 1.2.2 - 2026-12-10

### Changed

- Rewind and fast-forward last only while the arrow is held (750 ms or more)
  instead of toggling, and run at a steady 10x real time instead of
  speeding up from 8x to 30x. A short press still changes song.

## 1.2.1 - 2026-12-10

### Fixed

- Next and previous did nothing in terminals that say they report key
  releases but never send one (Warp among them): every press turned into a
  fast-forward or rewind that never ended. Releases are now relied on only
  once one has arrived.

### Changed

- Left and right: a short press (under 750 ms) changes song as before; a long
  press now toggles rewind or fast-forward, which runs on after the key comes
  up until a long press on the same arrow, a short press on either, or the
  start or end of the song stops it. A long press on the other arrow turns it
  round.

## 1.2.0 - 2026-12-10

### Changed

- The binary is `sid-play` (it was `render`), and `sid-play tune.sid` with
  nothing else plays the file live from its first song: `playback` is a
  default feature, the sink is live audio unless `--out` names a file (or the
  build has no audio), and an unset `--subsong` means the first song rather
  than the header's start song. `--no-default-features` gives the old
  WAV-only build.

## 1.1.0 - 2026-12-10

### Added

- Holding right fast-forwards and holding left rewinds, at 8x real time for
  two seconds and 30x after; taps still change song. The emulation runs ahead
  without rendering and keeps a snapshot every ten seconds to rewind to.
  Terminals with the kitty keyboard protocol are asked for key releases;
  elsewhere a hold is read from the keyboard's auto-repeat.
- `Transport::queued`, `Analyzer::set_delay`, `Window::seek`,
  `Window::set_status`, `Window::redraw` and `winamp::Status`.

### Changed

- `Window::draw` and `Window::set_paused` are deprecated in favour of
  `Window::redraw` and `Window::set_status(Status)`, one state for playing,
  paused, rewinding, fast-forwarding and stopped. Both still work as in 1.0.
- The window's clock and spectrum follow what is actually queued rather than
  assuming a full buffer, so they are right straight after a seek or song
  change.
- Live playback no longer prints the summary line when it ends (`--trace`
  still does).
- Internal: the player's implicit state machines are explicit enums: how
  the harness drives the tune (`Drive`, which also replaces three copies of
  the init/run phase), a song's span and its loop scan (`Span`), the silence
  rule (`Silence`), the next song's cross-fade (`Handover`), the transport
  (`Mode`), how the run ended (`Finish`), the arrow keys (`ArrowState`), and
  the run's action and download choice in the options. WAV renders are
  byte-for-byte unchanged.

## 1.0.0 - 2026-12-10

### Added

- A tune with no listed length has it worked out: a private copy runs flat
  out with no audio, a `looping::Recorder` snapshots each voice's pitch (to
  the semitone), waveform and gate at every play call, and the length is where
  the snapshots start repeating (the loop point, after any intro) or freeze on
  a held note. Live, the scan runs on a thread and the clock fills in when it
  reports; a WAV render waits for it. Most tunes are measured in under five
  seconds. `--measure` prints the scan's answer and exits.
- A tune that ends at a set point (listed or measured length, or the WAV cap)
  fades out over its last 2 s instead of stopping dead. `--fade S` sets the
  length, `--fade 0` turns it off; a `--seconds` excerpt stays exact unless
  `--fade` is given.

- Live playback of a multi-song file no longer stops after the first song: it
  plays on to the last, each song cross-fading into the next over the 2 s
  fade-out. The window carries on without a break, its clock starting over.
- With no songlength database beside the tune, `render` offers once to fetch
  HVSC's `Songlengths.md5` into the user's cache directory (via `curl`) and
  remembers the answer; a yes keeps it refreshed every 120 days.
  `--download-lengths` fetches without asking, `--no-download-lengths` (or
  `SIDPLAY_NO_DOWNLOAD`) never does. The file has no licence, so it is
  downloaded per user rather than bundled. The database is now read once per
  run instead of once per song.
- Space pauses and resumes live playback; the device plays silence and the
  queued audio waits, so playback picks up on the sample it left. The play
  mark turns to a pause mark.

### Changed

- The left and right arrows no longer change the volume (up and down still
  do). Right moves to the next song of a multi-song file (from the last song,
  to the first), left to the previous
  one, or back to the start of the current song once more than 3 s of it has
  played. Each change drops the queued audio, starts the new song's length
  lookup or loop scan, and cancels the old song's scan.
  `sink::AudioSink::volume` became `transport`, returning a `sink::Transport`
  with the volume, pause and queue control.
- Live playback queues 2 s of audio instead of 0.35 s, so stalls no longer
  glitch it. Stopping with q, Esc or Ctrl-C drops the queue, so the sound stops
  at once instead of playing out the buffer.

## 0.4.0 - 2026-12-10

### Added

- Without `--seconds`, a tune plays to its end. The length comes from HVSC's
  `Songlengths.md5`, found in `DOCUMENTS/` above the tune or named with
  `--songlengths FILE`, keyed by the file's MD5 (computed in-crate, no new
  dependency). A tune the database does not list ends after 3 s of silence, or
  10 s if it never sounds. Live playback (`--sink audio`) has no cap and runs
  until silence or until stopped; a WAV render is capped at 10 minutes. A
  known length is rendered to the exact sample; before, the last 4096-sample
  block could overshoot it.
- The PSID header's name, author and released fields are parsed for the
  display's title line.
- On a terminal, a player window in the style of a classic desktop MP3 player
  runs on stderr. A black LCD holds a large seven-segment clock and a 20-band
  spectrum, both drawn in braille. Beside it are a scrolling title, the rate,
  chip, clock and song in lit boxes, each voice's gate and waveforms, the
  filter mode, and a pair of LED-style VU meters on the output: RMS with VU
  ballistics (300 ms), and peak with a one-second hold marker, each with its
  reading in dBFS. A braille seek groove runs along the bottom. The chip's
  registers are snapshotted per block and shown at the moment heard, not the moment
  rendered: under `--sink audio` everything lags the render by the output
  buffer (`sink::LIVE_BUFFER_SECONDS`). `--quiet` turns the window off; it is
  never drawn when stderr is not a terminal.
- Under `--sink audio`, a volume bar under the seek groove, moved in 5% steps
  by the arrow keys (up and right louder, down and left softer); q, Esc and
  Ctrl-C stop the tune. The gain (the square of the percentage) is applied in
  the device callback, so changes skip the output buffer. The keys are read
  with `crossterm`, a new optional dependency enabled by `playback`; the
  default build gains nothing.

### Changed

- The default length is no longer 30 s; pass `--seconds 30` for the old
  behaviour.

## 0.3.1 - 2026-11-13

### Added

- RSID files are accepted. They share the PSID header and always have play
  address 0, so they run on the existing interrupt-driven path.
- A minimal VIC-II raster interrupt: $D011 bit 7 and $D012 (beam position and
  compare line), the $D019 latch and the $D01A enable, mirrored through
  $D000-$D3FF. It shares the IRQ input with CIA 1, so a tune that silences
  CIA 1 and drives itself from a raster IRQ now plays instead of staying silent.
- CIA 2 timer A, wired to NMI, with the KERNAL's NMI entry ($FFFA leads to
  `SEI / JMP ($0318)`) and a default $0318 handler that acknowledges CIA 2.
  Tunes that pace sample playback with NMIs now get them.

Effect: `Tetris` (RSID, raster IRQ plus NMI digi drums) plays; the rest of the
corpus renders byte-identical.

## 0.3.0 - 2026-11-13

Builds on mos6581 0.3. The sound changes in this release come from that
crate's clean-room DC model and output stage; this crate's own changes are the
harness fixes below.

### Fixed (PSID loader)

- Songs past 32 take their CIA/VBL speed from bit 31 of the speed field, as the
  PSID format says. Before, `--subsong 32` and above overflowed the shift (a
  panic in debug builds).

### Fixed (harness timing and interrupt model)

- CIA-speed songs now run on timer A in the KERNAL post-reset state, so latch writes change the tempo. `Axel_F` had played 9% fast.
- VBL songs run on the VIC-II frame: 312 x 63 = 19656 cycles PAL, 263 x 65 = 17095 NTSC (6567R8). Before, the period was clock/50, about 0.25% slow.
- A KERNAL-like IRQ chain: $FFFE saves registers and jumps through ($0314); the default handler acknowledges $DC0D and returns.
- A non-zero play address is always driven by the harness, and the KERNAL timer A runs for every song.
- Header length is 0x76 for v1 and 0x7C for v2 and later.
- The CIA CRA force-load strobe is honoured.

Effect: tempo and timing now follow the hardware. The median spectral distance to the reference player fell from 5.9 dB to 4.5 dB on these fixes alone (see `HANDSOFF.md`). Known stand-in: VBL songs with play=0 are driven only by the KERNAL's CIA 1 timer A interrupt (60 Hz) rather than a 50 Hz raster IRQ, since there is no VIC-II. That works only for tunes that leave the CIA interrupt enabled; a tune that writes $7F to $DC0D and uses raster IRQs ($D01A/$D012) gets no interrupts and plays silent.

## 0.2.0 (2026-11-12)

### Breaking

- Removed the `gpl-data` feature and the optional `sid-gpl-data` dependency.
  There is now a single build, licensed MIT OR Apache-2.0 with no GPL code or
  data.

### Changed

- Every render starts from the clean-room power-on RAM image (`CLEAN_POWERON`).
- Depends on `mos6581` 0.2, which has dropped its own `gpl-data` feature and
  uses clean-room models for the filter cutoff and the combined waveforms.

### Added

- `render --poweron FILE` loads a 1024-byte power-on RAM image from a file
  instead of the built-in one.
- `playback` feature: `sink::AudioSink` plays through the default output device
  via `cpal`. Off by default; the default build still depends only on `mos6510`
  and `mos6581`.
- `render --sink wav|audio` picks where samples go. `wav` stays the default and
  is unchanged; `audio` needs the `playback` feature and otherwise exits with an
  error saying so.

### Removed

- `scripts/fidelity-gap.sh`, which compared the default and `gpl-data` builds.
  `scripts/tonality.py` stays.
