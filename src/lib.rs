//! musicah: minimal terminal music player (YouTube Music, SoundCloud, local files).

pub mod catalog;
pub mod cli;
pub mod config;
pub mod covers;
pub mod download;
pub mod dsp;
pub mod engine;
pub mod error;
pub mod i18n;
pub mod import;
pub mod info;
pub mod library;
pub mod logging;
pub mod logo;
#[cfg_attr(not(target_os = "linux"), path = "mpris_unsupported.rs")]
pub mod mpris;
pub mod queue;
pub mod source;
pub mod tools;
pub mod track_details;
pub mod tui;
pub mod types;

pub use error::{Error, Result};
