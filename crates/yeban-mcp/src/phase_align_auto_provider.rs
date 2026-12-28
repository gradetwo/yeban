//! `yeban_auto_align_tracks` 的**真实 provider**（自动相位对齐，手动层第二层）：

use serde_json::json;

use yeban_model::{EntityId, YebanProjectV1};
use yeban_render::engine_source::ArmedSfzInput;
use yeban_render::phase_align_auto::measure_stem_delay;
use yeban_render::song_overview::RenderSettings;

use crate::domain::error::Fault;
use crate::domain::phase_align_auto::{
    MeasurementConfidence, PhaseAlignAutoProvider, PhaseDelayMeasurement,
};
use crate::song_overview_provider::{RealSongOverviewProvider, SharedProviderContext};

/// 真实 provider 的自述名（进响应 `data.provider`；stub 的是 `"stub"`）。
pub const PROVIDER_NAME: &str = "real";

/// 自动相位对齐的真实 provider：两轨 solo 渲染 + 互相关测量。
#[derive(Debug)]
pub struct RealPhaseAlignAutoProvider {
    /// 会话上下文（工程目录 + CAS 池；与总览 provider 共用同一份共享单元）。
    context: SharedProviderContext,
}

impl RealPhaseAlignAutoProvider {
    /// 造一个真实 provider（上下文的两种接法见
    #[must_use]
    pub fn new(context: SharedProviderContext) -> Self {
        Self { context }
    }
}

impl PhaseAlignAutoProvider for RealPhaseAlignAutoProvider {
    fn name(&self) -> &'static str {
        PROVIDER_NAME
    }

    fn measure(
        &self,
        project: &YebanProjectV1,
        reference: EntityId,
        target: EntityId,
        max_lag_samples: usize,
    ) -> Result<PhaseDelayMeasurement, Fault> {
        let sample_rate_hz = project.audio_config.sample_rate.hz();
        let settings = RenderSettings::new(sample_rate_hz, 0);
        let armer = RealSongOverviewProvider::new(self.context.clone());
        let armed = armer.arm_tracks(project, sample_rate_hz as f32, &[reference, target])?;
        let measured = measure_stem_delay(
            project,
            &settings,
            |track, raw| {
                armed
                    .get(&track)
                    .cloned()
                    .unwrap_or_else(|| ArmedSfzInput::empty(raw))
            },
            reference,
            target,
            max_lag_samples,
        )
        .map_err(|error| {
            Fault::render_failed(
                format!("相位测量失败: {error}"),
                json!({
                    "reason": "renderFailed",
                    "cause": error.to_string(),
                }),
            )
        })?;
        let m = measured.measurement;
        Ok(PhaseDelayMeasurement {
            lag_samples: m.lag_samples,
            lag_samples_rounded: m.lag_samples_rounded,
            correlation: m.correlation,
            polarity_inverted: m.polarity_inverted,
            confidence: MeasurementConfidence::from_correlation(m.correlation),
            window_start_frame: m.window_start_frame,
            window_frames: m.window_frames,
            sample_rate_hz: measured.sample_rate_hz,
        })
    }
}
