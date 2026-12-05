//! ⭐ **混音台通道条横向可达性** —— 新下控制台在 15 轨夹具下把全部通道条放进视口。
//!
//! ## 历史（T-FIX-356 / 旧 `MixerConsole`）
//!
//! 旧实现把通道条按 `8 + 104px * i` 平铺，三块侧面板跟在轨道数之后；轨道一多，
//! 后面的通道条就被视口裁掉，必须用横向滚轮把 `Flickable` 的内容拉进来。那份滚轮
//! 判据（位移 / 夹紧 / 方向拒收 / 主控不动）与旧容器一起留在 `ui/console/mixer_console.slint`
//! 的 `if false : console_tabs := ConsoleTabs { … }` 兼容块里，**不再进运行时树**。
//!
//! ## 2026-12-04 复核（T-FIX-2005093）
//!
//! 新下控制台 `ui/lower_dock.slint` 已有**活的**混音台：`active-tab == "mixer"` 分支把
//! 每条轨渲染成 82px 固定通道条，按 6px 间距排在一个 `HorizontalLayout` 里；1440×900、
//! 15 轨夹具下全部 15 条（含第 14 条的推子 / M / S / 声相）都在树里，最右沿 1328px
//! 仍在窗口内。**新面没有横向滚动容器**：它不靠滚轮，靠固定宽度排布让 15 条全可见。
//! 因此本文件按活表面改写，证的是"新布局的可达性"，不是旧 `Flickable` 的滚轮语义。
//!
//! ## 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（15 轨 ⇒ 15 条全可达） | 模型 15 行、树里 15 条 `track-{0..14}-channel-strip`，每条 82×258，x 单调递增，末条右沿 ≤ 窗口宽 |
//! | ②（固定排布、无横向滚动） | `lower_dock.slint` 的通道条仍是 `for trk[tidx] in root.tracks` + `width: 82px`；唯一的 `Flickable` 是发送面板，且 `content-width: self.width`（不是轨道内容宽） |
//! | ③（末条控件与主控可达） | 第 0 / 14 条的 `dock-fader` / `mixer-mute-button` / `mixer-solo-button` / `pan` 全在树里；主控 `dock-master-fader` / `dock-master-mono` 在树里 |
//! | ④（演示工程 6 轨） | 6 条全可达，模型 6 行，不因轨数少而漂移 |
//! | ⑤（旧滚动面仍死） | `mixer-console` / 旧 `track-{i}-fader` / `module-export-midi-button` 都不在树里；旧 `mixer_console.slint` 的 `Flickable` / `content-width` 公式仍是休眠声明，`if false` 门未误开 |
//!
//! ## 怎么变红
//!
//! - 把通道条 `width: 82px` 改成 104px ⇒ 15 条总宽超出 1440，判据①的"末条右沿 ≤ 窗口宽"红；
//! - 删掉 `accessible-id: "track-" + ... + "-channel-strip"` ⇒ 判据①抓不到 15 条，红；
//! - 把固定排布换回 `Flickable` 且不再实例化通道条 ⇒ 判据① / ③ 红。
//!
//! ## 平台约束
//!
//! `slint::platform::set_platform` 线程局部、每线程一次 ⇒ 每个建窗口的 `#[test]` 只建一个
//! `LivePort`（与 `tests/arrangement_vertical_scroll.rs` 同款）。

#![allow(unused)]
use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::{EntityId, TrackKind, TrackV3, YebanProjectV1};
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::render::report_line;
use yeban_ui_test_port::tree::ControlTree;
use yeban_ui_test_port::{Size, UiTestPort};

const WINDOW: Size = Size::new(1440, 900);
const MIXER_TAB: i32 = 1;
/// 演示工程 6 条 + 9 条 MIDI 轨 = 15 条视图轨（主总线不进 `track-names`）。
const STRIPS: usize = 15;
/// 新下控制台的通道条几何（`lower_dock.slint`：width 82px、spacing 6px、padding 6px）。
const STRIP_W: i32 = 82;
const STRIP_GAP: i32 = 6;
const STRIP_PITCH: i32 = STRIP_W + STRIP_GAP;
const LOWER_DOCK: &str = include_str!("../ui/lower_dock.slint");
const MIXER_CONSOLE: &str = include_str!("../ui/console/mixer_console.slint");
const APP: &str = include_str!("../ui/app.slint");

