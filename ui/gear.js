(function () {
  const T = window.__TAURI__;
  const box = document.getElementById('box');
  const nameEl = document.getElementById('gName');
  const wrEl = document.getElementById('gWr');
  const listEl = document.getElementById('list');
  const emptyEl = document.getElementById('empty');
  let lastSig = '';

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }
  function pct(v) { return v == null ? '—' : (v * 100).toFixed(2) + '%'; }
  function pct1(v) { return v == null ? '—' : (v * 100).toFixed(1) + '%'; }
  function games(g) {
    if (!g) return '0 局';
    if (g >= 1e4) return (g / 1e4).toFixed(2) + ' 万局';
    return g + ' 局';
  }
  function cls(v) { return v >= 0 ? 'up' : 'dn'; }

  // 出装组合：ResG 站「第 5 件」那张表。胜率相对本英雄整体胜率为正标红、为负标绿。
  function render(d) {
    if (!d || !d.hero) return;
    const orders = d.orders || (d.order ? [d.order] : []);
    const hw = d.hero.wr;
    const sig = String(d.hero.id) + '#' + orders.map((o) => o.wr.toFixed(4) + o.games).join('|');
    if (sig === lastSig) return;
    lastSig = sig;

    nameEl.textContent = d.hero.name || '未识别';
    wrEl.textContent = hw != null ? `全网 ${pct1(hw)}` + (d.hero.tier ? ` · ${d.hero.tier}` : '') : '';

    if (!orders.length) {
      listEl.innerHTML = '';
      emptyEl.style.display = 'block';
    } else {
      emptyEl.style.display = 'none';
      listEl.innerHTML = orders
        .map((o, i) => {
          const delta = hw != null ? o.wr - hw : null;
          const dtag = delta == null ? '' : `<span class="dl ${cls(delta)}">${delta >= 0 ? '+' : '−'}${Math.abs(delta * 100).toFixed(1)}</span>`;
          return (
            `<div class="od">` +
            `<div class="top">` +
            `<span class="rk">${String(i + 1).padStart(2, '0')}</span>` +
            `<span class="wr ${delta == null ? 'up' : cls(delta)}">${pct(o.wr)}</span>` +
            dtag +
            `<span class="meta">${pct(o.pr)} · ${games(o.games)}</span>` +
            `</div>` +
            `<div class="its">${(o.names || []).map(esc).join(' → ')}</div>` +
            `</div>`
          );
        })
        .join('');
    }
    box.classList.add('on');
  }

  function clear() {
    lastSig = '';
    box.classList.remove('on');
  }

  if (T && T.event && T.event.listen) {
    T.event.listen('gear-update', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      render(p);
    });
    T.event.listen('gear-clear', () => clear());
  }
})();
