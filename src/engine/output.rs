//! Audio outputs: cpal (PipeWire native host) and an offline `NullOutput`.
//!
//! Streams are created and dropped on the engine thread, so they do not need
//! to be `Send` (cpal streams are not `Send` on every platform).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::ErrorKind;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
pub use cpal::{DeviceType, InterfaceType};

use super::render::Renderer;
use super::ring::RingShared;
use crate::error::{Error, Result};
use crate::logging;

/// Format of an output stream. Samples are always interleaved `f32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamSpec {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Something that can open output streams.
pub trait OutputBackend: Send {
    /// Opens a stream that pulls audio from `renderer`. Dropping the returned
    /// handle stops the stream. `shared` receives output error counts.
    fn open(
        &mut self,
        spec: StreamSpec,
        renderer: Renderer,
        shared: Arc<RingShared>,
    ) -> Result<Box<dyn OutputStream>>;

    /// Human-readable description (host and device).
    fn describe(&self) -> String;
}

/// An output stream, running from the start; dropping it stops playback.
pub trait OutputStream {
    /// Stops asking for audio, so that the sound card can sleep, or starts again.
    fn set_running(&self, running: bool) -> Result<()>;
}

// ---------------------------------------------------------------------------
// cpal

/// System output through cpal: PipeWire native host when available, otherwise
/// cpal's default host.
pub struct CpalOutput {
    host: cpal::Host,
    /// Name of the device to use instead of the system's choice.
    device: Option<String>,
}

impl CpalOutput {
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        let host =
            cpal::host_from_id(cpal::HostId::PipeWire).unwrap_or_else(|_| cpal::default_host());
        #[cfg(not(target_os = "linux"))]
        let host = cpal::default_host();
        CpalOutput { host, device: None }
    }

    /// Plays on the device whose name contains `name`, in any case, as long as
    /// there is one; otherwise on the system's choice.
    pub fn on_device(name: Option<&str>) -> Self {
        let device = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_lowercase);
        CpalOutput {
            device,
            ..Self::new()
        }
    }

    fn find_device(&self) -> Option<cpal::Device> {
        if let Some(wanted) = &self.device {
            let found = self
                .host
                .output_devices()
                .into_iter()
                .flatten()
                .find(|device| {
                    device
                        .description()
                        .is_ok_and(|description| description.name().to_lowercase().contains(wanted))
                });
            if found.is_some() {
                return found;
            }
            logging::warn(
                "output",
                &format!("no output called \"{wanted}\", using the default one"),
            );
        }
        self.host.default_output_device()
    }
}

impl Default for CpalOutput {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputStream for cpal::Stream {
    fn set_running(&self, running: bool) -> Result<()> {
        let changed = if running { self.play() } else { self.pause() };
        changed.map_err(|e| Error::Output(e.to_string()))
    }
}

impl OutputBackend for CpalOutput {
    fn open(
        &mut self,
        spec: StreamSpec,
        mut renderer: Renderer,
        shared: Arc<RingShared>,
    ) -> Result<Box<dyn OutputStream>> {
        let device = self
            .find_device()
            .ok_or_else(|| Error::Output("no default output device".into()))?;
        let config = cpal::StreamConfig {
            channels: spec.channels,
            sample_rate: spec.sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };
        let stream = device
            .build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    renderer.render(out);
                },
                move |err| {
                    // Real-time context: atomics only, no allocation or I/O.
                    match err.kind() {
                        // The system moved the stream to another device.
                        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => return,
                        ErrorKind::DeviceNotAvailable
                        | ErrorKind::HostUnavailable
                        | ErrorKind::StreamInvalidated => shared.set_output_lost(),
                        _ => {}
                    }
                    shared.output_errors.fetch_add(1, Ordering::Relaxed);
                },
                None,
            )
            .map_err(|e| Error::Output(e.to_string()))?;
        stream.set_running(true)?;
        Ok(Box::new(stream))
    }

    fn describe(&self) -> String {
        let device = self.find_device().and_then(|d| d.id().ok());
        format!("{:?} / {:?}", self.host.id(), device)
    }
}

