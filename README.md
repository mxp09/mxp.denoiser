# MXP Denoiser 🎙️✨

**MXP Denoiser** es un software independiente de escritorio para la **reducción de ruido de voz y nivelación de volumen mediante Inteligencia Artificial 100% Local (offline)**.

Está diseñado con una interfaz ultra-limpia, moderna, con bordes redondeados suaves y la paleta de marca caracterísitica de la suite MXP (`#0A0A0A` y dorado `#F2C94C`).

---

## 🚀 Características Principales

1. **Aislamiento de Voz IA (P0)**:
   - Basado en **DeepFilterNet (DeepFilter3)** para aislar la voz humana de ruido constante (aire acondicionado, ventiladores, zumbidos, tráfico) e intermitente.
   - **Control de Intensidad (0–100%)**: Evita el sobreprocesamiento y los artefactos de voz ahogada o "bajo el agua".
2. **Nivelación de Volumen EBU R128 (P1)**:
   - Normalización en 2 pasadas mediante `ffmpeg loudnorm`.
   - Presets incorporados: **Podcast (-16 LUFS)**, **Streaming (-14 LUFS)**, **Broadcast (-23 LUFS)**, o Desactivado.
3. **Soporte de Audio y Video**:
   - Procesa archivos de audio (`.wav`, `.mp3`, `.flac`, `.m4a`, etc.).
   - Procesa pistas de video (`.mp4`, `.mkv`, `.mov`, `.avi`), re-ensamblando el audio limpio en el contenedor de video sin re-codificar la imagen.
4. **Reproductor Comparativo A/B**:
   - Escucha instantáneamente la diferencia entre la pista *Original* y la pista *Procesada* antes de guardar.
5. **100% Local y Privado**:
   - Descarga automática de los pesos del modelo en el primer uso a `%LOCALAPPDATA%\MXPDenoiser\models\`.
   - Cero llamadas a APIs externas o nube en uso posterior.

---

## 🛠️ Estructura del Proyecto

```
mxp-denoiser/
├── core/
│   ├── audio_denoise.py         # Wrapper DeepFilterNet (API Python df.enhance + blend)
│   ├── audio_loudness.py        # Normalización EBU R128 en 2 pasadas con FFmpeg
│   ├── audio_pipeline.py        # Orquestador: extracción -> denoise -> loudnorm -> remux
│   └── model_manager.py         # Gestión y almacenamiento local de modelos IA
├── gui/
│   ├── main_window.py           # Ventana principal CustomTkinter & Drag and Drop
│   ├── player_widget.py         # Reproductor comparativo A/B
│   └── queue_widget.py          # Tarjeta minimalista de archivo en cola
├── scripts/
│   └── build.spec               # Configuración PyInstaller para .exe portable
├── tests/
│   └── test_pipeline.py         # Script de pruebas automatizadas
├── requirements.txt
├── README.md
└── MXPDENOISER.pyw              # Punto de entrada de la aplicación
```

---

## ⚡ Ejecución en Desarrollo

```bash
# Crear entorno virtual e instalar dependencias
py -3.10 -m venv .venv
.\.venv\Scripts\python.exe -m pip install torch torchaudio --index-url https://download.pytorch.org/whl/cpu
.\.venv\Scripts\python.exe -m pip install -r requirements.txt

# Iniciar la aplicación
.\.venv\Scripts\python.exe MXPDENOISER.pyw
```

## 📦 Empaquetado Portable (.exe)

```bash
.\.venv\Scripts\pyinstaller scripts/build.spec
```
Genera la carpeta portable en `dist/MXP_Denoiser/MXP_Denoiser.exe`.
