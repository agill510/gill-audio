//! A C interface to Gill's effects, for the Gill plugins (C++/JUCE). See `include/gill_dsp.h`.
//!
//! Threads: the description functions (`gill_kind_*`, `gill_param_*`, the curves) are pure and safe
//! from any thread. A `GillFx` must only be used by one thread at a time: the plugin's audio thread
//! for the instance that makes sound, and the UI thread for a second, silent instance it keeps for
//! drawing (the EQ's curve, the delay's time). A `GillIrSender` belongs to the UI thread.

#![allow(clippy::missing_safety_doc)] // the safety rules are in the header

use std::ffi::{CStr, c_char, c_double, c_float, c_int};
use std::sync::Arc;

use gill_dsp::convolver::{self, Convolver, IrSender, PreparedIr};
use gill_dsp::{Effect, Kind, ParamInfo, Scale, Unit};

pub struct GillFx {
    effect: Box<dyn Effect>,
    sender: Option<IrSender>,
}

pub struct GillIrSender {
    sender: IrSender,
}

#[repr(C)]
pub struct GillParamInfo {
    pub min: c_float,
    pub max: c_float,
    pub default_value: c_float,
    /// GILL_UNIT_* in the header.
    pub unit: c_int,
    pub log_scale: c_int,
    pub choice_count: c_int,
}

fn kind(kind: c_int) -> Option<Kind> {
    Kind::ALL.get(usize::try_from(kind).ok()?).copied()
}

fn param(kind_index: c_int, index: c_int) -> Option<&'static ParamInfo> {
    // A throwaway instance would allocate; the tables are static, reached through the effect modules.
    let params: &'static [ParamInfo] = match kind(kind_index)? {
        Kind::Eq => &gill_dsp::eq::PARAMS,
        Kind::Compressor => &gill_dsp::compressor::PARAMS,
        Kind::Limiter => &gill_dsp::limiter::PARAMS,
        Kind::Saturator => &gill_dsp::saturator::PARAMS,
        Kind::Delay => &gill_dsp::delay::PARAMS,
        Kind::Chorus => &gill_dsp::chorus::PARAMS,
        Kind::Reverb => &gill_dsp::reverb::PARAMS,
        Kind::Convolver => &gill_dsp::convolver::PARAMS,
        Kind::Tune => &gill_dsp::tune::PARAMS,
    };
    params.get(usize::try_from(index).ok()?)
}

/// Copies `text` into a C buffer, cut to fit and always terminated. Returns the full length.
unsafe fn write_text(text: &str, buffer: *mut c_char, size: usize) -> usize {
    if !buffer.is_null() && size > 0 {
        let mut length = text.len().min(size - 1);

        while !text.is_char_boundary(length) {
            length -= 1;
        }

        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr().cast::<c_char>(), buffer, length);
            *buffer.add(length) = 0;
        }
    }

    text.len()
}

/// Runs `f`, giving `fallback` if it panics: a panic must never reach the host, where it would
/// abort the whole DAW. (Costs nothing unless something panics.)
fn guard<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

fn unit_code(unit: Unit) -> c_int {
    match unit {
        Unit::None => 0,
        Unit::Hz => 1,
        Unit::Db => 2,
        Unit::Ms => 3,
        Unit::Percent => 4,
        Unit::Ratio => 5,
        Unit::Semitones => 6,
        Unit::Seconds => 7,
        Unit::Toggle => 8,
        Unit::Choice => 9,
    }
}

// --- What there is -------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn gill_kind_count() -> c_int {
    Kind::ALL.len() as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_kind_name(kind_index: c_int, buffer: *mut c_char, size: usize) -> usize {
    kind(kind_index).map_or(0, |k| unsafe { write_text(k.name(), buffer, size) })
}