/// An output the system offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    pub kind: DeviceType,
    pub connection: InterfaceType,
    pub format: Option<StreamSpec>,
    /// The system's current choice, which musicah follows.
    pub in_use: bool,
}

/// The outputs of this computer, the one in use first.
pub fn list_outputs() -> Vec<OutputDevice> {
    let mut outputs = pulse_outputs().unwrap_or_else(cpal_outputs);
    outputs.sort_by_key(|output| !output.in_use);
    outputs
}

fn cpal_outputs() -> Vec<OutputDevice> {
    let host = CpalOutput::new().host;
    let default = host
        .default_output_device()
        .and_then(|device| device.id().ok());
    let mut outputs: Vec<OutputDevice> = host
        .output_devices()
        .into_iter()
        .flatten()
        .filter_map(|device| {
            let id = device.id().ok()?;
            let description = device.description().ok()?;
            // Names that PipeWire's host gives to "whatever is the default".
            if ["default_sink", "default_output"].contains(&description.name()) {
                return None;
            }
            Some(OutputDevice {
                name: description.name().to_string(),
                kind: description.device_type(),
                connection: description.interface_type(),
                format: device
                    .default_output_config()
                    .ok()
                    .map(|config| StreamSpec {
                        sample_rate: config.sample_rate(),
                        channels: config.channels(),
                    }),
                in_use: default.as_ref() == Some(&id),
            })
        })
        .collect();
    if let [only] = outputs.as_mut_slice() {
        only.in_use = true;
    }
    outputs
}

/// PulseAudio's tool, which PipeWire supports too, also knows whether a sound
/// card is playing through its speakers or its headphones.
fn pulse_outputs() -> Option<Vec<OutputDevice>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let pactl = |args: &[&str]| {
        let output = std::process::Command::new("pactl")
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let default = pactl(&["get-default-sink"])?;
    parse_pulse_sinks(&pactl(&["--format=json", "list", "sinks"])?, default.trim())
}

fn parse_pulse_sinks(json: &str, default: &str) -> Option<Vec<OutputDevice>> {
    let sinks: serde_json::Value = serde_json::from_str(json).ok()?;
    let sinks = sinks.as_array().filter(|sinks| !sinks.is_empty())?;
    let output = |sink: &serde_json::Value| {
        let text =
            |value: &serde_json::Value| value.as_str().unwrap_or_default().to_ascii_lowercase();
        let id = sink["name"].as_str()?;
        let port = sink["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|port| port["name"].is_string() && port["name"] == sink["active_port"])
            .map(|port| text(&port["type"]))
            .unwrap_or_default();
        let properties = &sink["properties"];
        let form = text(&properties["device.form_factor"]);
        let kind = match (port.as_str(), form.as_str()) {
            (_, "headset") | ("headset", _) => DeviceType::Headset,
            (_, "headphone") | ("headphones", _) => DeviceType::Headphones,
            (_, "speaker" | "portable" | "hifi") | ("speaker", _) => DeviceType::Speaker,
            _ => DeviceType::Unknown,
        };
        let connection = match (port.as_str(), text(&properties["device.bus"]).as_str()) {
            ("hdmi", _) => InterfaceType::Hdmi,
            ("spdif", _) => InterfaceType::Spdif,
            (_, "bluetooth") => InterfaceType::Bluetooth,
            (_, "usb") => InterfaceType::Usb,
            (_, "pci") => InterfaceType::BuiltIn,
            _ => InterfaceType::Unknown,
        };
        // "s32le 2ch 48000Hz"
        let mut words = sink["sample_specification"]
            .as_str()
            .unwrap_or_default()
            .split(' ')
            .skip(1);
        let mut number = |unit| words.next()?.strip_suffix(unit)?.parse::<u32>().ok();
        let format = number("ch")
            .zip(number("Hz"))
            .map(|(channels, sample_rate)| StreamSpec {
                sample_rate,
                channels: channels as u16,
            });
        Some(OutputDevice {
            name: sink["description"].as_str().unwrap_or(id).to_string(),
            kind,
            connection,
            format,
            in_use: id == default,
        })
    };
    Some(sinks.iter().filter_map(output).collect())
}

// ---------------------------------------------------------------------------
// Null output (tests, headless)

/// How fast the null output consumes audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Like a sound card: one block per block duration.
    Realtime,
    /// As fast as the decoder produces, without ever running dry.
    Fast,
}

