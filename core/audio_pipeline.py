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
from mxp_common.binaries import resolve_tool

logger = logging.getLogger("MXPDenoiser.AudioPipeline")

# Carpeta donde se dejan los pares de WAV para el reproductor A/B. Vive fuera
# del TemporaryDirectory de cada `process_file` a propósito, porque la
# reproducción tiene que sobrevivir después de que la función termine — pero
# eso significa que nadie la borra sola. Se centraliza aquí para que tanto
# quien la crea (`process_file`) como quien la barre al arrancar
# (`sweep_stale_previews`) usen exactamente la misma ruta.
PREVIEWS_ROOT = Path(tempfile.gettempdir()) / "MXPDenoiser_previews"


def sweep_stale_previews(keep: Optional[str] = None):
    """
    Borra las carpetas de vista previa que hayan quedado de sesiones
    anteriores (p. ej. si la app se cerró de golpe a mitad de proceso).

    Sin esto, cada archivo procesado deja dos WAV PCM sin comprimir en
    %TEMP% para siempre — con procesamiento por lotes, esto crecía sin límite
    sesión tras sesión. `keep` permite conservar la carpeta que la sesión
    actual sigue usando, para poder llamarse también al vuelo.
    """
    if not PREVIEWS_ROOT.is_dir():
        return
    for entry in PREVIEWS_ROOT.iterdir():
        if keep and entry.name == keep:
            continue
        try:
            shutil.rmtree(entry, ignore_errors=True)
        except Exception:
            pass  # un archivo bloqueado no debe impedir el resto de la limpieza


@dataclass
class ProcessResult:
    output_path: str
    preview_original_wav: str
    preview_processed_wav: str

VIDEO_EXTENSIONS = {".mp4", ".mkv", ".mov", ".avi", ".webm", ".flv", ".wmv", ".m4v"}
# No hay AUDIO_EXTENSIONS: desde que el enrutado de entrada pasó a decidirse
# por CONTENIDO (ver prepare_source_audio/_is_readable_audio más abajo), una
# lista de extensiones de audio no tiene ningún papel que jugar aquí. Había
# una declarada y nunca usada — la extensión solo importa para VIDEO_EXTENSIONS,
# que decide si hay que remuxar la salida contra el contenedor original.

