# HexLite 设计说明

> 面向《英雄联盟》海克斯大乱斗（Hex ARAM）的实时助手：三选一海克斯出现时，在游戏画面上贴出每个选项的胜率与打分；同时在右上角给出当前英雄的五件套出装。
>
> 本文记录**已落地的设计**、**为什么这么做**、**还没做完的事**和**已知不足**。
> 代码路径：`HexLite/src-tauri/src/`（后端）、`HexLite/ui/`（前端）。

---

## 1. 目标与边界

**要解决的三个问题**

1. 三选一不知道选哪个 —— 需要「这个海克斯在这个英雄上到底强不强」。
2. 不知道当前英雄怎么出装 —— 需要「按胜率排的五件套」。
3. 游戏内不能切屏查数据 —— 必须叠加在游戏画面上，且不闪、不挡操作、不抢焦点。

**明确不做**

- 不读游戏进程内存、不改游戏文件（只读 LCU / 实时客户端数据接口 / 屏幕像素）。
- 不做自动点击、自动选牌。
- 不做账号、不联网上传任何本机数据。

**关键约束**

| 约束 | 取值 |
| --- | --- |
| 游戏分辨率 | 任意 16:9（以 2560×1440 为基准验证，基准 1080p） |
| 单帧预算 | ≤ 30ms（一次三选一完整识别） |
| 交互 | 全程鼠标穿透，不抢焦点，不进任务栏 |
| 数据更新 | 跟版本（patch）走，本地缓存，可离线用 |

---

## 2. 总体架构

**单进程 Tauri 2 + WebView2**，Rust 做全部采集/推理/数据，前端只负责画。

选它的理由：只要一个 exe、无 Node 运行时、WebView2 系统自带；图像与推理都在 Rust 侧，前端不需要跨进程搬像素。

```
┌──────────────────────── HexLite.exe（单进程）────────────────────────┐
│                                                                      │
│  pipeline（100ms 心跳，250ms 节流）                                   │
│    ├─ capture      GDI 截屏（游戏客户区 / 全屏）                       │
│    ├─ locator      own-card-detector.onnx（512×512 → 3 个卡中心）      │
│    ├─ 几何闸门      等高 + 等距 + 间距占比                             │
│    ├─ preprocess   裁 400×72 → 灰度/二值/放大                          │
│    ├─ ocr          PP-OCRv5_mobile_rec（ort 动态加载）                 │
│    ├─ matcher      rapidfuzz 模糊匹配 + 别名表                         │
│    ├─ recommender  评分 / 排名 / 英雄联动增量                          │
│    └─ emit         事件推给两个 WebView                               │
│                                                                      │
│  refresh_hero（5s）  live API(2999) → LCU session → 未识别             │
│  sync_gear（500ms）  当前英雄 → 五件套 → 右上角窗                      │
│                                                                      │
│  catalog（内存 + catalog.json）  符文 / 英雄 / 联动 / 出装 / 装备名     │
└──────────────────────────────────────────────────────────────────────┘
        │ event: recommendations / overlay-clear / hero-picks
        ▼
   overlay 窗口（三卡对齐）        gear 窗口（右上角出装）       main 控制台
```

**模块职责**

| 文件 | 职责 |
| --- | --- |
| `config.rs` | Settings 读写、数据目录、ort dll 查找 |
| `datasource.rs` | ResG / Hexdata / Data Dragon 抓取、解析、缓存、限流退避 |
| `catalog.rs` | 内存目录：英雄、符文、英雄×符文联动、出装、装备中文名 |
| `capture.rs` | 找游戏窗口 + GDI 截屏 |
| `locator.rs` | ONNX 检测器（找三张卡的中心） |
| `preprocess.rs` | 裁切、缩放、二值化 |
| `ocr.rs` | PP-OCRv5 推理 |
| `matcher.rs` | 文本 → 符文 id（模糊匹配 + 阈值） |
| `aliases.rs` | HexBox 别名表（BOM + 数组格式） |
| `hero_pick.rs` | 选人界面 5 行英雄名识别 |
| `recommender.rs` | 打分、排序、标签、出装视图 |
| `lcu.rs` | LCU REST（lockfile/Basic 认证）+ 实时客户端数据接口 |
| `pipeline.rs` | 状态机、窗口定位、防闪烁、事件推送 |
| `lib.rs` | Shared 状态、Tauri 命令、启动装配 |
| `main.rs` | CLI 自测入口（`--fetch` / `--verify` / `--items` / `--live` …） |

