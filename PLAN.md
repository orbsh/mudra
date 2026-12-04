# mudra — implementation plan

设计源在 wiki（`keyboard-wm-browser-mode.md`、`tag-forest.md`、`infoflow-refinement.md`）与本仓 `docs/`（`ADR-rust-fullstack.md`、`ADR-extension-protocol.md`、`SCHEMA.md`、`WS-SYNC.md`、`PANEL.md`、`KEYS.md`、`EXTENSIONS.md`）。本文件是索引：哪些落了、哪些还开着。

## 历史形态（2026-08，已被取代）

- [x] P0–P7：Python + sqlite + session 模型 + launcher 层 — 2026-08 的原始计划；Python 树于 2026-09-29 删除

## 现状（2026-09 起）

- [x] 从 session 到标签森林 — 2026-09-05 — 通用模型在 wiki `tag-forest.md`，落地映射在 `docs/SCHEMA.md`
- [x] Rust 全栈重写 — 2026-09-26 定案 — `docs/ADR-rust-fullstack.md`
  - [x] R1 后端：okm schema + mudrad（spawn / CDP / 生命周期 / NestStorage 接收）
  - [x] R2 面板：leptos + tag-forest crate + RemoteStore over WS — 2026-09-28/29，Python 树随之删除
  - [x] R3 okm 侧配套：`localstorage` backend、`WireClient`、异步面补齐 — okm ADR-0027/0028
- [x] 扩展协议：stdio 常驻子进程，线契约为 Induction — 2026-10-10 — `docs/ADR-extension-protocol.md`
  - [x] 拦截面：`mudra:before_navigate` 判决 allow/deny/redirect，宿主侧 200ms 预算，一切失败面放行 — 2026-10-13
  - [x] 页面钩子（Tampermonkey 式）：Hook collection（ns 9）与 `/hook_*` 动词 — 2026-10-13
  - [x] 控制台 `events` / `hooks` 两个视图 — 2026-10-13
