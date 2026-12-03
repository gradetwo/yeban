//! ⭐ T-FIX-2004761（返工 T-FIX-822）：Session 矩阵的占用 / 选中必须有真实
//! track×scene 槽位来源。
//!
//! 修前 `SessionView` 把每一格画成同一个样子，注释自认"没有来源"。本判据用生产
//! 窗口 + `SceneV3::slots` 投影：有槽位的格子说出片段名，空格子说"空插槽"，
//! 点已占用格选中该格（`session-selected-track/scene-index` ＋"已排队"回执），
//! 点空格子响亮拒绝、不谎报选中（⛔ 不再全格同态）。
//!
//! 口径说明（与原 T-FIX-822 的差异，皆为 T-FIX-2004298 已落地的演进）：
//! * 槽位值是**摆放**身份（`placement_id`），不是片段池身份；
//! * 投影层叫 `session_slot_labels()` / `session_slot_occupied()`（轨优先顺序）；
//! * 选中不是"当前场景行里的 ✓"，而是点格产生的
//!   `session-selected-track/scene-index`（"已排队"）。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_model::EntityId;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

struct Fixture {
    port: LivePort<yeban_app::ui::MainWindow>,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    occupied_track: usize,
    occupied_scene: usize,
    empty_track: usize,
    empty_scene: usize,
    clip_label: String,
}

impl Fixture {
    fn new() -> Self {
        let mut project = yeban_model::samples::filled_project();
        // 初投影只用来找"哪条视图轨上真的有摆放"；槽位随后写回工程。
        let initial = ViewState::from_project(&project).expect("filled_project 必须能投影");
        let clip = initial.clips.first().expect("夹具必须至少一条摆放");
        let track_index = clip.track_index;
        let placement_id: EntityId = clip.placement_id.parse().expect("摆放身份必须可解析");
        let track_id: EntityId = initial.tracks[track_index]
            .id
            .parse()
            .expect("轨身份必须可解析");
        let scene_id = *project.scenes.keys().next().expect("夹具必须至少一个场景");
        let scene_index = initial
            .scenes
            .iter()
            .position(|scene| scene.id == scene_id.to_canonical_string())
            .expect("场景身份必须在投影里");
        project
            .scenes
            .get_mut(&scene_id)
            .expect("场景身份来自同一张表")
            .slots
            .insert(track_id, placement_id);
        project.validate().expect("槽位指向本轨摆放必须合法");

        let view = ViewState::from_project(&project).expect("带槽位的工程必须能投影");
        let slot = view
            .session_slot_at(track_index, scene_index)
            .expect("刚写的槽位必须在投影里");
        assert!(slot.occupied, "刚写的槽位必须投影为占用");
        assert_eq!(
            slot.placement_id.as_deref(),
            Some(clip.placement_id.as_str())
        );
        let clip_label = slot.label.clone();

        // 找一格确定空的（同一场景、另一条轨）作为负对照。
        let empty = view
            .session_slots
            .iter()
            .find(|slot| !slot.occupied && slot.scene_index == scene_index)
            .map(|slot| (slot.track_index, slot.scene_index))
            .expect("夹具必须至少一格同场景空格");
        let (empty_track, empty_scene) = empty;

        let scene = DemoScene::from_view(&view);
        let mut engine = EngineHost::new();
        engine.reload(&project, 0).expect("引擎必须能建起来");
        {
            let mut block = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
            engine
                .runtime_for_criteria()
                .expect("控制驱动档")
                .process_quantum(&mut block, 2);
        }
        let engine = Rc::new(RefCell::new(engine));
        let view = Rc::new(RefCell::new(view));
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view.borrow(), &scene)
        })
        .expect("Tier-1 平台 + 生产窗口构造入口");
        host::wire_clip_launch(port.ui(), Rc::clone(&engine), Rc::clone(&view));
        port.ui().set_arrangement_view(false);
        Self {
            port,
            engine,
            view,
            occupied_track: track_index,
            occupied_scene: scene_index,
            empty_track,
            empty_scene,
            clip_label,
        }
    }

    fn cell_label(&mut self, track: usize, scene: usize) -> String {
        self.port.refresh_tree(None).expect("必须能重抓控件树");
        let id = format!("slot-{track}-{scene}-cell");
        self.port
            .tree()
            .find_by_id(&id)
            .expect("插槽格必须在控件树里")
            .label
            .clone()
    }

    fn click(&mut self, track: usize, scene: usize) {
        self.port.refresh_tree(None).expect("必须能重抓控件树");
        let id = format!("slot-{track}-{scene}-cell");
        let bounds = self
            .port
            .tree()
            .find_by_id(&id)
            .expect("插槽格必须在控件树里")
            .bounds
            .expect("插槽格必须有几何");
        assert!(bounds.width > 0 && bounds.height > 0, "{id} 几何必须非零");
        self.port
            .dispatch_pointer_down(&id, 2.0, 2.0, PointerButton::Left)
            .expect("指针按下");
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .expect("指针释放");
    }
}

