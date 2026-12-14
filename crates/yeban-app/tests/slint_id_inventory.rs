//! 判据：T-FIX-2016727（裁决 3890 / 审计 T-AUDIT-20261211-137 余项）。
//!
//! 三条机械断言，各自对应审计的一处发现：
//! 1. `console/device_rack.slint` 与 `lower_dock.slint` 的 16 组同名 `accessible-id`
//!    已按视图加 `-rack` 后缀消重（duplicate id 会让 a11y 对账把两个控件混成一个）；
//! 2. 7 个只存在于 `.slint` 的活 id 已进 `elements.rs` 注册表（否则控制树里查不到）；
//! 3. 三个零引用组件（`ToastBanner` / `UiSerifText` / `PortFixture`）已删，
//!    而它们的活宿主（`toast-banner` 内联节点、`MainWindow`、`RootedFixture`）仍在。
//!
//! 全部是源码文本断言：改动只碰 `.slint` / 注册表，不需要点火 UI。

const DEVICE_RACK: &str = include_str!("../ui/console/device_rack.slint");
const LOWER_DOCK: &str = include_str!("../ui/lower_dock.slint");
const MODALS: &str = include_str!("../ui/modals.slint");
const TOKENS: &str = include_str!("../ui/tokens.slint");
const APP: &str = include_str!("../ui/app.slint");
const STARTUP: &str = include_str!("../ui/dialogs/startup_chooser.slint");
const EXPORT: &str = include_str!("../ui/dialogs/export_wav_dialog.slint");
const FIXTURE: &str = include_str!("../../yeban-ui-test-port/ui/fixture.slint");

/// 审计 A 项：device_rack ↔ lower_dock 的 16 组同名 id。
const RACK_DUPLICATES: [&str; 16] = [
    "macro-open-button",
    "track-routing-panel",
    "track-routing-count",
    "master-bus-label",
    "track-create-midi-button",
    "track-create-audio-button",
    "track-create-aux-button",
    "track-delete-button",
    "track-delete-reason",
    "send-count",
    "send-empty",
    "send-create-button",
    "send-create-reason",
    "sample-library-status",
    "sample-library-download-button",
    "send-strip",
];

/// 审计 B 项：只在 `.slint` 里活着的 7 个 id。
const LIVE_UNREGISTERED: [(&str, &str); 7] = [
    ("export-wav-format-flac", EXPORT),
    ("export-wav-format-mp3", EXPORT),
    ("export-wav-format-ogg", EXPORT),
    ("open-project-loading-overlay", APP),
    ("sfz-load-cancel", APP),
    ("startup-open-notice", STARTUP),
    ("timbre-menu", LOWER_DOCK),
];

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

fn accessible_id(id: &str) -> String {
    format!("accessible-id: \"{id}\"")
}

#[test]
fn device_rack_ids_carry_the_rack_suffix_and_stop_colliding_with_lower_dock() {
    for id in RACK_DUPLICATES {
        let suffixed = accessible_id(&format!("{id}-rack"));
        assert_eq!(
            occurrences(DEVICE_RACK, &suffixed),
            1,
            "device_rack.slint 必须恰好有一个 {suffixed}"
        );
        assert_eq!(
            occurrences(DEVICE_RACK, &accessible_id(id)),
            0,
            "device_rack.slint 不应再留着裸的 {}（会与 lower_dock 撞名）",
            accessible_id(id)
        );
        assert_eq!(
            occurrences(LOWER_DOCK, &accessible_id(id)),
            1,
            "lower_dock.slint 侧的活 id {id} 必须原样保留（不带后缀）"
        );
    }
}

#[test]
fn rack_suffixed_ids_are_registered_against_device_rack() {
    let registry = yeban_app::elements::ElementRegistry::demo();
    for id in RACK_DUPLICATES {
        let rack_id = format!("{id}-rack");
        let meta = registry
            .get(&rack_id)
            .unwrap_or_else(|| panic!("注册表缺 {rack_id}"));
        assert_eq!(
            meta.component, "console/device_rack.slint",
            "{rack_id} 必须登记到 console/device_rack.slint"
        );
    }
}

#[test]
fn live_ids_exist_once_in_slint_and_once_in_the_registry() {
    let registry = yeban_app::elements::ElementRegistry::demo();
    for (id, source) in LIVE_UNREGISTERED {
        assert_eq!(
            occurrences(source, &accessible_id(id)),
            1,
            "{id} 在 .slint 里必须恰好出现一次"
        );
        assert!(
            registry.contains(id),
            "活 id {id} 必须在 elements.rs 注册表里（否则控制树查不到它）"
        );
    }
}

#[test]
fn unused_components_are_gone_while_their_live_hosts_survive() {
    // 只钉**组件声明**的缺席：注释里提到被删组件的名字 (例如 tokens.slint 记录
    // font-serif 为何整族删除) 是合法留档，不该把守卫判红 (T-FIX-2019373 F2)。
    for (name, source) in [
        ("ToastBanner", MODALS),
        ("UiSerifText", TOKENS),
        ("PortFixture", FIXTURE),
    ] {
        assert_eq!(
            occurrences(source, &format!("export component {name} ")),
            0,
            "{name} 零引用零实例化，必须已删除（声明不得复活）"
        );
    }
    // 活宿主不得被顺手删掉：内联 toast 节点、两个 Rust 根组件。
    assert_eq!(occurrences(APP, &accessible_id("toast-banner")), 1);
    assert_eq!(
        occurrences(APP, "export component MainWindow inherits Window"),
        1
    );
    assert_eq!(
        occurrences(FIXTURE, "export component RootedFixture inherits Window"),
        1
    );
}
