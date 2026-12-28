//! The real-time render step: ring → volume/pause ramp → output buffer.
//!
//! Runs inside the audio callback: no allocation, no locks, no blocking.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::ring::SampleReader;

/// Length of the volume/pause ramp, in seconds (avoids clicks).
const RAMP_SECONDS: f32 = 0.010;

/// Real-time linear stereo RMS and peak levels published by the audio callback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioMeters {
    pub left_rms: f32,
    pub right_rms: f32,
    pub peak: f32,
}

/// Controls changed by the engine and read by the callback, plus lock-free
/// audio level meters written by the callback for the UI.
#[derive(Debug)]
pub struct Controls {
    /// Linear volume as `f32` bits.
    volume: AtomicU32,
    paused: AtomicBool,
    meter_left: AtomicU32,
    meter_right: AtomicU32,
    meter_peak: AtomicU32,
}

impl Default for Controls {
    fn default() -> Self {
        Controls {
            volume: AtomicU32::new(1.0f32.to_bits()),
            paused: AtomicBool::new(false),
            meter_left: AtomicU32::new(0.0f32.to_bits()),
            meter_right: AtomicU32::new(0.0f32.to_bits()),
            meter_peak: AtomicU32::new(0.0f32.to_bits()),
        }
    }
}

impl Controls {
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }

    /// Sets the linear volume, clamped to `0.0..=1.0`.
    pub fn set_volume(&self, volume: f32) {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn meters(&self) -> AudioMeters {
        AudioMeters {
            left_rms: f32::from_bits(self.meter_left.load(Ordering::Relaxed)),
            right_rms: f32::from_bits(self.meter_right.load(Ordering::Relaxed)),
            peak: f32::from_bits(self.meter_peak.load(Ordering::Relaxed)),
        }
    }

    fn set_meters(&self, left_rms: f32, right_rms: f32, peak: f32) {
        self.meter_left.store(left_rms.to_bits(), Ordering::Relaxed);
        self.meter_right
            .store(right_rms.to_bits(), Ordering::Relaxed);
        self.meter_peak.store(peak.to_bits(), Ordering::Relaxed);
    }
}

/// Fills output buffers from the ring.
pub struct Renderer {
    reader: SampleReader,
    controls: Arc<Controls>,
    channels: usize,
    /// Current gain of the ramp (0 when fully paused).
    gain: f32,
    /// Maximum gain change per frame.
    step: f32,
}

impl Renderer {
    pub fn new(reader: SampleReader, controls: Arc<Controls>, sample_rate: u32) -> Self {
        let channels = reader.channels();
        let step = 1.0 / (RAMP_SECONDS * sample_rate as f32).max(1.0);
        // Start silent so the first samples fade in.
        Renderer {
            reader,
            controls,
            channels,
            gain: 0.0,
            step,
        }
    }

    /// Fills `out` (interleaved, whole frames). Returns the number of frames
    /// taken from the ring; the rest of `out` is silence.
    pub fn render(&mut self, out: &mut [f32]) -> usize {
        let paused = self.controls.paused();
        if paused && self.gain == 0.0 {
            // Keep the ring clean of stale samples so seeks while paused land.
            let _ = self.reader.discard_stale();
            out.fill(0.0);
            self.controls.set_meters(0.0, 0.0, 0.0);
            return 0;
        }
        let target = if paused { 0.0 } else { self.controls.volume() };
        // Drop stale samples first: a flush resets priming, and the new audio
        // (seek, next track) fades in instead of starting with a click.
        if self.reader.discard_stale() {
            self.gain = 0.0;
        }
        let was_primed = self.reader.primed();
        let n = self.reader.read(out);
        self.apply_gain(&mut out[..n], target);
        out[n..].fill(0.0);
        self.publish_meters(&out[..n]);

        if n < out.len() && was_primed && !paused && !self.reader.shared().end_of_input() {
            self.reader
                .shared()
                .underruns
                .fetch_add(1, Ordering::Relaxed);
        }
        n / self.channels
    }

    /// True if a full buffer of `frames` can be rendered without running dry.
    /// Used by offline outputs; real-time outputs just call [`Self::render`].
    pub fn ready(&self, frames: usize) -> bool {
        self.controls.paused()
            || self.reader.shared().end_of_input()
            || self.reader.available() >= frames * self.channels
    }

    fn apply_gain(&mut self, samples: &mut [f32], target: f32) {
        if self.gain == target {
            // Exact unity is left untouched (bit-transparent path).
            if target != 1.0 {
                for s in samples.iter_mut() {
                    *s *= target;
                }
            }
            return;
        }
        for frame in samples.chunks_exact_mut(self.channels) {
            if self.gain < target {
                self.gain = (self.gain + self.step).min(target);
            } else if self.gain > target {
                self.gain = (self.gain - self.step).max(target);
            }
            for s in frame {
                *s *= self.gain;
            }
        }
    }

