# mudra 管理面板（panel）与 tag-forest 抽象化

> 定位：本文是 **mudra 工程向**的面板设计 + tag-forest 抽象化需求文档。通用 tag
> forest 模型在 `https://github.com/orbsh/wiki/blob/main/tag-forest.md`（不在此仓）。两者分工：wiki 讲"模型
> 是什么"，本文讲"mudra 如何实现它、以及如何把它抽成可复用库"。

## 一、为什么从 launcher 走向面板

launcher（walker/elephant menus）适合**热路径单动作**：呼出 → 选一 → 回车，几秒内完成
聚焦/关闭/移动。但 tag 森林的**富操作**在 launcher 里是削足适履：

- tag 多选批量指派、评分轴可视化、胶囊路径切换——这些需要"停留、浏览、多点"的界面。
- launcher 一次只交一个选择，无法表达"边看页面列表边改标签"的连续工作流。

**交互模型演进**：早期定稿是 `p/t/a/s` 四个 launcher 前缀（Page/tag/Action/sort）。
实际落地时，tag 多选（`t`）、排序（`s`）、动作（`a`）从 launcher **移交给了面板**。
launcher 只保留 `p`（Page 热路径单动作）。面板成为 tag-forest 主力交互面。

## 二、面板现状（2026-09 Rust 重写后；solidjs/hyperscript 形态见 git 历史）

- **技术栈**：leptos 0.8（csr）+ trunk 构建，源码在 `crates/mudra-panel/`，产物
  `crates/mudra-panel/dist/`（`filehash=false`，确定性文件名）。构建入口是 trunk，不是裸
  cargo：`getrandom` 0.3 的 `wasm_js` 后端还需要 `getrandom_backend="wasm_js"` 这个 cfg，
  它写在 `crates/mudra-panel/Trunk.toml` 的 `[build] rustflags`（`.cargo` 在本仓被忽略），
  所以 `cargo check --target wasm32-unknown-unknown` 会拒绝——用 `trunk build`。mudrad 内置 HTTP(静态)
  + WebSocket 服务直接 serve dist。tag-forest UI（胶囊/chip/评分轴）在 `crates/tag-forest/`
  crate（`leptos` feature 提供面板绑定，SSR 面供扩展胶囊）——单一来源两个渲染入口。
- **入口**：`mudra ui` 经 8899 `/panel` 动词 focus 已有 panel 窗口或 spawn 一个 chromium
  `--app` 固定窗载入 `http://127.0.0.1:9299/`。**固定窗，非浮动**——用户直接切过去，
  不需要 WM 浮动居中。
- **端口**：HTTP `:9299`（静态根=panel dist，flat 路由）、WS `:9300`、控制动词 `:8899`。
  前端按 `location.port + 1` 连 WS 并**自动重连**（800ms backoff）。

### 数据面（一条通道）

- **WS `:9300`** = 面板的全部往来（`ADR-console-ws-rpc.md`，帧契约见 `docs/WS-SYNC.md`）：
  - 下行推送：每个写突发一帧，携带这一批碰到的行
    （`{"epoch":E,"pages":[…],"gone":[…],"roots":[…]}`）。面板按 id 打补丁——换行、插行、
    删行、换一棵根子树——不再重拉列表；只有启动、重连、以及广播落后时的 `resync` 才拉全量。
    hello 帧（`{"epoch":E}`）只用来定序；只改了面板不可见区域（头部的当前 context）的写发一个
    不带行的 epoch，面板对它只拉 `/forest`。15s keepalive ping 不变。
  - 上行动词：`{"id":N,"verb":"/x","args":{…}}` → `{"id":N,"ok":true,…}`（错误
    `{"ok":false,"err":…}`），与 HTTP 面同一份载荷。启动的拉取排在 `OPEN` 之后。
  - 二进制帧仍是 okm `NestStorage` 的入口（`Batch` 走引擎，不绕索引/epoch）；slice 1 的裸帧
    KV 查询面在 slice 2b 撤除，浏览器内 KV 消费方的起点是 okm 的 `WireClient`（ADR-0028）。
