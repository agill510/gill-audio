# Gill Audio

A minimal DAW for recording and making beats. Fast, small, no built-in plugins: you bring your own
samples. Written in Rust.

**Status: early.** Working now: the transport, the metronome and the channel rack (a step sequencer
playing your samples). Coming next, in order: playlist, recording, mixer (20+ tracks), piano roll,
WAV/MP3 export, and AG-Tune built in as a vocal tuner.

## Run it on a Mac

One-time setup:

1. Install Xcode's command-line tools: `xcode-select --install`
2. Install Rust from [rustup.rs](https://rustup.rs) (the one-line command on that page), then open a new Terminal window.

Then, in the `gill-audio` folder:

```sh
cargo run --release
```

The first build downloads the libraries and takes a few minutes; after that it starts in seconds.

To get a normal app you can keep in Applications and double-click:

```sh
scripts/make-macos-app.sh
open target
```

and drag **Gill Audio.app** to Applications. It isn't signed by Apple, so the first time,
right-click it and choose **Open**.

Once this is on GitHub, every push also builds the app there: **Actions** tab, the latest run,
**Artifacts**, `Gill-Audio-macOS`.

## Using it

| | |
| --- | --- |
| **Add samples** | Drop audio files (WAV, AIFF, FLAC, MP3, OGG) anywhere on the window, or **+ Add samples**. Each becomes a channel. |
| **Steps** | Click a step to switch it on or off. Hold the button and sweep across steps to paint them. |
| **Play / stop** | The play button, or **Space**. |
| **BPM** | Drag up or down; double-click to type a tempo, or to reset it to 140. |
| **Click** | The metronome. |
| **Pattern** | 1, 2 or 4 bars (16, 32 or 64 steps). |
| **Channel name** | Click to hear the sample. Right-click to replace it or remove the channel. |
| **Light** | Lights up when the channel plays. Click it to mute the channel. |
| **Volume / pan** | The two small bars after the name. Drag; hold Shift for fine moves; double-click to reset. |
| **CPU** | How much of the audio time budget the engine uses (top right). |

## How it's built

```
crates/gill-engine   the audio engine: transport, sequencer, sampler, sample loading. No UI.
crates/gill-app      the app: window and controls (egui), audio output (cpal).
scripts/             building the macOS app
```

- **The audio thread never waits or allocates.** The UI sends the engine commands through a
  lock-free queue, and reads its position and meters from atomics. Samples are shared read-only;
  when the engine is done with one, it hands it back to the UI side to be freed there. A test
  checks that rendering audio performs no memory allocation at all.
- **Sample-accurate.** Every step lands on its exact frame, at any tempo and any buffer size (tested).
- **Light when idle.** The window redraws at full rate only while something moves; otherwise once a second.
- Samples are decoded with [Symphonia](https://github.com/pdeljanov/Symphonia) and converted to the
  output's sample rate with [Rubato](https://github.com/HEnquist/rubato) when they load.

## Tests

```sh
cargo test --workspace
```

## License

GNU AGPL v3 (see LICENSE). The interface fonts, IBM Plex Sans and IBM Plex Mono, are under the SIL
Open Font License 1.1 (`crates/gill-app/assets/fonts`).
