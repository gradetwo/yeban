//! 解码预算与长度算术 —— **零第三方依赖**的纯逻辑层。
//!
//! 为什么单独一层：这些判据决定"畸形输入会不会把进程吃掉"，它们必须在**不编译
//! symphonia / rubato** 的前提下就能被逐条跑红跑绿。本模块只用 `core`/`alloc`/`std`，
//! 因此可以用
//! `rustc --edition 2024 --test` 把本文件单独编成测试二进制在本机执行
//! （见 `docs/ledger/decode-core-notes.md` §7 的验证范围声明）。
//!
//! 规范来源 (Normative):
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.1 [ARCH-DET-001]：重采样必须
//!   "同输入 → 同输出"，所以长度契约只用**精确有理数整数运算**表达，不引入任何浮点
//!   或超越函数（`libm` 都不需要）；同一条契约也是"预算不随运行机器变化"的依据（见下）；
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §10.2 [ARCH-DSP-002]：
//!   44.1k/48k/96k 互转的输入输出长度关系；
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.3 [ARCH-SEC-003]：不可信输入的
//!   资源上限**必须仍然生效**（本模块是解码侧的落点）。注意：该条文的"单个解压条目
//!   ≤ 2 GB"约束的是**容器层**（`yeban-model` 的归档解包），不是解码侧的读缓冲
//!   —— 两者的信任上下文不同，改建前把同一个数字沿用到解码侧属于口径混淆。
//!
//! ## 上限的定性（`HD-24` 结论）：安全闸门 + 内存预算，**不是**实现限制
//!
//! 改建前这里是两个写死的 2 GiB 常量；`MAX_PCM_BYTES` 在 96 kHz 立体声下只够约
//! 46 分钟、96 kHz 8 声道下只够约 11.6 分钟 ⇒ 长工程必撞墙。逐条核对之后，
//! 它的正确定性是：
//!
//! 1. **它是安全闸门** —— 防止不可信输入（畸形声明、炸弹式头字段）把堆吃光，
//!    所以**不能删**；
//! 2. **它不是实现限制** —— 没有任何代码路径要求"单个缓冲 ≤ 2 GiB"：PCM 容器是
//!    `Vec<f32>`（只受地址空间限制）、算术全程 `u64`/`u128` + `checked_mul`、
//!    `rubato` 只吃切片。2 GiB 是从 [ARCH-SEC-003] 的**归档单条目**上限借来的数字
//!    （原文自述"同一个数字只在一个地方被裁决"），是**口径一致性**的选择，
//!    不是从解码行为推导出来的；
//! 3. 所以正确形态是 [`PcmBudget`]：**显式可配置 + 默认值有依据 + 与"可用内存"相关**。
//!
//! ## 默认值怎么来的（可被判据复算）
//!
//! 默认预算由**产品要求**推导，而不是拍一个数字：覆盖一次 **96 kHz 立体声 3 小时**
//! 的整场工程（`HD-24` 点名的长工程场景），并且不小于 **96 kHz 8 声道 30 分钟**；
//! 两者取字节数较大者。由此得到的三条等价关系（判据逐条复算，见 `#[cfg(test)]`）：
//!
//! | 布局 | 同一预算折算的时长 |
//! | :--- | :--- |
//! | 96 kHz 立体声 | **3 小时**（定义值） |
//! | 96 kHz 8 声道 | **45 分钟**（= 3 h × 2/8，改建前只有 11.6 分钟） |
//! | 48 kHz 立体声 | **6 小时**（字节上允许 6 h，但会被时长闸门卡在 6 h 整） |
//!
//! **为什么不自动探测可用内存**：那会让"同输入 → 同输出"（[ARCH-DET-001]）依赖运行
//! 机器 —— 同一个文件在一台机器上解码成功、在另一台上被预算拒绝，于是资产内容变成
//! 环境函数。预算值由**调用方**显式给出（应用层最清楚自己有多少内存），本 crate 只
//! 提供有依据的默认值，以及 [`PcmBudget::for_layout`] 这个"从产品要求反推预算"的构造。
//!
//! ## 峰值内存（本模块能证明的上界）
//!
//! `check_layout` 通过 ⇒ `frames × channels × 4 ≤ max_pcm_bytes`。解码期峰值 ≈ 1 份
//! 资产；重采样期峰值 ≈ 资产 + 输出（≈ 2 份，见 [`crate::resample`]）；
//! [`DecodedAsset::pcm_hash`](crate::asset::DecodedAsset::pcm_hash) 的峰值**与样本数
//! 无关** —— 它按定长分块喂摘要，暂存缓冲是固定大小的一块栈空间，不再复制整份样本。
//! 因此 `max_pcm_bytes` 是**单份 PCM** 的预算，不是进程峰值；调用方按需放大。
//!
//! ⚠ 2026-10-09 追加的例外：`decode_source` 收到一个**不可回退**的源
//! （`is_seekable() == false`，例如指向 FIFO 的 `File`）时会先把整份输入读进内存，因此
//! 那条路径的峰值还要再加**一份输入容器字节**（上限是 `max_input_bytes`）。可回退的源
//! 不受影响 —— 本 crate 的三个入口给出的都是可回退的源。见
//! [`crate::decode::decode_source`] 的文档。
//!
//! ⚠ 2026-10-09 更正：本段此前写"`pcm_hash` 另需一份与样本等长的字节缓冲"，那是
//! `ccee870` 把该路径改成流式**之前**的事实，改完后没有回写这里。同一份更正也已写进
//! `docs/ledger/decode-limits-notes.md` 的 §8 更正注（本 crate 不改该文件）。
//!
//! ## 重采样工作集：为什么比例本身必须是一道闸门
//!
//! `rubato` 的异步 sinc 重采样器在**任何**输入长度上都要按"一个处理分块 + 半个滤波器"
//! 准备输出缓冲。那两项是**输入**帧数：`CHUNK_FRAMES + SINC_LEN/2` = 1 152 帧。折算到
//! **输出**侧就是 `1 152 × 比例` 帧，**与输入有多少帧无关**（实测：1 帧、1 000 帧、
//! 4 096 帧输入在同一个比例下的"要求帧数 − 理想输出帧数"是同一个数）。
//!
//! 于是比例成了资源放大的**唯一**来源。合法参数的上界是 1 Hz → 768 kHz（比例 768 000）：
//! 那时**1 帧**输入要求 `885 504 010` 帧 = `3 542 016 040` 字节的输出缓冲，而
//! [`check_layout`] 的四道闸门一道都不挡它 —— 时长闸门按 `frames / 输出率` 算（1 153 秒，
//! 远低于 6 小时），字节闸门是 96 kHz 立体声 3 小时的 `8 294 400 000` 字节。
//!
//! 因此本模块把比例抽成一道**独立闸门**：[`PcmBudget::max_resample_ratio`] +
//! [`check_resample_ratio`]。它只读调用方声明的两个采样率，所以在**任何分配之前**判定，
//! 也不依赖 `rubato` 的任何行为。它**只拒绝**，不改动任何被放行的输出 —— 被放行的那一份
//! 输出与闸门存在之前**逐位相同**。
//!
//! 边界: 本模块**不做**任何 I/O、不持有缓冲、不知道 symphonia 的存在。它只回答
//! "这个尺寸/这个长度是否在预算内"。

