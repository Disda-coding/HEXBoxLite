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

  /* ---------- 装备图标（推荐区与查询区共用） ----------
     随包内置 PNG 优先（游戏内 ddragon 常超时），缺图回退 CDN，最后留一个空框。 */
  const ddVer = () => ((state && state.catalog && state.catalog.patch) || '16.23') + '.1';
  function itemIcon(id, name) {
    const tip = esc(name || '');
    if (!id) return `<i class="ic-empty" title="${tip}"></i>`;
    const fb = `https://ddragon.leagueoflegends.com/cdn/${ddVer()}/img/item/${id}.png`;
    return `<img src="icons/items/${id}.png" data-fb="${fb}" alt="" title="${tip}">`;
  }
  function bindIconFallback(root, textFallback) {
    if (!root) return;
    root.querySelectorAll('img[data-fb]').forEach((im) => {
      const fail = () => {
        const fb = im.getAttribute('data-fb');
        if (fb) { im.removeAttribute('data-fb'); im.src = fb; return; }
        if (!textFallback) { im.style.visibility = 'hidden'; return; }
        // 两级都拿不到图（离线 / CDN 被挡）：退回文字，别留个空框让人以为没数据
        const tip = im.getAttribute('title') || '';
        const span = document.createElement('span');
        span.className = 'ic-fb';
        span.textContent = tip.split(' · ')[0] || '—';
        span.title = tip;
        im.replaceWith(span);
      };
      im.addEventListener('error', fail);
      if (im.complete && im.naturalWidth === 0) fail();
    });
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

  function renderSlots(list, confs, minConf) {
    const need = Number(minConf) > 0 ? Number(minConf) : 0.62;
    const slots = document.querySelectorAll('.slot');
    for (let i = 0; i < slots.length; i++) {
      const txt = (list || [])[i];
      const el = slots[i];
      const span = el.querySelector('span');
      const chip = el.querySelector('i');
      if (txt && String(txt).trim()) {
        el.classList.remove('empty');
        el.classList.add('hit');
        span.textContent = String(txt).trim();
      } else {
        el.classList.add('empty');
        el.classList.remove('hit');
        span.textContent = '空';
      }
      // 多帧累计置信度：过确认门槛标绿，只作参考
      const c = confs && confs[i] ? Number(confs[i]) : 0;
      if (chip) {
        const show = c > 0;
        chip.textContent = show ? Math.round(c * 100) + '%' : '';
        chip.title = '多帧累计置信度';
        chip.classList.toggle('on', show);
        chip.classList.toggle('ok', c >= need);
      }
    }
  }

  let heroSig = '';
  let rosterSrc = 'both';   // both | resg | hexbox
  let rosterSort = 'wr';    // wr | hexwr | pick | games

  /** 大数字压成「万」，名册场次列够窄 */
  function fmtWan(n) {
    if (n == null) return '—';
    return n >= 10000 ? (n / 10000).toFixed(n >= 1000000 ? 0 : 1) + '万' : String(n);
  }

  /** 名册单元格：胜率类数值，缺失给 —，非当前信源给 dim */
  function wrCell(cls, v, dim, title) {
    const na = v == null || isNaN(v);
    const k = [ 'wr', cls, na ? 'na' : '', dim ? 'dim' : '' ].filter(Boolean).join(' ');
    return `<td class="${k}"${title ? ` title="${esc(title)}"` : ''}>${na ? '—' : pct(v)}</td>`;
  }

  // 英雄头像：ddragon 方形图，拿不到就露灰底方块（不塌版、不弹破图）
  function avTag(alias) {
    const a = String(alias || '');
    if (!a) return '<span class="av"></span>';
    const ver = ((state && state.catalog && state.catalog.patch) || '16.23') + '.1';
    return `<img class="av" loading="lazy" alt="" src="https://ddragon.leagueoflegends.com/cdn/${ver}/img/champion/${encodeURIComponent(a)}.png" onerror="this.style.opacity=0">`;
  }

  function renderHeroes(force) {
    const body = $('heroList');
    if (!body) return;
    const cur = (state && state.engine && state.engine.detected_hero) || '';
    const sig = `${heroFilter}|${heroes.length}|${cur}|${rosterSrc}|${rosterSort}`;
    if (!force && sig === heroSig) return;
    heroSig = sig;
    const q = normKey(heroFilter);

    const sortVal = (h) => {
      if (rosterSort === 'hexwr') return h.hex_wr == null ? -1 : h.hex_wr;
      if (rosterSort === 'pick') return h.hex_pr == null ? -1 : h.hex_pr;
      if (rosterSort === 'games') return h.hex_games == null ? -1 : h.hex_games;
      return h.wr == null ? -1 : h.wr;
    };

    let shown = heroes
      .map((h) => ({ h, s: heroScore(h, q) }))
      .filter((x) => !q || x.s > 0)
      .sort((a, b) => (q ? b.s - a.s || sortVal(b.h) - sortVal(a.h) : sortVal(b.h) - sortVal(a.h)))
      .slice(0, 60)
      .map((x) => x.h);

    // 搜索时按匹配度排；无搜索时允许表格排序影响顺序
    const dimResg = rosterSrc === 'hexbox';
    const dimHex = rosterSrc === 'resg';

    let html = '';

    if (q) {
      html += `<tr data-id="__clear"><td class="idx">✕</td><td class="nm" colspan="5">取消指定，回到自动</td><td class="chev">›</td></tr>`;
    }

    shown.forEach((h, i) => {
      const pick = cur !== '' && String(h.id) === String(cur);
      const gamesTip = h.hex_games != null ? `HexBox ${fmtN2(h.hex_games)} 场` : 'HexBox 无此英雄数据';
      html +=
        `<tr data-id="${esc(h.id)}" class="${pick ? 'cur' : ''}">` +
        `<td class="idx">${String(i + 1).padStart(2, '0')}</td>` +
        `<td class="nm" title="${esc(h.alias || '')}">${avTag(h.alias)}<span class="nm-tx">${mark(h.name, q)}<em>${esc(h.title || '')}</em></span></td>` +
        wrCell('resg', h.wr, dimResg, 'ResG 全局胜率') +
        wrCell('hex', h.hex_wr, dimHex, gamesTip) +
        `<td class="pr${dimHex ? ' dim' : ''}${h.hex_pr == null ? ' na' : ''}" title="HexBox 出场率">${h.hex_pr == null ? '—' : pct(h.hex_pr)}</td>` +
        `<td class="pr${dimHex ? ' dim' : ''}${h.hex_games == null ? ' na' : ''}" title="${esc(gamesTip)}">${fmtWan(h.hex_games)}</td>` +
        `<td class="chev">›</td>` +
        `</tr>`;
    });

    if (!shown.length) {
      html += `<tr><td colspan="7"><div class="empty-hint">${
        heroes.length ? `没这号人。「${esc(heroFilter.trim())}」换个叫法试试。` : '还没数据，先拉一次。'
      }</div></td></tr>`;
    }

    body.innerHTML = html;

    const lg = $('rosterLegend');
    if (lg) {
      const n = heroes.filter((h) => h.hex_wr != null).length;
      lg.textContent = rosterSrc === 'resg'
        ? 'ResG 全局胜率 · 点表头排序'
        : rosterSrc === 'hexbox'
          ? 'HexBox 胜率 / 出场率 / 场次 · 点表头排序'
          : `两源对照 · HexBox 覆盖 ${n}/${heroes.length} 人 · 点表头排序`;
    }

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
    renderSlots(e.last_ocr, e.last_conf, state.settings && state.settings.confirm_min_confidence);

    $('kvPhase').textContent = e.phase || '—';
    const heroName = e.detected_hero_name || '未识别';
    $('kvHero').textContent = heroName;
    $('kvRound').textContent = String(e.round || 0);
    if (state.rects && state.rects.length) {
      const r = state.rects[0];
      $('kvRects').textContent = `${r.x},${r.y} · ${r.width}×${r.height}`;
    }
    if (state.settings) $('kvCutoff').textContent = String(state.settings.match_cutoff || '—');
    $('kvConfirm').textContent = `${e.confirmed_slots || 0}/3 · ${Math.round((e.payload_conf || 0) * 100)}%`;
    {
      const c = state.capture || {};
      let txt;
      if (c.mode === 'gdi') txt = 'GDI';
      else if (c.mode === 'wgc') {
        // WGC 为主：健康时直接用；连续失败会自动退回 GDI，这里如实显示，
        // 免得用户以为「选了 WGC 就一定在用 WGC」
        if (!c.wgc_available) txt = 'WGC 不可用 · 已用 GDI';
        else if (c.wgc_healthy === false) txt = `WGC 连续失败 ${c.wgc_streak || 0} 次 · 已退回 GDI`;
        else txt = c.last === 'WGC' ? 'WGC' : 'WGC（本帧走 GDI）';
      } else txt = `自动 · ${c.last || 'GDI'}`;
      if (c.wgc_ok) txt += ` · ${c.wgc_ok} 帧`;
      else if (c.gdi_blank && !c.wgc_available) txt += ` · 黑屏 ${c.gdi_blank}`;
      $('kvCapture').textContent = txt;
      $('kvCapture').title = c.wgc_error || (c.wgc_available ? 'WGC 抓屏中；出错会自动用 GDI 顶上这一帧' : '本机不支持 Windows Graphics Capture');
    }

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
    const catTime = $('catTime');
    if (catTime) catTime.textContent = when; // 顶栏改成按源显示的徽章后，这个节点可能不存在
    $('catTime2').textContent = when;

    /* 两个统计源各自的更新状态：catalog 里带 sources[]，老数据回退到单源字段 */
    const chk = state.data_check || {};
    const updating = chk.phase === 'updating' || chk.phase === 'checking' || !!state.building;
    const srcs = (c && c.sources) ? c.sources : [
      { key: 'resg', name: 'ResG', version: c ? c.resg_version : '', updated_at: c ? c.generated_at : '', ok: !!(c && c.resg_version) },
      { key: 'hexdata', name: 'Hexdata', version: c ? c.hexdata_build : '', updated_at: c ? c.generated_at : '', ok: !!(c && c.hexdata_build) },
    ];
    for (const s of srcs) {
      const row = $('src' + (s.key === 'resg' ? 'Resg' : 'Hexdata'));
      if (!row) continue;
      const em = row.querySelector('em');
      const span = row.querySelector('span');
      const remote = s.key === 'resg' ? chk.remote_resg : chk.remote_hexdata;
      const behind = !!(remote && s.version && remote !== s.version);
      em.textContent = s.version || '—';
      span.textContent = updating
        ? (behind ? '发现新版…' : '检查中…')
        : (behind ? '有新版' : (s.ok ? '更新于 ' + fmtTime(s.updated_at) : '未更新'));
      row.classList.toggle('stale', !updating && (!s.ok || behind));
      row.classList.toggle('busy', !!updating);
      row.title = [
        `${s.name} 本地 · ${s.version || '—'}`,
        `远端 · ${remote || '未知'}`,
        `上次更新 ${s.updated_at || '—'}`,
      ].join('\n');
      // 顶栏徽章：两个源的版本号常驻首屏，有新版时变红，检查中变淡
      const badge = $(s.key === 'resg' ? 'headResg' : 'headHexdata');
      if (badge) {
        const ver = badge.querySelector('.ver');
        if (ver) ver.textContent = s.version || '—';
        const time = badge.querySelector('.time');
        if (time) time.textContent = '更新 ' + (s.updated_at ? fmtTime(s.updated_at) : '—');
        badge.classList.toggle('stale', !updating && (!s.ok || behind));
        badge.classList.toggle('busy', !!updating);
        badge.title = `${s.name} 本地 ${s.version || '—'}\n远端 ${remote || '未知'}\n数据更新 ${s.updated_at || '—'}`;
      }
    }

    /* 启动时联网检查的摘要 */
    const sc = $('srcCheck');
    if (sc) {
      const label = {
        idle: '启动时自动查新 · 还没检查',
        checking: '正在联网检查两个源…',
        'up-to-date': '已是最新 · 两源都对齐',
        updating: '发现新版 · 正在重建目录…',
        updated: '已更新到最新',
        failed: '检查失败 · 继续用本地数据',
      }[chk.phase] || (chk.message || '启动时自动查新');
      const parts = [];
      if (chk.remote_resg) parts.push('ResG ' + chk.remote_resg);
      if (chk.remote_hexdata) parts.push('Hexdata ' + chk.remote_hexdata.slice(0, 24));
      const remoteLine = parts.length ? ` · 远端 ${parts.join(' / ')}` : '';
      const at = chk.checked_at ? ` · ${chk.checked_at}` : '';
      sc.innerHTML = '';
      const b = document.createElement('b');
      b.textContent = label;
      sc.appendChild(b);
      const small = document.createElement('span');
      small.className = 'remote';
      small.textContent = remoteLine + at;
      sc.appendChild(small);
      sc.classList.toggle('ok', chk.phase === 'up-to-date' || chk.phase === 'updated');
      sc.classList.toggle('warn', chk.phase === 'failed' || chk.phase === 'updating');
      sc.title = chk.message || '';
    }

    /* 启动时的两源自动查新：ResG 版本 / Hexdata build id 与本地目录比对 */
    {
      const dc = state.data_check || {};
      const el = $('srcCheck');
      if (el) {
        const phase = dc.phase || 'idle';
        let cls = '';
        if (phase === 'checking' || phase === 'updating') cls = 'busy';
        else if (phase === 'failed') cls = 'bad';
        else if (phase === 'up-to-date' || phase === 'updated') cls = 'ok';
        el.className = 'src-check' + (cls ? ' ' + cls : '');
        const out = el.querySelector('span') || el;
        out.textContent = (dc.message || '启动时自动查新 · 还没检查') + (dc.checked_at ? ' · ' + dc.checked_at : '');
        el.title = (dc.remote_resg || dc.remote_hexdata)
          ? `远端 ResG ${dc.remote_resg || '—'} / Hexdata ${dc.remote_hexdata || '—'}\n本地目录 ${(c && c.generated_at) || '—'}`
          : '启动时自动比对两个统计源的版本，不一致就重建目录并立即生效';
      }
    }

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
    renderUpdate(state.update);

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

  /* ---------- 自动更新 ---------- */
  let updBusy = false;
  let updArmTimer = null;

  function fmtBytes(n) {
    n = Number(n || 0);
    if (!n) return '—';
    if (n >= 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB';
    if (n >= 1024) return (n / 1024).toFixed(0) + ' KB';
    return n + ' B';
  }

  function shortName(u) {
    if (!u) return '—';
    const s = String(u).split('?')[0];
    return s.split('/').filter(Boolean).pop() || s;
  }

  function renderUpdate(u) {
    if (!u) return;
    $('updCur').textContent = 'v' + (u.current || '0.0.0');
    $('updKey').textContent = u.pubkey_id || '—';
    $('updChecked').textContent = u.checked_at || '—';
    $('updDir').textContent = u.install_dir || '—';
    $('updDir').title = u.install_dir || '';
    $('updPkg').textContent = u.package ? shortName(u.package) : shortName(u.url);
    $('updPkg').title = u.package || u.url || '';

    const word = $('updWord');
    const sub = $('updSub');
    const fill = $('updFill');
    const bar = $('updBarWrap');
    const btn = $('btnUpdInstall');
    if (!word) return;

    let w = '还没查过';
    let s = '点「查一下」看有没有新版本；包会先验 minisign 签名再装。';
    let hot = false;
    let fine = false;
    let pct = 0;
    let canInstall = false;
    let busy = false;

    switch (u.phase) {
      case 'checking':
        w = '正在问…';
        s = shortName(u.url);
        busy = true;
        break;
      case 'latest':
        w = '已是最新';
        s = `远端 v${u.version}，跟本机一样。`;
        fine = true;
        pct = 100;
        break;
      case 'available':
        w = `有新版本 v${u.version}`;
        s = `${fmtBytes(u.size)} · 下载后先验签名，验不过不装`;
        hot = true;
        canInstall = true;
        break;
      case 'downloading':
        w = `正在下载 ${Math.round(u.pct || 0)}%`;
        s = `${fmtBytes(u.got)} / ${fmtBytes(u.size)}`;
        pct = u.pct || 0;
        busy = true;
        break;
      case 'ready':
        w = '包已下载并验签';
        s = '点「重启并安装」，程序会自己换文件再起来。';
        fine = true;
        canInstall = true;
        pct = 100;
        break;
      case 'failed':
        w = '没查成';
        s = u.error || '看看网络，或者更新源地址填对没。';
        hot = true;
        break;
      default:
        if (u.version) s = `远端 v${u.version}`;
    }

    word.textContent = w;
    word.classList.toggle('hot', hot);
    word.classList.toggle('ok', fine && !hot);
    sub.textContent = s;
    if (fill) fill.style.width = Math.max(0, Math.min(100, pct)) + '%';
    if (bar) bar.classList.toggle('doing', busy);
    btn.disabled = !canInstall || busy;
    if (!canInstall) {
      btn.classList.remove('armed');
      $('updInstallLbl').textContent = '下载并安装';
    }
    $('updNotes').textContent = (u.notes || '').trim();
    $('btnUpdCheck').disabled = busy || updBusy;
  }

  $('btnUpdCheck').onclick = async () => {
    if (updBusy) return;
    updBusy = true;
    $('btnUpdCheck').disabled = true;
    $('updWord').textContent = '正在问…';
    $('updSub').textContent = '读清单 ' + shortName(($('inUpdUrl') && $('inUpdUrl').value) || '');
    try {
      await T.core.invoke('update_check');
    } catch (e) {
      /* 具体原因由 get_state 的 update.error 呈现，这里不重复弹 */
    } finally {
      updBusy = false;
      await refreshState();
    }
  };

  /* 换文件会重启程序，所以要点两下：第一下上膛，第二下才动手 */
  $('btnUpdInstall').onclick = async () => {
    const btn = $('btnUpdInstall');
    if (!btn.classList.contains('armed')) {
      btn.classList.add('armed');
      $('updInstallLbl').textContent = '再点一次：现在装并重启';
      clearTimeout(updArmTimer);
      updArmTimer = setTimeout(() => {
        btn.classList.remove('armed');
        $('updInstallLbl').textContent = '下载并安装';
      }, 5000);
      return;
    }
    clearTimeout(updArmTimer);
    btn.disabled = true;
    $('updInstallLbl').textContent = '正在装…';
    try {
      await T.core.invoke('update_install');
    } catch (e) {
      $('updWord').textContent = '装不上';
      $('updSub').textContent = String(e);
      btn.disabled = false;
      btn.classList.remove('armed');
      $('updInstallLbl').textContent = '重试安装';
    }
  };

  function applySettings(s) {
    settingsApplied = true;
    const want = `${s.game_width}x${s.game_height}`;
    $('selRes').value = [...$('selRes').options].some((o) => o.value === want) ? want : '2560x1440';
    $('inMonitor').value = s.monitor_index;
    $('inPoll').value = s.poll_interval_ms;
    $('inCutoff').value = s.match_cutoff;
    $('inConfirm').value = Math.round((s.confirm_min_confidence == null ? 0.62 : s.confirm_min_confidence) * 100);
    $('inFrames').value = s.confirm_min_frames == null ? 2 : s.confirm_min_frames;
    if ($('selCapture')) $('selCapture').value = s.capture_backend || 'wgc';
    if ($('inUpdUrl')) $('inUpdUrl').value = s.update_url || '';
    if ($('inUpdAuto')) $('inUpdAuto').checked = s.update_auto_check !== false;
    $('inLcu').checked = !!s.lcu_enabled;
    $('inDetector').checked = s.use_detector !== false;
    if ($('inDumpOffer')) $('inDumpOffer').checked = s.dump_offer_crops !== false;
    $('inOffset').value = s.overlay_offset_y;
    $('inScale').value = s.overlay_scale;
  }

  /* ---------- HexBox 双信源英雄查询 ---------- */
  let hbHeroId = null;
  let hbData = null;
  let hbBook = null;
  let hbSrc = 'both';
  let hbSort = 'games';
  let hbMinGames = 0;
  let hbQuery = '';

  async function loadHexbox(id, book) {
    hbHeroId = id;
    hbBook = book;
    try {
      hbData = await T.core.invoke('hexbox_hero', { heroId: id });
    } catch (e) {
      hbData = null;
      $('hbDestiny').innerHTML = `<div class="empty-hint">HexBox 数据未就绪：${esc(String((e && e.message) || e))}</div>`;
    }
    renderHexbox();
  }

  function pct2(v) { return (Number(v || 0) * 100).toFixed(1) + '%'; }
  function fmtN2(n) { return Number(n || 0).toLocaleString('zh-CN'); }

  function renderHexbox() {
    const hero = hbBook && hbBook.hero;
    $('hbHero').textContent = hero ? hero.name : (hbHeroId || '选个英雄');
    const stamp = hbData && hbData.destiny
      ? `HexBox patch ${hbData.destiny.patch || '—'} · 生成 ${String(hbData.destiny.generated_at || '').slice(0, 10)}`
      : 'ResG · HexBox 双信源对照';
    $('hbMeta').textContent = hero
      ? `${hero.title || ''} · ${stamp}`
      : stamp;

    const resg = (hbBook && hbBook.items && hbBook.items.resg) || [];
    const combos = (hbBook && hbBook.items && hbBook.items.combos) || [];
    const formula = hbData && hbData.formula;
    const destiny = hbData && hbData.destiny;

    // 按装备名合并成「同一条装备 × 两个信源」的对照行，而不是两源混排
    const byName = new Map();
    const put = (name, side, wr, games, label, id) => {
      if (!name) return;
      const key = String(name).trim();
      if (!key) return;
      let r = byName.get(key);
      if (!r) { r = { name: key, id: null, resg: null, hex: null }; byName.set(key, r); }
      // 图标要 id：两个源都带（ResG 的 it.id、HexBox 的 it.id），先到先得
      if (id != null && r.id == null) r.id = id;
      const prev = r[side];
      // 同一件装备可能出现多次（出门 + 核心），保留有数值的那条
      if (!prev || (prev.wr == null && wr != null)) r[side] = { wr, games, label };
    };
    if (hbSrc !== 'hexbox') {
      resg.forEach((it) => put(it.name, 'resg', it.wr, it.games, 'ResG', it.id));
    }
    if (hbSrc !== 'resg') {
      if (formula) {
        (formula.starter || []).forEach((it) => put(it.name, 'hex', null, null, 'HexBox·出门', it.id));
        (formula.core || []).forEach((it) => put(it.name, 'hex', null, null, 'HexBox·核心', it.id));
      }
      if (destiny && destiny.items) {
        destiny.items.forEach((it) => put(it.name, 'hex', it.wr, it.games, 'HexBox·天命', it.id));
      }
    }

    const gamesOf = (side) => (side && side.games) || 0;
    const wrOf = (side) => (side && side.wr != null ? side.wr : -1);
    const q = hbQuery.trim().toLowerCase();
    let rows = [...byName.values()]
      .filter((r) => !q || r.name.toLowerCase().includes(q))
      .filter((r) => Math.max(gamesOf(r.resg), gamesOf(r.hex)) >= hbMinGames);
    if (hbSort === 'wr') {
      rows.sort((a, b) => Math.max(wrOf(b.resg), wrOf(b.hex)) - Math.max(wrOf(a.resg), wrOf(a.hex)));
    } else {
      rows.sort((a, b) => Math.max(gamesOf(b.resg), gamesOf(b.hex)) - Math.max(gamesOf(a.resg), gamesOf(a.hex)));
    }

    const dimResg = hbSrc === 'hexbox';
    const dimHex = hbSrc === 'resg';
    const cell = (side, dim, tip) => {
      const na = !side || side.wr == null;
      const cls = [ 'num', na ? 'na' : '', dim ? 'dim' : '' ].filter(Boolean).join(' ');
      const txt = na ? '—' : pct2(side.wr);
      const sub = side && side.games != null ? `<small>${fmtN2(side.games)}</small>` : '';
      return `<span class="${cls}" title="${esc(tip)}">${txt}${sub}</span>`;
    };

    let html = '<div class="hb-list"><div class="hb-row hd"><span class="no">#</span><span>装备</span>' +
      '<span class="num">ResG</span><span class="num">HexBox</span></div>';
    if (!rows.length) html += '<div class="empty-hint">这个筛选下没有数据。</div>';
    rows.slice(0, 40).forEach((r, i) => {
      const tag = (r.hex && r.hex.label) || (r.resg && r.resg.label) || '';
      // 装备一律用图标：名字挂 title（悬停可见），来源标签也并进 title
      const tip = r.name + (tag ? ' · ' + tag : '');
      html += `<div class="hb-row"><span class="no">${String(i + 1).padStart(2, '0')}</span>` +
        `<span class="nm" title="${esc(tip)}">${itemIcon(r.id, tip)}</span>` +
        cell(r.resg, dimResg, 'ResG 出装胜率') +
        cell(r.hex, dimHex, tag || 'HexBox 数据') +
        `</div>`;
    });
    html += '</div>';
    $('hbBuilds').innerHTML = html;
    bindIconFallback($('hbBuilds'), true);

    // 右栏：天命局元数据 + 阶段 + 公式出装 chips
    let dhtml = '';
    if (destiny) {
      dhtml += `<div class="hb-note">拿到 <b>${esc(destiny.augment_id || '天命符文')}</b> 后，本英雄 ${fmtN2(destiny.games)} 局 / 胜率 ${pct2(destiny.wr)}；` +
        `未拿到 ${fmtN2(destiny.without_games)} 局。</div>`;
      dhtml += `<div class="hb-sec">分阶段</div>`;
      (destiny.stages || []).forEach((s) => {
        dhtml += `<div class="hb-row"><span class="no">${s.stage}</span><span class="nm">第 ${s.stage} 轮</span>` +
          `<span class="src"></span><span class="num">${pct2(s.wr)}<small>${fmtN2(s.games)}</small></span></div>`;
      });
      if (destiny.recommended_item) {
        const ri = destiny.recommended_item;
        dhtml += `<div class="hb-sec">天命武器推荐</div><span class="hb-chip core">${itemIcon(ri.id, ri.name)}</span>`;
      }
    }
    if (formula) {
      dhtml += `<div class="hb-sec">HexBox 公式出装 · ${esc(formula.hero_name || '')}</div>`;
      dhtml += `<div class="hb-note">出门：${(formula.starter || []).map((i) => `<span class="hb-chip">${itemIcon(i.id, i.name)}</span>`).join('')}</div>`;
      dhtml += `<div class="hb-note">核心：${(formula.core || []).map((i) => `<span class="hb-chip core">${itemIcon(i.id, i.name)}</span>`).join('')}</div>`;
    }
    if (combos.length) {
      dhtml += `<div class="hb-sec">ResG 五件套 · 按胜率</div>`;
      combos.slice(0, 3).forEach((c) => {
        // 五件套也走图标：一行图标 + 胜率，名字挂 title
        const names = c.names || [];
        const ids = c.ids || [];
        const strip = (ids.length ? ids : names.map(() => null))
          .map((id, k) => itemIcon(id, names[k]))
          .join('<i class="arw">›</i>');
        dhtml += `<div class="hb-note hb-combo" title="${esc(names.join(' → '))}">` +
          `<span class="strip">${strip}</span><b>${pct2(c.wr)}</b><small>${fmtN2(c.games)} 场</small></div>`;
      });
    }
    $('hbDestiny').innerHTML = dhtml || '<div class="empty-hint">暂无 HexBox 数据。</div>';
    bindIconFallback($('hbDestiny'), true);
  }

  async function initHexbox() {
    try {
      const st = await T.core.invoke('hexbox_status');
      const c = st.cache;
      if (!c) {
        $('hbStatus').textContent = 'HexBox 未缓存 · 点刷新拉取公开数据';
      } else if (st.snapshot) {
        $('hbStatus').textContent = `HexBox 内置快照 · patch ${c.patch || '—'} · ${c.heroes || 0} 英雄 · 点刷新更新`;
      } else {
        $('hbStatus').textContent = `HexBox 缓存 · patch ${c.patch || '—'} · ${c.heroes || 0} 英雄`;
      }
    } catch (e) {
      $('hbStatus').textContent = 'HexBox 状态读取失败';
    }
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
    loadHexbox(Number(key), d);
  }

  // 报头：挂当前英雄的头像与启动图（拿不到图就整块收起，不占位）
  function setHeadHero(h) {
    const wrap = $('headHero'), art = $('headArt'), av = $('headHeroAv');
    if (!wrap || !art) return;
    if (!h || !h.alias) {
      wrap.hidden = true;
      art.hidden = true;
      art.innerHTML = '';
      art.removeAttribute('data-alias');
      return;
    }
    const ver = ((state && state.catalog && state.catalog.patch) || '16.23') + '.1';
    wrap.hidden = false;
    if (av) {
      av.style.visibility = 'visible';
      av.src = `https://ddragon.leagueoflegends.com/cdn/${ver}/img/champion/${encodeURIComponent(h.alias)}.png`;
      av.onerror = () => { av.style.visibility = 'hidden'; };
    }
    $('headHeroName').textContent = h.name || '';
    $('headHeroMeta').textContent = [h.tier, h.wr != null ? `基线 ${pct(h.wr)}` : '']
      .filter(Boolean).join(' · ');
    if (art.getAttribute('data-alias') !== h.alias) {
      art.setAttribute('data-alias', h.alias);
      art.hidden = false;
      art.innerHTML = `<img alt="" src="https://ddragon.leagueoflegends.com/cdn/img/champion/splash/${encodeURIComponent(h.alias)}_0.jpg" onerror="this.parentNode.hidden=true">`;
    }
  }

  function renderBook() {
    const tb = $('bookRows');
    if (!tb) return;
    const pick = $('pickView');
    const view = $('bookView');

    if (!bookData) {
      setHeadHero(null);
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
    setHeadHero(h);
    $('bookHero').textContent = h.name || '未知';
    // 「本英雄」列的 ▲/▼ 比的是**这个英雄自己的基线**（hero.wr），不是 50%。
    // 基线不显示出来的话，51% 配绿色 ▼ 看起来就像 bug（德莱文基线 51.7%，
    // 小蜜蜂 50.5% → 确实 −1.1%）。所以表头和报头都把基线写出来。
    const baseTxt = h.wr != null ? pct(h.wr) : '—';
    $('bookMeta').textContent =
      `${h.title || ''} · 基线胜率 ${baseTxt} · 覆盖 ${bookData.augment_count || 0} 个符文 · 共 ${fmtN(bookData.total_games)} 场`;
    const thHero = $('thHero');
    if (thHero) thHero.innerHTML = `本英雄 <small>基线 ${esc(baseTxt)}</small>`;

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
            // 和浮窗同口径：用「屏幕上显示的那两个数之差」。先各自按显示精度取整再相减，
            // 保证心算能对上（基线 51.7 → 本英雄 52.1 永远是 +0.4）。不用 hero_delta：
            // 它按样本量收缩，只该用于打分排序。
            const shown = (v) => Math.round(v * 1000) / 10;
            const dd = (r.hero_wr != null && r.hero_base != null)
              ? shown(r.hero_wr) - shown(r.hero_base)
              : (r.hero_delta_raw == null ? null : r.hero_delta_raw * 100);
            // |z| < 2：差值和「没有差别」统计上区分不开，不给方向
            const flat = r.hero_delta_z != null && Math.abs(r.hero_delta_z) < 2;
            const why = dd == null ? ''
              : flat ? `本英雄 ≈${dd >= 0 ? '+' : '−'}${Math.abs(dd).toFixed(1)}（不显著）`
              : dd > 0.05 ? `本英雄 +${dd.toFixed(1)}`
              : dd < -0.05 ? `本英雄 −${Math.abs(dd).toFixed(1)}`
              : '和平均持平';
            const whyFull = why + evSrc + evNote;
            // 浮窗是鼠标穿透的（收不到 hover），所有详细口径只能在这里给 —— 控制台
            // 能碰鼠标。本英雄 / 全网分开标，别再让人把全网当成"我带它的胜率"。
            const wrFull = r.hero_wr != null
              ? `本英雄 ${pct(r.hero_wr)} · 全网 ${pct(r.wr)}`
              : `全网 ${pct(r.wr)}`;
            return (
              `<div class="pk${i < 3 ? ' top' : ''}">` +
              `<div class="rk ${cls}">${String(i + 1).padStart(2, '0')}</div>` +
              `<div class="nm">${esc(r.name)}<i>${esc(qName(r.quality))} · ${wrFull} · ${esc(whyFull)}</i></div>` +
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
      combos = [{ ids: order.ids, names: order.names, wr: order.wr, games: order.games, pr: order.pr, delta: order.delta }];
    }
    const comboTotal = combos.length;
    combos = combos
      .filter((c) => (!itemMinGames || (c.games || 0) >= itemMinGames)
        && (!itemQuery || (c.names || []).join('').toLowerCase().includes(itemQuery)))
      .sort((a, b) => (itemSort === 'wr'
        ? b.wr - a.wr
        : (b.pr || 0) - (a.pr || 0)));

    // 装备图标：随包内置 PNG 优先（游戏内 ddragon 常超时），缺图回退 CDN，最后留一个空框
    // （itemIcon / bindIconFallback 已提到模块级，查询区也用同一套）

    // 第5件：五件套按购买顺序排一行图标，名字退成小字（一眼看差异，不用逐字读）
    const comboRow = (c, i) => {
      const d = c.delta != null ? c.delta : null;
      const names = c.names || [];
      const ids = c.ids || [];
      const strip = (ids.length ? ids : names.map(() => null))
        .map((id, k) => itemIcon(id, names[k]))
        .join('');
      const cls = i === 0 ? 'r1' : i === 1 ? 'r2' : i === 2 ? 'r3' : '';
      const dtxt = d == null ? '' : `<i class="${d >= 0 ? 'up' : 'dn'}">${d >= 0 ? '+' : '−'}${Math.abs(d * 100).toFixed(1)}</i>`;
      return (
        `<div class="cmb" title="${esc(names.join(' · '))}">` +
        `<div class="rk ${cls}">${String(i + 1).padStart(2, '0')}</div>` +
        `<div class="strip">${strip}</div>` +
        `<div class="stat"><span class="wr"><b>${pct(c.wr)}</b>${dtxt}</span>` +
        `<small>选用 ${c.pr != null ? pct(c.pr) : '—'} · ${fmtN(c.games)} 局</small></div>` +
        `<div class="names">${names.map((n, k) => (k === 0 ? `<b>${esc(n)}</b>` : esc(n))).join('·')}</div>` +
        `</div>`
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
        `${itemIcon(it.id, it.name)}` +
        `<div class="nm">${esc(it.name)}</div>` +
        `<div class="wr">${pct(it.wr)}${withDelta ? dtag(it.delta) : ''}<small>${sub}</small></div>` +
        `</div>`
      );
    };

    let html = '';
    if (combos.length) {
      html += '<div class="ihead"><span>ResG 第5件 · 五件套</span><i>红=高于英雄胜率 · 绿=低于</i></div>';
      html += combos.map((c, i) => comboRow(c, i)).join('');
    } else if (comboTotal) {
      html += `<div class="empty-hint">筛得太狠了，一条不剩。放宽场次或清掉搜索。</div>`;
    } else if (resg.length) {
      html += '<div class="ihead"><span>ResG · 单件按胜率</span><i>没有组合数据，退回单件</i></div>';
      html += resg.map((it, i) => itemRow(it, i, true)).join('');
    }
    $('itemCount').textContent = comboTotal ? `${combos.length} / ${comboTotal} 条` : '';

    $('itemSrc').textContent = combos.length ? 'ResG' : resg.length && hex.length ? 'ResG + Hexdata' : resg.length ? 'ResG' : hex.length ? 'Hexdata' : '两源都没有';
    const list = $('itemList');
    list.innerHTML = html || '<div class="empty-hint">这个英雄还没出装数据。重新拉一次数据试试。</div>';
    // 图标兜底：内置 PNG 缺图 → CDN，再失败就留空框（不塌版）
    bindIconFallback(list);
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

  /* ---------- HexBox 查询控件 ---------- */
  document.querySelectorAll('#hbSource button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#hbSource button').forEach((x) => x.classList.toggle('on', x === b));
      hbSrc = b.getAttribute('data-src');
      renderHexbox();
    });
  });
  document.querySelectorAll('#hbSort button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#hbSort button').forEach((x) => x.classList.toggle('on', x === b));
      hbSort = b.getAttribute('data-sort');
      renderHexbox();
    });
  });
  document.querySelectorAll('#hbFilter button[data-g]').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#hbFilter button[data-g]').forEach((x) => x.classList.toggle('on', x === b));
      hbMinGames = Number(b.getAttribute('data-g')) || 0;
      renderHexbox();
    });
  });
  $('hbQuery').addEventListener('input', (ev) => { hbQuery = ev.target.value; renderHexbox(); });
  $('hbRefresh').onclick = async () => {
    $('hbStatus').textContent = '拉取中…';
    try {
      const r = await T.core.invoke('hexbox_refresh');
      $('hbStatus').textContent = `已更新：patch ${r.patch} · ${r.heroes} 英雄`;
      if (hbHeroId) await loadHexbox(hbHeroId, hbBook);
      await initHexbox();
    } catch (e) {
      $('hbStatus').textContent = '刷新失败：' + String((e && e.message) || e);
    }
  };
  initHexbox();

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

  const sections = ['sec-machine', 'sec-hands', 'sec-hero', 'sec-data', 'sec-book', 'sec-hexbox', 'sec-knobs', 'sec-frame', 'sec-log'];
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

  /* 名册：信源切换 + 表头排序（对齐竞品名册页口径：胜率 / 出场率 / 场次） */
  const setRosterSort = (key) => {
    rosterSort = key;
    document.querySelectorAll('table.roster thead th.sortable')
      .forEach((x) => x.classList.toggle('on', x.getAttribute('data-sort') === key));
    renderHeroes(true);
  };
  document.querySelectorAll('#rosterSource button').forEach((b) => {
    b.addEventListener('click', () => {
      document.querySelectorAll('#rosterSource button').forEach((x) => x.classList.toggle('on', x === b));
      rosterSrc = b.getAttribute('data-src');
      // 切到单信源时，排序跟着该信源走，避免「按 HexBox 排却看着 ResG 列」
      if (rosterSrc === 'hexbox' && rosterSort === 'wr') { setRosterSort('hexwr'); return; }
      if (rosterSrc === 'resg' && rosterSort !== 'wr') { setRosterSort('wr'); return; }
      renderHeroes(true);
    });
  });
  document.querySelectorAll('table.roster thead th.sortable').forEach((th) => {
    th.addEventListener('click', () => {
      const key = th.getAttribute('data-sort');
      if (rosterSrc === 'resg' && key !== 'wr') return;   // ResG 口径下只有它自己有数
      setRosterSort(key);
    });
  });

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
          `[${x.slot}] ${x.origin} → 「${x.text}」 准头 ${x.conf.toFixed(2)} · 匹配 ${x.match == null ? '—' : Math.round(x.match)} · 反色 ${x.inverted} · 亮度 ${x.mean.toFixed(0)} · 认成 ${x.matched || '无'}`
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
        confirm_min_confidence: Number($('inConfirm').value || 62) / 100,
        confirm_min_frames: Number($('inFrames').value || 2),
        capture_backend: $('selCapture') ? $('selCapture').value : 'wgc',
        update_url: $('inUpdUrl') ? $('inUpdUrl').value.trim() : '',
        update_auto_check: $('inUpdAuto') ? $('inUpdAuto').checked : true,
        lcu_enabled: $('inLcu').checked,
        use_detector: $('inDetector').checked,
        dump_offer_crops: $('inDumpOffer') ? $('inDumpOffer').checked : true,
        overlay_offset_y: Number($('inOffset').value || 24),
        overlay_scale: Number($('inScale').value || 1),
      },
    });
    refreshState();
  };

  $('btnGearReset').onclick = async () => {
    await T.core.invoke('update_settings', { patch: { gear_pinned: false, gear_offset_x: 0, gear_offset_y: 0 } });
    $('debugOut').textContent = '出装窗位置已复位（恢复自动贴右上角）';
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

  /* ---- 选人浮层 ---- */
  $('btnPicker').onclick = async () => {
    await T.core.invoke('picker_preview');
  };

  $('btnAdmin').onclick = async () => {
    try {
      await T.core.invoke('relaunch_as_admin');
    } catch (e) {
      $('debugOut').textContent = '提权取消或失败：' + e;
    }
  };

  const pollPicker = async () => {
    try {
      const p = await T.core.invoke('get_picker_state');
      const lbl = $('pickerLbl');
      const key = $('pickerKey');
      if (!p.connected) {
        lbl.textContent = p.error ? '选人浮层 · 未连客户端' : '选人浮层';
        key.textContent = p.error && p.admin === false ? '要管理员' : '预览';
      } else if (p.phase === 'ChampSelect') {
        const n = p.rows.filter((r) => r.side === 'ally').length;
        lbl.textContent = `选人浮层 · 已认出 ${n} 人`;
        key.textContent = '预览';
      } else {
        lbl.textContent = '选人浮层 · 待选人';
        key.textContent = '预览';
      }
      if (p.error && p.admin === false) {
        $('btnAdmin').style.display = '';
        if (!window.__pkHint) {
          window.__pkHint = 1;
          $('debugOut').textContent =
            `选人浮层连不上客户端：${p.error}\n客户端以管理员运行，HexLite 需要同等权限。启动时会自动请求提权；若刚才取消了 UAC，可点「以管理员重启」重试。`;
        }
      } else {
        $('btnAdmin').style.display = 'none';
      }
    } catch (e) {
      /* 命令不存在时忽略 */
    }
  };
  pollPicker();
  setInterval(pollPicker, 2000);
})();

