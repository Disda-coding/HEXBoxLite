(function () {
  const T = window.__TAURI__;
  const nameEl = document.getElementById('gName');
  const wrEl = document.getElementById('gWr');
  const wr2El = document.getElementById('gWr2');
  const dlEl = document.getElementById('gDl');
  const metaEl = document.getElementById('gMeta');
  const itsEl = document.getElementById('its');
  let lastSig = '';
  // 内容缩放系数：Rust 按 game_scale 放大窗口，这里用同一个值 zoom 内容。
  // 上报高度时要除以它 —— getBoundingClientRect 在 zoom 下返回的是放大后的值，
  // Rust 侧会再乘一次 scale，不除就会越量越高。
  let gs = 1;
  function applyScale(v) {
    const s = Math.min(2.5, Math.max(0.5, Number(v) || 1));
    if (Math.abs(s - gs) < 0.001) return;
    gs = s;
    document.documentElement.style.setProperty('--gs', String(s));
    requestAnimationFrame(fitToContent);
  }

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
      requestAnimationFrame(fitToContent);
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

    // 图标优先用随包内置的 PNG（游戏里访问 ddragon 常常超时，一失败就只剩文字），
    // 内置没有的（新装备/新版本）再回退到 ddragon，最后才隐藏。
    const ver = (d.patch || '16.23') + '.1';
    const names = o.names || [];
    itsEl.innerHTML = o.ids
      .map((id, i) => {
        const local = `icons/items/${id}.png`;
        const remote = `https://ddragon.leagueoflegends.com/cdn/${ver}/img/item/${id}.png`;
        const fb = `if(this.dataset.fb){this.src=this.dataset.fb;this.dataset.fb=''}else{this.style.visibility='hidden'}`;
        return `<div class="it"><img src="${local}" data-fb="${remote}" alt="" onerror="${fb}"><span title="${esc(names[i] || '')}">${esc(names[i] || '')}</span></div>`;
      })
      .join('');
    requestAnimationFrame(fitToContent);
  }

  // 按内容实测高度回报窗口：字体/DPI 不同也不会把中文名或下内边距切掉
  function fitToContent() {
    if (!T || !T.core || !T.core.invoke) return;
    const box = document.getElementById('box');
    const its = document.getElementById('its');
    if (!box || !its || !its.offsetHeight) return;
    const br = box.getBoundingClientRect();
    const ir = its.getBoundingClientRect();
    const pb = parseFloat(getComputedStyle(box).paddingBottom) || 9;
    // +1 兜住亚像素取整，避免最后一行字被裁一条边。
    // 除以 gs：页面是 zoom 过的，量到的是放大后的高度，Rust 会再乘 scale。
    const need = (Math.ceil(ir.bottom - br.top + pb) + 1) / gs;
    try { T.core.invoke('gear_fit', { h: need }); } catch (e) {}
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
    // need：内容自然高度（图标区底边到面板顶 + 下内边距），用来定窗口高度
    const br = box.getBoundingClientRect();
    const ir = its.getBoundingClientRect();
    const need = (Math.ceil(ir.bottom - br.top) + 9) / gs;
    const msg = `gear-geom[${tag}] inner=${innerWidth}x${innerHeight} dpr=${devicePixelRatio}`
      + ` box=${box.offsetWidth}x${box.offsetHeight} scrollH=${box.scrollHeight}`
      + ` its=${its.offsetWidth}x${its.offsetHeight} line=${its.scrollWidth} need=${need}`;
    try { T.core.invoke('ui_debug', { msg }); } catch (e) {}
  }
  logGeom('load');
  window.addEventListener('resize', () => logGeom('resize'));

  document.addEventListener('contextmenu', (e) => e.preventDefault());

  if (T && T.event && T.event.listen) {
    T.event.listen('gear-update', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      try { T.core.invoke('ui_debug', { msg: 'gear-update ' + (p && p.hero ? p.hero.name : '?') }); } catch (e) {}
      render(p);
    });
    T.event.listen('gear-clear', () => clear());
    // 窗口尺寸随游戏分辨率变化时，Rust 下发新的缩放系数（只在变化时发一次）
    T.event.listen('gear-scale', (ev) => {
      const v = typeof ev.payload === 'string' ? parseFloat(ev.payload) : Number(ev.payload);
      applyScale(v);
    });
  }
})();
