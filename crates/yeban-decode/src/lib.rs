//! # yeban-decode — 离线解码与高精重采样
//!
//! 把"一个文件"变成"一个内容寻址的不可变 PCM 资产"：`symphonia` 负责容器解封装与
//! 采样解码，`rubato` 负责 44.1k / 48k / 96k 互转，`yeban-model` 负责内容寻址。
//!
//! ## 硬边界：**解码永远不在实时音频回调路径上** [ARCH-TOP-002] / [ARCH-RT-001]
//!
//! 规范 §0.1 把主进程划成五类执行上下文，本 crate 属于**第 5 类**
//! （后台任务线程池 / Background IO & Render Pool），不属于第 4 类
//! （cpal 实时音频回调线程）。这不是"实现风格"，是接口形状：
//!
//! | 本 crate **可以** | 实时回调线程 **绝不** |
//! | :--- | :--- |
//! | 阻塞式文件 I/O、`seek` | 任何文件/网络 I/O |
//! | 堆分配（`Vec` 增长、`try_reserve`） | 任何 `malloc` / `free` / `Box::new` |
//! | 逐 packet 解码循环 | 逐样本解码 |
//! | 一次几毫秒到几秒的重采样 | 任何"按需现算"的重采样 |
//!
//! 因此本 crate 的产物是一个**不可变资产** [`DecodedAsset`]：交织 `f32` PCM +
//! 解码事实 + 内容摘要。它只暴露 `&self` 访问器，可以放进 `Arc` 后被实时线程**只读**
//! 消费（渲染量子边界上的原子指针交换由 `yeban-engine` 负责，不在本 crate 范围内）。
//!
//! 反过来说：任何"实时线程里现解码一段素材"的设计都是本 crate 的**误用**，
//! 必须先离线解码成资产。
//!
//! ## 确定性 [ARCH-DET-001]
//!
//! L1（同平台同编译器位级一致）要求"固定算法与参数、无未固定种子随机、超越函数走
//! `libm`"。本 crate 的落实方式是：
//!
//! 1. **无随机源**：全 crate 不引用任何 PRNG，也不读时钟、环境变量或线程数；
//! 2. **无超越函数**：全 crate 只有**两次** `f64` 除法 —— [`DecodedAsset::duration_seconds`]
//!    的时长换算，与 [`resample_interleaved_with_budget`] 构造重采样比例时的那一次
//!    —— 再加上 `rubato` 内部的乘加。IEEE 754 的除法是正确舍入且逐位规定的，因此这两处
//!    在 L1 与 L2 上都是同一位模式。**不需要** `libm`，因此本 crate 不依赖它；
//!    （2026-10-09 更正：本行此前只记了一次除法、并把两处混成"时长换算"，漏记了重采样
//!    比例那一处。本 crate 自己的 `f64` **运算**只在这两处：一处除法取时长，一处除法取
//!    比例。唯一的另一个 `f64` 是 `resample` 的 `MAX_RELATIVE_RATIO` 常量，它只被当作
//!    构造参数传下去，不参与本 crate 的算术。）
//! 3. **固定的重采样配置**：sinc 窗 `BlackmanHarris2`、`sinc_len = 256`、分块 1024、
//!    最大相对比例 1.0 —— 全部是 `pub const`，见 [`resample`]；
//! 4. **不启用 symphonia 的 SIMD feature**（`opt-simd-*`）：那会让解码路径依赖运行时
//!    CPU 探测，与 L1/L2 的目标相悖，也会拉入 `rustfft`；
//! 5. **可比较的指纹**：[`DecodedAsset::pcm_hash`] 把解码结果做成 SHA-256 摘要，
//!    "同输入 → 同输出"因此可以被一条断言证明，而不必逐样本比几百万个数。
//!    摘要是分块流式算的（`yeban-model` 的 `AssetHasher`），不复制样本缓冲。
//!
//! ## 支持的格式（**明确清单**）
//!
//! 规范点名的两类（`ROAD-M-1-004`：仅保留开放的 SFZ v2 与标准 PCM WAV/FLAC）在
//! 本 crate 里落在 **WAV + FLAC** 上，另外保留 symphonia 上游默认集里的
//! **OGG / Vorbis / ADPCM**。逐条理由与"哪些是构造的字节真的测过、哪些只是代码路径存在"
//! 见 `docs/ledger/decode-core-notes.md` §3。上游的 Matroska、MP3、AAC、ALAC、AIFF、CAF、
//! ISO-MP4 一律**不启用**。
//!
//! ## 资源上限（[`limits::PcmBudget`]）—— **安全闸门 + 内存预算**（`HD-24`）
//!
//! 改建前这里是两个写死的 2 GiB 常量，`MAX_PCM_BYTES` 在 96 kHz 立体声下只够约
//! 46 分钟（96 kHz 8 声道只有约 11.6 分钟）⇒ 长工程必撞墙。改建后的口径：
//!
//! | 口径 | 默认值 | 依据 |
//! | :--- | :--- | :--- |
//! | 输入容器字节 | PCM 预算 + 1 MiB | 换算自 PCM 预算 + [`limits::CONTAINER_OVERHEAD_BYTES`] |
//! | 解码后交织 `f32` PCM | 96 kHz 立体声 **3 小时** = 96 kHz 8 声道 **45 分钟** | 产品要求推导，见 [`limits`] 模块文档 |
//! | 声道数 | 64 | [`limits::DEFAULT_MAX_CHANNELS`]（7.1 的 8 倍余量，挡畸形声明） |
//! | 采样率 | 768 kHz | [`limits::DEFAULT_MAX_SAMPLE_RATE`]（DXD 之上再留一倍） |
//! | 时长 | 6 小时 | [`limits::DEFAULT_MAX_DURATION_SECS`]（低采样率 × 少声道的独立 backstop） |
//! | 重采样比例 | 1 000×（输出率 / 输入率） | [`limits::DEFAULT_MAX_RESAMPLE_RATIO`]（真实域内最宽转换 8 kHz → 768 kHz = 96× 的 10 倍余量） |
//!
//! 上表**六道**闸门**各自独立**、全部发生在**分配之前**；判定是闭区间（恰好等于上限
//! 通过）。前四道（PCM 字节 / 声道数 / 采样率 / 时长）由 [`limits::check_layout`] 判定，
//! 第五道（输入容器字节）由 [`limits::check_input_len`] 在打开与探测之前判定，第六道
//! （重采样比例）由 [`limits::check_resample_ratio`] 在重采样入口判定 —— 它只在重采样
//! 路径上有意义，因为**比例是重采样工作集的唯一放大来源**：`rubato` 的异步 sinc 在任何
//! 输入长度上都要按 `(CHUNK_FRAMES + SINC_LEN/2) × 比例` 准备输出缓冲，而其他五道闸门
//! 都不度量它（合法上界 1 Hz → 768 kHz 下，**1 帧**输入会要求 3.54 GB，时长闸门按输出率
//! 折算只有 1 153 秒）。"每一道都能单独把输入挡下"由 `limits` 的判据逐道钉住
//! （`every_budget_gate_trips_on_its_own`、`input_byte_budget_is_enforced` 与
//! `the_resample_ratio_cap_is_closed_and_reads_the_callers_budget`）。
//! 预算显式可配置（[`DecodeOptions::budget`]、`resample_interleaved_with_budget`），
//! 并且一律用 `Vec::try_reserve` 把"分配器拒绝"变成错误而不是 abort —— 畸形输入
//! 不能把进程吃掉 [ARCH-SEC-003]。
//!
//! **为什么不自动探测可用内存**：那会让"同输入 → 同输出"（[ARCH-DET-001]）变成运行
//! 机器的函数。默认值是**有依据的常量**，应用层按自己的内存情况显式调大/调小。
//!
//! ## 不可信输入边界零 panic
//!
//! 畸形文件、截断流、未知编码、声明与实际不符，全部返回 [`DecodeError`]。
//! **浮点容器里的非有限样本（NaN / ±∞）算畸形输入**：IEEE float 的 `data` 块体是任意
//! 字节，而一份含 NaN 的资产会顺着渲染链毒化整条混音总线，下游没有任何一处能把它变回
//! 有限值 ⇒ 解码入口拒绝它（整型格式不可能产出非有限值，因而不受影响）。判据
//! `decode::tests::a_float_container_with_non_finite_samples_is_refused`。
//! 本 crate 的**非测试代码**里没有 `unwrap` / `panic!`，也没有输入驱动的切片索引；
//! 唯一的 `expect` 落在 [`limits::PcmBudget::default`] 的**编译期常量**推导上（两条产品
//! 要求换不出 `u64` 字节数是构建期缺陷，不是输入的函数）。输入驱动的路径全部走 `Result`。
//!
//! 这条保证的**落点**是 `decode` 的 RIFF 预检：上游 symphonia 有两处未检查算术
//! （`symphonia-format-riff` 的 `wave/chunks.rs` 第 100 行 `u16` 乘法、第 690 行 `u32`
//! 移位），预检必须在探测之前挡住**两者**，而且对**每一种源**都必须真的跑到（不可回退的
//! 源先被整份读进内存，见 [`decode::decode_source`] 的文档）。
//!
//! ## 模块地图
//!
//! | 模块 | 职责 | 第三方依赖 |
//! | :--- | :--- | :--- |
//! | [`decode`] | 路径 / 内存 / `Read + Seek` → [`DecodedAsset`] | symphonia |
//! | [`asset`] | 解码事实、`PcmFormat`、CAS 索引、`pcm_hash` | yeban-model |
//! | [`resample`] | 44.1k / 48k / 96k 互转与长度契约 | rubato |
//! | [`duration`] | 声明帧数 vs 解出帧数的对账 | 无 |
//! | [`limits`] | 尺寸预算与长度算术 | 无 |
//! | [`error`] | 统一错误类型与 symphonia 错误映射 | thiserror |
//!
//! [`duration`] 与 [`limits`] 是**零第三方依赖**的纯逻辑层，可以脱离 symphonia/rubato
//! 单独编译执行（本机验证方式见 notes §7）。
//!
//! ## 内存安全
//!
//! 本 crate 全程不需要 `unsafe`，因此按 AGENTS.md §2 红线 8 的"更好的状态"要求显式
//! `#![forbid(unsafe_code)]`（该红线只点名了 model/theory/dsp/render 四个 crate，
//! 这里是主动加严）。
//!
//! 规范来源 (Normative): `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §0.1/§5.1/§5.3/§10.2、
//! `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` `ROAD-M-1-004`、
//! `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md` D5/D20/D21。

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod asset;
pub mod decode;
pub mod duration;
pub mod error;
pub mod limits;
pub mod resample;
pub mod trim;

