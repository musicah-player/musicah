//! Byte sources for the demuxer: local files, progressive HTTP and HLS.

pub mod helper;
pub mod hls;
pub mod http;
pub mod identify;
pub mod scan;
pub mod tags;
pub mod ytdlp;

use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;

use crate::error::Result;
use crate::types::{HttpStream, MediaInput};

use http::{HttpSource, NetBuffer};

/// Download state of a network input, as seen by the engine.
pub trait NetSource: Send + Sync {
    /// True if a read at the current position will not wait: at least `min`
    /// bytes (or the rest of the track) are buffered, or the source failed
    /// for good. An expired URL is not a failure: it waits for a refresh.
    fn ready_ahead(&self, min: u64) -> bool;
    /// Bytes of the whole track.
    fn size(&self) -> u64;
    /// Calls `notify` every time the URL expires, at once if it already has.
    fn on_expired(&self, notify: Box<dyn Fn() + Send>);
    /// Resumes an expired source with a new URL for the same media, keeping
    /// what was already downloaded.
    fn refresh(&self, stream: HttpStream);
    /// Gives up on an expired source: reads past its buffer now fail.
    fn give_up(&self, reason: String);
    /// Makes pending and future reads fail at once.
    fn close(&self);
    fn closed(&self) -> bool;
}

/// Handle to give an expired stream a new URL, usable from any thread.
#[derive(Clone)]
pub struct StreamRefresh(Arc<dyn NetSource>);

impl StreamRefresh {
    pub fn new(source: Arc<dyn NetSource>) -> Self {
        StreamRefresh(source)
    }

    /// Resumes the download with `stream` (same media, new URL/headers).
    pub fn refresh(&self, stream: HttpStream) {
        self.0.refresh(stream);
    }

    /// Size of the whole file, which a new URL must have too.
    pub fn size(&self) -> u64 {
        self.0.size()
    }

    /// No new URL can be had: playback ends when the buffer does.
    pub fn give_up(&self, reason: impl Into<String>) {
        self.0.give_up(reason.into());
    }
}

impl std::fmt::Debug for StreamRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StreamRefresh")
    }
}

/// The audio of an online track, in memory: once complete it can be played
/// again without the network.
#[derive(Clone)]
pub struct Download {
    buffer: Arc<NetBuffer>,
    container: Option<String>,
    duration: Option<Duration>,
}

impl Download {
    /// Nothing is missing.
    pub fn complete(&self) -> bool {
        self.buffer.complete()
    }

    /// Not complete yet, but it will be if nothing goes wrong.
    pub fn arriving(&self) -> bool {
        self.buffer.arriving()
    }

    /// Bytes of the whole track.
    pub fn size(&self) -> u64 {
        self.buffer.len()
    }

    #[cfg(test)]
    pub(crate) fn of(data: Vec<u8>) -> Self {
        Download {
            buffer: Arc::new(NetBuffer::full(data)),
            container: None,
            duration: None,
        }
    }

    /// `net` is `None`: only who downloads it has a network to watch.
    fn open(&self) -> OpenedInput {
        let source = HttpSource::new(self.buffer.clone());
        OpenedInput {
            stream: MediaSourceStream::new(Box::new(source), Default::default()),
            hint: hint_for(self.container.as_deref()),
            net: None,
            duration_hint: self.duration,
            audio: Some(self.clone()),
        }
    }
}

impl PartialEq for Download {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.buffer, &other.buffer)
    }
}

impl Eq for Download {}

impl std::fmt::Debug for Download {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Download({} bytes)", self.size())
    }
}

/// An opened input, ready to be probed by Symphonia.
pub struct OpenedInput {
    pub stream: MediaSourceStream<'static>,
    pub hint: Hint,
    /// Download state for network inputs (`None` for local files).
    pub net: Option<Arc<dyn NetSource>>,
    /// Duration known from the source itself (e.g. HLS `EXTINF` sum).
    pub duration_hint: Option<Duration>,
    /// What to keep to play the track again (`None` for local files).
    pub audio: Option<Download>,
}

fn hint_for(ext: Option<&str>) -> Hint {
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    hint
}

/// Opens the bytes of a track. May block (disk or network): never call it
/// from the real-time audio thread.
pub fn open(input: &MediaInput) -> Result<OpenedInput> {
    match input {
        MediaInput::File(path) => Ok(OpenedInput {
            stream: MediaSourceStream::new(Box::new(File::open(path)?), Default::default()),
            hint: hint_for(path.extension().and_then(|ext| ext.to_str())),
            net: None,
            duration_hint: None,
            audio: None,
        }),
        MediaInput::Http(stream) => {
            let (source, buffer) = http::open(stream)?;
            Ok(OpenedInput {
                stream: MediaSourceStream::new(Box::new(source), Default::default()),
                hint: hint_for(stream.container_hint.as_deref()),
                net: Some(buffer.clone()),
                duration_hint: None,
                audio: Some(Download {
                    buffer,
                    container: stream.container_hint.clone(),
                    duration: None,
                }),
            })
        }
        MediaInput::Hls(stream) => {
            let (source, buffer, duration) = hls::open(stream)?;
            // Segments are fragmented MP4 (EXT-X-MAP is required).
            let container = Some("mp4".to_string());
            Ok(OpenedInput {
                stream: MediaSourceStream::new(Box::new(source), Default::default()),
                hint: hint_for(container.as_deref()),
                net: Some(buffer.clone()),
                duration_hint: Some(duration),
                audio: Some(Download {
                    buffer,
                    container,
                    duration: Some(duration),
                }),
            })
        }
        MediaInput::Downloaded(audio) => Ok(audio.open()),
    }
}
