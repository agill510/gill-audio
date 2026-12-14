//! Every effect, under wild automation: never allocates or frees while processing, and never
//! produces NaN, infinity or runaway output.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use gill_dsp::convolver::{self, Convolver, PreparedIr};
use gill_dsp::{Effect, Kind};

struct CountingAllocator;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static EVENTS: Cell<usize> = const { Cell::new(0) };
}

fn note_event() {
    let _ = WATCHING.try_with(|w| {
        if w.get() {
            EVENTS.with(|e| e.set(e.get() + 1));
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

fn watched<R>(f: impl FnOnce() -> R) -> (R, usize) {
    EVENTS.with(|e| e.set(0));
    WATCHING.with(|w| w.set(true));
    let result = f();
    WATCHING.with(|w| w.set(false));
    (result, EVENTS.with(|e| e.get()))
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
}

/// Runs `effect` for about `seconds` with random audio and every parameter jumping to a random
/// value every few blocks. Returns allocations made while processing and the loudest output.
fn torture(effect: &mut dyn Effect, seconds: f64, seed: u32, between_blocks: &mut dyn FnMut(usize)) -> (usize, f32) {
    const SR: f64 = 48_000.0;
    let mut random = Random(seed);
    effect.prepare(SR, 1024);
    let mut left = vec![0.0f32; 1024];
    let mut right = vec![0.0f32; 1024];
    let (mut events, mut loudest) = (0, 0.0f32);
    let mut done = 0usize;
    let mut block_index = 0;

    while (done as f64) < seconds * SR {
        let block = 1 + (random.next() * 1023.0) as usize;

        if block_index % 3 == 0 {
            for (i, info) in effect.params().iter().enumerate() {
                let value = info.from_normalized(random.next());
                effect.set_param(i, value);
            }

            effect.set_tempo(60.0 + random.next() as f64 * 140.0);
        }

        for (l, r) in left[..block].iter_mut().zip(right[..block].iter_mut()) {
            *l = (random.next() - 0.5) * 1.6;
            *r = (random.next() - 0.5) * 1.6;
        }

        between_blocks(block_index);
        let (_, n) = watched(|| effect.process(&mut left[..block], &mut right[..block]));
        events += n;

        for v in left[..block].iter().chain(&right[..block]) {
            assert!(v.is_finite(), "{} produced {v}", effect.params()[0].id);
            loudest = loudest.max(v.abs());
        }

        done += block;
        block_index += 1;
    }

    (events, loudest)
}

#[test]
fn every_effect_is_realtime_safe_under_automation() {
    for kind in Kind::ALL {
        let mut effect = kind.create();
        let (events, loudest) = torture(effect.as_mut(), 6.0, 0x1234_5678 ^ kind as u32, &mut |_| {});
        assert_eq!(events, 0, "{} allocated or freed while processing", kind.name());
        // Random settings include +36 dB of drive and long feedback; anything past this is a runaway.
        assert!(loudest < 1000.0, "{} ran away: {loudest}", kind.name());
    }
}

#[test]
fn convolver_takes_new_impulse_responses_while_running() {
    let mut convolver = Convolver::new();
    let mut sender = convolver.sender().unwrap();
    assert!(convolver.sender().is_none(), "only one sender");
    convolver.set_param(convolver::p::IMPULSE, convolver::CUSTOM as f32);

    // Prepared off the audio thread, sent every few blocks; the old ones come back to be freed here.
    let responses: Vec<Arc<PreparedIr>> = (0..4)
        .map(|k| {
            let ir: Vec<f32> = (0..4000 + 3000 * k).map(|i| (-(i as f32) / 900.0).exp() * if i % 7 == 0 { 1.0 } else { -0.3 }).collect();
            Arc::new(PreparedIr::new(format!("ir {k}"), &ir, &ir, 48_000.0))
        })
        .collect();
    let mut next = 0;

    let (events, _) = torture(&mut convolver, 4.0, 42, &mut |block| {
        if block % 25 == 0 {
            sender.send(responses[next % responses.len()].clone());
            next += 1;
        }
    });

    assert_eq!(events, 0, "the convolver allocated or freed while swapping responses");
    sender.collect_garbage();
}
