# 夜半 (Yeban) 专业桌面 DAW 架构与系统设计规范 (Slint + Pure Rust 原生版)

> **项目全称**：夜半 (Yeban) / Yeban DAW
> **开源许可证**：GNU General Public License v3.0 (GPLv3) 附 CLAP 插件加载附加许可 (GPLv3 §7)
> **规范版本**：`v1.0.0-rev2` (2026-10-04) | 项目研发起步版本：`v0.0.1` | 原规划 v3.0 正式确立为首个正式生产基线 `v1.0.0`
> **规范状态**：Normative Specification（权威实现基准）
> **Depends-on**：ROADMAP v1.0.0, LEGAL.md, CONTRIBUTING.md, AGENTS.md

> [!IMPORTANT]
> ### 🌟 夜半 (Yeban) 核心工程宪章与研发准则 (Core Mandates)
> 1. **开源与许可协议 (GPLv3)**：本项目在 GitHub 全面开源，遵循 **GNU General Public License v3.0 (GPLv3)** 协议，附带 GPLv3 §7 允许的 CLAP 专有插件动态加载例外条款。第三方基于本项目 Fork 并闭源分发须自行向 SixtyFPS GmbH 获取 Slint 商业许可；
> 2. **原生桌面技术栈 (Slint + Rust)**：纯血 **Slint 响应式矢量 GUI + 纯 Rust 低时延实时音频引擎**。坚决**不做任何 Web / Wasm / AudioWorklet 版本**，彻底摆脱浏览器沙盒与 JavaScript GC 爆音；
> 3. **AI Agent 自主研发范式 (Autonomous AI Agent Development)**：本套设计文档专供 **自主 AI Agent** 消费、理解、编码实施与自动化回归自测，是机器可执行的权威工程基准；
> 4. **零人力工时评估 (Zero Human Staffing Estimation)**：**彻底废除所有传统软件工程的人工人力、人月、人天及工时评估**。全周期以可机械化度量的能力切片（Capability Slices）和八重自动化质量门禁（Quality Gates）为唯一推进与验收标尺。

> **修订记录 (Revision Log)**：

> - `v1.0.0-rev2` (2026-10-04)：**外部事实核验与规范补强 (Factual Verification & Specification Hardening)**。
>   1. **Slint 上游能力核验补强**：补充 `i-slint-backend-testing` 内部 crate 属性（不遵循 semver，版本必须与 Slint 精确匹配），修正 Testing Backend 「不渲染像素」的实际行为，明确自研兜底的必要性；
>   2. **VST3 SDK 许可状态更新**：确认 Steinberg 已于 2025-10-20 将 VST3 SDK 3.8.0 切换为 MIT 许可，GPLv3 与专有双许可已终止；锁定最低依赖版本为 3.8.0+；
>   3. **ASIO SDK 许可状态修正**（**已被 `AGENTS.md` §2.6 取代，不再作为现行政策**）：Steinberg 已于 2025 年 10 月将 ASIO SDK 扩展为 GPLv3 开源选项（与专有许可并存）；但仓库红线规定 `asio` 永不定义、ASIO SDK 头文件与专有代码永不引入，Windows 音频输出默认首选 WASAPI（自研输出腿）；
>   4. **nih-plug 维护状态风险标记**：`nih-plug` 当前处于 **maintenance mode**，`yeban-vst` 模块须评估社区 fork 或备选方案（详见风险登记册）；
>   5. **DeepFilterNet 许可类型确认**：确认为 **MIT/Apache-2.0 双许可**，非单一 MIT；
>   6. **数据模型补强**：`MidiNote` 增加 `Option<f32>` 概率字段说明与范围校验，`EntityId` 补充 `Default` trait 派生建议，`YebanProjectV1` 增加 `Default` 构造约束；
>   7. **确定性契约分级补强**：L2 级确定性条件中补充「跨平台 CI runner 自动化对账拦截」的具体实现要求；
>   8. **PDC 延迟预算修正**：内部 DSP 拓扑调度延迟从 0.50ms 修正为 1.0ms（含 PDC 延迟线插入开销），端到端回路总时延相应修正为 5.5ms，并新增备选分解方案。
> - `v1.0.0-rev1` (2026-10-04)：**语义化版本重构 (Semantic Versioning Alignment)**。
>   1. **版本体系从零起步**：基于纯血从头研发模式，研发版本自 `v0.0.1` 起步；
>   2. **核心首发版本重定位**：原规划中的 `v3.0` 正式确立为首发生产版本 **`v1.0.0`**（工业基石与纯血原生首发版）；
>   3. **演进里程碑对齐**：外部协同平移为 **`v1.1.0`**（原 V3.1），轻量音源平移为 **`v1.2.0`**（原 V3.2），声学自动驾驶平移为 **`v1.5.0`**（原 V3.5），商业隔离插件宿主平移为 **`v2.0.0`**（原 V4.0）。
> - `v3.0-rev7` (2026-10-04)：**开源前阻断项清零与 AI Agent 机器可执行化重构 (依据权威专家评审 P0 意见)**。
>   1. **全域需求规范 ID 落地**：全面引入 `ARCH-TOP-*`、`ARCH-SEC-*`、`ARCH-RT-*`、`ARCH-DET-*`、`ARCH-PDC-*`、`MODEL-*`、`MCP-*` 机器可追溯编号，构建规格到测试的确定性映射；
>   2. **Slint 官方能力解耦与自研兜底**：建立"Slint 上游能力核验与自研兜底状态表"，全面由自研 `yeban-ui-test-port` / `yeban-ui-mcp` 抽象层接管，彻底解除对未核实上游内部特性的硬编码假设；
>   3. **数据模型确定性与完备性补强**：移除冗余 `sample_rate`，增加 `schema_version`/`min_reader_version`/`writer_version` 三重版本控制，引入 `EntityId` Crockford Base32 稳定序列化与 `AssetHash`/`ContentHash` 新类型，补齐 `PluginInstanceRef`，扩展 `AutomationTarget` 覆盖发送增益，修正 Op 命名并规范 `MidiNote` 音高力度概率范围校验；
>   4. **MCP 严格默认安全 (Strict Safe-by-Default)**：网络服务默认关闭，启用时强制仅绑定 `127.0.0.1`，默认端口 0 动态分配，引入高熵会话 Token 鉴权与 6 类操作权限作用域（Scope）；
>   5. **工程锁与声学缓冲精准修复**：`.yeban.lock` 升级为操作系统级建议锁 + 原子创建 + SHARED_READ / EXCLUSIVE_WRITE 双模式；A/B 盲听预滚缓冲纠正为 2048 采样点（42.7ms @ 48kHz）以严密覆盖 30ms 交叉淡化。
> - `v3.0-rev6` (2026-10-04)：系统闭环、数据模型与实时安全深度修正。
> - `v3.0-rev5` (2026-10-04)：GPLv3 开源合规深度落地、品牌重塑为"夜半 (Yeban)"，确立 CLAP §7 例外条款与 Slint 双授权声明。
> - `v3.0-rev4` (2026-10-04)：UI 与引擎深度物理分层解耦。
> - `v3.0-rev3` (2026-10-04)：重大架构转型，彻底放弃 Web 方案，确立 Slint GUI + Pure Rust 原生桌面路线。
> - `v3.0-rev2` (2026-10-04)：依据设计评审完成数据模型解耦与确定性分层。
> - `v3.0-rev1` (2026-10-04)：初始版本。

> **定位**：以 REAPER 7、Bitwig Studio 5 与 Ableton Live 12 为工业级设计参考与架构借鉴的现代化桌面数字音频工作站（DAW）。
> **设计哲学**：零历史包袱，采用 **Slint 响应式矢量界面 + 纯 Rust 低时延实时音频引擎**，兼顾 **AI Agent 意图生成与双 MCP 闭环** 与 **人类专业级音乐制作体验（硬件级低时延、零 GC 爆音、120 FPS 丝滑响应）**。


---

