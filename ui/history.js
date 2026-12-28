// Página Historial (Ctrl+6): últimas 500 exportaciones con métricas Antes/Después.
'use strict';
(() => {
  const { invoke, esc, icon, fmtTime, toast, ask, openFile, reveal } = MXP;

  const root = document.getElementById('history-root');
  const $ = (s) => root.querySelector(s);

  root.innerHTML = `
    <header class="head">
      <div><h1>Historial</h1><p>Tus últimos 500 archivos procesados</p></div>
      <button type="button" class="btn" id="hs-clear">${icon('trash')}Borrar historial</button>
    </header>
    <div class="card list-card">
      <input class="input slim" id="hs-search" type="search" placeholder="Buscar por nombre o herramienta" aria-label="Buscar en el historial">
      <div class="rows" id="hs-list"></div>
    </div>`;

  let entries = [];

  function toolLabel(kind) {
    const k = String(kind || '').toLowerCase();
    if (k.includes('sep')) return 'Separar';
    if (k.includes('conv')) return 'Convertir';
    if (k.includes('trim')) return 'Recorte';
    if (k.includes('merge')) return 'Unión';
    return 'Limpiar';
  }

  async function load() {
    try {
      entries = await invoke('history_list') || [];
    } catch {
      entries = [];
    }
    draw();
  }

  function draw() {
    const q = $('#hs-search').value.trim().toLowerCase();
    const shown = entries.map((h, i) => [h, i]).filter(([h]) => {
      const hay = `${h.title || ''} ${h.tool_kind || ''} ${h.format || ''}`.toLowerCase();
      return !q || hay.includes(q);
    });
    if (!shown.length) {
      $('#hs-list').innerHTML = `<div class="empty"><b>${q ? 'Sin resultados' : 'Aún no hay archivos en el historial'}</b>${q ? 'Prueba con otra palabra.' : 'Todo lo que limpies, separes o conviertas quedará registrado aquí.'}</div>`;
      return;
    }
    $('#hs-list').innerHTML = shown.map(([h, i]) => {
      const parts = [h.date, h.duration_secs ? fmtTime(h.duration_secs) : ''];
      const metrics = [];
      if (h.noise_reduction_db != null && isFinite(h.noise_reduction_db)) {
        metrics.push(`-${Math.abs(Number(h.noise_reduction_db)).toFixed(1)} dB`);
      }
      if (h.after_lufs != null && isFinite(h.after_lufs)) {
        metrics.push(`${Number(h.after_lufs).toFixed(1)} LUFS`);
      }
      const passPill = h.passed === true
        ? '<span class="pill ok">PASS</span>'
        : h.passed === false
          ? '<span class="pill err">FAIL</span>'
          : '';
      return `<div class="item">
        <span class="orb">${esc(String(h.format || 'AUD').toUpperCase().slice(0, 4))}</span>
        <div class="grow">
          <div class="row wrap" style="gap:6px">
            <b class="cut">${esc(h.title || 'Archivo')}</b>
            <span class="pill gold">${esc(toolLabel(h.tool_kind))}</span>
            ${passPill}
          </div>
          <small>${esc(parts.filter(Boolean).join(' · '))}${metrics.length ? ` · ${esc(metrics.join(' · '))}` : ''}</small>
        </div>
        <div class="row">
          ${h.output_path ? `<button type="button" class="btn sm" data-open="${i}">Abrir</button><button type="button" class="btn sm" data-rev="${i}">Carpeta</button>` : ''}
        </div>
      </div>`;
    }).join('');
  }

  $('#hs-search').oninput = draw;
  $('#hs-list').onclick = (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    if (b.dataset.open != null) openFile(entries[Number(b.dataset.open)]?.output_path);
    if (b.dataset.rev != null) reveal(entries[Number(b.dataset.rev)]?.output_path);
  };
  $('#hs-clear').onclick = async () => {
    if (await ask('¿Borrar todo el historial?\nLos archivos exportados en tu disco no se tocan.', 'Borrar historial')) {
      await invoke('history_clear').catch((e) => toast(String(e)));
      load();
    }
  };

  addEventListener('mxp:page', (e) => { if (e.detail === 'history') load(); });
  addEventListener('mxp:job-done', () => { if (MXP.page === 'history') load(); });
})();
