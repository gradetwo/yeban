//! ⭐ T-FIX-823：Clip 矩阵的场景按钮必须由工程 `scenes` 数组生成，且启动回执在矩阵内可见。
//!
//! 修前 `clip_matrix.slint` 写死 S1–S4 四个按钮：3 场景工程仍显示可点的 S4，
//! 5 场景工程的 S5 没有入口；`set_scene_launch_status` 只绑定 Session 视图，
//! 在矩阵里点场景失败时用户看不到原因。
//!
//! 本判据走生产窗口 + 真实投影：数按钮、看 S4 的不可用原因、确认第 5 个按钮有几何，
//! 再走一次被拒的启动回调，确认回执行真的进了矩阵控件树（⛔ 不是只写根属性）。

#![allow(unused)]

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::{EntityId, SceneV3};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::tree::ControlTree;
use yeban_ui_test_port::{Permission, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

struct Fixture {
    port: LivePort<yeban_app::ui::MainWindow>,
    view: Rc<RefCell<ViewState>>,
    engine: Rc<RefCell<EngineHost>>,
}

fn project_with_scene_count(count: usize) -> yeban_model::YebanProjectV1 {
    let mut project = yeban_model::samples::filled_project();
    let existing = project.scenes.len();
    if existing > count {
        let doomed: Vec<EntityId> = project.scenes.keys().copied().skip(count).collect();
        for id in doomed {
            project.scenes.remove(&id);
        }
    }
    while project.scenes.len() < count {
        let base = project
            .scenes
            .values()
            .next()
            .expect("夹具必须有可复制的场景")
            .clone();
        let id = EntityId::new();
        let mut scene = base;
        scene.id = id;
        scene.name = format!("追加场景 {}", project.scenes.len() + 1);
        project.scenes.insert(id, scene);
    }
    assert_eq!(project.scenes.len(), count);
    project
}

fn fixture(count: usize) -> Fixture {
    let project = project_with_scene_count(count);
    let view = ViewState::from_project(&project).expect("夹具必须能投影");
    assert_eq!(view.scene_names().len(), count);
    let scene = DemoScene::from_view(&view);
    let mut engine = EngineHost::new();
    engine.reload(&project, 0).expect("引擎必须能建起来");
    let engine = Rc::new(RefCell::new(engine));
    let view = Rc::new(RefCell::new(view));
    let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view.borrow(), &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    port.ui().set_show_clip_matrix(true);
    host::wire_scene_launch(port.ui(), Rc::clone(&engine), Rc::clone(&view));
    port.refresh_tree(None)
        .expect("打开 Clip 矩阵之后必须能重抓控件树");
    Fixture { port, view, engine }
}

fn scene_button_ids(tree: &ControlTree) -> Vec<String> {
    let mut ids: Vec<String> = tree
        .ids()
        .filter(|id| id.starts_with("clip-matrix-scene-"))
        .filter(|id| *id != "clip-matrix-scene-count" && *id != "clip-matrix-scene-status")
        .map(str::to_owned)
        .collect();
    ids.sort();
    ids
}

fn bounds_nonzero(tree: &ControlTree, id: &str) -> bool {
    tree.find_by_id(id)
        .and_then(|node| node.bounds)
        .is_some_and(|rect| rect.width > 0 && rect.height > 0)
}

#[test]
fn three_scene_project_has_no_s4_and_shows_why() {
    let fixture = fixture(3);
    let ids = scene_button_ids(fixture.port.tree());
    assert_eq!(
        ids,
        vec![
            "clip-matrix-scene-1".to_owned(),
            "clip-matrix-scene-2".to_owned(),
            "clip-matrix-scene-3".to_owned()
        ],
        "3 场景工程只能生成 S1–S3，⛔ 不许再写死 S4"
    );
    assert!(
        !fixture.port.tree().contains("clip-matrix-scene-4"),
        "3 场景工程不得存在可点的 S4"
    );
    let count = fixture
        .port
        .tree()
        .find_by_id("clip-matrix-scene-count")
        .expect("S4 不可用的原因必须在矩阵控件树里")
        .label
        .clone();
    assert!(
        count.contains('3') && count.contains("S4"),
        "原因行必须说清当前场景数与 S4 不可用，实际 `{count}`"
    );
    assert!(
        bounds_nonzero(fixture.port.tree(), "clip-matrix-scene-3"),
        "第 3 个场景按钮必须有可点几何"
    );
}

#[test]
fn five_scene_project_reaches_the_fifth_button() {
    let fixture = fixture(5);
    let ids = scene_button_ids(fixture.port.tree());
    assert_eq!(
        ids,
        (1..=5)
            .map(|index| format!("clip-matrix-scene-{index}"))
            .collect::<Vec<_>>(),
        "5 场景工程必须生成 S1–S5"
    );
    assert!(
        bounds_nonzero(fixture.port.tree(), "clip-matrix-scene-5"),
        "第 5 个场景必须有可点几何（不能落在矩阵可视区之外）"
    );
    assert!(
        !fixture.port.tree().contains("clip-matrix-scene-count"),
        "场景数 ≥ 4 时不该再显示“S4 不可用”的原因行"
    );
}

#[test]
fn a_rejected_launch_is_visible_inside_the_clip_matrix() {
    let mut fixture = fixture(3);
    // 矩阵自己的场景按钮按下标激发；投影里只有 3 个，给 99 必然被拒。
    fixture.port.ui().invoke_scene_launch(99);
    fixture
        .port
        .refresh_tree(None)
        .expect("回执写入之后必须能重抓控件树");
    let status = fixture
        .port
        .tree()
        .find_by_id("clip-matrix-scene-status")
        .expect("被拒回执必须在 Clip 矩阵控件树里，⛔ 不能只写根属性")
        .label
        .clone();
    assert!(
        !status.is_empty(),
        "矩阵回执行必须给出可读原因，实际 `{status}`"
    );
    assert!(
        bounds_nonzero(fixture.port.tree(), "clip-matrix-scene-status"),
        "矩阵回执行必须有可见几何"
    );
}

#[test]
fn a_delivered_launch_receipt_is_visible_inside_the_clip_matrix() {
    let mut fixture = fixture(3);
    fixture.port.ui().invoke_scene_launch(0);
    fixture
        .port
        .refresh_tree(None)
        .expect("回执写入之后必须能重抓控件树");
    let status = fixture
        .port
        .tree()
        .find_by_id("clip-matrix-scene-status")
        .expect("投递成功的回执也必须在 Clip 矩阵里可见")
        .label
        .clone();
    assert!(
        !status.is_empty(),
        "成功投递后矩阵必须有回执，实际 `{status}`"
    );
    assert!(
        bounds_nonzero(fixture.port.tree(), "clip-matrix-scene-status"),
        "矩阵回执行必须有可见几何"
    );
}
