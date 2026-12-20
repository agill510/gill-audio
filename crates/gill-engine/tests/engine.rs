//! Engine tests: render to memory and check every hit lands on its exact frame, and that the audio
//! thread never allocates or frees memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use std::cell::RefCell;

use gill_engine::engine::{self, Command, MAX_STEPS, PlayMode, STEPS_PER_BAR};
use gill_engine::gill_dsp::{Effect, ParamInfo, Unit};
use gill_engine::song::TICKS_PER_STEP;
use gill_engine::{Clip, ClipSource, EffectBox, Engine, EngineHandle, MASTER, Pattern, Routing, SampleData, Song};

// Counts allocations and frees made on a thread while it is being watched.
struct CountingAllocator;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static EVENTS: Cell<usize> = const { Cell::new(0) };
}

fn note_event() {
    let _ = WATCHING.try_with(|watching| {
        if watching.get() {
            EVENTS.with(|events| events.set(events.get() + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_event();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_event();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_event();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Runs `f` and returns how many allocations and frees it made on this thread.
fn allocations_during(f: impl FnOnce()) -> usize {
    EVENTS.with(|e| e.set(0));
    WATCHING.with(|w| w.set(true));
    f();
    WATCHING.with(|w| w.set(false));
    EVENTS.with(|e| e.get())
}

const RATE: u32 = 48_000;

/// A one-frame click: its hits are easy to find to the exact frame.
fn impulse() -> Arc<SampleData> {
    Arc::new(SampleData::from_channels("impulse", vec![1.0], vec![1.0]))
}

fn noise(frames: usize) -> Arc<SampleData> {
    let mut state = 1u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    };
    let left: Vec<f32> = (0..frames).map(|_| next()).collect();
    let right: Vec<f32> = (0..frames).map(|_| next()).collect();
    Arc::new(SampleData::from_channels("noise", left, right))
}

fn setup(tempo: f64) -> (EngineHandle, Engine) {
    let (mut handle, engine) = engine::new(RATE);
    handle.send(Command::SetTempo(tempo));
    PATTERN.with(|p| *p.borrow_mut() = Pattern::new(STEPS_PER_BAR));
    (handle, engine)
}

thread_local! {
    /// The pattern the test is building (each test runs on its own thread).
    static PATTERN: RefCell<Pattern> = RefCell::new(Pattern::new(STEPS_PER_BAR));
}

/// Switches a step and sends the engine the one-pattern song that results.
fn set_step(handle: &mut EngineHandle, channel: usize, step: usize, on: bool) {
    PATTERN.with(|p| {
        let mut pattern = p.borrow_mut();

        if pattern.steps.len() <= channel {
            pattern.steps.resize(channel + 1, [false; MAX_STEPS]);
        }

        pattern.steps[channel][step] = on;
        handle.send(Command::SetSong(Arc::new(Song { patterns: vec![pattern.clone()], ..Song::default() })));
    });
}

/// Takes a channel's row out of the pattern (as the UI does when a channel is removed).
fn remove_row(handle: &mut EngineHandle, channel: usize) {
    PATTERN.with(|p| {
        let mut pattern = p.borrow_mut();
        pattern.steps.remove(channel);
        handle.send(Command::SetSong(Arc::new(Song { patterns: vec![pattern.clone()], ..Song::default() })));
    });
}

/// Renders `frames` frames of stereo in blocks of `block`, returning the left side.
fn render(engine: &mut Engine, frames: usize, block: usize) -> Vec<f32> {
    let mut left = Vec::with_capacity(frames);
    let mut buffer = vec![0.0; block * 2];
    let mut done = 0;

    while done < frames {
        let n = block.min(frames - done);
        engine.process(&mut buffer[..n * 2], 2);
        left.extend(buffer[..n * 2].iter().step_by(2));
        done += n;
    }

    left
}

fn hits(signal: &[f32]) -> Vec<usize> {
    signal.iter().enumerate().filter(|(_, v)| v.abs() > 1e-6).map(|(i, _)| i).collect()
}

#[test]
fn steps_land_on_their_exact_frames() {
    // 120 BPM at 48 kHz: a sixteenth is exactly 6000 frames, a bar 96000.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });

    for step in [0, 4, 8, 12] {
        set_step(&mut handle, 0, step, true);
    }

    handle.send(Command::Play);
    let out = render(&mut engine, 2 * 96_000, 512);
    assert_eq!(hits(&out), vec![0, 24_000, 48_000, 72_000, 96_000, 120_000, 144_000, 168_000]);
    assert!((out[0] - 0.8).abs() < 1e-6, "hit at the channel's default level, got {}", out[0]);
}

#[test]
fn odd_tempos_stay_sample_accurate() {
    // 137 BPM: 5255.47... frames a step. Each hit lands on the first frame at or after its exact time.
    let (mut handle, mut engine) = setup(137.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });

    for step in 0..STEPS_PER_BAR {
        set_step(&mut handle, 0, step, true);
    }

    handle.send(Command::Play);
    let step_frames = RATE as f64 * 60.0 / 137.0 / 4.0;
    let out = render(&mut engine, (step_frames * 40.0) as usize, 333);
    let expected: Vec<usize> = (0..40).map(|k| (k as f64 * step_frames - 1e-6).ceil() as usize).collect();
    assert_eq!(hits(&out), expected);
}

#[test]
fn output_does_not_depend_on_block_size() {
    let render_with = |block: usize| {
        let (mut handle, mut engine) = setup(128.0);
        handle.send(Command::SetSample { channel: 0, sample: Some(noise(9000)) });
        handle.send(Command::SetSample { channel: 1, sample: Some(impulse()) });
        handle.send(Command::SetChannelPan { channel: 0, pan: -0.4 });
        handle.send(Command::SetMetronome(true));

        for step in [0, 3, 6, 10, 13] {
            set_step(&mut handle, 0, step, true);
        }

        for step in [2, 7, 11] {
            set_step(&mut handle, 1, step, true);
        }

        handle.send(Command::Play);
        render(&mut engine, 150_000, block)
    };

    let reference = render_with(512);

    for block in [1, 7, 64, 1000, 4096] {
        assert!(render_with(block) == reference, "block size {block} changes the output");
    }
}

#[test]
fn tempo_change_keeps_the_musical_position() {
    // Hits on every step at 120 BPM (6000 frames apart); after a switch to 60 BPM they are 12000 apart.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });

    for step in 0..STEPS_PER_BAR {
        set_step(&mut handle, 0, step, true);
    }

    handle.send(Command::Play);
    let mut out = render(&mut engine, 15_000, 500); // hits at 0, 6000, 12000; 3000 into the third step
    handle.send(Command::SetTempo(60.0));
    out.extend(render(&mut engine, 40_000, 500));
    // The third step had 3000 of its 6000 frames left: at half speed that's 6000 more, so 21000.
    assert_eq!(hits(&out), vec![0, 6_000, 12_000, 21_000, 33_000, 45_000]);
}

#[test]
fn stop_fades_out_and_stops_triggering() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(noise(100_000)) });
    set_step(&mut handle, 0, 0, true);
    handle.send(Command::Play);
    render(&mut engine, 10_000, 256);
    assert!(engine_is_playing(&handle));

    handle.send(Command::Stop);
    let after = render(&mut engine, 200_000, 256);
    // A 4 ms fade (192 frames), then silence for good.
    assert!(after[..150].iter().any(|v| v.abs() > 1e-3), "the sound fades rather than cuts");
    assert!(after[256..].iter().all(|v| *v == 0.0), "silent after the fade, and nothing triggers");
    assert!(!engine_is_playing(&handle));
}

fn engine_is_playing(handle: &EngineHandle) -> bool {
    handle.shared.is_playing()
}

#[test]
fn mute_and_pan() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetSample { channel: 1, sample: Some(impulse()) });
    set_step(&mut handle, 0, 0, true);
    set_step(&mut handle, 1, 4, true);
    handle.send(Command::SetChannelMute { channel: 0, muted: true });
    handle.send(Command::SetChannelPan { channel: 1, pan: 1.0 });
    handle.send(Command::Play);

    let mut buffer = vec![0.0; 2 * 30_000];
    engine.process(&mut buffer, 2);
    let left = hits(&buffer.iter().step_by(2).copied().collect::<Vec<_>>());
    let right = hits(&buffer.iter().skip(1).step_by(2).copied().collect::<Vec<_>>());
    assert!(left.is_empty(), "muted channel 0 is silent and hard-right channel 1 has nothing on the left: {left:?}");
    assert_eq!(right, vec![24_000]);
}

