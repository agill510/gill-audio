//! Gill Audio's engine: everything that makes sound, and nothing that draws.

pub mod engine;
pub mod sample;

pub use engine::{Command, Engine, EngineHandle, Shared};
pub use sample::{LoadError, SampleData, load_sample};