#[unsafe(no_mangle)]
pub extern "C" fn gill_param_count(kind_index: c_int) -> c_int {
    (0..).take_while(|&i| param(kind_index, i).is_some()).count() as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_param_info(kind_index: c_int, index: c_int, out: *mut GillParamInfo) -> bool {
    let (Some(p), false) = (param(kind_index, index), out.is_null()) else {
        return false;
    };

    unsafe {
        *out = GillParamInfo {
            min: p.min,
            max: p.max,
            default_value: p.default,
            unit: unit_code(p.unit),
            log_scale: (p.scale == Scale::Log) as c_int,
            choice_count: p.choices.len() as c_int,
        };
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_param_id(kind_index: c_int, index: c_int, buffer: *mut c_char, size: usize) -> usize {
    param(kind_index, index).map_or(0, |p| unsafe { write_text(p.id, buffer, size) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_param_name(kind_index: c_int, index: c_int, buffer: *mut c_char, size: usize) -> usize {
    param(kind_index, index).map_or(0, |p| unsafe { write_text(p.name, buffer, size) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_param_choice(kind_index: c_int, index: c_int, choice: c_int, buffer: *mut c_char, size: usize) -> usize {
    let text = param(kind_index, index).and_then(|p| p.choices.get(usize::try_from(choice).ok()?));
    text.map_or(0, |t| unsafe { write_text(t, buffer, size) })
}

/// The value as text ("1.2 kHz", "−6.0 dB", "4:1"), UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_param_format(kind_index: c_int, index: c_int, value: c_float, buffer: *mut c_char, size: usize) -> usize {
    param(kind_index, index).map_or(0, |p| unsafe { write_text(&p.format(value), buffer, size) })
}

#[unsafe(no_mangle)]
pub extern "C" fn gill_param_to_normalized(kind_index: c_int, index: c_int, value: c_float) -> c_float {
    param(kind_index, index).map_or(0.0, |p| p.to_normalized(value))
}

#[unsafe(no_mangle)]
pub extern "C" fn gill_param_from_normalized(kind_index: c_int, index: c_int, position: c_float) -> c_float {
    param(kind_index, index).map_or(0.0, |p| p.from_normalized(position))
}

// --- An instance ---------------------------------------------------------------------------

/// Makes an effect at its defaults, prepared for 48 kHz. Null for an unknown kind. Allocates.
#[unsafe(no_mangle)]
pub extern "C" fn gill_fx_create(kind_index: c_int) -> *mut GillFx {
    guard(std::ptr::null_mut(), || {
        let Some(kind) = kind(kind_index) else {
            return std::ptr::null_mut();
        };

        let fx = if kind == Kind::Convolver {
            let mut c = Convolver::new();
            let sender = c.sender();
            GillFx { effect: Box::new(c), sender }
        } else {
            GillFx { effect: kind.create(), sender: None }
        };

        Box::into_raw(Box::new(fx))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_destroy(fx: *mut GillFx) {
    if !fx.is_null() {
        drop(unsafe { Box::from_raw(fx) });
    }
}

/// Allocates: call before processing starts (JUCE's prepareToPlay).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_prepare(fx: *mut GillFx, sample_rate: c_double, max_block: c_int) {
    guard((), || {
        if let Some(fx) = unsafe { fx.as_mut() } {
            fx.effect.prepare(sample_rate, max_block.max(1) as usize);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_reset(fx: *mut GillFx) {
    guard((), || {
        if let Some(fx) = unsafe { fx.as_mut() } {
            fx.effect.reset();
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_set_param(fx: *mut GillFx, index: c_int, value: c_float) {
    guard((), || {
        if let (Some(fx), Ok(index)) = (unsafe { fx.as_mut() }, usize::try_from(index)) {
            fx.effect.set_param(index, value);
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_param(fx: *const GillFx, index: c_int) -> c_float {
    match (unsafe { fx.as_ref() }, usize::try_from(index)) {
        (Some(fx), Ok(index)) => fx.effect.param(index),
        _ => 0.0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_set_tempo(fx: *mut GillFx, bpm: c_double) {
    guard((), || {
        if let Some(fx) = unsafe { fx.as_mut() } {
            fx.effect.set_tempo(bpm);
        }
    })
}

/// Processes `frames` frames in place. Never allocates, locks or waits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_process(fx: *mut GillFx, left: *mut c_float, right: *mut c_float, frames: c_int) {
    guard((), || {
        let (Some(fx), false, false) = (unsafe { fx.as_mut() }, left.is_null(), right.is_null()) else {
            return;
        };

        let frames = frames.max(0) as usize;
        let (l, r) = unsafe { (std::slice::from_raw_parts_mut(left, frames), std::slice::from_raw_parts_mut(right, frames)) };
        fx.effect.process(l, r);
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_latency(fx: *const GillFx) -> c_int {
    unsafe { fx.as_ref() }.map_or(0, |fx| fx.effect.latency() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_meter(fx: *const GillFx, index: c_int) -> c_float {
    match (unsafe { fx.as_ref() }, usize::try_from(index)) {
        (Some(fx), Ok(index)) => fx.effect.meter(index),
        _ => 0.0,
    }
}

/// The response in dB at `freq` (the EQ's curve); 0 for effects without one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_fx_response_db(fx: *const GillFx, freq: c_double) -> c_double {
    unsafe { fx.as_ref() }.and_then(|fx| fx.effect.response_db(freq)).unwrap_or(0.0)
}

// --- Curves for drawing --------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn gill_compressor_curve(input_db: c_float, threshold: c_float, ratio: c_float, knee: c_float) -> c_float {
    gill_dsp::compressor::static_curve(input_db, threshold, ratio, knee)
}

#[unsafe(no_mangle)]
pub extern "C" fn gill_saturator_curve(kind_index: c_int, x: c_float) -> c_float {
    gill_dsp::saturator::Saturator::shape(kind_index.max(0) as usize, x)
}

/// Fills `out` with `points` peak values (0..1) across the built-in space's length; returns its
/// length in seconds. Allocates and takes a moment: call it once, off the audio thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_convolver_builtin_envelope(
    index: c_int,
    sample_rate: c_double,
    out: *mut c_float,
    points: c_int,
) -> c_double {
    guard(0.0, || {
        let (_, left, right) = convolver::builtin_ir_samples(index.max(0) as usize, sample_rate);

        if !out.is_null() && points > 0 {
            let out = unsafe { std::slice::from_raw_parts_mut(out, points as usize) };
            envelope(&left, &right, out);
        }

        left.len() as f64 / sample_rate
    })
}

/// Peak per bucket, normalised so the loudest is 1.
fn envelope(left: &[f32], right: &[f32], out: &mut [f32]) {
    let frames = left.len().min(right.len());
    let points = out.len();

    for (k, slot) in out.iter_mut().enumerate() {
        let (start, end) = (k * frames / points, ((k + 1) * frames / points).max(k * frames / points + 1).min(frames));
        *slot = (start..end).map(|i| left[i].abs().max(right[i].abs())).fold(0.0, f32::max);
    }

    let loudest = out.iter().copied().fold(0.0, f32::max);

    if loudest > 0.0 {
        for v in out.iter_mut() {
            *v /= loudest;
        }
    }
}

// --- Loading your own impulse responses ----------------------------------------------------

/// Takes the convolver's sender (once). Null for other effects or a second call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_convolver_take_sender(fx: *mut GillFx) -> *mut GillIrSender {
    match unsafe { fx.as_mut() }.and_then(|fx| fx.sender.take()) {
        Some(sender) => Box::into_raw(Box::new(GillIrSender { sender })),
        None => std::ptr::null_mut(),
    }
}

/// Prepares an impulse response (mono: the same pointer twice) at the convolver's sample rate and
/// sends it; it plays when Impulse is set to Custom. Allocates: UI thread only.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_ir_sender_send(
    sender: *mut GillIrSender,
    left: *const c_float,
    right: *const c_float,
    frames: c_int,
    sample_rate: c_double,
    name: *const c_char,
) -> bool {
    guard(false, || {
        let (Some(sender), false, false) = (unsafe { sender.as_mut() }, left.is_null(), right.is_null()) else {
            return false;
        };

        let frames = frames.max(0) as usize;
        let (l, r) = unsafe { (std::slice::from_raw_parts(left, frames), std::slice::from_raw_parts(right, frames)) };
        let name = if name.is_null() { "Custom".into() } else { unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned() };
        sender.sender.send(Arc::new(PreparedIr::new(name, l, r, sample_rate)))
    })
}

/// Frees impulse responses the convolver has finished with. Call it now and then (a UI timer).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_ir_sender_collect(sender: *mut GillIrSender) {
    if let Some(sender) = unsafe { sender.as_mut() } {
        sender.sender.collect_garbage();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gill_ir_sender_destroy(sender: *mut GillIrSender) {
    if !sender.is_null() {
        drop(unsafe { Box::from_raw(sender) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(f: impl Fn(*mut c_char, usize) -> usize) -> String {
        let mut buffer = [0 as c_char; 64];
        f(buffer.as_mut_ptr(), buffer.len());
        unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned()
    }

    #[test]
    fn describes_every_effect() {
        assert_eq!(gill_kind_count(), 9);

        for k in 0..gill_kind_count() {
            let count = gill_param_count(k);
            assert!(count > 0);
            assert_eq!(count as usize, Kind::ALL[k as usize].create().params().len(), "the static tables match the effects");

            for i in 0..count {
                let mut info = GillParamInfo { min: 0.0, max: 0.0, default_value: 0.0, unit: 0, log_scale: 0, choice_count: 0 };
                assert!(unsafe { gill_param_info(k, i, &mut info) });
                assert!(info.min <= info.default_value && info.default_value <= info.max);
                assert!(!text(|b, s| unsafe { gill_param_id(k, i, b, s) }).is_empty());
            }
        }

        assert_eq!(text(|b, s| unsafe { gill_kind_name(0, b, s) }), "Gill-EQ");
        assert_eq!(text(|b, s| unsafe { gill_param_format(1, 1, 20.0, b, s) }), "\u{221e}:1");
        assert_eq!(gill_param_count(99), 0);
    }

    #[test]
    fn text_is_cut_on_a_character_boundary() {
        let mut buffer = [1 as c_char; 4];
        let full = unsafe { write_text("−6 dB", buffer.as_mut_ptr(), buffer.len()) };
        assert_eq!(full, "−6 dB".len());
        // "−" is three bytes: it fits, the rest doesn't.
        assert_eq!(unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_str().unwrap(), "−");
    }

    #[test]
    fn runs_an_effect_through_the_interface() {
        let fx = gill_fx_create(Kind::Limiter as c_int);

        unsafe {
            gill_fx_set_param(fx, 1, -6.0); // ceiling; set before prepare, so it doesn't glide there
            gill_fx_prepare(fx, 48_000.0, 256);
            let mut l = vec![1.0f32; 1000];
            let mut r = vec![-1.0f32; 1000];
            gill_fx_process(fx, l.as_mut_ptr(), r.as_mut_ptr(), 1000);
            assert_eq!(gill_fx_latency(fx), 72);
            assert!(l.iter().chain(&r).all(|v| v.abs() <= 0.5012));
            assert!(gill_fx_meter(fx, 0) > 5.9);
            gill_fx_destroy(fx);
        }
    }

    #[test]
    fn convolver_sender_and_envelope() {
        let fx = gill_fx_create(Kind::Convolver as c_int);

        unsafe {
            let sender = gill_convolver_take_sender(fx);
            assert!(!sender.is_null());
            assert!(gill_convolver_take_sender(fx).is_null(), "only once");
            let ir = vec![0.5f32; 300];
            assert!(gill_ir_sender_send(sender, ir.as_ptr(), ir.as_ptr(), 300, 48_000.0, c"test".as_ptr()));
            gill_ir_sender_destroy(sender);
            gill_fx_destroy(fx);

            let mut envelope = [0.0f32; 64];
            let seconds = gill_convolver_builtin_envelope(1, 48_000.0, envelope.as_mut_ptr(), 64);
            assert!((seconds - 3.5).abs() < 1e-3);
            assert!(envelope.contains(&1.0) && envelope[63] < 0.1);
        }
    }

    #[test]
    fn eq_curve_through_the_interface() {
        let fx = gill_fx_create(Kind::Eq as c_int);

        unsafe {
            gill_fx_set_param(fx, (gill_dsp::eq::p::BELL2 + 2) as c_int, 6.0);
            gill_fx_set_param(fx, (gill_dsp::eq::p::BELL2 + 1) as c_int, 1000.0);
            assert!((gill_fx_response_db(fx, 1000.0) - 6.0).abs() < 0.3);
            gill_fx_destroy(fx);
        }
    }

    /// A plugin handing over an empty impulse response (an empty or unreadable file) gets silence,
    /// not a crash that takes the host down.
    #[test]
    fn an_empty_impulse_response_doesnt_crash_the_host() {
        let fx = gill_fx_create(Kind::Convolver as c_int);
        let sender = unsafe { gill_convolver_take_sender(fx) };
        let nothing: [f32; 0] = [];
        assert!(unsafe { gill_ir_sender_send(sender, nothing.as_ptr(), nothing.as_ptr(), 0, 48_000.0, std::ptr::null()) });
        let (mut l, mut r) = ([0.5f32; 300], [0.5f32; 300]);
        unsafe { gill_fx_process(fx, l.as_mut_ptr(), r.as_mut_ptr(), 300) };
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        unsafe {
            gill_ir_sender_destroy(sender);
            gill_fx_destroy(fx);
        }
    }
}
