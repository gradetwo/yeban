//! 判据：**节点级侧链键增益**在实时与离线两条路径上的口径必须分开钉住。
//!
//! 手册 ch07 侧链段写「离线渲染节点级与 lane 级都施加 `gain_db`，实时播放只有 lane
//! 级施加、节点级键恒单位增益 `1.0`」。这句话此前没有任何判据，改一处施加点就会静默
//! 漂移，所以这里用**同一个工程**对着两条路径各求一次值：
//!
//! * 实时（`yeban-engine`）：`RoutingPlan` 的节点级键路由只记「键源槽 → 目的槽」，
//!   没有增益通道（`LaneKeyRoute::key_gain` 只服务 lane 级）。把侧链边的 `gain_db`
//!   从 `None` 换成 `-6 dB`，键路由必须**逐槽不变** —— 即恒 `1.0`。
//! * 离线（`yeban-render`）：`RenderPlan` 把边 `gain_db` 换算成检波器看到的键增益
//!   （`render.rs`：`key_gain = gain_db.map_or(1.0, db_to_linear)`），键被衰减 ⇒ 闪避
//!   变浅 ⇒ 目的轨在键响时更响。用目的轨单音（4 kHz）的能量读这个差异，键源走 220 Hz，
//!   两条路径共用一个工程图。
//!
//! 红对照：把 `render.rs` 的键增益换算改成恒 `1.0`，`offline` 这条断言必红。

use std::collections::BTreeMap;

use yeban_engine::routing::RoutingPlan;
use yeban_engine::snapshot::TrackParams;
use yeban_model::{
    DeviceDefinition, DeviceKind, EntityId, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind,
    TrackKind, TrackV3,
};
use yeban_render::inserts::{project_inserts, statically_compressing_nodes};
use yeban_render::render::{AudioSource, BlockContext, RenderError, RenderOptions, RenderPlan};

/// 判据统一用 48 kHz / 120 BPM（与插入链判据同值）。
const SR: u32 = 48_000;
const BPM: f64 = 120.0;
/// 窗口 1 s：够压缩器完成起振与稳态闪避。
const FRAMES: usize = 48_000;
/// 键源单音（只在前 0.25 s 响）。
const KEY_HZ: f64 = 220.0;
const KEY_FRAMES: usize = 12_000;
/// 目的轨单音：高频，便于把它从混音里单独读出来。
const DEST_HZ: f64 = 4_000.0;

fn node(seed: u32) -> EntityId {
    let mut text = [b'0'; 26];
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    for position in 0..4 {
        text[25 - position] = ALPHABET[((seed >> (5 * position)) & 0x1F) as usize];
    }
    core::str::from_utf8(&text)
        .expect("ASCII")
        .parse()
        .expect("合法 ULID")
}

fn param(name: &str, value: f32) -> ParameterValue {
    ParameterValue {
        name: name.to_owned(),
        value,
        unit: None,
        param_id: None,
    }
}

