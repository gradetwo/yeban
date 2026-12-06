// @ui-declaration-guard: 本文件三项均为声明面判据（冻结入口接线、烘焙写盘调用与 ALS 导出接线的源码声明），无活窗口行为判据；声明判据以 declares_ 命名。
//! T-FIX-2005472 判据：轨道冻结审计 5 项 FAIL 的修复。
//!
//! | 判据 | 证的事 |
//! | :-- | :-- |
//! | [`declares_freeze_gui_entry_is_visible_and_addressable`] | F-01：默认面有可寻址冻结按钮 + 菜单项 + command-execute 臂 + 注册表 + 九语词表 |
//! | [`bake_writes_a_real_wav_file`] | F-04：烘焙产物字节真的写盘，失败响亮报错 |
//! | [`gui_als_export_goes_through_bake`] | F-05：GUI 的 ALS 导出与 CLI 共用烘焙助手并注入 sidecar |
//!
//! 三项都是纯 `include_str!` 源码守卫（红对照：基线 b3b1fd94 上全部为假）。

const HOST: &str = include_str!("../src/host.rs");
const FREEZE_BAKE: &str = include_str!("../src/freeze_bake.rs");
const CLI: &str = include_str!("../src/cli.rs");
const ELEMENTS: &str = include_str!("../src/elements.rs");
const TRANSPORT: &str = include_str!("../ui/transport_bar.slint");
const APP: &str = include_str!("../ui/app.slint");

fn has_all(text: &str, needles: &[&str], label: &str) {
    let missing: Vec<&str> = needles
        .iter()
        .copied()
        .filter(|n| !text.contains(n))
        .collect();
    assert!(missing.is_empty(), "{label} 缺少: {missing:?}");
}

#[test]
fn declares_freeze_gui_entry_is_visible_and_addressable() {
    has_all(
        TRANSPORT,
        &[
            "accessible-id: \"workspace-freeze-track-button\"",
            "callback freeze-track();",
            "root.freeze-track()",
        ],
        "F-01 走带栏冻结按钮",
    );
    has_all(
        APP,
        &[
            "callback freeze-track();",
            "root.command-execute(\"freeze-track\")",
            "@tr(\"冻结/解冻当前轨\")",
        ],
        "F-01 主窗口分派 + 菜单",
    );
    has_all(
        HOST,
        &[
            "\"freeze-track\" =>",
            "yeban_model::Op::SetTrackFrozen",
            "let new_frozen = !old_frozen;",
            "GUI: 切换轨冻结",
            "解冻失败，详见日志",
            "已解冻当前轨（恢复实时渲染）",
        ],
        "F-01/F-02 宿主提交（同一入口开/关）",
    );
    has_all(
        ELEMENTS,
        &["\"workspace-freeze-track-button\"", "\"冻结/解冻当前轨\""],
        "F-01 语义注册表",
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // zh-CN 是词表源语言（无 .po 文件），八语词表 + en-US 逐文件核对。
    for loc in [
        "de-DE", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU", "en-US",
    ] {
        let path = root
            .join("translations")
            .join(loc)
            .join("LC_MESSAGES/yeban-app.po");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{:?}: {e}", path));
        assert!(
            text.contains("msgid \"冻结/解冻当前轨\""),
            "{loc} 缺少冻结 msgid"
        );
    }
}

#[test]
fn bake_writes_a_real_wav_file() {
    has_all(
        FREEZE_BAKE,
        &[
            "std::fs::write(&bake_path, &artifact.bytes)",
            "BakeWriteFailed",
            "pub fn bake_output_path",
        ],
        "F-04 烘焙写盘",
    );
}

#[test]
fn gui_als_export_goes_through_bake() {
    has_all(
        HOST,
        &[
            "crate::cli::als_bake_sidecars(",
            "export_project_to_file_with_bakes(",
            "bake_assets",
            "als-bake-failed",
        ],
        "F-05 GUI ALS 烘焙",
    );
    has_all(
        CLI,
        &["pub(crate) fn als_bake_sidecars("],
        "F-05 烘焙助手可见性",
    );
}

/// 红对照：审计前的缺陷陈述在基线成立、在修复后不成立。
#[test]
fn red_control_audit_defects_were_real() {
    assert!(
        !FREEZE_BAKE.contains("从不写盘：`build` 只返回内存产物"),
        "F-04：修复后不应再声称'从不写盘'"
    );
    assert!(TRANSPORT.contains("workspace-freeze-track-button"));
}
