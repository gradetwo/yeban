<!-- BEGIN GENERATED: do not edit by hand. -->
<!-- Regenerate with: python3 scripts/generate_latency_ledger.py -->
<!-- Source of truth: docs/ledger/latency-ledger-measurements.json -->

# 延迟台账（首版）

任务：T-FIX-2006634 热点测量、同步调用方核查与延迟台账首版（延迟治理第一期）。

本期只加测量，不改行为。本台账由测量脚本生成，生成区禁止手工编辑；测量数据未到位的登记项写明缺数据状态，不静默留空，不编造数值。

## 元信息

- 任务：T-FIX-2006634
- 基线：`1ea67b3d8b99ff322711b699980f6a43ef084ffa`
- 静态证据测量基线：`435fa77a94a39624514fa30c37782b97061e0060`
- 锚点口径：锚点以符号名为主，附测量基线 sha；行号为该基线下的参考读数。
- 静态证据复核说明：静态结构证据（H-01/H-04 计数与 callers 行号锚点）于 435fa77a9 复核；base_sha 仍为探针测量来源 1ea67b3d，不改。H-01 口径：含字面调用 .clone()/.to_vec()/.collect()/.lock() 的行数（grep -F -c 定串匹配；裸 grep -c 会把 clock() 之类误算进来）。
- MCP 探针：/home/wangda/work/yeban-t2006634/target/debug/yeban-mcp，debug (dev, unoptimized + debuginfo)
- 探针提交：`1ea67b3d8b99ff322711b699980f6a43ef084ffa`
- 探针环境：wangda big server (aarch64, 96 cores, 219 GiB)
- 探针调用数：32（stdio JSON-RPC tools/call，逐调用墙钟）
- 工具总数：54（任务单称 50 个；活尖端 TOOL_COUNT = 54，见 T-FIX-2006632）
- 预算口径：T-FIX-2006632（已验收；dispatch_timing.rs 尚未合入本尖端，预算以其 REPORT.md 为准）：查询类 p95 100ms / p99 250ms；编辑类 p95 250ms / p99 500ms；长任务类启动调用 p95 100ms / p99 无。
- 优化目标口径：目标 p95 = min(基线 p95 下降 30%, 预算 p95)，取更严者；预算内工具的目标同样按此式（即基线 p95 下降 30%）；无基线或无预算的项记缺数据，待测量/定预算后按此口径定目标。
- 分位方法：nearest-rank（与 T-FIX-2006632 dispatch_timing.rs 同口径）；n < 5 的行标注为提示性，非统计结论。

## 结论摘要

- MCP 工具 54 个中，9 个有实测样本（含 1 个仅错误样本），45 个无样本（缺数据）。
- 超预算工具：
  - yeban_list_presets（default）：p95 17876.460ms，预算 p95 100.000ms，约 178.8 倍。
- 头号热点：yeban_list_presets 逐调用恒约 17.7s（首调用与热调用相同），为查询类预算的约 178 倍；根因见 H-03。
- 调用方核查 9 项全部有结论：同步 2 项（保存工程、冻结烘焙）、异步 5 项（WAV 导出、SFZ 装载、插件目录下载、demo 下载、插件扫描）、分路径 1 项（打开工程）、同步于调用线程 1 项（渲染，经导出工作线程异步）。
- 结构性风险：冻结烘焙在 60Hz 心跳驱动的 publish 路径上同步执行，会阻塞 UI 线程（H-02/H-05）。

## 调用方核查（9 项）