use std::error::Error;
use std::fmt;

// ---------------------------------------------------------------------------
// 默认预算的**推导输入**（全部是产品要求，不是实现细节）
// ---------------------------------------------------------------------------

/// 默认预算的第一档参考采样率：96 kHz（`HD-24` 点名的最坏采样率）。
pub const DEFAULT_REFERENCE_RATE: u32 = 96_000;

/// 默认预算的第一档参考声道数：2（立体声整场工程）。
pub const DEFAULT_REFERENCE_CHANNELS: u16 = 2;

/// 默认预算的第一档时长要求：3 小时（一次整场录音/工程）。
pub const DEFAULT_REFERENCE_SECONDS: u64 = 3 * 60 * 60;

/// 默认预算的第二档参考声道数：8（多声道母带/现场分轨）。
pub const DEFAULT_MULTITRACK_CHANNELS: u16 = 8;

/// 默认预算的第二档时长要求：30 分钟。
pub const DEFAULT_MULTITRACK_SECONDS: u64 = 30 * 60;

/// 时长闸门的默认值：6 小时。
///
/// 为什么需要一个**与字节无关**的时长闸门：低采样率 × 少声道的素材"字节便宜、时间
/// 昂贵"（44.1 kHz 单声道 6 小时只有约 3.8 GiB PCM），单靠字节预算会允许任意长的
/// 时间轴。6 小时是这样选的：它**故意松于**默认字节预算在 96 kHz 立体声下的 3 小时
/// （那里字节先跳闸），又**故意紧于**默认字节预算在 44.1 kHz 立体声下的约 6.53 小时
/// （那里时长先跳闸）。超过 6 小时的素材是有意的例外，应由调用方显式给预算。
pub const DEFAULT_MAX_DURATION_SECS: u64 = 6 * 60 * 60;

/// 容器开销余量：1 MiB。
///
/// 用于把"PCM 字节预算"换算成"输入字节预算"：WAV/RIFF 的块头、FLAC 的元数据块、
/// Ogg 的页头都远小于这个数（未压缩 WAV 只多 44 字节量级），留 1 MiB 是为了容纳
/// 合法但啰嗦的元数据块，而不是给"压缩容器比 PCM 还大"这种情况开口子。
pub const CONTAINER_OVERHEAD_BYTES: u64 = 1024 * 1024;

/// 默认声道数闸门：64。
///
/// 本 crate 启用的容器（WAV/FLAC/Ogg）的常见布局最多到 7.1（8 声道），64 留了 8×
/// 余量；它同时是"畸形文件声明 65535 声道"在 `frames × channels` 乘法之前的硬上界。
pub const DEFAULT_MAX_CHANNELS: u16 = 64;

/// 默认采样率闸门：768 kHz（DXD 级别之上再留一倍余量）。
pub const DEFAULT_MAX_SAMPLE_RATE: u32 = 768_000;

/// 默认重采样**比例**闸门：`1_000`（单位是"输出率 / 输入率"的倍数）。
///
/// 为什么需要它：`rubato` 的异步 sinc 在每个处理分块上都要按"一个分块 + 半个滤波器"
/// 准备输出缓冲，折算到**输出**侧就是 `CHUNK_FRAMES + SINC_LEN/2` = 1 152 帧 × 比例 ——
/// 与输入帧数无关。极端比例（1 Hz → 768 kHz 是 768 000×）会让**1 帧**输入要求约 3.54 GB。
/// 见 [`PcmBudget::max_resample_ratio`] 与 [`check_resample_ratio`]。
///
/// 1 000 是这样选的：本 crate 的采样率域是 `(0, 768 kHz]`，而**真实音频**的最低标准采样率
/// 是 8 kHz（ITU-T G.711 的电话带宽），所以域内最宽的真实转换是 8 kHz → 768 kHz = **96×**。
/// 1 000× 是它的**十倍**余量 —— 这道闸门是安全闸门而不是实现限制（见模块文档），因此它
/// 只拒绝 `输出率 > 1 000 × 输入率` 的采样率对（在 768 kHz 的上限下就是"输入率低于
/// 768 Hz"），而那正是资源放大的唯一来源。1 000× 同时把
/// 重采样器的额外工作集钉在 `1 152 × 1 000 = 1 152 000` 帧：单声道 `4 608 000` 字节，
/// 声道数上限（64）下 `294 912 000` 字节。
pub const DEFAULT_MAX_RESAMPLE_RATIO: u64 = 1_000;

/// `seconds` 秒 × `channels` 声道交织 `f32` PCM 的精确字节数。
///
/// 全程 `u128` 中间量，因此**不会回绕**；超出 `u64` 或任一参数为 0 时返回 `None`。
/// 这是默认预算与 [`PcmBudget::for_layout`] 的**唯一**换算函数 —— "为什么是这个数"
/// 因此可以被判据按同一条公式复算。
#[must_use]
pub const fn pcm_bytes_for(seconds: u64, sample_rate: u32, channels: u16) -> Option<u64> {
    if seconds == 0 || sample_rate == 0 || channels == 0 {
        return None;
    }
    let frames = seconds as u128 * sample_rate as u128;
    let samples = frames * channels as u128;
    let bytes = samples * 4; // 交织 f32，每个样本 4 字节
    if bytes > u64::MAX as u128 {
        return None;
    }
    Some(bytes as u64)
}

