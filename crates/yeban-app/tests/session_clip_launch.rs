//! ⭐ 逐格片段激发（T-FIX-2004298）的**产品路径**判据。
//!
//! 点的是 `.slint` 里真实的插槽格（Tier-1 指针按下/释放），不是直接调回调。
//! 证：有片段的格子在量化点触发、引擎真实播放指示从 false → true → false；
//! 空槽位点击不触发、只写"空槽位"回执，不谎报选中/播放。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::transport::TransportState;
use yeban_model::{EntityId, LaunchQuantization};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

struct Fixture {
    port: LivePort<yeban_app::ui::MainWindow>,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    occupied_track: usize,
    occupied_scene: usize,
    empty_track: i32,
    empty_scene: i32,
    clip_label: String,
    track_id: EntityId,
    placement_id: EntityId,
}

impl Fixture {
    fn new() -> Self {
        Self::with_quantization(LaunchQuantization::Off)
    }

    fn with_quantization(quantization: LaunchQuantization) -> Self {
        let mut project = yeban_model::samples::filled_project();
        project.transport.launch_quantization = quantization;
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
            .map(|slot| (slot.track_index, slot.scene_index));
        let (empty_track, empty_scene) = empty
            .map(|(t, s)| {
                (
                    i32::try_from(t).unwrap_or(-1),
                    i32::try_from(s).unwrap_or(-1),
                )
            })
            .unwrap_or((-1, -1));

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
            track_id,
            placement_id,
        }
    }

    fn click(&mut self, track: usize, scene: usize) {
        self.port
            .refresh_tree(None)
            .expect("Session 视图必须能重抓控件树");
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

    fn pump(&self, quanta: usize) -> bool {
        let mut block = vec![0.0_f32; DEFAULT_BLOCK_FRAMES * 2];
        for _ in 0..quanta {
            {
                let mut engine = self.engine.borrow_mut();
                engine
                    .runtime_for_criteria()
                    .expect("控制驱动档")
                    .process_quantum(&mut block, 2);
            }
            if run_reader(&self.engine) {
                return true;
            }
        }
        false
    }
}

/// 从镜面读"逐格激发真的在响"；与引擎换代/事件处理同一条线程。
fn run_reader(engine: &Rc<RefCell<EngineHost>>) -> bool {
    engine.borrow().is_clip_launching() == Some(true)
}

#[test]
fn a_real_click_on_an_occupied_cell_launches_that_clip() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.engine.borrow().is_clip_launching(), Some(false));
    fixture.click(fixture.occupied_track, fixture.occupied_scene);
    let status = fixture.port.ui().get_session_clip_launch_status();
    assert!(
        status.starts_with("已排队") && status.contains(&fixture.clip_label),
        "真实点击必须回执目标片段名，实测 {status:?}"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_track_index(),
        i32::try_from(fixture.occupied_track).unwrap_or(-1)
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_scene_index(),
        i32::try_from(fixture.occupied_scene).unwrap_or(-1)
    );
    assert_eq!(
        fixture.port.ui().get_session_playing_track_index(),
        -1,
        "还没到量化点/还没渲染 ⇒ 不许提前写播放指示"
    );
    assert!(fixture.pump(4), "Off 档应在极少量子内真的开始播放");
    let probe = fixture
        .engine
        .borrow()
        .last_clip_launch_probe()
        .expect("成功激发必须留下过滤投影探针");
    assert_eq!(
        probe.clip_count, 1,
        "过滤快照只许留目标摆放，其他轨必须清空"
    );
    assert_eq!(probe.track_id, fixture.track_id);
    assert_eq!(probe.placement_id, fixture.placement_id);
    assert_eq!(
        fixture.port.ui().get_session_selected_track_index(),
        i32::try_from(fixture.occupied_track).unwrap_or(-1)
    );
    // 片段时值走完 ⇒ 真实指示自动回 false（不是状态行说了算）。
    let mut ended = false;
    for _ in 0..2_000 {
        fixture.pump(1);
        if fixture.engine.borrow().is_clip_launching() == Some(false) {
            ended = true;
            break;
        }
    }
    assert!(
        ended,
        "片段播完必须自动结束逐格激发（不许永久占着第二分支）"
    );
}

