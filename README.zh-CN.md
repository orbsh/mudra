# mudra — 全键盘的浏览器模式：信息流精炼

> **语言**: 中文（`README.md` 的译本）· [English](README.md)
>
> 对多数人来说，浏览器是**信息的主要流入途径**。`mudra` 不止是用键盘驱动浏览器——它把浏览器入口变成一条
> **信息流管道**：**捕获 → 属性化 → 精炼 → 消费**。
>
> **怎么读这份文件**：下面的「理念：几条前提」说 mudra 建在什么之上、由此推出什么；之后才是实现面——命令、存储布局、CDP 映射、协议形状、状态台账。长文「为什么」（定位、硬约束、选型、层边界、被否决的路）在 `https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode.md`（中文主文档，英文版 `https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode-en.md`）。通用 tag 森林模型见 `https://github.com/orbsh/wiki/blob/main/tag-forest.md`。

通过 **CDP** 从外部驱动 **`chromium --app`** 窗口，底层是内嵌的 **okm/fjall KV 存储**，跑在平铺 WM（`niri`）下，全程键盘。页面按 **tag 森林**组织（多轴，取代 session），并带重要 / 紧急评分——浏览器因此先替你分拣，而不只是显示网页。

## 理念：几条前提

mudra 不是「键位更好的浏览器」。它按另一组前提造出来——一个人手里同时有多少页、「持有」是什么意思——本节以下的全部内容都是这些前提的推论。两处论证全文在 `docs/ADR-ingestion-first.md` 与 `docs/ADR-no-favorites.md`，这里是简写。

### 瓶颈从阅读移到了保存

浏览器假设一个人同时只有个位数的页面、一页一页慢慢读；这个假设写在每一处设计里：标签条给每页一条屏幕宽度、每页一个常驻 renderer 进程、没有「没人在看时仍然存在」的页面。在读者是瓶颈的年代这是对的。现在不是了——信息源、频道、agent 与批处理产出的文本比人的消费速度高几个数量级。人对这股流入做的不是「读」，而是「存」；而一个为每张要存的页收一个进程的设计存不下任何东西。由此有两处失败，症状相同、问题不同：内存（N 页 × 一个 renderer）与导航（标签条是有空间、无排序的索引，过十来行就退化成滚动，且程序无法遍历）。

### 页面先是行，后是窗口

打开一页先写存储里的一行，再开窗口。页面列表是第一对象，窗口只是看它的方式之一。一行是 url、标题、两个评分半字节、几个标记与时间戳——一万行是一个存储，一万个窗口是一台死机器。所以「能留多少」由磁盘而非内存给出上限，窗口按需开、随手关。

### 关闭是常态，删除是例外

`closed_at` 与 `deleted_at` 分开两列是有意的。关闭留下 id、标题、截图、标记与 tag；重开把同一行按同一 id 接回来。一个读者会越用越大的存储，不能让「删除」成为整理手段。

### 链接可以只落成一行，一个窗口都没有

`/collect`——以及单独一个 `mudra <url>`（`xdg-open` 经 `$BROWSER` 调的就是这个形状）——立刻写行，标题与截图在后台补：借该上下文运行中浏览器的一个标签页（随即关掉），或在该 profile 没有实例时用一个无头浏览器。这是这条前提最锋利的形态：读者要的是「存下这个链接」，不是离开手上正在读的东西。

### 每行都带一张图

`~/.local/share/mudra/thumbs/<page id>.webp`，daemon 为每个活动页面写一份。存下的页面必须不打开也能认出来，否则几千行的列表只是一排 favicon。

### 列表是查询，不是布局

标签条的替代品是存储上的一次排序过滤视图：最近打开、行上带的两个评分半字节（`importance`、`urgency`）、行上没有的维度由 tag 的 rank 轴承担、`read` / `done_at` / `pin_at` 三个标记，以及作为过滤器的 tag 树。它能扩，是因为「屏幕上有多少行」是渲染预算，不是存储的属性。pin 住的行记录被冻结——读者已经对它下过判断的页面，不该被之后每一次访问重写。

### 机器能遍历列表

列表是接口，不是接口的画像。`/ai_pending` 与 `/ai_note` 是给 daemon 之外的模型用的批量面；hook 在页面事件上触发；导出按规则把留存页写出去。标签条没有这类面——它只供观看。

### 两棵树，两种问题

tag 成树回答「这是什么」；页面行经 `parent_id` 成树回答「它从哪来」。留下的页面既有主题也有来历，一棵树扛不了两件事。

### 没有收藏夹

归属不是一个比特。人说「收藏这页」时，指的是 mudra 已经用 tag 树维护的那个空间里的一根轴，或几根轴的组合——重要 ★、质量 ♥、紧急 🔥。比特是这个空间在一维上的投影，粒度必然过粗：三根轴各五档，是轴能分辨的 125 种状态，比特把它们通通叫「已保存」——并且丢掉了「为什么」，而那正是后来的读者唯一需要的东西。「随时再读一遍」与「本周内要办」在收藏夹里穿同一件衣服，收藏夹分不出该回答哪一个。所以没有星标、没有收藏集合、没有第二个「重要」概念：真正新的维度长成一根新的 rank 轴——一套词汇，靠加树扩展。文件夹唯一独有的东西是手排顺序，那是 rank 与时间上的一种视图，不是存储状态。

### 阅读辅助回应的是被量出来的损失