---

## 3. 数据层设计

### 3.1 三个数据源

| 源 | 用途 | 接口 | 关键字段 |
| --- | --- | --- | --- |
| ResG CDN | 全局胜率、英雄×符文联动、出装、五件套组合 | `cdn.resg.top/api/v1/versions/{patch}/champions/{id}.js`（ESM） | `ia.items`、`ia.combos`、`b`、`si` |
| Hexdata | 符文 HexScore、装备评分 | `hexdata.com.cn/hero/{id}-{alias}`（SSR 表格） | 推荐表、装备表 |
| Riot Data Dragon | 装备中文名 | `ddragon.../data/zh_CN/item.json` | `id → name` |

**格式要点（踩过坑，记下来）**

- `ia.items` 每行是 `[itemId, games, wins, wr×1e4, pr×1e4]`，**没有独立的"胜率影响"字段**，所以差值只能自己算。
- `ia.combos["1".."5"]` 每行 `[rank, [itemIds], games, wins, wr×1e4, pr×1e4]`，**最多五件套，没有六件**。
- Hexdata 返回的是 SSR HTML，用 `scraper` 解析 `<table>`，按表头区分「推荐海克斯」和「装备」两张表。

### 3.2 缓存与限流

```
%LOCALAPPDATA%\HexLite\
├─ data\catalog.json                      # 主目录（符文/英雄/联动/出装/装备名）
├─ data\ddragon_item_names.json           # 装备 id → 中文名
├─ data\hexdata_items_{patch}_{hero}.json # Hexdata 单英雄出装（按需）
├─ watch\sample_*\full.png                # 调试截图
├─ settings.json
└─ hexlite.log
```

- **ResG**：整包拉，173 个英雄一次构建 catalog（约 1 分钟），之后同 patch 只刷榜。
- **Hexdata**：**不批量**。站方对连续请求会 **429**（实测循环抓 173 页只成功 40 页），改为「当前英雄第一次出现时抓 1 页」，429 则退避 4s 重试 3 次；启动时读缓存不发请求。
- **Data Dragon**：只在没有缓存时下一次。
- 目录写入用 `data_local_dir()`，不是 `data_dir()`（后者指 Roaming）。

### 3.3 目录结构（内存视图）

```
Catalog
├─ meta            { patch, generated_at }
├─ augments[]      符文：id, 名称, 稀有度, 全局胜率/出场, HexScore
├─ champions[]     英雄：id, 称号, 英文 alias, 胜率, T 级
├─ champ_by_id      id → 索引
├─ champ_norm       归一化名称 → id（搜索用）
├─ hero_augments    hero → [{ augment, games, wr, delta, label }]
├─ items            hero → { resg[], hex[], orders[] }
└─ item_names       itemId → 中文名
```

---

## 4. 识别链路

### 4.1 为什么不是纯固定坐标

固定坐标在换分辨率、改 UI 缩放、开窗口化后就废了。所以主路径是「检测器找卡」，固定坐标只做兜底。

### 4.2 流程

```
截屏（游戏客户区；§4.6 GDI 纯黑帧自动转 WGC）
  ↓ 缩到 512×512
own-card-detector.onnx → 64×64 中心热图 → 取 3 个峰值
  ↓ 几何闸门（必须像三张并排的卡）
以每个中心裁 400×72
  ↓ 灰度 → 二值 → 放大
PP-OCRv5_mobile_rec
  ↓
matcher：归一化 + 别名展开 + rapidfuzz，阈值 78
  ↓ 多帧置信度累计 + 目录确认门槛（§4.5）：≥2 个槽位确认才上屏
recommender → 事件 → overlay
```

### 4.3 几何闸门（关键的反误触发设计）

实测：**战斗中检测器也会吐三个热点**，如果照单全收，每帧都会裁三块随机区域跑 OCR（0/3 空转、CPU 白烧）。

现在要求三点同时满足才继续：

| 条件 | 阈值 |
| --- | --- |
| 三卡等高 | `dy ≤ 卡高 × 3%` |
| 卡间距接近 | `gap 差 ≤ 卡宽 × 5%` |
| 间距占比合理 | `gap ∈ [卡宽 10%, 卡宽 35%]` |

