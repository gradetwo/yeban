//! # yeban-render — 离线渲染与导出
//!
//! Rayon 多核并行离线母带渲染器、RF64/BW64 + BEXT 自研写入器、TPDF 抖动与
//! MIDI 0/1 导出。**完全离线、无 GUI、无实时约束**: 这一层可以任意分配、任意阻塞,
//! 但它对**声学结果**的承诺与实时引擎一样硬。
//!
//! ## 这一层的三条契约
//!
//! 1. **离线运行**: 没有声卡、没有时钟、没有实时回调。输入是一份工程 + 一组注入的
//!    样本源, 输出是 Master 母带缓冲与文件字节。
//! 2. **可并行**: 每个声部/轨道的合成与效果链由 Rayon 工作窃取池并行渲染
//!    ([ROAD-M4-004])。
//! 3. **汇聚顺序确定**: 汇聚到父总线与 Master 时, 求和**严格按基于 `EntityId` 的
//!    确定性字典序单线程固定顺序串行累加** ([ARCH-DET-002])。理由是浮点加法不满足
//!    结合律, `(a + b) + c != a + (b + c)`; 一旦顺序取决于线程完成时刻, 同一份输入
//!    在不同运行下会得到最低有效位不同的母带。
//!
//! 可执行的判据: `render::tests::output_is_bit_identical_across_thread_counts`
//! —— 同一输入 + 1/2/4/8 线程 ⇒ SHA-256 位级摘要相同; 以及
//! `verify/pure_modules.rs` 里那条不依赖 rayon 的端到端镜像判据。
//!
//! ## 确定性契约的落地位置（[ARCH-DET-001] 逐条对应）
//!
//! | L1 条件 | 本 crate 的落点 |
//! | :--- | :--- |
//! | 固定统一处理块大小 (128 采样点) | [`render::L1_BLOCK_SIZE`] / [`render::RenderOptions::l1`] |
//! | 固定求值顺序 | [`sum::reduce_ordered`] + 编译期排好的 `incoming` 顺序 |
//! | 不使用平台 `libm` | 增益换算走 `libm::powf`（[`render::db_to_linear`]）; 抖动只用 IEEE 754 精确指定的 `round` |
//! | 固定种子的 PRNG | [`rng::DeterministicDitherRng`] / [`rng::dither_seed`], 种子由调用方给 |
//! | 位级哈希可比 | [`render::RenderOutput::digest_of`]（SHA-256 over IEEE-754 位型） |
//!
//! ## 模块地图
//!
//! | 模块 | 内容 | 规范 ID |
//! | :--- | :--- | :--- |
//! | [`render`] | 拓扑分层并行调度 + 按 `EntityId` 字典序的确定性串行归约 | `ROAD-M4-004/005`, `ARCH-DET-002` |
//! | [`audio_clip_transform`] | 音频片段弹性拉伸/音高移动（重导出 `yeban-dsp` 的唯一实现，供 MCP 离线腿使用） | `ARCH-DSP-004` |
//! | [`automation`] | `TrackVolume` 音量自动化：模型唯一求值入口 + 5 ms 平滑 + R55 换域；两条导出共用 | `ARCH-DSP-001`, `ARCH-DET-001` |
//! | [`pdc`] | 关键路径延迟分析与环形延迟线（**引擎已有 PDC API, 但两者不是同一个式子 —— 见该模块文档的状态一节**） | `ARCH-PDC-001/002` |
//! | [`rf64`] | RF64/BW64 容器与 `bext`(v1/v2) 的自研读写（零第三方依赖） | `ARCH-FMT-001` |
//! | [`dither`] | TPDF 抖动与 16/24/32f 位深转换 | `ARCH-FMT-001`, `ARCH-DET-001` |
//! | [`mastering`] | 母带导出的 LRA（响度范围）测量、响度归一化预设, 以及把实测响度写进 `bext` 的导出落点；真峰值按**母带口径 16×** 过采样测量 | `ARCH-FMT-001`（`bext` 响度块） |
//! | [`wav`] | 普通 RIFF WAV 的读写, 用 `hound` 当独立第三方裁判 | `ARCH-FMT-001` |
//! | [`midi`] | SMF 0/1 导出与回读, 含独立 VLQ/chunk 字节级核验 | `ARCH-FMT-001 §5.5` |
//! | `als`（feature `experimental-als-export`） | 实验性 Ableton `.als` 导出：Gzip XML + 映射损失表 | `ARCH-FMT-002`, `ROAD-M4-007` |
//! | `logic`（feature `experimental-logic-export`） | 实验性 Logic Pro `.logicx` bundle 导出：自研分块 `ProjectData` + bplist00 `MetaData.plist` + 映射损失表 | `ARCH-FMT-002`, `ROAD-M4-007` |
//! | [`vlq`] | MIDI 可变长度量的零依赖参考编解码 | `ARCH-FMT-001 §5.5` |
//! | [`sum`] | 确定性有序归约核（刻意不依赖 rayon） | `ARCH-DET-002` |
//! | [`rng`] | `yeban_dsp::noise::Rng` 到抖动接口的适配与种子派生 | `ARCH-DET-001` |
//! | [`engine_source`] | ⭐ `ADR-0011`：`yeban-engine` 的 `SynthEngine` 接成 [`render::AudioSource`]（CLI 与 MCP 的**同一个** MIDI 音源） | `ADR-0011`, `ARCH-DET-001` |
//!
//! ## 与 `yeban-engine` 的关系（`ADR-0011`，Accepted 2026-10-21）
//!
//! 采样源仍然以 [`render::AudioSource`] trait **注入**；调度 / 归约 / 位级摘要
//! （[`render`]）与 PDC（[`pdc`]）都**没有**依赖引擎。本 crate 对 `yeban-engine`
//! 的依赖边（`default-features = false`）**只服务一件事**：[`engine_source`] 把引擎的
//! `SynthEngine` 接成音源，让 MCP 导出与 CLI / 界面用**同一个** MIDI 音色。
//! ⚠ 这条边**超出** `ADR-0001 D19` 的原意（D19 只授权 PDC 算法）—— 见 `ADR-0011 D3`。
//! 今天本 crate 的 PDC 仍是一份最小同构实现；把 PDC 也换成引擎那一份**不在**
//! `ADR-0011` 的范围里。
//!
//! ## 边界（这一层没有证明什么）
//!
//! - 未接入真实的合成器/效果链/侧链键控; 样本源是注入的 trait。
//! - `bext` 只支持版本 1/2 的读写; BW64 的 `axml`/`bxml`/`sxml`/`chna` 元数据块由 [`rf64::AdmMetadata`] 写出并读回；没有 ADM 数据时**不写**这些块（调用方必须如实回执）。
//! - PDC 延迟由调用方显式注入（[`render::RenderPlan::compile_with_latencies`]）;
//!   [`render::track_latencies`] 提供了从 `DeviceDefinition::latency_samples`
//!   ([ARCH-PDC-001], main `8f40290` 补上) 累加、并按 ADR-0078 离线推导
//!   内置器件延迟的标准做法。
//! - 没有 `criterion` 基准, 因此 [BASELINE-001] 的 "≥ 100× 实时" **未被本分支证实**。
//! - 实验性 `.als` 导出（feature `experimental-als-export`, 见 `als` 模块）只在显式开启时
//!   存在, 且**未与任何参考 `.als` 对账**：它产出 Ableton 风格的 Gzip XML 与一份
//!   **映射损失表**, 但**不声称**产物可被 Live 11/12 直接打开。不可等价映射的构造一律
//!   进损失表（内置设备标记为"音频冻结兜底", 但本切片**不渲染那份音频**）。
//! - 实验性 Logic Pro `.logicx` 导出（feature `experimental-logic-export`, 见 `logic` 模块）
//!   只在显式开启时存在: 它按**本机实测**的字节布局（根头 0x18、记录头 0x24、16 字节事件行、
//!   chunk 名小端存放）产出 `Alternatives/<NNN>/ProjectData` 与标准二进制 plist **字节**
//!   （`logic::build_bundle`, 纯内存、零文件系统 I/O; 建目录与落盘是 app 层 `export_logic`
//!   的事, 与 `als` 同款纪律）, 并返回映射损失表。**打开结论（实测，勿外推）**：本机
//!   **Logic Pro 12.2** 能打开**供体拼接**（`logic::build_bundle_from_donor`）产物（负责人实测,
//!   2026-10-06）; 自研（无供体）写入器的产物被拒绝过两次（账本第 403、405 轮）, 结论不覆盖
//!   其它 Logic 版本或其它机器; 自研路线不写 Logic 的轨道对象与混音/插件/自动化一族 chunk,
//!   全部进损失表（供体路线携带供体的那些记录并逐族登记）。本 feature **没有可选依赖**, 因此默认
//!   依赖图一位不变。
//!
//! ## 规范来源 (Normative)
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §4（离线渲染管线）、§5（持久化
//!   与格式）、`ARCH-DET-001/002`、`ARCH-PDC-001/002`、`ARCH-DSP-001`
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `ROAD-M4-004/005/006`、`BASELINE-001`
//! - `crates/yeban-model/src/project.rs`（`RoutingGraph` 的 `BTreeMap` 顺序）、
//!   `crates/yeban-model/src/ids.rs`（`EntityId` 的字典序即文本序）
#![forbid(unsafe_code)]
//!
#![deny(missing_docs)]

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod dither;
// 离线导出里的**音量自动化**：模型层唯一求值入口 + 5 ms 平滑 + R55 换域。
// 两个导出（MCP 的 `yeban_render_master` 与 app 的 `--export-wav`）共用这一份。
pub mod audio_clip_transform;
pub mod automation;
pub mod clip_source;
// 母带导出的**LRA 测量**与**响度归一化预设**（本 crate 新增; 补 `yeban-dsp` 侧
// `N4`（LRA 未实现）与仓库里"没有响度归一化"这两个缺口, 见该模块头的规范状态一节）。
pub mod mastering;
// 账本第 283/284 轮：编解码已**下移**到独立 crate `yeban-midi`（MCP 也能依赖它, 见该 crate 的文档）。
// 这里**再导出**同一个模块 ⇒ `yeban_render::midi::*` 的既有调用方（app 与其判据）一行不改。
pub use yeban_midi::midi;
// 每轨插入链的**离线投影与运行态**（通道条：增益/EQ/低通 ＋ Freeverb ＋ 卷积混响）。
//
// ⚠ 这是 `crates/yeban-engine/src/insert.rs` 投影规则的**副本** —— `yeban-mcp` 不能
// 依赖引擎（`scripts/gates/check_mcp_dependency_direction.py`），而本 crate 已依赖
// `yeban-dsp`（DSP 本体是同一份）。待办：把投影下移到 `yeban-dsp`，见模块头 §0。
pub mod inserts;
pub mod pdc;
pub mod phase_align_auto;
pub mod render;
/// 整曲多层可视化总览图 Phase 1：工程 → 离线总线音频（内存缓冲）→ dsp
/// 四层分析 + 整曲哈希缓存（设计稿 `yeban-songmap-design.md` §9 / §11）。
pub mod song_overview;
// ⭐ `ADR-0011`：引擎音色源（本 crate 里碰 `yeban-engine` 的两个模块之一；
// 另一个是 `plugin_source`，它只读调度表类型，不复制引擎音色逻辑）。
// CLI 的 `export_wav` 与 MCP 的 `yeban_render_master` 共用这一份 —— ⛔ 不写第二份音源。
pub mod engine_source;
// ⭐ ADR-0069 一期：插件轨音源（轨 MIDI → 宿主乐器 → 音频；只读调度表，不碰引擎音色）。
pub mod lossy;
pub mod plugin_effect;
pub mod plugin_hosting;
pub mod plugin_source;
pub mod rf64;
pub mod rng;
pub mod sum;
// 与 `midi` 同理：VLQ 编解码随 SMF 一起下移到 `yeban-midi`，此处再导出以保持路径可用。
pub use yeban_midi::vlq;
pub mod wav;
// **响度计量**（`ITU-R BS.1770-4` 的 K 加权 + 门限积分）住在本 crate 早已依赖的
// `yeban-dsp` 里。这里**再导出同一个模块**，而不是让 `yeban-mcp` 直接加一条
// `yeban-dsp` 依赖边：`scripts/gates/check_mcp_dependency_direction.py` 明文禁止 MCP
// 直接依赖音频栈，而"把共享件下移到 model 级 crate"这条路对本切片不成立
// —— 响度是 DSP 数学（K 加权双二阶 + 门限积分），不是数据模型。
//
// 于是路径是：`yeban-render`（MCP 已依赖）**转发** `yeban-dsp` 的**同一份**实现。
// 这不是第二份实现：`D46` 的"不许有第二份求值"管的是语义复制，这里一个表达式都没有
// 复制（详见 `crates/yeban-mcp/src/domain/render.rs` 的"响度目标"一节）。
pub use yeban_dsp::loudness;
// 实验性 Ableton Live Set (`.als`) 导出 [ARCH-FMT-002] [ROAD-M4-007]：
// **只在非默认 feature `experimental-als-export` 下存在**（AGENTS.md §2 红线 6）。
// 默认构建既不编译这个模块, 也不把 `flate2` 链进依赖图 —— 判据是
// `cargo check -p yeban-render`（默认）与 `--features experimental-als-export` 都能编过,
// 而 `cargo tree -p yeban-render` 在默认构建里没有 `flate2`。
#[cfg(feature = "experimental-als-export")]
pub mod als;
// 实验性 Logic Pro (`.logicx`) bundle 导出 [ARCH-FMT-002] [ROAD-M4-007]：
// **只在非默认 feature `experimental-logic-export` 下存在**（AGENTS.md §2 红线 6）。
// 与 `als` 不同, 本 feature **没有可选依赖**（bplist00 编码器是本 crate 自研的）,
// 因此默认构建与带 feature 构建的 `cargo tree -p yeban-app -e normal --locked` 逐包相同。
//
// ⚠ `experimental-logic-import`（只读探针, #143）**也**需要编译本模块：它复用
// [`logic::decode_note_lines`] 与记录头/标记常量，⛔ 不复制第二份音符事件行模型。
// 两个 feature 都**不是默认**，默认构建里本模块仍然一位不存在。
#[cfg(any(
    feature = "experimental-logic-export",
    feature = "experimental-logic-import"
))]
pub mod logic;
// 实验性 Logic Pro (`.logicx`) bundle 的**只读读取器** [ARCH-FMT-002] / #143 / #149：
// 只在非默认 feature `experimental-logic-import` 下存在。它读 Apple 演示工程的
// `ProjectInformation.plist` / `MetaData.plist` / `ProjectData`，数出实测读数，
// 并把可导入区域/音符交给 `yeban-app` 的导入器；**不写**工程、demo 或任何文件。
#[cfg(feature = "experimental-logic-import")]
pub mod logic_read;
