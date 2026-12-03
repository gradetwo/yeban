//! T-FIX-529：**未落地自动化泳道的角标必须进 GUI**（不只在 `--headless` 文本行里）。
//!
//! 修前：`engine_host` 有统一的未落地分类与 breakdown，`--headless` 的
//! `automation-engine:` 行消费它，但 `host` 与 `.slint` 对它**零引用** ⇒ 泳道角标
//! 不画未落地，用户听到的与导出的不一致、界面无提示。
//!
//! 本单把分类接到角标上：`AutomationLaneView::unapplied`（与
//! [`yeban_app::engine_host::unapplied_automation_lanes`] 同一个谓词）→
//! `ViewState::automation_lane_unapplied()` → `host::apply_view` 注入
//! `automation-lane-unapplied` → `arrangement.slint` 在角标后拼
//! @tr("未落地（仅导出）")，并以 `accessible-value` 挂在泳道元素上
//! （D-UI-9 同款：人看得见 ≠ 自动化读得到）。
//!
//! 判据（与简报验收逐条对应）：
//!
//! | 判据 | 测试 |
//! | :--- | :--- |
//! | 角标的未落地标记数按 `send-gain` / `device-param` / `macro` / `midi-cc` 四列与 breakdown 逐条相等（总数也相等） | [`unapplied_flags_match_the_breakdown_per_category`] |
//! | `--headless` 行的四列与 breakdown 相等（headless 行与 GUI 同源：同一分类函数） | [`headless_line_fields_equal_the_breakdown`] |
//! | 活界面里：未落地泳道的角标文本含「未落地（仅导出）」，已落地 / 关掉的泳道不含（走运行时控件树，不查源码字符串） | [`live_badges_carry_the_unapplied_marker`] |
//!
//! ⚠ 单个 Slint 测试：Slint 平台每线程只能装一次，本文件只有一个碰窗口的测试。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slint::ComponentHandle as _;
use slint::Model as _;
use yeban_app::automation::AutomationLaneView;
use yeban_app::bridge::{ViewState, demo_id, demo_project};
use yeban_app::cli;
use yeban_app::engine_host::{automation_lane_is_unapplied, unapplied_automation_lanes};
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_model::container::write_project_container;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
    DeviceDefinition, DeviceKind, EntityId, MacroParameter, ParameterValue, RoutingKind,
    YebanProjectV1,
};
use yeban_ui_test_port::LivePort;
use yeban_ui_test_port::image::Size;
use yeban_ui_test_port::port::Permission;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 临时目录（`Drop` 删掉自己；工作树里不留临时文件）。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-529-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 演示工程里身份序第一条非主总线轨（`#259` 的夹具只用它挂泳道）。
fn first_track(project: &YebanProjectV1) -> EntityId {
    *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("演示工程必须有非主总线轨")
}

/// 演示工程里身份序第二条非主总线轨（给"关掉的泳道"用：同一目标键不能在同一轨上出现两次）。
fn second_track(project: &YebanProjectV1) -> EntityId {
    *project
        .tracks
        .keys()
        .filter(|id| **id != project.master_bus_track_id)
        .nth(1)
        .expect("演示工程必须有两条非主总线轨")
}

/// 把一条边的 kind 改成 `Sidechain`（⭐ `#261` 的"**没有实时落点**"夹具）。
fn make_sidechain(project: &mut YebanProjectV1, edge: EntityId) {
    let edge = project
        .routing_graph
        .edges
        .get_mut(&edge)
        .expect("夹具引用的边必须存在");
    edge.kind = RoutingKind::Sidechain;
}

/// 往一条轨上挂一条泳道（一个点；`read_enabled` 由调用方给）。
fn insert_lane(
    project: &mut YebanProjectV1,
    track_id: EntityId,
    target: AutomationTarget,
    value: f32,
    read_enabled: bool,
) {
    let point = AutomationPoint {
        id: EntityId::new(),
        tick: 0,
        value,
        curve: CurveType::Linear,
    };
    project
        .tracks
        .get_mut(&track_id)
        .expect("目标轨必须在")
        .automation_lanes
        .insert(
            target,
            AutomationLane {
                target,
                points: BTreeMap::from([(point.id, point)]),
                read_enabled,
                write_mode: AutomationWriteMode::Off,
                domain: None,
            },
        );
}

