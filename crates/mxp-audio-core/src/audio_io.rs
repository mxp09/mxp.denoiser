use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hound::{SampleFormat as HoundSampleFormat, WavReader, WavSpec, WavWriter};
use mxp_common::binaries::atomic_replace;
use mxp_common::proc::{self, Cancel};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use uuid::Uuid;

use crate::error::{AudioError, AudioResult};

/// Internal processing sample rate for the MXP-DENOISER-V2 DSP pipeline.
pub const TARGET_SAMPLE_RATE: u32 = 48_000;

/// Supported audio file extensions (lowercase, without leading dot).
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "flac", "m4a", "aac", "ogg", "opus", "wma", "aiff", "aif", "alac", "mka", "amr",
    "ac3",
];

/// Supported video container extensions requiring FFmpeg demuxing/remuxing.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "avi", "webm", "flv", "wmv", "m4v", "ts", "mts", "m2ts", "mpg", "mpeg",
    "3gp", "ogv",
];

/// Default MP3 export bitrate in kbps.
pub const DEFAULT_MP3_BITRATE_KBPS: u32 = 320;

/// Supported audio export formats.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    #[serde(alias = "Wav")]
    Wav16,
    Wav24,
    Wav32f,
    Flac,
    Mp3,
    M4a,
    Opus,
    Ogg,
}

impl ExportFormat {
    /// Returns the lowercase file extension (without leading dot) for this export format.
    pub fn extension(&self) -> &'static str {
        match self {
            ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Wav32f => "wav",
            ExportFormat::Flac => "flac",
            ExportFormat::Mp3 => "mp3",
            ExportFormat::M4a => "m4a",
            ExportFormat::Opus => "opus",
            ExportFormat::Ogg => "ogg",
        }
    }

    /// Returns `true` if encoding this format requires an external FFmpeg binary.
    pub fn requires_ffmpeg(&self) -> bool {
        !matches!(
            self,
            ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Wav32f
        )
    }
}

/// Metadata describing an individual audio track inside a media container.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioTrackInfo {
    /// Zero-based index among audio streams (`0:a:<index>`).
    pub index: usize,
    /// Global stream index in the container (`0:<stream_index>`).
    pub stream_index: usize,
    /// Codec short name (e.g. `"aac"`, `"pcm_s16le"`, `"opus"`).
    pub codec: String,
    /// Number of audio channels.
    pub channels: u16,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Optional ISO language tag.
    pub language: Option<String>,
    /// Optional human-readable track title.
    pub title: Option<String>,
}

/// Probe result describing a media file's container, duration, and audio tracks.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaProbeInfo {
    pub is_video: bool,
    pub duration_secs: f64,
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub container: String,
}

/// Internal subtitle stream info used during MP4/MOV/MKV remuxing.
#[derive(Clone, Debug)]
struct SubtitleStreamInfo {
    stream_index: usize,
    codec: String,
}

/// Planar `f32` audio buffer with samples nominally in `[-1.0, 1.0]`.
#[derive(Clone, Debug)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    /// Allocates a zero-filled planar audio buffer.
    pub fn new(sample_rate: u32, num_channels: usize, num_frames: usize) -> Self {
        Self {
            sample_rate,
            channels: vec![vec![0.0_f32; num_frames]; num_channels],
        }
    }

    /// Wraps existing planar channel vectors into an `AudioBuffer`.
    pub fn from_channels(sample_rate: u32, channels: Vec<Vec<f32>>) -> Self {
        Self {
            sample_rate,
            channels,
        }
    }

    /// Validates that `sample_rate > 0`, at least one channel exists, and all channels have equal length.
    pub fn validate(&self) -> AudioResult<()> {
        if self.sample_rate == 0 {
            return Err(AudioError::InvalidInput(
                "La frecuencia de muestreo del buffer debe ser mayor que cero".to_string(),
            ));
        }
        if self.channels.is_empty() {
            return Err(AudioError::InvalidInput(
                "El buffer de audio debe tener al menos un canal".to_string(),
            ));
        }
        let expected = self.channels[0].len();
        for (idx, ch) in self.channels.iter().enumerate().skip(1) {
            if ch.len() != expected {
                return Err(AudioError::InvalidInput(format!(
                    "Los canales del buffer no coinciden: canal 0 tiene {} muestras, canal {} tiene {}",
                    expected,
                    idx,
                    ch.len()
                )));
            }
        }
        Ok(())
    }

    /// De-interleaves an interleaved `f32` slice into a planar `AudioBuffer`.
    pub fn from_interleaved(
        sample_rate: u32,
        num_channels: usize,
        data: &[f32],
    ) -> AudioResult<Self> {
        if num_channels == 0 {
            return Err(AudioError::InvalidInput(
                "Channel count must be greater than zero".to_string(),
            ));
        }
        if !data.len().is_multiple_of(num_channels) {
            return Err(AudioError::InvalidInput(format!(
                "Interleaved sample length {} is not divisible by {} channels",
                data.len(),
                num_channels
            )));
        }
        let num_frames = data.len() / num_channels;
        let mut channels = vec![Vec::with_capacity(num_frames); num_channels];
        for frame in data.chunks_exact(num_channels) {
            for (ch, &sample) in frame.iter().enumerate() {
                channels[ch].push(sample);
            }
        }
        Ok(Self {
            sample_rate,
            channels,
        })
    }

    /// Interleaves all planar channels into a single `Vec<f32>`.
    pub fn to_interleaved(&self) -> Vec<f32> {
        let num_channels = self.num_channels();
        let num_frames = self.num_frames();
        if num_channels == 0 || num_frames == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(num_channels * num_frames);
        for frame_idx in 0..num_frames {
            for ch in &self.channels {
                out.push(ch[frame_idx]);
            }
        }
        out
    }

    /// Number of sample frames shared by all channels (safe minimum across ragged channels).
    pub fn num_frames(&self) -> usize {
        self.channels.iter().map(Vec::len).min().unwrap_or(0)
    }

    /// Number of audio channels.
    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    /// Total duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.num_frames() as f64 / self.sample_rate as f64
        }
    }

    /// Downmixes all channels to mono by arithmetic mean.
    pub fn to_mono(&self) -> Vec<f32> {
        let num_channels = self.num_channels();
        let num_frames = self.num_frames();
        if num_channels == 0 || num_frames == 0 {
            return Vec::new();
        }
        if num_channels == 1 {
            return self.channels[0][..num_frames].to_vec();
        }
        let inv = 1.0_f32 / num_channels as f32;
        let mut mono = vec![0.0_f32; num_frames];
        for ch in &self.channels {
            for (dst, &src) in mono.iter_mut().zip(ch[..num_frames].iter()) {
                *dst += src * inv;
            }
        }
        mono
    }
}