    fn publish_meters(&self, samples: &[f32]) {
        if samples.is_empty() || self.channels == 0 {
            self.controls.set_meters(0.0, 0.0, 0.0);
            return;
        }
        let frames = samples.len() / self.channels;
        if frames == 0 {
            self.controls.set_meters(0.0, 0.0, 0.0);
            return;
        }
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        let mut peak = 0.0f32;
        if self.channels == 1 {
            for &s in samples {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                sum_l += s * s;
            }
            let rms = (sum_l / frames as f32).sqrt();
            self.controls.set_meters(rms, rms, peak);
        } else {
            for frame in samples.chunks_exact(self.channels) {
                let l = frame[0];
                let r = frame[1];
                sum_l += l * l;
                sum_r += r * r;
                for &s in frame {
                    let a = s.abs();
                    if a > peak {
                        peak = a;
                    }
                }
            }
            let inv = 1.0 / frames as f32;
            self.controls
                .set_meters((sum_l * inv).sqrt(), (sum_r * inv).sqrt(), peak);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ring::ring;
    use super::*;

    const RATE: u32 = 1000; // 10 ms ramp = 10 frames

    fn setup() -> (
        super::super::ring::SampleWriter,
        Renderer,
        Arc<super::super::ring::RingShared>,
        Arc<Controls>,
    ) {
        let (w, r, shared) = ring(64, 1);
        let controls = Arc::new(Controls::default());
        (
            w,
            Renderer::new(r, controls.clone(), RATE),
            shared,
            controls,
        )
    }

    #[test]
    fn fades_in_then_is_bit_transparent() {
        let (mut w, mut rend, _, _) = setup();
        w.write(&[0.5; 40]);
        let mut out = [0.0; 20];
        assert_eq!(rend.render(&mut out), 20);
        assert!(out[0] > 0.0 && out[0] < 0.5, "first frame is ramped");
        assert_eq!(out[19], 0.5, "ramp done after 10 frames");
        rend.render(&mut out);
        assert!(out.iter().all(|s| *s == 0.5));
        let m = rend.controls.meters();
        assert!((m.left_rms - 0.5).abs() < 1e-4);
        assert!((m.right_rms - 0.5).abs() < 1e-4);
        assert!((m.peak - 0.5).abs() < 1e-4);
    }

    #[test]
    fn no_false_underruns() {
        let (mut w, mut rend, shared, _) = setup();
        let mut out = [0.0; 8];
        // Not primed yet: empty ring is not an underrun.
        rend.render(&mut out);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), 0);
        w.write(&[0.1; 8]);
        rend.render(&mut out);
        // Primed and dry: real underrun.
        rend.render(&mut out);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), 1);
        // After a flush that dropped samples: not an underrun until new data.
        w.write(&[0.1; 8]);
        w.flush();
        rend.render(&mut out);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), 1);
        // End of input: not an underrun either.
        w.write(&[0.1; 4]);
        w.set_end_of_input(true);
        rend.render(&mut out);
        rend.render(&mut out);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn pause_fades_out_and_stops_consuming() {
        let (mut w, mut rend, shared, controls) = setup();
        w.write(&[1.0; 60]);
        let mut out = [0.0; 20];
        rend.render(&mut out);
        controls.set_paused(true);
        rend.render(&mut out);
        assert_eq!(out[19], 0.0, "faded out within the buffer");
        let read = shared.read_total();
        rend.render(&mut out);
        assert_eq!(shared.read_total(), read, "paused: nothing consumed");
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn flush_while_playing_fades_new_audio_in() {
        let (mut w, mut rend, _, _) = setup();
        w.write(&[1.0; 20]);
        let mut out = [0.0; 20];
        rend.render(&mut out);
        rend.render(&mut out);
        w.write(&[1.0; 20]);
        w.flush();
        w.write(&[1.0; 20]);
        rend.render(&mut out);
        assert!(out[0] < 0.2, "restarts from silence: {}", out[0]);
        assert_eq!(out[19], 1.0);
    }

    #[test]
    fn seek_while_paused_discards_stale() {
        let (mut w, mut rend, shared, controls) = setup();
        controls.set_paused(true);
        rend.gain = 0.0;
        w.write(&[1.0; 30]);
        w.flush();
        let mut out = [0.0; 8];
        rend.render(&mut out);
        assert_eq!(shared.read_total(), 30);
    }
}
