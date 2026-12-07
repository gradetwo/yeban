//! T-FIX-2005072（issue `ISS-MX6HD6EH-3A16AA`）：**没有 `--open` 的会话另存为之后
//! 必须有草稿定时器**。返工 T-FIX-2005336：原交付在统一自动保存（T-FIX-2004978）
//! 合入之后重放——尖端仍保留早退，定时器与恢复回调在无落点时不建；重做把原增量与
//! 统一规则（指纹门 + 保存代际重取基线）合并：`autosave_draft_tick` 带入装配点共享态
//! `last_written` / `last_generation`，`DraftTick` 多一个 `SkippedUnchanged`。
//!
//! ## 缺口（修前）
//!
//! 启动器 →「空工程」→「创建新工程」这条默认路径装配时 `project_path` 是 `None`；
//! 修前 [`host::wire_autosave_and_recovery`] 在这个分支直接 `return`，而定时器创建
//! 与恢复回调注册都在 `return` 之后 ⇒ 这类会话**从来没有草稿定时器**：
//! 另存为之后工程有了落点，但一个 `.yeban.autosave` 都不会生成，
//! 从保存到崩溃/强退之间的改动没有任何磁盘副本。恢复面板还可能出现
//! 「面板能开、按钮没有回调」的死面。
//!
//! ## 判据
//!
//! | # | 判据 | 钉住什么 |
//! | :-- | :--- | :-- |
//! | 1 | [`the_timer_is_created_outside_the_target_question`] | 定时器与恢复回调在「有没有落点」的分叉**之外**建立；装配函数里没有在它们之前早退的 `return` |
//! | 2 | [`a_paused_target_says_so_and_the_notice_clears`] | 落点为空 ⇒ 常驻「自动保存已暂停：」；`retarget` 出落点 ⇒ 提示消失、落点真的登记 |
//! | 3 | [`an_unopened_session_writes_a_draft_once_a_target_appears`] | `None` 装配 ⇒ 一跳响亮跳过且不写草稿；`retarget` 出落点后**同一跳**真的写出可解码草稿 |
//!
//! 判据 3 直接调宿主唯一的一跳实现 [`host::autosave_draft_tick`]（定时器闭包只是
//! 每跳调它一次）：无头窗口没有平台事件循环，等不了真实 5 s 定时器；但「有没有
//! 定时器」这件事由判据 1 的源码级断言钉住，二者合起来覆盖 issue 的两半。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::host::{self, DraftTick};
use yeban_app::ui::MainWindow;
use yeban_app::undo::UndoPort;
use yeban_app::undo::undo_session::UndoSession;
use yeban_model::YebanProjectV1;

const NOW_MS: u64 = 1_760_000_000_000;
const PAUSED_PREFIX: &str = "自动保存已暂停：";

fn host_src() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/host.rs");
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("读不到 host.rs: {error}"))
}

/// 取某个函数（以 `signature` 起头）的正文，直到第一行列 0 的 `}`。
fn body_of<'a>(src: &'a str, signature: &'a str) -> &'a str {
    let at = src
        .find(signature)
        .unwrap_or_else(|| panic!("找不到 `{signature}`"));
    let rest = &src[at..];
    let end = rest.find("\n}\n").unwrap_or(rest.len());
    &rest[..end]
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-autosave-timer-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 草稿路径（与宿主同一处推导：`autosave::draft_path`）。
fn draft_of(target: &Path) -> PathBuf {
    yeban_app::autosave::draft_path(target)
}

/// 建一个不落盘的会话：空工程 + Tier-1 活窗口 + 撤销端口
/// （等价于启动器「空工程 → 创建新工程」，也就是没有 `--open` 的那条默认路径）。
fn new_project_session() -> (
    yeban_ui_test_port::render::LivePort<MainWindow>,
    Rc<UndoPort>,
) {
    let project = YebanProjectV1::default();
    let view = ViewState::from_project(&project).expect("空工程必须能投影");
    let scene = yeban_app::scene::DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<no-open-session>", "yeban-app", project, NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let live = yeban_ui_test_port::render::LivePort::new(
        yeban_ui_test_port::Size::new(1440, 900),
        yeban_ui_test_port::port::Permission::Interactive,
        None,
        || host::build_main_window(&view, &scene),
    )
    .expect("Tier-1 活窗口");
    (live, undo)
}

