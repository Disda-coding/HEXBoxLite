# HexLite — 海克斯大乱斗强化符文推荐助手

屏幕识别（OCR）三选一符文界面 → 结合 ResG / Hexdata 大数据打分 → 以透明置顶叠加层显示推荐排序。

> 架构、算法、踩坑、TODO 与已知不足见 [`docs/DESIGN.md`](docs/DESIGN.md)。

本项目是参考 HexBox（Tauri + Nuitka 打包的 Python OCR 边车）思路的重写实现：**纯 Rust 单进程**，不依赖 Python 运行时，体积约 50 MB。

## 技术栈
- **Tauri 2（Rust + WebView2）**：主程序、叠加层窗口、全局热键、LCU 只读接口
- **onnxruntime（动态加载 DLL）+ PP-OCRv5 mobile rec**：中文识别，固定区域裁剪，**不做文本检测**
- **RapidFuzz**：识别文本与 239 个符文名的模糊匹配
- **WGC（Windows Graphics Capture）为主 + GDI 兜底**：默认走 WGC（只回读需要的那块矩形，
  不会像整窗 BitBlt 那样让游戏掉一帧），失败或拿到死黑帧时当场用 GDI 顶上，连续失败自动退避重试
- **条带闸门 + 卡牌检测器**：先用一条整行宽带做像素统计，判断「不是选卡界面」就整轮跳过检测器与 OCR
- **PP-OCRv5 + 标题行像素定位**：裁框前先在卡片上半部找最亮的那行字，读不出来的槽位再上下换位重读

## 实测性能（2K / 2560×1440，Windows 缩放 100%）
| 项目 | 结果 |
|---|---|
| 单张 347×63 推理（release） | ~8 ms |
| 单张 260×47 推理（release） | ~7.9 ms |
| 一次三选一识别（3 张 + 匹配） | ~25 ms |
| 离线自检准确率 | 347×63：46/50；260×47：45/50 |

自检里未命中的 4~5 条都是 OCR 本身认错（如「喂呜」→「喂鸣」），匹配层按规则正确拒绝了，不会给出错误推荐。

## 目录
```
HexLite/
├─ src-tauri/           Rust 主程序
│  ├─ src/capture.rs      截屏入口（WGC 为主，失败自动退 GDI）/ 游戏窗口定位
│  ├─ src/wgc.rs          Windows Graphics Capture 抓屏（帧原点按 DWM 窗口矩形，含标题栏）
│  ├─ src/capture_probe.rs 抓屏自检：GDI 与 WGC 同区域比对、垂直偏移测量
│  ├─ src/preprocess.rs   灰度·对比度拉伸·反色·缩放到高 48
│  ├─ src/ocr.rs          PP-OCRv5 推理 + CTC 贪心解码
│  ├─ src/matcher.rs      模糊匹配（分级阈值）
│  ├─ src/stability.rs    多帧置信度累计 + 目录确认门槛
│  ├─ src/catalog.rs      目录结构与相似度函数
│  ├─ src/datasource.rs   ResG / Hexdata 抓取与缓存
│  ├─ src/recommender.rs  评分公式与标签
│  ├─ src/lcu.rs          英雄联盟客户端 LCU 只读接口
│  ├─ src/pipeline.rs     轮询状态机 + 叠加层控制
│  ├─ src/update.rs       自动更新（查清单/下载/验签/解包/换文件）
│  ├─ src/minisign.rs     minisign 格式的 Ed25519 验签
│  ├─ src/selftest.rs     离线渲染→OCR→匹配自检
│  └─ src/lib.rs          装配 / 命令 / 热键
├─ ui/                  控制台与叠加层页面（纯 HTML/JS，无需 Node）
├─ models/              PP-OCRv5_mobile_rec.onnx + 字典（18383 行）
├─ src-tauri/keys/updater.pub   更新验签公钥（私钥在 .keys/，不进仓库）
├─ src-tauri/resources/onnxruntime.dll
└─ build.ps1            一键构建并整理到 dist/HexLite
```

