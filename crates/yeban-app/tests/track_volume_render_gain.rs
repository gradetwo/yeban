//! T-FIX-2005340：轨道推子 `volume_db` 必须进入离线渲染增益。
//!
//! 判据形状：单条 MIDI 轨（Lead）+ 主总线；同一段内容分别以 `-4.2 dB` 与
//! `-24.2 dB` 导出 2 秒 32f WAV，要求**样本峰值与 RMS 都下降 20 dB**。
//! 容差：±0.10 dB（32f 无量化；只吸收浮点/求和顺序差）。基线若把推子留在
//! 工程值而没乘进渲染，两档读数差会接近 0 dB，判据直接红。

use yeban_app::bridge::fader_shift_volume_lane_op;
use yeban_app::export_wav::{WavExportOptions, export_wav};
use yeban_model::project::{AutomationLane, AutomationPoint, AutomationWriteMode, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_model::{AutomationTarget, EntityId, Op};
use yeban_render::dither::BitDepth;
use yeban_render::wav::read_plain_wav_mono_f32;

const LOUD_DB: f32 = -4.2;
const QUIET_DB: f32 = -24.2;
const EXPECTED_DROP_DB: f32 = 20.0;
const TOLERANCE_DB: f32 = 0.10;

fn single_lead_project(volume_db: f32) -> YebanProjectV1 {
    let mut project = filled_project();
    let target = project.display_track_ids()[0];
    assert_ne!(
        target, project.master_bus_track_id,
        "夹具前提：目标不是主总线"
    );
    let removable: Vec<_> = project
        .tracks
        .keys()
        .copied()
        .filter(|id| *id != target && *id != project.master_bus_track_id)
        .collect();
    for id in removable {
        project.remove_track(&id).expect("移除夹具里的其它轨");
    }
    let target_track = project.tracks.get_mut(&target).expect("目标轨");
    target_track.volume_db = volume_db;
    // 隔离判据：夹具自带一条 TrackVolume 自动化泳道（-6→0 dB）。本判据测的是
    // **静态推子**本身，不能把泳道绝对值的覆盖效应混进来。
    target_track
        .automation_lanes
        .remove(&yeban_model::AutomationTarget::TrackVolume { track_id: target });
    // `filled_project` 还带 aux 总线节点（不是轨道）；单轨夹具只留主总线 + 目标轨。
    let keep = [project.master_bus_track_id, target];
    project.routing_graph.nodes.retain(|id| keep.contains(id));
    project.routing_graph.edges.retain(|_, edge| {
        keep.contains(&edge.source_node) && keep.contains(&edge.destination_node)
    });
    project.validate().expect("单轨夹具必须合法");
    project
}

fn peak_and_rms(project: &YebanProjectV1, tag: &str) -> (f32, f32) {
    let path = std::env::temp_dir().join(format!(
        "yeban-volume-{tag}-{}.wav",
        yeban_model::EntityId::new()
    ));
    let options = WavExportOptions {
        frames: 48_000 * 2,
        // 32f：无量化/无抖动，读数只差浮点求和顺序。
        bit_depth: BitDepth::Float32,
        ..WavExportOptions::default()
    };
    export_wav(project, &path, options).expect("离线导出必须成功");
    let (samples, _rate, _desc) = read_plain_wav_mono_f32(&path).expect("读回导出 WAV");
    let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    let _ = std::fs::remove_file(path);
    (peak, rms)
}

fn db_ratio(loud: f32, quiet: f32) -> f32 {
    20.0 * (loud / quiet).log10()
}

#[test]
fn track_volume_db_changes_offline_render_peak_and_rms_by_the_set_delta() {
    let loud = single_lead_project(LOUD_DB);
    let quiet = single_lead_project(QUIET_DB);
    let (loud_peak, loud_rms) = peak_and_rms(&loud, "loud");
    let (quiet_peak, quiet_rms) = peak_and_rms(&quiet, "quiet");

    assert!(loud_peak > 0.0, "响档必须有非零峰值");
    assert!(quiet_peak > 0.0, "轻档必须仍有声音（不是静音）");
    let peak_drop = db_ratio(loud_peak, quiet_peak);
    let rms_drop = db_ratio(loud_rms, quiet_rms);
    println!(
        "[no-lane] loud peak={loud_peak:.9} rms={loud_rms:.9}; quiet peak={quiet_peak:.9} rms={quiet_rms:.9}; drop peak={peak_drop:.9} dB rms={rms_drop:.9} dB"
    );
    assert!(
        (peak_drop - EXPECTED_DROP_DB).abs() <= TOLERANCE_DB,
        "峰值下降必须等于推子差 {EXPECTED_DROP_DB} dB ±{TOLERANCE_DB}: 实测 {peak_drop} dB (loud={loud_peak}, quiet={quiet_peak})"
    );
    assert!(
        (rms_drop - EXPECTED_DROP_DB).abs() <= TOLERANCE_DB,
        "RMS 下降必须等于推子差 {EXPECTED_DROP_DB} dB ±{TOLERANCE_DB}: 实测 {rms_drop} dB (loud={loud_rms}, quiet={quiet_rms})"
    );
}

/// 给单轨夹具加一条**已读启用**的音量自动化曲线（两端同值 ⇒ 静态平坦）。
/// 这是 T-WIN-VAL-20261203-56 的真实形态：鼓轨带着预置音量曲线时，只动静态推子
/// 会被 R55 比率反向抵消。
fn with_volume_lane(mut project: YebanProjectV1, value_db: f32) -> YebanProjectV1 {
    let target = project.display_track_ids()[0];
    let target_key = AutomationTarget::TrackVolume { track_id: target };
    let mut points = std::collections::BTreeMap::new();
    for tick in [0_u64, 3840] {
        let id = EntityId::new();
        points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value: value_db,
                curve: yeban_model::CurveType::Linear,
            },
        );
    }
    project
        .tracks
        .get_mut(&target)
        .expect("目标轨")
        .automation_lanes
        .insert(
            target_key,
            AutomationLane {
                target: target_key,
                points,
                read_enabled: true,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
    project
        .validate()
        .expect("带音量自动化曲线的单轨夹具必须合法");
    project
}

#[test]
fn a_read_enabled_volume_lane_follows_the_fader_instead_of_cancelling_it() {
    let loud = with_volume_lane(single_lead_project(LOUD_DB), LOUD_DB);
    let mut quiet = with_volume_lane(single_lead_project(LOUD_DB), LOUD_DB);
    let target = quiet.display_track_ids()[0];
    let automation_target = AutomationTarget::TrackVolume { track_id: target };

    // 推子落盘的真实形状：SetParam(TrackVolume) ＋ 平移同一根曲线。
    Op::SetParam {
        target: automation_target,
        old_val: LOUD_DB,
        new_val: QUIET_DB,
    }
    .apply(&mut quiet)
    .expect("推子改动必须被模型接受");
    let lane_op = fader_shift_volume_lane_op(&quiet, automation_target, LOUD_DB, QUIET_DB)
        .expect("读启用的音量曲线必须生成平移 op");
    lane_op.apply(&mut quiet).expect("曲线平移必须被模型接受");
    quiet.validate().expect("平移后的工程必须合法");

    let (loud_peak, loud_rms) = peak_and_rms(&loud, "lane-loud");
    let (quiet_peak, quiet_rms) = peak_and_rms(&quiet, "lane-quiet");
    let peak_drop = db_ratio(loud_peak, quiet_peak);
    let rms_drop = db_ratio(loud_rms, quiet_rms);
    println!(
        "[lane] loud peak={loud_peak:.9} rms={loud_rms:.9}; quiet peak={quiet_peak:.9} rms={quiet_rms:.9}; drop peak={peak_drop:.9} dB rms={rms_drop:.9} dB"
    );
    assert!(
        (peak_drop - EXPECTED_DROP_DB).abs() <= TOLERANCE_DB,
        "带读启用音量曲线时，峰值仍必须随推子下降 {EXPECTED_DROP_DB} dB ±{TOLERANCE_DB}: 实测 {peak_drop} dB"
    );
    assert!(
        (rms_drop - EXPECTED_DROP_DB).abs() <= TOLERANCE_DB,
        "带读启用音量曲线时，RMS 仍必须随推子下降 {EXPECTED_DROP_DB} dB ±{TOLERANCE_DB}: 实测 {rms_drop} dB"
    );
}

#[test]
fn the_fader_lane_shift_is_exactly_undoable_as_one_lane_op() {
    let mut project = with_volume_lane(single_lead_project(LOUD_DB), LOUD_DB);
    let target = project.display_track_ids()[0];
    let automation_target = AutomationTarget::TrackVolume { track_id: target };
    let before = project.tracks[&target].automation_lanes[&automation_target].clone();
    let lane_op = fader_shift_volume_lane_op(&project, automation_target, LOUD_DB, QUIET_DB)
        .expect("读启用的音量曲线必须生成平移 op");
    lane_op.apply(&mut project).expect("曲线平移必须被模型接受");
    let inverse = lane_op.invert(&project).expect("曲线平移必须可逆");
    inverse.apply(&mut project).expect("逆操作必须被模型接受");
    assert_eq!(
        project.tracks[&target].automation_lanes[&automation_target], before,
        "一次逆操作必须把整根曲线逐点还原"
    );
}