- **HTTP `:8899`** = 扩展 service worker 与 `curl` 的入口，动词表不变：`/forest`、`/ctx_pages`、
  `/set_tags {page_id, tag_ids[]}`、`/create_tag {name, parent_id?}`、`/close {page_id}`、
  `/reopen {page_id}`、`/delete {page_id}`、`/collect {url}`、`/open_external {url}`、`/shot {page_id}`、`/ctx`、`/focus {page_id}`、
  `/events {tail}`（事件日志，见下）、`/hook_list` `/hook_set` `/hook_delete`（钩子面，见下）、
  `/config`（`ui.thumbnails` 开关）。响应均带 `Access-Control-Allow-Origin: *`。
  同一个 `run_verb`、同一份载荷——两条传输不是两套动词。
- **扩展的地址栏不直连 `:8899`**：https 页上浏览器禁止页面自身访问 127.0.0.1（mixed content /
  private network：实测 fetch 直接 TypeError、ws 2ms 内报错），而 MV3 也不再给 content
  script 跨域权限 —— 扩展自己的 context 是唯一豁免者。所以每个动词都是一条
  **`runtime.sendMessage`**（`{id, type, ...}` 进、`{id, ok, ...}` 出），worker 再 `POST` 上面这些动词。
  用消息而不是 Port：Port 与 worker 同生同死，发给刚死掉的 Port 的消息被静默丢弃，页面随后
  坐等整个超时（这正是"过滤不动了"的原因）；消息会把停掉的 worker 唤醒、被拒时毫秒级返回。
  可见期间每 20s 一条 ping 只是让唤醒成本（约 120ms）不落在按键上；`new`/`visit` 遇桥断绝不重发。

### 面板窗口的调试口（9480）

面板窗口带 `--remote-debugging-port=9480`（`MUDRA_PANEL_CDP` 可改）。mudrad 从不用 CDP 驱动它，
这个口只为诊断：面板"卡死、关不掉"时，从外面连上去问一个整数就能把两种卡死分开——

- `Runtime.evaluate 1+1` 有回答 ⇒ 页面主线程没被挡，卡在页面**下面**（GPU / 合成器 / WM）；
- 没回答 ⇒ 是 wasm 应用本身，`Debugger.pause` 拿栈。

9480 故意放在实例 `free_port(9200, 200)` 范围之外，页面窗口永远不会占用它。

### 视图（三个面共用一个壳）

头部第一行是面切换钮 `pages | events | hooks`（默认页面树）。整个工作区**没有滚动条**：经典滚动条画在所有元素之上、压不到背后去，16px 的槽在 720px 的窗口里是一整列内容。位置不另画标记——它由扩展的状态栏给出，与任何正文页同一个机制：状态栏右侧那枚百分比。面板不许自己再画一枚：曾经在右下角加过一个自绘百分比，结果与状态栏的数字叠在同一个角落，两个数各说各话。位置本身由 `frontend/extension/content.js` 的 `scrollTarget()` 解析——文档滚得动就用 `document.scrollingElement`，否则从视口中心命中测试、沿 flat tree 往上爬到第一个真正滚动的容器（console 里是 `.tree`）；百分比是 `scrollTop / (scrollHeight - clientHeight)`。刷新它的 `scroll` 监听曾挂在 `window` 上且只走冒泡——而 `scroll` 不冒泡，于是只有文档自己的滚动能到它：普通页面恰好都是文档滚动，所以从没露过馅；console 滚的是 `.tree`，那个数字就永远停在开出页面那一刻的值，只有按快捷键（键本身会重新渲染状态栏）才跳一次。改成捕获阶段后，容器滚动也进来。表头右端有一枚计数：它是**这份列表**的行数；daemon 报出被排除的行数时写作 `n+h`——h 是留在库里但按 `pages.exclude` 与内置清单（`chrome://`、`about:`、扩展页）不进树的页，悬停写清来源。存储里还有已软删的行（`deleted_at ≠ 0`），它们不算「被隐藏」也不算页面，计数不含它们。ctx 选择器 / 时间排序 /
计数 / tag 过滤 chips 只属于页面树，切走即隐藏（`lib.rs` 的 Show 分支）。