/// Counts clipped samples (`|x| >= 0.999`) and computes the maximum absolute per-channel DC offset.
pub fn count_clipping_and_dc(buf: &AudioBuffer) -> (usize, f32) {
    let mut clipped = 0usize;
    let mut max_dc = 0.0_f32;
    let num_frames = buf.num_frames();
    if num_frames == 0 || buf.channels.is_empty() {
        return (0, 0.0);
    }

    for ch in &buf.channels {
        let mut sum = 0.0_f64;
        for &s in &ch[..num_frames] {
            if s.is_finite() {
                if s.abs() >= 0.999 {
                    clipped += 1;
                }
                sum += s as f64;
            }
        }
        let dc = (sum / num_frames as f64).abs() as f32;
        if dc > max_dc {
            max_dc = dc;
        }
    }

    (clipped, max_dc)
}

/// RAII guard that removes a temporary file when dropped.
struct TempFileGuard(PathBuf);

impl TempFileGuard {
    fn temp_path(ext: &str) -> PathBuf {
        std::env::temp_dir().join(format!("mxp_denoiser_{}.{}", Uuid::new_v4(), ext))
    }

    fn arm(path: PathBuf) -> Self {
        Self(path)
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Executes an external command via `mxp_common::proc::run`, bridging an optional `AtomicBool`
/// cancellation flag to the Windows Job Object killer.
fn run_proc_checked(
    cmd: &mut Command,
    tool_name: &str,
    cancel_flag: Option<&AtomicBool>,
    capture_lines: bool,
) -> AudioResult<String> {
    if let Some(flag) = cancel_flag
        && flag.load(Ordering::Relaxed)
    {
        return Err(AudioError::Cancelled);
    }

    let cancel_token = Cancel::default();
    let done = Arc::new(AtomicBool::new(false));
    let watcher = if let Some(flag) = cancel_flag {
        // Clone cancellation handle via a lightweight poll loop if flag is provided as ref.
        // We scope the thread join strictly before returning so borrowing `flag` is safe.
        Some((flag, cancel_token.clone(), Arc::clone(&done)))
    } else {
        None
    };

    let mut captured = Vec::<String>::new();
    let result = std::thread::scope(|scope| {
        let _poll_handle = watcher.map(|(flag, token, done_flag)| {
            scope.spawn(move || {
                while !done_flag.load(Ordering::Relaxed) {
                    if flag.load(Ordering::Relaxed) {
                        token.cancel();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            })
        });

        let run_res = proc::run(cmd, &cancel_token, &mut |line| {
            if capture_lines {
                captured.push(line.to_string());
                true
            } else {
                false
            }
        });
        done.store(true, Ordering::Relaxed);
        run_res
    });

    let exit = match result {
        Ok(exit) => exit,
        Err(msg) if msg == proc::CANCELLED => return Err(AudioError::Cancelled),
        Err(msg) => {
            return Err(AudioError::Ffmpeg(format!(
                "No se pudo ejecutar {tool_name}: {msg}"
            )));
        }
    };

    if !exit.ok {
        let detail = if !exit.tail.is_empty() {
            exit.tail.join(" | ")
        } else if !captured.is_empty() {
            let start = captured.len().saturating_sub(8);
            captured[start..].join(" | ")
        } else {
            format!("código {:?}", exit.code)
        };
        return Err(AudioError::Ffmpeg(format!(
            "{tool_name} terminó con error: {detail}"
        )));
    }

    Ok(captured.join("\n"))
}

/// Returns `true` if `path` has a recognized video container extension.
pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            VIDEO_EXTENSIONS.iter().any(|&v| v == lower)
        })
        .unwrap_or(false)
}

/// Returns `true` if `path` has a recognized audio file extension.
pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            AUDIO_EXTENSIONS.iter().any(|&a| a == lower)
        })
        .unwrap_or(false)
}

/// Probes container metadata and audio tracks using `ffprobe` when available,
/// falling back to Symphonia + extension heuristics for audio files.
pub fn probe_media(path: &Path, ffprobe_bin: Option<&Path>) -> AudioResult<MediaProbeInfo> {
    if !path.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El archivo multimedia no existe: {}",
            path.display()
        )));
    }

    if let Some(ffprobe) = ffprobe_bin
        && let Ok((info, _subs)) = probe_with_ffprobe_full(path, ffprobe)
    {
        return Ok(info);
    }

    probe_with_symphonia(path)
}

