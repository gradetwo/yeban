//! K-S 调式检测：F0 轨迹 → 调式（根音＋大／小）与置信度（P2-2，vocaledit Phase 2 第四项）。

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
pub fn detect_key_from_histogram(hist: &[f32; 12]) -> Option<KeyDetection> {
    if hist.iter().all(|&v| v == 0.0) {
        return None;
    }
    let mut best = (f32::NEG_INFINITY, 0u8, true);
    let mut second = f32::NEG_INFINITY;
    for tonic in 0..12u8 {
        for (profile, major) in [(MAJOR_PROFILE, true), (MINOR_PROFILE, false)] {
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
pub fn detect_key(f0_hz: &[f32], energy: Option<&[f32]>) -> Option<KeyDetection> {
    let hist = pitch_class_histogram(f0_hz, energy)?;
    detect_key_from_histogram(&hist)
}