## 构建
前置：Rust stable（msvc）、VS 2022 Build Tools（C++ 工作负载）、WebView2 Runtime。
国内网络建议 `RUSTUP_DIST_SERVER=https://rsproxy.cn`，crates 用 rsproxy 镜像（已写入 `~/.cargo/config.toml`）。

```powershell
cd HexLite
.\build.ps1          # 等价于 cargo build --release + 复制 models/dll 到 dist\HexLite
.\build.ps1 -Release # 再压成 zip、签名、生成 latest.json（见「自动更新」）
```

## 使用
1. 运行 `dist\HexLite\hexlite.exe`（或 `src-tauri\target\release\hexlite.exe`，需能就近找到 `models\` 与 `onnxruntime.dll`）。
2. 首次点「更新数据」：抓 ResG 全部英雄×符文统计 + Hexdata 评分，约 60 秒；同版本之后走缓存。启动时还会静默比对 ResG 版本与 Hexdata build id，发现新数据自动重建目录并立即生效（不必重启）；检查失败就沿用本地缓存，结果在「数据仓」卡片底部显示。
3. 游戏用**无边框窗口**模式（独占全屏下 GDI 可能取不到图或被遮挡）。
4. 进入对局后通过 LCU 自动识别当前英雄，也可在控制台手动指定。
5. 三选一界面出现后约 0.3 秒，顶部叠加层显示每个选项的推荐序号、分数、胜率、样本量。

| 热键 | 作用 |
|---|---|
| Shift+F7 | 显示 / 隐藏叠加层 |
| Shift+F8 | 立即识别一次 |
| Shift+F9 | 隐藏叠加层 10 秒 |

## 命令行诊断（排障用）
```powershell
hexlite.exe --selftest        # 离线：系统字体渲染 50 个符文名 → OCR → 匹配，打印准确率
hexlite.exe --fetch           # 仅抓数据并构建目录，打印统计
hexlite.exe --verify 22       # 用指定英雄跑一遍匹配+打分（可再跟三个符文名）
hexlite.exe --capture         # 按当前游戏窗口截 3 个区域并 OCR，输出到 %LOCALAPPDATA%\HexLite\debug
hexlite.exe --watch 300       # 持续采样 300 秒，出现较多文字时自动存整屏+裁剪样本
hexlite.exe --detect-ocr <图> # 用卡牌检测器找三张卡中心并 OCR 每个裁框（验证自动定位）
hexlite.exe --heroes-image <图>  # 对选人界面截图跑 5 行英雄名识别，打印胜率与命中数
hexlite.exe --aliases         # 检查 HexBox 别名表是否加载，抽查易错译名
hexlite.exe --lcu             # 读 LCU 当前阶段与选人 session（客户端在运行时才有数据）
hexlite.exe --items 22        # 某英雄的两平台出装（ResG 直接读目录，Hexdata 按需抓一次）
hexlite.exe --picker-status   # 选人浮层排障：是否管理员 / LCU 连接来源 / 当前选人会话
hexlite.exe --picker-preview  # 启动并直接用样例数据亮出选人浮层（12 秒）
```

识别失败时，程序会自动把当时的三张裁剪图、送进 OCR 的预处理图、整屏和 OCR 文本写到
`%LOCALAPPDATA%\HexLite\debug\offer\`：固定文件是最近一次现场，数字子目录保留历史现场。
该留证默认开启，可在控制台「03 设置 → 失败留证」关闭。

## 评分公式
```
base = Hexdata 综合评分（无则 50 + (全局胜率 - 0.5) × 400）

精修模型优先（src-tauri/data/matchup_model.json，575 条英雄×符文）：
  delta = 按英雄物理/魔法伤害构成加权后的双重差分
          [p_c(H,A)-p(H,A)] - [p_c(H)-p(H)]，已按 n/(n+16000) 收缩
  adj   = clamp(delta × 500, -15, +15)
  标注  = 置信度 <50% 或 |阶段 shift| > 2σ 时显示

