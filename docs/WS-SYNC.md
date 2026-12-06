# WS 推送协议：增量帧

> 面板侧的契约在 `crates/mudra-panel/src/remote.rs`（解码），守护进程侧在
> `crates/mudrad/src/delta.rs`（成形）；为什么不是命令广播、为什么读写仍走 HTTP，
> 见 `docs/ADR-console-delta-push.md`。

`:9300` 是控制台唯一的下行通道，它**携带数据**——一次写碰到的那些行——而不是一个让人去重拉的信号。

## 帧

全部是文本 JSON，三种形状：

| 帧 | 含义 |
|:--|:--|
| `{"epoch":E}` | 连接建立时的 hello；或一次只改了面板不可见区域（头部的当前 context）的写 |
| `{"epoch":E,"pages":[…],"gone":[…],"roots":[…]}` | 增量：按 `id` 插入或替换的 page 行、要移除的 page id、要整体替换的 tag 根子树 |
| `{"epoch":E,"resync":true}` | 广播落后、有帧被丢：客户端重拉 `/forest` + `/ctx_pages` |

- `pages` 与 `/ctx_pages` 的行是同一形状（`control::page_row`），`roots` 与 `/forest` 的根是同一形状（`control::build_root`）。同形是有意的：补丁出去的行与拉回来的行不可能漂移。
- `gone` 是移除信号：行被删、找不到、或落在 `pages.exclude` 里——都是"面板不该有它"。
- `epoch` 只做排序与去重（面板丢弃 `epoch <= 已应用` 的帧），不再表达内容。

## 生命周期

1. 连接建立：服务端先发 `{"epoch":E}` hello，再进入增量流。面板启动时自己拉一次全量，hello 只用来定序。
2. 每个写突发结束（HTTP 动词返回、watcher 处理完一个 CDP 事件、标题轮询、实例回收、resume）：守护进程把 store 记下的 touched id 成形成**一帧**，广播给所有连接（含发起者）。
3. 读不产生帧：epoch 没变，就没有话要说。
4. 慢消费者：`broadcast` 队列溢出时服务端发 `resync`；断开重连由面板自己补一次全量。

## 多面板

广播扇出给所有连接，所以两个控制台窗口各自打补丁、各自收敛，没有"谁在写、谁该刷新"的分工。帧是行而不是命令，因此不存在各面板重放同一条命令却推导出不同结果的可能。

## 一个已知的边界

提交了一个查询（`Enter`）时，面板的列表是服务端的 recall 子集；这时的 page 增量不补丁而是重拉（`lib.rs` 的 `on_delta`），否则会插进被查询排除的行。这是唯一"有推送仍然读一次"的模式。

## 历史

Python 面板时代这条 socket 广播的是**命令本身**（`['tag_add', tagId, pageId]`，各面板按 id 本地重放）；Rust 重写把它换成了 epoch 数字、读写全部回到 HTTP，于是每次写都要整表重拉。`ADR-console-delta-push.md` 记了那条路为什么被换掉、以及为什么没有回到命令重放。