//! 母带导出：**LRA（响度范围）测量**与**响度归一化导出预设**。
//!
//! 本模块补的是离线母带链上两个**此前不存在**的读数与一个**此前不存在**的动作:
//!
//! | 能力 | 本仓库此前的位置 |
//! | :--- | :--- |
//! | 门限积分响度（LUFS） | 已有: [`crate::loudness::GatedLoudness`]（`yeban-dsp`, ITU-R BS.1770-4） |
//! | 瞬时 / 短时窗口 | 已有: 同上（本模块**只读**它们的窗口, 不重算滤波器） |
//! | **LRA（响度范围）** | **不存在**。`crates/yeban-dsp/src/loudness.rs:52` 写"**LRA（响度范围）没有实现**"; `docs/ledger/dsp-loudness-notes.md:548`（N4）把它的归属写成"**后续母带线**" —— 本模块就是那条线 |
//! | **响度归一化（施加增益去够目标 LUFS）** | **不存在**。仓库里唯一的"归一化"是 `crates/yeban-mcp/src/domain/render.rs:1243` 的**峰值**归一化; 同文件 `:128` 明写"**不做响度归一化**" |
//!
//! ## 规范状态（先说清楚"有"与"没有"）
//!
//! **有的**（都只是"**显示**"要求, 不是"目标"要求）:
//!
//! - `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md:245`:
//!   "主母带总线提供标准的 **LUFS (Momentary / Short-term / Integrated)** 与响度范围（LRA）数值显示"。
//!   ⚠ 该文档已于 2026-10-06 被负责人**自 Normative 降级**为 Advisory
//!   （`AGENTS.md` §1.3）⇒ 它是参考设计, 不是硬性实现规范。
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:461`（`ARCH-FMT-001`）: RF64 `bext` 要内嵌
//!   "响度元数据 EBU R128" —— 这是**容器字段**要求, 不规定这些字段怎么测出来。
//!
//! **没有的**（本模块的取舍因此是**工程选择**, 不是规范读数）:
//!
//! - `docs/ledger/mcp-tools-expansion-notes.md:621` 的登记: "架构 §5.2 只要求**显示** LUFS/LRA,
//!   **没有**任何'目标 / 达标 / 归一化到某 LUFS'的要求";
//! - 路线图里也没有响度目标条目（同处 `:622` 记录: `grep 'LUFS'` 只命中限制器那一句）。
//!
//! ⇒ **规范未定义 LRA 的算法, 也完全未定义响度归一化。** 本模块的两处口径因此逐条声明依据:
//!
//! 1. **LRA 的口径**取自本仓库自己登记的算法描述 —— `docs/ledger/dsp-loudness-notes.md:548`（N4）:
//!    "LRA 需要按 **−20 LU 相对门限**对 **3 s 短时值**做直方图（**1 s 步进**）"。
//!    本模块照这条实现, 因此 LRA = 相对门限后短时值的 **P95 − P10**。
//! 2. **百分位的估计方式**（本模块的取舍）: 对排序后的值做**线性插值**（等价于 R 语言 type 7 /
//!    numpy 默认）。理由: EBU Tech 3342 的原文 PDF 在本机不可机读（与 `Loudness::UNKNOWN`
//!    登记的同一类限制, 见 `crates/yeban-render/src/rf64.rs:281`）, 参考实现的直方图**分箱原点与
//!    箱宽**因此**无法核验**。线性插值是"不引入未核验常数"的最小选择。
//!    **我不能验证**: 本模块的 LRA 与 libebur128 等参考实现在分箱上是否逐位一致。
//! 3. **目标 LUFS 的数字**（[`STREAMING_TARGET_LUFS`] / [`EBU_R128_TARGET_LUFS`]）是**工程选择**。
//!    **我不能验证**这两个数字的权威原文（本机没有 EBU R128 / 流媒体平台规范的可机读副本）。
//!
//! ## 只读复用, 没有第二份响度实现
//!
//! 本模块**没有**一个 K 加权系数、**没有**一个滤波器状态、**没有**一条门限积分公式。
//! 它只做三件 `yeban-dsp` 不做的事:
//!
//! 1. 把 3 s 短时窗口**按 1 s 步进采样**出来（[`short_term_values`]）;
//! 2. 对采样出来的短时值做 **−20 LU 相对门限 + P95−P10**（[`loudness_range_from_short_term`]）;
//! 3. 按目标算增益并**施加**到母带缓冲上（[`ExportPreset::apply`]）。
//!
//! 判据 `short_term_values_match_a_hand_driven_meter` 钉住第 1 件事: 本模块的读数与**手工喂**
//! [`crate::loudness::GatedLoudness`] 得到的向量**逐位相同** ⇒ 不存在第二份窗口实现。
//!
//! ## 真峰值的口径: 母带这一侧用 **16×**（[`MASTERING_TRUE_PEAK_OVERSAMPLING`]）
//!
//! - **两个场景, 两个倍数**。上游台账 `docs/ledger/dsp-loudness-notes.md` 的 §2.5 结论原文:
//!   "**默认 8×** —— 逐通道计量（大工程里每个声部都挂表）时成本敏感 …… **母带母线 /
//!   导出天花板用 16×** —— "只付一次"的场景, 把最坏欠读压到 −0.064 dB, 这对 `-1 dBTP`
//!   这类硬天花板是有意义的余量"; 同一份台账的 N1 与 N6 把下一步的归属分别写成
//!   "后续母带/计量线" 与 "母带线"。
//!   `HD-26`（`docs/ledger/human-decisions.md`, 现位于第 57 行）的落地记录同口径: "真峰值 4× → **8×**
//!   （母带 16× 可选）"。
//! - 因此本模块的母带测量（[`measure_master`]）与导出天花板（[`ExportPreset::apply`] /
//!   [`export_master`]）走 **16×**（[`TruePeakOversampling::Sixteen`]）, 而不是
//!   `yeban_dsp::meter::TruePeakDetector::new()` 的 8× 默认值。8× 那一档由
//!   [`measure_master_at`] / [`ExportPreset::apply_at`] 显式给出（逐通道计量口径）。
//! - **本模块不声称**真峰值上限是"不会削顶"的保证: 16× 在 `6/13·fs` 附近仍有 −0.0636 dB
//!   的固有欠读（台账 §2.5 的频点表）。
//! - **dB 换算一律走 `libm`**（[ARCH-DET-001] 的"不使用平台 libm"纪律）: 本模块用
//!   `libm::log10f` / `libm::pow`, **不用** `yeban_dsp::meter::dbfs`（它走 std 的 `f32::log10`）。
//!   两者在**最后一位**上可能不同。理由: 母带读数是可复算的交付物, 不该随宿主 libm 漂移。
//!
//! ## 导出落点：把测量写进容器（[ARCH-FMT-001] 的那一条）
//!
//! [`export_master`] 把链子接起来：渲染产物 [`crate::render::RenderOutput`] →
//! [`ExportPreset::apply`]（增益）→ [`crate::dither::quantize`]（TPDF 抖动/降位深）→
//! [`crate::rf64::write_container`]（RF64 / BW64 / RIFF），并把**实测**响度写进
//! `bext` v2 的 EBU R128 块。
//!
//! 依据是原文：`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:461`（`ARCH-FMT-001`）
//! 要求"完整内嵌广播级 `bext` (Broadcast Extension) 元数据块（录制起始时间码、
//! **响度元数据 EBU R128**、工程 ULID 全局唯一标识）"。
//!
//! **这条落点此前不存在**，两处独立证据：
//!
//! - `crates/yeban-render/src/rf64.rs:414`（`Bext::for_project` 的注释）：
//!   "导出时尚未测量响度: 按哨兵 `UNKNOWN` 写入 …… **母带链测出真值后应改写这些字段**";
//! - `crates/yeban-mcp/src/domain/render.rs:1280` 是仓库里唯一的**非测试**构造点,
//!   它构造完 `Bext` 后只改写 `coding_history`, **没有**改写 `loudness`。
//!
//! 因此 [`MasterLoudness::to_bext_loudness`] 在 [`export_master`] 出现之前**没有调用方**
//! （判据 `the_bext_bridge_scales_finite_readings_and_sentinels_the_rest` 只在测试内部调它）。
//!
//! ## 边界（这一层没有证明什么）
//!
//! - **单声道口径**: 立体声接口把左右两路都算进能量（`G = 1`）。本模块**不**做"同信号喂两路"的
//!   单声道近似, 也不支持 >2 声道（与 `yeban-dsp` 的 N5 同一限制）。
//! - **不实现限制器**: 真峰值上限的做法是**减小增益**（让步响度目标）, 不是"加增益后削顶"。
//!   削顶是限幅器的职责（`ROAD-M2` 的 `yeban-dsp` 侧）, 本模块不代它做决定。
//! - **不做流式**: 全部接口都是一次性离线计算（本 crate 的承重契约就是"完全离线"）。
//! - **有限但荒谬的目标不做白名单**: 目标/上限只要求**有限**（非有限的按"未提供"处理,
//!   见 [`ExportPreset::apply`]）; 一个有限却远离节目响度的目标（例如 +100 LUFS）仍会
//!   按请求施加增益, 于是样本可能被量化器钳到端点轨。本模块**不发明**一个"合法 LUFS
//!   区间"—— 那是工具面的输入校验（`yeban-mcp` 对 `targetLufs` 就登记了 `[-70, 0]`）。
//!   真正把"静默交出坏文件"堵死的是: 增益把样本推成非有限时 [`export_master`] **拒绝**
//!   （判据 `the_export_refuses_a_gain_that_overflows_the_master`）。
//!
//! ## 例
//!
//! ```
//! use yeban_render::mastering::{ExportPreset, GainBound};
//!
//! // 1 秒 997 Hz 的 −20 dBFS 立体声正弦: BS.1770 的标定点 ⇒ 读数 ≈ −20.0 LUFS。
//! let tone: Vec<f32> = (0..48_000)
//!     .map(|i| (0.1 * (std::f64::consts::TAU * 997.0 * i as f64 / 48_000.0).sin()) as f32)
//!     .collect();
//! let (mut left, mut right) = (tone.clone(), tone);
//!
//! let outcome = ExportPreset::new(Some(-14.0), None)
//!     .apply(48_000, &mut left, &mut right)
//!     .expect("48 kHz 是内置的五档采样率之一");
//!
//! assert_eq!(outcome.bound, GainBound::LoudnessTarget);
//! assert!((outcome.gain_db - 6.0).abs() < 0.05, "实际 {}", outcome.gain_db);
//! assert!((outcome.after.integrated_lufs + 14.0).abs() < 0.05);
//! ```

