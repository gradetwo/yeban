//! T-FIX-796 装配判据（源码文本级）：ARCH-SYS-001 三件事都接线且响亮。
//! 本机按 AGENTS.md §5 不跑 Slint 重依赖构建；GUI 实测交 CI。

const AUTOSAVE: &str = include_str!("../src/autosave.rs");
const HOST: &str = include_str!("../src/host.rs");
const MAIN: &str = include_str!("../src/main.rs");
const APP: &str = include_str!("../ui/app.slint");
const LIB: &str = include_str!("../src/lib.rs");
const SAVE: &str = include_str!("../src/save.rs");
const RECOVERY: &str = include_str!("../src/recovery.rs");
// L-02：草稿的**重活**（打包/压缩/落盘）搬到了单通道后台线程，写盘调用点随之搬家。
const WORKER: &str = include_str!("../src/autosave_worker.rs");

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
        WORKER.contains("crate::autosave::save_draft_unless_recovery_pending("),
        "草稿必须经恢复待处理门写盘（门内复用原子落盘原语；L-02 起该调用点在后台写盘线程）"
    );
    assert!(
        AUTOSAVE.contains("crate::save::save_archive_file(archive, draft_path)"),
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
    // ⭐ LAT-B09：恢复单击**只读一遍**草稿 —— 回执要的 history/assets 事实随打开那一遍
    // 带回（`open_runtime_facts`）；恢复处理器里不许再出现第二次 `read_project_container`。
    let accept_start = HOST
        .find("ui.on_recovery_accept")
        .expect("恢复处理器必须还在 on_recovery_accept");
    let discard_start = HOST
        .find("ui.on_recovery_discard")
        .expect("丢弃处理器必须还在 on_recovery_discard");
    assert!(accept_start < discard_start, "两个处理器顺序不得颠倒");
    let recovery_handler = &HOST[accept_start..discard_start];
    assert!(
        recovery_handler.contains("open_runtime_facts(&ui, &path)"),
        "恢复必须走带回事实的单读入口（LAT-B09）"
    );
    assert!(
        !recovery_handler.contains("read_project_container("),
        "恢复处理器不许再为拼回执二次解析草稿（LAT-B09）"
    );
    assert!(
        HOST.contains("crate::dirty_guard::mark_saved(port.display().head)"),
        "恢复后必须重设保存点，避免误报脏"
    );
}

