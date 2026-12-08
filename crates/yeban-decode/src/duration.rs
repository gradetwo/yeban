//! 声明时长与解码帧数的对账 —— **零第三方依赖**的纯逻辑层。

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
#[must_use]
pub fn encoder_tolerance(delay: Option<u32>, padding: Option<u32>) -> u64 {
    match (delay, padding) {
        (None, None) => 0,
        (delay, padding) => u64::from(delay.unwrap_or(0))
            .saturating_add(u64::from(padding.unwrap_or(0)))
            .saturating_add(1),
    }
}

/// 调用方基线与编码器声明容差取**较大者**。
#[must_use]
pub fn effective_tolerance(base: u64, delay: Option<u32>, padding: Option<u32>) -> u64 {
    base.max(encoder_tolerance(delay, padding))
}

/// 把容器声明的总帧数与解码得到的帧数对账。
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
