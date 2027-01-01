//! 导出/渲染区间的唯一解析实现：`render_master`、GUI WAV 导出与 `export_stems` 共用。
//!
//! 语义（与 `yeban_render_master` 的 startTick/endTick 合同一致）：
//! - tick 采用工程 960 PPQ，区间左闭右开 `[startTick, endTick)`；缺省起点 = 0，
//!   缺省终点 = 本次全程渲染末端帧。
//! - 起点/终点均先换算到帧（四舍五入到最近帧）。秒数端点由调用方先换算成
//!   精确帧端点（[`RangeEndpoint::Frame`]），不得再向下截断到整 tick
//!   （ISS-MYCGFNKX-FD0013：0.001s 起点曾提前 23 帧静默导出）。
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
    /// 含帧端点的区间起点帧 >= 终点帧（左闭右开区间为空）。
    FrameOrder {
        /// 换算后的起点帧。
        start_frame: u64,
        /// 换算后的终点帧。
        end_frame: u64,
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
            "hint": if self.end_tick.is_none() && !self.requested_end_frame_saturated {
                format!(
                    "请求的渲染区间帧 [{}, {}) 越过内容末端 {} 帧，已钳位为 [{}, {})，钳位 {} 帧；产物只含内容内的部分，如需整段请先把终点改到内容末端以内。",
                    self.start_frame,
                    self.requested_end_frame,
                    self.full_frames,
                    self.start_frame,
                    self.end_frame,
                    clamped,
                )
            } else if self.requested_end_frame_saturated {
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

/// 区间端点：tick 端点按速度图换算到帧；帧端点（秒数输入换算所得）
/// 原样生效，绝不向下截断到整 tick（ISS-MYCGFNKX-FD0013）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeEndpoint {
    /// 960 PPQ tick（显式 tick 输入、循环/选区/章节等 tick 事实源）。
    Tick(u64),
    /// 精确帧（秒数输入按采样率四舍五入到最近帧后直达）。
    Frame(u64),
}

impl RangeEndpoint {
    fn tick(self) -> Option<u64> {
        match self {
            Self::Tick(tick) => Some(tick),
            Self::Frame(_) => None,
        }
    }

    fn frame(self, tempo: &TempoMap, sample_rate: u32) -> u64 {
        match self {
            Self::Tick(tick) => tempo.frames_at_tick(tick, PPQ, sample_rate).unwrap_or(0),
            Self::Frame(frame) => frame,
        }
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
    resolve_range_endpoints(
        start_tick.map(RangeEndpoint::Tick),
        end_tick.map(RangeEndpoint::Tick),
        tempo,
        sample_rate,
        full_frames,
        explicit_frames,
    )
}

/// 把 tick/帧混合端点区间解析成帧区间（GUI 自定义起止：秒数端点为帧、
/// 显式 tick 端点为 tick，两者可混填），验界口径与 [`resolve_render_range`] 一致。
pub fn resolve_range_endpoints(
    start: Option<RangeEndpoint>,
    end: Option<RangeEndpoint>,
    tempo: &TempoMap,
    sample_rate: u32,
    full_frames: u64,
    explicit_frames: bool,
) -> Result<Option<RenderRange>, RenderRangeError> {
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    let start_tick = start.and_then(RangeEndpoint::tick);
    let end_tick = end.and_then(RangeEndpoint::tick);
    if let (Some(start_tick), Some(end_tick)) = (start_tick, end_tick)
        && start_tick >= end_tick
    {
        return Err(RenderRangeError::TickOrder {
            start_tick,
            end_tick,
        });
    }
    let start_frame = start.map_or(0, |endpoint| endpoint.frame(tempo, sample_rate));
    let requested_end_frame =
        end.map_or(full_frames, |endpoint| endpoint.frame(tempo, sample_rate));
    if start.is_some() && end.is_some() && start_frame >= requested_end_frame {
        // 双 tick 已在上面按 tick 判定；走到这里的必含帧端点（或 tick
        // 换算后同帧），按帧报空区间，绝不静默钳成一帧或回落全曲。
        if start_tick.is_none() || end_tick.is_none() {
            return Err(RenderRangeError::FrameOrder {
                start_frame,
                end_frame: requested_end_frame,
            });
        }
    }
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
        requested_end_frame_saturated: requested_end_frame == u64::MAX
            && matches!(end, Some(RangeEndpoint::Tick(_))),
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
    fn frame_endpoints_keep_sub_tick_seconds_boundaries_exact() {
        // ISS-MYCGFNKX-FD0013: 0.001..0.061s at 48kHz requests frames
        // [48, 2928) = 2880 frames. The old path floored both ends to
        // whole ticks (25 frames per tick here) and exported [25, 2925)
        // = 2900 frames, starting 23 frames early.
        let tempo = tempo();
        let range = resolve_range_endpoints(
            Some(RangeEndpoint::Frame(48)),
            Some(RangeEndpoint::Frame(2928)),
            &tempo,
            48_000,
            240_000,
            false,
        )
        .expect("valid frame range")
        .expect("some range");
        assert_eq!((range.start_frame, range.end_frame), (48, 2928));
        assert_eq!(range.frames(), 2880);
        assert_eq!(range.start_tick, None);
        assert_eq!(range.end_tick, None);

        // Whole-second range stays exact too.
        let whole = resolve_range_endpoints(
            Some(RangeEndpoint::Frame(0)),
            Some(RangeEndpoint::Frame(48_000)),
            &tempo,
            48_000,
            240_000,
            false,
        )
        .expect("whole second")
        .expect("some range");
        assert_eq!((whole.start_frame, whole.end_frame), (0, 48_000));
        assert_eq!(whole.frames(), 48_000);
    }

    #[test]
    fn tick_endpoints_keep_existing_mapping_and_mix_with_frames() {
        // Explicit tick input 1t..49t must not regress: 25 frames per
        // tick at this tempo and rate, so [25, 1225) = 1200 frames.
        let tempo = tempo();
        let ticks = resolve_range_endpoints(
            Some(RangeEndpoint::Tick(1)),
            Some(RangeEndpoint::Tick(49)),
            &tempo,
            48_000,
            240_000,
            false,
        )
        .expect("tick range")
        .expect("some range");
        assert_eq!((ticks.start_frame, ticks.end_frame), (25, 1225));
        assert_eq!(ticks.frames(), 1200);
        assert_eq!((ticks.start_tick, ticks.end_tick), (Some(1), Some(49)));

        // Mixed endpoints compare in frames: 1t start, 0.061s end frame.
        let mixed = resolve_range_endpoints(
            Some(RangeEndpoint::Tick(1)),
            Some(RangeEndpoint::Frame(2928)),
            &tempo,
            48_000,
            240_000,
            false,
        )
        .expect("mixed range")
        .expect("some range");
        assert_eq!((mixed.start_frame, mixed.end_frame), (25, 2928));
    }

    #[test]
    fn frame_endpoint_order_and_clamp_are_loud() {
        let tempo = tempo();
        assert_eq!(
            resolve_range_endpoints(
                Some(RangeEndpoint::Frame(2928)),
                Some(RangeEndpoint::Frame(48)),
                &tempo,
                48_000,
                240_000,
                false,
            ),
            Err(RenderRangeError::FrameOrder {
                start_frame: 2928,
                end_frame: 48
            })
        );
        let clamped = resolve_range_endpoints(
            Some(RangeEndpoint::Frame(48)),
            Some(RangeEndpoint::Frame(999_999)),
            &tempo,
            48_000,
            240_000,
            false,
        )
        .expect("clamped frame range")
        .expect("some range");
        assert_eq!(clamped.end_frame, 240_000);
        let warning = clamped.clamp_warning_value().expect("clamp warning");
        let hint = warning["hint"].as_str().expect("hint text");
        assert!(hint.contains("999999"), "hint names requested end: {hint}");
        assert!(
            !hint.contains("null"),
            "hint must not name a null tick: {hint}"
        );
    }

    #[test]
    fn pre_roll_is_zero_at_origin_and_defaults_to_two_seconds() {
        assert_eq!(pre_roll_frames(0, 48_000, None), 0);
        assert_eq!(pre_roll_frames(80_000, 48_000, None), 96_000);
        assert_eq!(pre_roll_frames(80_000, 48_000, Some(0.5)), 24_000);
    }
}