// ---------------------------------------------------------------------------
// T-FIX-352：ARA 会话专属预算（GUI 与 MCP 共用同一组常量）
// ---------------------------------------------------------------------------

/// 单会话解码时长上限：10 分钟。48 kHz 立体声 10 分钟的驻留约
/// 230 MB（交织 f32）+ 230 MB（按声道拆列）= 460 MB，与 issue 的
/// 实测测算一致；更长的一概拒绝，⛔ 不静默截断。
pub const ARA_SESSION_MAX_SECONDS: u64 = 10 * 60;

/// 单会话交织 f32 PCM 字节上限：256 MiB。48 kHz 立体声 10 分钟
/// = 230 MB，留约 11% 余量；96 kHz 立体声 10 分钟 = 460 MB，被这道
/// 字节闸拦下（与 10 分钟闸取小者）。
pub const ARA_SESSION_MAX_PCM_BYTES: u64 = 256 * 1024 * 1024;

/// 单会话输入容器上限（解码前的磁盘文件长度）。
pub const ARA_SESSION_MAX_INPUT_BYTES: u64 = ARA_SESSION_MAX_PCM_BYTES + CONTAINER_OVERHEAD_BYTES;

/// 全部 ARA 会话的驻留内存总上限：2 GiB。64 个 1 小时会话在旧口径下
/// 约 177 GB，这里把总量压到 4 个 48 kHz/10 分钟会话的量级。
pub const ARA_TOTAL_SESSION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 驻留放大系数：16-bit 立体声 wav 的磁盘字节 → 解码后两份 f32
/// （交织 + 按声道拆列）的最坏驻留字节，恰好 4×。
pub const ARA_RESIDENCY_FACTOR: u64 = 4;

/// ARA 解码预算（与全局默认预算脱钩，⛔ 不再吃 96 kHz 立体声 3 小时）。
#[must_use]
pub const fn ara_decode_budget() -> PcmBudget {
    PcmBudget::new(
        ARA_SESSION_MAX_INPUT_BYTES,
        ARA_SESSION_MAX_PCM_BYTES,
        8,
        96_000,
        ARA_SESSION_MAX_SECONDS,
        DEFAULT_MAX_RESAMPLE_RATIO,
    )
}

/// 解码分配之前的预算先行检查（GUI 与 MCP 同一口径）。
///
/// `file_bytes` 是磁盘文件长度，`active_bytes` 是当前全部会话的驻留字节。
/// 返回本次会话**保守估计**的驻留字节，超限返回给用户的完整原因。
pub fn ara_preflight(file_bytes: u64, active_bytes: u64) -> Result<u64, String> {
    if file_bytes > ARA_SESSION_MAX_INPUT_BYTES {
        return Err(format!(
            "ARA 音频 {file_bytes} 字节超过单会话上限 {ARA_SESSION_MAX_INPUT_BYTES} 字节（{} 秒 / {} MiB PCM），拒绝解码",
            ARA_SESSION_MAX_SECONDS,
            ARA_SESSION_MAX_PCM_BYTES / (1024 * 1024)
        ));
    }
    let estimate = file_bytes.saturating_mul(ARA_RESIDENCY_FACTOR);
    let total = active_bytes.saturating_add(estimate);
    if total > ARA_TOTAL_SESSION_BYTES {
        return Err(format!(
            "ARA 会话总驻留 {total} 字节超过上限 {ARA_TOTAL_SESSION_BYTES} 字节（本次估计 {estimate} + 已有 {active_bytes}），拒绝解码"
        ));
    }
    Ok(estimate)
}

/// 一次解码的资源预算（**安全闸门**）。
///
/// 这是 `HD-24` 的落地形态：改建前的两个写死常量被删除，所有使用点都必须拿到一个
/// 显式的预算值。默认值见 [`PcmBudget::default`]（由产品要求推导，见模块文档）。
///
/// 语义约定：
/// - 六道上限（输入字节 / PCM 字节 / 声道数 / 采样率 / 时长 / 重采样比例）**各自独立**生效，
///   且判定全部发生在**分配之前**；
/// - 判定是闭区间：恰好等于上限**通过**，超出一个单位即 [`LimitViolation`]；
/// - 预算为 0 是合法的（等价于"拒绝一切非空资产"），用于调用方主动收紧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmBudget {
    /// 单个输入容器（磁盘文件/内存切片）的字节上限。
    pub max_input_bytes: u64,
    /// 解码后**交织 f32 PCM** 的字节上限。
    pub max_pcm_bytes: u64,
    /// 声道数上限。
    pub max_channels: u16,
    /// 采样率上限 (Hz)。
    pub max_sample_rate: u32,
    /// 单次解码允许的音频时长上限（秒）。与声道数无关，因此能独立约束"低采样率 ×
    /// 少声道但极长"的素材。
    pub max_duration_secs: u64,
    /// 重采样**比例**上限（输出率 / 输入率，闭区间）。唯一判定点是
    /// [`check_resample_ratio`]，只有重采样入口会用到它。
    ///
    /// 为什么比例需要自己的一道闸门：`rubato` 的异步 sinc 在**任何**输入长度上都要按
    /// "一个处理分块 + 半个滤波器"（`CHUNK_FRAMES + SINC_LEN/2` = 1 152 个**输入**帧）
    /// 准备输出缓冲，折算到输出侧就是 `1 152 × 比例` 帧 —— 与输入帧数无关。所以比例
    /// 是资源放大的唯一来源，而它不在其他任何一道闸门的度量里：时长闸门按输出率折算
    /// （极端比例下反而"显得很短"），字节与声道闸门只管输出那一份。
    ///
    /// 默认值见 [`DEFAULT_MAX_RESAMPLE_RATIO`]；取 `u64::MAX` 等于**关掉**这道闸门。
    /// 判据 `the_resample_ratio_cap_is_closed_and_reads_the_callers_budget` 钉住它的
    /// 语义，`the_resample_ratio_cap_bounds_the_resampler_working_set` 钉住它挡下的那个资源。
    pub max_resample_ratio: u64,
}