use crate::dither::{BitDepth, DitherRng, quantize};
use crate::loudness::{ABSOLUTE_GATE_LUFS, GatedLoudness, LUFS_OFFSET_DB};
use crate::render::{RenderOutput, db_to_linear};
use crate::rf64::{
    Bext, ContainerKind, ContainerPlan, Loudness, PcmFormat, Rf64Error, write_container,
};
use yeban_dsp::clipper::Clipper;
/// 软削波段参数（C-1）：经本模块转出，消费方（如 `yeban-mcp` 的
/// `masteringClipper` 实参）经 [`ExportPreset::with_clipper`] 挂段即可，
/// 不必直依赖 `yeban-dsp`。
pub use yeban_dsp::clipper::ClipperParams;
use yeban_dsp::meter::TruePeakDetector;

/// LRA 的**相对门限**（LU）: 相对"过了绝对门限的短时值的平均响度"再降 20 LU。
///
/// 与积分响度的相对门限 `−10 LU`（`crate::loudness::RELATIVE_GATE_LU`, BS.1770-4）**不是同一个数**:
/// LRA 用 `−20 LU`。依据 `docs/ledger/dsp-loudness-notes.md:548`（N4）"按 −20 LU 相对门限"。
pub const LRA_RELATIVE_GATE_LU: f64 = -20.0;

/// 流媒体常见的目标节目响度（LUFS）。**工程选择**: 规范未定义响度目标（模块文档 §"规范状态"）。
///
/// **未核实**: 本机没有该数字的权威原文副本。
pub const STREAMING_TARGET_LUFS: f32 = -14.0;

/// EBU R128 的目标节目响度（LUFS）。**工程选择**: 规范未定义响度目标（模块文档 §"规范状态"）。
///
/// **未核实**: 本机没有 EBU R128 原文的可机读副本。
pub const EBU_R128_TARGET_LUFS: f32 = -23.0;

/// 两个内置预设共用的真峰值上限（dBTP）。**工程选择**: 规范未定义真峰值上限。
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f32 = -1.0;

/// 导出侧"达到目标响度"的判定容差（LU）。
///
/// 与 MCP `render_master` 的判定口径 `TARGET_TOLERANCE_LU` 同值（`crates/yeban-mcp/src/domain/render.rs:567`），
/// 刻意不共享常量：两仓的口径由 yeban-app 的判据钉住（见 `crates/yeban-app/tests/export_wav_loudness.rs`
/// 的 `the_loudness_tolerance_matches_the_mcp_verdict`），一侧改值另一侧判据立即红。
pub const LOUDNESS_TARGET_TOLERANCE_LU: f32 = 0.5;

/// 真峰值检测器的**过采样倍数**（`yeban_dsp::meter::TruePeakDetector` 的相位数）。
///
/// 这是一个**封闭**的两档枚举, 而不是一个裸 `usize`: `yeban-dsp` 只接受 8 与 16
/// （`TruePeakDetector::with_oversampling` 对其余值返回 `None`, **不静默回落**）,
/// 用枚举把"不可能的倍数"表达不出来, 于是本模块不需要一条运行期校验分支。
///
/// 两档各有归属（上游台账 `docs/ledger/dsp-loudness-notes.md` §2.5 的结论）:
/// 逐通道计量用 8×（每个声部都挂表时成本敏感）; 母带母线 / 导出天花板用 16×。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TruePeakOversampling {
    /// 8× —— `yeban_dsp::meter::TruePeakDetector::new()` 的默认口径（逐通道计量）。
    Eight,
    /// 16× —— 母带母线 / 导出天花板口径。
    Sixteen,
}

impl TruePeakOversampling {
    /// 相位数（`L`）。就是传给 `TruePeakDetector::with_oversampling` 的那个数。
    #[must_use]
    pub const fn phases(self) -> usize {
        match self {
            Self::Eight => 8,
            Self::Sixteen => 16,
        }
    }
}

/// 本模块（母带母线 / 导出天花板）使用的真峰值过采样倍数。
///
/// 取值 [`TruePeakOversampling::Sixteen`], 依据是上游台账
/// `docs/ledger/dsp-loudness-notes.md` 的 §2.5 结论原文: "默认 8× …… **母带母线 /
/// 导出天花板用 16×**"。`HD-26`（`docs/ledger/human-decisions.md`, 现位于第 57 行）的落地记录
/// 同口径（"真峰值 4× → 8×（母带 16× 可选）"）。
///
/// **为什么不是 `TruePeakDetector::new()`**: 那个构造器给的是 8×。母带这一侧必须
/// **显式**选 16×, 否则 `bext` 的 `MaxTruePeakLevel` 与 `-1 dBTP` 这类硬天花板都按
/// 8× 的欠读口径测量。实测差（本机, 精确 ±1.0 的周期 9 方波, 见判据
/// `the_mastering_true_peak_uses_the_sixteen_times_oversampling`）:
/// 8× 读到 `0x3FB2A846`, 16× 读到 `0x3FB33680`, 收紧了 `0.026969 dB`。
pub const MASTERING_TRUE_PEAK_OVERSAMPLING: TruePeakOversampling = TruePeakOversampling::Sixteen;

/// 一次母带测量的全部读数（离线、一次性）。
///
/// 所有 dB 量都可能取到 `f32::NEG_INFINITY`, 它表示"**测不出**"而不是一个很大的负分贝:
/// 全零信号的 `true_peak_dbtp`、短于 400 ms 或整体低于绝对门限的 `integrated_lufs` 都是它。
/// [`Self::integrated_is_measurable`] 是给调用方的判断入口。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterLoudness {
    /// 门限积分响度（LUFS）。测不出 ⇒ `NEG_INFINITY`。
    pub integrated_lufs: f32,
    /// 响度范围 LRA（LU）。样本不足 3 s、或没有任何短时值过门限 ⇒ `None`。
    pub loudness_range_lu: Option<f32>,
    /// 迄今最大的瞬时（400 ms）读数（LUFS）。从未填满窗口 ⇒ `NEG_INFINITY`。
    pub max_momentary_lufs: f32,
    /// 迄今最大的短时（3 s）读数（LUFS）。从未填满窗口 ⇒ `NEG_INFINITY`。
    pub max_short_term_lufs: f32,
    /// 真峰值（dBTP）。幅度为 0 ⇒ `NEG_INFINITY`。
    ///
    /// **读数自带口径**: 它是哪个过采样倍数测出来的, 由 [`Self::oversampling`] 写明。
    /// 8× 与 16× 在 `4/9·fs` 一类相称频率上**不是同一个数**（16× 从不更差, 见
    /// `yeban-dsp` 的 `sixteen_times_contains_eight_times_phases_bit_for_bit`）,
    /// 因此"这个 dBTP 是 8× 还是 16× 测的"是读数的一部分, 不是可以靠上下文推断的东西。
    pub true_peak_dbtp: f32,
    /// [`Self::true_peak_dbtp`] 的口径（过采样倍数）。
    pub oversampling: TruePeakOversampling,
}