- [x] 部署：cargo 产物 + systemd user 服务 + `MUDRA_FRONTEND_DIR` — 2026-09-29，2026-10-21 修（`GET /config` 恒 500 那条）
- [x] 存储换代 — 2026-12-02 — okm 由 3f03384 提到 d9e8220c：文档布局 generation 1（key 头字节 `0x80|ns_hi`，okm ADR-0075 §2），旧库是 generation 0 且 payload 编码不同，按"删库重建"政策重建 store；60,125 行历史经 `/export` → `/import` 回灌，标签树 `/tag_seed` 重建（与旧树逐节点一致，29 节点），当前 ctx 复位到 inbox。旧库保留在 `~/.local/share/mudra/store.gen0-20261202`
- [x] 代理从 store 搬到文件 — 2026-12-02 — 每窗口一个 `--proxy-server`，但值只在 `config.kdl` 的 `browser { proxy … }`（机器本地层 `~/.config/mudra/local.kdl`，git 忽略），所有上下文共用一个值：选哪条后端是 sing-box 的职责，mudra 再长一套规则既重复又没法从外部约束。Instance 行的 `proxy` 列降级为"这次怎么拉起的"记录，`/conf` 只读、拒绝按上下文写代理。此前的空格来自把设置存在原型期可删的 store 里
- [x] 键位改名的兼容层 — 2026-12-02 — profile 里 `f→hints`、`w→scrollPageUp` 这类旧命令名在改名后静默失效（`f` 成了死键，这就是"hint 不能用了"）；现在读取时过别名表（hints→hint、scrollPageUp→pageUp…），未知/多字符绑定在状态条报一次并列进 `?` 清单，`keyToCommand` 改成一次建 key→command 索引
- [x] 补全链路的传输换掉 — 2026-12-02 — Port 与 worker 同生同死，发给刚死掉的 Port 的消息被静默丢弃、页面坐等 2.5s 超时，"地址过滤动不动就没反应"就是这个；改成 `runtime.sendMessage`（浏览器自己会唤醒 worker，无接收方时毫秒级拒），删掉心跳/重连逻辑，列表改成"按键即画本 query 的缓存（重复查询 6ms）→ 空列表 → 答案落地（冷 171–214ms / 温 ~150ms，67k 行）"，且只画属于当前 query 的行，避免 Enter 落到过期的行上
- [x] 排名从 RRF 换成分层 — 2026-12-02 — 四条腿等权 RRF 只比名次、丢掉相关度分值：`xinminghui` 返回在路径里重复该词的 mattermost 页（文本腿第 0 名、145 次访问），压过商城根（文本腿第 132 名、26 次访问）；压小访问权重只会更糟（`gh` 变成 ghostty 压 github）。现在按"查询在声称什么"分层：站点标签（同词/前缀/两三个字母的子序列）→ 主机另一标签 → 词元包含（BM25 只定成员）→ 子序列；0/1 层内先看你打开最多的站点（取最忙的一行）、再是站点根（主机标签少、路径段少），2/3 层内按访问、时间、地址长度。真实语料实测：`xinminghui`→`www.xinminghui.com/` 第一，`gh`→github 系，`news`→`news.cn` 第一（`news.ycombinator.com` 经标签层排其后），`git`→github，`rust`→rustlang/rust-lang；`a 70ms`左右、`gh 103ms`、`rust async 158ms`
- [x] 分层认子域名、认结尾的点 — 2026-12-02 — `sap` 打出来是不相关的站（`shawnxie.top`）在前，`sap.` 才对；`sap.` 里域名根又排在 `/manage/WeChatLogin`（139 次）之后。两个都是分层的漏洞：①`.top` 不在 TLD 表里，主机名没被拆开，"sap" 竟成了 `shawnxie.top` 整个主机的子序列；②"主机某个标签就是查询"落在第 1 层（弱于"站点名以查询开头"），而 `sap.` 里的点让标签比对全部失配、整批掉进文本层、于是按访问数排。现在：层 0 = 主机标签就是查询（`sap` → `sap.xinminghui.com`）、层 1 = 站点名以查询开头、层 2 = 子域名标签以查询开头、层 3/4 = 词元/子序列；0–2 层的"谁更常用"按**被问到的那个单位**算——查子域名按主机峰值（站点别处的高访问量不能替它作答），查站点按站点峰值；查询结尾的点先去掉。实测 `sap` 与 `sap.` 同一答案：`http://sap.xinminghui.com/`(73) 第一，然后 `https://sap.xinminghui.com/`(3)、`?Length=6`(1)，再是 `/manage/WeChatLogin`(139)、`/Manage/Index`(135)
- [x] 后缀不再靠表，按点拆 — 2026-12-02 — TLD 表是被 `.top` 打穿的：漏一个后缀就漏一类站，且它根本认不出内网的 `gitea.s` / `box.d`（后缀是单字母）。现在名字 = 主机名按点拆开后后缀左边的那个标签：`gitea.s` → gitea、`sap.xinminghui.com` → xinminghui、`shawnxie.top` → shawnxie；唯一保留的结构是复合后缀（`.com.cn`/`.co.uk`），那中间的词是封闭集合而非后缀。顺带：端口不算名字（`localhost:9001` → localhost），路径改按段数比较（`/` 是 0 段、`/ai` 是 1 段），否则站点的根和它的一级路径分不开。实测：`gitea` → `http://gitea.s/` 第一（`gitea.d/`、`gitea.s/ai` 随后）；`rustfs` → `rustfs.d/`；`sap` 不变；`gh` 变成 `https://github.com/` 根在前（然后是 717 次的 `/notifications`）
- [x] `F` = hints 的"新开"变体，以及键位表终于写回文件 — 2026-12-02 — 本机的键位（`f`=hint、`w`/`s`=整屏、`a`/`d`=后退/前进、`h/j/k/l`=单行、`G`=底部）一直只活在 chrome.storage 里：`syncConfig` 只重放文件里**有**的键，`keys { }` 一空，旧映射就永远答着盘，文件说的和屏幕做的对不上。现在把它写进机器本地层 `~/.config/mudra/local.kdl`（git 忽略；`config.kdl` 是要发出去的那份，`config.rs` 的仓库测试明确禁止它覆盖键位）并加上 `F "hintNew"`（同一套 hint，选中走 `new` 动词）；`syncConfig` 记下上次同步的键名，文件不再声明的键会被删掉，这条漂移不会再发生。实测（新 profile + 真 daemon）：storage 的 keybindings 与文件一致（含 `F`），`f` 和 `F` 都出 hints
- [x] 这套布局升为内置默认 — 2026-12-04 — 之前它写在 `~/.config/mudra/local.kdl`（机器层），现在直接改 `COMMANDS` 的 `defaultKey`：`e`/`E` 整页/半页上、`SPC`（别名 `d`）整页下、`D` 半页下、`w`/`r` 历史、`s`/`S` hints、`f` 重载。因此 `local.kdl` 的 `keys` 块删掉（只剩 `browser { proxy }`），`config.kdl` 仍不带 `keys`（`config.rs` 的仓库测试禁止发出去的默认文件覆盖键位——默认值属于 `COMMANDS`，不属于配置）。两个机制点：①`pageDown` 用 `aliases: ["d"]` 拿到第二把键，面板显示 `SPC / d`；②`pageUp` 从无键变成 `e`，`halfPageUp` 从 `e` 让到 `E`——两者是同一个"平键整页、shift 半页"规则的两面。实测（新实例，`/config` 已无 keybindings、storage 为空 `{}`，即纯内置默认）：`E` 上 545.7（半屏）、`e` 上 1011（整页）、`SPC` 与 `d` 都下 1010.9、`D` 下 545.7；`s`/`S` 各出 2 个 hint 标签；`f` 真重载（页面标记被清）；`w` 从 example.org 退回本地页、`r` 再前进回去
- [x] 整页下翻绑到 `SPC`，保留行数可配 — 2026-12-04 — `pageDown` 一直是"整页减 N 行"（`scrollPage` 里 `clientHeight - overlapLines * lineHeight`），只是没有默认键：现在 `defaultKey: " "`，与 vimium 同键。三个决定：①重叠行数不新造机关，用既有的 `scroll { overlapLines N }`（默认 5，5-8 是有用的区间）；②数字前缀本来就是"这一次的重叠行数"（`8 SPC` 留 8 行，不是翻 8 页），保留这个语义；③`space` 是配置里的拼法（KDL 节点名不能是裸空格），键列显示成 `SPC`——空格本身在面板里看不见。实测（本地 400 行长页，视口 1091、font 16）：`SPC` → 1010.86 = 1091−5×16，`8 SPC` → 962.86 = 1091−8×16，`3 SPC` → 1042.86；把 `overlapLines 7` 写进 `local.kdl` 后新实例读到 7，`SPC` → 978.86 = 1091−7×16
- [x] hints 覆盖 `cursor: pointer` 的元素，`target=_blank` 的普通点击改走 `new` — 2026-12-04 — 阿里云控制台首页两件事同时暴露：它的磁贴全是 `div` + 点击处理器（433 个 `a`，你要点的每个东西都不是 `a`），而链接一律 `target=_blank`。①`clickable()` 加第二遍扫描：计算样式 `cursor: pointer`、在视口内、取 pointer 链最外层（磁贴里的 `span` 跳过）、跳过内部已含真控件的容器、无文字且无 `aria-label`/`title` 的纯图标不算；实测（该页真实 DOM，4316 个元素）155 → 277 个目标，新增的正是「我的资源」「我的收藏」「产品与服务」「人工智能平台 PAI」这些磁贴，扫描 23ms。②`elsewhere()` 增加 `target=_blank` 的普通点击（`download` 除外），并加 `isTrusted` 门——页面路由自己派发的合成 click 必须保留默认行为。实测（本地页面，CDP 真实鼠标事件）：带 `target=_blank` 的链接被点击后页面不导航、daemon 日志出现 `chromium --app=https://example.org/`；同级页面上 4 个目标（2 个 `a` + pointer 的 `div` 与容器）各有标签，内层 `span` 不重复。未覆盖：页面用 `window.open` 直接开窗（不是链接）仍归浏览器
- [x] hints 回到 `w`/`W`，地址栏回到 `a`/`A`，`x` 关页 — 2026-12-04 — 机器层只剩 esdf 那六个绑定：`a`/`A` 与 `w`/`W` 都不再声明，两个簇各自回到内置默认（hints = `w`/`W`，地址栏 = `a`/`A` 加别名 `o`/`O`），`none` 的两个条目随之撤掉——`none` 命令本身留着，它是"搬走一组键后把旧位置拔掉"的工具。新增 `q` 的默认键 `x`（与 `:q` 同一命令）：关闭**说这句话的那个 tab**，`--app` 窗口里就是关窗口。实测（daemon + 一次性 probe ctx）：`?` 面板七段（`other` 因为没有 `none` 绑定而整段消失，空分区不画标题），`w` 出 69 个 hint 标签、`W` 出 65 个，`x` 按下后 0.8 秒内 instance 的两个 page 归零
- [x] 键位搬到 esdf，`?` 面板分区，`none` 用来拔键 — 2026-12-04 — 布局：`a`/`A` hints、`e`/`E` 整页/半页上、`d`/`D` 整页/半页下、`s`/`f` 历史、`o`/`O` 地址栏、`w`/`W` 显式拔掉。三处不只是改字：①**空出来的键会掉回内置默认**——`hint` 的 `defaultKey` 是 `w`，不写 `none` 的话 hints 同时挂在 `a` 和 `w` 上（实测：只改 `a` 时按 `w` 仍出 44 个标签），所以给 `COMMANDS` 加了 `none`（空 run）；②`a`/`A` 让位后地址栏靠别名活下来（`keyMap` 的别名轮次给 `o`/`O`），面板显示的绑定量是实际量；③`?` 面板原按 key 字母排序，把 `e/E/d/D/s/f` 这样的一簇打散，改成按命令的 `group` 分段（`move`/`lines`/`links`/`mode`/`page`/`address`/`command`/`other` + 末尾 `sequences & openers`），段内按定义顺序，`showMenu` 支持 `header` 行（小号大写标题，不占键列；空分区不画标题）。实测（新 profile + 真 daemon）：`?` 八个分区，`a` 出 66 个 hint 标签，`w` 出 0（`none` 生效），面板里 `w / W nothing — this key is out of the map`
- [x] `mudra vault` — 密码管理器的 popup 开成窗口 — 2026-12-04 — `--app` 窗口没有工具栏，扩展的 action popup 无处可开：实测 `Ctrl+Shift+Y`（vault 扩展 manifest 里声明的命令）在这个窗口形态下什么都不做。popup 本身是个页面，所以开成窗口就行，但 id 是路径哈希——不自己算（算错=一个静默白窗口），从 profile 的 `Default/Preferences`（chromium 写的 `extensions.settings[id].path`）反查，popup 路径再从扩展的 `manifest.json` 读（MV3 `action` / MV2 `browser_action`）。两种缺失分别报错（没有装的扩展 / 这个 ctx 从没加载过它），都不开会看起来像坏掉的窗口。实测：`mudra vault` → `opened vault in ctx 'inbox' (port 9200)`，`mudra targets inbox` 里 `chrome-extension://nngce…/popup/index.html` 在案
- [x] 鼠标的"开到别处"手势接住 — 2026-12-02 — `shift+click` 在 `--app` 窗口里得到的是一个普通窗口（带标签栏、无状态条、无键位、不记访问），`ctrl/cmd+click` 与中键得到的是标签页，而 app 窗口不画标签栏（等于开了一个切不过去的页面）。扩展在捕获阶段接住这三种手势：目标是 `http(s)` 链接就 `preventDefault` 并走 `new` 动词。实测（scratch ctx，CDP 真鼠标事件 + `Browser.getWindowForTarget`）：改前 shift+click 新窗口 windowId 与原件不同且日志里没有 spawn；改后同一手势在 daemon 日志里留下 `spawn … chromium --app=https://iana.org/help/example-domains`，新页是 app 窗口；不带修饰键的普通点击仍然就地导航（同一 target 换了 URL，无新窗口）
- [x] 地址行的"回车"按 Chrome 的规则 — 2026-12-02 — 以前命令条每次按键重置高亮到第 0 行，而第 0 行是排名第一的历史命中，所以敲什么都打开它（敲 `foo bar` 还会变成 `https://foo bar.com`）。现在第 0 行是**你敲的文本**：像地址就 open，否则 search（模板 `browser { search }`，默认 Google，`{q}` 过 encodeURIComponent）；只有当某条候选的 URL 以你敲的字符开头时它才被提到上面并被选中。实测四例：`rust async book`→第 0 行 search→落到 google 搜索页；`gith`→github 命中被提上来；`example.org/zz-probe`→第 0 行 open；`news.ycombinator.com`→历史命中 `/newest` 提上来
- [x] 两条"扩展整条链不通"的根因 — 2026-12-02 — ①`ctx: ""` 被当成上下文名，于是窗口的 `--user-data-dir` 落在 `profiles/`（所有这类窗口共用一个 profile），而冷启动清理清的是 `profiles/<ctx>`：清的地方和用的地方从来不是一个。现在空 ctx 等同于没给。②`Default/Service Worker/Database` 里的旧注册比脚本缓存活得久，留着它每条消息都是 `Could not establish connection. Receiving end does not exist.`，清多少次 `ScriptCache` 都没用（同一 profile 实测：只删这个目录立刻恢复）；清理清单把它并进去了

## 路线（未做）

- [ ] P7b 剩余：`a` Action 模式、把 lua/config/daemon 正式化进 `Configuration/nixos`、tag 多选 A′
- [ ] P8 转 MD + 全文检索 — 信息流精炼的基础，无 LLM
- [ ] P9 `parent_id` 分拣：整棵子树搬进另一个 workspace
- [ ] P10 NB 评分（importance/urgency 五级有序，`nb_class`/`nb_feat` 增量）— 特征与公式在 wiki `infoflow-refinement.md`
- [ ] P11 RSS 捕获 → inbox，幂等去重
- [ ] P12 LLM 总结 / 聚合摘要 → 态势感知
- [ ] P13 `:open` 的第三候选源（星级页）— `docs/ADR-no-favorites.md`
- [ ] 密码不记忆 — chromium 依赖 OS keyring；候选修复（起 gnome-keyring 或 `--password-store=basic`）未验证

## 排除的方案

保 Python 只换存储 / 保 hyperscript 零构建面板 / IndexedDB 后端 / wasm 进 content script / CRDT 面板-守护同步 — Why Not 在 `docs/ADR-rust-fullstack.md`。