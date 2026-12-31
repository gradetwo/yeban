//! 导出/渲染区间的唯一解析实现：`render_master`、GUI WAV 导出与 `export_stems` 共用。
//!
//! 语义（与 `yeban_render_master` 的 startTick/endTick 合同一致）：
//! - tick 采用工程 960 PPQ，区间左闭右开 `[startTick, endTick)`；缺省起点 = 0，
//!   缺省终点 = 本次全程渲染末端帧。
//! - 起点/终点均先换算到帧（四舍五入到最近帧）。
//! - 显式定长（`frames`/`durationSeconds`）时终点越过定长 → 响亮拒绝。
//! - 自然时长（内容末端）时终点越过内容末端 → 钳位到内容末端并产出
//!   `renderRangeClampedToContentEnd` warning（不得静默）；起点越界或钳位后为空 → 拒绝。

use crate::PPQ;
use crate::time_math::TempoMap;
use serde_json::{Value, json};

/// MCP `render_master` 在 `startTick > 0` 且未显式给 `preRollSeconds` 时的默认预滚秒数。
pub const DEFAULT_PRE_ROLL_SECONDS: f64 = 2.0;

/// ⭐ 部分渲染的**已解析区间**（回执 `data.renderRange` 与 manifest 的同一形状）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderRange {
    /// 请求的起点 tick（`None` = 缺省 0）。
    pub start_tick: Option<u64>,
    /// 请求的终点 tick（`None` = 缺省本次全程渲染的末端帧）。
    pub end_tick: Option<u64>,
    /// 实际生效的终点 tick：钳位时为 `end_frame` 按速度图反换算（向下取整）
    /// 的 tick，未钳位时等于 `end_tick`；反换算失败时为 `None`，披露回退请求值。
    pub effective_end_tick: Option<u64>,
    /// 实际渲染的起始帧（含）。
    pub start_frame: u64,
    /// 实际渲染的结束帧（不含；请求终点越过内容末端时已钳位到全程末端）。
    pub end_frame: u64,
    /// 请求的结束帧（不含，钳位前；等于 `end_frame` 表示未钳位）。
    pub requested_end_frame: u64,
    /// `requested_end_frame` 是否为 tick→帧换算溢出后的饱和下界
    /// （真值 ≥ u64::MAX，披露时不得把饱和值当精确请求帧数，
    /// ISS-MYA4AUIR-416A78）。
    pub requested_end_frame_saturated: bool,
    /// 本次全程渲染的总帧数（区间的参照系）。
    pub full_frames: u64,
}

/// 区间解析失败的原因（调用方映射成各自的错误类型与文案，判定边界只此一份）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderRangeError {
    /// `startTick >= endTick`（左闭右开区间为空）。
    TickOrder {
        /// 请求起点 tick。
        start_tick: u64,
        /// 请求终点 tick。
        end_tick: u64,
    },
    /// 显式定长小于请求的区间终点帧。
    ExplicitFramesOverrun {
        /// 请求起点 tick。
        start_tick: Option<u64>,
        /// 请求终点 tick。
        end_tick: Option<u64>,
        /// 换算后的起点帧。
        start_frame: u64,
        /// 换算后的请求终点帧（未钳位）。
        requested_end_frame: u64,
        /// 显式定长总帧数。
        full_frames: u64,
    },
    /// 起点越过内容末端，或钳位/换算后区间为空。
    Empty {
        /// 请求起点 tick。
        start_tick: Option<u64>,
        /// 请求终点 tick。
        end_tick: Option<u64>,
        /// 换算后的起点帧。
        start_frame: u64,
        /// 换算后的请求终点帧（未钳位）。
        requested_end_frame: u64,
        /// 钳位后的终点帧。
        end_frame: u64,
        /// 全程渲染总帧数。
        full_frames: u64,
    },
}

