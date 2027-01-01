//! The formats musicah does not read by itself, through ffmpeg: the one of the
//! system, or a small one that the installer adds (`packaging/build-formats.sh`).
//!
//! ffmpeg runs as a separate program, only while such a track is open: the
//! others do not pay for it, and a damaged file cannot take musicah down. It
//! writes plain samples to a pipe, a little ahead of what is played.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use symphonia::core::audio::Channels;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioCodecParameters;
use symphonia::core::codecs::audio::well_known::CODEC_ID_PCM_F32BE;
use symphonia::core::errors::{Error as SymError, Result as SymResult};
use symphonia::core::formats::{
    FORMAT_ID_NULL, FormatInfo, FormatReader, MediaInfo, SeekMode, SeekTo, SeekedTo, Track,
};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::{Metadata, MetadataLog};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration as Ticks, TimeBase, Timestamp};

use crate::{Error, Result, tools};

const FORMAT: FormatInfo = FormatInfo {
    format: FORMAT_ID_NULL,
    short_name: "ffmpeg",
    long_name: "Samples decoded by ffmpeg",
};

/// Frames in each packet.
const PACKET_FRAMES: usize = 4096;
const SAMPLE_BYTES: usize = 4;
/// The fixed part of the header of an AU file.
const AU_HEADER: usize = 24;
/// Enough for the high frequencies of DSD, and without most of its noise.
const DSD_RATE: &str = "88200";
/// More than two channels become two, without going over the maximum.
const TO_STEREO: &str = "aresample=rematrix_maxval=1.0,aformat=channel_layouts=mono|stereo";
/// AMR without its signature: for ffmpeg, any text may be a phone call.
const GUESSES: &[&str] = &["Input #0, amrnb,", "Input #0, amrwb,"];
/// Longest wait for the description of a file, which comes before its audio.
const DESCRIPTION_TIMEOUT: Duration = Duration::from_secs(10);

/// What ffmpeg says about a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Description {
    pub codec: Option<String>,
    pub duration: Option<Duration>,
    pub sample_rate: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    /// Names in lower case. Of tags with the same name, the first.
    tags: Vec<(String, String)>,
    /// ffmpeg is not sure of what it found: a text may look like speech to it.
    guessed: bool,
    /// The last line, which is the reason when there is no audio.
    last_line: String,
}

impl Description {
    /// An error, if there is no audio to trust.
    fn checked(self) -> Result<Self> {
        if self.guessed {
            return Err(Error::Media("unknown format".into()));
        }
        if self.codec.is_none() {
            return Err(Error::Media(self.reason()));
        }
        Ok(self)
    }

    /// Why there is no audio, if the last line says it.
    fn reason(self) -> String {
        match self.last_line.starts_with("Stream #") {
            true => "the file is damaged".into(),
            false => self.last_line,
        }
    }

    pub fn tag(&self, name: &str) -> Option<&str> {
        let mut tags = self.tags.iter();
        tags.find(|(known, _)| known == name)
            .map(|(_, value)| value.as_str())
    }
}

/// The ffmpeg in use, if there is one.
pub fn program() -> Option<PathBuf> {
    tools::ffmpeg()
}

/// Describes the file at `path` without decoding it.
pub fn describe(path: &Path) -> Result<Description> {
    // Without an output ffmpeg stops after the description, with an error.
    let output = command(path, None)?.stdin(Stdio::null()).output()?;
    let description = read_description(&output.stderr[..], |_| {});
    description.checked()
}

