//! T-FIX-570：OTCP 对话框四参数用户输入到不了宿主 —— 实例绑定改双向。
//!
//! ## 缺陷（ISS-MWX3JYJL-204FB2）
//!
//! `app.slint` 实例化 `OtcpDialog` 时，`job-id` / `key-root` / `scale` /
//! `mode` / `tuning-hz` 五个输入属性是**单向**绑定（`:`）；对话框里的字段
//! 只和对话框局部属性双向绑定，改动永远写不到根属性上。宿主提交读根属性
//! （`otcp_gui::wire_otcp_dialog` 的 `get_otcp_scale()` 等），于是永远拿到
//! 初始值（scale `""`），提交恒被参数校验以“scale 必须是音阶名”拒绝，
//! 对话框不可用。修复是把这五个实例绑定改成双向（`<=>`），输出绑定
//! （`clip-label` / `status` / `notes-rows`）不动。
//!
//! ## 被验证的链路
//!
//! | 环 | 位置 |
//! | :--- | :--- |
//! | 输入面 | `otcp_dialog.slint` 的 `Field`：`ImeAwareTextInput.text <=> root.text`，
//! | | 且 `accessible-value: self.text`（T-FIX-570 补，与编曲区改名输入同款口径，
//! | | 见 `arrangement.slint` 的 `arrangement-track-rename-input`） |
//! | 实例绑定 | `app.slint` 的 `OtcpDialog` 实例：五个输入属性 `<=> root.otcp-*` |
//! | 宿主 | `otcp_gui::wire_otcp_dialog`：提交读 `get_otcp_*` 根属性；
//! | | 校验顺序为 selected_audio_clip → key_root → scale → mode → tuning |
//! | 校验 | `otcp::validate_scale` / `validate_mode` / `validate_tuning_hz`，
//! | | 空 scale 报**原文**“`scale` 必须是音阶名（…）” |
//!
//! ## 口径
//!
//! 1. 判据都是**行为**判据：读根属性、读对话框状态、读字段无障碍值；没有
//!    只 grep `.slint` 文本冒充通过的判据。
//! 2. 输入通过 `ElementHandle::set_accessible_value` 写入字段（与
//!    T-FIX-195 的改名输入同一口径），不靠鼠标点位/键盘焦点——对话框字段
//!    的焦点路径与 IME 状态无关紧要，判据只看“值有没有到宿主”。
//! 3. 提交的“成功”在无 OpenTune 二进制的本机上走到 `otcpNotConfigured`
//!    （“未配置 OpenTune 二进制…”）即算通过校验——它证明 scale 已通过
//!    `validate_scale`；真正把任务跑起来需要外部二进制，留给 CI/手工。
//!    夹具 kick 是双声道，提交实际停在更早一级 `prepare_source_wav` 的
//!    单声道检查（“只接单声道片段”，`otcpStereoUnsupported`）——它同样在
//!    全部参数校验之后（校验 → resolve_clip → prepare_source_wav → 二进制
//!    检查），所以判据接受“提交成功”/“未配置 OpenTune 二进制”/“只接单声道
//!    片段”三种状态，只拒绝参数错误；这样在配了二进制或单声道源的机器上
//!    同样成立。
//! 4. 语义守恒：scale **不**造默认值（空仍报原文参数错误）；空 mode =
//!    snapNotes、空 tuning = 440（`otcp_gui::parse_mode` / `parse_tuning`）。

#![allow(unused)]
#[path = "../src/live_surface.rs"]
mod live;

use live::{LiveControlPlane, LiveWiringOptions, build_live_ui_with};
use slint::ComponentHandle as _;
use std::rc::Rc;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::inspect::find_by_accessible_id;
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_760_000_000_000;