impl PcmBudget {
    /// 逐字段构造。
    #[must_use]
    pub const fn new(
        max_input_bytes: u64,
        max_pcm_bytes: u64,
        max_channels: u16,
        max_sample_rate: u32,
        max_duration_secs: u64,
        max_resample_ratio: u64,
    ) -> Self {
        Self {
            max_input_bytes,
            max_pcm_bytes,
            max_channels,
            max_sample_rate,
            max_duration_secs,
            max_resample_ratio,
        }
    }

    /// 交织 `f32` 样本总数上限（由 [`PcmBudget::max_pcm_bytes`] 换算）。
    #[must_use]
    pub const fn interleaved_samples_limit(&self) -> u64 {
        self.max_pcm_bytes / 4
    }

    /// 时长闸门在 `sample_rate` Hz 下的**帧数上界**：`max_duration_secs × sample_rate`。
    ///
    /// 这是 [`check_layout`] 判定顺序里那道独立时长闸门的**唯一**数值来源。单独抽出来的
    /// 理由是"边解边判"：只按声明帧数预检、再在解完之后终检的实现，会让一个**没有声明
    /// 帧数**的输入（`declared_frames == None`）被字节预算而不是时长预算约束住 —— 于是
    /// "6 小时"这道闸门在峰值内存上等于不存在（实测：44.1 kHz 立体声下字节预算允许
    /// 约 6.53 小时，8 kHz 单声道下允许约 75 小时）。解码循环必须能逐包用同一条公式
    /// 判定，否则两处判定会各自漂移。
    ///
    /// 乘法在 `u128` 里做，因此**不会回绕**；乘积超出 `u64` 表示范围时返回 `u64::MAX`
    /// （等价于"这道闸门在此采样率下不构成约束"，与 [`check_layout`] 在 `u128` 里比较
    /// 的结论一致）。
    #[must_use]
    pub const fn max_duration_frames(&self, sample_rate: u32) -> u64 {
        let max_frames = self.max_duration_secs as u128 * sample_rate as u128;
        if max_frames > u64::MAX as u128 {
            u64::MAX
        } else {
            max_frames as u64
        }
    }

    /// 由**产品要求**反推一个预算：至少容纳 `seconds` 秒的 `sample_rate` Hz
    /// `channels` 声道素材。
    ///
    /// 返回的预算**恰好**允许该布局（声道数/采样率/时长三个闸门都设成要求值，
    /// PCM 字节数设成要求值的精确字节数），因此"要求内的素材一定进得来"是构造上
    /// 成立的，而不是靠调数字。任一参数为 0 或字节数超出 `u64` 时返回 `None`。
    ///
    /// ⚠ **比例上限与会话要求无关，恒为全局默认**（[`DEFAULT_MAX_RESAMPLE_RATIO`]，
    /// `2026-10-10` 由裁决 `R32` 写明）。这个字段**不**随 `seconds` / `sample_rate` /
    /// `channels` 推导：它是一个全局安全帽，按调用方包络放宽会削弱资源保护
    /// （[ARCH-SEC-003]）。因此本函数"恰好允许该布局"这句话覆盖的是**单一采样率上的
    /// 素材**，而**不**承诺"包络内的任意采样率对都能转换" —— 例如
    /// `for_layout(1, 768_000, 1)` 放行 1 Hz 与 768 kHz 两端各自的素材，但拒绝
    /// 1 Hz → 768 kHz 这一次转换（比例 768 000× 超过 1 000×）。判据
    /// `for_layout_pins_a_ratio_cap_that_is_narrower_than_its_own_rate_envelope`
    /// 逐项钉住这个事实，并检查本段文字仍在。
    #[must_use]
    pub fn for_layout(seconds: u64, sample_rate: u32, channels: u16) -> Option<Self> {
        let pcm_bytes = pcm_bytes_for(seconds, sample_rate, channels)?;
        Some(Self {
            max_input_bytes: pcm_bytes.saturating_add(CONTAINER_OVERHEAD_BYTES),
            max_pcm_bytes: pcm_bytes,
            max_channels: channels,
            max_sample_rate: sample_rate,
            max_duration_secs: seconds,
            max_resample_ratio: DEFAULT_MAX_RESAMPLE_RATIO,
        })
    }
}

impl Default for PcmBudget {
    /// 由两条产品要求推导的默认预算（见模块文档）：
    /// 96 kHz 立体声 **3 小时** ∪ 96 kHz 8 声道 **30 分钟**，取字节数较大者。
    ///
    /// 声道数/采样率/时长三个闸门取 [`DEFAULT_MAX_CHANNELS`] /
    /// [`DEFAULT_MAX_SAMPLE_RATE`] / [`DEFAULT_MAX_DURATION_SECS`]（对上述两条要求都是
    /// 宽松的，因此不会误伤要求内的素材）。
    ///
    /// 两个要求都是编译期常量，`pcm_bytes_for` 在此不可能失败；真失败了会在第一条
    /// 判据上炸，而不是静默退化成一个零预算。
    fn default() -> Self {
        let reference = pcm_bytes_for(
            DEFAULT_REFERENCE_SECONDS,
            DEFAULT_REFERENCE_RATE,
            DEFAULT_REFERENCE_CHANNELS,
        )
        .expect("3 h @ 96 kHz stereo must fit in u64 bytes");
        let multitrack = pcm_bytes_for(
            DEFAULT_MULTITRACK_SECONDS,
            DEFAULT_REFERENCE_RATE,
            DEFAULT_MULTITRACK_CHANNELS,
        )
        .expect("30 min @ 96 kHz 8 ch must fit in u64 bytes");
        let pcm_bytes = if reference > multitrack {
            reference
        } else {
            multitrack
        };
        Self {
            max_input_bytes: pcm_bytes.saturating_add(CONTAINER_OVERHEAD_BYTES),
            max_pcm_bytes: pcm_bytes,
            max_channels: DEFAULT_MAX_CHANNELS,
            max_sample_rate: DEFAULT_MAX_SAMPLE_RATE,
            max_duration_secs: DEFAULT_MAX_DURATION_SECS,
            max_resample_ratio: DEFAULT_MAX_RESAMPLE_RATIO,
        }
    }
}

