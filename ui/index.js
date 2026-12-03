(function () {
  const T = window.__TAURI__;
  const $ = (id) => document.getElementById(id);

  let heroes = [];
  let state = null;
  let heroFilter = '';
  let settingsApplied = false;
  const msHistory = [];

  /* ---------- 仪表盘刻度 ---------- */
  (function buildTicks() {
    const g = $('gaugeTicks');
    if (!g) return;
    const cx = 120, cy = 112;
    const NS = 'http://www.w3.org/2000/svg';
    for (let i = 0; i <= 20; i++) {
      const a = (-90 + (180 * i) / 20) * Math.PI / 180;
      const major = i % 5 === 0;
      const r1 = 74, r2 = major ? 65 : 70;
      const ln = document.createElementNS(NS, 'line');
      ln.setAttribute('x1', (cx + r1 * Math.sin(a)).toFixed(2));
      ln.setAttribute('y1', (cy - r1 * Math.cos(a)).toFixed(2));
      ln.setAttribute('x2', (cx + r2 * Math.sin(a)).toFixed(2));
      ln.setAttribute('y2', (cy - r2 * Math.cos(a)).toFixed(2));
      ln.setAttribute('class', 'tick' + (major ? ' major' : ''));
      g.appendChild(ln);
    }
  })();

  /* 半圆仪表：直接用几何算点，避开 transform 与 dasharray 的兼容差异 */
  const GC = { cx: 120, cy: 112, r: 92 };

  function arcPath(ratio) {
    const a = (-90 + 180 * ratio) * Math.PI / 180;
    const x = GC.cx + GC.r * Math.sin(a);
    const y = GC.cy - GC.r * Math.cos(a);
    return `M${GC.cx - GC.r} ${GC.cy} A${GC.r} ${GC.r} 0 0 1 ${x.toFixed(2)} ${y.toFixed(2)}`;
  }

  function setGauge(ms) {
    const val = Math.max(0, Math.min(40, ms || 0));
    const ratio = ms > 0 ? val / 40 : 0;

    const fill = $('gaugeFill');
    if (fill) fill.setAttribute('d', arcPath(ratio));

    const needle = $('gaugeNeedle');
    if (needle) {
      const a = (-90 + 180 * ratio) * Math.PI / 180;
      needle.setAttribute('x2', (GC.cx + 70 * Math.sin(a)).toFixed(2));
      needle.setAttribute('y2', (GC.cy - 70 * Math.cos(a)).toFixed(2));
    }

    const v = $('gaugeVal');
    if (v) v.textContent = ms > 0 ? ms.toFixed(0) : '—';
  }

  function pushSpark(ms) {
    if (!ms || ms <= 0) return;
    if (msHistory.length && msHistory[msHistory.length - 1] === Math.round(ms)) return;
    msHistory.push(ms);
    if (msHistory.length > 20) msHistory.shift();
    const strip = $('sparkStrip');
    if (!strip) return;
    const max = Math.max(40, ...msHistory);
    strip.innerHTML = msHistory
      .map((m) => `<i style="height:${Math.max(8, (m / max) * 100).toFixed(1)}%"></i>`)
      .join('');
    strip.lastElementChild.style.background = 'var(--rust)';
  }

  /* ---------- 工具 ---------- */
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }

  function fmtTime(v) {
    if (!v) return '刚刚';
    const d = new Date(v);
    if (isNaN(d.getTime())) return String(v);
    const p = (n) => String(n).padStart(2, '0');
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  }

  function setDot(el, mode) {    if (!el) return;
    el.classList.remove('warn', 'off');
    if (mode === 'warn') el.classList.add('warn');
    if (mode === 'off') el.classList.add('off');
  }

  function setWord(word, sub, hot) {
    const w = $('engineWord');
    if (!w) return;
    w.textContent = word;
    w.classList.toggle('hot', !!hot);
    $('engineSub').textContent = sub;
  }

  function renderSlots(list) {
    const slots = document.querySelectorAll('.slot');
    for (let i = 0; i < slots.length; i++) {
      const txt = (list || [])[i];
      const el = slots[i];
      const span = el.querySelector('span');
      if (txt && String(txt).trim()) {
        el.classList.remove('empty');
        el.classList.add('hit');
        span.textContent = String(txt).trim();
      } else {
        el.classList.add('empty');
        el.classList.remove('hit');
        span.textContent = '空';
      }
    }
  }

  let heroSig = '';

  function renderHeroes(force) {
    const body = $('heroList');
    if (!body) return;
    const cur = (state && state.engine && state.engine.detected_hero) || '';
    const sig = `${heroFilter}|${heroes.length}|${cur}`;
    if (!force && sig === heroSig) return;
    heroSig = sig;
    const q = normKey(heroFilter);
    const shown = heroes
      .map((h) => ({ h, s: heroScore(h, q) }))
      .filter((x) => !q || x.s > 0)
      .sort((a, b) => (q ? b.s - a.s || (b.h.wr || 0) - (a.h.wr || 0) : 0))
      .slice(0, 60)
      .map((x) => x.h);

    let html = '';

    if (q) {
      html += `<tr data-id="__clear"><td class="idx">✕</td><td class="nm" colspan="2">取消指定，回到自动</td><td class="chev">›</td></tr>`;
    }

    shown.forEach((h, i) => {
      const pick = cur !== '' && String(h.id) === String(cur);
      html +=
        `<tr data-id="${esc(h.id)}" class="${pick ? 'cur' : ''}">` +
        `<td class="idx">${String(i + 1).padStart(2, '0')}</td>` +
        `<td class="nm">${mark(h.name, q)}<em>${esc(h.title || '')}</em></td>` +
        `<td class="al">${mark(h.alias || '', q)}</td>` +
        `<td class="chev">›</td>` +
        `</tr>`;
    });

    if (!shown.length) {
      html += `<tr><td colspan="4"><div class="empty-hint">${
        heroes.length ? `没这号人。「${esc(heroFilter.trim())}」换个叫法试试。` : '还没数据，先拉一次。'
      }</div></td></tr>`;
    }

    body.innerHTML = html;

    body.querySelectorAll('tr[data-id]').forEach((tr) => {
      tr.addEventListener('click', async () => {
        const raw = tr.getAttribute('data-id');
        const id = raw === '__clear' ? null : Number(raw);
        try {
          await T.core.invoke('set_hero', { id });
        } catch (err) {
          console.warn('set_hero 失败', err);
        }
        await loadBook(id);
        refreshState();
        const book = document.getElementById('sec-book');
        if (book && id != null) book.scrollIntoView({ behavior: 'smooth', block: 'start' });
      });
    });
  }

  async function refreshState() {
    try {
      state = await T.core.invoke('get_state');
    } catch (e) {
      $('logs').textContent = '读不到状态：' + e;
      return;
    }
    const e = state.engine;

    /* 大状态字 */
    let word, sub, hot = false;
    if (state.building) {
      word = '拉数据'; sub = '别关窗，在拽 173 个人。'; hot = true;
    } else if (!e.enabled) {
      word = '歇着'; sub = '引擎关了，点了才动。';
    } else if (!e.overlay_visible) {
      word = '闭眼'; sub = '浮窗收着，按 ⇧F7 放出来。';
    } else if ((e.round || 0) > 0) {
      word = '在跑'; sub = '盯着三选一，随时报分。';
    } else if (e.phase && /progress/i.test(e.phase)) {
      word = '对局中';
      sub = (e.detected_hero_name ? e.detected_hero_name + ' · ' : '') + '等符文三选一。';
      hot = true;
    } else if (e.detected_hero_name) {
      word = '认到人'; sub = e.detected_hero_name + '，等进对局。';
    } else {
      word = '待命'; sub = '游戏没开，我等着。';
    }
    setWord(word, sub, hot);

    setGauge(e.last_ocr_ms || 0);
    pushSpark(e.last_ocr_ms || 0);
    renderSlots(e.last_ocr);

    $('kvPhase').textContent = e.phase || '—';
    const heroName = e.detected_hero_name || '未识别';
    $('kvHero').textContent = heroName;
    $('kvRound').textContent = String(e.round || 0);
    if (state.rects && state.rects.length) {
      const r = state.rects[0];
      $('kvRects').textContent = `${r.x},${r.y} · ${r.width}×${r.height}`;
    }
    if (state.settings) $('kvCutoff').textContent = String(state.settings.match_cutoff || '—');

    /* 浮窗图章 */
    const on = !!e.overlay_visible;
    const stamp = $('ovStamp');
    stamp.textContent = on ? '开' : '关';
    stamp.classList.toggle('off', !on);
    $('ovWord').textContent = on ? '浮窗 · 开' : '浮窗 · 收';
    $('sideCard').classList.toggle('off', !on);
    $('toggleLbl').textContent = on ? '收起来' : '开浮窗';

    /* 数据仓 */
    const c = state.catalog;
    const patch = c ? c.patch : '--.--';
    $('patchNum').textContent = patch;
    $('patchNum2').textContent = patch;
    $('headPatch').textContent = patch;
    $('augCount').textContent = c ? c.augments : 0;
    $('champCount').textContent = c ? c.champions : 0;
    $('hexCount').textContent = c ? c.hex_scored : 0;
    const when = c ? fmtTime(c.generated_at) : '还没数据';
    $('catTime').textContent = when;
    $('catTime2').textContent = when;

    const nAug = c ? c.augments : 0;
    const nChamp = c ? c.champions : 0;
    const nHex = c ? c.hex_scored : 0;
    $('covHeroTxt').textContent = `${nChamp}/${nChamp}`;
    $('covHero').style.width = nChamp ? '100%' : '0%';
    $('covHexTxt').textContent = `${nHex}/${nAug}`;
    $('covHex').style.width = nAug ? (100 * nHex / nAug).toFixed(1) + '%' : '0%';

    const btn = $('btnRefresh');
    btn.disabled = !!state.building;
    $('btnRefresh2').disabled = !!state.building;
    $('refreshLbl').textContent = state.building ? '正在拉…' : '拉新数据';

    /* 英雄 */
    $('heroAuto').textContent = heroName;
    $('heroSrc').textContent = (e.hero_source || 'AUTO').toUpperCase();
    heroes = state.heroes || [];
    renderHeroes();

    /* 账本跟着当前的英雄走：手选优先，其次 LCU 认到的 */
    const manualHero = state.settings ? state.settings.manual_hero_id : null;
    const shownHero = manualHero || e.detected_hero;
    if (shownHero && String(shownHero) !== String(bookHeroId)) loadBook(shownHero);

    /* 识别框 */
    if (state.rects) {
      $('rectInfo').textContent = state.rects.map((r) => `${r.x},${r.y} ${r.width}×${r.height}`).join(' / ');
    }

    /* 侧栏版本 / 底条 */
    const ver = state.version || 'v0.1.0';
    $('sideMeta').textContent = `${ver} · PATCH ${patch}`;
    $('sbVer').textContent = ver;

    const lcu = state.settings && state.settings.lcu_enabled;
    const connected = (e.phase || '').toLowerCase().indexOf('lcu') >= 0 || (e.hero_source || '').toLowerCase() === 'lcu';
    $('sbLcu').textContent = connected ? '连着' : (lcu ? '等游戏' : '关着');
    setDot($('sbDot'), connected ? '' : (lcu ? 'warn' : 'off'));
    $('sbEngine').textContent = state.building ? '拉数据' : (e.enabled ? (e.round ? '在跑' : '就绪') : '关着');
    $('sbOv').textContent = on ? '显示' : '收起';

    setDot($('topDot'), state.building || !e.enabled ? 'warn' : '');
    $('topWord').textContent = state.building ? '正在拉数据' : word;

    /* 日志 */
    if (state.logs && state.logs.length) {
      const el = $('logs');
      const stick = el.scrollTop + el.clientHeight >= el.scrollHeight - 6;
      el.textContent = state.logs.join('\n');
      if (stick) el.scrollTop = el.scrollHeight;
    }

    if (!settingsApplied) applySettings(state.settings);
  }

  function applySettings(s) {
    settingsApplied = true;
    const want = `${s.game_width}x${s.game_height}`;
    $('selRes').value = [...$('selRes').options].some((o) => o.value === want) ? want : '2560x1440';
    $('inMonitor').value = s.monitor_index;
    $('inPoll').value = s.poll_interval_ms;
    $('inCutoff').value = s.match_cutoff;
    $('inLcu').checked = !!s.lcu_enabled;
    $('inDetector').checked = s.use_detector !== false;
    $('inOffset').value = s.overlay_offset_y;
    $('inScale').value = s.overlay_scale;
  }

  /* ---------- 英雄账本 ---------- */
  let bookHeroId = null;
  let bookData = null;
  let bookErr = '';
  let bookSrc = 'pick';
  let pickSort = 'score';
  let itemSort = 'pr';
  let pickQual = 'all';
  let pickRecOnly = false;
  let itemMinGames = 0;
  let itemQuery = '';

  function fmtN(n) {
    if (n == null) return '—';
    return Number(n).toLocaleString('en-US');
  }

  function pct(v) {
    if (v == null || isNaN(v)) return '—';
    return (v * 100).toFixed(1) + '%';
  }

  /* ---------- 英雄检索 ----------
     照 resg 的三字段来：name=称号，title=本名，alias=英文。
     再补两条：英文首字母（tf → TwistedFate）、错一个字也能兜住。
  */
  const normKey = (s) => String(s || '').toLowerCase().replace(/[\s'’·.\-_]/g, '');

  function shortAlias(alias) {
    const parts = String(alias || '').match(/[A-Z][a-z0-9]*/g) || [];
    return parts.length > 1 ? parts.map((p) => p[0].toLowerCase()).join('') : '';
  }

  function dist(a, b) {
    if (!a.length || !b.length) return Math.max(a.length, b.length);
    let prev = Array.from({ length: b.length + 1 }, (_, j) => j);
    for (let i = 1; i <= a.length; i++) {
      const cur = [i];
      for (let j = 1; j <= b.length; j++) {
        cur[j] = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
      }
      prev = cur;
    }
    return prev[b.length];
  }

  function heroScore(h, q) {
    if (!q) return 0;
    const keys = [h.name, h.title, h.alias, shortAlias(h.alias)].map(normKey).filter(Boolean);
    let best = 0;
    for (const k of keys) {
      if (k === q) best = Math.max(best, 100);
      else if (k.startsWith(q)) best = Math.max(best, 88);
      else if (k.includes(q)) best = Math.max(best, 74);
      else {
        const tol = q.length <= 2 ? 1 : 2;
        const d = dist(q, k);
        if (d <= tol) best = Math.max(best, 60 - d * 9);
        else if (k.length > q.length && dist(q, k.slice(0, q.length + 1)) <= tol) best = Math.max(best, 46);
      }
    }
    return best;
  }

  function mark(text, q) {
    const raw = String(text || '');
    if (!q) return esc(raw);
    const i = normKey(raw).indexOf(q);
    if (i < 0) return esc(raw);
    /* 只在长度完全对得上时高亮，省得中文被拆错 */
    if (normKey(raw).length !== raw.length) return esc(raw);
    return esc(raw.slice(0, i)) + '<mark>' + esc(raw.slice(i, i + q.length)) + '</mark>' + esc(raw.slice(i + q.length));
  }

  async function loadBook(id) {
    const key = id == null || id === '' ? null : String(id);
    if (key === null) {
      bookHeroId = null;
      bookData = null;
      bookErr = '';
      renderBook();
      return;
    }
    if (key === bookHeroId) return;
    let d = null;
    bookErr = '';
    try {
      d = await T.core.invoke('hero_detail', { heroId: Number(key) });
    } catch (e) {
      bookErr = String((e && e.message) || e);
      console.warn('hero_detail 失败', e);
      d = null;
    }
    bookHeroId = key;
    bookData = d;
    renderBook();
  }

  function renderBook() {
    const tb = $('bookRows');
    if (!tb) return;
    const pick = $('pickView');
    const view = $('bookView');

    if (!bookData) {
      $('bookHero').textContent = bookErr ? '读不到这份账' : '没选人';
      $('bookMeta').textContent = bookErr || '上面名册点一个，或者等它自己认';
      pick.hidden = false;
      view.hidden = true;
      $('pickList').innerHTML = bookErr
        ? `<div class="empty-hint">${esc(bookErr)}</div>`
        : '<div class="empty-hint">还没选英雄。</div>';
      $('itemList').innerHTML = '<div class="empty-hint">选个英雄先。</div>';
      return;
    }

    const h = bookData.hero || {};
    $('bookHero').textContent = h.name || '未知';
    $('bookMeta').textContent =
      `${h.title || ''} · 全局胜率 ${pct(h.wr)} · 覆盖 ${bookData.augment_count || 0} 个符文 · 共 ${fmtN(bookData.total_games)} 场`;

    const isPick = bookSrc === 'pick';
    pick.hidden = !isPick;
    view.hidden = isPick;
    if (isPick) {
      renderPick();
      return;
    }

    const table = tb.closest('table');
    if (table) {
      table.classList.toggle('only-hex', bookSrc === 'hex');
      table.classList.toggle('only-resg', bookSrc === 'resg');
    }

    let rows = bookData.rows || [];
    if (bookSrc === 'hex') rows = rows.filter((r) => r.hex_score != null);
    if (bookSrc === 'resg') rows = rows.filter((r) => r.hero_wr != null);

    if (!rows.length) {
      tb.innerHTML = '<tr><td colspan="7"><div class="empty-hint">这边没账。换个源看看。</div></td></tr>';
      return;
    }

    tb.innerHTML = rows
      .slice(0, 200)
      .map((r, i) => {
        const q = r.quality || '';
        const d = r.delta;
        const arrow = d == null ? '<span class="flat">—</span>'
          : d > 0.005 ? `<span class="up">▲ ${(d * 100).toFixed(1)}</span>`
          : d < -0.005 ? `<span class="down">▼ ${(Math.abs(d) * 100).toFixed(1)}</span>`
          : '<span class="flat">＝</span>';
        return (
          `<tr>` +
          `<td class="c-no idx">${String(i + 1).padStart(2, '0')}</td>` +
          `<td class="c-nm nm">${esc(r.name)}</td>` +
          `<td class="c-q"><span class="q ${esc(q)}">${esc(qName(q))}</span></td>` +
          `<td class="c-hex num">${r.hex_score == null ? '<span class="flat">—</span>' : r.hex_score.toFixed(1)}</td>` +
          `<td class="c-glb num dim">${pct(r.global_wr)}</td>` +
          `<td class="c-hero num">${pct(r.hero_wr)} ${arrow}</td>` +
          `<td class="c-g num dim">${fmtN(r.hero_games)}</td>` +
          `</tr>`
        );
      })
      .join('');
  }

  function renderPick() {
    const all = (bookData && bookData.recs) || [];
    const recs = all
      .filter((r) => (pickQual === 'all' || r.quality === pickQual) && (!pickRecOnly || r.label === '推荐'))
      .sort((a, b) => pickSort === 'wr'
        ? (b.hero_wr != null ? b.hero_wr : b.wr) - (a.hero_wr != null ? a.hero_wr : a.wr)
        : pickSort === 'quality'
          ? (qRank(b.quality) - qRank(a.quality)) || (b.score - a.score)
          : 0);
    $('pickList').innerHTML = recs.length
      ? recs
          .map((r, i) => {
            const cls = i === 0 ? 'r1' : i === 1 ? 'r2' : i === 2 ? 'r3' : '';
            const tg = r.label === '推荐' ? 'rec' : r.label === '可用' ? 'ok' : 'no';
            const evSrc = r.delta_source === 'hexbox-matchup'
              ? ' · 双重差分'
              : r.delta_source === 'resg-shrunk' ? ' · 收缩' : '';
            const evNote = r.delta_note ? ' · ' + r.delta_note : '';
            const why = r.hero_delta == null ? ''
              : r.hero_delta > 0.005 ? `本英雄 +${(r.hero_delta * 100).toFixed(1)}`
              : r.hero_delta < -0.005 ? `本英雄 −${(Math.abs(r.hero_delta) * 100).toFixed(1)}`
              : '和平均持平';
            const whyFull = why + evSrc + evNote;
            return (
              `<div class="pk${i < 3 ? ' top' : ''}">` +
              `<div class="rk ${cls}">${String(i + 1).padStart(2, '0')}</div>` +
              `<div class="nm">${esc(r.name)}<i>${esc(qName(r.quality))} · ${pct(r.hero_wr != null ? r.hero_wr : r.wr)} · ${esc(whyFull)}</i></div>` +
              `<div class="sc">${r.score.toFixed(1)}</div>` +
              `<div class="tg ${tg}">${esc(r.label)}</div>` +
              `</div>`
            );
          })
          .join('')
      : '<div class="empty-hint">这个英雄没账。</div>';
    $('pickCount').textContent = `${recs.length} / ${all.length} 条`;

    const resg = (bookData && bookData.items && bookData.items.resg) || [];
    const hex = (bookData && bookData.items && bookData.items.hex) || [];
    const order = (bookData && bookData.items && bookData.items.order) || null;
    let combos = (bookData && bookData.items && bookData.items.combos) || [];
    // 兼容旧缓存：只有 order 没有 combos 时，拿 best_order 顶上一条
    if (!combos.length && order && order.names) {
      combos = [{ names: order.names, wr: order.wr, games: order.games, pr: order.pr, delta: order.delta }];
    }
    const comboTotal = combos.length;
    combos = combos
      .filter((c) => (!itemMinGames || (c.games || 0) >= itemMinGames)
        && (!itemQuery || (c.names || []).join('').toLowerCase().includes(itemQuery)))
      .sort((a, b) => (itemSort === 'wr'
        ? b.wr - a.wr
        : (b.pr || 0) - (a.pr || 0)));

    const comboRow = (c, i) => {
      const d = c.delta != null ? c.delta : null;
      const dtxt = d == null ? '' : `<span class="${d >= 0 ? 'up' : 'dn'}">${d >= 0 ? '+' : '−'}${Math.abs(d * 100).toFixed(1)}</span>`;
      return (
        `<div class="cmb">` +
        `<div class="no">${String(i + 1).padStart(2, '0')}</div>` +
        `<div>` +
        `<div class="names">${c.names.map((n, k) => (k === 0 ? `<b>${esc(n)}</b>` : esc(n))).join(' · ')}</div>` +
        `<div class="nums">` +
        `<span class="w ${d == null ? '' : d >= 0 ? 'up' : 'dn'}">${pct(c.wr)}</span>` +
        dtxt +
        `<span>选用 ${c.pr != null ? pct(c.pr) : '—'}</span>` +
        `<span>${fmtN(c.games)} 局</span>` +
        `</div></div></div>`
      );
    };

    // 胜负影响：ResG 站上惯例，正增益红、负增益绿
    const dtag = (d) => {
      if (d == null) return '';
      const v = d * 100;
      return `<i class="${v >= 0 ? 'up' : 'dn'}">${v >= 0 ? '+' : '−'}${Math.abs(v).toFixed(1)}</i>`;
    };
    const itemRow = (it, i, withDelta) => {
      const sub = it.score != null ? `评分 ${it.score.toFixed(1)}` : `${fmtN(it.games)} 场`;
      return (
        `<div class="it">` +
        `<div class="no">${String(i + 1).padStart(2, '0')}</div>` +
        `<div class="nm">${esc(it.name)}</div>` +
        `<div class="wr">${pct(it.wr)}${withDelta ? dtag(it.delta) : ''}<small>${sub}</small></div>` +
        `</div>`
      );
    };

    let html = '';
    if (combos.length) {
      html += `<div class="ihead">ResG 第5件 · ${itemSort === 'wr' ? '按胜率' : '按选用率'}<i>整条五件套，不是单件</i></div>`;
      html += combos.map((c, i) => comboRow(c, i)).join('');
    } else if (comboTotal) {
      html += `<div class="empty-hint">筛得太狠了，一条不剩。放宽场次或清掉搜索。</div>`;
    } else if (resg.length) {
      html += `<div class="ihead">ResG · 单件按胜率<i>没有组合数据，退回单件</i></div>`;
      html += resg.map((it, i) => itemRow(it, i, true)).join('');
    }
    $('itemCount').textContent = comboTotal ? `${combos.length} / ${comboTotal} 条` : '';

    $('itemSrc').textContent = combos.length ? 'ResG' : resg.length && hex.length ? 'ResG + Hexdata' : resg.length ? 'ResG' : hex.length ? 'Hexdata' : '两源都没有';
    $('itemList').innerHTML = html || '<div class="empty-hint">这个英雄还没出装数据。重新拉一次数据试试。</div>';
  }

  function qName(q) {
    return q === 'prismatic' ? '棱彩' : q === 'gold' ? '金' : q === 'silver' ? '银' : q || '—';
  }

  function qRank(q) {
    return q === 'prismatic' ? 3 : q === 'gold' ? 2 : q === 'silver' ? 1 : 0;
  }

  document.querySelectorAll('#pickSort button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#pickSort button').forEach((x) => x.classList.toggle('on', x === b));
      pickSort = b.getAttribute('data-sort');
      if (bookData) renderPick();
    });
  });

  document.querySelectorAll('#pickFilter button').forEach((b) => {
    b.addEventListener('click', () => {
      if (b.getAttribute('data-rec')) {
        pickRecOnly = !pickRecOnly;
        b.classList.toggle('on', pickRecOnly);
      } else {
        pickQual = b.getAttribute('data-q');
        document.querySelectorAll('#pickFilter button[data-q]').forEach((x) => x.classList.toggle('on', x === b));
      }
      if (bookData) renderPick();
    });
  });

  document.querySelectorAll('#itemFilter button').forEach((b) => {
    b.addEventListener('click', () => {
      itemMinGames = Number(b.getAttribute('data-g')) || 0;
      document.querySelectorAll('#itemFilter button').forEach((x) => x.classList.toggle('on', x === b));
      if (bookData) renderPick();
    });
  });

  const iq = $('itemQuery');
  if (iq) {
    iq.addEventListener('input', () => {
      itemQuery = iq.value.trim().toLowerCase();
      if (bookData) renderPick();
    });
  }

  document.querySelectorAll('#itemSort button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#itemSort button').forEach((x) => x.classList.toggle('on', x === b));
      itemSort = b.getAttribute('data-sort');
      if (bookData) renderPick();
    });
  });

  document.querySelectorAll('#bookTabs button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#bookTabs button').forEach((x) => x.classList.toggle('on', x === b));
      bookSrc = b.getAttribute('data-src');
      renderBook();
    });
  });

  /* ---------- 侧栏导航 ---------- */
  document.querySelectorAll('#nav a').forEach((a) => {
    a.addEventListener('click', () => {
      const id = a.getAttribute('data-go');
      const target = $(id);
      if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
      setActive(a);
    });
  });

  function setActive(a) {
    document.querySelectorAll('#nav a').forEach((x) => x.classList.toggle('on', x === a));
    $('crumbSec').textContent = a.textContent.replace(/^\d\d/, '').trim();
  }

  const sections = ['sec-machine', 'sec-hands', 'sec-hero', 'sec-data', 'sec-book', 'sec-knobs', 'sec-frame', 'sec-log'];
  let ticking = false;
  $('main').addEventListener('scroll', () => {
    if (ticking) return;
    ticking = true;
    requestAnimationFrame(() => {
      ticking = false;
      const top = 90;
      let cur = sections[0];
      for (const id of sections) {
        const el = $(id);
        if (el && el.getBoundingClientRect().top <= top) cur = id;
      }
      const link = document.querySelector(`#nav a[data-go="${cur}"]`);
      if (link && !link.classList.contains('on')) setActive(link);
    });
  }, { passive: true });

  /* ---------- 交互 ---------- */
  $('heroSearch').addEventListener('input', (ev) => { heroFilter = ev.target.value; renderHeroes(); });

  $('btnToggle').onclick = async () => { await T.core.invoke('toggle_overlay'); refreshState(); };

  $('btnHide10').onclick = () => T.core.invoke('hide_overlay_temporarily').then(refreshState);

  $('btnForce').onclick = async () => {
    try {
      const r = await T.core.invoke('manual_ocr');
      $('debugOut').textContent = JSON.stringify(r, null, 2);
    } catch (err) {
      $('debugOut').textContent = '截不到：' + err;
    }
    refreshState();
  };

  $('btnDebug').onclick = async () => {
    try {
      const r = await T.core.invoke('debug_capture');
      $('debugOut').textContent =
        `存这儿：${r.dir}\n` +
        (r.results || []).map((x) =>
          `[${x.slot}] ${x.origin} → 「${x.text}」 准头 ${x.conf.toFixed(2)} · 反色 ${x.inverted} · 亮度 ${x.mean.toFixed(0)} · 认成 ${x.matched || '无'}`
        ).join('\n');
    } catch (err) {
      $('debugOut').textContent = '截不到：' + err;
    }
  };

  const doRefresh = async () => {
    try {
      const msg = await T.core.invoke('refresh_data');
      $('logs').textContent += '\n' + msg;
    } catch (err) {
      $('logs').textContent += '\n失手了：' + err;
    }
    refreshState();
  };
  $('btnRefresh').onclick = doRefresh;
  $('btnRefresh2').onclick = doRefresh;

  $('btnSave').onclick = async () => {
    const [w, h] = $('selRes').value.split('x').map(Number);
    await T.core.invoke('update_settings', {
      patch: {
        game_width: w,
        game_height: h,
        monitor_index: Number($('inMonitor').value || 0),
        poll_interval_ms: Number($('inPoll').value || 300),
        match_cutoff: Number($('inCutoff').value || 78),
        lcu_enabled: $('inLcu').checked,
        use_detector: $('inDetector').checked,
        overlay_offset_y: Number($('inOffset').value || 24),
        overlay_scale: Number($('inScale').value || 1),
      },
    });
    refreshState();
  };

  $('btnApplyOffset').onclick = async () => {
    const dx = Number($('inDx').value || 0);
    const dy = Number($('inDy').value || 0);
    const r = await T.core.invoke('apply_rect_offset', { dx, dy });
    $('debugOut').textContent = '挪完了：' + r.map((x) => `${x.x},${x.y} ${x.width}×${x.height}`).join(' / ');
    $('inDx').value = 0;
    $('inDy').value = 0;
    refreshState();
  };

  $('btnResetRects').onclick = async () => {
    const r = await T.core.invoke('reset_rects');
    $('debugOut').textContent = '回默认了：' + r.map((x) => `${x.x},${x.y} ${x.width}×${x.height}`).join(' / ');
    refreshState();
  };

  if (T && T.event) T.event.listen('data-progress', refreshState);
  refreshState();
  setInterval(refreshState, 1000);
})();

