//! K-S 调式检测：F0 轨迹 → 调式（根音＋大／小）与置信度（P2-2，vocaledit Phase 2 第四项）。
//!
//! # 算法（跟进清单 P2-2，按描述 clean-room 重写）
//!
//! Krumhansl-Schmuckler：24 候选（12 根音 × 大／小）；F0 轨迹折叠为 12 维
//! pitch class 直方图（可帧能量加权），与旋转后的 K-S profile 做余弦相似度
//! 匹配；置信度＝最优 − 次优。无状态、可跨线程共享。
//!
//! K-S profile 是公开音乐学成果（Krumhansl & Kessler 1982），不属任何厂商
//! 专有；本模块不含 OpenTune 代码（见文末许可注）。
//!
//! # 与 Phase 1 的关系
//!
//! Phase 1 不做调式检测（修音目标来自乐谱）；本模块是新增能力，不改 Phase 1
//! 任何行为。后续若检测结果与乐谱调式冲突，**以乐谱为准**、检测结果仅作提示，
//! 不得自动覆盖乐谱调式。
//!
//! # 用途
//!
//! 自动修音的前置步骤（修音目标音阶的默认选择）与 MCP 工具候选。
//!
//! # 离线限定
//!
//! 本模块只用于离线分析，绝不进入实时回调：`detect_key` 在整条 F0 轨迹上
//! 一次算完，不做逐采样定长预算。
//!
//! # 置信度的诚实口径（实测，见 `REPORT-p2-2.md`）
//!
//! 置信度（最优 − 次优）是弱判据：同根音大／小调与关系大小调在 pitch class
//! 空间里近乎重合。实测：C 大调三和弦侧重轨迹 0.113；A 小调三和弦侧重轨迹
//! 0.058；均匀音阶跑动 0.017–0.042；半音阶 0.000。计划里的“>0.1”门只对
//! 大调侧重轨迹成立，小调到不了 0.1——这是方法本身的几何性质，不是实现
//! 缺陷。本模块不断言小调置信度 >0.1；测试按实测值钉门，偏差已记进报告
//! 供裁决。

/// Krumhansl-Schmuckler 大调 profile（Krumhansl & Kessler 1982），下标＝相对根音的半音数。
const MAJOR_PROFILE: [f32; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];

/// Krumhansl-Schmuckler 小调 profile（Krumhansl & Kessler 1982），下标＝相对根音的半音数。
const MINOR_PROFILE: [f32; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// pitch class 名（下标＝pitch class，0＝C）。
const TONIC_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// 一次调式检测的结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDetection {
    /// 根音 pitch class（0＝C，…，11＝B）。
    pub tonic: u8,
    /// `true`＝大调，`false`＝小调。
    pub major: bool,
    /// 置信度＝最优余弦相似度 − 次优余弦相似度，∈ [0, 1]。
    pub confidence: f32,
}

impl KeyDetection {
    /// 如 `"C major"`／`"A minor"`。
    pub fn name(&self) -> String {
        format!(
            "{} {}",
            TONIC_NAMES[self.tonic as usize],
            if self.major { "major" } else { "minor" }
        )
    }
}

/// 把 F0 轨迹（Hz，每帧一个值）折叠为 12 维 pitch class 直方图。
///
/// * `f0_hz`：每帧基频；≤0 或非有限帧视为清音／未测，跳过。
/// * `energy`：可选逐帧能量权重；`Some` 时长度须与 `f0_hz` 相同，否则返回
///   `None`。`None` 时每帧权重 1.0。
/// * 全部帧都跳过（空输入／全清音）时返回 `None`。
pub fn pitch_class_histogram(f0_hz: &[f32], energy: Option<&[f32]>) -> Option<[f32; 12]> {
    if let Some(w) = energy
        && w.len() != f0_hz.len()
    {
        return None;
    }
    let mut hist = [0.0f32; 12];
    let mut voiced = 0usize;
    for (i, &f) in f0_hz.iter().enumerate() {
        if !f.is_finite() || f <= 0.0 {
            continue;
        }
        let midi = 69.0 + 12.0 * libm::log2f(f / 440.0);
        let pc = midi.round() as i32;
        let pc = pc.rem_euclid(12) as usize;
        let w = energy.map_or(1.0, |e| e[i]);
        if !w.is_finite() || w < 0.0 {
            continue;
        }
        hist[pc] += w;
        voiced += 1;
    }
    if voiced == 0 {
        return None;
    }
    Some(hist)
}

/// 在给定的 12 维 pitch class 直方图上做 K-S 检测。
///
/// 24 候选（12 根音 × 大／小）各算余弦相似度，取最优；置信度＝最优 − 次优。
/// 直方图全零时返回 `None`。
pub fn detect_key_from_histogram(hist: &[f32; 12]) -> Option<KeyDetection> {
    if hist.iter().all(|&v| v == 0.0) {
        return None;
    }
    let mut best = (f32::NEG_INFINITY, 0u8, true);
    let mut second = f32::NEG_INFINITY;
    for tonic in 0..12u8 {
        for (profile, major) in [(MAJOR_PROFILE, true), (MINOR_PROFILE, false)] {
            // profile 旋转到该根音：pc 处的 profile 值＝base[(pc - tonic) mod 12]。
            let mut dot = 0.0f32;
            let mut norm_p = 0.0f32;
            let mut norm_h = 0.0f32;
            for pc in 0..12usize {
                let p = profile[(pc + 12 - tonic as usize) % 12];
                let h = hist[pc];
                dot += h * p;
                norm_p += p * p;
                norm_h += h * h;
            }
            let denom = norm_p.sqrt() * norm_h.sqrt();
            let sim = if denom > 0.0 { dot / denom } else { 0.0 };
            if sim > best.0 {
                second = best.0;
                best = (sim, tonic, major);
            } else if sim > second {
                second = sim;
            }
        }
    }
    if !best.0.is_finite() || !second.is_finite() {
        return None;
    }
    Some(KeyDetection {
        tonic: best.1,
        major: best.2,
        confidence: (best.0 - second).max(0.0),
    })
}

/// 在 F0 轨迹上做 K-S 检测（直方图折叠＋24 候选匹配）。
///
/// 全部帧都跳过（空输入／全清音）时返回 `None`。
pub fn detect_key(f0_hz: &[f32], energy: Option<&[f32]>) -> Option<KeyDetection> {
    let hist = pitch_class_histogram(f0_hz, energy)?;
    detect_key_from_histogram(&hist)
}

// 许可注：本模块是按跟进清单 P2-2 的算法描述 clean-room 重写；K-S profile
// 属公开音乐学成果（Krumhansl & Kessler 1982）。未打开、未粘贴任何 OpenTune
// 代码；OpenTune 本体 AGPL-3.0，禁入 MIT 仓库。
