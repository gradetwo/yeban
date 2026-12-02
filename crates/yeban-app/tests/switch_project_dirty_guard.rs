//! T-FIX-284 判据：新建工程 / 从模板新建前的「未保存改动」保护（数据丢失级）。
//!
//! 前提核查结论（2026-12-02，base `79550b3`）：
//! * 空白「新建工程」入口**已由 T-FIX-927** 用同一套 `new-project-confirm-open`
//!   三选框保护：脏 ⇒ 保存 / 放弃并新建 / 取消，不再是静默丢弃；本单不重放那套。
//! * `on_new_from_template` 仍直接扫描并打开模板选择器，脏时选中模板会经
//!   `open_runtime` 整体替换工程与撤销栈 —— 原问题在本入口仍成立。
//!
//! 因此本单只补模板入口：复用 T-FIX-927 的同一 `UndoPort` 脏判据与同一套
//! `ConfirmDialogButton` 三选骨架，新增 `new-from-template-confirm-open`。
//!
//! 判据：
//! 1. 源码接线：入口判脏、脏时只开模板三选框，扫描/开选择器本体只有一份；
//! 2. Slint：属性 + 三 callback + overlay 三按钮 + Esc = 取消；
//! 3. 活行为：干净直接开选择器；脏弹框不换工程；取消不开选择器；丢弃才开；
//!    保存成功后开选择器且保存点前移；空白新建仍由 T-FIX-927 三选框拦住。
//!
//! ⚠ 活行为只有一个 `#[test]`：`slint::platform::set_platform` 是线程局部的，
//! 同一测试二进制只能成功装一次（与 `new_project_dirty_guard_live.rs` 同款纪律）。

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

#[path = "common/mod.rs"]
mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use common::ScriptedPicker;
use live::{LiveWiringOptions, build_live_ui_with};
use yeban_app::bridge::NewTrackKind;
use yeban_app::host;
use yeban_app::templates::TemplateRoots;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_ui_test_port::port::Permission;

const HOST: &str = include_str!("../src/host.rs");
const APP: &str = include_str!("../ui/app.slint");

