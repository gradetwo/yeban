//! 守卫（T-FIX-2003156 / issue `ISS-MX3E6RZT-16BE70`，P1）：
//! **两套自动保存的落点必须跟着"当前工程"走**，不许在装配期钉死。
//!
//! ## 缺口（修前）
//!
//! * `.yeban.autosave`（60 s）：`draft_path` 在定时器**外面**由装配期的
//!   `project_path` 算死 ⇒ 打开工程 B 之后，A 的草稿被 B 的内容覆盖；
//! * `.recover`（20 s）：目标取「另存为」记下的 `chosen` 或装配期 `target`
//!   ⇒ 跟「另存为」，**不跟**菜单「打开工程」；
//! * 启动扫描只用装配期那个目录 ⇒ 打开 B 之后恢复面板仍列 A 目录里的草稿。
//!
//! 后果是**数据串写**：A 下次启动时列出的"可恢复草稿"其实是 B 的内容。
//!
//! ## 判据形状
//!
//! 源码文本级（与 `autosave_single_writer.rs` 同一套做法）：这个缺口的行为面要求
//! 「同一进程内先后打开两个工程 + 等两个定时器各跳一次」，在无 GUI 的 CI 里跑不动；
//! 能钉且值得钉的是**接线**：落点是不是一份可更新的共享状态、两套定时器是不是每跳
//! 现读、三个更新点（装配 / 打开成功 / 保存成功）是否齐、从草稿恢复的会话是否被
//! 正确地判成"没有落点"。

use std::fs;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_src(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("读不到 {}: {error}", path.display()))
}

/// 抹掉 `//` 行注释（断言只匹配真正的代码）。
fn code_only(src: &str) -> String {
    src.lines()
        .map(|line| match line.find("//") {
            Some(at) => &line[..at],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn host() -> String {
    code_only(&read_src("src/host.rs"))
}

fn autosave() -> String {
    code_only(&read_src("src/autosave.rs"))
}

fn recovery() -> String {
    code_only(&read_src("src/recovery.rs"))
}

/// 取某个函数（以 `signature` 起头）的正文，直到第一行**列 0** 的 `}`。
fn body_of<'a>(src: &'a str, signature: &str) -> &'a str {
    let at = src
        .find(signature)
        .unwrap_or_else(|| panic!("找不到 `{signature}`"));
    let rest = &src[at..];
    let end = rest.find("\n}\n").unwrap_or(rest.len());
    &rest[..end]
}

/// ① 落点必须是**一份可更新的共享状态**（纯逻辑层唯一所有者）。
#[test]
fn the_target_is_one_shared_mutable_state() {
    let autosave = autosave();
    assert!(
        autosave.contains("static CURRENT_TARGET: std::cell::RefCell<Option<PathBuf>>"),
        "落点必须住在一个可更新的共享单元里（`CURRENT_TARGET`）"
    );
    for needle in [
        "pub fn set_current_target(target: Option<PathBuf>)",
        "pub fn current_target() -> Option<PathBuf>",
        "pub fn current_draft_path() -> Option<PathBuf>",
    ] {
        assert!(autosave.contains(needle), "纯逻辑层缺少 `{needle}`");
    }
    // 草稿路径只能有一处推导（⛔ 不许在宿主里再拼一次 `with_extension`）。
    assert_eq!(
        autosave.matches("draft_path(&path)").count(),
        1,
        "「落点 ⇒ 草稿路径」只能有一处推导"
    );
    assert!(
        !host().contains("with_extension(crate::autosave::DRAFT_EXT)"),
        "宿主不许自己拼草稿扩展名"
    );
}

/// ② 60 s 草稿定时器必须**每跳现读**落点，且装配期那份 `draft_path` 必须消失。
///
/// 回归形状（修前的原文）：`let draft_path = crate::autosave::draft_path(&project_path);`
/// 出现在 `timer.start(…)` **之前** —— 一次算死，之后永不更新。
#[test]
fn the_sixty_second_writer_reads_the_target_every_tick() {
    let host = host();
    assert!(
        !host.contains("crate::autosave::draft_path(&project_path)"),
        "⛔ 不许在定时器外把草稿路径算死成装配期工程（这正是串写来源）"
    );
    // T-FIX-2005072（返工 T-FIX-2005336）：一跳实现被抽成 `autosave_draft_tick`（定时器闭包每跳调它一次，
    // 判据才能在没有平台事件循环的无头窗口里直接跑同一段 tick 体）。因此
    // 「读落点」的断言落在 tick 函数体上，同时钉住定时器闭包确实调它 —— 仍然是
    // 「每跳现读」，不是装配期算死。
    let wiring = body_of(&host, "pub fn wire_autosave_and_recovery(");
    assert!(
        wiring.contains("timer.start("),
        "草稿定时器不见了（装配点被改坏了？）"
    );
    assert!(
        wiring.contains("autosave_draft_tick(&ui, &port, &last_written, &last_generation)"),
        "定时器闭包必须每跳调唯一的一跳实现"
    );
    let tick = body_of(&host, "pub fn autosave_draft_tick(");
    assert!(
        tick.contains("crate::autosave::current_draft_path()"),
        "一跳实现必须从共享落点取路径（每跳现读）"
    );
    // L-02：写盘搬到单通道后台线程 —— 一跳只**投递**，门仍在（工作线程写盘前再判一次）。
    assert!(
        tick.contains("crate::autosave_worker::submit("),
        "一跳必须把快照投给后台写盘线程（⛔ 不许在 UI 线程同步写盘）"
    );
    let worker = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/autosave_worker.rs"),
    )
    .expect("读 autosave_worker.rs");
    assert!(
        worker.contains("crate::autosave::save_draft_unless_recovery_pending("),
        "后台写盘仍走原子原语，并经恢复待处理门"
    );
}