#[test]
fn preview_plays_while_stopped() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 3, sample: Some(impulse()) });
    handle.send(Command::Preview { channel: 3 });
    assert_eq!(hits(&render(&mut engine, 1000, 256)), vec![0]);
}

#[test]
fn audio_thread_never_allocates_or_frees() {
    let (mut handle, mut engine) = setup(140.0);
    let first = noise(48_000);
    handle.send(Command::SetSample { channel: 0, sample: Some(first.clone()) });
    handle.send(Command::SetSample { channel: 1, sample: Some(impulse()) });
    handle.send(Command::SetMetronome(true));

    for step in 0..STEPS_PER_BAR {
        set_step(&mut handle, 0, step, true);
        set_step(&mut handle, 1, step, step % 2 == 0);
    }

    handle.send(Command::Play);
    let mut buffer = vec![0.0f32; 2 * 512];
    let mut events = allocations_during(|| {
        for _ in 0..200 {
            engine.process(&mut buffer, 2);
        }
    });

    // Swap the sample while its voices still play: the old one must be freed on this side, later.
    drop(first);
    handle.send(Command::SetSample { channel: 0, sample: Some(noise(1000)) });
    handle.send(Command::Stop);
    events += allocations_during(|| {
        for _ in 0..200 {
            engine.process(&mut buffer, 2);
        }
    });

    assert_eq!(events, 0, "the audio thread allocated or freed memory");
    handle.collect_garbage();
}

#[test]
fn reports_position_and_load() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::Play);
    render(&mut engine, 6000 * 5 + 10, 256);
    assert_eq!(handle.shared.step(), 5);
    assert!((handle.shared.position() - (5.0 + 10.0 / 6000.0)).abs() < 1e-4, "{}", handle.shared.position());
    assert!(handle.shared.take_load() > 0.0);
    assert_eq!(handle.shared.take_load(), 0.0, "reading the load resets it");
}

#[test]
fn volume_change_glides_while_sounding() {
    // A constant (DC) sample at level 1: a volume change shows as a straight glide, not a jump.
    let (mut handle, mut engine) = setup(120.0);
    let dc = Arc::new(SampleData::from_channels("dc", vec![1.0; 48_000], vec![1.0; 48_000]));
    handle.send(Command::SetSample { channel: 0, sample: Some(dc) });
    handle.send(Command::Preview { channel: 0 });
    let before = render(&mut engine, 1000, 128);
    handle.send(Command::SetChannelGain { channel: 0, gain: 0.2 });
    let after = render(&mut engine, 1000, 128);

    assert!((before[999] - 0.8).abs() < 1e-6);
    let ramp = (0.002 * RATE as f64) as usize; // 96 frames
    let biggest_jump = after.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(biggest_jump < 0.6 / ramp as f32 + 1e-5, "no step bigger than the glide's: {biggest_jump}");
    assert!((after[ramp - 1] - 0.2).abs() < 1e-5 && (after[999] - 0.2).abs() < 1e-6, "lands on the new level");
}

