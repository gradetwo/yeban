# T-FIX-2005006 · demo 工程打开时自动下载所用音源

基线：`636b9cecf8e54a0930f14bd59e5b99224e1efbb9`（origin/main）。
范围：**只动 demo 工程**（内置样本 demo 与文件型 demo）；非 demo 工程（最近 / 模板 / 手动打开）一位没动。

## 1. 前提核对

任务前提成立：修前 demo 打开确实落到「缺失音源救援页」，且要求用户逐条选同类音源。

代码证据（基线路径，逐跳可查）：

1. `crates/yeban-app/src/host/project_io.rs::wire_startup_chooser`（报告时为 `host.rs`，后拆分） 的 `STARTUP_CATEGORY_DEMOS` 分支过完
   `demo_open_gate` 后**直接**调 `untitled.open_archive_runtime(...)`；
2. `open_archive_runtime`（基线锚点 host.rs:14483；组装尖端 `d8910f3de` 锚点 host.rs:20249）在换会话、注入界面之后、引擎换代之前调
   `publish_missing_sounds_for_project(ui, project, project_dir)`（基线锚点 host.rs:46110；组装尖端锚点 host.rs:62416，调用点 host.rs:20373）；
3. 该函数用 `missing_sounds::collect` 收集缺失轨，非空即 `ui.set_missing_sounds_open(true)`
   —— 这就是截图上那一页。

⇒ demo 打开没有任何「先补音源」的机会，救援页是唯一出路。本单在 1 与 2 之间插入预检。

## 2. 修后行为

### 2.1 打开前预检（`host.rs::open_demo_with_sound_precheck`）

demo 清单只有文件型条目（`YEBAN_DEMOS_DIR` 扫描 + 官方 8 首的下载落地文件，未下载的也是指向同一落地路径的占位卡片），打开只走它一条预检入口（`open_demo_with_sound_precheck`，组装尖端唯一调用点 host.rs:21706），参数是「标签 + 归档 + 工程目录 + 来源路径」：

- **计划为空** ⇒ 原样 `open_archive_runtime`，行为与修前逐字一致（回执
  `demo-sound-download=not-needed`）。
- **计划非空** ⇒ 归档暂存（`DemoPendingOpen`）、开面板、按赛道顺序后台下载；
  全部成功后**才**`open_archive_runtime`，此时 `missing_sounds::collect` 应为空，
  救援页不会被弹出来。
- **清单读不出来**（`load_builtin_sounds()` 出错）⇒ **响亮**：照旧打开工程让救援页接管，
  回执写 `outcome=degraded` 与 `demo-sound-download=unavailable reason=…`。
  ⛔ 不把「清单坏了」静默当成「无需下载」。

### 2.2 计划层（新模块 `crates/yeban-app/src/demo_sounds.rs`）

纯逻辑、无 I/O 副作用，判据可离线真跑：

- `plan_from_missing(items, catalog, installed)`：只收 `pack_id` 命中内置清单、`installable()`
  （即 `archive_url()` 有值，有真实下载地址）、且本机未装的包；按 `pack_id` 去重并保留
  首次出现顺序（＝轨道自上而下的顺序）；
- `plan_for_project(project, project_dir, catalog, roots)`：`missing_sounds::collect` ⇒
  上述筛选，已装判定用 `builtin_sounds::is_installed`（与音源管理同一判据、同一根）；
- 体积口径：**只认归档字节**（`release_bytes`）。清单未登记的包写 0，界面只报已下字节、
  ⛔ 不拿解包总量（`total_bytes`，实测有一件 706 MB，归档远小于此）冒充下载大小；
  回执相应写 `bytes_known=…` 与 `bytes_unknown=…`，不把未知折成 0 混进总量；
- `progress_text` / `cancelling_text`：九语进度行（第几件 / 共几件 / 包名 / 已下 / 总量），
  总量未知时只报已下字节，⛔ 不编百分比。

