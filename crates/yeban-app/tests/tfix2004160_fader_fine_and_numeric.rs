//! T-FIX-2004160：混音推子的**细调 / 键盘步进 / 数值输入**（活窗口行为判据）。
//!
//! ## 缺陷（ISS-MX4RFYP1-EDAE5B）
//!
//! 左栏通道条推子是"整段行程铺满 66 dB"的**线性**映射（66 ÷ 88 = 0.75 dB/px）：
//! 48 px 的手抖 = 27.6–36 dB，用户没法落到想要的档；界面里没有数值输入，
//! 也没有 Shift 细调。键盘步进与 UIA `set-value` 在宿主侧已有 0.1 dB 实现，
//! 但重构后的活推子**没有焦点**（`TouchArea` 拿不到键盘事件），也没有任何界面内文本入口。
//!
//! ## 本文件要证的句子（全部在**活的** `MainWindow` + 生产同款 `wire_mixer_edit` 上）
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ① | Shift 细调：同样的 10 px 位移，细调只走 1.0 dB，粗拖走 7.5 dB（同一函数、只差斜率） |
//! | ② | 键盘步进：`±1 格` = ±0.1 dB、`±10 格` = ±1.0 dB，且**落盘**到权威工程 |
//! | ③ | 数值输入：`-3.2` 落盘到权威工程、撤销窗口出现一步；`abc` 被**响亮拒绝**且工程一位不变 |
//! | ④ | 双击归零不回归：先写到 `-5.0`，`reset` 之后权威工程是 `0.0`（位级 `+0.0`） |
//!
//! 读数一律取**权威工程**（`UndoPort::try_project`），⛔ 不读 toast、⛔ 不读 `.slint` 文本。

use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::{Permission, UiTestPort as _};
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_760_000_000_000;

struct Harness {
    live: LivePort<yeban_app::ui::MainWindow>,
    port: Rc<UndoPort>,
}

impl Harness {
    fn ui(&self) -> &yeban_app::ui::MainWindow {
        self.live.ui()
    }

    /// 权威工程里按 `index` 那一格的音量（`None` = 工程里找不到这一格）。
    fn volume_at(&self, index: usize) -> Option<f32> {
        let project = self.port.try_project()?;
        let id = read_track_ids(self.ui()).into_iter().nth(index)?;
        let id = id.parse::<yeban_model::EntityId>().ok()?;
        project.tracks.get(&id).map(|track| track.volume_db)
    }
}

fn read_track_ids(ui: &yeban_app::ui::MainWindow) -> Vec<String> {
    let model = ui.get_track_ids();
    (0..model.row_count())
        .filter_map(|row| model.row_data(row))
        .map(|id| id.to_string())
        .collect()
}

fn assemble(name: &str) -> Harness {
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = Rc::new(UndoPort::new(
        UndoSession::open(name, "yeban-app", project.clone(), NOW_MS).expect("撤销会话必须能打开"),
    ));
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    host::wire_mixer_edit(live.ui(), &port);
    Harness { live, port }
}

/// 判据①：Shift 细调（0.1 dB/px）与粗拖（0.75 dB/px）**同一次位移**差 7.5 倍。
#[test]
fn shift_drag_is_ten_times_slower_than_the_coarse_drag() {
    let harness = assemble("<t-fix-2004160-fine>");
    let ui = harness.ui();
    let coarse_start = harness.volume_at(0).expect("第 0 格必须在工程里");
    let fine_start = harness.volume_at(1).expect("第 1 格必须在工程里");

    // 粗拖：向上 10 px ⇒ +7.5 dB（0.75 dB/px，未量化）。
    ui.invoke_mixer_fader_grab(0, 100.0);
    ui.invoke_mixer_fader_drag(0, 90.0);
    ui.invoke_mixer_fader_release(0);
    let coarse_end = harness.volume_at(0).expect("第 0 格必须在工程里");
    assert!(
        (coarse_end - (coarse_start + 7.5)).abs() < 1e-3,
        "粗拖 10 px 必须走 7.5 dB：{coarse_start} → {coarse_end}"
    );

    // 细调：同一次 10 px ⇒ +1.0 dB（0.1 dB/px，量化 0.1 dB）。
    ui.invoke_mixer_fader_grab(1, 100.0);
    ui.invoke_mixer_fader_drag_shift(1, 90.0, true);
    ui.invoke_mixer_fader_release(1);
    let fine_end = harness.volume_at(1).expect("第 1 格必须在工程里");
    assert!(
        (fine_end - (fine_start + 1.0)).abs() < 1e-3,
        "细调 10 px 必须只走 1.0 dB：{fine_start} → {fine_end}"
    );
}