| 操作 | 结论 | 行号证据 |
| --- | --- | --- |
| 打开工程 | 分路径 | `host.rs open_runtime（435fa77a9；行号 19278）定义，函数体内无 thread::spawn，同步于调用线程`<br>`host.rs open_runtime（435fa77a9；行号 4056/21505/21899）调用方（wire_autosave_and_recovery / wire_new_project / wire_project_templates）`<br>`main.rs run_gui（435fa77a9；行号 1394）调用 open_runtime`<br>`live_surface.rs PortOpenProject（435fa77a9；行号 1223/1600）调 open::open_project_file`<br>`host.rs begin_startup_open（435fa77a9；行号 20670）；host.rs thread::spawn（435fa77a9；行号 20702）运行 open_project_document_file_stepwise（行号 20710），带 OpenLoadPhase 进度回调` |
| 保存工程 | 同步 | `host.rs on_save_project（435fa77a9；行号 18549）回调内联执行保存链，无 spawn`<br>`save_action.rs dispatch_save（435fa77a9；行号 341）定义，无 thread::spawn`<br>`live_surface.rs save_now（435fa77a9；行号 1004）定义；live_surface.rs save_project_file（435fa77a9；行号 1106）内联调 save_project_file/save_archive_file` |
| WAV 导出 | 异步 | `host.rs thread::spawn（435fa77a9；行号 35859）（wire_module_actions_with_shared 内导出动作）`<br>`host.rs export_worker（435fa77a9；行号 58497）spawn`<br>`host.rs PENDING_EXPORT_WORKER（435fa77a9；行号 27820）；host.rs WAV_EXPORT_CANCEL（435fa77a9；行号 27832）`<br>`host.rs WAV_EXPORT_CANCEL（435fa77a9；行号 35844/35903/36228）取消槽位设置；2s 进度 ticker（spawn_wav_progress_ticker）` |
| SFZ 装载 | 异步 | `host.rs SFZ_LOAD_SLOT（435fa77a9；行号 28128）静态槽位`<br>`host.rs wait_for_pending_load_sfz（435fa77a9；行号 28149）；host.rs drain_pending_load_sfz（435fa77a9；行号 28162）`<br>`host.rs ui.on_load_sfz（435fa77a9；行号 36944）`<br>`gui_sfz_load_async.rs 测试文档：invoke 立即返回 outcome=pending，重入拒绝 code=busy` |
| 渲染 | 同步于调用线程；UI 渲染经导出工作线程异步执行 | `export_wav.rs render_project_f32_with_assets_under_cancellable（435fa77a9；行号 1742）（导出工作线程内）`<br>`sound_library.rs render_project_f32（435fa77a9；行号 2153）（预制可听探针，调用线程内同步）`<br>`host.rs/live_surface.rs 无 on_render/render_master 独立 UI 入口` |
| 冻结烘焙 | 同步 | `engine_host.rs bake_frozen_track（435fa77a9；行号 2078）在 arm_frozen_tracks_into_snapshot 内`<br>`engine_host.rs reload（435fa77a9；行号 2189）内联调 arm_frozen_tracks_into_snapshot`<br>`engine_host.rs publish_project（435fa77a9；行号 2562）内联调 arm_frozen_tracks_into_snapshot`<br>`publish 由 60Hz 心跳在 UI 线程驱动（EngineHost::heartbeat）` |
| 插件目录下载 | 异步 | `host.rs thread::spawn（435fa77a9；行号 33413）包裹 download_installer`<br>`host.rs vst3_catalog::download_installer（435fa77a9；行号 33415），进度回调（received/total）` |
| demo 下载 | 异步 | `host.rs thread::spawn（435fa77a9；行号 23414）包裹 download_to`<br>`host.rs demo_download::download_to（435fa77a9；行号 23415），CancelFlag + 进度事件回调` |
| 插件扫描 | 异步 | `host.rs thread::spawn（435fa77a9；行号 61661）包裹 plugin_panel::scan`<br>`host.rs plugin_panel::scan（435fa77a9；行号 61662）`<br>`host.rs cancel_installed_scan（435fa77a9；行号 28985）：置取消令牌，工作线程在下一件库边界收尾` |

逐项说明：

- 打开工程（分路径）：常规打开同步于主线程；启动期打开异步（后台线程 + 进度）。
- 保存工程（同步）：主线程内联执行，无后台线程。
- WAV 导出（异步）：导出工作线程执行，主线程不阻塞。
- SFZ 装载（异步）：invoke 立即返回 pending，重入拒绝 busy。
- 渲染（同步于调用线程；UI 渲染经导出工作线程异步执行）：渲染本身不自带线程；UI 侧唯一生产路径在导出工作线程内。
- 冻结烘焙（同步）：主线程内联执行（publish/reload 路径），存在 UI 阻塞风险。
- 插件目录下载（异步）：工作线程执行，带进度回调。
- demo 下载（异步）：工作线程执行，带 CancelFlag 与进度事件。
- 插件扫描（异步）：工作线程执行，取消在下一件库边界收尾。

