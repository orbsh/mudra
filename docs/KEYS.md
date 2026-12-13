# mudra-keys 按键与配置

> 扩展根 `frontend/`：`extension/content.js`（模式机）、`shared/lib.js`（MudraConfig +
> 状态栏 widget，与 panel 共用）。零构建，`--load-extension=frontend/` 直接加载源码。

## 模式

四模式状态机，Esc 任何模式回 normal。

**Esc 是全局的，与焦点无关**：它在捕获阶段先于所有模式分支处理，把 mudra 画在页面上的一切一次收回——命令面板（走面板自己的 cancel 路径，宿主仍然听到「放弃」）、按键菜单与等待第二键的序列、hint 标签、insert 模式；页面永远看不到这一下 Esc。什么都没有的时候它不拦：**页面拿走 Esc**（输入框先失焦）。所以面板开着时哪怕点走了焦点，Esc 照样关得掉——「关掉重开」不该是收回界面的唯一手段。

- **normal** — 全部键位生效；数字前缀累积（如 `30g`）。前缀与模式名都不再画在条上（见
  「状态栏外观」），累积过程只能从命令效果看出来。
- **hint** — `s` 标记可见链接与可点元素，输入 hint 前缀，**唯一候选即激活**（无需敲全），选中
  走 `open` 动词（本页就地导航）；`S` 同 hint，选中走 `new` 动词（另开一个 page 窗口）。
  这两个键底色相同，条上不再写 `hintnew`——按下之后的区别只剩你选中元素时发生的事。
  `?` 面板显示的永远是 `keybindings` 覆盖之后的实际键，不是这里的默认值。

  **什么算可点**：平台定义的那批（`a[href]`、`button`、`[role=button]`、`[onclick]`、
  submit/button 输入）+ 计算样式 `cursor: pointer` 的元素。后者不是锦上添花：现代控制台
  把整个 UI 写成 `div` + 点击处理器（阿里云首页实测 433 个 `a`，但你要点的每个磁贴都是
  `div`），只按平台列表取，hints 会覆盖所有链接而漏掉所有目标。取 pointer 链的**最外层**
  （磁贴里的 `span` 与磁贴是同一个目标，两个标签等于掷硬币），且跳过内部已经含真控件的容器；
  没有文字、也没有 `aria-label`/`title` 的纯图标不算。
- **insert** — `i` 聚焦输入框；页内多个输入框时先进 hint 选择；Esc 失焦回 normal（由上面那条全局 Esc 完成）。
- **command** — `:` 触发；弹出**居中的浮动面板**，位置和大小全按比例：水平居中、上沿在视口
  高度的 1/3 处、最大高度也是 1/3（即到 2/3 处为止）、宽 `50vw`。输入行在面板顶部（不再有
  `:` 前缀），候选列表占满余下空间并**在面板内滚动**——候选条数不设上限。
  **Tab 在多个候选之间移动选中项**（循环，Shift+Tab 反向），
  行不动：行是用户敲的东西，高亮是 Enter 会取的东西——多候选时填值会触发重过滤，列表
  在按键底下消失，Enter 可能取走一行没看过的候选。**唯一候选时 Tab 反而补全到行里**
  （没得选的时候，补全是这个键唯一的用处，否则 `:o` + Tab 看起来是死的）。Enter 执行，
  Esc 退出。
  **`open` / `new` 的行就是地址栏**：行里出现空格后，候选换成"活页（仅 console）+ 打开
  历史"，Tab 走、Enter 取高亮的那条 URL；没有匹配的候选时 Enter 用敲进去的文本。空行
  Backspace 退出命令模式（不再有第二层 picker）。

## 鼠标上那三个"开到别处"的手势

`shift+click`、`ctrl/cmd+click`、中键点击，说的是同一件事：这一页，但别在这里。
在"每一页都是自己的 `--app` 窗口"的形态里，Chromium 对它们的回答都不在模式内：`shift+click`
给的是一个**普通窗口**（带标签栏，没有状态条、没有键位，访问也进不了 mudra）；另外两个给的
是标签页，而这个窗口根本不画标签栏，等于开了一个没法切过去的页面。

