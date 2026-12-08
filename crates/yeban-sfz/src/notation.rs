//! ⭐ **装载侧记法适配的判定**（阶段 2，设计见 `docs/ledger/sfz-core-notes.md` §14.4）。

use std::collections::BTreeMap;

use crate::instrument::{KeycenterSpelling, Region};

/// 一条 region 的检测证据（调用方逐 region 组装）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotationEvidence {
    /// 归约后的有效 `pitch_keycenter`（显式优先、否则 `key` 推导；
    pub keycenter_written: i32,
    /// 该根音的拼写出处（只有 [`KeycenterSpelling::NoteName`] 进证据集）。
    pub spelling: KeycenterSpelling,
    /// 采样文件的嵌入根音（WAV `smpl` 头 `dwMIDIUnityNote`，MIDI 号）；
    pub root: Option<i32>,
}

impl NotationEvidence {
    /// 从一条**未加外部移位**解析出的 region 组装证据（根音由调用方读文件得到）。
    #[must_use]
    pub fn from_region(region: &Region<'_>, root: Option<i32>) -> Self {
        Self {
            keycenter_written: region.pitch_keycenter,
            spelling: region.pitch_keycenter_spelling,
            root,
        }
    }
}

/// 未命中自动移位的原因（报告与提示行用；每一条都对应判定规则的一条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotationMissReason {
    /// ⭐ **零证据**：文件确实用音名写键位（音名拼写 region ≥ 1 条），但
    NoEvidence,
    /// 证据集太小（`0 < |E| < 5`）：音名拼写且根音可读的 region 不足五条。
    TooFewEvidence,
    /// 证据占比不足（`E < 60% × 带采样 region 总数`）。
    EvidenceShareTooLow,
    /// 证据够多，但 delta 不构成「同一八度方向 ≥90% 且对向为 0」。
    NoConsistentOctave,
}

impl NotationMissReason {
    /// 报告行里的人话（与 §14.4 的提示口径一致）。
    #[must_use]
    pub fn describe(&self) -> &'static str {
        match self {
            Self::NoEvidence => "文件用音名写键位，但采样没有可读的嵌入根音，证据为零",
            Self::TooFewEvidence => "音名拼写且嵌入根音可读的 region 不足 5 条",
            Self::EvidenceShareTooLow => "证据 region 占比不足 60%",
            Self::NoConsistentOctave => "嵌入根音的差值不构成一致的八度偏移",
        }
    }

    /// 机器可读的短名（CLI 报告行的 `reason=` 字段用，⛔ 不许随文案漂移）。
    #[must_use]
    pub fn machine_name(&self) -> &'static str {
        match self {
            Self::NoEvidence => "no_evidence",
            Self::TooFewEvidence => "too_few_evidence",
            Self::EvidenceShareTooLow => "evidence_share_too_low",
            Self::NoConsistentOctave => "no_consistent_octave",
        }
    }
}

/// 一次记法检测的**结构化结论**（装载回执原样携带，⛔ 不压成一句话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotationDetection {
    /// 命中的外部移位（半音，`+12` 或 `−12`）；未命中 ⇒ `None`（不移位）。
    pub applied_shift: Option<i32>,
    /// 未命中但证据呈「同一八度方向占多数」时的**疑似**移位（只进提示行，
    pub suspected_shift: Option<i32>,
    /// 未命中原因；命中时为 `None`。
    pub miss_reason: Option<NotationMissReason>,
    /// 证据集大小 `|E|`（音名拼写且根音可读的 region 数）。
    pub evidence_count: usize,
    /// **音名拼写**的 region 数（不论根音是否可读）。它与
    pub named_key_region_count: usize,
    /// 带采样 region 总数（占比规则的分母，由输入切片长度给出）。
    pub sampled_region_count: usize,
    /// E 中 `delta = +12` 的条数。
    pub plus_twelve_count: usize,
    /// E 中 `delta = −12` 的条数。
    pub minus_twelve_count: usize,
    /// E 中出现最多的非零 delta（并列时取**最小**的 delta，确定性）；无非零 ⇒ `None`。
    pub dominant_delta: Option<i32>,
    /// [`Self::dominant_delta`] 的条数。
    pub dominant_delta_count: usize,
}