## 热点测量

| 编号 | 热点 | 种类 | 证据 | 根因分类 |
| --- | --- | --- | --- | --- |
| H-01 | 主线程克隆/拷贝热点 | 静态计数（非耗时实测） | host.rs clone=874 / to_vec=8 / collect=151 / lock=112；engine_host.rs clone=38；live_surface.rs clone=42（口径：含字面调用 `.clone()`/`.to_vec()`/`.collect()`/`.lock()` 的行数，`grep -F -c` 定串匹配，基线 435fa77a9；1ea67b3d 下同值） | 主线程同步重活 / 重复计算 |
| H-02 | 投影全量重算 | 静态计数（非耗时实测） | ViewState::from_project 155 处真实调用点；EngineSnapshot::from_project 23 调用方；refresh_undo_window 148 调用方，reproject 时调 apply_view（host.rs refresh_undo_window 内 apply_view 调用，435fa77a9；行号 49462） | 投影全量重算（无增量/脏区口径证据） |
| H-03 | list_presets 逐调用重复解析 | 实测 | MCP 探针：yeban_list_presets 首调用 17876.460ms，热调用 4 次 17755.830/17785.148/17735.700/17741.452ms，逐调用恒约 17.7s（非首调预热）；strace 单次调用：readlinkat 515,236 次（81.35%，2.25s）+ statx 84,168 次（13.72%，0.38s），系统调用合计 2.76s；剩余约 15s 为进程内 CPU 工作，无 perf，未做归因（待定位） | 重复计算 + IO 等待（逐调用、逐预制、逐样本重复解析，无缓存） |
| H-04 | 锁站点（结构性） | 静态结构（锁等待未实测） | host.rs 8 处 Mutex/RwLock 静态（测量基线 435fa77a9）：PENDING_EXPORT_WORKER（行号 27820）、WAV_EXPORT_CANCEL（行号 27832）、STEMS_EXPORT_CANCEL（行号 27883）、STEMS_OVERWRITE_TARGETS（行号 27892）、STEMS_EXPORT_WORKER（行号 27895）、STEMS_CONFLICT_DIR（行号 27902）、SFZ_LOAD_SLOT（行号 28128）、PRESET_LIST_HOOK（行号 31918）；1ea67b3d 下行号为 27743/27755/27806/27815/27818/27825/28051/31841 | 锁竞争（面小；竞争等待无实测数据） |
| H-05 | 心跳重活（结构性） | 静态结构（未实测） | EngineHost::heartbeat 60Hz 在 UI/主线程做 publish + prune + drain | 心跳重活堆积（结构性风险，未实测） |
| H-06 | 打开/保存/SFZ 期分配拷贝 | 静态计数（非耗时实测） | open.rs clone=21/to_vec=14；save.rs clone=22/to_vec=18；sfz_load.rs clone=31/collect=21 | 内存分配风暴（静态计数；分配量未实测） |

根因分类口径（任务单）：主线程同步重活、投影全量重算、心跳重活堆积、
锁竞争、IO 阻塞、绘制过载、内存分配风暴、重复计算、可并行串行化。
本期实测覆盖：CPU 热点（H-03 墙钟 + strace）、分配量与拷贝量（H-01/H-06 静态计数）、
锁等待（H-04 仅结构，未实测竞争）、IO 等待（H-03 strace）、全量重算次数（H-02 静态计数）。
绘制过载与可并行串行化本期无测量，记缺数据。

## UI 操作台账（15 项）