/// Output without a sound card, optionally capturing what is played.
pub struct NullOutput {
    pace: Pace,
    capture: Option<Arc<Mutex<Vec<f32>>>>,
    block_frames: usize,
}

impl NullOutput {
    pub fn new(pace: Pace) -> Self {
        NullOutput {
            pace,
            capture: None,
            block_frames: 512,
        }
    }

    /// Records every sample taken from the ring into `buffer`.
    pub fn capturing(mut self, buffer: Arc<Mutex<Vec<f32>>>) -> Self {
        self.capture = Some(buffer);
        self
    }
}

struct NullStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl OutputStream for NullStream {
    fn set_running(&self, _running: bool) -> Result<()> {
        Ok(())
    }
}

impl Drop for NullStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl OutputBackend for NullOutput {
    fn open(
        &mut self,
        spec: StreamSpec,
        mut renderer: Renderer,
        _shared: Arc<RingShared>,
    ) -> Result<Box<dyn OutputStream>> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let capture = self.capture.clone();
        let pace = self.pace;
        let frames = self.block_frames;
        let block = Duration::from_secs_f64(frames as f64 / f64::from(spec.sample_rate));
        let thread = thread::Builder::new()
            .name("musicah-null-out".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; frames * usize::from(spec.channels)];
                while !thread_stop.load(Ordering::Relaxed) {
                    if pace == Pace::Fast && !renderer.ready(frames) {
                        thread::sleep(Duration::from_micros(200));
                        continue;
                    }
                    let got = renderer.render(&mut buf);
                    if let Some(c) = &capture {
                        c.lock()
                            .unwrap()
                            .extend_from_slice(&buf[..got * usize::from(spec.channels)]);
                    }
                    match pace {
                        Pace::Realtime => thread::sleep(block),
                        Pace::Fast if got == 0 => thread::sleep(Duration::from_micros(200)),
                        Pace::Fast => {}
                    }
                }
            })
            .map_err(Error::Io)?;
        Ok(Box::new(NullStream {
            stop,
            thread: Some(thread),
        }))
    }

    fn describe(&self) -> String {
        format!("null ({:?})", self.pace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pulse_sinks() {
        let json = r#"[
            {"name": "card", "description": "Ryzen Analog Stereo", "active_port": "out-speaker",
             "sample_specification": "s32le 2ch 48000Hz", "properties": {"device.bus": "pci"},
             "ports": [{"name": "out-headphones", "type": "Headphones"}, {"name": "out-speaker", "type": "Speaker"}]},
            {"name": "bt", "description": "Buds", "active_port": "headset-output",
             "sample_specification": "s16le 2ch 44100Hz",
             "properties": {"device.bus": "bluetooth", "device.form_factor": "headphone"},
             "ports": [{"name": "headset-output", "type": "Bluetooth"}]},
            {"name": "null", "active_port": null, "properties": {}, "ports": []}
        ]"#;
        let outputs = parse_pulse_sinks(json, "bt").expect("sinks");
        let summary: Vec<_> = outputs
            .iter()
            .map(|o| (o.name.as_str(), o.kind, o.connection, o.in_use))
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "Ryzen Analog Stereo",
                    DeviceType::Speaker,
                    InterfaceType::BuiltIn,
                    false
                ),
                (
                    "Buds",
                    DeviceType::Headphones,
                    InterfaceType::Bluetooth,
                    true
                ),
                ("null", DeviceType::Unknown, InterfaceType::Unknown, false),
            ]
        );
        assert_eq!(
            outputs[1].format,
            Some(StreamSpec {
                sample_rate: 44100,
                channels: 2
            })
        );
        assert_eq!(outputs[2].format, None);
        assert_eq!(parse_pulse_sinks("[]", ""), None);
        assert_eq!(parse_pulse_sinks("nonsense", ""), None);
    }
}
