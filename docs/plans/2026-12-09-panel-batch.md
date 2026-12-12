# 面板批次：图标、惰性加载、行距、胶囊、三级菜单、排序图标

日期：2026-12-09　状态：1–6 已实施并实测；剩余项见文末"待办"

实施记录（2026-12-09/10，面板已部署，逐条实测）：
- ① `.act` 三态换图完成；② 扁平化 + 每批 30 行完成（420px 视口实测 30→60→90）；
  ③ 行距三档 `≡` 按钮完成（1/2/5px，落 `ui/row`）；④ 行内胶囊与 ＋ 收到 16px 完成；
  ⑤ 过滤胶囊三级菜单完成（悬停出列，缺列不画，点选即"切"）；⑥ 排序改图标组 + ↑↓ 完成。
- ⑦ 快速切换已完成（2026-12-10）：fluxen 的 interval 加 `quick`（布尔），内部存"刚放下的值"，
  非空时点头部 = 暂存并置空，空时点头部 = 取回；面板头部两个阈值 chip 传 `quick`（一次点掉过滤，
  再一次恢复），行内评分 chip 不传（仍靠点中同一枚 rung 取消，防误触）。reflux 门 15/15，其中
  两条专测"放下 / 取回"。
落点：`crates/mudra-panel/src/lib.rs`、`crates/mudra-panel/styles.css`、
`crates/tag-forest/src/leptos.rs`（仅第 4 条可能触及）

## 1. 状态位图标：关闭 = 空心方块，删除 = X

现状（`page_node` 的 `.act` 槽，lib.rs:1161 起）：窗口活着是文字 `⨯`；已关闭是
撕页 SVG；已关闭且被 pin 是素框 SVG + `disabled`。

改法：

| 行状态 | 图标 | 点击 |
| --- | --- | --- |
| 窗口活着 | 空心方块（16px、1.2 描边） | `/close` |
| 已关闭、未 pin | X | `/delete` |
| 已关闭、被 pin | 空心方块，`disabled` | 无（title 说明先取消 pin） |

X 与空心方块都画成 SVG，和 check/圆环同一套描边，不再混用字形与图形。
被 pin 那一格沿用"这行在、没事可做"的方块，语义不变（store 侧拒绝删除的规则见
`lifecycle::delete_page` 与 `a_pinned_page_cannot_be_deleted`）。

验收：三种状态各取一个真实行，核对 DOM 里的 `path`/`text` 与 `disabled`。

## 2. 惰性加载：每批 20–50 行，尾部可见时自动加载

现状：`/ctx_pages {q}` 一次返回全部页面（`control.rs:1037` 起），面板 `For` 全量渲染
（lib.rs:1010 附近）。今天 58 行无所谓，行数上千时 DOM 与渲染成本线性上升。

改法（客户端预算渲染，先不做服务端游标）：

- 渲染时按深度优先计数，第 `limit` 行之后不再渲染（其子树一并跳过）。
- `.tree` 末尾放 sentinel；`IntersectionObserver` 命中 → `limit += batch`。
- `batch = 30`（落在 20–50 之间），筛选/搜索/排序键变化时 `limit` 复位到 `batch`。
- 预算用尽但还有行时，sentinel 保留；全部渲染完 sentinel 移除。

后续（不在本批）：服务端分页 `/ctx_pages {limit, after}`，需要 store 侧有序游标。
只在实际 payload 成为瓶颈时再做——现在一次 round trip 的成本远小于把它拆开的复杂度。

验收：58 行数据下初始 DOM 行数 = 30；滚到底 → 60（即全量）且 sentinel 消失；
切换筛选后回到 30。

## 3. 行距可调

现状：行高由 `.ncard { padding: 2px 10px }` 决定（styles.css:145）。

改法：`.ncard { padding: var(--rowpad, 2px) 10px }`，`--rowpad` 写在 `main.tree` 上。
入口是头部 `rankctl` 附近的一个图标按钮，循环三档：紧凑 1px / 标准 2px / 宽松 5px，
存 `localStorage` 的 `ui/row`。

验收：切换后 `getComputedStyle(.ncard).paddingTop` 随之变化，刷新后保持。

## 4. 胶囊更紧凑（和 chip 同尺寸）

现状：`.chip`（tag-forest `leptos::chip`）比行内 rating chip（`.thr`/`.rk`）大一圈。

改法：`.chip { font-size: 11px; line-height: 1; padding: 2px 6px; }`，使高度与 `.thr`
对齐。

验收：实测 `.chip` 与 `.thr` 的 `getBoundingClientRect().height` 相差 ≤ 1px。

## 5. 过滤胶囊：只显示当前级别，悬停出三级菜单

现状：`group_leaves`（lib.rs:1746）把所有 tag 叶子按前缀分组后全部平铺成 chip。

改法：

- 胶囊文字只显示"当前级别"：已选 tag 所在层级；没有选择时显示根层。
- 悬停 → 固定定位卡片（与 picker 同一套浮层做法），三列：**父级候选 | 当前级候选 |
  子级候选**；某一级不存在就不出那一列。
- 点选某列里的 tag：这一列成为新的"当前级"，胶囊文字随之更新；同级仍可多选。

待定：点父级候选时，是把整条路径替换为以它结尾的当前级，还是只切换层级、保留已选子项？
初版取"替换成以它结尾的当前级"。

验收：悬停只出现应有的列数（根层 2 列、末层 2 列、中间 3 列）；点选后胶囊文字变化；
`filters` 落到 localStorage。

## 6. 排序菜单图标化

现状：`<select class="sortsel">` 三个文字选项（recent / importance / urgency），排序在
客户端做：`rows.sort_by`（lib.rs:594），降序 + 以打开时间兜底。

改法：

- 三个图标按钮：秒表（时间）、星（重要性）、火焰（紧急性），与 rank chip 同一套图形。
- 右侧"同组"开关：见待定。
- 再右侧 ↑/↓ 方向按钮：翻转升/降序（默认降序，即"新/大在前"）。
- 状态存 `ui/tree`：低位是排序键，新增方向位与同组位。

待定：**"同组"的确切含义**——现状排序本来就是"同一父节点下排序"，父子不会被拆散。
若"同组"指这个，那它已恒成立，按钮就没有意义；所以大概率指"同一 tag 的行排在一起"
（即按首个 tag 分块后再按所选键排序）。实施前需确认。

验收：点图标切换排序键、点箭头翻转次序，DOM 行序随之变化；刷新后保持。