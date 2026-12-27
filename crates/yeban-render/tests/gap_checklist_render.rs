//! 能力缺口清单（#1 / #2 / #4）离线渲染端到端回归测试。

use std::collections::BTreeMap;
use std::f32::consts::PI;

use yeban_model::{
    DeviceDefinition, DeviceKind, EntityId, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind,
    TrackV3,
};
use yeban_render::inserts::project_inserts;
use yeban_render::render::{
    AudioSource, BlockContext, RenderError, RenderOptions, RenderOutput, RenderPlan,
};

const SR: u32 = 48_000;

struct MultiToneSource {
    freqs: &'static [f32],
    amp: f32,
}

impl AudioSource for MultiToneSource {
    fn render_block(
        &mut self,
        context: BlockContext,
        output: &mut [f32],
    ) -> Result<(), RenderError> {
        for frame in 0..context.frames {
            let t = (context.first_frame + frame as u64) as f32 / context.sample_rate as f32;
            let mut s = 0.0_f32;
            for &f in self.freqs {
                s += (2.0 * PI * f * t).sin();
            }
            let sample = self.amp * s;
            let base = frame * context.channels;
            for ch in 0..context.channels {
                output[base + ch] = sample;
            }
        }
        Ok(())
    }
}

fn effect(params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "FX".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(name, value)| ParameterValue {
                name: (*name).to_owned(),
                value: *value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

fn render_two_tracks(master_devices: Vec<DeviceDefinition>, amp_each: f32) -> RenderOutput {
    let track_a = EntityId::new();
    let track_b = EntityId::new();
    let master = EntityId::new();

    let mut tracks = BTreeMap::new();
    tracks.insert(
        track_a,
        TrackV3 {
            id: track_a,
            name: "TrackA".to_owned(),
            ..TrackV3::default()
        },
    );
    tracks.insert(
        track_b,
        TrackV3 {
            id: track_b,
            name: "TrackB".to_owned(),
            ..TrackV3::default()
        },
    );
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            devices: master_devices,
            ..TrackV3::default()
        },
    );

    let mut edges = BTreeMap::new();
    for src in [track_a, track_b] {
        let id = EntityId::new();
        edges.insert(
            id,
            RoutingEdge {
                id,
                source_node: src,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    let graph = RoutingGraph {
        nodes: vec![track_a, track_b, master],
        edges,
    };

    let inserts = project_inserts(&tracks, SR, 120.0);
    let latencies = BTreeMap::new();
    let options = RenderOptions::l1(4096, 2, SR, 0x155);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph, master, options, &latencies, &inserts,
    )
    .expect("compile render plan");

    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(
        track_a,
        Box::new(MultiToneSource {
            freqs: &[60.0, 800.0],
            amp: amp_each,
        }),
    );
    sources.insert(
        track_b,
        Box::new(MultiToneSource {
            freqs: &[60.0, 800.0],
            amp: amp_each,
        }),
    );

    plan.execute(sources).expect("render")
}

/// 缺口 #1 & #2 离线渲染端到端复现（对应夜半缺口清单复现脚本）：
/// 1) `eq_mid3_gain=+12, eq_mid3_freq=800` 不再被静默丢弃（maxdiff > 0）；
/// 2) `eq_mid_freq=60` 与 `eq_mid_freq=200` 产生明确差异（maxdiff > 0）。
#[test]
fn gap1_and_gap2_offline_render_mid3_and_60hz_are_active() {
    let base = render_two_tracks(vec![], 0.1);
    let mid3 = render_two_tracks(
        vec![effect(&[
            ("eq_enabled", 1.0),
            ("eq_mid3_gain", 12.0),
            ("eq_mid3_freq", 800.0),
            ("eq_mid3_q", 1.0),
        ])],
        0.1,
    );
    let mid_60 = render_two_tracks(
        vec![effect(&[
            ("eq_enabled", 1.0),
            ("eq_mid_gain", 12.0),
            ("eq_mid_freq", 60.0),
            ("eq_mid_q", 1.0),
        ])],
        0.1,
    );
    let mid_200 = render_two_tracks(
        vec![effect(&[
            ("eq_enabled", 1.0),
            ("eq_mid_gain", 12.0),
            ("eq_mid_freq", 200.0),
            ("eq_mid_q", 1.0),
        ])],
        0.1,
    );

    let maxdiff_mid3 = base
        .samples
        .iter()
        .zip(&mid3.samples)
        .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));
    let maxdiff_60_vs_200 = mid_60
        .samples
        .iter()
        .zip(&mid_200.samples)
        .fold(0.0_f32, |m, (&a, &b)| m.max((a - b).abs()));

    assert!(
        maxdiff_mid3 > 0.05,
        "eq_mid3 应生效而不是被静默丢弃, maxdiff={maxdiff_mid3}"
    );
    assert!(
        maxdiff_60_vs_200 > 0.05,
        "eq_mid_freq=60 与 200 不应被钳成一致, maxdiff={maxdiff_60_vs_200}"
    );
}