阅读面上的每一件东西都因为量到了某样损失才存在，不是因为功能清单还有空位。翻页保留上一屏的 20% 并在旧边界画一条带：整屏替换会丢掉「我读到哪」，而五分之一屏足够认出上一屏的最后一行。hint 画在链接所在的位置，不另开 picker。脚本写的简报是**临时控制台**——要的时候产出、用一次就散、永不进索引；留下的是 `m` 导出的 markdown，文件名就是页面 id，`M` 回到它来的那一页。

### 浏览器自身的 chrome 不是权威

每一次生命周期操作都经过 daemon，扩展不能自己开标签页：野生的标签页是一行没人写过的记录。浏览器的 chrome 既不是事实源也不是管理面——在 `--app` 窗口里它根本不存在。管理面是控制台，窗口是查看器。

### 运行中改不了的，不进控制台

运行中的浏览器能被告知的键存在 store 里，在控制台里按段编辑，并作为一次推送到达每个打开的窗口。决定一次启动的键——代理、搜索引擎、提取规则、扩展、server——写在 `config.kdl` 里，改完要重启。两者混在一起，设置页就会长出「拨了也没用」的开关。

### 一份实现，不是两份

控制面一种语言（Rust），tag 森林一份实现（panel 的 wasm 与扩展渲染的 HTML 共用），每个存储客户端一种线协议。哪里的第二份实现看起来更便宜，就去把单源那条路找出来，哪怕要多一个构建步骤：同一行为的两份拷贝会按作者数量成正比地漂移，而且再也合不回来。

### 任何假设「数量小」的都不行

每个新动词都要回答一句「一万行还成立吗」。按页循环的写是重新设计，不是优化；标签条那些按页的设施——favicon 行、每项一个关闭按钮、「最近 N 个」状态、按页现造菜单——正是随之而死的那类形状。

**状态**：全栈 Rust——`mudra`（CLI）/ `mudrad`（daemon）+ okm/fjall 存储 + leptos wasm 控制台；Python 树已删除（2026-09-29）。核心（拉起 / 实时 CDP 同步 / 导航 / niri 窗口映射与移动 / 代理与扩展 / 列宽记忆）可用。**tag 森林**与 **wasm 控制台**（`mudra ui`）是管理面，所有生命周期操作都走 `mudrad` 控制 API。**扩展面**已落地：生命周期落进只追加的事件日志，子进程扩展经 stdio 按 Induction 契约被托管——按需起、空闲窗口后自退，不在开机就把进程摆好；声明了 `mudra:before_navigate` 的 guest 在导航前拿到判决（allow / deny / redirect），预算内失败放行；事件可以带回答回到触发方（`mudra:fill_password`：地址栏的 `b` 让 guest 经 `rbw` 取 Bitwarden 密码）；页面侧**钩子**（ns 9）承载"JS 作为数据"。已验证 / 待验证台账见文末 *Status & known issues*。

**前提**：需要一个既有精细 IPC、又有无上限 workspace 的 WM——只有 niri 两条都满足；论证在 wiki 文档里，不在这里。

---

## 快速开始

```bash
mudrad run                        # daemon：控制 API + WS 推送 + Target→store 同步
mudra open https://example.com    # 在当前上下文打开一页（实例不在则拉起）
mudra add https://example.com     # 同一实例里再加一页
mudra ctx work                    # 切换上下文（situation 叶）
mudra ls                          # 各上下文页数
mudra ui                          # web 控制台
```

每个动词都是守护进程 WebSocket（`ws://127.0.0.1:9300`）上的一次请求——控制台自己也连这条；daemon 是唯一拉起 / 关停窗口并写存储的进程。`http://127.0.0.1:8899` 留给扩展的 service worker 与 `curl`。

## 命令

| 命令 | 作用 |
|---|---|
| `mudra open <url> [--ctx LEAF] [--background]` | 在某个上下文打开页面（实例不在则拉起）。`--background` 是动词另一半的含义：不开窗口，把链接作为关闭态的行收进来，标题与图片在后台取 —— 与 `collect` 同一件事，只是写在调用方本来就说"打开"的地方（`scripts/mudra-open.py` 调的就是它） |
| `mudra collect <url> [--ctx LEAF]` | 收进列表、不开窗口：行立刻出现，标题与图片由一个无头浏览器在该上下文的 profile 上取；若窗口正占着这个 profile，则用它的 reflink 副本（profile 单属一个浏览器，而副本只花元数据）。绝不在读者正看着的浏览器里开标签页：app 模式下 Chromium 会给新 target 一个自己的窗口（实测 `/json/new` 让窗口数 5→6），那正是后台打开必须不唤起的窗口 |
| `mudra add <url> [--ctx LEAF]` | 往该上下文运行中的实例再加一页 |
| `mudra close [query] [--ctx LEAF]` | 关掉整个上下文实例，或按 url 过滤关单页 |
| `mudra ctx [LEAF]` | 显示 / 切换当前上下文（situation 叶） |
| `mudra ls [LEAF] [-f FILTER]` | 各上下文页数 / 某上下文的页列表（url·title 过滤） |
| `mudra targets <ctx>` | 列活动 page target（CDP） |
| `mudra focus <query> [--ctx LEAF]` | 对指称文本排名召回，取该上下文第一个活页命中 |
| `mudra goto <url>` / `back` / `forward` / `reload` `[--ctx LEAF]` | 导航 |
| `mudra page move-here\|swap\|close <url> [--ctx]` | 对选中页做页级动作 |
| `mudra move <ctx> <workspace>` | 把该上下文的窗口移到某 workspace（niri） |
| `mudra vault` / `bw` `[--ctx LEAF]` | 把密码管理器扩展的 action popup 开成窗口——`--app` 窗口没有工具栏，这是唯一入口（目录 `<data>/extensions/<name>`，id 从 profile 里读） |
| `mudra conf <ctx> [--ext <csv>]` | 按上下文设置扩展清单（下次 open/add 生效）；代理不是按上下文的——它在 config.kdl 的 `browser { proxy … }` |
| `mudra col [remember\|show] [site]` | 列宽记忆（niri） |
| `mudra tag init\|add\|remove [tag_id] [page_id]` | tag 森林种子 / 页指派（省略 `page_id` = 聚焦页） |
| `mudra hook set\|ls\|rm <name> [--code\|--file] [--matches] [--enable\|--disable]` | 页面侧钩子（ns 9） |
| `mudra sort mru\|mtime\|rating` | 控制台排序偏好（state 槽） |
| `mudra dev [on\|off]` | 扩展开发模式（拉起前清 chromium 扩展缓存） |
| `mudra ui` | 打开 web 控制台（聚焦既有窗口或新开） |

