use thiserror::Error;

/// Unified error type for `mxp-audio-core` operations.
#[derive(Error, Debug)]
pub enum AudioError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Audio decode error: {0}")]
    Decode(String),

    #[error("Audio encode error: {0}")]
    Encode(String),

    #[error("Audio resample error: {0}")]
    Resample(String),

    #[error("Denoise error: {0}")]
    Denoise(String),

    #[error("Loudness measurement/normalization error: {0}")]
    Loudness(String),

    #[error("DSP processing error: {0}")]
    Dsp(String),

    #[error("FFmpeg/FFprobe error: {0}")]
    Ffmpeg(String),

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Hardware/device error: {0}")]
    Hardware(String),

    #[error("Voice activity detection error: {0}")]
    Vad(String),
}

/// Convenience result alias for `mxp-audio-core`.
pub type AudioResult<T> = Result<T, AudioError>;
