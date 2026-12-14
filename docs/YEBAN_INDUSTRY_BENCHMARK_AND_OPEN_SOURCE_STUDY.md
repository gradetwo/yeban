# 夜半 (Yeban) 专业桌面 DAW 行业顶级软件深度调研与开源生态融合战略 (Slint + Pure Rust 原生桌面版)

> **项目信息**：夜半 (Yeban DAW) | 协议：GPLv3 附 CLAP 插件加载附加许可 (GPLv3 §7) | 仓库：`https://github.com/gradetwo/yeban`
> **文档状态**：Informative / Research（事实调研与生态战略参考）
> **规范版本**：`v1.0.0-rev2` (2026-10-04) | 项目研发起步版本：`v0.0.1` | 路线图 GA 目标 `v1.0.0`（**不是当前生产基线**；当前 workspace 版本 `0.0.1`，README 包名 `yeban-0.0.1-*`）
> **文档依赖**：`Depends-on: docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md, docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md, LEGAL.md, CONTRIBUTING.md, THIRD_PARTY_LICENSES.md`

> [!IMPORTANT]
> ### 🌟 夜半 (Yeban) 核心工程宪章与研发准则 (Core Mandates)
> 1. **开源与许可协议 (GPLv3)**：本项目在 GitHub 全面开源，遵循 **GNU General Public License v3.0 (GPLv3)** 协议，附带 GPLv3 §7 允许的 CLAP 专有插件动态加载例外条款。第三方基于本项目 Fork 并闭源分发须自行向 SixtyFPS GmbH 获取 Slint 商业许可，并须另行取得夜半代码著作权人的单独商业闭源许可（LEGAL.md 29-30；**当前不提供**该许可）；
> 2. **原生桌面技术栈 (Slint + Rust)**：纯血 **Slint 响应式矢量 GUI + 纯 Rust 低时延实时音频引擎**。坚决**不做任何 Web / Wasm / AudioWorklet 版本**，彻底摆脱浏览器沙盒与 JavaScript GC 爆音；
> 3. **AI Agent 自主研发范式 (Autonomous AI Agent Development)**：本调研与生态战略直接作为 **自主 AI Agent** 进行技术选型、依赖管理与架构融合的决策输入库；
> 4. **零人力工时评估 (Zero Human Staffing Estimation)**：**彻底废除所有传统软件工程的人工人力、人月、人天及工时评估**。以可验证的机器基准指标和开源合规检查为唯一研发准绳。

> **修订记录 (Revision Log，历史记录，不代表当前实现状态)** ：

> - `v1.0.0-rev2` (2026-10-04)：**外部事实核验与调研结论修正**。
>   1. **关键事实核验状态表全面更新**：逐项核实 Slint Testing Backend 行为边界、VST3 SDK 3.8.0+ MIT 许可生效、ASIO SDK GPLv3 选项、`nih-plug` maintenance mode、DeepFilterNet MIT/Apache-2.0 双许可、Basic Pitch ONNX 模型 Apache-2.0 等；
>   2. **Slint 无头能力描述修正**：区分 `i-slint-backend-testing`（内部 crate，不渲染像素，仅属性断言）与 `SoftwareRenderer`（Tier 1 视觉截图方案）的职能边界；
>   3. **nih-plug 维护状态风险标记**：确认 `nih-plug` 处于 maintenance mode，新增风险条目 RSK-35；
>   4. **ASIO 策略更新**：反映 ASIO SDK 已提供 GPLv3 开源选项，但保持默认 WASAPI 策略并补充法务确认要求；
>   5. **DeepFilterNet 许可修正**：确认为 MIT/Apache-2.0 双许可，非单一 MIT。
> - `v1.0.0-rev1` (2026-10-04)：**语义化版本重构 (Semantic Versioning Alignment)**。
>   1. **版本体系从零起步**：确立全新从头研发原则，项目起步版本为 `v0.0.1`；
>   2. **核心首发版本重定位**：原规划中的 `v3.0` 正式确立为首发生产版本 **`v1.0.0`**（工业基石与纯血原生首发版）；
>   3. **竞品追溯与工业蓝图版本平移**：追溯矩阵与技术蓝图中的版本标签平移为 `v1.0.0`、`v1.1.0`、`v1.2.0`、`v1.5.0` 与 `v2.0.0`。
> - `v3.0-rev7` (2026-10-04)：**开源前阻断项清零、事实核验状态表建立与风控矩阵扩容 (依据权威专家评审 P0 意见)** 。
>   1. **确立 Informative / Research 参考性状态**：明确与 Normative 规范文件的职能边界；
>   2. **建立"关键事实核验状态表"** ：逐项厘清 Slint 官方能力、VST3 SDK 3.8.0+ MIT 切换、nih-plug 边界、Basic Pitch/DeepFilterNet 模型定位与 signalsmith-stretch 许可；
>   3. **知识产权与许可证矩阵全量扩容**：补齐 Skia、FemtoVG、Noto Serif SC 开源字体、Lucide 图标集（计划）与 182 条世界音乐乐理规则库许可审计；
>   4. **彻底清理残留夸大修辞**：消除所有非量化形容词，全面转换为工业级性能基准与工程事实。
> - `v3.0-rev6` (2026-10-04)：系统闭环、许可隔离与工业蓝图精准收敛。
> - `v3.0-rev5` (2026-10-04)：开源合规与合规审计升级，更名为"夜半 (Yeban)"，确立整体以 GPLv3 许可证在 GitHub 开源，建立 CLAP §7 例外与 Slint 双授权声明。
> - `v3.0-rev4` (2026-10-04)：增补 Slint 无头架构与内嵌 MCP 内省技术优势。
> - `v3.0-rev3` (2026-10-04)：重大技术架构转型，彻底放弃 Web 路线，确立 Slint GUI + Pure Rust 原生桌面 DAW 路线。

> **调研目的**：深入解构全球顶级商业 DAW 与工业级音频工具的设计哲学、技术实现、优缺点与商业护城河；全面盘点开源世界中成熟的音频宿主、Rust 原生音频生态（Crates）、Slint 原生 GUI 表现力、采样引擎与音频 AI 模型，为夜半 (Yeban) 确立"**汲取行业顶级精髓、规避历史遗留痛点、最大化复用 Rust 开源生态、打造高确定性与高内省性的纯血原生桌面差异化优势**"的实施指南。

---

