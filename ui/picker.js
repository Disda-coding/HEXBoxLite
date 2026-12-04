// 选人浮层渲染：只负责把 Rust 侧算好的行画出来，不做任何网络请求
const $ = (id) => document.getElementById(id);
const invoke = window.__TAURI__?.core?.invoke || window.__TAURI_INTERNALS__?.invoke;

let ddVersion = null;

function avatar(row) {
  const letter = (row.title || row.name || "?").slice(0, 1);
  if (!row.alias) return `<div class="avatar">${letter}</div>`;
  // 优先用打包进 exe 的本地头像（离线可用），缺失再回退 ddragon，最后退成首字方块
  const local = `icons/champions/${row.alias}.png`;
  const remote = `https://ddragon.leagueoflegends.com/cdn/${ddVersion || "16.23.1"}/img/champion/${row.alias}.png`;
  const fb = `if(this.dataset.fb){this.src=this.dataset.fb;this.dataset.fb=''}else{this.parentNode.textContent='${letter}'}`;
  return `<div class="avatar"><img src="${local}" data-fb="${remote}" alt="" onerror="${fb}"></div>`;
}

function wrClass(wr) {
  const p = wr * 100;
  if (p >= 54) return "s-strong";
  if (p >= 51) return "s-good";
  if (p >= 49) return "s-mid";
  return "s-weak";
}

function fmtGames(n) {
  if (!n) return "";
  if (n >= 10000) return `${(n / 10000).toFixed(1)}万场`;
  return `${n}场`;
}

function rowHtml(r, opts = {}) {
  const pct = (r.wr * 100).toFixed(1).replace(/\.0$/, "");
  const tier = r.tier ? `<i>${r.tier}</i>` : "";
  const sub = [r.title, fmtGames(r.games)].filter(Boolean).join(" · ");
  const cls = [
    "row",
    r.is_local ? "me" : "",
    opts.best ? "best" : "",
    wrClass(r.wr),
  ].filter(Boolean).join(" ");
  return `<div class="${cls}" title="${r.name} ${r.title} · 全服胜率 ${pct}%">
    ${avatar(r)}
    <div class="who"><b>${r.name}</b><span>${sub}</span></div>
    <div class="wr"><b>${pct}</b><span class="pct">%</span>${tier}</div>
  </div>`;
}

function section(title, note, rows, opts = {}) {
  if (!rows.length) return "";
  return `<section>
    <h3>${title}${note ? `<em>${note}</em>` : ""}</h3>
    ${rows.map((r, i) => rowHtml(r, { best: opts.markBest && i === 0 })).join("")}
  </section>`;
}

/* ---- 高度自适应 --------------------------------------------------
   窗口高度原来写死 470px，5 我方 + 9 替补共 14 行会直接被裁掉一半。
   每次渲染后量测 .hud 的真实内容高度，通过 picker_fit 命令交给 Rust 收紧窗口
   （与 gear.js 的 gear_fit 同一套路，只依赖 invoke，不依赖未验证的
   window.__TAURI__.webviewWindow / dpi 全局模块）。屏幕装不下时 Rust 返回
   compact=true，前端切紧凑排版再量一次，压缩行距而不是裁掉行。
   Rust 侧轮询只管位置与显隐，不再 set_size，避免把算好的高度覆盖回去。 */
let lastNeed = -1;
let compact = false;
let fitting = false;

function scheduleFit() {
  requestAnimationFrame(fitHud);
}

function debug(msg) {
  try { if (invoke) Promise.resolve(invoke("ui_debug", { msg })).catch(() => {}); } catch (e) {}
}

async function fitHud() {
  if (fitting) return;
  fitting = true;
  try {
    const hud = document.querySelector(".hud");
    const need = Math.ceil(Math.max(hud.scrollHeight, hud.getBoundingClientRect().height)) + 2;
    if (Math.abs(need - lastNeed) < 1.5) return;
    // 浏览器直接打开 picker.html（无 Tauri）：靠 create_picker 的 640 初值兜底，不会裁内容
    if (!invoke) { lastNeed = need; return; }

    const r = await invoke("picker_fit", { need, compact });
    if (r && r.compact && !compact) {
      compact = true;
      hud.classList.add("compact");
      lastNeed = -1;
      debug(`picker fit 紧凑排版 need=${need} max=${Number(r.max || 0).toFixed(0)}`);
      requestAnimationFrame(fitHud);
      return;
    }
    // 成功后才记 lastNeed；中途抛错则下一轮 350ms 会重试
    lastNeed = need;
    debug(`picker fit need=${need} h=${Number(r && r.h || 0).toFixed(0)} max=${Number(r && r.max || 0).toFixed(0)} compact=${compact}`);
  } catch (e) {
    debug(`picker fit 失败 ${e}`);
  } finally {
    fitting = false;
  }
}