降级到 ResG 全量数据（约 2.4 万条）：
  delta = 本英雄增量 × n/(n+16000)          ← K 收缩，抑制小样本虚高
  adj   = clamp(delta × 500, -15, +15)      （样本 < 300 只展示不打分）

score = clamp(base + adj, 0, 100)
```
标签：≥70 推荐 / 55~70 可用 / <55 别选；全局样本 < 819 局额外标「低样本」。
排序按 score 降序给出 `#1/#2/#3`，叠加层颜色同步。前端会标注「双重差分 / 收缩」和置信度，方便区分口径。

精修模型来自对 HexBox 1.1.4  shipping artifact 的静态研究（见 `竞品逆向研究报告-HexBox.md`），
`tools/convert_matchup.py` 可复现转换；运行时可用 `data/matchup_model.json` 覆盖内嵌基线。

## 分辨率为基准的坐标换算
`data/augment_presets.json` 的 1080p 基准被内联进 `config.rs`：基准原点 {720,412,480,90}，三个文本框 {462,433,260,47} / {830,433,…} / {1199,433,…}。
运行期按 `游戏客户区高度 / 1080` 等比缩放（2K 即 ×1.3333 → {616,577,347,63} 起），并优先用游戏窗口客户区原点，找不到窗口才退回显示器原点。

## 数据来源
- **ResG**（resg.top）：`cdn.resg.top/api/v1/versions/{patch}/` 公开 CDN（`versions.js` / `champions.js` / `augments.js` / `champions/{id}.js`），符文榜、英雄榜、英雄×符文统计
- **Hexdata**（hexdata.com.cn）：`/augments` 服务端渲染表格，提供综合评分（HexScore）

两站均无 Cloudflare 挑战、无验证码、robots 允许公开页访问；本软件按版本缓存、低频访问，并在叠加层标注来源。

## 叠加层对齐与防闪烁
- **水平对齐**：窗口宽度按「第一张卡中心 → 最后一张卡中心 + 一张卡宽」计算；每张卡按检测器给的**各自中心**用绝对定位摆放（不再用 `space-between`，因为卡间距并不总是相等，等分排法会让中间那张偏几像素到几十像素）。检测不到中心时退回识别框中心。
- **3 张 / 4 张都支持**：海克斯大乱斗第 4 轮起会一次给 4 张（实测检测器能稳定吐出 4 个中心）。旧版只取「等距三连」，第 4 张永远进不了 OCR；现在按「一排等距卡」挑选 3~4 张，位图、识别、浮层窗口宽度全部按下发张数自适应。
- **垂直位置**：控制台「垂直偏移」(`overlay_offset_y`) 以 1080p 为基准，2K 自动 ×1.333，想往下挪就加大。
- **刷新后识别失败**：画面确实像三选一但连续 6 次一个符文都没认出来时，会清空旧卡并在状态栏写明「识别失败，正在重试…」，避免刷新后旧结果一直挂着让人以为没反应。
- **防闪烁**：① 候选内容签名（槽位+排名+分数+轮次+英雄+出装）不变就不再推送；② 页面侧同一份内容不重绘，入场动画只在首次播放；③ 窗口几何没变就不重新 `set_position/show`；④ 判定失败要连续 8 帧（约 2 秒）才隐藏，避免一帧抖动导致 hide/show 交替。