所以扩展在捕获阶段接住它们：链接是 `http(s)` 就 `preventDefault`，改走 `new` 动词——和
hints 的"新开"变体（`S`）结果一样，一个 `--app` 窗口，且这次访问会被记下。同一类里还有
**`target=_blank` 的普通点击**：页面自己要求"另开一个标签页"，而这个窗口没有标签栏可放，
浏览器给出的仍是一个带标签栏的普通窗口（阿里云控制台的每个磁贴都是这种链接）——所以它们也
走 `new`。`download` 属性的链接不接（那是下载，不是开页）。

两条边界：只接手真人手势（`isTrusted`），页面自己的程序化点击（路由派发的合成 click）保留
原意；不带修饰键、`target=_self` 的普通点击不受影响（本页就地导航），非链接处的中键也不受
影响（X11 的中键粘贴还留着）。页面在 `window.open` 里另开窗口的（不是链接）仍由浏览器处理，
那是页面的 JS，不是可拦截的默认行为。

## 打开网页的两个动词

| 动词 | 语义 | 触发 |
|---|---|---|
| `open` | 在**本页**就地导航（`location.href`），并记一次历史 | hints 的"本页"变体（`s`）、`a`（≡ `:open `，别名 `o`）、`:open <url>` 回车 |
| `new` | 另开一个 `--app` page 窗口（mudrad `/open`，归当前 ctx） | hints 的"新开"变体（`S`）、`A`（≡ `:new `，别名 `O`）、`:new <url>` 回车 |

`a` / `A` 与 `:open` / `:new` 是同一件事：按 `a` 就是把 `open ` 打进命令行（`A` 打
`new `；`o` / `O` 是同两个动词的别名，作用完全一样），候选（活页 + 打开历史）列在同一行上方；
Tab 走选中、Enter 取高亮的那条 URL，
没有匹配的候选时 Enter 用敲进去的文本——所以带不带参数都只有一次回车。`new` 不列活页：
新窗口没有可跳转的目标。

两者的地址都经后端同一处 `spawn::normalize_url` 解析：缺 scheme 补 `https://`，
**单标签裸词补 `.com`**（`bing` → `bing.com`；`localhost`、带端口、带 userinfo、
带点的 host 一律原样）。`open` 的解析与历史记录由 `/visit` 承担（就地导航只刷新
既有 page 行，watcher 看不到新访问），console 页（面板本身）永不就地导航，一律走 `new`。

## 默认键位（均可被 keybindings 覆盖）

键位按"手不离 home row"排：纵向那一对是 WASD 整列**右移一格**后的位置（W→`e`、S→`d`），
打字的手不用挪就能滚；每个轴只占两个键——**平键翻半页，它的 shift 形式翻整页**（`e`/`E`、`d`/`D`，
向下整页另有拇指位的 `SPC`）。平键给小动作：半页是重复次数多的那一个（一行行读下去，翻到下一屏），
整页是"跳过去看"的那一个。周围的键也都在原位附近：`w`/`r` 历史后退/前进、`s`/`S` 两种 hints、`f` 重载。
单行移动仍用 vim 的 `h` `j` `k` `l`。