/// 一跳的共享态（与装配点同一份构造：指纹基线空、代际取当前值）。
/// 返工注：`autosave_draft_tick` 的指纹门与保存代际规则要靠这份态；
/// 判据里与真实定时器共用同一构造方式，⛔ 不许在判据里另造一套口径。
fn tick_state() -> (
    Rc<std::cell::RefCell<Option<String>>>,
    Rc<std::cell::Cell<u64>>,
) {
    (
        Rc::new(std::cell::RefCell::new(None)),
        Rc::new(std::cell::Cell::new(yeban_app::autosave::save_generation())),
    )
}

/// ① 定时器/恢复回调的建立与「现在有没有落点」解耦，且装配函数里没有早退。
///
/// 修前的回归形状（原文）：`let Some(project_path) = project_path else { … return; };`
/// 出现在 `timer.start(` 与 `ui.on_recovery_accept(` **之前**。
#[test]
fn the_timer_is_created_outside_the_target_question() {
    let host = host_src();
    let wiring = body_of(&host, "pub fn wire_autosave_and_recovery(");

    let timer_at = wiring
        .find("timer.start(")
        .expect("草稿定时器不见了（装配点被改坏了？）");
    let accept_at = wiring
        .find("ui.on_recovery_accept(")
        .expect("恢复回调注册不见了");
    let target_at = wiring
        .find("if let Some(path) = active_target.as_ref()")
        .expect("装配点必须先判「有没有落点」");

    assert!(
        target_at < accept_at && target_at < timer_at,
        "回调与定时器的建立必须发生在落点判定**之后**（同一条无条件路径），而不是判定分支里的 return 之后"
    );
    // 修前的形状：`let Some(project_path) = project_path else { … return; };`
    assert!(
        !wiring.contains("let Some(project_path) = project_path else"),
        "⛔ 落点为空不许早退（这正是定时器从没被建立的原因）"
    );
    // 更强的形状断言：「判落点」这两支到下一步（解析间隔）之间不许有 `return;`
    // —— 修后两种落点分支都必须落到同一条继续路径上。
    // （只切到 `interval_setting()` 之前：再往后是回调闭包里的 `else { return }`，
    // 那些是闭包内部的控制流，不属于装配路径。）
    let next_step = wiring
        .find("let interval = crate::autosave::interval_setting();")
        .expect("解析间隔这一步不见了");
    let between = &wiring[target_at..next_step];
    assert!(
        !between.contains("return;"),
        "⛔ 判落点的分支里不许 return：任何早退都会让这类会话没有定时器"
    );
    // 定时器只能建一处（幂等：多次装配不产生第二个写盘器）。
    assert_eq!(
        host.matches("AUTOSAVE_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));")
            .count(),
        1,
        "草稿定时器只能有一个存放点"
    );
    // 恢复面板的「恢复 / 放弃」回调必须与定时器同一条路径注册 —— 否则面板能开、按钮无反应。
    assert!(
        wiring.contains("ui.on_recovery_discard("),
        "放弃处置的回调也必须在同一条装配路径上注册"
    );
    // 幂等（工单判据 5）：定时器只在装配点建一次 —— 重定向（多次保存/另存为/打开）
    // 只换落点与重扫，⛔ 不再建第二个写盘器。
    let retarget = body_of(&host, "pub fn retarget_autosave_target(");
    assert!(
        !retarget.contains("timer.start("),
        "⛔ 重定向不许再起一个定时器（那会双写同一份草稿）"
    );
}

