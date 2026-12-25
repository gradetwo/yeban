//! T-FIX-2016086 回归判据：效果器链 Delay 插入入口。
//!
//! 活尖端 feb462db3。判据：
//! 1. `builtin_effect_device(BuiltinEffect::Delay)` 给出名 `"Delay"` 的内置效果器，
//!    含全部 11 个 `delay_*` 契约参数，且 `delay_mix` 为一键插入可听缺省 0.3，
//!    全部参数值落在契约 min/max 内；
//! 2. `device_insert_ops` 对展示轨产出单条 `Op::InsertDevice`（追加到链尾）；
//! 3. 该设备经 `InsertChain::from_devices` 投影后延迟级非空（参数接通渲染链）；
//! 4. 已装 Delay 的工程上，`device_bypass_ops` / `device_remove_ops` 按该设备 id
//!    产出旁通 / 删除 Op（旁通/删除接通）。
//!
//! 运行（大服务器）：
//! `cargo test -p yeban-app --test t2016086_delay_insert`

use yeban_app::bridge::{
    BuiltinEffect, builtin_effect_device, device_bypass_ops, device_insert_ops, device_remove_ops,
};
use yeban_app::effect_params::EFFECT_GROUPS;
use yeban_model::{DeviceKind, EntityId, Op, TrackV3, YebanProjectV1};
use yeban_render::inserts::InsertChain;

const SR: u32 = 48_000;
const BPM: f64 = 120.0;

/// 一条展示轨（非主总线）的最小工程。
fn project_with_one_track() -> (YebanProjectV1, EntityId) {
    let track_id = EntityId::new();
    let track = TrackV3 {
        id: track_id,
        ..Default::default()
    };
    let mut project = YebanProjectV1 {
        master_bus_track_id: EntityId::new(),
        ..Default::default()
    };
    project.tracks.insert(track_id, track);
    (project, track_id)
}

#[test]
fn delay_builtin_device_has_all_delay_params_and_audible_mix() {
    let device = builtin_effect_device(BuiltinEffect::Delay).expect("Delay 必须有契约分组");
    assert_eq!(device.name, "Delay");
    assert_eq!(device.kind, DeviceKind::InternalEffect);
    assert!(!device.bypassed, "新装 Delay 缺省不旁通");
    let group = EFFECT_GROUPS
        .iter()
        .find(|group| group.id == "delay")
        .expect("契约须有 delay 分组");
    assert_eq!(
        group.params.len(),
        11,
        "delay 分组应有 11 个参数（含 delay_output_db / delay_ceiling_db）"
    );
    for spec in group.params {
        let param = device
            .params
            .iter()
            .find(|param| param.name == spec.name)
            .unwrap_or_else(|| panic!("Delay 设备缺参数 {}", spec.name));
        let value = f64::from(param.value);
        assert!(
            spec.min <= value && value <= spec.max,
            "参数 {} 的值 {value} 超出契约 [{}, {}]",
            spec.name,
            spec.min,
            spec.max
        );
    }
    let mix = device
        .params
        .iter()
        .find(|param| param.name == "delay_mix")
        .expect("须有 delay_mix");
    assert_eq!(
        mix.value, 0.3,
        "一键插入的 delay_mix 须为可听缺省 0.3（契约缺省 0.0 时延迟级不建）"
    );
}

#[test]
fn delay_insert_ops_append_one_insert_device_op() {
    let (project, track_id) = project_with_one_track();
    let ops = device_insert_ops(&project, BuiltinEffect::Delay).expect("展示轨存在时须能装 Delay");
    assert_eq!(ops.len(), 1, "一次插入只产出一条 Op");
    match &ops[0] {
        Op::InsertDevice {
            track_id: op_track,
            slot_index,
            device,
        } => {
            assert_eq!(*op_track, track_id);
            assert_eq!(*slot_index, 0, "空链追加到链尾，下标 0");
            assert_eq!(device.name, "Delay");
            assert!(
                device
                    .params
                    .iter()
                    .any(|param| param.name == "delay_mix" && param.value == 0.3),
                "插入的 Delay 设备 delay_mix 须为 0.3"
            );
        }
        other => panic!("应为 InsertDevice，实际 {other:?}"),
    }
}

#[test]
fn inserted_delay_device_projects_to_a_delay_stage() {
    let device = builtin_effect_device(BuiltinEffect::Delay).expect("Delay 必须有契约分组");
    let chain = InsertChain::from_devices(std::slice::from_ref(&device), SR, BPM);
    assert!(
        !chain.delay().is_empty(),
        "delay_mix=0.3 的 Delay 设备必须投影出延迟级"
    );
    assert!(!chain.is_empty(), "含 Delay 的链非空");
}

#[test]
fn inserted_delay_device_can_be_bypassed_and_removed() {
    let (mut project, track_id) = project_with_one_track();
    let device = builtin_effect_device(BuiltinEffect::Delay).expect("Delay 必须有契约分组");
    let device_id = device.id;
    project
        .tracks
        .get_mut(&track_id)
        .expect("展示轨")
        .devices
        .push(device);
    let bypass = device_bypass_ops(&project, device_id).expect("已装设备须能旁通");
    assert_eq!(bypass.len(), 1, "一次旁通只产出一条 Op");
    match &bypass[0] {
        Op::SetDeviceBypassed {
            track_id: op_track,
            device_id: op_device,
            old_bypassed,
            new_bypassed,
        } => {
            assert_eq!(*op_track, track_id);
            assert_eq!(*op_device, device_id);
            assert!(!*old_bypassed && *new_bypassed, "旁通应由关切到开");
        }
        other => panic!("旁通应为 SetDeviceBypassed，实际 {other:?}"),
    }
    let remove = device_remove_ops(&project, device_id).expect("已装设备须能删除");
    assert_eq!(remove.len(), 1, "一次删除只产出一条 Op");
    match &remove[0] {
        Op::RemoveDevice {
            track_id: op_track,
            slot_index,
            previous_device,
        } => {
            assert_eq!(*op_track, track_id);
            assert_eq!(*slot_index, 0);
            assert_eq!(previous_device.id, device_id);
        }
        other => panic!("删除应为 RemoveDevice，实际 {other:?}"),
    }
}
