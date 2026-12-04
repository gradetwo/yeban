// @ui-declaration-guard: 本文件含声明面契约判据（对话框 import 与挂载的声明），行为面由同文件目录/扫描测试覆盖；声明判据以 declares_ 命名。
//! 音源管理判据（line/sound-library-manager）：菜单落点 + 对话框挂载 +
//! 公开逻辑面。重活（目录解析四路、校验两路、装/删往返、路径安全）在
//! `src/sound_library.rs` 的内联判据里；本文件只钉**接线事实**：
//! 菜单点了必须真有宿主落点、对话框必须真被挂进主窗口。

const APP: &str = include_str!("../ui/app.slint");
const HOST: &str = include_str!("../src/host.rs");

/// ① 「设置」菜单里有「音源管理...」，且指向真命令、宿主有分发臂。
#[test]
fn settings_menu_has_sound_library_entry_with_host_landing() {
    assert!(
        APP.contains("@tr(\"音源管理...\")"),
        "设置菜单必须有「音源管理...」入口"
    );
    assert!(
        APP.contains("command-execute(\"open-sound-library\")"),
        "菜单项必须指向 open-sound-library 命令"
    );
    assert!(
        HOST.contains("\"open-sound-library\" =>"),
        "dispatch_aether_command 必须有 open-sound-library 臂"
    );
    assert!(
        HOST.contains("pub fn wire_sound_library_dialog"),
        "host 必须有音源管理对话框的接线函数"
    );
}

/// ② 对话框被 import 并由 `sound-library-open` 以 `visible:` 门控（默认关着，
/// 默认帧不变），且把宿主的平行数组与四条回调都接上。
/// （T-FIX-182 起 `if` 条件挂载已改为 `visible:` 门控。）
#[test]
fn declares_dialog_is_imported_and_mounted() {
    assert!(
        APP.contains("import { SoundLibraryDialog } from \"dialogs/sound_library_dialog.slint\""),
        "app.slint 必须 import 音源管理对话框"
    );
    assert!(
        APP.contains("sound-library-dialog := SoundLibraryDialog {"),
        "对话框必须以 `sound-library-dialog` 挂载"
    );
    assert!(
        APP.contains("visible: root.sound-library-open;"),
        "对话框必须由 sound-library-open 以 `visible:` 门控"
    );
    for binding in [
        "installed-names: root.sound-installed-names",
        "pack-names: root.sound-pack-names",
        "catalog-state: root.sound-catalog-state",
        "download-pack(id) => { root.sound-library-download(id); }",
        "delete-library(id) => { root.sound-library-delete(id); }",
    ] {
        assert!(APP.contains(binding), "挂载缺少绑定：{binding}");
    }
}

/// ③ 公开逻辑面：目录解析在集成层同样成立（空目录是真实状态、版本
/// 不符如实拒绝），且固定目录地址与格式版本和 yeban-extras 的
/// `sounds/catalog.json` 契约一致。
#[test]
fn catalog_contract_is_pinned() {
    assert_eq!(
        yeban_app::sound_library::CATALOG_URL,
        "https://raw.githubusercontent.com/gradetwo/yeban-extras/main/sounds/catalog.json"
    );
    assert_eq!(yeban_app::sound_library::CATALOG_FORMAT_VERSION, 1);
    let empty = yeban_app::sound_library::parse_catalog(r#"{"version": 1, "packs": []}"#)
        .expect("空目录必须解析成功");
    assert!(empty.packs.is_empty());
    assert!(matches!(
        yeban_app::sound_library::parse_catalog(r#"{"version": 2, "packs": []}"#),
        Err(yeban_app::sound_library::CatalogError::UnsupportedVersion(
            2
        ))
    ));
}
const DIALOG: &str = include_str!("../ui/dialogs/sound_library_dialog.slint");

/// ④ 包内扫描失败不再显示成 0 B：数据层回执贯通 host → app → 对话框，
/// 失败行同时显示「未知」与红字「扫描失败」，正常行仍显示真实大小。
#[test]
fn scan_failed_is_published_and_displayed() {
    // 数据层：结构化回执而不是 continue/unwrap_or(0)。
    assert!(
        HOST.contains("pub scan_failed: Vec<bool>"),
        "SoundInstalledSnapshot 缺 scan_failed"
    );
    assert!(
        HOST.contains("snapshot.scan_failed.push(!library.scan_errors.is_empty())"),
        "快照未把 scan_errors 转成逐行标记"
    );
    assert!(
        HOST.contains("ui.set_sound_installed_scan_failed(booleans(&snapshot.scan_failed))"),
        "发布快照时未写 sound-installed-scan-failed"
    );

    // 属性：主窗口 → 对话框逐层透传。
    assert!(
        APP.contains("sound-installed-scan-failed: []"),
        "主窗口缺 sound-installed-scan-failed"
    );
    assert!(
        APP.contains("installed-scan-failed: root.sound-installed-scan-failed"),
        "主窗口没有把 scan-failed 透传给音源库对话框"
    );
    assert!(
        DIALOG.contains("in property <[bool]> installed-scan-failed;"),
        "音源库对话框缺 installed-scan-failed"
    );

    // 展示：失败行大小列显示未知 + 红字扫描失败；正常行仍显示真实大小。
    assert!(
        DIALOG.contains("if root.installed-scan-failed[i] : UiText")
            && DIALOG.contains("@tr(\"未知\")")
            && DIALOG.contains("@tr(\"扫描失败\")"),
        "失败行未显示「未知 / 扫描失败」"
    );
    assert!(
        DIALOG.contains("if !root.installed-scan-failed[i] : UiText")
            && DIALOG.contains("text: root.installed-sizes[i];"),
        "正常行必须继续显示真实大小"
    );

    // 布局：失败行两行都在大小列 -262px（y=1px/19px），不占用右侧 -186px
    // 的 Doctor 状态槽（T-FIX-1046 的徽标/按钮与扫描失败可同时出现，见 PREMISE）。
    let red = DIALOG
        .find("text: @tr(\"扫描失败\")")
        .expect("对话框必须有「扫描失败」红字");
    let block_start = DIALOG[..red]
        .rfind("if root.installed-scan-failed[i] : UiText")
        .expect("「扫描失败」必须在 scan-failed 条件块内");
    let block = &DIALOG[block_start..red];
    assert!(
        block.contains("x: root.list-w - 262px;"),
        "「扫描失败」红字必须在大小列 -262px，不得占用 -186px 的 Doctor 槽"
    );
    assert!(
        block.contains("y: 19px;"),
        "「扫描失败」红字必须是大小列第二行（y=19px）"
    );
}
