# 夜半 (Yeban) 官网 — yeban.wangda.today

本分支（`website`，orphan 分支）**只**承载官网静态站点。它刻意与 `main` 上的 Rust 工作区分离：
部署产物不需要任何 Rust 工具链，站点改动也不会污染 DAW 仓库的历史。

## 现架构（以部署实物为准）

```text
.
├── public/                     # ← 部署根目录（wrangler [assets] directory 指向这里）
│   ├── index.html              # 首页：Next.js 静态导出产物（暗色设计，九种语言在 bundle 内）
│   ├── _next/static/           # 首页的 JS/CSS 产物（随导出提交，无源码）
│   ├── 404.html                # 自定义品牌 404（双语，回首页 / 文档，not_found_handling = "404-page"）
│   ├── robots.txt / sitemap.xml / site.webmanifest
│   ├── help/                   # 文档栏目：生成器产物，手工不改
│   │   ├── index.html          # 文档入口「文档」，手工维护
│   │   ├── manual.css          # 文档栏目样式（与 assets/css/site.css 叠用）
│   │   ├── pdf/index.html      # PDF 下载页，手工维护
│   │   ├── pdf/*.pdf           # 五册 × 九语，共 45 份 PDF
│   │   └── <册>/<语>/*.html    # 五册 × 九语，共 621 页（576 章节页 + 45 索引页）
│   └── assets/
│       ├── css/site.css        # 文档栏目共用样式（首页不用，首页样式在 _next 产物内）
│       ├── brand/              # 来自 main 的 assets/brand 的部署副本
│       ├── shots/              # 首页 OG 图等截图
│       ├── js/                 # 遗留文件：theme.js / i18n.js / site.js，无页面加载（见下）
│       └── i18n/*.json         # 遗留文件：旧单页站点的九份词典，无页面加载（见下）
├── scripts/
│   ├── build-help-html.py      # 文档生成器：main 的 docs/manual-latex → public/help/
│   ├── build-sitemap.py        # sitemap.xml 生成器：按部署树枚举（624 条，含 /help/pdf/）
│   ├── check-help.mjs          # 文档栏目契约检查（47 项：入口、章节数、语言路由、泄漏门禁 H8、浅色钉死 H11）
│   ├── check-site.mjs          # 站点静态契约检查（C1–C6：必备文件、站内引用、标题、sitemap 完整性）
│   └── visual-check.mjs        # Playwright 浏览器核验 + 截图（CI visual job 用）
├── package.json                # 仅供 CI 装 Playwright 与本地 npm 脚本（check / visual / deploy）
├── wrangler.toml               # Cloudflare Workers 配置
└── .github/workflows/site-deploy.yml
```

## 设计要点（实测行为）

| 需求 | 实现 |
| :--- | :--- |
| 首页九种语言 | Next.js 静态导出产物内含九语（语言键 `yeban-lang`，与文档栏目一致；旧键 `yeban-locale` 已废弃） |
| 主题：不设深浅切换 | **Wang 2026-12-11 定：官网不用支持深色和浅色切换。**首页保持暗色设计；文档栏目固定浅色（每页 `<html data-theme="light">`，不加载 theme.js，不跟随系统）；不恢复双主题，不加切换控件 |
| 文档栏目生成 | `python3 scripts/build-help-html.py --manual-root <main>/docs/manual-latex`；章节号按各册中文 `main.tex` 的 `\input` 顺序计（跳过 `\chapter*`），与 PDF 目录一致；交叉引用 `\ref` 由生成器内置 ref 表解析，不许泄漏原文标签（check-help H8 门禁） |
| sitemap | `python3 scripts/build-sitemap.py` 按部署树重生成（/、/help/、45 索引、576 章节页、/help/pdf/，共 624 条；死链 `/?lang=en` 已删）；`robots.txt` 含 `Sitemap:` 行；check-site C6 核对 sitemap 与部署树一致 |
| 第三方依赖 | 无框架、无外部字体；统计用 Google Tag Manager 容器 GTM-5WC4DS5B（2026-12-10 Wang 令加回，首页/404/help 全页，生成器模板同步） |
| 部署 | 推送到本分支触发 `site-deploy.yml`：check（check-site + check-help）→ visual（Playwright 核验）→ wrangler deploy；`concurrency: site-deploy`，`cancel-in-progress: false`（同步只开一条线） |

品牌色与图标来源见 `main` 分支的 `assets/brand/README.md`；本分支的 `public/assets/brand/` 是它的部署副本。

## 遗留文件（不加载，别复活）

`public/assets/js/`（theme.js / i18n.js / site.js）与 `public/assets/i18n/*.json`
是旧单页站点（`data-i18n` 词典 + 深浅色自适应）的残留，**当前无任何页面加载它们**。
首页是 Next.js 导出产物，文档栏目只用内联脚本 + `site.css`/`manual.css`。
这些文件暂留原地待清理；不要依据它们恢复双主题或词典切换——
双主题已由 Wang 明令停用，词典里的首页文案也只是产物级同步的快照，不是事实来源。

## 本地开发与校验

```bash
node scripts/check-site.mjs            # 站点契约检查（零依赖，无需联网）
node scripts/check-help.mjs            # 文档栏目契约检查（零依赖，需 pdfinfo 读 PDF 页数）
python3 scripts/build-help-html.py --manual-root ../yeban-main/docs/manual-latex
python3 scripts/build-sitemap.py       # 改动 help 树后重生成 sitemap
wrangler deploy --dry-run              # 校验 wrangler.toml 与 assets 目录（不需要凭据）
python3 -m http.server -d public 8080  # 任意静态服务器预览
```

## 部署

`.github/workflows/site-deploy.yml` 在**推送到本分支**时自动执行：
先跑 `check-site.mjs` 与 `check-help.mjs`，再跑 Playwright visual 核验，最后 `wrangler deploy`。

需要在仓库 Secrets 里配置（未配置时部署步骤会**优雅跳过**并给出提示，不会报红）：

| Secret | 用途 |
| :--- | :--- |
| `CLOUDFLARE_API_TOKEN` | 权限：Workers Scripts:Edit |
| `CLOUDFLARE_ACCOUNT_ID` | 账号 ID |

自定义域 `yeban.wangda.today`：在 Cloudflare 控制台接入该域后，取消 `wrangler.toml` 里
`[[routes]]` 的注释再部署即可。未配置时会先发到 `<name>.<subdomain>.workers.dev`。

## 许可

本站点是**夜半 (Yeban) 项目**的一部分，整体以 **GNU GPLv3**（附 GPLv3 §7 的 CLAP 插件例外条款）发布。
完整的许可文本与治理文件在 `main` 分支的仓库根目录（`LICENSE` / `LEGAL.md` / `TRADEMARK.md`）：

```bash
git show main:LICENSE | head -20     # 或直接在 GitHub 上切到 main 分支查看
```

页面页脚也明确声明了这一许可。本分支是 orphan 分支（只承载站点），因此不重复存放许可全文 ——
**唯一权威文本始终是 `main` 分支的 `LICENSE`**，避免出现两份可能不一致的副本。

"夜半 / Yeban" 的标识使用规则见 `main` 分支的 `TRADEMARK.md`。
