// Página Carpeta auto (Ctrl+5): vigila una carpeta y limpia automáticamente cada archivo nuevo.
'use strict';
(() => {
  const { T, invoke, esc, icon, name, toast, fillFormats, pickOutputDir, options, settings, saveSettings, openFile } = MXP;

  const root = document.getElementById('watch-root');
  const $ = (s) => root.querySelector(s);

  root.innerHTML = `
    <header class="head">
      <div><h1>Carpeta auto</h1><p>Vigila una carpeta y procesa automáticamente los audios o videos que lleguen</p></div>
      <span class="watch-status" id="wt-badge"><span class="watch-dot"></span><span>Detenido</span></span>
    </header>

    <div id="wt-same-warn" class="banner" hidden>
      <b>Carpeta de salida inválida:</b> La carpeta de entrada y la de salida no pueden ser la misma para evitar un bucle infinito.
    </div>

    <div class="card hero">
      <div class="setting no-line">
        <span>Carpeta vigilada (entrada)<small>Los archivos nuevos que terminen de copiarse se enviarán a la cola</small></span>
        <button type="button" class="btn path" id="wt-in">${icon('folder-open')}<span>Elegir carpeta…</span></button>
      </div>
      <div class="setting">
        <span>Carpeta de salida<small>Debe ser distinta a la carpeta vigilada</small></span>
        <button type="button" class="btn path" id="wt-out">${icon('folder')}<span>Elegir carpeta…</span></button>
      </div>
      <div class="setting">
        <span>Espera de estabilidad<small>Evita leer archivos mientras aún se graban o descargan</small></span>
        <div class="range-row">
          <input type="range" id="wt-stab" min="500" max="5000" step="250" value="1500">
          <span class="range-val" id="wt-stab-v">1500 ms</span>
        </div>
      </div>
      <label class="setting">
        <span>Incluir subcarpetas</span>
        <input type="checkbox" class="switch" id="wt-rec">
      </label>
      <div class="fields">
        <label>Modelo IA
          <select class="input" id="wt-model">
            <option value="DeepFilterNet3">DeepFilterNet 3</option>
            <option value="GtcrnDns3">GTCRN DNS3</option>
            <option value="MossFormer2Se48k">MossFormer2 SE 48K</option>
          </select>
        </label>
        <label>Preset de voz
          <select class="input" id="wt-preset">
            <option value="Natural">Natural</option>
            <option value="PodcastPro">Podcast Pro</option>
            <option value="YouTubeCrisp">YouTube</option>
            <option value="AudiobookAcx">ACX</option>
            <option value="Broadcast">Broadcast</option>
            <option value="Raw">Raw (solo IA)</option>
          </select>
        </label>
        <label>Volumen final
          <select class="input" id="wt-loud">
            <option value="Podcast">Podcast (-16 LUFS)</option>
            <option value="Streaming">Streaming (-14 LUFS)</option>
            <option value="Broadcast">Broadcast (-23 LUFS)</option>
            <option value="Acx">ACX (-20 dB RMS)</option>
            <option value="Off">Sin normalizar</option>
          </select>
        </label>
        <label>Formato
          <select class="input" id="wt-format"></select>
        </label>
      </div>
      <div class="actions">
        <span class="dim" id="wt-count">0 archivos procesados</span>
        <div class="row">
          <button type="button" class="btn danger" id="wt-stop" hidden>${icon('player-stop')}Detener vigilancia</button>
          <button type="button" class="btn primary big" id="wt-start">${icon('player-play')}<span>Iniciar vigilancia</span></button>
        </div>
      </div>
    </div>

    <div class="card list-card">
      <div class="row spread">
        <b>Registro en vivo</b>
        <button type="button" class="btn sm" id="wt-clear">${icon('trash')}Limpiar registro</button>
      </div>
      <div class="watch-log rows" id="wt-log"></div>
    </div>`;

  fillFormats($('#wt-format'), options.export_format);
  let folder = '';
  let outputDir = '';
  let active = false;

  const normPath = (p) => String(p || '').replace(/[\\/]+$/, '').toLowerCase();
  function checkSameDir() {
    const same = Boolean(folder && outputDir && normPath(folder) === normPath(outputDir));
    $('#wt-same-warn').hidden = !same;
    $('#wt-start').disabled = same;
    return same;
  }

  function renderStatus(st) {
    if (!st) return;
    active = Boolean(st.active);
    if (st.folder) { folder = st.folder; $('#wt-in span').textContent = name(folder) || folder; $('#wt-in').title = folder; }
    if (st.output_dir) { outputDir = st.output_dir; $('#wt-out span').textContent = name(outputDir) || outputDir; $('#wt-out').title = outputDir; }
    $('#wt-badge').classList.toggle('active', active);
    $('#wt-badge span:last-child').textContent = active ? 'Vigilando' : 'Detenido';
    $('#wt-start').hidden = active;
    $('#wt-stop').hidden = !active;
    $('#wt-count').textContent = `${Number(st.processed_count || 0)} archivo(s) procesado(s)`;
    const events = st.events || [];
    $('#wt-log').innerHTML = events.length
      ? events.map((ev) => `
          <div class="item ${ev.ok ? 'row-ok' : 'row-err'}">
            <span class="orb">${icon(ev.ok ? 'check' : 'x')}</span>
            <div class="grow">
              <div class="cut"><b>${esc(ev.file_name)}</b></div>
              <small>${esc(ev.timestamp)}${ev.message ? ` · ${esc(ev.message)}` : ''}</small>
            </div>
            ${ev.ok && ev.output_path ? `<button type="button" class="btn sm" data-open="${esc(ev.output_path)}">Abrir</button>` : ''}
          </div>`).join('')
      : '<div class="empty" style="padding:18px"><b>Sin actividad todavía</b>Cuando se detecte un archivo nuevo aparecerá aquí.</div>';
    checkSameDir();
  }

  $('#wt-stab').oninput = () => { $('#wt-stab-v').textContent = `${$('#wt-stab').value} ms`; };
  $('#wt-in').onclick = async () => {
    const d = await pickOutputDir(folder || settings.output_dir);
    if (d) {
      folder = d;
      settings.watch_folder = d;
      saveSettings();
      $('#wt-in span').textContent = name(d) || d;
      $('#wt-in').title = d;
      checkSameDir();
    }
  };
  $('#wt-out').onclick = async () => {
    const d = await pickOutputDir(outputDir || settings.output_dir);
    if (d) {
      outputDir = d;
      settings.watch_output_dir = d;
      saveSettings();
      $('#wt-out span').textContent = name(d) || d;
      $('#wt-out').title = d;
      checkSameDir();
    }
  };
  $('#wt-log').onclick = (e) => {
    const b = e.target.closest('[data-open]');
    if (b) openFile(b.dataset.open);
  };
  $('#wt-clear').onclick = () => invoke('watch_clear_log').then(() => invoke('watch_status').then(renderStatus)).catch((e) => toast(String(e)));

  $('#wt-start').onclick = async () => {
    if (!folder || !outputDir) { toast('Elige primero la carpeta de entrada y la de salida.'); return; }
    if (checkSameDir()) { toast('Elige una carpeta de salida diferente a la de entrada.'); return; }
    const opts = MXP.clone(options);
    opts.denoise.model = $('#wt-model').value;
    opts.studio_voice = { ...opts.studio_voice, ...MXP.presetConfig($('#wt-preset').value) };
    opts.loudness = $('#wt-loud').value === '__custom__' && typeof options.loudness === 'object'
      ? MXP.clone(options.loudness)
      : $('#wt-loud').value;
    opts.export_format = $('#wt-format').value;
    opts.output_dir = outputDir;
    try {
      await invoke('watch_start', {
        folder,
        outputDir,
        stabilityMs: Number($('#wt-stab').value) || 1500,
        recursive: $('#wt-rec').checked,
        options: opts,
      });
      toast('Vigilancia iniciada.');
      renderStatus(await invoke('watch_status'));
    } catch (e) {
      toast(`No se pudo iniciar la vigilancia: ${e}`, 7000);
    }
  };

  $('#wt-stop').onclick = async () => {
    try {
      await invoke('watch_stop');
      toast('Vigilancia detenida.');
      renderStatus(await invoke('watch_status'));
    } catch (e) {
      toast(String(e));
    }
  };

  T.event.listen('watch', ({ payload }) => renderStatus(payload));
  addEventListener('mxp:ready', async () => {
    $('#wt-model').value = options.denoise.model || 'DeepFilterNet3';
    $('#wt-preset').value = options.studio_voice.preset || 'PodcastPro';
    if (typeof options.loudness === 'object' && options.loudness && 'Custom' in options.loudness && isFinite(Number(options.loudness.Custom))) {
      const opt = document.createElement('option');
      opt.value = '__custom__';
      opt.textContent = `Personalizado (${Number(options.loudness.Custom).toFixed(1)} LUFS)`;
      $('#wt-loud').append(opt);
      $('#wt-loud').value = '__custom__';
    } else {
      $('#wt-loud').value = typeof options.loudness === 'string' ? options.loudness : 'Podcast';
    }
    $('#wt-format').value = options.export_format || 'Wav24';
    if (settings.watch_folder) { folder = settings.watch_folder; $('#wt-in span').textContent = name(folder) || folder; $('#wt-in').title = folder; }
    if (settings.watch_output_dir) { outputDir = settings.watch_output_dir; $('#wt-out span').textContent = name(outputDir) || outputDir; $('#wt-out').title = outputDir; }
    checkSameDir();
    invoke('watch_status').then(renderStatus).catch(() => {});
  });
})();
