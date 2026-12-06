# 调研：Beat This! 方法、许可与「夜半速度图」的落地路线

- 结论先行：**夜半已有速度图容器，离线渲染/导出已消费；实时走带仍未接线（`tempo_map` + `TempoMap`，#339）**，缺的是“从音频里测出速度变化”这一段作者工具。Beat This! 是目前最合适的外部方法（MIT、权重公开、无 DBN、对变速友好），但它是 **~20M 参数 / 78 MB 的神经网络**，不能塞进实时音频线程，只能作为**离线分析**跑，产出 beat/downbeat 时间戳再喂给现有的 `SetTempoPoint` 通道。
- 本单只做方法调研与接入点建议，不搬代码、不改产品代码。

## 1. Beat This! 是什么（出处）
| 项 | 事实 | 出处 |
| --- | --- | --- |
| 论文 | Foscarin, Schlüter, Widmer, *Beat This! Accurate beat tracking without DBN postprocessing*, ISMIR 2024 | arXiv:2407.21658v1（`https://arxiv.org/pdf/2407.21658v1.pdf`） |
| 许可 | **MIT**（官方仓库 CPJKU/beat_this） | `https://github.com/CPJKU/beat_this`（pypi 页同述：`https://pypi.org/project/beat-this/`） |
| 模型体积 | 主模型 **~20M 参数 / 约 78 MB**（每 seed 一份）；**小模型 ~2M 参数 / 约 8.1 MB** | arXiv 表 2 段落 + PyPI 模型清单 |
| 输入 | 30 s 单声道 22.05 kHz → 128 bin mel（30 Hz–10 kHz，窗 1024/跳 441 = 50 fps） | arXiv §3 |
| 结构 | 卷积＋「部分 transformer」（时间/频轴交替）→ beat/downbeat 两个头；**去掉 DBN 后处理**，只做极简峰值选取 | arXiv §3.1、摘要 |
| 输出 | 逐帧 beat / downbeat 概率 → 时间戳 | 同上 |
| 训练数据 | 18 个数据集、**4556 段**（含变速、变拍号、古典）；GTZAN 只做测试 | arXiv §4.2 |

## 2. 精度（GTZAN 测试集，表 2）
| 系统 | Beat F1 | Beat CMLt | Beat AMLt | Downbeat F1 | Downbeat CMLt | Downbeat AMLt |
| --- | --- | --- | --- | --- | --- | --- |
| Hung et al.（前 SOTA，未开源） | 88.7 | 81.2 | 92.0 | 75.6 | 71.5 | 88.1 |
| **Beat This! 主模型** | **89.1 ± 0.3** | 79.8 | 89.8 | **78.3 ± 0.4** | 67.3 | 79.1 |
| Beat This! 小模型（2M） | 88.8 | 79.4 | 89.0 | 77.2 | 65.3 | 78.0 |
| 主模型 + DBN | 88.1 | 80.5 | 91.1 | 77.4 | **73.3** | **87.8** |

8 折交叉验证的代表数字（同文表 1）：Ballroom 97.5 / HJDB 98.2 / Beatles 94.5 / Groove MIDI 93.7，但 **SMC 62.7、RWC Classical 77.1、ASAP 76.3、Simac 77.9** —— 自由速度与古典是明确的弱项。
**这两点对夜半的含义**：① F1 高但 **连续性（CMLt/AMLt）低于带 DBN 的系统**，即偶发非周期 beat；② 古典/自由速度场景误差明显更大，所以**不能把检测结果当成"权威网格"直接锁死**，必须允许用户手动改。

## 3. 夜半现状（唯一事实源，逐条 `file:line`）
| 能力 | 现状 | 位置 |
| --- | --- | --- |
| 工程级速度 | `bpm` + `tempo_map: BTreeMap<u64, f64>`（tick>0 的变速点）+ `time_signature` / `time_signature_map` | `crates/yeban-model/src/project.rs:2761-2767`（`bpm` `:2761`、`tempo_map` `:2763`）；`tempo()` 在 `:3007-3009` |
| 速度图投影 | `TempoMap`：`new` / `constant` / `bpm_at_tick` / `frames_at_tick` / `frames_between_ticks` / `ticks_for_frames_from` / `micros_at_tick` / `ticks_at_micros`；空表逐位委托旧换算 | `crates/yeban-model/src/time_math.rs:102-454`，注释 `:92-100` |
| 离线渲染/导出的消费面 | 引擎快照、合成器 tick→帧、音频片段、离线渲染、Logic 导出已消费速度图；**实时走带没有消费** | `crates/yeban-engine/src/snapshot.rs:1132-1149`、`synth.rs` `TickTimebase` `:4339-4357`、`audio_clip.rs:479-484`；`crates/yeban-app/src/render_core.rs:844-849`、`crates/yeban-render/src/engine_source.rs:231-234`、`crates/yeban-render/src/logic.rs:1638-1640/5006-5049`；实时边界 `crates/yeban-app/src/engine_host.rs:281-289` |
| 写入通道 | `Op::SetTempoPoint`；MCP 的 `setTempoPoint` 形态；MIDI 导入会写 `tempo_map` | `crates/yeban-model/src/ops.rs` 变体 `SetTempoPoint` `:1257-1264`、`Op::precondition` 校验臂 `:3332-3359`、`Op::commit` 应用臂 `:5420-5430`；`crates/yeban-mcp/src/domain/notes.rs:2263`；schema `schemas/mcp-tools.schema.json:8565-8597`（`"const": "setTempoPoint"` 在 `:8579`）；`crates/yeban-mcp/src/domain/import_midi.rs:393` |
| 界面 | 只有**单一 bpm 输入**与启动页 **tap tempo**，**没有速度图编辑器** | `crates/yeban-app/ui/app.slint` `bpm-val` `:320`、`startup-tap-tempo` 回调 `:1967`（启动页调用点 `:5008`） |
| **音频测速** | **完全没有**（`grep -iE "beat.?detect|beatgrid|detect_bpm|tempo_detect"` = 0 命中） | 全仓 |