不满足直接返回 `None`，**不回退固定坐标**（除非连续 miss ≥ 40 帧，约 10 秒兜底试一次）。

### 4.4 性能实测（release）

| 环节 | 耗时 |
| --- | --- |
| 检测器（512×512） | ~5ms |
| 单张裁剪 OCR | 7~9ms |
| 一次三选一（3 张） | 20~30ms |
| 轮询间隔 | 250ms |

### 4.5 多帧置信度累计 + 目录确认门槛

对标竞品 OCR 边车协议里的 `observed_confidences` / `average_confidence` /
`payload_confidence` / `CATALOGUE_CONFIRM_MIN_CONFIDENCE`：**单帧匹配不再直接上屏**。
实现见 `src-tauri/src/stability.rs`。

| 参数 | 默认 | 作用 |
| --- | --- | --- |
| 单帧可信度 | `0.55 × 匹配分/100 + 0.45 × OCR 概率` | 匹配分与 OCR 概率任一很差都算差帧 |
| 单帧目录门槛 | 0.55 | 低于它这一帧根本不计入累计 |
| 确认门槛 | 0.62（`CATALOGUE_CONFIRM_MIN_CONFIDENCE`） | 同一槽位同一符文的**多帧平均**过线才算确认 |
| 最少帧数 | 2 | 首次确认至少两帧；手动「现在截一张」强制为 1 |
| hold 窗口 | 3 帧 | 确认后漏检 3 帧内沿用旧值，避免叠加层闪 |
| 衰减 | 0.55 / 帧 | 超过 hold 后逐帧衰减，过期卡尽快放弃 |

规则：

1. 同一槽位 + 同一符文的多帧观测 → 置信度取滑动平均（竞品 `average_confidence` 口径），
   所以「每帧都只有 58%」重复十次仍然是 58%，不会靠帧数把证据堆出来；
2. 换符文（这一帧认出别的名字）→ 旧卡立刻不再沿用，新候选从 1 帧重新累计，避免旧卡挂在新卡上；
3. 上屏条件 = **至少 2 个槽位确认** 且 **最弱已确认槽位 ≥ 门槛**（木桶口径，不拿平均分掩盖短板）；
4. 连续 6 次（约 1.5 秒）没通过 → `overlay-clear` + 状态写「识别失败，正在重试…」；
5. 控制台可调「确认门槛 / 连续帧数」（`confirm_min_confidence` / `confirm_min_frames`），
   单帧 01~03 槽位右上角显示累计置信度，过门槛标绿。

逐帧轨迹可用 `cargo run --example confirm_trace` 复现（不接游戏，纯算法演示）：

```
A. 干净三卡        帧1 无 → 帧2 三槽 98% 上屏
B. 动画期噪声      前两帧半截/认错卡都不上，稳定后第 2 帧才上
C. 确认后漏检      漏 1 帧仍沿用旧值（hold），不闪
D. 持续 45%        永远低于单帧门槛，一帧都不计
E. 手动单帧        min_frames=1，当帧出结果
```

### 4.6 抓屏兜底：GDI 打不动就换 WGC

竞品有一条 `wgc_capture.py` 备用路径对付「独占全屏 / DirectX 硬件叠加下 GDI 只能拿到纯黑」。
HexLite 原来只有 GDI `BitBlt`，这类场景下整条识别链会静默失效（画面全黑 → OCR 空 → 不上屏）。
现在 `capture::capture_rect` 成了带兜底的统一入口，实现在 `src-tauri/src/wgc.rs`。

| 环节 | 做法 |
| --- | --- |
| 主路径 | GDI `BitBlt` + `GetDIBits`，单块 320×180 约 5ms |
| 判定 | 采样 4000 点：≥99.5% 像素亮度 ≤10，或亮度极差 <4（纯单色）→ 判为拿不到画面 |
| 兜底 | `Windows.Graphics.Capture`：D3D11 设备 → `CreateFreeThreaded` 帧池 → `TryGetNextFrame` 轮询 |
| 目标 | 优先 `CreateForWindow(游戏 HWND)`；建不起来（分层窗口/受保护内容）或区域超出客户区 → 退到所在显示器整屏 |
| 读回 | `CopySubresourceRegion` 只搬需要的子矩形到 staging 纹理再 `Map`，避免整帧 2560×1440 搬一遍 |
| 开关 | `settings.capture_backend` = `auto`（默认）/ `gdi` / `wgc`，控制台「抓屏方式」可切 |

