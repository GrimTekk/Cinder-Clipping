//! Platform-independent pieces of Cinder: configuration, encoder presets,
//! themes, filename templates and storage cleanup planning.
//!
//! Nothing in this crate touches the GPU, the screen or the UI toolkit, so
//! everything here is unit-tested on any machine.

pub mod brand;
pub mod cleanup;
pub mod color;
pub mod config;
pub mod ipc;
pub mod overlay;
pub mod pieces;
pub mod preset;
pub mod template;
pub mod theme;
pub mod timeline;
pub mod update;

pub use config::Config;
