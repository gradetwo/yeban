//! T-FIX-2005441：输出设备选择器标签必须随改选即时更新。
//!
//! 修前：`on_audio_output_picked` 在 `open_device` 成功后只刷状态行，没写
//! `audio-output-device-index`；面板标签由 `output-labels[output-index]` 推导，
//! 于是标签停在旧设备，关掉重开才刷新。失败分支则已经回写下标。
//!
//! 本判据静态钉住三条腿：成功重开设备后写新下标、无工程分支写新下标、
//! 失败回滚仍写旧下标；标签推导仍是同一份 `labels + index`，没有第二份文本状态。

const HOST: &str = include_str!("../src/host.rs");
const DIALOG: &str = include_str!("../ui/dialogs/audio_settings_dialog.slint");

#[test]
fn successful_output_switch_updates_the_selector_index_immediately() {
    assert!(
        DIALOG.contains("root.output-labels[root.output-index]"),
        "面板标签必须由 labels + index 同一份推导，⛔ 不能另存当前设备文本"
    );

    let pick = HOST
        .split_once("ui.on_audio_output_picked")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("找不到输出改选回调"));
    let pick = pick
        .split_once("ui.on_audio_input_picked")
        .map(|(a, _)| a)
        .unwrap_or(pick);

    // 成功分支：`open_device` 为 Ok 后、刷新状态行之前写下标。
    let ok_branch = pick
        .split_once("Ok(_) =>")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("找不到输出重开设备的 Ok 分支"));
    let ok_branch = ok_branch
        .split_once("Err(error) =>")
        .map(|(a, _)| a)
        .unwrap_or(ok_branch);
    assert!(
        ok_branch.contains("set_audio_output_device_index(index)"),
        "成功切换后必须立刻把选择器下标写成新设备（否则标签陈旧）"
    );
    assert!(
        !ok_branch.contains("set_audio_output_device_labels"),
        "成功后不应重拼标签表（枚举没变，只改下标）"
    );

    // 无工程分支：同样即时写下标。
    let none_branch = pick
        .split_once("None => {")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("找不到无工程分支"));
    assert!(
        none_branch.contains("set_audio_output_device_index(index)"),
        "无工程时也必须在切换后刷新选择器下标"
    );

    // 回滚分支保持既有三处回退。
    assert!(
        HOST.contains("set_audio_output_device_index(previous_index)"),
        "失败回滚必须恢复旧下标"
    );
}
