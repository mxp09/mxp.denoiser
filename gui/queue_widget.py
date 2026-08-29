import os
import subprocess
import customtkinter as ctk
from typing import Callable, Optional

class QueueItemCard(ctk.CTkFrame):
    """
    Minimalist card representing a single file in the processing queue.
    """

    def __init__(
        self,
        master,
        file_path: str,
        on_remove: Callable[["QueueItemCard"], None],
        on_play_ab: Optional[Callable[[str, str], None]] = None,
        **kwargs
    ):
        super().__init__(
            master,
            fg_color="#12141F",
            corner_radius=10,
            border_color="#242938",
            border_width=1,
            **kwargs
        )

        self.file_path = file_path
        self.output_path = None
        self.preview_original_wav = None
        self.preview_processed_wav = None
        self.on_remove = on_remove
        self.on_play_ab = on_play_ab

        filename = os.path.basename(file_path)
        ext = os.path.splitext(filename)[1].upper().replace(".", "")

        # Top Info Bar
        info_frame = ctk.CTkFrame(self, fg_color="transparent")
        info_frame.pack(fill="x", padx=14, pady=(10, 4))

        # Format Tag
        tag_color = "#24123A" if ext in ["MP4", "MKV", "MOV", "AVI"] else "#1E293B"
        tag_text_color = "#B026FF" if ext in ["MP4", "MKV", "MOV", "AVI"] else "#38BDF8"
        self.tag_label = ctk.CTkLabel(
            info_frame,
            text=f" {ext} ",
            font=ctk.CTkFont(family="Inter", size=10, weight="bold"),
            fg_color=tag_color,
            text_color=tag_text_color,
            corner_radius=4
        )
        self.tag_label.pack(side="left", padx=(0, 8))

        # File Name
        self.name_label = ctk.CTkLabel(
            info_frame,
            text=filename,
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color="#FFFFFF",
            anchor="w"
        )
        self.name_label.pack(side="left", fill="x", expand=True)

        # Status text
        self.status_label = ctk.CTkLabel(
            info_frame,
            text="En cola",
            font=ctk.CTkFont(family="Inter", size=11),
            text_color="#8E8E93"
        )
        self.status_label.pack(side="right", padx=(8, 0))

        # Progress bar
        self.progress_bar = ctk.CTkProgressBar(
            self,
            height=5,
            corner_radius=3,
            fg_color="#262B42",
            progress_color="#B026FF"
        )
        self.progress_bar.set(0.0)
        self.progress_bar.pack(fill="x", padx=14, pady=(4, 8))

        # Full error detail (hidden unless processing fails) -- wraps instead of
        # truncating so the specific, actionable message actually reaches the user.
        self.error_detail_label = ctk.CTkLabel(
            self,
            text="",
            font=ctk.CTkFont(family="Inter", size=11),
            text_color="#FF453A",
            justify="left",
            anchor="w",
            wraplength=380
        )

        # Bottom Actions Bar
        self.actions_frame = ctk.CTkFrame(self, fg_color="transparent")
        self.actions_frame.pack(fill="x", padx=14, pady=(0, 10))

        self.ab_btn = ctk.CTkButton(
            self.actions_frame,
            text="🎧 Escuchar A/B",
            width=100,
            height=26,
            corner_radius=6,
            fg_color="#242938",
            hover_color="#2E3348",
            text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            state="disabled",
            command=self._on_ab_click
        )
        self.ab_btn.pack(side="left", padx=(0, 8))

        self.folder_btn = ctk.CTkButton(
            self.actions_frame,
            text="📁 Abrir Carpeta",
            width=100,
            height=26,
            corner_radius=6,
            fg_color="#242938",
            hover_color="#2E3348",
            text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            state="disabled",
            command=self._on_folder_click
        )
        self.folder_btn.pack(side="left")

        self.remove_btn = ctk.CTkButton(
            self.actions_frame,
            text="✕",
            width=26,
            height=26,
            corner_radius=6,
            fg_color="transparent",
            hover_color="#331818",
            text_color="#FF453A",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            command=lambda: self.on_remove(self)
        )
        self.remove_btn.pack(side="right")

    def set_progress(self, fraction: float, status_msg: str):
        # Red de seguridad: el hilo de procesamiento llama a estos métodos vía
        # `after()` con una referencia a esta tarjeta tomada al empezar el
        # lote. Si mientras tanto la ventana se cerró (o, en el caso normal,
        # la tarjeta ya está protegida contra quitarse a mitad de proceso —
        # ver `is_processing` en main_window.py), tocar un widget destruido
        # lanza `TclError` y el resultado real del archivo se pierde en
        # silencio. Comprobar `winfo_exists()` antes de tocar nada evita eso.
        if not self.winfo_exists():
            return
        self.progress_bar.set(fraction)
        self.status_label.configure(text=status_msg)
        if fraction >= 1.0:
            self.status_label.configure(text_color="#30D158")  # Green success
        elif fraction > 0.0:
            self.status_label.configure(text_color="#B026FF")  # Purple active

    def set_completed(self, output_path: str, preview_original_wav: str = None, preview_processed_wav: str = None):
        if not self.winfo_exists():
            return
        self.output_path = output_path
        self.preview_original_wav = preview_original_wav
        self.preview_processed_wav = preview_processed_wav
        self.progress_bar.set(1.0)
        self.status_label.configure(text="✓ Completado", text_color="#30D158")
        self.ab_btn.configure(state="normal")
        self.folder_btn.configure(state="normal")

    def set_failed(self, error_msg: str):
        if not self.winfo_exists():
            return
        self.status_label.configure(text="❌ Error", text_color="#FF453A")
        self.progress_bar.configure(progress_color="#FF453A")
        self.error_detail_label.configure(text=error_msg)
        self.error_detail_label.pack(fill="x", padx=14, pady=(0, 10))

    def set_removable(self, removable: bool):
        """
        Habilita/deshabilita el botón ✕.

        Se deshabilita mientras la app está procesando: quitar una tarjeta a
        mitad de proceso no cancela el trabajo (sigue corriendo en el hilo de
        fondo), solo hace que su resultado, cuando llegue, no tenga dónde
        mostrarse.
        """
        self.remove_btn.configure(state="normal" if removable else "disabled")

    def _on_ab_click(self):
        if self.preview_original_wav and self.preview_processed_wav and self.on_play_ab:
            self.on_play_ab(self.preview_original_wav, self.preview_processed_wav)

    def _on_folder_click(self):
        if self.output_path and os.path.exists(self.output_path):
            folder = os.path.dirname(self.output_path)
            subprocess.run(["explorer", "/select,", os.path.normpath(self.output_path)])
