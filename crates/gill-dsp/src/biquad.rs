//! Second-order filters (the "Audio EQ Cookbook" designs by R. Bristow-Johnson), run in double
//! precision so low frequencies stay clean.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    LowPass,
    HighPass,
    Peak,
    LowShelf,
    HighShelf,
}

/// Normalised coefficients (a0 = 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coefficients {
    pub const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    pub fn design(shape: Shape, sample_rate: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        let freq = freq.clamp(1.0, sample_rate * 0.49);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q.max(0.01));
        let a = 10f64.powf(gain_db / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Shape::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Shape::Peak => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
            Shape::LowShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - k),
                    (a + 1.0) + (a - 1.0) * cos + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - k,
                )
            }
            Shape::HighShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - k),
                    (a + 1.0) - (a - 1.0) * cos + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - k,
                )
            }
        };

        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Gain at `freq`, as a factor (1 = unchanged).
    pub fn magnitude(&self, freq: f64, sample_rate: f64) -> f64 {
        let w = 2.0 * PI * freq / sample_rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let num = ((self.b0 + self.b1 * c1 + self.b2 * c2).powi(2) + (self.b1 * s1 + self.b2 * s2).powi(2)).sqrt();
        let den = ((1.0 + self.a1 * c1 + self.a2 * c2).powi(2) + (self.a1 * s1 + self.a2 * s2).powi(2)).sqrt();
        num / den
    }
}

/// Q of each section of a Butterworth filter built from `sections` second-order sections
/// (12 dB/oct per section): flat in the pass band and -3 dB at the cutoff overall.
pub fn butterworth_q(sections: usize, index: usize) -> f64 {
    let order = 2 * sections;
    1.0 / (2.0 * (PI * (2 * index + 1) as f64 / (2.0 * order as f64)).cos())
}

/// One filter section with state for two channels (transposed direct form II).
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub coefficients: Coefficients,
    state: [[f64; 2]; 2],
}

impl Default for Biquad {
    fn default() -> Self {
        Self { coefficients: Coefficients::IDENTITY, state: [[0.0; 2]; 2] }
    }
}

impl Biquad {
    pub fn reset(&mut self) {
        self.state = [[0.0; 2]; 2];
    }

    #[inline]
    pub fn process(&mut self, channel: usize, x: f32) -> f32 {
        let c = &self.coefficients;
        let s = &mut self.state[channel];
        let x = x as f64;
        let y = c.b0 * x + s[0];
        s[0] = crate::util::flush64(c.b1 * x - c.a1 * y + s[1]);
        s[1] = crate::util::flush64(c.b2 * x - c.a2 * y);
        y as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn designs_hit_their_targets() {
        let sr = 48_000.0;
        let peak = Coefficients::design(Shape::Peak, sr, 1000.0, 1.0, 6.0);
        assert!((db(peak.magnitude(1000.0, sr)) - 6.0).abs() < 1e-9);
        assert!(db(peak.magnitude(20.0, sr)).abs() < 0.05);

        let shelf = Coefficients::design(Shape::LowShelf, sr, 200.0, 0.707, -9.0);
        assert!((db(shelf.magnitude(10.0, sr)) + 9.0).abs() < 0.05);
        assert!((db(shelf.magnitude(200.0, sr)) + 4.5).abs() < 0.05, "a shelf is half way at its frequency");

        let hp = Coefficients::design(Shape::HighPass, sr, 100.0, butterworth_q(1, 0), 0.0);
        assert!((db(hp.magnitude(100.0, sr)) + 3.0103).abs() < 0.01);
    }

    #[test]
    fn butterworth_qs() {
        assert!((butterworth_q(1, 0) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!((butterworth_q(2, 0) - 0.541_196).abs() < 1e-6);
        assert!((butterworth_q(2, 1) - 1.306_563).abs() < 1e-6);
    }
}
