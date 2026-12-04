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
    // +1 兜住亚像素取整，避免最后一行字被裁一条边
    const need = Math.ceil(ir.bottom - br.top + pb) + 1;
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
    const need = Math.ceil(ir.bottom - br.top) + 9;
    const msg = `gear-geom[${tag}] inner=${innerWidth}x${innerHeight} dpr=${devicePixelRatio}`
      + ` box=${box.offsetWidth}x${box.offsetHeight} scrollH=${box.scrollHeight}`
      + ` its=${its.offsetWidth}x${its.offsetHeight} line=${its.scrollWidth} need=${need}`;
    try { T.core.invoke('ui_debug', { msg }); } catch (e) {}
  }
  logGeom('load');
  window.addEventListener('resize', () => logGeom('resize'));

  /* ---- 常驻拖动 ------------------------------------------------------
     窗口创建时关掉了鼠标穿透，整块面板按住即可拖。优先用 Tauri 原生
     startDragging()（进入系统移动循环，鼠标拖出 237×132 的小窗也不会丢事件）；
     Rust 侧 show_gear_at 每轮读 outer_position 检测漂移，把位置记进
     settings.gear_offset_x/y 并叠加到自动贴位基准上。 */
  function gearWindow() {
    try {
      return T && T.webviewWindow && T.webviewWindow.getCurrentWebviewWindow
        ? T.webviewWindow.getCurrentWebviewWindow() : null;
    } catch (_) { return null; }
  }
  function endDrag() { document.body.classList.remove('dragging'); }
  // 没有 startDragging 的运行时（浏览器预览）兜底：自己按位移 setPosition
  function manualDrag(ev, win) {
    if (!win || !win.setPosition || !win.outerPosition) return;
    Promise.resolve(win.outerPosition()).then((p) => {
      const sx = ev.screenX, sy = ev.screenY, ox = p.x, oy = p.y;
      const Pos = (T && T.dpi && T.dpi.PhysicalPosition) || null;
      const move = (e) => {
        const x = ox + (e.screenX - sx), y = oy + (e.screenY - sy);
        win.setPosition(Pos ? new Pos(x, y) : { type: 'Physical', x, y });
      };
      const up = () => { window.removeEventListener('pointermove', move); endDrag(); };
      window.addEventListener('pointermove', move);
      window.addEventListener('pointerup', up, { once: true });
    }).catch(endDrag);
  }
  async function beginDrag(ev) {
    if (ev.button !== 0) return;
    ev.preventDefault();
    document.body.classList.add('dragging');
    const win = gearWindow();
    if (win && typeof win.startDragging === 'function') {
      try {
        await win.startDragging();
        endDrag();
        return;
      } catch (e) {
        try { T.core.invoke('ui_debug', { msg: 'gear startDragging 失败: ' + e }); } catch (_) {}
      }
    }
    endDrag();
    manualDrag(ev, win);
  }
  document.addEventListener('mousedown', beginDrag);
  document.addEventListener('pointerup', endDrag);
  window.addEventListener('blur', endDrag);
  document.addEventListener('contextmenu', (e) => e.preventDefault());
  setTimeout(() => endDrag(), 1200); // 原生移动循环里收不到 pointerup 时的光标兜底
  try { T && T.core && T.core.invoke('ui_debug', { msg: 'gear 拖动已就绪' }); } catch (_) {}

  if (T && T.event && T.event.listen) {
    T.event.listen('gear-update', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      try { T.core.invoke('ui_debug', { msg: 'gear-update ' + (p && p.hero ? p.hero.name : '?') }); } catch (e) {}
      render(p);
    });
    T.event.listen('gear-clear', () => clear());
  }
})();