impl RenderRange {
    /// 区间帧数。
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.end_frame - self.start_frame
    }

    /// 钳位掉的帧数（0 = 请求区间本就在内容之内）。
    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.requested_end_frame.saturating_sub(self.end_frame)
    }

    /// 回执 `endTick` 应报的值：钳位后报实际生效 tick（与 `endFrame` 同口径，
    /// ISS-MYB1MI0N-CB24E4），请求值另放 `requestedEndTick`；未钳位报请求值。
    #[must_use]
    pub fn reported_end_tick(&self) -> Option<u64> {
        if self.clamped_frames() > 0 {
            self.effective_end_tick.or(self.end_tick)
        } else {
            self.end_tick
        }
    }

    /// 响应里的形状（拼装点唯一：MCP `RenderArtifact::details`、GUI 回执、
    /// `export_stems` manifest/响应）。
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "startTick": self.start_tick,
            "endTick": self.reported_end_tick(),
            "startFrame": self.start_frame,
            "endFrame": self.end_frame,
            "frames": self.frames(),
            "fullFrames": self.full_frames,
            "method": "真区间渲染: 计划只按区间帧数编译, 音源先 seek 到 startFrame 再从该帧起渲, 输出缓冲只按区间长度分配 (成本 ≈ 一次区间渲染, ⛔ 不是先渲全程再切)",
            "statsScope": "peak / clippedSamples / truePeakDbtp / loudness 与 targetLufs 施加全部只算区间内的样本",
            "coldStart": "起点语义: 跨过区间起点的音符由内置引擎音源预滚追补 (从该音符起点内部渲染到区间起点再正式起渲), 声部状态与全程渲染在起点处一致, 区间产物与全程同段一致; 起点前已结束音符的释放尾与效果尾音不带入、图内延迟线与平滑器在起点冷启动; 宿主插件音源不追补 (其内部状态无预滚通路); 音频片段按绝对帧寻址, 跨起点的片段出它在区间内的部分; 自动化按绝对帧读曲线",
            "ditherPhase": "TPDF 抖动与全程渲染同相位 (跳过区间之前的抽样); 区间样本与全程产物同区间切片在「内容全部源于区间内」时逐字节相同; 跨起点的音符经引擎音源预滚追补后在源层与全程一致, 但起点前已结束内容的尾音与图内效果的冷启动状态不带入, 含这类内容时与全程切片不同; 区间末端尾帧淡出 (tailFade, 约 5ms 半余弦衰减到 0) 帧内亦与全程切片不同, 逐字节相同不含淡出帧",
        });
        if self.clamped_frames() > 0 {
            let map = value.as_object_mut().expect("renderRange 是对象");
            map.insert("requestedEndTick".to_owned(), json!(self.end_tick));
            map.insert(
                "effectiveEndTick".to_owned(),
                json!(self.reported_end_tick()),
            );
            map.insert(
                "requestedEndFrame".to_owned(),
                Value::from(self.requested_end_frame),
            );
            map.insert(
                "clampedFrames".to_owned(),
                Value::from(self.clamped_frames()),
            );
            if self.requested_end_frame_saturated {
                map.insert("requestedEndFrameSaturated".to_owned(), Value::from(true));
                map.insert("clampedFramesAtLeast".to_owned(), Value::from(true));
            }
        }
        value
    }

    /// 请求区间终点越过内容末端、已钳位时的非阻断预警（`warnings[]`）：
    /// 明示原区间与钳位后区间及钳位量，钳位不得静默。
    #[must_use]
    pub fn clamp_warning_value(&self) -> Option<Value> {
        let clamped = self.clamped_frames();
        if clamped == 0 {
            return None;
        }
        Some(json!({
            "code": "renderRangeClampedToContentEnd",
            "severity": "warning",
            "blocking": false,
            "startTick": self.start_tick,
            "endTick": self.reported_end_tick(),
            "requestedEndTick": self.end_tick,
            "effectiveEndTick": self.reported_end_tick(),
            "startFrame": self.start_frame,
            "requestedEndFrame": self.requested_end_frame,
            "endFrame": self.end_frame,
            "fullFrames": self.full_frames,
            "clampedFrames": clamped,
            "requestedEndFrameSaturated": self.requested_end_frame_saturated,
            "clampedFramesAtLeast": self.requested_end_frame_saturated,
            "hint": if self.requested_end_frame_saturated {
                format!(
                    "请求的渲染区间终点 tick 换算帧数溢出 u64（requestedEndFrame={} 为饱和下界，真值更大），越过内容末端 {} 帧，已钳位为 [{}, {})，钳位至少 {} 帧；产物只含内容内的部分，如需整段请先把 endTick 改到内容末端以内。",
                    self.requested_end_frame,
                    self.full_frames,
                    self.start_frame,
                    self.end_frame,
                    clamped,
                )
            } else {
                format!(
                    "请求的渲染区间帧 [{}, {})（requestedEndTick={}）越过内容末端 {} 帧，已钳位为 [{}, {})（effectiveEndTick={}），钳位 {} 帧；产物只含内容内的部分，如需整段请先把 endTick 改到内容末端以内。",
                    self.start_frame,
                    self.requested_end_frame,
                    self.end_tick.map_or_else(|| "null".to_owned(), |tick| tick.to_string()),
                    self.full_frames,
                    self.start_frame,
                    self.end_frame,
                    self.reported_end_tick()
                        .map_or_else(|| "null".to_owned(), |tick| tick.to_string()),
                    clamped,
                )
            },
        }))
    }
}

