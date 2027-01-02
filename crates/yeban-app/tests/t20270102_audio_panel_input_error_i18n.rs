//! T-FIX-2021328：音频设置对话框 de-DE 输入报错不得残留中文
//! （ISS-MYCE4281-413C12）。
//!
//! 输入枚举失败的非权限分支曾裸拼中文前缀（输出侧已走词表），
//! 降级提示的「等 N 台」同样裸拼；两者现都走 `trf!` + 八语词表。

use yeban_app::cli::Language;
use yeban_app::host::{
    DeviceDirection, audio_panel_enumeration_notice, degraded_device_notice, set_current_language,
};

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        )
    })
}

#[test]
fn de_input_enumeration_error_and_degraded_rest_have_no_chinese() {
    set_current_language(Language::DeDe);
    let error = yeban_engine::device::DeviceError::NoDefaultInputDevice;
    let notice = audio_panel_enumeration_notice(Ok(&[]), Err(&error));
    assert!(
        notice.contains("Eingabegeräte"),
        "de 输入枚举报错应为德语，实际：{notice}"
    );
    assert!(!has_han(&notice), "de 输入枚举报错残留中文：{notice}");
    assert!(
        notice.contains("no default input device"),
        "设备错误原文保留，实际：{notice}"
    );

    let devices: Vec<(&str, &str)> = vec![
        ("Mic A", "reason"),
        ("Mic B", "reason"),
        ("Mic C", "reason"),
        ("Mic D", "reason"),
        ("Mic E", "reason"),
    ];
    let degraded = degraded_device_notice(DeviceDirection::Input, &devices);
    assert!(
        degraded.contains("insgesamt 5"),
        "de 降级提示应点名总数，实际：{degraded}"
    );
    assert!(!has_han(&degraded), "de 降级提示残留中文：{degraded}");

    set_current_language(Language::ZhCn);
    let zh = audio_panel_enumeration_notice(Ok(&[]), Err(&error));
    assert!(
        zh.starts_with("输入设备枚举失败："),
        "zh 文案保持原样，实际：{zh}"
    );
}
