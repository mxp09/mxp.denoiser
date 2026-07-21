import os
import sys
import math
import wave
import struct
import logging
from pathlib import Path

# Ensure root directory is in sys.path
root_dir = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(root_dir))

# Setup logging
logging.basicConfig(level=logging.INFO, format="%(asctime)s [%(levelname)s] %(name)s: %(message)s")
logger = logging.getLogger("MXPDenoiser.TestPipeline")

def generate_noisy_speech_wav(filename: str, duration_sec: float = 3.0, sample_rate: int = 48000):
    """
    Generates a synthetic audio file with a pure sine tone (simulating voice) 
    plus white noise (simulating HVAC / background ambient noise).
    """
    os.makedirs(os.path.dirname(os.path.abspath(filename)), exist_ok=True)
    num_samples = int(duration_sec * sample_rate)
    import random

    with wave.open(filename, "w") as wf:
        wf.setnchannels(1)  # Mono
        wf.setsampwidth(2)  # 16-bit PCM
        wf.setframerate(sample_rate)

        frames = []
        for i in range(num_samples):
            t = i / sample_rate
            # Voice simulation: 440 Hz tone (A4 note) modulated over time
            voice = 0.4 * math.sin(2 * math.pi * 440 * t) if (i % 24000 < 18000) else 0.0
            # Noise simulation: random ambient hiss
            noise = 0.15 * (random.random() * 2.0 - 1.0)
            
            sample_val = int((voice + noise) * 32767)
            sample_val = max(-32768, min(32767, sample_val))
            frames.append(struct.pack("<h", sample_val))

        wf.writeframes(b"".join(frames))
    logger.info(f"Generated test noisy audio: {filename}")

def main():
    test_dir = Path("./scratch/test_output").resolve()
    test_dir.mkdir(parents=True, exist_ok=True)

    input_wav = str(test_dir / "sample_noisy_input.wav")
    generate_noisy_speech_wav(input_wav, duration_sec=3.0)

    from core.audio_pipeline import ProcessingPipeline

    pipeline = ProcessingPipeline()

    def progress_handler(fraction: float, message: str):
        logger.info(f"[{fraction*100:5.1f}%] {message}")

    logger.info("Starting processing pipeline test...")
    result = pipeline.process_file(
        input_path=input_wav,
        output_dir=str(test_dir),
        intensity=0.85,
        target_lufs=-16.0,
        progress_callback=progress_handler
    )

    logger.info(f"Test completed successfully! Output saved to: {result.output_path}")
    assert os.path.exists(result.output_path), "Output file was not created!"
    assert os.path.getsize(result.output_path) > 0, "Output file is empty!"
    assert os.path.exists(result.preview_original_wav), "Preview original WAV was not created!"
    assert os.path.exists(result.preview_processed_wav), "Preview processed WAV was not created!"

if __name__ == "__main__":
    main()