#[test]
fn session_matrix_cells_come_from_real_track_scene_slots() {
    let mut fixture = Fixture::new();
    let view = fixture.view.borrow();
    let scene_count = view.scenes.len();
    assert!(scene_count > 0, "夹具必须至少一个场景");
    // 投影层：轨优先顺序，只有所写的那一格占用、说出片段名，其余为空。
    let labels = view.session_slot_labels();
    let occupied = view.session_slot_occupied();
    assert_eq!(labels.len(), view.session_slots.len());
    assert_eq!(occupied.len(), view.session_slots.len());
    let flat = fixture.occupied_track * scene_count + fixture.occupied_scene;
    assert_eq!(
        labels[flat], fixture.clip_label,
        "投影层必须给出轨道主序的槽位内容（已装载格说出片段名）"
    );
    assert!(occupied[flat], "已装载格必须投影为占用");
    for (index, (label, is_occupied)) in labels.iter().zip(occupied.iter()).enumerate() {
        if index != flat {
            assert_eq!(
                label, "",
                "未装载格的投影标签必须为空，第 {index} 格实测 {label:?}"
            );
            assert!(!is_occupied, "未装载格不得投影为占用，第 {index} 格");
        }
    }
    drop(view);

    // 窗口层：已装载格逐字说出片段名，空格子说"空插槽"，两者标签不同。
    let occupied_label = fixture.cell_label(fixture.occupied_track, fixture.occupied_scene);
    assert!(
        occupied_label.contains(&fixture.clip_label),
        "已装载格必须逐字说出槽位片段名 `{}`，实际 `{occupied_label}`",
        fixture.clip_label
    );
    let empty_label = fixture.cell_label(fixture.empty_track, fixture.empty_scene);
    assert!(
        !empty_label.contains(&fixture.clip_label)
            && (empty_label.contains("空插槽") || empty_label.contains("Empty slot")),
        "空槽位必须显示为空，⛔ 不许与已装载格同态，实际 `{empty_label}`"
    );
    assert_ne!(
        occupied_label, empty_label,
        "有槽位与空槽位的无障碍标签必须不同（旧实现全格同态）"
    );

    // 选中：点已占用格 ⇒ 该格成为选中格（"已排队"回执 ＋ 选中下标）。
    fixture.click(fixture.occupied_track, fixture.occupied_scene);
    let status = fixture.port.ui().get_session_clip_launch_status();
    assert!(
        status.starts_with("已排队") && status.contains(&fixture.clip_label),
        "点已占用格必须回执目标片段名，实测 {status:?}"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_track_index(),
        i32::try_from(fixture.occupied_track).unwrap_or(-1),
        "选中轨下标必须是所点格"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_scene_index(),
        i32::try_from(fixture.occupied_scene).unwrap_or(-1),
        "选中场景下标必须是所点格"
    );
}

#[test]
fn an_empty_cell_click_is_loud_and_never_selects() {
    let mut fixture = Fixture::new();
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(false),
        "点之前不得有激发"
    );
    fixture.click(fixture.empty_track, fixture.empty_scene);
    let status = fixture.port.ui().get_session_clip_launch_status();
    assert!(
        status.contains("空槽位"),
        "空槽位必须响亮说明，实测 {status:?}"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_track_index(),
        -1,
        "空槽位不许谎报选中"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_scene_index(),
        -1,
        "空槽位不许谎报选中"
    );
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(false),
        "空槽位不许武装任何激发"
    );
}
