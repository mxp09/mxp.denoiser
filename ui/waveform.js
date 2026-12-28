// Monitor de forma de onda A/B/C reutilizable (Estudio vocal y Separar voz).
// Dibuja en <canvas> con devicePixelRatio, rejilla en dB, zonas VAD en verde,
// Original A en cyan (#38bdf8), Procesado B en dorado (#ffd633) e Instrumental C en verde (#4ade80).
'use strict';
window.MXPWaveform = (() => {
  const { invoke, esc, icon, fmtTime, toast, segmented } = MXP;

  const COLOR = {
    a: '#38bdf8',
    b: '#ffd633',
    c: '#4ade80',
    vadBg: 'rgba(74, 222, 128, 0.13)',
    vadEdge: 'rgba(74, 222, 128, 0.45)',
    grid: 'rgba(246, 244, 236, 0.08)',
    gridText: 'rgba(170, 166, 152, 0.65)',
    playhead: '#f6f4ec',
    loopBg: 'rgba(255, 214, 51, 0.09)',
    loopLine: 'rgba(255, 214, 51, 0.72)',
  };

  function linToMeterPct(peak) {
    if (!peak || !isFinite(peak) || peak <= 0.0005) return 0;
    const db = 20 * Math.log10(peak);
    return Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
  }

  function create(container, opts = {}) {
    const uid = `wf-${Math.random().toString(36).slice(2, 8)}`;
    const showPreviewBtn = opts.showPreviewBtn !== false;
    const labels = opts.labels || { a: 'A · Original', b: 'B · Procesado', c: 'C · Instrumental' };
    const keyboardPage = opts.keyboardPage || 'studio';

    container.innerHTML = `
      <div class="wf-shell">
        <div class="wf-head">
          <div class="grow cut">
            <b id="${uid}-title">Monitor A/B</b>
            <small id="${uid}-sub">Carga un trabajo terminado o lanza un Preview 10s</small>
          </div>
          <div class="row wrap">
            <div class="seg" id="${uid}-src"></div>
            <button type="button" class="btn sm" id="${uid}-lm" title="Iguala el volumen perceptual A/B para comparar sin sesgo">
              ${icon('sparkles')}<span>Loudness Match</span><span class="mono dim" id="${uid}-lm-gain"></span>
            </button>
          </div>
        </div>

        <div class="wf-stage">
          <div class="wf-canvas-box" id="${uid}-box">
            <canvas id="${uid}-canvas"></canvas>
            <div class="wf-empty" id="${uid}-empty">
              <div>${icon('music', 'lg')}<p style="margin-top:8px">Sin audio cargado en el monitor</p><small>Procesa un archivo o pulsa <b>Escuchar A/B</b> en la cola.</small></div>
            </div>
            <div class="wf-hover" id="${uid}-hover" hidden>0:00.0</div>
          </div>
          <div class="vu-panel" title="Medidor de pico estéreo (L / R)">
            <div class="vu-clip" id="${uid}-clip"></div>
            <div class="vu-bars">
              <div class="vu-track"><div class="vu-fill" id="${uid}-vl"></div></div>
              <div class="vu-track"><div class="vu-fill" id="${uid}-vr"></div></div>
            </div>
            <div class="vu-labels"><span>L</span><span>R</span></div>
          </div>
        </div>

        <div class="wf-transport">
          <div class="row wrap">
            <button type="button" class="btn primary sm" id="${uid}-play" disabled>${icon('player-play')}<span>Reproducir</span></button>
            <button type="button" class="btn sm" id="${uid}-stop" disabled>${icon('player-stop')}Detener</button>
            <button type="button" class="btn sm" id="${uid}-loop" disabled title="Repetir ventana de 10 s (tecla L)">Loop 10s</button>
            ${showPreviewBtn ? `<button type="button" class="btn sm" id="${uid}-prev10" title="Previsualizar 10 s desde la posición actual">${icon('clock')}Preview 10s</button>` : ''}
            <span class="mono dim" id="${uid}-time">0:00.0 / 0:00.0</span>
          </div>
          <div class="wf-legend">
            <span><i class="wf-dot a"></i>${esc(labels.a.replace(/^A · /, ''))}</span>
            <span><i class="wf-dot b"></i>${esc(labels.b.replace(/^B · /, ''))}</span>
            <span id="${uid}-leg-c" hidden><i class="wf-dot c"></i>${esc(labels.c.replace(/^C · /, ''))}</span>
            <span id="${uid}-leg-vad" hidden><i class="wf-dot vad"></i>Voz (VAD)</span>
          </div>
        </div>
      </div>`;

    const el = (suffix) => document.getElementById(`${uid}-${suffix}`);
    const canvas = el('canvas');
    const ctx = canvas.getContext('2d');
    const box = el('box');

    let state = {
      loaded: false,
      playing: false,
      title: '',
      sourcePath: '',
      position: 0,
      duration: 0,
      activeSource: 'processed',
      loudnessMatch: false,
      matchGainDb: 0,
      hasInstrumental: false,
      isQuickPreview: false,
      previewStartSecs: 0,
      peaksA: [],
      peaksB: [],
      peaksC: [],
      vadSegments: [],
      loopActive: false,
      loopStart: 0,
      loopEnd: 10,
      peakL: 0,
      peakR: 0,
      clipHold: 0,
      dragging: false,
    };

    let setSourceUi = null;
    function rebuildSourceSeg() {
      const items = [
        ['original', labels.a, 'on-cyan'],
        ['processed', labels.b, 'on'],
      ];
      if (state.hasInstrumental) items.push(['instrumental', labels.c, 'on-ok']);
      setSourceUi = segmented(el('src'), items, state.activeSource, (val) => switchSource(val));
      el('leg-c').hidden = !state.hasInstrumental;
    }
    rebuildSourceSeg();

    function drawWaveform(peaks, color, alpha, w, h) {
      if (!peaks || !peaks.length) return;
      const mid = h / 2;
      const maxAmp = h * 0.44;
      const n = peaks.length;
      ctx.save();
      ctx.globalAlpha = alpha;
      ctx.strokeStyle = color;
      ctx.lineWidth = Math.max(1, Math.min(2, w / n));
      ctx.beginPath();
      for (let x = 0; x < w; x++) {
        const i0 = Math.floor((x / w) * n);
        const i1 = Math.max(i0 + 1, Math.floor(((x + 1) / w) * n));
        let p = 0;
        for (let i = i0; i < i1 && i < n; i++) {
          const v = Math.abs(peaks[i] || 0);
          if (v > p) p = v;
        }
        const amp = Math.min(1, p) * maxAmp;
        ctx.moveTo(x + 0.5, mid - amp);
        ctx.lineTo(x + 0.5, mid + amp);
      }
      ctx.stroke();
      ctx.restore();
    }

    function draw() {
      const rect = box.getBoundingClientRect();
      const dpr = Math.max(1, window.devicePixelRatio || 1);
      const w = Math.max(1, Math.floor(rect.width));
      const h = Math.max(1, Math.floor(rect.height));
      if (canvas.width !== Math.floor(w * dpr) || canvas.height !== Math.floor(h * dpr)) {
        canvas.width = Math.floor(w * dpr);
        canvas.height = Math.floor(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);

      // Rejilla en dB: 0, -6, -18 dBFS
      const mid = h / 2;
      const maxAmp = h * 0.44;
      ctx.font = '10px "Segoe UI", system-ui, sans-serif';
      ctx.textBaseline = 'middle';
      for (const [label, lin] of [['0 dB', 1.0], ['-6', 0.5], ['-18', 0.126]]) {
        for (const sign of (lin === 0 ? [0] : [-1, 1])) {
          const y = Math.round(mid + sign * lin * maxAmp) + 0.5;
          ctx.strokeStyle = COLOR.grid;
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(0, y);
          ctx.lineTo(w, y);
          ctx.stroke();
        }
        ctx.fillStyle = COLOR.gridText;
        ctx.fillText(label, 8, mid - lin * maxAmp + 8);
      }
      // Línea central
      ctx.strokeStyle = 'rgba(246, 244, 236, 0.14)';
      ctx.beginPath();
      ctx.moveTo(0, Math.round(mid) + 0.5);
      ctx.lineTo(w, Math.round(mid) + 0.5);
      ctx.stroke();

      if (!state.loaded || state.duration <= 0) return;

      // Resaltado VAD (zonas con voz)
      if (state.vadSegments?.length) {
        for (const seg of state.vadSegments) {
          const x0 = Math.max(0, (seg.start_secs / state.duration) * w);
          const x1 = Math.min(w, (seg.end_secs / state.duration) * w);
          if (x1 <= x0) continue;
          ctx.fillStyle = COLOR.vadBg;
          ctx.fillRect(x0, 0, x1 - x0, h);
          ctx.fillStyle = COLOR.vadEdge;
          ctx.fillRect(x0, h - 3, x1 - x0, 3);
        }
      }

      // Región Loop 10s
      if (state.loopActive && state.loopEnd > state.loopStart) {
        const lx0 = (state.loopStart / state.duration) * w;
        const lx1 = (state.loopEnd / state.duration) * w;
        ctx.fillStyle = COLOR.loopBg;
        ctx.fillRect(lx0, 0, lx1 - lx0, h);
        ctx.fillStyle = COLOR.loopLine;
        ctx.fillRect(lx0, 0, 2, h);
        ctx.fillRect(lx1 - 2, 0, 2, h);
      }

      // Curvas superpuestas (destaca la pista activa)
      const isA = state.activeSource === 'original';
      const isB = state.activeSource === 'processed';
      const isC = state.activeSource === 'instrumental';
      if (state.hasInstrumental) {
        if (!isA) drawWaveform(state.peaksA, COLOR.a, 0.22, w, h);
        if (!isB) drawWaveform(state.peaksB, COLOR.b, 0.25, w, h);
        if (!isC) drawWaveform(state.peaksC, COLOR.c, 0.25, w, h);
        if (isA) drawWaveform(state.peaksA, COLOR.a, 0.92, w, h);
        if (isB) drawWaveform(state.peaksB, COLOR.b, 0.95, w, h);
        if (isC) drawWaveform(state.peaksC, COLOR.c, 0.92, w, h);
      } else {
        if (!isA) drawWaveform(state.peaksA, COLOR.a, 0.32, w, h);
        if (!isB) drawWaveform(state.peaksB, COLOR.b, 0.34, w, h);
        if (isA) drawWaveform(state.peaksA, COLOR.a, 0.95, w, h);
        if (isB) drawWaveform(state.peaksB, COLOR.b, 0.95, w, h);
      }

      // Cabezal de reproducción
      const px = Math.max(0, Math.min(w, (state.position / state.duration) * w));
      ctx.fillStyle = COLOR.playhead;
      ctx.fillRect(Math.round(px), 0, 2, h);
      ctx.fillStyle = isA ? COLOR.a : isC ? COLOR.c : COLOR.b;
      ctx.beginPath();
      ctx.moveTo(px - 6, 0);
      ctx.lineTo(px + 7, 0);
      ctx.lineTo(px + 0.5, 9);
      ctx.closePath();
      ctx.fill();
    }

    function updateVu() {
      el('vl').style.height = `${linToMeterPct(state.peakL)}%`;
      el('vr').style.height = `${linToMeterPct(state.peakR)}%`;
      const clip = state.peakL >= 0.99 || state.peakR >= 0.99;
      if (clip) state.clipHold = performance.now() + 900;
      el('clip').classList.toggle('hot', performance.now() < state.clipHold);
    }

    function updateControls() {
      el('empty').hidden = state.loaded;
      el('play').disabled = !state.loaded;
      el('stop').disabled = !state.loaded;
      el('loop').disabled = !state.loaded;
      el('play').innerHTML = `${icon(state.playing ? 'player-stop' : 'player-play')}<span>${state.playing ? 'Pausar' : 'Reproducir'}</span>`;
      el('loop').classList.toggle('toggle-on', state.loopActive);
      el('lm').classList.toggle('toggle-on', state.loudnessMatch);
      el('lm-gain').textContent = state.loudnessMatch && isFinite(state.matchGainDb)
        ? `${state.matchGainDb >= 0 ? '+' : ''}${state.matchGainDb.toFixed(1)} dB`
        : '';
      el('leg-vad').hidden = !state.vadSegments?.length;
      el('time').textContent = `${fmtTime(state.position, true)} / ${fmtTime(state.duration, true)}`;
    }

    function load(data) {
      if (!data) return;
      state.loaded = true;
      state.playing = false;
      state.title = data.title || 'Audio';
      state.sourcePath = data.source_path || '';
      state.duration = Number(data.duration_secs || 0);
      state.position = 0;
      state.peaksA = data.original_peaks || [];
      state.peaksB = data.processed_peaks || [];
      state.peaksC = data.instrumental_peaks || [];
      state.hasInstrumental = Boolean(data.has_instrumental || state.peaksC.length);
      state.vadSegments = data.vad_result?.segments || [];
      state.isQuickPreview = Boolean(data.is_quick_preview);
      state.previewStartSecs = Number(data.preview_start_secs || data.start_secs || 0);
      state.activeSource = state.hasInstrumental ? 'processed' : 'processed';
      state.loopActive = false;
      state.loopStart = 0;
      state.loopEnd = Math.min(10, state.duration || 10);
      state.peakL = 0;
      state.peakR = 0;

      el('title').textContent = state.title;
      el('sub').textContent = state.isQuickPreview
        ? `Preview 10s desde ${fmtTime(state.previewStartSecs, true)}`
        : `${fmtTime(state.duration, true)}${state.vadSegments.length ? ` · ${state.vadSegments.length} segmentos de voz` : ''}`;
      rebuildSourceSeg();
      updateControls();
      updateVu();
      draw();
      startPolling();
    }

    async function togglePlay() {
      if (!state.loaded) return;
      try {
        if (state.playing) {
          await invoke('player_pause');
          state.playing = false;
        } else {
          await invoke('player_play');
          state.playing = true;
        }
        updateControls();
      } catch (e) { toast(String(e)); }
    }

    async function stop() {
      if (!state.loaded) return;
      try {
        await invoke('player_stop');
        state.playing = false;
        state.position = 0;
        state.peakL = 0;
        state.peakR = 0;
        updateControls();
        updateVu();
        draw();
      } catch (e) { toast(String(e)); }
    }

    async function switchSource(src) {
      if (src === 'instrumental' && !state.hasInstrumental) return;
      state.activeSource = src;
      if (setSourceUi) setSourceUi(src);
      draw();
      if (!state.loaded) return;
      try {
        await invoke('player_set_source', { source: src });
      } catch (e) { toast(String(e)); }
    }

    async function toggleLoudnessMatch() {
      state.loudnessMatch = !state.loudnessMatch;
      updateControls();
      try {
        await invoke('player_set_loudness_match', { enabled: state.loudnessMatch });
      } catch (e) { toast(String(e)); }
    }

    async function toggleLoop() {
      if (!state.loaded || state.duration <= 0) return;
      state.loopActive = !state.loopActive;
      if (state.loopActive) {
        const start = Math.max(0, Math.min(state.position, Math.max(0, state.duration - 1)));
        const end = Math.min(state.duration, start + 10);
        state.loopStart = start;
        state.loopEnd = end;
        await invoke('player_set_loop', { startSecs: start, endSecs: end }).catch((e) => toast(String(e)));
      } else {
        await invoke('player_set_loop', { startSecs: null, endSecs: null }).catch((e) => toast(String(e)));
      }
      updateControls();
      draw();
    }

    async function seekAtClientX(clientX) {
      if (!state.loaded || state.duration <= 0) return;
      const rect = box.getBoundingClientRect();
      const frac = Math.max(0, Math.min(1, (clientX - rect.left) / Math.max(1, rect.width)));
      const secs = frac * state.duration;
      state.position = secs;
      updateControls();
      draw();
      invoke('player_seek', { secs }).catch(() => {});
    }

    box.addEventListener('pointerdown', (e) => {
      if (!state.loaded) return;
      state.dragging = true;
      box.setPointerCapture?.(e.pointerId);
      seekAtClientX(e.clientX);
    });
    box.addEventListener('pointermove', (e) => {
      const rect = box.getBoundingClientRect();
      const frac = Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width)));
      if (state.loaded && state.duration > 0) {
        const hv = el('hover');
        hv.hidden = false;
        hv.style.left = `${Math.max(30, Math.min(rect.width - 30, e.clientX - rect.left))}px`;
        hv.textContent = fmtTime(frac * state.duration, true);
      }
      if (state.dragging) seekAtClientX(e.clientX);
    });
    box.addEventListener('pointerup', () => { state.dragging = false; });
    box.addEventListener('pointerleave', () => { state.dragging = false; el('hover').hidden = true; });

    el('play').onclick = togglePlay;
    el('stop').onclick = stop;
    el('loop').onclick = toggleLoop;
    el('lm').onclick = toggleLoudnessMatch;
    if (showPreviewBtn) {
      el('prev10').onclick = () => opts.onPreview10?.(state.position, state.sourcePath);
    }

    // Atajos de teclado activos solo cuando esta página es visible y no se escribe en un input.
    addEventListener('keydown', (e) => {
      if (MXP.page !== keyboardPage || !state.loaded) return;
      if (e.ctrlKey || e.altKey || e.metaKey) return;
      const tag = document.activeElement?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || document.activeElement?.isContentEditable) return;
      if (document.querySelector('dialog[open]')) return;
      const k = e.key.toLowerCase();
      if (e.code === 'Space') { e.preventDefault(); togglePlay(); }
      else if (k === 'a') { e.preventDefault(); switchSource('original'); }
      else if (k === 'b') { e.preventDefault(); switchSource('processed'); }
      else if (k === 'c' && state.hasInstrumental) { e.preventDefault(); switchSource('instrumental'); }
      else if (k === 'l') { e.preventDefault(); toggleLoop(); }
    });

    // Polling de snapshot cuando el monitor está visible (ligero ~60 ms).
    let rafTimer = null;
    async function pollTick() {
      if (!state.loaded || MXP.page !== keyboardPage) return;
      try {
        const snap = await invoke('player_snapshot');
        if (snap) {
          state.playing = Boolean(snap.is_playing);
          if (!state.dragging) state.position = Number(snap.position_secs || 0);
          if (snap.duration_secs > 0) state.duration = Number(snap.duration_secs);
          state.loudnessMatch = Boolean(snap.loudness_match);
          state.matchGainDb = Number(snap.match_gain_db || 0);
          state.peakL = Number(snap.peak_l || 0);
          state.peakR = Number(snap.peak_r || 0);
          if (snap.active_source && snap.active_source !== state.activeSource) {
            state.activeSource = snap.active_source;
            if (setSourceUi) setSourceUi(state.activeSource);
          }
          updateControls();
          updateVu();
          draw();
        }
      } catch { /* sin dispositivo o sin carga */ }
    }
    function startPolling() {
      if (rafTimer) return;
      rafTimer = setInterval(pollTick, 65);
    }

    const ro = new ResizeObserver(() => draw());
    ro.observe(box);
    draw();

    return {
      load,
      draw,
      togglePlay,
      stop,
      switchSource,
      get state() { return state; },
    };
  }

  return { create };
})();