| key | command | 行为 |
|---|---|---|
| `e` / `E` | halfPageUp / pageUp | 向上翻**半**页 / 整页（`<N>` 前缀乘页数） |
| `d` / `D` | halfPageDown / pageDown | 向下翻**半**页 / 整页（整页保留 `scroll overlapPercent` 的视口，默认 20%）；`SPC` 是整页下的第二把键 |
| `s` / `S` | hint / hintNew | 链接 hints：`s`=open（本页），`S`=new（另开窗口） |
| `w` / `r` | back / forward | 历史后退 / 前进 |
| `h` `j` `k` `l` | scrollLeft / scrollDown / scrollUp / scrollRight | **单行**移动：一行 = `scrollStepLines`（默认 1），`<N>` 前缀乘行数 |
| `a` / `A` | open / new | 地址栏候选（活页 + 历史）：`a` 本页打开、`A` 另开窗口 |
| `o` / `O` | open / new（别名） | 同上两个动词的助记别名，行为完全一致 |
| `g` / `G` | scrollTop / scrollBottom | 顶部 / 底部；`<N>g` 跳页面前 N% |
| `f` | refresh | 重载 |
| `t` | tag | 打 tag（弹 tag 输入） |
| `m` | exportMd | 把当前页导出成 markdown（目录、区域、图片规则见 `docs/EXPORT.md`） |
| `M` | openSource | 在渲染出的 md 文档里，回到 frontmatter 记的那个来源页；别的页面上没有来源可说，它会如实回一句 |
| `P` | pages | 切页（mudrad） |
| `b` | fillPassword | 从 Bitwarden 填密码（见下） |
| `y` `y` | — | 复制当前页地址到剪贴板 |
| `y` `t` | — | 复制当前页标题到剪贴板 |
| `?` | — | 键位表（在状态条上方弹出，超出高度可滚动） |
| `x` / `c` | prevPage / nextPage | 上一个 / 下一个页面，走 `/pages` 那张表（`P` 列出来的顺序），两头环绕。整表都会走到——跨 ctx 也算，因为页面就是窗口，而窗口落在哪个 profile 取决于链接是在哪儿找到的 |
| `z` | q | 关闭当前页（与 `:q` 同一命令）；**控制台页拒答**——控制台只能由窗口管理器关 |
| `:` | — | command 模式 |

整页**上**翻是 `E`、**下**翻是 `SPC`（与 vimium 同键，`D` 同义），平键 `e`/`d` 是半页。整页保留上一屏的 20%——纯粹整屏替换会让人丢掉"我读到哪"的锚点，而五分之一屏足够认出上一屏的末尾。翻页后屏幕上会亮一条横带，标出旧视图的边界：硬边 1px，落在原来的边界上；带高一行，渐变朝**新内容来的那一侧**散开——向下翻尾巴朝下、向上翻尾巴朝上，于是这条带是一条彗星尾巴，"从哪儿到哪儿、朝哪边走"一次说完。满色 0.7 秒，再用 0.42 秒淡出后移除：重叠的那一段本身不说明旧边界在哪一行，这条带负责说"上一次的屏幕到这儿为止"，然后让开。位置是量出来的（翻之前的 `scrollTop` 与翻之后的差值），所以滚到页尾被 clamp 时它自然落在屏幕外、什么都不画。颜色是 `scroll { markColor "oklch(0.725 0.143 77.7)" }`（默认琥珀；机器层 `local.kdl` 同样生效，`:set pageBreakColor "oklch(0.7 0.08 216)"` 当场换、并像其他 `:set` 一样写进 store（daemon 随即广播给所有窗口）），**色值写法由浏览器定**——hex、`rgb()`、`hsl()`、`oklch()`、`color()` 都行，控制台的颜色字段写的就是 `oklch()`；扩展把它交给 1×1 canvas 换算成 sRGB（`getComputedStyle` 不行：它把 `oklch()` 原样返回），所以两种写入路径读得一样。透明度固定：硬边 0.85、渐隐 0.30——色相是"这个站点的纸是什么颜色"的判断，浓淡与高度是"别挡字"的工程。取舍与前后两版为什么这么改见 `docs/ADR-page-break-marker.md`。比例按视口算（`clientHeight`），跟字号与窗口大小无关——同一个 20% 在任何字号、任何窗口上都是同一段锚点。比例在 `scroll { overlapPercent N }` 里调（机器层写 `~/.config/mudra/local.kdl` 同样生效），临时想换一次就写数字前缀：`30 SPC` 留 30%（上限 95%，免得步长归零）。`space` 是配置里写空格的拼法（KDL 的节点名不能是裸空格），面板里显示成 `SPC`——空格本身在键列里是看不见的。别名只影响显示与默认键：`keybindings` 里写一条显式绑定，永远压过默认键和别名。

