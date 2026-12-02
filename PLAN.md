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