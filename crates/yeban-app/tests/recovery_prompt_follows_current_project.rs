//! 守卫（T-FIX-2003152 / issue `ISS-MX3E7E5V-AE223D`，P2）：
//! `.recover` 的**启动提示**与**正常退出清理**必须跟着「当前工程目标」走，
//! 不能只绑 `options.open`（CLI `--open`）。
//!
//! ## 缺口（修前）
//!
//! * `main.rs` 启动提示用 `options.open`：从启动选择器 / 最近工程进入时
//!   `options.open` 为空 ⇒ 那份工程的旁挂恢复文件不被提示；
//! * `main.rs` 正常退出清理用 `options.open`：打开工程 B 后 `options.open` 仍是 A
//!   ⇒ B 的 `.recover` 不清理，下次打开 B 又被旧副本提示；
//! * 运行期换工程（`wire_open_project` / 启动选择器）完全没有提示时机。
//!
//! ## 判据形状（源码文本级，免 GUI / 免定时器）
//!
//! 行为面要求「同一进程内换工程 + 退出」在无 GUI 的 CI 里跑不动；沿用同系列
//! `autosave_target_follows_project.rs` 的做法，钉**接线**：
//! ① 启动提示用 `project_path`（本次启动实际加载的目标）而非 `options.open`；
//! ② 运行期换工程成功回调里调用一次 `startup_notice`；
//! ③ 退出清理用 `autosave::current_target()`（可被打开/另存为更新的唯一事实源）；
//! ④ 三处都不再出现 `startup_notice(options...)` / `discard(options...)` 这种死绑。

use std::fs;
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_src(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("读不到 {}: {error}", path.display()))
}

/// 抹掉 `//` 行注释，断言只匹配真正的代码。
fn code_only(src: &str) -> String {
    src.lines()
        .map(|line| match line.find("//") {
            Some(at) => &line[..at],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn main_src() -> String {
    code_only(&read_src("src/main.rs"))
}

/// ① 启动提示不能死绑 `options.open`，要用本次启动加载的目标 `project_path`。
#[test]
fn startup_hint_uses_loaded_target_not_cli_open() {
    let main = main_src();
    // 取每个 startup_notice 调用点**之前**的绑定文本，检查 path 来自哪里。
    let bindings: Vec<&str> = main
        .match_indices("startup_notice(")
        .map(|(at, _)| &main[at.saturating_sub(160)..at])
        .collect();
    assert!(
        bindings.iter().any(|b| b.contains("project_path")),
        "启动提示必须以本次启动实际加载的 `project_path` 为目标，实际前置绑定：{bindings:?}"
    );
    assert!(
        !bindings.iter().any(|b| b.contains("options.open")),
        "启动提示不得死绑 `options.open`：{bindings:?}"
    );
}

/// ② 运行期换工程成功回调（`make_after`）里要做一次恢复提示。
#[test]
fn project_switch_callback_runs_recovery_hint() {
    let main = main_src();
    let at = main
        .find("let make_after =")
        .unwrap_or_else(|| panic!("找不到 make_after 换工程回调"));
    let tail = &main[at..];
    let hint_in_after = tail
        .match_indices("startup_notice(")
        .next()
        .map(|(offset, _)| offset)
        .unwrap_or(usize::MAX);
    // 第一个 startup_notice 调用若在 make_after 之后不远处（换工程回调段内），即算接上。
    assert!(
        hint_in_after < 12_000,
        "运行期换工程（make_after）成功后必须调用一次 startup_notice，覆盖启动选择器/打开工程路径"
    );
}

/// ③ 退出清理用共享当前目标，而不是 CLI `--open`。
#[test]
fn exit_cleanup_uses_shared_current_target() {
    let main = main_src();
    assert!(
        main.contains("autosave::current_target()"),
        "退出清理必须从 `autosave::current_target()` 取当前工程目标"
    );
    // discard 调用点不能再直接跟 &options.open。
    let discard_calls: Vec<&str> = main
        .match_indices("discard(")
        .map(|(at, _)| &main[at.saturating_sub(80)..(at + 60).min(main.len())])
        .collect();
    for call in &discard_calls {
        assert!(
            !call.contains("options.open"),
            "退出清理不得再传 `options.open`：{call}"
        );
    }
}

/// ④ 守卫读的是真源码，防止空跑。
#[test]
fn guard_reads_real_sources() {
    for f in ["src/main.rs", "src/autosave.rs", "src/recovery.rs"] {
        assert!(!read_src(f).is_empty(), "读不到 {f}");
    }
}
