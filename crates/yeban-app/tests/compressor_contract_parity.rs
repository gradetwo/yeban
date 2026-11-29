// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! **GUI 压缩器读数/曲线必须服从 `effect_params` 契约**（T-FIX-1575）。
//!
//! 契约（`crates/yeban-mcp/src/effect_params.rs`）：
//! `threshold_db`（alias `threshold`），unit `dBFS`，range `-120.0..24.0`，default `-12.0`。
//!
//! 本判据不复制契约数字：读数与曲线由同一份 `bridge` 投影/纯函数产出，只断言
//! 可观察结果（缺省、单位、合法端点可区分、alias 可识别）。
//!
//! 语言前提：`app.slint` 的字面量断言针对仓库内中文源文案；运行时翻译不在此判据内。

use yeban_app::bridge::{
    BuiltinEffect, builtin_effect_device, calculate_comp_curve_svg, demo_project_for_playback,
    device_rack_track, project_compressor_info,
};

fn project_with_compressor(
    threshold_name: &str,
    threshold: f32,
    ratio: f32,
) -> (yeban_model::YebanProjectV1, yeban_model::EntityId) {
    let mut project = demo_project_for_playback();
    let track_id = device_rack_track(&project)
        .expect("演示工程必须有非主总线轨")
        .id;
    let mut compressor =
        builtin_effect_device(BuiltinEffect::Compressor).expect("dynamics 契约组必须存在");
    let threshold_param = compressor
        .params
        .iter_mut()
        .find(|param| param.name == "threshold_db")
        .expect("内置压缩器必须带 threshold_db");
    threshold_param.name = threshold_name.to_owned();
    threshold_param.value = threshold;
    compressor
        .params
        .iter_mut()
        .find(|param| param.name == "ratio")
        .expect("内置压缩器必须带 ratio")
        .value = ratio;
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标轨必须存在")
        .devices
        .push(compressor);
    (project, track_id)
}

#[test]
fn missing_threshold_uses_the_contract_default_and_unit() {
    let mut project = demo_project_for_playback();
    let track_id = device_rack_track(&project)
        .expect("演示工程必须有非主总线轨")
        .id;
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标轨必须存在")
        .devices
        .clear();

    let (info, available) = project_compressor_info(&project, project.tracks.get(&track_id));
    assert!(available, "展示轨存在时读数必须标注可用");
    assert!(
        info.contains("-12.0 dBFS"),
        "缺省阈值必须取契约 default(-12.0) 并带 unit(dBFS)：{info}"
    );
    assert!(
        !info.contains("-18.0"),
        "⛔ 缺省不得回退到旧占位 -18.0：{info}"
    );
}

#[test]
fn canonical_and_alias_threshold_read_the_contract_unit_and_legal_endpoints() {
    for (name, value, expected) in [
        ("threshold_db", 24.0_f32, "24.0 dBFS"),
        ("threshold", -120.0_f32, "-120.0 dBFS"),
    ] {
        let (project, track_id) = project_with_compressor(name, value, 4.0);
        let (info, available) = project_compressor_info(&project, project.tracks.get(&track_id));
        assert!(available, "压缩器设备存在时读数必须标注可用");
        assert!(
            info.contains(expected),
            "参数 {name}={value} 必须按契约读成 {expected}：{info}"
        );
    }
}

#[test]
fn legal_threshold_endpoints_must_not_collapse_into_the_same_curve() {
    // 24 与 0、-120 与 -60 都是合法值；旧实现先 clamp 到 -60..0，会把两对分别画成
    // 同一条曲线。契约值域 -120..24 内，这四者必须两两可区分。
    assert_ne!(
        calculate_comp_curve_svg(24.0, 4.0),
        calculate_comp_curve_svg(0.0, 4.0),
        "threshold 24 与 0 不得被同一个绘图域钳成同一条曲线"
    );
    assert_ne!(
        calculate_comp_curve_svg(-120.0, 4.0),
        calculate_comp_curve_svg(-60.0, 4.0),
        "threshold -120 与 -60 不得被同一个绘图域钳成同一条曲线"
    );
}

#[test]
fn contract_slint_placeholder_uses_contract_default_and_dbfs_unit() {
    // 语言前提：只钉仓库内中文源文案；`@tr` 的运行时翻译不在本判据内。
    const APP: &str = include_str!("../ui/app.slint");
    assert!(
        APP.contains("阈值 -12.0 dBFS"),
        "Slint 静态占位必须用契约 default(-12.0) 与 unit(dBFS)"
    );
    assert!(
        !APP.contains("阈值 -18.0 dB"),
        "⛔ Slint 占位不得保留旧 -18.0 dB"
    );
}
