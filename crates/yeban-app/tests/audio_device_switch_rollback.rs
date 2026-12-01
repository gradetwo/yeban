//! T-FIX-2003134：手动切换输出设备失败后，三处选择必须一起回滚。
//!
//! 修前只写状态行/toast：`save_audio_devices` 与 `set_audio_output_device` 已改成新设备，
//! 但 `open_device` 失败；旧设备腿继续响、设置指向新设备、看护只看旧腿健康 ⇒
//! 用户插上新设备不会自动切，重启还会按坏设备打开。本判据静态钉住失败分支的回滚三件事。

const HOST: &str = include_str!("../src/host.rs");

#[test]
fn failed_output_switch_rolls_back_settings_live_value_and_ui() {
    // 改动前先抓旧值（没有它就没有回滚依据）。
    assert!(
        HOST.contains(
            "let previous_output = production.borrow().audio_output_device().map(str::to_owned)"
        ),
        "必须在改选前抓取原输出设备活值"
    );
    assert!(
        HOST.contains("let previous_index = ui.get_audio_output_device_index()"),
        "必须在改选前抓取原界面下标"
    );
    // 失败分支必须三处都回退，且只在该分支发生。
    let failure = HOST
        .split_once("Err(error) => {")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("找不到切换失败的 Err 分支"));
    let failure = failure
        .split_once("let text = format!(\"切换输出设备失败")
        .map(|(a, _)| a)
        .unwrap_or(failure);
    assert!(
        failure.contains(
            "save_audio_devices(\n                                previous_output.as_deref()"
        ),
        "Err 分支必须把设置回退到原输出设备"
    );
    assert!(
        failure.contains("set_audio_output_device(previous_output.clone())"),
        "Err 分支必须把 ProductionLoop 活值回退到原输出设备"
    );
    assert!(
        failure.contains("set_audio_output_device_index(previous_index)"),
        "Err 分支必须把界面选择回退到原下标"
    );
    assert!(
        HOST.contains("已回退到原输出设备"),
        "失败文案必须如实告知已回退"
    );
}