/// 一台内置**效果器**（⚠ 必须是 `InternalEffect`：`strip_source_index` 的规则 2
/// 排除内置乐器，演示夹具那台 `Yeban PolySynth` 正因如此永远落不了地）。
fn effect(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(param, value)| ParameterValue {
                name: (*param).to_owned(),
                value: *value,
                unit: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

/// 往某台设备的某个旋钮上挂一条**开着**的 `DeviceParam` 泳道（一个点，`−6 dB`）。
fn insert_device_lane(
    project: &mut YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
    read_enabled: bool,
) {
    insert_lane(
        project,
        track_id,
        AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        },
        -6.0,
        read_enabled,
    );
}

/// 角标矩阵夹具：四列各一、已落地与关掉的对照都在同一份工程里。
///
/// | 泳道 | 目标 | 预期 |
/// | :--- | :--- | :--- |
/// | SendGain 未落地 | R2 边（改侧链） | 标 |
/// | SendGain 已落地 | R1 边（普通 `TrackToBus`） | 不标 |
/// | SendGain 关掉 | 另一条轨、R1 边、`read_enabled:false` | 不标 |
/// | Macro | `macro_index: 0`（夹具先补一条宏） | 标 |
/// | MidiCc | controller 7 | 标 |
/// | DeviceParam 未落地 | `(0, 1)` = `threshold_db` | 标 |
/// | DeviceParam 已落地 | `(0, 0)` = 来源设备的 `output_gain_db` | 不标 |
/// | 演示工程自带 | `TrackVolume` / `TrackPan` 各一条（已落地） | 不标 |
/// | 演示工程自带 | `DeviceParam` 一条（`read_enabled:false`） | 不标 |
///
/// 预期 breakdown：`send-gain=1 device-param=1 macro=1 midi-cc=1`，总数 4。
fn build_matrix_project() -> YebanProjectV1 {
    let mut project = demo_project();
    let track = first_track(&project);
    let other = second_track(&project);

    make_sidechain(&mut project, demo_id("R2"));
    insert_lane(
        &mut project,
        track,
        AutomationTarget::SendGain {
            track_id: track,
            edge_id: demo_id("R2"),
        },
        -6.0,
        true,
    );
    insert_lane(
        &mut project,
        track,
        AutomationTarget::SendGain {
            track_id: track,
            edge_id: demo_id("R1"),
        },
        -6.0,
        true,
    );
    insert_lane(
        &mut project,
        other,
        AutomationTarget::SendGain {
            track_id: other,
            edge_id: demo_id("R1"),
        },
        -6.0,
        false,
    );

    // Macro 目标校验要求 `macro_index < track.macros.len()` ⇒ 先补一条宏。
    project
        .tracks
        .get_mut(&track)
        .expect("目标轨必须在")
        .macros
        .push(MacroParameter::default());
    insert_lane(
        &mut project,
        track,
        AutomationTarget::Macro {
            track_id: track,
            macro_index: 0,
        },
        0.5,
        true,
    );
    insert_lane(
        &mut project,
        track,
        AutomationTarget::MidiCc {
            track_id: track,
            controller: 7,
            channel: None,
        },
        64.0,
        true,
    );

    // DeviceParam 两臂（S1 同款两台设备链）：槽位 0 = 通道条来源。
    project
        .tracks
        .get_mut(&track)
        .expect("目标轨必须在")
        .devices = vec![
        effect(
            "通道条",
            &[
                ("output_gain_db", 0.0),
                ("threshold_db", -20.0),
                ("fader_db", 0.0),
            ],
        ),
        effect("混响", &[("output_gain_db", 0.0), ("room_size", 0.5)]),
    ];
    insert_device_lane(&mut project, track, 0, 0, true);
    insert_device_lane(&mut project, track, 0, 1, true);

    project.validate().expect("夹具工程必须合法");
    project
}

/// 取一行里 `key=value` 的 `value`（到下一个空白为止；与 CLI 判据同一口径）。
fn field(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

/// 投影里按目标找泳道。
fn lane_for(view: &ViewState, target: AutomationTarget) -> &AutomationLaneView {
    view.automation_lanes
        .iter()
        .find(|lane| lane.target == target)
        .unwrap_or_else(|| panic!("投影里必须有目标 {target:?} 的泳道"))
}

/// 判据 ①：角标的未落地标记数按四列与 breakdown 逐条相等（总数也相等）。
///
/// 逐条钉：四列各一的未落地泳道标、已落地与关掉的对照不标；DeviceParam 两臂
/// 各自一标一不标（`output_gain_db` 落地、`threshold_db` 不落地）。
#[test]
fn unapplied_flags_match_the_breakdown_per_category() {
    let project = build_matrix_project();
    let breakdown = unapplied_automation_lanes(&project);
    assert_eq!(breakdown.send_gain, 1, "R2 侧链边一条");
    assert_eq!(breakdown.device_param, 1, "threshold_db 一条");
    assert_eq!(breakdown.macro_lanes, 1, "Macro 一条");
    assert_eq!(breakdown.midi_cc, 1, "MidiCc 一条");
    assert_eq!(breakdown.total(), 4);

    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let track = first_track(&project);
    let other = second_track(&project);

    // 逐条：标的四条。
    assert!(
        lane_for(
            &view,
            AutomationTarget::SendGain {
                track_id: track,
                edge_id: demo_id("R2"),
            },
        )
        .unapplied,
        "侧链边的 SendGain 必须标未落地"
    );
    assert!(
        lane_for(
            &view,
            AutomationTarget::Macro {
                track_id: track,
                macro_index: 0,
            },
        )
        .unapplied,
        "Macro 必须标未落地"
    );
    assert!(
        lane_for(
            &view,
            AutomationTarget::MidiCc {
                track_id: track,
                controller: 7,
                channel: None,
            },
        )
        .unapplied,
        "MidiCc 必须标未落地"
    );
    assert!(
        lane_for(
            &view,
            AutomationTarget::DeviceParam {
                track_id: track,
                slot_index: 0,
                param_index: 1,
            },
        )
        .unapplied,
        "threshold_db 必须标未落地"
    );

    // 逐条：不标的对照（已落地 ×3、关掉 ×2、演示自带 DeviceParam 关掉 ×1）。
    assert!(
        !lane_for(
            &view,
            AutomationTarget::SendGain {
                track_id: track,
                edge_id: demo_id("R1"),
            },
        )
        .unapplied,
        "有落点的 SendGain 不得标"
    );
    assert!(
        !lane_for(
            &view,
            AutomationTarget::SendGain {
                track_id: other,
                edge_id: demo_id("R1"),
            },
        )
        .unapplied,
        "关掉的泳道不得标"
    );
    assert!(
        !lane_for(
            &view,
            AutomationTarget::DeviceParam {
                track_id: track,
                slot_index: 0,
                param_index: 0,
            },
        )
        .unapplied,
        "来源设备的 output_gain_db 已落地，不得标"
    );
    for lane in view.automation_lanes.iter().filter(|lane| {
        matches!(
            lane.target,
            AutomationTarget::TrackVolume { .. } | AutomationTarget::TrackPan { .. }
        )
    }) {
        assert!(
            !lane.unapplied,
            "音量 / 声相已落地，不得标：{:?}",
            lane.target
        );
    }

    // 按列数：标 `true` 的泳道数与 breakdown 各列逐条相等（⛔ 不是只看总数）。
    let flagged = |matches: fn(&AutomationTarget) -> bool| {
        view.automation_lanes
            .iter()
            .filter(|lane| lane.unapplied && matches(&lane.target))
            .count() as u64
    };
    assert_eq!(
        flagged(|target| matches!(target, AutomationTarget::SendGain { .. })),
        breakdown.send_gain,
        "角标的 send-gain 数必须等于 breakdown.send_gain"
    );
    assert_eq!(
        flagged(|target| matches!(target, AutomationTarget::DeviceParam { .. })),
        breakdown.device_param,
        "角标的 device-param 数必须等于 breakdown.device_param"
    );
    assert_eq!(
        flagged(|target| matches!(target, AutomationTarget::Macro { .. })),
        breakdown.macro_lanes,
        "角标的 macro 数必须等于 breakdown.macro_lanes"
    );
    assert_eq!(
        flagged(|target| matches!(target, AutomationTarget::MidiCc { .. })),
        breakdown.midi_cc,
        "角标的 midi-cc 数必须等于 breakdown.midi_cc"
    );
    assert_eq!(
        view.automation_lanes
            .iter()
            .filter(|lane| lane.unapplied)
            .count() as u64,
        breakdown.total(),
        "角标总数必须等于 breakdown.total()"
    );

    // 注入数组与投影同序同长（宿主只搬运，不另算）。
    assert_eq!(
        view.automation_lane_unapplied(),
        view.automation_lanes
            .iter()
            .map(|lane| lane.unapplied)
            .collect::<Vec<_>>(),
        "automation_lane_unapplied() 必须与投影逐条相等"
    );

    // 角标谓词与计数谓词是同一个函数：对工程里每条泳道，谓词结果必须等于投影里的标记。
    for track in project.tracks.values() {
        for lane in track.automation_lanes.values() {
            let flagged = view
                .automation_lanes
                .iter()
                .find(|view_lane| view_lane.target == lane.target)
                .map(|view_lane| view_lane.unapplied);
            assert_eq!(
                automation_lane_is_unapplied(&project, lane),
                flagged.unwrap_or(false),
                "谓词与投影对目标 {:?} 必须同答（主总线轨的泳道不进投影，取 false）",
                lane.target
            );
        }
    }
}

/// 判据 ②：`--headless` 行的四列与 breakdown 相等（headless 行与 GUI 同源）。
/// T-FIX-1882 起完整行只在 `--debug` 档出现，故本判据走 `--debug` 档取行。
#[test]
fn headless_line_fields_equal_the_breakdown() {
    let scratch = Scratch::new("cli");
    let project = build_matrix_project();
    let breakdown = unapplied_automation_lanes(&project);
    assert_eq!(breakdown.total(), 4, "夹具前提：四列各一");

    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let archive = write_project_container(&project, b"", &assets).expect("写出容器");
    let path = scratch.dir.join("matrix.yeban");
    std::fs::write(&path, &archive).expect("写容器文件");

    let options = cli::parse(&[
        "--open".to_owned(),
        path.display().to_string(),
        "--headless".to_owned(),
        // T-FIX-1882（尖端漂移）：完整 `automation-engine:` 行只在 `--debug` /
        // `--log-file` / 调试汇点档出现，默认档只给一句 `automation:` 用户提示；
        // 字段口径不变，故判据走 `--debug` 档取行。
        "--debug".to_owned(),
    ])
    .expect("解析");
    let lines = cli::run_batch(&options).expect("无头批处理必须成功");
    let line = lines
        .iter()
        .find(|line| line.starts_with("automation-engine:"))
        .unwrap_or_else(|| panic!("缺 automation-engine: 行:\n{}", lines.join("\n")));
    println!("### {line}");

    assert_eq!(
        field(line, "unapplied-lanes").as_deref(),
        Some("4"),
        "{line}"
    );
    assert_eq!(field(line, "send-gain").as_deref(), Some("1"), "{line}");
    assert_eq!(field(line, "device-param").as_deref(), Some("1"), "{line}");
    assert_eq!(field(line, "macro").as_deref(), Some("1"), "{line}");
    assert_eq!(field(line, "midi-cc").as_deref(), Some("1"), "{line}");
}

/// 判据 ③：活界面里未落地泳道的角标文本含「未落地（仅导出）」，已落地 / 关掉的不含。
///
/// 走运行时控件树：泳道元素的 `accessible-value` 就是角标的合成文本
/// （D-UI-9 同款通道），`window.get_automation_lane_unapplied()` 只作注入侧的复核。
#[test]
fn live_badges_carry_the_unapplied_marker() {
    let project = build_matrix_project();
    let view = ViewState::from_project(&project).expect("工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let mut port = LivePort::new(size, Permission::ReadOnly, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    let ui = port.ui().clone_strong();

    // 注入侧复核：窗口上的 bool 数组与投影逐条相等。
    let injected: Vec<bool> = ui.get_automation_lane_unapplied().iter().collect();
    assert_eq!(
        injected,
        view.automation_lane_unapplied(),
        "窗口上的 automation-lane-unapplied 必须与投影逐条相等"
    );

    // 渲染侧：每条泳道的角标文本（accessible-value）含标记 ⟺ 未落地。
    let tree = port.refresh_tree(None).expect("必须能重抓控件树");
    for lane in &view.automation_lanes {
        let node = tree
            .find_by_id(&lane.element_id)
            .unwrap_or_else(|| panic!("运行时控件树里找不到泳道 `{}`", lane.element_id));
        let value = node.value.clone().unwrap_or_else(|| {
            panic!(
                "泳道 `{}` 必须声明 accessible-value（角标文本）",
                lane.element_id
            )
        });
        if lane.unapplied {
            assert!(
                value.contains("未落地（仅导出）") || value.contains("Not applied (export only)"),
                "未落地泳道 `{}` 的角标必须含标记，实得 `{value}`",
                lane.element_id
            );
        } else {
            assert!(
                !value.contains("未落地") && !value.contains("Not applied"),
                "已落地 / 关掉的泳道 `{}` 不得带未落地标记，实得 `{value}`",
                lane.element_id
            );
        }
    }
}
