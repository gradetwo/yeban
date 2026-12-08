//! SFZ `<curve>` 头：MIDI CC 调制曲线表。

use std::borrow::Cow;

/// 曲线上的一个显式点：`vNNN` 里的 `NNN` 是 [`CurvePoint::at`]，取值是 [`CurvePoint::value`]。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    /// 横坐标（`0..=127`）：`<curve>` 的 `vNNN` 里的 `NNN`，
    pub at: u8,
    /// 该点的取值。规范允许负值；本 crate 不钳位。
    pub value: f32,
}

/// 内建曲线 0：`Default`，`0 to 1`，`Linear`。
static BUILT_IN_0: [CurvePoint; 2] = [
    CurvePoint { at: 0, value: 0.0 },
    CurvePoint {
        at: 127,
        value: 1.0,
    },
];

/// 内建曲线 1：`Bipolar`，`-1 to 1`，`Linear`（ARIA 下 CC10 声像的缺省曲线）。
static BUILT_IN_1: [CurvePoint; 2] = [
    CurvePoint { at: 0, value: -1.0 },
    CurvePoint {
        at: 127,
        value: 1.0,
    },
];

/// 内建曲线 2：`Inverted`，`1 to 0`，`Linear`。
static BUILT_IN_2: [CurvePoint; 2] = [
    CurvePoint { at: 0, value: 1.0 },
    CurvePoint {
        at: 127,
        value: 0.0,
    },
];

/// 内建曲线 3：`Bipolar inverted`，`1 to -1`，`Linear`。
static BUILT_IN_3: [CurvePoint; 2] = [
    CurvePoint { at: 0, value: 1.0 },
    CurvePoint {
        at: 127,
        value: -1.0,
    },
];

/// 内建曲线（规范保证不可覆写）的**最大**编号：`0..=6` 都是内建。
pub const MAX_BUILT_IN_CURVE_INDEX: u8 = 6;

/// ARIA 允许的 `curve_index` 上界（规范原文：`from 0 to 254`）。
pub const MAX_CURVE_INDEX: u8 = 254;

/// 一条 `<curve>` 头定义的曲线（或一条内建曲线）。
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    index: u8,
    points: Cow<'static, [CurvePoint]>,
}

impl Curve {
    /// 用文件里读到的点表构造一条曲线（解析器内部使用）。
    pub(crate) fn from_points(index: u8, points: Vec<CurvePoint>) -> Self {
        Self {
            index,
            points: Cow::Owned(points),
        }
    }

    /// 取一条 ARIA 内建曲线：`0..=3` 有规范公式（线性 A→B），`4..=6` 是 `Nonlinear`
    #[must_use]
    pub fn built_in(index: u8) -> Option<Self> {
        let points: &'static [CurvePoint] = match index {
            0 => &BUILT_IN_0,
            1 => &BUILT_IN_1,
            2 => &BUILT_IN_2,
            3 => &BUILT_IN_3,
            _ => return None,
        };
        Some(Self {
            index,
            points: Cow::Borrowed(points),
        })
    }

    /// 曲线编号（规范 `curve_index`，`0..=254`）。
    #[must_use]
    pub fn index(&self) -> u8 {
        self.index
    }

    /// 全部显式点，按 `at` 升序；首点 `at == 0`、末点 `at == 127`（规范缺省已补齐）。
    #[must_use]
    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// 求 `x` 处的曲线值（＝ [`curve_value_at`] 作用在 [`Curve::points`] 上）。
    #[must_use]
    pub fn value_at(&self, x: f32) -> f32 {
        curve_value_at(&self.points, x)
    }
}

/// **曲线求值的唯一实现**（`Curve::value_at` 与摊平表的[烘焙曲线]共用它
#[must_use]
pub fn curve_value_at(points: &[CurvePoint], x: f32) -> f32 {
    if x.is_nan() {
        return f32::NAN;
    }
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    if x <= f32::from(first.at) {
        return first.value;
    }
    if x >= f32::from(last.at) {
        return last.value;
    }
    let upper = points.partition_point(|point| f32::from(point.at) <= x);
    if upper == 0 || upper >= points.len() {
        return last.value;
    }
    let low = points[upper - 1];
    let high = points[upper];
    let t = (x - f32::from(low.at)) / f32::from(high.at - low.at);
    low.value + t * (high.value - low.value)
}