`mudrad` 不是子命令：`mudrad run` 作为 systemd user 服务常驻。

## 数据模型 — fjall 上的 okm collection

单一存储在 `~/.local/share/mudra/store`（developMode 下 `~/.local/share/mudra` 是仓库 symlink，wrapper 解析 `target/{release,debug}`）。完整布局契约与验收标准见 **`docs/SCHEMA.md`**（中文版 `docs/SCHEMA.zh-CN.md`）。

| ns | collection | key → payload |
|---|---|---|
| 1 | Tag | `id: u32` → `parent_id`（i32，`-1` = 根哨兵）、`name`、`alias`、标志 `isolated`/`required`/`hidden`/`deleted`、`rank`、`note`；访问法 `by_parent`、`by_name`（函数索引） |
| 2 | Page | `id: u64` → `instance_id`、`target_id`（CDP 字符串）、`url`、`title`、`position`、`opened_at`、`closed_at`、`deleted_at`、`parent_id`（开它的页）；访问法 `by_instance`、`by_parent`、`by_target`；指称文本**不设索引** |
| — | page_tag | junction，自己不占 ns：一条边落在 Page ns 2，另一条落在 Tag ns 1 |
| 3 | *退役* | 永久空洞——槽位不复用 |
| 4 | Instance | `id: u32` → `profile`（situation 叶）、`port`、`pid`、`running`、`extensions`；访问法 `by_profile`。`proxy` 列只记录窗口当时用什么代理拉起，永不被读回（代理见 config.kdl 的 `browser { proxy … }`） |
| 5 | SiteWidth | 站点 → 列宽比例（0–1） |
| 6 | State | 定长槽位：`current_context`、`sort`、`dev_mode`，以及 `tag_id` / `page_id` / `instance_id` 三个计数器 |
| 7 | History | 地址访问记录，`by_url` 函数索引；由 `/open`、`/add` 经 `history_bump` 写入；**不 bump epoch** |
| 8 | Event | 只追加日志（`page_open` / `page_close` / `tag_set`）；`POST /events {cursor,limit}` 或 `{tail:N}`；响应一律带回 `head`；checkpoint 归消费方；不 bump epoch |
| 9 | Hook | `name`、`matches`（逗号分隔 URL 子串，空 = 所有页）、`code`、`enabled`、`updated_at`；按 name 幂等 upsert（缺省字段保留原值）；不 bump epoch |

- **迁移策略（原型阶段）**：schema 变更 = 删库重建——停 daemon、`rm -rf ~/.local/share/mudra/store`、起、`POST /tag_seed`。不写迁移代码。
- **槽位纪律**：槽位即声明序（okm ADR-0005）。删掉的索引留下无人读取的死字节——旧 store 照常可用、无需重建——该位置以后不得直接声明新索引，除非把旧索引保留为 `deprecated`。
- **单写者**：fjall 的文件锁让第二个写者根本无法打开存储，所以竞态不需要 DB 层唯一约束。
- **tag 种子**（`POST /tag_seed`，幂等）：`situation`（inbox/work/personal/privacy——四叶都 isolated，inbox 必选）、`importance`/`urgency`/`quality`（各 ☆..☆☆☆☆☆ 五级，`rank` 排星序）、`state`（to-read/reading/distilled/archived）、`topic`。

## 控制 API 与 daemon

- `mudrad` 为每个运行中的实例持一条 CDP WebSocket，订阅 Target 事件、写存储、转发控制命令、拉起与停掉实例。单例（flock）。
- systemd user 服务挂在 `graphical-session.target`，启动脚本带 Wayland env 闸门。
- 拉起的实例带 `PDEATHSIG`：daemon 死掉不会留下孤儿浏览器。
- 控制台的数据来自同一 API 的 shaped reads（`/forest`、`/ctx_pages`、`/events`、`/hook_list`）；WebSocket 每个写突发推一帧**增量**——这一批碰到的行——面板按 id 打补丁（`docs/WS-SYNC.md`、`docs/ADR-console-delta-push.md`）。全量拉只发生在启动、重连、以及广播落后时。
- **epoch 纪律**：写操作报告"是否有实际变化"，只有变了才 bump epoch。epoch 只给帧定序，不再表示"去重读"。
- 拉起参数：`chromium --app=<url> --remote-debugging-port=<动态端口> --user-data-dir=<profile> --no-first-run`，外加 config.kdl 声明 `browser { proxy … }` 时的 `--proxy-server=<url>`（所有上下文共用一个值——选哪条后端是 sing-box 的事，不在这里再长一套规则）与实例行里的 `--load-extension=<dir1>,<dir2>`。默认扩展是仓内 `frontend/`。同一组基础参数里还有 `--disable-features=Translate,TranslateUI`：翻译提示是浏览器对页面语言的自作主张，它正好落在"读者决定要读"的那一刻、压在正文上方，而页面自己没有关掉它的手段。

