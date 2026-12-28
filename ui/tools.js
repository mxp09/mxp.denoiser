// Página Herramientas (Ctrl+4): Convertir/Extraer, Recortar y Velocidad, Unir audios y Analizar.
'use strict';
(() => {
  const {
    T, invoke, esc, icon, name, extOf, fmtTime, fmtSize, fmtDb, parseTime, toast,
    MEDIA_EXTS, VIDEO_EXTS, fillFormats, isLossyBitrateFormat, probeFile, pickOutputDir,
    settings, enqueue, segmented,
  } = MXP;

  const root = document.getElementById('tools-root');
  const $ = (s) => root.querySelector(s);

  root.innerHTML = `
    <header class="head">
      <div><h1>Herramientas</h1><p>Utilidades diarias de audio con la calidad del motor local</p></div>
    </header>

    <div class="subtabs"><div class="seg" id="tl-tabs"></div></div>

    <!-- 1. Convertir / Extraer -->
    <div class="card hero" data-tool="convert">
      <div class="drop">
        <span class="orb">${icon('refresh', '')}</span>
        <div class="grow"><b>Convertir o extraer audio</b><small>Convierte entre WAV, FLAC, MP3, M4A, OPUS y OGG, o extrae pistas de video OBS.</small></div>
        <button type="button" class="btn" id="cv-pick">${icon('folder-open')}Elegir archivos</button>
      </div>
      <div class="files" id="cv-files"></div>
      <div class="fields">
        <label>Formato<select class="input" id="cv-format"></select></label>
        <label id="cv-br-wrap">Bitrate<select class="input" id="cv-bitrate">
          <option value="128">128 kbps</option><option value="192" selected>192 kbps</option><option value="256">256 kbps</option><option value="320">320 kbps</option>
        </select></label>
        <label>Frecuencia de muestreo<select class="input" id="cv-sr">
          <option value="">Original</option><option value="48000">48 kHz (Video / Podcast)</option><option value="44100">44.1 kHz (Música / CD)</option>
        </select></label>
        <label>Normalizar volumen<select class="input" id="cv-loud">
          <option value="Off">Sin normalizar</option><option value="Podcast">Podcast (-16 LUFS)</option><option value="Streaming">Streaming (-14 LUFS)</option><option value="Broadcast">Broadcast (-23 LUFS)</option><option value="Acx">ACX (-20 dB RMS)</option>
        </select></label>
      </div>
      <div class="row wrap" style="margin-top:14px;gap:18px;padding-top:12px;border-top:1px solid var(--line)">
        <label class="check"><input type="checkbox" class="switch" id="cv-mono">Convertir a mono</label>
        <label class="check"><input type="checkbox" class="switch" id="cv-dc">Quitar offset DC</label>
        <label class="check"><input type="checkbox" class="switch" id="cv-dehum">De-Hum</label>
        <select class="input slim" id="cv-dehum-hz" aria-label="Hz de red"><option value="50">50 Hz</option><option value="60" selected>60 Hz</option></select>
      </div>
      <div class="actions">
        <button type="button" class="btn path" id="cv-outdir">${icon('folder')}<span>Misma carpeta del archivo</span></button>
        <button type="button" class="btn primary big" id="cv-go">${icon('refresh')}<span>Convertir</span></button>
      </div>
    </div>

    <!-- 2. Recortar y Velocidad -->
    <div class="card hero" data-tool="trim" hidden>
      <div class="drop">
        <span class="orb">${icon('cut', '')}</span>
        <div class="grow"><b id="trm-title">Recortar, fundidos y velocidad</b><small id="trm-sub">Elige un audio o video para cortar un segmento, añadir fade-in/out o cambiar la velocidad.</small></div>
        <button type="button" class="btn" id="trm-pick">${icon('folder-open')}Elegir archivo</button>
      </div>
      <div class="fields">
        <label>Inicio (ej. 0:15)<input class="input" id="trm-start" placeholder="0:00"></label>
        <label>Final (vacío = fin)<input class="input" id="trm-end" placeholder="final"></label>
        <label>Fade-in (seg)<input class="input" id="trm-fin" type="number" min="0" max="30" step="0.1" value="0"></label>
        <label>Fade-out (seg)<input class="input" id="trm-fout" type="number" min="0" max="30" step="0.1" value="0"></label>
      </div>
      <div class="setting" style="margin-top:12px;border-top:1px solid var(--line)">
        <span>Velocidad de reproducción<small>Rango de 0.5× a 2.0×</small></span>
        <div class="row wrap">
          <div class="range-row">
            <input type="range" id="trm-speed" min="0.5" max="2.0" step="0.05" value="1.0">
            <span class="range-val" id="trm-speed-v">1.00×</span>
          </div>
          <label class="check"><input type="checkbox" class="switch" id="trm-pitch" checked>Conservar tono</label>
        </div>
      </div>
      <div class="fields">
        <label>Formato<select class="input" id="trm-format"></select></label>
        <label id="trm-br-wrap">Bitrate<select class="input" id="trm-bitrate">
          <option value="128">128 kbps</option><option value="192" selected>192 kbps</option><option value="256">256 kbps</option><option value="320">320 kbps</option>
        </select></label>
      </div>
      <div class="actions">
        <button type="button" class="btn path" id="trm-outdir">${icon('folder')}<span>Misma carpeta del archivo</span></button>
        <button type="button" class="btn primary big" id="trm-go">${icon('cut')}<span>Aplicar recorte</span></button>
      </div>
    </div>

    <!-- 3. Unir audios -->
    <div class="card hero" data-tool="merge" hidden>
      <div class="drop">
        <span class="orb">${icon('link', '')}</span>
        <div class="grow"><b>Unir varios audios en uno</b><small>Ordena las pistas, añade fundido cruzado e iguala la sonoridad entre clips.</small></div>
        <button type="button" class="btn" id="mg-pick">${icon('folder-open')}Añadir archivos</button>
      </div>
      <div id="mg-list" style="display:grid;gap:6px;margin-top:12px"></div>
      <div class="setting" style="margin-top:12px;border-top:1px solid var(--line)">
        <span>Fundido cruzado (crossfade)<small>Transición suave entre una pista y la siguiente</small></span>
        <div class="range-row">
          <input type="range" id="mg-xfade" min="0" max="3000" step="50" value="0">
          <span class="range-val" id="mg-xfade-v">0 ms</span>
        </div>
      </div>
      <div class="setting">
        <label class="check"><input type="checkbox" class="switch" id="mg-match">Igualar volumen entre pistas</label>
        <div class="row"><span class="dim">Objetivo LUFS</span><input class="input slim num" id="mg-lufs" type="number" min="-30" max="-8" step="0.5" value="-16"></div>
      </div>
      <div class="fields">
        <label>Formato<select class="input" id="mg-format"></select></label>
        <label id="mg-br-wrap">Bitrate<select class="input" id="mg-bitrate">
          <option value="128">128 kbps</option><option value="192" selected>192 kbps</option><option value="256">256 kbps</option><option value="320">320 kbps</option>
        </select></label>
      </div>
      <div class="actions">
        <button type="button" class="btn path" id="mg-outdir">${icon('folder')}<span>Carpeta del primer archivo</span></button>
        <button type="button" class="btn primary big" id="mg-go">${icon('link')}<span>Unir pistas</span></button>
      </div>
    </div>

    <!-- 4. Analizar audio -->
    <div class="contents" data-tool="analyze" hidden>
      <div class="card hero">
        <div class="drop">
          <span class="orb">${icon('search', '')}</span>
          <div class="grow"><b id="an-title">Auditoría acústica instantánea</b><small id="an-sub">Comprueba LUFS, True Peak, RMS, piso de ruido, clipping y offset DC sin modificar el archivo.</small></div>
          <button type="button" class="btn" id="an-pick">${icon('folder-open')}Analizar archivo</button>
        </div>
        <div class="setting no-line" style="margin-top:8px">
          <span>Estándar de validación</span>
          <div class="seg" id="an-std"></div>
        </div>
      </div>
      <div class="card" id="an-result" hidden></div>
    </div>`;

  let activeTool = 'convert';
  const showTool = (t) => {
    activeTool = t;
    root.querySelectorAll('[data-tool]').forEach((el) => { el.hidden = el.dataset.tool !== t; });
  };
  segmented($('#tl-tabs'), [
    ['convert', 'Convertir / Extraer'],
    ['trim', 'Recortar y Velocidad'],
    ['merge', 'Unir audios'],
    ['analyze', 'Analizar'],
  ], 'convert', showTool);

  fillFormats($('#cv-format'), 'Mp3');
  fillFormats($('#trm-format'), 'Wav24');
  fillFormats($('#mg-format'), 'Wav24');

  const bindBitrate = (fmtId, wrapId) => {
    const fn = () => { $(wrapId).hidden = !isLossyBitrateFormat($(fmtId).value); };
    $(fmtId).onchange = fn;
    fn();
  };
  bindBitrate('#cv-format', '#cv-br-wrap');
  bindBitrate('#trm-format', '#trm-br-wrap');
  bindBitrate('#mg-format', '#mg-br-wrap');

  // ── 1. Convertir / Extraer ──
  const cvFiles = [];
  let cvOutDir = null;
  async function addCvFiles(paths) {
    const ok = paths.filter((p) => MEDIA_EXTS.includes(extOf(p)));
    for (const p of ok) {
      if (cvFiles.some((f) => f.path === p)) continue;
      const entry = { path: p, trackIndex: 0, tracks: [] };
      cvFiles.push(entry);
      if (VIDEO_EXTS.includes(extOf(p))) {
        probeFile(p).then((info) => {
          if (info?.audio_tracks?.length) { entry.tracks = info.audio_tracks; renderCvFiles(); }
        });
      }
    }
    renderCvFiles();
  }
  function renderCvFiles() {
    $('#cv-files').innerHTML = cvFiles.map((f, i) => {
      const sel = f.tracks.length > 1
        ? `<select class="track-sel" data-t="${i}">${f.tracks.map((t, ti) => `<option value="${ti}" ${ti === f.trackIndex ? 'selected' : ''}>${esc(t.title || `Pista ${ti + 1}`)}</option>`).join('')}</select>`
        : '';
      return `<span class="file"><span class="cut">${esc(name(f.path))}</span>${sel}<button type="button" class="icon-btn" data-rm="${i}">${icon('x')}</button></span>`;
    }).join('');
    $('#cv-go span').textContent = cvFiles.length > 1 ? `Convertir ${cvFiles.length}` : 'Convertir';
  }
  $('#cv-files').onclick = (e) => { const b = e.target.closest('[data-rm]'); if (b) { cvFiles.splice(Number(b.dataset.rm), 1); renderCvFiles(); } };
  $('#cv-files').onchange = (e) => { const s = e.target.closest('[data-t]'); if (s) cvFiles[Number(s.dataset.t)].trackIndex = Number(s.value) || 0; };
  $('#cv-pick').onclick = async () => {
    const f = await T.dialog.open({ multiple: true, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (f) addCvFiles(Array.isArray(f) ? f : [f]);
  };
  $('#cv-outdir').onclick = async () => {
    const d = await pickOutputDir(cvOutDir || settings.output_dir);
    if (d) { cvOutDir = d; $('#cv-outdir span').textContent = name(d); $('#cv-outdir').title = d; }
  };
  $('#cv-go').onclick = async () => {
    if (!cvFiles.length) { toast('Añade al menos un archivo para convertir.'); return; }
    const jobs = cvFiles.map((f) => ({
      title: `${name(f.path)} → ${$('#cv-format').value}`,
      task: {
        type: 'convert_audio',
        input: f.path,
        options: {
          format: $('#cv-format').value,
          mp3_bitrate_kbps: Number($('#cv-bitrate').value) || 192,
          sample_rate: $('#cv-sr').value ? Number($('#cv-sr').value) : null,
          mono: $('#cv-mono').checked,
          remove_dc: $('#cv-dc').checked,
          dehum_enabled: $('#cv-dehum').checked,
          dehum_hz: Number($('#cv-dehum-hz').value) || 60,
          loudness: $('#cv-loud').value,
          audio_track_index: f.trackIndex,
          output_dir: cvOutDir,
        },
      },
    }));
    await enqueue(jobs);
    cvFiles.length = 0;
    renderCvFiles();
    toast('Conversión añadida a la cola.');
  };

  // ── 2. Recortar y Velocidad ──
  let trmFile = '';
  let trmOutDir = null;
  $('#trm-speed').oninput = () => { $('#trm-speed-v').textContent = `${Number($('#trm-speed').value).toFixed(2)}×`; };
  $('#trm-pick').onclick = async () => {
    const p = await T.dialog.open({ multiple: false, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (typeof p === 'string') {
      trmFile = p;
      $('#trm-title').textContent = name(p);
      $('#trm-sub').textContent = p;
    }
  };
  $('#trm-outdir').onclick = async () => {
    const d = await pickOutputDir(trmOutDir || settings.output_dir);
    if (d) { trmOutDir = d; $('#trm-outdir span').textContent = name(d); $('#trm-outdir').title = d; }
  };
  $('#trm-go').onclick = async () => {
    if (!trmFile) { toast('Elige primero un archivo para recortar.'); return; }
    let startSecs = null;
    let endSecs = null;
    try {
      startSecs = parseTime($('#trm-start').value);
      endSecs = parseTime($('#trm-end').value);
      if (endSecs != null && endSecs <= (startSecs || 0)) throw new Error('El final debe ir después del inicio.');
    } catch (e) { toast(e.message); return; }
    await enqueue([{
      title: `${name(trmFile)} (recorte)`,
      task: {
        type: 'trim_fade',
        input: trmFile,
        options: {
          start_secs: startSecs,
          end_secs: endSecs,
          fade_in_secs: Math.max(0, Number($('#trm-fin').value) || 0),
          fade_out_secs: Math.max(0, Number($('#trm-fout').value) || 0),
          speed: Number($('#trm-speed').value) || 1.0,
          preserve_pitch: $('#trm-pitch').checked,
          format: $('#trm-format').value,
          mp3_bitrate_kbps: Number($('#trm-bitrate').value) || 192,
          audio_track_index: 0,
          output_dir: trmOutDir,
        },
      },
    }]);
    toast('Recorte añadido a la cola.');
  };

  // ── 3. Unir audios ──
  const mgFiles = [];
  let mgOutDir = null;
  $('#mg-xfade').oninput = () => { $('#mg-xfade-v').textContent = `${$('#mg-xfade').value} ms`; };
  function renderMgList() {
    if (!mgFiles.length) { $('#mg-list').innerHTML = ''; return; }
    $('#mg-list').innerHTML = mgFiles.map((p, i) => `
      <div class="merge-item">
        <span class="merge-idx">${i + 1}</span>
        <span class="grow cut" title="${esc(p)}">${esc(name(p))}</span>
        <button type="button" class="icon-btn" data-up="${i}" ${i === 0 ? 'disabled' : ''} title="Subir">↑</button>
        <button type="button" class="icon-btn" data-dn="${i}" ${i === mgFiles.length - 1 ? 'disabled' : ''} title="Bajar">↓</button>
        <button type="button" class="icon-btn" data-rm="${i}" title="Quitar">${icon('x')}</button>
      </div>`).join('');
  }
  $('#mg-list').onclick = (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    if (b.dataset.up != null) {
      const i = Number(b.dataset.up);
      if (i > 0) [mgFiles[i - 1], mgFiles[i]] = [mgFiles[i], mgFiles[i - 1]];
    } else if (b.dataset.dn != null) {
      const i = Number(b.dataset.dn);
      if (i < mgFiles.length - 1) [mgFiles[i], mgFiles[i + 1]] = [mgFiles[i + 1], mgFiles[i]];
    } else if (b.dataset.rm != null) {
      mgFiles.splice(Number(b.dataset.rm), 1);
    }
    renderMgList();
  };
  $('#mg-pick').onclick = async () => {
    const f = await T.dialog.open({ multiple: true, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    const list = f ? (Array.isArray(f) ? f : [f]) : [];
    for (const p of list) if (MEDIA_EXTS.includes(extOf(p))) mgFiles.push(p);
    renderMgList();
  };
  $('#mg-outdir').onclick = async () => {
    const d = await pickOutputDir(mgOutDir || settings.output_dir);
    if (d) { mgOutDir = d; $('#mg-outdir span').textContent = name(d); $('#mg-outdir').title = d; }
  };
  $('#mg-go').onclick = async () => {
    if (mgFiles.length < 2) { toast('Añade al menos 2 archivos para unir.'); return; }
    await enqueue([{
      title: `Unión (${mgFiles.length} pistas)`,
      task: {
        type: 'merge_audio',
        options: {
          inputs: [...mgFiles],
          crossfade_ms: Number($('#mg-xfade').value) || 0,
          match_loudness: $('#mg-match').checked,
          target_lufs: Number($('#mg-lufs').value) || -16,
          format: $('#mg-format').value,
          mp3_bitrate_kbps: Number($('#mg-bitrate').value) || 192,
          output_dir: mgOutDir,
        },
      },
    }]);
    mgFiles.length = 0;
    renderMgList();
    toast('Unión añadida a la cola.');
  };

  // ── 4. Analizar audio ──
  let anFile = '';
  let anStd = 'Podcast';
  segmented($('#an-std'), [['Acx', 'ACX'], ['Podcast', 'Podcast'], ['YouTube', 'YouTube'], ['Broadcast', 'Broadcast']], 'Podcast', (s) => {
    anStd = s;
    if (anFile) runAnalyze(anFile);
  });

  async function runAnalyze(path) {
    anFile = path;
    $('#an-title').textContent = name(path);
    $('#an-sub').textContent = 'Analizando métricas acústicas…';
    const box = $('#an-result');
    box.hidden = false;
    box.innerHTML = `<div class="row">${icon('loader-2', 'sm spin')}<span>Decodificando y midiendo EBU R128…</span></div>`;
    try {
      const r = await invoke('analyze_audio', { path, trackIndex: 0, standard: anStd });
      $('#an-sub').textContent = `${String(r.codec || '').toUpperCase()} · ${Math.round((r.sample_rate || 0) / 1000)} kHz · ${r.channels} ch · ${fmtTime(r.duration_secs, true)} · ${fmtSize(r.file_size_bytes)}`;
      const s = r.stats || {};
      const checks = (r.checks || []).map((c) => `
        <div class="check-item ${c.passed ? 'ok' : 'fail'}">
          <div><b>${esc(c.name)}</b><small>Objetivo: ${esc(c.requirement)}</small></div>
          <div class="row"><span class="mono">${esc(c.value)}</span><span class="pill ${c.passed ? 'ok' : 'err'}">${c.passed ? 'PASS' : 'FAIL'}</span></div>
        </div>`).join('');
      const allPass = r.overall_pass ?? (r.checks || []).every((c) => c.passed);
      box.innerHTML = `
        <div class="row spread wrap" style="margin-bottom:12px">
          <b>Resultados técnicos (${esc(anStd)})</b>
          <span class="pill ${allPass ? 'ok' : 'err'}">${allPass ? 'PASS · Cumple estándar' : 'REVISAR · Fuera de rango'}</span>
        </div>
        <div class="stat-grid">
          <div class="stat-box"><small>Integrado</small><b>${fmtDb(s.integrated_lufs, ' LUFS')}</b></div>
          <div class="stat-box"><small>True Peak</small><b>${fmtDb(s.true_peak_dbtp, ' dBTP')}</b></div>
          <div class="stat-box"><small>RMS</small><b>${fmtDb(s.rms_dbfs, ' dBFS')}</b></div>
          <div class="stat-box"><small>Piso de ruido</small><b>${fmtDb(s.noise_floor_dbfs, ' dBFS')}</b></div>
          <div class="stat-box"><small>Rango (LRA)</small><b>${fmtDb(s.loudness_range_lu, ' LU')}</b></div>
          <div class="stat-box"><small>Muestras clipping</small><b class="${r.clipping_samples > 0 ? 'val-err' : 'val-ok'}">${Number(r.clipping_samples || 0)}</b></div>
          <div class="stat-box"><small>Offset DC</small><b>${Number(r.dc_offset || 0).toFixed(5)}</b></div>
        </div>
        <div class="check-list">${checks}</div>`;
    } catch (e) {
      $('#an-sub').textContent = 'No se pudo completar el análisis.';
      box.innerHTML = `<div class="val-err">${esc(e)}</div>`;
    }
  }

  $('#an-pick').onclick = async () => {
    const p = await T.dialog.open({ multiple: false, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (typeof p === 'string') runAnalyze(p);
  };

  addEventListener('mxp:drop', (e) => {
    if (e.detail.page !== 'tools') return;
    const paths = e.detail.paths.filter((p) => MEDIA_EXTS.includes(extOf(p)));
    if (!paths.length) return;
    if (activeTool === 'convert') addCvFiles(paths);
    else if (activeTool === 'trim') { trmFile = paths[0]; $('#trm-title').textContent = name(trmFile); $('#trm-sub').textContent = trmFile; }
    else if (activeTool === 'merge') { mgFiles.push(...paths); renderMgList(); }
    else if (activeTool === 'analyze') runAnalyze(paths[0]);
  });
})();