fn probe_with_ffprobe_full(
    path: &Path,
    ffprobe_bin: &Path,
) -> AudioResult<(MediaProbeInfo, Vec<SubtitleStreamInfo>)> {
    let mut cmd = Command::new(ffprobe_bin);
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);

    let json_text = run_proc_checked(&mut cmd, "ffprobe", None, true)?;
    let json: serde_json::Value = serde_json::from_str(&json_text)
        .map_err(|e| AudioError::Ffmpeg(format!("Salida JSON inválida de ffprobe: {}", e)))?;

    let container = json["format"]["format_name"]
        .as_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("unknown")
                .to_ascii_lowercase()
        });

    let duration_secs = json["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| json["format"]["duration"].as_f64())
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(0.0);

    let mut has_video_stream = false;
    let mut audio_tracks = Vec::new();
    let mut subtitle_streams = Vec::new();

    if let Some(streams) = json["streams"].as_array() {
        for stream in streams {
            let codec_type = stream["codec_type"].as_str().unwrap_or("");
            if codec_type == "video" {
                let is_attached_pic = stream["disposition"]["attached_pic"]
                    .as_i64()
                    .unwrap_or(0)
                    != 0;
                if !is_attached_pic {
                    has_video_stream = true;
                }
            } else if codec_type == "audio" {
                let audio_idx = audio_tracks.len();
                let stream_index = stream["index"].as_u64().unwrap_or(audio_idx as u64) as usize;
                let codec = stream["codec_name"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_string();
                let channels = stream["channels"].as_u64().unwrap_or(2) as u16;
                let sample_rate = stream["sample_rate"]
                    .as_str()
                    .and_then(|s| s.parse::<u32>().ok())
                    .or_else(|| stream["sample_rate"].as_u64().map(|v| v as u32))
                    .unwrap_or(TARGET_SAMPLE_RATE);
                let language = stream["tags"]["language"].as_str().map(|s| s.to_string());
                let title = stream["tags"]["title"].as_str().map(|s| s.to_string());

                audio_tracks.push(AudioTrackInfo {
                    index: audio_idx,
                    stream_index,
                    codec,
                    channels,
                    sample_rate,
                    language,
                    title,
                });
            } else if codec_type == "subtitle"
                && let Some(stream_index) = stream["index"].as_u64()
            {
                let codec = stream["codec_name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                subtitle_streams.push(SubtitleStreamInfo {
                    stream_index: stream_index as usize,
                    codec,
                });
            }
        }
    }

    let is_video = has_video_stream || is_video_path(path);

    Ok((
        MediaProbeInfo {
            is_video,
            duration_secs,
            audio_tracks,
            container,
        },
        subtitle_streams,
    ))
}

fn probe_with_symphonia(path: &Path) -> AudioResult<MediaProbeInfo> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_video = is_video_path(path);

    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(&ext);
    }

    let probed = symphonia::default::get_probe().probe(
        &hint,
        mss,
        FormatOptions::default(),
        MetadataOptions::default(),
    );

    let format = match probed {
        Ok(fmt) => fmt,
        Err(err) => {
            if is_video {
                return Ok(MediaProbeInfo {
                    is_video: true,
                    duration_secs: 0.0,
                    audio_tracks: Vec::new(),
                    container: if ext.is_empty() {
                        "video".to_string()
                    } else {
                        ext
                    },
                });
            }
            return Err(AudioError::Decode(format!(
                "Failed to probe media {}: {}",
                path.display(),
                err
            )));
        }
    };

    let codecs = symphonia::default::get_codecs();
    let mut audio_tracks = Vec::new();
    let mut has_video_track = false;
    let mut max_duration = 0.0_f64;

    for (stream_idx, track) in format.tracks().iter().enumerate() {
        if let (Some(tb), Some(dur)) = (track.time_base, track.duration)
            && let Some(time) = tb.calc_duration(dur)
        {
            let secs = time.as_secs_f64();
            if secs.is_finite() && secs > max_duration {
                max_duration = secs;
            }
        }

        if let Some(cp) = &track.codec_params {
            if cp.is_video() {
                has_video_track = true;
            }
            if let Some(audio) = cp.audio() {
                let codec_name = codecs
                    .get_audio_decoder(audio.codec)
                    .map(|reg| reg.codec.info.short_name.to_string())
                    .unwrap_or_else(|| format!("{}", audio.codec));
                let channels = audio
                    .channels
                    .as_ref()
                    .map(|c| c.count() as u16)
                    .unwrap_or(2);
                let sample_rate = audio.sample_rate.unwrap_or(TARGET_SAMPLE_RATE);

                audio_tracks.push(AudioTrackInfo {
                    index: audio_tracks.len(),
                    stream_index: stream_idx,
                    codec: codec_name,
                    channels,
                    sample_rate,
                    language: track.language.clone(),
                    title: None,
                });
            }
        }
    }

    if max_duration == 0.0 {
        let mi = format.media_info();
        if let (Some(tb), Some(dur)) = (mi.time_base, mi.duration)
            && let Some(time) = tb.calc_duration(dur)
        {
            let secs = time.as_secs_f64();
            if secs.is_finite() && secs > 0.0 {
                max_duration = secs;
            }
        }
    }

    let container = format.format_info().short_name.to_string();

    Ok(MediaProbeInfo {
        is_video: is_video || has_video_track,
        duration_secs: max_duration,
        audio_tracks,
        container,
    })
}

/// Decodes audio from an audio or video file into a 48 kHz planar `AudioBuffer`.
pub fn decode_audio(
    path: &Path,
    track_index: Option<usize>,
    ffmpeg_bin: Option<&Path>,
) -> AudioResult<AudioBuffer> {
    let never_cancel = AtomicBool::new(false);
    decode_audio_cancellable(path, track_index, ffmpeg_bin, &never_cancel)
}