## 页面、窗口与 CDP

- **Target**：`Target.createTarget` 开页、`Page.close` 关页、`Target.activateTarget` 聚焦；`Target.getTargets` 列所有 target（url/title/type），因此按页精确控制对错误页同样成立。
- **导航**：`Page.navigate`、`Page.reload`、`Page.getNavigationHistory`、`Page.navigateToHistoryEntry`——统一走 `/nav` 一个动词。
- **实时同步**：`targetCreated` / `targetInfoChanged` → upsert page（新页、导航）；`targetDestroyed` → 置 `closed_at`。
- **标题靠轮询，不靠推送**：chromium 对 `document.title` 变化不发 `targetInfoChanged`（2026-12-04 实测：用 `Runtime.evaluate` 改标题，一个事件都没有），所以每个 watcher 每 3 秒重读一次调试端口的 `/json`，把 url/title 差异折进行里而不发页面事件（`refresh_targets`，只有真变化才 bump epoch）。活页上改标题，一次 tick 内落库。没有这一步，行会一直保留 target 创建时的标题——页面还没加载完时那是 chromium 的默认标题，也就是去掉 scheme 的 URL，于是控制台在标题的位置显示了链接，直到别的什么事件把行重写一遍。
- **实例停了就没有开着的页**：`close_pages_of_instance` 在 teardown 和调度器 2 秒扫描里都会跑——"running" 正是控制台画成活页的依据，而 daemon 停着时死掉的浏览器会留下永远显示为开着的行。
- **新窗口拦截（级联）**：`--app` 里 `_blank` / `window.open` 仍会开出 chrome 默认窗口，所以 `mudrad` 注入脚本（改写 `window.open`、捕获 `a[target=_blank]` → Image beacon → 本地 `/open` → 新的 `--app`）。**每个新 page target 出现时都要注入**（`Target.targetCreated` → `Page.addScriptToEvaluateOnNewDocument`）；否则 mudrad 自己开出的窗口没带脚本，它里面再点 `_blank` 又退回 chrome 默认。
- **窗口 ↔ 实例映射**：拉起时即记录（地址、pid、窗口 id）——CDP target 归属对齐到 niri 窗口 id，从不看窗口标题。
- **关闭语义**：mudra 主动关 → 从归档删除（不留痕）；WM 关窗或崩溃 → 保留该行、只标 `closed_at`。三个关闭出口（`close_target` / `close_page` / `mark_down`）都发 `page_close`——实例尸体不会产生 `targetDestroyed`，teardown 必须补发。
- **事件日志规则**：daemon 启动时的 baseline 重放不算页面事件（重启不是打开）；Refresh 分支只在 url 实际变化时发 `page_open`——只有 title 变化是元数据，不是事件。

## 窗口管理接缝

窗口管理（抬升、移到 workspace、记住宽度）走 `wm.rs`，用中性词汇：一个窗口就是 id + pid + 标题 + 所在 workspace + 宽度，不关心合成器怎么叫它们。**目前只有 niri 一个后端**，启动时探测（`NIRI_SOCKET`，否则扫 `/run/user/*/niri*.sock`）；探测不到时每个窗口动词都用人话回答，daemon 其余部分不受影响——spawn、CDP、扩展面、store 从不问 WM 任何事，所以 Hyprland 上今天就能浏览，只是没有那几个窗口动词。

做不到的事是**能力**，不是错误：没有列就没有宽度可记，`/col remember` 会直接这么说，而不是在一个根本不存在的 CLI 里失败。Hyprland（它的卷轴模式才能让一页一窗这个形态站得住）刻意没接；接缝就是它插进来的地方。

## 操作系统接缝

再下一层是 `os.rs`，同一个形状：一个 trait 收住真正因 OS 而异的东西——启动一个随 daemon 死的子进程（`PR_SET_PDEATHSIG`）、分辨僵尸与活进程（Windows 根本没有僵尸）、读进程命令行、按 pid 终止、拿单实例锁（`flock` vs `LockFileEx`）、数据与配置目录、浏览器可执行文件、停机信号（SIGTERM vs 关控制台）。**只有 Linux 一个实现**；其余平台由 `Unsupported` 用人话回答，daemon 照样能起来。

接缝之上不再出现任何系统调用名：`spawn::pid_alive`、`spawn::cmdline_has`、`daemon::acquire_lock`、`config::user_config_path` 现在都是薄委托，所以加一个 `windows` 模块不用改任何调用点。它需要：Job Object + `KILL_ON_JOB_CLOSE` 代替死亡信号、`TerminateProcess`、基于句柄的存活判断、WMI 读命令行、`LockFileEx`、`%LOCALAPPDATA%`/`%APPDATA%`、`chrome.exe` 发现——外加一条**不归这层管**的浏览器侧前提：品牌版 Chrome 已废弃 `--load-extension`，键位扩展在那儿要用 Chromium 或 Edge。

## 实例、隔离与 workspace

- 每个 isolated tag 维度一个实例（独立 profile / cookie / cache / 进程）。默认不跑；`mudra open` 才拉起。可并发多个。
- 每个 isolated tag 绑定一个 niri workspace（`web:<tag>`）。`mudra open` = 聚焦该 workspace + 拉起实例 + 重建它的页。
- 窗口按映射进 workspace，不按标题：打开时 `niri msg action focus-workspace <name>`，加上记录的窗口 id。
- 不同实例的窗口可以摆在同一 workspace；`mudra move <ctx> <workspace>` 遍历该实例的窗口并发 `niri msg action move-window-to-workspace`。移动即"分开"的手段。
- **资源模型**：process-per-page，所以一个实例里 N 个 `--app` 窗口的成本等于 N 个标签；独立实例则各付一个 browser 进程 + cache。实例数 = 隔离维度数，绝不是页面数。