/// 重采样所用的 sinc 滤波器长度（抽头数）。
///
/// 与 `rubato` 构造参数里的字面量 `256` 是同**一个**被钉死的值：字面量写在调用点
/// 是为了避免与上游参数位宽（`usize` vs `u32`）耦合，这里的常量负责让判据能引用它、
/// 并在判据里与上游参数对上（见 `resample.rs` 的配置判据）。
pub const SINC_LEN: u64 = 256;

/// 长度契约的相对容差：百万分之 1 000，也就是 0.1%。
///
/// `PPM` 是 "parts per million"：本常量的单位就是 ppm，换成百分比要再除以 10 000。
/// 它与 [`MIN_LEN_TOLERANCE_FRAMES`] 一起构成 [`resample_len_contract`] 的相对容差项
/// （`max(理想输出帧数 × 0.1%, 8 帧)`），再按 [`SHORT_CLIP_THRESHOLD_FRAMES`] 决定是否
/// 追加 [`SINC_LEN`]。
pub const LEN_TOLERANCE_PPM: u64 = 1_000;

/// 长度契约的绝对容差下限（帧）。防止"短片段 + 相对容差"退化成零容差。
pub const MIN_LEN_TOLERANCE_FRAMES: u64 = 8;

/// "短片段"阈值（帧）：理想输出帧数低于此值时，重采样器被裁掉的前置延迟
/// 相对整个片段不再可忽略，契约额外放宽 [`SINC_LEN`] 帧。
///
/// 这不是"放水"，而是把 `rubato` 的真实语义写进来：延迟被裁掉之后剩下的不是
/// 一个整数帧的舍入误差，而是滤波器长度量级的边界效应。
pub const SHORT_CLIP_THRESHOLD_FRAMES: u64 = 4_096;

/// 声明的帧数与解出的帧数的**基线**容差：**0 帧**。
///
/// 本 crate 对 PCM/FLAC 仍要求逐帧相等；调用方给的是下限，解码器在
/// `Track::delay` / `Track::padding` 真的上报时会把生效容差抬到
/// `delay + padding + 1` 帧（`duration::effective_tolerance`，MP3 等 gapless
/// 容器的合法端点舍入）。没有这两个字段 ⇒ 仍是 0，不放水。
pub const DURATION_TOLERANCE_FRAMES: u64 = 0;

/// 解码循环里允许的"连续不推进"包数上限。
///
/// 存在的理由是一个**实测到的上游行为**，不是假想的防御：RIFF 解封装用**声明的**
/// `data` 块长度算 `data_end_pos`（源码 `symphonia-format-riff-0.6.1/src/common.rs:475`
/// 与 `wave/mod.rs:145`），`next_packet` 又只按 `data_end_pos - pos` 判断"还有多少块"
/// （`common.rs:404-408`）。于是一个"`data` 头完整、但数据体被截断"的 WAV 会让
/// `pos` 停住不动、每轮都返回**空包**，而 `read_boxed_slice` 对 EOF 是**截短返回**
/// 而不是报错（`symphonia-core-0.6.1/src/io/mod.rs:553-584`）。
/// 结果是"解析器不报错、也不推进"——没有这道闸门，解码线程会**永远转下去**。
///
/// **2026-10-08 实测更正**：上面推出来的那条路径**没有复现**。同一形状的输入
/// （44 字节头 + 64 字节真实样本，`data` 声明 65535 字节）在三次运行里都返回
/// `Err(Io(UnexpectedEof))`，耗时 25–83 µs：symphonia 的 `MediaSourceStream` 在底层
/// 真实字节耗尽时把 EOF 报给 `next_packet`，而不是持续返回空包。把 `decode.rs` 的
/// 记账停掉后读数**逐字相同**。因此本闸门的正当性目前是"防御一个**未复现**的上游
/// 路径"，不是"已复现的挂死"；见 [`IdleGuard`] 的覆盖现状声明。原数字保留不改写。
///
/// 1024 这个数字对合法输入是极宽松的：WAV / FLAC 的音频包之间最多夹几个非音频包，
/// 不可能连续 1024 个包一帧音频都不出。而任何"不推进"的病态输入都会在 1024 轮内被拒。
///
/// **2026-10-10 起这条数字有端到端读数**：1024 个"读端收下、解码器拒收"的 FLAC 包
/// ⇒ `Err(EmptyStream)`（闭区间内侧），1025 个 ⇒ `Err(Malformed)`（越界一档）。
/// 见 [`IdleGuard`] 的覆盖现状表。
pub const MAX_IDLE_PACKETS: u32 = 1_024;

/// "解码不推进"计数器。
///
/// 纯逻辑、零依赖，因此**闸门本身的行为可以在本机单独跑**（见 `#[cfg(test)]`）。
///
/// **覆盖现状（实测，2026-10-10 起）**：本闸门**已有**端到端判据 ——
/// `decode::tests::the_idle_guard_trips_on_1025_consecutive_bad_packets`。它用"读端收下、
/// 解码器拒收"的包把闭区间钉住：连续 1 024 次不推进 ⇒ 走完流、`Err(EmptyStream)`；
/// 第 1 025 次 ⇒ `Err(Malformed("demuxer stopped making progress…"))`。
///
/// 走上这条判据的路是 2026-10-10 实测出来的，写在这里免得下一位重走：
///
/// | 构造 | 读端行为 | `bump_idle` 次数 |
/// | :--- | :--- | :--- |
/// | 帧尾 CRC-16 被破坏 | 读端自己校验 CRC-16，**跳过整个帧**、不产出包 | **0** |
/// | 子帧类型改成规范保留值 + **正确**的 CRC-16 | 帧结构自洽 ⇒ 读端照常产出包，解码器拒收 | 每帧 1 次 |
///
/// 表里第一行是反直觉的那一格：`flac_constant_with_broken_frame_crc(spec, 1025, _)` 的
/// 读数是 `EmptyStream`（1025 帧，却一次 `bump_idle` 都没有），因此"破坏 CRC"**构造不出**
/// 本闸门的输入。第二行才是可达形状（`flac_constant_with_reserved_subframes`）。
///
/// 在此之前本段的结论是"没有端到端判据"，理由是 WAV 那条路径不复现（2026-10-08）：
/// symphonia 的 RIFF/WAVE 读端在真实字节耗尽时先返回 `UnexpectedEof`
/// （44 字节头 + 64 字节样本、`data` 声明 128 / 4096 / 65535 的实测全部是
/// `Err(Io(UnexpectedEof))`），"每轮返回空包、永不推进"没有出现。原结论因此**已被取代**，
/// 但那条 WAV 读数仍然成立（它说明"为什么要换一条路构造"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdleGuard {
    idle: u32,
}