/// Cancellable variant of [`decode_audio`].
pub fn decode_audio_cancellable(
    path: &Path,
    track_index: Option<usize>,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
) -> AudioResult<AudioBuffer> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if !path.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El archivo de entrada no existe: {}",
            path.display()
        )));
    }

    let track_idx = track_index.unwrap_or(0);
    let mut symphonia_err: Option<AudioError> = None;

    let decoded = if !is_video_path(path) {
        match decode_with_symphonia(path, track_idx, cancel) {
            Ok(buf) => Some(buf),
            Err(AudioError::Cancelled) => return Err(AudioError::Cancelled),
            Err(err) => {
                symphonia_err = Some(err);
                None
            }
        }
    } else {
        None
    };

    let buffer = match decoded {
        Some(buf) => buf,
        None => {
            let ffmpeg = ffmpeg_bin.ok_or_else(|| {
                symphonia_err.unwrap_or_else(|| {
                    AudioError::Ffmpeg(
                        "FFmpeg es necesario para decodificar este archivo multimedia.".to_string(),
                    )
                })
            })?;
            decode_with_ffmpeg(path, track_idx, ffmpeg, None, cancel)?
        }
    };

    if buffer.sample_rate != TARGET_SAMPLE_RATE {
        resample_audio(&buffer, TARGET_SAMPLE_RATE)
    } else {
        Ok(buffer)
    }
}

/// Decodes a time-bounded audio segment starting at `start_secs` for `duration_secs`
/// using FFmpeg fast seek (`-ss`/`-t`), falling back to full decode + slice if FFmpeg is unavailable.
pub fn decode_audio_segment(
    path: &Path,
    start_secs: f64,
    duration_secs: f64,
    track_idx: Option<usize>,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
) -> AudioResult<AudioBuffer> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if !path.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El archivo de entrada no existe: {}",
            path.display()
        )));
    }
    let start_clamped = if start_secs.is_finite() {
        start_secs.max(0.0)
    } else {
        0.0
    };
    let dur_clamped = if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        10.0
    };
    let track = track_idx.unwrap_or(0);

    if let Some(ffmpeg) = ffmpeg_bin {
        match decode_with_ffmpeg(
            path,
            track,
            ffmpeg,
            Some((start_clamped, dur_clamped)),
            cancel,
        ) {
            Ok(buf) if buf.num_frames() > 0 => {
                return if buf.sample_rate != TARGET_SAMPLE_RATE {
                    resample_audio(&buf, TARGET_SAMPLE_RATE)
                } else {
                    Ok(buf)
                };
            }
            Err(AudioError::Cancelled) => return Err(AudioError::Cancelled),
            _ => {
                // Fall through to full decode + slice fallback.
            }
        }
    }

    let full = decode_audio_cancellable(path, Some(track), ffmpeg_bin, cancel)?;
    let sr = full.sample_rate.max(1) as f64;
    let total_frames = full.num_frames();
    let window_frames = (dur_clamped * sr).round() as usize;
    let start_frame = (start_clamped * sr).round() as usize;
    let clamped_start = if total_frames > window_frames {
        start_frame.min(total_frames - window_frames)
    } else {
        0
    };
    let end_frame = (clamped_start + window_frames).min(total_frames);
    let sliced = full
        .channels
        .iter()
        .map(|ch| ch[clamped_start..end_frame].to_vec())
        .collect();
    Ok(AudioBuffer::from_channels(full.sample_rate, sliced))
}

fn decode_with_symphonia(
    path: &Path,
    track_index: usize,
    cancel: &AtomicBool,
) -> AudioResult<AudioBuffer> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Decode(format!("Symphonia probe failed: {}", e)))?;

    let track = if track_index == 0 {
        format.default_track(TrackType::Audio).cloned()
    } else {
        format
            .tracks()
            .iter()
            .filter(|t| t.codec_params.as_ref().is_some_and(|cp| cp.is_audio()))
            .nth(track_index)
            .cloned()
    }
    .ok_or_else(|| AudioError::Decode("No suitable audio track found".to_string()))?;

    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|cp| cp.audio())
        .ok_or_else(|| AudioError::Decode("Missing audio codec parameters".to_string()))?;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|e| AudioError::Decode(format!("Unsupported audio codec: {}", e)))?;

    let track_id = track.id;
    let mut sample_rate = audio_params.sample_rate.unwrap_or(0);
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut scratch: Vec<Vec<f32>> = Vec::new();
    let mut packet_counter = 0usize;

    loop {
        if packet_counter.is_multiple_of(64) && cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        packet_counter += 1;

        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => {
                return Err(AudioError::Decode(format!(
                    "Packet read error during decode: {}",
                    e
                )));
            }
        };

        if packet.track_id != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(audio_buf) => {
                if audio_buf.is_empty() {
                    continue;
                }
                let spec_rate = audio_buf.spec().rate();
                if sample_rate == 0 && spec_rate > 0 {
                    sample_rate = spec_rate;
                }
                audio_buf.copy_to_vecs_planar::<f32>(&mut scratch);
                let pkt_ch = scratch.len();
                if pkt_ch == 0 {
                    continue;
                }
                let pkt_frames = scratch.iter().map(Vec::len).min().unwrap_or(0);
                if pkt_frames == 0 {
                    continue;
                }
                if channels.is_empty() {
                    channels = vec![Vec::new(); pkt_ch];
                }
                let expected_ch = channels.len();
                for ch in 0..expected_ch {
                    if ch < pkt_ch {
                        channels[ch].extend_from_slice(&scratch[ch][..pkt_frames]);
                    } else {
                        // Keep all channels equal length if packet channel count shrinks mid-stream.
                        let new_len = channels[ch].len() + pkt_frames;
                        channels[ch].resize(new_len, 0.0);
                    }
                }
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(e) => {
                return Err(AudioError::Decode(format!("Audio decode failure: {}", e)));
            }
        }
    }

    if channels.is_empty() || channels.iter().map(Vec::len).min().unwrap_or(0) == 0 || sample_rate == 0 {
        return Err(AudioError::Decode(
            "Symphonia decoded zero audio frames".to_string(),
        ));
    }

    Ok(AudioBuffer {
        sample_rate,
        channels,
    })
}