/// 空 scale 时提交报的**原文**（`otcp_gui.rs` 的 `parse_scale` 空串分支）。
const SCALE_EMPTY_ERROR: &str = "`scale` 必须是音阶名（major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）";
/// 非法 scale 值时提交报的**原文**（`otcp::validate_scale`）。
const SCALE_BOGUS_ERROR: &str = "`scale` 非法：bogus（须为 major | minor | chromatic | harmonicMinor | dorian | mixolydian | pentatonicMajor | pentatonicMinor）";
/// 本机无 OpenTune 二进制时，校验通过后的提交走到这里（`otcpNotConfigured`）。
const NOT_CONFIGURED_MARK: &str = "未配置 OpenTune 二进制";
/// 校验通过后、写源 WAV 时的单声道检查（`otcpStereoUnsupported`，`otcp.rs`
/// 的 `prepare_source_wav`）：夹具 kick 是双声道，所以在本机上提交停在
/// 这一级——它同样在全部参数校验**之后**，是“越过校验”的有效证据。
const MONO_CHECK_MARK: &str = "只接单声道片段";

struct Harness {
    window: yeban_app::ui::MainWindow,
    _plane: LiveControlPlane,
    port: Rc<UndoPort>,
}

fn assemble() -> Harness {
    let project = filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<t-fix-570-otcp-dialog-param-binding>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    // 资产进 CAS 池：提交路径读源资产字节。没有 ⇒ “源资产不在会话 CAS 池里”，
    // 是比 scale 校验更晚一级的错误，会把判据②的分辨力毁掉。
    for (hash, bytes) in filled_project_assets() {
        let _ = port.insert_asset(hash, bytes);
    }
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    // `build_live_ui_with` 不装配产品进程的 `wire_otcp_dialog`；生产进程在
    // `main.rs` 里调的同一个接线函数，这里补上。
    yeban_app::otcp_gui::wire_otcp_dialog(&window, Some(Rc::clone(&port)));
    let plane = ui.into_control_plane(Permission::Interactive);
    Harness {
        window,
        _plane: plane,
        port,
    }
}

/// 夹具里第一个摆在轨上的音频片段 id（`selected_audio_clip` 的读点）。
fn first_placed_audio_clip_id(project: &yeban_model::YebanProjectV1) -> String {
    for (id, entry) in &project.clip_pool {
        if !matches!(entry.content, yeban_model::ClipContent::Audio { .. }) {
            continue;
        }
        let placed = project
            .tracks
            .values()
            .any(|track| track.clips.values().any(|p| p.clip_id == *id));
        if placed {
            return id.to_canonical_string();
        }
    }
    panic!("夹具必须含一个摆在轨上的音频片段");
}

/// 打开对话框（`OtcpDialog` 只在 `otcp-open` 时进入运行时控件树）。
fn open_dialog(harness: &Harness) {
    harness.window.set_otcp_open(true);
}

/// 通过无障碍树给对话框字段写值（与 T-FIX-195 改名输入同一口径）。
fn set_field(window: &yeban_app::ui::MainWindow, id: &str, value: &str) {
    let handle =
        find_by_accessible_id(window, id).unwrap_or_else(|| panic!("{id} 必须进入运行时控件树"));
    handle.set_accessible_value(value);
}

/// 读对话框字段当前值（要求字段声明 `accessible-value`）。
fn field_value(window: &yeban_app::ui::MainWindow, id: &str) -> String {
    let handle =
        find_by_accessible_id(window, id).unwrap_or_else(|| panic!("{id} 必须进入运行时控件树"));
    handle
        .accessible_value()
        .map(|value| value.to_string())
        .unwrap_or_else(|| panic!("{id} 必须声明 accessible-value"))
}

/// 选定音频片段并填好参数，返回提交后的对话框状态文本。
fn submit_with(harness: &Harness, scale: &str) -> String {
    let project = filled_project();
    harness
        .window
        .set_selected_clip_ulid(first_placed_audio_clip_id(&project).into());
    set_field(&harness.window, "otcp-scale-input", scale);
    harness.window.invoke_otcp_submit();
    harness.window.get_otcp_status().to_string()
}

