import os
import sys
import logging
from pathlib import Path

# La raiz del proyecto va en sys.path antes que nada, para que `mxp_common`
# (el modulo compartido de la suite) sea importable igual ejecutando el .pyw
# que desde el ejecutable congelado.
_ROOT = os.path.dirname(os.path.abspath(__file__))
if _ROOT not in sys.path:
    sys.path.insert(0, _ROOT)

# When packaged as a windowed app (PyInstaller console=False) or launched via
# pythonw.exe, sys.stdout/sys.stderr are None (no console attached). Several
# dependencies (e.g. DeepFilterNet's loguru-based logger) write to them
# unconditionally and crash with "Cannot log to objects of type 'NoneType'"
# if left unset. Redirect to a null sink before anything else imports.
if sys.stdout is None:
    sys.stdout = open(os.devnull, "w")
if sys.stderr is None:
    sys.stderr = open(os.devnull, "w")

# Setup logging. Anchor to the executable's/script's own directory rather
# than the current working directory, since a shortcut or launcher can start
# the process with an arbitrary CWD and logs would otherwise land somewhere
# the user can't find (or that's not writable).
if getattr(sys, "frozen", False):
    app_dir = Path(sys.executable).resolve().parent
else:
    app_dir = Path(__file__).resolve().parent
logs_dir = app_dir / "logs"
logs_dir.mkdir(parents=True, exist_ok=True)

out_log = logs_dir / "out.txt"
err_log = logs_dir / "err.txt"

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    handlers=[
        logging.FileHandler(out_log, encoding="utf-8"),
        logging.StreamHandler(sys.stdout)
    ]
)

logger = logging.getLogger("MXPDenoiser.Main")

def main():
    # El instalador nos invoca con --setup-deps para dejar FFmpeg listo. En ese
    # modo no se abre ninguna ventana: se instala, se verifica ejecutando el
    # binario y se devuelve un codigo de salida que el instalador comprueba.
    from mxp_common.bootstrap import maybe_run_from_argv
    maybe_run_from_argv(need_engine=False)

    logger.info("Starting MXP Denoiser Application...")
    try:
        from gui.main_window import MXPDenoiserApp
        app = MXPDenoiserApp()
        app.mainloop()
    except Exception as e:
        logger.critical(f"Unhandled exception in main app loop: {e}", exc_info=True)
        with open(err_log, "a", encoding="utf-8") as f:
            f.write(f"Unhandled exception: {e}\n")
        raise e

if __name__ == "__main__":
    main()