fn project_with_9_extra_tracks() -> YebanProjectV1 {
    let mut project = demo_project();
    for index in 0..9 {
        let id = EntityId::new();
        project.tracks.insert(
            id,
            TrackV3 {
                id,
                name: format!("横滚通道 {index}"),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
    }
    project
}

struct Rig {
    port: LivePort<MainWindow>,
    strips: usize,
}

impl Rig {
    fn with_project(project: YebanProjectV1) -> Self {
        let view = ViewState::from_project(&project).expect("投影");
        let scene = DemoScene::from_view(&view);
        let port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            yeban_app::host::build_main_window_with_console_tab(&view, &scene, MIXER_TAB)
        })
        .expect("Tier-1 活窗口");
        let mut rig = Self {
            port,
            strips: view.tracks.len(),
        };
        rig.port.refresh_tree(None).expect("必须能抓控件树");
        rig
    }

    fn tree(&self) -> &ControlTree {
        self.port.tree()
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn bounds_of(&self, id: &str) -> yeban_ui_test_port::Rect {
        self.tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} 必须可寻址（当前 {} 个节点）", self.tree().len()))
            .bounds
            .unwrap_or_else(|| panic!("{id} 必须有几何"))
    }

    fn is_addressable(&self, id: &str) -> bool {
        self.tree().find_by_id(id).is_some()
    }

    fn track_names_rows(&self) -> usize {
        slint::Model::row_count(&self.ui().get_track_names())
    }

    /// 15 轨夹具下每条通道条都必须进树：序号、x、宽、右沿都能读。
    fn assert_all_strips_in_viewport(&self) {
        assert_eq!(self.strips, STRIPS, "夹具必须有 {STRIPS} 条视图轨");
        assert_eq!(
            self.track_names_rows(),
            STRIPS,
            "track-names 模型必须注入 {STRIPS} 行"
        );
        let first_x = self.bounds_of("track-0-channel-strip").x;
        let mut rightmost = 0;
        for index in 0..STRIPS {
            let id = format!("track-{index}-channel-strip");
            let bounds = self.bounds_of(&id);
            assert_eq!(
                i32::try_from(bounds.width).expect("宽"),
                STRIP_W,
                "`{id}` 宽仍是 {STRIP_W}px"
            );
            assert_eq!(
                bounds.x,
                first_x + STRIP_PITCH * i32::try_from(index).expect("下标"),
                "`{id}` 的 x 必须按固定 {STRIP_PITCH}px 步进（spacing {STRIP_GAP}px）"
            );
            rightmost = bounds.x + i32::try_from(bounds.width).expect("宽");
        }
        assert!(
            rightmost <= WINDOW.width as i32,
            "末条右沿 {rightmost}px 必须落在 {}-px 窗口内（新布局不靠横向滚动）",
            WINDOW.width
        );
    }
}

/// ①：15 轨 ⇒ 15 条全可达，固定步进，末条不出窗口。
#[test]
fn all_fifteen_channel_strips_are_addressable_in_the_live_mixer() {
    let rig = Rig::with_project(project_with_9_extra_tracks());
    rig.assert_all_strips_in_viewport();
    report_line(&format!(
        "[mixer] 15 轨：{} 条通道条全部可寻址；track-names={} 行",
        rig.strips,
        rig.track_names_rows()
    ));
}