- **pages**：下面的页面树，唯一有面板可见状态的面。
- 页树表头的右端是这两个数字的**视图控制**：五角星（重要性）/ 火焰（紧急性）各一个，用的就是行里那两枚图案，开着时头上直接写当前 n；右边下拉是排序键（recent / importance / urgency；importance 与 urgency 之下先分等级，**同级之内按打开次数**、次数相同再按行尾显示的那个时刻，recent 只按时刻）。那个时刻是**首次打开**（未读）或**读完时刻**（已读），钉住的行是钉住的时刻：它一旦定下就不再移动，所以点一行不会让列表在手指底下重排——「最近打开」会随着每次点击变，拿它排序等于每次点击都重排一次。阈值是过滤，排序是**同级之内**的次序——树是结构，父行不会因为自己分低就跑到子行后面，子行也不会离开父行。被阈值挡掉的祖先不会带走命中的子行：子行上提成根（`build` 的 `parent = 0` 规则）。两者都存进 localStorage 的 `ui/tree`（sort 码 + 两个阈值共 3 字节），刷新后还在——头/阈值控件上写着 n，所以"为什么少了行"始终看得见。
- **融合卡（`.fuse`）**：表头那两枚数字的悬浮菜单不是"挂在按钮下面的菜单"，而是**整块浮起**——卡片里第一行就是那颗头（星/火 + 当前 n），下面是纵向五枚（上 5 下 1，越高越"多"），点当前这枚清零。头在开合之间**一个像素都不动**：流里留一个 `visibility: hidden` 的占位（永远不删，否则表头会挪位），卡片是 `position: fixed`，落在占位的 rect 上（用 `getBoundingClientRect()` 的未取整值），边缘用 `box-shadow` 的 0 0 0 1px 环而不是 `border`——`border` 会把卡里的头往内推 1px，开合的瞬间头就跳一下，这正是这套形状要避免的。卡宽取头宽（五枚的 padding 略小于头），所以纵向那列正好居中在头下。行里那条横的打分条是旧形状（挂在图标下沿），两者规则相同（点当前这枚清零），排布一横一竖。
- **tags**（`crates/mudra-panel/src/tags.rs`）：标签森林，**从左到右**画成树——叶子按序占行、父节点落在子节点行号的中点上，连线是三次 bezier（两端控制点压在列间距中线，所以进出都是水平的），不是直线：标签树是层级，直线会读成表格的格线。直接在树上操作：双击改名（Enter 提交、Esc 放弃）、`+` 加子级、`✎` 改名、`✕` 删整棵子树、把一个节点拖到另一个节点上改父级。`+` 不弹对话框：先建一个占位名节点（`new tag`、`new tag 2`……，store 拒绝空名且按 (parent, name) 幂等），编辑框随即开在它上面，整段占位名预选、直接打字覆盖。节点盒宽取名字宽（canvas 量同一字体），列宽取该列最宽节点——同一列左缘必须对齐，缩进才读得出层级；操作按钮绝对定位在盒子右缘外侧，悬停才出现，否则盒子会被按钮撑宽、指针一进去整棵树就跳。动词是 `/create_tag`、`/tag_rename`、`/tag_delete`、`/tag_move`，每个都 bump epoch，所以画出来的树就是守护进程推回来的那棵——没有本地模型可漂移。删除会连带子树并把这些标签从所有页面上摘掉；改名撞同级同名、改父级撞自己的子树，都由 store 拒绝。点一行就是"把这一页交给默认浏览器"（关闭的行与活着的行同一个动作，浏览器自己决定它是否已经开着这一页）：标题和整行都接受点击——子行有缩进，标题旁的空白正是点击落点，只让标题响应等于让子行半只耳朵聋。响应之后该行戴 `on`，**只用颜色**表示（链接是本来的蓝 `--sel`，且 `:not(.closed)`——关闭的行就算刚点过也保持灰的，否则死行会穿上活行的颜色；动词返回失败时同样不戴 `on`）：不加条、不铺底色——额外高亮在列表里只会和别的东西抢注意力，而抬起来的窗口可能在别的 workspace 上，面板也跟不上读者在浏览器里换窗口。取而代之的是**记录**：每次激活都记在 `history`（同一 url 的 `visits` 与 `last_at`，与地址栏排序共用一张表），行尾 meta 只剩那一个时刻（首开 / 读完 / 钉住三者之一，行首的标记已经说明是哪一个）。子行必须从**活的树**里读（`RowCtx.tree`），不能捕获建节点时的 `kids`：一次 delta 只带被改的那一行，祖先没有变化就不会重建，捕获的子行列表于是永远停在建节点那一刻——重开的子行会一直顶着垃圾桶图标和灰标题。状态色必须按行独立：`.kids` 把子行嵌在父行的 `.node` 里，所以每条状态规则都收敛到自己的 `.ncard`（`.node.closed > .ncard .link`），否则父行关闭会把活着的子行一起涂灰。
- **events**（`crates/mudra-panel/src/events.rs`，只读）：最近 200 条事件倒序一行一条
  （`#id  kind  args 摘要  相对时间`），args 压成单行（全文在 `title`），kind chip 多选过滤。
  读法=`/events {tail: N}`——服务端锚定尾部，面板不持游标，重拉即覆盖。重拉挂 epoch 提示：
  事件自身不 bump epoch（面板不可见 collection 纪律），但现有全部事件种类都伴随页面/标签写入，
  那个写会 bump，故提示实际覆盖；将来出现纯日志写入的种类需另行裁决（轮询 vs 让日志参与 epoch），
  不另开推送通道。一次提示不等于一次重拉：提示进的是 150ms 的窗口，窗口内再来只把这次重拉往后推——成串的写入（一次开窗、一次批量打标签）是一个理由，不是 N 个。三个面（event / hook / adblock）各自持自己的窗口，互不取消。