fn decode_with_ffmpeg(
    path: &Path,
    track_index: usize,
    ffmpeg_bin: &Path,
    segment: Option<(f64, f64)>,
    cancel: &AtomicBool,
) -> AudioResult<AudioBuffer> {
    let tmp_wav = TempFileGuard::temp_path("wav");
    let _guard = TempFileGuard::arm(tmp_wav.clone());

    let map_spec = format!("0:a:{}", track_index);
    let target_sr = TARGET_SAMPLE_RATE.to_string();

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.arg("-y");
    if let Some((start_secs, _)) = segment
        && start_secs > 0.0
    {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    cmd.arg("-i").arg(path);
    if let Some((_, dur_secs)) = segment {
        cmd.args(["-t", &format!("{dur_secs:.3}")]);
    }
    cmd.args([
        "-map",
        &map_spec,
        "-vn",
        "-acodec",
        "pcm_f32le",
        "-ar",
        &target_sr,
    ])
    .arg(&tmp_wav);

    run_proc_checked(&mut cmd, "ffmpeg", Some(cancel), false)?;
    read_wav(&tmp_wav)
}

fn read_wav(path: &Path) -> AudioResult<AudioBuffer> {
    let mut reader = WavReader::open(path)
        .map_err(|e| AudioError::Decode(format!("Failed to open WAV {}: {}", path.display(), e)))?;
    let spec = reader.spec();
    let num_channels = spec.channels as usize;
    if num_channels == 0 {
        return Err(AudioError::Decode("WAV file has zero channels".to_string()));
    }

    let interleaved: Vec<f32> = match spec.sample_format {
        HoundSampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<f32>, _>>()
            .map_err(|e| AudioError::Decode(format!("Failed reading f32 WAV samples: {}", e)))?,
        HoundSampleFormat::Int => {
            let bits = spec.bits_per_sample.clamp(1, 32);
            let scale = 1.0_f32 / (1_u64 << (bits - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|res| res.map(|s| s as f32 * scale))
                .collect::<Result<Vec<f32>, _>>()
                .map_err(|e| {
                    AudioError::Decode(format!("Failed reading int WAV samples: {}", e))
                })?
        }
    };

    AudioBuffer::from_interleaved(spec.sample_rate, num_channels, &interleaved)
}

/// Resamples a planar `AudioBuffer` to `target_sr` using `rubato` synchronous FFT resampling.
pub fn resample_audio(buf: &AudioBuffer, target_sr: u32) -> AudioResult<AudioBuffer> {
    if buf.sample_rate == 0 || target_sr == 0 {
        return Err(AudioError::Resample(
            "Sample rates must be non-zero".to_string(),
        ));
    }
    let num_channels = buf.num_channels();
    if num_channels == 0 {
        return Err(AudioError::Resample(
            "Cannot resample buffer with zero channels".to_string(),
        ));
    }
    if buf.sample_rate == target_sr {
        return Ok(buf.clone());
    }
    let input_len = buf.num_frames();
    if input_len == 0 {
        return Ok(AudioBuffer::new(target_sr, num_channels, 0));
    }

    let chunk_size = 1024usize;
    let mut resampler = Fft::<f32>::new(
        buf.sample_rate as usize,
        target_sr as usize,
        chunk_size,
        num_channels,
        FixedSync::Both,
    )
    .map_err(|e| AudioError::Resample(format!("Failed to initialize FFT resampler: {}", e)))?;

    let input_adapter = SequentialSliceOfVecs::new(&buf.channels, num_channels, input_len)
        .map_err(|e| AudioError::Resample(format!("Invalid input buffer layout: {}", e)))?;

    let needed_len = resampler.process_all_needed_output_len(input_len);
    let mut out_channels = vec![vec![0.0_f32; needed_len]; num_channels];
    let mut output_adapter =
        SequentialSliceOfVecs::new_mut(&mut out_channels, num_channels, needed_len)
            .map_err(|e| AudioError::Resample(format!("Invalid output buffer layout: {}", e)))?;

    let (_consumed, produced) = resampler
        .process_all_into_buffer(&input_adapter, &mut output_adapter, input_len, None)
        .map_err(|e| AudioError::Resample(format!("Resampling failed: {}", e)))?;

    let exact_len = ((input_len as f64) * (target_sr as f64) / (buf.sample_rate as f64))
        .round() as usize;
    let final_len = exact_len.min(produced).min(needed_len);
    for ch in &mut out_channels {
        ch.truncate(final_len);
    }

    Ok(AudioBuffer {
        sample_rate: target_sr,
        channels: out_channels,
    })
}

fn ensure_parent_dir(path: &Path) -> AudioResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Writes a 32-bit IEEE float WAV file atomically (samples clamped to `[-1.0, 1.0]`).
pub fn write_wav_f32(path: &Path, buf: &AudioBuffer) -> AudioResult<()> {
    buf.validate()?;
    ensure_parent_dir(path)?;

    let spec = WavSpec {
        channels: buf.num_channels() as u16,
        sample_rate: buf.sample_rate,
        bits_per_sample: 32,
        sample_format: HoundSampleFormat::Float,
    };

    let tmp_path = sibling_temp_path(path, "wav");
    let _guard = TempFileGuard::arm(tmp_path.clone());

    {
        let mut writer = WavWriter::create(&tmp_path, spec)
            .map_err(|e| AudioError::Encode(format!("Failed to create WAV writer: {}", e)))?;
        let num_frames = buf.num_frames();
        for frame_idx in 0..num_frames {
            for ch in &buf.channels {
                let raw = ch[frame_idx];
                let clamped = if raw.is_finite() {
                    raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                writer
                    .write_sample(clamped)
                    .map_err(|e| AudioError::Encode(format!("WAV write failed: {}", e)))?;
            }
        }
        writer
            .finalize()
            .map_err(|e| AudioError::Encode(format!("WAV finalize failed: {}", e)))?;
    }

    atomic_replace(&tmp_path, path)?;
    Ok(())
}

/// Writes a 24-bit signed PCM WAV file atomically via a sibling temporary file.
pub fn write_wav_i24(path: &Path, buf: &AudioBuffer) -> AudioResult<()> {
    buf.validate()?;
    ensure_parent_dir(path)?;

    let spec = WavSpec {
        channels: buf.num_channels() as u16,
        sample_rate: buf.sample_rate,
        bits_per_sample: 24,
        sample_format: HoundSampleFormat::Int,
    };

    let tmp_path = sibling_temp_path(path, "wav");
    let _guard = TempFileGuard::arm(tmp_path.clone());

    {
        let mut writer = WavWriter::create(&tmp_path, spec)
            .map_err(|e| AudioError::Encode(format!("Failed to create WAV writer: {}", e)))?;
        let num_frames = buf.num_frames();
        for frame_idx in 0..num_frames {
            for ch in &buf.channels {
                let raw = ch[frame_idx];
                let clamped = if raw.is_finite() {
                    raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                let sample_i24 = (clamped * 8_388_607.0)
                    .round()
                    .clamp(-8_388_608.0, 8_388_607.0) as i32;
                writer
                    .write_sample(sample_i24)
                    .map_err(|e| AudioError::Encode(format!("WAV write failed: {}", e)))?;
            }
        }
        writer
            .finalize()
            .map_err(|e| AudioError::Encode(format!("WAV finalize failed: {}", e)))?;
    }

    atomic_replace(&tmp_path, path)?;
    Ok(())
}

/// Writes a 16-bit signed PCM WAV file atomically via a sibling temporary file.
pub fn write_wav_i16(path: &Path, buf: &AudioBuffer) -> AudioResult<()> {
    buf.validate()?;
    ensure_parent_dir(path)?;

    let spec = WavSpec {
        channels: buf.num_channels() as u16,
        sample_rate: buf.sample_rate,
        bits_per_sample: 16,
        sample_format: HoundSampleFormat::Int,
    };

    let tmp_path = sibling_temp_path(path, "wav");
    let _guard = TempFileGuard::arm(tmp_path.clone());

    {
        let mut writer = WavWriter::create(&tmp_path, spec)
            .map_err(|e| AudioError::Encode(format!("Failed to create WAV writer: {}", e)))?;
        let num_frames = buf.num_frames();
        for frame_idx in 0..num_frames {
            for ch in &buf.channels {
                let raw = ch[frame_idx];
                let clamped = if raw.is_finite() {
                    raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                let sample_i16 = (clamped * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
                writer
                    .write_sample(sample_i16)
                    .map_err(|e| AudioError::Encode(format!("WAV write failed: {}", e)))?;
            }
        }
        writer
            .finalize()
            .map_err(|e| AudioError::Encode(format!("WAV finalize failed: {}", e)))?;
    }

    atomic_replace(&tmp_path, path)?;
    Ok(())
}

fn sibling_temp_path(target: &Path, ext: &str) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent.join(format!(".tmp_{}.{}", Uuid::new_v4(), ext))
}

/// Exports an `AudioBuffer` to WAV formats directly in Rust, or to compressed/lossless formats
/// (`Flac`, `Mp3`, `M4a`, `Opus`, `Ogg`) via FFmpeg.
pub fn export_audio(
    buf: &AudioBuffer,
    output_path: &Path,
    format: ExportFormat,
    ffmpeg_bin: Option<&Path>,
) -> AudioResult<()> {
    let never_cancel = AtomicBool::new(false);
    export_audio_with_options(buf, output_path, format, ffmpeg_bin, None, &never_cancel)
}

/// Exports an `AudioBuffer` with explicit optional MP3 bitrate and cancellation flag.
pub fn export_audio_with_options(
    buf: &AudioBuffer,
    output_path: &Path,
    format: ExportFormat,
    ffmpeg_bin: Option<&Path>,
    mp3_bitrate_kbps: Option<u32>,
    cancel: &AtomicBool,
) -> AudioResult<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    match format {
        ExportFormat::Wav16 => write_wav_i16(output_path, buf),
        ExportFormat::Wav24 => write_wav_i24(output_path, buf),
        ExportFormat::Wav32f => write_wav_f32(output_path, buf),
        ExportFormat::Flac
        | ExportFormat::Mp3
        | ExportFormat::M4a
        | ExportFormat::Opus
        | ExportFormat::Ogg => {
            let ffmpeg = ffmpeg_bin.ok_or_else(|| {
                AudioError::Ffmpeg(format!(
                    "FFmpeg es necesario para exportar en formato {}",
                    format.extension().to_uppercase()
                ))
            })?;
            ensure_parent_dir(output_path)?;

            let tmp_wav = TempFileGuard::temp_path("wav");
            let _guard = TempFileGuard::arm(tmp_wav.clone());
            write_wav_f32(&tmp_wav, buf)?;

            let mut cmd = Command::new(ffmpeg);
            cmd.arg("-y").arg("-i").arg(&tmp_wav).arg("-vn");

            match format {
                ExportFormat::Mp3 => {
                    let bitrate = mp3_bitrate_kbps
                        .unwrap_or(DEFAULT_MP3_BITRATE_KBPS)
                        .clamp(64, 320);
                    cmd.args(["-c:a", "libmp3lame", "-b:a", &format!("{bitrate}k")]);
                }
                ExportFormat::Flac => {
                    cmd.args(["-c:a", "flac"]);
                }
                ExportFormat::M4a => {
                    cmd.args(["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"]);
                }
                ExportFormat::Opus => {
                    cmd.args(["-c:a", "libopus", "-b:a", "128k"]);
                }
                ExportFormat::Ogg => {
                    cmd.args(["-c:a", "libvorbis", "-q:a", "6"]);
                }
                ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Wav32f => unreachable!(),
            }

            cmd.arg(output_path);
            run_proc_checked(&mut cmd, "ffmpeg", Some(cancel), false)?;
            Ok(())
        }
    }
}

/// Remuxes processed audio back into a video container while preserving video streams,
/// secondary OBS audio tracks, and container-compatible subtitles.
pub fn remux_audio_to_video(
    original_video: &Path,
    clean_wav: &Path,
    output_video: &Path,
    audio_track_index: usize,
    ffmpeg_bin: &Path,
    ffprobe_bin: Option<&Path>,
    cancel: &AtomicBool,
) -> AudioResult<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if !original_video.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El video original no existe: {}",
            original_video.display()
        )));
    }
    if !clean_wav.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El audio limpio WAV no existe: {}",
            clean_wav.display()
        )));
    }
    if !ffmpeg_bin.is_file() {
        return Err(AudioError::Ffmpeg(
            "FFmpeg no está disponible para remuxar el video.".to_string(),
        ));
    }
    ensure_parent_dir(output_video)?;

    let ext = output_video
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_webm = ext == "webm";
    let is_mp4_like = matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "3gp");
    let audio_codec = if is_webm { "libopus" } else { "aac" };

    let probed = ffprobe_bin.and_then(|fp| probe_with_ffprobe_full(original_video, fp).ok());
    let (audio_track_count, subtitle_streams) = match probed {
        Some((info, subs)) => {
            if info.audio_tracks.is_empty() {
                return Err(AudioError::InvalidInput(
                    "El archivo de video no contiene ninguna pista de audio.".to_string(),
                ));
            }
            (info.audio_tracks.len(), subs)
        }
        None => (0usize, Vec::new()),
    };

    let build_cmd = |include_subs: bool| -> Command {
        let mut cmd = Command::new(ffmpeg_bin);
        cmd.arg("-y")
            .arg("-i")
            .arg(original_video)
            .arg("-i")
            .arg(clean_wav)
            .args(["-map", "0:v?", "-c:v", "copy"]);

        if audio_track_count > 1 && audio_track_index < audio_track_count {
            for idx in 0..audio_track_count {
                if idx == audio_track_index {
                    cmd.args(["-map", "1:a:0"]);
                } else {
                    cmd.args(["-map", &format!("0:a:{}", idx)]);
                }
            }
            for idx in 0..audio_track_count {
                if idx == audio_track_index {
                    cmd.args([
                        &format!("-c:a:{}", idx),
                        audio_codec,
                        &format!("-b:a:{}", idx),
                        "192k",
                    ]);
                } else {
                    cmd.args([&format!("-c:a:{}", idx), "copy"]);
                }
            }
        } else {
            cmd.args(["-map", "1:a:0", "-c:a", audio_codec, "-b:a", "192k"]);
        }

        if include_subs && !is_webm {
            if is_mp4_like {
                let compat_indices: Vec<usize> = subtitle_streams
                    .iter()
                    .filter(|s| s.codec == "mov_text")
                    .map(|s| s.stream_index)
                    .collect();
                if !compat_indices.is_empty() {
                    for s_idx in compat_indices {
                        cmd.args(["-map", &format!("0:{s_idx}")]);
                    }
                    cmd.args(["-c:s", "copy"]);
                }
            } else {
                cmd.args(["-map", "0:s?", "-c:s", "copy"]);
            }
        }

        cmd.arg("-shortest").arg(output_video);
        cmd
    };

    let want_subs = !is_webm
        && (!is_mp4_like || subtitle_streams.iter().any(|s| s.codec == "mov_text"));
    let mut cmd = build_cmd(want_subs);
    match run_proc_checked(&mut cmd, "ffmpeg", Some(cancel), false) {
        Ok(_) => Ok(()),
        Err(AudioError::Cancelled) => Err(AudioError::Cancelled),
        Err(first_err) if want_subs => {
            tracing::warn!(
                "Remux with subtitles failed ({first_err}); retrying without subtitle streams"
            );
            let mut retry_cmd = build_cmd(false);
            run_proc_checked(&mut retry_cmd, "ffmpeg", Some(cancel), false)?;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

/// Resolves a writable output path by checking `name.ext`, then `name (1).ext` .. `name (99).ext`
/// without creating temporary probe files inside the target directory.
pub fn resolve_writable_path(desired: &Path) -> AudioResult<PathBuf> {
    if let Some(parent) = desired.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let parent = desired
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = desired
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            AudioError::InvalidInput(format!("Nombre de archivo inválido: {}", desired.display()))
        })?;
    let ext = desired.extension().and_then(|e| e.to_str());

    let parent_readonly = fs::metadata(parent)
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);

    for attempt in 0..=99usize {
        let candidate = if attempt == 0 {
            desired.to_path_buf()
        } else {
            let file_name = match ext {
                Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, attempt, e),
                _ => format!("{} ({})", stem, attempt),
            };
            parent.join(file_name)
        };

        if candidate.exists() {
            if OpenOptions::new().write(true).open(&candidate).is_ok() {
                return Ok(candidate);
            }
            continue;
        }

        if !parent_readonly {
            return Ok(candidate);
        }
    }

    Err(AudioError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!(
            "No se encontró una ruta escribible cerca de {}",
            desired.display()
        ),
    )))
}