#[test]
fn pending_recovery_candidate_is_not_overwritten_by_the_draft_timer() {
    assert!(
        AUTOSAVE.contains("pub enum DraftSaveOutcome")
            && AUTOSAVE.contains("pub fn save_draft_unless_recovery_pending(")
            && AUTOSAVE.contains("pending_recovery")
            && AUTOSAVE.contains(".any(|candidate| candidate == draft_path)"),
        "纯逻辑层必须提供「恢复候选未决 ⇒ 整跳让路」的唯一判据"
    );
    // T-FIX-2005072（返工 T-FIX-2005336）：一跳实现被抽成 `autosave_draft_tick`
    // （定时器闭包每跳调它一次）。「每跳带恢复清单快照、走让路门」的断言因此落在
    // tick 函数体上，同时钉住定时器闭包确实调它 —— 门仍在每跳路径上，不是装配期摆设。
    let tick = HOST
        .split("pub fn autosave_draft_tick(")
        .nth(1)
        .expect("一跳实现缺失");
    assert!(
        tick.contains("let pending_recovery = recovery_paths_snapshot();")
            && tick.contains(".any(|candidate| candidate == &draft_path)"),
        "定时器每一跳必须带恢复清单快照，并在投递前就判让路门"
    );
    // L-02：门在**两处**都在 —— 投递前（不把必被丢弃的作业塞进槽位）与工作线程
    // 写盘前（纵深防御，快照里带着同一份 `pending_recovery`）。
    assert!(
        WORKER.contains("crate::autosave::save_draft_unless_recovery_pending(")
            && WORKER.contains("&job.pending_recovery"),
        "后台写盘线程写盘前必须再过一次同一条让路门"
    );
    let wiring = HOST
        .split("pub fn wire_autosave_and_recovery(")
        .nth(1)
        .expect("宿主接线函数缺失");
    assert!(
        wiring.contains("autosave_draft_tick(&ui, &port, &last_written, &last_generation)"),
        "定时器闭包必须每跳调唯一的一跳实现（让路门才在每跳路径上）"
    );
    // L-02：`Deferred` 的落点从 tick 搬到了后台写盘线程（工作线程写盘前再判一次门），
    // 但"让路必须响亮"不变：回执文案仍在宿主侧由 `reason=recovery-pending` 拼出。
    assert!(
        WORKER.contains("DraftSaveOutcome::Deferred") && HOST.contains("reason=recovery-pending"),
        "让路必须有响亮回执（⛔ 不静默跳过，也不静默覆盖）"
    );
    assert!(
        HOST.contains("retain(|pending| pending != &path)"),
        "accept 成功后必须把这份候选移出清单，解除让路门"
    );
    assert!(
        HOST.contains("unresolved.push(path.clone())"),
        "discard 隔离失败时不得清空候选（文件还在原位，门必须继续挡）"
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
    // ⭐ T-FIX-2003155：统一自动保存 —— 保存成功后必须分别清理草稿与旧版旁挂残留，
    // 两处失败都要响亮。
    assert!(
        HOST.contains("if let Err(message) = crate::autosave::note_saved(path)"),
        "保存成功后必须检查草稿清理结果"
    );
    assert!(
        HOST.contains("if let Err(message) = crate::recovery::discard(path)"),
        "保存成功后必须检查旧版旁挂清理结果"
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
        HOST.contains("下次启动恢复面板仍会列出这份旧草稿"),
        "草稿清理失败必须告诉用户下次启动会看到什么"
    );
    assert!(
        MAIN.contains("let Err(message) = yeban_app::recovery::discard(path)"),
        "正常退出路径也不能忽略旁挂清理结果"
    );
    assert!(
        MAIN.contains("yeban_app::autosave::discard_draft(&path)"),
        "正常退出路径也不能忽略草稿清理结果"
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

/// T-FIX-2003155：统一自动保存 —— 只有一套写盘器（60 s 草稿），且三条规则齐全。
///
/// * 20 s `.recover` 写盘器已退役：宿主与 `recovery.rs` 里都不许再有它；
/// * 指纹门：草稿定时器只在工程指纹变了（或刚保存过 ⇒ 重取基线）才写；
/// * 录音保护：草稿定时器在录音中跳过；
/// * 清理：保存成功删草稿、退出删草稿（`recovery_cleanup_is_loud` 已钉）。
#[test]
fn unified_autosave_has_one_writer_with_three_rules() {
    assert!(
        !HOST.contains("crate::recovery::start_autosave("),
        "⛔ 20 s 旁挂定时器已退役，宿主不许再装配它"
    );
    assert!(
        !RECOVERY.contains("pub fn start_autosave("),
        "⛔ `recovery::start_autosave` 已删除"
    );
    assert!(
        !RECOVERY.contains("AUTOSAVE_INTERVAL"),
        "⛔ 20 s 固定间隔已随写盘器退役"
    );
    assert!(
        !RECOVERY.contains("pub fn note_saved("),
        "⛔ `recovery::note_saved` 已随写盘器退役"
    );
    assert!(
        !RECOVERY.contains("pub fn write_snapshot("),
        "⛔ `write_snapshot` 已随写盘器退役"
    );
    assert!(
        HOST.contains("crate::autosave::draft_needs_write("),
        "草稿定时器必须过指纹门（⛔ 不许每跳无条件写）"
    );
    assert!(
        HOST.contains("autosave_draft_should_skip_for_recording()"),
        "草稿定时器必须在录音中跳过（并写下跳过的回执）"
    );
    assert!(
        AUTOSAVE.contains("pub fn draft_needs_write("),
        "纯逻辑层必须提供指纹门判定"
    );
    assert!(
        AUTOSAVE.contains("pub fn discard_draft("),
        "纯逻辑层必须提供删草稿"
    );
    assert!(
        !MAIN.contains("yeban_app::recovery::startup_notice(path)"),
        "⛔ 恢复入口已统一到 GUI 面板，`--open` 才有的 CLI 文本入口必须撤掉"
    );
    // 旧版旁挂仍进同一面板（迁移路径），否则撤掉 CLI 入口就等于丢掉旧文件。
    assert!(
        HOST.contains("crate::recovery::detect(project_path)"),
        "启动扫描必须认旧版旁挂文件，并把它列进同一恢复面板"
    );
}