- **hooks**（`crates/mudra-panel/src/hooks.rs`，读写）：每钩子一行（启用开关 / name / matches
  （空显示 `*`）/ 相对时间 / code 首行），行内可开关与删除（删除二次确认），新建与编辑走
  name + matches + code 表单——name 是幂等 upsert 身份，编辑既有条目时只读；保存不显式传
  `enabled`，故编辑不会顺带翻开关。全部写走上面那三个动词（面板自带那条 socket，扩展走 8899；不开第二通道），写完自持重拉
  （hook 写不 bump epoch）。表单是非受控的（初值 + 提交时读 draft），不把输入写回 signal，
  以免 textarea 每次按键重置光标。
- **边界照文档写**：disable / delete 只影响未来文档；活页上已跑的代码要 reload 才按当前集合重新
  武装，面板不承诺“一删即停”。

### UI 布局（按用户规格）

- **壳**：左 rail + 顶栏 + 主体，四个面（page / event / hook / adblock）共用同一套壳。

- **容器与间距**：容器自己的内边距**四边相等**（`.hdr` 四边都是 4px），位置不靠外边距去挤——`* { margin: 0 }` 全局归零，要留白就由容器自己 pad。行是容器里的条目，不带横向布局内边距（`.ncard` 只有纵向 `--rowpad`，横向 0）：这样容器的边界看得见，嵌套时缩进由结构给出（`.node` 的 `--depth × --indent`），而不是被每一行自己的边距吃掉。布局直接用 flex / grid 排，**不用多层容器嵌套去模拟间距和对齐**——多一层容器就是多一份要维护的边距。

- **两个配置面**（`extractor.rs` / `setting.rs`）：一个表一页。`extractor` 管“怎么从页面里取出内容”（`tpl:` / `site:` 两类行，点一行装进表单、改、存，写的是 CLI 同一批动词）；`setting` 管 `config.kdl` 里**能被运行中扩展读到**的那半——页面按文件的段分节（`status` / `hint` / `rail` / `scroll` / `command` / `progress` / `sequence` / `ui`），行名就是文件里的键名。控件由键决定，不由人指定：颜色给色板（从 fluxen 的 colour field 移植：色块 + 字面量 + H/S/L/A 四条滑杆），有区间的数字给滑杆加数字框，开关给勾选，其余给文本框。**没有 Save 按钮**——值一变就 `/setting_set`，下一次 `/config` 同步生效；表单需要确认，就有机会停在那里显示一个浏览器并未使用的值。写形态出现时读形态不移动：滑杆长在数值右边、数值留在原地，双击数值才换成同位同字号的输入框（只多一条下划线）；滑杆本身宽度固定——它的内容不随轨道变长而变多，铺满整行只是把值推远，颜色面板向下浮起而不推开下面几行——位置可测，切换前后各取一次 `getBoundingClientRect()`。启动期才决定的键（`browser.proxy`、端口、guests）不在这一页，它们由机器主人在文件里写。
  rail 是"标签"不是按钮：激活的那格用页面底色、与内容之间没有分隔线（rail 自己不设
  左右内边距，否则激活格右边会漏出 2px 的 rail 色，那就是一道假的分隔线）；未激活格
  `--chip`、无标签区域 `--bg`。顶栏同理只有一份定义（`.hdr` + `--hdr-h`）：单行面
  恒为 31px（`min-height`，不是 `height`——四个面曾各自 31/29/37px，切 tab 时正文起始线
  会跳），adblock 那种多行的表单自己撑开（实测 91px）。顶栏在日志面里是 sticky、在
  pages 面上位于滚动区之外，观感是同一条不动的栏（实测滚动 400px 后 top 恒为 0）。