#[test]
fn removing_a_channel_moves_the_rest_up() {
    let (mut handle, mut engine) = setup(120.0);

    // Channel 0 hits step 0, channel 1 step 1, channel 2 step 2 (each a different level).
    for channel in 0..3 {
        let level = 0.25 * (channel + 1) as f32;
        let sample = Arc::new(SampleData::from_channels("hit", vec![level], vec![level]));
        handle.send(Command::SetSample { channel, sample: Some(sample) });
        set_step(&mut handle, channel, channel, true);
    }

    handle.send(Command::RemoveChannel { channel: 1 });
    remove_row(&mut handle, 1);
    handle.send(Command::Play);
    let out = render(&mut engine, 16_000, 512);

    // Channel 1 (step 1) is gone; channel 2 is now channel 1 and still plays on step 2.
    assert_eq!(hits(&out), vec![0, 12_000]);
    assert!((out[12_000] - 0.75 * 0.8).abs() < 1e-6);
    handle.collect_garbage();
}

// --- Songs: patterns and audio clips on the playlist -------------------------------------------

/// A one-hit pattern (step 0 on channel 0) and a song built from clips.
fn song(clips: Vec<Clip>, muted_tracks: Vec<bool>) -> Arc<Song> {
    let mut pattern = Pattern::new(STEPS_PER_BAR);
    pattern.steps = vec![[false; MAX_STEPS]];
    pattern.steps[0][0] = true;
    Arc::new(Song { patterns: vec![pattern], clips, muted_tracks, ..Song::default() })
}

/// A clip of the one-hit pattern, placed in steps.
fn pattern_clip(track: usize, start: u64, length: u64) -> Clip {
    const T: u64 = TICKS_PER_STEP;
    Clip { track, start: start * T, length: length * T, offset: 0, source: ClipSource::Pattern(0) }
}

#[test]
fn song_mode_plays_the_arrangement_and_loops() {
    // 120 BPM: a step is 6000 frames, a bar 96000. Clips on bars 1 and 3; nothing on bar 2.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetSong(song(vec![pattern_clip(0, 0, 16), pattern_clip(1, 32, 16)], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    let out = render(&mut engine, 4 * 96_000, 512);
    // The song is three bars long, so it loops back to the start at bar 4.
    assert_eq!(hits(&out), vec![0, 2 * 96_000, 3 * 96_000]);
}

