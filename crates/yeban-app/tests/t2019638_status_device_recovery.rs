// @ui-declaration-guard: T-FIX-2019638 — 设备恢复后状态栏设备格不得 stale。
//! 守卫状态栏设备格与 `audio-output-silent` 即时一致（T-FIX-2019638，
//! 审计 R1613-2 AUD-01/AUD-02）。
//!
//! 真机缺陷：无设备启动后重新启用设备，toast 与静音徽标都恢复了，状态栏
//! 设备格却仍是「无音频输出设备 · 播放静音」——格文本只在
//! `publish_status_bar`（需 ViewState）里重算，设备恢复路径
//! （`apply_device_watch_notice`，只有 ui/engine）从不触发发布。
//! 修法是把格文本变成 `audio-output-silent` 的 Slint 派生绑定：恢复/丢失
//! 只翻那一个属性，格文本当拍跟随，两个方向都不 stale。
//! 这几条判据钉住绑定、无 Rust 侧格写入、以及两条新 msgid 的八语登记。

use std::path::PathBuf;

const CATALOGS: [&str; 8] = [
    "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
];

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("读取 {path:?}"))
}

#[test]
fn status_device_cell_is_derived_from_audio_output_silent() {
    let ui = read("ui/app.slint");
    assert!(
        ui.contains(
            "status-device: root.audio-output-silent ? @tr(\"无音频输出设备 · 播放静音\") : root.status-device-config"
        ),
        "设备格必须是 audio-output-silent 的派生绑定，恢复后才不会停在无声文本"
    );
    assert!(
        ui.contains("property <string> status-device-config"),
        "工程配置文本要有自己的属性供绑定回落"
    );
}

#[test]
fn rust_never_writes_the_device_cell_directly() {
    let roll = read("src/host/roll_editing.rs");
    assert!(
        !roll.contains("set_status_device("),
        "Rust 直写设备格会打断派生绑定并重演 stale；只许写 status-device-config"
    );
    assert!(
        roll.contains("set_status_device_config"),
        "publish_status_bar 仍须把工程配置文本写进 status-device-config"
    );
}

#[test]
fn badge_and_fallback_copy_carry_action_guidance() {
    let ui = read("ui/app.slint");
    assert!(
        ui.contains(
            "accessible-label: @tr(\"没有可用的音频输出设备 · 播放将静音；请插上音频设备或到「设置 → 音频」检查输出设备；编辑、渲染与导出不受影响\")"
        ),
        "徽标无障碍标签须含行动指引（与 Missing 分支同一 msgid）"
    );
    let main = read("src/main.rs");
    assert!(
        main.contains("请插上音频设备或到「设置 → 音频」检查输出设备"),
        "main.rs 兜底文案须含行动指引"
    );
}

#[test]
fn new_msgids_are_registered_in_all_eight_catalogs() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for lang in CATALOGS {
        let path = manifest.join(format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        let po = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("读取 {path:?}"));
        assert!(
            po.contains("msgid \"无音频输出设备 · 播放静音\""),
            "{lang} 缺设备格无声文本 msgid"
        );
        assert!(
            po.contains("msgid \"没有可用的音频输出设备 · 播放将静音；请插上音频设备或到「设置 → 音频」检查输出设备；编辑、渲染与导出不受影响\""),
            "{lang} 缺含行动指引的完整文案 msgid"
        );
        assert!(
            !po.contains("msgid \"播放静音：没有可用的音频输出设备，编辑、渲染与导出不受影响\""),
            "{lang} 旧徽标 msgid 已无引用，应删除"
        );
    }
}