## 自动找卡（不依赖分辨率）
本机存在 `own-card-detector.onnx`（HexBox 同款，`%LOCALAPPDATA%\HexBox\models\` 或 `%LOCALAPPDATA%\HexLite\data\`，也可用环境变量 `HEXLITE_DETECTOR` 指定）时，每帧先把游戏客户区等比缩到 512×512 跑一次 1.7MB 的小检测模型，取卡牌中心点（约 5ms，一轮 3~4 个），再按中心裁 `400×72` 交给 OCR。这样换分辨率、改 UI 缩放都不用重新调框；检测不到合规的一排卡自动退回固定坐标。控制台「自己找卡」开关对应 `use_detector`，填了自定义识别框（`custom_rects`）时会自动让位给自定义坐标。

## 选人界面英雄胜率
进入海克斯大乱斗选人界面（三选一还没出现）时，程序会 OCR 客户端左侧 5 行英雄名（客户端 UI 固定 1280×720 设计、等比居中，行距 79），用英雄目录匹配后，在每行名字右侧贴一条胜率标签：`英雄称号 + 全网胜率 + T 级`，低于 49% 的胜率标红。命中 ≥3 个英雄才认为是选人界面，避免在大厅/结算界面误显示；内容不变不重绘，同样有防闪烁。
- **识别本身不需要管理员权限**：这条路看的是客户端窗口画面（`RCLIENT`），不依赖 LCU。不过程序启动时会自检权限并自动请求管理员（见「选人浮层」），用于读更全的 LCU 选人会话；如果拒绝 UAC，画面识别仍可在普通权限下工作。国服 lockfile 是 0 字节、`LeagueClientUx` 以管理员启动时，普通权限根本读不到选人会话，所以画面识别是默认兜底；LCU 能连上时优先用 LCU 那份（含敌方与替补席）。
- **坐标对不上时**：程序会把客户端窗口截图存到 `%LOCALAPPDATA%\HexLite\debug\champ_select_client.png`（每进程最多两次），照着这张图就能校准 5 行英雄名的位置。也可先用 `hexlite.exe --heroes-image <截图>` 单独验证识别率。

## 选人浮层（Champ Select HUD）

客户端选人阶段，在客户端窗口**右侧**贴一块深色浮层（右侧放不下时退回左侧），列出**我方 5 人 + 替补席 + 对手**每个英雄的全服胜率、T 级和场次，替补席按胜率排序、最高的那条标亮。窗口高度按内容实测自适应，屏幕装不下时先收紧行距再裁高，不会切掉后面的行。数据全部来自本地 `catalog.json`（ResG 大乱斗口径），不额外联网。

- **数据来源**：LCU 只读接口 `/lol-champ-select/v1/session`（`myTeam` / `theirTeam` / `benchChampions` / `localPlayerCellId`），700ms 轮询，只在 `phase == ChampSelect` 时显示，出选人就自动收起。
- **不进选人也能看**：控制台「02 手活 → 选人浮层」点一下即用样例数据亮 12 秒；或 `hexlite.exe --picker-preview` 启动即预览。
- **权限门槛与自动提权**：国服/WeGame 客户端把 `lockfile` 写成 0 字节，且 `LeagueClientUx.exe` 以管理员启动，普通权限读不到它的命令行。程序按 `lockfile → 进程命令行（PEB）→ PowerShell` 三路找连接。**GUI 启动时自检：普通权限会弹 UAC 请求提权，拉起管理员实例后当前实例退出**（提权实例带 `--elevated` 标记，不会反复弹窗）。如果点了「否」，程序仍以普通权限运行，控制台会显示原因并出现「以管理员重启」按钮，点它可重试。命令行子命令（如 `--picker-status`）不触发提权。想完全不弹 UAC，可右键 exe → 属性 → 兼容性 → 勾选「以管理员身份运行此程序」。
- **排障**：`hexlite.exe --picker-status` 打印是否管理员、连接来源、当前阶段与选人会话内容，不启动界面；启动提权结果记在 `%LOCALAPPDATA%\HexLite\startup_elevate.log`。


## 名册页：每个英雄的双信源胜率
控制台 03 ROSTER 每一行给三个数：**ResG 全局胜率 / HexBox 胜率 / HexBox 出场率**，外加场次（万为单位）。

- **信源切换**：`两源 / ResG / HexBox`。选单信源时另一列淡化（仍在，方便对照），排序键也自动切到该信源。
- **点表头排序**：ResG / HEX / 出场 / 场次，四个键都按降序；当前键带 ▾ 标记。
- **数据来源**：ResG 取 `catalog.json` 的 `champions[].wr`；HexBox 取竞品随附的 `champions.json`（`win_rate` / `pick_rate` / `games`），已由 `tools/convert_hexbox_local.py` 转成 `src-tauri/data/hexbox_local.json` 内嵌，装了竞品时优先读它安装目录里的同名文件（可能有更新）。
- **两源口径**：同一模式的不同样本。实测 173 个英雄按中文名 100% 对上，胜率差均值 0.16pp、最大 ±3.8pp —— 所以并排看的是「交叉验证」，不是谁替代谁。

## HexBox 数据查询（05B HERO LOOKUP）
选一个英雄，把 **ResG 出装**和 **HexBox 数据**并列摆出来：

- **出装对照**：按装备名合并成一行，左列 ResG 胜率、右列 HexBox 胜率，各自带场次。同一件装备两边都能看到差异，而不是两源各排一张表。
- **右侧天命局**：竞品 `destiny.json` 的口径 —— 拿到天命符文 3081 之后该英雄的胜率、分阶段（第 1/2 轮）胜率、天命武器推荐，以及 HexBox 的公式出装（出门 / 核心）。
- **控制**：`两源 / ResG / HexBox` 信源切换、场次门槛（300+/1500+/6000+）、装备名搜索、按场次或按胜率排序、`刷新 HexBox 数据`。
- **数据获取**：只访问公开端点 `https://box.hexdata.com.cn/v1/web/hexdata/destiny.json`（实测 200 可匿名读）。竞品的 `/api/hexdata/*`、`/data/hero-augment-items` 等需要授权或明确拒绝自动化访问，本项目不碰。
- **离线可用**：拉到的数据缓存为 `hexbox_destiny.json`；没有缓存时回退到内置快照 `src-tauri/data/destiny_snapshot.json`，所以首装、断网都能查，只是数据停在快照的 patch。

