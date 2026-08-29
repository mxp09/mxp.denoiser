import os
import sys
import threading
import logging
import customtkinter as ctk
from PIL import Image
from tkinterdnd2 import TkinterDnD, DND_FILES
from typing import List, Dict

from core.audio_pipeline import ProcessingPipeline
from core.audio_loudness import LOUDNESS_PRESETS
from gui.player_widget import ABPlayerWidget
from gui.queue_widget import QueueItemCard
from mxp_common.version import __version__

logger = logging.getLogger("MXPDenoiser.MainWindow")


def resource_path(relative_path: str) -> str:
    """Resolves a bundled asset path both in dev mode and inside the frozen .exe."""
    if getattr(sys, "frozen", False):
        base_path = sys._MEIPASS
    else:
        base_path = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return os.path.join(base_path, relative_path)

class TkDNDWrapper(ctk.CTk, TkinterDnD.DnDWrapper):
    """CustomTkinter root window with TkinterDnD support."""
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.TkdndVersion = TkinterDnD._require(self)

class MXPDenoiserApp(TkDNDWrapper):
    """
    Main Window for MXP Denoiser application.
    """

    def __init__(self):
        super().__init__()

        # --- WINDOW CONFIGURATION ---
        self.title("MXP DENOISER | AI Voice Speech Enhancer")
        self.geometry("1100x780")
        self.minsize(950, 680)
        ctk.set_appearance_mode("dark")

        # Palette -- sampled from assets/logo.png (purple "M" on a dark navy
        # gradient with a blue glow)
        self.bg_darkest = "#07080F"
        self.bg_card = "#141826"
        self.mxp_primary = "#B026FF"
        self.mxp_primary_hover = "#C65DFF"
        self.border_subtle = "#262B3A"

        self.configure(fg_color=self.bg_darkest)

        try:
            self.iconbitmap(resource_path(os.path.join("assets", "logo.ico")))
        except Exception as e:
            logger.warning(f"Could not set window icon: {e}")

        # Pipeline engine
        self.pipeline = ProcessingPipeline()

        # State
        self.queue_cards: List[QueueItemCard] = []
        self.is_processing = False
        self._ffmpeg_ready = True
        self._current_preview_dir: str | None = None  # carpeta A/B en uso, para poder borrar la anterior

        # --- LAYOUT BUILD ---
        self._build_header()
        self._build_main_body()

        # Enable Drag & Drop
        self.drop_target_register(DND_FILES)
        self.dnd_bind("<<Drop>>", self.on_files_dropped)

        # --- SERVICIOS DE ARRANQUE ---
        self._ensure_ffmpeg()
        self._check_for_updates()

        # Barrer previews de sesiones anteriores (p. ej. si la app se cerró
        # de golpe a mitad de un lote y no llegó a borrar las suyas).
        try:
            from core.audio_pipeline import sweep_stale_previews
            sweep_stale_previews()
        except Exception:
            logger.warning("No se pudieron limpiar las vistas previas antiguas", exc_info=True)

    def _ensure_ffmpeg(self):
        """
        Comprueba que FFmpeg esté disponible y lo descarga si falta.

        Esta app nunca ha traído FFmpeg ni lo ha buscado: todas las llamadas
        usaban la cadena "ffmpeg" a secas confiando en el PATH del sistema. En
        el equipo de desarrollo funcionaba de casualidad, porque winget lo había
        instalado para otra cosa. En una máquina limpia, todo el procesamiento
        de vídeo y toda la nivelación de volumen morían con un
        FileNotFoundError sin ningún handler que lo explicara.
        """
        from mxp_common.binaries import FFmpegManager

        manager = FFmpegManager()
        if manager.is_ready():
            self.pipeline.ffmpeg_bin = manager.ffmpeg
            self.pipeline.ffprobe_bin = manager.ffprobe
            self.pipeline.normalizer.ffmpeg_bin = manager.ffmpeg
            return

        self._ffmpeg_ready = False
        self.process_hint_lbl.configure(
            text="⏳ Descargando FFmpeg (necesario para leer audio y vídeo)...",
            text_color="#FF9F0A",
        )

        def report(message, percent):
            self.after(0, lambda: self.process_hint_lbl.configure(text=f"⏳ {message}"))

        def work():
            ok = FFmpegManager(report).ensure()
            self.after(0, self._on_ffmpeg_ready, ok)

        threading.Thread(target=work, daemon=True).start()

    def _on_ffmpeg_ready(self, ok: bool):
        """Vuelta al hilo de Tk tras instalar FFmpeg."""
        from mxp_common.binaries import FFmpegManager

        self._ffmpeg_ready = ok
        if ok:
            manager = FFmpegManager()
            self.pipeline.ffmpeg_bin = manager.ffmpeg
            self.pipeline.ffprobe_bin = manager.ffprobe
            self.pipeline.normalizer.ffmpeg_bin = manager.ffmpeg
            self.process_hint_lbl.configure(text="✅ Todo listo.", text_color="#30D158")
        else:
            self.process_hint_lbl.configure(
                text="❌ No se pudo instalar FFmpeg. Revisa tu conexión a internet "
                     "y vuelve a abrir la aplicación.",
                text_color="#FF453A",
            )

    def _check_for_updates(self):
        """Avisa si hay versión nueva. En segundo plano y sin molestar si no hay."""
        try:
            from mxp_common.update_dialog import attach_update_check
            attach_update_check(
                self,
                palette={
                    "bg": self.bg_card,
                    "surface": "#24123A",
                    "border": "#3A2A50",
                    "text": "#FFFFFF",
                    "text_muted": "#A0A0A8",
                    "accent": self.mxp_primary,
                    "accent_hover": self.mxp_primary,
                    "accent_text": "#000000",
                    "error": "#FF453A",
                },
            )
        except Exception:
            pass  # el updater nunca puede impedir que la app arranque

    def _build_header(self):
        header_frame = ctk.CTkFrame(self, fg_color=self.bg_card, corner_radius=0, height=70)
        header_frame.pack(fill="x", side="top")

        # Logo & Title
        title_box = ctk.CTkFrame(header_frame, fg_color="transparent")
        title_box.pack(side="left", padx=24, pady=12)

        try:
            logo_pil = Image.open(resource_path(os.path.join("assets", "logo.png")))
            self.logo_image = ctk.CTkImage(light_image=logo_pil, dark_image=logo_pil, size=(40, 40))
            logo_icon_label = ctk.CTkLabel(title_box, image=self.logo_image, text="")
            logo_icon_label.pack(side="left", padx=(0, 10))
        except Exception as e:
            logger.warning(f"Could not load logo image: {e}")

        logo_label = ctk.CTkLabel(
            title_box,
            text="MXP DENOISER",
            font=ctk.CTkFont(family="Inter", size=20, weight="bold"),
            text_color=self.mxp_primary
        )
        logo_label.pack(side="left", padx=(0, 10))

        badge = ctk.CTkLabel(
            title_box,
            text=f" v{__version__} ",
            font=ctk.CTkFont(family="Inter", size=10, weight="bold"),
            fg_color="#24123A",
            text_color=self.mxp_primary,
            corner_radius=4
        )
        badge.pack(side="left", padx=(0, 15))

        subtitle = ctk.CTkLabel(
            title_box,
            text="Quita el ruido de fondo de tu audio o video, 100% en tu computadora",
            font=ctk.CTkFont(family="Inter", size=12),
            text_color="#8E8E93"
        )
        subtitle.pack(side="left")

    def _build_main_body(self):
        # 3-step guide, so a first-time user knows exactly what to do without reading
        # anything else. Packed BEFORE body_frame so it claims its slot at the top;
        # body_frame's expand=True would otherwise swallow all space first and push
        # this to the bottom of the window.
        steps_bar = ctk.CTkFrame(self, fg_color="transparent")
        steps_bar.pack(fill="x", padx=20, pady=(8, 4), side="top")
        ctk.CTkLabel(
            steps_bar,
            text="① Arrastra tu archivo   →   ② Presiona \"Limpiar Audio\"   →   ③ Escucha el Antes/Después abajo",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color=self.mxp_primary
        ).pack(anchor="w")

        # Master container with 2 columns: Left (Dropzone & Settings), Right (Queue & AB Player)
        body_frame = ctk.CTkFrame(self, fg_color="transparent")
        body_frame.pack(fill="both", expand=True, padx=20, pady=(0, 20), side="top")

        # LEFT COLUMN (Controls & Settings)
        left_col = ctk.CTkFrame(body_frame, fg_color="transparent", width=420)
        left_col.pack(side="left", fill="both", padx=(0, 12))
        left_col.pack_propagate(False)

        # 1. Drag & Drop Card
        self.drop_zone = ctk.CTkFrame(
            left_col,
            fg_color="#11141F",
            corner_radius=14,
            border_color=self.border_subtle,
            border_width=2
        )
        self.drop_zone.pack(fill="x", pady=(0, 14))

        dz_label = ctk.CTkLabel(
            self.drop_zone,
            text="🎙️\nSuelta aquí tu archivo de audio o video",
            font=ctk.CTkFont(family="Inter", size=15, weight="bold"),
            text_color="#FFFFFF"
        )
        dz_label.pack(pady=(28, 6))

        dz_sub = ctk.CTkLabel(
            self.drop_zone,
            text="Audio y video: WAV, MP3, M4A, OPUS, notas de voz de WhatsApp, MP4, MKV, MOV...",
            font=ctk.CTkFont(family="Inter", size=11),
            text_color="#6E6E73"
        )
        dz_sub.pack(pady=(0, 16))

        self.btn_select_files = ctk.CTkButton(
            self.drop_zone,
            text="📂 O busca tu archivo aquí",
            corner_radius=8,
            height=34,
            fg_color="#1C2030",
            hover_color="#2E3348",
            text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            command=self.select_files_dialog
        )
        self.btn_select_files.pack(pady=(0, 24))

        # 2. Settings Card
        settings_card = ctk.CTkFrame(
            left_col,
            fg_color=self.bg_card,
            corner_radius=14,
            border_color=self.border_subtle,
            border_width=1
        )
        settings_card.pack(fill="x", pady=(0, 14))

        st_title = ctk.CTkLabel(
            settings_card,
            text="AJUSTES (los valores por defecto ya funcionan bien)",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            text_color="#8E8E93"
        )
        st_title.pack(anchor="w", padx=16, pady=(14, 10))

        # Noise Intensity Slider
        self.intensity_hdr = ctk.CTkFrame(settings_card, fg_color="transparent")
        self.intensity_hdr.pack(fill="x", padx=16)

        intensity_lbl = ctk.CTkLabel(
            self.intensity_hdr,
            text="¿Cuánto ruido quitar?",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color="#FFFFFF"
        )
        intensity_lbl.pack(side="left")

        self.intensity_val_lbl = ctk.CTkLabel(
            self.intensity_hdr,
            text="85%",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color=self.mxp_primary
        )
        self.intensity_val_lbl.pack(side="right")

        self.intensity_slider = ctk.CTkSlider(
            settings_card,
            from_=0.10,
            to=1.00,
            number_of_steps=18,
            button_color=self.mxp_primary,
            button_hover_color=self.mxp_primary_hover,
            progress_color=self.mxp_primary,
            fg_color="#262B42",
            command=self.on_slider_change
        )
        self.intensity_slider.set(0.85)
        self.intensity_slider.pack(fill="x", padx=16, pady=(6, 12))

        # Preset Buttons (Suave, Balanceado, Máximo) -- highlighted state always
        # reflects whichever value the slider currently holds.
        presets_box = ctk.CTkFrame(settings_card, fg_color="transparent")
        presets_box.pack(fill="x", padx=16, pady=(0, 14))

        self.preset_buttons = {}

        self.preset_buttons[0.50] = ctk.CTkButton(
            presets_box, text="Suave (50%)", width=100, height=26, corner_radius=6,
            font=ctk.CTkFont(size=10, weight="bold"), command=lambda: self.set_preset(0.50)
        )
        self.preset_buttons[0.50].pack(side="left", padx=(0, 6))

        self.preset_buttons[0.85] = ctk.CTkButton(
            presets_box, text="Balanceado (85%)", width=120, height=26, corner_radius=6,
            font=ctk.CTkFont(size=10, weight="bold"), command=lambda: self.set_preset(0.85)
        )
        self.preset_buttons[0.85].pack(side="left", padx=(0, 6))

        self.preset_buttons[1.00] = ctk.CTkButton(
            presets_box, text="Máximo (100%)", width=100, height=26, corner_radius=6,
            font=ctk.CTkFont(size=10, weight="bold"), command=lambda: self.set_preset(1.00)
        )
        self.preset_buttons[1.00].pack(side="left")

        self._update_preset_highlight(0.85)

        # Modo Intenso Switch (second DeepFilterNet pass -- NOT Resemble Enhance)
        intenso_box = ctk.CTkFrame(settings_card, fg_color="#1F1030", corner_radius=8)
        intenso_box.pack(fill="x", padx=16, pady=(0, 14))

        intenso_row = ctk.CTkFrame(intenso_box, fg_color="transparent")
        intenso_row.pack(fill="x", padx=12, pady=(10, 2))

        intenso_lbl = ctk.CTkLabel(
            intenso_row,
            text="🔥 Modo Intenso (doble pasada IA)",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color=self.mxp_primary
        )
        intenso_lbl.pack(side="left")

        self.intenso_switch = ctk.CTkSwitch(
            intenso_row,
            text="",
            width=40,
            progress_color=self.mxp_primary,
            command=self.on_intenso_toggled
        )
        self.intenso_switch.pack(side="right")

        intenso_sub = ctk.CTkLabel(
            intenso_box,
            text="Para ruido muy difícil: aplica la IA dos veces seguidas. Puede sonar\n"
                 "un poco \"robótico\" en voces ya limpias. Úsalo solo si el resultado\n"
                 "normal no fue suficiente.",
            font=ctk.CTkFont(family="Inter", size=10),
            text_color="#B090D0",
            justify="left",
            anchor="w"
        )
        intenso_sub.pack(fill="x", padx=12, pady=(0, 10))

        # Loudness OptionMenu
        loud_hdr = ctk.CTkFrame(settings_card, fg_color="transparent")
        loud_hdr.pack(fill="x", padx=16, pady=(4, 6))

        loud_lbl = ctk.CTkLabel(
            loud_hdr,
            text="Volumen final (¿para qué es el audio?):",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color="#FFFFFF"
        )
        loud_lbl.pack(side="left")

        self.loud_info_btn = ctk.CTkButton(
            loud_hdr, text="▾ ¿Qué es esto?", width=20, height=20, corner_radius=4,
            fg_color="transparent", hover_color="#262B42", text_color="#8E8E93",
            font=ctk.CTkFont(family="Inter", size=10), command=self._toggle_loudness_info
        )
        self.loud_info_btn.pack(side="right")

        self.loud_info_label = ctk.CTkLabel(
            settings_card,
            text="Pareja el volumen para que no quede ni muy bajito ni saturado:\n"
                 "• Podcast: para episodios de audio normales.\n"
                 "• Streaming: para YouTube, redes sociales y video en general.\n"
                 "• Broadcast: estándar de TV, más bajo/dinámico.\n"
                 "• Desactivado: deja el volumen tal cual queda tras limpiar el ruido.\n"
                 "Si no sabes cuál elegir, deja \"Podcast\".",
            font=ctk.CTkFont(family="Inter", size=10),
            text_color="#8E8E93",
            justify="left",
            anchor="w"
        )
        # Collapsed by default -- only packed when the user asks for it.

        self.loudness_option = ctk.CTkOptionMenu(
            settings_card,
            values=list(LOUDNESS_PRESETS.keys()),
            fg_color="#1A1E2C",
            button_color="#262B42",
            button_hover_color="#333A52",
            dropdown_fg_color="#1A1E2C",
            dropdown_hover_color="#262B42",
            text_color="#FFFFFF",
            corner_radius=8,
            font=ctk.CTkFont(family="Inter", size=12)
        )
        self.loudness_option.set("Podcast (-16 LUFS)")
        self.loudness_option.pack(fill="x", padx=16, pady=(0, 16))

        # 3. Main Action CTA Button
        self.btn_process = ctk.CTkButton(
            left_col,
            text="✨ LIMPIAR AUDIO",
            height=44,
            corner_radius=10,
            fg_color=self.mxp_primary,
            hover_color=self.mxp_primary_hover,
            text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=13, weight="bold"),
            command=self.start_processing_queue
        )
        self.btn_process.pack(fill="x")

        self.process_hint_lbl = ctk.CTkLabel(
            left_col, text="", font=ctk.CTkFont(family="Inter", size=11), text_color="#FF9F0A"
        )
        self.process_hint_lbl.pack(fill="x", pady=(6, 0))

        # RIGHT COLUMN (Queue & AB Player)
        right_col = ctk.CTkFrame(body_frame, fg_color="transparent")
        right_col.pack(side="right", fill="both", expand=True)

        # Queue List Container
        queue_header = ctk.CTkFrame(right_col, fg_color="transparent")
        queue_header.pack(fill="x", pady=(0, 8))

        q_title = ctk.CTkLabel(
            queue_header,
            text="TUS ARCHIVOS",
            font=ctk.CTkFont(family="Inter", size=12, weight="bold"),
            text_color="#8E8E93"
        )
        q_title.pack(side="left")

        self.btn_clear = ctk.CTkButton(
            queue_header,
            text="Limpiar todo",
            width=80,
            height=24,
            corner_radius=6,
            fg_color="transparent",
            hover_color="#2A1A1A",
            text_color="#8E8E93",
            font=ctk.CTkFont(size=11),
            command=self.clear_queue
        )
        self.btn_clear.pack(side="right")

        # Scrollable Frame for Queue Cards
        self.queue_scroll = ctk.CTkScrollableFrame(
            right_col,
            fg_color=self.bg_card,
            corner_radius=14,
            border_color=self.border_subtle,
            border_width=1
        )
        self.queue_scroll.pack(fill="both", expand=True, pady=(0, 14))

        # A/B Player Widget
        self.player_widget = ABPlayerWidget(right_col)
        self.player_widget.pack(fill="x", side="bottom")

    def on_slider_change(self, val):
        pct = int(val * 100)
        self.intensity_val_lbl.configure(text=f"{pct}%")
        self._update_preset_highlight(val)

    def _update_preset_highlight(self, val: float):
        for preset_val, btn in self.preset_buttons.items():
            if abs(preset_val - val) < 0.005:
                btn.configure(fg_color="#3A1259", hover_color="#4D1878", text_color=self.mxp_primary)
            else:
                btn.configure(fg_color="#1A1E2C", hover_color="#262B42", text_color="#D0D0D0")

    def set_preset(self, val: float):
        self.intensity_slider.set(val)
        self.on_slider_change(val)

    def on_intenso_toggled(self):
        pass

    def _toggle_loudness_info(self):
        try:
            self.loud_info_label.pack_info()
            is_shown = True
        except Exception:
            is_shown = False
        if is_shown:
            self.loud_info_label.pack_forget()
            self.loud_info_btn.configure(text="▾ ¿Qué es esto?")
        else:
            self.loud_info_label.pack(fill="x", padx=16, pady=(0, 8), before=self.loudness_option)
            self.loud_info_btn.configure(text="▴ Ocultar")

    def select_files_dialog(self):
        import tkinter.filedialog as filedialog
        files = filedialog.askopenfilenames(
            title="Seleccionar archivos de audio o video",
            filetypes=[
                ("Archivos multimedia", "*.wav *.mp3 *.flac *.m4a *.aac *.ogg *.oga *.opus *.wma *.aiff *.aif *.amr *.3gp *.3gpp *.mka *.mp4 *.mkv *.mov *.avi *.webm *.flv *.wmv *.m4v"),
                ("Archivos de audio", "*.wav *.mp3 *.flac *.m4a *.aac *.ogg *.oga *.opus *.wma *.aiff *.aif *.amr *.3gp *.3gpp *.mka"),
                ("Archivos de video", "*.mp4 *.mkv *.mov *.avi *.webm *.flv *.wmv *.m4v"),
                ("Todos los archivos", "*.*")
            ]
        )
        if files:
            self.add_files_to_queue(files)

    def on_files_dropped(self, event):
        files = self.tk.splitlist(event.data)
        self.add_files_to_queue(files)

    def add_files_to_queue(self, file_paths):
        for f in file_paths:
            f = f.strip("{}")
            if os.path.isfile(f):
                card = QueueItemCard(
                    self.queue_scroll,
                    file_path=f,
                    on_remove=self.remove_queue_card,
                    on_play_ab=self.on_play_ab_requested
                )
                card.pack(fill="x", padx=10, pady=6)
                card.set_removable(not self.is_processing)
                self.queue_cards.append(card)

    def remove_queue_card(self, card: QueueItemCard):
        """
        Quita una tarjeta de la cola.

        Bloqueada mientras se procesa: `_process_worker` corre en un hilo
        aparte sobre una foto fija de `queue_cards` tomada al empezar, y sigue
        trabajando en el archivo aunque su tarjeta desaparezca de la lista.
        Destruir el widget mientras tanto no cancela nada — el archivo sigue
        procesándose en segundo plano, solo que su resultado, cuando llegue,
        no tiene dónde mostrarse (antes: `TclError` silencioso contra un
        widget destruido, y un archivo terminado bien que nunca se reflejaba
        en la interfaz).
        """
        if self.is_processing:
            return
        if card in self.queue_cards:
            self.queue_cards.remove(card)
        card.destroy()

    def clear_queue(self):
        """Vacía toda la cola. Igual que `remove_queue_card`, bloqueado durante el proceso."""
        if self.is_processing:
            return
        for card in self.queue_cards:
            card.destroy()
        self.queue_cards.clear()

    def _set_queue_editable(self, editable: bool):
        """Habilita/deshabilita quitar tarjetas mientras el lote se procesa."""
        self.btn_clear.configure(state="normal" if editable else "disabled")
        for card in self.queue_cards:
            card.set_removable(editable)

    def on_play_ab_requested(self, orig_file: str, proc_file: str):
        # Cada archivo procesado deja una carpeta nueva de vista previa
        # (core/audio_pipeline.py: PREVIEWS_ROOT/<uuid>/) que antes no se
        # borraba nunca. Se conserva solo la que el reproductor está usando
        # ahora mismo; la anterior se borra en cuanto esta nueva ya está
        # cargada, así con un lote de N archivos solo hay una carpeta viva
        # en %TEMP% en vez de N.
        new_dir = os.path.dirname(orig_file) if orig_file else None

        self.player_widget.load_audio_files(orig_file, proc_file)

        if (self._current_preview_dir and self._current_preview_dir != new_dir
                and os.path.isdir(self._current_preview_dir)):
            import shutil
            shutil.rmtree(self._current_preview_dir, ignore_errors=True)
        self._current_preview_dir = new_dir

    def start_processing_queue(self):
        if self.is_processing:
            return
        if not self.queue_cards:
            self.process_hint_lbl.configure(
                text="⚠️ Primero arrastra o selecciona al menos un archivo.",
                text_color="#FF9F0A")
            return
        if not self._ffmpeg_ready:
            # Mejor decirlo antes de empezar que dejar fallar cada archivo de
            # la cola uno por uno con el mismo error.
            self.process_hint_lbl.configure(
                text="⚠️ Falta FFmpeg y aún se está instalando. Espera unos "
                     "segundos y vuelve a intentarlo.",
                text_color="#FF9F0A")
            return
        self.process_hint_lbl.configure(text="")

        self.is_processing = True
        self.btn_process.configure(state="disabled", text="⏳ LIMPIANDO...")
        self.btn_select_files.configure(state="disabled")
        self._set_queue_editable(False)

        intensity = self.intensity_slider.get()
        loudness_key = self.loudness_option.get()
        target_lufs = LOUDNESS_PRESETS.get(loudness_key, -16.0)
        modo_intenso = bool(self.intenso_switch.get())

        # Run batch processing in separate daemon thread
        threading.Thread(
            target=self._process_worker,
            args=(intensity, target_lufs, modo_intenso),
            daemon=True
        ).start()

    def _process_worker(self, intensity: float, target_lufs, modo_intenso: bool = False):
        for card in list(self.queue_cards):
            def card_cb(frac, msg):
                self.after(0, lambda: card.set_progress(frac, msg))

            try:
                result = self.pipeline.process_file(
                    input_path=card.file_path,
                    intensity=intensity,
                    target_lufs=target_lufs,
                    modo_intenso=modo_intenso,
                    progress_callback=card_cb
                )
                def _on_done(c=card, r=result):
                    c.set_completed(r.output_path, r.preview_original_wav, r.preview_processed_wav)
                    # Always show the most recently cleaned file in the A/B player,
                    # without requiring the user to click "Escuchar A/B" manually.
                    self.on_play_ab_requested(r.preview_original_wav, r.preview_processed_wav)
                self.after(0, _on_done)
            except Exception as e:
                logger.error(f"Error processing file {card.file_path}: {e}")
                self.after(0, lambda c=card, err=str(e): c.set_failed(err))

        self.after(0, self._on_processing_finished)

    def _on_processing_finished(self):
        self.is_processing = False
        self.btn_process.configure(state="normal", text="✨ LIMPIAR AUDIO")
        self.btn_select_files.configure(state="normal")
        self._set_queue_editable(True)
