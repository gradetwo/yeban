// @ui-declaration-guard: 本文件含声明面契约判据（编曲视口/根窗口/宿主三处主选中标志 timeline-block-primary 的声明与转发接线，以及多选角标的只读投影约束），行为面由同文件 marquee_marks_all_selected_and_exactly_one_primary 的运行时判据覆盖；声明判据以 primary_visual_contract_ 命名。
//! **多选片段：主选中 vs 次选中**（T-FIX-1056，返工 T-FIX-2004821）—— 判据。
//!
//! 任务要求：
//! - 框选两片段时，1:1 下主选中可一眼区分，次选中仍明确是选中态；
//! - 单选时仍保持现行 2px 纯白边框（Wang 基准不回退）；
//! - 主选中标志由宿主投影给出，界面不自算主选中；
//! - 主选中可被辅助技术区分时如实暴露（这里走 `accessible-description`）。
//!
//! 本文件只做两件事：
//! ① 静态契约：宿主投影属性、界面只读、主次标记条件与无障碍描述都在位；
//! ② 活窗口：框选两条 → 选中标志全亮、主选中标志恰一条；再收敛成单选
//!    后主选中标志仍恰一条（视觉标记由 `.slint` 的多选条件关闭）。
//!
//! 注意：`slint::platform::set_platform` 是线程局部一次性；本文件只有一条
//! 建窗判据（另一条是纯源码断言，不建窗）。

use slint::Model as _;
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

const WINDOW: Size = Size::new(1440, 900);

#[test]
fn primary_visual_contract_is_wired_through_host_projection() {
    let arrangement = include_str!("../ui/arrangement.slint");
    let app = include_str!("../ui/app.slint");
    let host = include_str!("../src/host.rs");

    assert!(
        arrangement.contains("in property <[bool]> timeline-block-primary"),
        "编曲视口必须声明宿主投影的主选中标志"
    );
    assert!(
        app.contains("in-out property <[bool]> timeline-block-primary"),
        "主窗口根必须声明主选中标志，供宿主写入"
    );
    assert!(
        app.contains("timeline-block-primary: root.timeline-block-primary;"),
        "根到编曲视口必须转发主选中标志"
    );
    assert!(
        host.contains("set_timeline_block_primary"),
        "宿主必须在刷新选中标志的同一帧写入主选中标志"
    );
    assert!(
        arrangement.contains("block-is-primary"),
        "界面必须只读主选中投影，不自己比较 selected-clip-ulid"
    );
    assert!(
        arrangement.contains("block-is-selected"),
        "选中态仍须由主选中标志或选区标志共同决定"
    );
    assert!(
        arrangement.contains("root.selected-clip-ulids.length > 1"),
        "主选中角标只在多选时出现，单选视觉不得回归"
    );
    assert!(
        arrangement.contains("accessible-description"),
        "主选中可被辅助技术区分时必须如实暴露"
    );
    assert!(
        arrangement.contains("border-width: blk-is-selected ? 2px : 0px;"),
        "单选（主选中）仍须保留现行 2px 纯白边框"
    );
}

#[test]
fn marquee_marks_all_selected_and_exactly_one_primary() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 主窗口");

    let blocks: Vec<String> = port
        .ui()
        .get_timeline_blocks()
        .iter()
        .map(|block| block.clip_ulid.to_string())
        .collect();
    assert!(blocks.len() >= 2, "演示工程至少要有两条片段才能验证多选");

    let selected: Vec<String> = blocks.iter().take(2).cloned().collect();
    let primary = selected[0].clone();
    host::apply_clip_selection(port.ui(), &selected, &primary);

    let selected_flags: Vec<bool> = port.ui().get_timeline_block_selected().iter().collect();
    let primary_flags: Vec<bool> = port.ui().get_timeline_block_primary().iter().collect();
    assert_eq!(selected_flags.len(), blocks.len(), "选中标志必须与块同长");
    assert_eq!(primary_flags.len(), blocks.len(), "主选中标志必须与块同长");
    assert_eq!(
        selected_flags.iter().filter(|flag| **flag).count(),
        2,
        "框选两条必须亮两条选中标志"
    );
    assert_eq!(
        primary_flags.iter().filter(|flag| **flag).count(),
        1,
        "主选中标志必须恰一条"
    );
    let primary_index = blocks
        .iter()
        .position(|id| id == &primary)
        .expect("主选中必须在块数组里");
    assert!(
        primary_flags[primary_index],
        "主选中标志必须落在主选中片段上"
    );
    for (index, flag) in primary_flags.iter().enumerate() {
        if index != primary_index {
            assert!(!*flag, "非主选中片段不得亮主选中标志");
        }
    }

    // 收敛成单选：主选中标志仍恰一条，但界面侧的多选角标条件不再成立。
    host::apply_clip_selection(port.ui(), std::slice::from_ref(&primary), &primary);
    let single_primary: Vec<bool> = port.ui().get_timeline_block_primary().iter().collect();
    assert_eq!(
        single_primary.iter().filter(|flag| **flag).count(),
        1,
        "单选时主选中标志仍应恰一条"
    );
}