impl MasterLoudness {
    /// 门限积分响度是否**测得出**（有限数）。
    ///
    /// 归一化必须看这一条: 静音的响度是 `NEG_INFINITY`, 任何增益都够不到一个有限目标,
    /// 因此[`ExportPreset::apply`]在此时**不动样本**。
    #[must_use]
    pub fn integrated_is_measurable(&self) -> bool {
        self.integrated_lufs.is_finite()
    }

    /// 转成 `bext` v2 的 EBU R128 响度块（[ARCH-FMT-001], `crates/yeban-render/src/rf64.rs:258`）。
    ///
    /// **测不出的量写哨兵** [`Loudness::UNKNOWN`], 绝不写一个假的 0 或假的读数
    /// （与 `crates/yeban-mcp/src/domain/render.rs:1027` 的同一条纪律一致）。
    /// `loudness_range` 与其余字段共用 `×100` 的缩放（0.01 LU 与 0.01 LUFS 刻度相同）。
    #[must_use]
    pub fn to_bext_loudness(&self) -> Loudness {
        fn lufs(value: f32) -> i16 {
            if value.is_finite() {
                Loudness::from_lufs(value)
            } else {
                Loudness::UNKNOWN
            }
        }
        Loudness {
            loudness_value: lufs(self.integrated_lufs),
            loudness_range: match self.loudness_range_lu {
                Some(range) if range.is_finite() => Loudness::from_lufs(range),
                _ => Loudness::UNKNOWN,
            },
            max_true_peak_level: if self.true_peak_dbtp.is_finite() {
                Loudness::from_dbtp(self.true_peak_dbtp)
            } else {
                Loudness::UNKNOWN
            },
            max_momentary_loudness: lufs(self.max_momentary_lufs),
            max_short_term_loudness: lufs(self.max_short_term_lufs),
        }
    }
}

/// 增益是**被哪个约束定下来的**。
///
/// 归一化有两个约束（目标响度、真峰值上限）, 它们可能互相冲突。
/// 报告"谁赢了"比只报一个增益数字更有用: 调用方能据此告诉用户"目标没达到, 是上限挡的"。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainBound {
    /// 增益由**目标响度**定下, 且没有突破真峰值上限。
    LoudnessTarget,
    /// 增益由**真峰值上限**定下 ⇒ 目标响度**没有**达到（上限赢了）。
    TruePeakCeiling,
    /// 没有任何约束需要改变样本（增益 0 dB）: 没给目标、上限本就满足, 或响度测不出。
    NothingToDo,
}

/// 一次归一化的结果: 实际增益 + 谁定下了它 + 前后两次测量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizeOutcome {
    /// 实际施加的增益（dB）。`0.0` 表示样本**逐位未改动**。
    ///
    /// ⚠ 这是**伺服**增益（clipper 之后补的那一段）；clipper 本身的塑形
    /// 不计在这里，看 [`Self::crest_reduction_db`]。
    pub gain_db: f32,
    /// 定下这个增益的约束。
    pub bound: GainBound,
    /// 施加**之前**的测量（clipper 之前）。
    pub before: MasterLoudness,
    /// 施加**之后**的测量（重新测一遍, 不是推算的）。
    pub after: MasterLoudness,
    /// clipper 削掉的 crest（dB）= 施加前 crest − clipper 后 crest；
    /// 没挂 clipper 或测不出时为 `0.0`。crest 口径 = 真峰值 − 积分响度。
    pub crest_reduction_db: f32,
    /// **响亮回执**：复测后仍达不到目标时的差距（dB，正数）；
    /// 达标（容差内）或没给目标时为 `None`。⛔ 不静默归一化了事：
    /// 调用方拿到 `Some(x)` 必须如实报「距目标差 x dB」。
    pub target_shortfall_db: Option<f32>,
    /// 与 [`Self::target_shortfall_db`] 同生：差距存在且 clipper 已挂
    /// 或增益被真峰值上限顶住 ⇒ 已达削波与限幅上限。
    pub limits_reached: bool,
}

/// 导出预设: 目标响度 + 真峰值上限。
///
/// 两个字段都可选, 因为它们的组合都有意义:
///
/// | `target_lufs` | `true_peak_ceiling_dbtp` | 行为 |
/// | :--- | :--- | :--- |
/// | `Some` | `None` | 纯响度归一化（可能把真峰值推过 0 dBTP） |
/// | `Some` | `Some` | 响度归一化 + 真峰值让步（上限赢时**减小**增益） |
/// | `None` | `Some` | 只做真峰值上限（超了就衰减, 不抬响度） |
/// | `None` | `None` | 不做任何事（[`GainBound::NothingToDo`]） |
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportPreset {
    /// 目标门限积分响度（LUFS）。
    target_lufs: Option<f32>,
    /// 真峰值上限（dBTP）。
    true_peak_ceiling_dbtp: Option<f32>,
    /// 可选的软削波段（C-1）：在增益伺服**之前**先降 crest，
    /// 并入同一条「施加后复测」闭环（⛔ 不另起第二套伺服）。
    /// 母带链序：Strip → Tape → **Clipper** → Limiter（伺服/限幅兜底）。
    clipper: Option<ClipperParams>,
}

impl ExportPreset {
    /// 由目标与上限构造（无 clipper 段，与旧行为逐位一致）。
    #[must_use]
    pub const fn new(target_lufs: Option<f32>, true_peak_ceiling_dbtp: Option<f32>) -> Self {
        Self {
            target_lufs,
            true_peak_ceiling_dbtp,
            clipper: None,
        }
    }

    /// 挂上软削波段（C-1）。参数在施加时 `sanitised()`。
    #[must_use]
    pub const fn with_clipper(mut self, clipper: Option<ClipperParams>) -> Self {
        self.clipper = clipper;
        self
    }

    /// 已挂的软削波段参数。
    #[must_use]
    pub const fn clipper(&self) -> Option<ClipperParams> {
        self.clipper
    }

    /// 流媒体预设: [`STREAMING_TARGET_LUFS`] + [`DEFAULT_TRUE_PEAK_CEILING_DBTP`]。
    #[must_use]
    pub const fn streaming() -> Self {
        Self::new(
            Some(STREAMING_TARGET_LUFS),
            Some(DEFAULT_TRUE_PEAK_CEILING_DBTP),
        )
    }

    /// EBU R128 预设: [`EBU_R128_TARGET_LUFS`] + [`DEFAULT_TRUE_PEAK_CEILING_DBTP`]。
    #[must_use]
    pub const fn ebu_r128() -> Self {
        Self::new(
            Some(EBU_R128_TARGET_LUFS),
            Some(DEFAULT_TRUE_PEAK_CEILING_DBTP),
        )
    }

    /// 目标响度（LUFS）。
    #[must_use]
    pub const fn target_lufs(&self) -> Option<f32> {
        self.target_lufs
    }

    /// 真峰值上限（dBTP）。
    #[must_use]
    pub const fn true_peak_ceiling_dbtp(&self) -> Option<f32> {
        self.true_peak_ceiling_dbtp
    }

