use ebur128::{EbuR128, Mode};
use serde::{Deserialize, Serialize};

use crate::audio_io::AudioBuffer;
use crate::dsp::apply_smooth_true_peak_limiter;
use crate::error::{AudioError, AudioResult};

const SILENCE_FLOOR_LUFS: f64 = -70.0;
const SILENCE_FLOOR_DBFS: f64 = -120.0;

/// Standard loudness normalization presets.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum LoudnessPreset {
    Podcast,
    Streaming,
    Broadcast,
    Acx,
    Custom(f64),
    Off,
}

impl LoudnessPreset {
    /// Returns the target integrated loudness in LUFS, or `None` when disabled.
    pub fn target_lufs(&self) -> Option<f64> {
        match self {
            LoudnessPreset::Podcast => Some(-16.0),
            LoudnessPreset::Streaming => Some(-14.0),
            LoudnessPreset::Broadcast => Some(-23.0),
            LoudnessPreset::Acx => Some(-20.0),
            LoudnessPreset::Custom(lufs) => Some(*lufs),
            LoudnessPreset::Off => None,
        }
    }
}

/// Comprehensive EBU R128 + RMS loudness and noise-floor statistics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoudnessStats {
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub loudness_range_lu: f64,
    pub rms_dbfs: f64,
    pub noise_floor_dbfs: f64,
}

/// Shifts a previously measured [`LoudnessStats`] snapshot by a linear gain in dB.
pub fn measure_loudness_fast_gain_adjusted(stats: &LoudnessStats, gain_db: f64) -> LoudnessStats {
    if !gain_db.is_finite() {
        return stats.clone();
    }
    LoudnessStats {
        integrated_lufs: (stats.integrated_lufs + gain_db).max(SILENCE_FLOOR_LUFS),
        true_peak_dbtp: (stats.true_peak_dbtp + gain_db).max(SILENCE_FLOOR_DBFS),
        loudness_range_lu: stats.loudness_range_lu,
        rms_dbfs: (stats.rms_dbfs + gain_db).max(SILENCE_FLOOR_DBFS),
        noise_floor_dbfs: (stats.noise_floor_dbfs + gain_db).max(SILENCE_FLOOR_DBFS),
    }
}

/// Returns a sanitized copy of `buf` only when non-finite samples are detected.
fn sanitize_if_needed(buf: &AudioBuffer) -> Option<AudioBuffer> {
    let num_frames = buf.num_frames();
    let has_non_finite = buf
        .channels
        .iter()
        .any(|ch| ch[..num_frames].iter().any(|s| !s.is_finite()));
    if !has_non_finite {
        return None;
    }
    let clean_channels = buf
        .channels
        .iter()
        .map(|ch| {
            ch[..num_frames]
                .iter()
                .map(|&s| if s.is_finite() { s } else { 0.0 })
                .collect()
        })
        .collect();
    Some(AudioBuffer::from_channels(buf.sample_rate, clean_channels))
}

/// Measures EBU R128 integrated loudness, true peak, LRA, global RMS, and noise floor.
pub fn measure_loudness(buf: &AudioBuffer) -> AudioResult<LoudnessStats> {
    buf.validate()?;
    let num_channels = buf.num_channels();
    let num_frames = buf.num_frames();
    if num_frames == 0 {
        return Ok(LoudnessStats {
            integrated_lufs: SILENCE_FLOOR_LUFS,
            true_peak_dbtp: SILENCE_FLOOR_DBFS,
            loudness_range_lu: 0.0,
            rms_dbfs: SILENCE_FLOOR_DBFS,
            noise_floor_dbfs: SILENCE_FLOOR_DBFS,
        });
    }

    let sanitized = sanitize_if_needed(buf);
    let working = sanitized.as_ref().unwrap_or(buf);

    let mut ebu = EbuR128::new(
        num_channels as u32,
        working.sample_rate,
        Mode::I | Mode::LRA | Mode::TRUE_PEAK,
    )
    .map_err(|e| AudioError::Loudness(format!("Failed to initialize EbuR128: {}", e)))?;

    let planar_refs: Vec<&[f32]> = working.channels.iter().map(|c| c.as_slice()).collect();
    ebu.add_frames_planar_f32(&planar_refs)
        .map_err(|e| AudioError::Loudness(format!("EbuR128 frame processing failed: {}", e)))?;

    let raw_lufs = ebu
        .loudness_global()
        .map_err(|e| AudioError::Loudness(format!("Failed to compute integrated LUFS: {}", e)))?;
    let integrated_lufs = if !raw_lufs.is_finite() || raw_lufs < SILENCE_FLOOR_LUFS {
        SILENCE_FLOOR_LUFS
    } else {
        raw_lufs
    };

    let mut max_true_peak_lin = 0.0_f64;
    for ch_idx in 0..num_channels {
        let tp = ebu
            .true_peak(ch_idx as u32)
            .map_err(|e| AudioError::Loudness(format!("Failed to read true peak: {}", e)))?;
        if tp.is_finite() && tp > max_true_peak_lin {
            max_true_peak_lin = tp;
        }
    }
    let true_peak_dbtp = linear_to_db(max_true_peak_lin, SILENCE_FLOOR_DBFS);

    let raw_lra = ebu
        .loudness_range()
        .map_err(|e| AudioError::Loudness(format!("Failed to compute LRA: {}", e)))?;
    let loudness_range_lu = if raw_lra.is_finite() && raw_lra >= 0.0 {
        raw_lra
    } else {
        0.0
    };

    let (rms_dbfs, noise_floor_dbfs) = compute_rms_and_noise_floor(working);

    Ok(LoudnessStats {
        integrated_lufs,
        true_peak_dbtp,
        loudness_range_lu,
        rms_dbfs,
        noise_floor_dbfs,
    })
}

