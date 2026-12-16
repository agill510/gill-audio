//! Parameter descriptions: one table per effect, the single source for the plugin versions (their
//! host parameters, ranges and value text) and for Gill Audio's built-in versions.

/// What a value is measured in, which decides how it's written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    None,
    Hz,
    Db,
    Ms,
    Percent,
    Ratio,
    Semitones,
    Seconds,
    /// An on/off switch (0 or 1).
    Toggle,
    /// One of `choices`, by index.
    Choice,
}

/// How a knob's travel maps to the value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scale {
    Linear,
    /// Equal travel for equal ratios (frequencies, times): needs a positive range.
    Log,
}

#[derive(Clone, Copy, Debug)]
pub struct ParamInfo {
    /// Stable identifier for saved sessions and automation: never change one once released.
    pub id: &'static str,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: Unit,
    pub scale: Scale,
    pub choices: &'static [&'static str],
}

impl ParamInfo {
    pub const fn new(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, unit: Unit) -> Self {
        Self { id, name, min, max, default, unit, scale: Scale::Linear, choices: &[] }
    }

    pub const fn log(mut self) -> Self {
        self.scale = Scale::Log;
        self
    }

    pub const fn toggle(id: &'static str, name: &'static str, default: bool) -> Self {
        Self {
            id,
            name,
            min: 0.0,
            max: 1.0,
            default: if default { 1.0 } else { 0.0 },
            unit: Unit::Toggle,
            scale: Scale::Linear,
            choices: &[],
        }
    }

    pub const fn choice(id: &'static str, name: &'static str, choices: &'static [&'static str], default: usize) -> Self {
        Self {
            id,
            name,
            min: 0.0,
            max: (choices.len() - 1) as f32,
            default: default as f32,
            unit: Unit::Choice,
            scale: Scale::Linear,
            choices,
        }
    }

    pub fn is_discrete(&self) -> bool {
        matches!(self.unit, Unit::Toggle | Unit::Choice)
    }

    /// The value at a knob position (0..1).
    pub fn from_normalized(&self, position: f32) -> f32 {
        let p = position.clamp(0.0, 1.0);
        let value = match self.scale {
            Scale::Linear => self.min + (self.max - self.min) * p,
            Scale::Log => self.min * (self.max / self.min).powf(p),
        };

        if self.is_discrete() { value.round() } else { value }
    }

    /// The knob position (0..1) of a value.
    pub fn to_normalized(&self, value: f32) -> f32 {
        let v = value.clamp(self.min, self.max);

        match self.scale {
            Scale::Linear if self.max > self.min => (v - self.min) / (self.max - self.min),
            Scale::Log => (v / self.min).ln() / (self.max / self.min).ln(),
            Scale::Linear => 0.0,
        }
    }

    /// The value as people read it: "1.2 kHz", "-6.0 dB", "250 ms", "4.0:1", "Ping-pong".
    pub fn format(&self, value: f32) -> String {
        let v = value;

        // Gill-Tune's ends of the range have names.
        match self.id {
            "retune" if v <= crate::tune::HARD_TUNE_MS => return "Hard".into(),
            "transition" if v < 0.5 => return "Auto".into(),
            _ => {}
        }

        match self.unit {
            Unit::None => format!("{v:.2}"),
            Unit::Hz if v >= 1000.0 => format!("{} kHz", trim(v / 1000.0, if v >= 10_000.0 { 1 } else { 2 })),
            Unit::Hz => format!("{} Hz", trim(v, if v >= 100.0 { 0 } else { 1 })),
            // A plus sign only where the setting can also be negative (gains, not a knee width).
            Unit::Db => {
                let plus = if v > 0.049 && self.min < 0.0 { "+" } else { "" };
                format!("{plus}{:.1} dB", if v.abs() < 0.05 { 0.0 } else { v }).replace('-', "\u{2212}")
            }
            Unit::Ms if v >= 1000.0 => format!("{} s", trim(v / 1000.0, 2)),
            Unit::Ms => format!("{} ms", trim(v, if v >= 100.0 { 0 } else { 1 })),
            Unit::Seconds => format!("{} s", trim(v, if v >= 10.0 { 1 } else { 2 })),
            Unit::Percent => format!("{:.0} %", v),
            Unit::Ratio if v >= self.max - 1e-3 && self.max >= 20.0 => "\u{221e}:1".into(),
            Unit::Ratio => format!("{}:1", trim(v, 1)),
            Unit::Semitones => format!("{}{} st", if v > 0.0 { "+" } else { "" }, trim(v, 1)).replace('-', "\u{2212}"),
            Unit::Toggle => {
                if v >= 0.5 {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            Unit::Choice => self.choices.get(v.round().max(0.0) as usize).copied().unwrap_or("").into(),
        }
    }
}

/// A number with at most `decimals` places, without trailing zeros ("1.5", "250", "2.25").
fn trim(value: f32, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");

    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

/// Finds a parameter's index by id.
pub fn index_of(params: &[ParamInfo], id: &str) -> Option<usize> {
    params.iter().position(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_scale_round_trips() {
        let p = ParamInfo::new("f", "Frequency", 20.0, 20_000.0, 1000.0, Unit::Hz).log();
        assert!((p.from_normalized(0.5) - 632.455).abs() < 0.01, "the middle of 20 Hz-20 kHz is 632 Hz");

        for v in [20.0, 100.0, 1000.0, 15_000.0] {
            assert!((p.from_normalized(p.to_normalized(v)) - v).abs() / v < 1e-4);
        }
    }

    #[test]
    fn values_read_well() {
        let hz = ParamInfo::new("f", "Frequency", 20.0, 20_000.0, 1000.0, Unit::Hz).log();
        assert_eq!(hz.format(1000.0), "1 kHz");
        assert_eq!(hz.format(1250.0), "1.25 kHz");
        assert_eq!(hz.format(80.0), "80 Hz");
        let db = ParamInfo::new("g", "Gain", -24.0, 24.0, 0.0, Unit::Db);
        assert_eq!(db.format(-6.0), "\u{2212}6.0 dB");
        assert_eq!(db.format(0.01), "0.0 dB");
        assert_eq!(db.format(3.0), "+3.0 dB");
        let knee = ParamInfo::new("k", "Knee", 0.0, 24.0, 6.0, Unit::Db);
        assert_eq!(knee.format(8.0), "8.0 dB", "no plus sign where nothing can be negative");
        let ratio = ParamInfo::new("r", "Ratio", 1.0, 20.0, 4.0, Unit::Ratio);
        assert_eq!(ratio.format(4.0), "4:1");
        assert_eq!(ratio.format(20.0), "\u{221e}:1");
        let ms = ParamInfo::new("t", "Time", 1.0, 2000.0, 250.0, Unit::Ms);
        assert_eq!(ms.format(250.0), "250 ms");
        assert_eq!(ms.format(1500.0), "1.5 s");
        let mode = ParamInfo::choice("m", "Mode", &["Stereo", "Ping-pong"], 0);
        assert_eq!(mode.format(1.0), "Ping-pong");
        assert_eq!(mode.from_normalized(0.7), 1.0);
    }
}
