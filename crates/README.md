# crates 索引

本仓库 22 个 crate。每个 crate 的说明摘编自其 `Cargo.toml` 的 `description`（行文有删节）；
入口测试命令从仓库根目录执行。`yeban-app` 的测试编译需 ≥ 8 GB 内存（见 `AGENTS.md` §5）。
工具链钉在 `1.100.1`（`rust-toolchain.toml`，L1 声学确定性要求 ARCH-DET-001）；最低支持版本（MSRV）为 `1.92`（工作区 `Cargo.toml` 的 `rust-version`，由 slint 1.18.1 决定）。两者不同：前者是开发与 CI 实际使用的工具链版本，后者是代码兼容的最低 Rust 版本。

| crate | 说明 | 入口测试命令 |
| :-- | :-- | :-- |
| [`yeban-app/`](yeban-app/) | Slint GUI 主程序与桌面窗口宿主（内嵌 MCP 服务） | `cargo test -p yeban-app` |
| [`yeban-decode/`](yeban-decode/) | 离线解码与 rubato 高精 sinc 重采样，输出内容寻址 PCM 资产 | `cargo test -p yeban-decode` |
| [`yeban-diagnostics/`](yeban-diagnostics/) | 按需诊断包：采集调试信息与相关文件并导出 zip | `cargo test -p yeban-diagnostics` |
| [`yeban-dsp/`](yeban-dsp/) | 纯数学 DSP：真峰值限制器、总线压缩、通道条、鼓机与复音合成 | `cargo test -p yeban-dsp` |
| [`yeban-engine/`](yeban-engine/) | cpal 声卡直驱、无锁 SPSC 调度、内部 PDC 与快照退役回收 | `cargo test -p yeban-engine` |
| [`yeban-mcp/`](yeban-mcp/) | Yeban Intent API v2 领域 MCP 服务（库 + stdio 二进制） | `cargo test -p yeban-mcp` |
| [`yeban-midi/`](yeban-midi/) | SMF 标准 MIDI 文件编解码与 VLQ/chunk 字节级核验 | `cargo test -p yeban-midi` |
| [`yeban-midi-io/`](yeban-midi-io/) | 物理 MIDI 输入接入（midir 宿主 + 无锁事件环 + 960 PPQ 换算） | `cargo test -p yeban-midi-io` |
| [`yeban-mix/`](yeban-mix/) | 插入链投影的唯一实现（model 级）：设备链 → 各器件参数，engine 与 render 共用 | `cargo test -p yeban-mix` |
| [`yeban-model/`](yeban-model/) | 权威工程数据模型：960 PPQ、EntityId、BTreeMap AST、Ops Log 与 Commit DAG | `cargo test -p yeban-model` |
| [`yeban-otcp/`](yeban-otcp/) | [v1] OpenTune Standalone 子进程驱动：离线整 clip 音高校正（OTCP 协议）；只驱动用户自备的 API 分支构建，仓库里不含任何 OpenTune 代码 | `cargo test -p yeban-otcp` |
| [`yeban-plugin-host/`](yeban-plugin-host/) | 进程内 VST3 乐器宿主一期（扫描／加载／MIDI／渲染／参数／状态；跨进程隔离为 phase 2） | `cargo test -p yeban-plugin-host` |
| [`yeban-record/`](yeban-record/) | 录音侧无锁 PCM 环形缓冲与后台落盘 | `cargo test -p yeban-record` |
| [`yeban-render/`](yeban-render/) | Rayon 多核并行离线母带渲染与 RF64/MIDI 导出 | `cargo test -p yeban-render` |
| [`yeban-sample-edit/`](yeban-sample-edit/) | 采样编辑批处理：音频切片 / 人声精修 / 音频转 MIDI（CLI 与 MCP 共用同一实现） | `cargo test -p yeban-sample-edit` |
| [`yeban-services/`](yeban-services/) | [v1.1.0] 外部协同服务：仅实现文件变化热重载提示（需用户确认，不自动重载）；RX 联动、MLS 校准未实现 | `cargo test -p yeban-services` |
| [`yeban-sfz/`](yeban-sfz/) | 零拷贝 SFZ v2 词法解析器与预分配语音池 | `cargo test -p yeban-sfz` |
| [`yeban-theory/`](yeban-theory/) | 流派规则库、和弦走向展开与声部连接算法 | `cargo test -p yeban-theory` |
| [`yeban-tui/`](yeban-tui/) | 终端界面（ratatui + crossterm），与 GUI 共用工程读写与快捷键策略表 | `cargo test -p yeban-tui` |
| [`yeban-ui-mcp/`](yeban-ui-mcp/) | 基于 JSON-RPC 的 UI 自动化测试与无头截图 MCP 适配层 | `cargo test -p yeban-ui-mcp` |
| [`yeban-ui-test-port/`](yeban-ui-test-port/) | Slint 无头自动化测试端口与语义控件树内省抽屉 | `cargo test -p yeban-ui-test-port` |
| [`yeban-vst/`](yeban-vst/) | [v2.0.0 占位壳] 预留 nih-plug 反向打包为 VST3/CLAP 插件（尚未接入实现） | `cargo test -p yeban-vst` |

只有 `yeban-tui` 在 crate 根目录带 README；其余 crate 的文档位于 `docs/` 与仓库根文档。
主题令牌映射见 [`yeban-tui/README.md`](yeban-tui/README.md) 的「主题映射」节。