## 列宽记忆（Win+R）

- niri 的列宽**就是**输出宽度比例；`preset-column-widths` 的档位是 1/3、1/2、2/3、1（`switch-preset-column-width`，Mod+R）。
- 读取（2026-08 核实）：`niri msg -j windows` 顶层没有宽度字段；聚焦窗口的嵌套 `layout.tile_size[0]` 就是列宽——除以 `focused-output.logical.width`。
- 设置（已核实）：`set-column-width <N%>` 收百分比（或 `-N` 像素）；分数形式 `1/2` 报错。恢复时把存下的比例 snap 到最近档位，按整数百分比发射。
- 捕获：Win+R 读聚焦窗的列宽比例 + 聚焦页的域名，snap 后按站点写入；打开该域名时恢复。

## 键盘：一条地址行、两个打开动词、一个关闭

- **地址栏就是命令行**（2026-10-22，三轮裁决）。`o` / `O` 只是把 `open ` / `new ` 打进同一行。出现空格后候选换成*活页（仅 console 角色）+ 打开历史*；Tab 在多候选间移选中，唯一候选补全到行里。**没有第二层 picker**——两种情形都只有一次回车，`:open ` 之后也没有死键（空行 Backspace 退出命令模式）。
- **回车是什么意思，按 Chrome 的规则，而且由第一行决定**（2026-12-02）。命令条每次按键都把高亮重置到第 0 行，所以 `items[0]` 就是判决。这一行是你敲进去的文本——像地址（有 scheme，或单 token 且是主机名：带点、`localhost`、IPv4、显式 `:port`）就 `open`，否则 `search`——只有当某条历史行的 URL **以你敲的字符开头**时，它才排在上面。改之前不管你敲什么，回车都打开排名第一的历史命中；现在的规则是"第一行就是你敲的东西，除非有某行以它开头"。搜索模板是 config.kdl 的 `browser { search "…{q}…" }`（默认 Google），`{q}` 过 `encodeURIComponent`；这是唯一的旋钮——"地址还是查询"的判据不可配。
- **两个动词**：`open` 就地导航（`location.href`；hint 的 `s` 与 picker 的 Enter 用它），`new` 另开一个 `--app` 页窗口（hint 的 `S`，即 mudrad 的 `/open`）。控制台页永不就地导航——一律 `new`。
- **地址归一化仍然只有一处**（`spawn::normalize_url`）：缺 scheme 补 `https://`；单标签裸词补 `.com`（`bing` → `bing.com`），而 `localhost`、带端口的 host、带 userinfo 或带点的 host 原样保留。地址行不再需要这层猜——它自己把文本解析成地址或搜索（见上）再交给 daemon；其余调用方（CLI、hint）仍走它，所以裸词不会是死域名 `https://bing`。
- **`z` / `:q`** 关掉"说这句话的那个页"：service worker 直接 `chrome.tabs.remove(sender.tab.id)`，**不走** mudrad 的 `/close_page`（它按 url/title 子串匹配，会认错页）。控制台也能 `:q`——它只是另一个标签。daemon 侧不需要配合：watcher 收到 `Target.targetDestroyed` 就把该行标 `closed_at`。
- **默认布局是为左手单手操作排的**（2026-12-04）。阅读时要做的事全落在左手这一小块：移动（`e`/`E` 上半页/整页、`d`/`D` 下半页/整页，整页下另有拇指位的 `SPC`）、历史（`w`/`r`）、hints（`s`/`S`）、重载（`f`）、地址栏（`a`/`A`，别名 `o`/`O`）。右手可以一直留在鼠标上——浏览不需要两只手都回键盘。`h j k l` 是唯一有意留给右手的键：双手都在键盘时用 vim 的单行移动；单手时同一根轴由 `e`/`d` 那一对按"页"覆盖。
  排列按手指而不是按字母：`e`/`d` 是中指那一列（WASD 右移一格），`w`/`s` 是无名指，`r`/`f` 是食指，向下整页则落在拇指（`SPC`）——整页、半页、后退、前进、hints、重载都只隔一次小距离的伸指。每根轴上平键是半页、shift 是整页：小动作是要重复的那个，给它便宜的键。整页会保留上一屏的五分之一，并留下一行高的"彗星尾巴"：硬边落在旧屏停住的地方，渐变落进新内容那一侧——所以它同时说出了"到哪儿"和"朝哪边走"（`docs/ADR-page-break-marker.md`）。旁边还有 `m`：把当前页导出成 markdown（`docs/EXPORT.md`）。
- 命令行那一行、它上方的候选浮层与状态栏共用一套外观（`bg` 色相 + `bar.opacity` + `statusBlur` + `fg`）。键位与配置键见 `docs/KEYS.md`。

## 历史召回

指称文本 = 剥掉 scheme 的小写地址 + 小写标题。召回与打分（2026-10-14）：

