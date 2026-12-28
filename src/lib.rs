//! musicah: a music player for the terminal (YouTube Music, SoundCloud, local files).

pub(crate) mod catalog;
pub mod cli;
pub(crate) mod config;
pub(crate) mod covers;
pub(crate) mod download;
pub mod dsp;
pub mod engine;
pub mod error;
pub(crate) mod i18n;
pub(crate) mod import;
pub(crate) mod info;
pub(crate) mod library;
pub(crate) mod links;
pub(crate) mod logging;
pub(crate) mod logo;
#[cfg_attr(not(target_os = "linux"), path = "mpris_unsupported.rs")]
pub(crate) mod mpris;
pub(crate) mod queue;
pub mod source;
pub(crate) mod tools;
pub(crate) mod track_details;
pub(crate) mod tui;
pub mod types;

pub use error::{Error, Result};
