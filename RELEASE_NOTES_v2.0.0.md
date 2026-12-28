## MXP Denoiser 2.0.0

**Descarga `MXP_Denoiser_Setup_v2.0.0.exe` y ábrelo.** Si ya tenías MXP Denoiser v1.x, se instala encima, limpia restos antiguos y conserva tus modelos y ajustes.

### Lo nuevo
- **Motor nativo en Rust y Tauri 2.** Sin Python ni PyTorch, más ligero, rápido y estable, con aceleración **DirectML** cuando hay tarjeta gráfica compatible.
- **Interfaz renovada al estilo MXP Suite v5.** Diseño negro cálido y dorado en tres paneles, navegación lateral con orbes, cola persistente siempre a la vista y atajos de teclado (`Ctrl+1` a `Ctrl+6`).
- **Modelos de IA locales mejorados.**
  - **DeepFilterNet 3** (48 kHz) integrado dentro de la aplicación, listo sin descargas.
  - **GTCRN DNS3** (16 kHz, 0,5 MB) ultra-rápido para equipos ligeros.
  - **MossFormer2 SE 48K int8** (48 kHz, 64 MB) de alta calidad en CPU.
  - **Silero VAD v5.1.2** (2,3 MB) neuronal para recorte inteligente de silencios y control de respiraciones.
  - **Kim Vocal 2 / UVR MDX-Net** (44,1 kHz estéreo, 67 MB) para separar voz e instrumental.
- **Estudio Vocal y forma de onda A/B/C en tiempo real.** Canvas a 60 fps con vúmetro estéreo, `Loudness Match`, `Preview 10s` rápido, validador Before/After (`ACX`, `Podcast`, `YouTube`, `Broadcast`), rack DSP de 7 etapas con **De-Hum 50/60 Hz**, De-Esser dinámico, Auto-Trim, De-Breath y exportación a **EDL**, **FCPXML** y **Audacity `.TXT`**.
- **Nuevas herramientas de audio:** Convertir y extraer pistas (incluidas grabaciones multipista de OBS), Recortar con fundidos y velocidad (`atempo`), Unir audios con crossfade y Analizar audio.
- **Carpeta automática (Watch Folder)** e **Historial** con buscador (últimos 500 trabajos).

### Seguridad y actualizaciones
- **Instalador completo offline** con FFmpeg/FFprobe 8.1, ONNX Runtime DirectML 1.24.4 y respaldo de WebView2.
- **Autoprueba real al instalar** (`--self-test`) para confirmar que todo funciona en tu PC antes de dar la instalación por buena.
- **Actualizaciones firmadas con Ed25519:** si el archivo no coincide con la firma y el SHA-256 oficial, no se instala.
- Compatible con redes de empresa y antivirus que inspeccionan HTTPS usando el almacén de certificados de Windows.

### Bueno saber
- Los modelos opcionales de IA se pueden elegir durante la instalación o descargar luego desde **Limpiar voz → Modelos IA**.
- Windows puede mostrar aviso de «editor desconocido» la primera vez: *Más información → Ejecutar de todas formas*.
- Necesita Windows 10 (1809 o superior) u Windows 11 de 64 bits. Comprueba tu descarga con `SHA256SUMS.txt`.

MXP Denoiser usa FFmpeg (GPL 3), DeepFilterNet3, ONNX Runtime/DirectML, Silero VAD, GTCRN, MossFormer2, UVR MDX-Net y Tabler Icons sin modificar. Las licencias y enlaces al código están en la carpeta `licencias` de la aplicación.