- **召回**：查询词元的**子串包含**（**无长度地板**，两个字符也算词元）∪ **子序列**（`ghb` → github；`ycombinat` → news.ycombinator.com，由地址中段命中）。
- **排序：分层，不是配权重**（2026-12-02）。四条腿用倒数排名融合（text、fuzzy、visits、recency 等权、k=60）的做法已经撤掉。RRF 比的是"名次"，把相关度分值丢掉了：`xinminghui` 会返回在路径里重复这个词的 mattermost 页（文本腿第 0 名、145 次访问），压过商城自己的根（文本腿第 132 名、26 次访问）；而把访问/时间的权重往下压只会更糟——`gh` 于是让 ghostty（2 次访问）压过 github（1412 次）。现在由"查询在声称什么"决定，依次是：
  0. 主机名的某个标签**就是**查询——最字面的声称：`sap` → `sap.xinminghui.com`，`news` → `news.ycombinator.com`，`xinminghui` → `xinminghui.com`；
  1. **站点名以查询开头**——可注册标签是它的前缀，或（只有两三个字母时）它的子序列：`xinminghui` → `xinminghui.com`，`gh` → `github`（两种拼法是同一个声称：按种类拆层会把第一位交给"碰巧是前缀"的那个）；
  2. **子域名的标签以查询开头**——`news` → `news.ycombinator.com`，`rust` → `rustpython.github.io`（更弱，正是它让挂在 github 上的页面排在 `rust-lang.org` 之后）；
  3. 查询的**词元被包含**在地址或标题里（BM25 在这里决定进不进集合，不再决定名次）；
  4. 查询的**字母按顺序**出现在其中之一（`ghb`）。
  0–2 层里先看你打开最多的**那个单位**——查的是子域名就按主机算（站点在别处的高访问量不能替 `sap` 作答），查的是站点就按站点算——然后是该单位的根（主机标签最少、路径段最少），再是这一行自己的访问数；3/4 层里则是访问数、时间、地址更短。站点名指的就是站点本身，不是它最深的那一页：`xinminghui` 第一条永远是 `www.xinminghui.com/`，`sap` 的根排在它自己的 `/manage/…` 之前，别处的计数再多也一样。结尾的点表示名字到此为止，不是名字的一部分（`sap.` 就是 `sap`）。
- 没有任何一层认领的地址，无论访问多少次都不出现在非空查询里。空查询不是搜索：它答的是最近打开的若干行（新的在前）——地址栏是空行打开的，那时问的是"我刚才在哪"。
- `by_addr` / `by_title` 已退役：子序列没有索引可答，召回就是一次全读，索引失去了剪枝对象。这一趟跑在常驻语料（`HistoryIndex`：指称文本已折好，由两条写路径同步维护）上，不跑在表上——拿表读来付是 60k 行上每查询 490ms，语料上一次 40–80ms、空查询约 2ms。这个代价由三道剪枝撑起来，且都不改分数：每行一个 128 位字符掩码，缺任一查询字符的行在两个半边都没读之前就出局；ASCII 查询碰上 ASCII 行（几乎全是）走字节路径，且查询字符全部落位即停；每条腿最多交给融合 1024 个名次，用选择而非全排序（`docs/SCHEMA.zh-CN.md` History 节）。
- 地址栏**每段打字停顿问一次**（60ms 去抖）、**取 30 条候选**（显示深度的三倍，列表可滚）。每按键一次查询才是"打字卡"的真凶，且请求在 daemon 那把 store 锁上排队——所以查询本身的代价必须先降下来。
- **传输**：每个动词都是一条 `runtime.sendMessage` 到扩展的 service worker，再由它 `POST :8899`。content script 在 https 页上够不到 `127.0.0.1`（实测 `fetch` → `TypeError: Failed to fetch`，socket → 2ms 内报错），MV3 也不给它跨域权限，扩展 context 是唯一豁免者。用消息而不是 `runtime.connect` 的 Port，是因为 Port 与 worker 同生同死：发给刚死掉的 Port 的消息会被静默丢弃，页面随即坐等自己的整个超时——这就是"地址过滤不动了"的真身。消息是浏览器自带的唤醒通道：worker 停了它会把消息排队并把它启动起来，没有 worker 能接收时它毫秒级报错，所以页面既不需要心跳也不需要重连。桥眨了一下眼时读动词仍会重发一次（`new`/`visit` 绝不重发：第二次会多开一个窗口／多记一次访问），可见期间每 20s 一条 ping 让 worker 保持温热——那是延迟选择，不是正确性依赖（实测唤醒一次约 120ms）。
- **worker 一旦真死就再也活不过来**，而且有两条路。其一：在浏览器**正在跑**该 profile 时清 `Default/Service Worker/…`，worker 的脚本就没了，之后每条消息都是 `Receiving end does not exist` 直到该浏览器退出（干净 profile 复现：先能答，抹掉，45s 后全死），所以现在只有"没人占着这个 profile"时才清（`spawn::profile_in_use`——面板跨 daemon 重启存活，它第二次 spawn 其实是 join 一个活着的浏览器）。其二：**注册本身比脚本缓存活得久**——`Default/Service Worker/Database` 里留着 chromium 已不再接受的注册时，每一条消息都会得到 `Could not establish connection. Receiving end does not exist.`，清多少次 `ScriptCache` 都没用（同一个 profile 实测：只删这个目录，立刻恢复）。所以冷启动的清理把注册和脚本一起清掉。
- **窗口的 profile 就是它的上下文**：`--user-data-dir=<数据目录>/profiles/<ctx>`。调用方还没解析出上下文时发来的空 `ctx` 按"没给"处理——它以前会被当成一个叫空字符串的上下文，于是这些窗口共用 `profiles/` 这一个 profile，上面那条清缓存也就永远清在错的地方。

## 扩展面

在 `config.kdl` 的 `[extensions]` 里声明为 **name → 可执行路径**（只是路由元数据）。订阅声明在 guest 的 `interface_schema` 里、由 `hello` 帧携带——从不进配置，也从不是协商。线契约：Induction（`~/world/induction` 的 crate，像 okm 一样以 git 源引入）；mudra **不引任何 aura crate**——契约即依赖。CDP socket 用 `tungstenite`；CDP 本身是手写 JSON，按信封 id 路由 waiter、超时自摘（不套 JSON-RPC）。

