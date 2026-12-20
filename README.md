# Gill Audio

A minimal DAW for recording and making beats. Fast and small, with its own set of effects and no
third-party plugins: you bring your own samples. Written in Rust.

**Status: early.** Working now: the channel rack (a step sequencer playing your samples), the
playlist (patterns and audio clips arranged into a song), the mixer (a master and 32 inserts with
eight effect slots each, and buses), a sample browser, recording from your microphone, saving and
opening projects, and exporting to WAV or MP3. Nine effects, Gill-Tune pitch correction among them.
Six skins. Next: the piano roll.

## Effects

Each one is written once, in `crates/gill-dsp`, for both Gill Audio's mixer and the plugin
versions (VST3 and AU, for FL Studio, Ableton, Logic and Reason).

| Effect | What it does |
| --- | --- |
| **Gill-EQ** | Seven bands: low cut and high cut (12, 24 or 48 dB/oct), low and high shelf, three bells. Draws its own curve. |
| **Gill-Compressor** | Threshold, ratio (to ∞:1), soft knee, attack, release, makeup, mix; peak or RMS detection; gain-reduction meter. |
| **Gill-Limiter** | Look-ahead brickwall (1.5 ms): no sample ever goes over the ceiling. Gain, ceiling, release. |
| **Gill-Saturator** | Tape, tube or hard clip, run at 4x the sample rate to keep aliasing down. Drive, tone, output, mix. |
| **Gill-Delay** | Stereo or ping-pong, free time or synced to the tempo (1/32 to 1/1, triplets, dotted). Filters in the repeats. |
| **Gill-PolyChorus** | Two to eight voices, each with its own sweep, spread across the stereo field. |
| **Gill-Reverb** | Eight-line feedback delay network: predelay, size, decay time, damping, diffusion, width, modulation. |
| **Gill-Convolver** | Reverb from impulse responses: Room, Hall and Plate built in, or load your own. |
| **Gill-Tune** | Pitch correction, from natural to hard-tuned: key and scale, voice type, retune speed, note transition, humanize, how much vibrato comes through, formant, tracking, amount, mix, A4 tuning. A tuner shows the note, how far the voice was from it and where it comes out. Keeps the formants and the singer's vibrato. Runs about 60 ms behind (Gill Audio and DAWs make up for it). Its engine is [SnapTune](https://github.com/NicoFerni/snaptune)'s, by Nico Fernandez, ported to Rust. |

Every effect: settings glide so moving a knob never clicks, the result doesn't depend on the
host's buffer size, and processing never allocates memory (tested under random automation).

### The plugin versions

`plugins/` builds all nine as VST3 and AU plugins (C++ and JUCE around the same Rust effects,
through `crates/gill-dsp-ffi`), in Gill-Tune's style: presets you can save and rename, knobs with
the effect's own value text, and a display for each (the EQ's curve with draggable bands, the
compressor's curve and meters, the delay's repeats, the reverb's decay...).

On a Mac (needs Xcode's command-line tools, CMake and Rust with both Mac targets:
`rustup target add aarch64-apple-darwin x86_64-apple-darwin`):

```sh
cmake -S plugins -B plugins/build -DCMAKE_BUILD_TYPE=Release
cmake --build plugins/build --config Release --parallel
```

The plugins install into `~/Library/Audio/Plug-Ins/VST3` and `Components`; rescan in your DAW.
`plugins/build/GillTool_artefacts/Release/GillTool --snapshot <folder>` saves a picture of every window.

## Run it on a Mac

**One-time setup** (in Terminal: press Cmd+Space, type Terminal, press Enter):

