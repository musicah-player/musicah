//! Incremental EBU R128 loudness and sample-peak measurement.
//!
//! Used as the fallback normalization source when a track has no ReplayGain or
//! Opus R128 tags (for instance YouTube and SoundCloud streams). Measured values
//! are stored in the SQLite library so the track is normalized accurately from
//! the second play onwards.

use ebur128::{EbuR128, Mode};

use crate::types::{GainInfo, GainOrigin};

/// Incremental EBU R128 loudness and sample-peak meter for interleaved `f32` PCM.
pub struct LoudnessMeter {
    meter: EbuR128,
    channels: usize,
}

impl LoudnessMeter {
    /// Creates a new meter for the given sample rate and channel count (`>= 1`).
    pub fn new(sample_rate: u32, channels: u16) -> crate::Result<Self> {
        if sample_rate == 0 {
            return Err(crate::Error::Media(
                "ebur128: sample_rate must be > 0".into(),
            ));
        }
        if channels == 0 {
            return Err(crate::Error::Media("ebur128: channels must be > 0".into()));
        }
        let meter = EbuR128::new(
            u32::from(channels),
            sample_rate,
            Mode::I | Mode::SAMPLE_PEAK,
        )
        .map_err(|err| crate::Error::Media(format!("ebur128: {err}")))?;
        Ok(Self {
            meter,
            channels: usize::from(channels),
        })
    }

    /// Feeds interleaved `f32` samples. Any trailing partial frame is ignored
    /// safely without panicking.
    pub fn add_frames(&mut self, interleaved: &[f32]) -> crate::Result<()> {
        let usable = (interleaved.len() / self.channels) * self.channels;
        if usable == 0 {
            return Ok(());
        }
        self.meter
            .add_frames_f32(&interleaved[..usable])
            .map_err(|err| crate::Error::Media(format!("ebur128: {err}")))
    }

    /// Finalizes measurement and returns a canonical [`GainInfo`].
    ///
    /// Returns [`GainInfo::default()`] (`GainOrigin::Unknown`) when the audio
    /// was pure silence or too short for a finite integrated loudness reading.
    pub fn finish(&self) -> crate::Result<GainInfo> {
        let lufs = self
            .meter
            .loudness_global()
            .map_err(|err| crate::Error::Media(format!("ebur128: {err}")))?;
        if !lufs.is_finite() {
            return Ok(GainInfo::default());
        }

        let mut max_peak = 0.0_f64;
        for ch in 0..self.channels {
            let peak = self
                .meter
                .sample_peak(ch as u32)
                .map_err(|err| crate::Error::Media(format!("ebur128: {err}")))?;
            if peak.is_finite() && peak > max_peak {
                max_peak = peak;
            }
        }
        let track_peak = (max_peak > 0.0).then_some(max_peak as f32);

        Ok(GainInfo {
            track_lufs: Some(lufs as f32),
            track_peak,
            origin: GainOrigin::Measured,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn measure_interleaved(
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
    ) -> crate::Result<GainInfo> {
        let mut meter = LoudnessMeter::new(sample_rate, channels)?;
        meter.add_frames(samples)?;
        meter.finish()
    }

    fn stereo_sine(sample_rate: u32, seconds: usize, amplitude: f32) -> Vec<f32> {
        let frames = sample_rate as usize * seconds;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = amplitude * (TAU * 1000.0 * i as f32 / sample_rate as f32).sin();
            out.push(s);
            out.push(s);
        }
        out
    }

    #[test]
    fn measures_loudness_delta_and_peak_accurately() {
        let loud = measure_interleaved(&stereo_sine(48_000, 3, 0.5), 48_000, 2).unwrap();
        let quiet = measure_interleaved(&stereo_sine(48_000, 3, 0.1), 48_000, 2).unwrap();

        assert_eq!(loud.origin, GainOrigin::Measured);
        assert_eq!(quiet.origin, GainOrigin::Measured);

        let delta = loud.track_lufs.unwrap() - quiet.track_lufs.unwrap();
        let expected_delta = 20.0 * (0.5_f32 / 0.1_f32).log10();
        assert!(
            (delta - expected_delta).abs() < 0.2,
            "LUFS delta {delta} != {expected_delta}"
        );
        assert!((loud.track_peak.unwrap() - 0.5).abs() < 0.005);
        assert!((quiet.track_peak.unwrap() - 0.1).abs() < 0.005);
    }

    #[test]
    fn silence_returns_unknown_without_non_finite_values() {
        let samples = vec![0.0_f32; 48_000 * 2 * 3];
        let gain = measure_interleaved(&samples, 48_000, 2).unwrap();
        assert_eq!(gain, GainInfo::default());
    }

    #[test]
    fn chunked_feeding_matches_single_shot() {
        let samples = stereo_sine(48_000, 3, 0.35);
        let direct = measure_interleaved(&samples, 48_000, 2).unwrap();

        let mut meter = LoudnessMeter::new(48_000, 2).unwrap();
        for chunk in samples.chunks(512 * 2) {
            meter.add_frames(chunk).unwrap();
        }
        let chunked = meter.finish().unwrap();

        assert_eq!(chunked.origin, GainOrigin::Measured);
        assert!((chunked.track_lufs.unwrap() - direct.track_lufs.unwrap()).abs() < 1e-4);
        assert!((chunked.track_peak.unwrap() - direct.track_peak.unwrap()).abs() < 1e-5);
    }

    #[test]
    fn invalid_parameters_return_error() {
        assert!(matches!(
            LoudnessMeter::new(0, 2),
            Err(crate::Error::Media(_))
        ));
        assert!(matches!(
            LoudnessMeter::new(48_000, 0),
            Err(crate::Error::Media(_))
        ));
    }
}