⇒ 缺口被精确界定为：**"音频 → beat/beat-grid → `SetTempoPoint` 序列"** 这一跳。**不是**播放层缺能力，也不是模型缺容器。

## 4. 三种接入方案对比
| 方案 | 做法 | 优点 | 代价 / 风险 | 建议 |
| --- | --- | --- | --- | --- |
| **A. 外部命令行侧车（离线分析）** | 用户在「分析速度」里选一段音频，夜半调用外部可执行文件（Python `beat_this` 或 Rust `beat-this` crate 的 CLI），读回 beat 时间戳 JSON，转换成 `SetTempoPoint` 序列并作为一个**可撤销的提案**提交 | 与产品二进制解耦；模型 78 MB 不进仓库；MIT 允许 | 需要用户机器上有 Python/模型文件，或首次下载权重；跨平台分发麻烦 | **首选起点**（P1） |
| **B. 进程内推理（ONNX / rten）** | 把 ONNX 权重（FP32 ~83 MB、small ~10 MB）内嵌或按需下载，用 `rten` 纯 Rust 跑 | 体验一致、无需外部依赖 | 给 78 MB 二进制膨胀；CPU 推理占时；`ort` 后端要 `libonnxruntime`；第三方 Rust 移植（lib.rs `beat-this`）非官方 | 等 A 验证过再议（P3） |
| **C. 只做导入（不做推理）** | 支持读外部 `.beats`/`beats.json`（Beat This! 与多数工具的通用产物），映射成速度图 | 零依赖、最小面、立刻可用 | 用户仍需在别的工具里跑分析 | **与 A 并行做**，作为兜底（P0） |

**为什么不选"直接移植 Python 推理"**：模型是 ~20M 参数的 transformer，30 s 窗口一次前向在 CPU 上就不适合放在 UI 线程；而夜半的实时线程有零分配红线（`AGENTS.md`），推理只能离线跑，所以 A/B 都是"离线任务"，不必进入音频回调。

## 5. 落地路线与判据
**P0（可先行，改动小）**：`导入 beat 文件 → 速度图`
- 判据 1：给定固定 beat 时间戳 CSV，导入后 `tempo_map` 的点与期望逐点相等（±1 tick）。
- 判据 2：只有单一速度 ⇒ 不写 `tempo_map`，只写 `project.bpm`（与 MIDI 导入 `#342` 口径一致，见 `import_midi` 单值判据）。
- 判据 3：导入是**一次 `commit_ops`**，一次 `Cmd+Z` 可整体回滚（与现有撤销口径一致）。

**P1（核心）**：`分析速度` 入口
- 判据 4：对合成鼓循环（已知 BPM）检测误差 ≤ 1 BPM。
- 判据 5：变速片段（前 8 小节 100 BPM → 后 8 小节 120 BPM）至少产出 2 个速度点，且点位置落在真实变化处 ±1 拍。
- 判据 6：检测结果一律以**提案**进入，未确认前不改工程（与 `proposals.rs` 的提案面同构，见 `crates/yeban-app/src/proposals.rs`）。
- 判据 7：古典/自由速度样本允许判失败，**但必须明确说"检测不可靠"**，不得静默写入一条错的网格。

**P2（体验）**：速度图可视化编辑（拖动速度点）+ 与节拍器/网格显示联动。

## 6. 许可与致敬
- Beat This!：**MIT**，作者 Francesco Foscarin、Jan Schlüter、Gerhard Widmer（JKU Linz / CPJKU）。若采用，需在 `NOTICE.md` 增补致谢与 MIT 许可全文，并在文档里写明"速度检测方法来自 Beat This!（ISMIR 2024）"。
- 参考的 Rust 移植 `beat-this`（lib.rs，MIT）可作方案 B 的参考实现，但**非官方**，采用前需自行核对与论文的一致性。
- 夜半侧不复制其代码即可（只要调 CLI 或读 beat 文件），**方法引用 + 数据格式互操作**是最小法律面。

## 7. 未验证项（诚实标注）
- 本机（2 vCPU / 4 GB / 无 GPU）**没有跑过 Beat This! 推理**，上述精度数字全部来自论文，未在本仓音频上复测。
- 未评估模型文件在分发时的体积/首启下载体验，也未评估 CPU 上单曲分析耗时。
- `tempo_map` 的 GUI 编辑入口目前不存在，P1 的"提案确认"界面需要新设计。