1. Apple's command-line tools: `xcode-select --install`, and click Install in the window that opens.
2. Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`, then press Enter at its
   question. Close Terminal and open a new one.
3. The code: install [GitHub Desktop](https://desktop.github.com), sign in, then **File > Clone
   repository > agill510/gill-audio**. It goes into `Documents/GitHub/gill-audio`.

**Build and install** (Terminal):

```sh
cd ~/Documents/GitHub/gill-audio
scripts/install-mac.sh
```

The first build takes a few minutes; then Gill Audio is in Applications and opens. Add
`--plugins` to build the Gill plugins too (VST3 and AU, for FL Studio, Ableton and Reason; needs
[CMake](https://cmake.org/download)).

**To give it to a friend:** `scripts/make-dmg.sh` makes `dist/Gill-Audio-<version>.dmg` (for Apple
Silicon Macs; add `--universal` for Intel Macs too) and shows it in Finder. Send that file. It isn't signed with an Apple
Developer ID, so the first time they open it, macOS asks them to allow it (System Settings >
Privacy & Security > Open Anyway); a note in the disk image says how.

**Update:** in GitHub Desktop, **Fetch origin** then **Pull origin**; then run
`scripts/install-mac.sh` again (a minute or so after the first time).

GitHub can also build it for you: **Actions** tab > **Build** > **Run workflow**, then download
`Gill-Audio-macOS` from that run's **Artifacts**. It only runs when asked, because macOS minutes
count ten times against the free monthly allowance for a private repository.

## Using it

Like FL Studio: make patterns in the channel rack, arrange them on the playlist.

| | |
| --- | --- |
| **Windows** | The playlist, channel rack and mixer are windows: open any together, move and resize them, minimise (the arrow) or close them. **View** (or F5, F6, F9) opens them again; **View > Arrange windows** puts them back. |
| **Browser** | The sidebar (F8): **+ Folder** adds a folder of sample packs; open its folders, click a file to hear it once, drag it onto the rack (a channel) or the playlist (a clip). Files still in iCloud (☁) download when clicked. **History** holds your recent playbacks and your last edits: click an edit to go back to it. The bottom half lists this project's recordings; **Delete unused…** deletes the takes that aren't on the playlist from your Mac. |
| **Playback bar** | Appears at the bottom while you hear a file: play it again, **LOOP**, **60 S LIMIT** (off to hear long files to the end), or drag it from the bar onto the rack or playlist. |
| **Undo** | Cmd+Z and Cmd+Shift+Z (Edit menu), or click any edit in the browser's History. |
| **Windows** | Double-click a window's title bar to fill the desk with it; again to put it back. |
| **Solo** | Right-click a channel's light, a playlist track's light or a mixer strip to hear only that; right-click again to hear everything. |
| **Rename** | Hover a pattern's name (in the rack), a playlist track or the insert's name (mixer panel) and click to type. |
| **Insert presets** | **PRESETS** in the mixer panel: save a track's effects under a name, load them onto any track. |
| **Selection** | Double-click and drag on the playlist's bar numbers: playback loops that stretch, and export takes just it. Right-click the ruler to clear it. |
| **Add samples** | Drag from the browser, or drop audio files from Finder on the channel rack. Each becomes a channel. |
| **Steps** | Click a step to switch it on or off. Hold the button and sweep across steps to paint them. |
| **Patterns** | The pattern picker in the top bar: choose one, or **+ New pattern**. The rack shows and edits the one chosen; 1, 2 or 4 bars each. |
| **Playlist** | Click an empty spot to paint the brush (the pattern chosen, or the last clip clicked). Drag a clip to move it, drag its right end to resize it, right-click to delete it, double-click a pattern clip to edit it. |
| **Audio clips** | Drop audio files on the playlist, or right-click a channel's name and choose **Paint on the playlist**. Click a clip to select it and press Delete to remove it. Double-click an audio clip for its properties: gain, pan, pitch (semitones and cents, resampled or stretched to keep its length), time stretch, reverse, normalize and fades. The original file is never changed. |
| **Snap** | The playlist's snap menu: None, 1/16, 1/8, 1/4 (a beat), 1/2 bar or a bar. Hold Alt while dragging to place freely whatever it says. |
| **Scroll and zoom** | Wheel: up and down. Shift+wheel: sideways. Ctrl+wheel (or pinch): zoom. |
| **Song position** | Click or drag on the playlist's ruler to set where the song plays from. |
| **Tracks** | 20 to start, up to 125: painting, dropping or moving a clip onto the empty rows below adds tracks, and there's always a spare one under the last clip. The arrows right of the snap menu: drag up for taller tracks, down for shorter (double-click to reset). The light mutes a track. |
| **PAT / SONG** | Play the chosen pattern on repeat, or the whole playlist. |
| **Mixer** | **MIXER** (or F9). Each new channel gets an insert of its own, named after it. The strips have just the volume fader (double-click for 0 dB) and a meter; click a strip to show its effect slots, pan, mute and solo in the panel on the right. Right-click the name there to rename the track. |
| **Routing** | The small box after a channel's pan shows its insert (M is the master): click to choose another. Click a playlist track's name to choose where its audio clips play. In the mixer, pick a track and click the arrow under any other strip to send it there too, or to stop: into the master, other inserts (a bus), or both. Soloing a track keeps the buses it plays into. |
| **Effects** | In the panel: click an empty slot to add one, click an effect to open its window. The light bypasses one effect; **FX ON/OFF** switches all the track's effects at once. Right-click an effect to move it up or down, replace or remove it. Escape closes the window in front. |
| **Record** | The round button beside Play: plays the song from its position and records your microphone onto the first free playlist track. You don't hear the input while recording; the take is lined up with the beat afterwards and saved in the project's *Recordings* folder. Up to 10 minutes a take. |
| **Projects** | **File > Save** (Cmd+S) saves a `.gill` file; samples stay where they are (keep them in the project's folder to move it as one). **Open** (Cmd+O), **New** (Cmd+N). Gill Audio asks before unsaved changes are lost. |
| **Export** | **EXPORT** (top right), **File > Export** or Cmd+E: the song, the selection or the current pattern as WAV (16 or 24-bit, or 32-bit float) or MP3 (320, 256 or 192 kbps). Effect tails ring out at the end. **Stems**: a file per playlist track in a folder you choose, wet or dry, all the same length. |
| **Import stems** | **File > Import stems…**, drop a folder on the window, or `gill-audio <folder>`: stem folders exported from FL Studio (`<Song>/<Project>/Wet` and `Dry`, holding `Track NN.wav`, with an optional `stems.json`). Pick projects from the list (search, by song); each becomes a session with a track per stem, every clip at the start, faders at 0 dB, the tempo and mutes from `stems.json`. Each track has a **W/D** switch (and **STEMS: WET / DRY** for all of them) that swaps versions in place with a 10 ms crossfade; a version loads the first time it's played. Several projects at once each get a `.gill` saved in a folder you choose. The stem files are only read, never changed. |
| **Settings** | **Audio**: output device, buffer size, recording input. **Plugins**: the built-in effects. **Folders**: where Save starts (your projects folder) and your sample folders. **History**: how many playbacks and edits to keep. **View > Skin**: Midnight, Graphite, Emerald, Amber, Crimson or Violet. |
| **VSTs** | **+ VSTs** in the channel rack lists the VST3 plugins on your Mac; loading them is still to come. |
| **Keys** | Space: play/stop. L: pattern/song. F5: playlist. F6: channel rack. F8: browser. F9: mixer. Cmd+S, Cmd+O, Cmd+N, Cmd+E. |
| **BPM** | Drag up or down; double-click to type a tempo, or to reset it to 140. |
| **Click** | The metronome. |
| **Channel name** | Click to hear the sample. Right-click to paint it on the playlist, replace it or remove the channel. |
| **Light** | Lights up when the channel plays. Click it to mute the channel. |
| **Volume / pan** | The two small bars after the name. Drag; hold Shift for fine moves; double-click to reset. |
| **CPU** | How much of the audio time budget the engine uses (top right). |
| **Master waveform** | Left of the CPU meter: what the master plays, scrolling live. Double-click it for the **visualizer**: a network lit by the music's frequencies, the waveform, and the project's numbers (key and scale worked out from the song, tempo, length, date, clips, tracks, effects, recordings, loudest peak). |
| **Clock** | The time from the song's start (or the pattern's): minutes, seconds, hundredths. Hover it for bar and beat. |

## How it's built

```
crates/gill-dsp      the effects (shared with the Gill plugins). No UI.
crates/gill-engine   the audio engine: transport, sequencer, sampler, mixer, sample loading. No UI.
crates/gill-app      the app: window and controls (egui), audio output (cpal).
scripts/             building the macOS app (its icon: crates/gill-app/assets/icon, drawn by draw-icon.js)
```

- **The audio thread never waits or allocates.** The UI sends the engine commands through a
  lock-free queue, and reads its position and meters from atomics. Samples are shared read-only;
  when the engine is done with one, it hands it back to the UI side to be freed there. A test
  checks that rendering audio performs no memory allocation at all.
- **Sample-accurate.** Every step lands on its exact frame, at any tempo and any buffer size (tested).
- **Light when idle.** The window redraws at full rate only while something moves; otherwise once a second.
  A mixer track does no work while nothing plays through it (once its effects' tails have died away).
- **Delay compensation.** Effects that look ahead (Gill-Tune ~62 ms, the convolver 5 ms, the limiter
  1.5 ms, the saturator 1 ms) make their track late, so the other tracks (and the metronome) are held
  back to match and the whole mix stays in time; recording and export allow for it.
- Samples are decoded with [Symphonia](https://github.com/pdeljanov/Symphonia) and converted to the
  output's sample rate with [Rubato](https://github.com/HEnquist/rubato) when they load.

## Tests

```sh
cargo test --workspace
```

## License

GNU AGPL v3 (see LICENSE). Gill-Tune's engine (`crates/gill-dsp/src/tune`) is a port of
[SnapTune](https://github.com/NicoFerni/snaptune) by Nico Fernandez, also under the AGPL v3. The app's fonts, Manrope and JetBrains Mono, are under the SIL Open Font
License 1.1 (`crates/gill-app/assets/fonts`); so are the plugins' IBM Plex fonts (`plugins/fonts`).