/// ③ 20 s 旁挂写盘器已退役（T-FIX-2003155：统一自动保存）。
///
/// 修前这条钉的是「旁挂与草稿共用同一份共享落点」；统一之后旁挂不再写盘，
/// 只有 60 s 草稿定时器是唯一的写盘器，仍从共享落点取目标（见第②条）。
/// 旧版留下的 `.recover` 文件只由 `recovery::detect` 在启动扫描时读一次，
/// 列进同一恢复面板，不再另立写盘器与入口。
#[test]
fn the_twenty_second_sidecar_writer_is_retired() {
    let recovery = recovery();
    assert!(
        !recovery.contains("pub fn start_autosave("),
        "⛔ 20 s 旁挂定时器已退役"
    );
    assert!(
        !recovery.contains("AUTOSAVE_INTERVAL"),
        "⛔ 20 s 固定间隔已随写盘器退役"
    );
    assert!(
        recovery.contains("pub fn detect("),
        "旧版旁挂的只读检测必须保留（启动扫描要认旧文件）"
    );
    let host = host();
    assert!(
        !host.contains("crate::recovery::start_autosave("),
        "⛔ 宿主不许再装配 20 s 旁挂定时器"
    );
    assert!(
        !host.contains("recovery_live") && !host.contains("recovery_project"),
        "⛔ 旁挂的装配句柄必须随写盘器一起消失"
    );
}

/// ④ 三个更新点必须齐：装配、打开成功、保存成功。
///
/// 缺任意一个都会复活同一类缺口：
/// - 缺"打开" ⇒ 打开 B 之后仍写 A（issue 原文）；
/// - 缺"保存" ⇒ 另存为之后 60 s 草稿仍写旧路径（issue 第 2 条影响）；
/// - 缺"装配" ⇒ 启动后第一次自动保存没有落点（永远不写）。
#[test]
fn all_three_retarget_points_are_wired() {
    let host = host();
    // 装配
    let wiring = body_of(&host, "pub fn wire_autosave_and_recovery(");
    assert!(
        wiring.contains("crate::autosave::set_current_target(Some(path.clone()));"),
        "装配期必须把启动工程的路径登记成落点"
    );
    assert!(
        wiring.contains("crate::autosave::set_current_target(None)"),
        "无活跃工程时必须**清掉**落点（⛔ 留着上一次的路径）"
    );
    // 打开成功
    let open = body_of(&host, "pub fn open_archive_runtime(");
    assert!(
        open.contains("if let Some(path) = source_path {")
            && open.contains("retarget_autosave_target(ui, path);"),
        "打开成功必须重定向落点（文件型打开给出真实路径）"
    );
    let open_hook = open.find("retarget_autosave_target(ui, path);").unwrap();
    // LAT-B09：打开成功改为带回事实（`Ok(facts)`），成功出口仍是函数末尾那一个。
    let ok_tail = open
        .rfind("Ok(facts)")
        .or_else(|| open.rfind("Ok(())"))
        .expect("打开函数缺成功出口");
    assert!(
        open_hook < ok_tail,
        "重定向必须发生在**返回 Ok 之前**（失败路径不许挪落点）"
    );
    // 保存成功（含另存为）
    let save = host
        .find("if let crate::save_action::SaveOutcome::Saved { path, .. } = &outcome {")
        .expect("保存成功的 `Saved` 分支不见了");
    let save_arm = &host[save..];
    let arm_end = save_arm.find("\n    });").unwrap_or(save_arm.len());
    assert!(
        save_arm[..arm_end].contains("crate::autosave::set_current_target(Some(path.clone()));"),
        "保存成功必须把落点挪到回执里的真实路径（失败/取消不许挪）"
    );
}