## 推荐出装（两个平台 + 成品路线）
按当前英雄给两组出装，控制台 05 PICK 卡和叠加层底部都会显示：

- **ResG**：英雄详情里的出装表，过滤「样本 ≥ 2000 局」后按胜率排，取前 **6 件**，每件附 **胜率影响**（这件装备的对局胜率 − 本英雄整体胜率，保留一位小数，比平均高的标红、低的标绿 —— 和 ResG 站上的配色一致）。
- **Hexdata**：英雄页「装备」表，按 HexScore（已做样本收缩）排序取前 **5 件**，附胜率与局数。
- **成品路线**：ResG 的 `combos` 五件套里，样本 ≥50 局、胜率最高的一条，按顺序列出五件装备 + 该组合的胜率/局数/出场率。ResG 的组合只到五件，所以这里最多五件。
- **控制台 05 PICK 第5件**：每条五件套排一行**装备图标**（按购买顺序，随包内置 `ui/icons/items/{id}.png`，缺图回退 ddragon），图标下一行是中文名小字；右侧是组合胜率 + 胜负差（固定列宽，纵向对齐）+ 选用率/局数。`hero_detail` 的 `combos`/`order` 因此还会带一个 `ids` 数组。

装备名来自 Riot Data Dragon 的 `zh_CN/item.json`（item id → 中文名），只在第一次抓取时下载并缓存成 `ddragon_item_names.json`。

两个平台的统计口径不同，看数字时要一起看样本：ResG 是「出了这件装备的对局胜率」，量级通常和英雄整体胜率接近；Hexdata 是它自己的收缩评分口径，冷门装备会因为样本小而出现 60%~70% 的虚高胜率，所以那行特意标了局数。

Hexdata 站方对批量请求会 **429 限流**，所以出装是**按需抓**（当前英雄第一次出现时抓 1 页并缓存到 `hexdata_items_{patch}_{hero}.json`），不在 `--fetch` 里批量拉 173 个英雄。

## 游戏内右上角出装窗