class ProcessingPipeline:
    """
    Master processing pipeline:
    1. Video audio extraction (FFmpeg)
    2. AI Voice Denoising (DeepFilterNet)
    3. 2-pass Loudness Normalization (FFmpeg loudnorm)
    4. Video remux / Audio export
    """

    def __init__(self, ffmpeg_bin: Optional[str] = None):
        # Antes esto era literalmente la cadena "ffmpeg" y se confiaba en el
        # PATH del sistema. En una máquina limpia eso significa que todo el
        # procesamiento de vídeo y toda la nivelación de volumen revientan con
        # un FileNotFoundError sin ningún handler. Ahora se resuelve mirando
        # junto al ejecutable, en AppData y en el PATH, verificando además que
        # el binario responda.
        self.ffmpeg_bin = ffmpeg_bin or resolve_tool("ffmpeg") or "ffmpeg"
        self.ffprobe_bin = resolve_tool("ffprobe") or "ffprobe"
        self.denoiser = AudioDenoiser()
        self.normalizer = LoudnessNormalizer(ffmpeg_bin=self.ffmpeg_bin)

    def is_video(self, file_path: str) -> bool:
        ext = Path(file_path).suffix.lower()
        return ext in VIDEO_EXTENSIONS

    def _is_readable_audio(self, file_path: str) -> bool:
        """
        ¿Puede el motor de IA leer este archivo directamente?

        Se comprueba abriéndolo de verdad con soundfile, que es exactamente la
        librería que usa DeepFilterNet por debajo. Mirar la extensión no sirve:
        un audio de WhatsApp llamado «.wav» suele llevar dentro AAC, M4A o AMR,
        formatos que libsndfile no sabe decodificar. Ese desajuste entre lo que
        dice el nombre y lo que hay dentro es justo el que producía el
        «Format not recognised.» en pantalla.
        """
        try:
            import soundfile as sf
            info = sf.info(file_path)
            return info.frames > 0
        except Exception as exc:
            logger.info(f"'{Path(file_path).name}' no es legible directamente ({exc}); "
                        f"se convertirá con FFmpeg.")
            return False

    def transcode_to_wav(self, input_path: str, output_wav_path: str) -> str:
        """
        Convierte cualquier audio a WAV PCM 16 bits a 48 kHz.

        Es la misma normalización que ya se hacía para los vídeos; el error
        estaba en que a las entradas de audio no se les aplicaba nunca.
        """
        logger.info(f"Transcoding audio to PCM WAV: {input_path}")
        cmd = [
            self.ffmpeg_bin, "-y",
            "-i", input_path,
            "-vn",
            "-acodec", "pcm_s16le",
            "-ar", "48000",
            output_wav_path,
        ]
        try:
            res = subprocess.run(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
            )
        except FileNotFoundError:
            raise RuntimeError(
                "No se encuentra FFmpeg, que hace falta para leer este archivo. "
                "Cierra la aplicación y vuelve a abrirla para que lo instale, "
                "o reinstálala si el problema continúa."
            )

        if res.returncode != 0 or not os.path.exists(output_wav_path):
            raise RuntimeError(
                f"No se pudo leer el audio de '{Path(input_path).name}'. "
                f"El archivo puede estar dañado o incompleto (por ejemplo, si la "
                f"descarga se cortó a medias). Prueba a volver a descargarlo o a "
                f"exportarlo de nuevo."
            )
        return output_wav_path

    def prepare_source_audio(self, input_path: str, tmp_dir: Path,
                             progress_callback: Optional[Callable] = None) -> str:
        """
        Deja el archivo de entrada en un formato que el modelo pueda leer.

        Tres caminos:
          · Vídeo            -> se extrae la pista de audio (como antes).
          · Audio legible    -> se usa tal cual, sin perder tiempo ni calidad.
          · Audio no legible -> se convierte con FFmpeg.

        La versión anterior decidía solo por la extensión: cualquier cosa que no
        estuviera en VIDEO_EXTENSIONS iba cruda al modelo de IA. Por eso un
        «.wav» de WhatsApp, que por dentro es AAC, moría con un mensaje en
        inglés de libsndfile — teniendo FFmpeg ya invocado en otros cuatro
        puntos de este mismo archivo, sin llegar nunca a usarse aquí.
        """
        if self.is_video(input_path):
            if progress_callback:
                progress_callback(0.05, "Extrayendo audio del video...")
            extracted = str(tmp_dir / "extracted.wav")
            return self.extract_audio_from_video(input_path, extracted)

        if self._is_readable_audio(input_path):
            return input_path

        if progress_callback:
            progress_callback(0.05, "Convirtiendo el audio a un formato compatible...")
        converted = str(tmp_dir / "converted.wav")
        return self.transcode_to_wav(input_path, converted)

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

        with tempfile.TemporaryDirectory(prefix="mxp_denoise_") as tmp_dir:
            tmp_dir_p = Path(tmp_dir)

            # Step 1: Prepare audio input
            # is_vid decide el formato de SALIDA (remux al contenedor original
            # o exportar WAV). La ENTRADA ya no se enruta por extension: de eso
            # se encarga prepare_source_audio mirando el contenido real.
            is_vid = self.is_video(str(input_p))
            source_wav = self.prepare_source_audio(
                str(input_p), tmp_dir_p, progress_callback
            )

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
            preview_dir = PREVIEWS_ROOT / uuid.uuid4().hex
            preview_dir.mkdir(parents=True, exist_ok=True)
            preview_original_wav = str(preview_dir / "original.wav")
            preview_processed_wav = str(preview_dir / "processed.wav")

            if is_vid:
                shutil.copyfile(source_wav, preview_original_wav)
            else:
                # Se parte de source_wav, no del archivo original: si hubo que
                # convertirlo, el original sigue siendo ilegible para el
                # reproductor y la vista previa saldria vacia.
                self._make_preview_wav(source_wav, preview_original_wav)
            shutil.copyfile(final_wav, preview_processed_wav)

            if progress_callback:
                progress_callback(1.0, "Proceso completado exitosamente.")

            return ProcessResult(
                output_path=final_output_path,
                preview_original_wav=preview_original_wav,
                preview_processed_wav=preview_processed_wav
            )