    /// 按预设**就地**给母带施加增益, 并返回前后两次测量。
    ///
    /// 采样率不在 `crate::loudness::K_WEIGHTING_SAMPLE_RATES_HZ`（44.1 / 48 / 88.2 / 96 / 192 kHz）
    /// 里 ⇒ `None`（**不静默回落**到 48 kHz 的系数, 那会给出错误读数）。
    ///
    /// 真峰值按 [`MASTERING_TRUE_PEAK_OVERSAMPLING`]（**16×**）测量 —— 这是"导出天花板"
    /// 的口径, 见模块文档 §"真峰值的口径"。要指定倍数（例如逐通道计量的 8×）用
    /// [`Self::apply_at`]。
    ///
    /// 增益为 `0.0` 时**不碰任何样本**（逐位不变）—— 判据
    /// `a_zero_gain_preset_leaves_every_sample_bit_identical` 钉住这一点。
    /// 同一预设**重复施加是不动点**（第二次起逐位不改样本）—— 见
    /// [`Self::apply_at`] 的 §"重复施加同一个预设"。
    /// 两声道按**较短者**测量并施加（与 [`measure_master`] 同一约定）。
    ///
    /// # 非有限的目标与上限**不是约束**
    ///
    /// `Some(f32::INFINITY)` / `Some(f32::NAN)` 这样的目标或上限按"未提供"处理,
    /// 因为它们算不出一个可施加的倍数: [`crate::render::db_to_linear`] 对非有限输入
    /// 返回 `1.0`。若不这样挡, 返回的 [`NormalizeOutcome`] 会**自相矛盾** ——
    /// 实测（见判据 `tests::a_non_finite_target_or_ceiling_is_not_a_constraint`）:
    /// `Some(f32::INFINITY)` 的目标给出 `gain_db = inf` 与
    /// `bound = LoudnessTarget`, 而样本一位都没动。按"未提供"处理后,
    /// `gain_db` 恒为有限数, 因此 [`NormalizeOutcome`] 永远描述一件真事。
    #[must_use]
    pub fn apply(
        &self,
        sample_rate: u32,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Option<NormalizeOutcome> {
        self.apply_at(sample_rate, left, right, MASTERING_TRUE_PEAK_OVERSAMPLING)
    }

    /// 与 [`Self::apply`] 相同, 但**显式指定**真峰值过采样倍数。
    ///
    /// 两次测量（增益之前与之后）用**同一个**倍数, 否则 [`NormalizeOutcome::before`] 与
    /// [`NormalizeOutcome::after`] 会把两个口径的数并排放在一起（见
    /// [`MasterLoudness::oversampling`]）。倍数决定的是**天花板怎么算**:
    /// [`GainBound::TruePeakCeiling`] 的 `allowed_db = ceiling − before.true_peak_dbtp`,
    /// 因此 `before` 按 8× 测、而导出文件按 16× 读时, 天花板在 16× 口径下会差 0.027 dB
    /// （实测, 见判据 `both_normalize_readings_share_one_oversampling`）。
    ///
    /// # Errors
    ///
    /// 与 [`Self::apply`] 相同（采样率不受支持 ⇒ `None`）。
    ///
    /// # 重复施加同一个预设
    ///
    /// 本函数是一个"**测一遍 → 算增益 → 施加 → 再测一遍**"的伺服, 而两次测量都落在
    /// `f32` 上。因此第一次施加之后, 目标与实测值之间**仍然**可能差一个读数量化单位 ——
    /// 本机实测（2 s 的 0.1 幅度 997 Hz 正弦 + [`ExportPreset::streaming`]）:
    /// 第一次的 `gain_db = 5.9999523`, 母带落在 `−13.9999990463257 LUFS`,
    /// 第二次测出来的残差是 `−9.5367431640625e-7 dB` —— 恰好是那个读数处的**一个 ULP**,
    /// 且非零。
    ///
    /// 若不处理这个残差, 它会被当成一个真的要施加的增益: 实测它改掉
    /// **191,998 / 192,000** 个样本的位型（每个最多差 2 个最低有效位）。后果不是"听得出",
    /// 而是"同一份母带第二次导出得到**不同的文件字节**" —— 判据
    /// `the_same_master_exported_twice_is_byte_identical` 钉住这一条。
    ///
    /// 因此本函数把**落在测量分辨率里**（≤ 1 ULP, 见下面的
    /// `within_measurement_resolution`）的残差当成 `0.0`: 不施加, 样本逐位不动。
    /// [`NormalizeOutcome::gain_db`] 于是报 `0.0`, 而 [`NormalizeOutcome::bound`]
    /// 仍是那个**已经满足**的约束 —— 与"目标恰好等于实测值"的既有行为一致
    /// （判据 `a_zero_gain_preset_leaves_every_sample_bit_identical`）。
    /// 这一条**不削弱**任何真实增益: 判据
    /// `applying_the_same_preset_twice_is_a_bit_exact_no_op` 同时自证"那个残差真的非零,
    /// 而且真的会改掉样本"。
    #[must_use]
    pub fn apply_at(
        &self,
        sample_rate: u32,
        left: &mut [f32],
        right: &mut [f32],
        oversampling: TruePeakOversampling,
    ) -> Option<NormalizeOutcome> {
        let before = measure_master_at(sample_rate, left, right, oversampling)?;
        // ⭐ C-1：clipper 段先行（降 crest），复测后伺服只补剩余增益，
        // limiter 口径的真峰值上限仍在最后兜底 —— 同一条闭环，不另起伺服。
        let mut crest_reduction_db = 0.0f32;
        let stage = if let Some(clipper_params) = self.clipper {
            let mut clipper = Clipper::new();
            clipper.configure(sample_rate as f32);
            clipper.set_params(clipper_params);
            if clipper.is_active() {
                clipper.process(left, right);
            }
            let interim = measure_master_at(sample_rate, left, right, oversampling)?;
            if before.integrated_is_measurable()
                && interim.integrated_is_measurable()
                && before.true_peak_dbtp.is_finite()
                && interim.true_peak_dbtp.is_finite()
            {
                let crest_before = before.true_peak_dbtp - before.integrated_lufs;
                let crest_after = interim.true_peak_dbtp - interim.integrated_lufs;
                crest_reduction_db = (crest_before - crest_after).max(0.0);
            }
            interim
        } else {
            before
        };
        let mut gain_db = 0.0f32;
        let mut bound = GainBound::NothingToDo;
        // 定下 `gain_db` 的那条约束的**两个操作数**（请求值, 实测值）。它们的量级决定
        // 这次测量的分辨率, 也就是"多小的残差已经不可区分"（见上面的
        // §"重复施加同一个预设"）。`NothingToDo` 时没有操作数, 也就没有残差要处理。
        let mut operands: Option<(f32, f32)> = None;

        if let Some(target) = self.target_lufs
            && target.is_finite()
            && stage.integrated_is_measurable()
        {
            gain_db = target - stage.integrated_lufs;
            bound = GainBound::LoudnessTarget;
            operands = Some((target, stage.integrated_lufs));
        }

        if let Some(ceiling) = self.true_peak_ceiling_dbtp
            && ceiling.is_finite()
            // ⚠ **上游契约的名字**（不是本守卫自己的防线）:
            // `yeban_dsp::meter::sanitize_sample` 把 `±inf` 钳到 `±MAX_LINEAR_MAGNITUDE`、
            // 把 `NaN` 钳到 `0.0`, 因此 `TruePeakDetector::true_peak()` 的读数**恒有限**
            // （本机实测: ±inf 输入 ⇒ 有限 25.20702 dBTP）。该契约由 `yeban-dsp` 的
            // `meter::tests::the_true_peak_reading_is_always_finite` 守住
            // （由 `mod-render` 的交接说明 `/tmp/mod-render/handoff-mod-dsp.md` 转派, 见裁决 R50）。
            // ⇒ 本行目前是**文档**而非防线: 可达的非有限取值只有 `−inf`, 那一侧
            // `allowed_db = +inf`, 而 `+inf < gain_db` 对任何 `gain_db` 都是假。
            // **若上游那条判据变红或被删除, 本行就变成真防线** —— 请同时复核
            // `within_measurement_resolution` 的文档（它依赖同一条上游契约）。
            && stage.true_peak_dbtp.is_finite()
        {
            // 上限允许多少增益: 真峰值加上它就正好碰到上限。
            let allowed_db = ceiling - stage.true_peak_dbtp;
            if allowed_db < gain_db {
                gain_db = allowed_db;
                bound = GainBound::TruePeakCeiling;
                operands = Some((ceiling, stage.true_peak_dbtp));
            }
        }

        // 已在目标上 ⇒ **不乘**。这一句必须落在下面那次乘法**之前**: 它让
        // "同一个预设施加两次"与"施加一次"逐位相同（见上面的
        // §"重复施加同一个预设"）。
        if let Some((demand, actual)) = operands
            && within_measurement_resolution(demand, actual, gain_db)
        {
            gain_db = 0.0;
        }

        if gain_db != 0.0 {
            let linear = db_to_linear(gain_db);
            let frames = left.len().min(right.len());
            for sample in left[..frames].iter_mut().chain(right[..frames].iter_mut()) {
                *sample *= linear;
            }
        }

        let after = measure_master_at(sample_rate, left, right, oversampling)?;
        // 响亮回执（C-1）：复测仍达不到目标 ⇒ 报差距，不静默了事。
        let target_shortfall_db = match self.target_lufs {
            Some(target)
                if target.is_finite()
                    && after.integrated_is_measurable()
                    && target - after.integrated_lufs > LOUDNESS_TARGET_TOLERANCE_LU =>
            {
                Some(target - after.integrated_lufs)
            }
            _ => None,
        };
        let limits_reached = target_shortfall_db.is_some()
            && (self.clipper.is_some() || bound == GainBound::TruePeakCeiling);
        Some(NormalizeOutcome {
            gain_db,
            bound,
            before,
            after,
            crest_reduction_db,
            target_shortfall_db,
            limits_reached,
        })
    }
}

/// 残差是否**小到不能与测量本身的舍入区分**: `≤ 1 ULP`（按两个操作数里量级较大的那个取）。
///
/// # 为什么要有这条判据
///
/// [`ExportPreset::apply_at`] 的增益是**两个 `f32` 读数之差**（目标 − 实测）。两个读数
/// 各自带着自己的舍入误差, 量级 `M` 处的 `f32` 间距是 1 ULP。于是"差一个 ULP 的残差"
/// 这件事本身**分不出来**是"真的还差一点"还是"两次舍入的差" —— 它落在测量精度之下。
///
/// 而施加它不是无害的: `*sample *= db_to_linear(残差)` 里的因子不等于 `1.0`
/// （实测 `db_to_linear(-9.5367431640625e-7) = 0.99999994`）, 于是每个样本的位型都可能
/// 被改掉。**不施加**才是"已经在目标上"的正确表达。
///
/// # 为什么取**较大**的那个操作数
///
/// `f32` 的间距随量级增长, 读数的舍入误差也随量级增长, 因此两个操作数里较大的那个
/// 给出较大的分辨率 —— 这是保守的一侧（阈值更大, 更不容易把"真的还差一点"当成已达标）。
/// 量级恰为 2 的幂时 [`f32::next_up`] 给出的是**上方**那一档间距（比下方大一倍）,
/// 于是该点上的阈值偏宽一倍: 那是亚微分贝量级, 不影响任何可听的判断。
///
/// # 它**不**吞掉真实增益
///
/// 阈值只覆盖"读数最后一位"这一档。任何真实的归一化增益（例如把 −19.999952 LUFS 抬到
/// −14 LUFS 的 `+5.9999523 dB`）比它大 6 个数量级。判据
/// `applying_the_same_preset_twice_is_a_bit_exact_no_op` 里那条"残差真的非零、且真的会
/// 改掉样本"的自证, 就是这条边界的守门人。
///
/// 两个操作数都已被调用方确认有限（目标/上限 `is_finite`, 实测读数有限）, 因此
/// `next_up` 不会碰到 `NaN`; 它仍然可以是 `+inf`（见下一节）。
///
/// # `f32::MAX` 那一格：分辨率会**溢出成 `+inf`**（本轮修掉的缺口）
///
/// `magnitude.next_up()` 在 `magnitude == f32::MAX` 时是 `+inf`, 于是
/// `next_up() - magnitude` 也是 `+inf` —— 而 `residual <= +inf` **恒真**,
/// 任何残差（包括 3.4e38 dB）都会被判成"落在测量分辨率里"。实测:
/// 2 s −19.999952 LUFS 的母带 + 目标 `Some(f32::MAX)` LUFS ⇒ 修复前
/// `NormalizeOutcome { gain_db: 0.0, bound: LoudnessTarget }` 而**样本一位未动**
/// —— 报告说"已经在目标上", 而目标差 3.4e38 LUFS。这与
/// [`ExportPreset::apply`] 文档里"`NormalizeOutcome` 永远描述一件真事"是同一条契约,
/// 只是入口换成了一个**有限**数（`Some(f32::INFINITY)` 那一档早就有判据了）。
///
/// `+inf` 不是一个间距, 因此这一格必须**不**吸收残差。判据是
/// `tests::a_finite_target_at_the_top_of_the_range_is_not_already_met`。
fn within_measurement_resolution(demand: f32, actual: f32, residual: f32) -> bool {
    let magnitude = demand.abs().max(actual.abs());
    let resolution = magnitude.next_up() - magnitude;
    resolution.is_finite() && residual.abs() <= resolution
}

/// 母带导出被拒绝的原因。
///
/// 每一种拒绝都是**有意的**：静默降级会把一个自相矛盾或元数据缺失的文件交给用户。
///
/// 本枚举**不实现 `Eq`**：[`Self::NonFiniteSamples`] 携带 `f32`, 而 `NaN` 让比较退化成
/// 偏序。`PartialEq` 仍然可用（判据用 `assert_eq!` 比错误值）。
#[derive(Clone, Debug, PartialEq)]
pub enum MasterExportError {
    /// 采样率不在内置五档（44.1 / 48 / 88.2 / 96 / 192 kHz）里 ⇒ 响度读数会错 ⇒ 拒绝。
    UnsupportedSampleRate(u32),
    /// 声道数不是 2（响度计量与常设预设都是立体声口径）⇒ 拒绝, **不**做下混。
    NotStereo(usize),
    /// 交错缓冲的长度不是偶数 ⇒ 最后一个样本落单 ⇒ 拒绝, **不**静默丢弃它。
    RaggedInterleavedBuffer(usize),
    /// `bext` 模板的版本不是 1 或 2 ⇒ 既不写, 也不猜。
    ///
    /// # 为什么需要**上界**这一半（实测缺口）
    ///
    /// [`crate::rf64::Bext::from_bytes`] 只接受版本 1 与 2。修复前
    /// [`export_master`] 只挡住"版本 < 2", 于是 `version = 3` 的模板会被
    /// `crate::rf64::Bext::to_bytes` 照原样写进文件, 而同一份字节交给本 crate 的
    /// 读取器得到 [`Rf64Error::UnsupportedBextVersion`]`(3)` —— 调用方拿到成功,
    /// 交付物却是一个**自己读不回来**的容器。判据是
    /// `the_export_refuses_a_bext_version_the_reader_cannot_read`。
    UnsupportedBextVersion(u16),
    /// `bext` 模板的某个文本字段取值在字段编码里**无法表示**（含 NUL）⇒ 既不写, 也不截断。
    ///
    /// # 为什么需要这一条（与版本上界同族的实测缺口）
    ///
    /// BWF 的文本字段是 NUL 终止的定长/变长字节串, 因此 [`crate::rf64::Bext::from_bytes`]
    /// 在第一个 NUL 处停止读取。修复前 [`export_master`] 会把含 NUL 的字段照写进文件,
    /// 而同一份字节读回来的字符串**比调用方给的那个短**（本机实测:
    /// `Description = "a\0b"` 读回 `"a"`, `OriginationTime = "13\0:37:00"` 读回 `"13"`）
    /// —— 调用方拿到成功, 交付物的元数据却与请求的不是同一个值。
    /// 判定与容器层共用 [`crate::rf64::Bext::field_that_does_not_round_trip`]。
    ///
    /// 检查点在**任何改写之前**: 失败时调用方的 [`RenderOutput`] 与它的位级摘要一位未动
    /// （与 [`Self::NonFiniteSamples`] 同一条纪律）。判据是
    /// `the_export_refuses_a_bext_field_the_reader_cannot_read_back`。
    UnrepresentableBextField {
        /// 出问题的字段名（BWF 的字段名, 如 `Description`）。
        field: &'static str,
    },
    /// `bext` 模板的版本小于 2 ⇒ 它没有 EBU R128 响度字段 [ARCH-FMT-001]。
    ///
    /// 拒绝而不是把版本改成 2：版本是调用方给的元数据语义, 本函数不改写它;
    /// 而 [`crate::rf64::Bext::to_bytes`] 对"版本 1 却有响度"会 panic,
    /// 对"版本 2 但无响度"也会 panic —— 两条路都只能靠拒绝避开。
    BextCannotCarryLoudness(u16),
    /// 母带缓冲里有 `NaN` / `±inf` 样本 ⇒ 拒绝, **不**静默换成一个 0 样本。
    ///
    /// `index` 是**交错缓冲里第一个**非有限样本的下标, `value` 是那个样本本身。
    ///
    /// 两个来源共用本变体: 调用方交进来的缓冲（在增益之前查）, 以及按预设施加增益
    /// **之后**变成非有限的缓冲（在回写之前查）。后者由 [`ExportPreset::apply`]
    /// 施加的一个**有限但溢出**的增益引起 —— 见 [`export_master`] 的 `# Errors`。
    ///
    /// # 为什么拒绝而不是让抖动层替换
    ///
    /// [`crate::dither::quantize`] 的契约是"别把 `NaN` 写进容器", 它把非有限样本换成
    /// `0.0`（32f 路径）或钳成一个整数端点（16/24 位路径）。若导出就此放行, 出来的文件
    /// 是一段**静音或端点直流**, 而 `bext` 的 EBU R128 块仍写着"实测"的响度与真峰值 ——
    /// 元数据与音频互相矛盾, 且调用方拿不到任何信号。同一条纪律的既有落点是
    /// [`crate::wav::check_match`]: 越界样本在那里也是**拒绝**（`RejectedFormat`）,
    /// 不是替换。
    NonFiniteSamples {
        /// 交错缓冲里第一个非有限样本的下标（样本计数, 不是帧计数）。
        index: usize,
        /// 那个非有限样本本身（`NaN` / `+inf` / `-inf`）。
        value: f32,
    },
    /// 容器写入失败（透传 [`Rf64Error`]）。
    Container(Rf64Error),
}

impl core::fmt::Display for MasterExportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedSampleRate(rate) => {
                write!(
                    f,
                    "响度计量不支持 {rate} Hz（内置档位: 44.1/48/88.2/96/192 kHz）"
                )
            }
            Self::NotStereo(channels) => {
                write!(f, "母带导出只支持立体声, 实际 {channels} 声道")
            }
            Self::RaggedInterleavedBuffer(len) => {
                write!(f, "交错缓冲长度 {len} 不是偶数（立体声的帧必须成对）")
            }
            Self::UnsupportedBextVersion(version) => write!(
                f,
                "bext 版本 {version} 的字段表未核验（读取器只接受 1 与 2）; \
                 写出去就会产出一个本 crate 读不回来的容器"
            ),
            Self::UnrepresentableBextField { field } => write!(
                f,
                "bext 的 {field} 字段取值含 NUL: 读取器在 NUL 处停止（或裁掉尾随 NUL）, \
                 写出去的元数据与请求的不是同一个值"
            ),
            Self::BextCannotCarryLoudness(version) => write!(
                f,
                "bext 版本 {version} 没有 EBU R128 响度字段, 无法承载实测响度 [ARCH-FMT-001]"
            ),
            Self::NonFiniteSamples { index, value } => write!(
                f,
                "母带缓冲的第 {index} 个样本是 {value}（非有限）; 导出会静默丢弃它, 因此拒绝"
            ),
            Self::Container(error) => write!(f, "容器写入失败: {error}"),
        }
    }
}

