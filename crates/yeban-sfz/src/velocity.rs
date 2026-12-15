//! SFZ 力度 → 振幅映射：`amp_veltrack` 与 `amp_velcurve_N`。

use crate::curve::CurvePoint;

/// `amp_veltrack` 的规范缺省值（%，对应平方力度曲线 `(vel/127)^2`）。
pub const AMP_VELTRACK_DEFAULT: f32 = 100.0;

/// 线性力度曲线对应的 `amp_veltrack` 值（%，对应 `(vel/127)^1 = vel/127`）。
pub const AMP_VELTRACK_LINEAR: f32 = 50.0;

/// `amp_veltrack` 的规范下界（%）。
pub const AMP_VELTRACK_MIN: f32 = -100.0;

/// `amp_veltrack` 的规范上界（%）。
pub const AMP_VELTRACK_MAX: f32 = 100.0;

/// `amp_velcurve_N` 的 `N` 下界（含）：规范正文写 "N can be from 0 to 127"。
pub const MIN_VELCURVE_INDEX: u8 = 0;

/// `amp_velcurve_N` 的 `N` 上界（含）。
pub const MAX_VELCURVE_INDEX: u8 = 127;

/// `amp_velcurve_N` 取值的下界（含）：规范表格 Range = `0 to 1`。
pub const MIN_VELCURVE_AMPLITUDE: f32 = 0.0;

/// `amp_velcurve_N` 取值的上界（含）：规范表格 Range = `0 to 1`。
pub const MAX_VELCURVE_AMPLITUDE: f32 = 1.0;

/// 一条 `amp_velcurve_N` 力度曲线。
#[derive(Debug, Clone, PartialEq)]
pub struct VelocityCurve {
    points: Vec<CurvePoint>,
}

impl VelocityCurve {
    /// 用文件里读到的**显式**点构造一条力度曲线（解析器内部使用）。
    pub(crate) fn from_points(points: impl IntoIterator<Item = CurvePoint>) -> Self {
        let mut sorted: Vec<CurvePoint> = points.into_iter().collect();
        sorted.sort_by_key(|point| point.at);
        let mut points: Vec<CurvePoint> = Vec::with_capacity(sorted.len());
        for point in sorted {
            match points.last_mut() {
                Some(last) if last.at == point.at => *last = point,
                _ => points.push(point),
            }
        }
        if points.first().map(|point| point.at) != Some(0) {
            points.insert(0, CurvePoint { at: 0, value: 0.0 });
        }
        if points.last().map(|point| point.at) != Some(127) {
            points.push(CurvePoint {
                at: 127,
                value: 1.0,
            });
        }
        Self { points }
    }

    /// 全部点（含补齐的缺省端点），按 `at` 升序；首点 `at == 0`、末点 `at == 127`。
    #[must_use]
    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// 求 `velocity` 处的归一化振幅。
    #[must_use]
    pub fn amplitude(&self, velocity: u8) -> f32 {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return 0.0;
        };
        if velocity <= first.at {
            return first.value;
        }
        if velocity >= last.at {
            return last.value;
        }
        let upper = self.points.partition_point(|point| point.at <= velocity);
        if upper == 0 || upper >= self.points.len() {
            return last.value;
        }
        let low = self.points[upper - 1];
        let high = self.points[upper];
        let span = high.at.saturating_sub(low.at);
        let t = f32::from(velocity.saturating_sub(low.at)) / f32::from(span);
        low.value + t * (high.value - low.value)
    }
}

/// `amp_veltrack` 的力度 → 线性振幅律（工程裁决，见模块文档）。
#[must_use]
pub fn veltrack_gain(velocity: u8, amp_veltrack: f32) -> f32 {
    if velocity == 0 {
        return 0.0;
    }
    let ratio = f64::from(velocity) / 127.0;
    let exponent = 2.0 * f64::from(amp_veltrack) / 100.0;
    ratio.powf(exponent) as f32
}

/// 线性力度 → 振幅映射（等价于 `veltrack_gain(velocity, AMP_VELTRACK_LINEAR)` = `velocity / 127`）。
#[must_use]
pub fn veltrack_linear_gain(velocity: u8) -> f32 {
    f32::from(velocity) / 127.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn veltrack_linear_gain_matches_amp_veltrack_50() {
        for v in 0..=127_u8 {
            let linear = veltrack_linear_gain(v);
            let via_track = veltrack_gain(v, AMP_VELTRACK_LINEAR);
            assert!(
                (linear - via_track).abs() < 1e-6,
                "v={v}: linear={linear}, via_track={via_track}"
            );
        }
        // SFZ 规范默认仍为 100%（平方曲线）
        assert!(
            (veltrack_gain(64, AMP_VELTRACK_DEFAULT) - (64.0 / 127.0_f32).powi(2)).abs() < 1e-5
        );
    }
}