fn linear_to_db(amp: f64, floor_db: f64) -> f64 {
    if amp <= 0.0 || !amp.is_finite() {
        floor_db
    } else {
        (20.0 * amp.log10()).max(floor_db)
    }
}

fn power_to_db(mean_sq: f64, floor_db: f64) -> f64 {
    if mean_sq <= 0.0 || !mean_sq.is_finite() {
        floor_db
    } else {
        (10.0 * mean_sq.log10()).max(floor_db)
    }
}

fn compute_rms_and_noise_floor(buf: &AudioBuffer) -> (f64, f64) {
    let num_channels = buf.num_channels();
    let num_frames = buf.num_frames();
    let mut total_sq = 0.0_f64;

    for ch in &buf.channels {
        for &s in &ch[..num_frames] {
            let v = s as f64;
            total_sq += v * v;
        }
    }

    let total_samples = (num_frames * num_channels) as f64;
    let rms_dbfs = power_to_db(total_sq / total_samples, SILENCE_FLOOR_DBFS);

    let win_frames = (buf.sample_rate as usize / 10).max(1);
    let mut window_dbs = Vec::new();
    let mut start = 0usize;
    while start < num_frames {
        let end = (start + win_frames).min(num_frames);
        let len = end - start;
        if len >= win_frames / 2 || window_dbs.is_empty() {
            let mut win_sq = 0.0_f64;
            for ch in &buf.channels {
                for &s in &ch[start..end] {
                    let v = s as f64;
                    win_sq += v * v;
                }
            }
            let win_mean_sq = win_sq / (len * num_channels) as f64;
            window_dbs.push(power_to_db(win_mean_sq, SILENCE_FLOOR_DBFS));
        }
        start = end;
    }

    let noise_floor_dbfs = if window_dbs.is_empty() {
        rms_dbfs
    } else {
        window_dbs.sort_by(|a, b| a.total_cmp(b));
        let p10_idx = ((window_dbs.len() as f64 * 0.10).floor() as usize).min(window_dbs.len() - 1);
        window_dbs[p10_idx]
    };

    (rms_dbfs, noise_floor_dbfs)
}

