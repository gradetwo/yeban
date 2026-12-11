# 手册 → 网站 help 自动同步（main → website）

> 本文件描述的自动化上线后，**各 pack 线（手册包线）不再手工同步网站 help**。
> 手工同步只作为应急手段（见文末）。

## 为什么要有这条线

`docs-manual.yml` 只负责「编 45 份 PDF + 跑手册门禁」，产物留在 Actions artifact 里，**不进入站点**。
网站 `public/help/<book>/<lang>/` 与 `public/help/pdf/` 一直靠各 pack 线人工搬运，导致：

- 同一批 tex 合入 main 后，站点 help 长期滞后于 main；
- 手工搬运容易漏语言、漏册，且没有可核对的「站点 = main」证据。

## 自动化做了什么

工作流 `.github/workflows/docs-manual-sync.yml`：

1. **触发**：`main` 上 `docs/manual-latex/**` 或本工作流自身变更的 push（门禁脚本变更不触发同步，输出不受其影响）；另支持 `workflow_dispatch`（可只干跑不推送）。
2. **并发**：`concurrency: docs-manual-website-sync`，`cancel-in-progress: false` —— **只排队、不取消**。多包连续合入时按顺序排队，任何时刻只有一个 job 在推 `website`，因此不会出现两个 job 互相覆盖导致推送冲突。
3. **构建**：`xelatex` 编 45 份 PDF（复用 `docs/manual-latex/common/build-all.sh`），再用**站点侧**的 `scripts/build-help-html.py`（住在 `website` 分支）从同一份 tex 生成 576 个章节页 + 45 个索引页。
4. **落位**：HTML 写入 `public/help/<book>/<lang>/`，PDF 按站点既有命名 `public/help/pdf/yeban-manual-<book>-<lang>.pdf` 覆盖。
5. **校验（失败即红）**：
   - PDF 数量 ≠ 45 → 失败并打印缺失清单；
   - HTML 页面数 < 621 → 失败；
   - 生成日志里出现 `Missing character` → 失败（与 `docs-manual.yml` 的缺字门禁同口径）。
   - 以上任一失败都会在 job summary 写明**是哪一步、缺了哪些文件**，不会「跳过即通过」。
6. **推送**：`git commit` 后 `pull --rebase` + `push`，最多重试 3 次；3 次仍失败 → job 红，日志给出最后一次 git 报错原文。
7. **部署**：用 `GITHUB_TOKEN` 推送不会触发下游 workflow（GitHub 的安全设计），因此本工作流在推送成功后显式 `gh workflow run site-deploy.yml --ref website`，由 `site-deploy.yml` 跑站点契约检查并部署到 yeban.wangda.today；本工作流不直接部署。

无变更时（tex 改动不影响站点输出）不产生空提交，job 内明确打印「无变更，跳过推送」。

## 手动触发

```
gh workflow run docs-manual-sync.yml --ref main
gh run watch
```

或 Actions 页面选 “Docs Manual → Website Sync” → Run workflow（`dry_run=true` 只构建+校验，不推 `website`）。

验收看三处：job 全绿、run summary 里的 PDF/HTML 计数、`website` 分支出现对应提交且站点 help 内容与 main 一致。

## 应急手工同步（仅当自动化不可用时）

```bash
git clone --filter=blob:none https://github.com/gradetwo/yeban && cd yeban
git worktree add ../site website
python3 ../site/scripts/build-help-html.py --manual-root docs/manual-latex --help-root ../site/public/help
cd ../site && git add -A public/help && git commit -m "Sync manuals to website (manual)" && git push
```

手工同步后请在回执里注明「走了应急路径」，便于追踪自动化是否失效。
