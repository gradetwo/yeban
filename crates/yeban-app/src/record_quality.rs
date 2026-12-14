//! 录音质量：录音前风险提示与录音后质量摘要的纯函数（T-FIX-2015994）。
//!
//! 本模块只放与 UI/引擎无关的纯逻辑（判据 + 建议值），便于单测；引擎事实
//! （累计 xrun、缺口统计、缓冲区档位）由 host.rs 在调用点取数后传入。
//! 文案本身不在这里格式化：调用点用 `trf!` 按判据选 msgid，避免动态字符串
//! 绕过 i18n msgid 覆盖检查。

use crate::settings::AUDIO_BUFFER_SIZE_OPTIONS;

/// 录音前风险提示的输入信号（调用点从引擎/探针取数后传入）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordRiskSignals {
    /// 引擎累计 xrun 次数（自启动以来）；>0 说明本会话已出现过回调欠载。
    pub cumulative_xrun: u64,
    /// cpal `realtime` feature 是否开启（编译期事实，见 engine 的
    /// `CPAL_REALTIME_ENABLED`）。
    pub cpal_realtime_enabled: bool,
    /// 实时优先级探针是否失败（修后仅在 MMCSS/实时提权真正被拒绝时为 true）。
    pub rt_probe_failed: bool,
}

/// 录音前风险（按严重程度排序：xrun 事实 > feature 未开 > 探针失败）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordRisk {
    /// 本会话已出现过 xrun：空工程也欠载，录音很可能再出缺口。
    PriorXrun {
        /// 引擎累计 xrun 次数。
        cumulative_xrun: u64,
    },
    /// cpal realtime feature 未开：录音回调无 MMCSS/实时提权。
    RealtimeDisabled,
    /// 实时优先级探针失败：MMCSS/实时提权被系统拒绝。
    RtProbeFailed,
}

/// 决定录音前风险提示：有 xrun 事实优先，其次 feature 未开，再次探针失败；
/// 三者皆无时返回 `None`（无需提示）。
pub fn record_risk(signals: RecordRiskSignals) -> Option<RecordRisk> {
    if signals.cumulative_xrun > 0 {
        Some(RecordRisk::PriorXrun {
            cumulative_xrun: signals.cumulative_xrun,
        })
    } else if !signals.cpal_realtime_enabled {
        Some(RecordRisk::RealtimeDisabled)
    } else if signals.rt_probe_failed {
        Some(RecordRisk::RtProbeFailed)
    } else {
        None
    }
}

/// 推荐下一档缓冲区：取 `AUDIO_BUFFER_SIZE_OPTIONS` 中比当前大的最小档；
/// 当前已是最大档（或超过最大档）时返回 `None`（无更大档可推荐）。
pub fn recommend_buffer_frames(current_frames: u32) -> Option<u32> {
    AUDIO_BUFFER_SIZE_OPTIONS
        .iter()
        .copied()
        .find(|frames| *frames > current_frames)
}

/// 帧数换算成毫秒（采样率为 0 时返回 0，避免除零）。
pub fn frames_to_ms(frames: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        0
    } else {
        frames.saturating_mul(1000) / u64::from(sample_rate)
    }
}

/// 录音后质量摘要的输入（调用点从 `RecordReport`/`EngineStats` 取数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordQualitySignals {
    /// 录音缺口段数。
    pub gap_count: u64,
    /// 引擎累计 xrun 次数。
    pub cumulative_xrun: u64,
    /// 当前音频缓冲区帧数。
    pub buffer_frames: u32,
}

/// 录音后质量摘要：是否值得提示 + 建议的下一档缓冲区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordQualitySummary {
    /// 是否有可报告的质量问题（缺口或 xrun 任一 >0）。
    pub has_issue: bool,
    /// 建议的下一档缓冲区帧数（None = 已是最大档，无更大档可推荐；
    /// 无问题时也为 None）。
    pub recommended_buffer_frames: Option<u32>,
}

/// 决定录音后质量摘要：缺口或 xrun 任一 >0 即有问题；有问题时推荐下一档
/// 缓冲区（已是最大档则无推荐，调用点改建议查物理声卡/其他程序独占占用）。
pub fn record_quality_summary(signals: RecordQualitySignals) -> RecordQualitySummary {
    let has_issue = signals.gap_count > 0 || signals.cumulative_xrun > 0;
    RecordQualitySummary {
        has_issue,
        recommended_buffer_frames: if has_issue {
            recommend_buffer_frames(signals.buffer_frames)
        } else {
            None
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommend_buffer_picks_next_tier() {
        assert_eq!(recommend_buffer_frames(512), Some(1024));
        assert_eq!(recommend_buffer_frames(64), Some(128));
        assert_eq!(recommend_buffer_frames(0), Some(64));
        // 不在列表中的档位取比它大的最小档。
        assert_eq!(recommend_buffer_frames(384), Some(512));
    }

    #[test]
    fn recommend_buffer_returns_none_at_max() {
        assert_eq!(recommend_buffer_frames(2048), None);
        assert_eq!(recommend_buffer_frames(4096), None);
    }

    #[test]
    fn frames_to_ms_converts_and_guards_zero_rate() {
        assert_eq!(frames_to_ms(48_000, 48_000), 1000);
        assert_eq!(frames_to_ms(7464, 48_000), 155);
        assert_eq!(frames_to_ms(7464, 0), 0);
    }

    #[test]
    fn record_risk_prior_xrun_wins() {
        let signals = RecordRiskSignals {
            cumulative_xrun: 19_822,
            cpal_realtime_enabled: false,
            rt_probe_failed: true,
        };
        assert_eq!(
            record_risk(signals),
            Some(RecordRisk::PriorXrun {
                cumulative_xrun: 19_822
            })
        );
    }

    #[test]
    fn record_risk_disabled_then_probe_failed_then_none() {
        assert_eq!(
            record_risk(RecordRiskSignals {
                cumulative_xrun: 0,
                cpal_realtime_enabled: false,
                rt_probe_failed: false,
            }),
            Some(RecordRisk::RealtimeDisabled)
        );
        assert_eq!(
            record_risk(RecordRiskSignals {
                cumulative_xrun: 0,
                cpal_realtime_enabled: true,
                rt_probe_failed: true,
            }),
            Some(RecordRisk::RtProbeFailed)
        );
        assert_eq!(
            record_risk(RecordRiskSignals {
                cumulative_xrun: 0,
                cpal_realtime_enabled: true,
                rt_probe_failed: false,
            }),
            None
        );
    }

    #[test]
    fn record_quality_summary_flags_issue_and_recommends() {
        let summary = record_quality_summary(RecordQualitySignals {
            gap_count: 1320,
            cumulative_xrun: 19_822,
            buffer_frames: 512,
        });
        assert!(summary.has_issue);
        assert_eq!(summary.recommended_buffer_frames, Some(1024));
    }

    #[test]
    fn record_quality_summary_none_at_max_buffer() {
        let summary = record_quality_summary(RecordQualitySignals {
            gap_count: 1,
            cumulative_xrun: 0,
            buffer_frames: 2048,
        });
        assert!(summary.has_issue);
        assert_eq!(summary.recommended_buffer_frames, None);
    }

    #[test]
    fn record_quality_summary_clean_when_no_gaps_or_xrun() {
        let summary = record_quality_summary(RecordQualitySignals {
            gap_count: 0,
            cumulative_xrun: 0,
            buffer_frames: 512,
        });
        assert!(!summary.has_issue);
        assert_eq!(summary.recommended_buffer_frames, None);
    }
}
