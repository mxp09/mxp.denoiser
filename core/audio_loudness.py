import os
import json
import re
import subprocess
import logging
from pathlib import Path
from typing import Optional

from mxp_common.binaries import resolve_tool

logger = logging.getLogger("MXPDenoiser.AudioLoudness")

LOUDNESS_PRESETS = {
    "Podcast (-16 LUFS)": -16.0,
    "Streaming (-14 LUFS)": -14.0,
    "Broadcast (-23 LUFS)": -23.0,
    "Desactivado": None
}

class LoudnessNormalizer:
    """
    EBU R128 2-pass loudness normalizer using FFmpeg loudnorm filter.
    """

    def __init__(self, ffmpeg_bin: Optional[str] = None):
        # En la app real, ProcessingPipeline siempre pasa la ruta ya resuelta
        # y verificada. El "ffmpeg" a secas se deja aquí solo como trampa para
        # cualquier instanciación directa (tests, scripts, un futuro refactor)
        # que se olvide de pasarlo — por eso, si no se pasa nada, se resuelve
        # de verdad en vez de asumir que "ffmpeg" está en el PATH.
        self.ffmpeg_bin = ffmpeg_bin or resolve_tool("ffmpeg") or "ffmpeg"

    def normalize(
        self,
        input_wav: str,
        output_wav: str,
        target_lufs: float = -16.0,
        progress_callback=None
    ) -> str:
        """
        Applies 2-pass EBU R128 loudness normalization.

        :param input_wav: Input WAV file path.
        :param output_wav: Output WAV file path.
        :param target_lufs: Target Integrated Loudness in LUFS (e.g. -16.0, -14.0, -23.0).
        :param progress_callback: Optional status callback.
        :return: Path to normalized audio.
        """
        if target_lufs is None:
            logger.info("Loudness normalization disabled. Copying file directly.")
            if input_wav != output_wav:
                import shutil
                shutil.copyfile(input_wav, output_wav)
            return output_wav

        if progress_callback:
            progress_callback(0.1, f"Pasada 1: Midiendo volumen EBU R128 (Target: {target_lufs} LUFS)...")

        # --- PASS 1: Measurement ---
        cmd_pass1 = [
            self.ffmpeg_bin, "-y",
            "-i", input_wav,
            "-af", f"loudnorm=I={target_lufs}:TP=-1.5:LRA=11:print_format=json",
            "-f", "null", "-"
        ]

        logger.info(f"Executing Pass 1 loudnorm measurement: {' '.join(cmd_pass1)}")
        res1 = subprocess.run(
            cmd_pass1,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )

        stderr_output = res1.stderr
        json_match = re.search(r"\{[\s\S]*?\}", stderr_output)
        if not json_match:
            logger.warning("Could not parse JSON from Pass 1 loudnorm output. Falling back to single-pass.")
            measured = {
                "measured_I": "-24.0",
                "measured_TP": "-2.0",
                "measured_LRA": "7.0",
                "measured_thresh": "-34.0",
                "target_offset": "0.0"
            }
        else:
            try:
                measured = json.loads(json_match.group(0))
            except Exception as e:
                logger.error(f"Failed to parse loudnorm JSON: {e}")
                measured = {}

        meas_i = measured.get("input_i", measured.get("measured_I", "-24.0"))
        meas_tp = measured.get("input_tp", measured.get("measured_TP", "-2.0"))
        meas_lra = measured.get("input_lra", measured.get("measured_LRA", "7.0"))
        meas_thresh = measured.get("input_thresh", measured.get("measured_thresh", "-34.0"))
        offset = measured.get("target_offset", "0.0")

        if progress_callback:
            progress_callback(0.6, f"Pasada 2: Aplicando nivelación de volumen a {target_lufs} LUFS...")

        # --- PASS 2: Application ---
        loudnorm_pass2_filter = (
            f"loudnorm=I={target_lufs}:TP=-1.5:LRA=11:"
            f"measured_I={meas_i}:measured_TP={meas_tp}:measured_LRA={meas_lra}:"
            f"measured_thresh={meas_thresh}:offset={offset}:linear=true:print_format=summary"
        )

        cmd_pass2 = [
            self.ffmpeg_bin, "-y",
            "-i", input_wav,
            "-af", loudnorm_pass2_filter,
            "-ar", "48000",
            output_wav
        ]

        logger.info(f"Executing Pass 2 loudnorm application: {' '.join(cmd_pass2)}")
        res2 = subprocess.run(
            cmd_pass2,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        )

        if res2.returncode != 0:
            logger.error(f"Pass 2 loudnorm failed: {res2.stderr}")
            raise RuntimeError(f"Fallo en la normalización de volumen FFmpeg: {res2.stderr}")

        if progress_callback:
            progress_callback(1.0, "Nivelación de volumen completada.")

        return output_wav
