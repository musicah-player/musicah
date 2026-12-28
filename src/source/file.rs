//! Local files as a source for the demuxer.

use std::fs::File;
use std::path::Path;

use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;

use super::OpenedInput;
use crate::error::Result;

pub(super) fn open(path: &Path) -> Result<OpenedInput> {
    let file = File::open(path)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    Ok(OpenedInput {
        stream,
        hint,
        net: None,
        duration_hint: None,
    })
}