对局中会在游戏客户区**右上角**贴一块独立小窗（`420×250`，按分辨率等比缩放，鼠标穿透、不抢焦点），内容是 ResG「第 5 件」那张表：五件套组合按胜率排前 4 条，每条给出

```
01  49.79%  +4.4   1.19% · 3800 局
帝国指令 → 残疫 → 视界专注 → 蜕生 → 灭世者的死亡之帽
```

- 胜率后面那个差值 = 该组合胜率 − 本英雄整体胜率，**正的红、负的绿**（和站上配色一致）；右侧是选用率与场次。
- 只在**真的在对局里**才显示：实时客户端数据接口（`127.0.0.1:2999`）认出了英雄，或 LCU 明确处于 `GameInProgress`。手选英雄只影响控制台，不会在桌面上浮窗。
- 关掉叠加层（Shift+F7）时，这块也一起收。
- **位置固定，不再接受拖动**：窗口只看不点（鼠标穿透），显示坐标取 `settings.json` 的 `gear_pinned` / `gear_pos_x` / `gear_pos_y`（上次拖到的落点），没有就贴右上角；之后游戏窗口移动、分辨率变化都不会改变它。控制台设置区「恢复默认位置」可清掉固定坐标。

## 对局内识别当前英雄

进了对局之后 LCU session 里未必还留着英雄，所以优先走游戏的**实时客户端数据接口**（`http://127.0.0.1:2999/liveclientdata/activeplayer`，无需鉴权）：

1. 取 `championName`（英文，如 `Ashe`）；
2. 用英雄目录的 `alias` 反查英雄 id（大小写、空格、标点都能容错）；
3. 拿到英雄后，叠加层照常给本英雄联动胜率，出装窗给五件套。

LCU session 作为兜底，两者都拿不到就按「未识别」处理。单独验证：

```
hexlite.exe --live     # 打印实时接口给的英雄名和匹配到的英雄 id / 称号 / T 级
```


## 数据展示（叠加层每张卡四行）
1. 排名角标 + 符文名 + 稀有度
2. 综合评分 + 标签（推荐/可用/别选）
3. **全局胜率**（ResG 全局样本）+ Hex 分（Hexdata）
4. **本英雄胜率 · 联动增量（pt）· 本英雄样本**（ResG 英雄×符文）；样本 ≥300 局才参与加分，不足只展示不参与

## 识别框微调（现场纠偏）
控制台「识别框微调」可以输入水平/垂直像素偏移，点「按偏移调整并保存」即可整体平移三个识别框（写入 `settings.json` 的 `custom_rects`），「恢复预设」回到按游戏客户区等比换算的默认框。当前生效的三个框会以 `x,y,宽×高` 展示，方便对照 `--capture` 存下来的截图。

## 触发判定（避免战斗中被误触发）
每一帧只截三个小框，先做轻量统计，满足以下条件才启动 OCR：
- 至少 2 个框里存在「亮金色文字」像素（V≥150、R≥G、R-B≥30、G-B≥12，占比 0.2%~50%）；
- 且画面有足够梯度（std > 8）。

OCR 之后还要过**多帧确认**（对标竞品 `average_confidence` + `CATALOGUE_CONFIRM_MIN_CONFIDENCE`）：同一槽位认到同一符文至少 2 帧、多帧平均置信度过 62%、且至少 2 个槽位确认才显示叠加层。动画期只认到半个名字、单帧误读都会被挡掉；确认后偶发漏检 3 帧内沿用旧值，不会闪。门槛可在控制台「确认门槛 / 连续帧数」调整，日志里的 `累计确认 2/3（最弱 88%，门槛 62% / 2 帧）` 就是这条判定。

