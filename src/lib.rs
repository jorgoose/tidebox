//! Tidebox's score compiler, sample loader and stereo rendering engine.
#![forbid(unsafe_code)]
pub mod audio;
pub mod effects;
pub mod engine;
pub mod export;
pub mod pattern;
pub mod project;
pub mod samples;
pub mod script;
pub use script::{Diagnostic, Score, Track, compile};
