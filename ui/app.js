// Lo común a todas las páginas de MXP Denoiser: IPC, utilidades, opciones DSP,
// navegación, cola de trabajos, avisos, hardware y actualizaciones firmadas.
'use strict';
const MXP = (() => {
  const T = window.__TAURI__;
  const invoke = T.core.invoke;
  const $ = (s, root = document) => root.querySelector(s);
  const $$ = (s, root = document) => [...root.querySelectorAll(s)];

  /** Todo texto externo (nombres, rutas, errores, notas) pasa por aquí. */
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
  const name = (p) => String(p || '').split(/[\\/]/).pop();
  const dirOf = (p) => String(p || '').replace(/[\\/][^\\/]*$/, '');
  const extOf = (p) => (String(p || '').split('.').pop() || '').toLowerCase();
  const icon = (n, cls = 'sm') => `<i class="i ${cls}" style="--i:url(icons/${n}.png)"></i>`;
  const clone = (v) => JSON.parse(JSON.stringify(v));

  const AUDIO_EXTS = ['wav', 'mp3', 'flac', 'm4a', 'aac', 'ogg', 'opus', 'wma', 'aiff', 'aif', 'alac', 'mka', 'amr', 'ac3'];
  const VIDEO_EXTS = ['mp4', 'mkv', 'mov', 'avi', 'webm', 'flv', 'wmv', 'm4v', 'ts', 'mts', 'm2ts', 'mpg', 'mpeg', '3gp', 'ogv'];
  const MEDIA_EXTS = [...AUDIO_EXTS, ...VIDEO_EXTS];

  const EXPORT_FORMATS = [
    ['Wav16', 'WAV 16-bit'],
    ['Wav24', 'WAV 24-bit'],
    ['Wav32f', 'WAV 32-bit float'],
    ['Flac', 'FLAC (sin pérdida)'],
    ['Mp3', 'MP3'],
    ['M4a', 'M4A (AAC)'],
    ['Opus', 'OPUS'],
    ['Ogg', 'OGG Vorbis'],
  ];

  const DENOISE_MODELS = [
    ['DeepFilterNet3', 'DeepFilterNet 3', 'deepfilternet3', 'Integrado · 48 kHz'],
    ['GtcrnDns3', 'GTCRN DNS3', 'gtcrn-dns3', 'Ligero · 16 kHz'],
    ['MossFormer2Se48k', 'MossFormer2 SE 48K', 'mossformer2-se-48k', 'Estudio IA · 48 kHz'],
  ];

  const VOICE_PRESETS = {
    Raw: {
      label: 'Raw', desc: 'Solo limpieza IA',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: false, hpf_hz: 80,
      adaptive_eq_enabled: false, warmth_db: 0, presence_db: 0, air_db: 0, auto_tilt: 0,
      deesser_enabled: false, deesser_threshold_db: -24, deesser_ratio: 4.0,
      compressor_enabled: false, comp_threshold_db: -18, comp_ratio: 3.2, comp_attack_ms: 8, comp_release_ms: 90, comp_makeup_db: 0, comp_auto_makeup: false,
      auto_leveler_enabled: false, leveler_target_rms_db: -20, leveler_max_gain_db: 12, leveler_gate_db: -45,
      limiter_enabled: false, limiter_ceiling_dbtp: -1.5, room_tone_blend: 0,
    },
    Natural: {
      label: 'Natural', desc: 'Voz fiel y transparente',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: true, hpf_hz: 75,
      adaptive_eq_enabled: true, warmth_db: 0.5, presence_db: 0.8, air_db: 0.5, auto_tilt: 0.35,
      deesser_enabled: true, deesser_threshold_db: -22, deesser_ratio: 3.0,
      compressor_enabled: true, comp_threshold_db: -20, comp_ratio: 2.2, comp_attack_ms: 12, comp_release_ms: 110, comp_makeup_db: 0, comp_auto_makeup: true,
      auto_leveler_enabled: true, leveler_target_rms_db: -21, leveler_max_gain_db: 9, leveler_gate_db: -45,
      limiter_enabled: true, limiter_ceiling_dbtp: -1.5, room_tone_blend: 0.05,
    },
    PodcastPro: {
      label: 'Podcast Pro', desc: 'Cálida, pareja y clara',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: true, hpf_hz: 80,
      adaptive_eq_enabled: true, warmth_db: 1.5, presence_db: 2.0, air_db: 1.5, auto_tilt: 0.65,
      deesser_enabled: true, deesser_threshold_db: -24, deesser_ratio: 4.0,
      compressor_enabled: true, comp_threshold_db: -18, comp_ratio: 3.2, comp_attack_ms: 8, comp_release_ms: 90, comp_makeup_db: 0, comp_auto_makeup: true,
      auto_leveler_enabled: true, leveler_target_rms_db: -20, leveler_max_gain_db: 12, leveler_gate_db: -45,
      limiter_enabled: true, limiter_ceiling_dbtp: -1.5, room_tone_blend: 0.04,
    },
    YouTubeCrisp: {
      label: 'YouTube', desc: 'Brillo y presencia',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: true, hpf_hz: 90,
      adaptive_eq_enabled: true, warmth_db: 1.0, presence_db: 3.2, air_db: 2.8, auto_tilt: 0.75,
      deesser_enabled: true, deesser_threshold_db: -25, deesser_ratio: 4.5,
      compressor_enabled: true, comp_threshold_db: -17, comp_ratio: 3.8, comp_attack_ms: 6, comp_release_ms: 75, comp_makeup_db: 0, comp_auto_makeup: true,
      auto_leveler_enabled: true, leveler_target_rms_db: -18, leveler_max_gain_db: 12, leveler_gate_db: -44,
      limiter_enabled: true, limiter_ceiling_dbtp: -1.0, room_tone_blend: 0.03,
    },
    AudiobookAcx: {
      label: 'ACX', desc: 'Audiolibros -20 dB RMS',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: true, hpf_hz: 80,
      adaptive_eq_enabled: true, warmth_db: 0.8, presence_db: 1.2, air_db: 0.8, auto_tilt: 0.45,
      deesser_enabled: true, deesser_threshold_db: -23, deesser_ratio: 3.5,
      compressor_enabled: true, comp_threshold_db: -20, comp_ratio: 2.5, comp_attack_ms: 10, comp_release_ms: 100, comp_makeup_db: 0, comp_auto_makeup: true,
      auto_leveler_enabled: true, leveler_target_rms_db: -20, leveler_max_gain_db: 10, leveler_gate_db: -48,
      limiter_enabled: true, limiter_ceiling_dbtp: -3.0, room_tone_blend: 0.05,
    },
    Broadcast: {
      label: 'Broadcast', desc: 'Radio y TV -23 LUFS',
      dehum_enabled: false, dehum_hz: 60, dehum_harmonics: 4,
      hpf_enabled: true, hpf_hz: 85,
      adaptive_eq_enabled: true, warmth_db: 1.2, presence_db: 2.4, air_db: 1.8, auto_tilt: 0.7,
      deesser_enabled: true, deesser_threshold_db: -24, deesser_ratio: 4.5,
      compressor_enabled: true, comp_threshold_db: -16, comp_ratio: 4.2, comp_attack_ms: 5, comp_release_ms: 65, comp_makeup_db: 0, comp_auto_makeup: true,
      auto_leveler_enabled: true, leveler_target_rms_db: -19, leveler_max_gain_db: 14, leveler_gate_db: -45,
      limiter_enabled: true, limiter_ceiling_dbtp: -1.0, room_tone_blend: 0.03,
    },
  };

  function presetConfig(preset) {
    const p = VOICE_PRESETS[preset] || VOICE_PRESETS.PodcastPro;
    const { label, desc, ...cfg } = p;
    return { preset: VOICE_PRESETS[preset] ? preset : 'PodcastPro', ...cfg };
  }

  function defaultProcessingOptions() {
    return {
      denoise: {
        model: 'DeepFilterNet3',
        atten_lim_db: 100,
        post_filter: true,
        post_filter_beta: 0.02,
        intensity: 0.85,
        double_pass: false,
        chunk_secs: 30,
        overlap_secs: 0.5,
      },
      studio_voice: presetConfig('PodcastPro'),
      loudness: 'Podcast',
      vad: {
        auto_trim_enabled: false,
        min_silence_ms: 600,
        padding_ms: 120,
        crossfade_ms: 15,
        speech_threshold: 0.45,
        debreath_enabled: false,
        debreath_attenuation_db: -14,
      },
      export_format: 'Wav24',
      mp3_bitrate_kbps: 320,
      audio_track_index: 0,
      validation_standard: 'Podcast',
      output_dir: null,
    };
  }

  // Opciones compartidas en vivo entre Limpiar voz, Estudio vocal y Watch folder.
  const options = defaultProcessingOptions();

  const fmtTime = (s, ms = false) => {
    if (s == null || !isFinite(s)) return ms ? '0:00.0' : '0:00';
    const neg = s < 0;
    s = Math.abs(s);
    const whole = Math.floor(s);
    const tenths = Math.floor((s - whole) * 10);
    const pad = (n) => String(n).padStart(2, '0');
    const h = Math.floor(whole / 3600);
    const m = Math.floor((whole % 3600) / 60);
    const sec = whole % 60;
    const core = h ? `${h}:${pad(m)}:${pad(sec)}` : `${m}:${pad(sec)}`;
    return (neg ? '-' : '') + (ms ? `${core}.${tenths}` : core);
  };

  const fmtSize = (b) => {
    if (!b || !isFinite(b) || b <= 0) return '0 KB';
    if (b >= 1e9) return `${(b / 1e9).toFixed(2).replace('.', ',')} GB`;
    if (b >= 1e6) return `${(b / 1e6).toFixed(b >= 10e6 ? 0 : 1).replace('.', ',')} MB`;
    return `${Math.max(1, Math.round(b / 1e3))} KB`;
  };

  const fmtDb = (v, suffix = ' dB') => (v == null || !isFinite(v) ? '—' : `${v.toFixed(1)}${suffix}`);

  function parseTime(str) {
    const s = String(str ?? '').trim();
    if (!s) return null;
    const parts = s.split(':').map(Number);
    if (parts.length > 3 || parts.some((n) => !(n >= 0))) {
      throw new Error('Usa formato minutos:segundos, por ejemplo 1:30.');
    }
    return parts.reduce((acc, n) => acc * 60 + n, 0);
  }

  function toast(msg, ms = 3600) {
    const t = $('#toast');
    t.textContent = String(msg ?? '');
    t.hidden = false;
    clearTimeout(toast.timer);
    toast.timer = setTimeout(() => { t.hidden = true; }, ms);
  }

  function ask(text, yes = 'Confirmar') {
    const d = $('#ask');
    $('p', d).textContent = text;
    $('[value=yes]', d).textContent = yes;
    d.returnValue = '';
    d.showModal();
    return new Promise((resolve) => {
      $$('button', d).forEach((b) => { b.onclick = () => d.close(b.value); });
      d.onclose = () => resolve(d.returnValue === 'yes');
    });
  }

  /** Controles segmentados. `options`: [valor, etiqueta, claseExtra?]. */
  function segmented(el, items, value, onChange) {
    el.innerHTML = items.map(([v, l]) => `<button type="button" data-v="${esc(v)}">${esc(l)}</button>`).join('');
    const set = (v) => $$('button', el).forEach((b) => {
      const active = b.dataset.v === String(v);
      const custom = items.find(([k]) => String(k) === b.dataset.v)?.[2];
      b.classList.remove('on', 'on-cyan', 'on-ok');
      if (active) b.classList.add(custom || 'on');
      b.setAttribute('aria-pressed', String(active));
    });
    el.onclick = (e) => {
      const b = e.target.closest('button');
      if (!b || b.disabled) return;
      set(b.dataset.v);
      onChange(b.dataset.v);
    };
    set(value);
    return set;
  }

  function fillFormats(selectEl, val) {
    selectEl.innerHTML = EXPORT_FORMATS.map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join('');
    if (val) selectEl.value = val;
  }

  function isLossyBitrateFormat(fmt) {
    return ['Mp3', 'M4a', 'Opus', 'Ogg'].includes(fmt);
  }

  const probeCache = new Map();
  async function probeFile(path) {
    if (probeCache.has(path)) return probeCache.get(path);
    try {
      const info = await invoke('probe_media_file', { path });
      probeCache.set(path, info);
      return info;
    } catch {
      return null;
    }
  }

  async function pickOutputDir(current) {
    const picked = await T.dialog.open({ directory: true, defaultPath: current || settings.output_dir || undefined });
    return typeof picked === 'string' ? picked : null;
  }

  // ── Ajustes persistentes ──
  const settings = {};
  let appInfo = { version: '2.0.0', download_dir: '', data_dir: '', models_dir: '', logs_dir: '' };
  let saveTimer;
  function saveSettings() {
    settings.processing_options = clone(options);
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      invoke('settings_save', { settings }).catch((e) => toast(`No se pudieron guardar los ajustes: ${e}`, 6000));
    }, 400);
  }

  function notifyOptionsChanged(origin = '') {
    saveSettings();
    dispatchEvent(new CustomEvent('mxp:options', { detail: { origin, options } }));
  }

  // ── Navegación ──
  let page = 'clean';
  function showPage(p) {
    page = p;
    $$('#nav button').forEach((b) => {
      const on = b.dataset.page === p;
      b.classList.toggle('active', on);
      b.toggleAttribute('aria-current', on);
    });
    $$('main > section').forEach((s) => { s.hidden = s.dataset.page !== p; });
    dispatchEvent(new CustomEvent('mxp:page', { detail: p }));
  }

  // ── Cola incremental ──
  const jobs = new Map(); // id → { job, el }
  const ENDED = ['done', 'failed', 'cancelled'];

  function jobHtml(j) {
    const pct = Math.max(0, Math.min(100, Math.round(j.percent || 0)));
    const btn = (act, label) => `<button type="button" class="btn" data-act="${act}">${label}</button>`;
    let status = '';
    let acts = '';
    let bar = '';
    const isSeparate = j.task?.type === 'separate_stems'
      || Boolean(j.preview_instrumental_wav || j.instrumental_peaks?.length);
    const hasAudition = Boolean(j.preview_original_wav && j.preview_processed_wav);
    const nrDb = j.report?.noise_reduction_db;

    if (j.state === 'waiting') {
      status = '<span>En espera</span>';
      acts = btn('remove', 'Quitar');
    } else if (j.state === 'running') {
      status = `<span class="cut">${esc(j.message || 'Procesando…')}</span><span>${pct} %</span>`;
      bar = `<div class="bar"><i style="width:${pct}%"></i></div>`;
      acts = btn('cancel', 'Cancelar');
    } else if (j.state === 'done') {
      status = `<span>Listo${nrDb != null && isFinite(nrDb) ? ` · -${Math.abs(nrDb).toFixed(1)} dB` : ''}</span><span>${j.size ? fmtSize(j.size) : ''}</span>`;
      const outPath = j.file || '';
      acts = (hasAudition ? btn('audition', isSeparate ? 'Escuchar A/B/C' : 'Escuchar A/B') : '')
        + (outPath ? btn('open', 'Abrir') + btn('reveal', 'Carpeta') : '')
        + btn('remove', 'Quitar');
    } else if (j.state === 'cancelled') {
      status = '<span>Cancelado</span>';
      acts = btn('retry', 'Reintentar') + btn('remove', 'Quitar');
    } else if (j.state === 'failed') {
      const msg = typeof j.error === 'string' ? j.error : (j.error?.message || j.message || 'Error al procesar');
      const hint = typeof j.error === 'object' ? (j.error?.hint || '') : '';
      status = `${esc(msg)}${hint ? `<small>${esc(hint)}</small>` : ''}`;
      acts = btn('retry', 'Reintentar') + btn('remove', 'Quitar');
    }
    return `<div class="t cut" title="${esc(j.title)}">${esc(j.title)}</div><div class="s">${status}</div>${bar}<div class="acts">${acts}</div>`;
  }

  function upsert(changed) {
    if (!Array.isArray(changed)) return;
    const fresh = document.createDocumentFragment();
    for (const j of changed) {
      let entry = jobs.get(j.id);
      if (!entry) {
        entry = { el: document.createElement('div') };
        entry.el.dataset.id = j.id;
        fresh.append(entry.el);
        jobs.set(j.id, entry);
      }
      const { el, job: old } = entry;
      entry.job = j;
      if (old?.state === 'running' && j.state === 'running') {
        const tmp = document.createElement('div');
        tmp.innerHTML = jobHtml(j);
        for (let i = 0; i < 3; i++) {
          const next = tmp.children[0];
          if (!next) break;
          if (!el.children[i] || el.children[i].outerHTML !== next.outerHTML) {
            if (el.children[i]) el.children[i].replaceWith(next);
            else el.append(next);
          } else {
            next.remove();
          }
        }
      } else {
        el.className = `job ${j.state}`;
        el.innerHTML = jobHtml(j);
      }
      if (old && old.state !== j.state && ENDED.includes(j.state)) ended(j);
    }
    $('#queue').append(fresh);
    renderTotal();
  }

  let finished = { done: 0, failed: 0 };
  function ended(j) {
    if (j.state in finished) finished[j.state]++;
    if (j.state === 'done') dispatchEvent(new CustomEvent('mxp:job-done', { detail: j }));
    if ([...jobs.values()].some(({ job }) => !ENDED.includes(job.state))) return;
    const { done, failed } = finished;
    finished = { done: 0, failed: 0 };
    if (done + failed) {
      notify(failed ? `${done} listos, ${failed} con error` : done === 1 ? 'Procesamiento listo' : `${done} trabajos listos`, j.title);
    }
  }

  function renderTotal() {
    const all = [...jobs.values()].map((e) => e.job);
    const live = all.filter((j) => j.state !== 'cancelled');
    const active = live.filter((j) => !ENDED.includes(j.state));
    $('#queue-empty').hidden = all.length > 0;
    $('#queue-clear').hidden = !all.some((j) => ENDED.includes(j.state));
    $('#total').hidden = !active.length;
    if (!active.length) return;
    const pct = Math.floor(live.reduce((s, j) => s + (ENDED.includes(j.state) ? 100 : (j.percent || 0)), 0) / live.length);
    $('#ring').style.setProperty('--p', pct);
    $('#ring b').textContent = `${pct} %`;
    $('#total-title').textContent = `${live.length - active.length} de ${live.length} terminados`;
    const running = active.find((j) => j.state === 'running');
    $('#total-detail').textContent = running?.message || 'En marcha';
  }

  function removeJobs(ids) {
    invoke('queue_remove', { ids }).catch(() => {});
    for (const id of ids) {
      const entry = jobs.get(id);
      if (entry) { entry.el.remove(); jobs.delete(id); }
    }
    renderTotal();
  }

  $('#queue').onclick = (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (!act) return;
    const card = e.target.closest('.job');
    if (!card) return;
    const entry = jobs.get(Number(card.dataset.id)) || jobs.get(card.dataset.id);
    if (!entry) return;
    const { job } = entry;
    const ids = [job.id];
    const outPath = job.file || job.output_path || '';
    ({
      cancel: () => invoke('queue_cancel', { ids }).catch((x) => toast(String(x))),
      retry: () => invoke('queue_retry', { ids }).catch((x) => toast(String(x))),
      remove: () => removeJobs(ids),
      open: () => openFile(outPath),
      reveal: () => reveal(outPath),
      audition: () => auditionJob(job),
    })[act]?.();
  };

  $('#queue-clear').onclick = () => {
    const ids = [...jobs.values()].filter(({ job }) => ENDED.includes(job.state)).map(({ job }) => job.id);
    if (ids.length) removeJobs(ids);
  };

  async function auditionJob(job) {
    try {
      const data = await invoke('player_load_job', { id: job.id });
      const target = data.has_instrumental ? 'separate' : 'studio';
      showPage(target);
      dispatchEvent(new CustomEvent('mxp:player-loaded', { detail: { target, data } }));
    } catch (e) {
      toast(`No se pudo cargar la vista previa A/B: ${e}`, 6000);
    }
  }

  const enqueue = (list) => invoke('queue_add', { jobs: list }).catch((e) => toast(`No se pudo añadir a la cola: ${e}`, 8000));
  const openFile = (path) => { if (path) invoke('open_file', { path }).catch((e) => toast(String(e))); };
  const reveal = (path) => { if (path) T.opener.revealItemInDir(path).catch(() => toast('El archivo ya no está en su sitio.')); };

  // ── Avisos de Windows ──
  async function notify(title, body) {
    if (document.hasFocus()) return;
    try {
      const n = T.notification;
      if ((await n.isPermissionGranted()) || (await n.requestPermission()) === 'granted') {
        n.sendNotification({ title, body });
      }
    } catch { /* notificaciones opcionales */ }
  }

  // ── Estado de herramientas y hardware ──
  async function checkTools() {
    try {
      const list = await invoke('tools_status');
      const broken = (list || []).filter((t) => !t.ok && t.essential !== false);
      const banner = $('#tools-banner');
      banner.hidden = !broken.length;
      if (broken.length) {
        banner.innerHTML = `<b>Faltan componentes:</b> ${broken.map((t) => `${esc(t.label)} (${esc(t.problem || 'no encontrado')})`).join('; ')}. Algunas funciones de video o exportación pueden requerir FFmpeg.`;
      }
    } catch { /* ignorar */ }
  }

  async function checkHardware() {
    try {
      const hw = await invoke('hardware_status');
      const badge = $('#hw-badge');
      if (!badge || !hw) return;
      const isGpu = Boolean(hw.directml_available || /directml|gpu/i.test(String(hw.backend || '')));
      badge.classList.toggle('gpu', isGpu);
      badge.textContent = isGpu ? 'DirectML GPU' : 'CPU';
      badge.title = [hw.gpu_name, hw.detail].filter(Boolean).join(' · ') || hw.backend || 'Motor de inferencia';
    } catch { /* ignorar */ }
  }

  // ── Actualizaciones firmadas (Ed25519 + SHA-256) ──
  let pendingUpdate = null;
  let updating = false;
  let updateRunId = 0;

  function renderUpdateCard(u) {
    pendingUpdate = u;
    const slot = $('#update-slot');
    if (!u) { slot.innerHTML = ''; return; }
    slot.innerHTML = `<div class="update">
      <b class="wide">Versión ${esc(u.version)} disponible</b>
      <button type="button" class="btn primary" id="upd-open-btn" title="Ver novedades y actualizar">${icon('download')}<span class="wide">Actualizar</span></button>
    </div>`;
    $('#upd-open-btn').onclick = () => openUpdateDialog(u);
  }

  function openUpdateDialog(u) {
    const d = $('#update-dialog');
    $('#upd-title').textContent = `MXP Denoiser ${u.version} disponible`;
    $('#upd-meta').textContent = `${u.asset_name || 'Instalador'}${u.size ? ` · ${fmtSize(u.size)}` : ''}`;
    $('#upd-notes').textContent = u.notes || 'Mejoras de estabilidad y rendimiento.';
    $('#upd-progress').hidden = !updating;
    $('#upd-install').hidden = updating;
    $('#upd-cancel').hidden = !updating;
    $('#upd-skip').hidden = updating;
    $('#upd-later').textContent = updating ? 'Ocultar' : 'Más tarde';
    if (!d.open) d.showModal();
  }

  function bindUpdateDialog() {
    const d = $('#update-dialog');
    $('#upd-later').onclick = () => d.close();
    $('#upd-skip').onclick = async () => {
      if (!pendingUpdate) return;
      try {
        await invoke('update_skip', { version: pendingUpdate.version });
        renderUpdateCard(null);
        d.close();
        toast('Versión omitida.');
      } catch (e) { toast(String(e)); }
    };
    $('#upd-cancel').onclick = () => {
      updateRunId++;
      invoke('update_cancel').catch(() => {});
      updating = false;
      $('#upd-progress').hidden = true;
      $('#upd-install').hidden = false;
      $('#upd-cancel').hidden = true;
      $('#upd-skip').hidden = false;
      $('#upd-later').textContent = 'Más tarde';
      const btn = $('#upd-open-btn span');
      if (btn) btn.textContent = 'Actualizar';
    };
    $('#upd-install').onclick = async () => {
      const runId = ++updateRunId;
      updating = true;
      $('#upd-progress').hidden = false;
      $('#upd-install').hidden = true;
      $('#upd-cancel').hidden = false;
      $('#upd-skip').hidden = true;
      $('#upd-later').textContent = 'Ocultar';
      $('#upd-msg').textContent = 'Descargando y verificando firma…';
      $('#upd-pct').textContent = '0 %';
      $('#upd-bar').style.width = '0%';
      try {
        await invoke('update_install');
      } catch (e) {
        if (runId !== updateRunId) return;
        updating = false;
        const msg = String(e);
        if (!/cancel/i.test(msg)) toast(`No se pudo actualizar: ${msg}`, 8000);
        $('#upd-progress').hidden = true;
        $('#upd-install').hidden = false;
        $('#upd-cancel').hidden = true;
        $('#upd-skip').hidden = false;
        $('#upd-later').textContent = 'Más tarde';
        const btn = $('#upd-open-btn span');
        if (btn) btn.textContent = 'Actualizar';
      }
    };
    T.event.listen('update', ({ payload }) => {
      if (!updating) return;
      const done = Array.isArray(payload) ? payload[0] : (payload?.done || 0);
      const total = Array.isArray(payload) ? payload[1] : (payload?.total || 1);
      const msg = Array.isArray(payload) ? 'Descargando actualización…' : (payload?.msg || 'Descargando actualización…');
      const pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
      $('#upd-msg').textContent = msg;
      $('#upd-pct').textContent = `${pct} %`;
      $('#upd-bar').style.width = `${pct}%`;
      const btn = $('#upd-open-btn span');
      if (btn) btn.textContent = `${pct} %`;
    });
  }

  async function checkUpdate(force = false) {
    try {
      const u = await invoke('update_check', { force });
      renderUpdateCard(u || null);
      if (force) {
        if (u) openUpdateDialog(u);
        else toast('Ya tienes la última versión.');
      }
    } catch (e) {
      if (force) toast(`No se pudo buscar actualizaciones: ${e}`, 7000);
    }
  }

  async function start() {
    $$('#nav button').forEach((b) => { b.onclick = () => showPage(b.dataset.page); });
    addEventListener('keydown', (e) => {
      if (!e.ctrlKey || e.altKey || e.shiftKey || e.metaKey) return;
      const tag = document.activeElement?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || document.activeElement?.isContentEditable) return;
      if (document.querySelector('dialog[open]')) return;
      const idx = Number(e.key) - 1;
      const btns = $$('#nav button');
      if (idx >= 0 && idx < btns.length) {
        e.preventDefault();
        showPage(btns[idx].dataset.page);
      }
    });

    $('#btn-check-update').onclick = () => checkUpdate(true);
    $('#btn-open-logs').onclick = () => invoke('open_logs_dir').catch((e) => toast(String(e)));
    bindUpdateDialog();

    T.webview.getCurrentWebview().onDragDropEvent(({ payload: p }) => {
      if (p.type === 'enter') $('#dropzone').hidden = !p.paths?.length;
      if (p.type === 'leave' || p.type === 'drop') $('#dropzone').hidden = true;
      if (p.type !== 'drop' || !p.paths?.length) return;
      const targetPage = ['clean', 'studio', 'separate', 'tools'].includes(page) ? page : 'clean';
      if (targetPage !== page) showPage(targetPage);
      dispatchEvent(new CustomEvent('mxp:drop', { detail: { page: targetPage, paths: p.paths } }));
    });

    const [info, saved] = await Promise.all([
      invoke('app_info').catch(() => appInfo),
      invoke('settings_load').catch(() => ({})),
    ]);
    appInfo = Object.assign(appInfo, info || {});
    Object.assign(settings, saved || {});
    settings.output_dir ||= appInfo.download_dir || '';
    if (settings.processing_options) {
      const po = settings.processing_options;
      if (po.denoise) Object.assign(options.denoise, po.denoise);
      if (po.studio_voice) Object.assign(options.studio_voice, po.studio_voice);
      if (po.vad) Object.assign(options.vad, po.vad);
      if (po.loudness) options.loudness = po.loudness;
      if (po.export_format) options.export_format = po.export_format;
      if (po.mp3_bitrate_kbps) options.mp3_bitrate_kbps = po.mp3_bitrate_kbps;
      if (po.validation_standard) options.validation_standard = po.validation_standard;
      if (po.output_dir !== undefined) options.output_dir = po.output_dir;
    }
    $('#version').textContent = `Versión ${appInfo.version}`;

    // Escuchar antes de pedir la lista para no perder transiciones.
    await T.event.listen('jobs', ({ payload }) => upsert(payload));
    const list = await invoke('queue_list').catch(() => []);
    upsert((list || []).filter((j) => !jobs.has(j.id)));

    dispatchEvent(new CustomEvent('mxp:ready'));
    showPage('clean');
    checkTools();
    checkHardware();
    checkUpdate(false);
  }

  return {
    T, invoke, $, $$, esc, name, dirOf, extOf, icon, clone,
    AUDIO_EXTS, VIDEO_EXTS, MEDIA_EXTS, EXPORT_FORMATS, DENOISE_MODELS, VOICE_PRESETS,
    presetConfig, defaultProcessingOptions, options, notifyOptionsChanged,
    fmtTime, fmtSize, fmtDb, parseTime, toast, ask, segmented, fillFormats,
    isLossyBitrateFormat, probeFile, pickOutputDir,
    settings, saveSettings, get appInfo() { return appInfo; },
    showPage, enqueue, openFile, reveal, auditionJob, start, jobs, upsert,
    get page() { return page; },
  };
})();
