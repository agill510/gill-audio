//! Engine tests: render to memory and check every hit lands on its exact frame, and that the audio
//! thread never allocates or frees memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use gill_engine::engine::{self, Command, STEPS_PER_BAR};
use gill_engine::{Engine, EngineHandle, SampleData};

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
    (handle, engine)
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
        handle.send(Command::SetStep { channel: 0, step, on: true });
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
        handle.send(Command::SetStep { channel: 0, step, on: true });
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
            handle.send(Command::SetStep { channel: 0, step, on: true });
        }

        for step in [2, 7, 11] {
            handle.send(Command::SetStep { channel: 1, step, on: true });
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
        handle.send(Command::SetStep { channel: 0, step, on: true });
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
    handle.send(Command::SetStep { channel: 0, step: 0, on: true });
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
    handle.send(Command::SetStep { channel: 0, step: 0, on: true });
    handle.send(Command::SetStep { channel: 1, step: 4, on: true });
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
        handle.send(Command::SetStep { channel: 0, step, on: true });
        handle.send(Command::SetStep { channel: 1, step, on: step % 2 == 0 });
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
        handle.send(Command::SetStep { channel, step: channel, on: true });
    }

    handle.send(Command::RemoveChannel { channel: 1 });
    handle.send(Command::Play);
    let out = render(&mut engine, 16_000, 512);

    // Channel 1 (step 1) is gone; channel 2 is now channel 1 and still plays on step 2.
    assert_eq!(hits(&out), vec![0, 12_000]);
    assert!((out[12_000] - 0.75 * 0.8).abs() < 1e-6);
    handle.collect_garbage();
}