**机器层可以整套搬走，`none` 用来拔键。** 上表就是**内置默认**：这套布局（esdf cluster、
平键半页、shift 整页、`w`/`r` 历史、`s`/`S` hints、`f` 重载）写在 `content.js` 的 `COMMANDS` 里，
本机不再需要 `keys` 块——`~/.config/mudra/local.kdl`（git 忽略）只剩 `browser` 那一段。
机器层只在你要改的时候写。
`none` 是"这个键什么都不做"：**不写它，空出来的键会掉回内置默认**——`hint` 的 `defaultKey` 就是
`w`，所以一个把 hints 挪到别处的映射如果不把 `w` 绑成 `none`，hints 会同时挂在两个簇上
（实测：hints 只在 `a` 上时，按 `w` 仍出 44 个标签）。搬动一组键时，记得把旧位置逐个绑成 `none`。

`x` / `c` 是**在表里走**，不是"按窗口焦点猜下一个"：请求带上发送者自己的地址，mudrad 用
地址在 store 的活页里认出这是哪一行（先试 tabId，但它不是 CDP target id，实际由地址命中），
再在这张表里取相邻那一行，`/focus_page` 的两件事照旧（CDP activate + 窗口前置）。所以焦点
谎言（窗口管理器刚抬过谁）不会让键走到别处——实测从同一个页面连按两次 `c`，两次都落到同一
目标，哪怕第二次按下时窗口焦点已经跟着变了。找不到自己时，向前从表头起、向后从表尾起，而
不是随便挑一页——错的猜法也会成功聚焦一页真页面，这种故障没人会报。只有一页时它答
"only one open page"，不装作走了一步。
`x`/`c`/`z` 是一簇：走是重复动作，关是一次性且不可逆，所以关从 `x` 挪到了 `z`，让关需要一次
刻意的伸手。

`:q` 关的是**说这句话的那个 tab**：service worker 直接 `chrome.tabs.remove(sender.tab.id)`，
不做 URL 匹配（mudrad 的 `/close_page` 收的是子串，会认错页）。mudrad 的 watcher 收到
`Target.targetDestroyed` 自己把 page 行标 closed，不需要扩展回报。

**控制台页（`mudra ui` 那个窗口）不接 `:q` / `z`**：它答「the console closes with its window」。
控制台是唯一的窗口视图，误按一个键就把它关掉，等于把手里的地图扔了——关它属于窗口动作，
交给窗口管理器。

## 填密码（`b` / `:fill-password`）

`b` 不读任何密码：它把 `mudra:fill_password` 事件发给 mudrad，由**声明了该事件的 guest**
（`scripts/guests/bw_fill.py`，经 `rbw` 读 Bitwarden）作答，值再回到页面，由内容脚本用原型
setter + `input`/`change` 事件填进聚焦的密码框（用户名框空着就一起填）。地址栏里也不写仓库
路径：guest 的名字和留存策略在 `config.kdl` 的 `extensions` 组。

匹配只按 **URI host**，绝不按条目名——这个库里 `rbw get github` 会答 "multiple entries found"
（五个 github 账号）。多条候选时用页面上**已填的用户名**收窄；仍然多义就报错，不猜（填错密码
比不填糟得多）。没有 guest 声明、15 秒内没答、库里没这条，都在状态栏上落一行字。

guest 不常驻：按 `b` 时才起（`python3` 冷起 16ms，一次 `rbw list` 138ms），答完 60 秒无人
再问就自己退。命令行同样接受驼峰与短横线两种写法（`:fillPassword` ≡ `:fill-password`）。

## 键序列与键位表

`y` 不单独成命令，它是**序列开头**：按下去之后状态条上方弹出一枚小菜单（`y y` 复制地址、`y t`
复制标题），等第二个键，最多等 `sequence { timeout }`（默认 1200 ms）。第二个键命中就执行并关掉
菜单；按 Esc 放弃；按别的键则当作序列没开始过、照常执行（不会吞键）——吞掉的键普通用户读作
"键没了"，这是不可接受的。等待期间没有模式切换：仍是 normal，只是下一键先由序列消费。