impl std::error::Error for MasterExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Container(error) => Some(error),
            _ => None,
        }
    }
}

/// 一次母带导出的产物。
///
/// 全部字段都是**构造期**的产物（本 crate 的契约是"完全离线", 见 crate 模块头）:
/// 没有一项会在实时音频线程上被求值。
#[derive(Clone, Debug, PartialEq)]
pub struct MasterExport {
    /// 整个容器文件的字节（头部 + `data` 负载 + 补位字节）。
    pub file: Vec<u8>,
    /// `data` chunk 的负载（抖动/量化之后的 PCM 字节）。
    pub payload: Vec<u8>,
    /// 写进容器的 `bext` 块。它的 `loudness` 是**实测**值, 不是模板里的哨兵。
    pub bext: Bext,
    /// 预设的结果（实际增益、谁定下它、增益前后两次测量）。
    pub outcome: NormalizeOutcome,
    /// 导出的位深。
    pub depth: BitDepth,
    /// 导出的帧数（= 交错缓冲长度 / 2）。
    pub frames: u64,
    /// **文件字节**的 SHA-256（判"同种子 ⇒ 逐字节相同"的载体; 不是样本的摘要）。
    pub digest: [u8; 32],
}

/// 扫出交错缓冲里**第一个** `NaN` / `±inf` 样本; 全部有限 ⇒ `Ok(())`。
///
/// 只读一遍缓冲, 零分配。它存在的理由是 [`crate::dither::quantize`] 的既有契约:
/// 非有限样本在量化时被**替换**成 `0.0`（32f）或一个整数端点（16/24 位）。替换本身
/// 是对的（容器里不许出现 `NaN` 位型）, 但导出不能因此**静默**产出一段静音:
/// `bext` 会同时写着"实测"的响度与真峰值, 元数据与音频于是互相矛盾。
///
/// 返回**第一个**命中的下标而不是"有/没有"两态: 调用方要能定位是哪一帧坏的。
fn require_finite_samples(samples: &[f32]) -> Result<(), MasterExportError> {
    match samples
        .iter()
        .copied()
        .enumerate()
        .find(|(_, value)| !value.is_finite())
    {
        Some((index, value)) => Err(MasterExportError::NonFiniteSamples { index, value }),
        None => Ok(()),
    }
}