## 目录
0. [系统总体架构与双 MCP 拓扑闭环](#0-系统总体架构与双-mcp-拓扑闭环)
1. [Slint 响应式矢量 GUI 与低时延事件架构](#1-slint-响应式矢量-gui-与低时延事件架构)
2. [核心数据模型规范 (960 PPQ AST & BTreeMap 确定性状态)](#2-核心数据模型规范-960-ppq-ast--btreemap-确定性状态)
3. [实时音频引擎与内部 PDC 拓扑 (cpal, SPSC & PDC)](#3-实时音频引擎与内部-pdc-拓扑-cpal-spsc--pdc)
4. [离线/无头渲染管线与声学自愈 (Rayon & De-clicking)](#4-离线无头渲染管线与声学自愈-rayon--de-clicking)
5. [声学确定性契约与全格式持久化 (.yeban, RF64, MIDI)](#5-声学确定性契约与全格式持久化-yeban-rf64-midi)
6. [编曲时光机、领域操作日志与版本图谱架构 (Ops Log, Commit DAG & Musical PR)](#6-编曲时光机领域操作日志与版本图谱架构-ops-log-commit-dag--musical-pr)
7. [Yeban Intent API v2 意图协议与 Agent-Computer Interface (ACI)](#7-yeban-intent-api-v2-意图协议与-agent-computer-interface-aci)
8. [纯 Rust Cargo Workspace 代码架构规划](#8-纯-rust-cargo-workspace-代码架构规划)
9. [面向未来的预留接口与解耦规范 (Extensibility & Future-Proofing)](#9-面向未来的预留接口与解耦规范-extensibility--future-proofing)
10. [关键音频子系统与生产级保障规范 (Critical Audio Subsystems)](#10-关键音频子系统与生产级保障规范-critical-audio-subsystems)

---

## 0. 系统总体架构与双 MCP 拓扑闭环

### 0.1 进程与线程拓扑规范 (Process & Threading Topology)

- **[ARCH-TOP-001] 双形态进程拓扑**：为彻底解决外部 Agent 无法 attach 运行中会话与双进程并发破坏工程文件的根因矛盾，系统划分为主桌面进程 `yeban-app` 与独立批处理 CLI `yeban-mcp`。
- **[ARCH-TOP-002] 线程模型与通信隔离**：主桌面进程严格划分为五类执行上下文：
  1. **UI 线程 (Slint Main Thread)**：120 FPS 局部脏矩形渲染，捕获鼠标键盘交互，维护本地瞬态草稿，以 60Hz 轮询 Meter SPSC 队列更新电平。
  2. **Model 唯一写者 Actor (Model Thread)**：单线程独占持有权威 `YebanProjectV1` 状态树，唯一有权处理 `OpRequest` 并追加历史，发布不可变 `Arc<EngineSnapshot>`。
  3. **内嵌活会话 MCP 服务 (Embedded MCP Thread)**：提供 Streamable HTTP JSON-RPC 传输，仅绑定 `127.0.0.1` 动态端口，供 AI Agent 实时挂载正在运行的工程。
  4. **cpal 实时音频回调线程 (RT Priority Thread)**：最高实时优先级调度，零堆分配、零阻塞锁、零系统调用，批量消费参数/MIDI SPSC 队列，通过原子指针读取引擎快照。
  5. **后台任务线程池 (Background IO & Render Pool)**：管理 CAS 磁盘读写、Rayon 离线母带渲染与工程解压缩。（自动保存不在此池：草稿写盘由 UI 线程定时器驱动，见 §10.5。）
- **[ARCH-TOP-003] 无头纯引擎独立性**：所有非 UI crate（`yeban-model`, `yeban-dsp`, `yeban-theory`, `yeban-render`, `yeban-engine`, `yeban-sfz`, `yeban-decode`, `yeban-midi`）严禁引入任何 Slint 或窗口图形依赖，脱离 GUI 可 100% 独立冷启动。

- **[ARCH-TOP-003a] 类别规则（不依赖枚举）**：上面那条约束的对象是**类别**，不是清单 —— 凡**只依赖 `yeban-model` 与纯 Rust 库、不含任何 UI / 窗口 / 音频设备 I/O** 的 crate，一律属于"无头可独立冷启动"这一类，**新增此类 crate 无需修改本节即可自动受约束**。**纯格式 crate**（编解码 / 解析器，如 `yeban-midi`：SMF 编解码与 VLQ，只依赖 `yeban-model` 与 `midly`）即该类别的一个实例；它们**不属于**分层表的"音频引擎层"（那层指 DSP 与声卡 I/O），因此不在该行登记。本规则由 `scripts/gates/check_mcp_dependency_direction.py` 一类的机械守卫**部分**保证（该守卫管的是 MCP 依赖方向），完整保证依赖 CI 的 `cargo-deny` 与红线守卫。

```
+──────────────────────────────────────────────────────────────────────────────────────────────────────────+
|                                  进程形态 1: 主 DAW 桌面进程 (yeban-app)                                  |
|                                                                                                          |
|  [线程 1: UI / 事件循环线程]                 [线程 2: Model 唯一写者 Actor]                              |
|  - Slint 声明式矢量渲染 (120 FPS)           - 独占持有 yeban-model 权威 AST                              |
|  - 拖拽本地交互草稿                          - 处理 OpRequest 队列，生成提交与回退日志                     |
|  - 60Hz 轮询 drain 计量 SPSC 队列更新电平    - 发布不可变 EngineSnapshot 并通知 UI 增量更新                |
|             │                                              ▲                                             |
|             │ (提交用户编辑 Op)                              │ (提交 AI 生成 Op)                           |
|             ▼                                              │                                             |
|  [线程 3: 内嵌活会话 MCP 服务 (yeban-mcp 嵌入模式)] ─────────┘                                             |
|  - 仅绑定 127.0.0.1 (动态端口 0，绑定后回读）                                                              |
|  - 启动生成随机 Token 鉴权文件 (~/.yeban/session.token)，提供 Streamable HTTP / WebSocket 传输              |
|  - AI Agent attach 当前活会话，调用意图工具直接作用于当前工程内存，即刻触发 UI 局部重绘与音频热更新          |
|                                                                                                          |
|  [线程 4: cpal 实时音频回调线程 (RT Priority)]                                                           |
|  - 多生产者无锁 SPSC 队列块边界聚合 (UI 参数、midir MIDI 输入、插件消息)                                  |
|  - 原子指针交换接入最新 EngineSnapshot；旧快照 move 进退役队列 (由主线程异步回收释放)                       |
|  - 零 malloc / 零 free / 零系统调用；批量处理（`read_chunk` 分块读取）；FTZ/DAZ 模式生效                     |
|                                                                                                          |
|  [线程 5+: 后台磁盘 I/O、Rayon 离线任务与 CAS 资产管理]                                                   |
+──────────────────────────────────────────────────────────────────────────────────────────────────────────+

+──────────────────────────────────────────────────────────────────────────────────────────────────────────+
|                               进程形态 2: 独立批处理 CLI 进程 (yeban-mcp 独立二进制)                        |
|  - 纯无头、无 GUI 依赖、冷启动 ≤ 20ms                                                                     |
|  - 标准 stdio JSON-RPC 传输 (供外部编排调度器直接 spawn 唤起)                                             |
|  - 独占打开指定 .yeban 工程文件，执行乐理编排、音符处理与极速多核母带导出 (yeban-render)                    |
|  - 退出时保存工程并释放项目文件锁                                                                        |
+──────────────────────────────────────────────────────────────────────────────────────────────────────────+
```

### 0.2 工程文件互斥锁规范 (.yeban.lock)

- **[ARCH-SEC-001] 操作系统级建议锁与原子创建**：
  为杜绝主 DAW 进程与独立 CLI 进程同时写入同一个工程导致文件损坏，工程采用双模锁机制：
  1. **原子创建与排他争用**：创建 `.yeban.lock` 必须使用原子创建标志（Unix `O_CREAT | O_EXCL`，Windows `CREATE_NEW`），杜绝检查与创建之间的竞态条件（TOCTOU）。
  2. **操作系统级建议文件锁**：打开锁文件句柄后，立即施加操作系统文件锁：
     - Unix 平台：调用 `flock(fd, LOCK_EX | LOCK_NB)`（`std::fs::File::try_lock`），排他写加 `LOCK_EX`，共享读加 `LOCK_SH`。（实现注：规范原要求 `fcntl(F_SETLK)`，实现改用 `flock`——`fcntl` 同进程 fd 不互相冲突，拦不住同进程争用；偏差登记见 `crates/yeban-mcp/src/domain/lock.rs`「与规范的偏差」。）
     - Windows 平台：调用 `LockFileEx`，排他写指定 `LOCKFILE_EXCLUSIVE_LOCK`。
  3. **双模式支持**：
     - `SHARED_READ`：离线分析、批处理导出、多 Agent 并行只读审查允许多个只读锁共存。
     - `EXCLUSIVE_WRITE`：交互式主会话、破坏性编辑 CLI 必须独占排他写锁。
  4. **锁内容元数据协议**：JSON 编码记录持有者元数据：
     ```json
     {
       "pid": 48215,
       "hostname": "studio-workstation",
       "app_version": "0.3.0",
       "lock_mode": "ExclusiveWrite",
       "started_at": 1791093600,
       "last_heartbeat": 1791093612
     }
     ```
  5. **心跳与陈旧锁抢占 (Heartbeat & Stale Detection)**：
     - 持有者每 3 秒刷新一次 `last_heartbeat`；该字段只是写给人看的诊断信息，**不参与任何判定**。
     - 锁被持有 ⇒ 一律返回 `PROJECT_LOCKED`，无论心跳多陈旧；锁未被持有 ⇒ 一律可接管（残留锁文件自动可接管），无论锁文件里写着多新鲜的心跳。判定依据是操作系统建议锁本身是否被持有（内核在进程死亡时释放 `flock`，故「建议锁被持有」是「持有者活着」的充分证据），不是心跳年龄或 `kill(pid, 0)` 探测。
     - 不存在基于心跳的抢占，也不存在 `--force-unlock`：接管是隐式的——拿到 `flock` 即接管。`STALE_HEARTBEAT_SECS`（15 秒）只出现在 `PROJECT_LOCKED` 的诊断载荷中，供 UI 提示「持有者可能已卡死」，不改变判定。本收窄登记为 pending P2（见 `crates/yeban-mcp/src/domain/lock.rs`「心跳与陈旧阈值」）。

### 0.3 UI 表现层与 Rust 音频引擎深度解耦

夜半 (Yeban) 的核心架构特征在于 **UI 表现层与 Rust 引擎层的完全解耦**：
- `yeban-model`、`yeban-dsp`、`yeban-theory`、`yeban-render`、`yeban-engine`, `yeban-midi` 等纯 Rust 引擎 crate 本身**绝不依赖任何 GUI 框架或窗口系统库**（零 Slint 引用、零 X11/Wayland/Windows 依赖）。
- 在无图形界面（Headless）环境下，引擎层可以常态化运行，执行音乐逻辑、处理工程状态、运行离线极速渲染，完全不启动任何窗口系统。
- Slint 的职责仅为"当且仅当需要 GUI 交互或 UI 视觉验证时，将引擎状态投影并渲染呈现"。

#### 系统分层职责与无头模式行为规范矩阵

| 层级 | 对应 Crate | 核心职责 | 无头模式行为 | 依赖关系 |
| :--- | :--- | :--- | :--- | :--- |
| **音频引擎层** | `yeban-model`, `yeban-dsp`, `yeban-theory`, `yeban-render`, `yeban-engine` | 权威数据 AST、DSP 算法、乐理走向、离线并行渲染、声卡物理 I/O | **始终独立常驻运行**，与任何 GUI 无关 | 严禁依赖 Slint / 窗口库 |
| **领域 MCP 服务层** | `yeban-mcp` | 暴露音乐意图 API（支持 stdio 批处理模式与 HTTP 活会话 attach 模式） | **始终可用**，可独立为 CLI 或内嵌于 DAW 进程 | 依赖引擎层，零 UI 依赖 |
| **UI 交互表现层** | `crates/yeban-app` | 渲染钢琴卷帘、通道条、调音台、自动化包络等视觉界面 | 生产批处理模式下**跳过初始化**；测试模式以 Testing Backend（属性断言）或自定义离屏平台（SoftwareRenderer 截图）运行 | 依赖引擎层与 Slint |
| **UI 自动化测试层** | `yeban-ui-test-port` / `i-slint-backend-testing` | 元素树审查、无头截图、模拟按键/拖拽测试 | **按需启动**（仅在 UI 自动化测试/视觉验收时激活） | 依托 Slint 公开 API 或测试后端 |

### 0.4 Slint 上游能力核验与自研兜底状态表 (Slint Verification & Fallbacks)

- **[ARCH-SLINT-001] 上游能力核验与三层兜底体系**：
  为彻底规避对未正式发布或不稳定上游特性的盲目假设，夜半团队核验并建立如下能力矩阵与自研兜底：

| 关键特性 / API | Slint 官方声明状态 | 独立验证结论与边界 | 生产 / CI 默认策略 | 自研工程兜底方案 |
| :--- | :--- | :--- | :--- | :--- |
| `slint::platform::Platform` + `SoftwareRenderer` | 官方正式稳定公开 API | **已验证完全可靠**。可在纯内存 Framebuffer 离屏光栅化渲染，零窗口句柄依赖 | 离线无头截图默认采用该方案 | **Tier 1 兜底**：直接将 Framebuffer 编码为 PNG，不受 X11/Wayland 限制 |
| `i-slint-backend-testing` | 官方内部 crate，**不遵循 semver 版本约定** | **⚠️ 关键约束**：该 crate 为 Slint 项目内部 crate，不得由应用直接依赖；版本字符串必须使用 `=x.y.z` 精确匹配（如 `=1.18.1`），任意 patch 版本均可能引入破坏性变更；**Testing Backend 默认不渲染像素**，文本以固定字号测量 | **仅用于 Rust 原生单元/集成测试断言组件属性，不用于视觉回归截图** | **Tier 2 兜底**：CI/CD 自动化测试断言组件属性，零网络中间件开销；视觉截图走 Tier 1 软件光栅化 |
| 环境变量 `SLINT_BACKEND=headless`（yeban 自研哨兵值，非 Slint 后端名） | Slint 1.18.1 的后端选择器只认 `qt` / `winit` / `linuxkms`（`testing` 与 `headless` 分支须条件编译，本仓构建均未启用） | **已验证**：本仓 `yeban-app` 未启用 slint `mcp` feature，`headless` 分支未编入；该字面值由 `main.rs` 折算为 `--headless`，不进入 Slint 后端选择 | 无头运行走自定义 Platform + SoftwareRenderer（截图）或 Testing Backend（属性断言）；不再把该值写成 Slint 后端配置 | 平台由 `slint::platform::set_platform` 装入，不依赖环境变量 |
| 上游 `slint/mcp` / `SLINT_MCP_PORT` | 实验性 / 内部探索协议 | **尚未列入正式语义稳定保障范围**，不可作为架构前置依赖 | **严禁直接作为产品核心架构依赖** | **Tier 3 兜底**：自研 `yeban-ui-test-port` / `yeban-ui-mcp` 模块，基于 Slint 公开 API 暴露控件树与截图 |

### 核心设计原则 (RFC 2119 规范)

1. **纯血原生单二进制 (MUST)**：全系统基于 Rust 编写，通过 Cargo Workspace 统一构建，彻底剔除 Node.js、V8、Wasm 运行时与浏览器沙盒层，交付极小体积（< 25MB）与极快启动（目标 ≤ 100ms）的原生桌面应用。
2. **单一真实数据源 (MUST)**：权威工程状态 100% 归属于 `crates/yeban-model`。Slint 界面仅持有只读投影，拖拽交互在主线程形成瞬态本地草稿，松手后向数据核心提交原子领域操作（`Op`）。
3. **UI 与引擎物理级解耦 (MUST)**：`yeban-model`、`yeban-dsp`、`yeban-theory`、`yeban-render`、`yeban-engine` 严禁引入任何 Slint 或窗口系统依赖。所有引擎功能必须在完全不初始化 Slint 的无头环境下 100% 正常运行。
4. **实时声学绝对安全 (MUST)**：音频回调线程内严禁执行任何 `malloc`/`free` 堆分配、互斥锁（Mutex）、文件读写、日志输出、动态派发开销与非必要系统调用。主线程与音频线程间唯一通信渠道为无锁 SPSC 环形队列，旧快照通过退役回收队列延迟到主线程释放。
5. **意图驱动人机协同 (SHOULD)**：通过原生 `yeban-mcp` 向 AI 暴露乐理与曲式编排意图工具，所有 AI 产出均隔离于独立分支，经人类制作人审核后方可合并。
6. **开源合规声明 (MUST)**：本项目整体采用 GPLv3 许可证。UI 层依赖的 Slint 框架采用 GPLv3/商业双授权模式。基于本项目 fork 并希望以非 GPLv3 兼容许可证分发的第三方，须自行向 SixtyFPS GmbH 获取 Slint 商业许可。本项目不提供 Slint 商业许可的任何担保或转授。加载专有 CLAP 插件遵循本项目根目录 `LICENSE` 中的 GPLv3 §7 附加许可例外条款。
7. **默认安全 (Safe-by-default) 哲学 (MUST)**：核心 crate 一律强制声明 `#![forbid(unsafe_code)]`。unsafe 仅允许存在于操作系统硬件音频驱动（cpal 后端 FFI）、POSIX 共享内存操作与沙盒进程边界，所有 unsafe 代码块必须配有详细的 Safety 不变量前置条件与 Miri / ASAN 自动化测试守卫。
8. **安全默认网络策略 (Safe-by-default Networking, MUST)**：所有网络服务（MCP、UI 审查端口）在发布构建中默认禁用。测试与开发模式下强制仅绑定 `127.0.0.1` 本地回环地址，采用随机端口分配与高熵 Bearer Token 强鉴权，严禁在未经用户明确授权的情况下监听外部网络。

---

## 1. Slint 响应式矢量 GUI 与低时延事件架构

### 1.1 为什么选择 Slint 构筑专业 DAW 界面
- **[ARCH-UI-001] 保留模式（Retained Mode）与局部脏矩形渲染**：不同于即时模式（Immediate Mode，如 egui）每帧强制全屏重绘导致的巨大 CPU 浪费，Slint 仅在响应式属性（Properties）发生变动时触发受影响区域重绘，静态界面下 CPU 占用接近 0%；
- **原生机器码直编**：`.slint` 声明式布局直接通过 `slint-build` 静态编译为 Rust 结构体与原生绘制指令，无脚本引擎开销；
- **硬件加速图形流水线**：底层接入 FemtoVG / OpenGL 硬件渲染后端，完美支持高刷新率显示器与高分屏（Retina / 4K）DPR 缩放（120 FPS+ 为 `[UI-GRID-004]` 的目标值，非实测读数）。

### 1.2 界面主线程与音频管线无锁解耦模型

- **[ARCH-UI-002] 响应式电平与参数解耦**：UI 线程绝不直接读取音频实时上下文。实时线程每量子恰好一次向无锁 Meter SPSC 批量发布本量子的真峰值与 RMS 电平帧（默认量子 128 帧 / 48 kHz，约 375 次/秒）；UI 线程以 60 Hz 定时器批量抽干更新 Slint Properties。

```
[Slint UI 主事件循环]           [midir 物理 MIDI 线程]       [沙盒插件 IPC 线程]
        │                               │                           │
        ▼ (UI 交互参数 SPSC)              ▼ (MIDI 事件 SPSC)           ▼ (插件控制 SPSC)
+───────────────────────────────────────────────────────────────────────────────────+
|                 多生产者 SPSC 队列组 (各生产者独占一条无锁 SPSC 环形缓冲)            |
+───────────────────────────────────────────────────────────────────────────────────+
                                        │
                                        │ 块边界聚合出队 (耗时 < 0.05ms，零系统调用)
                                        ▼
                       [cpal 实时音频回调线程 (RT Priority)]
                                        │
                                        │ 1. 原子指针交换获取不可变 EngineSnapshot
                                        │ 2. 旧快照 move 进退役队列 (主线程异步释放，零 free)
                                        │ 3. 实时多轨求和，计算真峰值与 RMS 电平
                                        ▼
                       [VU 计量回传无锁环形队列 (Meter SPSC)]
                                        │
                                        │ UI 线程 60Hz 定时器轮询出队 (或 invoke_from_event_loop)
                                        ▼
                            [Slint VU 响应式属性更新]
                                        │
                                        ▼
                            [Slint 局部脏矩形硬件加速重绘]
```

### 1.3 Slint 无头模式运行机制与内省自动化安全规范

为支持 AI Agent 自动化开发、CI/CD 自动化验证与无窗口服务器渲染，系统提供多层次的无头运行与测试集成：

1. **[ARCH-UI-003] 环境与 Feature 配置**：
   - 编译期按需激活：`--features "ui-test-port"`（针对 `yeban-app`，避免污染全 workspace）；`slint/renderer-skia` 未启用（见 `crates/yeban-app/Cargo.toml` 注释）；
  - 运行期无头配置：无头测试不依赖 `SLINT_BACKEND`——平台由测试代码经 `slint::platform::set_platform` 装入（属性断言走 Testing Backend，截图走 SoftwareRenderer）：
    ```bash
    cargo test -p yeban-app --features ui-test-port
    ```
    `SLINT_BACKEND=headless` 只是 yeban 自研哨兵值（与 `--headless` 等价，由 `main.rs` 折算；Slint 1.18.1 在本仓构建中无此后端），仅用于让二进制不构造任何 Slint 组件后退出，不作为后端选择。
   - UI 测试端口不设固定值：由系统动态分配（端口 0），绑定后回读实际端口；`YEBAN_UI_TEST_PORT` 无实现对应。
   - 支持通过 Slint SoftwareRenderer（`renderer-software`，无头兜底）在内存离屏 Framebuffer 渲染高保真截图供视觉断言。

2. **[ARCH-UI-004] UI 元素树内省协议与默认安全隔离**：
   - **安全绑定铁律**：UI 内省与事件模拟接口**默认关闭**；启用时**仅绑定 `127.0.0.1` 本地回环地址**，绝对禁止监听 `0.0.0.0`；
   - **会话鉴权**：启动时生成高熵随机 Token 写入 `~/.yeban/session.token`（文件权限 `0600`），所有 HTTP JSON-RPC 请求必须携带 `Authorization: Bearer <token>`；
   - **权限分级**：划分为只读审查（`ui:read`：树遍历与几何审查）、截图取样（`ui:screenshot`）与交互注入（`ui:inject`：模拟点击与按键），生产发布版严禁激活 `ui:inject`；
   - **元素树审查**：AI Agent 可通过 JSON-RPC 查询控件树（Widget Tree），提取坐标、尺寸、可见性及自定义绑定状态（如推子电平、音符方块包围盒）。

3. **[ARCH-UI-005] CI/CD 原生 Rust 自动化测试 (`i-slint-backend-testing`)**：
   - 官方测试后端 `i-slint-backend-testing` 提供 Rust 原生入口 `i_slint_backend_testing::init_no_event_loop()`（无事件循环）与 `i_slint_backend_testing::init_integration_test_with_mock_time()`（带事件循环）；`slint::testing::init_integration_test_backend()` 在上游 1.18.1 中不存在（连 `slint::testing` 这个路径都没有）；
   - **⚠️ 关键使用约束**：该 crate 为 Slint 内部 crate，不遵循 semver 版本约定。Cargo.toml 中必须使用精确版本匹配 `i-slint-backend-testing = "=x.y.z"`，且版本号必须与 `slint` crate 完全一致；
   - **Testing Backend 行为边界**：默认不渲染像素，文本以固定字号测量。因此该后端**仅适用于组件属性断言与逻辑测试**，不适用于视觉回归截图（视觉回归必须走 Tier 1 软件光栅化方案）；
   - 单元测试与 CI 流水线通过自研 `yeban-ui-test-port` 的 `dispatch_pointer_down/move/up` 与 `dispatch_key_press`（走平台事件 `window().dispatch(...)`）在内存中直接分发事件，断言组件属性同步，零物理显示器依赖，零网络中间协议，极度稳定快速。`slint::testing::send_mouse_click()` 与 `slint::testing::send_keyboard_char()` 在上游 1.18.1 中不存在。

### 1.4 播放头两层分离：引擎位置读数 vs 视图滚动策略

「播放头在哪」与「视图怎么跟着滚」是两层，必须分开看：

- **引擎位置读数（唯一事实源）**：引擎以音频时钟推进，向 UI 发布 `TransportReading::position_ticks`（`host/devices_transport.rs` 采样注释的口径：RT→UI 镜面 = 音频时钟）。播放头竖线、自动化求值时点（`host/devices_transport.rs` 的 `ProductionLoop::automation_cursor`，注释"上一次把自动化泳道标签对齐到的求值 tick"）、`playhead_follows_transport` / `automation_labels_follow_playhead` 两条判据（`crates/yeban-app/tests/` 下同名判据文件）读的都是这个读数。停止/暂停不改它（`Stop` 是暂停语义，`host/devices_transport.rs` 的 `HeadCommand::Stop` 注释：位置保留）。
- **视图滚动策略（纯策略层，不碰工程与引擎）**：`ArrangementFollow`（`host/devices_transport.rs`）是一个三字段状态机 —— `engaged`（是否挂上）、`written`（上一次自己写下的偏移，用来识别"用户手动滚过"）、`was_playing`（认播放上升沿用）；外加 `centered`（模式位，`ArrangementFollow::centered`）。策略只有两条纯函数：
  - `follow_scroll`（`host/devices_transport.rs`）= 经典 Catch：视图不动，播放头越过右缘才整页翻，落在左缘（提前量取左缘，`follow_scroll` 上方的注释记录了 T-FIX-110 的裁决）；
  - `follow_scroll_centered`（`host/devices_transport.rs`）= Scroll in Play：播放头钉在可见区中央，新偏移 = 播放头 − 半可视宽，夹到 ≥0；只在偏移真需要变化（差值 > `host/devices_transport.rs` 的 `FOLLOW_SCROLL_EPSILON = 0.5`）时才 `Some`，避免每跳重写属性（`tests/perf_draw_budget.rs`）。
- **挂/脱语义**：停止/暂停视图不动；偏移不等于 `written`（容差 0.5 像素）即判用户手动滚开 ⇒ `engaged=false`，直到下次播放上升沿才恢复（`ArrangementFollow::observe`，`host/devices_transport.rs`）。容差存在的理由是 `length` 是 `f32`：自己写回再读出的值必须能对上，否则每一跳都把自己判成"用户滚过"而永久脱开。
- **模式选择与持久化**：`scroll_in_play` 是设置项（`settings.rs` 的 `scroll_in_play` 字段，缺省 `false` = 经典 Catch，写入 `settings::save_scroll_in_play_async`），装配时 `host/tracks_mixer.rs` 恢复（`ui.set_scroll_in_play(stored.scroll_in_play)`）、每跳按开关选函数（`follow_scroll` / `follow_scroll_centered`）。切换命令 `transport-scroll-in-play` / `toggle-scroll-in-play` 在 `host/aether_help.rs` 的同名命令分支（切换 + 保存 + toast）。
- **界面入口（与代码/手册一致）**：切换命令有两个界面调用者 —— 「走带」菜单的滚动跟随项（`ui/app.slint` 中标题随 `scroll-in-play` 显示当前模式的 `MenuItem`，`command-execute("toggle-scroll-in-play")`）与命令面板的「滚动跟随开关」条目（`ui/modals.slint` 命令表 `toggle-scroll-in-play`，`shortcut` 为空、无快捷键）；九语手册 ch03 已登记这两个开关位置。跟随只作用于编曲区，钢琴卷帘不跟随滚动；MCP / TUI 无此面。

### 1.5 轨道高度：视图态布局与唯一夹紧点（ADR-0004 S1）

轨道高度（track height）是**视图状态**，不是工程状态，依据 `ADR-0004` S1（Q1-C「视图那一半」+ Q4-A 第 2 层）：

- **载体**：`TrackHeightLayout`（`crates/yeban-app/src/bridge.rs`）——全局百分比 `percent` + 每轨基准覆盖表 `per_track_px`（`BTreeMap`，以轨道 `EntityId` 的规范文本为键，不按列表下标寻址，增删轨不静默错配）。它只活在当前进程的视图态里，**不进工程文件、不进 settings**；重启应用后覆盖与百分比全部丢失，回到默认（基准 56px、百分比 100%，`DEFAULT_TRACK_HEIGHT_PX` / `DEFAULT_TRACK_HEIGHT_PERCENT`）。
- **唯一夹紧点**：有效行高只在 `effective_track_height_px`（`bridge.rs`）算一次——`clamp(基准 × 百分比 / 100, 44, 320)`（`MIN_TRACK_HEIGHT_PX` / `MAX_TRACK_HEIGHT_PX`）；覆盖在前、百分比乘在后、夹紧在最后，GUI / TUI / UI-MCP 三面共用，不各算各的。
- **写入纪律**：每轨覆盖的唯一 setter 是 `set_track_height_override`（`host/tracks_mixer.rs`）；基准设 `0` 即删该轨覆盖（`TrackHeightLayout::set_track_px`），行高永不算出 0。轨道头底边 6px 拖拽（`ui/arrangement.slint` 轨道头 `TouchArea` → `ui/app.slint` 的 `track-height-grab` / `-drag` / `-release` 回调 → `wire_track_height_drag`），`Escape` 经 `cancel_track_height_drag` 写回拖拽起点；「均分所有轨道高度」清全部覆盖并把百分比复位 100（`host/aether_help.rs` 的 `on_normalize_track_heights`），不是按当前均值拉齐。
- **全局百分比入口**：纵向缩放滑块、`Alt+滚轮`、`Cmd/Ctrl+↑/↓` 三入口同走 `zoom_vertical_step`（`host/exports_library.rs`），每档 ±20 个百分点、夹 40%--300%。

---

## 2. 核心数据模型规范 (960 PPQ AST & BTreeMap 确定性状态)

### 2.1 三层状态物理隔离原则

- **[MODEL-ISO-001] 三层状态物理隔离**：
  1. **`YebanProjectV1`（持久化文档层）** ：包含音乐作品完整乐理 AST、轨道、片段、设备参数、路由关系与提交历史。完整保存于本地 `.yeban`工程容器文件中。
  2. **`SessionRuntimeState`（挥发性运行时状态层）** ：包含当前播放头 Tick、isPlaying、任务进度、插件进程 PID、视窗打开状态等。**严禁持久化存入 Commit**。
  3. **`LocalMachineConfig`（本机配置层）** ：包含本机声卡物理端口绑定、外部编辑器绝对路径、云端 API Token。敏感凭据存入系统安全密钥链（OS Keychain），工程内仅存引用指针。

### 2.2 核心 Rust 数据结构定义 (crates/yeban-model)

```rust
// crates/yeban-model/src/ids.rs（PPQ、EntityId、AssetHash、ContentHash）
// crates/yeban-model/src/project.rs（YebanProjectV1 及以下类型）与 src/music.rs（MidiNote）；分界见下
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// [MODEL-AST-001] 工业级时钟基准：一拍 (四分音符) = 960 Ticks
pub const PPQ: u64 = 960;

/// [MODEL-AST-001] 全局实体统一使用有序 ULID 包装类型 (128-bit，天然时间序，Copy/Ord，类型安全)
/// 序列化为 26 字符标准 Crockford Base32 编码 (去除 I, L, O, U 消除混淆，大小写不敏感，保证 Git Diff 与日志唯一确定性)
/// 序列化为手写 impl（与 #[serde(transparent)] 等价的语义：单字符串字段），反序列化接受大小写混写并规范化为大写
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub ulid::Ulid);

impl EntityId {
    pub fn new() -> Self {
        Self(ulid::Ulid::generate())
    }

    pub fn to_canonical_string(&self) -> String {
        self.0.to_string()
    }
}

// [MODEL-AST-001 补充] EntityId 手写 Default：返回 nil ULID（全 0），以便于测试构造空身份
impl Default for EntityId {
    fn default() -> Self {
        Self(ulid::Ulid::nil())
    }
}

/// [MODEL-AST-007] 内容寻址 CAS 强类型哈希包装
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct AssetHash(pub String); // 音频采样等不可变原始资产 SHA-256 哈希

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct ContentHash(pub String); // 提交历史快照树 SHA-256 哈希

// ---- 以下来自 crates/yeban-model/src/project.rs ----
/// [MODEL-AST-002] 顶层工程文档 (ProjectDocument) - 唯一权威持久化结构
#[derive(Serialize, Deserialize, Clone, Debug)] // Default 为手写 impl（见 project.rs:2924-2959）
pub struct YebanProjectV1 {
    pub schema_version: u32,       // 文档格式主版本（= project.rs 的 PROJECT_SCHEMA_VERSION，现为 1；ADR-0001 D3）
    pub min_reader_version: u32,   // 打开本文档所需的最低读取器版本（= MIN_READER_VERSION，现为 1）
    pub writer_version: String,    // 写入程序版本标记（本次构建，形如 "0.0.1+g<12 位短 SHA>"）
    pub id: EntityId,
    pub audio_config: ProjectAudioConfig, // [MODEL-AST-002] 唯一音频硬件与采样率配置源 (无顶层冗余 sample_rate)
    pub rng_seed: u64,             // 确定性随机发生器种子 (确保 probability 等算法跨机位级一致)
    pub metadata: ProjectMetadata,
    pub transport: TransportConfig,
    pub sections: BTreeMap<EntityId, SectionV3>,     // [MODEL-AST-003] 确定性 BTreeMap 集合
    pub tracks: BTreeMap<EntityId, TrackV3>,         // [MODEL-AST-003]
    pub master_bus_track_id: EntityId,
    pub routing_graph: RoutingGraph,                 // [MODEL-AST-004] 唯一声学路由事实源
    pub scenes: BTreeMap<EntityId, SceneV3>,         // [MODEL-AST-003]
    pub clip_pool: BTreeMap<EntityId, ClipPoolEntry>,// [MODEL-AST-003]
    pub assets: BTreeMap<AssetHash, AssetMetadata>,  // [MODEL-AST-003]
    // 其余已序列化顶层字段（类型以 project.rs 为准）：title / author / license /
    // attribution / bpm / tempo_map / time_signature / time_signature_map /
    // key_signature / track_order / take_groups / embedded_samples / lyrics /
    // markers / unknown_fields。markers 空表时不写出（skip_serializing_if）；
    // unknown_fields 以 #[serde(flatten)] 展平回写：落盘时未识别的顶层键原样收进此处，非空时写出，不以独立键出现。
    // pan_law 位于 audio_config 内，顶层无此字段。
}

```

段落（`SectionV3`）随工程持久化，但当前创建、改名与删除只有 MCP 写侧
（`yeban_propose_section` / `yeban_edit_notes` → `Op::SetSection` / `Op::RemoveSection`），
图形界面没有直接入口，只能合并外部提案。段落卡片在编曲区为只读显示，点击不触发定位；
唯一的指针定位入口是标尺点击（`ruler_seek_tick`，吸附小节边界），小节内起点无法精确到达。
全曲总览面板中的段落点击是「期望等级」循环（会话态，None → 1 → … → 5 → None），不定位、
不设循环、不写工程。走带菜单的「跳转到循环起点」把播放头移到循环区间起点。

走带键位语义（`crates/yeban-app/src/host/devices_transport.rs` 的 `head_command_at_end`）：Space 运行中停住保位；非运行且播放头在内容末端（`at_end`）从 0 重播；距上次 Space 停住不超过 `HEAD_DOUBLE_TAP_WINDOW`（500ms，含边界）回 0 且仍停住；其余起播，Shift+Space 同效。显式 Stop（同文件 `on_stop`）除停止回 0 外还经 `reset_horizontal_view_to_start` 把编曲区横向视图拉回起点。标尺定位（同文件 `on_ruler_seek`）在工程含变拍且拍号图无效时响亮拒绝并提示，播放头不动；跳转到循环起点（同文件 `on_jump_to_loop_start`）在循环区间不合法时响亮拒绝并提示先设区间。

多遍 take 组（`take_groups`）以摆放 id 为键、每摆放至多一组，随工程持久化
（空表不写出）：`TakeGroup` 是候选集合，`takes` 列片段池（`clip_pool`）中的
音频片段条目，`active_take` 为当前激活下标，`comp_regions`（`CompRegion`）是
摆放内改播另一条候选 take 的相对 tick 区间；渲染投影分段为 `TakeSegment`。
载入校验（`TakeGroup::validate_shape`）要求候选非空、不重复且均为音频片段，
`active_take` 不越界，摆放 `clip_id` 等于激活 take，挂组摆放不许循环，
comp 区间有序、不重叠且落在摆放时长内，违反即响亮拒绝载入。GUI/MCP/CLI/TUI
均无 take 组编辑入口，录音落地恒 `active_take` 为首遍；删除挂组摆放或含挂组
摆放的轨道被 `TakeGroupBlocksRemoval` 阻挡，`Op::SetClipTakes` 写组时同样校验
形状与激活一致性。用户面口径以 user-guide ch03/ch05 为准。

工程元数据（`ProjectMetadata`，`crates/yeban-model/src/project.rs`）的两个
时间戳由宿主写入、不可编辑：`created_at_unix_ms` 与 `modified_at_unix_ms`
经唯一写入口 `record_creation_time` 在新建时同值写入；此后每次保存落盘
（GUI / CLI / TUI / autosave / 模板 / 导入迁移经 `crates/yeban-app/src/save.rs`
两条漏斗，MCP 保存 / 关单保存 / 宿主保存经 `save_material`，MCP 新建与样本
种子落盘同口径）经唯一写入口 `record_modification_time` 把
`modified_at_unix_ms` 刷新为保存时刻，内存工程与内容摘要不动；只读打开、
导出与渲染不刷新，旧工程首次保存即刷新、不批量改写存量文件；时钟读不到
（0）时响亮告警并保留原值，绝不写 0 冒充有效时间戳（ALS 导出对 0 明示
「未记录」）。metadata 内未知键经 `ProjectMetadata::unknown_fields` 以
`#[serde(flatten)]` 保留并原样回写（与顶层 `unknown_fields` 同口径；
兼容面要求保留更新写入器的键，故不 `deny_unknown_fields`），不静默丢弃。
MCP 对工程信息并非全只读：作者 / 标题可经 `setAuthor` / `setTitle` 操作
写入（`crates/yeban-mcp/src/op_schema.rs` 登记），`description` / `tags`
只有读面。歌词 LRC 渲染 `render_lrc`（`crates/yeban-model/src/lyrics.rs`）
的 `[length:]` 分支函数级可写、入口级不可达：导出入口恒传 `None`，
不写总时长标签。

```rust
// ... (ProjectMetadata, ProjectAudioConfig, BitDepth, PanLaw, TransportConfig,
//      CurveType, TrackV3, TrackKind, SectionV3, SceneV3,
//      LaunchQuantization, MacroParameter, MacroMapping, AutomationLane,
//      AutomationTarget, AutomationPoint, DeviceDefinition, DeviceKind,
//      ClipPoolEntry, LoopConfig, ClipContent, ClipPlacement, RoutingGraph,
//      RoutingEdge, RoutingKind 保持不变)

// ---- 以下来自 crates/yeban-model/src/music.rs ----
/// [MODEL-AST-005] 表现力 MIDI 音符结构 (含合法范围校验)
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MidiNote {
    pub id: EntityId,
    pub start_tick: u64,
    pub duration_ticks: u64,
    pub pitch: u8,               // 范围校验：0..=127 (MIDI 标准半音)
    pub velocity: u8,            // 范围校验：0..=127 (MIDI 击弦力度)
    pub channel: Option<u8>,     // MIDI 通道 0..=15；None 表示遵循所属轨道默认通道
    pub probability: Option<f32>,// 范围校验：0.0..=1.0 (结合 rng_seed + note.id 确定性计算)
                                 // None 表示 100% 触发，Some(0.0) 表示永不触发
    pub ratchet: Option<u8>,     // 细分连音触发次数：1..=16
    pub micro_timing_ticks: Option<i16>, // 范围校验：-240..=240 Ticks (微时序偏移，±1/16 音符)
    pub slide: Option<SlideConfig>,
    pub pitch_bend_curve: Vec<(u64, i16)>, // (tick, cents)
    pub syllable: Option<String>,
    pub phonemes: Vec<String>,
}

// ... (SlideConfig, AssetMetadata 保持不变)
```

### 2.3 钢琴卷帘量化规范 (Quantize)

- **[ARCH-QUANT-001] 网格档位与修饰**：`roll-grid-note` 取 0..=6，依次对应 1/1、1/2、1/4、1/8、1/16、1/32、1/64；以 PPQ 960、4/4 为基准，1/1 = 3840 ticks，逐档右移一位（÷2）。`roll-grid-mode` 的 0/1/2 分别为均分（×1）、附点（×3/2）、三连音（×2/3）；`roll_grid_ticks_for` 是 UI 视图态、吸附与量化共用的唯一换算入口，非法下标按 1/16 直拍处理。
- **[ARCH-QUANT-002] 量化参数**：量化对话框的 `quantize-swing-input` 与 `quantize-strength-input` 都接受 0..=100%；宿主按 ×10 转成 0..=1000 的 permille 后再进入算法，越界文本写入 `humanize-error` 且不提交。量化不读取吸附开关：吸附关闭只影响跟随手势的编辑路径，显式量化仍落到当前网格。
- **[ARCH-QUANT-003] 摇摆落点**：`swing_permille == 0` 时直接走模型既有的 `quantize_tick`，保证 240 tick 直拍逐位零回归。非零时，每一对网格的后一格（奇数格）后移 `grid_ticks × swing_permille / 2000` ticks：0 = 直拍，1000 = 后移半格；音符吸附到最近落点，等距时取较晚者，再按 `strength_permille` 在原始起点与落点之间线性插值（`start + (snapped - start) × strength / 1000`）。
- **[ARCH-QUANT-004] 已贴格与微时值**：只有吸附后起点发生变化的音符才产生 `Op::SetNoteTiming`；已经在网格上的音符不产生起点 op（不制造空撤销步）。微时值按同一强度缩放：`(1000 - strength) / 1000`，100% 时清为 `None`；只有缩放结果变化时才追加 `Op::SetNoteExpression`。同一颗音符的两条 op 固定为起点在前、微时值在后，整批经一次 `commit_ops` 提交，因此一步撤销。对话框另有 `clear-micro-timing-button`（`clear_micro_timing_ops_for`）：只对作用域内 `micro_timing_ticks != None` 的音符产 `SetNoteExpression(new_micro_timing_ticks=None)`，已是 `None` 的不产 op；空展开不提交，一次提交仍是一步撤销。
- **[ARCH-QUANT-005] 作用范围与空展开**：`selected_note_ids` 非空时只处理与片段音符的交集；为空时作用于整片段（与人性化同一口径）。空展开不提交：无音符时明示“选中的片段里没有音符”；强度为 0 时提示“量化未改动：强度为 0”；全部已在网格上时提示“量化完成：已对齐，无变化”。

### 2.4 时间基准：恒定 BPM、tempo_map 与 time_signature_map 的生效范围

- **[ARCH-TIME-001] 三份时间事实**：工程同时持有 `bpm`（基准 BPM，tick 0）、`tempo_map`（tick → BPM 的变更点表）与 `time_signature_map`（tick → 拍号的变更点表，派生 `BarGrid`）。写入口不同：`bpm` 走新建面板与走带栏；`tempo_map` 只能由 MCP `setTempoPoint` 写入或随 MIDI 导入采纳（界面没有速度图编辑器）；`time_signature_map` 由 MCP `setTimeSignaturePoint` 或导入写入，顶层拍号另有走带栏与 `setTimeSignature` 两个入口。
- **[ARCH-TIME-002] 实时走带按速度图分段变速**：工程 `tempo_map` 在 `EngineSnapshot::with_tempo` 里被投影成 tick 升序的整数微 BPM 点（`crates/yeban-engine/src/snapshot.rs:1721`），实时侧在快照边界用 `Transport::arm_with_tempo` 武装（`crates/yeban-engine/src/rt.rs:8034`）；走带在每个速度点把量子精确切开、段内仍走整数有理数（`crates/yeban-engine/src/transport.rs:573`）。空速度图 ⇒ `tempo_points = None`，逐位保持旧的恒定 BPM 路径。
- **[ARCH-TIME-003] 实时与离线按同一张速度图换算**：离线渲染、MCP 母带渲染、实时排程与 SMF conductor 轨都按 `tempo_map` / `time_signature_map` 换算；实时投影入口统一为 `from_project_with_latencies_and_tempo(..., &project.tempo())`（`crates/yeban-engine/src/snapshot.rs:1137`；`#339` / `T-FIX-1439` / `T-FIX-1442` / `T-FIX-2012318`）。实时听感与导出结果因此按同一份时间基准落点，不再分叉。
- **[ARCH-TIME-004] 小节线与走带时间码共用逐小节网格，总览仍用顶层拍号**：小节线由 `BarGrid`（`time_signature_map`）逐段算出（`bridge.rs:7262`），走带时间码也把同一个 `BarGrid` 传给 `timecode_at_with_grid`（`bridge.rs:7697-7701`），所以拍号变更后两者在变更点起一起切换到新拍号。全曲总览的音符拍轴仍只按顶层 `project.time_signature`，非空映射时显示「拍号缺口」提示；这是两套不同用途的口径，不是可互相校验的同一把尺子。
- **[ARCH-TIME-005] 张力与收敛方向**：`tempo_map` / `time_signature_map` 已进模型、SMF 导出、实时走带与离线渲染；实时侧的“恒定 BPM 限制”提示条已随 `T-FIX-2012318` 撤除。边界只剩 UI：当前界面仍没有速度图编辑器，写入仍走 MCP `setTempoPoint` 或 MIDI 导入。

### 2.4a 片段静音与独奏层级（Clip Mute）

- **[ARCH-CLIP-001] 片段静音是摆放级字段、多选逐个翻转**：静音状态在 `ClipPlacement::muted`（`crates/yeban-model/src/project.rs` 的 `ClipPlacement`），唯一写路是 `Op::SetClipPlacementMuted`（`crates/yeban-model/src/ops.rs` 的 `SetClipPlacementMuted` 变体）。GUI `Cmd/Ctrl+M`（`Action::ToggleClipMute`）与 TUI 片段网格焦点 `m` 同走 `clip_mute_ops_for_many`（`crates/yeban-app/src/host/roll_editing.rs`）：对选中集逐条以 `new_muted = !placement.muted` 翻转，混合态逐个翻转而非统一置静音，一次提交、一步撤销；MCP `setClipPlacementMuted`（`kind/trackId/placementId/muted`）逐条摆放设置。静音可见指示只有增益标签 `Muted`（`arrangement.slint` 的 `gain_label`，门 `blk.width_px >= 110px`）。
- **[ARCH-CLIP-002] 片段独奏是摆放级字段**：`ClipPlacement::solo` 默认 `false`；存在任意 `solo=true` 摆放时，`YebanProjectV1::placement_is_audible` 令其余未独奏摆放不发声。唯一写路是 `Op::SetClipPlacementSolo`；GUI 编曲片段右键菜单「独奏片段」对选中集逐个翻转并一次提交/一步撤销。

- **[ARCH-CLIP-003] 片段增益是池条目级字段、归一化为绝对式**：增益在 `ClipContent::Audio.gain_db`（片段池条目共享，同一内容的所有摆放一起变），唯一写路 `Op::SetClipGain` 可撤销；仅音频，MIDI 响亮拒绝。GUI 右键菜单两入口（峰值归一化与数值输入框，打开时预填当前值，不改直接应用为无操作），MCP 经 `setClipGain` 与导入 `gainDb`；TUI 与 CLI 无入口。峰值归一化新值是绝对式 `-1.0 - 20*log10(peak)`（`normalized_gain_db_for_peak` 只收原始资产峰值），不叠加原增益。时间线增益标签读真实 `gain_db`，块宽不足 110 px 隐藏。

### 2.4b 播放标记域（Playback Markers）

- **[ARCH-MARK-001] 模型与存储**：播放标记是工程级 `markers: Vec<PlaybackMarker>`（`crates/yeban-model/src/project.rs` 的 `YebanProjectV1::markers`，空表 `skip_serializing_if` 不写出）；唯一写路是 `Op::AddPlaybackMarker` / `Op::DeletePlaybackMarker` / `Op::RenamePlaybackMarker`（`crates/yeban-model/src/ops.rs` 同名变体），新增后按 (tick, id) 排序（`ops.rs` 的 `AddPlaybackMarker` 应用臂 `sort_by_key`），随工程保存、可撤销。邻位查询走 `YebanProjectV1::marker_after` / `marker_before`。
- **[ARCH-MARK-002] GUI 写面与默认名**：写面只在走带栏（+ / < / > / − / 改名 / 标记列表），接线入口 `wire_marker_actions`（`crates/yeban-app/src/host/devices_transport.rs`，含 `on_marker_rename` / `on_marker_delete` 回调；被模型拒绝经 `report_marker_rejected` 响亮回执、不静默）。新标记默认名 `Marker N` 由 `next_marker_label` 单一定义：N 取现存 `Marker <数字>` 后缀最大值与本会话已发高水位二者较大者 + 1，占用则顺延，删除不复用已删名字（含删掉最大号）。
- **[ARCH-MARK-003] 其余面缺席与导出边界**：MCP 只读——`yeban_query_project` 整份视图带 `markers`（`crates/yeban-mcp/src/domain/view.rs` 的 `ProjectViewShallow::markers`，空表省略），`fields` 选择器表 `SELECTORS` 无 `markers`、无标记写工具，不能单取；TUI 与 CLI 无标记面（两处源码的 marker 命中均为无关同名符号）。标记不进 MIDI / ALS 导出（`crates/yeban-mcp/src/domain/export_midi.rs` 与 `export_als.rs` 均不读 `markers`），导出件不带标记是已登记边界、非静默丢失。

### 2.4c 自动化泳道域（Automation Lanes）

- **[ARCH-AUTO-001] 模型与唯一求值入口**：泳道是轨级 `AutomationLane`（`crates/yeban-model/src/project.rs` 的 `AutomationLane`，一个目标一条，点集以点身份为键的 `BTreeMap` 保迭代确定性）；求值唯一入口是 `YebanProjectV1::automation_value_at`（`crates/yeban-model/src/automation.rs`），GUI / TUI / MCP / 渲染各面不得自立第二份求值。写路走 `Op::SetAutomationPoint` / `Op::SetAutomationLane` / `Op::RemoveAutomationLane`，可撤销；删至隐式形状（无点 + 读启用 + 写模式关 + 无显式值域）时泳道本身移除（`AutomationLane::is_implicit`）。
- **[ARCH-AUTO-002] 六类目标、写模式与落点口径**：目标共六种——`TrackVolume` / `TrackPan` / `SendGain` / `DeviceParam` / `Macro` / `MidiCc`（`AutomationTarget`），固有单位与名义值域由 `nominal_unit` / `nominal_domain` 单一定义，泳道显式值域覆盖名义值域；目标存在性只在 `AutomationTarget::validate_against` 一处对账，越界响亮拒绝、不开泳道。写模式四档 `Off` / `Write` / `Touch` / `Latch`（`AutomationWriteMode`，缺省 `Off`），读开关 `read_enabled` 缺省开。落点分实时与离线两档：音量 / 声相 / MIDI CC 实时落地；发送增益、设备参数、宏是否实时落地逐条判定（`crates/yeban-app/src/engine_host.rs` 的 `automation_lane_is_unapplied` / `unapplied_automation_lanes`），未落地泳道只在离线导出 / MCP 渲染求值，界面标「未落地（仅导出）」，不静默冒充已生效。
- **[ARCH-AUTO-003] 各面暴露与 CLI 负边界**：GUI 是曲线泳道画点（可改曲线、不回显曲线名）；TUI 是点列表 + 光标读数（`crates/yeban-tui/src/ui.rs` 的 `draw_automation_list` 逐点显示曲线名，`:auto` 命令族覆盖六类目标，但无改曲线入口，曲线名只读）；MCP 经 `yeban_edit_automation` 读泳道与写一个点（`crates/yeban-mcp/src/domain/automation.rs`）。CLI 没有自动化编辑面：批处理报告只在有未落地泳道时给一句 `automation: N 条自动化泳道在当前监听中不生效；加 --debug 查看明细` 提示（`crates/yeban-app/src/cli.rs` 的 `run_batch`），`--debug` 档另给完整 `automation-engine:` 明细行（`automation_unapplied_line`）；提示是只读告知，不构成编辑入口，登记面见 `docs/cli-reference.md` §13。

### 2.4c2 轨道分组与文件夹折叠（Folder Grouping）

- **[ARCH-GRP-001] 模型、删除改挂、复制语义与陷阱处置（T-FIX-2020131，R1882-4）**：`TrackV3.folder_id` / `folder_collapsed`（`crates/yeban-model/src/project.rs`）仅是界面显示父级与折叠态，不改音频语义；唯一写路 `Op::SetTrackFolder` / `Op::SetTrackCollapsed`。父级必须存在、非自身、无父链环（`TrackNotFound` / `FolderCycle`），且只许 Midi/Audio 轨作父级：主总线与辅助返回作父级在写面与工程加载校验均以 `FolderParentKindInvalid` 响亮拒绝（否则主总线不在显示序，其折叠态会经 `track_hidden_by_folder` 隐藏全部后代且无展开入口）。删除文件夹父轨时 `remove_track` 把直接子轨改挂被删轨的父级（祖父级；无则升根），绝不留悬空 `folder_id`，撤销同批还原。复制轨道 `track_duplicate_ops`（`crates/yeban-app/src/bridge.rs`）整轨克隆保留 `folder_id` 与 `folder_collapsed`：复制子轨得同父级兄弟副本；复制父轨只得空文件夹副本，原子轨子树不随复制。交换导出（ALS/Logic，`crates/yeban-render/src/als.rs`、`logic.rs`）对 `folder_id` 写入未映射损失表，`folder_collapsed` 不单独点名并视为丢失；ALS 无导入，Logic `--import-logic` 不建编组。暴露：GUI 为轨道右键三项 + 轨道头折叠按钮；MCP 无写面（只读投影）；TUI 与 CLI 均无编组写面；帮助锚点 `tracks-folder`。登记见台账轨道分组/文件夹折叠行。

### 2.4d 侧链路由域（Sidechain Routing）

- **[ARCH-RM-001] 路由矩阵、幻影端点处置与各面边界（T-FIX-2020130，R1938）**：唯一声学路由真理源是 `RoutingGraph`；端点种类矩阵由 `RoutingEdge::validate_endpoint_kinds` 单一定义，`Op::ConnectRouting` 与工程加载校验共用。两端必须是 `tracks` 中的真实音轨：缺失端点（含 `AddRoutingNode` 添加的幻影节点）在模型写面与加载校验均以 `RoutingEdgePhantomEndpoint` 响亮拒绝；`yeban-engine` 的 `edge_carries_audio` 同时要求目的节点是真实轨，避免幻影目的边吞掉无出边轨默认直连 `Master` 的路由。实时与离线口径差、2048 槽上限与 `Master` 源边过滤见混音卷 ch09。暴露：GUI 为 Routing 页签 + 设备机架发送条/侧链键源行；MCP 为 `connectRouting` / `disconnectRouting` / `setRoutingGain`；TUI 与 CLI 均无路由写入面（无连线视图、无连边/断边/改增益命令，CLI 亦无循环/打点写面）；lane 侧链边仅预置或工程文件手写。登记见台账声学路由行。
- **[ARCH-SC-001] 端点矩阵与单键组**：侧链边是路由图里 `kind == Sidechain` 的边（`crates/yeban-model/src/project.rs` 的 `RoutingGraph`），键只进检波器、不进混音。端点矩阵由 `RoutingEdge::validate_endpoint_kinds` 与 `Op::ConnectRouting` 应用臂（`crates/yeban-model/src/ops.rs`）共同守：源不能是辅助返回或主总线（`SidechainSourceIsBus`），目的不能是主总线且按身份拒绝（`SidechainDestinationIsMaster`，目的缺失或种类漂移时种类矩阵判不了，故按 `master_bus_track_id` 身份判），辅助返回可当目的。同一目的组至多一条边（节点级以目的节点为组、lane 以目的组为组，第二条拒 `SidechainDestinationAlreadyKeyed`）；图加载不查同目的多条节点级边，旧工程多键运行时先到者胜。侧链边不进音频成环探针、不参与实时 PDC 拓扑（见 §3.4 侧链边界），离线另有键对齐延时线。决策记录见 ADR-0063（状态 Proposed，现行口径见其文末登记）。
- **[ARCH-SC-002] 实时七道过滤与离线跳过点名**：实时节点级编译（`crates/yeban-engine/src/routing.rs` 的键路由编译）七道过滤命中即不求值、不逐条提示：带 lane 端点不走节点级；源为主总线；目的非主总线且不在轨表；源不在可渲染槽位；源有入边音频且带器件；目的非主总线且源 `EntityId` 不小于目的；同一目的已有键时后边按边 id 序丢弃。离线渲染挂接以压缩器武装为门（目的须有启用压缩器或非恒等 `compressor_enabled` 泳道），被跳过的边不静默：诊断逐条点名，MCP 渲染结果 `data.warnings[]` 以 `sidechainEdgeSkipped` 列边、源、目的与原因线名（`destNotArmed` / `destAlreadyRouted` / `levelOrder` / `sameLayerCycle` / `laneIncomplete` / `laneCrossTrack` / `laneNoLayout` / `laneKeyNotInGroup` / `laneGroupNotArmed` / `laneGroupAlreadyRouted` / `endpointNotRendered`，`crates/yeban-render/src/render.rs` 的 `SidechainSkipKind`）。抽头点在源轨插入链之后、相位延迟与反转之前、声相之前，有音源的轨读推子后信号；键增益 `gain_db` 离线节点级与 lane 级都施加、实时只有 lane 级施加；键滤波（`gate_hpf_hz`/`gate_lpf_hz`/`sidechain_hpf_hz`）只滤检波路径。
- **[ARCH-SC-003] 各面暴露与负边界**：GUI 侧链键源行在设备机架展示轨卡片（`crates/yeban-app/src/bridge.rs` 的 `project_sidechain_key` 只显示节点级边、`sidechain_cycle_ops` 循环换边一并断开全部节点级边且保留 lane 组边，候选排除自身、主总线与辅助返回，按 `EntityId` 序，新边单位增益）；路由图侧链边不可改目标。MCP 经 `connectRouting`（含可选 `gainDb`、无 lane 字段）/ `disconnectRouting` / `setRoutingGain` 写边与增益，lane 边只能鼓预置生成或工程文件手写。TUI 无键源面（`crates/yeban-tui/src` 侧链零命中），CLI 无路由写入（`docs/cli-reference.md` 侧链零命中）；四方暴露登记见台账声学路由行。

### 2.5 吸附口径（Snap）

- **[ARCH-SNAP-001] 落点即"最近倍数"，平局向更晚取整**：吸附的统一入口是 `bridge::snap_tick(tick, grid_ticks)`（`crates/yeban-app/src/bridge.rs:1073`）。判据写成 `remainder >= grid_ticks - remainder`（等价于 `2*rem >= grid`），所以正好落在两格中点时**取更晚的那一格**；`snap_tick(480, 960)` 得 960 而不是 0。用减法而非 `rem * 2` 是为了避免 `grid` 很大时的乘法溢出，奇数网格下 `rem == grid - rem` 不成立，"更近一侧"自动正确。
- **[ARCH-SNAP-002] `grid_ticks == 0` 即不吸附**：`snap_tick` 在网格为 0 时原样返回 `tick`（`bridge.rs:1074-1076`）。所有界面路径都靠"把网格算成 0"来表达关闭吸附，而不是另立一条无吸附分支。
- **[ARCH-SNAP-003] 编曲吸附跟 `arr-grid-note` 选择器，与卷帘共用同一张音符值表**：编曲层的网格由 `app.slint` 的 `arr-snap-enabled`（缺省 true）与 `arr-grid-note`（缺省 4 = 1/16，0..6 = 1/1..1/64）决定；`host::arr_snap_ticks_from_ui`（`crates/yeban-app/src/host/roll_editing.rs`）按 `arr_grid_note` 走与卷帘同一张表换算，⛔ 不自立精度表；拖动落点走 `host::clip_drag_target_tick_with_grid`（`host.rs`）→ `bridge::snap_tick`。
- **[ARCH-SNAP-004] 固定 240 tick 的旧换算只留判据与非 UI 调用方**：`host::clip_drag_target_tick`（`host.rs`）保留 `ROLL_SNAP_GRID_TICKS`（240）只为判据与不走界面的调用方；界面拖动一律传 `arr_snap_ticks_from_ui`。因此"编曲永远按 1/16 吸附且无法关闭"已过期。

---

## 3. 实时音频引擎与内部 PDC 拓扑 (cpal, SPSC & PDC)

### 3.1 cpal 硬件声卡适配与平台事实规范

为确保跨平台音频驱动落地的真实性，系统对各平台底层声卡接口进行严格的分级适配：

1. **Linux 平台规范**：
   - `cpal` 采用成熟稳定的 **ALSA** 后端；**无 JACK 后端**（构建配置 `cpal` 为 `default-features = false`，`jack` 特性未启用，面板亦无后端选择）。在现代 Linux 发行版（Ubuntu 24.04+、Fedora 40+、Arch）中，由系统的 **`pipewire-alsa`** 与 **`pipewire-jack`** 插件自动接管并转发至 PipeWire 统一多媒体图，无需原生 PipeWire 后端即可达成极低延迟；V3.x 可评估接入 `pipewire-rs` 原生绑定。
   - 调度策略：依靠 Linux 系统级 `rlimits`（配置 `/etc/security/limits.d/audio.conf` 赋予 `rtprio 99`、`memlock unlimited`）或接入 `RTKit` (RealtimeKit DBus 服务) 确保实时线程不被抢占。
2. **Windows 平台规范**：
   - 默认采用 WASAPI 后端；输出腿为**自研**实现（`crates/yeban-engine/src/device/wasapi_output.rs`，T-FIX-409），以 `AUDCLNT_SHAREMODE_SHARED` + `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` 做事件驱动缓冲调度，**不引入第三方 `wasapi` crate**；请求独占模式会明确失败（`DeviceError::ExclusiveModeUnsupported`），不假装独占成功；
   - **ASIO 策略（修订）** ：**ASIO 不在仓库内定义**：全仓无任何 `asio` feature 定义，也不存在启用它的构建开关。按仓库红线（`AGENTS.md` §2.6：asio 永不定义），ASIO SDK 头文件与专有代码永不引入；如需 ASIO 支持，须先由管理侧裁决红线本身，本规范不预设该路径。Windows 音频输出以自研 WASAPI 腿为准；
   - 调度策略（规划目标，当前未实现）：音频回调首帧调用 Windows 多媒体类计划程序服务（MMCSS：`AvSetMmThreadCharacteristicsW("Pro Audio", &task_index)`）提升线程优先级；当前 WASAPI 后端未调用该接口，`crates/` 内无该符号。但线程优先级设置调用并非全无：`crates/yeban-engine/src/rt_priority.rs` 在 Linux 走 `libc::sched_setscheduler`、macOS 走 Mach `thread_policy_set`，只是都不在 Windows/MMCSS 路径上。
3. **macOS 平台规范**：
   - 直连 Apple CoreAudio 低延迟 HAL 驱动，CoreAudio 渲染线程由操作系统内核自动赋予最高实时约束；系统"音频 MIDI 设置"中预先构建的硬件聚合设备（Aggregate Device）仅作为普通端点被枚举、可按普通设备选用，应用内无聚合设备选择/构建入口。
4. **底层物理时延测量策略**：
   - `cpal` 的 `OutputStreamTimestamp` 仅反映流缓冲区时间戳，无法代表物理声卡回路延迟；
   - 回路延迟目前未通过底层原生系统 API 实测：由 `crates/yeban-engine/src/latency.rs` 按缓冲帧数与流时间戳估算（cpal 0.18.2 无显式时延查询 API）；macOS 查询 CoreAudio `kAudioDevicePropertyLatency`、Windows 查询 WASAPI `IAudioClient::GetStreamLatency`、Linux PipeWire/JACK 硬件回环测试三路均为规划目标，仅 `crates/yeban-engine/examples/measure_latency.rs` 的 cpal 示例程序演示了原生 API 测量（非生产代码）。

### 3.2 零分配音频回调与快照退役回收队列

1. **[ARCH-RT-001] 零堆分配、零阻塞锁与零非必要系统调用**：
   - 预分配声部池：实时声部池按轨定长 —— 合成器每槽 16 声部（`PolySynth` 的 `VOICES_PER_SLOT = 16`）、SFZ 池每轨 16 声部（`SFZ_VOICES_PER_TRACK = 16`）。⚠ 512/1024 这组数字属于 `yeban-sfz` 的 `VoicePool`（`DEFAULT_VOICE_CAPACITY = 512` / `MAX_VOICE_CAPACITY = 1024`），该池不被引擎使用，不得当作音频回调声部池的容量；
   - 在音频回调执行的 `process()` 循环内，**严禁执行任何堆内存分配（Zero Malloc）、释放（Zero Free）、互斥锁等待与非必要系统调用**；
   - 批量数据交换使用 `rtrb::Consumer::read_chunk` 分块读取（快照退役队列出队、`yeban-record` 录音排空），`bulk_pop` / `write_chunk` / `bulk_push` 在生产代码中未被调用（仅见于统计计数器名与测试断言），配合栈上预分配的定长临时缓冲区（如 `[f32; 128]`）。
2. **[ARCH-RT-002] EngineSnapshot 退役回收队列 (Retire Queue)** ：
   - 音频线程内使用原子指针读取最新的不可变 `Arc<EngineSnapshot>`；
   - 若检测到拓扑版本更新，音频线程将持有的旧快照 **move** 进预先分配的无锁队列 `rtrb::Producer<Arc<EngineSnapshot>>`；
   - **主线程以 60Hz 轮询从回收队列出队并负责旧快照的 Drop 析构**，彻底杜绝音频线程内发生任何内存释放（Zero Free）！
3. **[ARCH-RT-003] CPU 浮点模式统一 (FTZ / DAZ)** ：
   - 音频线程启动时统一显式开启 Flush-To-Zero (FTZ) 与 Denormals-Are-Zero (DAZ) 模式（x86 设置 MXCSR 寄存器 bits 15 与 6；ARM64 设置 FPCR 寄存器 FZ 位），彻底根除微弱次正规数引起的 CPU 计算指令周期暴增 100 倍与跨架构浮点不一致。
4. **[ARCH-RT-004] 声部窃取策略 (Voice Stealing Protocol)** ：
   - 当多音轨音符并发超过声部池上限时，激活确定性声部窃取算法：按三段键（是否正在淡出、触发序号、槽位下标）取最小者窃取（`SfzVoicePool::select_victim`，与 `PolySynth` 同形）；无“-60dBFS 能量最低”比较项，也无“Release 阶段尾部”显式判据（淡出态是键的第一段：正在淡出的声部优先被换）；
   - 窃取瞬间对被终止声部强制应用 3ms 快速指数衰减微淡出包络，彻底杜绝爆音。

### 3.3 升余弦平滑与等功率交叉淡化规范

- **循环点微平滑窗**：在小节末端应用 64 采样点升余弦微窗，消除采样波形不连续产生的杂音：
  $$w(n) = \frac{1}{2} \left[1 - \cos\left(\frac{\pi n}{N - 1}\right)\right], \quad n \in [0, N - 1], \; N = 64$$
- **[ARCH-RT-005] A/B 盲听等功率瞬切与预滚缓冲**：
  快捷键 `[` / `]` 触发主线与 AI 提案分支盲听对比时，以 30ms 等功率正弦/余弦窗口在下一拍精确下拍瞬切，音乐走带连续不中断。盲听期间双分支并发渲染，**预滚缓冲设定为 2048 采样点 (42.7ms @ 48kHz)** ，以充分覆盖 30ms 等功率交叉淡化所需之 1440 采样点及下拍网格对齐窗口，杜绝瞬切欠载爆音。

### 3.4 内部插件延迟补偿架构 (Internal Plugin Delay Compensation, PDC)

为确保真峰值限制器（BS.1770-4 规范需要 4× 过采样滤波与前瞻 Lookahead 缓冲）、外部沙盒商业插件及模拟硬件回路在总线混音时不发生低频相位干涉抵消，系统确立全链路 PDC 架构：

1. **[ARCH-PDC-001] 延迟上报与关键路径对齐**：插件与无法推导延迟的设备必须精确上报其引入的处理延迟（`DeviceDefinition::latency_samples`）；内置五族（限制器／磁带／软削波／人声骑乘／人声移调）由推导入账、不写声明（写声明会与推导重复相加，且逐件链校验 `LaneChainDeviceLatency` 会拒；移调尤其不可把推导延迟再声明一次重复计账），口径见 ADR-0078；
2. **DAG 关键路径拓扑分析**：在非实时线程构建 `EngineSnapshot` 时，分析 `RoutingGraph` 中从每个信号源到 Master 总线的所有声学通路，计算各并行分支的累积延迟，确定最长延迟关键路径 $L_{\max}$；
3. **自动补偿对齐 (Delay Alignment)** ：
   - 对于累积延迟为 $L_i$ 的并行分支，在进入总线求和节点前自动插入 $D_i = L_{\max} - L_i$ 采样点的环形延迟缓冲（PDC Delay Line）；
   - 实时音频引擎用 `crates/yeban-engine/src/graph.rs` 的 `PdcPlan`；Rayon 离线母带渲染器另有 `crates/yeban-render/src/pdc.rs` 与 `inserts.rs` 的同式副本（推导公式与计划公式两份重复，待统一），两者都按关键路径对齐主干声部、鼓组并行压缩（New York Compression）等主干声学通路；
   - **侧链边界**：侧链边不参与实时 PDC 拓扑——`crates/yeban-engine/src/graph.rs` 的 `PdcPlan::compute` 对 `RoutingKind::Sidechain` 直接 `continue` 跳过，因此实时不保证侧链键的相位对齐；离线渲染另有侧链键对齐延时线（`crates/yeban-render/src/render.rs`「侧链键 PDC 对齐延时线：`arrival[dest] - output_latency[source]`」），只在离线母带渲染中施加。

### 3.5 专业监听延迟预算分解表（设计锚点 @48kHz, 64 Samples Buffer；非现行默认）

- **[ARCH-PDC-002] 端到端监听回路延迟预算分解**：

| 处理阶段 | 采样点数 | 物理时延 (毫秒) | 硬件与算法职责 |
| :--- | :---: | :---: | :--- |
| **物理声卡输入缓冲** | 64 | **1.33 ms** | ADC 模拟转数字并写入 DMA 环形缓冲 |
| **内部 DSP 拓扑调度** | - | **1.00 ms** | 声部合成、通道条 EQ/压缩与 PDC 延迟线插入计算（⚠ 未钉住的预算分解数，明示无代码常量/测量锚点：仓内无对应常量，也非实测值） |
| **物理声卡输出缓冲** | 64 | **1.33 ms** | DAC 数字转模拟硬件流水线缓冲 |
| **系统驱动与总线余量** | - | **1.84 ms** | 操作系统底层音频管线与驱动调度冗余（⚠ 未钉住的预算分解数，仓内无对应常量/测量锚点） |
| **端到端回路总时延** | **-** | **5.50 ms** | **专业乐手即兴演奏与录音监听可接受标准** |

> **锚点说明**：上表是 48 kHz、64 帧输入/输出缓冲的**设计预算锚点**，不是现行产品默认值，也不得当作验收实测口径；总量 5.50ms 的代码锚点是 `TARGET_ROUNDTRIP_MS = 5.5`（`crates/yeban-engine/src/latency.rs` 的 64 帧换算判据），中间两行（1.00ms / 1.84ms）是无代码常量/实测锚点的预算分解，仅作设计目标。
>
> **现行缓冲口径（2026-12-17 按活尖端复核）**：
> - **工程块长**：`audio_config.block_size` 由 `BlockSize::ALL` 定义五档 `64/128/256/512/1024` 帧，默认 `256` 帧（`crates/yeban-model/src/project.rs`）。
> - **处理量子**：实时引擎内部处理粒度固定 `DEFAULT_BLOCK_FRAMES = 128` 帧（`crates/yeban-engine/src/block.rs`），用于弹道/平滑/PDC 量化，**不是**设备缓冲档位。
> - **设置/走带栏六档**：音频设置与走带栏溢出菜单提供 `64/128/256/512/1024/2048` 六档（`AUDIO_BUFFER_SIZE_OPTIONS`，`crates/yeban-app/src/settings.rs`）；2048 只属于全局设置覆盖，不进入工程 `BlockSize` 枚举，工程块长上限 1024。
> - **改档语义**：改选档位保存设置并异步重开设备；失败时回退设置、面板下标与读数三处并报错，设备不接受固定缓冲时按后端默认打开并显式提示，**不是即时热切换**（`crates/yeban-app/src/host/tracks_mixer.rs` 的 `apply_buffer_size` / 异步重开路径）。
> - **Windows WASAPI 例外**：自研 WASAPI 输出腿的流缓冲固定为 20 ms（`BUFFER_DURATION = 200_000`，`crates/yeban-engine/src/device/wasapi_output.rs`），不读取所选档位；六档改选在 Windows 上仅存设置并重开设备，状态行按后端默认显示。
> - 状态行毫秒数是“协商缓冲帧数 ÷ 采样率”的名义值，非实测往返延迟；用户侧完整口径见九语用户指南 ch11 与 `docs/ledger/audio-config-consistency-audit.md`。

### 3.6 节拍器链路：开关、快照、拍栅格与重音、音量、混音位置

- **开关（三入口＋程序面三入口）**：走带栏 `transport-metronome-button`（`crates/yeban-app/ui/transport_bar.slint`）、主菜单「节拍器开关 (Cmd/Ctrl+Alt+N)」（`crates/yeban-app/ui/app.slint` 菜单项）、快捷键 `Cmd/Ctrl+Alt+N`（`crates/yeban-app/src/input.rs` 的 `Action::ToggleMetronome` 键位绑定）都翻转工程字段 `transport.metronome_enabled`；命令面板 `transport-metronome`、TUI `:metronome [on|off|toggle]` 与 MCP `setTransportConfig` 的 `metronomeEnabled` 同样写入该字段。活工程有权威会话时 GUI 只提交 `Op::SetTransportConfig`（不停走带、不重载、不中断录音）；无权威会话时才走 `metronome.rs` 的 `set_enabled` 回退路径（停走带→重载→摆回原位，恢复漂移上限 `MAX_RESTORE_DRIFT_TICKS` = 16 tick，且录音中拨开关不自动续录）。
- **预备拍（count-in）**：`transport.count_in_bars` 合法域 0–2（默认 0；`demo_project` 不写 `transport`，规范样本 `filled_project` 预置 2 小节）；GUI 入口为走带栏溢出菜单行与 `Cmd/Ctrl+Alt+D`，TUI 用 `:count-in [0|1|2]`，MCP 用 `setTransportConfig.countInBars`。点击单位随拍号分母走（`ticks_per_beat = PPQ × 4 / 分母`），预备拍总声数 = 小节数 × 分子；TUI 起录只静默等待 count-in 帧数，不发声、不显示倒计时、不做输入延迟补偿。
- **快照**：`EngineSnapshot::from_project` 把 `transport.metronome_enabled` 投影成 `Option<MetronomePlan>`（`crates/yeban-engine/src/snapshot.rs` 的 `MetronomePlan::with_grid` 构造点）；`None` = 关（`metronome_enabled = false`，默认）⇒ 实时侧整段咔哒声代码跳过，输出逐位不变；`EngineHost::publish_metronome_override` 可强制一份节拍器计划（预备拍）。
- **拍栅格与重音**：`MetronomePlan::accent_at` 按拍号栅格给重音（`crates/yeban-engine/src/metronome.rs` 的 `accent_at`）：小节第一拍强拍、其余拍弱拍（`accent_gain`，`ticks_per_beat` / `beats_per_bar`，重音跟随拍号映射）；`render_quantum` 每量子按当前快照的计划渲染拍点，定位后由下一次 `render_quantum` 用当前计划重对齐，改速度不会让拍点跳一格。
- **音量**：`transport.metronome_volume`（`u8`，范围 0–100，默认 100 = `project.rs` 的 `METRONOME_VOLUME_MAX`；旧工程无此字段时读满音量）；快照里乘进 `MetronomePlan`（`with_volume(metronome_volume / 100.0)`），即线性倍率；UI 控件 `MetronomeVolumeControl`（`crates/yeban-app/ui/transport_bar.slint`）做 ±5 步进，宿主回调 `host.rs` 的 `on_set_metronome_volume` 再夹紧一次；音量只是文档字段，不换引擎、不停走带，发声交给 60 Hz 发布腿。
- **混音位置**：咔哒声在实时路径（`crates/yeban-engine/src/rt.rs`，`render_metronome_quantum`）里混入输出块，顺序在主总线插入链（EQ → 混响 → 卷积）之后、主总线推子与 `BusLimiter` 之前：不经过轨道通道条与母线插入链，但受主推子与峰值限制约束；关掉时整段跳过。

### 3.7 主总线设备链（Master Bus Insert Chain）

- **[ARCH-MASTER-CHAIN-001] 入口与投影**：设备机架（`crates/yeban-app/ui/console/device_rack.slint` 的「主总线设备链」属性段）第二段固定指向主总线，栏标题由投影给出（`crates/yeban-app/src/bridge.rs` 的 `master_device_track_label`：有主总线 ⇒ `主总线 {name} · 设备链`，无主总线 ⇒ 逐字原因）；插入/删除/旁通/移动/EQ 六条回调在 `crates/yeban-app/ui/console/device_rack.slint` 的 `master-device-*` 回调段，按钮文案 `装 EQ` 与 `装混响`（`device_rack.slint` 的 `master-device-insert-eq-button` / `master-device-insert-reverb-button`）。
- **可装的面**：只有 `BuiltinEffect::Eq` 与 `BuiltinEffect::Reverb` 有主总线入口（`bridge.rs` 的 `BuiltinEffect` 枚举里 `Compressor` 暂无对应回调）；两条腿共用唯一 Op 构造点 `bridge.rs` 的 `insert_device_op_on`，`slot_index = devices.len()` ⇒ **一律追加到链尾**；主语固定 `master_bus_track_id`（`bridge.rs` 的 `master_device_insert_ops`），⛔ 不复用 `device_rack_track`（那条规则排除主总线）。
- **不可用原因逐字**：无主总线 ⇒ `bridge.rs` 的 `MASTER_DEVICE_INSERT_NO_MASTER_REASON`（「工程没有主总线，无法给主总线装设备」），删除用另一串逐字原因 `MASTER_DEVICE_REMOVE_NO_MASTER_REASON`（「工程没有主总线，无法删除主总线上的设备」）；界面不出现"空栏 + 禁用按钮但不说为什么"。
- **链内顺序与渲染**：主总线链在实时路径上固定 `EQ → 混响 → 卷积`（`crates/yeban-engine/src/rt.rs` 的模块文档：`render_branch` 3a 步骤，汇流之后跑 `process_insert_chain`）。stage 15 起链**直接跑在 `L`/`R` 两条缓冲上**（`rt.rs` 的 `render_branch` stage 15），不再先下混成单声道再复制回两路（原判据 `master_insert.rs` M5 已随测试剪枝删除，现无对应判据，实现锚点为 `rt.rs` stage 15）；与离线/导出对齐的是"有/没有插入"与**链内顺序**（`rt.rs` 的模块文档「与导出的关系」一节），不是逐位一致。
- **均衡器（EQ）频段与参数登记**：通道与主总线 EQ 为六段参量塑形 EQ（`crates/yeban-dsp/src/shaping.rs` 的 `EqParams`）：低架（`low_gain`/`low_freq`，20–1000 Hz 缺省 200）、四个中频峰（`mid_*`/`mid2_*` 中心 20–16000 Hz 缺省 1000/3000、`Q` 0.3–6 缺省 0.9；`mid3_*`/`mid4_*` 中心 20–16000 Hz 缺省 500/5000、`Q` 0.3–12 缺省 1.2）、高架（`high_gain`/`high_freq`，1000–16000 Hz 缺省 4000）；各段增益钳 ±18 dB、0 dB 段为恒等变换。每段另有声场路由 `low_ms`…`high_ms`（0 Stereo 缺省 / 1 Mid / 2 Side，只作用于该段）。GUI 六段数值块载体为 `crates/yeban-app/src/bridge.rs` 的 `CHANNEL_EQ_BAND_PARAMS`（曲线拖动只写低架/中峰/高架三区），MCP 全参数面为 `crates/yeban-mcp/src/effect_params.rs` 的 `eq_*` 参数（含 `eq_mid3_*`/`eq_mid4_*`/`eq_*_ms`）；通道条低通斜率 `filter_slope`（别名 `lp_slope`）两档：12 = 二阶 Butterworth、24 = 四阶 Ladder（缺省，缺省值 24），输入 ≤18 归 12、>18 归 24；`resonance`/`drive` 仅 24 档生效；低切固定二阶 RBJ 12 dB/oct 无斜率参数；内置合成器的四极梯形低通是另一套。TUI 无 EQ 编辑面。
- **每量子恰好一次**：链只在主线那次 `render_branch`（`process_master_chain = true`）里跑；A/B 试听的第二分支传 `false`，否则混响尾巴会两倍速衰减（`rt.rs` 的模块文档「每量子恰好一次」一节）。
- **不下混（2026-12-06 订正，替代旧「声学代价」条目）**：stage 15 起，主总线挂着已武装器件（哪怕 `reverb_wet: 0`）**不再**把母线压成单声道——四级插入器件在同一器件内部带立体声入口，链直接跑在两条缓冲上，硬声相 `L ≠ R` 全程保留；原判据 `master_insert.rs` M5（`m5_an_armed_but_silent_master_device_keeps_the_stereo_bus`，已随测试剪枝删除，现无对应判据）曾断言 `!armed_lr_equal`，且湿声为 0 时输出与无设备**逐位相同**。旧口径（裁决 (甲) 的下混代价）已废除。

- **主总线增益（总线增益 / 主控推子）**：完整链为模型主轨 `volume_db`（`crates/yeban-model/src/project.rs` 的 `TrackV3`）→ 快照 `master_gain` 折算（`crates/yeban-engine/src/snapshot.rs` 的 `EngineSnapshot::from_parts`：主轨静音折 `0.0`，否则 `track_gain(volume_db)`）→ 实时平滑槽 `MASTER_GAIN_SLOT`（`crates/yeban-engine/src/param.rs`，`ParamTable::accept` 对非有限/负值响亮拒绝）→ `crates/yeban-engine/src/rt.rs` 的 `scale_bus` 施加到汇流缓冲。**双域**：GUI 主控推子量程 −60..+6 dB（`crates/yeban-app/src/bridge.rs` 的 `FADER_MIN_DB` / `FADER_MAX_DB`），模型/自动化域 −60..+24 dB（`crates/yeban-model/src/automation.rs` 的 `NOMINAL_GAIN_MIN_DB` / `NOMINAL_GAIN_MAX_DB`），量程不是域、域内超量程值经自动化/MCP 仍可达。**导出口径**：导出保留主总线增益（含自动化）但旁通主总线静音（`crates/yeban-app/src/export_wav.rs` 的 `unmute_master_for_export` 先清静音再渲染，`crates/yeban-app/src/render_core.rs` 的主轨输入级施加增益）；限制器在主总线推子/自动化之后、量化之前。

---

### 3.8 控制室监听链：A/B 总线与 DIM/MONO/SIDE

- **[ARCH-RT-006] 控制室监听是导出旁路，不是导出处理**：监听链只在 `EngineRuntime::process_quantum` 的声卡写出前生效；离线/无头渲染置 `monitor_bypass`，监听总线选择、trim、静音与 DIM/MONO/SIDE 全部跳过，导出文件逐位不受影响。
- **A/B 总线口径**：`MonitorBus::A`（main）是近场全频立体声，保持 T-FIX-191 的旧路径：静音写 0，trim `== 1.0` 一个样本都不碰，否则双声道各乘 trim；A 路不做任何下混。`MonitorBus::B`（alt）是“小振膜单声道参考”，每帧先写等幅下混 `m = (L + R) * 0.5`（不是等功率，不额外加 3 dB），再令 `L = R = m * gain`；B 路因此始终左右相等，静音仍全写 0。
- **处理顺序**：总线选择与总线级 trim/mute 先跑，B 路下混也在这一级完成；随后才跑全局 SIDE、MONO、DIM。顺序是契约：SIDE 先做差分、MONO 再做下混、DIM 最后乘标量；B 路已在总线级变为单声道，所以 SIDE 之后只剩零差分，MONO 不再改变它。
- **判据锚点**：原判据 `monitor_bus.rs` B1–B6（逐位钉住 A 路不变、B 路单声道、两路 gain 独立、B 静音/取消静音、绕过与默认 B 单声道）已随测试剪枝删除，现无对应判据；实现锚点为 `crates/yeban-engine/src/mixer.rs` 的 `apply_monitor_bus`。

## 4. 离线/无头渲染管线与声学自愈 (Rayon & De-clicking)

### 4.1 多核并行离线母带渲染器 (`crates/yeban-render`)
- **Rayon 工作窃取拓扑**：系统基于 `RoutingGraph` 的无环有向图拓扑排序，按音轨依赖层级生成并行工作单元，由 Rayon 线程池多核并行渲染各轨乐器合成器、插件效果链及侧链调制；并行粒度按层内节点数决定——只要某一层内节点数大于 1（且线程数大于 1）就走并行路径（`crates/yeban-render/src/render.rs:1999-2007` 的 `has_parallel_layer`），32 轨只是基准工程的规模，不是并行阈值；
- **[ARCH-DET-002] 串行归约确定性铁律 (Serial Reduction)** ：在汇聚到父总线及 Master 母带总线时，所有并行音频缓冲区的加法求和严格按照音轨排序键（基于 `EntityId` 的确定性字典序）执行单线程固定顺序串行累加。此举彻底消除了并行多线程由于浮点加法非结合律 `(a + b) + c != a + (b + c)` 带来的最低有效位（LSB）随机漂移；
- **[ARCH-DSP-001] 纯 Rust 声学自愈与去爆音 (De-clicking)** ：
  - **语音偷取 (Voice Stealing) 与切音平滑**：当合成器复音数超限触发语音偷取或音符急停时，分配器对被偷取声部强制施加 3ms 指数淡出（与 §3.2 ARCH-RT-004 一致；`steal_fade_frames_for(48_000) = 144` 帧），消除波形瞬断引起的直流阶跃与爆音；
  - **参数自动化平滑滤波**：所有瞬变自动化事件经过单极点低通滤波（$y[n] = (1 - \alpha) x[n] + \alpha y[n-1]$，时间常数 $\tau \approx 5\text{ms}$），根除阶跃断崖引起的咔嗒杂音；
  - **A/B 试听交叉淡化**：30ms 等功率淡入淡出（Equal-Power Crossfade: $\cos / \sin$ 曲线），自动对齐至下一拍边界，至少提前一个 preroll（2048 采样点预滚缓冲，覆盖 30 ms 淡化；`crates/yeban-engine/src/mixer.rs:638-700` 的 `crossfade_gains` 与 `audition_preroll_frames`）。

### 4.2 性能基准达标指标
- **基准渲染速度目标**：32 轨基准合成参考工程 A 在基准硬件（Apple M2 Pro 12-core / AMD Ryzen 7 7840HS 8-core/16-thread）上的离线母带渲染导出速度目标为 **≥ 100× 真实时间**（30 秒音频 ≤ 0.3 秒完成）；首个读数（托管 runner，run 37228045430：单线程 106.3×、Rayon 自动 135.9×）只算数量级证据，不算达标（`docs/DEVELOPMENT_LEDGER.md:871`）；参考硬件复跑已在第 104 轮完成（MacBook Pro M2 Max：单线程 231.6×、Rayon 自动 102.0×，in target），`BASELINE-001` 在 `docs/ledger/gate-status.md:38` 记为已接线；达标口径须写明线程模式（第 110 轮 32 轨 auto 曾实测 89.7× 低于门限，第 122 轮 auto 默认改为 1 线程后复测 234.8×/267.7×，均高于门限）。
- **CI 性能回归门禁（2026-12-06 订正）**：`bench` 门禁**目前没有任何 `criterion` 基准**，只验证 bench 目标可编译、给出数量级测量（`.github/workflows/gates-manual.yml:278`）；`iai-callgrind` 只有依赖与工具链层面的接入，**不存在 5% 衰减阈值，也没有阻断合并的逻辑**；DSP 微基准已落地在 `crates/yeban-dsp/benches/dsp_hotpaths.rs`（`criterion_group!`），但 CI 仍仅做编译与数量级采样，无 5% 阻断阈值。
> 旧表述「离线渲染性能衰减超过 5% 即阻断 CI 合并」已删除。

---

## 5. 声学确定性契约与全格式持久化 (.yeban, RF64, MIDI)

### 5.1 全平台声学确定性分级契约 (Determinism Contract L1 / L2)

- **[ARCH-DET-001] 分级声学确定性契约与非确定性排除项**：
  夜半 (Yeban) 摒弃不严谨的"绝对跨架构 100% Bit-Exact"口号，确立分级声学确定性工程契约：

  - **L1 级确定性（同平台同编译器位级一致，Bit-Exact）** ：
    - 条件：相同操作系统与 CPU 架构、锁定 Rust 编译器版本、固定基准指令集（如 `target-cpu=x86-64-v3` 或 Apple Silicon）、统一启用纯 Rust `libm` 数学库、禁用编译器硬件 FMA 融合乘加展开（`-C target-feature=-fma` 或显式严格算子顺序）、固定统一处理块大小（128 采样点）、使用固定种子 PRNG（实际为 `yeban_dsp::noise::Rng` 的 xorshift32；根 `Cargo.toml:55` 已注明 `rand_xoshiro` 没有任何成员引用）；
    - 保证：离线母带渲染器与实时录音渲染达成立体声 24-bit / 32-bit Float PCM 样本 **100.000% 位级哈希全同 (Bit-Exact)** ，杜绝任何偶发随机性。
  - **L2 级确定性（跨平台/跨 CPU 架构确定性）** ：
    - 条件：x86_64 与 AArch64 跨架构场景下；
    - 保证：因不同芯片微架构的底层 SIMD 矢量化实现微弱差异，系统保证峰值样本绝对误差阈值 $\max(|s_1[n] - s_2[n]|) < 1.0 \times 10^{-6}$（相当于低于 -120 dBFS），人耳与频谱仪完全不可闻；
    - **强制执行**：跨平台 CI runner（x86_64 + AArch64）必须对基准工程执行自动化对账（automated reconciliation），计算最大绝对样本差分并断言 < 1e-6，任一对账失败即阻断 CI 合并。
  - **确定性显式排除项 (Non-Deterministic Exclusions)** ：
    下列情况显式排除在确定性保证之外：
    1. 启用模拟硬件非线性漂移与热噪声模拟算法（Analog Drift / Tape Hiss）；
    2. 使用内部未固定 PRNG 种子的第三方专有 CLAP/VST3 效果器或乐器；
    3. 人性化颤音抖动（Humanize Jitter）在未锁定固定种子的情况。
    当工程包含上述非确定性源时，**未实现**：仓库内无 `DeterminismStatus` / `DegradedToL2` / `NonDeterministic` 的代码实现（全仓检索仅本文一处命中），工程元数据与 UI 状态栏目前不显示该状态；上述三类非确定性源仅作为排除项登记，不触发任何状态显示。

### 5.2 广播级 RF64 / BW64 自研写入器

- **[ARCH-FMT-001] 广播级音频容器导出**：
  - 原生支持 EBU Tech 3306 / ITU-R BS.2088 规范的 RF64 / BW64 格式，突破传统标准 RIFF WAV 的 4GB 文件体积极限，无惧数十轨长时录音母带；
  - 广播级 `bext` (Broadcast Extension) 元数据块**只在 MCP Pcm24 母带导出时写入**
    （`yeban_render_master` 的 `wav` / `rf64` / `bw64` 格式，24-bit 整数 PCM 入口）：
    录制起始时间码取工程创建时间，工程 ULID 写进 `OriginatorReference`，coding history
    记采样率与位深；EBU R128 响度五字段（节目响度、响度范围、最大真峰值、最大瞬时与
    短时响度）不填实测值，恒写 `UNKNOWN` 哨兵（`i16::MIN`）。GUI 的 WAV / BW64 导出、
    MCP Float32（分轨口径）与 SFZ 渲染 WAV 都不写 `bext`（写进 WAV 文件的元数据，
    不是外部同步源；`TimeReference` 恒为 0，图形界面 BW64 的 bext 参数显式为空，
    字段表见九语用户手册导出章 BEXT 小节）；
  - 内置高质量 TPDF（Triangular Probability Density Function）高精抖动算法，在将 32-bit Float 降位深为 24-bit / 16-bit 整数导出时，消除量化非线性截断失真。
- **[ARCH-FMT-003] 五容器导出格式面（WAV / BW64 / FLAC / MP3 / OGG）**：
  - GUI 导出对话框五个显式格式按钮与五容器一一对应，输出后缀必须与按钮一致、不一致在
    写入任何字节前响亮拒绝；CLI 无容器开关、由输出后缀预设容器，同一一致性判定。
    可写后缀六种（`wav` / `wave` / `bw64` / `flac` / `mp3` / `ogg`）；`rf64` 只过
    文件名后缀门、GUI 与 CLI 无可选 RF64 容器必拒，RF64 头只由普通 WAV 超 4 GiB
    自动升级或 MCP 的 `rf64` 格式产生。MCP `yeban_render_master` 的 `format` 白名单
    六种（`wav` / `rf64` / `bw64` / `mp3` / `ogg` / `flac`）。
  - 位深面：WAV / BW64 接受 16 / 24-bit 整数与 32-bit float；FLAC 只写 16 / 24-bit，
    `32f` 配 FLAC 响亮拒绝、绝不静默降位深；MP3 / OGG 是有损编码、无位深语义，
    回执位深报编码器输入精度 32。MCP 母带恒 Pcm24（`flac` 即 24 位），分轨恒 32f。
  - 抖动面：WAV / BW64 的 16 / 24-bit 整数量化走平直 TPDF 抖动，FLAC 24-bit 同样平直 TPDF，
    FLAC 16-bit 另加一阶感知噪声整形（FLAC 用确定性种子、纯静音直通保留 CONSTANT 子帧）；
    仅 FLAC 16 位与母带 16 位量化路径有整形，GUI/CLI 的 WAV/BW64 两档均平直；
    32f 原样透传不抖动；有损编码不量化、不抖动。
  - 有损固定参数不可调：MP3 为 MPEG-1/2 Layer III CBR 192 kbps，只接受 MPEG 的九种
    采样率（8/11.025/12/16/22.05/24/32/44.1/48 kHz）、不重采样；OGG 为 Vorbis
    quality 4.0。两者均无 VBR 选项，MP3 不带 ID3 标签、OGG 评论为空、FLAC 不带
    Vorbis comment 与 PICTURE 块。

### 5.3 标准 `.yeban` 归档容器与安全性防护

- **[ARCH-SEC-003] 标准 ZIP 容器存储与解包安全防护**：
  - 标准 ZIP 容器存储 `project.json`（BTreeMap 保证键排序字典序确定）、`history.dag`（版本提交树）、`assets/{sha256}`（CAS 资产池），以及可选的 `proposals.json`（提案）与 `presets/user/<ulid>.json`（用户预设）；
  - **Zip-Slip 路径遍历防御 (MUST)** ：解包与导入 `.yeban` 归档时，必须对每个 Zip 内部条目的名字做**纯函数** `normalize_entry_name` 规范化检查（不读文件系统、不走 `canonicalize()`），拒绝 `..` 段、绝对路径/盘符、`\\`、`:`、NUL 与控制字符、空段、尾随点/空格、Windows 设备名、目录条目、符号链接条目与非 ASCII 名字，并对大小写折叠后的重名直接拒绝，杜绝路径穿越任意文件覆盖漏洞；
  - **解压炸弹防御 (Decompression Bomb, MUST)** ：限制单个解压条目体积上限（默认 256 MiB，`DEFAULT_MAX_ENTRY_BYTES`），全归档总解压体积上限（默认 1 GiB，`DEFAULT_MAX_TOTAL_BYTES`，写侧同款预检，超限报 `ArchiveTooLarge`），同时限制整体压缩膨胀比率上限（最大不超过 100:1，仅读侧）与条目数上限（默认 4096），超限立即拒绝解包并报错，防范恶意归档造成的 DoS 内存耗尽攻击；
  - **限额口径（T-FIX-2020132，审计 R1913-1）**：`ContainerLimits::default()` 实测为单条目 256 MiB、总量 1 GiB、膨胀比 100:1（仅读侧）、条目数 4096；写侧 `check_container_limits` 同查条目数 / 单条 / 总量三项，任一超限拒存（总量超 1 GiB 报 `ArchiveTooLarge`）。MCP 打开文件上限约 1 GiB + 头余额（`max_container_file_bytes`），应用打开文件上限 4 GiB（`MAX_PROJECT_FILE_BYTES`）；不得把 2 GB/8 GB/4 GiB 混作默认读侧限额。
  - **条目闭集与前向兼容（同审计）**：容器条目是闭集，未知条目整包拒绝 `UnexpectedContainerEntry`，缺失必需段报 `MissingProjectJson` / `MissingHistoryDag`；与顶层未知字段保留不对称，理由是容器层安全与逐字节可复现，未知可选段可能携带可执行语义，故不放宽；若需新增可选段必须升格式版本并在此登记。
- **[ARCH-SEC-004] 原子落盘与崩溃安全保存策略 (Atomic Temp-File Replace)** ：
  保存工程时，严禁直接原地覆盖原工程文件。强制遵循三阶段安全写入协议：
  1. 完整 ZIP 容器与资产首先写入同目录临时文件（`<目标文件名>.tmp-{ulid}`）；
  2. 针对临时文件执行操作系统级物理刷盘（`File::sync_all()` / `fsync`），确保数据真正写入非易失介质；
  3. 执行操作系统级原子重命名替换（`std::fs::rename`：Unix 走 `rename(2)` 覆盖已存在目标，Windows 由标准库映射到 `MoveFileEx(MOVEFILE_REPLACE_EXISTING)`），确保即便在写入瞬间断电，旧工程文件依然 100% 完整可用。

- **[ARCH-SEC-005] 另存为落点切换与无 save-a-copy**：
  - GUI 另存为（`on_save_project_as`，`crates/yeban-app/src/host/project_io.rs`）、MCP `yeban_save_project` 的 `path` 实参（`plan_save`，`crates/yeban-mcp/src/domain/mod.rs`）、TUI `:w <path>`（`App::save_to`，`crates/yeban-tui/src/app.rs`）三面同口径：另存成功后会话落点切换到新文件，后续保存写新文件而非原文件。**不存在 save-a-copy**（写一份副本、继续在原文件上编辑）；备份须复制文件，或用 CLI `--save-as`。
  - CLI `--save-as <path>` 是批处理落盘，写副本文件且不切换任何会话，是唯一的真副本路径，与界面另存为的区别正在于此。
  - MCP 另存目标已存在时以 CONFLICT 响亮拒绝、绝不覆盖；GUI 录音中保存与另存为均拒绝（`refuse_save_while_recording`），TUI 同口径（`guard_recording`）；未显式重命名过的工程另存到新落点时标题同步为新文件 stem，显式标题不覆盖。
  - 另存为模板只写用户模板库，不切换当前工程的保存落点。

- **[ARCH-TPL-001] 工程模板体系（工厂模板 / 我的模板 / 启动分类 / 扫描预检 / 快照自包含）**：
  - 工厂模板随应用分发：`assets/templates/manifest.json` 登记 7 份 `.yeban` 工厂模板及九语 `name_i18n`，根目录只读；用户模板写入平台用户模板库（「我的模板」），根目录经 `validate_user_template_root` / `ensure_user_template_root` 校验（必须绝对路径、位于用户主目录下且物理落点不落入只读工厂根）。改名与删除仅允许用户模板（`resolve_user_template_path` / `rename_user_template` / `delete_user_template`），工厂模板只读拒绝。
  - 扫描与预检：`crates/yeban-app/src/templates.rs` 的 `list_templates_in` 只遍历 `<曲风>/<子曲风>/<名>.yeban` 三级，符号链接、错误扩展名与非 UTF-8 名称不进列表，非法条目以诊断行上报；`inspect_template_container` 对每个模板做容器预检，失败条目保留在列表并标 `enabled=false` 与 `invalid_reason`；扫描在独立线程执行，`spawn_template_scan_with` 将线程崩溃隔离为一条诊断，`build_chooser_rows_matching` 生成选择器行。
  - 启动分类与选择器：启动选择器按「工程模板 / 我的模板」分类列出模板（`startup_chooser.rs` 的 `gather` / `template_rows_matching_with_diagnostics`，UI 在 `ui/dialogs/startup_chooser.slint`）；文件菜单入口打开 `ui/dialogs/template_chooser.slint`，另存对话框为 `ui/dialogs/save_as_template.slint`；宿主接线集中在 `crates/yeban-app/src/host/project_io.rs` 的 `wire_project_templates`（`on_new_from_template` / `on_template_selected` / `on_save_as_template` / `on_confirm_template_overwrite` / `on_template_manage_delete` / `on_template_manage_rename`）。TUI 对应命令为 `:template` / `:new [模板]` / `:save-as-template[!]`（`crates/yeban-tui/src/app.rs` 的 `template_list_lines` / `open_template` / `save_as_template`）。
  - 快照自包含与另存覆盖：`template_snapshot` 清空撤销历史、剥离未合并提案、只保留当前工程引用的资产条目，并将被引用的 `user:` 预制以自包含副本内嵌进模板（缺失/损坏/超限拒绝写出）；`save_template_archive` 在目标已存在且 `overwrite=false` 时先返回 `SaveTemplateError::Exists` 不写盘，覆盖必须由调用方显式传入 `overwrite=true` 并经界面二次确认；另存为模板只写用户模板库，不切换当前工程保存落点（与 `ARCH-SEC-005` 一致）。


- **[ARCH-PRESET-001] 原生预制管理面与负边界**：
  - 四件事四方齐全：列出、应用、另存、旁通在 GUI 面板（`crates/yeban-app/src/host/exports_library.rs` 的 `wire_preset_library`）、MCP（`yeban_list_presets` / `yeban_apply_preset` / `yeban_save_preset` / `yeban_preset_bypass`，`crates/yeban-mcp/src/tools.rs:65`）与 TUI（`:preset list|apply|save|bypass`，`crates/yeban-tui/src/app.rs:8285`）三面同走 `crates/yeban-mcp/src/domain/preset.rs` 的 `list_presets_json` / `build_apply_ops` / `build_save_preset` / `build_bypass_ops` 一份构造，不各写一份。
  - 另存作用域三方分叉如实登记：面板按轨内容定（有设备或无采样器存 `track`，否则 `instrument`），MCP 缺省 `instrument`，TUI 恒为 `track`（`crates/yeban-tui/src/app.rs:3456`）。
  - 重命名与删除是 GUI 独占：面板行内改名与行尾移除（`exports_library.rs:3481` / `:3391`，领域构造 `rename_user_preset` / `delete_user_preset` 在 `crates/yeban-mcp/src/domain/preset.rs:2705` / `:2683`），MCP 无对应工具、TUI `:preset` 无对应子命令，此负边界在台账单列两行登记，不假装四方齐全。
  - 应用口径：`macros` 类整组重绑定后以 `Op::SetTrackMacros` 整体替换轨宏，空宏预制清掉已有宏、映射槽越界整次应用响亮失败，不存在跳过宏计数；回执只追加跳过发送。样本库缺失时 `list_presets_json` 只移除带非空 `instrumentSfz` 的采样型工厂行，零下载工厂预制保留在列。

### 5.4 实验性 Ableton Live Set (`.als`) 导出 (`experimental-als-export`)

- **[ARCH-FMT-002] 实验性 DAW 互操作导出**：
  - 标记为实验性特性，基于 `flate2` 直接生成 Gzip 压缩的 XML 工程结构，产出 **Ableton 风格**的 LiveSet XML；**不声称可被 Ableton Live 11/12 直接打开**（仓库内没有参考 `.als`，元素词汇表与参数曲线均未对账）；
  - **映射损失对照表 (Mapping Loss Table)** ：
    | 夜半 (Yeban) 实体 | Ableton Live 映射目标 | 转换行为与保真度 | 降级与兜底策略 |
    | :--- | :--- | :--- | :--- |
    | **MIDI 轨 / 音符** | `MidiTrack` / `Clip` / `Notes` | `Time` / `Duration` / `Velocity` 无损；`probability` / `ratchet` / `micro_timing_ticks` / `slide` / `pitch_bend_curve` / `syllable` / `phonemes` **未映射** | 未映射属性丢弃，逐条写 `yeban-loss` 注释 |
    | **通道条音量** | `MixerDevice` / `Volume` / `Manual` | 写入 `db_to_linear` 线性幅度；**非等价**（Live 的归一化曲线不在仓库内，未对账） | 损失表逐条登记 |
    | **通道条声像** | `MixerDevice` / `Pan` / `Manual` | -1.0..=1.0，**无损** | — |
    | **通道条静音** | `MixerDevice` / `Speaker` / `Manual` | `!mute` = 轨道激活，**无损** | — |
    | **通道条独奏 / 独奏安全** | — | **未映射**（Live 的 Solo 元素形状未核实；`solo_safe` 无对应开关） | 丢弃并逐条登记 |
    | **音频剪辑 (Audio Clip)** | `AudioTrack` / `AudioClip` | 相对路径 `assets/{sha256}` 引用；**资产不打包** | 损失表登记；调用方自行打包资产 |
    | **夜半原生内建合成器 (SubSynth 等)** | 暂无等价内置乐器 | 无法直接等价映射；**只写 `bounced_to_audio` 标记，不渲染音频** | CLI 调用方另行完成烘焙；GUI 导出暂不烘焙，损失表记 `false` + “未烘焙” |
    | **任意拓扑侧链与复杂路由图** | 直达主总线的直线立体声输出 | 直达且无增益的边**无损**；发送 / 侧链 / 带增益 / 非直达边**未映射** | 降级为主立体声，损失表登记 |

### 5.5 标准 MIDI 0/1 导出
- 基于 `midly` 库实现零堆分配的高速 SMF 序列化导出，支持 Tempo Map 拍速标记、拍号变更与多通道独立分轨导出。

### 5.6 专有格式清理与开源透明
- 明确清理并移除 NKI、EXS24、RVC 等封闭专有私有格式直接解析器，采样资产严格基于公开 SFZ v2 规范与开放标准 PCM WAV/FLAC 资源，确保全链条开源合规与格式透明。

### 5.7 导出预设与批量导出（CLI 一次性路径）

- **[ARCH-FMT-004] 导出预设只存在于 CLI / MCP 口径**：
  - 导出预设由 `--export-wav` 的三个修饰开关组成：`--loudness-target <lufs>`（$-70$ 到 $0$，偏离超过 $0.5$ LU 响亮失败、不写盘）、`--true-peak-ceiling <dbtp>`（必须 $\le 0$，上限赢时减小增益、不抬响度）、`--mastering-clipper <spec>`（`driveDb` 0--24 / `ceilingDb` $-6$--0 / `kneeDb` 0--6 / `mix` 0--1 / `oversample` 1|2|4|8；必须与 `--loudness-target` 同给，`mix<1` 时可声称的响度受 `reachableIntegratedLufs` 约束）。
  - MCP 口径由 `yeban_render_master`（MCP-TOOL-008，`crates/yeban-mcp/src/tools.rs:1687`）承载：同一渲染路径接受 `targetLufs` / `masteringClipper` 参数（缺省均为 `null`，唯一会改增益的是显式 `targetLufs`），响应带 `data.truePeakDbtp` 等实测读数。
  - **GUI 无导出预设管理器**：界面里的「文件 $\to$ 原生预设库...」（`crates/yeban-app/ui/dialogs/preset_library.slint`）只管音色与效果预制，不含导出预设；导出预设不进界面状态、不落盘复用。这是有意的单出口设计，不是待补的 UI 缺口。
- **[ARCH-FMT-005] 批量导出是一次性批处理，不是排队任务**：
  - 一次调用可给多个动作开关（`--export-wav` / `--export-midi` / `--export-stems` 等），由 `cli::run_batch` 顺序执行、逐份打印报告行、跑完退出，不起 GUI、不建 Slint 对象（`crates/yeban-app/src/cli.rs` 的 `run_batch`）。
  - 输出落点冲突在**参数校验阶段**拒绝：`--export-wav` 与其它输出共用同一落点、`--export-midi` 与 `--save-as` 同路径，均按用法错误处理（`ExportWavOutputSamePath`、`ExportMidiSaveAsSamePath`），因为批处理顺序是「先 MIDI、后保存工程」，同路径会让后者覆盖前者。
  - 每个输出只写自己的路径，未写的输出必须显式报告，不得静默跳过。

### 5.8 MusicXML 谱面交换面（导入/导出共享映射）

- 谱面交换面在 `crates/yeban-midi`：导入 `musicxml.rs`（`parse_musicxml` /
  `parse_musicxml_with_report` 手写 pull parser，`score_to_parsed_midi`
  共享映射到内部音符模型）、导出 `musicxml_export.rs`
  （`project_to_export_score` / `export_musicxml`）。本应用没有内建五线谱
  视图，谱面只经 MusicXML 与外部制谱软件交换，工程不保存版式信息。
- 入口面不对称是有意设计：导入有文件菜单「导入 MusicXML 文件...」
  （`crates/yeban-app/ui/app.slint` 菜单项 →
  `command-execute("import-musicxml")`，宿主分发
  `crates/yeban-app/src/host/aether_help.rs::dispatch_aether_command`）、
  CLI `--import-musicxml` 与 MCP `yeban_import_musicxml` 三面；导出无 GUI
  入口（D47 离线语义），只有 CLI `--export-musicxml` 与 MCP
  `yeban_export_musicxml`。`.mxl` 只进不出：导入按扩展名选 zip 容器解析，
  导出恒写 `.musicxml` 文本。

---

## 6. 编曲时光机、领域操作日志与版本图谱架构 (Ops Log, Commit DAG & Musical PR)

### 6.1 操作来源与完整领域操作日志 (`OpOrigin` & `Op`)

- **[ARCH-OPS-001] 强类型可逆领域操作日志**：
  所有改变工程文档的动作均被捕获为不可变、强类型、自包含逆操作的 `StampedOp`。`OpOrigin` 严格排除实时 DSP 播放事件（如自动化播放属于瞬态渲染流，绝非持久化 Op），确保数据模型仅受版本化领域操作驱动。

```rust
// crates/yeban-model/src/ops.rs

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum OpOrigin {
    UserUi,
    MidiInput,
    McpProposal { proposal_id: EntityId, agent_name: String },
    McpEdit { agent_name: String }, // MCP 代理直接编辑活跃工程（不创建提案）
    UndoRedo,
    AutomationRecord,
    Import,
    Migration,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StampedOp {
    pub origin: OpOrigin,
    pub timestamp: u64,
    pub op: Op,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Op {
    // 1. 音符级操作
    AddNote { track_id: EntityId, clip_id: EntityId, note: MidiNote },
    DeleteNote { track_id: EntityId, clip_id: EntityId, note_id: EntityId, previous_note: MidiNote },
    MoveNote { track_id: EntityId, clip_id: EntityId, note_id: EntityId, delta_tick: i64, delta_pitch: i8 },
    ModifyNoteVelocity { track_id: EntityId, clip_id: EntityId, note_id: EntityId, old_vel: u8, new_vel: u8 },
    
    // 2. 片段与音轨级操作
    AddClipPlacement { track_id: EntityId, placement: ClipPlacement },
    RemoveClipPlacement { track_id: EntityId, placement_id: EntityId, previous_placement: ClipPlacement },
    MoveClipPlacement { track_id: EntityId, placement_id: EntityId, old_start_tick: u64, new_start_tick: u64 },
    AddTrack { track: TrackV3 },
    RemoveTrack { track_id: EntityId, previous_track: TrackV3 },
    
    // 3. 路由图操作 (唯一声学真理源)
    ConnectRouting { edge: RoutingEdge },
    DisconnectRouting { edge_id: EntityId, previous_edge: RoutingEdge },
    SetRoutingGain { edge_id: EntityId, old_gain_db: Option<f32>, new_gain_db: Option<f32> },

    // 4. 设备链与宏参数操作
    InsertDevice { track_id: EntityId, slot_index: usize, device: DeviceDefinition },
    RemoveDevice { track_id: EntityId, slot_index: usize, previous_device: DeviceDefinition },
    MoveDevice { track_id: EntityId, from_slot: usize, to_slot: usize },
    SetDeviceBypassed { track_id: EntityId, device_id: EntityId, old_bypassed: bool, new_bypassed: bool },
    SetParam { target: AutomationTarget, old_val: f32, new_val: f32 },
    SetMacro { track_id: EntityId, macro_index: usize, old_val: f32, new_val: f32 },

    // 5. 自动化与曲式操作
    SetAutomationPoint { target: AutomationTarget, point_id: EntityId, old_point: Option<AutomationPoint>, new_point: AutomationPoint },
    RemoveAutomationPoint { target: AutomationTarget, point_id: EntityId, previous_point: AutomationPoint },
    SetSection { section_id: EntityId, old_section: Option<SectionV3>, new_section: SectionV3 },
    SetScene { scene_id: EntityId, old_scene: Option<SceneV3>, new_scene: SceneV3 },

    // 6. 原子批处理
    Batch { ops: Vec<Op>, description: String },
}
```

> ⚠ 上面代码块是**节选**（只示 23 个常用变体）；活尖端全量为 **82 个变体**（`crates/yeban-model/src/ops.rs:162`），契约 `schemas/ops.schema.json` 的 `properties.op.oneOf` 为 **82 个分支、82 个唯一名**（2026-12-07 实测，基线 `b5411f52`，无重复）。

**力度编辑面（velocity editing surface）**：钢琴卷帘底部力度泳道以竖条表示每个音符的
`MidiNote.velocity`（0..=127，缺省 `music.rs::DEFAULT_VELOCITY = 100`）。拖动一根力度柱时，
若当前有多个选中音符，则对所有选中音符一并写出 `Op::ModifyNoteVelocity`（一步撤销），
卷帘实时预览柱高；双击柱恢复缺省 100；新画音符初始化为 100；数值输入框可写入精确值。
所有写入均经 `Op::ModifyNoteVelocity`，不绕过工程模型与撤销栈。

### 6.2 版本提交与 DAG 图谱 (`Commit`)

- **[ARCH-OPS-002] 提交图谱与非线性历史分叉**：

```rust
// crates/yeban-model/src/commit.rs

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Commit {
    pub id: EntityId,
    pub parents: Vec<EntityId>,
    pub branch_id: String,
    pub author: String,
    pub message: String,
    pub created_at: u64,
    pub rng_seed: u64,
    pub ops: Vec<StampedOp>,
    pub snapshot_ref: Option<ContentHash>, // 每 256 次提交的快照点占位引用；没有载荷，深撤销仍重放 ops
}
```

- **匿名分支分叉机制**：制作人按 `Cmd+Z` 回退数步后执行新编辑，系统自动从回退点长出匿名历史分支（Fork），被撤销的操作在 **1,024 个提交上限内**保全；超限后 `prune_to_limit` 会裁剪最老提交（含孤岛分支），并非永久保全（T-AUDIT-20261204-010 复核）。上限是**软上限**：分支头本身与被多个分支头共同钉住的共享祖先永不裁剪，新提交在登记为分支头之后才参与裁剪判定、永不被裁出悬空头；受保护提交数本身超过上限时提交总数如实超过上限，不为凑数裁掉受保护提交（T-FIX-2020093）；
- **单步可逆性**：每个 `Op` 自带反向逻辑，单步撤销耗时 ≤ 0.2ms；
- **宏观 AI 提案一键撤销**：批准 AI 生成的全曲提案后，合并动作封装为单一原子 `Op::Batch`，按一次 `Cmd+Z` 整套 AI 变更瞬间回退。

### 6.3 撤销语义状态转换表 (Undo Semantics State Table)

| 当前交互上下文 | 用户动作 | 状态机响应行为 | 撤销树内部拓扑演进 |
| :--- | :--- | :--- | :--- |
| **主分支连续编辑** | `Cmd+Z` (Undo) | 执行当前指针处 `Op` 的逆操作，还原界面与模型 | 撤销栈指针减 1，历史记录保留 |
| **已回退数步状态** | 用户输入新编辑 | 自动切断前向重做链，生成匿名分支 (Fork) | 从当前指针派生新 Branch，原分叉在默认 1024 提交上限内保全，超限时最老提交可能被裁剪 |
| **跨 Commit 边界** | 连续 `Cmd+Z` 跨过快照 | 跨越上一个 Commit，继续逆向重放上一 Commit 的 ops | 跨 Commit 树级溯源；在默认 1024 提交上限内逆向重放 ops，超出上限时裁剪最老且未被分支头钉住的提交，诊断读数 `history_pruned_total` 如实报数 |
| **已接受 AI 提案** | 立即按 `Cmd+Z` | 执行 `Op::Batch` 的反向操作集合 | 整体提案原子回滚至合并前状态，提案分支保留供再次比对 |

---

## 7. Yeban Intent API v2 意图协议与双 MCP 协同体系

### 7.1 双 MCP 进程拓扑与网络安全规范 (Live Session Attach vs Headless CLI)

- **[ARCH-SEC-002] MCP 安全默认与六级权限分层 (Strict Safe-by-Default)** ：
  夜半 (Yeban) 将 `yeban-mcp` 设计为兼具库与独立可执行文件的双形态架构，并实施严格的默认安全基线：

1. **形态 A：运行态会话挂载 (In-Process Live Attach, yeban-app 内嵌)** ：
   - `yeban-app` (Slint GUI 桌面进程) 启动时，可通过 `--enable-mcp-http` 参数显式激活内嵌 `yeban-mcp` 模块；**生产发布二进制中网络监听服务默认禁用 (OFF by default)** ；
   - 暴露 **Streamable HTTP JSON-RPC** 传输通道，**强制且仅绑定** 本地环回地址 `127.0.0.1`，端口采用系统动态分配（Port 0）或用户显式配置，**绝对禁止监听 0.0.0.0**；
   - **会话 Bearer Token 强鉴权**：启动时生成 256-bit 高熵随机 Token 写入 `~/.yeban/session.token`（文件权限锁定为 POSIX `0600` / Windows ACL 仅限当前用户），所有外部请求必须携带 `Authorization: Bearer <TOKEN>`；
   - **六级权限作用域划分 (RBAC Scopes)** ：
     - `ui:read`：只读审查控件树几何尺寸与文本；
     - `ui:screenshot`：读取离屏光栅化 Framebuffer PNG 截图；
     - `ui:inject`：模拟键盘鼠标事件注入（仅在测试模式激活，生产环境硬编码封禁）；
     - `app:save`：触发工程落盘；
     - `app:reload-engine`：触发引擎快照重新加载；
     - `app:admin`：全量乐理意图操作、音符增删、分支合并与离线母带渲染。
   - AI Agent 连接该接口后，直接向应用内部的 `yeban-model` Actor 发送意图命令，触发实时原子更新，并通过内存直连通知 Slint UI 触发局部脏矩形重绘，实现真正的"AI 边改、制作人边看、声卡边响"的实时人机协同。
2. **形态 B：无头批处理与 CI 离线模式 (Standalone Headless CLI, yeban-mcp 二进制)** ：
   - 编译为原生纯 Rust 独立命令行工具 `yeban-mcp`，基于标准输入输出 (stdio) 交互；
   - 适用于无 GUI 环境的批量转码、算法编曲流水线与 CI/CD 自动化母带渲染；
   - 运行时独占打开 `.yeban` 工程文件，利用多核 Rayon 极速渲染后退出。
3. **并发排他文件锁 (`.yeban.lock`)** ：
   - 无论形态 A 还是形态 B，均严格依托 [ARCH-SEC-001] OS 建议锁与原子创建防止并发写入破坏。

### 7.2 完整意图工具集规范 (yeban-mcp 核心工具)

所有意图工具对应 JSON Schema 统一定义于 `schemas/mcp-tools.schema.json`。绝大多数工具声明 `dryRun: bool`（只读模拟校验）与 `idempotencyKey: String`（幂等重放校验），但**不是一律**：`DocumentedToolArguments` 分支下 `yeban_propose_section`、`yeban_edit_notes`、`yeban_render_master` 三者两者皆无（`RegisteredToolArguments` 枚举共 62 个，`tools.rs` 的 `TOOL_COUNT = 62`；除三者外其余 59 个不在 `DocumentedToolArguments/$defs` 中）；实现侧的 `RegisteredToolArguments` 为这三个工具也给了两字段，调用方以 schema 声明为准，⛔ 不假定一定可用。三个例外在下表对应行原样登记，不改写其参数概要。登记口径：下表参数概要只列工具特有实参，共用的 `dryRun` / `idempotencyKey` 由 `ToolCall.properties.arguments.properties` 一次声明，不逐行重复；005 行所列 `dryRun` 与 006 行所列 `idempotencyKey` 方向相反——两者皆为注册侧（`RegisteredToolArguments`）字段，文档化分支（`DocumentedToolArguments`）下三者两者皆无，调用方以 schema 声明为准，不假定一定可用；007 行原漏 `includeOps`，注册侧确有该字段，已补入该行。

| 规范 ID | 工具名称 | 输入参数概要 | 领域语义与副作用 | 幂等性与错误码 |
| :--- | :--- | :--- | :--- | :--- |
| **[MCP-TOOL-001]** | `yeban_open_project` | `path?: string, readOnly?: boolean, sample?: string, create?: boolean, title?: string, bpm?: number, timeSignature?: string \| object, seed?: object` | 校验排他锁并打开指定 `.yeban` 工程 | 幂等；`PROJECT_LOCKED`, `FILE_NOT_FOUND`, `CONFLICT` |
| **[MCP-TOOL-002]** | `yeban_save_project` | `force?: boolean, path?: string, includeUserPresets?: boolean` | 将内存权威状态与 CAS 资产原子刷盘 | 幂等；`IO_ERROR`, `DISK_FULL` |
| **[MCP-TOOL-003]** | `yeban_close_project` | `saveFirst: bool` | 保存并释放当前工程与 `.yeban.lock` | 幂等；`NO_ACTIVE_PROJECT` |
| **[MCP-TOOL-004]** | `yeban_query_project` | `limit: u32, offset: u32, fields: Vec<String>` | 分页拉取工程稀疏视图，防止海量音符撑爆 Agent 上下文 | 幂等只读；`INVALID_FIELD_SELECTOR` |
| **[MCP-TOOL-005]** | `yeban_propose_section` | `sectionName: string, stylePreset: string (enum), bars: integer, scale?: string, materialSource?: string, progression?: string, includeDrums?: boolean, includeMelody?: boolean, drumDensity?: string, voiceSubdivision?: integer, voiceSubdivisions?: object, onsetsPerBar?: integer, velocityMin?: integer, velocityMax?: integer, melodyLower?: integer, melodyUpper?: integer, melodyMaxLeap?: integer, melodySeed?: integer, harmonySeed?: integer, harmonyMaxVoiceJump?: integer, swingPermille?: integer, drumBackbeat?: integer, drumStyle?: string, beatGrouping?: array (integer), materialClipIds?: array (string), partTracks?: array (string), autoMerge?: boolean, mergeCommitMessage?: string, dryRun?: boolean` | 在隔离分支 `ai/proposal-{ulid}` 创建章节配器骨架与声部连接 | 幂等；`STYLE_NOT_FOUND`, `CYCLE_DETECTED` |
| **[MCP-TOOL-006]** | `yeban_edit_notes` | `trackId?: string, clipId?: string, ops: array (NoteOp), create?: boolean, clipName?: string, trackName?: string, trackIndex?: integer, placement?: object, idempotencyKey?: string, autoMerge?: boolean, mergeCommitMessage?: string` | 在指定片段执行音符增删改，自动进行音域与发声数合法性校验 | 幂等；`CLIP_NOT_FOUND`, `OUT_OF_RANGE`, `CONFLICT` |
| **[MCP-TOOL-007]** | `yeban_set_macro` | `trackId?: string, trackName?: string, trackIndex?: integer, macroIndex: integer, value: number, mappings?: array, autoMerge?: boolean, mergeCommitMessage?: string, includeOps?: boolean` | 调节乐器宏旋钮，触发级联平滑自动化展开 | 幂等；`TRACK_NOT_FOUND`, `INDEX_OUT_OF_BOUNDS` |
| **[MCP-TOOL-008]** | `yeban_render_master` | `format: string (enum: wav \| rf64 \| bw64 \| mp3 \| ogg \| flac), sampleRate?: integer, normalize?: boolean, targetLufs?: number (−70…0), masteringClipper?: object, path?: string, frames?: integer, durationSeconds?: number, startTick?: integer, endTick?: integer, contributions?: boolean, threads?: integer, maxSampleFiles?: integer, maxSampleFrames?: integer, adm?: object` | 触发 `yeban-render` 多核并行导出广播级 WAV 并返回哈希与路径 | 幂等；`RENDER_FAILED`, `BUSY` |
| **[MCP-TOOL-009]** | `yeban_merge_proposal` | `proposalId: EntityId, commitMessage: String` | 将审查通过的 AI 提案分支以原子 `Op::Batch` 合并至主分支并广播重绘 | 幂等；`NO_ACTIVE_PROJECT`, `PROPOSAL_NOT_FOUND`, `CONFLICT` |
| **[MCP-TOOL-010]** | `yeban_reject_proposal` | `proposalId: EntityId, reason: String` | 拒绝并归档指定提案分支，释放无用内存快照 | 幂等；`NO_ACTIVE_PROJECT`, `PROPOSAL_NOT_FOUND` |

> `yeban_render_master` 的响度口径（实现常量现读）：`targetLufs` 域 `TARGET_LUFS_RANGE = [-70, 0]`（`crates/yeban-mcp/src/domain/render.rs:740`），不给 ⇒ `verdict = "noTarget"`、只报实测读数、**没有施加级**；判定容差固定 `0.5 LU`（`tolerance_lu`），不开放为参数。`truePeakCeilingDbtp` **不是输入参数**：本工具没有上限参数，上限恒为 `mastering::DEFAULT_TRUE_PEAK_CEILING_DBTP = -1.0`（`crates/yeban-render/src/mastering.rs:158`），只在给了 `targetLufs` 时作为施加级的真峰值上限生效，并在 `data.request.truePeakCeilingDbtp` 与响度块里如实回显；调用方传该键 ⇒ 未知参数拒绝。`masteringClipper` 必须与 `targetLufs` 同给，缺省为 `ClipperParams::DEFAULT`。越域一律按参数范围错误拒绝，不夹紧。

#### 7.2.1 错误码逐码含义表 (`ErrorCode::ALL`, 21 码)

权威来源是 `crates/yeban-mcp/src/tools.rs` 的 `ErrorCode::ALL`（共 21 码；`ErrorCode::SCHEMA_CONTRACT` 联集 20 值）；下表「含义」一栏直接搬 `ErrorCode` 各变体的中文注释，「处理建议」一栏为本文档新增。`NOT_IMPLEMENTED` 是实现级错误码，不在任何契约 enum 里：`dispatch` 对“尚未接线”走 JSON-RPC `-32005`，绝不伪造契约 `ToolResponse.error.code`。

| 错误码 | 含义 | 触发条件 | 处理建议 |
| :--- | :--- | :--- | :--- |
| `PROJECT_LOCKED` | `.yeban.lock` 已被其他进程独占 | 另一进程已打开同一工程并持有写锁 | 确认另一进程是否仍在运行；等它关闭，或以只读方式打开；不要删除锁文件 |
| `FILE_NOT_FOUND` | 目标工程文件不存在 | `path` 指向不存在的文件 | 核对路径拼写与目录；用 `sample` 或 `create` 新建 |
| `IO_ERROR` | 落盘 / 读盘失败 | 读写容器时底层 I/O 出错 | 检查磁盘与权限，按错误文本定位；重试前先备份 |
| `DISK_FULL` | 磁盘写满 | 写入时磁盘空间耗尽 | 清理磁盘空间后重试；不要在空间不足时强制保存 |
| `NO_ACTIVE_PROJECT` | 当前没有活跃工程 | 未打开任何工程就调用需工程的工具 | 先用 `yeban_open_project` 打开或新建工程 |
| `INVALID_FIELD_SELECTOR` | 稀疏视图的字段选择器非法 | `fields` 含未知字段名 | 对照 schema 的字段名改写选择器 |
| `STYLE_NOT_FOUND` | 风格预设不存在 | `stylePreset` 名字不在预设库 | 核对预设名，改用已登记的预设 |
| `CYCLE_DETECTED` | 声部连接产生环路 | 新建连接使声部图成环 | 断开成环的一条连接后重试 |
| `CLIP_NOT_FOUND` | 片段不存在 | `clipId` 不在指定音轨 | 核对 `clipId`；先 `query` 确认片段存在 |
| `OUT_OF_RANGE` | 音域 / 发声数越界 | 音符超出音域或发声数上限 | 把音符移回合法音域，或减少同时发声数 |
| `TRACK_NOT_FOUND` | 音轨不存在 | `trackId` 不在工程中 | 核对 `trackId`；先 `query` 确认音轨存在 |
| `INDEX_OUT_OF_BOUNDS` | 宏索引越界 | `macroIndex` 超出该轨宏个数 | 核对宏序号；先 `query` 该轨宏列表 |
| `RENDER_FAILED` | 离线渲染失败 | 渲染链路出错（见回执 `reason`） | 按 `reason` 定位；先小范围试渲染 |
| `BUSY` | 引擎正忙（已有渲染在跑） | 已有渲染在跑时又触发渲染 | 等当前渲染完成后再试；不要并发渲染 |
| `PROPOSAL_NOT_FOUND` | 提案分支不存在 | `proposalId` 不在提案列表 | 核对 `proposalId`；先 `list_proposals` 确认 |
| `CONFLICT` | 合并冲突 | 合并时目标已变，或目标路径已存在，或重复冻结／解冻未冻结轨 | 读 `reason` 字段，按其指定的冲突处理（取最新、改名、解冻后重试） |
| `ROUTING_CYCLE_DETECTED` | schema 里对 `CYCLE_DETECTED` 的另一种写法（同名异形） | 与 `CYCLE_DETECTED` 同义，schema 侧的写法 | 按 `CYCLE_DETECTED` 处理 |
| `ENTITY_NOT_FOUND` | schema 的通用“实体不存在” | 引用的实体不存在（通用） | 核对实体 id；先 `query` 确认 |
| `INVALID_PARAMETER_RANGE` | schema 的通用“参数越界” | 参数超出合法范围 | 按参数域改写后重试 |
| `PERMISSION_DENIED` | schema 的通用“权限不足”（运行期权限，不是 token/scope） | 运行期权限不足 | 检查运行期权限配置；不要与 token/scope 混淆 |
| `NOT_IMPLEMENTED` | 分发链路已就绪，领域实现尚未接线 | 调用了尚未接线的能力 | 等实现接线；不要把 JSON-RPC `-32005` 当作契约错误码处理 |

实现级码（不在 `ErrorCode::ALL` 内，裁决 3979 选项 2 明确排除）：以下两码用户可见，但都不是 MCP `ToolResponse.error.code` 契约码，纳入 `ALL` 会连带改动 `SCHEMA_CONTRACT` 与 schema enum，故只在本附表登记，不进 `ALL` / `SCHEMA_CONTRACT` / schema。

| 错误码 | 含义 | 触发条件 | 处理建议 |
| :--- | :--- | :--- | :--- |
| `INTERNAL_ERROR` | 应用内部故障兜底码（未映射到具体领域码的实现级失败） | 模型 op 应用、导出 stems 或 CLI 执行出现未分类的内部故障（`Fault::Impl` / 未映射导出失败） | 记录原文与上下文，导出诊断包后报告；不要按领域码的处置重试，先确认工程文件未被改动 |
| `IMPLEMENTATION_ERROR` | 异步渲染任务失败码 | 异步渲染任务在执行中失败（任务状态回执的 `code` 字段） | 查看任务回执的失败原因，缩小渲染范围重试；反复出现时记录原文并导出诊断包报告 |

### 7.3 双 MCP 自动化开发与自测闭环 (Dual MCP Architecture)

- **[MCP-DUAL-001] 双 MCP 自测闭环**：
  夜半 (Yeban) 依托 Slint 的无头离屏基础设施与自研 `yeban-ui-test-port` / `yeban-ui-mcp` 适配模块，构建无需实体屏幕的端到端自测验收流水线：

```
+-----------------------------------------------------------------------------------------+
|                        夜半 (Yeban) 双 MCP 服务器协同与自测闭环                           |
+-----------------------------------------------------------------------------------------+
|                                                                                         |
|       [AI Coding / Composing Agent (如 Antigravity / Claude Code / Cursor)]              |
|                             │                                   │                       |
|                             │ 1. 意图编曲与参数操作              │ 3. 视觉审查与事件注入 |
|                             │ (JSON-RPC :动态端口)               │ (JSON-RPC :动态端口) |
|                             ▼                                   ▼                       |
|              +-----------------------------+     +-----------------------------+        |
|              |    领域 MCP: yeban-mcp      |     | UI 测试适配: yeban-ui-mcp   |        |
|              |  - 内嵌于 yeban-app 进程     |     |  - 自研测试端口适配层       |        |
|              |  - 音乐意图与乐理规则       |     |  - 远程 UI 元素树内省       |        |
|              |  - 多核并行渲染导出         |     |  - 软件光栅化无头截图输出   |        |
|              +-----------------------------+     +-----------------------------+        |
|                             │                                   │                       |
|                             │ 2. 状态原子提交                   │ 4. 界面重绘与状态投影 |
|                             ▼                                   ▼                       |
|              +-----------------------------------------------------------------+        |
|              |               夜半权威工程数据核心 (yeban-model)                 |        |
|              |   - 960 PPQ AST, Ops Log 撤销树, EngineSnapshot 调度快照         |        |
|              +-----------------------------------------------------------------+        |
|                                                                                         |
+-----------------------------------------------------------------------------------------+
```

#### 双 MCP 自动化自测工作流：
1. **意图注入 (Step 1)** ：AI Agent 通过 HTTP JSON-RPC 调用内嵌 `yeban-mcp` 的 `yeban_propose_section`，向工程数据核心提交 16 小节钢琴伴奏；
2. **状态投影与局部重绘 (Step 2)** ：`yeban-model` 变更通知 Slint UI（以自定义离屏平台 + SoftwareRenderer 运行；`SLINT_BACKEND=headless` 只是 yeban 自研哨兵值，不进入 Slint 后端选择），主界面在内存 Framebuffer 触发局部脏矩形更新；
3. **视觉布局内省与无头截图 (Step 3)** ：AI Agent 通过 HTTP 访问自研 UI 测试适配层（端口由系统动态分配，绑定后回读），拉取钢琴卷帘的元素树 JSON，核验音符方块的位置与数量；随后调用截图接口获取 Framebuffer PNG 图像；
4. **自主断言与修复闭环 (Step 4)** ：AI 视觉模型比对截图，若发现音符方块渲染重叠或边框截断，Agent 立即通过修改 Slint 代码或调用 `yeban_edit_notes` 修正，无需物理显示器介入即可在 CI/CD 中完成端到端自测验收。

---

## 8. 纯 Rust Cargo Workspace 代码架构规划

全工程统一为规范的纯 Rust Workspace，根目录无任何 Node/pnpm/V8 依赖，严格保证 UI 与引擎的物理解耦：

```
yeban/
├── Cargo.toml                      # Workspace 统一清单
├── Cargo.lock                      # [强制版本控制] 确保 100% 可重现构建与 GPLv3 源码追溯
├── LICENSE                         # GPLv3 全文 + GPLv3 §7 CLAP 插件例外条款
├── LEGAL.md                        # 商标免责声明、Slint 双授权政策与合规政策
├── CONTRIBUTING.md                 # DCO 贡献协议、代码门禁与 cargo vendor 分发规范
├── SECURITY.md                     # 安全政策与漏洞披露通道
├── assets/                         # 原声乐器采样图谱与出厂预设（已登记 30 款 / 规范目标 323 款，缺口 293）
│   └── samples/
│       ├── ATTRIBUTION.md          # 采样资产开源许可与署名清单
│       └── manifest.json
│
└── crates/
    ├── yeban-app/                  # Slint GUI 主程序与桌面窗口宿主 (内嵌 yeban-mcp HTTP 服务)
    │   ├── Cargo.toml              # features = ["ui-test-port"]
    │   ├── ui/                     # .slint 声明式矢量界面定义文件 (源码随发布包分发)
    │   │   ├── app.slint           # 主窗口网格与多标签导轨
    │   │   ├── transport_bar.slint # 走带控制器与时间码显示（`transport.slint` 存在，832 行；但 `app.slint` 不 import，是死文件，只有判据 `include_str!` 读它，改动不生效）
    │   │   ├── console/piano_roll.slint  # 虚拟化钢琴卷帘交互组件（`pianoroll.slint` 不存在）
    │   │   └── console/mixer_console.slint # 通道条与多通道调音台（`mixer.slint` 不存在）
    │   └── src/                    # Slint 属性绑定与后台事件调度 (支持无头跳过 run_event_loop)
    │
    ├── yeban-model/                # [引擎核心] 960 PPQ 数据模型、ULID、Op 操作日志与撤销树 (零 GUI 依赖)
    ├── yeban-theory/               # [引擎核心] 182 种流派规则、和弦走向展开与声部连接算法 (零 GUI 依赖)
    ├── yeban-dsp/                  # [引擎核心] 纯数学 DSP 库 (真峰值限制器, SSL 压缩, 通道条, 808/909) (零 GUI 依赖)
    ├── yeban-engine/               # [引擎核心] cpal 声卡直驱、音频实时调度与 SPSC 环形队列 (零 GUI 依赖)
    ├── yeban-sfz/                  # [引擎核心] 零拷贝 SFZ v2 词法解析器与预分配语音池 (零 GUI 依赖)
    ├── yeban-mix/                   # [引擎核心] 插入链投影唯一实现（model 级，engine 与 render 共用）
    ├── yeban-record/                # [引擎核心] 录音侧无锁 PCM 环形缓冲与后台落盘（ARCH-REC-001 前两段）
    ├── yeban-midi/                  # [引擎核心] SMF 标准 MIDI 文件编解码（midly 导出与回读）
    ├── yeban-midi-io/               # [引擎核心] MIDI 设备 I/O 与时钟同步
    ├── yeban-diagnostics/           # [业务服务] 按需诊断包采集与 zip 导出（ADR-0001 D56）
    ├── yeban-tui/                   # [业务服务] ratatui+crossterm 终端界面（与 GUI 共用引擎宿主/工程读写/快捷键策略表）
    ├── yeban-otcp/                  # [业务服务] OpenTune Standalone 子进程驱动，离线整 clip 音高校正（OTCP 协议）
    ├── yeban-ui-mcp/                # [业务服务] UI 侧 MCP 方法层（21 个 ui/* 方法）
    ├── yeban-ui-test-port/          # [业务服务] 无头 UI 测试适配层（进程内调用面，零网络；测试控制面绑 127.0.0.1:0，无固定端口）
    ├── yeban-decode/               # [引擎核心] 基于 symphonia 的全格式解码与 rubato 重采样 (零 GUI 依赖)
    ├── yeban-render/               # [引擎核心] Rayon 多核并行离线母带渲染器与 RF64/MIDI 导出 (零 GUI 依赖)
    ├── yeban-mcp/                  # [业务服务] 兼具库 (供 yeban-app 内嵌) 与独立二进制 (stdio 批处理) (零 GUI 依赖)
    ├── yeban-services/             # [v1.1.0 规划；FileWatcher / ReloadPrompt 已实现，未接线] 外部协同服务（热重载提示已实现；RX 联动/MLS 校准未实现）
    ├── yeban-plugin-host/          # [业务服务] 进程内 VST3 乐器宿主一期（跨进程崩溃隔离为 phase 2 规划，见 §9.1；手写 FFI，未用 clack）
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs               # 宿主入口与模块导出（VST3 进程内宿主一期＋效果器宿主）
    │       ├── ara.rs               # ARA2 宿主（Phase B 原型，手写 Rust FFI）
    │       ├── clap.rs              # CLAP 宿主：扫描、实例化、状态/延迟扩展与 process 调用
    │       ├── dylib.rs             # 最小动态库加载器（std＋平台 dlopen／LoadLibraryW）
    │       ├── editor.rs            # VST3 插件 GUI 编辑器一期桥接
    │       ├── error.rs             # 宿主错误（手写 Display）
    │       ├── host.rs              # 宿主入口：扫描、加载与类选择
    │       ├── isolated.rs          # 渲染期插件进程外隔离（phase 2）
    │       ├── probe.rs             # 子进程探测器（插件崩溃隔离）
    │       ├── realtime.rs          # VST3 实时隔离宿主（临时目录文件映射共享内存环）
    │       ├── stub.rs              # 进程内测试桩（stub:sine 乐器／stub:gain 效果器）
    │       ├── types.rs             # 宿主公共类型：接口标识、事件、参数、描述符、状态容器与实例 trait
    │       ├── vst3.rs              # VST3 宿主：COM 虚表、宿主侧对象、模块加载与实例
    │       └── bin/
    │           ├── plugin_probe.rs  # 子进程探测器二进制（yeban-plugin-probe）
    │           ├── editor_smoke.rs  # 真机 GUI 编辑器冒烟（yeban-editor-smoke）
    └── yeban-vst/                  # [v2.0.0 反向插件] 基于 nih-plug 将 yeban-dsp 反向打包为 VST3/CLAP 插件
```

> **`Cargo.lock` 纳入版本控制铁律 (MUST)** ：因工作区包含可直接分发的可执行程序（`crates/yeban-app` 与 `crates/yeban-mcp`），`Cargo.lock` 必须强制纳入 Git 跟踪管理，确保构建 100% 可重现，满足 GPLv3 源码追溯与可验证分发要求。

---

## 9. 面向未来的预留接口与解耦规范 (Extensibility & Future-Proofing)

### 9.1 跨进程崩溃隔离商业插件宿主 (`yeban-plugin-host`) [v2.0.0]

> 本节是 **v2.0.0 规划口径**，不是已支持能力声明。一期 VST3 进程内宿主、扫描/验证探针隔离、离线渲染进程外隔离与实时探针通道已经在 `crates/yeban-plugin-host` 落地；常驻崩溃隔离 worker 与热重启仍未实现。**CLAP 已有手写 ABI 实现（2026-12-06 订正，见下）**。

- **[ARCH-PLUG-001] 架构澄清：崩溃隔离宿主 (Crash Isolation Host)**（规划）：
  - 目标是把第三方专有插件的段错误（SIGSEGV）、空指针异常或内存泄漏限制在独立 worker，避免拖垮 DAW 宿主主进程；
  - **明确声明**：该模块**非操作系统级安全沙箱 (Not an OS Security Sandbox)**，不防范恶意插件对宿主环境发起提权反弹 Shell 攻击，仅提供进程边界防护与稳定性看门狗；
- **插件格式支持策略（规划）**：
  - CLAP：**已落入手写 ABI 实现**（`crates/yeban-plugin-host/src/clap.rs`，1231 行；`crates/yeban-plugin-host/src/lib.rs:4` `pub mod clap` 导出；应用层 `crates/yeban-app/src/engine_host.rs:1501-1502` 的 `clap_live`／`clap_live_instruments` 已引用）。仍坚持“零新增第三方依赖：只用 std＋手写 FFI”，**未引入 `clack`**；崩溃隔离 worker 与热重启仍未实现（见本节开头）；
  - VST3：**一期已落地**（`crates/yeban-plugin-host/src/vst3.rs`，2725 行加载器与参数/状态适配；`src/host.rs` 1323 行扫描/装载/渲染编排（2026-12-15 实测））：std + 手写 FFI 直接绑定（`dlopen` / `LoadLibrary` + COM 虚表），**不引入 `vst3-sys`**。VST3 SDK 3.8.0+ 的 MIT 许可仍是分发前提；格式差异只在插件加载与参数适配层处理；
- **插件参数自动化登记（现状边界）**：外部 VST3/CLAP 插件参数只在类型层有自动化地址——`crates/yeban-model/src/project.rs` 的 `AutomationTarget::DeviceParam` 按设备槽与参数序号寻址，`crates/yeban-model/src/automation.rs:100` 的 `validate_against` 只查槽位与 `param_index >= device.params.len()`、不按 `DeviceKind` 拒绝；但本版装载外部插件恒写空参数表（`crates/yeban-app/src/plugin_panel.rs:968`/`:1025` `params: Vec::new()`），MCP 的 `resolve_device_param_address`（`crates/yeban-mcp/src/domain/automation.rs:494`/`:527` 只在设备自身存储参数名里大小写不敏感匹配，外部设备集合为空恒 `paramNameNotFound`）与 TUI `:auto device`（`crates/yeban-tui/src/app.rs` 的 `command_automation`，开目标先对账）均无法为装载路径建立首条外部插件泳道（恒因参数序越界或 `paramNameNotFound` 被拒）；仅工程文件自带已填充参数表时地址可达。内置设备经 MCP/TUI 建首条泳道与第一个点的可达口径不变；GUI 无新建入口。真边界在落点：实时 `crates/yeban-app/src/engine_host.rs:552` 的 `realtime_device_param_slot` 只认 `DeviceKind::InternalEffect`，且对 `device.bypassed` 直接返回 `None`——内置设备旁通时泳道同样不落地、角标同标未落地；导出只认 `crates/yeban-render/src/automation.rs` 的 `APPLIED_DEVICE_PARAM_NAMES` 落点表名（138 个拼写 = 82 个字段），`crates/yeban-plugin-host` 无自动化接线。宿主参数面不对称：VST3 `set_parameter` 有真实实现但激活期以 `SetParameterWhileActive` 拒绝（`crates/yeban-plugin-host/src/vst3.rs:2105`/`:2107`），CLAP `parameters()` 恒空、`set_parameter` 恒报错（参数扩展未接，`crates/yeban-plugin-host/src/clap.rs:973`/`:979`），离线 `PluginEffectSource`（`crates/yeban-render/src/plugin_effect.rs`）与实时 `RealtimeAutomationPlan`（`crates/yeban-app/src/engine_host.rs`）已接入外置插件参数自动化下发与 5 ms 防拉链平滑；具体生效仍取决于底层插件宿主实例是否支持激活期参数写入。外部插件参数泳道当前不驱动声音，不得登记为已生效。值域口径：`AutomationTarget::DeviceParam` 名义值域为 `None`、单位为原生绝对值（非插件 0..1 归一化值），泳道未声明显式值域时 MCP/TUI 写点只查有限数、不钳位也不按值域拒绝；宿主 `ParamInfo`（`crates/yeban-plugin-host/src/types.rs`）的 `default_normalized`（0.0..1.0）与 `can_automate` 均未接线，装载不把 `ParamInfo` 写入设备参数表，预填参数表的工程写点应按原生绝对值写。
- **POSIX `shm_open` / Windows MMF 共享内存通信（规划目标）**：宿主与插件 worker 进程间通过共享内存交换 32-bit Float 音频块与 MIDI 事件，往返时延目标 **< 0.3ms**。实时探针通道（`realtime::RealtimeHost`）已有固定槽共享内存环、超时/崩溃 kill 与计数，并已接入 GUI 实时执行（`crates/yeban-app/src/vst3_live.rs:290` 的 `RealtimeHost::spawn_with_state`，引擎侧在 `engine_host.rs:1503-1504` 持有 `vst3_live` 实例），但上述时延仍不是已验收读数；
- **崩溃防护与热重启（规划）**：目标是第三方插件崩溃只让独立 worker 退出、主工程保持运行，界面提供原地一键热重启并恢复崩溃前参数。**当前 `crates/` 内“热重启”0 命中，也没有重启 UI**；`crates/yeban-plugin-host/src/lib.rs` 现为 36 行模块清单＋re-export，无独立“现状声明”段落（现状见其 `//!` 文档头与 `src/host.rs`）：离线渲染已走进程外隔离（`src/isolated.rs` 的 `load_isolated`/`load_effect_isolated`，渲染侧 `crates/yeban-render/src/plugin_hosting.rs` 接线；单条命令看门狗超时 5 秒，探针缺失响亮失败、不回退进程内）；`Host::load`/`load_effect` 的验证激活仍在进程内（`isolated::isolation_preflight` 只检查探针二进制是否就位）；已落地的隔离为扫描/验证的独立探针子进程、离线渲染的进程外隔离，以及 `vst3_live` 在用的实时探针通道。

> **实现状态（2026-11-29）**：§9.2/§9.3 只是 v1.1.0 规划，不是已支持能力声明。
> `crates/yeban-services` 已实现热重载提示（`FileWatcher` / `ReloadPrompt`，`crates/yeban-services/src/lib.rs`，共 286 行），但尚无 crate 外调用者、未接入 app 与引擎；按 Wang 2026-11-29 裁决，v1.1.0
> **不实现** RX 外部软件联动、文件热重载自动执行、MLS Ping 校准（只做“变化 ⇒ 提示”，确认与重载由调用方在用户明确同意后另行完成）。后续顺序（热重载提示 →
> 通用外部编辑器交接 → MLS 校准）与验收条件见该 crate 的模块文档及
> `docs/ledger/feature-alignment.md`。

### 9.2 外部专业桌面软件双向热重载 (iZotope RX / Melodyne) [v1.1.0，规划；当前未实现]
- **[ARCH-EXT-001] 外部编辑器文件监听热重载**：制作人右键选中音频选区选择"在外部编辑器中编辑"，系统导出广播级 BWF 临时文件并启动跨平台文件监听（`notify` crate）；外部软件修改保存后，系统通过文件修改事件与内容 SHA-256 哈希校验自动捕获（目标响应延迟 ≤ 500ms），裁去保护静音区并以新 Take 泳道热重载回时间轴。

### 9.3 模拟硬件效果器回路与一键 Ping 自动延迟校准 (Ping ADC) [v1.1.0，规划；当前未实现]
- **[ARCH-EXT-003] 硬件插入校准（规划，未实现）**：设想插入 `ExternalHardwareInsert` 设备并发射 MLS（最大长度序列）声学脉冲测算往返样本延迟，再自动超前延迟其他并行数字音轨（PDC）；当前 `ExternalHardwareInsert` 与 MLS 校准全仓零命中、无实现入口，本条仅保留为规划条目，不得登记为已生效。

### 9.4 Linux Wayland 窗口定位降级规范
- 在 Linux Wayland 环境下，因 `xdg-shell` 协议严格禁止客户端自主设定绝对屏幕坐标，弹出的菜单、右键列表及浮动插件窗口（规划，当前未实现）通过 `xdg-positioner` 与 Slint/winit subsurface 子表面机制进行相对定位；若底层合成器不支持复杂子表面，系统平滑降级为工作区内部平铺悬浮窗。当前插件编辑器实现为 VST3 `IPlugView` + macOS `NSView` 模态窗口，未见 Wayland 定位接线。

---

## 10. 关键音频子系统与生产级保障规范 (Critical Audio Subsystems)

### 10.1 音频与 MIDI 硬件录音系统
1. **[ARCH-REC-001] 音频录制与前置延迟补偿（口径更正 T-FIX-2005544）**：点击录音 Arm 按钮**只标记待录目标**——提交 `Op::SetTrackArmed`、发布轨 Arm 态并出回执，不打开输入工厂、不建录音环、不启动 PCM 捕获（`host::toggle_track_arm`）。真正打开输入流并建无锁环捕获的是**走带录音键**（`Recorder::start_with_factory(plan.path, plan.options, factory, 预备拍)`）：它建环、后台线程从源拉块、`push_block` → `RecordDrain` → 落盘。Arm 与录音键是两条分开的回调路径；把开流职责放到 Arm 路径是错误理解。录音停止后的物理延迟补偿由录音键那条路径依据实测输入延迟与缓冲大小处理；
2. **[ARCH-REC-002] 多轨录音编组落地原子性（T-FIX-2020121，审计 R1883-3）**：待录集合是轨字段 `armed`、随工程保存；GUI 与 TUI 起录共用 `armed_track_ids` 读同一集合，同一输入同起点落全部待录轨（共享素材编号），落点优先级为待录、选中、唯一音频轨、否则响亮拒绝。落地整批原子：任一落点轨已冻结（`FrozenTargetTracks` 点名全部冻结轨）、打点区间覆盖挂 take 组的旧摆放（`PunchTakeGroupBlocks` 点名该摆放；挂组摆放不能被替换删除且应用内无拆组入口）、或任一待录轨落点区间已有未静音片段，整批拒绝、不做半批提交，WAV 留盘。循环额外遍逐轨挂首遍摆放成 take 组，`active_take` 恒写 0；同内容遍去重是中性结果，回执单独计数、不计入失败遍数。MCP 待录面缺席：视图只暴露 `take_groups`，`armed` 不在视图且无写入形态（负边界）。
3. **[ARCH-REC-003] 打点区间与录音模式（T-FIX-2020129，审计 R1885-1）**：模型字段 `TransportConfig.punch_in_tick` / `punch_out_tick`（`crates/yeban-model/src/project.rs`）。文档→界面投影唯一落点为 `host/exports_library.rs` 的 `sync_transport_range_views` / `punch_view_from_transport`：`(None,None)` 未设；只设 IN 是界面允许的合法半态（不告警、起点门控仍生效、不裁剪/不替换）；只设 OUT 或两端齐全但 `OUT <= IN` 属手改非法形态，载入/同步不投影到界面并按坏值去重一次报错 `PUNCH_SPAN_REJECTED_NOTICE`。起录门控 `host/devices_transport.rs` 的 `compute_record_gate` / `resolve_record_gate`：两端齐全且 `OUT <= IN` 直接拒绝起录（不静默零帧），只设 OUT 仍按 OUT 生效；落盘 `record_landing.rs` 的 `apply_punch_interval` 要求 `IN >= record_start` 且 `OUT <= record_end`，缺 IN 以 `PunchMissingIn`、非法区间以 `PunchInvalidRange`、停早未覆盖 `[IN, OUT)` 以 `PunchNotCovered` 整段拒绝（WAV 留盘不进工程）。Punch-out 到达时 `record_wav.rs` 置 `take_ended`，`host/devices_transport.rs` 据此结束整个会话而非单遍，故 OUT 在循环内恒为单遍，与多遍 take 互斥。负边界：无独立 pre-roll、无 overdub/replace 录音模式、无 take lanes；TUI `:record` 无门控/自动收尾，落盘仍受工程 punch 区间约束且须手动录满覆盖 `[IN, OUT)`；CLI 与 MCP 均无打点写面（`setTransportConfig` 四键不含 punch），打点仅在 GUI 走带溢出菜单三动作或工程文件手改；录音进行中 GUI 的 IN、OUT、清除三项全拒（`PunchRejection::Recording`，`crates/yeban-app/src/host/exports_library.rs` 的 `edit_punch_markers`），状态栏与错误提示说明原因且工程不变。
4. **[ARCH-REC-004] 预备拍（Count-in）与起录前导（2026-12-17 按活尖端 8d0a51e9 重数登记）**：档位同域——模型字段 `TransportConfig.count_in_bars` 合法域 `0..=2`（`MAX_COUNT_IN_BARS = 2`，`crates/yeban-model/src/project.rs:335,390-395`），GUI 走带栏溢出菜单按 `0 -> 1 -> 2 -> 0`（`next_count_in_bars`，`crates/yeban-app/src/host/exports_library.rs:8776`；`transport-overflow-count-in-row`，`crates/yeban-app/ui/transport_bar.slint:2086`，快捷键 `Cmd/Ctrl+Alt+D`）、MCP `setTransportConfig.countInBars`（整数 `0..=2`，`crates/yeban-mcp/src/domain/notes.rs:356,5448-5453`，载荷无节拍器音量）与工程载入三处共用 `TransportConfig::validate`，大于 2 响亮拒绝（`CountInBarsOutOfRange`）、不夹取；缺省 0（演示工程 2）。时长只按基准 BPM 与顶层拍号计算（`crates/yeban-app/src/record_wav.rs:800-830`，4/4 下 1 小节 4 声、2 小节 8 声），不读速度图/拍号图。GUI 录音路径（`crates/yeban-app/src/host/devices_transport.rs:4237-4261,5258-5319,5462-5510`）：起录先读 `record_count_in` / `record_count_in_ticks`，`raw_start_tick = 播放头 + count_in_ticks`，经输入延迟补偿 `compensated_start_tick` 后交 `resolve_record_gate`；走带栏显示「预备拍剩余 N 秒」倒数（`transport_bar.slint:1151-1170`，`record_wav.rs:184-200`），咔哒复用节拍器波形与音量（音量 GUI-only 0--100）；数拍阶段不往 WAV 写帧（提前起音整段丢弃，`record_wav.rs:1070-1150`）；无引擎或拍号/拍号图无效时只写日志（`devices_transport.rs:5462-5510`）。门控顺序：先数完 count-in，再判 punch-in/out；`Recorder` 把 `punch_in_frames` / `punch_out_frames` 统一加上 `count_in_frames`（`record_wav.rs:1072-1077`）。TUI 限定：`:record` 传 `record_count_in` 帧与 `record_count_in_ticks` 给 `Recorder::start_with_factory`，但只静默等待——不发声咔哒、不显示剩余秒数倒数、不做输入延迟补偿，起录落点 = 当前播放头 + count-in tick（`crates/yeban-tui/src/app.rs:1564-1612`）；单遍直录不接 `RecordGate`。预备拍未数完即停录时写 0 帧、不落片段：GUI `apply_stopped` 只报「录音写入 0 帧……空 WAV」（`devices_transport.rs:5551-5575`），TUI 在同一分支写日志（`app.rs:1634-1647`），落盘层对零帧返回 `EmptyRecording` 且不摆放（`crates/yeban-app/src/record_landing.rs:158,665-666,772-773`）。负登记：无独立 pre-roll（前导只有 count-in + punch）；MCP 无节拍器音量、click、倒数或延迟补偿字段，`yeban_record_wav` 不读 count-in。
5. **物理 MIDI 输入直连**：基于 `midir` 库直连 USB MIDI 键盘与鼓垫，击键即时推入 SPSC 队列触发软音源发声，记录时间戳直接映射至 960 PPQ 整数 Tick。
6. **MIDI learn 登记源**：外部控制器 CC 绑选中轨音量/声相的绑定表持久化在本机 `settings.json` 的 `midi_learn_bindings`（跨会话、跨工程，不锁轨，上限 64 条；无法装载的条目按去重后的具名描述告警，超过 64 条的部分聚合为一条超限计数告警，`settings.rs` 的 `DroppedMidiLearnBindings`）；仅 GUI 设置对话框提供武装/捕获/列表删除，MCP/CLI/TUI 无入口，无工程自动化/宏/设备参数 Learn、无模板库、无 CC 反馈（台账行见 `docs/ledger/feature-alignment.md` 的 MIDI learn 行）；行为登记源为九语手册 ch05/ch09，本文件不重复登记。

### 10.1.1 输入监听（input-monitor）引擎模块与两处「默认禁用」的区分

- **模块存在、默认全关**（`crates/yeban-engine/src/input_monitor.rs` 的 `InputMonitorControls`，按符号引用）：`InputMonitorControls` 是跨线程共享的原子开关态（`enabled` / `armed` / `gain` / `device_lost`），与 `mixer::MonitorControls` 同一条镜面纪律——宿主在构造期克隆，控制线程写、实时线程读。`Default` 是**手写**实现（按符号引用 `Default`）：`enabled=false`、`armed=false`、`gain=1.0`（unity；以 `f32::to_bits` 存进 `AtomicU32`，零值 0.0 是静音，不能 derive）、`device_lost=false`；未开启时渲染路径与「没有这个模块」逐位相同。
- **只在「开＋已武装＋未丢设备」时推帧**（按符号引用 `InputMonitorProducer::push`）：`InputMonitorProducer::push` 先 `snapshot()` 一次，`!enabled || !armed || lost` 任一成立即返回 0，一个样本都不推；三者齐备才把帧块无锁推进抽头（零分配、零锁、零日志，红线 7）。
- **抽头生产端只在一条 take 录制会话存在（录音门槛）**：模块 push 三条件之外，录音工厂在 `crates/yeban-app/src/host/devices_transport.rs` 按 `EngineHost::input_monitor_tap()` 选择 `record_device::default_input_factory_with_tap`（`crates/yeban-app/src/record_device.rs`，输入源经 `attach_monitor_tap` 接线）；非录音路径用 `default_input_factory`，没有抽头生产端——未起录即使已武装也听不到输入声，与九语手册 ch05「开＋已武装＋设备在＋录音进行中」四条件对齐。
- **监听声不进导出**（按符号引用 `crates/yeban-engine/src/rt.rs` 的 `process_quantum` 的 `monitor_bypass` 块）：抽头在 `!monitor_bypass` 块里、`band_solo` 之后、`apply_monitor_bus` / `apply_monitor` 之前混入，因此 DIM / MONO / SIDE 与总线 trim 同样作用于监听信号；离线渲染（`EngineHost::render_into`）置 `monitor_bypass`（按符号引用 `crates/yeban-app/src/engine_host.rs` 的 `render_into` 内 `set_monitor_bypass`）⇒ 整段被跳过 ⇒ 监听声**不进导出**。
- **GUI 已有输入监听开关入口**（2026-12-07 复核 `f2171a0b`，按符号引用）：`crates/yeban-app/src/host/tracks_mixer.rs` 的 `wire_input_monitor` 注册 `ui.on_input_monitor_toggle`，后者翻转本地状态并在同一拍调用 `EngineHost::set_input_monitor_enabled`，不再只是孤立 API；宿主侧定义见 `crates/yeban-app/src/engine_host.rs` 的 `EngineHost::set_input_monitor_enabled`。`EngineHost::input_monitor_controls()` 与增益写入入口 `EngineHost::set_input_monitor_gain` 同属已接线的宿主侧 API；原判据 `crates/yeban-app/tests/` 下的 `input_monitor_entry.rs`、`input_monitor_single_writer_2013907.rs`、`input_monitor_ui_2005371.rs` 与 `crates/yeban-engine/tests/` 下的 `input_monitor.rs` 已随测试剪枝 `1453fc952` 删除，现无对应判据钉住该入口与翻转行为；现存 `crates/yeban-app/tests/transport_overflow_menu.rs` 只钉溢出菜单 `transport-overflow-input-monitor-row` 的 row-id，不是输入监听行为判据。
- **与 §7.1 的「网络监听服务默认禁用」互不相干**：本文件 §7.1 标题及 `(OFF by default)` 句（按符号引用）写的 **(OFF by default)** 指 `yeban-mcp` 的 **Streamable HTTP 网络监听**——不加 `--enable-mcp-http` 就不监听端口，属进程级网络安全基线；本节讲的是**轨道输入信号**混进主总线监听通路（monitor bus）。两者名字里都带「监听」，但对象、开关和默认值互不相关，⛔ 不得互相引用充当对方「已默认关闭」的证据。

### 10.2 采样率自适应重采样（自研多相 sinc）
- **[ARCH-DSP-002] 高精多相重采样**：当用户声卡工作在 44.1kHz / 96kHz 而工程设定为 48kHz 时，实时通路以自研 `RateConverter` 多相窗化 sinc（32 抽头、256 相位、恒定延迟 16 输入帧；Blackman 窗、逐相位行归一化保证直流精确，相位步长用约分后的 `in_rate / out_rate` 精确有理数累加保证长跑零漂移；锚点：`crates/yeban-engine/src/resample.rs` 的 `RESAMPLER_TAPS` / `RESAMPLER_PHASES`）在输入输出端自动完成重采样，消除音调失真；该实现的状态与缓冲在打开设备时预分配、推进时只做定长乘加，以满足回调稳态零分配 / 零锁 / 零 I/O 契约（红线 7 / `MUST-GATE-001`），故不引入流式重采样依赖。高精 `rubato` sinc 仅用于离线解码腿 `yeban-decode`，不参与实时通路。

### 10.2.1 采样率双读数与显示口径（工程设定 vs 设备协商）

- **[ARCH-DSP-005] 两读数不得混显**：工程采样率是工程设定（`project.audio_config.sample_rate`，五档 44.1 / 48 / 88.2 / 96 / 192 kHz、缺省 48 kHz、新建时定死），设备协商率是打开输出设备时与声卡协商出的实际工作率，两者不同源、不同寿命（换设备只改后者）。状态栏设备格只显工程设定（采样率 / 位深，恒带「· 目标 120 FPS」后缀，唯一格式化实现 `crates/yeban-app/src/bridge.rs` 的 `audio_config_display`）；无输出设备时整格改显「无音频输出设备 · 播放静音」（`crates/yeban-app/ui/app.slint` 的 `status-device` 绑定按 `audio-output-silent` 派生），不拿协商率或空值冒充工程率。设置面板音频页并列两读数：真实设备名与协商结果在该页查看，设备采样率选择器（首项「跟随工程」为缺省）只改设备请求率、不改工程率。MCP 引擎状态查询三字段 `sampleRate`（工程率）/ `mirrorSampleRate`（引擎镜像率）/ `sampleRateMatchesMirror`（两者是否一致）的口径见用户手册第 10 章，本文件不重复登记字段语义。工程率与设备率不一致时的实时转换走 §10.2 的 `RateConverter`，显示层不做换算、不静默改写任一读数。

### 10.3 音轨冻结 (Freeze) 与分轨母带导出 (Stem Export)
- **[ARCH-DSP-003] 音轨冻结与母带分轨**：**冻结已具备模型地基、烘焙引擎、MCP 冻结/解冻出口与 GUI 冻结/解冻一体入口（S3 于 T-FIX-2005472 接线，烘焙产物真写 WAV、实时快照消费烘焙；GUI ALS 导出自带 SFZ 分轨 sidecar 烘焙，不读轨道冻结烘焙）**——一键将复杂乐器轨与效果链快速离线烘焙为单个 32-bit Float WAV 音频文件（仅 Float32，无广播元数据：`freeze_bake.rs` 写 `AdmMetadata::empty()`，无 bext/RF64）、释放实时 CPU 负荷，是冻结功能的目标形态；两种「烘焙」须分清：轨道冻结烘焙是缓存文件 `yeban-frozen-bake-<track>.wav`，只供实时播放快照消费，整轨/分轨离线导出与 GUI ALS 导出都不读它（与用户手册 ch08「导出不读冻结烘焙」一致）；GUI ALS 导出另走 `cli::als_bake_sidecars` 把 SFZ 轨道临时离线烘成 sidecar 再注入 `.als`（`export_als.rs` 调 `yeban_render::als::export_project_with_baked`），`yeban-render/src/als.rs` 的 `bounced_to_audio` 是 SFZ 侧损失字段，指 sidecar 烘焙、不是轨道冻结烘焙；分轨导出（Stem Export）**已交付**（「文件 $\to$ 导出分轨 (Stems)...」菜单入口、`--export-stems` CLI）。分期现状（2026-12-06，历史读数 `75e9f025` 实测）：
  - **S1 模型地基（已做）**：`Op::SetTrackFrozen`（`crates/yeban-model/src/ops.rs`，apply 臂）与 `TrackV3.frozen` 字段（`crates/yeban-model/src/project.rs`），落盘 + 可撤销的一等模型状态；
  - **S2 烘焙引擎（已做并接线）**：`crates/yeban-app/src/freeze_bake.rs`，渲染前由 `engine_host.rs` 的 `arm_frozen_tracks_into_snapshot` 按轨烘焙（缓存键 + 摘要校验）并注入渲染快照；
  - **S3 GUI 入口（冻结 / 解冻都已做；T-FIX-2005472）**：走带栏「FRZ」按钮与「冻结/解冻当前轨」菜单项共用 `command-execute("freeze-track")`，按当前轨 `is_frozen()` **开/关**：未冻结提交 `Op::SetTrackFrozen { new_frozen: true }`，已冻结提交 `new_frozen: false`（`old_frozen` 由当前工程读）。CLI / TUI 仍无独立入口；
  - **S4 MCP 冻结 / 解冻工具（已做）**：`crates/yeban-mcp/src/tools.rs` 的工具目录与定义中登记 `yeban_freeze_track` 与 `yeban_unfreeze_track` 两条工具（活读数 2026-12-16：该文件 `grep -ci freeze` = 11 处命中；旧读数 8 处为历史读数 `75e9f025`，已过期）；分发在 `crates/yeban-mcp/src/domain/mod.rs` 的工具分派表，plan 实现为同文件 `plan_freeze_track` 与 `plan_unfreeze_track`。两条工具都是 `Op::SetTrackFrozen` 的 MCP 出口：`oldFrozen` 由服务端从当前工程读、调用方不传；重复冻结 ⇒ `CONFLICT` + `reason:"alreadyFrozen"`，对未冻结轨解冻 ⇒ `CONFLICT` + `reason:"notFrozen"`；缺省建提案，`autoMerge:true` 可同次合并落工程。
  - 当前**MCP 与 GUI 都有生产构造路径，CLI / TUI 仍无入口**：GUI 的「FRZ」按钮 / 菜单按 `is_frozen()` 分派冻结或解冻，`SetTrackFrozen` 的构造点不再只存在于 ops apply 臂与 `ops.rs` 的测试夹具；MCP 侧的 `plan_freeze_track` / `plan_unfreeze_track`（`crates/yeban-mcp/src/domain/mod.rs`）也已是生产构造路径；只剩 CLI / TUI 入口待做。
  > ⚠ **陷阱 F-02（已关闭）**：随工程文件载入的 `frozen: true` 轨道在 GUI 下**可以解冻**——选中该轨后点走带栏「FRZ」或菜单「冻结/解冻当前轨」，宿主读到 `is_frozen() == true` 即提交 `new_frozen: false`（同一入口开/关）。冻结轨只接受混音改动（mute/solo）与 `SetTrackFrozen` 本身（`ops.rs` 冻结门），改内容前仍须先解冻；不要手删工程文件里的 `"frozen": true`（那会绕过撤销与模型校验）。CLI / TUI 仍无解冻入口。

- **导出命名无模板（负边界）**：导出文件名没有命名模板——无 `{title}`／`{date}` 变量、不可配置。分轨命名固定为序号加清洗后的轨名（`crates/yeban-mcp/src/domain/stems.rs` 的 `stem_file_name`：序号宽度 max(4, 总轨数串长)，文件名总长 255 字节封顶，清洗后为空回退 `track`；GUI／CLI／MCP／TUI 共用同一命名路径）；整轨混音默认名由工程标题清洗派生（`crates/yeban-app/src/host/project_io.rs` 的 `default_export_wav_file_name`，空回退 `ui-export.wav`），可手改。批量交付需要别的命名口径时在导出后自行改名。

### 10.4 弹性拉伸 (Time-Stretching) 算法
- **[ARCH-DSP-004] 弹性算法集成**：采用宽松商业友好的 **`signalsmith-stretch`**（MIT 协议）纯 Rust/C++ 绑定，实现高质量瞬态保留、共振峰平移与速度弹性拉伸。

### 10.5 自动保存、草稿与崩溃恢复
- **[ARCH-SYS-001] 自动保存与原子恢复**：UI 线程定时器按可配置间隔（缺省 60 秒，见 ARCH-SYS-002）只组装完整工程快照并入队（`autosave_draft_tick` → `autosave_worker::submit`），UI 线程不写盘；写盘在单通道后台线程 `yeban-draft-writer` 里执行（`autosave_worker` 的 `pending`/`busy` 槽位：未开工的旧快照被新快照覆盖，上一份在写时本跳跳过、不排队，线程起不来时按 `worker_unavailable` 记账并退回本线程内联写），由它原子写入工程同目录的 `<name>.yeban.autosave` 草稿；重新打开该工程时，装配期扫描其目录并弹窗恢复未提交草稿；换工程时 `retarget_autosave_target` 也重扫并重填恢复面板。保留口径：草稿恒一份覆盖（不滚动多版本）；残缺草稿隔离副本、设置损坏备份与 SFZ Doctor 损坏备份无上限、不自动清理、只增不减（重名依次编号避让，绝不覆写已有备份，避让名试满则响亮放弃隔离并保留原位）。过期判定须主文件 mtime 严格晚于救援副本，相等保留为恢复候选交用户决定。旧版 `.recover` 旁挂只读退役：可读且未过期时列为恢复候选，每次保存成功与正常退出时静默删除，不是长期救援副本。TUI 有独立快照面（`:autosave [on|off|status|now]`，缺省关、编辑提交触发，落 `<stem>.autosave.yeban`，与 GUI 草稿互不清理）。
- **[ARCH-SYS-002] 自动保存间隔可配置**：默认每 60 秒；环境变量 `YEBAN_AUTOSAVE_INTERVAL_SECS`（主名）或 `YEBAN_AUTOSAVE_INTERVAL`（别名）可改间隔，合法域 `[5, 3600]` 秒；越界钳到端点，不可解析回落 60 秒，两名同时设置且不一致时主名胜出，三种情形都把告警写进提示条（`report_notice`）并在 stderr 打一行 `[autosave]`，不写模块回执（`autosave::interval_setting` / `host/tracks_mixer.rs` 的 `interval.notice` 分支）。
- **[ARCH-SYS-003] 自动保存定时器的七道跳过门**：每跳写盘前依次过七道门（`host/tracks_mixer.rs` 的 `autosave_draft_tick`），任一成立即跳过本跳——①录音保护（`autosave_draft_should_skip_for_recording`：录音中不写草稿）；②无落点跳过（`autosave::current_draft_path` 为空：未命名工程或从草稿恢复出的会话，绝不回落到装配期旧路径）；③无工程门（`port.has_project()` 为假时早退）；④保存后代际门（`autosave::note_saved` 在每次成功保存后抬代际并删草稿，定时器见代际变化只重取基线，不把刚存过的内容再写一份草稿）；⑤指纹门（`autosave::draft_needs_write`：工程指纹未变或算不出时不写）；⑥恢复候选让路门（仅当未决候选里恰有当前草稿路径时整跳让路，`autosave::save_draft_unless_recovery_pending` 保留候选字节原样）；⑦在飞门（`autosave_worker::is_in_flight`：上一份草稿还在后台写盘时本跳跳过、不排队）。跳过一律不写模块回执——例行跳过不占回执行，录音/在飞门直接静默返回，②③只经常驻状态提示（`announce_autosave_paused`）、⑥经 `announce_deferred_recovery` 在状态栏留一行注记。恢复出来的内容以当前 head 为保存点（`dirty_guard::mark_saved`），不把恢复误判成未保存改动。
- **[ARCH-SYS-004] 工程文件版本门、未知字段与 Aux 边迁移（T-FIX-2020126，审计 R1884-3）**：完整打开先经 `probe_project_header`（`crates/yeban-model/src/container/mod.rs`）探版本头过门、再全量反序列化并以 `check_readable` 复核同一三条规则，过新且字段形状不兼容也先得 `VersionTooNew` 升级提示而非通用损坏拒绝；模板预检与完整打开共用同一探针与同一组版本常量。未知字段分层：顶层与 `metadata` flatten 原样保留回写并装载点名，嵌套未知字段不保留、装载时逐键差分点名将被丢弃的非平凡值键（平凡默认值键不点名，差分失败响亮登记、总数照实全数，`nested_unknown_field_paths`），下次保存消失，绝不静默。每次保存（含 MCP 保存、样本副本与新建落盘）经模型层 `serialize_project_with_writer_version` 盖本次构建 `writer_version`，与 `modified_at_unix_ms` 刷新同漏斗。旧 `AuxReturn -> AuxReturn` `TrackToBus` 边严格读得类型化 `ContainerError::AuxMigrationRequired`，GUI/TUI/CLI 响亮拒绝并指向 MCP `yeban_open_project` 的 `migrationDryRun` 预览与 `autoMigrate` 迁移（内存迁移、显式保存才落盘）；除 groove 命令行迁移与此 Aux 迁移外，打开不做字段迁移。


### 10.6 走带循环区间 (Transport Loop Range / `LoopPlan`)

走带循环区间以**界面属性为事实源**：用户通过「按选区设循环」写入
`MainWindow` 的 `cycle-enabled` / `cycle-start-ticks` / `cycle-end-ticks`，引擎侧
`LoopPlan` 只读这三个属性。同一操作还会把区间以 `Op::SetTransportConfig`
提交进工程（T-FIX-2005379）。打开工程、动作同步与撤销重放经
`sync_transport_range_views`（`crates/yeban-app/src/host/exports_library.rs`）把工程保存的循环区间恢复到界面：`cycle_span_from_transport` 要求两端齐全且 `end > start`，合法区间写回界面但换工程时按 `CycleSwitch::ForceOff` 把开关强制关闭（不自动开循环）；写坏的区间（缺端或 `end <= start`）不恢复到界面、界面清零并以 `CYCLE_SPAN_REJECTED_NOTICE` 按坏值去重报错一次。架构约束如下：

- **事实源**：`crates/yeban-app/src/engine_host.rs` 的 `LoopPlan` 由上述三个界面属性构造；
  ⛔ 引擎不另读第二份状态——`TransportConfig` 里的持久化副本经同步落点读回界面，
  生效的循环仍以界面属性为唯一事实源。
- **心跳搬运**：宿主以 60 Hz 心跳把界面三属性搬进 `LoopPlan`，不另起一条状态通路。
- **越界回卷**：起止 tick 越界（负数、超出工程长度或 `end <= start`）时回卷到合法域，而不是静默接受。
- **有效判据 `is_active`**：仅当 `enabled && end > start` 时构成活动循环；否则走带按整段播放。
- **持久化边界**：循环区间经 `commit_transport_config` 以 `Op::SetTransportConfig`
  写进 `.yeban`（与 UI 镜像同源的一次提交），进 `Op` 日志与撤销栈；换工程时
  `sync_transport_range_views` 恢复区间到界面但强制关闭开关，坏区间不恢复并告警。
  它与 punch IN/OUT 不同——punch 是 `TransportConfig` 中持久化**且会恢复到界面**的**录音落点**区间，循环区间是**播放导航**区间，两者不得混用。

### 10.7 电平表 (Level Meter / ARCH-METER-001)

电平表是**只读的观测面**：它不参与音频处理、不写回任何状态，只把引擎每量子产出的峰值读数映射成柱高与颜色。手册 ch07「电平表与削波指示」一节描述的用户可见行为（柱高比例、三档配色、过载锁存）全部由本节锚定到实现；手册九语电平节的 0.85/0.70 阈值即本节的主控（控制室）阈值。

**数据来源**：实时线程每量子为每个计量节点产出一帧 `MeterFrame`（`crates/yeban-engine/src/meter.rs:110`：`peak` / `peak_l` / `peak_r` / `rms` / `rms_smoothed`，线性幅度，1.0 = 0 dBFS；主总线帧另有真峰值与 LUFS 字段），经 `MeterCollector::publish`（`meter.rs:282`）写入无锁 Meter SPSC 队列；应用侧 `MeterBoard::ingest` 收帧、`MeterRuntime::snapshot`（`crates/yeban-app/src/meters.rs`）按 60 Hz 心跳拼出 `MeterSnapshot`，宿主再把主总线读数镜像到界面属性（`crates/yeban-app/src/host/devices_transport.rs` 的 `master_level` / `master_level_l` / `master_level_r` / `master_over` → `master-meter-l` / `master-meter-r` / `master-meter-over`）。柱高是**每帧峰值折成 0–1 的比例**，过载也只会顶格到 1.0，不会撑破柱子。UI 侧 60 Hz 排空队列的节律见 [ARCH-UI-002]。

**阈值（有意的不对称）**：主控与通道条**不是同一套阈值**——

- **主控柱（控制室）**：过载 → 告警红；否则柱高 > 0.85 → 告警红、> 0.70 → 警示金、其余 → 正常（`crates/yeban-app/ui/control_room.slint:378` 左声道、`:397` 右声道）。主控比通道条更早变色，是刻意的。
- **主控柱（底部 Dock）**：过载 → 告警红；否则柱高 > 0.8 → 警示金、其余 → 正常（`crates/yeban-app/ui/lower_dock.slint:3695` 左声道、`:3712` 右声道）。与控制室主控柱是**两个不同位置的显示**，阈值各自独立，不要混用。
- **通道条柱**：本帧或历史锁存的过载 → 告警红；否则柱高 > 0.8 → 警示金；其余 → 正常（`crates/yeban-app/ui/lower_dock.slint:2870`）。
- **LED 段区位色**：18 段 LED 的段中心归一化位置 < 0.65 绿、< 0.85 琥珀、以上红（`crates/yeban-app/ui/controls/led_meter.slint:86-88`）。这是段的**静态区位色**，与柱高阈值是两套规则。

**削波判定与锁存**：削波的判定是「峰值 > 0 dBFS」，每帧算一次（`crates/yeban-app/src/meters.rs:106-108`：`over` 字段定义）；命中后该节点的过载态**锁存**，电平回落到 0 以下柱子仍然红，直到清零（`meters.rs` 的锁存段与 `clear_over_latches`；宿主在 `host.rs` 的 `meters.clear_over_latches()` 调用点清零，工程切换与用户点击主控电平条都会清）。轨道与主总线**各自独立锁存**，主控红不代表某条轨红，反之亦然。

---

## 附：桌面 UI/UX 布局与交互重构设计规范（**已去重** —— 正文见独立文件）

> **本节不再承载规范正文。** 夜半 (Yeban) 专业桌面 DAW UI/UX 布局与交互重构设计规范的
> **唯一正文**是独立文件 `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md`
> （`规范状态`：Advisory / Reference (建议与参考，**非绑定**)；`版本`：`v1.0.0-rev2`）。
>
> 此处原先内嵌了一份**完整副本**（原 **774–1237 行**，`v1.0.0-rev2`）。它与独立正文**已经漂移**，
> 使同一份规范在仓库里出现**第二个事实源**。依据负责人裁决「规范保留独立那份」
> （见 `docs/ledger/human-decisions.md` 的 `HD-57`），该副本已**删除并替换为本指针**：
> 五个需求族 `UI-GRID-*` / `UI-NOTE-*` / `UI-A11Y-*` / `UI-MCP-*` / `UI-TEST-*` 与 §1–§12
> 全部章节，一律以独立正文为准；`AGENTS.md` §4.2 的 ID 字典不变。
>
> **副本独有的三处内容已迁入独立正文，未丢弃**（逐条审计读数见 `HD-57`）：
> ① `v1.0.0-rev2` 修订记录 6 条；② `UI-A11Y-003` 第 3/4 条（WCAG 2.1 AA 对比度 MUST、
> 屏幕阅读器测试用例 MUST）；③ `UI-MCP-003` 的「Golden 截图产出方式 (MUST)」（Tier 1 软件光栅化）。
>
> **本文件自身的规范状态不受影响**：架构与系统设计规范仍是 Normative（见文首）。

---

## 附：修订记录（Errata，经负责人 **2026-10-04** 追认）

> 本规范是 Normative 文本。以下条目是**实现过程中实测到的、与本规范原措辞不符**之处；
> 裁决与证据见 `docs/adr/ADR-0001-*`，逐条结论见 `docs/ledger/human-decisions.md`。**以本节的措辞为准。**

| 原措辞（已不准确） | 修订后的措辞 | 裁决 | 实测依据 |
| :--- | :--- | :--- | :--- |
| §6.1 的 `Op` 全集 | 实测全集为 **82 个变体**（在架构原文基础上依次扩展）：`RemoveSection`/`RemoveScene`（D12）、`AddClip`/`RemoveClip`/`AddRoutingNode`/`RemoveRoutingNode`（D27）、`SetAutomationLane`/`RemoveAutomationLane`（D42/HD-42）、`SetTrackMute`/`SetTrackSolo`（2026-10-08 混音切片）。⚠ 本行是**事实性读数**更正（29 → 31）：**规范要求本身与棘轮判据一字未改**。契约 `schemas/ops.schema.json` 的 `op.oneOf` 与枚举**逐变体对账**（2026-12-07 实测读数：`ops.rs:162` 的 `enum Op` = **82** 个变体；`schemas/ops.schema.json` 的 `properties.op.oneOf` = **82** 个分支、**82** 个唯一名（基线 `b5411f52`，无重复）），且有**棘轮判据**（`enum − contract == PENDING_CONTRACT_OPS`，两集合不相交）保证欠账不会静默漂移 | D12, D27, HD-42 | `crates/yeban-model` 的 `op_variants_match_ops_schema_exactly` |
| 错误码里同时出现 `CYCLE_DETECTED` 与 `ROUTING_CYCLE_DETECTED` | 二者**同义**（都指路由图成环）。对外契约取**联集 20 值**并保留二者以兼容既有样本；**新代码一律用 `ROUTING_CYCLE_DETECTED`**（更准确），`CYCLE_DETECTED` 仅作为既有样本的兼容别名 | D25 | `schemas/mcp-tools.schema.json` 的 `error.code` 联集 |
| §3.3 的窗函数措辞（"Hann"） | 实现采用**周期 Hann**（`w[n] = 0.5 - 0.5·cos(2πn/N)`，分母是 `N` 而非 `N-1`）。规范若意在**对称 Hann**，需明确写出；当前以**周期 Hann**为准（STFT 重建常数叠加更自然） | D16 | `crates/yeban-dsp` 的窗函数判据 |
| 重采样 API 点名 `SincFixedIn` / `FftFixedIn` | `rubato 5.0.1` **没有**这两个名字（实际为 `Async::new_sinc` 等）；`symphonia 0.6` 的 EOF/类型名也与旧文档不同。规范按**实际锁定版本**修订 | D26 | `Cargo.toml` 锁定版本 + `yeban-decode` 实测 |
| "统一处理块大小（128 采样点）"用作**所有**时间量化的分母 | 必须区分两个概念：**处理量子**（`L1_BLOCK_SIZE = 128`，由本规范的确定性契约钉死，是**所有弹道/平滑时间量化的分母**）与**设备缓冲**（`audio_config.block_size`，例如 256，交给 `BufferSize::Fixed`）。引擎把任意长度的设备缓冲**按 128 切成整量子**；把设备缓冲当作量子会让峰值保持按 10 dB/s 衰减而不是 20 dB/s（**实测缺陷**，已修并加判据） | HD-28 | `crates/yeban-engine/src/rt.rs` + `quanta_per_second` 判据 |
| `MAX_PCM_BYTES` 类上限（**2026-12-06 订正**） | `crates/` 内**已无该常量定义**；`crates/yeban-decode/src/limits.rs:22-30` 说明改建前的两个 2 GiB 写死常量已移除，现行口径是**安全闸门 + 内存预算**，不再以“单条 PCM 字节数”封顶，而按**时长**封顶：`DEFAULT_MAX_DURATION_SECS = 6 h`（`limits.rs:119`），参考/多轨另有 3 h / 30 min 预算（`:104` / `:110`）；解码侧只保留 ARA 会话的 `ARA_SESSION_MAX_PCM_BYTES = 256 MiB`（`:184`）。旧「2 GiB／46 分钟／11.6 分钟」表述已失效，原裁决（提高上限或流式）随之关闭 | HD-24 | `yeban-decode` 的 `limits.rs:22-30` / `:119` |