菜单和 `?` 的键位表是同一个组件（`mudra-menu`）：右下角、紧贴状态条上沿、宽度随内容、高度上限
`66vh`，超出就在菜单内部滚动（2px 纯滑块，与命令面板同一套规则）。配色也直接用命令面板那组
`cmdBg`/`cmdOpacity`/`cmdFg`——淡黄毛玻璃只有一份定义，改一处三处一起变。`?` 列出全部绑定
（含当前 `keybindings` 覆盖后的实际键）、两个序列、`:`、`Esc` 与数字前缀。

**键位表分区读，不按字母排。** 每条命令在 `COMMANDS` 里带一个 `group`，面板按固定分区顺序
（`move` / `lines` / `links` / `mode` / `page` / `address` / `command` / `other`）成段渲染，
段内保持定义顺序——一个键盘布局里最要紧的信息是"哪些键属于一簇"，按字母排会把它打散
（`e` `E` `d` `D` `s` `f` 这六个别名/半屏配对，字母序下会碎成 `d D e E f s`）。
分区标题是行内的小号大写标题（不是行，不占键列）；空分区不画标题，否则读起来像功能缺失。
没有归类的命令落进 `other`、写错的键落进 `unbound`——藏一条绑定和坏一条绑定在用户眼里一样。

复制走 `navigator.clipboard.writeText`；页面上下文被拒时（部分 `chrome://`、`file://`）退回隐藏
textarea + `execCommand("copy")`。成功与否都在状态条上落一行字（`copied url: …` / `copy failed`），
复制失败静默是查不出来的。

## 配置

值存在 mudrad 的 store 里（`settings` 表，一行一个键），默认值写在 `config.kdl` 的 `default { }` 块中，daemon 启动时读一次。`chrome.storage` 不再是配置的一环：`
/config` 给出的就是"文件默认 ← `local.kdl` ← store"合并后的结果，窗口打开时读它，之后靠推送更新。客户端仍保留一份内置默认（`shared/lib.js` 的 `MudraConfig.defaults`）作 daemon 不可达时的兜底。

`hintChars`（字符池，顺序即分配顺序；默认 `asdfghjkl;qwertyuiopzxcv`，含 `;`，池里每个
字符都必须能敲进去）、`hintFontSize`、`statusHeight/Font/Fg/Bg`、
`insertFg/Bg`、`hintFg/Bg`、`hintBorderColor`、`hintBorderWidth`、`hintBlur`（控制台里这几项都在 `hint` 段下：`fg`/`bg`/`borderColor`/`borderWidth`/`blur`——标签的边框与模糊是自己的，不再借 `status { blur }`）、`hintOpacity`（默认 0.42——标签是毛玻璃，页面的字透过来但被模糊掉；1 退回不透明的小块，0.3 更透、白字开始吃力）、`hintTextUpper`（开关，默认 false——hint 标签的文字用大写字母显示；字符池仍是小写，变的只是画出来的字形）、`railUpper`/`railRight`（控制台侧栏的开关，在文件里自成一节 `rail`：`upper` 默认 true 用大写，`right` 默认 false 放左缘——左边的标签逆时针旋转、自下而上读，右边的顺时针旋转、自上而下读，旋转跟着边而不是另开一项）、`statusBlur`（默认 12，状态条、命令面板与 hint 标签共用）、
`cmdBg`/`cmdFg`/`cmdOpacity`/`cmdScrollbar`（命令面板的色相、文字色、alpha、候选列表滚动条宽度 px）、
`progressHeight`（默认 2）/`progressColors`（纯色填充，颜色随进度从首色走到末色；默认 `oklch(0.832 0.159 83), oklch(0.765 0.158 110.8)`，黄→绿）、
`seqTimeout`（序列等待毫秒数，默认 1200）、
`keybindings`、`scrollStepLines`（默认 1）、`pageOverlapPercent`（默认 20）。