要点：

1. **不注册 `FrameArrived`**：帧池用 `CreateFreeThreaded`，后台线程不需要 `DispatcherQueue`，
   直接轮询 `TryGetNextFrame`，省掉 WinRT 事件回调的生命周期与线程亲和问题；
2. **只搬需要的区域**：整帧 `CopyResource` + 全帧读回实测 85ms/帧，改成子区域拷贝后 5~20ms/帧
   （2560×1440 上测）；
3. **限流**：纯黑帧触发兜底后 800ms 内不再重试，避免一屏黑就每轮都建会话；
4. **会话生命周期**：窗口尺寸变了 / 目标变了 / 抓帧失败一次 → 丢弃会话重建；游戏进程退出时 `release()`；
5. **首帧丢弃**：新会话第一帧常是空的（DWM 还没合出内容），能拿到第二帧就先丢第一帧；
6. **失败即回退**：WGC 也不行就把 GDI 的结果原样返回，行为与改造前完全一致（不会因为兜底反而更差）。

实测（`cargo run --example wgc_probe`，2560×1440 屏、LoL 在前台）：

```
WGC 可用: true
WGC 整屏(冷): 407ms（含建会话 ~330ms）      已保存 wgc-game.png 960x540，画面正常
WGC 局部 640x360: 6.3 / 6.0 / 5.4 / 19.6 / 14.9 ms
GDI 整屏: 115~140ms（同尺寸下 WGC 子区域更快，因为只搬需要的块）
```

> 已知限制：锁屏 / 关显示器时 DWM 不再合帧，`TryGetNextFrame` 会超时（300ms 上限）；
> 这时本来也没在对局，轮询会因「游戏不在前台」提前返回，不会持续卡住。

---

## 5. 推荐与打分

```
base = Hexdata 综合评分
       若无 → 50 + (全局胜率 − 0.5) × 400

# 路径 A：精修模型命中（575 条，见 src-tauri/data/matchup_model.json）
delta_A = 双重差分 [p_c(H,A)-p(H,A)] − [p_c(H)-p(H)]
          按英雄物理/魔法伤害占比加权，HexBox 已做 n/(n+K) 收缩（K=16000），不重复收缩
adj_A   = clamp(delta_A × 500, −15, +15)

# 路径 B：ResG 全量降级（约 2.4 万条）
delta_B = (本英雄增量或 st.wr−全局 wr) × n/(n+16000)   # 新增 K 收缩
adj_B   = clamp(delta_B × 500, −15, +15)               # 样本 < 300 只展示不打分

score = clamp(base + adj, 0, 100)
```

- 标签：≥70 推荐 / 55~70 可用 / <55 别选；全局样本 < 819 局额外标「低样本」。
- 排序：按 score 降序给 `#1/#2/#3`，叠加层颜色同步。
- **为什么用增量而不用绝对胜率**：符文在 5000 局和 50 万局上的胜率不可比，用「相对该英雄基线的增量」才能横向排。
- **为什么要 K 收缩**：ResG 样本中位数仅 6781 局，K=16000 下权重约 0.3；未经收缩的极端增量（实测最大 ±56%）会把冷门组合顶到榜首。收缩后 adj 平均绝对值从 9.8 降到 3.7，98.8% 的英雄 Top5 发生变化——这是预期行为，不是回归。
- **伤害类型拆分**：竞品数据按英雄的 physical/magic 伤害占比分别给 delta；两侧都有时按占比加权，只有一侧时取该侧。混合伤害英雄（如寒冰 61% 物理 / 35% 魔法）因此不会只看单一口径。
- **低置信度标注**：`confidence = n/(n+K) < 0.5` 标「低置信」；阶段 shift 超过 2σ 标「阶段强势/弱势」。前端显示来源与置信度，避免把两套口径混读。
  - 注：竞品 stage 数据的 `stage` 字段按「游戏轮次」解读（HexLite 传入 `round.min(4)`），这是由数据分布推断的，静态证据无法完全确认；它只影响标注，不进分数。
- **数据来源与更新**：`tools/convert_matchup.py` 从 HexBox shipping artifact 转换（保留 method/validation 元数据）；运行时 `data/matchup_model.json` 可覆盖内嵌基线，便于后续换成自有数据。

---

## 6. 叠加层对齐

### 6.1 问题

