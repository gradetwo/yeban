//! **音频设置面板**（`ui/dialogs/audio_settings_dialog.slint`，T-FIX-71）—— 声明面对账判据。
//!
//! ## 本文件要证的句子
//!
//! 「设置 → 音频」这条线是**接通的**，不是画了一张图：
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（控件与注册表一致） | 面板 20 个静态语义 ID 全部在 `.slint` 里以声明的角色出现，且全部登记进元素注册表、类型一致、来源文件一致 |
//! | ②（回调链完整） | 面板 8 条回调在组件里声明、在 `app.slint` 的实例化处接上 `MainWindow` 的同名回调、`MainWindow` 声明了它们、宿主 `wire_audio_settings` 注册了全部 `on_*` 落点 |
//! | ③（入口真的存在） | 「设置」菜单有「音频...」项 → 命令 `open-audio-settings` → 宿主命令分发表有该臂 → `invoke_open_audio_settings`；`main.rs` 真的调用了 `wire_audio_settings` |
//! | ④（焦点闭环七格） | 面板有 `focused-control` 推导（七格）、`focus-control` 表覆盖 0..=6、trap 里 `Tab` 轮转与 `Esc` 关闭都在 |
//! | ⑤（持久化键） | 设置文件读写两侧都认 `audio_output_device` / `audio_input_device` / `audio_buffer_size` / `audio_sample_rate` 四个键（往返语义由 `settings.rs` 的单测钉住，这里钉"两边都在"） |
//! | ⑥（缓冲大小控件，T-FIX-2005100） | 选择器在面板里声明、回调链四环都在、宿主供数与重开腿都在、名义值标注原样保留（不冒充实测延迟） |
//! | ⑦（采样率控件，T-FIX-2005424） | 选择器在面板里声明、回调链四环都在、宿主供数（读数/提示/选项）与重开腿都在、引擎按设备能力供选项 |
//! | ⑧（输出改选全量刷新面板，T-FIX-2012547） | 输出改选成功/回滚/无工程三分支都全量刷新面板（采样率只读行立即跟上活设备），不再只刷状态行 |
//!
//! ## 为什么不开窗
//!
//! 本文件走**声明面对账**（与 `export_dialog_button_focus.rs` 的出处纪律
//! 那条同款）：证的是"声明、注册、接线三份东西互相一致"。面板打开后的
//! 运行时行为（枚举供数、改选重开、电平跳动）需要真声卡环境才有意义，
//! 无声卡 CI 上只能验到"响亮失败"那一半 —— 那一半已由引擎侧判据
//! （`device::tests::open_output_named_with_an_absent_device_*` 等）与
//! 宿主纯函数判据（`audio_device_choices` / `audio_device_status_line`）
//! 钉住。本文件不重复它们。

use std::path::PathBuf;

use yeban_app::elements::{ElementKind, ElementRegistry};

fn source(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读 {} 失败: {error}", path.display()))
}

const DIALOG_IDS: [(&str, ElementKind); 20] = [
    ("audio-settings-dialog", ElementKind::Region),
    ("audio-settings-panel", ElementKind::Region),
    ("audio-output-selector", ElementKind::Combobox),
    ("audio-input-selector", ElementKind::Combobox),
    ("audio-buffer-size-label", ElementKind::Text),
    ("audio-buffer-size-selector", ElementKind::Combobox),
    ("audio-sample-rate-label", ElementKind::Text),
    ("audio-sample-rate-selector", ElementKind::Combobox),
    ("audio-sample-rate-text", ElementKind::Text),
    ("audio-sample-rate-notice", ElementKind::Text),
    ("audio-sample-rate-unsupported", ElementKind::Text),
    ("audio-device-status", ElementKind::Text),
    ("audio-input-level-text", ElementKind::Text),
    ("audio-input-level-label", ElementKind::Text),
    ("audio-input-latency-label", ElementKind::Text),
    ("audio-input-latency-field", ElementKind::TextInput),
    ("audio-settings-explainer", ElementKind::Text),
    ("audio-test-tone-button", ElementKind::Button),
    ("audio-refresh-devices-button", ElementKind::Button),
    ("audio-settings-close-button", ElementKind::Button),
];

