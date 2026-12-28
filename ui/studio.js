// Página Estudio vocal (Ctrl+2): Monitor A/B, validador acústico Before/After,
// rack DSP de 7 etapas, VAD / De-Breath / Auto-Trim y exportación EDL/FCPXML/Audacity.
'use strict';
(() => {
  const { T, invoke, esc, icon, name, extOf, fmtTime, fmtDb, toast, MEDIA_EXTS, options, notifyOptionsChanged } = MXP;

  const root = document.getElementById('studio-root');
  const $ = (s) => root.querySelector(s);

  root.innerHTML = `
    <header class="head">
      <div><h1>Estudio vocal</h1><p>Escucha A/B, validación acústica y rack DSP de 7 etapas</p></div>
      <div class="row wrap">
        <button type="button" class="btn" id="st-pick">${icon('folder-open')}Cargar archivo</button>
        <button type="button" class="btn primary" id="st-run" disabled>${icon('sparkles')}<span>Aplicar y procesar</span></button>
      </div>
    </header>

    <div class="card hero" id="st-wf-mount"></div>

    <div class="card" id="st-validator">
      <div class="row spread wrap" style="margin-bottom:10px">
        <div class="row wrap" style="gap:10px">
          <b>Validación Antes / Después</b>
          <span class="pill" id="st-nr-pill" hidden></span>
          <span class="pill" id="st-pass-pill" hidden></span>
        </div>
        <div class="seg" id="st-std"></div>
      </div>
      <div id="st-report-body">
        <div class="empty" style="padding:16px">Procesa un audio o genera un <b>Preview 10s</b> para ver la comparativa LUFS, RMS, True Peak, LRA y piso de ruido.</div>
      </div>
    </div>

    <div class="card">
      <div class="row spread wrap" style="margin-bottom:12px">
        <div><b>Rack DSP de voz (7 etapas)</b><small>Los cambios se aplican en el próximo Preview 10s o exportación</small></div>
        <span class="pill gold" id="st-preset-pill">Podcast Pro</span>
      </div>
      <div class="dsp-grid">
        <div class="dsp-card">
          <div class="dsp-head"><b>0 · De-Hum eléctrico</b><input type="checkbox" class="switch" id="d-dehum"></div>
          <div class="dsp-ctrl"><label>Frecuencia red <span id="d-dehum-hz-v">60 Hz</span></label>
            <select class="input slim" id="d-dehum-hz"><option value="50">50 Hz (Europa / Latam sur)</option><option value="60">60 Hz (América / Japón)</option></select></div>
          <div class="dsp-ctrl"><label>Armónicos <span id="d-dehum-h-v">4</span></label>
            <input type="range" id="d-dehum-h" min="1" max="8" step="1"></div>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>1 · Filtro paso-alto (HPF)</b><input type="checkbox" class="switch" id="d-hpf"></div>
          <div class="dsp-ctrl"><label>Frecuencia de corte <span id="d-hpf-hz-v">80 Hz</span></label>
            <input type="range" id="d-hpf-hz" min="40" max="180" step="5"></div>
          <small>Elimina golpes de micrófono, viento y vibración grave.</small>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>2 · EQ Adaptativo</b><input type="checkbox" class="switch" id="d-eq"></div>
          <div class="dsp-ctrl"><label>Calidez (200 Hz) <span id="d-warm-v">+1.5 dB</span></label>
            <input type="range" id="d-warm" min="-6" max="6" step="0.5"></div>
          <div class="dsp-ctrl"><label>Presencia (4 kHz) <span id="d-pres-v">+2.0 dB</span></label>
            <input type="range" id="d-pres" min="-6" max="6" step="0.5"></div>
          <div class="dsp-ctrl"><label>Aire (11 kHz) <span id="d-air-v">+1.5 dB</span></label>
            <input type="range" id="d-air" min="-6" max="6" step="0.5"></div>
          <div class="dsp-ctrl"><label>Inclinación automática <span id="d-tilt-v">65 %</span></label>
            <input type="range" id="d-tilt" min="0" max="100" step="5"></div>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>3 · De-Esser (sibilancia)</b><input type="checkbox" class="switch" id="d-deess"></div>
          <div class="dsp-ctrl"><label>Umbral <span id="d-deess-th-v">-24 dB</span></label>
            <input type="range" id="d-deess-th" min="-40" max="-8" step="1"></div>
          <div class="dsp-ctrl"><label>Ratio <span id="d-deess-r-v">4.0:1</span></label>
            <input type="range" id="d-deess-r" min="1.5" max="10" step="0.5"></div>
          <small>Suaviza las «s» y «ch» estridentes sin apagar la voz.</small>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>4 · Compresor vocal</b><input type="checkbox" class="switch" id="d-comp"></div>
          <div class="dsp-ctrl"><label>Umbral <span id="d-comp-th-v">-18 dB</span></label>
            <input type="range" id="d-comp-th" min="-36" max="-6" step="1"></div>
          <div class="dsp-ctrl"><label>Ratio <span id="d-comp-r-v">3.2:1</span></label>
            <input type="range" id="d-comp-r" min="1.2" max="8" step="0.1"></div>
          <div class="row wrap" style="gap:10px">
            <div class="dsp-ctrl grow"><label>Ataque <span id="d-comp-a-v">8 ms</span></label>
              <input type="range" id="d-comp-a" min="1" max="40" step="1"></div>
            <div class="dsp-ctrl grow"><label>Release <span id="d-comp-rel-v">90 ms</span></label>
              <input type="range" id="d-comp-rel" min="20" max="300" step="5"></div>
          </div>
          <div class="row spread"><label class="check" style="font-size:12px"><input type="checkbox" class="switch" id="d-comp-auto">Makeup automático</label>
            <span class="mono" id="d-comp-mk-v" style="font-size:12px;color:var(--gold)">0.0 dB</span></div>
          <input type="range" id="d-comp-mk" min="0" max="12" step="0.5">
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>5 · Auto-Leveler</b><input type="checkbox" class="switch" id="d-lvl"></div>
          <div class="dsp-ctrl"><label>Objetivo RMS <span id="d-lvl-tgt-v">-20 dB</span></label>
            <input type="range" id="d-lvl-tgt" min="-30" max="-12" step="0.5"></div>
          <div class="dsp-ctrl"><label>Ganancia máx. <span id="d-lvl-max-v">12 dB</span></label>
            <input type="range" id="d-lvl-max" min="3" max="20" step="1"></div>
          <div class="dsp-ctrl"><label>Puerta silencio <span id="d-lvl-gate-v">-45 dB</span></label>
            <input type="range" id="d-lvl-gate" min="-60" max="-30" step="1"></div>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>6 · Limitador True-Peak</b><input type="checkbox" class="switch" id="d-lim"></div>
          <div class="dsp-ctrl"><label>Techo máximo <span id="d-lim-c-v">-1.5 dBTP</span></label>
            <input type="range" id="d-lim-c" min="-6" max="-0.1" step="0.1"></div>
          <div class="dsp-ctrl"><label>7 · Room Tone natural <span id="d-room-v">4 %</span></label>
            <input type="range" id="d-room" min="0" max="25" step="1"></div>
        </div>

        <div class="dsp-card">
          <div class="dsp-head"><b>VAD · De-Breath y Auto-Trim</b></div>
          <label class="row spread" style="font-size:13px"><span>Atenuar respiraciones (De-Breath)</span><input type="checkbox" class="switch" id="d-debreath"></label>
          <div class="dsp-ctrl"><label>Atenuación respiración <span id="d-db-att-v">-14 dB</span></label>
            <input type="range" id="d-db-att" min="-24" max="-3" step="1"></div>
          <label class="row spread" style="font-size:13px"><span>Auto-Trim de silencios largos</span><input type="checkbox" class="switch" id="d-trim"></label>
          <div class="row wrap" style="gap:10px">
            <div class="dsp-ctrl grow"><label>Silencio mín. <span id="d-sil-v">600 ms</span></label>
              <input type="range" id="d-sil" min="200" max="2500" step="50"></div>
            <div class="dsp-ctrl grow"><label>Padding <span id="d-pad-v">120 ms</span></label>
              <input type="range" id="d-pad" min="20" max="400" step="10"></div>
          </div>
        </div>
      </div>
    </div>

    <div class="card">
      <div class="row spread wrap">
        <div>
          <b>Exportar marcadores y cortes de voz</b>
          <small id="st-vad-meta">Usa el resultado VAD del audio cargado para crear una línea de tiempo en tu editor.</small>
        </div>
        <div class="row wrap">
          <button type="button" class="btn sm" data-exp="Edl" disabled>${icon('file-export')}CMX 3600 (.EDL)</button>
          <button type="button" class="btn sm" data-exp="Fcpxml" disabled>${icon('file-export')}FCPXML</button>
          <button type="button" class="btn sm" data-exp="Audacity" disabled>${icon('file-export')}Audacity (.TXT)</button>
        </div>
      </div>
    </div>`;

  let currentFile = '';
  let currentTrackIndex = 0;
  let currentReport = null;
  let currentVad = null;
  let currentDuration = 0;

  const wf = MXPWaveform.create($('#st-wf-mount'), {
    keyboardPage: 'studio',
    showPreviewBtn: true,
    onPreview10: async (pos, srcPath) => {
      const targetPath = srcPath || currentFile;
      if (!targetPath) { toast('Carga primero un archivo en Estudio vocal o Limpiar voz.'); return; }
      try {
        toast('Generando preview 10s con los ajustes actuales…', 2500);
        const data = await invoke('quick_preview_10s', {
          input: targetPath,
          startSecs: Math.max(0, pos || 0),
          options: MXP.clone(options),
          audioTrackIndex: currentTrackIndex,
        });
        applyLoaded({ ...data, is_quick_preview: true, preview_start_secs: data.start_secs || pos || 0, audio_track_index: currentTrackIndex });
      } catch (e) {
        toast(`No se pudo generar el preview: ${e}`, 7000);
      }
    },
  });

  // ── Estándares de validación Before/After ──
  const setStdSeg = MXP.segmented(
    $('#st-std'),
    [['Acx', 'ACX'], ['Podcast', 'Podcast'], ['YouTube', 'YouTube'], ['Broadcast', 'Broadcast']],
    options.validation_standard || 'Podcast',
    async (std) => {
      options.validation_standard = std;
      notifyOptionsChanged('studio');
      if (!currentReport?.before || !currentReport?.after) return;
      try {
        currentReport = await invoke('revalidate_report', {
          before: currentReport.before,
          after: currentReport.after,
          standard: std,
          noiseReductionDb: currentReport.noise_reduction_db,
        });
        renderReport(currentReport);
      } catch (e) {
        toast(String(e));
      }
    },
  );

  function renderReport(rep) {
    const nrPill = $('#st-nr-pill');
    const passPill = $('#st-pass-pill');
    if (!rep) {
      nrPill.hidden = true;
      passPill.hidden = true;
      $('#st-report-body').innerHTML = '<div class="empty" style="padding:16px">Procesa un audio o genera un <b>Preview 10s</b> para ver la comparativa.</div>';
      return;
    }
    const nr = Number(rep.noise_reduction_db || 0);
    nrPill.hidden = false;
    nrPill.className = 'pill gold';
    nrPill.textContent = `${nr >= 0 ? '-' : '+'}${Math.abs(nr).toFixed(1)} dB ruido`;

    passPill.hidden = false;
    passPill.className = `pill ${rep.overall_pass ? 'ok' : 'err'}`;
    passPill.textContent = rep.overall_pass ? 'PASS · Cumple estándar' : 'REVISAR · Fuera de rango';

    const b = rep.before || {};
    const a = rep.after || {};
    const row = (label, bv, av, unit, delta) => `<tr>
      <td>${esc(label)}</td>
      <td class="num val-a">${fmtDb(bv, unit)}</td>
      <td class="num val-b">${fmtDb(av, unit)}</td>
      <td class="num dim">${delta}</td>
    </tr>`;
    const fmtDelta = (x, y, unit = ' dB') => (isFinite(x) && isFinite(y) ? `${(y - x) >= 0 ? '+' : ''}${(y - x).toFixed(1)}${unit}` : '—');

    const checksHtml = (rep.checks || []).map((c) => `
      <div class="check-item ${c.passed ? 'ok' : 'fail'}">
        <div><b>${esc(c.name)}</b><small>Objetivo: ${esc(c.requirement)}</small></div>
        <div class="row">
          <span class="mono">${esc(c.value)}</span>
          <span class="pill ${c.passed ? 'ok' : 'err'}">${c.passed ? 'PASS' : 'FAIL'}</span>
        </div>
      </div>`).join('');

    $('#st-report-body').innerHTML = `
      <div class="metrics-wrap">
        <table class="metrics-table">
          <thead><tr><th>Métrica</th><th class="num">Antes (A)</th><th class="num">Después (B)</th><th class="num">Delta</th></tr></thead>
          <tbody>
            ${row('Sonoridad integrada', b.integrated_lufs, a.integrated_lufs, ' LUFS', fmtDelta(b.integrated_lufs, a.integrated_lufs, ' LU'))}
            ${row('True Peak', b.true_peak_dbtp, a.true_peak_dbtp, ' dBTP', fmtDelta(b.true_peak_dbtp, a.true_peak_dbtp))}
            ${row('Nivel RMS', b.rms_dbfs, a.rms_dbfs, ' dBFS', fmtDelta(b.rms_dbfs, a.rms_dbfs))}
            ${row('Piso de ruido', b.noise_floor_dbfs, a.noise_floor_dbfs, ' dBFS', fmtDelta(b.noise_floor_dbfs, a.noise_floor_dbfs))}
            ${row('Rango dinámico (LRA)', b.loudness_range_lu, a.loudness_range_lu, ' LU', fmtDelta(b.loudness_range_lu, a.loudness_range_lu, ' LU'))}
          </tbody>
        </table>
      </div>
      <div class="check-list">${checksHtml}</div>`;
  }

  function applyLoaded(data) {
    currentFile = data.source_path || currentFile;
    if (typeof data.audio_track_index === 'number') currentTrackIndex = data.audio_track_index;
    currentReport = data.report || null;
    currentVad = data.vad_result || null;
    currentDuration = Number(data.duration_secs || 0);
    $('#st-run').disabled = !currentFile;
    wf.load(data);
    renderReport(currentReport);
    if (currentReport?.standard) setStdSeg(currentReport.standard);
    const hasSegs = Boolean(currentVad?.segments?.length);
    root.querySelectorAll('[data-exp]').forEach((b) => { b.disabled = !hasSegs; });
    $('#st-vad-meta').textContent = hasSegs
      ? `${currentVad.segments.length} segmentos de voz detectados (${currentVad.used_silero_onnx ? 'Silero VAD IA' : 'detector adaptativo'}).`
      : 'Carga o procesa un audio para detectar segmentos de voz y exportar marcadores.';
  }

  addEventListener('mxp:player-loaded', (e) => {
    if (e.detail.target === 'studio') applyLoaded(e.detail.data);
  });

  // ── Cargar archivo / Arrastrar / Procesar ──
  async function loadSourceFile(path) {
    currentFile = path;
    currentTrackIndex = 0;
    $('#st-run').disabled = false;
    try {
      toast('Generando preview 10s del archivo…', 2500);
      const data = await invoke('quick_preview_10s', {
        input: path,
        startSecs: 0,
        options: MXP.clone(options),
        audioTrackIndex: currentTrackIndex,
      });
      applyLoaded({ ...data, source_path: path, is_quick_preview: true, preview_start_secs: data.start_secs || 0, audio_track_index: currentTrackIndex });
    } catch (e) {
      toast(`No se pudo cargar en Estudio vocal: ${e}`, 7000);
    }
  }

  $('#st-pick').onclick = async () => {
    const p = await T.dialog.open({ multiple: false, filters: [{ name: 'Audio y video', extensions: MEDIA_EXTS }] });
    if (typeof p === 'string') loadSourceFile(p);
  };
  addEventListener('mxp:drop', (e) => {
    if (e.detail.page !== 'studio') return;
    const valid = e.detail.paths.find((p) => MEDIA_EXTS.includes(extOf(p)));
    if (valid) loadSourceFile(valid);
  });
  $('#st-run').onclick = async () => {
    if (!currentFile) return;
    await MXP.enqueue([{
      title: name(currentFile),
      task: { type: 'clean_voice', input: currentFile, options: { ...MXP.clone(options), audio_track_index: currentTrackIndex }, audio_track_index: currentTrackIndex },
    }]);
    toast('Añadido a la cola con la configuración actual del rack DSP.');
  };

  // ── Exportación EDL / FCPXML / Audacity ──
  root.querySelectorAll('[data-exp]').forEach((btn) => {
    btn.onclick = async () => {
      const fmt = btn.dataset.exp;
      if (!currentVad?.segments?.length) return;
      const ext = fmt === 'Edl' ? 'edl' : fmt === 'Fcpxml' ? 'fcpxml' : 'txt';
      const base = (name(currentFile) || 'cortes').replace(/\.[^.]+$/, '');
      const destPath = await T.dialog.save({ defaultPath: `${base}_${ext}.${ext}`, filters: [{ name: fmt.toUpperCase(), extensions: [ext] }] });
      if (!destPath) return;
      try {
        await invoke('export_timeline', {
          segments: currentVad.segments,
          sourcePath: currentFile,
          destPath,
          format: fmt,
          fps: 30,
          totalDurationSecs: currentDuration || currentVad.total_duration_secs || 0,
          vadConfig: options.vad,
        });
        toast(`Marcadores ${fmt} exportados.`);
        MXP.reveal(destPath);
      } catch (e) {
        toast(`No se pudo exportar: ${e}`, 7000);
      }
    };
  });

  // ── Enlace del Rack DSP de 7 etapas ↔ MXP.options ──
  function signedDb(v) { return `${v >= 0 ? '+' : ''}${Number(v).toFixed(1)} dB`; }

  function syncDspUI() {
    const sv = options.studio_voice;
    const vd = options.vad;
    $('#st-preset-pill').textContent = MXP.VOICE_PRESETS[sv.preset]?.label || sv.preset;

    $('#d-dehum').checked = Boolean(sv.dehum_enabled);
    $('#d-dehum-hz').value = String(sv.dehum_hz === 50 ? 50 : 60);
    $('#d-dehum-hz-v').textContent = `${sv.dehum_hz === 50 ? 50 : 60} Hz`;
    $('#d-dehum-h').value = String(sv.dehum_harmonics ?? 4);
    $('#d-dehum-h-v').textContent = String(sv.dehum_harmonics ?? 4);

    $('#d-hpf').checked = Boolean(sv.hpf_enabled);
    $('#d-hpf-hz').value = String(sv.hpf_hz ?? 80);
    $('#d-hpf-hz-v').textContent = `${Math.round(sv.hpf_hz ?? 80)} Hz`;

    $('#d-eq').checked = Boolean(sv.adaptive_eq_enabled);
    $('#d-warm').value = String(sv.warmth_db ?? 0); $('#d-warm-v').textContent = signedDb(sv.warmth_db ?? 0);
    $('#d-pres').value = String(sv.presence_db ?? 0); $('#d-pres-v').textContent = signedDb(sv.presence_db ?? 0);
    $('#d-air').value = String(sv.air_db ?? 0); $('#d-air-v').textContent = signedDb(sv.air_db ?? 0);
    $('#d-tilt').value = String(Math.round((sv.auto_tilt ?? 0) * 100)); $('#d-tilt-v').textContent = `${Math.round((sv.auto_tilt ?? 0) * 100)} %`;

    $('#d-deess').checked = Boolean(sv.deesser_enabled);
    $('#d-deess-th').value = String(sv.deesser_threshold_db ?? -24); $('#d-deess-th-v').textContent = `${sv.deesser_threshold_db ?? -24} dB`;
    $('#d-deess-r').value = String(sv.deesser_ratio ?? 4); $('#d-deess-r-v').textContent = `${Number(sv.deesser_ratio ?? 4).toFixed(1)}:1`;

    $('#d-comp').checked = Boolean(sv.compressor_enabled);
    $('#d-comp-th').value = String(sv.comp_threshold_db ?? -18); $('#d-comp-th-v').textContent = `${sv.comp_threshold_db ?? -18} dB`;
    $('#d-comp-r').value = String(sv.comp_ratio ?? 3.2); $('#d-comp-r-v').textContent = `${Number(sv.comp_ratio ?? 3.2).toFixed(1)}:1`;
    $('#d-comp-a').value = String(sv.comp_attack_ms ?? 8); $('#d-comp-a-v').textContent = `${sv.comp_attack_ms ?? 8} ms`;
    $('#d-comp-rel').value = String(sv.comp_release_ms ?? 90); $('#d-comp-rel-v').textContent = `${sv.comp_release_ms ?? 90} ms`;
    $('#d-comp-auto').checked = Boolean(sv.comp_auto_makeup);
    $('#d-comp-mk').value = String(sv.comp_makeup_db ?? 0);
    $('#d-comp-mk').disabled = Boolean(sv.comp_auto_makeup);
    $('#d-comp-mk-v').textContent = sv.comp_auto_makeup ? 'Auto' : `${Number(sv.comp_makeup_db ?? 0).toFixed(1)} dB`;

    $('#d-lvl').checked = Boolean(sv.auto_leveler_enabled);
    $('#d-lvl-tgt').value = String(sv.leveler_target_rms_db ?? -20); $('#d-lvl-tgt-v').textContent = `${Number(sv.leveler_target_rms_db ?? -20).toFixed(1)} dB`;
    $('#d-lvl-max').value = String(sv.leveler_max_gain_db ?? 12); $('#d-lvl-max-v').textContent = `${sv.leveler_max_gain_db ?? 12} dB`;
    $('#d-lvl-gate').value = String(sv.leveler_gate_db ?? -45); $('#d-lvl-gate-v').textContent = `${sv.leveler_gate_db ?? -45} dB`;

    $('#d-lim').checked = Boolean(sv.limiter_enabled);
    $('#d-lim-c').value = String(sv.limiter_ceiling_dbtp ?? -1.5); $('#d-lim-c-v').textContent = `${Number(sv.limiter_ceiling_dbtp ?? -1.5).toFixed(1)} dBTP`;
    $('#d-room').value = String(Math.round((sv.room_tone_blend ?? 0.04) * 100)); $('#d-room-v').textContent = `${Math.round((sv.room_tone_blend ?? 0.04) * 100)} %`;

    $('#d-debreath').checked = Boolean(vd.debreath_enabled);
    $('#d-db-att').value = String(vd.debreath_attenuation_db ?? -14); $('#d-db-att-v').textContent = `${vd.debreath_attenuation_db ?? -14} dB`;
    $('#d-trim').checked = Boolean(vd.auto_trim_enabled);
    $('#d-sil').value = String(vd.min_silence_ms ?? 600); $('#d-sil-v').textContent = `${vd.min_silence_ms ?? 600} ms`;
    $('#d-pad').value = String(vd.padding_ms ?? 120); $('#d-pad-v').textContent = `${vd.padding_ms ?? 120} ms`;

    setStdSeg(options.validation_standard || 'Podcast');
  }

  function bindDsp(id, event, fn) {
    $(`#${id}`).addEventListener(event, () => { fn(); syncDspUI(); notifyOptionsChanged('studio'); });
  }
  bindDsp('d-dehum', 'change', () => { options.studio_voice.dehum_enabled = $('#d-dehum').checked; });
  bindDsp('d-dehum-hz', 'change', () => { options.studio_voice.dehum_hz = Number($('#d-dehum-hz').value); });
  bindDsp('d-dehum-h', 'input', () => { options.studio_voice.dehum_harmonics = Number($('#d-dehum-h').value); });
  bindDsp('d-hpf', 'change', () => { options.studio_voice.hpf_enabled = $('#d-hpf').checked; });
  bindDsp('d-hpf-hz', 'input', () => { options.studio_voice.hpf_hz = Number($('#d-hpf-hz').value); });
  bindDsp('d-eq', 'change', () => { options.studio_voice.adaptive_eq_enabled = $('#d-eq').checked; });
  bindDsp('d-warm', 'input', () => { options.studio_voice.warmth_db = Number($('#d-warm').value); });
  bindDsp('d-pres', 'input', () => { options.studio_voice.presence_db = Number($('#d-pres').value); });
  bindDsp('d-air', 'input', () => { options.studio_voice.air_db = Number($('#d-air').value); });
  bindDsp('d-tilt', 'input', () => { options.studio_voice.auto_tilt = Number($('#d-tilt').value) / 100; });
  bindDsp('d-deess', 'change', () => { options.studio_voice.deesser_enabled = $('#d-deess').checked; });
  bindDsp('d-deess-th', 'input', () => { options.studio_voice.deesser_threshold_db = Number($('#d-deess-th').value); });
  bindDsp('d-deess-r', 'input', () => { options.studio_voice.deesser_ratio = Number($('#d-deess-r').value); });
  bindDsp('d-comp', 'change', () => { options.studio_voice.compressor_enabled = $('#d-comp').checked; });
  bindDsp('d-comp-th', 'input', () => { options.studio_voice.comp_threshold_db = Number($('#d-comp-th').value); });
  bindDsp('d-comp-r', 'input', () => { options.studio_voice.comp_ratio = Number($('#d-comp-r').value); });
  bindDsp('d-comp-a', 'input', () => { options.studio_voice.comp_attack_ms = Number($('#d-comp-a').value); });
  bindDsp('d-comp-rel', 'input', () => { options.studio_voice.comp_release_ms = Number($('#d-comp-rel').value); });
  bindDsp('d-comp-auto', 'change', () => { options.studio_voice.comp_auto_makeup = $('#d-comp-auto').checked; });
  bindDsp('d-comp-mk', 'input', () => { options.studio_voice.comp_makeup_db = Number($('#d-comp-mk').value); });
  bindDsp('d-lvl', 'change', () => { options.studio_voice.auto_leveler_enabled = $('#d-lvl').checked; });
  bindDsp('d-lvl-tgt', 'input', () => { options.studio_voice.leveler_target_rms_db = Number($('#d-lvl-tgt').value); });
  bindDsp('d-lvl-max', 'input', () => { options.studio_voice.leveler_max_gain_db = Number($('#d-lvl-max').value); });
  bindDsp('d-lvl-gate', 'input', () => { options.studio_voice.leveler_gate_db = Number($('#d-lvl-gate').value); });
  bindDsp('d-lim', 'change', () => { options.studio_voice.limiter_enabled = $('#d-lim').checked; });
  bindDsp('d-lim-c', 'input', () => { options.studio_voice.limiter_ceiling_dbtp = Number($('#d-lim-c').value); });
  bindDsp('d-room', 'input', () => { options.studio_voice.room_tone_blend = Number($('#d-room').value) / 100; });
  bindDsp('d-debreath', 'change', () => { options.vad.debreath_enabled = $('#d-debreath').checked; });
  bindDsp('d-db-att', 'input', () => { options.vad.debreath_attenuation_db = Number($('#d-db-att').value); });
  bindDsp('d-trim', 'change', () => { options.vad.auto_trim_enabled = $('#d-trim').checked; });
  bindDsp('d-sil', 'input', () => { options.vad.min_silence_ms = Number($('#d-sil').value); });
  bindDsp('d-pad', 'input', () => { options.vad.padding_ms = Number($('#d-pad').value); });

  addEventListener('mxp:options', (e) => { if (e.detail.origin !== 'studio') syncDspUI(); });
  addEventListener('mxp:ready', syncDspUI);
})();