## 目录
0. [关键事实核验状态表 (Factual Verification Matrix)](#0-关键事实核验状态表-factual-verification-matrix)
1. [行业顶级商业 DAW 深度解构与优缺点对比](#1-行业顶级商业-daw-深度解构与优缺点对比)
   - [1.1 Ableton Live 12: 双视图同构与即兴机架标杆](#11-ableton-live-12-双视图同构与即兴机架标杆)
   - [1.2 Bitwig Studio 5: 模块化解耦与沙盒宿主之王](#12-bitwig-studio-5-模块化解耦与沙盒宿主之王)
   - [1.3 Apple Logic Pro 11: 极致生态资产与原生 AI 伴奏](#13-apple-logic-pro-11-极致生态资产与原生-ai-伴奏)
   - [1.4 Cockos REAPER 7: 极致性能、万能路由与脚本哲学](#14-cockos-reaper-7-极致性能万能路由与脚本哲学)
   - [1.5 FL Studio 24: 钢琴卷帘之巅与步进编曲心流](#15-fl-studio-24-钢琴卷帘之巅与步进编曲心流)
   - [1.6 PreSonus Studio One 7: 一体化拖拽与集成母带工程](#16-presonus-studio-one-7-一体化拖拽与集成母带工程)
   - [1.7 Web DAW 的物理局限与全面转型原生桌面之必然](#17-web-daw-的物理局限与全面转型原生桌面之必然)
   - [1.8 全球主流专业 DAW 七维横向对比矩阵](#18-全球主流专业-daw-七维横向对比矩阵)
2. [专业 DAW GUI 框架横向评测与 Slint 选型决策](#2-专业-daw-gui-框架横向评测与-slint-选型决策)
   - [2.1 主流音频 GUI 框架横向对比 (JUCE, Qt, egui, iced, Slint)](#21-主流音频-gui-框架横向对比-juce-qt-egui-iced-slint)
   - [2.2 为什么选择 Slint 构筑下一代专业 DAW 界面](#22-为什么选择-slint-构筑下一代专业-daw-界面)
3. [开源音频宿主与引擎项目借鉴](#3-开源音频宿主与引擎项目借鉴)
   - [3.1 Tracktion Engine (JUCE): 现代商业级 DAW 引擎骨架](#31-tracktion-engine-juce-现代商业级-daw-引擎骨架)
   - [3.2 Ardour 8: 工业级精准时间与多通道路由标杆](#32-ardour-8-工业级精准时间与多通道路由标杆)
   - [3.3 Zrythm: 现代化音频宿主架构探索](#33-zrythm-现代化音频宿主架构探索)
4. [Rust 原生顶级音频武器库盘点与集成评估](#4-rust-原生顶级音频武器库盘点与集成评估)
   - [4.1 插件格式与宿主桥接: CLAP/VST3 手写 ABI 与 ASIO 隔离](#41-插件格式与宿主桥接-clapvst3-手写-abi-与-asio-隔离)
   - [4.2 跨平台硬件音频 IO: cpal, rodio 与 rtrb](#42-跨平台硬件音频-io-cpal-rodio-与-rtrb)
   - [4.3 纯 Rust 解码与文件 IO: symphonia, hound, midly, RF64](#43-纯-rust-解码与文件-io-symphonia-hound-midly-rf64)
   - [4.4 高性能采样率转换与 DSP: rubato, fundsp, biquad](#44-高性能采样率转换与-dsp-rubato-fundsp-biquad)
   - [4.5 空间几何、版本图谱与实时协同: rstar, yrs](#45-空间几何版本图谱与实时协同-rstar-yrs)
5. [开源音源格式与采样引擎深度调研](#5-开源音源格式与采样引擎深度调研)
   - [5.1 SFZ 生态与 sfizz 引擎](#51-sfz-生态与-sfizz-引擎)
   - [5.2 SoundFont 2 (SF2/SF3) 与 Decent Sampler](#52-soundfont-2-sf2sf3-与-decent-sampler)
   - [5.3 专有采样格式清理与外置转换规范](#53-专有采样格式清理与外置转换规范)
6. [开源音频 AI 与机器学习模型集成调研](#6-开源音频-ai-与机器学习模型集成调研)
   - [6.1 音源分轨 (Stem Separation): Meta Demucs v4 与 BS-Roformer](#61-音源分轨-stem-separation-meta-demucs-v4-与-bs-roformer)
   - [6.2 音频转 MIDI (Audio-to-MIDI): Spotify Basic Pitch 与 CREPE](#62-音频转-midi-audio-to-midi-spotify-basic-pitch-与-crepe)
   - [6.3 智能音频降噪: DeepFilterNet](#63-智能音频降噪-deepfilternet)
7. [开源许可证审计与知识产权风控矩阵 (License Audit & IP Risk Matrix)](#7-开源许可证审计与知识产权风控矩阵-license-audit--ip-risk-matrix)
8. [行业痛点与夜半 (Yeban) 设计决策追溯矩阵 (Traceability Matrix)](#8-行业痛点与-yeban-设计决策追溯矩阵-traceability-matrix)
9. [夜半 (Yeban) 工业融合架构蓝图](#9-夜半-yeban-工业融合架构蓝图)
10. [参考资料与权威来源 (References)](#10-参考资料与权威来源-references)

---

## 0. 关键事实核验状态表 (Factual Verification Matrix)

为确保开源发布的严谨性，对调研引用的核心事实与第三方依赖状态进行独立查证核验：

| 调研对象 / 技术声明 | 原始假设 / 历史表述 | 独立查证与核验结论 | 状态标记 | 落地规范影响 |
| :--- | :--- | :--- | :---: | :--- |
| **Slint 上游 MCP / 测试能力** | 假定 `slint/mcp` 与 `SLINT_MCP_PORT` 已稳定可用 | 官方 Testing 后端与自定义 Platform 稳定；官方内嵌 MCP 尚处实验性，未作为正式语义发布 | ⚠️ 部分核实 (已兜底) | 架构解除对其强依赖，采用自研 `yeban-ui-test-port` 适配层与 Tier 1 软件光栅化兜底 |
| **Slint Testing Backend 行为** | 假定 `i-slint-backend-testing` 可用于视觉截图 | **⚠️ 关键修正**：该 crate 为 Slint 内部 crate，不遵循 semver；Testing Backend **默认不渲染像素**，文本以固定字号测量，仅适用于属性断言与逻辑测试，**不可用于视觉回归截图** | ⚠️ 已修正 | 视觉回归 Golden 图必须由 Tier 1 软件光栅化（`SoftwareRenderer` + Framebuffer 捕获）产出；Testing Backend 仅用于属性断言 |
| **VST3 SDK 开源许可** | 历史表述双许可存在 GPL 传染风险 | Steinberg 于 2025 年 10 月 20 日正式将 VST3 SDK 3.8.0 切换为 MIT 许可；GPLv3 与专有双许可已终止 | ✅ 已核实 | 锁定依赖版本 ≥ 3.8.0，优先走 MIT 路径彻底消除上游传染风险 |
| **ASIO SDK 开源状态** | 假定可直接随源码分发 | Steinberg 于 2025 年 10 月将 ASIO SDK 扩展为 **GPLv3 开源许可**（与原有专有许可并存）。GPLv3 版本对闭源分发不适用，但夜半以 GPLv3 发布可合规使用。**仍严禁将 ASIO SDK 头文件与源码打包入仓库** | ✅ 已核实 (策略修订) | 夜半以 GPLv3 发布可合规使用 ASIO GPLv3 版本，但为降低 Windows 用户构建门槛，官方默认使用 WASAPI 共享模式（自研输出腿），独占当前不受支持（见 `LEGAL.md:63`）；ASIO 支持作为可选特性，须法务确认 |
| **nih-plug 维护状态** | 假定可直接作为长期稳定的插件框架 | **⚠️ 关键发现**：`nih-plug` 处于 **maintenance mode**（维护模式），核心开发者已转向其他项目。社区 fork（如 `glittercowboy/nih-plug`）仍在活跃维护 | ⚠️ 需关注 | `yeban-vst` 模块须评估社区 fork 或自研最小 VST3/CLAP 包装层；锁定当前稳定版本并监控上游活跃度 (RSK-35) |
| **Spotify Basic Pitch** | 假定可直接在轻量环境下高精度转录 | 模型 230444 字节（ONNX 格式），基于轻量 CNN 架构，**Apache-2.0 协议**，支持 ONNX 跨平台推理，商业使用 OK | ✅ 已核实 | 计划集成于 `yeban-services` 作为本地扒带工具（**规划；yeban-services 已有 286 行文件热重载提示，但 AI 分轨/降噪未集成**），模型权重独立分发 |
| **DeepFilterNet** | 假定可用于通用母带降噪 | 主要面向全频带语音增强（Speech Enhancement），非乐器母带降噪。**许可为 MIT/Apache-2.0 双许可** | ✅ 已核实 | 精准定位于人声音轨近线修复与播客语音处理，非全曲母带工具 |
| **signalsmith-stretch** | 替代 Rubber Band 避免 GPL 传染 | MIT 许可证，C++20/Rust 绑定，瞬态保留与共振峰平移优秀，商业友好 | ✅ 已核实 | 作为系统唯一内置音频弹性拉伸与变调算法，替代双许可的 Rubber Band |
| **rstar R*-Tree** | 空间索引用于钢琴卷帘视口裁剪 | MIT / Apache-2.0 双许可，纯 safe Rust 实现，支持自定义点类型与批量加载 | ⚠️ 选型建议（未集成） | 仅技术选型；`Cargo.toml`/`Cargo.lock` 无 `rstar` 依赖，当前未用于视口裁剪 |
| **yrs CRDT** | Rust Yjs 端口用于多 Agent 协同 | 维护活跃（y-crdt 组织），与 Yjs 二进制协议兼容，支持跨语言互操作 | ⚠️ 选型建议（未集成） | 仅 v1.5.0 技术预留；`Cargo.toml`/`Cargo.lock` 无 `yrs` 依赖 |
| **cpal 音频 I/O** | 跨平台音频 I/O 库 | 版本 0.18.2（`Cargo.toml:98`），RustAudio 组织维护，支持 ALSA/CoreAudio/WASAPI/JACK，安全策略文件已部署 | ✅ 已核实 | 作为系统唯一跨平台音频硬件 I/O 抽象层 |
| **rtrb SPSC 队列** | 实时安全 SPSC 环形缓冲 | 版本 0.4.0（`Cargo.toml:99`），Apache-2.0，支持 `no_std`，提供 `bulk_push`/`bulk_pop` 批量 API | ✅ 已核实 | 作为 UI 线程与音频线程间唯一无锁通信渠道 |
| **symphonia 解码** | 纯 Rust 全格式解码 | 版本 0.6.1（`Cargo.toml:100`），MPL-2.0 许可，支持 AAC/FLAC/MP3/Vorbis/ALAC 等，MSRV 1.85 | ✅ 已核实 | 作为 `yeban-decode` 的核心解码引擎 |
| **rubato 重采样** | 高保真采样率转换 | 版本 5.0.1（`Cargo.toml:101`），MIT 许可，设计时考虑实时安全性，避免处理中分配 | ✅ 已核实 | 作为采样率自适应重采样的核心库 |
| **midir MIDI I/O** | 跨平台实时 MIDI 处理 | 版本 0.11.1（`Cargo.toml:102`），MIT 许可，ALSA/WinMM/CoreMIDI 后端，支持虚拟端口与 SysEx | ✅ 已核实 | 作为物理 MIDI 输入直连的底层库 |

---

## 1. 行业顶级商业 DAW 深度解构与优缺点对比

### 1.1 Ableton Live 12: 双视图同构与即兴机架标杆
* **产品地位**：全球电子音乐、Hip-Hop、舞台演出（Live Performance）与现代编曲的事实标准。
* **核心优势（学习目标）** ：
  1. **Session View 与 Arrangement View 双视图体系**：基于卡片网格的 Clip Launcher 与线性时间轴无缝映射，按下 `Tab` 键实现视图零时延切换；
  2. **Device Rack（设备机架并行链）** ：支持将合成器与效果器打包为 Rack，并可在内部创建多个平行 Chain，通过 Macro 旋钮实现多参数联动；
  3. **Warp 弹性音频引擎**：提供 Beats、Tones、Texture、Complex 等多种声学拉伸算法，支持瞬态切片与节拍吸附。
* **核心缺陷（规避目标）** ：
  - **单进程连带闪退**：缺乏独立的沙盒隔离，第三方插件发生内存段错误（SIGSEGV）时整个 Live 会直接崩溃；
  - **无原生版本分支与协作能力**：工程文件（`.als`）本质为 Gzip 压缩的 XML，无法进行语义化 Git Diff；
  - **单步撤销栈线性受限**：不支持分支撤销树，撤销后若进行新编辑，被跳过的历史操作永久丢失。

### 1.2 Bitwig Studio 5: 模块化解耦与沙盒宿主之王
* **产品地位**：由 Ableton 前核心工程师离职创立，以模块化架构与沙盒防护著称的现代化宿主。
* **核心优势（学习目标）** ：
  1. **工业级沙盒化插件防护 (Crash-Proof Sandboxing)** ：每个第三方 VST/CLAP 插件均运行在独立子进程中。支持按插件或按供应商隔离，插件崩溃时工程完全不卡顿、不闪退，界面直接提供热重启按钮；
  2. **The Grid 模块化声音设计**：基于有向无环图（DAG）的完全模块化声音引擎，原生支持多音符 MPE 维度；
  3. **CLAP 格式核心联合倡导者**：推动摆脱 Steinberg VST3 的历史许可束缚，实现多线程共享与更低的时钟抖动。
* **核心缺陷（规避目标）** ：
  - 原声乐器资产库体量不及 Kontakt 与 Logic Pro；
  - 复杂工程多进程 IPC 调度存在固有系统开销。

### 1.3 Apple Logic Pro 11: 极致生态资产与原生 AI 伴奏
* **产品地位**：苹果生态旗舰，流行音乐唱片工业、影视配乐与商业录音棚的核心工具。
* **核心优势（学习目标）** ：
  1. **海量顶级开箱即用音色资产**：70GB+ 的 Factory Sound Library（Alchemy 合成器、Studio Strings、Sculpture 物理建模）；
  2. **AI Session Players (伴奏乐手矩阵)** ：提供 Drummer、Bass Player、Keyboard Player，制作人调节参数，AI 自适应演奏富有动态的人性化声部；
  3. **内置 Stem Splitter (音源分轨)** ：直接基于 CoreML 实现人声、鼓、贝斯、乐器的 4-Stem 分离。
* **核心缺陷（规避目标）** ：
  - **生态严密闭环**：强力绑定 macOS 与 iPadOS，100% 无法在 Windows 或 Linux 端运行；
  - **插件格式单一**：仅支持 Apple AUv2/AUv3，不支持 VST3 与 CLAP。

### 1.4 Cockos REAPER 7: 极致性能、万能路由与脚本哲学
* **产品地位**：全球独立音乐人、游戏音频工程师与工业声学工程师高度推崇的高性能 DAW。
* **核心优势（学习目标）** ：
  1. **极致轻量与闪电启动**：安装包仅约 15MB，冷启动迅速，多核 CPU 调度性能极为优异；
  2. **万能音轨模型（Universal Track Architecture）** ：没有音频轨/MIDI轨/总线轨的刻意划分，单轨支持高达 64 个内部物理音频通道；
  3. **JSFX 实时编译脚本效果器**：支持用户用轻量类 C 脚本直接编写实时 DSP，边播放边热编译生效。
* **核心缺陷（规避目标）** ：
  - 默认 UI 学习曲线陡峭；
  - 零内置原声乐器音色库，高度依赖第三方音源；
  - 无 Session View 卡片式即兴触发矩阵。

### 1.5 FL Studio 24: 钢琴卷帘之巅与步进编曲心流
* **产品地位**：全球嘻哈、EDM 与卧室制作人占有率第一。
* **核心优势（学习目标）** ：
  1. **高度流畅的钢琴卷帘交互 (Piano Roll UX)** ：Ghost Notes（幽灵透视）、Quick Strum（扫弦拟真）、Stamp Chords（和弦印章）、Slide Notes（变频滑音包络）；
  2. **Pattern + Channel Rack 步进鼓机**：制作节奏律动效率极高。
* **核心缺陷（规避目标）** ：
  - 通道架、调音台与播放列表（Playlist）早期属于三层分离架构，大型工程连线复杂度高；
  - 早期自动化包络线散落在时间轴上，缺乏轨道专属自动化车道。

### 1.6 PreSonus Studio One 7: 一体化拖拽与集成母带工程
* **产品地位**：现代主流流行音乐制作新星，吸收了多个传统 DAW 的设计优势。
* **核心优势（学习目标）** ：
  1. **全局拖拽交互 (Drag-and-Drop Everything)** ：拖拽乐器直接建轨；拖拽效果器至轨道直接插入；拖拽音频至采样器自动切片；
  2. **编曲轨道与草稿箱 (Arranger Track & Scratch Pads)** ：支持宏观调整段落结构并在并行的草稿箱试验编曲方案；
  3. **原生母带发布项目页 (Project Page)** ：混音完稿后直通母带处理与 DDP / 数字发行镜像生成。

### 1.7 Web DAW 的物理局限与全面转型原生桌面之必然
Web 音乐创作先驱（如 BandLab [1]、Soundtrap [2]）虽然实现了浏览器开箱即用，但在专业音频工业级领域存在无法逾越的**物理天花板**：
1. **浏览器沙盒与第三方商业插件物理绝缘**：无法直接 `dlopen` 加载本地 C++ 编写的 VST3 / CLAP 动态库，专业混音师依赖的 Kontakt 7、Serum、FabFilter 等大件完全无法使用；
2. **音频硬件与驱动受限**：Web Audio API 无法接管专有硬件 ASIO 或 CoreAudio 独占流，输入输出往返延迟难以压缩至专业监听所需的 5ms 以内；
3. **内存与存储物理限制**：32 位 Wasm 内存上限（4GB）无法容纳多层立体声大体积管弦音色库；
4. **决策结论**：**夜半 (Yeban) 全面放弃 Web/Wasm 架构，转型为纯 Rust 原生桌面 DAW（Slint + Native Audio Engine）** ，直面 REAPER、Bitwig 与 Ableton Live，打造高确定性、低时延的专业级编曲生产力工具。

---

### 1.8 全球主流专业 DAW 七维横向对比矩阵

| 评估维度 | Ableton Live 12 | Bitwig Studio 5 | Cockos REAPER 7 | FL Studio 24 | PreSonus Studio One 7 | 夜半 (Yeban) (Slint + Pure Rust) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **底层架构语言** | C++ | Java / C++ | 纯 C / C++ | Delphi / C++ | C++ | **Rust 核心 + 平台 FFI 边界**：核心音频/DSP 以 safe Rust 为主；app/宿主在 Win32/objc2/VST3 ABI 处有显式 `unsafe`，不是全仓无 unsafe |
| **GUI 渲染框架** | 自研矢量 C++ | Java / OpenGL | 自研 Win32 / GDI / SWELL | 自研 Delphi / Direct2D | 自研 C++ 矢量引擎 | **Slint 响应式矢量引擎 (FemtoVG/Skia/OpenGL)** |
| **插件防崩溃沙盒**| ❌ 无 (单进程) | ✅ 3级进程隔离沙盒 | ⚠️ 独立进程桥 (可选) | ❌ 无 (易闪退) | ❌ 无 | **目标 v2.0.0 共享内存崩溃隔离宿主（`yeban-plugin-host`；隔离/实时通道仍有未落地项，见 4.1）** |
| **版本管理能力** | ❌ 仅另存为 | ❌ 仅本地历史 | ❌ 无内置分支图 | ❌ 无 | ⚠️ Scratch Pad (草稿箱) | **✅ 领域操作日志 + 匿名撤销树 + 分支 A/B 盲听** |
| **钢琴卷帘交互** | 良好 | 优秀 (MPE 支持) | 一般 (需大量定制) | 行业标杆 (Ghost/Slide) | 良好 (智能工具) | **基于 FL 交互设计参考 + Slint 120 FPS 原生卷帘** |
| **音轨路由模型** | 固定分轨 | 灵活 (Grid 模块) | 万能音轨 (64通道/轨) | 通道需手动连线 | 传统分轨 + 自动化车道 | **统一有向无环图 RoutingGraph + ULID BTreeMap** |
| **AI 原生集成度** | ❌ 依赖外部 VST | ❌ 无 | ❌ 无 | 基础 (分轨) | 基础 (音频分轨) | **原生 Yeban Intent API v2 + 提案隔离分支 (双 MCP 协同)** |
| **启动速度与内存**| 慢 (几百MB) | 慢 (Java 虚拟机常驻) | 极快 (15MB / 秒启) | 中等 (几百MB) | 慢 (几百MB) | **路线图目标基准：<100ms 冷启 / <35MB 基础常驻内存（见 ROADMAP §5；当前未实测）** |

---

## 2. 专业 DAW GUI 框架横向评测与 Slint 选型决策

### 2.1 主流音频 GUI 框架横向对比 (JUCE, Qt, egui, iced, Slint)

| 评估维度 | JUCE (C++) | Qt 6 (C++ / QML) | egui (Rust 即时模式) | iced (Rust Elm 架构) | **Slint (Rust 声明式原生)** |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **编程语言生态** | C++ (非内存安全) | C++ / QML | 纯 Rust | 纯 Rust | **纯 Rust + `.slint` 声明式 DSL** |
| **渲染架构模式** | 保留模式 (Retained) | 保留模式 (Retained) | 即时模式 (Immediate GUI) | 响应式 Elm 模式 | **声明式响应式属性 (Reactive Properties)** |
| **CPU 空闲占用** | 适中 | 适中 | 极高 (每帧全量重构) | 适中 | **极低 (仅属性变动处脏矩形局部重绘)** |
| **冷启动与内存** | 重型 (~100MB+) | 庞大 (~80MB+ 动态库) | 极小 (<20MB) | 适中 (~30MB) | **对比估算：<15MB 静态二进制 / <35MB 内存；Yeban 当前未实测** |
| **音视频低延迟** | 优秀 (音频事实标准) | 一般 (事件循环抖动) | 较差 (易被高频重绘拖累) | 良好 | **极高 (直通 Rust 线程与事件循环)** |
| **高分屏 DPR 缩放** | 良好 | 优秀 | 良好 | 良好 | **原生像素级自适应 (内置矢量支持)** |

### 2.2 为什么选择 Slint 构筑下一代专业 DAW 界面
1. **纯 Rust 编译与零开销绑定**：Slint 编译器（`slint-build`）直接将 `.slint` 界面定义编译为高效的 Rust 结构体与 Native 机器码，无动态脚本虚拟机开销；
2. **保留模式局部渲染 (Dirty Region Repaint)** ：专业编曲软件在播放期间，仅走带指针和电平表需要 60/120 FPS 高频更新，钢琴卷帘与其他静止面板保持休眠，相比即时模式 GUI（egui）节约 90% 以上的无谓 CPU 消耗；
3. **原生硬件加速**：支持基于 FemtoVG、Skia 与 OpenGL 的纯硬件加速后端，音符图元与波形在视网膜屏幕上极致丝滑；
4. **路线图目标基准（非当前实测）**：单执行文件冷启动就绪 ≤ 100ms、常驻空闲内存 ≤ 35MB，见 ROADMAP §5；仓库当前没有对应实测记录；
5. **原生无头模式与 Testing 模拟后端 (Headless & Testing Backends)** ：Slint 原生提供 `SLINT_BACKEND=headless-software` 软件光栅化渲染器与 `i-slint-backend-testing` 测试专用后端，彻底打破传统 GUI 框架（如 JUCE / Qt）对 X11、Wayland 或物理显示器的强依赖，使完整的 DAW 界面在无头 Linux 服务器或 GitHub Actions CI/CD 容器中可零障碍运行；
   - **⚠️ 关键行为区分**：`i-slint-backend-testing` 为 Slint 内部 crate，不遵循 semver，必须精确版本匹配；且**默认不渲染像素**，文本以固定字号测量，仅适用于组件属性断言与逻辑测试。**视觉回归截图必须走 `SoftwareRenderer` + Framebuffer 捕获方案**；
6. **内嵌 MCP 远程内省协议 (Built-in Introspection MCP for AI Agents)** ：Slint 官方支持编译期 `--features slint/mcp` 与运行期 `SLINT_MCP_PORT`，原生内嵌基于 HTTP JSON-RPC 的内省服务器。AI Agent 无需侵入业务代码即可远程遍历 UI 控件树（查询音轨、音符矩形坐标）、注入交互事件并导出高保真无头截屏，赋予纯 Rust DAW 前所未有的 AI 全自主测试与视觉验证闭环能力；
   - **⚠️ 实验性状态**：该 MCP 功能尚处实验性，未列入正式语义稳定保障范围。夜半以自研 `yeban-ui-test-port` / `yeban-ui-mcp` 作为主方案，Slint MCP 仅作为参考或备选。

---

## 3. 开源音频宿主与引擎项目借鉴

### 3.1 Tracktion Engine (JUCE / C++)
* **项目特点**：由 Tracktion Software 开源的商业级 DAW 引擎骨架（支持商业产品 Waveform）[9]。
* **技术价值与借鉴点**：
  - **Edit / Track / Clip 数据树结构**：其内部 `te::Edit` 统领全工程、音频片段作为轻量引用的设计为现代编曲软件所推崇；
  - **基于图的音频拓扑 (`tracktion_graph`)** ：演进为高效的有向无环音频计算图，支持多线程并行拓扑排序与计算；
  - **自动插件延迟补偿 (PDC)** ：严密追踪链路上每个处理节点的延迟样本并对齐时间线。

### 3.2 Ardour 8 (C++)
* **项目特点**：开源社区历史最悠久、工程度最高的跨平台专业数字音频工作站（Paul Davis 主导）[10]。
* **技术价值与借鉴点**：
  - **高精度时间转换体系**：在音频 Sample、SMPTE 时间码与音乐拍号时钟（Bar:Beat:Tick）之间建立了工业级严格的数学映射与舍入规避模型；
  - **声学测量规范性**：完全符合 EBU R128 与 ITU-R BS.1770-4 响度计算与真峰值积分标准。

### 3.3 Zrythm (现代化音频宿主架构探索)
* **项目特点**：现代化开源 DAW 项目。项目核心代码逐步转向现代化 C++20（`libzrythm` 架构）进行深度重构以提升维护性与性能 [3]。
* **技术价值与借鉴点**：
  - **Chord Track (和弦轨道) 与乐理标尺**：定义了完整的和弦级数、调式及对音符的动态吸附算法。

---

## 4. Rust 原生顶级音频武器库盘点与集成评估

### 4.1 插件格式与宿主桥接: CLAP/VST3 手写 ABI 与 ASIO 隔离
1. **CLAP 宿主实现（手写 ABI，未集成 `clack`）** ：`crates/yeban-plugin-host` 的 CLAP ABI 为零新增依赖的手写实现（`src/clap.rs:3-6`）；`Cargo.toml`/`Cargo.lock` 无 `clack`，`clack` 仅作为后续选型建议。针对宿主加载专有 CLAP 插件的法律边界，夜半项目在根目录 `LICENSE` 中显式附加了 GPLv3 第 7 条允许的附加许可（CLAP 例外条款），允许宿主动态加载商业独立模块而无需迫使该插件受 GPLv3 约束；
2. **VST3 宿主绑定（手写 COM ABI，未集成 `vst3-sys`）与 SDK 3.8.0+ 版本锁定**：Steinberg 已于 **2025 年 10 月 20 日**将 VST3 SDK 从 GPLv3/专有双许可正式切换为 **MIT 许可证**（版本 3.8.0）。GPLv3 与专有双许可已终止。夜半项目锁定最低依赖版本为 VST3 SDK 3.8.0+，优先选择 MIT 路径彻底消除上游许可证传染风险。`crates/yeban-plugin-host/src/vst3.rs` 按 Steinberg 头文件手写 COM 虚表（`vst3-sys` 未引入）；跨进程沙盒加载 VST3 商业大件仍在 v2.0.0 目标内完善。
3. **Steinberg ASIO SDK 开源状态与隔离策略（修订）** ：Steinberg 已于 2025 年 10 月将 ASIO SDK 扩展为 **GPLv3 开源许可**（与原有专有许可并存）。夜半项目以 GPLv3 发布，在法务确认后可合规使用 ASIO GPLv3 版本。但为降低 Windows 用户的构建门槛与二进制分发复杂度，**官方默认构建使用免驱动 WASAPI 共享模式（自研输出腿），独占当前不受支持（见 `LEGAL.md:63`）**；ASIO 支持作为独立可选动态加载扩展，须在法务确认 GPLv3 条款兼容性后按需配置编译。**仍严禁将 ASIO SDK 头文件与源码打包入仓库**；
4. **插件反向导出与依赖隔离（`nih-plug` 未集成）** ：`nih-plug` 采用 GPL-3.0 / MPL-2.0 双许可；当前 `Cargo.toml`/`Cargo.lock` 无该依赖，`crates/yeban-vst` 的 `[dependencies]` 为空、`src/lib.rs:9` 明写 11 行 scaffold，尚无 `vst3`/`clap` features。`nih-plug` 仍是 v2.0.0 前的选型建议。
   - **⚠️ 维护状态风险**：`nih-plug` 当前处于 **maintenance mode**，核心开发者已转向其他项目。社区 fork（如 `glittercowboy/nih-plug`）仍在活跃维护。夜半须在 v2.0.0 前评估社区 fork 的维护状态，或自研最小 VST3/CLAP 包装层，或锁定当前稳定版本并仅在必要时打补丁（RSK-35）。

### 4.2 跨平台硬件音频 IO: cpal, rodio 与 rtrb
1. **`cpal` (Cross-Platform Audio Library)** ：驱动本地 Native 二进制的物理音频输出，支持 macOS (CoreAudio)、Windows (WASAPI / ASIO)、Linux (ALSA / JACK / PipeWire)，提供统一全平台声卡抽象；
2. **`rtrb` / 原生无锁环形队列**：实现 UI 线程与实时音频线程之间 < 0.05ms 的无锁 SPSC 事件传递。主线程与实时音频线程之间批量数据交换强制遵循 `rtrb` 批量 API（`bulk_push` / `bulk_pop` 结合栈分配 `[f32; 128]`），严禁单样本循环调用；
3. **退役回收队列**：音频线程向主线程通过专门的 `rtrb::Producer<Arc<EngineSnapshot>>` 释放旧引擎快照，彻底消灭音频线程堆内存释放（Zero dealloc）。

### 4.3 纯 Rust 解码与文件 IO: symphonia, hound, midly, RF64
1. **`symphonia`** ：纯 Rust 媒体解封装与音频解码库，零 C 依赖，全格式支持（WAV, FLAC, MP3, AAC-LC, OGG 等）[4]。版本 0.6.x，MPL-2.0 许可；
2. **自研 RF64 / BW64 写入器**：支持突破 4GB 极限的 EBU Tech 3306 广播级 WAV 写入，内嵌 BEXT 块与 TPDF 高精抖动算法；
3. **`hound`** ：极速标准 PCM WAV 读写库；
4. **`midly`** ：零堆内存分配（Zero-Allocation）的高性能 Standard MIDI (SMF 0/1) 解析器与序列化器。

### 4.4 高性能采样率转换与 DSP: rubato, fundsp, biquad
1. **`rubato`** ：基于 Sinc 插值与多相滤波的高保真采样率重采样库，设计时考虑实时安全性，避免处理中分配；
2. **`fundsp` / `biquad`（未集成）** ：二者都不在 `Cargo.toml`/`Cargo.lock`；当前调音台/滤波器使用 `crates/yeban-dsp/src/shaping.rs:21` 的自研四级 RBJ biquad。

### 4.5 空间几何、版本图谱与实时协同: rstar, yrs
1. **`rstar`（未集成，选型建议）** ：R*-Tree 2D 矩形检索库，MIT / Apache-2.0 双许可；`Cargo.toml`/`Cargo.lock` 无该依赖，当前不用于钢琴卷帘视口裁剪；
2. **`yrs`（未集成，v1.5.0 技术预留）** ：高性能 CRDT 协同算法库，与 Yjs 二进制协议兼容；当前无 `yrs` 依赖，仅作为后续多人 + 多 Agent 实时协作的选型预留。

---

## 5. 开源音源格式与采样引擎深度调研

### 5.1 SFZ 生态与 sfizz 引擎
* **格式地位**：开放纯文本采样规范，由 `sfzformat.com` 社区共同维护 [5]。
* **夜半 (Yeban) 策略**：**323 款是规范目标，当前已登记 30 款（27 CC0 + 3 CC-BY），差 293 款**；已登记资产均基于 SFZ。`crates/yeban-sfz` 采用纯 Rust 零拷贝解析与静态预分配语音池，在底层音频线程以零 GC、零堆分配运行，支持 **3 ms** 升余弦声部平滑窃出。

### 5.2 SoundFont 2 (SF2/SF3) 与 Decent Sampler
* **SoundFont 2 (SF2)** ：集成轻量二进制 GM 音色库解析器；
* **Decent Sampler (.dspreset)** ：支持 Pianobook 社区主流的开源采样库。

### 5.3 专有采样格式清理与外置转换规范
* 明确清理并彻底移除原代码中涉及 Kontakt NKI、Logic EXS24 等专有加密/私有格式的直接内核支持；
* 后续在 [v1.2.0] 阶段仅提供独立外置的区位映射转换工具（Keyzone Converter），确保核心代码库绝对纯净。

---

## 6. 开源音频 AI 与机器学习模型集成调研

### 6.1 音源分轨 (Stem Separation): Meta Demucs v4 与 BS-Roformer
* 作为原生异步外部流水线，支持调用本地 Python / ONNX Sidecar 或云端 API 快速分离伴奏、人声与鼓组。

### 6.2 音频转 MIDI (Audio-to-MIDI): Spotify Basic Pitch 与 CREPE
* 基于轻量 ONNX 运行时在本地快速转录多音符和弦与滑音包络。**Basic Pitch 采用 Apache-2.0 协议**，模型 230444 字节（ONNX 格式），商业使用 OK。模型权重独立分发。

### 6.3 智能音频降噪: DeepFilterNet
* 德国埃尔朗根-纽伦堡大学开源的低延迟语音降噪库 [8]，**采用 MIT/Apache-2.0 双许可**。计划集成于 `crates/yeban-services` 作为人声音轨近线修复工具（**规划；`yeban-services` 已有 286 行文件热重载提示，但 AI 降噪未集成**）。

---

## 7. 开源许可证审计与知识产权风控矩阵 (License Audit & IP Risk Matrix)

| 开源组件 / 资产 | 开源许可证 | 项目中使用范围 | 风险评估与合规动作 |
| :--- | :--- | :--- | :--- |
| **`Slint`** | GPLv3 / 商业双轨 | `yeban-app` 桌面 UI 宿主 | **夜半自身完全合规**：夜半项目整体以 GPLv3 发布，完全符合 Slint GPLv3 授权条款。**第三方 Fork 合规限制**：任何基于夜半代码 fork 并希望以闭源或非 GPLv3 兼容协议分发的第三方，无法继续使用 GPLv3 模式下的 Slint，须自行向 SixtyFPS GmbH 获取商业许可，并须取得夜半代码著作权人的单独商业闭源许可（LEGAL.md:29-30；夜半当前不提供该许可）。 |
| **`Skia` / `FemtoVG`** | BSD-3-Clause / Apache-2.0 | Slint 硬件加速与离屏渲染后端 | 零风险，宽松开源协议，完全允许商业与开源集成，无传染性。 |
| **`VST3 SDK`** | MIT (自 3.8.0 起) | `yeban-plugin-host` 插件桥接 | Steinberg 已于 2025 年 10 月 20 日将 VST3 SDK 切换为 MIT 许可证。GPLv3 与专有双许可已终止。夜半锁定依赖版本为 VST3 SDK 3.8.0+，消除上游 GPL 传染风险；`vst3-sys` 未集成；当前 VST3 绑定为 `crates/yeban-plugin-host/src/vst3.rs` 的手写 COM ABI。 |
| **`Steinberg ASIO SDK`** | GPLv3 / 专有双许可 | 仅 Windows 可选扩展 | Steinberg 已于 2025 年 10 月将 ASIO SDK 扩展为 GPLv3 开源许可。夜半以 GPLv3 发布，在法务确认后可合规使用。**仍严禁将 ASIO SDK 头文件与源码打包入仓库**；Windows 默认使用开源友好的自研 WASAPI 共享输出腿，独占当前不受支持（见 `LEGAL.md:63`）；ASIO 支持作为独立动态加载模块，须法务确认后启用。 |
| **`clack` (CLAP，未集成)** | MIT / Apache-2.0 | `yeban-plugin-host` 手写 CLAP ABI；`clack` 仅选型建议 | 极低（现代开放友好许可）。当前无 `clack` 依赖；宿主加载专有 CLAP 插件的例外条款仍在 `LICENSE` 中。 |
| **`nih-plug`（未集成）** | GPL-3.0 / MPL-2.0 | `yeban-vst` 为 11 行 scaffold；无 `vst3`/`clap` features | 当前无依赖；`nih-plug` 处于 maintenance mode，仍按 RSK-35 评估社区 fork 或自研最小包装层。 |
| **`symphonia`** | MPL-2.0 | `yeban-decode` 全局解码 | 低，作为独立 crate 引用，不修改其内部源码，符合 MPL-2.0 隔离要求。 |
| **`hound` 3.5.1** | Apache-2.0 | WAV 读写 | 零风险，直接静态编译。 |
| **`midly` 0.5.3** | Unlicense（作者 negamartin） | MIDI 解析 | 零风险，直接静态编译。 |
| **`rubato` 5.0.1** | MIT OR Apache-2.0 | 高精 sinc 重采样 | 零风险，直接静态编译。 |
| **`biquad`（当前未引入）** | MIT OR Apache-2.0 | 参数滤波（规划） | 机器清单 `Cargo.lock` 无此包；crates.io 最新 0.6.0 的 Cargo.toml 声明 MIT OR Apache-2.0，当前未进入编译。 |
| **`signalsmith-stretch`** | MIT | 弹性拉伸与变调 | 零风险（采用宽松 MIT 替代 GPL 的 Rubber Band）。 |
| **`rstar`（未集成）** | MIT / Apache-2.0 | 钢琴卷帘空间索引（选型建议） | 零风险，宽松双许可，纯 safe Rust 实现；当前无依赖。 |
| **`yrs`（未集成）** | MIT | 多 Agent 协同编曲（v1.5.0 预留） | 零风险，宽松 MIT 许可，与 Yjs 二进制协议兼容；当前无依赖。 |
| **`rtrb` 0.4.0** | MIT OR Apache-2.0 | SPSC 无锁环形队列 | 零风险，MIT/Apache-2.0 双许可，实时安全。 |
| **`cpal`** | Apache-2.0 / MIT | 跨平台音频 I/O | 零风险，宽松双许可，RustAudio 组织维护。 |
| **`midir`** | MIT | 物理 MIDI 输入 | 零风险，宽松 MIT 许可。 |
| **`Noto Serif SC` / 开源字体** | SIL Open Font License 1.1 | 界面中英文字符渲染 | 零风险，符合开源字体分发要求；曾计划打包为 Noto Serif SC Regular 子集，2026-12-14 因该族零活实例（唯一消费者 UiSerifText 零实例化、唯一使用点是死文件）整族移除；现在 `assets/fonts/manifest.json` 只登记 JetBrains Mono 一支，取舍见 `assets/fonts/LICENSES.md` §3。 |
| **`Lucide Icons`（计划未落地）** | ISC / MIT | 界面矢量控件图标 | 零风险，宽松协议；当前未内联嵌入（`THIRD_PARTY_LICENSES.md:60` 标为计划，`ui/icons/` 无资产）。 |
| **AI 模型权重 (Basic Pitch)** | Apache-2.0 | `crates/yeban-services`（规划；AI 功能未集成，crate 有 286 行热重载提示） | 零风险，模型权重与推理代码均遵循 Apache-2.0，支持商业化，模型 230444 字节 (ONNX)，模型元数据记录于 `assets/models/MANIFEST.json`；**尚未集成**。 |
| **AI 降噪模型 (DeepFilterNet)** | MIT / Apache-2.0 双许可 | `crates/yeban-services`（规划；AI 功能未集成，crate 有 286 行热重载提示） | 零风险，语音近线降噪模型采用宽松双许可，独立打包分发；**尚未集成**。 |
| **323 款 SFZ 规范目标** | CC-BY / CC0 / MIT 等 | 官方开箱即用音色资产库 | **当前已登记 30 款（27 CC0 + 3 CC-BY），差 293 款**；Attribution 清单与 CI 资产指纹审计仍按目标维护。 |
| **182 条流派规则与和弦走向** | CC0 / Public Domain (公有领域) | `crates/yeban-theory` 乐理库 | 零风险，传统音乐理论与数学比例属于公有领域，规则编码归属于夜半原创代码。 |

---

## 8. 行业痛点与夜半 (Yeban) 设计决策追溯矩阵 (Traceability Matrix)

| 行业痛点与缺陷来源 | 核心病灶剖析 | 夜半 (Yeban) 原生架构应对决策 | 对应规范章节 | 落地交付版本 |
| :--- | :--- | :--- | :--- | :---: |
| **Ableton / FL 插件连带闪退** | 宿主与插件处于同一进程，插件崩溃直接拉崩工程 | 跨进程独立崩溃隔离宿主 (`yeban-plugin-host`)，内存共享无锁环形缓冲 | ARCH §9.1 | v2.0.0 |
| **传统 DAW 线性撤销历史丢失** | 撤销后一旦执行新编辑，跳过的操作分支被彻底截断 | 基于领域操作日志（Ops Log）的匿名分叉撤销树，历史永久可回退 | ARCH §6 | v1.0.0 |
| **Web DAW 纯 JS GC 爆音与高延迟** | 垃圾回收阻塞主线程，音频时延 > 100ms | **放弃 Web，全栈转型 Slint + cpal 原生引擎**，硬件回路延迟 ≤ 5.5ms | ARCH §0/§3, ROADMAP §3 | v1.0.0 |
| **传统 DAW 启动缓慢且占用巨大** | 笨重的框架与动态脚本虚拟机（几百 MB） | Slint + 纯 Rust 原生单二进制；冷启动 ≤ 100ms、常驻 ≤ 35MB 是 ROADMAP 目标基准，未实测 | ROADMAP §5 | v1.0.0（目标） |
| **AI 编曲机械填音消耗海量 Token** | MCP 每次传递数千个离散音符，耗时长且极易超限 | 声明式乐理与曲式意图 API (Yeban Intent API v2)，单次交互 JSON 载荷 ≤ 4KB，Token 开销中位数 ≤ 600 Tokens (参考基准) | ARCH §7 | v1.0.0 |
| **双 MCP 状态脱节与并发读写冲突** | 独立进程 stdio 与活 GUI 会话脱节，并发读写损坏工程 | 进程内 HTTP 挂载 (127.0.0.1+Token) + 独立 CLI + `.yeban.lock` 排他文件锁 | ARCH §0.3/§7.1 | v1.0.0 |

---

## 9. 夜半 (Yeban) 工业融合架构蓝图

```
+────────────────────────────────────────────────────────────────────────────────────────────────────────+
|                             夜半 (Yeban) 原生工业融合架构蓝图 (Slint + Pure Rust)                        |
+────────────────────────────────────────────────────────────────────────────────────────────────────────+
|                                                                                                        |
|  [ 交互心流 (Slint Native UI/UX) ]                                                                     |
|  ├─ 汲取 FL Studio 卷帘心流 ──────► Ghost Notes 透视、Quick Strum 扫弦、Stamp 和弦印章、Slide 滑音包络  |
|  ├─ 汲取 Ableton Live 极简美学 ───► Session / Arrangement 双视图同构、Tab 键瞬切、设备机架并行链        |
|  ├─ 汲取 Studio One 交互理念 ────► 音频切片直观编排、曲式章节积木拼装 (Section Track)                   |
|  └─ 拥抱 Slint 无头与自研适配 ───► 纯内存无窗口渲染 + yeban-ui-test-port 驱动 AI 视觉内省与自测闭环     |
|                                                                                                        |
|  [ 引擎性能与稳定性 (Pure Rust Native Engine) ]                                                        |
|  ├─ 汲取 Bitwig 隔离防护哲学 ─────► 跨进程共享内存崩溃隔离宿主 (Out-of-Process SHM)，第三方插件崩溃零闪退 |
|  ├─ 汲取 REAPER 轻量纯粹理念 ─────► 目标基准：冷启动 ≤ 100ms、常驻 ≤ 35MB（未实测）+ cpal 声卡直驱 + 万能有向无环路由 |
|  └─ 拥抱 Slint 现代化原生表现 ─────► 声明式属性驱动、脏矩形局部重绘、120 FPS 丝滑响应 (指标见 ROADMAP §5) |
|                                                                                                        |
|  [ 生态资产与开源集成 (Ecosystem & Open Source) ]                                                       |
|  ├─ 纯 Rust 解码与重采样 ──────────► 集成 symphonia (全格式解码) + rubato (Sinc 多相滤波重采样)         |
|  ├─ 采样音源矩阵全平权 ────────────► 323 款是规范目标（当前登记 30，差 293）+ [v1.2.0] SF2 + [v1.2.0] Decent Sampler |
|  ├─ 商业插件生态全面拥抱 ──────────► [v2.0.0] VST3 (3.8.0+ MIT) / CLAP 商业插件隔离原生视窗与状态热重启 |
|  └─ 开源音频 AI 原生流水线 ────────► [v1.0.0] Basic Pitch (本地扒带) + [v1.1.0] DeepFilterNet (近线降噪) |
|                                                                                                        |
|  ====================================================================================================  |
|  [ 夜半 (Yeban) 核心技术目标能力 (Core Target Capabilities) ]                                          |
|  1. 编曲时光机 (Git DAG & Ops Log) ──► 告别线性撤销栈，支持匿名分叉、30ms 等功率盲听与三向视觉审查      |
|  2. 原生 Yeban Intent API v2 ───────► 意图驱动函数调用，单次交互 JSON 载荷 ≤ 4KB，Token 中位数 ≤ 600     |
|  3. 确定性声学分级契约 (L1/L2) ─────► Rayon 100x 极速多核母带导出，串行归约求和保证确定性 (ROADMAP §5)   |
|  4. 双 MCP 协同与全自主开发闭环 ────► 活会话 HTTP 挂载 + 独立 stdio CLI + 自研 UI 测试端点，实现 AI 自测闭环 |
+────────────────────────────────────────────────────────────────────────────────────────────────────────+
```
---

## 10. 参考资料与权威来源 (References)

1. **BandLab Community Milestones**: BandLab officially announced passing 100 million registered creators globally in 2023. Source: [BandLab Press Release (2023)](https://blog.bandlab.com) (Accessed: 2026-10-04).
2. **Soundtrap Ownership History**: Soundtrap was acquired by Spotify in November 2017 and subsequently acquired back by its original founders in June 2023. Source: [Music Business Worldwide (June 2023)](https://www.musicbusinessworldwide.com) (Accessed: 2026-10-04).
3. **Zrythm Architectural Evolution**: Zrythm development transitioned from pure C / GTK4 toward modern C++20 (`libzrythm`) for core engine maintainability. Source: [Zrythm Source Repository](https://gitlab.zrythm.org/zrythm/zrythm) (Accessed: 2026-10-04).
4. **Symphonia Media Demuxer & Decoder**: Pure Rust decoding library supporting MP3, AAC-LC, FLAC, PCM/WAV, Vorbis. Version 0.6.x, MPL-2.0. Source: [Symphonia GitHub](https://github.com/pdeljanov/Symphonia) (Accessed: 2026-10-04).
5. **SFZ Format Specification**: Open standard originally designed by René Ceballos (rgc:audio), actively maintained by community contributors. Source: [SFZ Format Official](https://sfzformat.com) (Accessed: 2026-10-04).
6. **Slint GUI Framework**: Next-generation declarative native GUI toolkit for Rust, C++, and JS. Testing Backend (`i-slint-backend-testing`) 为内部 crate，不遵循 semver，Testing Backend 默认不渲染像素。Source: [Slint Official Documentation](https://slint.dev) (Accessed: 2026-10-04).
7. **Spotify Basic Pitch**: Lightweight polyphonic audio-to-MIDI transcription system with pitch bend detection. ONNX 模型 230444 字节，Apache-2.0 协议。Source: [Spotify Basic Pitch Repository](https://github.com/spotify/basic-pitch) (Accessed: 2026-10-04).
8. **DeepFilterNet**: Full-band speech enhancement using deep filtering in Rust. MIT/Apache-2.0 双许可。Source: [DeepFilterNet Repository, FAU Erlangen-Nürnberg](https://github.com/Rikorose/DeepFilterNet) (Accessed: 2026-10-04).
9. **Tracktion Engine**: Commercial-grade open-source DAW framework with `tracktion_graph`. Source: [Tracktion Engine GitHub](https://github.com/Tracktion/tracktion_engine) (Accessed: 2026-10-04).
10. **Ardour Digital Audio Workstation**: Professional open-source DAW by Paul Davis et al. Source: [Ardour Source Code & Manual](https://ardour.org) (Accessed: 2026-10-04).
11. **Steinberg VST 3.8.0 Release Notes**: VST 3 is now open source, released under the MIT license (Version 3.8.0, 2025/10/20). Source: [Steinberg VST 3 Developer Portal](https://steinbergmedia.github.io/vst3_dev_portal/pages/Versions/Version+3.8.0.html) (Accessed: 2026-10-04).
12. **Steinberg ASIO SDK Open Source**: ASIO SDK is now available under GPLv3 open-source license in addition to the proprietary licensing model. Source: [Steinberg ASIO SDK Open](https://www.steinberg.net/developers/asiosdk-open/) (Accessed: 2026-10-04).
13. **nih-plug Repository**: Rust VST3 and CLAP plugin framework. Note: NIH-plug is currently in maintenance mode; check out community fork. Source: [nih-plug GitHub](https://github.com/robbert-vdh/nih-plug) (Accessed: 2026-10-04).
14. **rtrb SPSC Ring Buffer**: A realtime-safe single-producer single-consumer ring buffer. Version 0.4.0, Apache-2.0. Source: [rtrb crates.io](https://crates.io/crates/rtrb) (Accessed: 2026-10-04).
15. **rstar R*-Tree**: Flexible R*-tree spatial index. MIT/Apache-2.0. Source: [rstar GitHub](https://github.com/georust/rstar) (Accessed: 2026-10-04).
16. **yrs CRDT**: Rust port of Yjs. MIT license. Source: [y-crdt GitHub](https://github.com/y-crdt/y-crdt) (Accessed: 2026-10-04).
17. **rubato Resampling**: Flexible audio sample rate conversion library for Rust. MIT. Source: [rubato GitHub](https://github.com/HEnquist/rubato) (Accessed: 2026-10-04).
18. **cpal Audio I/O**: Low-level cross-platform audio I/O library in pure Rust. Version 0.18.2, Apache-2.0/MIT. Source: [cpal GitHub](https://github.com/RustAudio/cpal) (Accessed: 2026-10-04).
19. **midir MIDI I/O**: Cross-platform realtime MIDI processing in Rust. Version 0.11.1, MIT. Source: [midir GitHub](https://github.com/Boddlnagg/midir) (Accessed: 2026-10-04).