#[test]
fn bar_quantisation_waits_for_the_bar_line() {
    let mut fixture = Fixture::with_quantization(LaunchQuantization::Bar);
    fixture.click(fixture.occupied_track, fixture.occupied_scene);
    assert!(
        !fixture.pump(20),
        "Bar 档在 20 个量子（≈ 0.05 s）内就响 ⇒ 量化点被绕过"
    );
    assert!(
        fixture.pump(1_500),
        "Bar 档必须在小节线（120 bpm / 4-4 ⇒ 3840 tick = 750 量子）后生效"
    );
}

#[test]
fn an_empty_cell_click_is_loud_and_never_arms() {
    let mut fixture = Fixture::new();
    if fixture.empty_track < 0 {
        // 夹具没有空槽位时用一个确定越界的场景号走"格不存在"那条响亮路径。
        fixture.empty_track = 0;
        fixture.empty_scene = i32::try_from(fixture.view.borrow().scenes.len()).unwrap_or(999);
    }
    let (empty_track, empty_scene) = (
        usize::try_from(fixture.empty_track).unwrap_or(0),
        usize::try_from(fixture.empty_scene).unwrap_or(0),
    );
    if empty_scene < fixture.view.borrow().scenes.len() {
        fixture.click(empty_track, empty_scene);
    } else {
        // 越界路径不点真格（没有几何）；直接断言回执函数的分支由 UI 空态覆盖。
        fixture.port.ui().set_session_clip_launch_status("".into());
        fixture
            .port
            .ui()
            .invoke_clip_launch(fixture.empty_track, fixture.empty_scene);
    }
    let status = fixture.port.ui().get_session_clip_launch_status();
    assert!(
        status.contains("空槽位") || status.contains("不在当前工程"),
        "空槽位/不存在格必须响亮说明，实测 {status:?}"
    );
    assert_eq!(
        fixture.port.ui().get_session_selected_track_index(),
        -1,
        "空槽位不许谎报选中"
    );
    assert_eq!(fixture.port.ui().get_session_playing_track_index(), -1);
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(false),
        "空槽位不许武装任何激发"
    );
    assert!(!fixture.pump(2), "空槽位之后推量子也不许响");
}

#[test]
fn stop_clears_clip_launch_busy_and_same_slot_can_retrigger() {
    let mut fixture = Fixture::new();
    fixture.click(fixture.occupied_track, fixture.occupied_scene);
    assert!(fixture.pump(4), "Off 档首击必须在极少量子内真的开始播放");
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(true),
        "首击之后镜面必须报正在播放"
    );
    assert!(
        fixture.engine.borrow().is_auditioning(),
        "逐格激发用 audition 分支 ⇒ 忙碌位也必须为真"
    );

    let reading = fixture.engine.borrow_mut().stop();
    assert_eq!(
        reading.state,
        TransportState::Stopped,
        "Stop 必须落到停住态（本单不插入 Seek，既有走带语义不变）"
    );
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(false),
        "Stop 之后镜面必须报未在播放（格位不许继续显示正在播放）"
    );
    assert!(
        !fixture.engine.borrow().is_auditioning(),
        "Stop 必须同步结束 audition 忙碌位"
    );
    {
        let mut engine = fixture.engine.borrow_mut();
        let runtime = engine.runtime_for_criteria().expect("控制驱动档");
        assert!(
            !runtime.is_clip_launching(),
            "运行时原字段 clip_launch_active 必须为 false，⛔ 不能只靠镜面派生"
        );
        assert!(
            !runtime.is_auditioning(),
            "运行时 audition_active 必须为 false"
        );
        assert_eq!(runtime.clip_launch_end_frame(), None, "结束帧必须清掉");
    }

    // 同一格再次点击：不得被 Busy 拒绝；完整走一遍触发→停止→再触发。
    fixture.click(fixture.occupied_track, fixture.occupied_scene);
    let status = fixture.port.ui().get_session_clip_launch_status();
    assert!(
        status.starts_with("已排队") && status.contains(&fixture.clip_label),
        "Stop 后同一格必须能重新排队，实测 {status:?}"
    );
    assert!(fixture.pump(4), "Stop 后同一格必须能再次真的开始播放");
    assert_eq!(
        fixture.engine.borrow().is_clip_launching(),
        Some(true),
        "再触发之后镜面必须回到正在播放"
    );
}