控制台主题在 `console` 段（`bg`/`fg`/`panel`/`chip`/`line`/`muted`）：面板把自己的 CSS 变量写在 `:root` 上，`Theme::apply` 一次写入，样式表里 `var(--bg)` 这些直接用；改一条颜色当场重绘，不用刷新。没配的键保持样式表里的内置调色板。

`export` 组不进 store：导出目录与规则由 mudrad 每次导出时直接读 `config.kdl`，`:set` 改不到它们；用法见 `docs/EXPORT.md`。

**改一个键，所有窗口立刻生效**：写入先进 store，再由 daemon 广播。顺序是固定的——`/setting_set`、`/setting_unset`、`/setting_reset` 先落库，然后往 9300 的 WS 上发一帧 `{"config": {key: value|null}}`，**只带这次动的键**（重置带的是恢复后的文件值，交还则是 `null`）。每个窗口各持一条这条 socket：内容脚本收到帧就 patch 本地那份配置、重写 CSS 变量（`MudraStyle.apply`）、重画状态条与进度条；控制台页面收到同一帧，把 `console*` 那几个键写到 `:root` 上。所以改一条颜色，状态条、命令面板、已经开着的菜单、已经画出来的 hint 标签、控制台自己的底色一起变，不刷新、不重读整份配置。前提是这些面**都从 token 取值**：命令面板、菜单、hint 标签的底色 / 前景 / 环 / 毛玻璃全是 `var(--mudra-…)`，一处改写即全体重绘；反过来，把 `hintBg` 这类值在绘制时拼进 `style.cssText`，就等于把颜色钉死在那一笔上——它只随下一次绘制更新，于是「改完得关掉重开」。新开的窗口走另一条路：打开时读一次 `/config`，读到的是当下 store 的值。

**分层**：`config.kdl` 的 `default { }` 是出厂默认（bar / hint / console / command / progress / sequence / scroll / ui），`~/.config/mudra/local.kdl` 是机器层，store 是这个人在控制台里改出来的值；三者逐键合并，后者覆盖前者。`default` 之外的块（`browser`、`extract`、`extensions`、`server`）决定启动与规则，运行中的浏览器听不到，所以它们不属于控制台、也不受重置影响。

**重置**：控制台每一段的标题右侧有个 `↺`，点它就把该段所有键上的 store 行删掉，值回到 `default { }` 里的数——广播里带的就是这些数，所以屏幕上当场回到默认。重置只认启动时读到的默认值：改 `config.kdl` 需要重启 daemon 才生效，store 才是活的那一层。

**`:set` / `:unset`**：地址行写的是同一个 store。`:set key value` 走 `/setting_set`（值要按类型解析，`keybindings.x=y` 以 JSON 文本存成一行），`:unset key` 走 `/setting_unset` 把键交还给文件值；两者都通过同一条广播回到所有窗口，包括敲命令的这个。

**状态栏形态**：一个页面被 mudrad 记录时（daemon 的 `/ctx_status` 认得出它的行），栏是全宽的
单行条（`#mudra-bar`，`left:0; right:0`）：**左边是这一页自己的控件**——同一行三样，和 console
里那一行标题上的三个是同一套语言：
- **已读状态**：`●` 未读 → `✓` 已读 → `◉` 固定（`set_state`），再点回到未读；
- **两个 rank**：`★` 重要、`🔥` 紧急，一枚标记带分值，悬停弹出一张**朝上**的五格卡（栏贴底，卡只能向上；
  console 的表头朝下、行里的 meta 朝右，是同一组件的三种 `place`），点当前那一格清掉；
- **tag**：已分配的胶囊（末级名，`✕` 去掉）加一枚 `＋`：打开 tag 森林的选择器，一行一层——根只展开、
  `›` 进下一层、`‹` 回上一层，点一行加/去；tag 的创建、改名、移动仍只在 console 的 tag 树里做。
