//! T-FIX-2005086（EQ-C）：四段通道 EQ 的**编辑 → 落盘 → 重开 → 渲染**联调判据。
//!
//! EQ-A/EQ-B 已分别落地设备契约与四段编辑面；本文件只钉端到端闭环：
//! 1. 真实 UI 回调装 EQ 并写四段（含 `eq_mid2_*`）；
//! 2. 走公开保存入口把**同一份权威工程**写成 `.yeban` 容器；
//! 3. 走公开打开入口重开，四段读数与落盘前逐字一致；
//! 4. 重开后的工程离线渲染 digest 与落盘前同值（渲染吃到同一份 EQ 参数）；
//! 5. 红对照：把重开工程四段增益归零后 digest 必须变 —— 证渲染不是“忽略 EQ 也同值”。

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};
use yeban_app::bridge::{BuiltinEffect, ViewState, builtin_effect_device, channel_eq_view};
use yeban_app::export_wav::WavExportOptions;
use yeban_app::render_core::render_project_f32_with_assets_under;
use yeban_app::save::save_archive_file;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::container::{ContainerLimits, ProjectArchive, read_project_container};
use yeban_model::project::YebanProjectV1;
use yeban_model::{EntityId, samples::filled_project, samples::filled_project_assets};

#[path = "../src/live_surface.rs"]
#[allow(dead_code)]
mod live;

use live::{LiveWiringOptions, build_live_ui_with};
use yeban_ui_test_port::port::Permission;

const NOW_MS: u64 = 1_700_000_000_000;
const FRAMES: u64 = 48_000;

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-eqc-{name}-{}-{}",
            std::process::id(),
            EntityId::new()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建夹具目录");
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn track_index_for(view: &ViewState, name: &str) -> usize {
    view.track_names()
        .iter()
        .position(|candidate| candidate == name)
        .unwrap_or_else(|| panic!("样本工程里找不到轨道 {name}"))
}

fn param(device: &yeban_model::project::DeviceDefinition, name: &str) -> f32 {
    device
        .params
        .iter()
        .find(|param| param.name == name)
        .unwrap_or_else(|| panic!("EQ 缺参数 {name}"))
        .value
}

fn render_digest(project: &YebanProjectV1) -> String {
    let assets = filled_project_assets();
    let options = WavExportOptions {
        frames: FRAMES,
        ..WavExportOptions::default()
    };
    render_project_f32_with_assets_under(project, options, None, &assets, None)
        .expect("工程必须能离线渲染")
        .digest
}

#[test]
fn four_band_edits_survive_save_reopen_and_render_the_same_audio() {
    let fixture = Fixture::new("roundtrip");
    let project = filled_project();
    let view = ViewState::from_project(&project).expect("投影");
    let index = track_index_for(&view, "Lead");
    let track_id = view.track_ids()[index].parse::<EntityId>().expect("ULID");
    let port = Rc::new(UndoPort::new(
        UndoSession::open("eq-c-2005086", "yeban-app", project.clone(), NOW_MS).expect("打开会话"),
    ));
    let live = build_live_ui_with(
        &project,
        &LiveWiringOptions {
            permission: Permission::Interactive,
            engine_quanta: 0,
            undo: Some(Rc::clone(&port)),
            ..LiveWiringOptions::default()
        },
    )
    .expect("真实界面 + Tier-1 执行面");
    let window: MainWindow = live.ui().clone_strong();

    // ① 编辑：入口装 EQ，四段逐段走 `.slint` 文本回调（与用户操作同一条路）。
    assert!(window.invoke_mixer_eq_enable(index as i32), "装 EQ");
    for (band, gain, freq, q) in [
        (0, "5.0", "90", ""),
        (1, "-4.0", "700", "1.20"),
        (2, "3.0", "4200", "0.90"),
        (3, "-1.5", "9000", ""),
    ] {
        assert!(
            window.invoke_mixer_eq_band_apply(
                index as i32,
                band,
                SharedString::from(gain),
                SharedString::from(freq),
                SharedString::from(q),
            ),
            "第 {} 段必须提交",
            band + 1
        );
    }

    let edited = port.try_project().expect("编辑后的权威工程");
    let edited_digest = render_digest(&edited);

    // ② 落盘：与 host 保存同一形状（工程 + 历史 + 样例资产），走公开保存入口。
    let archive = ProjectArchive {
        project: edited.clone(),
        history_dag: yeban_model::commit::encode_history_dag(&port.graph_arc()),
        proposals: port.proposals(),
        assets: filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    let path = fixture.0.join("eq-c.yeban");
    save_archive_file(&archive, &path).expect("保存四段 EQ 工程");

    // ③ 重开：容器字节回到内存，四段必须与落盘前同值。
    let bytes = std::fs::read(&path).expect("读回容器");
    let reopened_archive =
        read_project_container(&bytes, &ContainerLimits::default()).expect("容器可读");
    let reopened = reopened_archive.project;
    let reopened_track = &reopened.tracks[&track_id];
    let eq = reopened_track
        .devices
        .iter()
        .find(|device| {
            device
                .params
                .iter()
                .any(|param| param.name == "eq_low_gain")
        })
        .expect("重开后 EQ 设备仍在");
    for (name, expected) in [
        ("eq_low_gain", 5.0),
        ("eq_low_freq", 90.0),
        ("eq_mid_gain", -4.0),
        ("eq_mid_freq", 700.0),
        ("eq_mid_q", 1.2),
        ("eq_mid2_gain", 3.0),
        ("eq_mid2_freq", 4200.0),
        ("eq_mid2_q", 0.9),
        ("eq_high_gain", -1.5),
        ("eq_high_freq", 9000.0),
    ] {
        assert_eq!(param(eq, name), expected, "重开后 {name} 必须同值");
    }
    let reopened_view = channel_eq_view(reopened_track).expect("EQ 投影");
    assert_eq!(reopened_view.bands.len(), 4, "EQ 投影必须有四段");
    assert!(reopened_view.bands.iter().all(|band| band.connected));

    // ④ 渲染一致性：同一份 EQ 参数 ⇒ 重开后的离线渲染 digest 与落盘前相同。
    let reopened_digest = render_digest(&reopened);
    assert_eq!(
        reopened_digest, edited_digest,
        "重开工程的渲染 digest 必须与落盘前一致"
    );

    // ⑤ 红对照：四段增益归零后 digest 必须变 —— 否则渲染根本没吃 EQ 参数。
    let mut flat = reopened.clone();
    for device in &mut flat.tracks.get_mut(&track_id).expect("Lead").devices {
        for param in &mut device.params {
            if matches!(
                param.name.as_str(),
                "eq_low_gain" | "eq_mid_gain" | "eq_mid2_gain" | "eq_high_gain"
            ) {
                param.value = 0.0;
            }
        }
    }
    let flat_digest = render_digest(&flat);
    assert_ne!(
        flat_digest, edited_digest,
        "红对照：四段增益归零后渲染 digest 必须变化"
    );
}

/// 反证夹具本身可信：内置 EQ 必须带 `eq_mid2_*`，否则上面的第 4 段会假装接入。
#[test]
fn contract_eq_carries_second_mid_params() {
    let device = builtin_effect_device(BuiltinEffect::Eq).expect("内置 EQ");
    for name in ["eq_mid2_gain", "eq_mid2_freq", "eq_mid2_q"] {
        assert!(
            device.params.iter().any(|param| param.name == name),
            "契约 EQ 缺 {name}"
        );
    }
}
