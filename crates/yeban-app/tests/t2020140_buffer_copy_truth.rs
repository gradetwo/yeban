//! T-FIX-2020140：缓冲文案必须与实现一致（保存设置并重开设备；接受固定缓冲才生效，否则后端默认）。
//! 来源 ISS-MXQAM3GG-18CC65。

use std::fs;
use std::path::Path;

const LANGS: [&str; 8] = [
    "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
];

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn buffer_copy_states_reopen_and_fixed_buffer_outcome() {
    let modals = read("ui/modals.slint");
    let transport = read("ui/transport_bar.slint");
    for (name, source) in [
        ("modals.slint", &modals),
        ("transport_bar.slint", &transport),
    ] {
        for forbidden in ["热切换实时生效", "点击热切换", "无感缓冲热切"] {
            assert!(
                !source.contains(forbidden),
                "{name} 不得再宣称「{forbidden}」：缓冲切换会保存设置并重开设备"
            );
        }
    }
    assert!(
        modals.contains("保存设置并重开音频设备"),
        "HotspotOverlay 须写明保存设置并重开音频设备"
    );
    assert!(
        modals.contains("设备接受所选固定缓冲后生效"),
        "HotspotOverlay 须写明固定缓冲由设备接受才生效"
    );
    assert!(
        modals.contains("未接受则走后端默认缓冲"),
        "HotspotOverlay 须写明未接受走后端默认"
    );
    assert!(
        transport.contains("点击切换缓冲并重开设备"),
        "无障碍标签须与实际重开设备行为一致"
    );

    for lang in LANGS {
        let po = read(&format!("translations/{lang}/LC_MESSAGES/yeban-app.po"));
        for forbidden in ["热切换实时生效", "点击热切换", "无感缓冲热切"] {
            assert!(
                !po.contains(forbidden),
                "{lang} 词表仍含过期文案「{forbidden}」"
            );
        }
        assert!(po.contains("保存设置并重开音频设备"), "{lang} 缺少新 msgid");
        assert!(
            po.contains("点击切换缓冲并重开设备"),
            "{lang} 缺少新无障碍 msgid"
        );
    }
}
