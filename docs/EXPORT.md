# Markdown 导出

当前页按 `m`（或 `:exportMd`）导出成一个 `.md` 文件。页面上做提取与转换，mudrad 负责目录、文件名与 frontmatter——扩展碰不到磁盘，daemon 不解析 HTML。

## 文件名里带行 id

导出的文件叫 `<页面 id>-<模板给的名字>.md`（例如 `293-科技爱好者周刊.md`）。id 在前是因为它是唯一不会漂的部分：一页一文件、活到该页结束；找回去只要看前缀，不需要任何记录表——记录会和磁盘不同步，而文件名不会。模板里的 `filename` 只决定**后半段**（`{date}`/`{host}`/`{title}`），模板改不了 id 那一段。

同一页再导出**覆盖同一个文件**，即使标题变了也沿用第一次的名字：改名会留下一个看起来像第二页的副本。第一次导出时若同名文件已存在，仍按 `-2`、`-3` 编号——那是别的一页占了这个名字。

## 分析的对象是 md，不是活页面

导出之后，这份 markdown 就是这篇页面的**正式形态**：AI 摘要、汇总、跨页聚合都以它为准，不是回头去读窗口里的 DOM。页可以关、可以变，文件不会。所以 md 的形状（frontmatter 字段、正文结构、标题层级）不是排版偏好，而是下游分析读的接口——想改形状就改模板，不要在分析侧做兼容。

原链接只写一处：frontmatter 的 `url:`。文档尾部不再附一次。

## 存哪

默认为 mudra 自己的数据目录下的 `md/`（Linux 上 `~/.local/share/mudra/md/`，与截图目录 `thumbs/` 同级）——导出的页面是 mudra 对"我留存了什么"的记录，不该散在读的 home 里。`extract { dir … }` 可以改到别处。

## 配置

`config.kdl` 的 `extract` 组（机器层 `local.kdl` 同样生效）：

```kdl
extract {
    dir "~/notes/mudra"                     // 不给就用 <data>/md（与 thumbs/ 同级）；~ 与相对路径相对 HOME
    frontmatter true                        // 文件头 title/url/exported
    content "article, main, [role=main]"    // 正文区域：选择器链，第一个命中的胜出；全不中退 body
    drop "nav, aside, footer, header, form, .ad, [aria-hidden=true]" // 在区域内剔除
    images "keep"                           // keep（远端图片链接） | drop
    minWidth 120                            // 自然尺寸下限 px；小于它的图剔除（0 = 不过滤）
    minHeight 120
    maxImages 200
    minChars 120                            // 正文少于这么多字符就拒绝写：抓到的是登录墙 / 验证码 / 错误页
}
```

- `content` / `drop` 都是逗号分隔的 CSS 选择器。坏选择器跳过，不中断。
- `drop` 只在 `content` 区域内生效；`script` / `style` / `noscript` / `template` / `iframe` / `svg` / `canvas` / 表单控件 / 音视频，以及 `display:none`、`visibility:hidden`、`aria-hidden=true` 的节点总是剔除。
- 图片的尺寸按 `naturalWidth/naturalHeight` 判断；还没加载出尺寸的图保留（尺寸规则是给图标和追踪像素用的，它们都有尺寸）。

## 站点规则

`extract` 里带子块的节点名就是主机（或主机后缀）：

```kdl
extract {
    content "article, main"
    images "keep"
    "weixin.qq.com" { images "drop" }        // 所有子域
    "mp.weixin.qq.com" {                     // 更具体，仍继承上面的 images
        content "#js_content"
        drop ".qr_code_pc, .rich_media_tool"
    }
}
```

匹配从宽到窄叠加：`weixin.qq.com` 的规则先落在全局值上，`mp.weixin.qq.com` 再只覆盖它点名的字段。没点名的字段保持上一层——站点只写 `content` 不会把全局的 `drop` 冲掉。主机比较不看大小写，末尾的点忽略，端口和 userinfo 剥掉。

## 转换

覆盖：标题 h1–h6、段落、链接（绝对地址）、图片、粗体/斜体/删除线、行内 code、围栏代码（语言取 `language-*`，内容里已有三反引号则用四反引号）、引用、有序/无序列表（含嵌套）、GFM 表格、hr。

文本空白折叠为单个空格、段间恰好一个空行；代码块内部原样保留。

## 落盘

- 文件名：标题 → slug。保留中文（已经是名字的不做音译），`/ \ : * ? " < > |` 与控制符换 `-`，空白换 `-`，连续 `-` 合并，首尾的 `-`/`.` 去掉，最多 80 字符。标题为空则用主机名；再空就是 `page`。
- 重名：依次 `-2`、`-3`……，不覆盖已有文件。
- frontmatter（`frontmatter false` 可关）：

  ```markdown
  ---
  title: "..."
  url: https://…
  exported: 2026-12-05T01:41:00.000Z
  ---
  ```

  标题按 YAML 双引号标量转义；`exported` 是 UTC RFC 3339。
- 写法定制：同目录 `.名字.md.tmp` 写完再 rename，读者看不到半截文件；目录不存在则建。

## 端点（实现备注）

- `POST /extract_rules {url}` → `{ok, rules}`：默认值 ← `extract` 全局标量 ← 由宽到窄的站点规则；只带页面需要的字段（`content`/`drop`/`images`/`minWidth`/`minHeight`/`maxImages`），`dir` 与 `frontmatter` 留在 daemon。
- `POST /export_md {url, title, markdown}` → `{ok, path, display}`：`display` 把 `$HOME` 缩成 `~`，状态条显示它。
- 规则每次导出现读三层配置，改 `config.kdl` 不用重启 daemon；`:set` 管的是 chrome.storage 里的扩展配置，改不到导出规则。

## 不做

- 交互式点选区域（规则是选择器）。
- 图片本地化：现在只保留远端链接（或整段丢弃），不下载。
- 模板/变量替换；导出后自动打 `state:distilled` 标签。