#[test]
fn audio_clips_start_on_time_and_stop_at_their_end() {
    // A long steady sample on the playlist from step 4, cut to 2 steps (12000 frames).
    let (mut handle, mut engine) = setup(120.0);
    let tone = Arc::new(SampleData::from_channels("tone", vec![0.5; 96_000], vec![0.5; 96_000]));
    let clip = Clip { track: 0, start: 4 * TICKS_PER_STEP, length: 2 * TICKS_PER_STEP, offset: 0, source: ClipSource::Audio(tone) };
    handle.send(Command::SetSong(song(vec![clip], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    let out = render(&mut engine, 60_000, 512);
    let first = out.iter().position(|v| v.abs() > 1e-6).unwrap();
    assert_eq!(first, 24_000, "starts on step 4 exactly");
    assert!((out[30_000] - 0.5).abs() < 1e-6, "at its own level");
    assert!(out[36_000 + 400..].iter().all(|v| *v == 0.0), "silent after a short fade at the clip's end");
}

#[test]
fn playing_from_inside_an_audio_clip_starts_from_its_middle() {
    // A ramp sample (its value is its frame number / 1e6), clip at step 0; play from step 3.
    let (mut handle, mut engine) = setup(120.0);
    let ramp: Vec<f32> = (0..96_000).map(|i| i as f32 / 1e6).collect();
    let sample = Arc::new(SampleData::from_channels("ramp", ramp.clone(), ramp));
    let clip = Clip { track: 0, start: 0, length: 16 * TICKS_PER_STEP, offset: 0, source: ClipSource::Audio(sample) };
    handle.send(Command::SetSong(song(vec![clip], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::SetPosition(3));
    handle.send(Command::Play);
    let out = render(&mut engine, 1000, 256);
    assert!((out[0] - 18_000.0 / 1e6).abs() < 1e-6, "picks up 3 steps (18000 frames) in: {}", out[0] * 1e6);
    assert_eq!(handle.shared.step(), 3);
}

#[test]
fn muted_tracks_are_silent() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetSong(song(vec![pattern_clip(0, 0, 16), pattern_clip(1, 16, 16)], vec![false, true])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    assert_eq!(hits(&render(&mut engine, 2 * 96_000, 512)), vec![0]);
}

#[test]
fn pattern_clips_repeat_their_pattern() {
    // A two-bar clip of a one-bar pattern plays it twice.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetSong(song(vec![pattern_clip(0, 0, 32)], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    assert_eq!(hits(&render(&mut engine, 2 * 96_000, 512)), vec![0, 96_000]);
}

#[test]
fn editing_the_song_while_playing_allocates_nothing_on_the_audio_thread() {
    let (mut handle, mut engine) = setup(140.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(noise(4000)) });
    let tone = Arc::new(SampleData::from_channels("tone", vec![0.2; 48_000], vec![0.2; 48_000]));
    let make = |n: u64| {
        let mut clips: Vec<Clip> = (0..n).map(|k| pattern_clip(k as usize % 3, k * 4, 4)).collect();
        clips.push(Clip {
            track: 5,
            start: 2 * TICKS_PER_STEP,
            length: 30 * TICKS_PER_STEP,
            offset: 0,
            source: ClipSource::Audio(tone.clone()),
        });
        song(clips, vec![])
    };
    handle.send(Command::SetSong(make(8)));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    let mut buffer = vec![0.0f32; 2 * 512];
    let mut events = 0;

    for round in 0..60 {
        let next = make(8 + round % 5); // built here, on the "UI" side
        handle.send(Command::SetSong(next));
        events += allocations_during(|| {
            for _ in 0..4 {
                engine.process(&mut buffer, 2);
            }
        });
        handle.collect_garbage();
    }

    assert_eq!(events, 0, "the audio thread allocated or freed memory");
}

// ---------------------------------------------------------------------------------------------
// The mixer

/// A test effect: a fixed gain, and an echo of the input `delay` frames later (0: no echo).
struct TestEffect {
    gain: f32,
    delay: usize,
    line: Vec<[f32; 2]>,
    position: usize,
}

static TEST_PARAMS: [ParamInfo; 1] = [ParamInfo::new("gain", "Gain", 0.0, 4.0, 1.0, Unit::None)];

impl TestEffect {
    fn boxed(gain: f32, delay: usize) -> Option<EffectBox> {
        Some(EffectBox(Box::new(TestEffect { gain, delay, line: vec![[0.0; 2]; delay.max(1)], position: 0 })))
    }
}

impl Effect for TestEffect {
    fn params(&self) -> &'static [ParamInfo] {
        &TEST_PARAMS
    }

    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn reset(&mut self) {}

    fn set_param(&mut self, _index: usize, value: f32) {
        self.gain = value;
    }

    fn param(&self, _index: usize) -> f32 {
        self.gain
    }

    fn meter(&self, index: usize) -> f32 {
        if index == 0 { self.gain } else { 0.0 }
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (dry_l, dry_r) = (*l * self.gain, *r * self.gain);

            if self.delay > 0 {
                let [el, er] = self.line[self.position];
                self.line[self.position] = [*l, *r];
                self.position = (self.position + 1) % self.delay;
                *l = dry_l + el;
                *r = dry_r + er;
            } else {
                *l = dry_l;
                *r = dry_r;
            }
        }
    }
}

/// An impulse on channel 0 at step 0, routed to `track`.
fn one_hit(track: usize) -> (EngineHandle, Engine) {
    let (mut handle, engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetChannelGain { channel: 0, gain: 1.0 });
    handle.send(Command::SetChannelRoute { channel: 0, track });
    set_step(&mut handle, 0, 0, true);
    (handle, engine)
}

#[test]
fn channels_play_through_their_mixer_track() {
    let (mut handle, mut engine) = one_hit(3);
    handle.send(Command::SetTrackGain { track: 3, gain: 0.5 });
    handle.send(Command::SetTrackGain { track: MASTER, gain: 0.5 });
    handle.send(Command::Play);
    let out = render(&mut engine, 1000, 256);
    assert!((out[0] - 0.25).abs() < 1e-6, "insert and master gain both apply, got {}", out[0]);
    assert!(handle.shared.take_track_peak(3)[0] > 0.49, "the insert's meter saw the hit");
    assert!((handle.shared.take_master_peak()[0] - 0.25).abs() < 1e-6);
    assert_eq!(handle.shared.take_track_peak(4), [0.0, 0.0], "other inserts stay quiet");
}

#[test]
fn track_mute_and_solo() {
    // Channel 0 to insert 1, channel 1 to insert 2, both hitting on step 0.
    let (mut handle, mut engine) = one_hit(1);
    handle.send(Command::SetSample { channel: 1, sample: Some(impulse()) });
    handle.send(Command::SetChannelGain { channel: 1, gain: 0.5 });
    handle.send(Command::SetChannelRoute { channel: 1, track: 2 });
    set_step(&mut handle, 1, 0, true);

    let first_frame = |handle: &mut EngineHandle, engine: &mut Engine| {
        handle.send(Command::Stop);
        handle.send(Command::Play);
        render(engine, 1000, 256)[0]
    };

    assert!((first_frame(&mut handle, &mut engine) - 1.5).abs() < 1e-6);
    handle.send(Command::SetTrackMute { track: 1, muted: true });
    assert!((first_frame(&mut handle, &mut engine) - 0.5).abs() < 1e-6, "a muted insert is silent");
    handle.send(Command::SetTrackMute { track: 1, muted: false });
    handle.send(Command::SetTrackSolo { track: 1, solo: true });
    assert!((first_frame(&mut handle, &mut engine) - 1.0).abs() < 1e-6, "soloing silences the other inserts");
    handle.send(Command::SetTrackSolo { track: 1, solo: false });
    assert!((first_frame(&mut handle, &mut engine) - 1.5).abs() < 1e-6);
}

#[test]
fn effects_run_in_order_and_can_be_bypassed() {
    let (mut handle, mut engine) = one_hit(1);
    handle.send(Command::SetEffect { track: 1, slot: 0, effect: TestEffect::boxed(2.0, 0) });
    handle.send(Command::SetEffect { track: 1, slot: 5, effect: TestEffect::boxed(0.25, 0) });
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 0.5).abs() < 1e-6);
    assert!((handle.shared.effect_meter(1, 5, 0) - 0.25).abs() < 1e-6, "effects report their readouts");

    handle.send(Command::SetEffectBypass { track: 1, slot: 5, bypassed: true });
    handle.send(Command::SetEffectParam { track: 1, slot: 0, index: 0, value: 3.0 });
    handle.send(Command::Stop);
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 3.0).abs() < 1e-6, "bypassed, and the first one's setting changed");

    handle.send(Command::SetEffect { track: 1, slot: 0, effect: None });
    handle.send(Command::Stop);
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 1.0).abs() < 1e-6, "an emptied slot passes the sound through");
    handle.collect_garbage();
}

#[test]
fn effect_tails_ring_on_after_the_input_stops() {
    // An echo a second (48000 frames) after the hit: the track must keep running to play it, and its
    // repeats every second after that while they're loud enough.
    let (mut handle, mut engine) = one_hit(2);
    handle.send(Command::SetEffect { track: 2, slot: 0, effect: TestEffect::boxed(1.0, 48_000) });
    handle.send(Command::SetTempo(60.0)); // a bar lasts 4 s, so the pattern doesn't hit again soon
    handle.send(Command::Play);
    let out = render(&mut engine, 50_000, 512);
    assert_eq!(hits(&out), vec![0, 48_000]);
}