/// 把一次渲染产物落成带**实测**响度元数据的广播级容器文件 [ARCH-FMT-001]。
///
/// 这一步把三条既有能力接成一条链, 顺序如下（每一步的顺序都有理由）:
///
/// 1. **校验**: 立体声、交错长度成对、`bext` 版本 ∈ `{1, 2}` 且 ≥ 2、全部样本有限
///    （见 [`MasterExportError`]。非有限样本在**施加增益之前**就被拒绝。
///    版本的上界与下界都查: 只有下界时 `version = 3` 会被写成一个
///    [`crate::rf64::Bext::from_bytes`] 读不回来的容器）;
/// 2. **[`ExportPreset::apply`]**: 按目标响度与真峰值上限**就地**施加增益
///    （上限赢时减小增益, 不削顶）; 它只施加由**有限**读数算出的增益, 因此有限输入
///    不会在这里变成非有限值（论证见函数体内那段注释）;
/// 3. **测量**: 用第 2 步返回的 `after`（在**抖动之前**的浮点母带上测的），
///    经 [`MasterLoudness::to_bext_loudness`] 写进 `bext` v2 的 EBU R128 块;
///    `after.true_peak_dbtp` 及其写进 `bext` 的 `MaxTruePeakLevel` 都是
///    [`MASTERING_TRUE_PEAK_OVERSAMPLING`]（**16×**）口径 —— 这是"导出天花板"的口径,
///    见模块文档 §"真峰值的口径";
/// 4. **抖动/量化**: [`crate::dither::quantize`]（16/24 位走 TPDF, 32f 透传）;
/// 5. **容器**: [`ContainerPlan::for_payload`] + [`write_container`]。
///
/// # 就地改写
///
/// 增益施加在 `master.samples` 上, 并且**重算** `master.digest`
/// （[`RenderOutput::digest_of`]）—— 否则缓冲与它的位级摘要会不一致, 而那份摘要是
/// L1 判据的载体。调用方因此既拿到文件, 也拿到归一化后的母带。
///
/// # 重复导出是幂等的（同一份母带 + 同一个预设 + 同一种子 ⇒ 同一份字节）
///
/// 在**同一个** `master` 上连续调用本函数两次（预设、位深、容器、种子都不变）⇒
/// 两次的 `file` / `payload` / `bext` / `digest` **逐字节相同**
/// （判据 `the_same_master_exported_twice_is_byte_identical`）。第二次的
/// `outcome.gain_db` 是 `0.0`: 第一次施加之后的残差落在**读数量化单位**以内
/// （本机实测恰好 1 ULP）, [`ExportPreset::apply`] 因此把它当成已达标
/// （见它的 §"重复施加同一个预设"）。
///
/// # 抖动源必须**从种子新建**, 不能跨两次导出复用同一个实例
///
/// 这一条是**允许的**非确定性, 但调用方必须照做: `rng` 是 `&mut`, 16/24 位路径上
/// 每个样本从中取两次抽样 —— 复用同一个实例意味着第二次导出的抖动序列与第一次不同,
/// 于是同一份母带、同一份参数会得到不同的字节。生产路径因此一律
/// [`crate::rng::dither_rng_for`]`(seed, node)` 现造一个（`lib.rs` 的端到端契约判据与
/// `mastering` 的判据都这么做）。32f 路径不取抽样, 因此不受影响
/// （`crate::rng` 的 `float_path_does_not_consume_the_rng` 钉住这一点）。
///
/// # 构造期与逐样本
///
/// 本函数**全部在构造期**：反交错、交错、`bext`、头部、文件缓冲各分配一次
/// （离线路径允许分配）。逐样本的循环只有两处 —— [`crate::dither::quantize`] 内部
/// 的量化, 以及本函数里 32f 用的交错拷贝。本函数**不在**音频线程上被调用。
///
/// # Errors
///
/// 见 [`MasterExportError`]。`sample_rate` 不受支持时**不静默回落**到 48 kHz;
/// 母带里有 `NaN` / `±inf` 样本时**不静默替换成 0** —— 这条纪律对**两处**都成立:
/// 调用方交进来的缓冲（增益之前）, 以及按预设施加增益**之后**的缓冲。
/// 后一种由目标本身是有限数、但算出的增益把样本推出 `f32` 有限域引起（判据
/// `the_export_refuses_a_gain_that_overflows_the_master`）。两种情况都**在回写
/// `master` 之前**拒绝, 因此失败时调用方的缓冲与摘要一位未动。
pub fn export_master(
    sample_rate: u32,
    master: &mut RenderOutput,
    preset: ExportPreset,
    depth: BitDepth,
    preferred: ContainerKind,
    metadata: &Bext,
    rng: &mut impl DitherRng,
) -> Result<MasterExport, MasterExportError> {
    if master.channels != 2 {
        return Err(MasterExportError::NotStereo(master.channels));
    }
    if !master.samples.len().is_multiple_of(2) {
        return Err(MasterExportError::RaggedInterleavedBuffer(
            master.samples.len(),
        ));
    }
    if !matches!(metadata.version, 1 | 2) {
        return Err(MasterExportError::UnsupportedBextVersion(metadata.version));
    }
    if metadata.version < 2 {
        return Err(MasterExportError::BextCannotCarryLoudness(metadata.version));
    }
    // 文本字段的取值必须能被读取器**读回同一个字符串**。与上面两条版本检查同一个位置:
    // 都在**任何改写之前**, 因此拒绝时调用方的缓冲与摘要一位未动。
    if let Some(field) = metadata.field_that_does_not_round_trip() {
        return Err(MasterExportError::UnrepresentableBextField { field });
    }
    // 非有限样本在**任何**改写之前就拒绝: 这样 `master` 保持调用方交进来的原样
    // （不触发"先施加增益、再报错"的半成品状态）, 且 `NaN` 不会先污染响度读数。
    require_finite_samples(&master.samples)?;

    // 帧数取自**缓冲的实际长度**（不是 `master.frames`）: 写进 `ds64` 的必须是
    // 文件里真有的帧数, 否则容器会声明一段不存在的音频。
    let frames = master.samples.len() / 2;

    // 反交错: `ExportPreset::apply` 的接口是左右两路切片（与本模块其余接口一致）。
    let mut left: Vec<f32> = Vec::with_capacity(frames);
    let mut right: Vec<f32> = Vec::with_capacity(frames);
    for pair in master.samples.as_chunks::<2>().0 {
        left.push(pair[0]);
        right.push(pair[1]);
    }

    let outcome = preset
        .apply(sample_rate, &mut left, &mut right)
        .ok_or(MasterExportError::UnsupportedSampleRate(sample_rate))?;

    // 增益**之后**再查一遍有限性, 而且查在**回写 `master` 之前**。
    //
    // 旧实现只有上面那一遍（施加增益之前的调用方缓冲）, 理由是"有限的 f32 样本乘上
    // 有限的线性增益不会产生 NaN"。那条论证对**调用方给的目标**不成立: 目标本身有限,
    // 不代表由它算出的增益不会把样本推出 f32 的有限域。实测（见判据
    // `the_export_refuses_a_gain_that_overflows_the_master`）: 2 秒 −20.00 LUFS 的母带
    // + 目标 `1e38` LUFS ⇒ 增益 `1e38` dB ⇒ 96,000 个样本全部变成 `+inf`,
    // 而旧实现照旧返回 `Ok` —— 容器写成功, 里面的样本却是量化器钳出来的轨,
    // `bext` 里更是一份由钳位值算出的读数。
    //
    // 放在回写之前: 失败时调用方的 `RenderOutput` 与它的位级摘要**一位都没动**
    // （与上面那遍"在任何改写之前拒绝"同一条纪律）。
    require_finite_samples(&left)?;
    require_finite_samples(&right)?;

    // 把归一化后的母带回写, 并让位级摘要跟上传缓冲 —— 摘要不许过期。
    for (slot, (left_sample, right_sample)) in master
        .samples
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(left.iter().zip(right.iter()))
    {
        slot[0] = *left_sample;
        slot[1] = *right_sample;
    }
    // 到这里 `left`/`right` 已被上面那一遍有限性检查确认过, 因此回写是安全的,
    // 位级摘要也跟着母带一起更新（摘要不许过期）。
    master.digest = RenderOutput::digest_of(&master.samples);

    // 实测响度进 `bext` v2 的 EBU R128 块。测不出的量由 `to_bext_loudness` 写哨兵。
    let mut bext = metadata.clone();
    bext.loudness = Some(outcome.after.to_bext_loudness());

    let mut interleaved: Vec<f32> = Vec::with_capacity(frames * 2);
    for (left_sample, right_sample) in left.iter().zip(right.iter()) {
        interleaved.push(*left_sample);
        interleaved.push(*right_sample);
    }
    let payload = quantize(&interleaved, depth, rng).to_le_bytes();

    let format = if depth.is_integer() {
        PcmFormat::integer(2, sample_rate, depth.bits())
    } else {
        PcmFormat::float(2, sample_rate, depth.bits())
    };
    let plan = ContainerPlan::for_payload(
        preferred,
        format,
        payload.len() as u64,
        frames as u64,
        Some(bext.clone()),
    );
    let mut file: Vec<u8> = Vec::with_capacity(plan.header_bytes().len() + payload.len() + 1);
    write_container(&mut file, &plan, &payload).map_err(MasterExportError::Container)?;

    Ok(MasterExport {
        digest: sha256_of(&file),
        file,
        payload,
        bext,
        outcome,
        depth,
        frames: frames as u64,
    })
}