impl NotationDetection {
    /// 命中方向上的证据条数（回执文案「证据 X/Y 一致」的 X）；未命中 ⇒ 0。
    #[must_use]
    pub fn matching_count(&self) -> usize {
        match self.applied_shift {
            Some(12) => self.plus_twelve_count,
            Some(-12) => self.minus_twelve_count,
            _ => 0,
        }
    }

    /// 是否命中并施加了移位。
    #[must_use]
    pub fn is_hit(&self) -> bool {
        self.applied_shift.is_some()
    }
}

/// 证据集下限（规则 1 的 `|E| ≥ 5`）。
pub const MIN_EVIDENCE_REGIONS: usize = 5;
/// 证据占比下限的分子/分母（规则 1 的 `≥ 60%`，整数比，⛔ 不用浮点）。
pub const MIN_EVIDENCE_SHARE_NUM: usize = 60;
/// 证据占比下限的分母（见 [`MIN_EVIDENCE_SHARE_NUM`]）。
pub const MIN_EVIDENCE_SHARE_DEN: usize = 100;
/// 一致性下限的分子（规则 3 的 `≥ 90%`，整数比）。
pub const MIN_AGREEMENT_NUM: usize = 90;
/// 一致性下限的分母（见 [`MIN_AGREEMENT_NUM`]）。
pub const MIN_AGREEMENT_DEN: usize = 100;

/// 按 §14.4 的规则判定一份乐器的记法移位。
#[must_use]
pub fn detect_notation_shift(evidence: &[NotationEvidence]) -> NotationDetection {
    let sampled_region_count = evidence.len();
    let mut plus_twelve_count = 0usize;
    let mut minus_twelve_count = 0usize;
    let mut delta_counts: BTreeMap<i32, usize> = BTreeMap::new();
    let mut evidence_count = 0usize;
    let mut named_key_region_count = 0usize;
    for item in evidence {
        if item.spelling == KeycenterSpelling::NoteName {
            named_key_region_count += 1;
        }
        if item.spelling != KeycenterSpelling::NoteName {
            continue;
        }
        let Some(root) = item.root else {
            continue;
        };
        evidence_count += 1;
        let delta = root - item.keycenter_written;
        match delta {
            12 => plus_twelve_count += 1,
            -12 => minus_twelve_count += 1,
            _ => {}
        }
        if delta != 0 {
            *delta_counts.entry(delta).or_insert(0) += 1;
        }
    }
    let mut dominant_delta = None;
    let mut dominant_delta_count = 0usize;
    for (delta, count) in &delta_counts {
        if *count > dominant_delta_count {
            dominant_delta = Some(*delta);
            dominant_delta_count = *count;
        }
    }

    let mut detection = NotationDetection {
        applied_shift: None,
        suspected_shift: None,
        miss_reason: None,
        evidence_count,
        named_key_region_count,
        sampled_region_count,
        plus_twelve_count,
        minus_twelve_count,
        dominant_delta,
        dominant_delta_count,
    };

    if evidence_count < MIN_EVIDENCE_REGIONS {
        detection.miss_reason = Some(if evidence_count == 0 && named_key_region_count > 0 {
            NotationMissReason::NoEvidence
        } else {
            NotationMissReason::TooFewEvidence
        });
        return with_suspicion(detection);
    }
    if evidence_count * MIN_EVIDENCE_SHARE_DEN < sampled_region_count * MIN_EVIDENCE_SHARE_NUM {
        detection.miss_reason = Some(NotationMissReason::EvidenceShareTooLow);
        return with_suspicion(detection);
    }
    for (shift, matching, opposing) in [
        (12, plus_twelve_count, minus_twelve_count),
        (-12, minus_twelve_count, plus_twelve_count),
    ] {
        if opposing == 0 && matching * MIN_AGREEMENT_DEN >= evidence_count * MIN_AGREEMENT_NUM {
            detection.applied_shift = Some(shift);
            return detection;
        }
    }
    detection.miss_reason = Some(NotationMissReason::NoConsistentOctave);
    with_suspicion(detection)
}

/// 给未命中结论补「疑似」读数：主导 delta 是八度方向（±12）且占 E 的**严格
fn with_suspicion(mut detection: NotationDetection) -> NotationDetection {
    if detection.evidence_count > 0
        && let Some(delta) = detection.dominant_delta
        && (delta == 12 || delta == -12)
        && detection.dominant_delta_count * 2 > detection.evidence_count
    {
        detection.suspected_shift = Some(delta);
    }
    detection
}