function render(s) {
  const body = $("body");
  const modeEl = $("mode");
  const stamp = $("stamp");
  const foot = $("foot");

  if (s.error && !s.connected) {
    modeEl.innerHTML = `选人助手<small>未连接</small>`;
    stamp.textContent = "";
    body.innerHTML = `<div class="empty">
      <b>连不上英雄联盟客户端</b>
      ${s.error}
      ${s.admin === false ? `<div style="margin-top:6px;color:#e0b46a">客户端以管理员启动，HexLite 需要同样以管理员运行才能读取选人数据。</div>` : ""}
    </div>`;
    foot.textContent = "";
    scheduleFit();
    return;
  }

  modeEl.innerHTML = `${s.mode || "客户端"}<small>${s.phase === "ChampSelect" ? "选人" : s.phase || "等待"}</small>`;
  stamp.textContent = "";
  foot.textContent = s.updated_at ? new Date(s.updated_at * 1000).toLocaleTimeString("zh-CN", { hour12: false }) : "";

  const ally = s.rows.filter((r) => r.side === "ally");
  const enemy = s.rows.filter((r) => r.side === "enemy");
  const bench = s.rows.filter((r) => r.side === "bench");

  if (!ally.length && !enemy.length && !bench.length) {
    body.innerHTML = `<div class="empty"><b>${s.phase === "ChampSelect" ? "等待英雄锁定" : "等待进入选人"}</b>
      ${s.phase === "ChampSelect" ? "队友还没亮英雄，锁定后会自动带出胜率。" : "进入大乱斗选人后，这里会列出双方英雄的胜率。"}</div>`;
    scheduleFit();
    return;
  }

  body.innerHTML =
    section("我方", `${ally.length} 人`, ally) +
    section("替补席", bench.length ? `可换 ${bench.length}` : "", bench, { markBest: true }) +
    section("对手", enemy.length ? `${enemy.length} 人` : "", enemy);
  scheduleFit();
}

async function loop() {
  try {
    const s = await invoke("get_picker_state");
    if (s) render(s);
  } catch (e) {
    // 窗口刚起时命令可能还没注册，静默重试
  }
  setTimeout(loop, 350);
}

/* 浏览器直接打开 picker.html（没有 Tauri 环境）时用样例数据渲染，
   方便调样式、也方便截图对照 */
const SAMPLE = {
  connected: true,
  phase: "ChampSelect",
  mode: "海克斯大乱斗",
  admin: false,
  error: null,
  updated_at: Math.floor(Date.now() / 1000),
  rows: [
    { name: "疾风剑豪", title: "亚索", alias: "Yasuo", wr: 0.585, tier: "T0", games: 412000, side: "ally", slot: 1, is_local: true },
    { name: "九尾妖狐", title: "阿狸", alias: "Ahri", wr: 0.521, tier: "T2", games: 388000, side: "ally", slot: 2, is_local: false },
    { name: "探险家", title: "伊泽瑞尔", alias: "Ezreal", wr: 0.486, tier: "T3", games: 1520000, side: "ally", slot: 3, is_local: false },
    { name: "恶魔小丑", title: "萨科", alias: "Shaco", wr: 0.498, tier: "T2", games: 210000, side: "ally", slot: 4, is_local: false },
    { name: "死亡颂唱者", title: "卡尔萨斯", alias: "Karthus", wr: 0.533, tier: "T1", games: 176000, side: "ally", slot: 5, is_local: false },
    { name: "暴走萝莉", title: "金克丝", alias: "Jinx", wr: 0.472, tier: "T3", games: 980000, side: "bench", slot: 0, is_local: false },
    { name: "瘟疫之源", title: "图奇", alias: "Twitch", wr: 0.471, tier: "T3", games: 240000, side: "bench", slot: 0, is_local: false },
    { name: "虚空之眼", title: "维克兹", alias: "Velkoz", wr: 0.499, tier: "T2", games: 96000, side: "bench", slot: 0, is_local: false },
  ],
};

if (!invoke) {
  render(SAMPLE);
} else {
  loop();
}