这三样不是页面自己画的：`frontend/shared/ui.js` 里是 Solid 组件（`Mark`/`RankFuse`/`Capsule`/`TagPicker`），
和 console 共用同一套类名与几何（`.capsule/.seg/.cp-x`、`.fuse/.fuse-card/.fuse-pick`、`.menu/.frow/.fitem/.fgo`）；
右侧仍是原来那段状态：`title · url · 滚动百分比`（消息态改成一整行提示）。
没有 `page_id` 的页面（console 自己、mudrad 没记的页）和 `status { actions false }` 时，栏退回**右下角
单行 chip**：宽度随文字长（上限 `70vw`）、四角 4px 圆角、**只显示右侧那段状态**，模式只从底色色相看出来。
写操作是乐观的（先改这一枚，daemon 的 `/ctx_status` 回来再校准），失败就退回原样并在栏上留一行字。
**颜色**：chip 底色默认 `oklch(0 0 0 / 0.1)`（insert 模式 `oklch(0.931 0 0 / 0.1)`），
**alpha 写在颜色里**，没有第二个透明度旋钮——`status { opacity }` 已被删除：它接管 A 通道后，
配置里写的 alpha 和控制台色卡的 A 滑块都失效了，一个数两个旋钮，颜色那个输。毛玻璃半径是
`status { blur }`（`0` = 只留半透明），hint 标签有自己的 `hint { blur }`。
**命令模式是另一块面，颜色也是它自己的**：`:` 弹出居中浮动面板（`#mudra-cmdpanel`：上沿
`100vh / 3`、最大高度同为 `100vh / 3`（到 2/3 处为止）、宽 `50vw`、6px 圆角 + 投影），输入行
（`#mudra-cmdline`）在面板顶部，候选列表（`#mudra-cmdbox`）占满余下空间并在面板内滚动。
颜色走 `command { bg … fg … opacity … }`：`bg` 是**色相**（默认 gruvbox 淡黄 `oklch(0.956 0.055 96.2)`），
alpha 由 `opacity` 单独接管（默认 0.62），`fg` 默认深灰 `oklch(0.344 0.007 48.5)`。**色相与 alpha 分开是
为了让毛玻璃真的看得见**——alpha 接近 1 时 `backdrop-filter` 照样在跑，但 8% 的透光量等于
没有；要更虚化就调低 `opacity`。候选列表的滚动条是 `scrollbar` px 宽（默认 2）的**纯滑块**：
无轨道、无边框、无圆角，滑块色 = `fg` 的 15% alpha（比面板底色只深一点）。面板带 `statusBlur` 毛玻璃；面板开着时
chip 隐去（`visibility:hidden`），免得两处读数。`insertBg`/`insertFg` 只影响 insert 模式下的 chip。
文字色默认深灰 `#666666`；写 `"auto"` 则按背景色算 WCAG 相对亮度、取黑/白里对比度高的
那个（alpha 不参与判色——半透明下真实底色是网页内容，静态算不出来，所以按配置的色相判）；
写死别的颜色即锁死。**hint 标签（`s` 的小方块）也是毛玻璃**：底色 `hintBg`（默认 gruvbox
暗灰 `oklch(0.277 0 0)`——亮色配低 alpha 只显得发白，暗色配模糊才读得出"玻璃"）、alpha 走
`hint.opacity`（默认 0.42——页面上的字透过来、被 `status { blur }` 糊掉，白字仍要一眼读到），
模糊半径与 chip、命令面板共用；边缘另有两道一像素线（暗灰 0.45 的外环 + 白 0.2 的内亮），
否则这个 alpha 下看不出标签到哪里为止。文字色按 `hintFg`（`"auto"` 时按 `hintBg` 亮度取黑/白，
暗底色即白字）。insert 模式的多输入框 picker 用同一套。

**加载进度条**：页面顶部一条 `progress { height … colors … }` 的横条，默认 2px 高。填充始终是**一个纯色**，
颜色按当前宽度在 `colors` 的首色走到末色（默认 `oklch(0.832 0.159 83), oklch(0.765 0.158 110.8)`，黄→绿；
逗号分隔的停靠点，多于两个时中间的点只把斜坡折一下，一个色就是纯色）。它由 content script 在
`document_start` 挂上，所以覆盖整段加载：宽度由 CSS 过渡推进（0 → 72%，2.4s 缓动；没有进度 API，只有
load 事件），颜色每帧读一次盒子宽度、跟住填充前沿；`load` 后补到 100% 再淡出移除，20 秒还没加载完
就当作结束。`height 0` 等于关掉。

