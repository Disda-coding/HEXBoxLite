(function () {
  const T = window.__TAURI__;
  const nameEl = document.getElementById('gName');
  const wrEl = document.getElementById('gWr');
  const wr2El = document.getElementById('gWr2');
  const dlEl = document.getElementById('gDl');
  const metaEl = document.getElementById('gMeta');
  const itsEl = document.getElementById('its');
  let lastSig = '';

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }
  function pct2(v) { return v == null ? '—' : (v * 100).toFixed(2) + '%'; }
  function pct1(v) { return v == null ? '—' : (v * 100).toFixed(1) + '%'; }
  function games(g) {
    if (!g) return '0 局';
    if (g >= 1e4) return (g / 1e4).toFixed(2) + ' 万局';
    return g + ' 局';
  }

  // 只显示胜率最高的一套五件套（ResG「第5件」那张表），装备用 Data Dragon 图标
  function render(d) {
    if (!d || !d.hero) return;
    const o = (d.orders && d.orders[0]) || d.order;
    const hw = d.hero.wr;
    const sig = String(d.hero.id) + '#' + (o ? o.wr.toFixed(4) + o.games : 'none') + '#' + (d.patch || '');
    if (sig === lastSig) return;
    lastSig = sig;

    nameEl.textContent = d.hero.name || '未识别';
    wrEl.textContent = hw != null ? `全网 ${pct1(hw)}` + (d.hero.tier ? ` · ${d.hero.tier}` : '') : '';

    if (!o || !o.ids || !o.ids.length) {
      wr2El.textContent = '—';
      dlEl.textContent = '';
      metaEl.textContent = '';
      itsEl.innerHTML = '<div id="empty">这个英雄还没有五件套数据</div>';
      return;
    }

    wr2El.textContent = pct2(o.wr);
    const delta = hw != null ? o.wr - hw : null;
    if (delta == null) {
      dlEl.textContent = '';
      dlEl.className = '';
    } else {
      dlEl.textContent = (delta >= 0 ? '+' : '−') + Math.abs(delta * 100).toFixed(1);
      dlEl.className = delta >= 0 ? 'up' : 'dn';
    }
    metaEl.textContent = `${pct1(o.pr)} · ${games(o.games)}`;

    // Data Dragon 的版本号是 patch + .1（16.23 → 16.23.1）
    const ver = (d.patch || '16.23') + '.1';
    const names = o.names || [];
    itsEl.innerHTML = o.ids
      .map((id, i) => {
        const url = `https://ddragon.leagueoflegends.com/cdn/${ver}/img/item/${id}.png`;
        return `<div class="it"><img src="${url}" alt="" onerror="this.style.visibility='hidden'"><span title="${esc(names[i] || '')}">${esc(names[i] || '')}</span></div>`;
      })
      .join('');
  }

  function clear() {
    lastSig = '';
    itsEl.innerHTML = '';
  }

  // 一次性把真实排版尺寸写进日志：窗口尺寸要按内容定，避免右侧留空白
  function logGeom(tag) {
    if (!T || !T.core || !T.core.invoke) return;
    const box = document.getElementById('box');
    const its = document.getElementById('its');
    const msg = `gear-geom[${tag}] inner=${innerWidth}x${innerHeight} dpr=${devicePixelRatio}`
      + ` box=${box.offsetWidth}x${box.offsetHeight} scrollH=${box.scrollHeight}`
      + ` its=${its.offsetWidth}x${its.offsetHeight} line=${its.scrollWidth}`;
    try { T.core.invoke('ui_debug', { msg }); } catch (e) {}
  }
  logGeom('load');
  window.addEventListener('resize', () => logGeom('resize'));

  if (T && T.event && T.event.listen) {
    T.event.listen('gear-update', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      try { T.core.invoke('ui_debug', { msg: 'gear-update ' + (p && p.hero ? p.hero.name : '?') }); } catch (e) {}
      render(p);
    });
    T.event.listen('gear-clear', () => clear());
  }
})();
