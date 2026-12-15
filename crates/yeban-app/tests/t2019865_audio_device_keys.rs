//! T-FIX-2019865（R1776-2 观察 A/C）：音频设备选择键 = 显示名 + 稳定标识。
//!
//! 旧行为三处缺口：settings.json 只存显示名、同名端点在下拉里不可区分且
//! 选不中第二个、所选端点不在场时同名另一台会顶替。这里钉住面板纯函数
//! 一侧：同名后缀区分、按标识选中、不在场占位不顶替、legacy 纯名迁移判定。
//! 引擎选择一侧的同口径判据在 `yeban-engine` device_key_tests。

use yeban_app::host::{AudioEnumeration, audio_device_choices, migrated_device_key};
use yeban_engine::device::device_selection_key;

fn enumerated() -> Vec<(String, String)> {
    vec![
        ("Speakers".to_owned(), "wasapi:{aaa}".to_owned()),
        ("Speakers".to_owned(), "wasapi:{bbb}".to_owned()),
        ("Headphones".to_owned(), "wasapi:{ccc}".to_owned()),
    ]
}

/// 同名两端点标签带序数后缀可区分，唯一名保持原样；键带各自稳定标识。
#[test]
fn same_name_endpoints_get_distinguishing_labels_and_keys() {
    let choices = audio_device_choices(&enumerated(), None, AudioEnumeration::Succeeded);
    assert_eq!(choices.labels[1], "Speakers (1)");
    assert_eq!(choices.labels[2], "Speakers (2)");
    assert_eq!(choices.labels[3], "Headphones");
    assert_eq!(
        choices.keys[1].as_deref(),
        Some(device_selection_key("Speakers", "wasapi:{aaa}").as_str())
    );
    assert_eq!(
        choices.keys[2].as_deref(),
        Some(device_selection_key("Speakers", "wasapi:{bbb}").as_str())
    );
}

/// 已选第二个同名端点（复合键）时选中行就是第二个，不是首个同名。
#[test]
fn selected_second_same_name_endpoint_stays_selected() {
    let want = device_selection_key("Speakers", "wasapi:{bbb}");
    let choices = audio_device_choices(&enumerated(), Some(&want), AudioEnumeration::Succeeded);
    assert_eq!(choices.selected, 2);
    assert_eq!(choices.labels.len(), 4, "在场时不追加占位项");
}

/// 所选端点不在场（同名另一台在场）⇒ 占位项标注未连接并保持选中，
/// 绝不悄悄改选同名端点；标签只写显示名，不带稳定标识。
#[test]
fn absent_endpoint_keeps_placeholder_and_never_substitutes_same_name() {
    let want = device_selection_key("Speakers", "wasapi:{gone}");
    let choices = audio_device_choices(&enumerated(), Some(&want), AudioEnumeration::Succeeded);
    assert_eq!(choices.selected, 4, "选中占位项而非同名在场端点");
    assert_eq!(choices.keys[4].as_deref(), Some(want.as_str()));
    assert!(
        choices.labels[4].contains("Speakers") && choices.labels[4].contains("未连接"),
        "占位标签点名显示名并标未连接，实际：{}",
        choices.labels[4]
    );
    assert!(
        !choices.labels[4].contains("wasapi"),
        "稳定标识不进界面标签，实际：{}",
        choices.labels[4]
    );
}

/// legacy 纯名键：唯一命中带标识端点 ⇒ 迁移为复合键；同名多台不猜；
/// 已是复合键 / 不在场 / 未选择 ⇒ 不迁移。
#[test]
fn legacy_name_key_migrates_only_on_unique_match() {
    let devices = enumerated();
    assert_eq!(
        migrated_device_key(&devices, Some("Headphones")).as_deref(),
        Some(device_selection_key("Headphones", "wasapi:{ccc}").as_str())
    );
    assert_eq!(
        migrated_device_key(&devices, Some("Speakers")),
        None,
        "同名多台不得猜哪一台"
    );
    let composite = device_selection_key("Headphones", "wasapi:{ccc}");
    assert_eq!(migrated_device_key(&devices, Some(&composite)), None);
    assert_eq!(migrated_device_key(&devices, Some("Missing")), None);
    assert_eq!(migrated_device_key(&devices, None), None);
}
