"""
Cobertura de los formatos de entrada que la app se encuentra de verdad.

El corpus de tests anterior solo probaba un WAV PCM sintético generado por el
propio test, así que el fallo que reportaron los usuarios — un audio de
WhatsApp llamado «.wav» que por dentro es AAC — no estaba representado por
ningún lado. Estos casos lo cubren, junto con el resto de formas en que un
archivo puede no ser lo que su extensión dice.

Ejecutar:  .\\.venv\\Scripts\\python.exe tests\\test_input_formats.py
"""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

root_dir = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(root_dir))

from core.audio_pipeline import ProcessingPipeline  # noqa: E402
from mxp_common.binaries import resolve_tool  # noqa: E402

FFMPEG = resolve_tool("ffmpeg")
NO_WINDOW = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0


def _ffmpeg(*args) -> bool:
    """Ejecuta ffmpeg en silencio. Devuelve True si terminó bien."""
    result = subprocess.run(
        [FFMPEG, "-y", "-loglevel", "error", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=NO_WINDOW,
    )
    return result.returncode == 0


def build_fixtures(work_dir: Path) -> dict:
    """
    Genera un archivo por cada forma de entrada que interesa probar.

    Devuelve {nombre_del_caso: (ruta, debe_funcionar)}.
    """
    base = work_dir / "base.wav"
    _ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=2",
            "-ar", "48000", "-ac", "1", str(base))

    fixtures = {}

    # El caso feliz: WAV PCM de verdad. No debería convertirse.
    fixtures["wav_pcm_real"] = (base, True)

    # EL BUG REPORTADO: AAC dentro de un archivo llamado .wav. Es lo que
    # produce WhatsApp al exportar una nota de voz, y lo que provocaba el
    # "Format not recognised." en pantalla.
    aac = work_dir / "aac_real.m4a"
    _ffmpeg("-i", str(base), "-c:a", "aac", "-b:a", "64k", str(aac))
    disfrazado = work_dir / "whatsapp_disfrazado.wav"
    disfrazado.write_bytes(aac.read_bytes())
    fixtures["aac_disfrazado_de_wav"] = (disfrazado, True)
    fixtures["m4a_con_su_extension"] = (aac, True)

    # Opus, el otro formato habitual de nota de voz.
    opus = work_dir / "nota_de_voz.opus"
    _ffmpeg("-i", str(base), "-c:a", "libopus", str(opus))
    fixtures["opus"] = (opus, True)
    opus_disfrazado = work_dir / "opus_disfrazado.wav"
    opus_disfrazado.write_bytes(opus.read_bytes())
    fixtures["opus_disfrazado_de_wav"] = (opus_disfrazado, True)

    # MP3, que libsndfile sí sabe leer: debe pasar sin convertir.
    mp3 = work_dir / "audio.mp3"
    _ffmpeg("-i", str(base), "-c:a", "libmp3lame", str(mp3))
    fixtures["mp3"] = (mp3, True)

    # AMR: formato de nota de voz antiguo que libsndfile no soporta.
    amr = work_dir / "nota_antigua.amr"
    if _ffmpeg("-i", str(base), "-ar", "8000", "-ac", "1", "-c:a", "amr_nb", str(amr)):
        fixtures["amr"] = (amr, True)

    # Casos que DEBEN fallar, pero con un mensaje en español y accionable.
    vacio = work_dir / "vacio.wav"
    vacio.write_bytes(b"")
    fixtures["archivo_vacio"] = (vacio, False)

    basura = work_dir / "no_es_audio.wav"
    basura.write_bytes(b"<html><body>404 Not Found</body></html>" * 20)
    fixtures["html_renombrado_a_wav"] = (basura, False)

    return fixtures


def main() -> int:
    if not FFMPEG:
        print("No se encontró FFmpeg; este test lo necesita para generar los archivos.")
        return 1

    print(f"FFmpeg: {FFMPEG}\n")
    pipeline = ProcessingPipeline()
    fallos = []

    with tempfile.TemporaryDirectory(prefix="mxp_fmt_test_") as work:
        work_dir = Path(work)
        fixtures = build_fixtures(work_dir)

        for nombre, (ruta, debe_funcionar) in fixtures.items():
            tmp = work_dir / f"tmp_{nombre}"
            tmp.mkdir(exist_ok=True)
            try:
                salida = pipeline.prepare_source_audio(str(ruta), tmp)
                import soundfile as sf
                info = sf.info(salida)
                convertido = "convertido" if salida != str(ruta) else "directo   "
                if debe_funcionar and info.frames > 0:
                    print(f"  OK    {nombre:26} {convertido}  {info.frames} frames")
                else:
                    print(f"  FALLA {nombre:26} debía fallar y no falló")
                    fallos.append(nombre)
            except Exception as exc:
                mensaje = str(exc)
                if debe_funcionar:
                    print(f"  FALLA {nombre:26} {mensaje[:70]}")
                    fallos.append(nombre)
                elif "Format not recognised" in mensaje:
                    # El objetivo no es solo que falle, sino que no vuelva a
                    # escupir el mensaje crudo de libsndfile en inglés.
                    print(f"  FALLA {nombre:26} error sin traducir: {mensaje[:50]}")
                    fallos.append(nombre)
                else:
                    print(f"  OK    {nombre:26} rechazado con mensaje claro")

    print()
    if fallos:
        print(f"{len(fallos)} caso(s) con problemas: {', '.join(fallos)}")
        return 1
    print(f"Los {len(fixtures)} casos pasan.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