/// The picture inside the file at `path`, if it is not larger than `limit`.
pub fn picture(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut child = command(path, None)
        .ok()?
        .args(["-map", "0:v:0", "-c", "copy", "-frames:v", "1"])
        .args(["-f", "image2pipe", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    let _ = child.kill();
    let _ = child.wait();
    (read.is_ok() && !bytes.is_empty() && bytes.len() <= limit).then_some(bytes)
}

/// ffmpeg with `path` as its input, from the position `from`.
fn command(path: &Path, from: Option<Duration>) -> Result<Command> {
    let program = program().ok_or(Error::NoFfmpeg)?;
    let mut command = Command::new(program);
    // A playlist in disguise must not open other addresses.
    command.args(["-hide_banner", "-nostdin", "-nostats", "-threads", "1"]);
    command.args(["-protocol_whitelist", "file,pipe"]);
    if let Some(from) = from {
        command.args(["-ss", &format!("{:.6}", from.as_secs_f64())]);
    }
    // The prefix keeps a strange name from being taken for something else.
    let mut input = OsString::from("file:");
    input.push(path);
    command.arg("-i").arg(input);
    Ok(command)
}

/// A running ffmpeg, stopped when dropped.
struct Decoding {
    child: Child,
    samples: ChildStdout,
    sample_rate: u32,
    channels: u16,
}

impl Decoding {
    /// Also returns where the description of the file arrives.
    fn start(
        path: &Path,
        dsd: bool,
        from: Option<Duration>,
    ) -> Result<(Self, Receiver<Description>)> {
        let mut command = command(path, from)?;
        command.args(["-map", "0:a:0", "-map_metadata", "-1"]);
        command.args(["-af", TO_STEREO]);
        if dsd {
            command.args(["-ar", DSD_RATE]);
        }
        command.args(["-c:a", "pcm_f32be", "-f", "au", "pipe:1"]);
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (Some(samples), Some(messages)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Error::Media("ffmpeg does not answer".into()));
        };
        let (sender, description) = sync_channel(1);
        let listening = listen(messages, sender);
        let mut decoding = Decoding {
            child,
            samples,
            sample_rate: 0,
            channels: 0,
        };
        listening?;
        match decoding.read_header() {
            Ok(()) => Ok((decoding, description)),
            Err(_) => Err(Error::Media(wait_for(&description).reason())),
        }
    }

    fn read_header(&mut self) -> std::io::Result<()> {
        let mut header = [0; AU_HEADER];
        self.samples.read_exact(&mut header)?;
        let field = |at: usize| {
            u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
        };
        // Position of the audio, size, encoding, rate, channels.
        let rest = u64::from(field(4)).saturating_sub(AU_HEADER as u64);
        std::io::copy(&mut self.samples.by_ref().take(rest), &mut std::io::sink())?;
        self.sample_rate = field(16);
        self.channels = field(20) as u16;
        if &header[..4] != b".snd" || self.sample_rate == 0 || !matches!(self.channels, 1 | 2) {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    /// Up to a packet of samples, in whole frames; nothing at the end.
    fn read(&mut self) -> std::io::Result<Vec<u8>> {
        let frame = usize::from(self.channels) * SAMPLE_BYTES;
        let mut bytes = Vec::with_capacity(PACKET_FRAMES * frame);
        let limit = bytes.capacity() as u64;
        self.samples.by_ref().take(limit).read_to_end(&mut bytes)?;
        bytes.truncate(bytes.len() / frame * frame);
        Ok(bytes)
    }
}

impl Drop for Decoding {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(description: &Receiver<Description>) -> Description {
    description
        .recv_timeout(DESCRIPTION_TIMEOUT)
        .unwrap_or_default()
}

/// Reads the messages of ffmpeg to the last one, or it would stop when the
/// pipe is full, and sends the description as soon as it is complete.
fn listen(messages: ChildStderr, sender: SyncSender<Description>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("musicah-ffmpeg".into())
        .spawn(move || {
            let mut sent = false;
            let last = read_description(messages, |description| {
                sent = true;
                let _ = sender.try_send(description.clone());
            });
            if !sent {
                let _ = sender.try_send(last);
            }
        })?;
    Ok(())
}

/// Reads what ffmpeg says. `complete` is called when it starts to decode.
fn read_description(messages: impl Read, mut complete: impl FnMut(&Description)) -> Description {
    let mut found = Description::default();
    let mut done = false;
    let mut in_chapter = false;
    let mut messages = BufReader::new(messages);
    let mut line = Vec::new();
    while matches!(messages.read_until(b'\n', &mut line), Ok(count) if count > 0) {
        let text = String::from_utf8_lossy(&line).trim().to_owned();
        line.clear();
        if done || text.is_empty() {
            continue;
        }
        found.guessed |= text.ends_with("misdetection possible!")
            || GUESSES.iter().any(|guess| text.starts_with(guess));
        if text.starts_with("Stream mapping") {
            done = true;
            complete(&found);
        } else if text.starts_with("Chapter") {
            in_chapter = true;
        } else if text.starts_with("Stream #") {
            in_chapter = false;
            if found.codec.is_none() {
                read_stream(&text, &mut found);
            }
        } else if let Some(rest) = text.strip_prefix("Duration: ") {
            found.duration = rest.split(',').next().and_then(parse_clock);
        } else if let Some((name, value)) = text.split_once(" : ")
            && !in_chapter
        {
            let (name, value) = (name.trim().to_lowercase(), value.trim());
            if !name.is_empty() && !value.is_empty() && found.tag(&name).is_none() {
                found.tags.push((name, value.to_owned()));
            }
        }
        found.last_line = text;
    }
    found
}

/// `Stream #0:0: Audio: wavpack, 44100 Hz, stereo, s16p, 128 kb/s`
fn read_stream(text: &str, found: &mut Description) {
    let Some((_, audio)) = text.split_once("Audio: ") else {
        return;
    };
    let number = |unit: &str| {
        let mut fields = audio.split(", ");
        fields.find_map(|field| field.split_once(unit)?.0.trim().parse().ok())
    };
    found.codec = audio
        .split([',', ' '])
        .next()
        .filter(|codec| !codec.is_empty())
        .map(str::to_owned);
    found.sample_rate = number(" Hz");
    found.bitrate_kbps = number(" kb/s");
}

/// `00:03:25.40`
fn parse_clock(text: &str) -> Option<Duration> {
    let mut seconds = 0.0;
    for part in text.trim().split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|duration| !duration.is_zero())
}

/// A track decoded by ffmpeg, seen by the engine as a file of plain samples.
pub struct HelperReader {
    path: PathBuf,
    dsd: bool,
    /// `None` after a jump beyond the end.
    decoding: Option<Decoding>,
    tracks: [Track; 1],
    media: MediaInfo,
    metadata: MetadataLog,
    /// Frames already read.
    position: u64,
}

impl HelperReader {
    pub fn open(path: &Path, dsd: bool) -> Result<(Self, Description)> {
        let (decoding, description) = Decoding::start(path, dsd, None)?;
        let description = wait_for(&description).checked()?;
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(CODEC_ID_PCM_F32BE)
            .with_sample_rate(decoding.sample_rate)
            .with_channels(Channels::Discrete(decoding.channels));
        let mut track = Track::new(0);
        track.with_codec_params(CodecParameters::Audio(params));
        let reader = HelperReader {
            path: path.to_path_buf(),
            dsd,
            decoding: Some(decoding),
            tracks: [track],
            media: MediaInfo::default(),
            metadata: MetadataLog::default(),
            position: 0,
        };
        Ok((reader, description))
    }

    fn time_base(&self) -> Option<TimeBase> {
        self.tracks[0].time_base
    }
}

impl FormatReader for HelperReader {
    fn format_info(&self) -> &FormatInfo {
        &FORMAT
    }

    fn media_info(&self) -> &MediaInfo {
        &self.media
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.metadata.metadata()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Starts another ffmpeg from the new position: it takes a few
    /// hundredths of a second.
    fn seek(&mut self, _mode: SeekMode, to: SeekTo) -> SymResult<SeekedTo> {
        let base = self
            .time_base()
            .ok_or(SymError::Unsupported("seek without a rate"))?;
        let to = match to {
            SeekTo::Time { time, .. } => base.calc_timestamp(time),
            SeekTo::Timestamp { ts, .. } => Some(ts),
        };
        let position = to.map_or(0, |ts| ts.get().max(0));
        let at = Timestamp::new(position);
        let from = base
            .calc_time(at)
            .and_then(|time| Duration::try_from_secs_f64(time.as_secs_f64()).ok());
        self.decoding = None;
        self.decoding = Decoding::start(&self.path, self.dsd, from)
            .ok()
            .map(|(decoding, _)| decoding);
        self.position = position as u64;
        Ok(SeekedTo {
            track_id: 0,
            required_ts: at,
            actual_ts: at,
        })
    }

    fn next_packet(&mut self) -> SymResult<Option<Packet>> {
        let Some(decoding) = &mut self.decoding else {
            return Ok(None);
        };
        let samples = decoding.read()?;
        let frames = samples.len() / (usize::from(decoding.channels) * SAMPLE_BYTES);
        if frames == 0 {
            // Nothing left to do: gives its memory back now.
            self.decoding = None;
            return Ok(None);
        }
        let at = Timestamp::new(self.position as i64);
        self.position += frames as u64;
        Ok(Some(Packet::new(0, at, Ticks::new(frames as u64), samples)))
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        let nothing = ReadOnlySource::new(std::io::empty());
        MediaSourceStream::new(Box::new(nothing), Default::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGES: &str = "\
Input #0, asf, from 'file:/music/song.wma':
  Metadata:
    title           : Slow: Harbour
    artist          : Nightbus
    WM/Year         : 2024
  Duration: 00:03:25.50, start: 0.000000, bitrate: 128 kb/s
  Chapters:
    Chapter #0:0: start 0.0, end 5.0
      Metadata:
        genre           : a chapter
  Stream #0:0: Video: mjpeg, yuvj420p, 300x300, 90k tbr
      Metadata:
        title           : cover
  Stream #0:1(eng): Audio: wmav2 (a[1][0][0] / 0x0161), 44100 Hz, stereo, fltp, 128 kb/s
Stream mapping:
  Stream #0:1 -> #0:0 (wmav2 (native) -> pcm_f32be (native))
Output #0, au, to 'pipe:1':
  Metadata:
    encoder         : Lavf
";

    #[test]
    fn descriptions_are_read() {
        let mut completed = None;
        let found = read_description(MESSAGES.as_bytes(), |now| completed = Some(now.tags.len()));
        assert_eq!(completed, Some(found.tags.len()), "complete when announced");
        assert_eq!(found.codec.as_deref(), Some("wmav2"));
        assert_eq!(found.duration, Some(Duration::from_millis(205_500)));
        assert_eq!(found.sample_rate, Some(44_100));
        assert_eq!(found.bitrate_kbps, Some(128));
        assert_eq!(found.tag("title"), Some("Slow: Harbour"));
        assert_eq!(found.tag("wm/year"), Some("2024"));
        assert_eq!(found.tag("genre"), None);
        assert_eq!(found.tag("encoder"), None);
    }

    #[test]
    fn without_audio_the_last_line_is_the_reason() {
        let messages = "[in#0 @ 0x1] Error opening input\nInvalid data found\n\n";
        let found = read_description(messages.as_bytes(), |_| {});
        assert_eq!(found.codec, None);
        assert_eq!(found.last_line, "Invalid data found");
    }

    #[test]
    fn a_guess_is_not_trusted() {
        let warning = "[amrnb @ 0x1] Format amrnb detected only with low score of 1, \
                       misdetection possible!\n";
        let found = read_description(format!("{warning}{MESSAGES}").as_bytes(), |_| {});
        assert!(found.codec.is_some() && found.checked().is_err());
    }

    #[test]
    fn unknown_durations_are_left_out() {
        assert_eq!(parse_clock("N/A"), None);
        assert_eq!(parse_clock("00:00:00.00"), None);
        assert_eq!(parse_clock("01:00:01.00"), Some(Duration::from_secs(3601)));
    }
}
