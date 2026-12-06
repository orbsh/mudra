# ADR: 控制台吃的是增量推送，不是一个"去重拉"的提示

> **Languages:** [English](ADR-console-delta-push.md) · 中文（主文档）

日期：2026-12-05　状态：**Accepted，已实现**；其中**传输**那一半在次日被推翻——动词现在走 socket（`ADR-console-ws-rpc.md`）。这里成立的是推送形状：行，不是失效提示。

## 问题

面板写完一个操作，然后等一个数字。`:9300` 上唯一推送是 `{"epoch":N}`；数字一变，面板就把 `/forest` 和 `/ctx_pages` 整个重拉（`crates/mudra-panel/src/lib.rs:255`，而 `:331` 的写路径根本没有本地应用路径）。因此一次点击就要付一整轮 shape，而且代价随档案增长。

在活着的守护进程上量的（136 个 page、12 个 context、库里总共 1 条 tag 边）：

| 读 | 页数 | 耗时 | 载荷 |
|:--|--:|--:|--:|
| `/forest` | — | 17–23 ms | 3.5 KB |
| `/ctx_pages` ctx=work | 5 | 28 ms | 1.2 KB |
| `/ctx_pages` ctx=inbox | 105 | 220 ms | 33 KB |
| `/ctx_pages` all | 136 | 295 ms | 40 KB |
| `/ctx_pages` ctx=default | 0 | 16 ms | 22 B |

这个读随页数线性增长，而每页那一项属于 store，不属于 join：`/ctx_pages` 每页一次 `scan_*`（`tags_of_page`，取该行的 `tag_ids`）、每个实例一次（`pages_of_instance`），于是一个 139 行的答案做了 **153 次扫描服务 139 行**（1 + 13 + 139），而 `page_tag` 表里总共只有一条边。每次调用都新开 snapshot 和 range 迭代器（`fjall_backend::scan_range` → `db.snapshot()`），代价由这次 setup 决定，而不由命中多少行决定——干净的新库上一条有界 range 是 1.7 µs、点查 0.9 µs，而对活库做同样的调用，在这台机器上采到的状态里是 2–6 ms，比引擎自己的基线差三个数量级（矩阵记录在 `okm-core/examples/scan_cost.rs`）。`url_hidden` 也确实在每行重读三层配置——真缺陷，现在缓存了（每层一次 stat，不再解析），但它不是全部。

测量注意事项（写出来是因为这份 ADR 自己犯过一次）：这些墙钟数字随机器负载与构建 profile 漂移。下面的 `9.4 s`／`936 ms` 来自一份库副本、**debug** 构建，且当时同一台机器上还有 benchmark 在跑；那不是 release 成本。

被它换掉的设计正好相反。`docs/WS-SYNC.md`（Python 时代）广播的是写本身——`['tag_add', 2, 3]`——各面板按 id 重放，只有初始化那次是全量。Rust 重写留着 socket，把命令换成了一个计数器，于是"增量"变成了"全部重取"。这不是一个决定：帧通道成了唯一的入口（`daemon.rs:527` 只匹配 `Binary` 和 `Close`，文本帧落空），epoch 数字是旧设计剩下的壳。

这一条值得直说：写路径从来不是成本（loopback POST，建连约 0.2 ms）。成本在推。

## 决定

**一张命令表，一个携带变更的推送。**

1. `/verb` + JSON args 经 `Controller::handle` 仍是唯一的命令面。CLI、面板、扩展都调它。传输不属于这个决策：写这份 ADR 时是 HTTP，现在是 socket（`ADR-console-ws-rpc.md`），处理函数与载荷不变。
2. 每次 store 写都记录它碰到的 page / tag id（`MudraStore::take_touched`）。每个写突发结束后，守护进程把这些行 shape 出来——与 `/ctx_pages`、`/forest` 提供的是同一种形状——广播**一帧**：`{"epoch":E, "pages":[…], "gone":[…], "roots":[…]}`。
3. 面板按 id 应用：换一行、插一行、删一行，或以根 id 替换整棵子树。只有三种情况它拉 `/forest` + `/ctx_pages`：启动、重连、以及服务端说这次变更没能 shape（`{"resync":true}`，广播落后时发）。
4. shape 留在节点上。面板应用的是守护进程算好的行，它不为了自己推导而去重写任何 store 规则。
5. 改了面板不渲染的东西的写，仍然发 `{"epoch":E}`；面板对它只拉一次 `/forest`（头部的 `current` context 在那里）。这种情况永远不拉 pages。
6. `/ctx_pages` 的 join **每次调用各付一次**：一次扫描取 page 行（按实例分组）、一次扫描取 tag 边（按 page 分组）、排除表解析一次而不是每行一次——成本在迭代器，不在行。delta 的成形用同一份批量 tag 表。

