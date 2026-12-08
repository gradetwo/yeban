# 五场景延迟基准（T-FIX-2006633）

本期只加测量，不改产品行为。采集入口：

```text
cargo build --release -p yeban-app --example latency_bench
python3 scripts/latency_bench_runner.py --runs 3 --profile release
python3 scripts/test_latency_bench_runner.py
```

聚合输出 `docs/ledger/latency-bench-measurements.json`，逐次原始输出在
`docs/ledger/latency-bench-raw/<scenario>/run-N.json`；`scripts/generate_latency_ledger.py`
直接消费同一份聚合数据，分位与台账共用 nearest-rank，`samples_ms` 组与 UI 操作台账同形。

## 五场景（全部由采集器生成，不手改生成物）

| 场景 | 生成方式 | 覆盖点 |
| :--- | :--- | :--- |
| 10 万音符工程 | `yeban_model::samples::project_with_notes(100_000)`（BASELINE-003 既有夹具） | 音符数恰好 100000；固定六操作 |
| 64 轨工程 | 由 `filled_project()` 派生：64 条非主总线轨，每轨 1 个 MIDI 片段（8 音符）、1 条音量自动化（2 点）、2 件设备链，均路由到主总线 | 轨道数 64；每轨片段/自动化/设备链齐全 |
| 大 SFZ 工程 | 生成 1000 个样本 WAV + 1000 个 `<region>` 的 SFZ；`SfzInstrument::load` 断言区域数=1000 | 样本文件数贴近 `DEFAULT_MAX_INCLUDE_FILES=1024`；导出走 `sample=` 真读 |
| 长音频工程 | 生成 4 条 30 秒 48 kHz 立体声 WAV，挂 4 个音频摆放；打开后 `waveform_cache::spawn_batch` 冷启动 | 多条长波形片段；波形缓存冷启动另有读数 |
| 空工程 | `default_project()`（0 轨 + 主总线） | 固定开销基线 |

## 固定操作脚本

| 操作 | 产品入口 | 样本口径 |
| :--- | :--- | :--- |
| 打开 | `open_project_archive_file` | 每次一次，预热一次不计 |
| 播放 | `ViewState::from_project_with_zoom_and_cursor`（播放头单帧投影） | 30 帧，每帧播放头前进 1/120 秒 |
| 拖动 | 移动第一条片段摆放起点 + `ViewState::from_project` | 5 次；空工程无片段时退化为拖播放头并在输出里写明 |
| 缩放 | `ViewState::from_project_with_zoom`，5 档 ticks-per-pixel | 5 次 |
| 保存 | `save_archive_file` | 5 次，原子归档写 |
| 导出 | `export_wav_with_sfz_file_and_assets` | 5 次，1 秒 48 kHz 立体声母带 |

每次进程只跑一个场景，跑前对六个操作各预热一次（不计入样本），避免页缓存/首次分配
混进稳态分位。运行器对每次运行先算 p50/p95/p99/max，再对多次运行的分位取中位数；
`worst_run_max_ms` 单独保留最坏一次运行的最大值，防止中位数把尖峰吃掉。

同步操作没有中间进度通道：首次反馈=完成返回，进展刷新最大间隔记 `null` 并写明原因，
⛔ 不编造 `0`。逐操作绝对值下限见运行器 `FLOORS_MS`，低于下限只做噪声保护，不判回归。

## 取消脚本

每场景对导出注入取消：起线程 2ms 后置位 `AtomicBool`，目标路径预置哨兵文件。断言：

- 导出返回 `WavExportError::Cancelled`；
- 哨兵文件字节逐字节不变（正式文件不被半写内容替换）；
- 工程规范化 JSON 的 SHA-256 前后相同；
- 工作目录没有 `.part` / `.tmp` 残留，未完成产物不出现在可用产物清单。

## 失败脚本

每场景跑同一套故障探针（与场景规模无关）：

- 读盘失败：截断的 ZIP 容器交给 `open_project_archive_file`，必须报容器错误；
- 写盘失败：父目录不存在时 `save_archive_file` 必须报锁/IO 错误；用最小探针工程把
  “写边界失败浮出”与夹具序列化耗时隔离（100k/长音频夹具序列化本身可达 1s，算进去
  会把 100ms 判据测成另一个对象）；
- 下载中断：本地 HTTP 服务端声明 100000 字节后只发 3 字节即断流，走产品
  `demo_download::download_to_expected`；必须报网络读取中断、无 `.part`/正式文件残留。

三项都断言失败浮出 ≤100ms；失败事件同时写一份 `*.failures.jsonl`，schema 与
`yeban_app::ui_latency::LATENCY_LOG_SCHEMA` 相同。

## 运行器自身的测试

`python3 scripts/test_latency_bench_runner.py` 覆盖：
nearest-rank 分位（含边界）、空样本返回 `None`、奇数/偶数中位数、逐统计量中位数、
绝对值下限噪声保护、固定六操作与五场景登记。