/// 目的轨的通道条：压缩器开到足够狠，键一响就明显闪避。
fn ducker() -> DeviceDefinition {
    let params = [
        ("compressor_enabled", 1.0),
        ("threshold_db", -40.0),
        ("ratio", 20.0),
        ("knee_db", 0.0),
    ];
    DeviceDefinition {
        id: EntityId::new(),
        name: "Ducker".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| param(name, *value))
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

fn track(id: EntityId, devices: Vec<DeviceDefinition>) -> TrackV3 {
    TrackV3 {
        id,
        name: "t".to_owned(),
        devices,
        ..TrackV3::default()
    }
}

fn kinded(id: EntityId, kind: TrackKind) -> TrackV3 {
    TrackV3 {
        id,
        name: "t".to_owned(),
        kind,
        ..TrackV3::default()
    }
}

fn push_edge(edges: &mut BTreeMap<EntityId, RoutingEdge>, edge: RoutingEdge) {
    edges.insert(edge.id, edge);
}

fn edge(
    source_node: EntityId,
    destination_node: EntityId,
    kind: RoutingKind,
    gain_db: Option<f32>,
) -> RoutingEdge {
    RoutingEdge {
        id: EntityId::new(),
        source_node,
        destination_node,
        kind,
        gain_db,
        source_lane: None,
        dest_lane: None,
    }
}

/// 键源轨、目的轨各直连主总线，外加一条**节点级**侧链边（增益由调用方给）。
fn routing(
    key: EntityId,
    dest: EntityId,
    master: EntityId,
    sidechain_gain_db: Option<Option<f32>>,
) -> RoutingGraph {
    let mut edges = BTreeMap::new();
    push_edge(&mut edges, edge(key, master, RoutingKind::TrackToBus, None));
    push_edge(
        &mut edges,
        edge(dest, master, RoutingKind::TrackToBus, None),
    );
    if let Some(gain_db) = sidechain_gain_db {
        push_edge(&mut edges, edge(key, dest, RoutingKind::Sidechain, gain_db));
    }
    RoutingGraph {
        nodes: vec![master, key, dest],
        edges,
    }
}

/// 一段确定性的单声道正弦：`note_frames` 之后静音，首尾 5 ms 淡入淡出。
fn burst(freq: f64, note_frames: usize, amplitude: f32) -> Vec<f32> {
    let fade = (SR as usize / 200).max(1);
    (0..FRAMES)
        .map(|index| {
            if index >= note_frames {
                return 0.0;
            }
            let phase = 2.0 * core::f64::consts::PI * freq * index as f64 / f64::from(SR);
            let mut envelope = 1.0f64;
            if index < fade {
                envelope = 0.5 - 0.5 * (core::f64::consts::PI * index as f64 / fade as f64).cos();
            }
            let remaining = note_frames - index;
            if remaining < fade {
                envelope *=
                    0.5 - 0.5 * (core::f64::consts::PI * remaining as f64 / fade as f64).cos();
            }
            (amplitude as f64 * envelope * phase.sin()) as f32
        })
        .collect()
}

struct BufferSource {
    mono: Vec<f32>,
    position: usize,
}

impl AudioSource for BufferSource {
    fn render_block(&mut self, context: BlockContext, out: &mut [f32]) -> Result<(), RenderError> {
        for frame in 0..context.frames {
            let value = self.mono.get(self.position + frame).copied().unwrap_or(0.0);
            for channel in 0..context.channels {
                out[frame * context.channels + channel] = value;
            }
        }
        self.position += context.frames;
        Ok(())
    }
}

/// 左声道在 `freq` 上的 DFT 幅度平方（窗口内整数周期时无泄漏）。
fn tone_energy(samples: &[f32], start: usize, end: usize, freq: f64) -> f64 {
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    let length = (end - start) as f64;
    for frame in start..end {
        let sample = f64::from(samples[frame * 2]);
        let phase = 2.0 * core::f64::consts::PI * freq * (frame - start) as f64 / f64::from(SR);
        re += sample * phase.cos();
        im -= sample * phase.sin();
    }
    (re * re + im * im) / (length * length)
}

/// 同一张图在离线渲染里跑一遍，返回目的轨单音在键响窗口内的能量。
fn offline_dest_energy(sidechain_gain_db: Option<Option<f32>>) -> (f64, usize) {
    let key = node(1);
    let dest = node(2);
    let master = node(3);
    let graph = routing(key, dest, master, sidechain_gain_db);

    let mut tracks = BTreeMap::new();
    tracks.insert(key, kinded(key, TrackKind::Audio));
    tracks.insert(dest, track(dest, vec![ducker()]));
    let inserts = project_inserts(&tracks, SR, BPM);

    let options = RenderOptions::l1(FRAMES as u64, 2, SR, 0x1975).with_threads(1);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph,
        master,
        options,
        &BTreeMap::new(),
        &inserts,
    )
    .expect("离线图编译");
    plan.attach_key_armed_nodes(&statically_compressing_nodes(&tracks));

    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(
        key,
        Box::new(BufferSource {
            mono: burst(KEY_HZ, KEY_FRAMES, 0.6),
            position: 0,
        }),
    );
    sources.insert(
        dest,
        Box::new(BufferSource {
            mono: burst(DEST_HZ, FRAMES, 0.05),
            position: 0,
        }),
    );
    let evaluated = plan.key_evaluated_edge_ids();
    let output = plan.execute(sources).expect("离线渲染");
    (
        tone_energy(&output.samples, 6_000, 11_000, DEST_HZ),
        evaluated.len(),
    )
}

#[test]
fn realtime_node_key_gain_is_unity() {
    let key = node(1);
    let dest = node(2);
    let master = node(3);
    let tracks: BTreeMap<EntityId, TrackParams> = [
        (
            key,
            TrackParams::from_track(&kinded(key, TrackKind::Audio), 0),
        ),
        (
            dest,
            TrackParams::from_track(&track(dest, vec![ducker()]), 1),
        ),
    ]
    .into_iter()
    .collect();
    let order = [key, dest];

    let straight = RoutingPlan::compile(
        &routing(key, dest, master, Some(None)),
        master,
        &tracks,
        &order,
    );
    let dropped = RoutingPlan::compile(
        &routing(key, dest, master, Some(Some(-6.0))),
        master,
        &tracks,
        &order,
    );

    let source_slot = straight
        .key_tap_slot(&key)
        .expect("节点级侧链边的键源必须有抽头槽");
    let dest_slot = straight.slot_of(&dest).expect("目的轨必须在槽表里");
    assert_eq!(
        straight.key_route_at(dest_slot),
        Some(source_slot),
        "节点级键路由必须指向键源槽，否则这条判据没测到东西"
    );
    assert_eq!(
        straight.key_route_at(dest_slot),
        dropped.key_route_at(dest_slot),
        "实时节点级键没有增益通道：侧链边 gain_db 从 None 换成 -6 dB 后路由必须逐槽不变（恒 1.0）"
    );
    assert!(
        straight.lane_key_routes(&dest).is_empty(),
        "本工程只有节点级侧链边，不该冒出 lane 级键路由"
    );
}

#[test]
fn offline_node_key_gain_follows_edge() {
    let (baseline, baseline_edges) = offline_dest_energy(None);
    let (straight, straight_edges) = offline_dest_energy(Some(None));
    let (dropped, dropped_edges) = offline_dest_energy(Some(Some(-6.0)));
    println!(
        "目的轨单音能量：无侧链 = {baseline:.6e}（键边 {baseline_edges}）/ 键增益 0 dB = {straight:.6e}（{straight_edges}）/ −6 dB = {dropped:.6e}（{dropped_edges}）"
    );
    assert!(
        straight_edges == 1 && dropped_edges == 1,
        "两条侧链边都必须挂到检波器上（0 dB {straight_edges} 条、−6 dB {dropped_edges} 条）"
    );
    assert!(
        baseline > straight * 1.2,
        "键响时目的轨必须被明显闪避（无侧链 {baseline:.6e} vs 0 dB 键 {straight:.6e}）"
    );
    assert!(
        dropped > straight * 1.2,
        "离线侧链键必须按 gain_db 衰减：−6 dB 的键应当让闪避变浅、目的轨明显更响（实得 {:.2}×）",
        dropped / straight
    );
}