/// `startTick`/`endTick` 两者都给时必须 `start < end`（左闭右开）。
#[must_use]
pub fn tick_range_ordered(start_tick: Option<u64>, end_tick: Option<u64>) -> bool {
    match (start_tick, end_tick) {
        (Some(start), Some(end)) => start < end,
        _ => true,
    }
}

/// 把 tick 区间解析成帧区间，并对 `full_frames` 验界。唯一实现。
///
/// `explicit_frames = true` 表示 `full_frames` 来自显式定长（`frames`/`durationSeconds`），
/// 终点越过它必须拒绝；`false` 表示自然时长（内容末端），终点越界钳位并 warning。
pub fn resolve_render_range(
    start_tick: Option<u64>,
    end_tick: Option<u64>,
    tempo: &TempoMap,
    sample_rate: u32,
    full_frames: u64,
    explicit_frames: bool,
) -> Result<Option<RenderRange>, RenderRangeError> {
    if start_tick.is_none() && end_tick.is_none() {
        return Ok(None);
    }
    if let (Some(start), Some(end)) = (start_tick, end_tick)
        && start >= end
    {
        return Err(RenderRangeError::TickOrder {
            start_tick: start,
            end_tick: end,
        });
    }
    let frames_at = |tick: u64| tempo.frames_at_tick(tick, PPQ, sample_rate).unwrap_or(0);
    let start_frame = start_tick.map_or(0, frames_at);
    let requested_end_frame = end_tick.map_or(full_frames, frames_at);
    if explicit_frames && requested_end_frame > full_frames {
        return Err(RenderRangeError::ExplicitFramesOverrun {
            start_tick,
            end_tick,
            start_frame,
            requested_end_frame,
            full_frames,
        });
    }
    let end_frame = requested_end_frame.min(full_frames);
    if start_frame >= end_frame {
        return Err(RenderRangeError::Empty {
            start_tick,
            end_tick,
            start_frame,
            requested_end_frame,
            end_frame,
            full_frames,
        });
    }
    let effective_end_tick = if requested_end_frame > end_frame {
        tempo.ticks_at_frame(end_frame, PPQ, sample_rate)
    } else {
        end_tick
    };
    Ok(Some(RenderRange {
        start_tick,
        end_tick,
        effective_end_tick,
        start_frame,
        end_frame,
        requested_end_frame,
        requested_end_frame_saturated: requested_end_frame == u64::MAX,
        full_frames,
    }))
}

