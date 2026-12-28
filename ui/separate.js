// Página Separar voz (Ctrl+3): MDX-Net IA / Mid-Side y escucha 3 vías (Original / Voz / Instrumental).
'use strict';
(() => {
  const {
    T, invoke, esc, icon, name, extOf, toast,
    MEDIA_EXTS, VIDEO_EXTS, fillFormats, isLossyBitrateFormat, probeFile, pickOutputDir,
    settings, enqueue,
  } = MXP;

  const root = document.getElementById('separate-root');
  const $ = (s) => root.querySelector(s);

  root.innerHTML = `
    <header class="head">
      <div><h1>Separar voz</h1><p>Extrae la voz y la pista instrumental con UVR MDX-Net IA o modo rápido Mid-Side</p></div>
    </header>

    <div class="card hero">
      <div class="drop">
        <span class="orb">${icon('music', '')}</span>
        <div class="grow">
          <b id="sp-file-title">Elige o arrastra un audio o video</b>
          <small id="sp-file-sub">Canciones, entrevistas, podcasts o grabaciones con música de fondo.</small>
        </div>
        <button type="button" class="btn" id="sp-pick">${icon('folder-open')}Elegir archivo</button>
      </div>
      <div id="sp-track-row" class="setting no-line" style="margin-top:8px" hidden>
        <span>Pista de audio (video multipista)</span>
        <select class="input slim" id="sp-track"></select>
      </div>
      <div class="fields">
        <label>Motor de separación
          <select class="input" id="sp-mode">
            <option value="Auto">Automático (MDX-Net IA si está instalado)</option>
            <option value="MdxNet">UVR MDX-Net IA (máxima calidad)</option>
            <option value="MidSide">Mid-Side rápido (sin modelo IA)</option>
          </select>
        </label>
        <label>Pistas a guardar
          <select class="input" id="sp-stem">
            <option value="Both">Voz e instrumental (ambas)</option>
            <option value="Vocals">Solo voz</option>
            <option value="Instrumental">Solo instrumental / música</option>
          </select>
        </label>
        <label>Formato
          <select class="input" id="sp-format"></select>
        </label>
        <label id="sp-br-wrap">Bitrate
          <select class="input" id="sp-bitrate">
            <option value="128">128 kbps</option>
            <option value="192">192 kbps</option>
            <option value="256">256 kbps</option>
            <option value="320">320 kbps</option>
          </select>
        </label>
      </div>
      <div class="setting" style="margin-top:10px;border-top:1px solid var(--line)">
        <span>Mezcla de extracción vocal<small>100 % = separación máxima · menor valor conserva ambiente</small></span>
        <div class="range-row">
          <input type="range" id="sp-blend" min="20" max="100" step="1" value="100">
          <span class="range-val" id="sp-blend-v">100 %</span>
        </div>
      </div>
      <div class="actions">
        <button type="button" class="btn path" id="sp-outdir">${icon('folder')}<span>Misma carpeta del archivo</span></button>
        <button type="button" class="btn primary big" id="sp-go">${icon('music')}<span>Separar voz</span></button>
      </div>
    </div>

    <div class="card" id="sp-wf-mount"></div>`;

  fillFormats($('#sp-format'), 'Wav24');
  let selectedFile = '';
  let trackIndex = 0;
  let outDir = null;

  const wf = MXPWaveform.create($('#sp-wf-mount'), {
    keyboardPage: 'separate',
    showPreviewBtn: false,
    labels: { a: 'A · Original', b: 'B · Voz', c: 'C · Instrumental' },
  });

  function syncBitrate() {
    $('#sp-br-wrap').hidden = !isLossyBitrateFormat($('#sp-format').value);
  }
  syncBitrate();
  $('#sp-format').onchange = syncBitrate;
  $('#sp-blend').oninput = () => { $('#sp-blend-v').textContent = `${$('#sp-blend').value} %`; };

  async function setFile(path) {
    selectedFile = path;
    trackIndex = 0;
    $('#sp-file-title').textContent = name(path);
    $('#sp-file-sub').textContent = path;
    $('#sp-track-row').hidden = true;
    if (VIDEO_EXTS.includes(extOf(path))) {
      const info = await probeFile(path);
      if (info?.audio_tracks?.length > 1) {
        $('#sp-track').innerHTML = info.audio_tracks.map((t, i) => `<option value="${i}">${esc(t.title || `Pista ${i + 1}`)} (${esc(t.codec)} · ${t.channels}ch)</option>`).join('');
        $('#sp-track-row').hidden = false;
      }
    }
  }

  $('#sp-track').onchange = () => { trackIndex = Number($('#sp-track').value) || 0; };
  $('#sp-pick').onclick = async () => {
    const p = await T.dialog.open({ multiple: false, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (typeof p === 'string') setFile(p);
  };
  addEventListener('mxp:drop', (e) => {
    if (e.detail.page !== 'separate') return;
    const valid = e.detail.paths.find((p) => MEDIA_EXTS.includes(extOf(p)));
    if (valid) setFile(valid);
  });

  $('#sp-outdir').onclick = async () => {
    const dir = await pickOutputDir(outDir || settings.output_dir);
    if (dir) {
      outDir = dir;
      $('#sp-outdir span').textContent = name(dir);
      $('#sp-outdir').title = dir;
    }
  };

  $('#sp-go').onclick = async () => {
    if (!selectedFile) { toast('Elige primero un archivo de audio o video.'); return; }
    const task = {
      type: 'separate_stems',
      input: selectedFile,
      options: {
        mode: $('#sp-mode').value,
        stem: $('#sp-stem').value,
        export_format: $('#sp-format').value,
        mp3_bitrate_kbps: Number($('#sp-bitrate').value) || 192,
        vocal_blend: Number($('#sp-blend').value) / 100,
        output_dir: outDir,
        audio_track_index: trackIndex,
      },
    };
    await enqueue([{ title: `${name(selectedFile)} (separación)`, task }]);
    toast('Separación añadida a la cola.');
  };

  addEventListener('mxp:player-loaded', (e) => {
    if (e.detail.target === 'separate') wf.load(e.detail.data);
  });
})();