### 2.3 下载与事件回流（host.rs）

- 每件包：`builtin_sounds::download_builtin_controlled(&sound, &roots, &control, &mut notes, &mut |received,total| …)`
  —— 沿用既有安装腿，zip 炸弹护栏、路径逃逸检查、逐文件指纹对账、`.part` 续传、
  取消清理 `.part` 全部继续生效（本单**没有**新造下载实现）。
- 工作线程只往 `Arc<Mutex<VecDeque<DemoSoundEvent>>>` 塞事件，并经 `Weak<MainWindow>`
  句柄调 `invoke_startup_demo_sound_drain_requested()` 请求 UI 线程排空——工作线程
  **不写任何 Slint 属性**，只经 Weak 句柄发排空请求；
  UI 线程 `apply_demo_sound_event` 逐条落：`Progress` 刷进度行、`PackDone` 进下一件、
  `Failed` 亮失败态、`Cancelled` 收面板。
- 进度事件按 128 KiB 或到终点限流，避免把队列刷爆。

### 2.4 界面（`ui/dialogs/startup_chooser.slint` + `ui/app.slint`）

新增面板 `startup-demo-sound-panel`（480×236 居中）：

| 元素 | accessible-id | 作用 |
| --- | --- | --- |
| 面板 | `startup-demo-sound-panel` | 标题「正在准备演示所需音源」+ 一句说明 |
| 进度行 | `startup-demo-sound-progress` | 下什么 / 第几件 / 已下 / 总量 |
| 失败原因 | `startup-demo-sound-error` | 仅在失败态出现，warn-amber |
| 取消 | `startup-demo-sound-cancel-button` | 随时可取消；取消后不换工程 |
| 重试 | `startup-demo-sound-retry-button` | 失败态出现，从第一件重来；⚠ 待修复（T-FIX-2012410 已登记缺陷）：活尖端重试只把 `next` 归零重下全部包，已装包并**不**跳过，`is_installed` 跳过尚未实现 |
| 手动选择音源 | `startup-demo-sound-manual-button` | 失败态出现，打开工程并进**既有**救援页 |

三种终态的回执字段各不相同（活尖端实测）：`started` 回执写 `packs=N`、`bytes_known=N`、`bytes_unknown=N`、`source=…`；成功（`demo-sound-download=finished`）回执写 `packs=N`、`source=…`、`tracks=N`，不含字节字段；取消（`demo-sound-download=cancelled`）回执只写 `packs=N`；失败回执走 `module_error_fields` 的既有错误字段。

### 2.5 语义登记与词表

- `src/elements.rs` 登记上述 6 个 id（来源文件
  `dialogs/startup_chooser.slint`），读屏 / 自动化可寻址；⚠ 待修复（T-FIX-2012410
  已登记缺陷）：进度行在词表里登记为 `ProgressIndicator`，但 `.slint` 里它是只有
  `accessible-id`/`accessible-value`、无 `accessible-role` 的 `UiText`，类型与 .slint
  的 role 并不一致；其余 5 个 id 的类型与 .slint 的 role（显式或元素默认）一致。
- 两条新 `@tr` 文案进 8 份词表（en-US 由 `i18n_coverage` 精确对账，其余 7 份由同一判据
  的八语版覆盖）：「正在准备演示所需音源」「这首 demo 需要的音源不在本机，正在自动下载；完成后工程会自动打开。」。取消文案「正在取消…」不是本功能新增 PO msgid——它来自 `crates/yeban-app/src/demo_sounds.rs` 的 `cancelling_text` 九语 Rust 字符串（词表中同名 msgid 属既有采样库界面，见 `dialogs/sound_library_dialog.slint`），不计入新增 @tr。

## 3. 如实登记的边界与缺口

1. **对不上内置清单的缺失音源不会自动下载**：`pack_id` 为 `None` 的轨（用户自己的 SFZ、
   清单外的第三方采样）没有可下载地址 ⇒ 不猜、不静默略过，仍由救援页处理。
   这类 demo 的打开结果就是「救援页」，与修前一致。