impl IdleGuard {
    /// 全新的计数器（0 次不推进）。
    #[must_use]
    pub const fn new() -> Self {
        Self { idle: 0 }
    }

    /// 记一次"这一轮没有产出样本"，返回 `true` 表示**已经超过** [`MAX_IDLE_PACKETS`]。
    #[must_use]
    pub fn bump(&mut self) -> bool {
        self.idle = self.idle.saturating_add(1);
        self.idle > MAX_IDLE_PACKETS
    }

    /// 归零（这一轮真的产出了样本）。
    pub fn reset(&mut self) {
        self.idle = 0;
    }

    /// 当前连续不推进的包数。
    #[must_use]
    pub fn idle(self) -> u32 {
        self.idle
    }
}

/// 预算/尺寸违规。全部是"输入不可信"导致的，一律返回而非 panic。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitViolation {
    /// 输入字节数超过上限。
    InputTooLarge {
        /// 实际（或声明）的字节数。
        bytes: u64,
        /// 生效的上限。
        limit: u64,
    },
    /// 声道数为 0。
    ZeroChannels,
    /// 声道数超过上限。
    TooManyChannels {
        /// 声明的声道数。
        channels: u16,
        /// 生效的上限。
        limit: u16,
    },
    /// 采样率为 0。
    ZeroSampleRate,
    /// 采样率超过上限。
    SampleRateTooHigh {
        /// 声明的采样率。
        rate: u32,
        /// 生效的上限。
        limit: u32,
    },
    /// 时长超过预算（**与字节无关**的独立闸门）。
    DurationTooLong {
        /// 帧数。
        frames: u64,
        /// 采样率。
        sample_rate: u32,
        /// `frames / sample_rate`（整秒，仅用于报错文案）。
        seconds: u64,
        /// 生效的时长上限（秒）。
        limit_secs: u64,
    },
    /// 交织样本总数超过 PCM 字节预算（`samples × 4 > max_pcm_bytes`）。
    PcmBudgetExceeded {
        /// 帧数。
        frames: u64,
        /// 声道数。
        channels: u16,
        /// `frames × channels` 的交织样本数。
        samples: u64,
        /// 生效的样本数上限（`max_pcm_bytes / 4`）。
        limit_samples: u64,
    },
    /// `frames × channels` 在 `u64` 里溢出。
    LayoutOverflow {
        /// 帧数。
        frames: u64,
        /// 声道数。
        channels: u16,
    },
    /// 重采样**比例**超过上限（`out_rate > in_rate × limit`）。
    ///
    /// 这是一道**独立**闸门，理由见 [`PcmBudget::max_resample_ratio`]：比例是重采样工作集
    /// 的唯一放大来源，而其他五道闸门都不度量它。
    ResampleRatioTooHigh {
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
        /// 生效的比例上限（输出率 / 输入率的倍数）。
        limit: u64,
    },
    /// 向分配器申请缓冲被拒绝（`Vec::try_reserve` 失败）。
    AllocationRefused {
        /// 本次想要追加的样本数。
        samples: u64,
    },
}

impl fmt::Display for LimitViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { bytes, limit } => {
                write!(f, "input is {bytes} bytes, over the {limit}-byte cap")
            }
            Self::ZeroChannels => f.write_str("stream declares zero channels"),
            Self::TooManyChannels { channels, limit } => {
                write!(
                    f,
                    "stream declares {channels} channels, over the {limit} cap"
                )
            }
            Self::ZeroSampleRate => f.write_str("stream declares a zero sample rate"),
            Self::SampleRateTooHigh { rate, limit } => {
                write!(f, "stream declares {rate} Hz, over the {limit} Hz cap")
            }
            Self::DurationTooLong {
                frames,
                sample_rate,
                seconds,
                limit_secs,
            } => write!(
                f,
                "{frames} frames at {sample_rate} Hz is {seconds} s of audio, \
                 over the {limit_secs}-second duration cap"
            ),
            Self::PcmBudgetExceeded {
                frames,
                channels,
                samples,
                limit_samples,
            } => write!(
                f,
                "{frames} frames x {channels} channels = {samples} interleaved samples \
                 ({} bytes of f32 PCM), over the {limit_samples}-sample / {}-byte PCM budget",
                samples.saturating_mul(4),
                limit_samples.saturating_mul(4)
            ),
            Self::LayoutOverflow { frames, channels } => write!(
                f,
                "frame/channel product overflows: {frames} frames x {channels} channels"
            ),
            Self::ResampleRatioTooHigh {
                in_rate,
                out_rate,
                limit,
            } => write!(
                f,
                "resampling {in_rate} Hz to {out_rate} Hz is over the {limit}x \
                 output/input sample-rate ratio cap"
            ),
            Self::AllocationRefused { samples } => {
                write!(f, "allocator refused a buffer for {samples} more samples")
            }
        }
    }
}

impl Error for LimitViolation {}