/// 对任意字节串取 SHA-256。
///
/// 与 [`RenderOutput::digest_of`] 的区别是**输入**: 那个对 `f32` 位型取摘要,
/// 这个对文件字节取摘要。同种子导出的两个文件靠它比较。
fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let output = hasher.finalize();
    let mut digest = [0u8; 32];
    for (slot, byte) in digest.iter_mut().zip(output.iter()) {
        *slot = *byte;
    }
    digest
}

/// 测一段母带的全部读数; 采样率不受支持 ⇒ `None`。
///
/// 信号被遍历三遍（短时窗口扫描、门限积分两遍）。这是**离线**接口, 代价可接受;
/// 实时路径不许调用它（本 crate 的契约本来就是"完全离线", 见 crate 的模块头文档）。
///
/// 真峰值按 [`MASTERING_TRUE_PEAK_OVERSAMPLING`]（**16×**）测量 —— 母带这一侧的口径,
/// 依据见模块文档 §"真峰值的口径"。要指定倍数（例如逐通道计量的 8×）用
/// [`measure_master_at`]。
///
/// # 声道长度不等时按**较短者**测量
///
/// 三处读数全部只覆盖 `min(left.len(), right.len())` 帧:
///
/// - 短时窗口（[`scan_short_term`] 的 `frames`）;
/// - 门限积分（`yeban_dsp::loudness` 的 `GatedLoudness` 自己就按 `min` 取）;
/// - **真峰值**（本函数里那两个检测器）。
///
/// 第三条是本函数此前的缺口（实测见判据
/// `tests::the_true_peak_of_a_ragged_pair_comes_from_the_shorter_channel`）:
/// 旧实现把两路**整条**切片喂给各自的检测器, 于是长边多出来的尾巴也进了真峰值。
/// 这不只是"读数偏大" —— [`ExportPreset::apply`] 用这个读数算增益, 而增益只施加在
/// `min` 帧上, 因此 [`GainBound::TruePeakCeiling`] 会声称"上限赢了", 而尾巴一位都没改
/// ⇒ 输出仍然超过上限（判据 `tests::a_true_peak_ceiling_is_really_achieved_on_ragged_channels`）。
#[must_use]
pub fn measure_master(sample_rate: u32, left: &[f32], right: &[f32]) -> Option<MasterLoudness> {
    measure_master_at(sample_rate, left, right, MASTERING_TRUE_PEAK_OVERSAMPLING)
}

