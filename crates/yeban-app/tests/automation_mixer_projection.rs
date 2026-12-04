//! **T-FIX-2005111**：自动化读开时，混音台通道条的推子 / 声相**反映播放头处的自动化值**，
//! 且通道条上有 `READ` / `AUTO` 角标。
//!
//! ## 这个文件量什么
//!
//! 对象是 [`yeban_app::bridge::ViewState`] 的**投影**（纯 Rust，不起窗口）：
//!
//! - `track_volume_fractions()` —— 推子帽位置（0.0–1.0）；
//! - `track_volumes()` —— 通道条上的 `"xx.x"` 音量文本；
//! - `track_pans()` / `track_pan_values()` —— `"PAN C/L50/R30"` 文本与滑块读数；
//! - `track_automation_badges()` —— 通道条上的 `READ` / `AUTO` / `""`。
//!
//! ## 判据（每条都成对：读开 vs 读关 / 有泳道 vs 没有）
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① 读开 ⇒ 求值 | 投影的音量 / 声相 == 模型 `automation_value_at(target, cursor)` 的独立读数，**且** 与静态值不同 |
//! | ② 读关 ⇒ 静态 | 同一工程把 `read_enabled` 置 false：投影逐位回到 `volume_db` / `pan`，角标变 `AUTO` |
//! | ③ 无泳道 ⇒ 静态 | 去掉泳道：投影逐位等于静态值，角标为空串 |
//! | ④ 跟随播放头 | 两个不同 cursor tick ⇒ 两个不同推子位置（⛔ 不是恒定的起点快照） |
//!
//! 红对照（规则 30）：把 `track_view` 里的 `effective_volume_db` / `effective_pan_millis`
//! 退回静态值（即删掉本补丁的核心两行）⇒ 判据 ① / ④ 变红；还原 ⇒ 复绿。
//! 复现：`cargo test -p yeban-app --test automation_mixer_projection`。

use std::collections::BTreeMap;
use std::str::FromStr as _;

use yeban_app::bridge::{ViewState, demo_project, volume_fraction};
use yeban_model::ids::EntityId;
use yeban_model::music::CurveType;
use yeban_model::project::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, YebanProjectV1,
};

fn tid(tail: &str) -> EntityId {
    EntityId::from_str(&format!("01J8Z5Q0R7K3M9X2V4B6N8P0{tail}")).expect("夹具 ULID 合法")
}

/// 一条音量泳道（tick 0 ⇒ −60 dB、tick 3840 ⇒ +12 dB，线性）与一条声相泳道
/// （tick 0 ⇒ −1.0、tick 3840 ⇒ +1.0，线性）。
///
/// 静态值是 `track.volume_db`（演示工程的 −3 dB 一档）与 `track.pan`（−0.25）——
/// 两者都**不落在**自动化曲线的中点，因此"求值 vs 静态"在数值上可区分。
fn fixture(read_enabled: bool, with_lanes: bool) -> (YebanProjectV1, EntityId) {
    let mut project = demo_project();
    let track_id = *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("演示工程必须有非主总线轨道");
    let track = project.tracks.get_mut(&track_id).expect("轨道存在");
    track.automation_lanes.clear();
    if with_lanes {
        let volume = AutomationTarget::TrackVolume { track_id };
        let pan = AutomationTarget::TrackPan { track_id };
        for (target, pairs) in [
            (volume, [(-60.0_f32, 12.0_f32)]),
            (pan, [(-1.0_f32, 1.0_f32)]),
        ] {
            let mut points: BTreeMap<EntityId, AutomationPoint> = BTreeMap::new();
            for (tail, tick, value) in [("Z1", 0_u64, pairs[0].0), ("Z2", 3840, pairs[0].1)] {
                let point_id = tid(tail);
                points.insert(
                    point_id,
                    AutomationPoint {
                        id: point_id,
                        tick,
                        value,
                        curve: CurveType::Linear,
                    },
                );
            }
            track.automation_lanes.insert(
                target,
                AutomationLane {
                    target,
                    points,
                    read_enabled,
                    write_mode: AutomationWriteMode::Off,
                    domain: None,
                },
            );
        }
    }
    project.validate().expect("夹具工程必须合法");
    (project, track_id)
}

/// 投影里那条轨的 `TrackView`（按身份查找，⛔ 不按下标猜）。
fn track_of(view: &ViewState, track_id: EntityId) -> &yeban_app::bridge::TrackView {
    let id = track_id.to_canonical_string();
    view.tracks
        .iter()
        .find(|track| track.id == id)
        .expect("投影里必须有这条轨")
}