/// ① 控件与注册表一致：ID 在 .slint 里出现、注册表里有、类型与来源对得上。
#[test]
fn dialog_ids_are_declared_and_registered_with_matching_kinds() {
    let dialog = source("ui/dialogs/audio_settings_dialog.slint");
    let registry = ElementRegistry::demo();
    for (id, kind) in DIALOG_IDS {
        assert!(
            dialog.contains(&format!("accessible-id: \"{id}\"")),
            ".slint 里必须声明 accessible-id {id}"
        );
        let meta = registry
            .get(id)
            .unwrap_or_else(|| panic!("元素注册表必须登记 {id}"));
        assert_eq!(meta.kind, kind, "{id} 的注册类型必须与声明一致");
        assert_eq!(
            meta.component, "dialogs/audio_settings_dialog.slint",
            "{id} 的注册来源必须是音频设置面板文件"
        );
    }
}

/// ② 回调链完整：组件声明 → 实例化接线 → MainWindow 声明 → 宿主落点，四处都在。
#[test]
fn panel_callbacks_are_wired_end_to_end() {
    let dialog = source("ui/dialogs/audio_settings_dialog.slint");
    let app = source("ui/app.slint");
    let host = source("src/host.rs");
    // (组件回调名, MainWindow 回调名, 宿主注册名)
    let callbacks = [
        ("close", "close-audio-settings", "on_close_audio_settings"),
        (
            "output-picked",
            "audio-output-picked",
            "on_audio_output_picked",
        ),
        (
            "input-picked",
            "audio-input-picked",
            "on_audio_input_picked",
        ),
        (
            "refresh-devices",
            "audio-refresh-devices",
            "on_audio_refresh_devices",
        ),
        (
            "play-test-tone",
            "audio-play-test-tone",
            "on_audio_play_test_tone",
        ),
        (
            "input-latency-edited",
            "audio-input-latency-edited",
            "on_audio_input_latency_edited",
        ),
        (
            "buffer-size-picked",
            "audio-buffer-size-picked",
            "on_audio_buffer_size_picked",
        ),
        (
            "sample-rate-picked",
            "audio-sample-rate-picked",
            "on_audio_sample_rate_picked",
        ),
    ];
    for (component_side, window_side, host_side) in callbacks {
        assert!(
            dialog.contains(&format!("callback {component_side}")),
            "面板组件必须声明 callback {component_side}"
        );
        assert!(
            app.contains(&format!("callback {window_side}")),
            "MainWindow 必须声明 callback {window_side}"
        );
        // 实例化接线有两种 Slint 语法：无参写 `name => { ... }`，带参写
        // `name(i|text) => { ... }`（具名参数）—— 两种都算接上。
        assert!(
            app.contains(&format!("{component_side} =>"))
                || app.contains(&format!("{component_side}(i) =>"))
                || app.contains(&format!("{component_side}(text) =>")),
            "app.slint 实例化处必须接上 {component_side}"
        );
        assert!(
            host.contains(&format!("ui.{host_side}(")),
            "宿主 wire_audio_settings 必须注册 {host_side}"
        );
    }
    // 打开回调同款（它不在面板组件里，入口在菜单/命令）。
    assert!(app.contains("callback open-audio-settings()"));
    assert!(host.contains("ui.on_open_audio_settings("));
    // 供数属性在 MainWindow 与实例化处都在。
    for property in [
        "audio-settings-open",
        "audio-output-device-labels",
        "audio-input-device-labels",
        "audio-buffer-size-labels",
        "audio-buffer-size-index",
        "audio-sample-rate-labels",
        "audio-sample-rate-index",
        "audio-sample-rate-text",
        "audio-sample-rate-notice",
        "audio-sample-rate-unsupported",
        "audio-device-status",
        "audio-input-level",
    ] {
        assert!(app.contains(property), "MainWindow 必须声明 {property}");
    }
    // T-FIX-131：`if` 门控改为 `visible:` 门控（`if` 内声明的 id 在组件作用域不可见，
    // `focus-audio-settings-dialog` 无法引用）。意图不变：默认关着 ⇒ 不可见 ⇒
    // 不入运行树、不画像素 ⇒ 默认帧不变（行为由 `tests/modal_focus_entry.rs`
    // 的入口/关闭断言与默认帧判据钉住，这里只钉接线语法）。
    assert!(
        app.contains("visible: root.audio-settings-open;"),
        "面板必须只在 audio-settings-open 时可见（默认关着 ⇒ 默认帧不变）"
    );
}