- **投递 = 声明的 `Tier`**：`Hot` + deadline = 拦截语义（导航前判决；超时是 failure value，宿主侧映射为放行）；`Cold` = 观察语义（dispatch 返回 Pending，不泊产生方；处理器可后续作答，也可以永远不答）。
- **已落地的形状（拦截面，2026-10-13）**：调用帧 `mudra:before_navigate`，args `{url, ctx}`；应答 `{"verdict":"allow"|"deny"|"redirect","url"?}`。调用 id 由宿主分配，取自与事件日志行 id 不相交的空间。等待预算是宿主常量 200 ms（`Tier`/deadline 在 hello schema 里是预留位；库与 guest 尚未携带）。多扩展按注册序（名字序）执行，取**第一个非 allow**：`deny` 以 `{"blocked":true,"by":<扩展名>,"url":…}` 回复调用方且不执行动词；`redirect` 改写请求 url 后继续。闸门挂在两个导航**入口**——`/open` 与 `/nav` 的 `goto`——刻意**不挂** `run_verb`（guest 自己的 `host:invoke` 不能被它正在执行的那个判决拦住）。所有失败面（无声明会话、预算到期、通道断、队列满、应答不可解析）一律放行。
- **钩子（无进程的那一半，ns 9）就是用户脚本**：页面侧 JS 作为数据——`name` / `matches` / `code` / `enabled` / `updated_at`，按 name 幂等 upsert，不 bump epoch。治理：`/hook_set` `/hook_list` `/hook_delete`、`mudra hook`、控制台的 `hooks` 视图。脚本体是 **Greasemonkey 方言**：元数据块在注入时解析，`@match` / `@include` 模式、`@exclude`、`@run-at`、以及 `GM_*`（`setValue` / `getValue` / `addStyle` / `log` / `info`）按原样生效；`matches` 里的裸字符串保留旧语义（URL 子串），`@require` 由 CLI 在存脚本时抓取并内联。执行是每脚本一份带守卫的 `addScriptToEvaluateOnNewDocument`（document-start、主世界）加一次对已加载页的 evaluate，所以写入会落到活页面上；语法错只杀那一份（不用 `eval`，严格站点 CSP）。disable/delete 只影响未来文档——注入过的代码收不回，reload 重新武装。
- **浏览器侧扩展**是另一个扩展点：每个窗口加载 `frontend/`（mudra-keys，不可省）加上每个带 `manifest.json` 的同级 `extensions/<name>/`——`extensions/adblock/` 是 MV3 `declarativeNetRequest` 拦截（网络层；钩子只能藏已经加载的东西）。静态规则之外的规则来自 `GET /adblock`：先给受管集合（ns 10，`mudra adblock add|ls|rm`），再给 `~/.config/mudra/adblock.txt`，去重后交给扩展的 worker。Bitwarden 扩展装在 `<data>/extensions/` 下。
- **未实现**：`store` 臂（扩展状态归扩展自己；宿主拥有的事件日志是投递设施，不是存储）、`iterate` 各臂（空载；触及即返回显式错误值，等消费方报名）、`GM_xmlhttpRequest`（跨域特权请求需要一个 daemon 端代理）、纯 CSS 钩子（在脚本体里调 `GM_addStyle()` 一行等效）。
- 编写指南：`docs/EXTENSIONS.md`（怎么声明 guest、三种调用形状、用户脚本方言、浏览器扩展）。
- 设计：`docs/ADR-extension-protocol.md`（双语）。被取代的草案：`docs/ADR-aura-probe-federation.md`。

## Web 控制台

`mudra ui`——leptos wasm（trunk 构建）在一个 `chromium --app` 窗口里。头部按钮切换四个面：**pages**（tag 森林树、ctx 选择器、过滤 chips）、**events**（只读，倒序，kind chips，按 `/events {tail}` 重拉）、**hooks**（与 CLI 同一组动词的 CRUD：开关 / 带二次确认的删除 / 新建 / 编辑，写完自持重拉——钩子写不 bump epoch）、**adblock**（ns 10 的规则）。不开第二通道。架构见 `docs/PANEL.md`。

控制台是用来管窗口的，所以它是唯一一个不允许不小心变成窗口动作的页面：

- **里面的链接什么都不开**。所有点击手势在 document 层就被取消（普通、ctrl/shift、中键——中键还得连 `mousedown` 一起取消，因为 chromium 的"在新标签页打开"是在那儿起头的），中键被转成面板自己的 click（即跳转）。控制台窗口里不会冒出标签页，`target=_blank` 一律不认。
- **这里的 `open` 先是跳转，才是开窗**。扩展发的是 `/open {reuse:true}`：该 ctx 里已经显示这个 url 的页会被激活并抬起窗口，没有才开新窗口。关掉的页不算（它的 target 已经没了）。
- **`x` / `c` 在打开的页面之间走**（`/hop_page`）：环就是 `P` 列出来的那张表，按它的顺序、两头环绕；起点是"按下这个键的那个页"——daemon 拿发送者自己的**地址**去活页里认行（先试 tabId，但 chrome 的 tab id 不是 CDP target id，实际由地址命中），不信窗口焦点（窗口刚被抬过时焦点会说谎；实测同一页连按两次 `c` 都落到同一目标，第二次按下时焦点已经变了）。只有一页时答 "only one open page"，不装作走了一步。关页从 `x` 挪到 `z`：走是重复动作，关是不可逆的那次。
- **抬窗口认的是整个 URL，不是标题、也不只是域名**：Chromium 用启动时的 URL 派生 `--app` 窗口的 app id，所以把两边都归一成字母数字后，页面 URL 是它窗口 app id 的子串。只认标题不行——每个 Web 应用都拿站点名当窗口标题；只认域名也不行——同一个域名下的十篇文章共用它（实测：在十个 `mp.weixin.qq.com` 窗口间跳，每次都抬到第一个）。第二步才是标题，用来兜读者在窗口里导航走之后的情况。原来那句"没有匹配就用该 pid 的第一个窗口"撤掉了——多窗口时那是列表顺序，于是动词可以答 `focused: N` 却把另一个窗口抬到前面。现在认不出就不抬；只有该浏览器正好一个窗口时才按排除法算那个页。
- **`z` / `:q` 被拒**——"the console closes with its window"。关掉这个唯一的窗口视图是窗口动作，不是按键。