三张游戏卡的**间距并不相等**（实测 gap 480 / 504）。用 CSS `space-between` 等分，中间那张必然偏几十像素。

### 6.2 方案：后端算归一化中心 + 前端绝对定位

后端拿到三个真实卡中心 `c0/c1/c2`（屏幕坐标），窗口覆盖 `c0 → c2 + 卡宽`，宽度记为 `w`，然后给出：

```rust
layout = [
  (card_w/2) / w,
  (card_w/2 + (c1 - c0)) / w,
  (card_w/2 + (c2 - c0)) / w,
]
```

前端：

```css
.tk { position:absolute; left:NN%; transform:translateX(-50%); animation:none; }
```

每张卡的中心严格落在游戏卡中心上，与间距是否均匀无关。同时关掉入场动画，避免 `animation` 和 `transform` 抢同一个属性。

### 6.3 兜底

- 检测器没给中心 → 用识别框中心；
- 连识别框都没有 → 按设置里的 2560×1440 换算。

### 6.4 窗口几何

| 项 | 值 |
| --- | --- |
| 卡片尺寸 | 322×118（基准 1080p） |
| 叠加层窗口高 | 196 × scale |
| 垂直位置 | `overlay_offset_y`（默认 24，2K ×1.333） |

---

## 7. 防闪烁与状态机

闪烁的来源有四个，逐个堵：

| 来源 | 对策 |
| --- | --- |
| 后端每帧都 emit | `payload_sig`（FNV-1a：槽位 + 排名 + 分数 + 轮次 + 英雄 + 出装）不变就不推 |
| 前端重复重绘 | `lastSig` 二次去重，内容不变直接 return |
| 每帧重复 set_position/show | `shown_geom` 缓存几何，几何不变就不动窗口 |
| 判定抖动 hide/show 交替 | 连续 8 帧（约 2 秒）判定失败才隐藏 |

**刷新后"没反应"的修复**：新增 `weak_count` —— 画面像三选一但连续 6 次没通过确认门槛（§4.5），
就 `emit overlay-clear` 并写状态「识别失败，正在重试…」，避免旧结果一直挂着让人以为没刷新。
叠加层显示与否只看「确认结果」，不再看单帧命中数：动画期一帧认到半截名字不会闪出错误卡。

---

## 8. 出装

### 8.1 两条展示线

| 位置 | 内容 |
| --- | --- |
| 游戏右上角（独立窗口） | ResG 五件套组合榜（前 4 条），胜率 + 差值 + 选用率 + 场次 + 购买顺序 |
| 控制台 05 PICK | ResG 单件前 6（带胜率影响）+ Hexdata 单件前 5 + 最佳五件套；五件套按购买顺序排一行装备图标（`ids` + 内置 PNG），名字降为一行小字 |

### 8.2 数据处理

- **ResG 单件**：过滤样本 < 2000 局（低频装备胜率虚高），按胜率降序取 6。
- **胜率影响 `delta`** = 该装备局胜率 − 本英雄整体胜率。**正的标红、负的标绿**，与 ResG 站配色一致（国内站惯例）。
- **Hexdata 单件**：按 HexScore（已做样本收缩）排序取 5，附局数（因为冷门装备会出现 60~70% 的虚高胜率）。
- **五件套组合**：`orders` 过滤样本 < 50 局，按胜率降序；页面取前 4，控制台取第 1。

### 8.3 右上角窗口

| 项 | 值 |
| --- | --- |
| 尺寸 | 420 × 250（× scale） |
| 位置 | `x = 游戏右边 − 窗宽 − 16`，`y = 游戏顶 + 96` |
| 属性 | 无边框、透明、置顶、跳过任务栏、鼠标穿透 |
| 显示条件 | **只在对局中**：live 接口认出英雄，或 LCU 在 `GameInProgress` |
| 刷新 | 500ms 节流 + 内容签名去重 |

**为什么不用叠加层那个窗口**：叠加层窗口宽度只覆盖「第一张卡中心 → 第三张卡中心」，右上角在它外面，硬塞进去会把窗口拉到近似全屏（这正是一开始"变成全屏了"的原因）。独立小窗最干净。

---

## 9. 识别当前英雄

优先级从高到低：