#[test]
fn playlist_tracks_route_their_audio_clips() {
    let (mut handle, mut engine) = setup(120.0);
    let clip = Clip { track: 4, start: 0, length: TICKS_PER_STEP, offset: 0, source: ClipSource::Audio(impulse()) };
    let mut track_routes = vec![MASTER; 5];
    track_routes[4] = 7;
    handle.send(Command::SetSong(Arc::new(Song { clips: vec![clip], track_routes, ..Song::default() })));
    handle.send(Command::SetTrackGain { track: 7, gain: 0.5 });
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    let out = render(&mut engine, 1000, 256);
    assert!((out[0] - 0.5).abs() < 1e-6, "the clip played through insert 7, got {}", out[0]);
}

#[test]
fn the_mixer_never_allocates_or_frees_on_the_audio_thread() {
    use gill_engine::engine::MAX_BLOCK;
    use gill_engine::gill_dsp::Kind;

    let (mut handle, mut engine) = one_hit(1);
    let make = |kind: Kind| {
        let mut effect = kind.create();
        effect.prepare(RATE as f64, MAX_BLOCK);
        Some(EffectBox(effect))
    };

    // A track has eight slots: the ninth effect goes on the master.
    for (slot, kind) in Kind::ALL.into_iter().take(gill_engine::EFFECT_SLOTS).enumerate() {
        handle.send(Command::SetEffect { track: 1, slot, effect: make(kind) });
    }

    handle.send(Command::SetEffect { track: MASTER, slot: 0, effect: make(Kind::Limiter) });

    for kind in Kind::ALL.into_iter().skip(gill_engine::EFFECT_SLOTS) {
        handle.send(Command::SetEffect { track: MASTER, slot: 1, effect: make(kind) });
    }
    handle.send(Command::SetMetronome(true));
    handle.send(Command::Play);
    let mut buffer = vec![0.0f32; 2 * 512];
    let mut events = allocations_during(|| {
        for _ in 0..100 {
            engine.process(&mut buffer, 2);
        }
    });

    // Replace and remove effects while they run: the old ones are freed on this side, later.
    handle.send(Command::SetEffect { track: 1, slot: 0, effect: make(Kind::Reverb) });
    handle.send(Command::SetEffect { track: 1, slot: 7, effect: None });
    handle.send(Command::SwapEffects { track: 1, a: 1, b: 2 });
    handle.send(Command::SetTempo(97.0));
    handle.send(Command::SetEffectParam { track: 1, slot: 4, index: 1, value: 300.0 });
    events += allocations_during(|| {
        for _ in 0..100 {
            engine.process(&mut buffer, 2);
        }
    });

    assert_eq!(events, 0, "the audio thread allocated or freed memory");
    assert!(buffer.iter().all(|v| v.is_finite()));
    handle.collect_garbage();
}

#[test]
fn inserts_play_into_other_inserts_with_or_without_the_master() {
    let (mut handle, mut engine) = one_hit(1);
    let first_frame = |handle: &mut EngineHandle, engine: &mut Engine| {
        handle.send(Command::Stop);
        handle.send(Command::Play);
        render(engine, 1000, 256)[0]
    };

    // Insert 1 only into insert 5 (a bus at half volume), which plays into the master.
    let bus_only = Routing::default().with_send(1, 5, true).unwrap().with_send(1, MASTER, false).unwrap();
    handle.send(Command::SetRouting(Arc::new(bus_only.clone())));
    handle.send(Command::SetTrackGain { track: 5, gain: 0.5 });
    assert!((first_frame(&mut handle, &mut engine) - 0.5).abs() < 1e-6, "through the bus alone");

    // And into the master as well.
    handle.send(Command::SetRouting(Arc::new(bus_only.with_send(1, MASTER, true).unwrap())));
    assert!((first_frame(&mut handle, &mut engine) - 1.5).abs() < 1e-6, "through the bus and straight to the master");

    // Soloing insert 1 keeps the bus it plays into.
    handle.send(Command::SetTrackSolo { track: 1, solo: true });
    assert!((first_frame(&mut handle, &mut engine) - 1.5).abs() < 1e-6, "the soloed insert's bus stays on");
    handle.send(Command::SetTrackSolo { track: 1, solo: false });

    // An insert playing nowhere is silent.
    let nowhere = Routing::default().with_send(1, MASTER, false).unwrap();
    handle.send(Command::SetRouting(Arc::new(nowhere)));
    assert_eq!(first_frame(&mut handle, &mut engine), 0.0);
    handle.collect_garbage();
}

#[test]
fn a_tracks_effects_switch_off_together() {
    let (mut handle, mut engine) = one_hit(1);
    handle.send(Command::SetEffect { track: 1, slot: 0, effect: TestEffect::boxed(2.0, 0) });
    handle.send(Command::SetEffect { track: 1, slot: 3, effect: TestEffect::boxed(2.0, 0) });
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 4.0).abs() < 1e-6);
    handle.send(Command::SetTrackEffectsOn { track: 1, on: false });
    handle.send(Command::Stop);
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 1.0).abs() < 1e-6, "all the track's effects are off");
    handle.collect_garbage();
}

