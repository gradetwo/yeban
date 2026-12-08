//! 声明时长与解码帧数的对账 —— **零第三方依赖**的纯逻辑层。
//!
//! 为什么单独一层：容器（WAV 的 `data` 块尺寸、FLAC 的 `STREAMINFO.total_samples`）
//! 会**声明**一个总帧数，而解码器实际解出的是另一个数。两者不一致时，产品行为必须
//! 是"明确报错"而不是"猜一个"—— 猜出来的时长会让卷帘视口、剪辑边界与自动化对齐全部偏移。
//!
//! 规范来源 (Normative): `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.1
//! [ARCH-DET-001]（同输入 → 同输出；时长是资产元数据的一部分，必须可信）。
//!
//! 边界: 本模块只做整数对账，不认识容器、不认识 symphonia。默认容差是 **0 帧**
//! （本 crate 只启用无损编解码与按包解码的 Vorbis），见
//! [`crate::limits::DURATION_TOLERANCE_FRAMES`]。

use std::error::Error;
use std::fmt;

/// 对账结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconciliation {
    /// 容器没有可用的声明（`None`，或声明为 0 —— 容器规范里 0 表示"未知"）。
    DeclaredUnknown,
    /// 声明值与解出值逐帧一致。
    Exact,
    /// 声明值与解出值在调用方给出的容差内一致。
    WithinTolerance {
        /// 两者的绝对差。
        delta: u64,
    },
    /// 超出容差 —— 调用方必须据此报错。
    OutsideTolerance {
        /// 容器声明的帧数。
        declared: u64,
        /// 解码器实际解出的帧数。
        decoded: u64,
        /// 生效的容差（帧）。
        tolerance: u64,
        /// 绝对差。
        delta: u64,
    },
}

impl Reconciliation {
    /// 是否被认为"对账通过"。
    #[must_use]
    pub fn is_reconciled(self) -> bool {
        !matches!(self, Self::OutsideTolerance { .. })
    }

    /// 把结论转成 `Result`：失败时给出可直接进错误消息的结构化细节。
    ///
    /// # Errors
    ///
    /// 当结论是 [`Reconciliation::OutsideTolerance`] 时返回 [`Mismatch`]。
    pub fn into_result(self) -> Result<Self, Mismatch> {
        match self {
            Self::OutsideTolerance {
                declared,
                decoded,
                tolerance,
                delta,
            } => Err(Mismatch {
                declared,
                decoded,
                tolerance,
                delta,
            }),
            other => Ok(other),
        }
    }
}

/// 对账失败的细节（携带双方数字，让 CI 日志能直接定位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    /// 容器声明的帧数。
    pub declared: u64,
    /// 解码器实际解出的帧数。
    pub decoded: u64,
    /// 生效的容差（帧）。
    pub tolerance: u64,
    /// 绝对差。
    pub delta: u64,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "container declares {} frames but {} frames were decoded \
             (delta {}, tolerance {})",
            self.declared, self.decoded, self.delta, self.tolerance
        )
    }
}

impl Error for Mismatch {}

/// 编码器延迟／填充带来的合法帧数偏差上界：`delay + padding + 1`。
///
/// 为什么 +1：无损容器要求逐帧相等；有损/gapless 容器（MP3 等）的声明帧数与
/// 解出帧数之间允许一个**区间端点**的舍入差。`delay`/`padding` 本身是容器
/// 显式声明的裁剪量，把它们加回来是规范允许的 gapless 形态，不是放水。
/// `u32` 两项先转 `u64` 再饱和相加，声明畸形（`u32::MAX`）不会溢出。
#[must_use]
pub fn encoder_tolerance(delay: Option<u32>, padding: Option<u32>) -> u64 {
    match (delay, padding) {
        // 无损容器没有这两个字段 ⇒ 仍然逐帧相等；⛔ 不凭"反正加 1 帧"放宽。
        (None, None) => 0,
        (delay, padding) => u64::from(delay.unwrap_or(0))
            .saturating_add(u64::from(padding.unwrap_or(0)))
            .saturating_add(1),
    }
}

/// 调用方基线与编码器声明容差取**较大者**。
///
/// 默认 `DURATION_TOLERANCE_FRAMES = 0`（无损容器逐帧相等）；只有容器真的
/// 上报了 `Track::delay` / `Track::padding`，才把容差抬到
/// [`encoder_tolerance`]。调用方显式给更大的容差时仍尊重调用方。
#[must_use]
pub fn effective_tolerance(base: u64, delay: Option<u32>, padding: Option<u32>) -> u64 {
    base.max(encoder_tolerance(delay, padding))
}

/// 把容器声明的总帧数与解码得到的帧数对账。
///
/// 语义（写死进判据）：
/// - `declared` 为 `None` 或 `Some(0)` ⇒ [`Reconciliation::DeclaredUnknown`]（0 在容器规范里
///   表示"未知"，不得当成"零长"去和真实帧数比较）；
/// - `|declared - decoded| == 0` ⇒ [`Reconciliation::Exact`]；
/// - `0 < |declared - decoded| <= tolerance` ⇒ [`Reconciliation::WithinTolerance`]；
/// - 否则 ⇒ [`Reconciliation::OutsideTolerance`]（调用方据此报错，绝不"取较小者"）。
#[must_use]
pub fn reconcile(declared: Option<u64>, decoded: u64, tolerance: u64) -> Reconciliation {
    let Some(declared) = declared else {
        return Reconciliation::DeclaredUnknown;
    };
    if declared == 0 {
        return Reconciliation::DeclaredUnknown;
    }
    let delta = declared.abs_diff(decoded);
    if delta == 0 {
        Reconciliation::Exact
    } else if delta <= tolerance {
        Reconciliation::WithinTolerance { delta }
    } else {
        Reconciliation::OutsideTolerance {
            declared,
            decoded,
            tolerance,
            delta,
        }
    }
}
