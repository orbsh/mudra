# WS 协议：增量帧与动词

> 面板侧解码在 `crates/mudra-panel/src/remote.rs`，守护进程侧在 `crates/mudrad/src/daemon.rs`
> （`ws_answer` 收动词、`delta.rs` 成形推送）；决策见 `docs/ADR-console-ws-rpc.md`
> 与 `docs/ADR-console-delta-push.md`。

`:9300` 是控制台与 CLI 的唯一通道，两个方向：**下行**携带数据（一次写碰到的那些行），**上行**携带动词请求。`:8899` 仍是扩展 service worker 与 `curl` 的入口。

## 帧

全部是文本 JSON，五种形状：

| 帧 | 方向 | 含义 |
|:--|:--|:--|
| `{"epoch":E}` | 下 | 连接建立时的 hello；或一次只改了面板不可见区域（头部的当前 context）的写 |
| `{"epoch":E,"pages":[…],"gone":[…],"roots":[…]}` | 下 | 增量：按 `id` 插入或替换的 page 行、要移除的 page id、要整体替换的 tag 根子树 |
| `{"epoch":E,"resync":true}` | 下 | 广播落后、有帧被丢：客户端重拉 `/forest` + `/ctx_pages` |
| `{"id":N,"verb":"/set_tags","args":{…}}` | 上 | 一次动词请求 |
| `{"id":N,"ok":true,…}` / `{"id":N,"ok":false,"err":"…"}` | 下 | 它的回答——与 HTTP 面写出的 JSON 同一份，多一个 `id` |

- `pages` 与 `/ctx_pages` 的行是同一形状（`control::page_row`），`roots` 与 `/forest` 的根是同一形状（`control::build_root`）。同形是有意的：补丁出去的行与拉回来的行不可能漂移。
- `gone` 是移除信号：行被删、找不到、或落在 `pages.exclude` 里——都是"面板不该有它"。
- `epoch` 只做排序与去重（面板丢弃 `epoch <= 已应用` 的帧），不再表达内容。
- 带 `id` 的帧是回答，不带 `id` 的帧是推送；面板靠这一条分流，推送永远没有 `id`。
- 二进制帧不属于这个契约：它是 okm `NestStorage` 的入口（`d.nest.apply`），与动词通道并存、互不干扰。

## 生命周期

1. 连接建立：服务端先发 `{"epoch":E}` hello，再进入增量流。面板启动时自己拉一次全量，hello 只用来定序；启动的动词会排在 `OPEN` 之后（`OPEN` 之前发帧浏览器会抛 `InvalidStateError`）。
2. 每个写突发结束（动词返回、watcher 处理完一个 CDP 事件、标题轮询、实例回收、resume）：守护进程把 store 记下的 touched id 成形成**一帧**，广播给所有连接（含发起者）。所以发起写的那次调用只等动词本身，数据随帧回来。
3. 读不产生帧：epoch 没变，就没有话要说。
4. 慢消费者：`broadcast` 队列溢出时服务端发 `resync`；断开重连由面板自己补一次全量，飞行中的动词以 `link closed` 失败。

## 动词面

- 请求进 `run_verb`——HTTP 面调的是同一个函数——所以拦截面（`host::intercept`）对两条传输一致：一条拦住 `/open` 的规则，从 socket 来也拦。
- `/config` 是动词表旁边的普通读（不碰 store 锁），由同一个 `config_response` 回答。
- 动词在连接的 select 循环里就地执行：它持有 store 锁期间，该连接的增量帧在广播缓冲区里排队，之后按序补上。动词是人速率的，这个顺序成立。
- 错误一律 `{"ok":false,"err":…}`；`err` 是原始错误文本（不加工、不吞），面板与 CLI 直接印。

## 多面板

广播扇出给所有连接，所以两个控制台窗口各自打补丁、各自收敛，没有"谁在写、谁该刷新"的分工。帧是行而不是命令，因此不存在各面板重放同一条命令却推导出不同结果的可能。

## 一个已知的边界

提交了一个查询（`Enter`）时，面板的列表是服务端的 recall 子集；这时的 page 增量不补丁而是重拉（`lib.rs` 的 `on_delta`），否则会插进被查询排除的行。这是唯一"有推送仍然读一次"的模式。

## 历史

Python 面板时代这条 socket 广播的是**命令本身**（`['tag_add', tagId, pageId]`，各面板按 id 本地重放）；Rust 重写把它换成了 epoch 数字、读写全部回到 HTTP，于是每次写都要整表重拉。`ADR-console-delta-push.md` 先把下行改成增量帧（行，不是命令），`ADR-console-ws-rpc.md` 再把上行搬回这条 socket（动词请求/回答，按 id 配对）。命令广播没有回来：回来的是请求-响应，一次请求一次回答，不靠位置、不重放。