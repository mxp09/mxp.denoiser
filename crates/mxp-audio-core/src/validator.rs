//! Before/After acoustic and loudness compliance validation against ACX, Podcast, YouTube, and Broadcast standards.

use serde::{Deserialize, Serialize};

use crate::loudness::LoudnessStats;

/// Industry loudness and noise-floor delivery standards.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ValidationStandard {
    Acx,
    Podcast,
    YouTube,
    Broadcast,
}

/// Individual compliance check result within a [`BeforeAfterReport`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetricCheck {
    pub name: String,
    pub value: String,
    pub requirement: String,
    pub passed: bool,
}

/// Comprehensive before/after comparison and standard-compliance report.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BeforeAfterReport {
    pub before: LoudnessStats,
    pub after: LoudnessStats,
    pub noise_reduction_db: f64,
    pub standard: ValidationStandard,
    pub overall_pass: bool,
    pub checks: Vec<MetricCheck>,
}

/// Validates `after` loudness and noise statistics against `standard`, computing
/// noise-floor reduction relative to `before` (convenience wrapper with `None`).
pub fn validate_before_after(
    before: &LoudnessStats,
    after: &LoudnessStats,
    standard: ValidationStandard,
) -> BeforeAfterReport {
    validate_before_after_with_nr(before, after, standard, None)
}

/// Validates `after` loudness and noise statistics against `standard`.
///
/// When `measured_denoise_nr_db` is supplied (e.g. measured directly after denoising before
/// auto-trim/normalization), it is reported as `noise_reduction_db` for accuracy.
pub fn validate_before_after_with_nr(
    before: &LoudnessStats,
    after: &LoudnessStats,
    standard: ValidationStandard,
    measured_denoise_nr_db: Option<f64>,
) -> BeforeAfterReport {
    let noise_reduction_db = measured_denoise_nr_db
        .filter(|v| v.is_finite())
        .unwrap_or_else(|| {
            if before.noise_floor_dbfs.is_finite() && after.noise_floor_dbfs.is_finite() {
                before.noise_floor_dbfs - after.noise_floor_dbfs
            } else {
                0.0
            }
        });

    let checks = match standard {
        ValidationStandard::Acx => vec![
            check_range(
                "RMS Level",
                after.rms_dbfs,
                "dBFS",
                -23.0,
                -18.0,
                "-23.0 to -18.0 dBFS",
            ),
            check_max(
                "True Peak",
                after.true_peak_dbtp,
                "dBTP",
                -3.0,
                "<= -3.0 dBTP",
            ),
            check_max(
                "Noise Floor",
                after.noise_floor_dbfs,
                "dBFS",
                -60.0,
                "<= -60.0 dBFS",
            ),
        ],
        ValidationStandard::Podcast => vec![
            check_range(
                "Integrated Loudness",
                after.integrated_lufs,
                "LUFS",
                -17.0,
                -15.0,
                "-17.0 to -15.0 LUFS (target -16)",
            ),
            check_max(
                "True Peak",
                after.true_peak_dbtp,
                "dBTP",
                -1.0,
                "<= -1.0 dBTP",
            ),
            check_max(
                "Loudness Range (LRA)",
                after.loudness_range_lu,
                "LU",
                15.0,
                "<= 15.0 LU",
            ),
        ],
        ValidationStandard::YouTube => vec![
            check_range(
                "Integrated Loudness",
                after.integrated_lufs,
                "LUFS",
                -15.5,
                -13.0,
                "-15.5 to -13.0 LUFS (target -14)",
            ),
            check_max(
                "True Peak",
                after.true_peak_dbtp,
                "dBTP",
                -1.0,
                "<= -1.0 dBTP",
            ),
        ],
        ValidationStandard::Broadcast => vec![
            check_range(
                "Integrated Loudness",
                after.integrated_lufs,
                "LUFS",
                -24.0,
                -22.0,
                "-24.0 to -22.0 LUFS (target -23)",
            ),
            check_max(
                "True Peak",
                after.true_peak_dbtp,
                "dBTP",
                -1.0,
                "<= -1.0 dBTP",
            ),
            check_max(
                "Loudness Range (LRA)",
                after.loudness_range_lu,
                "LU",
                15.0,
                "<= 15.0 LU",
            ),
        ],
    };

    let overall_pass = checks.iter().all(|c| c.passed);

    BeforeAfterReport {
        before: before.clone(),
        after: after.clone(),
        noise_reduction_db,
        standard,
        overall_pass,
        checks,
    }
}

fn check_range(
    name: &str,
    val: f64,
    unit: &str,
    min: f64,
    max: f64,
    requirement: &str,
) -> MetricCheck {
    let passed = val.is_finite() && (min..=max).contains(&val);
    MetricCheck {
        name: name.to_string(),
        value: format!("{val:.2} {unit}"),
        requirement: requirement.to_string(),
        passed,
    }
}

fn check_max(name: &str, val: f64, unit: &str, max: f64, requirement: &str) -> MetricCheck {
    let passed = val.is_finite() && val <= max;
    MetricCheck {
        name: name.to_string(),
        value: format!("{val:.2} {unit}"),
        requirement: requirement.to_string(),
        passed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(lufs: f64, tp: f64, lra: f64, rms: f64, noise: f64) -> LoudnessStats {
        LoudnessStats {
            integrated_lufs: lufs,
            true_peak_dbtp: tp,
            loudness_range_lu: lra,
            rms_dbfs: rms,
            noise_floor_dbfs: noise,
        }
    }

    #[test]
    fn acx_validation_passes_compliant_stats_and_computes_noise_reduction() {
        let before = stats(-24.0, -2.0, 6.0, -25.0, -42.0);
        let after = stats(-20.0, -3.5, 4.5, -20.5, -66.0);

        let report = validate_before_after(&before, &after, ValidationStandard::Acx);
        assert!(report.overall_pass);
        assert!((report.noise_reduction_db - 24.0).abs() < 1e-6);

        let override_report =
            validate_before_after_with_nr(&before, &after, ValidationStandard::Acx, Some(18.5));
        assert!((override_report.noise_reduction_db - 18.5).abs() < 1e-6);
    }

    #[test]
    fn podcast_youtube_broadcast_standards() {
        let before = stats(-22.0, -3.0, 8.0, -24.0, -48.0);
        let pod = stats(-16.0, -1.2, 6.0, -19.0, -68.0);
        assert!(validate_before_after(&before, &pod, ValidationStandard::Podcast).overall_pass);

        let yt = stats(-14.0, -1.0, 5.0, -16.5, -70.0);
        assert!(validate_before_after(&before, &yt, ValidationStandard::YouTube).overall_pass);

        let ebu = stats(-23.0, -1.5, 7.0, -25.0, -70.0);
        assert!(validate_before_after(&before, &ebu, ValidationStandard::Broadcast).overall_pass);
    }
}
