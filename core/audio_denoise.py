import os
import logging
import torch
import numpy as np
from pathlib import Path
from core.model_manager import ModelManager

logger = logging.getLogger("MXPDenoiser.AudioDenoise")

class AudioDenoiser:
    """
    Core voice denoise engine using DeepFilterNet (DeepFilter3).
    Supports intensity blending (0.0 to 1.0) to prevent artificial/underwater artifacts.
    """

    def __init__(self, model_manager: ModelManager = None):
        self.model_manager = model_manager or ModelManager()
        self.model = None
        self.df_state = None

    def _ensure_loaded(self):
        if self.model is None or self.df_state is None:
            logger.info("Initializing DeepFilterNet model...")
            self.model, self.df_state = self.model_manager.ensure_model_loaded()

    def process_audio(
        self,
        input_wav_path: str,
        output_wav_path: str,
        atten_lim_db: float = None,
        intensity: float = 0.85,
        double_pass: bool = False,
        progress_callback=None
    ) -> str:
        """
        Denoise WAV audio file using DeepFilterNet Python API.

        :param input_wav_path: Path to input 48kHz WAV audio.
        :param output_wav_path: Path where cleaned WAV should be saved.
        :param atten_lim_db: Max attenuation limit in dB (e.g. 10 to 100 dB). None for default
            (no cap -- the strongest single-pass suppression the model supports).
        :param intensity: Blend ratio between original audio (0.0) and denoised audio (1.0).
        :param double_pass: "Modo Intenso". Runs the DeepFilterNet enhancer a second time over
            its own output to catch residual noise the first pass left behind. This is plain
            DeepFilterNet run twice, not a different/heavier model (Resemble Enhance was
            evaluated and is impractical on this CPU-only setup -- see model_manager notes).
            More aggressive but can introduce "underwater"/muffled artifacts on already-clean audio.
        :param progress_callback: Optional callable for reporting progress percentage (0.0 to 1.0).
        :return: Absolute path of output_wav_path.
        """
        self._ensure_loaded()
        from df.enhance import enhance
        from df.io import load_audio, save_audio

        if progress_callback:
            progress_callback(0.1, "Cargando audio en memoria...")

        logger.info(f"Loading audio file: {input_wav_path}")
        # load_audio resamples to 48kHz mono/stereo expected by model
        sr = self.df_state.sr()
        try:
            audio, meta = load_audio(input_wav_path, sr=sr)
        except Exception as exc:
            # Esta era la única etapa del pipeline sin captura de excepciones,
            # así que el error crudo de libsndfile ("Error opening '...':
            # Format not recognised.") aterrizaba en inglés y sin contexto en
            # la tarjeta roja de la interfaz. El pipeline ya convierte la
            # entrada antes de llegar aquí, así que si esto falla es que el
            # archivo está realmente dañado.
            raise RuntimeError(
                f"No se pudo leer el audio de '{Path(input_wav_path).name}'. "
                f"El archivo parece estar dañado o incompleto. Prueba a "
                f"volver a descargarlo o a exportarlo de nuevo. "
                f"(detalle técnico: {exc})"
            )

        if progress_callback:
            progress_callback(0.3, "Aplicando reducción de ruido IA (DeepFilterNet)...")

        # Enhance audio using DeepFilterNet API
        logger.info("Enhancing audio with DeepFilterNet...")
        enhanced_audio = enhance(self.model, self.df_state, audio, atten_lim_db=atten_lim_db)

        if double_pass:
            if progress_callback:
                progress_callback(0.55, "Modo Intenso: aplicando una segunda pasada de reducción de ruido IA...")
            logger.info("Modo Intenso: applying second DeepFilterNet pass over its own output...")
            enhanced_audio = enhance(self.model, self.df_state, enhanced_audio, atten_lim_db=atten_lim_db)

        if progress_callback:
            progress_callback(0.8, "Mezclando intensidad y aplicando suavizado...")

        # Apply intensity blend: (1 - intensity) * original + intensity * enhanced
        intensity = max(0.0, min(1.0, float(intensity)))
        if intensity < 1.0:
            logger.info(f"Blending audio with intensity ratio: {intensity:.2f}")
            # Ensure shape compatibility
            if audio.shape == enhanced_audio.shape:
                final_audio = (1.0 - intensity) * audio + intensity * enhanced_audio
            else:
                final_audio = enhanced_audio
        else:
            final_audio = enhanced_audio

        if progress_callback:
            progress_callback(0.9, "Guardando archivo procesado...")

        # Save enhanced audio
        os.makedirs(os.path.dirname(os.path.abspath(output_wav_path)), exist_ok=True)
        save_audio(output_wav_path, final_audio, sr)
        logger.info(f"Saved denoised audio to: {output_wav_path}")

        if progress_callback:
            progress_callback(1.0, "Reducción de ruido completada.")

        return str(Path(output_wav_path).resolve())