- **头部**：上下文（situation 叶）选择器、时间排序（新→旧/旧→新）、tag 过滤。**tag 只有一个控件**，顶栏和行里是同一种形状：已选/已分配的 tag 排成一串 chip，后面跟一枚圆圈 `＋`，什么都没选时就只有那枚 `＋`。点 `＋` 在指针处打开标签森林的一层（浅的那一层），菜单不因选中而关闭——一次点几个才有意义；再点一次取消。顶栏那几个 chip 是**过滤**，多个之间取 and（`hit` 里是 `all`），行里那几个 chip 是这个页面**被分配的** tag。菜单挂在面板自己的弹层上（`position: fixed`）：树的滚动容器会把行内的绝对定位菜单裁掉。菜单是**逐级展开的级联**：打开时只有一列（当前层），指针**移动**到带子项的行才在右侧长出下一列——用 `mousemove` 而不是 `mouseenter`，否则弹层正好开在指针下，那一行会自己展开一列没人要的层级；叶子行把更深的列收掉。新列不是从弹层顶部开始，而是从**打开它的那一行**开始（`margin-top` = 该行在列容器里的 y），所以从 a 移到 b 只是横着走一格；若让 b 顶到第二列顶部，选 b 就得右移再上抬，那不是级联。对于齐是量出来的：列首行与父行的 `getBoundingClientRect().top` 差 0px（三级亦是）。每一级是**自己的一块**：各自的底色、8px 圆角和阴影，块与块**相接、不留空档**；外层的 `.menu.plain`只是一个定位用的透明壳（无底、无框、无阴影、不裁剪），它不画东西，画的是一层层卡片。弹层放不下时**向上翻**：以控件的上沿为底（`bottom` = 视口高 − 锚点 y + 锚点高 + 4），不再用一条夹取线把弹层顶到窗口中间（按键在底部时，那正是「菜单飞上天」）。`＋` 也用 SVG 画（`.plus`，两笔 `currentColor`），不用 `＋` 字符——字形自带字体的行高和边距，换个字号或字体就偏离中心（实测 svg 中心与按钮中心 dx/dy 均为 0）。最左列顶上是 `..`：它只认**点击**（把该列换成父级），经过时不高亮。顶栏和行里是**同一个组件**（`tag_forest::capsule`）：它拿到的是整条路径，再拿一个「画到哪一级」的参数——`leaf` 只画末级，`full` 画 `a::b::c::d` 全段；点某一段报的仍是那一段的真实深度，所以只画末级时点 `d` 打开的仍是 `d` 这一级的菜单。两个参数各有一个键：`console.tagPath` 管顶栏的过滤条，`console.rowTagPath` 管行标题旁的胶囊（两处读法不同，可以设成不一样）；值变了重画那个胶囊，不需要刷新页面。两处的外框也都是同一形态：一条大胶囊（`.filts` / `.tags`）里放胶囊和 `＋`，里面的胶囊自己不带框（框套框在小尺寸下会读成两条边）。胶囊上的 `✕`（去掉）是**悬浮**在胶囊左缘的一枚小圆点（`position: absolute`），不占胶囊的宽度——它若按布局排在里面，所谓「隐藏省空间」其实一点没省，还留下一个洞；`＋`（加子级）同样只在指针落在胶囊上（或键盘焦点在它里面）时才出现。胶囊与所在大胶囊之间的边距四边相等（padding 2 + 边框 1），胶囊到 `＋` 的间距与它相等，`＋` 到右边也是这个距离。chip 的 `✕` 平时不显示，悬停（或键盘焦点落在 chip 上）才出现——静止时 chip 是一个名字，不是一行控件。
- **主体**：page **树**（`parent_id` 打开关系，可折叠），每页两行：
  - 行1：标题链接（点击 → 按**行 id** 打开：活着的行走 `/focus_page {page_id}` 把那扇窗叫到前面，关闭的行走 `/reopen {page_id}` 让它回到同一个 id 上。两种都**把焦点交给那扇窗**：页面窗口的 niri 规则是 `open-focused false`（外部链接不抢注意力），所以抬窗这件事由 mudra 自己按需请求，合成器不会替你猜。不按 url 打开——按 url 会给列表里已有的文章再铸一个新 id，新行排到最上面，看起来就像"列表自己重排了"。悬停**在标题文字上**→ 显示 daemon 预先存好的缩略图）。**简报行**（`/brief` 写下的 `file://…md`）有两处不同：它的子行按**文档里的顺序**排，不跟排序键和时钟走；它的已读标记是"整份收掉"——一次把简报和它带来的所有链接标成完成（`/brief_done`）。。
  - 行2：时间 + 三评分轴 + 普通 tag 胶囊 + 添加按钮。
