//! musicah: a music player for the terminal (YouTube Music, SoundCloud, local files).

pub mod browser;
pub(crate) mod catalog;
pub mod cli;
pub(crate) mod config;
pub(crate) mod covers;
mod disk_cache;
pub(crate) mod download;
pub mod dsp;
pub mod engine;
pub mod error;
pub(crate) mod hash;
pub(crate) mod i18n;
pub(crate) mod import;
mod json;
pub(crate) mod keymap;
pub(crate) mod library;
pub(crate) mod links;
pub(crate) mod logging;
pub(crate) mod logo;
pub(crate) mod lyrics;
pub(crate) mod mascot;
pub(crate) mod media_controls;
pub(crate) mod paths;
pub(crate) mod queue;
pub(crate) mod settings_file;
pub mod source;
#[cfg(test)]
mod temp_dir;
pub(crate) mod tools;
pub(crate) mod track_details;
pub(crate) mod tui;
pub mod types;

pub use error::{Error, Result};