## 排障
- 叠加层不出现：先看 `%LOCALAPPDATA%\HexLite\hexlite.log`，日志会记录 `未通过三选一判定` 时三个框的 mean/std/gold、`识别完成 … 命中 n/3`、`叠加层显示 …`、`[ui] render n 项`，能直接判断是坐标偏了、画面判定没过，还是 OCR 认错。
- 坐标整体偏了：用「识别框微调」平移，或用 `--capture` 看 `debug\` 里存下来的裁剪图是否框住了符文名。
- 测试/调试前先 `Stop-Process -Name hexlite -Force`，同名实例会被单实例互斥体拦住（`Local\HexLite_SingleInstance_v1`），残留进程会画出旧的叠加层。

## 自动更新
客户端只认一份清单（默认指 GitHub Release 的固定别名，可在控制台「更新源」改成自建地址）：

```text
GET latest.json  →  版本比当前新？
  → 下载 zip（存成 URL 里的原文件名）
  → sha256 对得上？
  → minisign 验签（公钥内嵌在二进制里，key id 必须一致）
  → 解包到 %LOCALAPPDATA%\HexLite\update\<版本>\staging
  → 写 apply-<版本>-<pid>.cmd，本进程退出，脚本覆盖文件后把程序拉起来
```

- 验签在**解包之前**：验不过，一个文件都不会落地。
- 覆盖用 `robocopy /E /IS`：不删包里没有的文件，用户自己的东西不动；覆盖前备份 exe，失败回滚。
- 下次启动会比对 `pending.json` 里的版本，日志里直接写「更新完成 vX」或「更新没生效」。

发版（首次先建密钥，私钥别提交）：

```powershell
cd src-tauri
cargo run --example minisign_tool -- keygen --out ..\.keys   # 生成 .keys/updater.key + .pub
# 把 .pub 内容贴到 src-tauri\keys\updater.pub，再重新 build
cd ..
.\build.ps1 -Release            # 出 dist\HexLite_<版本>_x64.zip + .minisig + latest.json
.\build.ps1 -Release -Publish   # 顺手 gh release create（latest.json 一起传）
```

自测整条链路（本地起 HTTP 服务，不联网）：

```powershell
cd src-tauri
cargo run --example update_selftest   # 8 项：正常/篡改/错钥/无签名/同版本/换文件
```

打完包想验真货（用内嵌公钥验 `dist\` 里那份 zip 和清单）：

```powershell
cargo run --example update_selftest -- --dir ..\dist
```

## 数据热更新（不用重装）

海克斯名单和胜率统计走另一条轻量通道，和上面的 exe 更新互不干扰：

```text
GET data-release/manifest.json（仓库 raw 直链，push 即生效）
  → 比对 data\.catalog-version
  → 下载 catalog.json 到 data\_data_incoming\
  → 校验 sha256（纯 JSON，不执行代码，不需要 minisign）
  → 原子替换（旧文件挪 .bak，失败回滚）→ 写版本标记
```

启动时静默检查，失败只记日志、继续用本地数据。因为目录在启动时已加载进内存，**替换后下次启动生效**；控制台也提供 `data_update_check` 手动触发。设置 `HEXLITE_DATA_MANIFEST` 可指向自建清单。

维护数据（每次版本更新后跑一遍）：

```powershell
python tools\sync_augments.py      # 从 LCU 资源拉官方 ARAM 名单 → src-tauri\data\aram_official.json
# 用 HexLite 的 --fetch 重抓 ResG / HexData 统计，覆盖 %LOCALAPPDATA%\HexLite\data\catalog.json
python tools\pack_data.py          # 剔掉旧版占位条目 → data-release\manifest.json + catalog.json
git add data-release && git commit && git push   # push 完客户端下次启动就拿到
```

补充：官方 `cherry-augments.json` 里 `ARAM_` 条目的 `id` 与统计站 id 是同一套，所以两边按 id 对齐；统计站还没命名的海克斯用官方名补上，识别与推荐都能覆盖。

## 合规
仅做屏幕截图识别与 Riot 官方开放的 LCU 只读接口（lockfile 鉴权读 `/lol-gameflow/v1/session`）；不注入进程、不读写游戏内存、不模拟点击、不修改游戏文件。