- **评分轴（rank 树）**：importance=★、quality=♥、urgency=🔥，各 5 档；点击第 k 档设
  该级；**选中原色、未选中加灰**。

**评分轴的理论依据**（三评分轴背后的维度，避免当三个无关标量用）：

三个评分轴不是并列的三个"普适度"，它们归属**两个正交维度：针对性 × 概括性**。

- **针对性（情境耦合强度）**：知识与特定情境（人群 / 时间 / 地理 / 项目）的耦合深度。
  - `importance` 和 `urgency` 是**同一"相关性"在两个轴上的投影**，不是两种无关评分——
    importance = 人群轴上的相关性，urgency = 时间轴上的相关性（时间窗窄 = 当下极相关、窗口一过崩塌）。
  - 针对性强的知识对该情境的"相关人"重要、对无关人不重要——重要性天然是 person-relative 的，没有脱离观测者的绝对重要性。
- **概括性（知识本体覆盖宽度）**：内容本身覆盖范围的广度——这是**独立正交的第三轴**，与受众和时间都无关。
  - `quality` 落在这根轴上：一篇水平差但此刻极必要的资料，quality 低但 importance 高——两者可以分离。

一句话：`importance / urgency` 同源（相关性的两轴投影），`quality` 正交独立。评分时别把三个当并列的三个"重要性"。这与 [tag-forest](https://github.com/orbsh/wiki/blob/main/tag-forest.md) 的 rank 语义一致。
- **胶囊（普通 tag）**：每段一级路径，点击段 → 同级切换菜单（切换后深路径取消）；
  头 ✕ 删此 tag、尾 ＋ 加子级；行尾 ＋ 指派已有 tag。
  **缩略图不是悬停时抓的，也不止一张**：daemon 每 2 秒扫一遍开着的页，`readyState` 一到 `complete`（load 事件跑完）就先拍一张存下，悬停立刻有东西看；此后每 2 秒问一次这一页的**形状**（`scrollHeight`、正文文本长度、图片数拼成的串），只要**页面已经安顿**——字体进齐（`document.fonts.status === "loaded"`）、图片全部解码（`complete` 且 `naturalWidth > 0`）、且形状与上一次采样相同——而形状又跟文件里那张的来源不一样，就再拍一张覆盖掉。为什么必须补这一张：hydration、懒加载的图片、信息流的第一批都落在 `load` 之后，`load` 那一刻抓到的往往不是这页最后的样子；浏览器和 Playwright 截图前判断的是同一个问题（Playwright 等 `document.fonts.ready` 加一个不再移动的包围盒），这里只是从页面外面问。观察是有界的：第一张之后 45 秒（`WATCH`）、每页每个 url 最多 3 张（`MAX_SHOTS`）、两张之间至少隔 4 秒（`MIN_GAP`）；一直不安顿的页面（滚动直播、无限流）按 15 秒的耐心时钟拍，真正静止的页面就只有第一张。拍摄本身走 `Page.captureScreenshot`，直接出 **webp**——缩小走 capture 自带的 `clip.scale`，Chromium 缩的是图不是版面，网站不会重排；宽 `ui { thumbWidth }`（默认 420）、质量 `thumbQuality`（默认 72），而页面在 2x 屏上回的是设备像素，所以 scale 里再除以 `devicePixelRatio`，`thumbWidth` 就是文件真实的宽度。每页一个文件 `~/.local/share/mudra/thumbs/<page id>.webp`，导航后同名覆盖，文件名永远只跟页面走。文件跟着**行**的寿命走：把 pages 里的行删掉（tombstone）就是不再有这一页，图也就没有意义——daemon 每分钟扫一次缩略图目录，凡是 `deleted_at != 0` 或行已经不在了的 id，文件一并删除；而**关闭**只是把行标成已关（`closed_at`），行还在、还会被再打开，所以图留着。悬停只认标题文字那一块（`<a class="link">` 的盒子就是文字的宽度，行里其余地方——标签胶囊、数字、行尾时刻、行右侧的空白——都不触发）；指针离开标题时，那次还没到 250 ms 的请求也一并作废，否则快速划过一行会把图弹在指针已经走开的地方。悬停时面板只写一个地址 `/thumbs/<page id>.webp`，由 daemon 的静态服务从这里取——一次文件读，没有 CDP 往返、没有整页重栅格（那会让页面卡一下）。文件还没有时（比如这一页开在这个功能之前）`<img>` 的 `on:error` 回落到老路 `/shot`，实时抓一张。`ui.thumbnails false` 时整个管线都不跑：不抓、不落盘、悬停不发请求。

  行尾两个小图标是页面自己的两个数字（1–5）：**五角星 重要性、火焰 紧急性**。两个图案都是内联 SVG（星取自 Lucide；火焰是一条 256 单位的八段曲线，盒子补到 288 与星同高），统一 `currentColor`，尺寸和颜色不受字体/emoji 牵制。鼠标悬停在图标上弹出打分条——五枚同一个图案，点第 n 枚写入 `/set_rank`，点当前这一枚清零；打过分的图标**上色、数字压在图案正中**（星黄 / 火红），没打过的整枚压灰。打分条是从图标下缘直接展开的浮层——底色用页面底色（不是行悬停的 `--panel`，同色会看着像行上挖了个洞）、带阴影、和图标之间有一段过桥，所以指针从图标移到浮层上时不会把它关掉。图标只是锚点，本身不接点击（点了只能猜一个分）。它们是**页面字段**（okm ns 12），不是 ☆ 标签——写一个数字不动标签图，也不影响别的行。
  曾有的第三个数字"用户评分"已撤除：它是唯一一个回溯性判断，而回溯信号可以测量——见下面的已读与打开次数。
  行内标签是一个大胶囊：小胶囊（`✕` 在左、右端没有新增——这里是选择不是编辑）+ 右端的 `＋`；`＋` 开的是按层级的标签菜单。侧栏七个面按 `Alt+1..7` 切换（page / tag / hook / adblock / event / extractor / setting）；侧栏的边和标签大小写是文件里自成一节的两个开关：`rail { right false; upper true }`（放在左边、用大写）。左边的标签逆时针旋转、自下而上读，右边的顺时针旋转、自上而下读——旋转是边带来的，不单开一项。两者都在根节点上落成关键字（`--side-order`/`--side-wm`/`--side-rot`/`--side-tt`），改完当场生效、不用刷新——面名一律用单数，指这一类东西本身，不是一堆东西，焦点在输入框里时不拦。
  标题前那枚标记是页面的**状态**，三种，点一下走一步：实心蓝点＝未读（有墨的是需要处理的那一侧）→ 浅灰对勾＝已读 → 琥珀色图钉＝pin 住 → 回到未读。写 `/set_state {page_id, state}`。**pin** 是"这页我留着"：状态一旦 pin 住，打开记录就冻住——再打开不追加时刻、时间行显示的是 pin 那一刻，页内 `z`/`:q` 关闭也不再把它改成已读（关闭是窗口的动作，不是对"留着"的回答）。打开记录本身不因 pin 而丢，取消 pin 回到未读时原样还在。已读只由**明确动作**写：页内 `z`/`:q` 关闭、或控制台点 ⨯；直接关窗、进程崩掉、PDEATHSIG 收走都不算——watcher 只知道窗口消失了，不知道读者读完了没有，所以 `closed_at` 照写、`done` 不动。
  行尾只有一个时刻（`2d ago`）：它是这页最近一次打开，读完的页面则是读完那一刻——是哪个，行首那枚已读标记已经说了，行尾不再重复一个圆点。打开次数不写在行上：次数是排序用的量（同级之内先看它），不是一个要在标题旁边读的数字。悬停整块会弹出记录本身：绝对时间（`12-09 11:32`）最近在上，读完那一刻带一个实心点并用青色标出，超过十二次只列十二次、写 `+N earlier`。这一层相对视口固定——树会滚动，挂在行里的绝对定位会被裁掉；它并且 `pointer-events: none`，指针一离开就消失，不会卡在光标下。它以前读的是浏览器历史里同一个 URL 的访问数（okm ns 7），两个数同形不同义，混着显示会把"我在别处打开过这个网站"算到这个页面上。
  行尾 ＋ 打开的是和顶栏同一个选择器（一层、点一下取反、菜单不关闭）：点是**指派**，把 tag 写进这一页，`/set_tags` 交整份列表；带子级的行右侧多一枚 `›`，开它的下一层，`..` 回上一级——两个动词两个热区，所以父级本身也点得着。层级由面板自己从森林的 `path` 推（段数即层数），不再向 daemon 要 `/tag_layers` 那三列。弹出菜单用背景点击或 **Esc** 关闭。
  标签视图里，树的节点 ＋ 只加在节点之下；**新增根级标签**用画布左下角空白处那枚 ＋ ，新节点随即进入改名。

**收藏夹不设**：收藏是上面这套轴的一位粗粒度投影（丢了"为什么留下"），裁决与理由见
`docs/ADR-no-favorites.md`（2026-10-21）；"已收藏的页"读的是 `page_tag` 的 tag→page
方向，不是收藏表。

## 三、抽象化需求（tag-forest 库化）

目标：把"谁在组织内容"与"内容是什么"解耦，让 **任何 tag-forest 方案都能复用**
mudra 这套 tag 组织 + 面板交互，只换后端对接。

原始缺口（用户 2026-08 提出）："tag-forest 可以做成库，只要是 tag forest 的方案都可
以用，后端对接的接口不同。还有自定义显示区，比如 mudra 可以显示 page 所在的工作区，
点击、悬停的操作也定义成接口。"

### 3.1 三层抽象

**L1 后端接口（`ForestBackend`）**——库只认抽象输入，不认具体表：

```python
class ForestBackend:
    def nodes(self) -> Iterable[TagNode]      # id,parent_id,name,alias,rank,required,isolated,hidden
    def tag_ids(self, item_id) -> list[int]   # 某 item 当前 tag
    def assign(self, item_id, tag_ids)        # 整组替换
    def create(self, parent_id, name) -> int  # 建 tag 节点
    def items(self, filter) -> Iterable[Item] # 被贴 tag 的对象（item_id + 任意自定义字段）
```

mudra 提供 okm 后端适配器（包住 `crates/mudra-store` 的 Collection 层）。库负责复用：树递归构建、rank 轴
识别、段路径切换、create 等公共逻辑。

**L2 前端显示/操作接口**——面板只渲染"通用 tag 树"，item 的自定义字段与交互由适配
器注入：

```js
configure({
  forest: backendSDK,              // WS op 封装
  itemView: { rows: [...] },        // 自定义显示区（mudra: 标题/时间/工作区…）
  actions: { clickItem, hoverItem },// 点击/悬停 = 可注入接口
})
```

**L3 边界**——抽出的库不绑 mudra 的名字/表/CDP/niri。mudra 只是第一个适配器。

### 3.2 两种落地方案（取舍）

- **方案 A 完整库化**：把 forest 逻辑抽成独立可复用库（+ 前端通用渲染件），mudra 作
  适配器接入。改动大、周期长，但 scratch（任务）、graph-memory（节点）都能套。
- **方案 B 接口先行**：先在本仓定义接口（后端 `ForestBackend` + 前端配置对象），mudra
  内部按接口重构，验证设计正确后再独立成包。

> **定稿（2026-08）**：走 **方案 B 接口先行**——本仓先立接口、mudra 按接口重构，
> 验证后再考虑独立。独立库落在 `tag-forest.md` 的通用模型层。

### 3.3 待办清单

- [ ] 后端接口 Rust 化：`crates/tag-forest` 已是组件单一来源（SSR + leptos 两渲染
      入口，2026-09 R2 落地）；`ForestBackend` 的 Rust trait 化（对 `mudra-store`
      Collection 层的抽象）仍待做——即接口先行的 Rust 形态
- [ ] 前端 `configure()` 接口落地，替换硬编码 item 视图
- [ ] 自定义显示区示例：mudra 页显示所在工作区（`niri` workspace_id）
- [ ] `mudra ui` 与 `set_tags` 迁移到新接口，回归验证
- [ ] 接口验证通过后，评估独立成库（方案 B → A 的桥）

## 四、相关工作

- 通用 tag-forest 模型：`https://github.com/orbsh/wiki/blob/main/tag-forest.md`（含五条递归 CTE 查询、rank 树
  设计、isolated 隔离、信息流）。
- 浏览器使用模式：`https://github.com/orbsh/wiki/blob/main/keyboard-wm-browser-mode.md`。
- 扩展面（子进程 guest、Hook 用户脚本、浏览器扩展）：`docs/EXTENSIONS.md`；WM 集成在 `wm.rs`，见 README「The window-manager seam」。