/// Normalizes audio to `target_lufs` using iterative linear gain + smooth lookahead
/// true-peak limiting (no static `tanh` waveshaping distortion).
///
/// For short clips (`< 400 ms`) where EBU R128 returns `<= -69.5 LUFS`, falls back to gated
/// RMS targeting so short clips normalize safely. Digital silence is returned untouched.
pub fn normalize_loudness(
    buf: &AudioBuffer,
    target_lufs: f64,
    max_true_peak_dbtp: f64,
) -> AudioResult<AudioBuffer> {
    if !target_lufs.is_finite() || !max_true_peak_dbtp.is_finite() {
        return Err(AudioError::Loudness(
            "target_lufs and max_true_peak_dbtp must be finite".to_string(),
        ));
    }
    buf.validate()?;

    if buf.num_frames() == 0 {
        return Ok(buf.clone());
    }

    let base_buf = sanitize_if_needed(buf).unwrap_or_else(|| buf.clone());
    let init_stats = measure_loudness(&base_buf)?;

    // Short clips (< 400 ms) have no valid EBU R128 integrated gating; use RMS fallback if audible.
    let use_rms_fallback = init_stats.integrated_lufs <= -69.5;
    let init_ref = if use_rms_fallback {
        init_stats.rms_dbfs
    } else {
        init_stats.integrated_lufs
    };

    if init_ref <= -69.5 {
        return Ok(base_buf);
    }

    let mut out = base_buf.clone();
    let sr = out.sample_rate as f64;
    let ceiling_f32 = max_true_peak_dbtp as f32;

    let mut cumulative_gain_db = (target_lufs - init_ref).clamp(-36.0, 36.0);
    for _iter in 0..3 {
        let gain = 10.0_f64.powf(cumulative_gain_db / 20.0) as f32;
        if !gain.is_finite() || gain <= 0.0 {
            return Ok(base_buf);
        }

        // Apply linear gain from the clean source buffer each pass so limiting never compounds.
        for (dst_ch, src_ch) in out.channels.iter_mut().zip(base_buf.channels.iter()) {
            for (d, &s) in dst_ch.iter_mut().zip(src_ch.iter()) {
                *d = s * gain;
            }
        }

        apply_smooth_true_peak_limiter(&mut out.channels, sr, ceiling_f32);

        let post = measure_loudness(&out)?;
        let measured = if use_rms_fallback {
            post.rms_dbfs
        } else {
            post.integrated_lufs
        };
        let err_lu = target_lufs - measured;
        if err_lu.abs() <= 0.25 {
            break;
        }
        let next_gain_db = (cumulative_gain_db + err_lu).clamp(-36.0, 36.0);
        if (next_gain_db - cumulative_gain_db).abs() < 0.05 {
            break;
        }
        cumulative_gain_db = next_gain_db;
    }

    // Final exact inter-sample true-peak safeguard using smooth limiter (zero hard clip steps).
    let final_stats = measure_loudness(&out)?;
    if final_stats.true_peak_dbtp > max_true_peak_dbtp {
        let safe_ceiling = (max_true_peak_dbtp - 0.05) as f32;
        apply_smooth_true_peak_limiter(&mut out.channels, sr, safe_ceiling);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_io::TARGET_SAMPLE_RATE;
    use std::f32::consts::PI;

    fn sine_buffer(freq_hz: f32, amp: f32, secs: f32, channels: usize) -> AudioBuffer {
        let frames = (TARGET_SAMPLE_RATE as f32 * secs) as usize;
        let mut mono = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            mono.push((2.0 * PI * freq_hz * t).sin() * amp);
        }
        AudioBuffer {
            sample_rate: TARGET_SAMPLE_RATE,
            channels: vec![mono; channels],
        }
    }

    #[test]
    fn measure_loudness_1khz_sine_and_non_finite_sanitization() {
        let mut buf = sine_buffer(1000.0, 0.25, 2.0, 2);
        buf.channels[0][50] = f32::NAN;
        buf.channels[1][100] = f32::INFINITY;
        let stats = measure_loudness(&buf).unwrap();

        assert!(stats.integrated_lufs.is_finite());
        assert!(stats.integrated_lufs > -25.0 && stats.integrated_lufs < -5.0);
        assert!((stats.rms_dbfs - (-15.05)).abs() < 0.2);
        assert!((stats.true_peak_dbtp - (-12.04)).abs() < 0.2);
    }

    #[test]
    fn normalize_loudness_to_minus_16_lufs() {
        let buf = sine_buffer(1000.0, 0.1, 2.0, 2);
        let normalized = normalize_loudness(&buf, -16.0, -1.5).unwrap();
        let stats = measure_loudness(&normalized).unwrap();

        assert!((stats.integrated_lufs - (-16.0)).abs() < 0.25);
        assert!(stats.true_peak_dbtp <= -1.5 + 0.02);
    }

    #[test]
    fn normalize_loudness_short_clip_uses_rms_fallback() {
        let buf = sine_buffer(1000.0, 0.05, 0.15, 1); // 150 ms (< 400 ms)
        let normalized = normalize_loudness(&buf, -16.0, -1.0).unwrap();
        let stats = measure_loudness(&normalized).unwrap();
        assert!((stats.rms_dbfs - (-16.0)).abs() < 0.5);
        assert!(stats.true_peak_dbtp <= -1.0 + 0.02);
    }

    #[test]
    fn normalize_loudness_enforces_true_peak_ceiling() {
        let buf = sine_buffer(1000.0, 0.4, 2.0, 2);
        let normalized = normalize_loudness(&buf, -1.0, -1.5).unwrap();
        let stats = measure_loudness(&normalized).unwrap();

        assert!(stats.true_peak_dbtp <= -1.5 + 0.05);
        assert!(stats.integrated_lufs.is_finite());
    }

    #[test]
    fn digital_silence_is_safe() {
        let buf = AudioBuffer::new(TARGET_SAMPLE_RATE, 2, TARGET_SAMPLE_RATE as usize);
        let stats = measure_loudness(&buf).unwrap();
        assert_eq!(stats.integrated_lufs, -70.0);
        let normalized = normalize_loudness(&buf, -16.0, -1.5).unwrap();
        assert_eq!(normalized.channels, buf.channels);
    }
}