1. **实时客户端数据接口** `http://127.0.0.1:2999/liveclientdata/activeplayer`
   - 无需鉴权，游戏进程在跑就有；取 `championName`（英文，如 `Ashe`）。
   - 用 `catalog.hero_by_alias()` 反查：先精确匹配 `alias`，再归一化（大小写、空格、标点）匹配。
   - 优点：进了对局后 LCU session 里英雄信息可能已经没了，这个还在。
2. **LCU session** `/lol-gameflow/v1/session` 的 `gameData.playerChampionSelection.championId`。
3. 都没有 → 「未识别」，不显示出装窗。

单独验证：`hexlite.exe --live`。

---

## 10. 选人界面英雄胜率

- 客户端选人界面以 1280×720 为基准，左侧列表 5 行，**首行文字框 y=113，行距 79**。
- 每行 OCR 英雄称号 → 目录匹配 → 在名字右侧贴 `称号 + 全网胜率 + T 级`，低于 49% 标红。
- 命中 ≥3 个英雄才判定为选人界面，避免在大厅/结算误显示。
- 实机验证：5/5 命中（魂锁典狱长 0.96 → 锤石 51.0% T2 等）。

---

## 11. 关键常量

| 常量 | 值 | 位置 |
| --- | --- | --- |
| 轮询间隔 | 250ms | `settings.poll_interval_ms` |
| 匹配阈值 | 78.0 | `settings.match_cutoff` |
| 检测器输入 | 512×512 | `locator.rs` |
| 裁切尺寸 | 400×72 | `pipeline.rs` |
| 三卡等高容差 | 3% 卡高 | `pipeline.rs` |
| 三卡间距容差 | 5% 卡宽，区间 10%~35% | `pipeline.rs` |
| 命中下限 | ≥2 / 3 确认 | `pipeline.rs` |
| 单帧目录门槛 | 0.55 | `stability.rs` |
| 确认门槛 | 0.62（累计平均） | `settings.confirm_min_confidence` |
| 确认帧数 | 2 帧（手动 1 帧） | `settings.confirm_min_frames` |
| hold / 衰减 | 3 帧 / 0.55 | `stability.rs` |
| miss 隐藏阈值 | 8 帧 | `pipeline.rs` |
| weak 清空阈值 | 6 次 | `pipeline.rs` |
| 出装窗刷新 | 500ms | `pipeline.rs` |
| WGC 等帧超时 | 300ms | `wgc.rs` |
| 纯黑帧判定 | ≥99.5% 采样亮度 ≤10 或极差 <4 | `capture.rs` |
| WGC 重试间隔 | 800ms | `capture.rs` |
| 更新清单超时 | 连接 10s / 读 20s | `update.rs` |
| 更新包下载超时 | 连接 15s / 读 60s（分项，不能整体超时） | `update.rs` |
| 更新自动检查冷却 | 6 小时 | `update.rs` |
| 热键 | Shift+F7 显隐 / F8 立即识别 / F9 隐藏 10s | `lib.rs` |

---

## 12. 自动更新（minisign 验签 + 绿色包替换）

竞品用 `tauri-plugin-updater` + 内置 minisign 公钥，端点 `/v1/updates/current`。
HexLite 是**免安装绿色包**（exe + models + onnxruntime.dll），没有 NSIS 安装器，
直接套官方插件装不了（它只会去启动安装包），所以清单格式跟 Tauri 对齐、安装动作自己做。

### 12.1 流程

```text
GET latest.json（GitHub Release 的 latest/download 固定别名，可改成自建源）
  ↓ version 比当前新？
GET 包 → 存成 URL 里的原文件名（minisign 的 file: 要对得上）
  ↓ sha256 对得上？
  ↓ minisign 验签（Ed25519；预哈希 BLAKE2b-512；key id 必须等于内嵌公钥）
  ↓ 解包到 %LOCALAPPDATA%\HexLite\update\<版本>\staging（带 zip-slip 防护）
写 apply-<版本>-<pid>.cmd → 本进程退出 → 脚本等 PID 消失 → robocopy 覆盖 → 启动 → 自删
```

### 12.2 关键决定