#[test]
fn read_on_mixer_strip_reflects_the_value_at_the_playhead() {
    let (project, track_id) = fixture(true, true);
    // 播放头落在两点之间的四分之一处：tick 960 ⇒ 音量 −42 dB、声相 −0.5
    // （静态值是 −3 dB 与 0 ⇒ 两个读数都与静态不同，求值真的被用上了）。
    let cursor = 960;
    let view =
        ViewState::from_project_with_zoom_and_cursor(&project, 8, cursor).expect("工程必须能投影");
    let track = track_of(&view, track_id);

    // 独立读数（模型的唯一求值入口），⛔ 不从投影自己取"期望值"。
    let volume_expect = project
        .automation_value_at(&AutomationTarget::TrackVolume { track_id }, cursor)
        .expect("目标对账必须通过")
        .expect("读开且有采样点 ⇒ 必须有值");
    let pan_expect = project
        .automation_value_at(&AutomationTarget::TrackPan { track_id }, cursor)
        .expect("目标对账必须通过")
        .expect("读开且有采样点 ⇒ 必须有值");

    assert!(
        track.automation_read,
        "有读开的泳道时投影必须标记 automation_read"
    );
    assert_eq!(track.automation_badge, "READ", "读开时角标必须是 READ");

    assert!(
        (track.effective_volume_db - volume_expect).abs() < 1e-4,
        "推子读数必须等于播放头处的自动化值: got {} want {volume_expect}",
        track.effective_volume_db
    );
    assert!(
        (track.effective_volume_fraction - volume_fraction(volume_expect)).abs() < 1e-6,
        "推子位置({})必须等于自动化值的映射({})",
        track.effective_volume_fraction,
        volume_fraction(volume_expect)
    );
    assert_ne!(
        track.automation_badge, "AUTO",
        "读开时不能停在 AUTO（旧实现连角标都没有）"
    );

    let pan_millis = (f64::from(pan_expect) * 1000.0).round() as i32;
    assert_eq!(
        track.effective_pan_millis, pan_millis,
        "声相读数必须等于播放头处的自动化值"
    );
    #[allow(clippy::cast_possible_truncation)]
    let static_millis = (f64::from(project.tracks[&track_id].pan) * 1000.0).round() as i32;
    assert_ne!(
        track.effective_pan_millis, static_millis,
        "自动化中点的声相({})不该等于静态声相({static_millis})",
        track.effective_pan_millis
    );

    // UI 侧的三个消费面（宿主把它们原样注入 `.slint`）读的是同一份求值结果。
    let index = view
        .tracks
        .iter()
        .position(|track| track.id == track_id.to_canonical_string())
        .expect("下标存在");
    assert_eq!(
        view.track_volume_fractions()[index],
        track.effective_volume_fraction,
        "track-volume-fractions 必须取求值后的推子位置"
    );
    assert_eq!(
        view.track_volumes()[index],
        track.effective_volume_display,
        "track-volumes 必须取求值后的文本"
    );
    assert_eq!(
        view.track_pans()[index],
        track.effective_pan_display,
        "track-pans 必须取求值后的声相文本"
    );
    assert_eq!(
        view.track_automation_badges()[index],
        "READ",
        "角标数组必须与通道条同索引"
    );
}

#[test]
fn read_off_keeps_the_static_strip_and_marks_auto() {
    let (project, track_id) = fixture(false, true);
    let view =
        ViewState::from_project_with_zoom_and_cursor(&project, 8, 960).expect("工程必须能投影");
    let track = track_of(&view, track_id);
    let static_track = &project.tracks[&track_id];

    assert!(!track.automation_read, "读关时不能标记 automation_read");
    assert_eq!(track.automation_badge, "AUTO", "有泳道但读关 ⇒ 角标 AUTO");
    assert_eq!(
        track.effective_volume_db, static_track.volume_db,
        "读关时推子必须显示静态音量（读关 = 自动化不生效）"
    );
    assert_eq!(
        track.effective_volume_fraction,
        volume_fraction(static_track.volume_db),
        "读关时推子位置必须是静态映射"
    );
    assert_eq!(
        track.effective_volume_display,
        format!("{:.1}", static_track.volume_db),
        "读关时文本必须是静态值"
    );
    #[allow(clippy::cast_possible_truncation)]
    let static_millis = (f64::from(static_track.pan) * 1000.0).round() as i32;
    assert_eq!(
        track.effective_pan_millis, static_millis,
        "读关时声相必须是静态值"
    );
}

#[test]
fn a_track_without_lanes_has_no_badge_and_no_projection_change() {
    let (project, track_id) = fixture(true, false);
    let view =
        ViewState::from_project_with_zoom_and_cursor(&project, 8, 960).expect("工程必须能投影");
    let track = track_of(&view, track_id);
    let static_track = &project.tracks[&track_id];

    assert_eq!(track.automation_badge, "", "没有泳道 ⇒ 角标为空串");
    assert!(!track.automation_read);
    assert_eq!(track.effective_volume_db, static_track.volume_db);
    assert_eq!(track.effective_volume_fraction, track.volume_fraction);
    assert_eq!(track.effective_pan_millis, track.pan_millis);
}

#[test]
fn the_projection_follows_the_transport_tick() {
    let (project, track_id) = fixture(true, true);
    let at_zero = ViewState::from_project_with_zoom_and_cursor(&project, 8, 0).expect("投影");
    let at_end = ViewState::from_project_with_zoom_and_cursor(&project, 8, 3840).expect("投影");
    let first = track_of(&at_zero, track_id);
    let last = track_of(&at_end, track_id);

    assert!(
        (first.effective_volume_fraction - last.effective_volume_fraction).abs() > 0.1,
        "两个播放头位置的推子必须不同（{} vs {}）",
        first.effective_volume_fraction,
        last.effective_volume_fraction
    );
    assert_ne!(
        first.effective_pan_millis, last.effective_pan_millis,
        "两个播放头位置的声相必须不同"
    );
    assert!(
        (first.effective_volume_db - (-60.0)).abs() < 1e-4,
        "起点读数必须是泳道首点的值（−60 dB）"
    );
    assert!(
        (last.effective_volume_db - 12.0).abs() < 1e-4,
        "终点读数必须是泳道末点的值（+12 dB）"
    );
}