## 代价

- 一次点击在一帧内收敛：只有那一行（约 250 B）。300 ms 的读离开热路径，读本身也从 **295 ms 降到 37 ms**（随后因为排除表不再每请求重解析，降到 22 ms：3 次扫描代替 153 次）；一次写连同它的 delta 端到端约 20 ms。机器安静时这些读本身是亚毫秒（`/forest` 0.26 ms、`/tags` 0.27 ms）——`/ctx_pages` 剩下的 22 ms 是它自己的主体加 store 锁，那是下一个要插桩的地方，不是扫描成本。
- 后台写也产生增量：开一个标签页、3 秒轮询改了一次标题、一个实例被回收。面板不再因为 Chromium 改了个文档名就重拉 40 KB。
- store 的每个写方法各多一行 `touch`。失效模式是明确的：漏了 touch 的写路径什么都不发，面板会停在上一个状态，直到下一个事件——所以有一个 store 测试断言每种 page/tag 写都记录了自己的 id。
- shape 在写锁内计算（行是握着 guard 读的），一个突发比写本身多花几百微秒。仍然单写者、仍然不加第二把锁。
- epoch 保留下来做排序与重同步标记，不再是内容：每帧都带 epoch，面板据此知道自己漏了帧。
- 推送不再经 `Runtime::notify`。发布只在每个写突发结束时发生一次，位置是持有 store guard 的那处（HTTP shell、watcher 循环、调度器回收步、resume、host 的日志 bump）。`notify` 留着，是控制层"这个动词写了"的报告——fake 断言它，真 runtime 与它无关。

## 为什么不

- **命令走 WS socket**（Python 时代的形状）。做得到——socket 收文本，handler 转给 `Controller::handle` 就行——但它不能替代本 ADR：WS 命令仍然得告诉**别的窗口**变了什么，而发给发送者的应答不是 shape 好的行。它会在 HTTP 旁边多出一条传输、wasm 里多一张请求/响应对应表（面板要消费 `create_tag` 的 id）、多一条错误帧路径，换的是 loopback 上约 0.5 ms。动词表本身已经是共享的——那才是 HTTP 算命令面、而不只是浏览器便利的原因。
- **只发 id 的失效**（`{"pages":[3]}`，面板再去拉那一行）。省字节，多一次往返和第二条 shape 路径（得有一个"按这些 id 取行"的动词），而省下的行也就约 250 B。
- **只修 `/ctx_pages`**（300 ms → 37 ms）而保留全量重拉。点击会变快，但每次写仍然要发 40 KB、重建每一行——而且 40 KB 随档案增长，那才是缺陷本身，不是它的量级。
- **定时全量 diff 发布**（定时 shape 所有行，只发变化的）。每次写都是 O(档案)，还要存第二份行；store 本来就知道自己写了什么，问它是免费的。
- **面板侧重放命令**（`WS-SYNC.md` 的原始规格）。它把 store 的语义复制进了 wasm：每个动词都要有一份本地实现，还必须始终与 store 的规则一致（replace 时的 tag 过滤、幂等 create、删除不变量）。服务端算这些行与为一次读算它们是同一份成本，而且不会漂移。

## 暂不做

- tag 删除的增量：没有删 tag 的动词，所以 `roots` 只有替换与新增。
- WS 命令传输（见上）。
- 多写者：store 仍是单写者、一把 mutex。