/// 重采样长度契约：解出的输出帧数必须落在 `[min, max]` 闭区间内。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LenContract {
    /// 允许的最小输出帧数。
    pub min: u64,
    /// 允许的最大输出帧数。
    pub max: u64,
    /// `⌊输入帧数 × 输出率 / 输入率⌋`。
    pub ideal_floor: u64,
    /// `⌈输入帧数 × 输出率 / 输入率⌉`。
    pub ideal_ceil: u64,
}

/// 长度契约违约。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LenContractViolation {
    /// 采样率为 0，比例无定义。
    UndefinedRatio {
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
    },
    /// 采样率都非 0，但理想输出帧数连 `u64` 都放不下 ⇒ 契约无表示。
    ///
    /// 与 [`Self::UndefinedRatio`] 分开的理由：两者的**原因与处置都不同**。比例无定义是
    /// "调用方给的采样率非法"，改采样率即可；这一条是"帧数 × 比例超出了 `u64` 量程"，
    /// 采样率完全合法。把后者报成"ratio undefined"是在错误文案里说假话，而本 crate 的
    /// 错误是要进 MCP 响应体的（`decodeError` 分类），所以文案必须指对原因。
    ///
    /// 判定仍然**只拒**：无法表示契约时返回错误，绝不退化成"放行"。
    Unrepresentable {
        /// 输入帧数。
        input_frames: u64,
        /// 输入采样率。
        in_rate: u32,
        /// 输出采样率。
        out_rate: u32,
    },
    /// 实际输出帧数落在契约区间之外。
    OutsideBounds {
        /// 实际输出帧数。
        produced: u64,
        /// 生效的契约。
        contract: LenContract,
    },
}

impl fmt::Display for LenContractViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UndefinedRatio { in_rate, out_rate } => {
                write!(f, "resample ratio undefined: {in_rate} Hz -> {out_rate} Hz")
            }
            Self::Unrepresentable {
                input_frames,
                in_rate,
                out_rate,
            } => write!(
                f,
                "resample length contract for {input_frames} frames ({in_rate} Hz -> \
                 {out_rate} Hz) does not fit in u64 frames"
            ),
            Self::OutsideBounds { produced, contract } => write!(
                f,
                "resampler produced {produced} frames, outside the contract {}..={} \
                 (ideal {}..={})",
                contract.min, contract.max, contract.ideal_floor, contract.ideal_ceil
            ),
        }
    }
}

impl Error for LenContractViolation {}

/// 校验输入字节数是否在预算内。
///
/// # Errors
///
/// 超过 [`PcmBudget::max_input_bytes`] 时返回 [`LimitViolation::InputTooLarge`]。
pub fn check_input_len(bytes: u64, budget: &PcmBudget) -> Result<(), LimitViolation> {
    if bytes > budget.max_input_bytes {
        return Err(LimitViolation::InputTooLarge {
            bytes,
            limit: budget.max_input_bytes,
        });
    }
    Ok(())
}

/// 精确计算 `frames × channels`；`u64` 放不下时返回错误，**绝不回绕**。
///
/// 这里**不查预算** —— 它没有 `budget` 参数，因此它只回答"乘法本身是否成立"。要判
/// "这个尺寸是否在预算内"请用 [`check_layout`]（它内部就用本函数算样本数，再与
/// [`PcmBudget::interleaved_samples_limit`] 比较）。
///
/// # Errors
///
/// 只有一种：[`LimitViolation::LayoutOverflow`]（乘积超出 `u64`）。
pub fn interleaved_samples(frames: u64, channels: u16) -> Result<u64, LimitViolation> {
    frames
        .checked_mul(u64::from(channels))
        .ok_or(LimitViolation::LayoutOverflow { frames, channels })
}

/// 校验一次解码的布局是否在预算内。
///
/// 判定顺序（**每一道闸门各自独立**，任何一道都能单独把输入挡下）：
/// 声道数为 0 → 声道数超限 → 采样率为 0 → 采样率超限 → 时长超限 → PCM 字节超预算。
/// 全部用 `u128`/`u64` 精确整数比较，因此不会先溢出再判定。
///
/// 时长闸门那一步用的是 [`PcmBudget::max_duration_frames`]，**不是**就地写一遍乘法：
/// 解码循环在只知道采样率、还不知道容器声明帧数时必须能逐包判同一道闸门（见
/// [`crate::decode::decode_source`] 的实测理由）。
///
/// # Errors
///
/// 见 [`LimitViolation`]。
pub fn check_layout(
    channels: u16,
    sample_rate: u32,
    frames: u64,
    budget: &PcmBudget,
) -> Result<(), LimitViolation> {
    if channels == 0 {
        return Err(LimitViolation::ZeroChannels);
    }
    if channels > budget.max_channels {
        return Err(LimitViolation::TooManyChannels {
            channels,
            limit: budget.max_channels,
        });
    }
    if sample_rate == 0 {
        return Err(LimitViolation::ZeroSampleRate);
    }
    if sample_rate > budget.max_sample_rate {
        return Err(LimitViolation::SampleRateTooHigh {
            rate: sample_rate,
            limit: budget.max_sample_rate,
        });
    }
    // 时长闸门：`frames > max_duration_secs × sample_rate` 即超过 [`PcmBudget::max_duration_secs`]
    // 秒（整数精确，闭区间：恰好等于上限通过）。乘法在 `u128` 里做，不会回绕；数值来自
    // [`PcmBudget::max_duration_frames`]，因此解码循环里的逐包判定用的是**同一条**公式。
    let max_frames = budget.max_duration_frames(sample_rate);
    if frames > max_frames {
        return Err(LimitViolation::DurationTooLong {
            frames,
            sample_rate,
            seconds: frames / u64::from(sample_rate),
            limit_secs: budget.max_duration_secs,
        });
    }
    let samples = interleaved_samples(frames, channels)?;
    let limit_samples = budget.interleaved_samples_limit();
    if samples > limit_samples {
        return Err(LimitViolation::PcmBudgetExceeded {
            frames,
            channels,
            samples,
            limit_samples,
        });
    }
    Ok(())
}