/// 判据①（T-FIX-570）：对话框里填的值写回根属性。
#[test]
fn typed_values_write_back_to_root_properties() {
    let harness = assemble();
    open_dialog(&harness);
    set_field(&harness.window, "otcp-job-id-input", "job-7");
    set_field(&harness.window, "otcp-key-root-input", "2");
    set_field(&harness.window, "otcp-scale-input", "major");
    set_field(&harness.window, "otcp-mode-input", "dorian");
    set_field(&harness.window, "otcp-tuning-hz-input", "432");
    assert_eq!(
        harness.window.get_otcp_job_id().as_str(),
        "job-7",
        "job-id 必须写回根属性"
    );
    assert_eq!(
        harness.window.get_otcp_key_root().as_str(),
        "2",
        "key-root 必须写回根属性"
    );
    assert_eq!(
        harness.window.get_otcp_scale().as_str(),
        "major",
        "scale 必须写回根属性"
    );
    assert_eq!(
        harness.window.get_otcp_mode().as_str(),
        "dorian",
        "mode 必须写回根属性"
    );
    assert_eq!(
        harness.window.get_otcp_tuning_hz().as_str(),
        "432",
        "tuning-hz 必须写回根属性"
    );
}

/// 判据②（T-FIX-570）：填了合法 scale 再提交，宿主读到的就是用户值——
/// 不再恒因 scale 空被拒；空 mode / 空 tuning 走既定语义（snapNotes / 440），
/// 不在校验处报错。
#[test]
fn submit_reads_typed_values_not_initial_values() {
    let harness = assemble();
    open_dialog(&harness);
    set_field(&harness.window, "otcp-key-root-input", "2");
    // mode / tuning 留空：口径④的既定语义（snapNotes / 440）必须不挡提交。
    let status = submit_with(&harness, "major");
    assert!(
        !status.contains("scale"),
        "填了 major 再提交，状态里不能再有 scale 参数错误；实际状态：{status}"
    );
    assert!(
        status.starts_with("提交成功")
            || status.contains(NOT_CONFIGURED_MARK)
            || status.contains(MONO_CHECK_MARK),
        "提交必须越过 scale 校验（成功、走到二进制检查或走到单声道检查）；实际状态：{status}"
    );
}

/// 判据③（T-FIX-570）：非法 scale 值仍报**原文**参数错误。
#[test]
fn wrong_scale_still_reports_the_original_error() {
    let harness = assemble();
    open_dialog(&harness);
    let status = submit_with(&harness, "bogus");
    assert_eq!(
        status, SCALE_BOGUS_ERROR,
        "非法 scale 必须报 validate_scale 的原文，不是别的文案"
    );
}

/// 判据④（T-FIX-570）：scale 不造默认值——留空仍报**原文**参数错误。
#[test]
fn empty_scale_still_reports_the_original_error() {
    let harness = assemble();
    open_dialog(&harness);
    let status = submit_with(&harness, "");
    assert_eq!(
        status, SCALE_EMPTY_ERROR,
        "空 scale 必须报 parse_scale 的原文参数错误"
    );
}

/// 判据⑤（T-FIX-570）：关闭再重开，对话框回显上次的根属性值，不重置回初始值。
#[test]
fn reopening_echoes_the_last_root_values() {
    let harness = assemble();
    open_dialog(&harness);
    set_field(&harness.window, "otcp-scale-input", "minor");
    set_field(&harness.window, "otcp-key-root-input", "5");
    assert_eq!(
        harness.window.get_otcp_scale().as_str(),
        "minor",
        "关闭前根属性必须已是用户值"
    );
    harness.window.set_otcp_open(false);
    harness.window.set_otcp_open(true);
    assert_eq!(
        field_value(&harness.window, "otcp-scale-input"),
        "minor",
        "重开后 scale 字段必须回显上次值，而不是空串"
    );
    assert_eq!(
        field_value(&harness.window, "otcp-key-root-input"),
        "5",
        "重开后 key-root 字段必须回显上次值，而不是 \"0\""
    );
    assert_eq!(
        harness.window.get_otcp_scale().as_str(),
        "minor",
        "重开后根属性必须仍是上次值"
    );
}