/// ⑤ 从草稿恢复出来的会话：**没有**落点，且必须响亮说出来。
///
/// 回归形状：把草稿路径当落点 ⇒ 下一跳写出 `A.yeban.autosave.yeban.autosave`。
#[test]
fn a_recovered_session_has_no_target_and_says_so() {
    let host = host();
    let retarget = body_of(&host, "pub fn retarget_autosave_target(");
    assert!(
        retarget.contains("crate::autosave::is_draft(path)")
            && retarget.contains("crate::autosave::is_stale_temp(path)"),
        "草稿 / 临时文件来源必须先被判出来"
    );
    let draft_arm_start = retarget
        .find("if crate::autosave::is_draft(path)")
        .expect("缺草稿判定分支");
    let draft_arm = &retarget[draft_arm_start..];
    let draft_arm_end = draft_arm.find("\n    }").unwrap_or(draft_arm.len());
    assert!(
        draft_arm[..draft_arm_end].contains("crate::autosave::set_current_target(None)"),
        "草稿来源 ⇒ 落点必须清空（自动保存暂停）"
    );
    assert!(
        draft_arm[..draft_arm_end].contains("outcome=paused")
            && draft_arm[..draft_arm_end].contains("reason=recovered-session-has-no-target"),
        "暂停必须进模块回执（⛔ 不静默）"
    );
    // T-FIX-2005072（返工 T-FIX-2005336）：文案前缀收敛成常量 `AUTOSAVE_PAUSED_STATUS_PREFIX`
    // （落点确立时按前缀清掉），因此这里断言的是常量而不是散落的字面量。
    assert!(
        draft_arm[..draft_arm_end].contains("AUTOSAVE_PAUSED_STATUS_PREFIX"),
        "必须把原因写到用户看得见的状态行（且与清除用同一前缀）"
    );
    // 非草稿来源 ⇒ 登记落点 + 重扫恢复候选。
    assert!(
        retarget.contains("crate::autosave::set_current_target(Some(path.to_path_buf()));")
            && retarget.contains("publish_recovery_scan(ui, path)"),
        "真实工程来源必须登记落点并按**新**目录重扫"
    );
}

/// ⑥ 启动扫描必须是**一份实现**，且装配与重定向共用它（扫描跟着当前工程目录走）。
#[test]
fn the_recovery_scan_follows_the_current_project_directory() {
    let host = host();
    assert_eq!(
        host.matches("fn publish_recovery_scan(").count(),
        1,
        "扫描只能有一份实现"
    );
    let scan = body_of(&host, "fn publish_recovery_scan(");
    // T-FIX-2004113：`&project_path` 的 `&` 已按 clippy `needless_borrow` 去掉
    //（`project_path` 已是 `&Path`），钉的语义不变：扫描必须带上**当前工程**路径
    //（T-FIX-2003153），所以针脚写成带两参的调用形状。
    assert!(
        scan.contains("crate::autosave::sweep(dir, project_path)")
            && scan.contains("crate::autosave::quarantine(corrupt)")
            && scan.contains("std::fs::remove_file(temp)"),
        "扫描仍要分类草稿、隔离残缺、清理临时文件（响亮处置一条不丢）"
    );
    assert!(
        scan.contains("RECOVERY_PATHS.with(|slot| *slot.borrow_mut() = complete.clone());"),
        "扫描结果必须写回恢复清单（重定向后清单跟着换）"
    );
    // `RECOVERY_PATHS` 必须提到模块级：函数内 `thread_local!` 在重定向路径上够不着。
    let thread_local_at = host
        .find("static RECOVERY_PATHS:")
        .expect("缺 `RECOVERY_PATHS`");
    let wiring_at = host
        .find("pub fn wire_autosave_and_recovery(")
        .expect("缺装配点");
    assert!(
        thread_local_at < wiring_at,
        "`RECOVERY_PATHS` 必须是模块级单例（装配函数之前声明）"
    );
}

/// ⑦ 守卫自检：源文件都在且不空。
#[test]
fn the_guard_reads_real_sources() {
    for relative in [
        "src/autosave.rs",
        "src/recovery.rs",
        "src/host.rs",
        "src/main.rs",
    ] {
        let path = manifest_dir().join(relative);
        assert!(path.is_file(), "{} 不存在", path.display());
        assert!(read_src(relative).len() > 1000, "{relative} 太短");
    }
}