2. **清单读不出来 ⇒ 降级**（见 2.1）：工程照开，回执写明 `outcome=degraded`。
3. **端到端网络下载未在本环境验证**：原执行环境记录——执行机当时没有 demo 缓存
   （`~/.local/share/yeban/demos` 为空；缓存根由执行环境的 `YEBAN_DEMOS_CACHE`（代码中常量 `CACHE_DIR_ENV`）/
   `YEBAN_DEMOS_DIR` 决定，见 `demo_download::cache_root()`），这是环境注记，
   不是产品缺陷；下载一首 40–235 MB 的 demo 再做全链路不在本单验证预算内。本单验证覆盖
   四层，网络腿沿用既有、已被既有测试覆盖的 `download_builtin_controlled`：
   ①纯逻辑（计划/进度/九语）②真目录判定（写入包标记后计划变空）③真清单
   （读仓内 8.7 MB manifest，真实包进计划）④接线红对照（四文件 + 注册表 + 词表）。
4. **救援页只在「下载失败 + 用户选手动」时出现**：失败后停在面板给「重试 / 手动选择音源」，
   不自动把用户丢进救援页 —— 任务要求「失败才进救援页手工调整」，把选择权留给用户。

## 4. 验证

见 `RECEIPT.md` 的 `checks` 与 `logs/` 逐文件：

- `logs/lib-demo-sounds.log`：`demo_sounds` 单元判据 8/8（活尖端实测，`#[test]` 共 8 个）；
- `logs/integration-demo-sound-autodownload.log`：新集成判据 6/6（含接线红对照、
  注册表、九语词表、真目录判定）；
- `logs/real-manifest.log`：`--ignored` 真清单判据（读 8.7 MB manifest）；
- `logs/i18n-coverage.log`：6/6（九语词表与源码 `@tr` 精确对账）；
- `logs/demo-download-entry.log`：4/4（T-FIX-951/1097 下载腿未被破坏）；
- `logs/registry-repointed.log`、`logs/fabricated-state.log`、`logs/console-dialog-long-translation.log`；
- `logs/baseline-a11y-known-failure.log`：**基线已红**的
  `a11y_screen_reader::the_value_and_checked_channels_track_the_live_state`
  （基线断言文本「夹具至少要有 4 个速度读数，实得 3」；活尖端同一测试的断言文本已改为
  「夹具至少要有 1 个可见速度读数，实得 0」）。在 `636b9cec` 干净树上 `git stash` 后复现同一行，
  与本单无关，如实登记、不以本单改动为原因。

## 5. 改动清单

| 文件 | 改动 |
| --- | --- |
| `crates/yeban-app/src/demo_sounds.rs` | 新增：计划层 + 进度/取消文案 + 8 条单元判据 |
| `crates/yeban-app/src/host/project_io.rs`（报告时 `host.rs`） | 预检、挂起请求、事件回流、取消/重试/手动三条回调、demo 打开改走预检（唯一调用点；壁纸原 `done` 闭包被合并进预检回执） |
| `crates/yeban-app/src/lib.rs` | 登记 `pub mod demo_sounds` |
| `crates/yeban-app/src/elements.rs` | 6 个语义 id 登记 |
| `crates/yeban-app/ui/dialogs/startup_chooser.slint` | 面板 + 4 个回调 + 4 个属性 |
| `crates/yeban-app/ui/app.slint` | 属性/回调转发 |
| `crates/yeban-app/translations/*/LC_MESSAGES/yeban-app.po` | 2 条文案 × 8 语（面板新增 @tr；取消文案为 Rust `cancelling_text` 九语字符串，不进 PO 计数） |
| `demo_sound_autodownload.rs`（后已随测试剪枝删除） | 新增：6 条集成判据 + 1 条 `--ignored` 真清单判据 |
