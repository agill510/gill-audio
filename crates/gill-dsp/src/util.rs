//! Small building blocks shared by the effects.

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-12).log10()
}

/// Rounds tiny values to zero, so feedback paths never fall into slow denormal arithmetic.
#[inline]
pub fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 { 0.0 } else { x }
}

#[inline]
pub fn flush64(x: f64) -> f64 {
    if x.abs() < 1e-30 { 0.0 } else { x }
}

/// Coefficient of a one-pole smoother that covers 63 % of a step in `ms` milliseconds.
pub fn one_pole_coefficient(ms: f64, sample_rate: f64) -> f32 {
    if ms <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * sample_rate)).exp() as f32 }
}

/// A value that glides to a new setting in a straight line over a fixed time, so moving a knob
/// never clicks or zips. The glide doesn't depend on the host's block size.
#[derive(Clone, Debug)]
pub struct Smoothed {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    length: u32,
}

impl Smoothed {
    pub fn new(value: f32) -> Self {
        Self { current: value, target: value, step: 0.0, remaining: 0, length: 1 }
    }

    /// Sets how long glides take.
    pub fn prepare(&mut self, sample_rate: f64, ms: f64) {
        self.length = ((ms * 0.001 * sample_rate) as u32).max(1);
        self.snap();
    }

    pub fn set(&mut self, target: f32) {
        if target == self.target {
            return;
        }

        self.target = target;
        self.remaining = self.length;
        self.step = (target - self.current) / self.length as f32;
    }

    /// Jumps straight to the target.
    pub fn snap(&mut self) {
        self.current = self.target;
        self.remaining = 0;
    }

    pub fn set_now(&mut self, value: f32) {
        self.target = value;
        self.snap();
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            self.current = if self.remaining == 0 { self.target } else { self.current + self.step };
        }

        self.current
    }

    /// Moves the glide on by `frames` at once and returns the value reached.
    pub fn advance(&mut self, frames: u32) -> f32 {
        if self.remaining > 0 {
            let n = frames.min(self.remaining);
            self.remaining -= n;
            self.current = if self.remaining == 0 { self.target } else { self.current + self.step * n as f32 };
        }

        self.current
    }

    pub fn is_gliding(&self) -> bool {
        self.remaining > 0
    }

    pub fn value(&self) -> f32 {
        self.current
    }

    pub fn target(&self) -> f32 {
        self.target
    }
}

/// A delay line holding at least `capacity` samples, read at whole or fractional delays.
#[derive(Clone, Debug, Default)]
pub struct DelayLine {
    buffer: Vec<f32>,
    mask: usize,
    write: usize,
}

impl DelayLine {
    pub fn new(capacity: usize) -> Self {
        let size = (capacity + 4).next_power_of_two();
        Self { buffer: vec![0.0; size], mask: size - 1, write: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.buffer.len().saturating_sub(4)
    }

    pub fn clear(&mut self) {
        self.buffer.fill(0.0);
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        self.write = (self.write + 1) & self.mask;
        self.buffer[self.write] = x;
    }

    /// The sample pushed `delay` pushes ago (0 = the latest).
    #[inline]
    pub fn read(&self, delay: usize) -> f32 {
        self.buffer[(self.write.wrapping_sub(delay)) & self.mask]
    }

    /// Reads between samples with cubic (Hermite) interpolation: smooth for modulated delays.
    #[inline]
    pub fn read_cubic(&self, delay: f32) -> f32 {
        let delay = delay.max(1.0);
        let whole = delay as usize;
        let t = delay - whole as f32;
        let y0 = self.read(whole.saturating_sub(1));
        let y1 = self.read(whole);
        let y2 = self.read(whole + 1);
        let y3 = self.read(whole + 2);
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + y1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothed_glides_in_a_fixed_time() {
        let mut s = Smoothed::new(0.0);
        s.prepare(1000.0, 10.0); // 10 samples
        s.set(1.0);
        let values: Vec<f32> = (0..12).map(|_| s.tick()).collect();
        assert!((values[0] - 0.1).abs() < 1e-6 && (values[4] - 0.5).abs() < 1e-6);
        assert_eq!(values[9], 1.0);
        assert_eq!(values[11], 1.0);
    }

    #[test]
    fn delay_line_reads_back() {
        let mut d = DelayLine::new(100);

        for i in 0..50 {
            d.push(i as f32);
        }

        assert_eq!(d.read(0), 49.0);
        assert_eq!(d.read(10), 39.0);
        assert!((d.read_cubic(10.5) - 38.5).abs() < 1e-4, "cubic is exact on a straight line");
    }
}