/// ③ 入口真的存在：菜单项 → 命令 → 分发表 → 回调，四环都在。
#[test]
fn the_settings_menu_entry_reaches_the_panel() {
    let app = source("ui/app.slint");
    let host = source("src/host.rs");
    let main = source("src/main.rs");
    assert!(
        app.contains("command-execute(\"open-audio-settings\")"),
        "「设置」菜单必须有走 open-audio-settings 命令的「音频...」项"
    );
    assert!(
        host.contains("\"open-audio-settings\" => ui.invoke_open_audio_settings()"),
        "宿主命令分发表必须有 open-audio-settings 臂"
    );
    assert!(
        main.contains("host::wire_audio_settings("),
        "main.rs 必须真的调用 wire_audio_settings（⛔ 不是只有声明）"
    );
}

/// ④ 焦点闭环七格：推导、序号表、trap 轮转与 Esc 都在面板文件里。
#[test]
fn the_dialog_has_a_seven_cell_focus_loop() {
    let dialog = source("ui/dialogs/audio_settings_dialog.slint");
    for focus_id in [
        "audio-output-selector-focus",
        "audio-input-selector-focus",
        "audio-buffer-size-selector-focus",
        "audio-sample-rate-selector-focus",
        "audio-test-tone-focus",
        "audio-refresh-focus",
        "audio-settings-close-focus",
    ] {
        assert!(
            dialog.contains(&format!("{focus_id} := FocusScope")),
            "七格各自必须有取焦身份 {focus_id}"
        );
    }
    assert!(dialog.contains("out property <int> focused-control"));
    assert!(dialog.contains("public function focus-control(index: int)"));
    for cell in 0..=6 {
        assert!(
            dialog.contains(&format!("root.focus-control({cell})")),
            "轮转必须能到达第 {cell} 格"
        );
    }
    assert!(
        dialog.contains("audio-trap := FocusScope"),
        "模态必须有焦点陷阱（D-UI-19 口径）"
    );
    assert!(
        dialog.contains("root.close();"),
        "Esc / ✕ 必须走既有 close 回调"
    );
}

/// ⑤ 持久化键：settings.rs 的读、写两侧都认四个音频键。
#[test]
fn settings_persist_both_audio_device_keys() {
    let settings = source("src/settings.rs");
    for key in [
        "audio_output_device",
        "audio_input_device",
        "audio_buffer_size",
        "audio_sample_rate",
    ] {
        assert!(
            settings.matches(key).count() >= 4,
            "{key} 必须在 Settings 字段/解析/写盘/存取函数多处出现（实际 {} 处）",
            settings.matches(key).count()
        );
    }
    assert!(
        settings.contains("pub fn save_audio_devices("),
        "必须有 save_audio_devices 存取函数（面板写回的唯一落点）"
    );
    assert!(
        settings.contains("pub fn save_audio_buffer_size("),
        "必须有 save_audio_buffer_size 存取函数（缓冲档位写回的唯一落点）"
    );
    assert!(
        settings.contains("pub fn save_audio_sample_rate("),
        "必须有 save_audio_sample_rate 存取函数（采样率覆盖写回的唯一落点）"
    );
}