#[cfg(test)]
mod propcheck;

// ⚠ `testfix` 是**判据夹具**，⛔ 不是产品 API：默认只在单元测试里编译；
// `test-fixtures` feature 让**下游 crate 的集成判据**也能用同一份夹具构造器
// （`#223`：`yeban-mcp` 的 FLAC/OGG 读取判据）。`#[doc(hidden)]` 把它挡在文档之外。
#[cfg(any(test, feature = "test-fixtures"))]
#[doc(hidden)]
pub mod testfix;

pub use asset::{
    DecodeFacts, DecodeTags, DecodedAsset, ImportedAsset, PcmFormat, asset_index, import_bytes,
    import_path,
};
// `AssetHash` / `AssetHasher` 住在 `yeban-model`（[MODEL-AST-007]），但它们是本 crate
// **公共 API 形状**的一部分：`DecodedAsset::pcm_hash` / `ImportedAsset::asset_hash` 都
// 返回 `AssetHash`，`pcm_hash` 内部就是对 `AssetHasher` 的分块喂入。重新导出一次，
// 调用方（含本 crate 的集成判据）因此不必自己声明 `yeban-model` 依赖就能写出类型。
pub use decode::{
    DecodeOptions, MeasuredSource, MediaProbe, MonoSample, decode_bytes, decode_mono_channel0,
    decode_path, decode_reader, decode_source, probe_path,
};
pub use duration::{Mismatch, Reconciliation, effective_tolerance, encoder_tolerance, reconcile};
pub use error::{DecodeError, DecodeResult};
pub use limits::PcmBudget;
pub use resample::{
    resample_asset, resample_asset_with_budget, resample_interleaved,
    resample_interleaved_with_budget,
};
pub use trim::trim_span;
pub use yeban_model::{AssetHash, AssetHasher};