| 问题 | 做法 | 为什么 |
| --- | --- | --- |
| 为什么不用 tauri-plugin-updater | 自己写 `update.rs`，清单形状照抄 Tauri | 绿色包没有安装器，插件只会去 `ShellExecute` 安装包 |
| 验签放在哪一步 | 下载完、解包前 | 验不过就一个文件都不落地 |
| trusted comment 里的 `file:` | 用 URL 里的原文件名落盘 | 存成 `payload.zip` 会跟签名里的名字对不上（自测第一版就踩了） |
| 换文件 | 独立 `.cmd` + `robocopy /E /IS` | 运行中的 exe 不能覆盖；robocopy 不删包里没有的文件（用户自己的东西留着） |
| 失败回滚 | 覆盖前 `copy exe exe.bak`，robocopy 退出码 ≥8 时回滚 | 半截更新比不更新更糟 |
| 装完怎么确认 | `pending.json` 记目标版本，下次启动比对 | 启动日志里能直接看到「更新完成 / 没生效」 |
| 装在 Program Files | 先写探针文件，不可写就明确报错 | 免得脚本静默失败 |

### 12.3 密钥与发版

- 私钥 `.keys/updater.key`（**不进仓库**，`.gitignore` 已忽略）；公钥内嵌在 `src-tauri/keys/updater.pub`，
  用 `include_str!` 编进二进制。换密钥 = 老版本再也收不到更新，只能让用户手动换包。
- 生成：`cargo run --example minisign_tool -- keygen --out ..\.keys`
- 发版：`.\build.ps1 -Release` → `dist\HexLite_<ver>_x64.zip` + `.minisig` + `latest.json`；
  加 `-Publish` 直接 `gh release create`。
- 格式与 minisign 互通：`Ed`（直接签原文）与 `ED`（BLAKE2b-512 预哈希）都认，key id 与
  trusted comment 的全局签名都校验。

### 12.4 自测（不联网、不动安装目录）

`cargo run --example update_selftest`：本地起 HTTP 服务当发布服务器，跑 8 项。

```text
PASS A 检查更新：本机 v0.1.0，远端 v9.9.9，phase=available
PASS A 下载 + 验签 + 解包：3 个文件，358 字节
PASS B 篡改包（清单带 sha256）：sha256 对不上
PASS C 篡改包（清单没写 sha256，只能靠签名）：签名校验失败
PASS D 换成项目正式公钥：密钥 ID 不一致
PASS E 清单里没有签名：拒绝安装
PASS F 同版本：phase=latest，不留待装清单
PASS G 换文件脚本：exe/README 已换新，models 到位，用户文件没被删
```

再加一项「验真货」：`cargo run --example update_selftest -- --dir ..\dist`，把 `build.ps1 -Release`
真实产出的 `latest.json` + zip + 签名用**内嵌公钥**从头验一遍（相当于「这就是线上发布，客户端能不能装」）：

```text
PASS 清单可读且内嵌公钥认它：本机 v0.1.0，远端 v0.1.0，phase=latest
PASS 真实包通过 sha256 + minisign 并解包：8 个文件，39.3 MB（含 hexlite.exe）
```

### 12.5 已知限制

- 整包更新，没做差分（当前 zip ~39MB），用带宽换简单可靠。
- 没有灰度/分渠道：清单里只有一个 `windows-x86_64`。
- 换文件脚本依赖 `robocopy` 与 `tasklist`（Win7+ 自带）；失败会回滚并写 `%LOCALAPPDATA%\HexLite\update.log`。

---

## 13. 踩坑记录（都付过代价）

| 现象 | 真因 | 对策 |
| --- | --- | --- |
| 改完前端"没变化" | Tauri 前端资源是**编译期嵌入**，cargo 不监控 `ui/` | `build.rs` 加 `rerun-if-changed`（index/overlay/gear 四件套） |
| 三卡对不齐 | `space-between` 等分，实际卡间距不等 | 后端算归一化中心，前端绝对定位 |
| 刷新后旧结果一直挂着 | 没有"识别失败"的中间态 | `weak_count` + `overlay-clear` |
| 战斗中 CPU 飙 | 检测器把战斗画面当三张卡，每帧 OCR 空转 | 几何闸门 + 不回退固定坐标 |
| 数据目录跑到 Roaming | `dirs::data_dir()` 语义 | 改用 `data_local_dir()` |
| 别名表读出来是乱码 | HexBox 的表带 BOM、值是数组 | 去 BOM + 兼容数组 |
| Hexdata 批量抓全 429 | 站方限流 | 改按需抓 + 缓存 + 4s 退避 |
| 出装窗在桌面上乱浮 | 手选英雄也触发显示 | 只在 `live` / `GameInProgress` 显示 |
| 出装窗"变成全屏" | 用叠加层窗口承载，宽度被拉到三卡跨度 | 独立 420×250 小窗 |
| 全屏游戏拿不到窗口矩形 | `game_client_rect()` 可能返回 None | 退回显示器原点 + 设置里的分辨率 |