## 构建与环境

- `cargo build --release` 产出 `mudra`（CLI）与 `mudrad`（daemon）。控制台 = `crates/mudra-panel/dist` 里的 trunk 产物（`wasm-bindgen-cli` 与 workspace 版本钉死对齐）。
- 拉起窗口需要 Wayland env：`export WAYLAND_DISPLAY=wayland-1 XDG_RUNTIME_DIR=/run/user/1000`。niri socket 自动发现（`NIRI_SOCKET` 或 `/run/user/<uid>/niri.wayland-*.sock`）。
- git 源依赖：okm（schema 派生 + fjall 引擎）、induction（扩展帧与宿主半）。另有 `tokio`、`tungstenite`、`kdl`（config 解析）；控制台侧 `leptos` + `web-sys`。
- 剪贴板走 Wayland `wl-copy`（CDP 取聚焦窗口 URL → 管道）。

## 状态与已知问题

**已验证**：`--app` 无 omnibox / 标签条，在 niri 下就是一张纯页面 · CDP 能列出并 attach `--app` 窗口（它们就是普通 page target）· niri 的 `move-window-to-workspace` / `move-column-to-workspace` / `set-column-width` 存在，列宽可按 `layout.tile_size[0]` ÷ `logical.width` 读出 · `--app` + `--load-extension` 能载入 unpacked 扩展（2026-08-28 用 SurfingKeys 验证；2026-09-05 起是 mudra-keys 自身）· 自研 mudra-keys 在 `--app` 里全功能运行（四模式、hint、滚动、`:set`、状态栏——2026-09-05）· tag 森林 2026-09-05 落地，History 与补全 2026-10-01 · Rust 全栈 2026-09-28–29 落地（`cargo test --workspace` 138 测 + 活体冒烟）· 扩展面 2026-10-01/10-10（事件日志 + `/events` 回放、stdio 宿主、`host:invoke`）· 拦截判决与 Hook collection + 控制台 `events`/`hooks` 视图 2026-10-13。

**待验证（⏳）**：CDP 对 `chrome-error` 页的 reload / navigate（按机制应当可控）· "一个实例多窗口 ≈ 多标签"的资源等价性（未实测）· 精炼管线（html→md + 全文检索、朴素贝叶斯评分、RSS 捕获、LLM 汇总）。

**已知问题（延后）**：`--app` 里密码不保存（无 Linux keyring）——候选方案 `gnome-keyring` 或 `--password-store=basic`。

**旧实例残留陷阱**：上一版 schema 留下的 chromium 仍持有该 profile 的 `SingletonLock`；新拉起会把参数交给旧进程然后退出——debug 端口永不监听，daemon 把实例标成 down。若换 profile / schema 后实例"永远起不来"，先杀掉旧的 `profiles/*` chromium 进程。

**未决**：错误页的控制路由（那里注入不了扩展——只能 CDP；具体需要哪些操作未定义）· 下载 / 打印（chrome UI 缺口）· tag 森林的 app 层单选约束 · ML 打分（从手动评分学规则供审，不是黑箱）· 钩子的 disable/delete 是否需要一个"重载匹配页"的动词。

## 路线

见 `PLAN.md`——P4/P5 完成（代理与扩展、列宽记忆），P6 完成（新窗口拦截），P7a 完成（`WmExt` 接口 + niri 后端）；P7b（launcher 菜单）2026-09 废弃——控制台就是全部管理面。tag 森林架构与 Rust 重写于 2026-09 落地；扩展面 2026-10-13 落地。下一步：精炼阶段（P8–P12）。

## 设计文档在哪

| 文档 | 角色 |
|---|---|
| `https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode.md`（+ `-en.md`） | **为什么**——定位、硬约束、选型、层边界、被否决的路、开放问题 |
| `https://github.com/orbsh/wiki/blob/main/tag-forest.md` | 通用多轴内容模型 |
| `docs/SCHEMA.md`（+ `.zh-CN.md`） | 存储布局契约（store 改动的验收门） |
| `docs/KEYS.md` | 键位与扩展配置 |
| `docs/PANEL.md` | 控制台架构与 tag 森林抽象路线 |
| `docs/EXTENSIONS.md` | 扩展编写 |
| `docs/ADR-*.md` | 决策全文——`ingestion-first`（摄取优先，前提）、`no-favorites`（没有收藏夹）、`rust-fullstack`、`self-maintained-extension`、`page-break-marker`、`extension-protocol`、`console-ws-rpc` / `console-delta-push`、`aura-probe-federation`（已作废）；多数有中文孪生 |
| `docs/WS-SYNC.md`、`docs/BASELINE.md` | 同步设计与 baseline 记录 |