/// 与 [`measure_master`] 相同, 但**显式指定**真峰值过采样倍数。
///
/// 两次调用（同一个信号、两个倍数）除 [`MasterLoudness::true_peak_dbtp`] 与
/// [`MasterLoudness::oversampling`] 之外**每一项都相同**: 响度三件套（积分、瞬时、短时）
/// 与真峰值检测器无关, 本函数只把倍数喂给两个检测器。
///
/// # 为什么倍数必须显式给出
///
/// `yeban_dsp::meter::TruePeakDetector::new()` 给的是 8×, 而母带母线 / 导出天花板按
/// 上游台账 §2.5 的结论要用 16×。若把倍数留给调用方"顺手用默认值", 母带这一侧就会
/// 悄悄退回 8×（实测差 0.026969 dB, 见 [`MASTERING_TRUE_PEAK_OVERSAMPLING`]）——
/// 这正是本函数存在的理由。
///
/// # 读数的口径自带
///
/// [`MasterLoudness::oversampling`] 记录本次用的是哪一档, 因此不必从调用链上下文
/// 推断一个 dBTP 读数的口径。
#[must_use]
pub fn measure_master_at(
    sample_rate: u32,
    left: &[f32],
    right: &[f32],
    oversampling: TruePeakOversampling,
) -> Option<MasterLoudness> {
    let rate = sample_rate as f32;
    let scan = scan_short_term(rate, left, right)?;
    let integrated_lufs = GatedLoudness::integrated_stereo_at(rate, left, right)?;

    // `TruePeakOversampling` 是**封闭**的枚举, 两档都在 `yeban-dsp` 的支持集里
    // （判据 `both_oversampling_choices_are_supported_by_the_detector` 钉住这条）。
    // 这里 `expect` 而不是回落: 上游若有一天不再支持某一档, 母带读数**必须是红**,
    // 不能安静地换一个倍数继续算（那正是"口径漂移"）。
    let mut detector_left = TruePeakDetector::with_oversampling(oversampling.phases())
        .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");
    let mut detector_right = TruePeakDetector::with_oversampling(oversampling.phases())
        .expect("TruePeakOversampling 的两档都必须被 yeban-dsp 支持");

    let frames = left.len().min(right.len());
    detector_left.process(&left[..frames]);
    detector_right.process(&right[..frames]);
    let true_peak = detector_left.true_peak().max(detector_right.true_peak());

    Some(MasterLoudness {
        integrated_lufs,
        loudness_range_lu: loudness_range_from_short_term(&scan.short_terms),
        max_momentary_lufs: scan.max_momentary_lufs,
        max_short_term_lufs: scan.max_short_term_lufs,
        true_peak_dbtp: amplitude_to_dbtp(true_peak),
        oversampling,
    })
}

/// 按 **1 s 步进**采样 3 s 短时窗口的读数（LUFS）; 采样率不受支持 ⇒ `None`。
///
/// 口径来自 `docs/ledger/dsp-loudness-notes.md:548`（N4）:"按 −20 LU 相对门限对 3 s 短时值
/// 做直方图（**1 s 步进**）"。未满一个整秒的尾巴**不产生**读数。
///
/// **前两条必是 `NEG_INFINITY`**: 3 s 窗口在 t = 3 s 才第一次填满
/// （`crate::loudness::GatedLoudness::short_term_lufs` 的文档: "窗口还没满 ⇒ 负无穷"）。
/// 它们是"窗口未满", 不是"很安静"; [`loudness_range_from_short_term`] 会把它们门限掉。
#[must_use]
pub fn short_term_values(sample_rate: u32, left: &[f32], right: &[f32]) -> Option<Vec<f32>> {
    scan_short_term(sample_rate as f32, left, right).map(|scan| scan.short_terms)
}

/// 短时扫描的内部结果: 1 s 步进的短时值 + 窗口最大值。
struct Scan {
    short_terms: Vec<f32>,
    max_momentary_lufs: f32,
    max_short_term_lufs: f32,
}

/// 用一个 [`GatedLoudness`] 喂完整段信号, 每 **1 s** 读一次短时值。
///
/// **尾巴必须也喂进 meter**: 不足一个整秒的剩余帧**不产生** short-term 读数
/// （1 s 步进的契约, 见 [`short_term_values`]）, 但它们仍是信号的一部分 ——
/// `max_momentary_lufs`（400 ms 窗口）与 `max_short_term_lufs`（3 s 窗口）是
/// **整段信号的最大值**, 不喂尾巴就会漏掉尾巴里的窗口。
///
/// 旧实现的缺口（实测, 见判据
/// `tests::the_tail_still_reaches_the_momentary_and_short_term_maxima`）:
/// 循环条件 `start + step <= frames` 之后没有任何尾巴喂入, 于是 48 kHz、
/// 前 4 s 数字静音 + 尾 0.5 s −20 dBFS 的 997 Hz 正弦给出
/// `integrated_lufs = -21.548813`（有限）而两个最大值**都是** `NEG_INFINITY`
/// ⇒ `bext` 的 `LoudnessValue` 写实测值、`MaxMomentaryLoudness` /
/// `MaxShortTermLoudness` 写 `UNKNOWN` 哨兵, 同一份元数据自相矛盾。
fn scan_short_term(sample_rate: f32, left: &[f32], right: &[f32]) -> Option<Scan> {
    let mut meter = GatedLoudness::for_sample_rate(sample_rate)?;
    let step = sample_rate.round() as usize;
    if step == 0 {
        return None;
    }
    let frames = left.len().min(right.len());
    let mut short_terms = Vec::with_capacity(frames / step + 1);
    let mut start = 0usize;
    while start + step <= frames {
        let end = start + step;
        meter.add_stereo(&left[start..end], &right[start..end]);
        short_terms.push(meter.short_term_lufs());
        start = end;
    }
    // 尾巴: **不推** short-term 读数（1 s 步进的契约不许变）, 但必须进 meter,
    // 否则尾巴里的瞬时/短时窗口到不了两个最大值。
    if start < frames {
        meter.add_stereo(&left[start..frames], &right[start..frames]);
    }
    Some(Scan {
        short_terms,
        max_momentary_lufs: meter.max_momentary_lufs(),
        max_short_term_lufs: meter.max_short_term_lufs(),
    })
}

/// 由 1 s 步进的短时值算 **LRA**（LU）; 没有任何值过门限 ⇒ `None`。
///
/// 三步（模块文档 §"规范状态" 有依据与未核实项）:
///
/// 1. **绝对门限** `Γa = −70 LUFS`（`crate::loudness::ABSOLUTE_GATE_LUFS`, BS.1770-4）:
///    留下有限且**严格大于** `Γa` 的短时值。`NEG_INFINITY`（窗口未满）在这里被丢掉。
/// 2. **相对门限** `Γr = (过 Γa 者的平均响度) + LRA_RELATIVE_GATE_LU`（即 `−20 LU`）;
///    留下**严格大于** `Γr` 的值。
/// 3. **LRA = P95 − P10**, 百分位按**线性插值**取（见私有函数 `percentile` 的注释）。
///
/// 结果被钳到 `≥ 0`（浮点误差可能让 P95 比 P10 低一个最低有效位）。
#[must_use]
pub fn loudness_range_from_short_term(values: &[f32]) -> Option<f32> {
    let mut gated: Vec<f32> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite() && f64::from(*value) > ABSOLUTE_GATE_LUFS)
        .collect();
    if gated.is_empty() {
        return None;
    }

    let mean_power = gated
        .iter()
        .map(|value| loudness_to_power(f64::from(*value)))
        .sum::<f64>()
        / gated.len() as f64;
    let relative_gate = LUFS_OFFSET_DB + 10.0 * libm::log10(mean_power) + LRA_RELATIVE_GATE_LU;
    gated.retain(|value| f64::from(*value) > relative_gate);
    if gated.is_empty() {
        return None;
    }

    gated.sort_by(f32::total_cmp);
    let low = percentile(&gated, 0.10);
    let high = percentile(&gated, 0.95);
    Some((high - low).max(0.0))
}

/// 排序后的切片上取**线性插值**百分位（R type 7 / numpy 默认）。
///
/// `fraction = 0.10` ⇒ P10, `0.95` ⇒ P95。`sorted` 必须非空且升序。
fn percentile(sorted: &[f32], fraction: f64) -> f32 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = fraction * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        return sorted[lower];
    }
    let weight = (rank - lower as f64) as f32;
    sorted[lower] + weight * (sorted[upper] - sorted[lower])
}

/// LUFS ⇒ 均方能量（BS.1770-4 的 `LUFS = −0.691 + 10·log10(z)` 反解）。
fn loudness_to_power(lufs: f64) -> f64 {
    libm::pow(10.0, (lufs - LUFS_OFFSET_DB) / 10.0)
}

/// 线性幅度 ⇒ dBTP。
///
/// 走 `libm::log10f`（[ARCH-DET-001]: 不使用平台 libm）, 因此**不**复用
/// `yeban_dsp::meter::dbfs`（后者走 std 的 `f32::log10`）。`幅度 ≤ 0` ⇒ `NEG_INFINITY`。
fn amplitude_to_dbtp(amplitude: f32) -> f32 {
    if amplitude > 0.0 {
        20.0 * libm::log10f(amplitude)
    } else {
        f32::NEG_INFINITY
    }
}