---

## 14. TODO

### P0 · 实机验证（代码已就位，等一次真实对局）

- [ ] 进对局确认右上角窗口位置（不挡击杀播报/小地图）
- [ ] 确认 `--live` 在真实对局中拿到英雄，且出装窗内容正确
- [ ] 确认三卡对齐到游戏卡中心（新版 layout，用户尚未反馈实机结果）
- [ ] 确认刷新海克斯后不再残留旧卡（`weak_count`）
- [ ] 确认出装窗不在桌面上出现（已做桌面验证，需再验一次关游戏后的回收）

### P1 · 体验

- [ ] 出装窗位置可配置：`settings.gear_offset_x / gear_offset_y` + 控制台输入框
- [ ] 非对局时跳过整屏检测（现在靠几何闸门，仍会周期性空转）
- [ ] 出装窗支持一键收起（现在只能 Shift+F7 连叠加层一起收）
- [ ] 控制台出装区以「五件套」为主，单件榜折叠

### P2 · 工程

- [x] 自动更新 + minisign 验签（`update.rs` / `minisign.rs`，见 §12；绿色包自替换，不装安装器）
- [ ] 打包成安装包（`bundle.active = true` + 图标 + 首次运行引导）
- [ ] 多显示器选择（现在固定 `monitor_index = 0`）
- [ ] Hexdata 出装预热（后台低速率补全 173 个英雄，避免首次卡 4s）
- [ ] 日志分级与轮转（现在只有 INFO/WARN 混在一个文件）

---

## 15. 不足与风险

**数据侧**

1. **ResG 的组合只到五件**，没有六件套；「六件」只能是单件榜前 6，两者口径不同，界面上要写清楚。
2. **"胜率影响"是自算的**（装备局胜率 − 英雄整体胜率），ResG 接口没有独立字段。如果站上用的是别的基准（比如同位置平均），数值会有偏差。
3. **Hexdata 覆盖不全**：缓存里只有 41/173 个英雄，其余靠首次触发，冷启动会等 1~5 秒。
4. **两个平台口径不同**：ResG 是「出了这件装备的对局胜率」，Hexdata 是收缩后的评分，同一件装备两边可能差 10 个点，必须靠"看样本"来判断。
5. 符文别名表继承自 HexBox，**版本更新新增符文可能认不出**，需要补表。

**识别侧**

6. **几何闸门是启发式**，极端布局（三卡不等距到夸张、或 UI 缩放非整数）仍可能漏判。
7. **OCR 只读标题行**，卡面描述不识别；同名近似符文（如"珠光护手/珠光莲华"）依赖阈值 78 与别名表，偶发误配。
8. **全屏独占模式**下拿不到客户区矩形时，窗口定位会退回显示器原点，可能整体偏移。
9. 检测器模型是 HexBox 的，**游戏 UI 大改版后可能失效**，届时只能退回固定坐标。

**运行侧**

10. **出装窗常驻置顶**，游戏内右上角若有赛事/活动弹窗会被盖住（可调偏移是 P1）。
11. 单实例互斥体保证不重复启动，但**残留进程会画旧叠加层**，需要用户手动结束。
12. 缺**崩溃自恢复**：后端线程 panic 后没有重启机制，只能重开程序。
13. 无自动更新，换版本要手动替换目录。

---

## 16. 速查

```powershell
# 构建（必须在 HexLite 根目录）
.\build.ps1                  # 产物：dist\HexLite\

# 自测
hexlite.exe --selftest                 # 内置样例跑通链路
hexlite.exe --fetch                    # 重建 catalog
hexlite.exe --verify 22                # 某英雄的符文数据
hexlite.exe --items 22                 # 两平台出装 + 影响
hexlite.exe --live                     # 实时接口认英雄
hexlite.exe --detect-ocr <图片>        # 对截图跑检测 + OCR
hexlite.exe --heroes-image <图片>      # 选人界面 5 行英雄
hexlite.exe --lcu                      # LCU 阶段 / 选人 session
hexlite.exe --capture                  # 存一张当前画面
```

热键：`Shift+F7` 显隐叠加层，`Shift+F8` 立即识别，`Shift+F9` 隐藏 10 秒。
