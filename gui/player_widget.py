import os
import logging
import tkinter as tk
import customtkinter as ctk
import pygame
import numpy as np
import soundfile as sf

logger = logging.getLogger("MXPDenoiser.ABPlayer")


class WaveformCanvas(tk.Canvas):
    """
    Lightweight waveform renderer (no matplotlib -- it's excluded from the
    packaged build to keep the .exe smaller). Draws a min/max peak envelope
    per pixel column, plus a movable playhead. Click anywhere to seek.
    """

    def __init__(self, master, wave_color="#B026FF", bg_color="#0C0E16", **kwargs):
        super().__init__(master, bg=bg_color, highlightthickness=0, **kwargs)
        self.wave_color = wave_color
        self.duration = 0.0
        self.playhead_frac = 0.0
        self._peaks = None
        self._playhead_id = None
        self.on_seek = None  # callback(fraction: float)

        self.bind("<Configure>", lambda e: self._redraw_static())
        self.bind("<Button-1>", self._on_click)

    def clear(self):
        self.duration = 0.0
        self._peaks = None
        self.playhead_frac = 0.0
        self._playhead_id = None
        self.delete("all")

    def load(self, wav_path: str):
        try:
            data, sr = sf.read(wav_path, dtype="float32", always_2d=False)
            if data.ndim > 1:
                data = data.mean(axis=1)
            self.duration = len(data) / float(sr) if sr else 0.0
            self._compute_peaks(data)
        except Exception as e:
            logger.error(f"Failed to load waveform for {wav_path}: {e}")
            self._peaks = None
            self.duration = 0.0
        self._playhead_id = None
        self.playhead_frac = 0.0
        self._redraw_static()

    def _compute_peaks(self, data: np.ndarray, n_buckets: int = 700):
        n = len(data)
        if n == 0:
            self._peaks = None
            return
        n_buckets = max(1, min(n_buckets, n))
        bucket_size = max(1, n // n_buckets)
        trimmed = data[: bucket_size * n_buckets]
        reshaped = trimmed.reshape(n_buckets, bucket_size)
        self._peaks = (reshaped.min(axis=1), reshaped.max(axis=1))

    def set_playhead(self, frac: float):
        self.playhead_frac = max(0.0, min(1.0, frac))
        self._update_playhead_line()

    def _on_click(self, event):
        w = max(1, self.winfo_width())
        frac = max(0.0, min(1.0, event.x / w))
        self.playhead_frac = frac
        self._update_playhead_line()
        if self.on_seek:
            self.on_seek(frac)

    def _redraw_static(self):
        self.delete("waveform")
        self._playhead_id = None
        w = self.winfo_width()
        h = self.winfo_height()
        if w <= 1 or h <= 1:
            return
        mid = h / 2.0
        if self._peaks is None:
            self.create_line(0, mid, w, mid, fill="#262B42", tags="waveform")
            self.create_text(
                w / 2, mid, text="Sin vista previa de audio", fill="#555555",
                font=("Inter", 9), tags="waveform"
            )
        else:
            mins, maxs = self._peaks
            n = len(mins)
            amp = max(1, (h / 2.0) - 3)
            for i in range(n):
                x = (i / n) * w
                y1 = mid - float(maxs[i]) * amp
                y2 = mid - float(mins[i]) * amp
                if y1 == y2:
                    y2 += 1
                self.create_line(x, y1, x, y2, fill=self.wave_color, tags="waveform")
        self._update_playhead_line()

    def _update_playhead_line(self):
        w = self.winfo_width()
        h = self.winfo_height()
        if w <= 1 or h <= 1:
            return
        px = self.playhead_frac * w
        if self._playhead_id is None:
            self._playhead_id = self.create_line(px, 0, px, h, fill="#FFFFFF", width=1, tags="playhead")
        else:
            self.coords(self._playhead_id, px, 0, px, h)


class ABPlayerWidget(ctk.CTkFrame):
    """
    A/B Audio Comparison Player with visual waveforms.
    Shows the "Antes" (original) and "Después" (procesado) tracks stacked,
    each with its own waveform you can click to seek+play that specific track.
    """

    def __init__(self, master, **kwargs):
        super().__init__(master, fg_color="#141826", corner_radius=12, border_color="#262B3A", border_width=1, **kwargs)

        self.original_path = None
        self.processed_path = None
        self.active_track = "processed"  # "original" or "processed"
        self.is_playing = False
        self.is_paused = False
        self._tick_job = None
        self._seek_offset_sec = 0.0

        try:
            if not pygame.mixer.get_init():
                pygame.mixer.init(frequency=48000, size=-16, channels=2)
        except Exception as e:
            logger.error(f"Failed to initialize Pygame mixer: {e}")

        self.title_label = ctk.CTkLabel(
            self,
            text="ESCUCHA Y COMPARA: ANTES vs DESPUÉS",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            text_color="#8E8E93"
        )
        self.title_label.pack(anchor="w", padx=16, pady=(12, 8))

        # --- ORIGINAL (Antes) row ---
        orig_header = ctk.CTkFrame(self, fg_color="transparent")
        orig_header.pack(fill="x", padx=16)
        ctk.CTkLabel(
            orig_header, text="🔈 ANTES (Original)",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"), text_color="#8E8E93"
        ).pack(side="left")
        self.btn_play_original = ctk.CTkButton(
            orig_header, text="▶ Escuchar Antes", width=130, height=26, corner_radius=6,
            fg_color="#242938", hover_color="#2E3348", text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            command=lambda: self._play_track("original")
        )
        self.btn_play_original.pack(side="right")
        self.wave_original = WaveformCanvas(self, height=48)
        self.wave_original.pack(fill="x", padx=16, pady=(4, 10))
        self.wave_original.on_seek = lambda frac: self._seek_track("original", frac)

        # --- PROCESSED (Después) row ---
        proc_header = ctk.CTkFrame(self, fg_color="transparent")
        proc_header.pack(fill="x", padx=16)
        ctk.CTkLabel(
            proc_header, text="✨ DESPUÉS (Limpio)",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"), text_color="#B026FF"
        ).pack(side="left")
        self.btn_play_processed = ctk.CTkButton(
            proc_header, text="▶ Escuchar Después", width=130, height=26, corner_radius=6,
            fg_color="#B026FF", hover_color="#C65DFF", text_color="#FFFFFF",
            font=ctk.CTkFont(family="Inter", size=11, weight="bold"),
            command=lambda: self._play_track("processed")
        )
        self.btn_play_processed.pack(side="right")
        self.wave_processed = WaveformCanvas(self, height=48, wave_color="#B026FF")
        self.wave_processed.pack(fill="x", padx=16, pady=(4, 6))
        self.wave_processed.on_seek = lambda frac: self._seek_track("processed", frac)

        # Stop button + status
        controls_frame = ctk.CTkFrame(self, fg_color="transparent")
        controls_frame.pack(fill="x", padx=16, pady=(4, 10))
        self.stop_btn = ctk.CTkButton(
            controls_frame, text="⏹ Detener", width=90, height=26, corner_radius=6,
            fg_color="transparent", hover_color="#2A1A1A", text_color="#8E8E93",
            font=ctk.CTkFont(family="Inter", size=11), command=self.stop
        )
        self.stop_btn.pack(side="left")

        self.status_label = ctk.CTkLabel(
            self,
            text="Procesa un archivo y presiona \"Escuchar Antes\" o \"Escuchar Después\" para comparar.",
            font=ctk.CTkFont(family="Inter", size=11),
            text_color="#6E6E73"
        )
        self.status_label.pack(anchor="w", padx=16, pady=(0, 12))

    def load_audio_files(self, original_file: str, processed_file: str):
        self.stop()
        self.original_path = original_file
        self.processed_path = processed_file

        self.wave_original.load(original_file) if original_file and os.path.exists(original_file) else self.wave_original.clear()
        self.wave_processed.load(processed_file) if processed_file and os.path.exists(processed_file) else self.wave_processed.clear()

        orig_name = os.path.basename(original_file) if original_file else "N/A"
        proc_name = os.path.basename(processed_file) if processed_file else "N/A"
        self.status_label.configure(
            text=f"Listo para comparar: {orig_name}  vs  {proc_name}"
        )

    def _play_track(self, track: str):
        if self.active_track == track and self.is_playing and not self.is_paused:
            self._pause()
            return
        if self.active_track == track and self.is_paused:
            self._resume()
            return
        self.active_track = track
        self.play()

    def _pause(self):
        try:
            pygame.mixer.music.pause()
        except Exception:
            pass
        self.is_paused = True
        if self._tick_job is not None:
            self.after_cancel(self._tick_job)
            self._tick_job = None
        track_name = "ANTES (Original)" if self.active_track == "original" else "DESPUÉS (Limpio)"
        self.status_label.configure(text=f"⏸ En pausa: {track_name}")
        self._set_button_label(self.active_track, "▶ Reanudar")

    def _resume(self):
        try:
            pygame.mixer.music.unpause()
        except Exception:
            pass
        self.is_paused = False
        track_name = "ANTES (Original)" if self.active_track == "original" else "DESPUÉS (Limpio)"
        self.status_label.configure(text=f"🔊 Reproduciendo: {track_name}")
        self._set_button_label(self.active_track, "⏸ Pausar")
        self._start_tick()

    def _seek_track(self, track: str, frac: float):
        self.active_track = track
        wave = self.wave_original if track == "original" else self.wave_processed
        start_pos = frac * wave.duration
        self.play(start_pos=start_pos)

    def play(self, start_pos: float = 0.0):
        target_path = self.original_path if self.active_track == "original" else self.processed_path
        if not target_path or not os.path.exists(target_path):
            self.status_label.configure(text="⚠️ No hay archivo de audio cargado para este canal.")
            return

        try:
            pygame.mixer.music.load(target_path)
            self._seek_offset_sec = max(0.0, start_pos)
            pygame.mixer.music.play(start=self._seek_offset_sec)
            self.is_playing = True
            self.is_paused = False
            track_name = "ANTES (Original)" if self.active_track == "original" else "DESPUÉS (Limpio)"
            self.status_label.configure(text=f"🔊 Reproduciendo: {track_name}")
            self._highlight_active_button()
            self._start_tick()
        except Exception as e:
            logger.error(f"Playback error: {e}")
            self.status_label.configure(text=f"⚠️ No se pudo reproducir este archivo: {e}")

    def _set_button_label(self, track: str, text: str):
        if track == "original":
            self.btn_play_original.configure(text=text)
        else:
            self.btn_play_processed.configure(text=text)

    def _highlight_active_button(self):
        if self.active_track == "original":
            self.btn_play_original.configure(text="⏸ Pausar")
            self.btn_play_processed.configure(text="▶ Escuchar Después")
        else:
            self.btn_play_processed.configure(text="⏸ Pausar")
            self.btn_play_original.configure(text="▶ Escuchar Antes")

    def _start_tick(self):
        if self._tick_job is not None:
            self.after_cancel(self._tick_job)
        self._tick()

    def _tick(self):
        if self.is_paused:
            return
        if self.is_playing and pygame.mixer.music.get_busy():
            wave = self.wave_original if self.active_track == "original" else self.wave_processed
            if wave.duration > 0:
                # get_pos() is elapsed time since the current play() call, not the
                # absolute position in the file -- add back the seek offset.
                pos_sec = self._seek_offset_sec + pygame.mixer.music.get_pos() / 1000.0
                wave.set_playhead(pos_sec / wave.duration)
            self._tick_job = self.after(80, self._tick)
        elif self.is_playing:
            # Track finished playing on its own
            self.is_playing = False
            self.is_paused = False
            self.btn_play_original.configure(text="▶ Escuchar Antes")
            self.btn_play_processed.configure(text="▶ Escuchar Después")
            self.status_label.configure(text="Reproducción finalizada.")

    def stop(self):
        try:
            pygame.mixer.music.stop()
        except Exception:
            pass
        self.is_playing = False
        self.is_paused = False
        if self._tick_job is not None:
            self.after_cancel(self._tick_job)
            self._tick_job = None
        self.btn_play_original.configure(text="▶ Escuchar Antes")
        self.btn_play_processed.configure(text="▶ Escuchar Después")
        if self.original_path:
            self.status_label.configure(text="Reproducción detenida.")
