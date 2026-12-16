//! Gill Audio's engine: everything that makes sound, and nothing that draws.

pub mod compensation;
pub mod engine;
mod fader;
pub mod mixer;
pub mod sample;
pub mod song;

pub use compensation::Compensation;
pub use engine::{Command, Engine, EngineHandle, Garbage, PlayMode, Shared};
pub use gill_dsp;
pub use mixer::{EFFECT_SLOTS, EffectBox, MASTER, MIXER_TRACKS, Routing};
pub use sample::{LoadError, SampleData, load_sample};
pub use song::{Clip, ClipSource, Pattern, Song};