fn head_slice(s: &str, limit: usize) -> &str {
    let mut end = s.len().min(limit);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// ① 模板入口接线：判脏 ⇒ 弹模板三选框；扫描/开选择器本体只有一份。
#[test]
fn template_entry_interposes_the_dirty_gate() {
    let entry = HOST
        .split_once("ui.on_new_from_template(move || {")
        .expect("缺 on_new_from_template 回调")
        .1;
    let entry = head_slice(
        entry,
        entry
            .find("proceed();")
            .expect("模板入口必须调用共享 proceed")
            + "proceed();".len(),
    );
    assert!(
        entry.contains("crate::dirty_guard::current_is_dirty(port.display().head)"),
        "模板入口未判脏：仍能一键丢掉未保存改动"
    );
    assert!(
        entry.contains("set_new_from_template_confirm_open(true)"),
        "脏时未弹模板三选框"
    );
    assert!(
        entry.contains("return;"),
        "脏时必须在弹框后返回，不能继续开选择器"
    );
    assert_eq!(
        HOST.matches("crate::templates::list_templates(&roots_open)")
            .count(),
        1,
        "扫描模板清单必须只有一份实现（入口与三选腿共用 proceed）"
    );

    // 三个出口都复用既有保存入口 / 同一个 proceed，不造第二条换工程路径。
    assert!(
        HOST.contains("ui.on_new_from_template_save_and_continue(move ||"),
        "缺保存并继续 callback"
    );
    let save = HOST
        .split_once("ui.on_new_from_template_save_and_continue(move ||")
        .expect("缺保存 callback")
        .1;
    let save = head_slice(
        save,
        save.find("ui.on_new_from_template_discard_and_continue")
            .unwrap_or(save.len()),
    );
    assert!(
        save.contains("ui.invoke_save_project()"),
        "保存腿未走既有保存入口"
    );
    assert!(
        save.contains("get_save_succeeded()"),
        "保存腿未读真实保存结果（会假装成功）"
    );
    assert!(save.contains("proceed()"), "保存成功后未继续开选择器");
    assert!(
        HOST.contains("ui.on_new_from_template_discard_and_continue(move ||"),
        "缺直接继续 callback"
    );
    assert!(
        HOST.contains("ui.on_new_from_template_cancel(move ||"),
        "缺取消 callback"
    );

    // T-FIX-927 的空白新建保护仍在（本单不重放、不拆掉）。
    assert!(
        HOST.contains("ui.set_new_project_confirm_open(true)"),
        "T-FIX-927 的新建三选框被误删"
    );
    assert!(
        HOST.contains("ui.on_new_project_save_and_continue(move ||"),
        "T-FIX-927 的新建保存腿被误删"
    );
}

/// ② Slint 侧：属性 + 三 callback + overlay 三按钮 + Esc = 取消。
#[test]
fn slint_has_template_confirm_triple_choice() {
    assert!(
        APP.contains("in-out property <bool> new-from-template-confirm-open"),
        "缺 new-from-template-confirm-open 属性"
    );
    assert!(
        APP.contains("callback new-from-template-save-and-continue()"),
        "缺保存并继续 callback"
    );
    assert!(
        APP.contains("callback new-from-template-discard-and-continue()"),
        "缺直接继续 callback"
    );
    assert!(
        APP.contains("callback new-from-template-cancel()"),
        "缺取消 callback"
    );
    assert!(
        APP.contains("root.new-from-template-save-and-continue()"),
        "overlay 无保存并继续按钮"
    );
    assert!(
        APP.contains("root.new-from-template-discard-and-continue()"),
        "overlay 无直接继续按钮"
    );
    assert!(
        APP.contains("root.new-from-template-cancel()"),
        "overlay 无取消按钮"
    );
    assert!(
        APP.contains("@tr(\"直接继续（放弃改动）\")"),
        "直接继续文案未走 @tr"
    );
    let esc = APP
        .split_once("root.new-from-template-confirm-open")
        .expect("缺模板三选框的 Esc 处理")
        .1;
    assert!(
        esc.contains("root.new-from-template-cancel()"),
        "Esc 未取消模板三选"
    );
}

/// 只记录“被要求打开哪个路径”的假 runtime（不真换工程）。
struct RecordingRuntime {
    opened: RefCell<Vec<PathBuf>>,
}

impl host::OpenProjectRuntime for RecordingRuntime {
    fn open_runtime(&self, _ui: &MainWindow, path: &std::path::Path) -> Result<(), String> {
        self.opened.borrow_mut().push(path.to_path_buf());
        Ok(())
    }

    fn open_archive(
        &self,
        _ui: &MainWindow,
        _label: &str,
        _archive: yeban_model::container::ProjectArchive,
        _project_dir: Option<&std::path::Path>,
        _source_path: Option<&std::path::Path>,
    ) -> Result<(), String> {
        Ok(())
    }
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-switch-project-guard-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const NOW_MS: u64 = 1_760_000_000_000;

/// ③ 活行为：干净直通；脏弹框、取消不动、丢弃才开选择器、保存后继续；
/// 空白新建仍由 T-FIX-927 三选框拦住。
#[test]
fn template_dirty_entry_does_not_replace_the_project() {
    let scratch = Scratch::new();
    let factory = scratch.dir.join("factory-templates");
    let user = scratch.dir.join("user-templates");
    std::fs::create_dir_all(&factory).expect("建工厂模板根");
    std::fs::create_dir_all(&user).expect("建用户模板根");
    let save_path = scratch.dir.join("current.yeban");

    let project = yeban_model::samples::filled_project();
    let port = Rc::new(UndoPort::new(
        UndoSession::open("<t-fix-284>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let ui = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 端口");
    let window = slint::ComponentHandle::clone_strong(ui.ui());
    let _ui = ui;

    // 产品同款装配：退出保护（保存点初值）→ 保存 → 新建 → 模板。
    host::wire_quit_guard(&window, &port);
    let save_picker = ScriptedPicker::cancelling();
    host::wire_save(
        &window,
        host::SaveStatus {
            target: Some(save_path.clone()),
            project: host::shared_project_for_session(&port, &project),
        },
        Some(Rc::clone(&port)),
        save_picker.clone(),
        None,
    );
    host::wire_new_project(
        &window,
        ScriptedPicker::cancelling(),
        Rc::new(RecordingRuntime {
            opened: RefCell::new(Vec::new()),
        }),
        Some(&port),
    );
    let runtime = Rc::new(RecordingRuntime {
        opened: RefCell::new(Vec::new()),
    });
    host::wire_project_templates(
        &window,
        Some(Rc::clone(&port)),
        runtime.clone(),
        TemplateRoots {
            factory: factory.clone(),
            user: user.clone(),
        },
    );

    let is_dirty = || {
        // 与宿主同一口径：判定前现读当前指纹（T-FIX-736）。
        yeban_app::dirty_guard::set_current_fingerprint(port.fingerprint());
        yeban_app::dirty_guard::current_is_dirty(port.display().head)
    };
    let opened = || runtime.opened.borrow().len();
    let template_dialog = || window.get_new_from_template_confirm_open();

    // ---- a. 干净：不弹框，直接开选择器 ----
    window.invoke_new_from_template();
    assert!(!template_dialog(), "干净从模板新建不许弹三选框");
    assert!(
        window.get_template_chooser_open(),
        "干净从模板新建必须开选择器"
    );
    window.set_template_chooser_open(false);

    // ---- b. 脏起来：提交一轨（保存点不动 ⇒ 脏） ----
    let create = yeban_app::bridge::track_create_ops(
        &port.try_project().expect("工程存在"),
        NewTrackKind::Midi,
    )
    .expect("可建 MIDI 轨");
    port.commit_ops(NOW_MS, "test: dirty", create)
        .expect("脏提交必须成功");
    let dirty_head = port.display().head;
    assert!(is_dirty(), "提交后必须是脏的");

    // ---- c. 脏从模板新建：弹框、不收模板、不换工程 ----
    window.invoke_new_from_template();
    assert!(template_dialog(), "脏从模板新建必须弹模板三选框");
    assert!(
        !window.get_template_chooser_open(),
        "弹框时不许开模板选择器"
    );
    assert_eq!(opened(), 0, "弹框时不许换工程");

    // ---- d. 取消：关框、不开选择器、不换工程、头指针一位不动 ----
    window.invoke_new_from_template_cancel();
    assert!(!template_dialog(), "取消必须关框");
    assert!(!window.get_template_chooser_open(), "取消后不许开选择器");
    assert_eq!(opened(), 0, "取消不许换工程");
    assert_eq!(port.display().head, dirty_head, "取消后头指针必须一位不动");
    assert!(is_dirty(), "取消后仍是脏的");

    // ---- e. 直接继续：关框、开选择器（真正换工程仍在选中模板那一刻） ----
    window.invoke_new_from_template();
    assert!(template_dialog(), "脏从模板新建第二次仍必须弹框");
    window.invoke_new_from_template_discard_and_continue();
    assert!(!template_dialog(), "丢弃必须关框");
    assert!(
        window.get_template_chooser_open(),
        "丢弃后必须继续开模板选择器"
    );
    window.set_template_chooser_open(false);
    assert!(is_dirty(), "丢弃不保存 ⇒ 仍是脏的");

    // ---- f. 保存并继续：失败留在框里；成功才落盘、关框、开选择器、变干净 ----
    window.invoke_new_from_template();
    assert!(template_dialog(), "脏从模板新建第三次仍必须弹框");

    // f1. 先制造一次真实写失败（目标是个目录）⇒ 不许关框、不许开选择器。
    std::fs::create_dir(&save_path).expect("占位目录必须建成");
    window.invoke_new_from_template_save_and_continue();
    assert!(template_dialog(), "保存失败必须留在框里（⛔ 不许假装成功）");
    assert!(!window.get_template_chooser_open(), "保存失败不许开选择器");
    assert!(
        window.get_save_status().contains("下一步"),
        "保存失败必须给出可执行的下一步，实际 save_status={:?}",
        window.get_save_status()
    );
    assert!(is_dirty(), "保存失败后仍必须是脏的");

    // f2. 去掉阻碍后重试 ⇒ 成功才继续。
    std::fs::remove_dir(&save_path).expect("移除占位目录");
    window.invoke_new_from_template_save_and_continue();
    assert!(!template_dialog(), "保存成功必须关框");
    assert!(save_path.exists(), "保存并继续必须落盘");
    assert!(
        std::fs::metadata(&save_path).expect("读保存文件").len() > 0,
        "保存文件不能为空"
    );
    assert_eq!(
        save_picker.call_count("save"),
        0,
        "已有保存目标时保存不许再问路径"
    );
    assert!(
        window.get_template_chooser_open(),
        "保存成功后必须继续开模板选择器"
    );
    assert!(!is_dirty(), "保存成功后必须变干净（保存点已前移）");
    window.set_template_chooser_open(false);

    // ---- g. 空白新建仍由 T-FIX-927 三选框拦住（本单未拆） ----
    let create = yeban_app::bridge::track_create_ops(
        &port.try_project().expect("工程存在"),
        NewTrackKind::Midi,
    )
    .expect("可建 MIDI 轨");
    port.commit_ops(NOW_MS, "test: dirty again", create)
        .expect("第二次脏提交必须成功");
    assert!(is_dirty(), "第二次提交后必须是脏的");
    window.invoke_new_project();
    assert!(
        window.get_new_project_confirm_open(),
        "空白新建必须仍由 T-FIX-927 三选框拦住"
    );
    assert!(
        !window.get_template_chooser_open(),
        "空白新建不许开模板选择器"
    );
    window.invoke_new_project_cancel();
    assert!(
        !window.get_new_project_confirm_open(),
        "空白新建取消必须关框"
    );
}