/// 区间起点 > 0 时的预滚帧数（默认 [`DEFAULT_PRE_ROLL_SECONDS`]；起点 = 0 无预滚）。
#[must_use]
pub fn pre_roll_frames(start_frame: u64, sample_rate: u32, pre_roll_seconds: Option<f64>) -> u64 {
    if start_frame == 0 || sample_rate == 0 {
        return 0;
    }
    let secs = pre_roll_seconds.unwrap_or(DEFAULT_PRE_ROLL_SECONDS);
    if !secs.is_finite() || secs <= 0.0 {
        return 0;
    }
    (secs * f64::from(sample_rate)).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::demo_project;

    fn tempo() -> TempoMap {
        demo_project().tempo()
    }

    #[test]
    fn resolves_tick_interval_and_clamps_tail_with_warning() {
        let project = demo_project();
        let tempo = project.tempo();
        let range = resolve_render_range(Some(3200), Some(6400), &tempo, 48_000, 240_000, false)
            .expect("valid range")
            .expect("some range");
        assert_eq!((range.start_frame, range.end_frame), (80_000, 160_000));
        assert_eq!(range.frames(), 80_000);
        assert_eq!(range.clamped_frames(), 0);
        assert!(range.clamp_warning_value().is_none());

        let clamped =
            resolve_render_range(Some(3200), Some(20_000), &tempo, 48_000, 240_000, false)
                .expect("clamped range")
                .expect("some range");
        assert_eq!(clamped.requested_end_frame, 500_000);
        assert_eq!(clamped.end_frame, 240_000);
        assert_eq!(clamped.frames(), 160_000);
        assert_eq!(clamped.clamped_frames(), 260_000);
        let warning = clamped.clamp_warning_value().expect("clamp warning");
        assert_eq!(
            warning["code"].as_str(),
            Some("renderRangeClampedToContentEnd")
        );
    }

    #[test]
    fn clamped_range_reports_effective_end_tick_and_requested() {
        // 内容末端 240_000 帧 = 9600 tick（25 帧/tick）：超 1 tick 与大超界
        // 都必须让 endTick 报实际生效值，请求值另放 requestedEndTick，
        // warning 同步披露两者（ISS-MYB1MI0N-CB24E4）。
        let tempo = tempo();
        for requested in [9_601_u64, 20_000] {
            let range =
                resolve_render_range(Some(3200), Some(requested), &tempo, 48_000, 240_000, false)
                    .expect("clamped range")
                    .expect("some range");
            let value = range.to_value();
            assert_eq!(value["endTick"], 9_600, "requested {requested}: {value}");
            assert_eq!(value["effectiveEndTick"], 9_600, "{value}");
            assert_eq!(value["requestedEndTick"], requested, "{value}");
            assert_eq!(value["endFrame"], 240_000, "{value}");
            let warning = range.clamp_warning_value().expect("clamp warning");
            assert_eq!(warning["endTick"], 9_600, "{warning}");
            assert_eq!(warning["effectiveEndTick"], 9_600, "{warning}");
            assert_eq!(warning["requestedEndTick"], requested, "{warning}");
        }
        let inside = resolve_render_range(Some(3200), Some(6400), &tempo, 48_000, 240_000, false)
            .expect("inside range")
            .expect("some range");
        let value = inside.to_value();
        assert_eq!(value["endTick"], 6_400, "{value}");
        assert!(value.get("requestedEndTick").is_none(), "{value}");
        assert!(value.get("effectiveEndTick").is_none(), "{value}");
    }

    #[test]
    fn rejects_inverted_explicit_overrun_and_empty_ranges() {
        let tempo = tempo();
        assert_eq!(
            resolve_render_range(Some(6400), Some(3200), &tempo, 48_000, 240_000, false),
            Err(RenderRangeError::TickOrder {
                start_tick: 6400,
                end_tick: 3200
            })
        );
        assert!(matches!(
            resolve_render_range(Some(0), Some(6400), &tempo, 48_000, 100_000, true),
            Err(RenderRangeError::ExplicitFramesOverrun { .. })
        ));
        assert!(matches!(
            resolve_render_range(Some(20_000), None, &tempo, 48_000, 240_000, false),
            Err(RenderRangeError::Empty { .. })
        ));
        assert_eq!(
            resolve_render_range(None, None, &tempo, 48_000, 240_000, false),
            Ok(None)
        );
    }

    #[test]
    fn pre_roll_is_zero_at_origin_and_defaults_to_two_seconds() {
        assert_eq!(pre_roll_frames(0, 48_000, None), 0);
        assert_eq!(pre_roll_frames(80_000, 48_000, None), 96_000);
        assert_eq!(pre_roll_frames(80_000, 48_000, Some(0.5)), 24_000);
    }
}