/// 校验重采样**比例**（`out_rate / in_rate`）不超过 [`PcmBudget::max_resample_ratio`]。
///
/// 量的是"输出率是输入率的几倍"。为什么必须有这道闸门：`rubato` 的异步 sinc 在**任何**
/// 输入长度上都要按"一个处理分块 + 半个滤波器"（`CHUNK_FRAMES + SINC_LEN/2` = 1 152 个
/// **输入**帧）准备输出缓冲，折算到输出侧就是 `1 152 × 比例` 帧，与输入帧数无关。于是
/// 那 3.54 GB 的读数（1 帧、1 Hz → 768 kHz）完全由比例决定，而 [`check_layout`] 的四道
/// 闸门一道都不度量它：时长闸门按**输出率**折算帧数（1 153 秒，远低于 6 小时）。
///
/// 判定是**闭区间**：`out_rate == in_rate × 上限` 通过。比较在 `u128` 里做，因此不会回绕。
/// 本函数只读两个声明出来的采样率，所以判定发生在**任何分配之前**，也不依赖 `rubato`
/// 的任何行为。它**只拒绝**：被放行的采样率对上，重采样输出与这道闸门存在之前逐位相同。
///
/// # Errors
///
/// - [`LimitViolation::ZeroSampleRate`]：任一采样率为 0（比例无定义）；
/// - [`LimitViolation::ResampleRatioTooHigh`]：`out_rate > in_rate × 上限`。
pub fn check_resample_ratio(
    in_rate: u32,
    out_rate: u32,
    budget: &PcmBudget,
) -> Result<(), LimitViolation> {
    if in_rate == 0 || out_rate == 0 {
        return Err(LimitViolation::ZeroSampleRate);
    }
    // `u32 × u64` 在 `u128` 里最多到 2^96，不会回绕。
    if u128::from(out_rate) > u128::from(in_rate) * u128::from(budget.max_resample_ratio) {
        return Err(LimitViolation::ResampleRatioTooHigh {
            in_rate,
            out_rate,
            limit: budget.max_resample_ratio,
        });
    }
    Ok(())
}

/// 计算重采样的长度契约（精确有理数运算，零浮点）。
///
/// 语义：输出帧数 ≈ `输入帧数 × out_rate / in_rate`，容差为
/// `max(理想值 × 0.1%, 8 帧)`；当理想输出帧数小于 [`SHORT_CLIP_THRESHOLD_FRAMES`]
/// 时再额外放宽 [`SINC_LEN`] 帧（被裁掉的前置延迟相对短片段不可忽略）。
///
/// **零帧输入是精确的，不享受任何容差**：输入 0 帧 ⇒ 契约恰为 `[0, 0]`。容差描述的是
/// "有限长滤波器把前置延迟裁掉之后剩下的边界效应"，而 0 帧输入没有任何边界可谈；
/// 没有这条特例，容差公式会给 `[0, SINC_LEN + 8]` —— 一个"零帧输入最多能产出 264 帧"
/// 的区间，等于把契约放宽到能接受一个不可能正确的输出。实现侧同样如此：
/// [`crate::resample::resample_interleaved_with_budget`] 对 0 帧输入直接返回空。
///
/// 返回 `None` 有两种原因，二者的处置不同：
/// - 任一采样率为 0（比例无定义）—— 调用方该改采样率；
/// - 采样率都非 0，但理想输出帧数（及其容差）放不进 `u64` —— 输入帧数与比例的组合
///   超出量程，见 [`LenContractViolation::Unrepresentable`]。
///
/// 两种 `None` 都不会退化成"放行"：[`check_resampled_len`] 一律返回错误。
#[must_use]
pub fn resample_len_contract(
    input_frames: u64,
    out_rate: u32,
    in_rate: u32,
) -> Option<LenContract> {
    if in_rate == 0 || out_rate == 0 {
        return None;
    }
    // 0 帧输入 ⇒ 恰好 0 帧输出。见上面的文档：容差在这里没有物理含义。
    if input_frames == 0 {
        return Some(LenContract {
            min: 0,
            max: 0,
            ideal_floor: 0,
            ideal_ceil: 0,
        });
    }
    let num = u128::from(out_rate);
    let den = u128::from(in_rate);
    let ideal = u128::from(input_frames) * num;
    let floor = ideal / den;
    let ceil = ideal.div_ceil(den);
    let relative = floor * u128::from(LEN_TOLERANCE_PPM) / 1_000_000;
    let mut slack = relative.max(u128::from(MIN_LEN_TOLERANCE_FRAMES));
    if floor < u128::from(SHORT_CLIP_THRESHOLD_FRAMES) {
        slack += u128::from(SINC_LEN);
    }
    Some(LenContract {
        min: u64::try_from(floor.saturating_sub(slack)).ok()?,
        max: u64::try_from(ceil + slack).ok()?,
        ideal_floor: u64::try_from(floor).ok()?,
        ideal_ceil: u64::try_from(ceil).ok()?,
    })
}

/// 校验重采样实际输出的帧数是否满足长度契约。
///
/// # Errors
///
/// - [`LenContractViolation::UndefinedRatio`]：任一采样率为 0；
/// - [`LenContractViolation::Unrepresentable`]：采样率合法，但契约放不进 `u64`；
/// - [`LenContractViolation::OutsideBounds`]：`produced` 落在
///   [`resample_len_contract`] 给出的区间之外。
pub fn check_resampled_len(
    input_frames: u64,
    out_rate: u32,
    in_rate: u32,
    produced: u64,
) -> Result<LenContract, LenContractViolation> {
    // 先分开"比例无定义"，再让 `resample_len_contract` 的 `None` 只剩"契约无表示"一种
    // 含义 —— 否则错误文案会把一条合法的采样率组合说成 "ratio undefined"。
    if in_rate == 0 || out_rate == 0 {
        return Err(LenContractViolation::UndefinedRatio { in_rate, out_rate });
    }
    let contract = resample_len_contract(input_frames, out_rate, in_rate).ok_or(
        LenContractViolation::Unrepresentable {
            input_frames,
            in_rate,
            out_rate,
        },
    )?;
    if produced < contract.min || produced > contract.max {
        return Err(LenContractViolation::OutsideBounds { produced, contract });
    }
    Ok(contract)
}
