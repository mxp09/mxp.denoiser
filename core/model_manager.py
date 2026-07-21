import os
import sys
import logging
from pathlib import Path

logger = logging.getLogger("MXPDenoiser.ModelManager")

class ModelManager:
    """
    Manages local storage and caching for DeepFilterNet AI model weights.
    Ensures 100% offline usage after the initial download into %LOCALAPPDATA%/MXPDenoiser/models.
    """

    def __init__(self, custom_models_dir: str = None):
        if custom_models_dir:
            self.models_dir = Path(custom_models_dir)
        else:
            local_appdata = os.environ.get("LOCALAPPDATA", os.path.expanduser("~/.cache"))
            self.models_dir = Path(local_appdata) / "MXPDenoiser" / "models"
        
        self.models_dir.mkdir(parents=True, exist_ok=True)
        # Point DeepFilterNet / libdf cache dir to our local path if needed
        os.environ["DF_CACHE_DIR"] = str(self.models_dir)

    def get_models_dir(self) -> Path:
        return self.models_dir

    def is_model_available(self, model_name: str = "DeepFilter3") -> bool:
        """
        Check if model weights are already cached locally.
        """
        # DeepFilterNet downloads model zip or tar files under DF_CACHE_DIR or default torch cache
        # If cache directory has files, we assume model weights exist
        model_files = list(self.models_dir.glob("*"))
        if model_files:
            return True
        return False

    def ensure_model_loaded(self, progress_callback=None):
        """
        Initializes or loads DeepFilterNet model, calling progress_callback if provided.
        """
        logger.info(f"Checking DeepFilterNet model in {self.models_dir}")
        if progress_callback:
            progress_callback(0.1, "Cargando motor de Inteligencia Artificial...")

        try:
            from df import init_df
            # DeepFilter3 is default full-band 48kHz model.
            # log_level="none" skips DeepFilterNet's internal loguru setup entirely:
            # that setup (a) writes to sys.stdout/sys.stderr, which are None in a
            # windowed/no-console app and crash loguru, and (b) shells out to `git`
            # to log a commit hash, which raises FileNotFoundError on a machine
            # without git installed. We have our own logging; we don't need theirs.
            model, df_state, _ = init_df(post_filter=True, log_file=None, log_level="none")

            if progress_callback:
                progress_callback(1.0, "Modelo IA listo.")
            return model, df_state
        except (ImportError, ModuleNotFoundError) as e:
            logger.error(f"Dependencias de IA faltantes: {e}", exc_info=True)
            raise RuntimeError(
                "No se pudieron cargar las librerías de Inteligencia Artificial "
                "(torch/DeepFilterNet). La instalación parece estar corrupta o "
                "incompleta. Reinstala la aplicación."
            ) from e
        except (ConnectionError, TimeoutError, OSError) as e:
            logger.error(f"Error de red/E-S al descargar el modelo: {e}", exc_info=True)
            raise RuntimeError(
                "No se pudo descargar el modelo de IA. Revisa tu conexión a "
                "internet e inténtalo de nuevo."
            ) from e
        except Exception as e:
            logger.error(f"Error al inicializar modelo DeepFilterNet: {e}", exc_info=True)
            raise RuntimeError(
                f"No se pudo inicializar el modelo de IA (detalle técnico: {e}). "
                "Intenta reiniciar la aplicación; si el problema persiste, borra la "
                f"carpeta de caché del modelo y vuelve a intentar."
            ) from e