/// ⑥ 缓冲大小控件（T-FIX-2005100）：选择器声明、宿主供数与重开腿、名义值标注保留。
#[test]
fn buffer_size_control_is_declared_wired_and_keeps_the_nominal_label() {
    let dialog = source("ui/dialogs/audio_settings_dialog.slint");
    let host = source("src/host.rs");
    // 选择器本体：标签 + 控件 + 档位表/下标属性 + 当前值只读属性 + 清单展开位。
    assert!(
        dialog.contains("in-out property <[string]> buffer-labels"),
        "面板必须声明 buffer-labels 档位表属性"
    );
    assert!(
        dialog.contains("in-out property <int> buffer-index"),
        "面板必须声明 buffer-index 当前档位属性"
    );
    assert!(
        dialog.contains("out property <string> buffer-current"),
        "面板必须有 buffer-current 只读当前值（越界下标不 panic）"
    );
    assert!(
        dialog.contains("root.expanded == 3"),
        "缓冲清单必须是展开位 3（输出 1 / 输入 2 / 缓冲 3）"
    );
    // 宿主供数与重开腿：档位表、已存档位修正、面板刷新写三处属性。
    assert!(
        host.contains("pub fn audio_buffer_size_labels()"),
        "宿主必须有 audio_buffer_size_labels 供数函数"
    );
    assert!(
        host.contains("pub fn apply_stored_buffer_size("),
        "宿主必须有 apply_stored_buffer_size（三处开设备腿共用）"
    );
    assert!(
        host.contains("ui.set_audio_buffer_size_labels("),
        "面板刷新必须写 buffer-labels"
    );
    assert!(
        host.contains("ui.set_audio_buffer_size_index("),
        "面板刷新必须写 buffer-index"
    );
    assert!(
        host.contains("ui.set_buffer_samples(effective_buffer as i32)"),
        "面板刷新必须把有效档位同步到走带栏读数"
    );
    // 名义值标注原样保留：状态行拼装仍写明「名义值」，面板头注仍说清它不是实测。
    assert!(
        host.contains("（约 {ms:.1} ms，名义值）"),
        "状态行必须保留「名义值」措辞（⛔ 不冒充实测延迟）"
    );
    assert!(dialog.contains("名义值"), "面板头注必须保留名义值说明");
}

/// ⑦ 采样率控件（T-FIX-2005424）：选择器声明、宿主供数（读数/提示/选项）与重开腿、引擎按设备能力供选项。
#[test]
fn sample_rate_control_is_declared_wired_and_supplied_by_device_capability() {
    let dialog = source("ui/dialogs/audio_settings_dialog.slint");
    let app = source("ui/app.slint");
    let host = source("src/host.rs");
    let device = source("../yeban-engine/src/device.rs");
    // 选择器本体：标签 + 控件 + 选项表/下标属性 + 当前值只读属性 + 清单展开位。
    assert!(
        dialog.contains("in-out property <[string]> sample-rate-labels"),
        "面板必须声明 sample-rate-labels 选项表属性"
    );
    assert!(
        dialog.contains("in-out property <int> sample-rate-index"),
        "面板必须声明 sample-rate-index 当前选项属性"
    );
    assert!(
        dialog.contains("in property <string> sample-rate-text"),
        "面板必须声明 sample-rate-text 读数属性"
    );
    assert!(
        dialog.contains("in property <string> sample-rate-notice"),
        "面板必须声明 sample-rate-notice 不一致提示属性"
    );
    assert!(
        dialog.contains("in property <string> sample-rate-unsupported"),
        "面板必须声明 sample-rate-unsupported 不支持切换文案属性"
    );
    assert!(
        dialog.contains("out property <string> sample-rate-current"),
        "面板必须有 sample-rate-current 只读当前值（越界下标不 panic）"
    );
    assert!(
        dialog.contains("root.expanded == 4"),
        "采样率清单必须是展开位 4（输出 1 / 输入 2 / 缓冲 3 / 采样率 4）"
    );
    // 实例化接线：MainWindow 声明 + 实例化处接上。
    assert!(
        app.contains("callback audio-sample-rate-picked(int)"),
        "MainWindow 必须声明 audio-sample-rate-picked"
    );
    assert!(
        app.contains("sample-rate-picked(i) =>"),
        "app.slint 实例化处必须接上 sample-rate-picked"
    );
    // 宿主供数与重开腿：选项表、读数、提示、不支持文案、已存覆盖修正、面板刷新写五处属性。
    assert!(
        host.contains("pub fn audio_sample_rate_labels("),
        "宿主必须有 audio_sample_rate_labels 供数函数"
    );
    assert!(
        host.contains("pub fn audio_sample_rate_index("),
        "宿主必须有 audio_sample_rate_index 下标换算函数"
    );
    assert!(
        host.contains("pub fn audio_sample_rate_text("),
        "宿主必须有 audio_sample_rate_text 读数函数"
    );
    assert!(
        host.contains("pub fn audio_sample_rate_notice("),
        "宿主必须有 audio_sample_rate_notice 不一致提示函数"
    );
    assert!(
        host.contains("pub fn audio_sample_rate_unsupported_text("),
        "宿主必须有 audio_sample_rate_unsupported_text 不支持切换文案函数"
    );
    assert!(
        host.contains("pub fn apply_stored_sample_rate("),
        "宿主必须有 apply_stored_sample_rate（四处开设备腿共用）"
    );
    assert!(
        host.contains("ui.set_audio_sample_rate_labels("),
        "面板刷新必须写 sample-rate-labels"
    );
    assert!(
        host.contains("ui.set_audio_sample_rate_index("),
        "面板刷新必须写 sample-rate-index"
    );
    assert!(
        host.contains("ui.set_audio_sample_rate_text("),
        "面板刷新必须写 sample-rate-text"
    );
    assert!(
        host.contains("ui.set_audio_sample_rate_notice("),
        "面板刷新必须写 sample-rate-notice"
    );
    assert!(
        host.contains("ui.set_audio_sample_rate_unsupported("),
        "面板刷新必须写 sample-rate-unsupported"
    );
    // 引擎按设备能力供选项：纯函数筛标准率 + 后端线程上查当前设备。
    assert!(
        device.contains("pub fn supported_sample_rates("),
        "引擎必须有 supported_sample_rates 纯函数（筛标准率）"
    );
    assert!(
        device.contains("pub fn output_device_supported_sample_rates("),
        "引擎必须有 output_device_supported_sample_rates（后端线程上查当前设备）"
    );
}

