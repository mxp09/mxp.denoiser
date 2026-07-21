import os
import time
import uuid
import shutil
import tempfile
import subprocess
import logging
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Optional

from core.audio_denoise import AudioDenoiser
from core.audio_loudness import LoudnessNormalizer, LOUDNESS_PRESETS

logger = logging.getLogger("MXPDenoiser.AudioPipeline")


@dataclass
class ProcessResult:
    output_path: str
    preview_original_wav: str
    preview_processed_wav: str

VIDEO_EXTENSIONS = {".mp4", ".mkv", ".mov", ".avi", ".webm", ".flv", ".wmv", ".m4v"}
AUDIO_EXTENSIONS = {".wav", ".mp3", ".flac", ".m4a", ".aac", ".ogg", ".wma", ".aiff"}

class ProcessingPipeline:
    """
    Master processing pipeline:
    1. Video audio extraction (FFmpeg)
    2. AI Voice Denoising (DeepFilterNet)
    3. 2-pass Loudness Normalization (FFmpeg loudnorm)
    4. Video remux / Audio export
    """

    def __init__(self, ffmpeg_bin: str = "ffmpeg"):
        self.ffmpeg_bin = ffmpeg_bin
        self.denoiser = AudioDenoiser()
        self.normalizer = LoudnessNormalizer(ffmpeg_bin=ffmpeg_bin)

    def is_video(self, file_path: str) -> bool:
        ext = Path(file_path).suffix.lower()
        return ext in VIDEO_EXTENSIONS

    def extract_audio_from_video(self, video_path: str, output_wav_path: str) -> str:
        """
        Extracts uncompressed 48kHz PCM WAV audio from a video file.
        """
        logger.info(f"Extracting audio from video: {video_path}")

        probe = subprocess.run(
            [self.ffmpeg_bin, "-i", video_path],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )
        if "Audio:" not in probe.stderr:
            raise RuntimeError(
                f"El video '{Path(video_path).name}' no contiene ninguna pista de audio para procesar."
            )

        cmd = [
            self.ffmpeg_bin, "-y",
            "-i", video_path,
            "-vn",
            "-acodec", "pcm_s16le",
            "-ar", "48000",
            output_wav_path
        ]
        res = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )
        if res.returncode != 0:
            raise RuntimeError(f"Fallo al extraer audio del video con FFmpeg: {res.stderr}")
        return output_wav_path

    def _resolve_writable_path(self, path: str) -> str:
        """
        Returns `path` if it's currently writable, otherwise a numbered variant
        (e.g. "name (1).ext"). Windows raises PermissionError (WinError 5/32) when
        the destination is open in another program (media player, Explorer preview,
        cloud-sync lock, etc.) -- falling back avoids failing the whole job outright.
        """
        p = Path(path)
        for n in range(25):
            candidate = p if n == 0 else p.with_name(f"{p.stem} ({n}){p.suffix}")
            try:
                with open(candidate, "ab"):
                    pass
                return str(candidate)
            except PermissionError:
                continue
        raise PermissionError(
            f"No se pudo escribir en '{path}': el archivo o la carpeta están bloqueados "
            "por otro programa. Ciérralo (reproductor, Explorador, etc.) e inténtalo de nuevo."
        )

    def _copy_with_retry(self, src: str, dst: str, attempts: int = 3, delay_sec: float = 0.5) -> None:
        last_err = None
        for _ in range(attempts):
            try:
                shutil.copyfile(src, dst)
                return
            except PermissionError as e:
                last_err = e
                time.sleep(delay_sec)
        raise RuntimeError(
            f"El archivo de salida '{Path(dst).name}' está abierto o bloqueado por otro "
            "programa. Ciérralo e inténtalo de nuevo."
        ) from last_err

    def _make_preview_wav(self, source_path: str, dest_wav: str) -> str:
        """Ensures a playable 48kHz PCM WAV copy of `source_path` exists at `dest_wav`."""
        if Path(source_path).suffix.lower() == ".wav":
            shutil.copyfile(source_path, dest_wav)
            return dest_wav
        cmd = [
            self.ffmpeg_bin, "-y",
            "-i", source_path,
            "-vn",
            "-acodec", "pcm_s16le",
            "-ar", "48000",
            dest_wav
        ]
        res = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )
        if res.returncode != 0:
            raise RuntimeError(f"Fallo al generar vista previa de audio: {res.stderr}")
        return dest_wav

    def remux_audio_to_video(self, original_video: str, clean_audio_wav: str, output_video: str) -> str:
        """
        Remuxes processed audio into original video container without re-encoding video.
        """
        logger.info(f"Remuxing clean audio into video: {output_video}")
        cmd = [
            self.ffmpeg_bin, "-y",
            "-i", original_video,
            "-i", clean_audio_wav,
            "-map", "0:v:0",
            "-map", "1:a:0",
            "-c:v", "copy",
            "-c:a", "aac",
            "-b:a", "192k",
            "-shortest",
            output_video
        ]
        res = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )
        if res.returncode != 0:
            raise RuntimeError(f"Fallo al ensamblar audio y video con FFmpeg: {res.stderr}")
        return output_video

    def process_file(
        self,
        input_path: str,
        output_dir: Optional[str] = None,
        intensity: float = 0.85,
        target_lufs: Optional[float] = -16.0,
        modo_intenso: bool = False,
        progress_callback: Optional[Callable[[float, str], None]] = None
    ) -> ProcessResult:
        """
        Executes full pipeline for a single audio or video file.

        :param input_path: Input file path (.wav, .mp3, .mp4, etc.)
        :param output_dir: Destination directory. Defaults to input directory.
        :param intensity: Denoise intensity (0.0 to 1.0)
        :param target_lufs: EBU R128 loudness target (-16, -14, -23, or None)
        :param modo_intenso: Runs a second DeepFilterNet pass for extra-aggressive noise
            removal. More prone to artifacts on already-clean audio.
        :param progress_callback: Callback receiving (fraction 0..1, status_message)
        :return: ProcessResult with the final output path and a playable WAV pair
            (original vs processed) for A/B preview.
        """
        input_p = Path(input_path).resolve()
        if not input_p.exists():
            raise FileNotFoundError(f"El archivo especificado no existe: {input_path}")

        out_dir = Path(output_dir) if output_dir else input_p.parent
        out_dir.mkdir(parents=True, exist_ok=True)

        is_vid = self.is_video(str(input_p))

        with tempfile.TemporaryDirectory(prefix="mxp_denoise_") as tmp_dir:
            tmp_dir_p = Path(tmp_dir)

            # Step 1: Prepare audio input
            if is_vid:
                if progress_callback:
                    progress_callback(0.05, "Extrayendo audio del video...")
                extracted_wav = str(tmp_dir_p / "extracted.wav")
                self.extract_audio_from_video(str(input_p), extracted_wav)
                source_wav = extracted_wav
            else:
                source_wav = str(input_p)

            # Step 2: Denoise with DeepFilterNet
            if progress_callback:
                progress_callback(0.15, "Reduciendo ruido de fondo con IA (DeepFilterNet)...")
            
            def denoise_cb(frac, msg):
                if progress_callback:
                    # Map denoise progress to 0.15 .. 0.65 range
                    progress_callback(0.15 + (frac * 0.50), msg)

            denoised_wav = str(tmp_dir_p / "denoised.wav")
            self.denoiser.process_audio(
                input_wav_path=source_wav,
                output_wav_path=denoised_wav,
                intensity=intensity,
                double_pass=modo_intenso,
                progress_callback=denoise_cb
            )

            # Step 3: Loudness Normalization
            if target_lufs is not None:
                if progress_callback:
                    progress_callback(0.70, f"Aplicando nivelación de volumen EBU R128 ({target_lufs} LUFS)...")
                
                def loudnorm_cb(frac, msg):
                    if progress_callback:
                        # Map loudnorm progress to 0.70 .. 0.90 range
                        progress_callback(0.70 + (frac * 0.20), msg)

                final_wav = str(tmp_dir_p / "final_normalized.wav")
                self.normalizer.normalize(
                    input_wav=denoised_wav,
                    output_wav=final_wav,
                    target_lufs=target_lufs,
                    progress_callback=loudnorm_cb
                )
            else:
                final_wav = denoised_wav

            # Step 4: Save output. Resolve to a writable path first: on Windows the
            # destination can be locked by a media player, Explorer preview, or a
            # cloud-sync client, which otherwise surfaces as an opaque
            # "PermissionError: [Errno 13]" and fails the whole job.
            stem = input_p.stem
            if is_vid:
                out_filename = f"{stem}_MXPAudio{input_p.suffix}"
                final_output_path = self._resolve_writable_path(str(out_dir / out_filename))
                if progress_callback:
                    progress_callback(0.92, "Ensamblando audio limpio en el contenedor de video...")
                self.remux_audio_to_video(str(input_p), final_wav, final_output_path)
            else:
                out_filename = f"{stem}_MXPAudio.wav"
                final_output_path = self._resolve_writable_path(str(out_dir / out_filename))
                if progress_callback:
                    progress_callback(0.95, "Exportando archivo final de audio...")
                self._copy_with_retry(final_wav, final_output_path)

            # Step 5: Build a persistent, always-playable WAV pair for the A/B
            # preview player. The original input might be a video container or a
            # codec pygame can't open (e.g. .MOV, .wma) -- always transcode both
            # sides to plain WAV so playback never depends on the source format.
            preview_dir = Path(tempfile.gettempdir()) / "MXPDenoiser_previews" / uuid.uuid4().hex
            preview_dir.mkdir(parents=True, exist_ok=True)
            preview_original_wav = str(preview_dir / "original.wav")
            preview_processed_wav = str(preview_dir / "processed.wav")

            if is_vid:
                shutil.copyfile(extracted_wav, preview_original_wav)
            else:
                self._make_preview_wav(str(input_p), preview_original_wav)
            shutil.copyfile(final_wav, preview_processed_wav)

            if progress_callback:
                progress_callback(1.0, "Proceso completado exitosamente.")

            return ProcessResult(
                output_path=final_output_path,
                preview_original_wav=preview_original_wav,
                preview_processed_wav=preview_processed_wav
            )