| 操作 | 预算 | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 热点根因 | 优化目标 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 打开工程 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02、H-06 | 缺数据（待测量后按口径定） |
| 保存工程 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-06 | 缺数据（待测量后按口径定） |
| 播放 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-05（结构性） | 缺数据（待测量后按口径定） |
| 停止 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-05（结构性） | 缺数据（待测量后按口径定） |
| 拖动片段 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02 | 缺数据（待测量后按口径定） |
| 拖动音符 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02 | 缺数据（待测量后按口径定） |
| 缩放 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02 | 缺数据（待测量后按口径定） |
| 滚动 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02 | 缺数据（待测量后按口径定） |
| 切换面板 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 无 | 缺数据（待测量后按口径定） |
| 打开对话框 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 无 | 缺数据（待测量后按口径定） |
| 导出 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-01、H-02 | 缺数据（待测量后按口径定） |
| 冻结 | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-02、H-05 | 缺数据（待测量后按口径定） |
| 装载 SFZ | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | H-06 | 缺数据（待测量后按口径定） |
| 扫描插件 | 缺数据（UI 操作预算未定义） | 缺数据（MCP 侧仅错误样本，无有效样本） | 缺数据（MCP 侧仅错误样本，无有效样本） | 缺数据（MCP 侧仅错误样本，无有效样本） | 缺数据（MCP 侧仅错误样本，无有效样本） | H-01 | 缺数据（待测量后按口径定） |
| 下载 demo | 缺数据（UI 操作预算未定义） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | 缺数据（UI 侧未测量） | IO 阻塞类（网络下载；未实测） | 缺数据（待测量后按口径定） |

说明：UI 侧本期无逐操作耗时测量，基线分位与优化目标全部记缺数据；
异步状态与热点根因见下节长操作表与调用方核查表。

## 长操作台账

| 长操作 | 异步状态 | 首次反馈延迟 | 进展刷新最大间隔 | 取消生效时间 | 取消后状态 |
| --- | --- | --- | --- | --- | --- |
| 导出（WAV） | 异步（工作线程） | 进度 ticker 每 2s（设计值） | 2s（设计值；上界未实测） | 缺数据（取消口径存在，生效时间未实测） | 缺数据（取消后状态未验证） |
| 冻结烘焙 | 同步（主线程；publish/reload 内联） | 缺数据 | 缺数据 | 缺数据（未见取消口径） | 缺数据 |
| 装载 SFZ | 异步（后台槽位；invoke 立即返回 pending） | invoke 立即返回 pending | 缺数据 | 缺数据（重入拒绝 busy，非取消口径） | 缺数据 |
| 扫描插件 | 异步（工作线程） | 逐库进度回调 | 缺数据（逐库边界，非固定时间间隔） | 缺数据（取消在下一件库边界收尾，生效时间未实测） | 缺数据 |
| 下载 demo | 异步（工作线程） | 进度事件回调；首次延迟缺数据 | 缺数据 | 缺数据（CancelFlag 存在，生效时间未实测） | 缺数据 |
| 插件目录下载 | 异步（工作线程） | 进度回调（received/total）；首次延迟缺数据 | 缺数据 | 缺数据 | 缺数据 |
| 打开工程（启动期） | 异步（后台线程 stepwise + 进度） | OpenLoadPhase 进度回调 | 缺数据 | 缺数据（未见取消口径） | 缺数据 |
| 渲染（经导出路径） | 异步（随导出工作线程） | 随导出进度 ticker（2s 设计值） | 2s（设计值；上界未实测） | 缺数据（随导出取消口径，生效时间未实测） | 缺数据 |

说明：长操作指耗时可能超过一帧或需后台执行的操作；取消生效时间与取消后状态
本期均未实测，记缺数据，不编造数值。

## MCP 工具台账（54 个）