/// Computes a fast `num_bins`-length absolute peak envelope across all channels for 60fps Canvas UI.
pub fn compute_waveform_peaks(buf: &AudioBuffer, num_bins: usize) -> Vec<f32> {
    if num_bins == 0 {
        return Vec::new();
    }
    let num_frames = buf.num_frames();
    let num_channels = buf.num_channels();
    if num_frames == 0 || num_channels == 0 {
        return vec![0.0_f32; num_bins];
    }

    let mut peaks = Vec::with_capacity(num_bins);
    for bin in 0..num_bins {
        let start = bin * num_frames / num_bins;
        let end = ((bin + 1) * num_frames / num_bins)
            .max(start + 1)
            .min(num_frames);
        let mut max_abs = 0.0_f32;
        for ch in &buf.channels {
            for &sample in &ch[start..end] {
                let abs = sample.abs();
                if abs > max_abs {
                    max_abs = abs;
                }
            }
        }
        peaks.push(max_abs);
    }
    peaks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn wav_f32_i24_and_i16_roundtrip_and_clamp() {
        let dir = TempFileGuard::temp_path("dir");
        fs::create_dir_all(&dir).unwrap();
        let wav_f32_path = dir.join("test_f32.wav");
        let wav_i24_path = dir.join("test_i24.wav");
        let wav_i16_path = dir.join("test_i16.wav");

        let frames = 4800usize;
        let mut ch0 = Vec::with_capacity(frames);
        let mut ch1 = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            ch0.push((2.0 * PI * 440.0 * t).sin() * 0.5);
            ch1.push((2.0 * PI * 880.0 * t).sin() * 0.25);
        }
        ch0[0] = 1.8; // Should be clamped to 1.0
        ch0[1] = f32::NAN; // Should be sanitized to 0.0
        let buf = AudioBuffer {
            sample_rate: TARGET_SAMPLE_RATE,
            channels: vec![ch0, ch1],
        };

        write_wav_f32(&wav_f32_path, &buf).unwrap();
        let decoded_f32 = decode_audio(&wav_f32_path, None, None).unwrap();
        assert_eq!(decoded_f32.sample_rate, TARGET_SAMPLE_RATE);
        assert_eq!(decoded_f32.num_channels(), 2);
        assert_eq!(decoded_f32.num_frames(), frames);
        assert!((decoded_f32.channels[0][0] - 1.0).abs() < 1e-6);
        assert_eq!(decoded_f32.channels[0][1], 0.0);
        for (a, b) in buf.channels[0][2..].iter().zip(decoded_f32.channels[0][2..].iter()) {
            assert!((a - b).abs() < 1e-6);
        }

        write_wav_i24(&wav_i24_path, &buf).unwrap();
        let decoded_i24 = read_wav(&wav_i24_path).unwrap();
        assert_eq!(decoded_i24.num_frames(), frames);
        for (a, b) in buf.channels[1].iter().zip(decoded_i24.channels[1].iter()) {
            assert!((a - b).abs() < 1e-5);
        }

        write_wav_i16(&wav_i16_path, &buf).unwrap();
        let decoded_i16 = read_wav(&wav_i16_path).unwrap();
        assert_eq!(decoded_i16.num_frames(), frames);
        for (a, b) in buf.channels[1].iter().zip(decoded_i16.channels[1].iter()) {
            assert!((a - b).abs() < 1e-4);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ragged_buffer_num_frames_and_validate() {
        let ragged = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![vec![0.1; 10], vec![0.2; 6]]);
        assert_eq!(ragged.num_frames(), 6);
        assert!(ragged.validate().is_err());
        let mono = ragged.to_mono();
        assert_eq!(mono.len(), 6);
        assert_eq!(compute_waveform_peaks(&ragged, 3).len(), 3);
    }

    #[test]
    fn export_format_serde_alias_and_extensions() {
        let legacy: ExportFormat = serde_json::from_str("\"Wav\"").unwrap();
        assert_eq!(legacy, ExportFormat::Wav16);
        assert_eq!(ExportFormat::default(), ExportFormat::Wav16);
        assert_eq!(ExportFormat::Wav24.extension(), "wav");
        assert_eq!(ExportFormat::Wav32f.extension(), "wav");
        assert_eq!(ExportFormat::Opus.extension(), "opus");
        assert_eq!(ExportFormat::Ogg.extension(), "ogg");
        assert!(!ExportFormat::Wav16.requires_ffmpeg());
        assert!(ExportFormat::Mp3.requires_ffmpeg());
        assert!(is_video_path(Path::new("clip.MTS")));
        assert!(is_audio_path(Path::new("voice.OPUS")));
    }

    #[test]
    fn count_clipping_and_dc_detects_both() {
        let buf = AudioBuffer::from_channels(
            TARGET_SAMPLE_RATE,
            vec![vec![0.2, 0.2, 1.0, -0.9995]],
        );
        let (clips, dc) = count_clipping_and_dc(&buf);
        assert_eq!(clips, 2);
        assert!((dc - 0.100125).abs() < 1e-4);
    }

    #[test]
    fn resolve_writable_path_falls_back_without_probe_files() {
        let dir = TempFileGuard::temp_path("writable_dir");
        fs::create_dir_all(&dir).unwrap();
        let desired = dir.join("output.wav");

        assert_eq!(resolve_writable_path(&desired).unwrap(), desired);
        assert!(!desired.exists(), "should not create probe files");

        fs::write(&desired, b"locked").unwrap();
        let mut perms = fs::metadata(&desired).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&desired, perms).unwrap();

        let fallback = resolve_writable_path(&desired).unwrap();
        assert_eq!(fallback, dir.join("output (1).wav"));
        assert!(!fallback.exists(), "should not create probe files on fallback");

        let mut perms = fs::metadata(&desired).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(&desired, perms);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_audio_segment_slices_via_fallback() {
        let dir = TempFileGuard::temp_path("seg_dir");
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("long.wav");
        let sr = TARGET_SAMPLE_RATE as usize;
        let ch0: Vec<f32> = (0..sr * 3).map(|i| (i as f32) / (sr * 3) as f32).collect();
        write_wav_f32(&wav, &AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![ch0])).unwrap();

        let cancel = AtomicBool::new(false);
        let seg = decode_audio_segment(&wav, 1.0, 0.5, None, None, &cancel).unwrap();
        assert_eq!(seg.num_frames(), sr / 2);
        assert!((seg.channels[0][0] - (1.0 / 3.0)).abs() < 1e-4);

        let _ = fs::remove_dir_all(&dir);
    }
}
