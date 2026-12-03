(function () {
  const T = window.__TAURI__;
  const wrap = document.getElementById('wrap');
  const head = document.getElementById('head');
  const row = document.getElementById('row');
  const heroes = document.getElementById('heroes');
  const gear = document.getElementById('gear');

  function games(g) {
    if (!g) return '';
    if (g >= 1e8) return (g / 1e8).toFixed(1) + '亿';
    if (g >= 1e4) return (g / 1e4).toFixed(1) + '万';
    return String(g);
  }

  let lastGear = '';
  // 出装条：ResG 6 件（带胜率影响，正红负绿，和 ResG 站上一致）+ Hexdata 5 件
  function renderGear(items) {
    if (!items || !items.length) { gear.style.display = 'none'; gear.innerHTML = ''; lastGear = ''; return; }
    const resg = items.filter((i) => i.source === 'ResG').slice(0, 6);
    const hex = items.filter((i) => i.source === 'Hexdata').slice(0, 5);
    const deltaTag = (d) => {
      if (d == null) return '';
      const v = d * 100;
      const cls = v >= 0 ? 'hi' : 'lo';
      const sign = v >= 0 ? '+' : '';
      return `<i class="${cls}">${sign}${v.toFixed(1)}</i>`;
    };
    const line = (list, cls, label, withDelta) => {
      if (!list.length) return '';
      const cells = list
        .map((i) => `<span class="it">${esc(i.name)} <b>${pct(i.wr)}</b>${withDelta ? deltaTag(i.delta) : ''}</span>`)
        .join('');
      return `<div class="gline"><span class="src ${cls}">${label}</span>${cells}</div>`;
    };
    const html = line(resg, '', 'RESG', true) + line(hex, 'hex', 'HEX', false);
    if (html === lastGear) return;
    lastGear = html;
    gear.innerHTML = html;
    gear.style.display = html ? 'block' : 'none';
  }

  function dbg(m) {
    try { if (T && T.core && T.core.invoke) T.core.invoke('ui_debug', { msg: m }); } catch (_) {}
  }

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }
  function pct(v) { return (v * 100).toFixed(1) + '%'; }
  function sgn(v) { return (v >= 0 ? '+' : '') + (v * 100).toFixed(1); }
  function games(g) {
    if (!g) return '0 局';
    if (g >= 1e8) return (g / 1e8).toFixed(1) + ' 亿局';
    if (g >= 1e4) return (g / 1e4).toFixed(1) + ' 万局';
    return g + ' 局';
  }
  function quality(q) {
    if (q === 'prismatic') return { cls: 'prismatic', txt: '棱彩' };
    if (q === 'gold') return { cls: 'gold', txt: '黄金' };
    if (q === 'silver') return { cls: 'silver', txt: '白银' };
    return { cls: '', txt: q || '—' };
  }
  function labelCls(l) {
    if (l === '推荐') return 'good';
    if (l === '可用') return 'mid';
    return 'bad';
  }

  function ticket(c, heroName) {
    const q = quality(c.quality);

    if (!c.matched) {
      return `<article class="tk unk">
        <div class="rk">?</div>
        <div class="hd"><span class="nm">没认出来</span></div>
        <div class="mt" style="margin-left:39px">原文「${esc(c.raw_text || '空')}」 · 再截一张</div>
      </article>`;
    }

    const rankCls = c.rank === 1 ? 'r1' : c.rank === 2 ? 'r2' : 'r3';
    const rankTxt = c.rank === 1 ? '①' : c.rank === 2 ? '②' : '③';
    const num = c.score.toFixed(1);
    const [whole, frac] = num.split('.');
    // ResG 全网胜率 + 相对本英雄的增量（正红负绿，和 ResG 站一致）
    const d = c.hero_delta;
    const dTag = d == null ? '' : `<i class="${d >= 0 ? 'hi' : 'lo'}">${d >= 0 ? '+' : '−'}${Math.abs(d * 100).toFixed(1)}</i>`;
    // 算法证据标注：精修模型（双重差分）与 ResG 收缩路径分开显示
    const evTag = c.delta_source === 'hexbox-matchup'
      ? `<span class="ev">双重差分${c.confidence != null ? ' ' + Math.round(c.confidence * 100) + '%' : ''}</span>`
      : c.delta_source === 'resg-shrunk' && c.confidence != null
        ? `<span class="ev">收缩 ${Math.round(c.confidence * 100)}%</span>`
        : '';
    const noteTag = c.delta_note ? `<span class="ev note">${esc(c.delta_note)}</span>` : '';
    const heroLine = c.hero_wr != null
      ? `<div class="mt">${esc(heroName || '本英雄')} 里 <b>${pct(c.hero_wr)}</b> · ${games(c.hero_games || 0)}${evTag}${noteTag}</div>`
      : `${evTag}${noteTag}`;

    return `<article class="tk ${rankCls}">
      <div class="rk">${rankTxt}</div>
      <div class="hd">
        <span class="nm">${esc(c.name)}</span>
        <span class="q ${q.cls}">${q.txt}</span>
      </div>
      <div class="sc">
        <span class="num">${whole}<small>.${frac}</small></span>
        <span class="tag ${labelCls(c.label)}">${esc(c.label || '—')}</span>
      </div>
      <div class="rw">ResG <b>${pct(c.wr)}</b>${dTag}<span class="gm">${games(c.games)}</span></div>
      ${heroLine}
      ${c.rank === 1 ? '<span class="pick">选它</span>' : ''}
    </article>`;
  }

  let heroSig = '';
  function renderHeroes(p) {
    const rows = (p && p.rows) || [];
    if (!rows.length) { heroes.style.display = 'none'; return; }
    const sig = JSON.stringify(rows.map((r) => [r.idx, r.name, Math.round(r.wr * 1000), r.tier]));
    if (sig === heroSig) return;
    heroSig = sig;
    lastSig = '';
    wrap.style.display = 'none';
    heroes.style.display = 'block';
    const s = p.scale || 1;
    heroes.innerHTML = rows
      .map((r) => {
        const top = (13 + 79 * r.idx) * s + 15 * s;
        const low = r.wr < 0.49 ? ' class="low"' : '';
        return `<div class="hz" style="top:${top}px;transform:translateY(-50%)">` +
          `${esc(r.name)}<b${low}>${pct(r.wr)}</b>` +
          `${r.tier ? `<i>${esc(r.tier)}</i>` : ''}</div>`;
      })
      .join('');
    dbg('hero render ' + rows.length + ' 行');
  }
  function clearHeroes() {
    heroSig = '';
    heroes.style.display = 'none';
    heroes.innerHTML = '';
  }

  let lastSig = '';
  function render(rec) {
    if (!rec || !rec.candidates || !rec.candidates.length) { dbg('render 收到空数据'); return; }
    // 内容没变就不重绘（防止轮询反复重绘造成闪烁）
    const sig = JSON.stringify(rec.candidates.map((c) => [c.slot, c.name, c.rank, Math.round(c.score * 10), c.hero_wr, c.raw_text])) + '|' + rec.round + '|' + rec.hero_name + '|' + (rec.items || []).length;
    if (sig === lastSig) return;
    const first = !lastSig;
    lastSig = sig;
    clearHeroes();
    dbg('render ' + rec.candidates.length + ' 项');

    const cands = rec.candidates.slice().sort((a, b) => a.slot - b.slot);
    head.innerHTML =
      `<b>${esc(rec.hero_name || '英雄未知')}</b>` +
      `<i>第 ${rec.round || 1} 轮</i>` +
      `<i>${esc(rec.patch || '')}</i>` +
      `<i>${rec.elapsed_ms ? rec.elapsed_ms.toFixed(0) + 'ms' : ''}</i>`;

    row.innerHTML = cands.map((c) => ticket(c, rec.hero_name)).join('');
    // 三卡按检测器给出的真实中心定位（三卡不总是等距，flex space-between 会让中间那张偏）
    if (rec.layout && rec.layout.length === 3) {
      const cards = Array.from(row.children);
      cards.forEach((el, i) => {
        el.style.position = 'absolute';
        el.style.left = (rec.layout[i] * 100).toFixed(3) + '%';
        el.style.transform = 'translateX(-50%)';
        el.style.animation = 'none';
        el.style.top = '0';
      });
      row.style.position = 'relative';
      row.style.display = 'block';
      row.style.height = '118px';
    } else {
      row.style.display = 'flex';
      row.style.height = '';
      Array.from(row.children).forEach((el) => { el.style.position = ''; el.style.left = ''; el.style.transform = ''; });
    }
    renderGear(rec.items);
    wrap.style.display = 'flex';
    // 只在首次渲染时播放入场动画，后续更新不再重播（重播就是闪烁的来源）
    if (first) {
      wrap.style.animation = 'none';
      void wrap.offsetWidth;
      wrap.style.animation = '';
    }
  }

  if (T && T.event) {
    T.event.listen('recommendations', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      render(p);
    });
    T.event.listen('overlay-clear', () => { wrap.style.display = 'none'; lastSig = ''; lastGear = ''; gear.innerHTML = ''; clearHeroes(); });
    T.event.listen('hero-picks', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      renderHeroes(p);
    });
    T.event.listen('hero-clear', () => {
      clearHeroes();
      if (lastSig) wrap.style.display = 'flex';
    });
    if (T.core && T.core.invoke) {
      T.core.invoke('last_recommendation').then((p) => { if (p) render(p); }).catch(() => {});
    }
  }

  document.addEventListener('contextmenu', (e) => e.preventDefault());
  dbg('overlay 已载入');
})();