| 工具 | 类别 | 预算 p95 / p99 | n | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 结论 | 优化目标 p95 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| compare_song_snapshots | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| get_song_overview | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| svs_job | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| synthesize_singing | LongTask | 100.000ms / 无 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_apply_preset | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_ara_bind | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_ara_query | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_ara_render | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_ara_unbind | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_auto_align_tracks | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_close_project | Edit | 250.000ms / 500.000 | 1（提示性，n=1） | 104.238ms | 104.238ms | 104.238ms | 104.238ms | 预算内 | p95 ≤ 72.967ms（提示性，n=1） |
| yeban_correct_pitch | LongTask | 100.000ms / 无 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_correct_pitch_job | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_correct_pitch_notes | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_edit_automation | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_edit_notes | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_als | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_diagnostics | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_logic | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_midi | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_musicxml | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_export_stems | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_freeze_track | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_generate_drum_pattern | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_import_audio | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_import_midi | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_import_musicxml | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_launch_scene | LongTask | 100.000ms / 无 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_list_instruments | Query | 100.000ms / 250.000 | 5 | 0.167ms | 0.309ms | 0.309ms | 0.309ms | 预算内 | p95 ≤ 0.216ms |
| yeban_list_presets | Query | 100.000ms / 250.000 | 5 | 17755.830ms | 17876.460ms | 17876.460ms | 17876.460ms | 超预算 | p95 ≤ 100.000ms |
| yeban_list_proposals | Query | 100.000ms / 250.000 | 5 | 0.149ms | 0.245ms | 0.245ms | 0.245ms | 预算内 | p95 ≤ 0.171ms |
| yeban_load_plugin | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_load_sfz | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_merge_proposal | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_midi_input_probe | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_move_track | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_open_project | Edit | 250.000ms / 500.000 | 1（提示性，n=1） | 171.448ms | 171.448ms | 171.448ms | 171.448ms | 预算内 | p95 ≤ 120.014ms（提示性，n=1） |
| yeban_preset_bypass | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_propose_section | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_query_engine_state（错误路径样本（NO_ACTIVE_PROJECT）） | Query | 100.000ms / 250.000 | 5 | 0.267ms | 0.774ms | 0.774ms | 0.774ms | 预算内 | p95 ≤ 0.542ms |
| yeban_query_project（no-project）（错误路径样本（无工程打开）） | Query | 100.000ms / 250.000 | 3（提示性，n=3） | 0.258ms | 0.292ms | 0.292ms | 0.292ms | 预算内 | p95 ≤ 0.204ms（提示性，n=3） |
| yeban_query_project（with-project） | Query | 100.000ms / 250.000 | 3（提示性，n=3） | 2.727ms | 7.115ms | 7.115ms | 7.115ms | 预算内 | p95 ≤ 4.981ms（提示性，n=3） |
| yeban_record_wav | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_redo | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_reject_proposal | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_render_master | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_render_master_start | LongTask | 100.000ms / 无 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_render_master_status | Query | 100.000ms / 250.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_render_sfz_wav | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_save_preset | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_save_project | Edit | 250.000ms / 500.000 | 1（提示性，n=1） | 6.459ms | 6.459ms | 6.459ms | 6.459ms | 预算内 | p95 ≤ 4.521ms（提示性，n=1） |
| yeban_scan_plugins（错误路径样本（INVALID_PARAMETER_RANGE）） | Query | 100.000ms / 250.000 | 1（仅错误样本） | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_set_macro | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_undo | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |
| yeban_unfreeze_track | Edit | 250.000ms / 500.000 | 0 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 | 缺数据 |

协议行（非工具，仅供参考）：

| 调用 | n | 基线 p50 | 基线 p95 | 基线 p99 | 基线 max | 结论 |
| --- | --- | --- | --- | --- | --- | --- |
| initialize（协议握手，非工具；无工具类别预算） | 1（提示性，n=1） | 7.861ms | 7.861ms | 7.861ms | 7.861ms | 无预算口径 |
| tools/list（协议枚举，非工具；按查询类预算口径对照（仅供参考）） | 1（提示性，n=1） | 106.299ms | 106.299ms | 106.299ms | 106.299ms | 超预算（按查询类预算对照） |

## 缺数据清单

以下登记项本期无测量数据，明确记缺数据，不编造数值：

- MCP 工具：45 个无样本（见上表）。
- MCP 工具：yeban_scan_plugins 仅 1 次错误样本（INVALID_PARAMETER_RANGE），无有效样本。
- UI 操作：15 项全部无基线分位实测；15 项无预算定义。
- 长操作：取消生效时间与取消后状态全部未实测；进展刷新最大间隔仅导出/渲染有设计值 2s（未实测上界）。
- 热点：绘制过载与可并行串行化无测量；锁等待无竞争数据；H-03 剩余约 15s 进程内 CPU 未做 perf 归因（本机无 perf）。
- 预算：UI 操作预算未定义；initialize 无工具类别预算。

## 再生方法

```sh
python3 scripts/generate_latency_ledger.py
```

输入：docs/ledger/latency-ledger-measurements.json（已入库的测量数据）。输出：本文件。同一份输入重跑，输出逐字节一致。

<!-- END GENERATED -->