#[test]
fn clips_placed_between_steps_start_on_their_exact_frame() {
    // 120 BPM: a step is 6000 frames, a tick 250.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    let t = TICKS_PER_STEP;
    // An audio clip 4 steps and 5 ticks in; a pattern clip (hitting on its first step) 9 ticks into bar 2.
    let audio = Clip { track: 1, start: 4 * t + 5, length: t, offset: 0, source: ClipSource::Audio(impulse()) };
    let mut pattern = pattern_clip(0, 16, 16);
    pattern.start += 9;
    handle.send(Command::SetSong(song(vec![audio, pattern], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);

    let reference = hits(&render(&mut engine, 120_000, 512));
    assert_eq!(reference, vec![24_000 + 5 * 250, 96_000 + 9 * 250]);

    // The same in other block sizes, and at an odd tempo where ticks aren't whole frames.
    for block in [1, 77, 4096] {
        let (mut handle, mut engine) = setup(120.0);
        handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
        let audio = Clip { track: 1, start: 4 * t + 5, length: t, offset: 0, source: ClipSource::Audio(impulse()) };
        let mut pattern = pattern_clip(0, 16, 16);
        pattern.start += 9;
        handle.send(Command::SetSong(song(vec![audio, pattern], vec![])));
        handle.send(Command::SetMode(PlayMode::Song));
        handle.send(Command::Play);
        assert_eq!(hits(&render(&mut engine, 120_000, block)), reference, "block size {block}");
    }

    let (mut handle, mut engine) = setup(137.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    let audio = Clip { track: 1, start: 4 * t + 5, length: t, offset: 0, source: ClipSource::Audio(impulse()) };
    handle.send(Command::SetSong(song(vec![audio], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
    let exact = (4.0 * 24.0 + 5.0) * (RATE as f64 * 60.0 / 137.0 / 96.0);
    assert_eq!(hits(&render(&mut engine, 30_000, 333)), vec![(exact - 1e-6).ceil() as usize]);
}

#[test]
fn previews_play_any_sample_and_replace_each_other() {
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::PreviewSample { sample: impulse(), looped: false, limit: None });
    let out = render(&mut engine, 100, 64);
    assert!((out[0] - 0.8).abs() < 1e-6, "played at once, through the master, got {}", out[0]);

    let long = Arc::new(SampleData::from_channels("long", vec![0.5; 48_000], vec![0.5; 48_000]));
    handle.send(Command::PreviewSample { sample: long.clone(), looped: false, limit: None });
    render(&mut engine, 1000, 256);
    handle.send(Command::PreviewSample { sample: impulse(), looped: false, limit: None });
    let out = render(&mut engine, 2000, 256);
    assert!(out[1500].abs() < 1e-6, "the long preview stopped when the next one began");
    handle.send(Command::PreviewSample { sample: long, looped: false, limit: None });
    render(&mut engine, 1000, 256);
    handle.send(Command::StopPreview);
    let out = render(&mut engine, 2000, 256);
    assert!(out[1500].abs() < 1e-6, "stopped");
    handle.collect_garbage();
}

#[test]
fn reset_clears_channels_and_mixer_without_allocating() {
    let (mut handle, mut engine) = one_hit(2);
    handle.send(Command::SetEffect { track: 2, slot: 0, effect: TestEffect::boxed(2.0, 0) });
    handle.send(Command::SetTrackGain { track: 2, gain: 0.25 });
    handle.send(Command::Play);
    render(&mut engine, 1000, 256);
    handle.send(Command::Reset);
    let mut buffer = vec![0.0f32; 512];
    let events = allocations_during(|| {
        for _ in 0..4 {
            engine.process(&mut buffer, 2);
        }
    });
    assert_eq!(events, 0);
    assert!(!handle.shared.is_playing());

    // A fresh start: the channel is empty until a sample comes again, and the track is plain.
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetChannelGain { channel: 0, gain: 1.0 });
    handle.send(Command::SetChannelRoute { channel: 0, track: 2 });
    handle.send(Command::Play);
    assert!((render(&mut engine, 100, 64)[0] - 1.0).abs() < 1e-6, "no effect, unity gain");
    handle.collect_garbage();
}

#[test]
fn without_looping_the_song_plays_once_and_rings_out() {
    // 120 BPM: a bar is 96000 frames. One pattern clip on bar 1; the sample is 2 bars long.
    let (mut handle, mut engine) = setup(120.0);
    let long = Arc::new(SampleData::from_channels("long", vec![0.25; 192_000], vec![0.25; 192_000]));
    handle.send(Command::SetSample { channel: 0, sample: Some(long) });
    handle.send(Command::SetSong(song(vec![pattern_clip(0, 0, 16)], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::SetLooping(false));
    handle.send(Command::Play);
    let out = render(&mut engine, 300_000, 512);
    assert!(!handle.shared.is_playing(), "stopped at the song's end");
    assert!(out[150_000].abs() > 0.1, "the sample rang on past the end");
    assert!(out[250_000].abs() < 1e-6, "and nothing played again");
}

#[test]
fn a_range_plays_and_loops_just_that_stretch() {
    // 120 BPM: a step is 6000 frames. Pattern clips (one hit each) on bars 1, 2 and 3; the range is bar 2.
    let (mut handle, mut engine) = setup(120.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(impulse()) });
    handle.send(Command::SetSong(song(vec![pattern_clip(0, 0, 16), pattern_clip(0, 16, 16), pattern_clip(0, 32, 16)], vec![])));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::SetRange(Some((16, 32))));
    handle.send(Command::Play);
    // Only bar 2's hit, every bar (96000 frames).
    assert_eq!(hits(&render(&mut engine, 250_000, 512)), vec![0, 96_000, 192_000]);
    assert!((16..32).contains(&(handle.shared.step() as u64)));

    // Without looping (exporting), it stops at the range's end.
    handle.send(Command::Stop);
    handle.send(Command::SetLooping(false));
    handle.send(Command::Play);
    assert_eq!(hits(&render(&mut engine, 250_000, 512)), vec![0]);
    assert!(!handle.shared.is_playing());
}

#[test]
fn previews_can_loop_and_stop_at_a_limit() {
    let (mut handle, mut engine) = setup(120.0);
    let short = Arc::new(SampleData::from_channels("short", vec![0.5; 1000], vec![0.5; 1000]));
    handle.send(Command::PreviewSample { sample: short.clone(), looped: true, limit: None });
    let out = render(&mut engine, 5000, 256);
    assert!(out[4500].abs() > 0.3, "still going round after its end");

    handle.send(Command::PreviewSample { sample: short, looped: true, limit: Some(3000) });
    let out = render(&mut engine, 5000, 256);
    assert!(out[2000].abs() > 0.3 && out[4000].abs() < 1e-6, "stopped at the limit");
    handle.collect_garbage();
}

#[test]
fn previews_pause_where_they_are_and_report_it() {
    let (mut handle, mut engine) = setup(120.0);
    let long = Arc::new(SampleData::from_channels("long", vec![0.5; 48_000], vec![0.5; 48_000]));
    assert_eq!(handle.shared.preview_position(), None);
    handle.send(Command::PreviewSample { sample: long, looped: false, limit: None });
    render(&mut engine, 1024, 256);
    let at = handle.shared.preview_position().unwrap();
    assert!((768..=1024).contains(&at), "{at}");
    handle.send(Command::PausePreview(true));
    let out = render(&mut engine, 1024, 256);
    assert!(out.iter().all(|v| v.abs() < 1e-6), "silent while paused");
    assert!(handle.shared.preview_position().unwrap() - at <= 256, "held its place");
    handle.send(Command::PausePreview(false));
    assert!(render(&mut engine, 256, 256)[100].abs() > 0.3, "goes on");
    handle.send(Command::StopPreview);
    render(&mut engine, 2048, 256);
    assert_eq!(handle.shared.preview_position(), None);
}

#[test]
fn the_master_output_can_be_read_for_drawing() {
    let (mut handle, mut engine) = one_hit(1);
    handle.send(Command::Play);
    let mut out = Vec::new();
    render(&mut engine, 1000, 256);
    let count = handle.shared.read_scope(0, &mut out);
    assert_eq!((count, out.len()), (1000, 1000));
    assert!((out[0] - 1.0).abs() < 1e-6, "the hit, both sides as mono");
    out.clear();
    render(&mut engine, 300, 256);
    assert_eq!(handle.shared.read_scope(count, &mut out), 1300);
    assert_eq!(out.len(), 300, "only what's new");
}

#[test]
fn compensation_keeps_tracks_with_lookahead_in_time() {
    use gill_engine::Compensation;

    // A hit on insert 2, while insert 1 holds a 3000-frame lookahead effect (Gill-Tune's at 48 kHz).
    let (mut handle, mut engine) = one_hit(2);
    let mut latency = [0usize; gill_engine::MIXER_TRACKS];
    latency[1] = 3000;
    let plan = Compensation::plan(&latency, &gill_engine::Routing::default());
    assert_eq!(plan.total, 3000);
    handle.send(Command::SetCompensation(Box::new(plan)));
    handle.send(Command::SetMetronome(true));
    handle.send(Command::Play);

    let mut out = vec![0.0f32; 2 * 6144];
    let events = allocations_during(|| {
        for block in out.chunks_mut(512) {
            engine.process(block, 2);
        }
    });
    let first = out.iter().step_by(2).position(|v| v.abs() > 0.1).expect("the hit is heard");
    assert_eq!(first, 3000, "the hit waits for the slow track, and so does the click");
    assert_eq!(handle.shared.compensation(), 3000, "the UI is told how late everything is heard");
    assert_eq!(events, 0, "applying the plan doesn't allocate on the audio thread");

    // Back to none: what comes next is heard at once again.
    handle.send(Command::SetCompensation(Box::default()));
    handle.send(Command::Stop);
    render(&mut engine, 48_000, 256);
    handle.collect_garbage();
    assert_eq!(handle.shared.compensation(), 0);
}

/// More voices than the engine plays at once: the oldest gives way by fading out quickly, not by
/// being cut off mid-wave (which clicks).
#[test]
fn a_stolen_voice_fades_instead_of_clicking() {
    let (mut handle, mut engine) = setup(120.0);
    // Silent for 500 frames, then a steady level: voices only sound once they're 500 frames in.
    let mut level = vec![0.0f32; 48_000];
    level[500..].fill(1.0);
    handle.send(Command::SetSample { channel: 0, sample: Some(Arc::new(SampleData::from_channels("step", level.clone(), level))) });
    handle.send(Command::Preview { channel: 0 });
    render(&mut engine, 1000, 256);

    // Every other voice, still in its silent start.
    for _ in 1..engine::MAX_VOICES {
        handle.send(Command::Preview { channel: 0 });
    }

    let before = render(&mut engine, 10, 10);
    assert!((before[9] - 0.8).abs() < 1e-4, "only the first voice sounds: {}", before[9]);

    // One more: the first gives way.
    handle.send(Command::Preview { channel: 0 });
    let after = render(&mut engine, 400, 400);
    assert!(after[0] > 0.7, "not cut at once: {}", after[0]);
    let steepest = after.windows(2).map(|w| w[0] - w[1]).fold(0.0f32, f32::max);
    assert!(steepest < 0.05, "it fades smoothly: a drop of {steepest} in one frame");
    assert!(after[399].abs() < 1e-6, "and is gone after the fade");
}

// ---------------------------------------------------------------------------------------------
// Stems: a Wet and a Dry version per track, one heard at a time.

/// A stem pair that tells its versions apart: Wet is +0.5 everywhere, Dry -0.25. Wet rings on
/// longer than Dry (as reverb tails make it).
fn stem_pair() -> (Arc<SampleData>, Arc<SampleData>) {
    (
        Arc::new(SampleData::from_channels("Track 01", vec![0.5; 120_000], vec![0.5; 120_000])),
        Arc::new(SampleData::from_channels("Track 01", vec![-0.25; 90_000], vec![-0.25; 90_000])),
    )
}

fn stem_song(wet: Option<Arc<SampleData>>, dry: Option<Arc<SampleData>>, dry_track: bool, muted: bool) -> Arc<Song> {
    let clip = Clip { track: 0, start: 0, length: 40 * TICKS_PER_STEP, offset: 0, source: ClipSource::Stem { wet, dry } };
    Arc::new(Song { clips: vec![clip], muted_tracks: vec![muted], dry_tracks: vec![dry_track], ..Song::default() })
}

fn play_song(handle: &mut EngineHandle, song: Arc<Song>) {
    handle.send(Command::SetSong(song));
    handle.send(Command::SetMode(PlayMode::Song));
    handle.send(Command::Play);
}

#[test]
fn a_stem_switches_between_wet_and_dry_in_place_with_a_short_crossfade() {
    let (mut handle, mut engine) = setup(120.0);
    let (wet, dry) = stem_pair();
    play_song(&mut handle, stem_song(Some(wet.clone()), Some(dry.clone()), false, false));
    let before = render(&mut engine, 30_000, 512);
    assert!(before.iter().all(|v| (v - 0.5).abs() < 1e-6), "Wet from the first frame");
    let step = handle.shared.step();

    handle.send(Command::SetSong(stem_song(Some(wet), Some(dry), true, false)));
    let after = render(&mut engine, 30_000, 512);
    assert_eq!(handle.shared.step(), step + 5, "the playhead goes on as before");
    let crossfade = (0.010 * RATE as f64) as usize;
    // Only the two versions' blend: never both at full level (that would be 0.25).
    assert!(after[..crossfade].iter().all(|v| *v <= 0.5 + 1e-6 && *v >= -0.25 - 1e-6));
    assert!(after[..crossfade].windows(2).all(|w| w[1] <= w[0] + 1e-6), "glides from Wet to Dry without a jump");
    assert!((after[crossfade / 2] - 0.125).abs() < 0.01, "halfway through the crossfade: {}", after[crossfade / 2]);
    assert!(after[crossfade + 1..].iter().all(|v| (v + 0.25).abs() < 1e-6), "then Dry only");
}

#[test]
fn a_stem_plays_each_version_for_its_own_length() {
    // Dry ends at 90000 frames, Wet at 120000: switched to Dry, it's silent after Dry's end.
    let (mut handle, mut engine) = setup(120.0);
    let (wet, dry) = stem_pair();
    play_song(&mut handle, stem_song(Some(wet), Some(dry), true, false));
    let out = render(&mut engine, 130_000, 777);
    assert!((out[89_999] + 0.25).abs() < 1e-6);
    assert!(out[90_000..].iter().all(|v| *v == 0.0));
}

#[test]
fn a_muted_stem_runs_silently_and_comes_back_in_time() {
    // A ramp, to check that it comes back at the right place after being unmuted mid-way.
    let (mut handle, mut engine) = setup(120.0);
    let ramp: Vec<f32> = (0..200_000).map(|i| i as f32 / 1e6).collect();
    let wet = Arc::new(SampleData::from_channels("ramp", ramp.clone(), ramp));
    play_song(&mut handle, stem_song(Some(wet.clone()), None, false, true));
    assert!(render(&mut engine, 50_000, 512).iter().all(|v| *v == 0.0), "muted: silent");

    handle.send(Command::SetSong(stem_song(Some(wet), None, false, false)));
    let out = render(&mut engine, 2000, 512);
    assert!((out[1000] - 51_000.0 / 1e6).abs() < 1e-6, "unmuted, it's where it would have been: {}", out[1000] * 1e6);
}

#[test]
fn a_dry_version_loaded_while_playing_is_picked_up() {
    // Dry wasn't loaded when playback began (it's loaded when first asked for).
    let (mut handle, mut engine) = setup(120.0);
    let (wet, dry) = stem_pair();
    play_song(&mut handle, stem_song(Some(wet.clone()), None, true, false));
    assert!(render(&mut engine, 10_000, 512).iter().all(|v| *v == 0.0), "Dry asked for, not loaded: silence");

    handle.send(Command::SetSong(stem_song(Some(wet), Some(dry), true, false)));
    let out = render(&mut engine, 10_000, 512);
    assert!(out[1000..].iter().all(|v| (v + 0.25).abs() < 1e-6));
}

#[test]
fn stems_of_different_lengths_start_together_and_stay_aligned() {
    let (mut handle, mut engine) = setup(97.0);
    let a = Arc::new(SampleData::from_channels("a", vec![0.1; 100_000], vec![0.1; 100_000]));
    let b = Arc::new(SampleData::from_channels("b", vec![0.2; 60_000], vec![0.2; 60_000]));
    let clip = |track, s: &Arc<SampleData>| Clip {
        track,
        start: 0,
        length: 60 * TICKS_PER_STEP,
        offset: 0,
        source: ClipSource::Stem { wet: Some(s.clone()), dry: None },
    };
    play_song(&mut handle, Arc::new(Song { clips: vec![clip(0, &a), clip(1, &b)], ..Song::default() }));
    let out = render(&mut engine, 110_000, 333);
    assert!((out[0] - 0.3).abs() < 1e-6, "both from frame 0");
    assert!((out[59_999] - 0.3).abs() < 1e-6 && (out[60_000] - 0.1).abs() < 1e-6, "the shorter one ends on its own last frame");
    assert!(out[100_000..].iter().all(|v| *v == 0.0));
}

#[test]
fn stem_output_does_not_depend_on_block_size() {
    let run = |block: usize| {
        let (mut handle, mut engine) = setup(133.0);
        let (wet, dry) = stem_pair();
        play_song(&mut handle, stem_song(Some(wet.clone()), Some(dry.clone()), false, false));
        let mut out = render(&mut engine, 20_000, block);
        handle.send(Command::SetSong(stem_song(Some(wet.clone()), Some(dry.clone()), true, true)));
        out.extend(render(&mut engine, 20_000, block));
        out
    };
    // The switch arrives at a block's edge, so compare blocks that share the edge at 20000.
    assert_eq!(run(64), run(500));
}

#[test]
fn switching_stems_allocates_nothing_on_the_audio_thread() {
    let (mut handle, mut engine) = setup(120.0);
    let (wet, dry) = stem_pair();
    play_song(&mut handle, stem_song(Some(wet.clone()), None, false, false));
    render(&mut engine, 4096, 256);
    let mut buffer = vec![0.0; 512];
    let mut events = 0;

    for k in 0..8 {
        handle.send(Command::SetSong(stem_song(Some(wet.clone()), Some(dry.clone()), k % 2 == 0, k % 3 == 0)));
        events += allocations_during(|| engine.process(&mut buffer, 2));
        handle.collect_garbage();
    }

    assert_eq!(events, 0);
}
