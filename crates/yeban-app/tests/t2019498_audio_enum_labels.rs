//! T-FIX-2019498 D-01（审计 214）：枚举失败不得被说成「设备不在场」。
//!
//! 面板把枚举 `Err` 折成空 `Vec` 之后，「保存的设备不在清单里」这件事有两个完全不同的
//! 原因：枚举成功而设备真的不在，或枚举本身失败（权限、后端不可用、驱动崩了）。两者
//! 的界面文案必须是两种口径——对着好设备说「未连接」，用户会去查线、查电源，查不到。
//!
//! 这里钉住的是纯函数分叉：同样的空清单、同样的保存设备名，只有枚举状态不同。

use yeban_app::host::{AudioEnumeration, audio_device_choices};

/// 枚举失败：保存的设备仍要出现在清单里（否则选中的设备名会丢），
/// 但标签只能写「状态未知」，绝不能写「未连接」。
#[test]
fn failed_enumeration_reports_unknown_state_not_disconnected() {
    let enumerated: Vec<(String, String)> = Vec::new();
    let choices = audio_device_choices(
        &enumerated,
        Some("ASIO: RME Babyface Pro"),
        AudioEnumeration::Failed,
    );

    assert_eq!(choices.keys.len(), 2, "系统默认 + 保存的设备");
    assert_eq!(choices.keys[1].as_deref(), Some("ASIO: RME Babyface Pro"));
    assert_eq!(choices.selected, 1, "仍应选中保存的设备");
    let label = &choices.labels[1];
    assert!(
        label.contains("枚举失败"),
        "枚举失败必须点明状态未知，实际：{label}"
    );
    assert!(
        !label.contains("未连接"),
        "枚举失败不能断言设备不在场，实际：{label}"
    );
}

/// 枚举成功但清单为空：这时「未连接」才是真的，标签保持原口径。
#[test]
fn empty_successful_enumeration_still_marks_device_disconnected() {
    let enumerated: Vec<(String, String)> = Vec::new();
    let choices = audio_device_choices(
        &enumerated,
        Some("Speakers (Realtek)"),
        AudioEnumeration::Succeeded,
    );

    assert_eq!(choices.selected, 1);
    let label = &choices.labels[1];
    assert!(
        label.contains("未连接"),
        "枚举成功且不在清单里，就是未连接，实际：{label}"
    );
    assert!(
        !label.contains("枚举失败"),
        "枚举成功不能写枚举失败，实际：{label}"
    );
}

/// 设备在清单里时，两种状态都不该加任何后缀（状态只影响「清单里没有」这一支）。
#[test]
fn listed_device_keeps_its_own_name_in_both_states() {
    let enumerated = vec![("Speakers (Realtek)".to_owned(), "wasapi:{spk}".to_owned())];
    for state in [AudioEnumeration::Succeeded, AudioEnumeration::Failed] {
        let choices = audio_device_choices(&enumerated, Some("Speakers (Realtek)"), state);
        assert_eq!(choices.labels.len(), 2);
        assert_eq!(choices.labels[1], "Speakers (Realtek)");
        assert_eq!(choices.selected, 1);
    }
}
