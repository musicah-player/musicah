//! Loudness normalization: canonical conversions and per-track gain.
//!
//! References:
//! - ReplayGain 2.0: gains are relative to a reference of -18 LUFS
//!   (<https://wiki.hydrogenaud.io/index.php?title=ReplayGain_2.0_specification>).
//! - Opus `R128_TRACK_GAIN` (RFC 7845 §5.2.1): Q7.8 fixed point dB, relative
//!   to -23 LUFS (EBU R128).

use serde::Deserialize;

use crate::types::GainInfo;

/// Reference loudness of ReplayGain 2.0 gains.
pub const REPLAYGAIN_REFERENCE_LUFS: f32 = -18.0;
/// Reference loudness of Opus R128 gains.
pub const R128_REFERENCE_LUFS: f32 = -23.0;

/// User-facing normalization settings.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Normalization {
    pub enabled: bool,
    /// Loudness every track is brought to, in LUFS.
    pub target_lufs: f32,
    /// Upper bound for positive gain, in dB (quiet tracks are not boosted more).
    pub max_boost_db: f32,
}

impl Default for Normalization {
    fn default() -> Self {
        Normalization {
            enabled: true,
            target_lufs: -14.0,
            max_boost_db: 6.0,
        }
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn linear_to_db(linear: f32) -> f32 {
    20.0 * linear.log10()
}

/// Integrated loudness from a ReplayGain 2.0 track gain in dB.
pub fn lufs_from_replaygain(gain_db: f32) -> f32 {
    REPLAYGAIN_REFERENCE_LUFS - gain_db
}

/// Integrated loudness from an Opus `R128_TRACK_GAIN` value (Q7.8 dB).
pub fn lufs_from_r128_q78(gain_q78: i16) -> f32 {
    R128_REFERENCE_LUFS - f32::from(gain_q78) / 256.0
}

/// Parses a ReplayGain tag value such as `-6.54 dB`, `+1.2 dB` or `-6.54`.
pub fn parse_replaygain_db(value: &str) -> Option<f32> {
    let v = value.trim();
    let v = v
        .strip_suffix("dB")
        .or_else(|| v.strip_suffix("db"))
        .unwrap_or(v)
        .trim();
    let v = v.strip_prefix('+').unwrap_or(v);
    v.parse::<f32>().ok().filter(|g| g.is_finite())
}

/// Linear gain to apply to a track, or exactly `1.0` when there is nothing to do.
///
/// The gain never pushes the known sample peak above full scale, so no limiter
/// is needed.
pub fn track_gain(info: &GainInfo, norm: &Normalization) -> f32 {
    if !norm.enabled {
        return 1.0;
    }
    let Some(lufs) = info.track_lufs else {
        return 1.0;
    };
    let gain_db = (norm.target_lufs - lufs).min(norm.max_boost_db);
    let mut gain = db_to_linear(gain_db);
    if let Some(peak) = info.track_peak.filter(|p| *p > 0.0) {
        gain = gain.min(1.0 / peak);
    }
    gain
}

/// Multiplies samples by `gain`, skipping the work when it is exactly `1.0`.
pub fn apply(samples: &mut [f32], gain: f32) {
    if gain != 1.0 {
        for s in samples {
            *s *= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::GainOrigin;

    fn info(lufs: f32, peak: Option<f32>) -> GainInfo {
        GainInfo {
            track_lufs: Some(lufs),
            track_peak: peak,
            origin: GainOrigin::ReplayGain,
        }
    }

    #[test]
    fn conversions() {
        assert_eq!(lufs_from_replaygain(-6.0), -12.0);
        assert_eq!(lufs_from_r128_q78(-256 * 5), -18.0);
        assert_eq!(parse_replaygain_db("-6.54 dB"), Some(-6.54));
        assert_eq!(parse_replaygain_db(" +1.25 dB "), Some(1.25));
        assert_eq!(parse_replaygain_db("3"), Some(3.0));
        assert_eq!(parse_replaygain_db("loud"), None);
        assert!((linear_to_db(db_to_linear(-3.0)) + 3.0).abs() < 1e-5);
    }

    #[test]
    fn loud_track_is_attenuated() {
        let g = track_gain(&info(-8.0, None), &Normalization::default());
        assert!((linear_to_db(g) + 6.0).abs() < 1e-4);
    }

    #[test]
    fn boost_is_capped_and_peak_safe() {
        let norm = Normalization::default();
        // -30 LUFS would need +16 dB: capped at +6 dB.
        let g = track_gain(&info(-30.0, None), &norm);
        assert!((linear_to_db(g) - 6.0).abs() < 1e-4);
        // Peak at 0.8 allows at most 1/0.8.
        let g = track_gain(&info(-30.0, Some(0.8)), &norm);
        assert!((g - 1.25).abs() < 1e-6);
    }

    #[test]
    fn disabled_or_unknown_is_exact_unity() {
        let off = Normalization {
            enabled: false,
            ..Normalization::default()
        };
        assert_eq!(track_gain(&info(-8.0, None), &off), 1.0);
        assert_eq!(
            track_gain(&GainInfo::default(), &Normalization::default()),
            1.0
        );
    }
}