/// ② 落点为空 ⇒ 常驻提示；落点确立 ⇒ 提示消失、落点真的登记。
#[test]
fn a_paused_target_says_so_and_the_notice_clears() {
    let scratch = Scratch::new("pause-notice");
    let target = scratch.path("song.yeban");
    let (live, undo) = new_project_session();
    let ui = live.ui();

    host::wire_autosave_and_recovery(ui, &undo, None, 0);
    assert_eq!(
        yeban_app::autosave::current_target(),
        None,
        "没有 `--open` 的会话不该有落点"
    );
    assert!(
        ui.get_module_status().contains(PAUSED_PREFIX),
        "没有落点 ⇒ 状态行必须常驻说明暂停原因，实得 {:?}",
        ui.get_module_status()
    );

    host::retarget_autosave_target(ui, &target);
    assert_eq!(
        yeban_app::autosave::current_target(),
        Some(target.clone()),
        "重定向必须把落点登记成真实工程路径"
    );
    assert!(
        !ui.get_module_status().contains(PAUSED_PREFIX),
        "落点确立后暂停提示必须消失，实得 {:?}",
        ui.get_module_status()
    );
}

/// ③ 关键行为：`None` 装配 ⇒ 一跳响亮跳过、不写草稿；`retarget` 出落点 ⇒ 同一跳
/// 实现真的写出**可解码**草稿。修前这个会话连定时器都没有，这条判据不可能绿。
#[test]
fn an_unopened_session_writes_a_draft_once_a_target_appears() {
    let scratch = Scratch::new("no-open");
    let target = scratch.path("repro-d1.yeban");
    let draft = draft_of(&target);
    let (live, undo) = new_project_session();
    let ui = live.ui();

    host::wire_autosave_and_recovery(ui, &undo, None, 0);
    let (last_written, last_generation) = tick_state();

    // ① 落点为空：这一跳必须响亮跳过，且⛔ 不写任何文件
    assert_eq!(
        host::autosave_draft_tick(ui, &undo, &last_written, &last_generation),
        DraftTick::SkippedNoTarget,
        "没有落点时这一跳必须显式判成「跳过：无落点」，而不是静默成功"
    );
    assert!(
        !draft.exists(),
        "没有落点不许凭空写出草稿: {}",
        draft.display()
    );
    assert!(
        ui.get_module_status().contains(PAUSED_PREFIX),
        "跳过之后必须把常驻暂停提示钉在状态行，实得 {:?}",
        ui.get_module_status()
    );

    // ② 「另存为」成功后的重定向（`wire_save_with_engine` 的 Saved 臂做同一件事）
    host::retarget_autosave_target(ui, &target);

    // ③ 同一个一跳实现现在必须真的写出草稿
    let written = host::autosave_draft_tick(ui, &undo, &last_written, &last_generation);
    // ⭐ L-02：写盘已搬到后台线程 —— 这一跳只**投递**（Queued），落盘在下一格。
    let DraftTick::Queued = written.clone() else {
        panic!("落点确立后这一跳必须把草稿投给后台写盘线程，实得 {written:?}");
    };
    assert!(
        yeban_app::autosave_worker::wait_until_idle(std::time::Duration::from_secs(30)),
        "后台写盘必须在 30s 内排空"
    );
    assert_eq!(
        yeban_app::autosave::current_draft_path().as_deref(),
        Some(draft.as_path()),
        "草稿必须落在 <工程>.yeban.autosave"
    );
    assert!(draft.exists(), "草稿文件必须真的存在: {}", draft.display());

    // ④ 写出的必须是**可解码的工程容器**，不是随便一串字节
    let bytes = std::fs::read(&draft).expect("读草稿");
    let archive = yeban_model::container::read_project_container(
        &bytes,
        &yeban_model::container::ContainerLimits::default(),
    )
    .expect("草稿必须是可解码的工程容器");
    assert_eq!(
        archive.project.tracks.len(),
        YebanProjectV1::default().tracks.len(),
        "草稿内容必须是当前工程（空工程 ⇒ 轨数一致）"
    );
}