/// 缺口 #4：分轨求和 >0 dBFS 进入母带链前保持 f32 无削波，并准确上报 `pre_master_peak > 1.0`，
/// 而母带限幅器把最终输出压回 ceiling 以内。
#[test]
fn gap4_render_preserves_pre_master_f32_headroom_and_reports_peak() {
    let out = render_two_tracks(
        vec![effect(&[
            ("limiter_threshold_db", -1.0),
            ("limiter_ceiling_db", -1.0),
            ("limiter_release_ms", 50.0),
            ("limiter_lookahead_ms", 1.0),
        ])],
        0.55,
    );
    let post_peak = out.samples.iter().fold(0.0_f32, |m, &s| m.max(s.abs()));

    assert!(
        out.pre_master_peak > 1.8,
        "pre_master_peak 应如实反映 >0 dBFS 的分轨求和峰值, 实测 {}",
        out.pre_master_peak
    );
    assert!(
        post_peak < 1.0,
        "母带限幅后最终输出应低于 0 dBFS, 实测 {post_peak}"
    );
}

/// 缺口 #10：`NOMINAL_GAIN_MAX_DB` 放宽至 +24 dB（`TrackVolume` / `SendGain` 域），
/// 且通道条 `output_gain_db` 上限放宽至 +36 dB（离线渲染中 +30 dB 不再被钳在 +24 dB）。
#[test]
fn gap10_track_volume_domain_and_strip_gain_headroom_expanded() {
    assert!((yeban_model::NOMINAL_GAIN_MAX_DB - 24.0).abs() < 1e-6);

    let track_id = EntityId::new();
    let vol_domain = yeban_model::AutomationTarget::TrackVolume { track_id }
        .nominal_domain()
        .expect("TrackVolume 必有固有值域");
    assert!(
        (vol_domain.max() - 24.0).abs() < 1e-6,
        "TrackVolume 固有值域上界应为 +24 dB, 实测 {}",
        vol_domain.max()
    );
    let send_domain = yeban_model::AutomationTarget::SendGain {
        track_id,
        edge_id: EntityId::new(),
    }
    .nominal_domain()
    .expect("SendGain 必有固有值域");
    assert!(
        (send_domain.max() - 24.0).abs() < 1e-6,
        "SendGain 固有值域上界应为 +24 dB, 实测 {}",
        send_domain.max()
    );

    let out_24 = render_two_tracks(vec![effect(&[("output_gain_db", 24.0)])], 0.005);
    let out_30 = render_two_tracks(vec![effect(&[("output_gain_db", 30.0)])], 0.005);
    let peak_24 = out_24.samples.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let peak_30 = out_30.samples.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let ratio = peak_30 / peak_24;
    let expected_ratio = 10.0_f32.powf(6.0 / 20.0);
    assert!(
        (ratio - expected_ratio).abs() < 0.05,
        "+30 dB 相对 +24 dB 应再提升约 +6 dB (x{expected_ratio:.3}), 实测 x{ratio:.3}"
    );
}
