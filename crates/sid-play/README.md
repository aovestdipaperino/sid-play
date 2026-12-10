<p align="center">
  <img src="assets/logo.svg" alt="sid-play: a singing 6581 chip" width="480">
</p>

# sid-play

Plays C64 PSID and RSID tunes through the [`mos6581`](https://crates.io/crates/mos6581) SID emulator. The 6510
code runs on the cycle-exact [`mos6510`](https://crates.io/crates/mos6510) crate
and the chip output is written to a WAV file by default (`render --sink audio`
plays it live through the default audio device, with `--features playback`). RSID
tunes play when they need only the interrupt hardware (CIA 1 and CIA 2 timer A,
the VIC-II raster interrupt) and the KERNAL's IRQ and NMI entry points; an RSID
that calls other ROM routines or runs BASIC does not, because there are no ROMs.

Licence: MIT OR Apache-2.0.

## Usage

```sh
cargo run --release -p sid-play --bin render -- tune.sid --seconds 20 --out out.wav
```

Playing out loud:

```sh
cargo run --release -p sid-play --features playback --bin render -- tune.sid --sink audio
```

`--sink wav` (the default) writes the file named by `--out`; `--sink audio`
plays through the default output device and ignores `--out`. It needs the
`playback` feature, the only one, which pulls in `cpal` for the device and
`crossterm` for the keyboard; without it the default build has no dependencies
besides `mos6510` and `mos6581`.

Without `--seconds` a tune plays to its end. The length comes from HVSC's
`DOCUMENTS/Songlengths.md5`, found in the directories above the tune or named
with `--songlengths FILE`. A tune it does not list plays until it has been
silent for three seconds: with no other limit when played live, so a tune that
loops forever plays until it is stopped, and for at most ten minutes when
rendered to a WAV file.

`--subsong N` selects a subsong (0-based). `--trace` prints diagnostics about
where the tune ran, what it read and which chip registers it wrote. `--ntsc`
uses the 60 Hz frame clock. `--poweron FILE` starts the tune from a 1024-byte
RAM image read from FILE instead of the built-in one. `--probe` prints the
resolved header and exits.

## The player window

<p align="center">
  <img src="https://raw.githubusercontent.com/aovestdipaperino/sid-play/main/docs/images/player.gif" alt="The sid-play terminal window playing The Last Ninja" width="720">
</p>

On a terminal, `render` draws a player window on stderr in the style of a
classic desktop MP3 player, most of it in Unicode braille: a large
seven-segment clock and a 20-band spectrum analyser on a black LCD, a scrolling
title, the rate, chip, video standard and song in lit boxes, each voice's gate
and waveforms, the filter mode, LED-style VU meters for the output (RMS with VU
ballistics, peak with a hold marker) and a seek groove. Under `--sink audio` it
lags the render by the output buffer, so it shows what is being heard, and it
adds a volume bar: the up and right arrows raise the volume, down and left
lower it, in 5% steps, and q, Esc or Ctrl-C stop the tune. The window needs a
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
