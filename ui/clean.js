// Página Limpiar voz (Ctrl+1): archivos, pistas OBS, modelos IA, presets y ajustes rápidos.
'use strict';
(() => {
  const {
    T, invoke, esc, icon, name, extOf, fmtSize, fmtTime, toast, ask,
    MEDIA_EXTS, VIDEO_EXTS, DENOISE_MODELS, VOICE_PRESETS, presetConfig,
    options, notifyOptionsChanged, fillFormats, isLossyBitrateFormat, probeFile, pickOutputDir,
    settings, saveSettings, showPage, enqueue,
  } = MXP;

  const root = document.getElementById('clean-root');
  const $ = (s) => root.querySelector(s);
  const $$ = (s) => [...root.querySelectorAll(s)];

  root.innerHTML = `
    <header class="head">
      <div><h1>Limpiar voz</h1><p>Quita ruido, eco y zumbido con IA local, sin subir tus archivos</p></div>
      <button type="button" class="btn" id="cl-models-toggle" aria-expanded="false">${icon('cpu')}Modelos IA</button>
    </header>

    <div class="card list-card" id="cl-models" hidden></div>

    <div class="card hero">
      <div class="drop">
        <span class="orb">${icon('upload', '')}</span>
        <div class="grow">
          <b>Arrastra tus audios o videos</b>
          <small>Procesamiento por lotes con soporte multipista para grabaciones OBS (MKV, MP4, WAV, MP3…).</small>
        </div>
        <button type="button" class="btn" id="cl-pick">${icon('folder-open')}Elegir archivos</button>
      </div>
      <div class="files" id="cl-files"></div>
      <div class="fields">
        <label>Modelo IA
          <select class="input" id="cl-model"></select>
        </label>
        <label>Volumen final (LUFS)
          <select class="input" id="cl-loudness">
            <option value="Podcast">Podcast (-16 LUFS)</option>
            <option value="Streaming">YouTube / Streaming (-14 LUFS)</option>
            <option value="Broadcast">Broadcast (-23 LUFS)</option>
            <option value="Acx">Audiolibro ACX (-20 dB RMS)</option>
            <option value="Off">Sin normalizar</option>
          </select>
        </label>
        <label>Formato de exportación
          <select class="input" id="cl-format"></select>
        </label>
        <label id="cl-br-wrap">Bitrate MP3 / compresión
          <select class="input" id="cl-bitrate">
            <option value="128">128 kbps</option>
            <option value="192">192 kbps</option>
            <option value="256">256 kbps</option>
            <option value="320">320 kbps</option>
          </select>
        </label>
      </div>
      <div class="actions">
        <button type="button" class="btn path" id="cl-outdir" title="Carpeta de salida">${icon('folder')}<span></span></button>
        <div class="row wrap">
          <button type="button" class="btn big" id="cl-preview10">${icon('clock')}Preview 10s</button>
          <button type="button" class="btn primary big" id="cl-go">${icon('sparkles')}<span>Limpiar voz</span></button>
        </div>
      </div>
    </div>

    <div class="presets" id="cl-presets" role="radiogroup" aria-label="Perfil de voz"></div>

    <div class="card">
      <div class="setting">
        <span>Intensidad de limpieza IA<small>Mezcla entre la voz original y la señal limpia</small></span>
        <div class="range-row">
          <input type="range" id="cl-intensity" min="0" max="100" step="1">
          <span class="range-val" id="cl-intensity-v">85 %</span>
        </div>
      </div>
      <details id="cl-adv">
        <summary><span>Opciones avanzadas de reducción de ruido</span>${icon('chevron-down')}</summary>
        <div class="setting">
          <span>Límite de atenuación<small>100 dB = eliminación máxima de ruido</small></span>
          <div class="range-row">
            <input type="range" id="cl-atten" min="6" max="100" step="1">
            <span class="range-val" id="cl-atten-v">100 dB</span>
          </div>
        </div>
        <label class="setting">
          <span>Post-filtro espectral<small>Reduce el siseo residual en zonas silenciosas</small></span>
          <input type="checkbox" class="switch" id="cl-post">
        </label>
        <label class="setting">
          <span>Doble pasada (Modo intenso)<small>Ejecuta la IA dos veces para ruidos extremos</small></span>
          <input type="checkbox" class="switch" id="cl-double">
        </label>
        <div class="setting">
          <span>Eliminar zumbido eléctrico (De-Hum)<small>Filtro notch armónico para corriente de 50 o 60 Hz</small></span>
          <div class="row">
            <select class="input slim" id="cl-dehum-hz" aria-label="Frecuencia de red">
              <option value="50">50 Hz (Europa)</option>
              <option value="60">60 Hz (América)</option>
            </select>
            <input type="checkbox" class="switch" id="cl-dehum">
          </div>
        </div>
      </details>
    </div>`;

  fillFormats($('#cl-format'), options.export_format);

  // ── Presets de voz ──
  const presetKeys = ['Natural', 'PodcastPro', 'YouTubeCrisp', 'AudiobookAcx', 'Broadcast', 'Raw'];
  $('#cl-presets').innerHTML = presetKeys.map((k) => {
    const p = VOICE_PRESETS[k];
    return `<button type="button" class="preset" role="radio" data-preset="${k}"><b>${esc(p.label)}</b><span>${esc(p.desc)}</span></button>`;
  }).join('');

  // ── Catálogo de Modelos IA (patrón v5 Transcribir) ──
  let models = [];
  const busyModels = {}; // key -> [done, total]

  function modelCatLabel(cat) {
    const c = String(cat || '').toLowerCase();
    if (c === 'separate') return 'Separación';
    if (c === 'vad') return 'Detección voz';
    return 'Limpieza IA';
  }

  async function loadModels() {
    try {
      models = await invoke('models_list');
    } catch {
      models = [];
    }
    renderModels();
    syncModelSelect();
  }

  function syncModelSelect() {
    const sel = $('#cl-model');
    sel.innerHTML = DENOISE_MODELS.map(([enumKey, label, catKey, hint]) => {
      const m = models.find((x) => x.key === catKey);
      const installed = !m || m.built_in || m.installed;
      return `<option value="${esc(enumKey)}">${esc(label)} · ${esc(installed ? hint : 'No descargado')}</option>`;
    }).join('');
    sel.value = options.denoise.model || 'DeepFilterNet3';
  }

  function renderModels() {
    const el = $('#cl-models');
    if (!models.length) {
      el.innerHTML = '<div class="empty"><b>Catálogo no disponible</b>No se pudo consultar la lista de modelos IA.</div>';
      return;
    }
    el.innerHTML = `<div class="rows">${models.map((m) => {
      const prog = busyModels[m.key];
      const pct = prog ? Math.min(100, Math.floor((prog[0] / (prog[1] || m.bytes || 1)) * 100)) : 0;
      const right = prog
        ? `<span class="dim mono">${pct} %</span><button type="button" class="btn" data-stop="${esc(m.key)}">Cancelar</button>`
        : m.built_in
          ? '<span class="pill gold">Integrado</span>'
          : m.installed
            ? `<span class="pill ok">Instalado</span><button type="button" class="btn" data-del="${esc(m.key)}">Borrar</button>`
            : `<button type="button" class="btn" data-get="${esc(m.key)}">Descargar · ${fmtSize(m.bytes)}</button>`;
      return `<div class="item">
        <div class="grow">
          <div class="row wrap" style="gap:6px">
            <b>${esc(m.name)}</b>
            <span class="pill">${esc(modelCatLabel(m.category))}</span>
            ${m.sample_rate ? `<span class="pill">${Math.round(m.sample_rate / 1000)} kHz</span>` : ''}
          </div>
          <small>${esc(m.description)}</small>
        </div>
        <div class="row">${right}</div>
      </div>`;
    }).join('')}</div>`;
  }

  $('#cl-models-toggle').onclick = () => {
    const open = $('#cl-models').hidden;
    $('#cl-models').hidden = !open;
    $('#cl-models-toggle').setAttribute('aria-expanded', String(open));
  };
  $('#cl-models').onclick = async (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    if (b.dataset.get) {
      busyModels[b.dataset.get] = [0, 0];
      renderModels();
      invoke('model_download', { key: b.dataset.get }).catch((err) => {
        delete busyModels[b.dataset.get];
        renderModels();
        toast(`No se pudo descargar: ${err}`, 7000);
      });
    } else if (b.dataset.stop) {
      invoke('model_cancel', { key: b.dataset.stop }).catch(() => {});
    } else if (b.dataset.del) {
      if (await ask('¿Borrar este modelo IA?\nPodrás volver a descargarlo cuando quieras.', 'Borrar modelo')) {
        await invoke('model_delete', { key: b.dataset.del }).catch((err) => toast(String(err)));
        loadModels();
      }
    }
  };

  T.event.listen('model', ({ payload: m }) => {
    if (!m?.key) return;
    if (m.status === 'downloading') {
      busyModels[m.key] = [m.done || 0, m.total || 0];
      renderModels();
      return;
    }
    delete busyModels[m.key];
    if (m.status === 'error') toast(`Error al descargar el modelo: ${m.error || 'fallo de red'}`, 8000);
    if (m.status === 'done') toast('Modelo IA descargado y verificado.');
    loadModels();
  });

  // ── Lista de archivos y pistas multipista OBS ──
  const files = []; // { path, trackIndex, tracks }

  async function addFiles(paths) {
    const ok = paths.filter((p) => MEDIA_EXTS.includes(extOf(p)));
    if (ok.length < paths.length) toast(`${paths.length - ok.length} archivo(s) no son audio ni video.`);
    for (const p of ok) {
      if (files.some((f) => f.path === p)) continue;
      const entry = { path: p, trackIndex: 0, tracks: [] };
      files.push(entry);
      if (VIDEO_EXTS.includes(extOf(p))) {
        probeFile(p).then((info) => {
          if (info?.audio_tracks?.length) {
            entry.tracks = info.audio_tracks;
            renderFiles();
          }
        });
      }
    }
    renderFiles();
  }

  function renderFiles() {
    $('#cl-files').innerHTML = files.map((f, i) => {
      const multi = f.tracks.length > 1
        ? `<select class="track-sel" data-track="${i}" title="Pista de audio">${f.tracks.map((t, ti) => {
            const label = t.title || `Pista ${ti + 1}`;
            const meta = [t.language, t.codec, t.channels ? `${t.channels}ch` : ''].filter(Boolean).join(' · ');
            return `<option value="${ti}" ${ti === f.trackIndex ? 'selected' : ''}>${esc(label)}${meta ? ` (${esc(meta)})` : ''}</option>`;
          }).join('')}</select>`
        : '';
      return `<span class="file">
        <span class="cut" title="${esc(f.path)}">${esc(name(f.path))}</span>
        ${multi}
        <button type="button" class="icon-btn" data-rm="${i}" aria-label="Quitar ${esc(name(f.path))}">${icon('x')}</button>
      </span>`;
    }).join('');
    $('#cl-go span').textContent = files.length > 1 ? `Limpiar ${files.length} archivos` : 'Limpiar voz';
  }

  $('#cl-files').onclick = (e) => {
    const rm = e.target.closest('[data-rm]');
    if (rm) { files.splice(Number(rm.dataset.rm), 1); renderFiles(); }
  };
  $('#cl-files').onchange = (e) => {
    const sel = e.target.closest('[data-track]');
    if (sel) files[Number(sel.dataset.track)].trackIndex = Number(sel.value) || 0;
  };
  $('#cl-pick').onclick = async () => {
    const picked = await T.dialog.open({ multiple: true, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (picked) addFiles(Array.isArray(picked) ? picked : [picked]);
  };
  addEventListener('mxp:drop', (e) => {
    if (e.detail.page === 'clean') addFiles(e.detail.paths);
  });

  function syncLoudnessSelect(sel, val) {
    const prevCustom = sel.querySelector('option[data-custom]');
    if (prevCustom) prevCustom.remove();
    if (val && typeof val === 'object' && 'Custom' in val && isFinite(Number(val.Custom))) {
      const opt = document.createElement('option');
      opt.value = '__custom__';
      opt.dataset.custom = '1';
      opt.textContent = `Personalizado (${Number(val.Custom).toFixed(1)} LUFS)`;
      sel.append(opt);
      sel.value = '__custom__';
    } else {
      sel.value = typeof val === 'string' ? val : 'Podcast';
    }
  }

  // ── Sincronizar UI ↔ MXP.options ──
  function syncUI() {
    $('#cl-model').value = options.denoise.model || 'DeepFilterNet3';
    syncLoudnessSelect($('#cl-loudness'), options.loudness);
    $('#cl-format').value = options.export_format || 'Wav24';
    $('#cl-bitrate').value = String(options.mp3_bitrate_kbps || 320);
    $('#cl-br-wrap').hidden = !isLossyBitrateFormat(options.export_format);
    const outLabel = options.output_dir ? name(options.output_dir) : 'Misma carpeta del archivo';
    $('#cl-outdir span').textContent = outLabel;
    $('#cl-outdir').title = options.output_dir || 'Guardar junto al archivo original (clic para cambiar)';

    const intens = Math.round((options.denoise.intensity ?? 0.85) * 100);
    $('#cl-intensity').value = String(intens);
    $('#cl-intensity-v').textContent = `${intens} %`;

    const atten = Math.round(options.denoise.atten_lim_db ?? 100);
    $('#cl-atten').value = String(atten);
    $('#cl-atten-v').textContent = `${atten} dB`;

    $('#cl-post').checked = Boolean(options.denoise.post_filter);
    $('#cl-double').checked = Boolean(options.denoise.double_pass);
    $('#cl-dehum').checked = Boolean(options.studio_voice.dehum_enabled);
    $('#cl-dehum-hz').value = String(options.studio_voice.dehum_hz === 50 ? 50 : 60);

    $$('#cl-presets .preset').forEach((b) => {
      const on = b.dataset.preset === options.studio_voice.preset;
      b.classList.toggle('on', on);
      b.setAttribute('aria-checked', String(on));
    });
  }

  $('#cl-model').onchange = async () => {
    const val = $('#cl-model').value;
    const entry = DENOISE_MODELS.find(([k]) => k === val);
    const cat = entry && models.find((m) => m.key === entry[2]);
    if (cat && !cat.built_in && !cat.installed) {
      if (await ask(`El modelo ${cat.name} (${fmtSize(cat.bytes)}) aún no está descargado.\n¿Descargar ahora?`, 'Descargar modelo')) {
        $('#cl-models').hidden = false;
        $('#cl-models-toggle').setAttribute('aria-expanded', 'true');
        busyModels[cat.key] = [0, 0];
        renderModels();
        invoke('model_download', { key: cat.key }).catch((err) => toast(String(err)));
      }
      $('#cl-model').value = options.denoise.model;
      return;
    }
    options.denoise.model = val;
    notifyOptionsChanged('clean');
  };
  $('#cl-loudness').onchange = () => {
    if ($('#cl-loudness').value === '__custom__') return;
    options.loudness = $('#cl-loudness').value;
    notifyOptionsChanged('clean');
  };
  $('#cl-format').onchange = () => { options.export_format = $('#cl-format').value; syncUI(); notifyOptionsChanged('clean'); };
  $('#cl-bitrate').onchange = () => { options.mp3_bitrate_kbps = Number($('#cl-bitrate').value) || 320; notifyOptionsChanged('clean'); };
  $('#cl-outdir').onclick = async () => {
    const dir = await pickOutputDir(options.output_dir);
    if (dir) {
      options.output_dir = dir;
      settings.output_dir = dir;
      syncUI();
      notifyOptionsChanged('clean');
    }
  };
  $('#cl-presets').onclick = (e) => {
    const b = e.target.closest('[data-preset]');
    if (!b) return;
    const dehum = { dehum_enabled: options.studio_voice.dehum_enabled, dehum_hz: options.studio_voice.dehum_hz, dehum_harmonics: options.studio_voice.dehum_harmonics };
    options.studio_voice = { ...presetConfig(b.dataset.preset), ...dehum };
    syncUI();
    notifyOptionsChanged('clean');
  };
  $('#cl-intensity').oninput = () => {
    const v = Number($('#cl-intensity').value);
    $('#cl-intensity-v').textContent = `${v} %`;
    options.denoise.intensity = v / 100;
    notifyOptionsChanged('clean');
  };
  $('#cl-atten').oninput = () => {
    const v = Number($('#cl-atten').value);
    $('#cl-atten-v').textContent = `${v} dB`;
    options.denoise.atten_lim_db = v;
    notifyOptionsChanged('clean');
  };
  $('#cl-post').onchange = () => { options.denoise.post_filter = $('#cl-post').checked; notifyOptionsChanged('clean'); };
  $('#cl-double').onchange = () => { options.denoise.double_pass = $('#cl-double').checked; notifyOptionsChanged('clean'); };
  $('#cl-dehum').onchange = () => { options.studio_voice.dehum_enabled = $('#cl-dehum').checked; notifyOptionsChanged('clean'); };
  $('#cl-dehum-hz').onchange = () => { options.studio_voice.dehum_hz = Number($('#cl-dehum-hz').value) || 60; notifyOptionsChanged('clean'); };

  // ── Lanzar limpieza o Preview 10s ──
  $('#cl-go').onclick = async () => {
    if (!files.length) { toast('Añade primero al menos un archivo de audio o video.'); return; }
    const jobs = files.map((f) => ({
      title: name(f.path),
      task: {
        type: 'clean_voice',
        input: f.path,
        options: { ...MXP.clone(options), audio_track_index: f.trackIndex },
        audio_track_index: f.trackIndex,
      },
    }));
    await enqueue(jobs);
    files.length = 0;
    renderFiles();
    toast(jobs.length > 1 ? `${jobs.length} archivos añadidos a la cola.` : 'Añadido a la cola.');
  };

  $('#cl-preview10').onclick = async () => {
    if (!files.length) { toast('Elige primero un archivo para escuchar un preview de 10 s.'); return; }
    const f = files[0];
    const btn = $('#cl-preview10');
    btn.disabled = true;
    btn.innerHTML = `${icon('loader-2', 'sm spin')}Generando…`;
    try {
      const data = await invoke('quick_preview_10s', {
        input: f.path,
        startSecs: 0,
        options: { ...MXP.clone(options), audio_track_index: f.trackIndex },
        audioTrackIndex: f.trackIndex,
      });
      showPage('studio');
      dispatchEvent(new CustomEvent('mxp:player-loaded', {
        detail: { target: 'studio', data: { ...data, is_quick_preview: true, preview_start_secs: data.start_secs || 0, audio_track_index: f.trackIndex } },
      }));
    } catch (e) {
      toast(`No se pudo generar el preview: ${e}`, 7000);
    } finally {
      btn.disabled = false;
      btn.innerHTML = `${icon('clock')}Preview 10s`;
    }
  };

  addEventListener('mxp:options', (e) => { if (e.detail.origin !== 'clean') syncUI(); });
  addEventListener('mxp:ready', () => { syncUI(); loadModels(); });
})();