**命令行不是 `<input>`**：`#mudra-cmdinput` 是 `contenteditable="plaintext-only"` 的 div。原因不是审美——Chrome 会在任何它认得出名字的文本控件上方弹自带的补全下拉（autofill / 输入历史），那个菜单正好盖在候选列表上，而没有任何属性组合能长期压住它；contenteditable 根本没有原生 autofill，所以第二个菜单不可能出现。代价是 caret、取值、粘贴都要自己实现（`MudraLine`：`value()` 取 `textContent`、粘贴/拖放只收纯文本、Enter 归宿主用来选候选）。

**元素查询和滚动目标都穿透 shadow root**：`chrome://settings`、`history`、`downloads`、`flags` 这些 WebUI 页把内容放进层层 shadow root（`flags` 实测 655 个），网站也越来越多这么干；`document.querySelectorAll` 只看 light DOM，会报"页面上没有链接"。所以 `s` 的候选集、`i` 的输入框集都走 `deepQueryAll`（递归进 `shadowRoot`）。滚动同理：`window.scrollBy` 在 WebUI 上滚不动任何东西，滚动目标由 `scrollTarget()` 解析——文档自己能滚就用它（绝大多数网站，零成本），否则在视口中心做命中测试、沿 flat tree（`parentElement`，再退到 shadow host）找到第一个真正在滚的容器；结果缓存 500ms，因为状态条每次滚动事件都会重算百分比。状态条的滚动百分比跟的就是同一个目标。

**`chrome://` 页面上的脚本由 SW 注入，不写进 manifest 的 matches**：`content_scripts.matches` 里出现 `"chrome://*/*"` 会让 Chrome 在**没带** `--extensions-on-chrome-urls` 的启动方式下直接拒载整个扩展（`Invalid value for 'content_scripts[0].matches[1]': Invalid scheme.`）——结果是浏览器里没有扩展 + 启动报错气泡。同一个 pattern 写在 `host_permissions` 里是合法的，所以改成：manifest 只声明 `<all_urls>`，SW 监听 `webNavigation.onCommitted`，对 `chrome://` 的主框架用 `chrome.scripting.executeScript` 注入 `shared/lib.js` + `extension/content.js`（顺序不能反，content.js 用 lib.js 定义的全局）。缺开关时只有这一个调用失败并被 catch 成一条日志，扩展照常加载——正常页面不受影响，`chrome://` 页面只是没有键位。

**`--extensions-on-chrome-urls` 必须配 `--test-type`**：这个开关在 Chromium 的 bad-flag 名单里（它确实给了扩展更大权力——能改 `chrome://settings`），所以每个窗口顶部会永久挂一条 infobar：「You are using an unsupported command-line flag: --extensions-on-chrome-urls. Stability and security will suffer.」。在 `--app=` 窗口里它直接压在页面内容上，虽然能点 × 关掉，但每次启动都回来。`--test-type` 只抑制这条启动提示，开关本身照常生效（crbug 40205764、41109334）；像素验证：同一页面同一 profile，不带 `--test-type` 时窗口顶上有条，带上之后页面内容顶到窗口上沿。

cmd 模式就地修改（写入 storage，立即生效，重启实例保留）：

```
:set scrollStepLines 5        # 空格分隔
:set pageOverlapPercent=30    # = 连接等价
:set keybindings.u=pageUp     # 键位覆盖；off/- 解绑
:set                          # 裸调用：状态栏列出全部配置
```

- 数字/布尔自动判型，其余按字符串；未知 key 提示 `unknown key`。
- `keybindings.<key>=<command>` 是覆盖 `defaultKey` 的通用机制——换键、互换、
  解绑都走它（如 `:set keybindings.u=pageUp` 后 `u` 即上翻页）。
