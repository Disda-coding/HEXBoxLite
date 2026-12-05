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

  function ticket(c, heroName, heroBase) {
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
    // 名字是否可信：只看「目录匹配分」，OCR 的 CTC 概率再高也不作数。
    // 模糊匹配低于 90 分就挂「疑似」并把原文摊出来，别让 0.9 的观感骗人。
    const lowMatch = (c.match_score == null ? 100 : c.match_score) < 90;
    const suspect = lowMatch ? '<span class="q suspect">疑似</span>' : '';
    // 卡片上只有两个胜率：**本英雄**带这个符文的胜率（大数字）和顶栏的**基线**，
    // 箭头就是两者之差（正红负绿，国内涨跌惯例）。全网胜率只在悬停提示里出现。
    //
    // 箭头取「屏幕上显示的那两个数之差」，不是原始差值直接取整 —— 否则用户心算
    // 会对不上：hero 52.14% / base 51.66% 时原始差 0.48 → 显示 0.5，但屏幕上
    // 52.1 − 51.7 = 0.4。先各自按显示精度取整再相减，51.7 → 52.1 永远是 +0.4。
    //
    // 也不能用 hero_delta：它按样本量收缩（raw × n/(n+16000)），每张卡样本量不同
    // → 收缩系数不同 → 同一局里会反推出三个不同的基线（实测德莱文 0.19 / 0.73 /
    // 0.45 → 反推 48.0% / 50.7% / 51.9%，而顶栏只有一个 51.7%）。收缩值只用于
    // 打分排序，鼠标悬停箭头能看到。
    const shown = (v) => Math.round(v * 1000) / 10; // 0.5210 → 52.1
    const d = (c.hero_wr != null && heroBase != null)
      ? shown(c.hero_wr) - shown(heroBase)
      : (c.hero_delta_raw == null ? null : c.hero_delta_raw * 100);
    const shrunk = c.hero_delta;
    const z = c.hero_delta_z;
    // |z| < 2：这个差值和「没有差别」在统计上区分不开（属性叠属性 +0.4 只有 1.0 倍
    // 标准误），用红绿箭头暗示方向是骗人，改灰色「≈」。数值仍然显示，只是不给方向。
    const flat = z != null && Math.abs(z) < 2;
    const tip = shrunk == null ? ''
      : `打分用收缩值 ${shrunk >= 0 ? '+' : '−'}${Math.abs(shrunk * 100).toFixed(1)}（${c.delta_source || '—'}${c.delta_note ? ' · ' + c.delta_note : ''}）`
        + (z == null ? '' : ` · 差值仅 ${Math.abs(z).toFixed(1)} 倍标准误${flat ? '，统计上与基线无差别' : ''}`);
    const dTag = d == null ? ''
      : flat ? `<i class="flat" title="${esc(tip)}">≈${Math.abs(d).toFixed(1)}</i>`
        : `<i class="${d >= 0 ? 'hi' : 'lo'}" title="${esc(tip)}">${d >= 0 ? '▲' : '▼'}${Math.abs(d).toFixed(1)}</i>`;
    // 这一行只放两个数：**本英雄**胜率（大数字）+ 相对基线的箭头。
    // 顶栏有「基线 xx.x%」，于是屏幕上就是「基线 51.7% → 本英雄 52.1% = ▲0.4」，
    // 正是用户要的心算关系。全网胜率挪进悬停提示 —— 基线 / 本英雄 / 全网三个胜率
    // 同屏必然误读（用户已经两次把大数字当成"这个符文在我身上的胜率"）。
    // 认不出英雄、或该英雄没有这个符文的统计时退回全网胜率，此时没有箭头。
    const hasHero = c.hero_wr != null;
    const bigVal = hasHero ? c.hero_wr : c.wr;
    const bigTip = hasHero
      ? `本英雄 ${pct(c.hero_wr)}（${games(c.hero_games)}）· 全网 ${pct(c.wr)}（${games(c.games)}）`
      : `全网 ${pct(c.wr)}（${games(c.games)}）· 该英雄没有这个符文的统计`;
    const tail = hasHero ? games(c.hero_games) : games(c.games);

    return `<article class="tk ${rankCls}">
      <div class="rk">${rankTxt}</div>
      <div class="hd">
        <span class="nm">${esc(c.name)}</span>
        <span class="q ${q.cls}">${q.txt}</span>${suspect}
      </div>
      <div class="sc">
        <span class="num">${whole}<small>.${frac}</small></span>
        <span class="tag ${labelCls(c.label)}">${esc(c.label || '—')}</span>
      </div>
      <div class="rw"><span title="${esc(bigTip)}">${hasHero ? '本英雄' : '全网'}</span> <b>${pct(bigVal)}</b>${dTag}<span class="gm">${tail}</span></div>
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

  // 卡片视觉缩放：Rust 的 show_at() 把浮窗高度设为 272*scale（见 pipeline.rs）。
  // 这里从窗口高度反推同一个 scale，**只改 CSS 呈现**，不参与识别/打分/定位。
  //
  // 两条约束取小：
  //  1) 高度约束 scaleH = 窗口高/272，让卡片和 Rust 按同一比例缩放（4K 才不会留白过大）；
  //  2) 间距约束：相邻卡中心的像素距 d = (layout[i+1]-layout[i]) * 窗口宽。
  //     卡片视觉宽取 d * GAP_KEEP（如 0.88），两侧各留 6% d 的空隙。
  //
  // 为什么必须加第 2 条：2K 全屏下 d≈479px，而高度约束算出的卡片宽是 480px
  // （360 * 1440/1080），两者刚好相等 —— 四张卡贴死在一起，没有呼吸感。
  // 720p 下 d≈239px 而卡片 360px，更是直接重叠。按 d 约束后所有分辨率都留出
  // 同比例（等宽）的缝隙，且卡片中心依旧锚在游戏卡中心，定位语义不变。
  const GAP_KEEP = 0.88; // 卡片宽 / 中心距；剩余 12% 平均分成两侧 6% 的 margin

  function scaleByHeight() {
    const h = window.innerHeight || window.outerHeight || 272;
    return Math.min(3.0, Math.max(0.5, h / 272));
  }

  // layout 缺省（无检测结果）时退回纯高度缩放
  function cardScale(layout) {
    const sH = scaleByHeight();
    if (!layout || layout.length < 2) return sH;
    const w = window.innerWidth || window.outerWidth || 0;
    if (!w) return sH;
    // 取最小的相邻中心距（layout 来自检测器，3/4 卡都不等距，按最窄的一档算才不重叠）
    let dMin = Infinity;
    for (let i = 1; i < layout.length; i++) {
      const d = (layout[i] - layout[i - 1]) * w;
      if (d > 0 && d < dMin) dMin = d;
    }
    if (!isFinite(dMin) || dMin <= 0) return sH;
    const sGap = (dMin * GAP_KEEP) / 360; // 卡片基准宽 360px
    return Math.min(3.0, Math.max(0.35, Math.min(sH, sGap)));
  }

  let lastLayout = null;
  function applyCardScale(layout) {
    if (layout === undefined) layout = lastLayout;
    else lastLayout = layout;
    const s = cardScale(layout);
    document.documentElement.style.setProperty('--card-scale', s.toFixed(4));
  }
  applyCardScale(null);
  window.addEventListener('resize', () => applyCardScale());

  let lastSig = '';
  function render(rec) {
    if (!rec || !rec.candidates || !rec.candidates.length) { dbg('render 收到空数据'); return; }
    // 内容没变就不重绘（防止轮询反复重绘造成闪烁）
    const sig = JSON.stringify(rec.candidates.map((c) => [c.slot, c.name, c.rank, Math.round(c.score * 10), c.hero_wr, c.hero_delta_raw == null ? null : Math.round(c.hero_delta_raw * 1000), c.hero_delta_z == null ? null : Math.round(c.hero_delta_z * 10), c.raw_text, Math.round((c.match_score == null ? 100 : c.match_score))])) + '|' + rec.round + '|' + rec.hero_name + '|' + (rec.hero_base == null ? '' : rec.hero_base) + '|' + (rec.items || []).length;
    if (sig === lastSig) return;
    const first = !lastSig;
    lastSig = sig;
    clearHeroes();
    dbg('render ' + rec.candidates.length + ' 项');

    const cands = rec.candidates.slice().sort((a, b) => a.slot - b.slot);
    head.innerHTML =
      `<b>${esc(rec.hero_name || '英雄未知')}</b>` +
      // 基线：卡上的 ▲/▼ 就是跟它比的。不写出来的话「51% 配绿色 ▼」看起来像 bug
      // （德莱文基线 51.7%，小蜜蜂本英雄 50.5% → 确实 −1.1%）。
      (rec.hero_base == null ? '' : `<i>基线 ${pct(rec.hero_base)}</i>`) +
      `<i>第 ${rec.round || 1} 轮</i>` +
      `<i>${esc(rec.patch || '')}</i>` +
      `<i>${rec.elapsed_ms ? rec.elapsed_ms.toFixed(0) + 'ms' : ''}</i>`;

    row.innerHTML = cands.map((c) => ticket(c, rec.hero_name, rec.hero_base)).join('');
    // 按检测器给出的真实中心定位（3 张、4 张都不等距，flex space-between 会让中间那张偏）
    if (rec.layout && rec.layout.length >= 2) {
      // 先按实际卡间距定好缩放，再写 left/transform —— 顺序不能反，
      // 否则 transform 用的是上一轮的 --card-scale。
      applyCardScale(rec.layout);
      const cards = Array.from(row.children);
      cards.forEach((el, i) => {
        if (i >= rec.layout.length) return;
        el.style.position = 'absolute';
        el.style.left = (rec.layout[i] * 100).toFixed(3) + '%';
        // 用 center top 为原点向下缩放：以中心为原点会把 4K 卡片上半截顶出窗口。
        // 横向仍用 translateX(-50%) 锚在 layout 位置（游戏卡中心），语义不变。
        el.style.transformOrigin = 'center top';
        el.style.transform = 'translateX(-50%) scale(var(--card-scale, 1))';
        el.style.animation = 'none';
        el.style.top = '0';
      });
      row.style.position = 'relative';
      row.style.display = 'block';
      // 行高随卡片一起缩，否则 4K 下 #src 会被卡片压住、720p 下留出空档
      row.style.height = 'calc(152px * var(--card-scale, 1))';
    } else {
      // 没有 layout 的兜底：flex 排版。宽度用 min() 限制在「四张 + 三个间隙」的容量内，
      // 避免卡片按 360*scale 撑爆容器后又挤在一起。gap 同比例缩放，缝隙保持等宽。
      applyCardScale(null);
      const gap = 'calc(28px * var(--card-scale, 1))';
      row.style.display = 'flex';
      row.style.height = '';
      row.style.gap = gap;
      row.style.justifyContent = 'center';
      Array.from(row.children).forEach((el) => {
        el.style.position = ''; el.style.left = ''; el.style.transform = '';
        el.style.width = 'min(calc(360px * var(--card-scale, 1)), calc((100% - 84px) / 4))';
        el.style.height = 'calc(152px * var(--card-scale, 1))';
      });
    }
    // 出装条停用：三选一时玩家要决定的是选哪个符文，装备胜率是干扰信息
    renderGear(null);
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