/// ②：新面是固定 `HorizontalLayout`，没有围绕通道条的横向滚动容器。
#[test]
fn the_live_mixer_uses_a_fixed_strip_layout_without_horizontal_scroll() {
    let _rig = Rig::with_project(project_with_9_extra_tracks());
    assert_eq!(
        LOWER_DOCK
            .matches("for trk[tidx] in root.tracks : Rectangle {")
            .count(),
        1,
        "lower_dock 必须仍用 `for trk[tidx] in root.tracks` 平铺通道条"
    );
    assert!(
        LOWER_DOCK.contains("width: 82px;"),
        "通道条固定宽 82px 必须仍声明"
    );
    assert_eq!(
        LOWER_DOCK.matches("Flickable {").count(),
        1,
        "lower_dock 必须只有 1 个 Flickable（发送面板），通道条不在滚动容器里"
    );
    assert!(
        LOWER_DOCK.contains("content-width: self.width;"),
        "唯一 Flickable 的内容宽必须等于自身宽（发送面板，不是按轨数铺开的混音台）"
    );
    assert!(
        !LOWER_DOCK.contains("content-width: max("),
        "lower_dock 不许出现旧混音台的 `content-width: max(视口宽, 8 + 104n + 面板宽)`"
    );
    assert!(
        !LOWER_DOCK.contains("104px * root.track-names.length"),
        "lower_dock 不许出现旧侧面板跟随公式"
    );
}

/// ③：末条控件与主控都可达（不需要滚动就能操作）。
#[test]
fn the_last_strip_controls_and_the_master_are_addressable() {
    let rig = Rig::with_project(project_with_9_extra_tracks());
    for index in [0usize, STRIPS - 1] {
        for suffix in [
            "dock-fader",
            "mixer-mute-button",
            "mixer-solo-button",
            "mixer-arm-button",
            "pan",
        ] {
            let id = format!("track-{index}-{suffix}");
            assert!(
                rig.is_addressable(&id),
                "`{id}` 必须可寻址（末条不靠滚动即可达）"
            );
        }
    }
    assert!(
        rig.is_addressable("dock-master-fader"),
        "主控推子必须在树里"
    );
    assert!(
        rig.is_addressable("dock-master-mono"),
        "主控 MONO 必须在树里"
    );
    assert!(
        !rig.ui().get_master_name().is_empty(),
        "主控名模型必须注入活窗口"
    );
}

/// ④：演示工程 6 轨也全可达，模型行数 = 视图轨数。
#[test]
fn few_tracks_keep_every_strip_visible() {
    let rig = Rig::with_project(demo_project());
    assert_eq!(rig.strips, 6, "演示工程视图轨数必须是 6");
    assert_eq!(rig.track_names_rows(), 6, "演示工程模型必须 6 行");
    for index in 0..rig.strips {
        let id = format!("track-{index}-channel-strip");
        assert!(rig.is_addressable(&id), "`{id}` 必须可寻址");
    }
    for index in 0..rig.strips {
        assert!(
            !rig.is_addressable(&format!("track-{index}-fader")),
            "旧 `track-{index}-fader` 不许在活树里（旧 `MixerConsole` 仍被 `if false` 关着）"
        );
    }
}

/// ⑤：旧 `MixerConsole` 的滚动面仍是死代码，门的声明与休眠公式都还在。
#[test]
fn the_legacy_console_scroll_surface_stays_dead() {
    let rig = Rig::with_project(project_with_9_extra_tracks());
    assert!(
        APP.contains("if false : console_tabs := ConsoleTabs {"),
        "旧 `ConsoleTabs` 必须仍被 `if false` 门关着"
    );
    for id in [
        "mixer-console",
        "mixer-master-strip",
        "module-export-midi-button",
    ] {
        assert!(
            !rig.is_addressable(id),
            "旧节点 `{id}` 不许进活树（它只活在 `if false` 兼容块里）"
        );
    }
    assert_eq!(
        MIXER_CONSOLE.matches("Flickable {").count(),
        1,
        "旧 mixer_console 的休眠 `Flickable` 声明必须仍在"
    );
    assert!(
        MIXER_CONSOLE.contains("content-width: max(self.width,"),
        "旧内容宽公式必须仍是休眠声明（门重开时才恢复滚轮语义）"
    );
    assert!(
        MIXER_CONSOLE.contains("content-height: self.height;"),
        "旧纵向恒不可滚的声明必须仍在"
    );
}