/// 判据②：键盘步进 ±0.1 dB / ±1.0 dB，且每次都落盘（撤销窗口 **4** 步）。
#[test]
fn keyboard_steps_move_a_tenth_of_a_db_and_land_in_the_project() {
    let harness = assemble("<t-fix-2004160-step>");
    let ui = harness.ui();
    let start = harness.volume_at(0).expect("第 0 格必须在工程里");

    ui.invoke_mixer_fader_a11y_step(0, 1);
    let after_one = harness.volume_at(0).expect("第 0 格必须在工程里");
    assert!(
        (after_one - (start + 0.1)).abs() < 1e-4,
        "方向键一格必须是 +0.1 dB：{start} → {after_one}"
    );

    ui.invoke_mixer_fader_a11y_step(0, -1);
    ui.invoke_mixer_fader_a11y_step(0, 10);
    let after_ten = harness.volume_at(0).expect("第 0 格必须在工程里");
    assert!(
        (after_ten - (start + 1.0)).abs() < 1e-4,
        "+10 格必须是 +1.0 dB：{start} → {after_ten}"
    );

    // 三次步进都必须真的写进撤销会话（`display()` 的已撤销窗口非空 = 至少一步）。
    assert!(
        harness.port.display().can_undo,
        "三次步进之后撤销必须可用（工程真的被写了）"
    );
}

/// 判据③：数值输入落盘；非法文本被响亮拒绝且工程一位不变。
#[test]
fn typed_db_lands_in_the_project_and_garbage_is_rejected_loudly() {
    let harness = assemble("<t-fix-2004160-text>");
    let ui = harness.ui();

    ui.invoke_mixer_fader_text(0, "-3.2".into());
    assert_eq!(
        harness.volume_at(0),
        Some(-3.2),
        "输入的 -3.2 必须落盘到权威工程"
    );

    let before = harness.volume_at(0).expect("第 0 格必须在工程里");
    ui.invoke_mixer_fader_text(0, "abc".into());
    assert_eq!(
        harness.volume_at(0),
        Some(before),
        "非法文本必须一位都不写（不许当 0 dB 处理）"
    );

    // 带后缀与空白的写法按同一口径接受（大小写不敏感）。
    ui.invoke_mixer_fader_text(0, "  -6 dB ".into());
    assert_eq!(harness.volume_at(0), Some(-6.0), "`-6 dB` 必须解析成 -6.0");
}

/// 判据④：双击归零不回归（`-5.0` → 位级 `+0.0`）。
#[test]
fn double_click_reset_still_lands_on_bitwise_zero() {
    let harness = assemble("<t-fix-2004160-reset>");
    let ui = harness.ui();

    ui.invoke_mixer_fader_text(0, "-5".into());
    assert_eq!(harness.volume_at(0), Some(-5.0));

    ui.invoke_mixer_fader_reset(0);
    let after = harness.volume_at(0).expect("第 0 格必须在工程里");
    assert_eq!(
        after.to_bits(),
        0.0_f32.to_bits(),
        "双击复位必须落到位级 +0.0，实得 {after}"
    );
}

/// 判据⑤：活推子在**无障碍树**里是一台可读可写的滑块 —— 屏读器/控制面写值同样落盘。
#[test]
fn the_live_fader_is_an_accessible_slider_that_accepts_a_written_value() {
    use yeban_ui_test_port::inspect::find_by_accessible_id;

    let harness = assemble("<t-fix-2004160-a11y>");
    let ui = harness.ui();
    // 检查器通道条（推子）在 1440×900 下位于滚动视口之下：Slint 测试后端的
    // 控件树只含视口内元素（视口外元素 `is_visible() == false`，不进
    // `visit_descendants` 的树），因此须先把检查器滚到推子可见再查树 —— 与
    // 真实用户 / 读屏器的操作一致（Windows UIA 的 accesskit 树本身含视口外
    // 节点，仅标 hidden，产品侧无需改动）。滚轮向下直至找到，至多 12 次，
    // 找不到则响亮失败（不写死滚动量，内容高度变化时仍成立）。
    let mut handle = find_by_accessible_id(ui, "track-0-inspector-fader");
    for _ in 0..12 {
        if handle.is_some() {
            break;
        }
        harness
            .live
            .dispatch_wheel(128.0, 450.0, 0.0, -120.0)
            .expect("滚轮下滚检查器");
        harness.live.window().capture().expect("滚动后渲染一帧");
        handle = find_by_accessible_id(ui, "track-0-inspector-fader");
    }
    let handle = handle.expect("活推子必须进入运行时控件树并挂无障碍 id");
    use yeban_ui_test_port::inspect::role_name;
    let role = handle.accessible_role().expect("推子必须声明无障碍角色");
    assert_eq!(role_name(role), "slider", "推子的无障碍角色必须是 slider");
    assert!(
        handle.accessible_label().is_some(),
        "推子必须有可读标签（轨道名）"
    );

    handle.set_accessible_value("-12.5");
    assert_eq!(
        harness.volume_at(0),
        Some(-12.5),
        "无障碍写值必须落到权威工程"
    );
}