/// ⑧ 输出改选全量刷新面板（T-FIX-2012547）：成功/回滚/无工程三分支都调用
/// `refresh_audio_panel`（采样率只读行由它写入），不再只刷状态行；回滚分支
/// 必须先刷新面板再写失败文案（面板刷新末尾会重写状态行），且保留
/// T-FIX-2006221 的回滚下标反查与失败文案。
#[test]
fn output_picked_refreshes_the_whole_panel_in_all_three_branches() {
    let host = source("src/host.rs");
    let marker = "ui.on_audio_output_picked(move |index| {";
    let start = host
        .find(marker)
        .expect("宿主必须注册 on_audio_output_picked");
    let rest = &host[start..];
    let end = rest
        .find("\n        });\n")
        .expect("on_audio_output_picked 处理器必须以 8 格缩进的 }); 收尾");
    let handler = &rest[..end];
    let ok = handler.find("Ok(_) => {").expect("成功分支必须存在");
    let err = handler.find("Err(error) => {").expect("回滚分支必须存在");
    let none = handler.find("None => {").expect("无工程分支必须存在");
    let ok_arm = &handler[ok..err];
    let err_arm = &handler[err..none];
    let none_arm = &handler[none..];
    let refresh = "refresh_audio_panel(&ui, &production, &state, &port)";
    assert!(
        ok_arm.contains(refresh),
        "成功分支必须全量刷新面板（采样率行才立即跟上新设备）"
    );
    assert!(
        !ok_arm.contains("refresh_audio_status_line"),
        "成功分支不许只刷状态行（旧实现采样率行滞后）"
    );
    assert!(err_arm.contains(refresh), "回滚分支必须全量刷新面板");
    assert!(
        err_arm.find(refresh) < err_arm.find("set_audio_device_status(text"),
        "回滚分支必须先刷新面板再写失败文案（刷新末尾会重写状态行）"
    );
    assert!(
        err_arm.contains("audio_output_index_for_device(")
            && err_arm.contains("ui.set_audio_output_device_index(rollback_index)"),
        "回滚分支必须保留 T-FIX-2006221 的回滚下标反查"
    );
    assert!(
        err_arm.contains("set_audio_device_status(text.clone().into())"),
        "回滚分支必须保留失败文案"
    );
    assert!(none_arm.contains(refresh), "无工程分支必须全量刷新面板");
    assert!(
        !none_arm.contains("refresh_audio_status_line"),
        "无工程分支不许只刷状态行"
    );
    assert_eq!(
        handler.matches("refresh_audio_panel(").count(),
        3,
        "处理器内 refresh_audio_panel 必须恰好出现 3 次（三分支各一）"
    );
}
