//! T-FIX-796 装配判据（源码文本级）：ARCH-SYS-001 三件事都接线且响亮。
//! 本机按 AGENTS.md §5 不跑 Slint 重依赖构建；GUI 实测交 CI。

const AUTOSAVE: &str = include_str!("../src/autosave.rs");
const HOST: &str = include_str!("../src/host.rs");
const MAIN: &str = include_str!("../src/main.rs");
const APP: &str = include_str!("../ui/app.slint");
const LIB: &str = include_str!("../src/lib.rs");
const SAVE: &str = include_str!("../src/save.rs");
const RECOVERY: &str = include_str!("../src/recovery.rs");

#[test]
fn pure_layer_covers_interval_draft_sweep_quarantine() {
    for needle in [
        "pub const DEFAULT_INTERVAL_SECS: u64 = 60",
        "pub fn interval_secs()",
        "pub const DRAFT_EXT: &str = \"yeban.autosave\"",
        "pub fn draft_path(",
        "pub fn sweep(dir: &Path, project_path: &Path) -> SweepReport",
        "pub fn quarantine(",
        "eprintln!",
    ] {
        assert!(AUTOSAVE.contains(needle), "纯逻辑层缺少 {needle}");
    }
}

#[test]
fn writes_draft_through_existing_atomic_primitive() {
    assert!(
        HOST.contains("crate::save::save_archive_file(&archive, &draft_path)"),
        "草稿必须复用手动保存的原子落盘原语"
    );
    // ⭐ T-FIX-2003156：这一条**改过**。它原本钉的是
    // `crate::autosave::draft_path(&project_path)` —— 也就是"在定时器外把草稿路径
    // 算死成装配期那个工程"的写法，而那个写法正是本单要修的缺陷（打开 B 之后
    // 仍写 A 的草稿）。现在钉的是"草稿路径每一跳从共享落点派生"。
    assert!(
        HOST.contains("let Some(draft_path) = crate::autosave::current_draft_path() else {"),
        "草稿路径必须每一跳从当前落点派生（⛔ 不许在定时器外算死）"
    );
    assert!(
        AUTOSAVE.contains("pub fn current_draft_path()")
            && AUTOSAVE.contains("current_target().map(|path| draft_path(&path))"),
        "纯逻辑层必须提供「落点 ⇒ 草稿路径」的唯一推导"
    );
    assert!(
        SAVE.contains("pub fn save_archive_file("),
        "被复用的原子写原语必须存在"
    );
}

#[test]
fn startup_detection_and_loud_disposition() {
    // T-FIX-2004113：`&project_path` 的 `&` 是多余的（`project_path` 已是 `&Path`，
    // `sweep` 签名 `sweep(dir: &Path, project_path: &Path)`），clippy
    // `needless_borrow` 把 yeban-app 全红。钉的仍是"启动期扫描必须带**当前工程**"
    // 这条语义，只是按去借用后的调用形状写。
    assert!(
        HOST.contains("crate::autosave::sweep(dir, project_path)"),
        "启动期扫描必须带当前工程路径（T-FIX-2003153：同目录不许串工程）"
    );
    assert!(
        HOST.contains("crate::autosave::quarantine(corrupt)"),
        "残缺草稿必须隔离而非静默丢弃"
    );
    assert!(
        HOST.contains("std::fs::remove_file(temp)"),
        "残留临时文件必须清理"
    );
    // T-FIX-2003153：清理只许落在「本工程三重确认」的 `stale_temps` 上，
    // 别家的与不能确认的必须只报告。
    assert!(
        HOST.contains("for temp in &report.stale_temps"),
        "清理循环必须只遍历 `stale_temps`"
    );
    assert!(
        HOST.contains("for foreign in &report.foreign")
            && HOST.contains("未处理（不属于当前工程）"),
        "别家工程的草稿/临时文件必须响亮报告且不删"
    );
    assert!(
        HOST.contains("for pending in &report.pending_temps"),
        "本工程但年龄不足/形态不可信的临时文件必须只报告"
    );
    assert!(
        AUTOSAVE.contains("pub fn is_stale_temp_for("),
        "纯逻辑层必须提供带工程前缀的判定"
    );
    assert!(
        HOST.contains("outcome=saved") && HOST.contains("outcome=error"),
        "草稿写成功/失败都要进回执"
    );
    assert!(HOST.contains("autosave-recovery"), "恢复结果必须进模块回执");
    assert!(
        HOST.contains("crate::dirty_guard::mark_saved(port.display().head)"),
        "恢复后必须重设保存点，避免误报脏"
    );
}

#[test]
fn sidecar_cleanup_failure_is_visible_not_swallowed() {
    assert!(
        RECOVERY.contains("pub enum RecoveryState"),
        "恢复模块的检测结果必须是可区分枚举"
    );
    assert!(
        RECOVERY.contains("Stale"),
        "过期旁挂文件清理失败必须有独立状态，不能混成 None"
    );
    assert!(
        HOST.contains("if let Err(message) = crate::recovery::note_saved(path)"),
        "保存成功后必须检查旁挂清理结果"
    );
    assert!(
        HOST.contains("工程已保存，但{message}"),
        "清理失败必须写成人话，不能只 eprintln"
    );
    assert!(
        HOST.contains("下次启动会显示恢复副本过期提示"),
        "清理失败必须告诉用户下次启动会看到什么"
    );
    assert!(
        MAIN.contains("let Err(message) = yeban_app::recovery::discard(path)"),
        "正常退出路径也不能忽略旁挂清理结果"
    );
}

#[test]
fn invalid_interval_is_visible_in_ui_not_only_stderr() {
    assert!(
        AUTOSAVE.contains("pub struct IntervalSetting"),
        "间隔解析必须把拒绝原因作为结构化读数返回"
    );
    assert!(
        AUTOSAVE.contains("pub fn interval_setting()"),
        "缺少带告警的间隔配置入口"
    );
    assert!(
        HOST.contains("crate::autosave::interval_setting()"),
        "宿主必须读取带告警的间隔配置"
    );
    assert!(
        HOST.contains("if let Some(notice) = interval.notice.as_deref()"),
        "宿主必须把非法间隔告警交给界面"
    );
    assert!(
        HOST.contains("report_notice(ui, notice, true);"),
        "非法间隔必须进提示条/模块回执行，不能只 eprintln"
    );
    assert!(
        HOST.contains("std::time::Duration::from_secs(interval.secs)"),
        "定时器必须用同一份已告警的回落间隔"
    );
}

#[test]
fn recovery_prompt_and_production_wiring() {
    assert!(LIB.contains("pub mod autosave;"), "模块未注册");
    assert!(
        HOST.contains("pub fn wire_autosave_and_recovery("),
        "宿主接线函数缺失"
    );
    assert!(
        MAIN.contains("host::wire_autosave_and_recovery(&ui, &undo_port, project_path, 0);"),
        "产品装配未调用接线"
    );
    for needle in [
        "recovery-prompt-open",
        "recovery-message",
        "recovery-notices",
        "callback recovery-accept(int)",
        "callback recovery-discard(int)",
        "root.recovery-accept(idx)",
        "root.recovery-discard(-1)",
    ] {
        assert!(APP.contains(needle), "恢复 UI 缺少 {needle}");
    }
}
