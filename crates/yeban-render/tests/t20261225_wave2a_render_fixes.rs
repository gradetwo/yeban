//! Wave 2A regression tests (P0-3, P1-9, P1-10):
//! - `tail_frames` extends output duration.
//! - `compensate_output_latency: true` trims leading latency so impulse onset stays aligned.
//! - Forced modulation stage (`mix = 0.0` automated upward) actually instantiates and processes.
//! - Every entry in `APPLIED_DEVICE_PARAM_NAMES` is recognized and automatable.

use std::collections::BTreeMap;

use yeban_dsp::clipper::ClipperParams;
use yeban_dsp::device_param::DeviceParamField;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, CurveType,
    DeviceDefinition, DeviceKind, EntityId, ParameterValue, RoutingEdge, RoutingGraph, RoutingKind,
    TrackV3, YebanProjectV1,
};
use yeban_render::automation::{
    APPLIED_DEVICE_PARAM_NAMES, device_param_automations, forced_insert_instances,
};
use yeban_render::inserts::project_inserts_with_forced_instances;
use yeban_render::render::{AudioSource, BlockContext, RenderError, RenderOptions, RenderPlan};

struct BufferSource {
    mono: Vec<f32>,
    position: usize,
}

impl BufferSource {
    fn new(mono: Vec<f32>) -> Self {
        Self { mono, position: 0 }
    }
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

fn single_track_graph(src: EntityId, master: EntityId) -> RoutingGraph {
    let edge_id = EntityId::new();
    let mut edges = BTreeMap::new();
    edges.insert(
        edge_id,
        RoutingEdge {
            id: edge_id,
            source_node: src,
            destination_node: master,
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    RoutingGraph {
        nodes: vec![src, master],
        edges,
    }
}

fn effect(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .iter()
            .map(|(n, v)| ParameterValue {
                name: (*n).to_owned(),
                value: *v,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

#[test]
fn tail_frames_and_output_latency_compensation_align_impulse() {
    let sr = 48_000_u32;
    let src = EntityId::new();
    let master = EntityId::new();
    let graph = single_track_graph(src, master);

    let track = TrackV3 {
        id: src,
        devices: vec![effect(
            "Clipper",
            &[("clipper_mix", 1.0), ("clipper_oversample", 4.0)],
        )],
        ..TrackV3::default()
    };

    let mut tracks = BTreeMap::new();
    tracks.insert(src, track);
    let inserts = project_inserts_with_forced_instances(&tracks, sr, 120.0, &Default::default());
    let expected_latency = ClipperParams {
        mix: 1.0,
        oversample: 4.0,
        ..ClipperParams::DEFAULT
    }
    .latency_frames() as usize;
    assert!(expected_latency > 0);

    let frames = 1024_u64;
    let impulse_at = 256_usize;
    let mut mono = vec![0.0_f32; frames as usize + 256];
    mono[impulse_at] = 0.5;

    let options = RenderOptions {
        tail_frames: 128,
        compensate_output_latency: true,
        ..RenderOptions::l1(frames, 2, sr, 1)
    };
    let latencies = yeban_render::render::track_latencies(&tracks, sr);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph, master, options, &latencies, &inserts,
    )
    .expect("compile");
    assert_eq!(plan.longest_path_frames() as usize, expected_latency);
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(src, Box::new(BufferSource::new(mono)));
    let out = plan.execute(sources).expect("execute");
    assert_eq!(out.frames, frames + 128, "tail_frames must extend output");

    let mut peak_frame = 0_usize;
    let mut peak_val = 0.0_f32;
    for f in 0..(out.frames as usize) {
        let v = out.samples[f * 2].abs();
        if v > peak_val {
            peak_val = v;
            peak_frame = f;
        }
    }
    assert!(
        peak_frame.abs_diff(impulse_at) <= 1,
        "output onset latency compensation must align impulse within 1 frame: got {peak_frame}, want {impulse_at}"
    );
}

#[test]
fn forced_modulation_with_zero_static_mix_activates_under_automation() {
    let sr = 48_000_u32;
    let src = EntityId::new();
    let master = EntityId::new();
    let graph = single_track_graph(src, master);

    let mut track = TrackV3 {
        id: src,
        devices: vec![effect(
            "Chorus",
            &[("chorus_mix", 0.0), ("chorus_depth_ms", 4.0)],
        )],
        ..TrackV3::default()
    };

    let target = AutomationTarget::DeviceParam {
        track_id: src,
        slot_index: 0,
        param_index: 0,
    };
    let mut points = BTreeMap::new();
    let p0 = AutomationPoint {
        id: EntityId::new(),
        tick: 0,
        value: 0.8,
        curve: CurveType::Hold,
    };
    points.insert(p0.id, p0);
    track.automation_lanes.insert(
        target,
        AutomationLane {
            target,
            points,
            read_enabled: true,
            write_mode: AutomationWriteMode::Off,
            domain: None,
            bound_device_id: None,
        },
    );

    let mut project = YebanProjectV1 {
        bpm: 120.0,
        ..Default::default()
    };
    project.tracks.insert(src, track);
    let autos = device_param_automations(&project, sr);
    let forced = forced_insert_instances(&autos);
    assert!(
        forced.modulation.contains(&src),
        "modulation automation must mark track forced"
    );
    let inserts = project_inserts_with_forced_instances(&project.tracks, sr, 120.0, &forced);
    assert!(
        inserts.get(&src).is_some_and(|c| c.is_forced_modulation()),
        "InsertChain must carry force_modulation flag"
    );

    let frames = 2048_u64;
    let mono: Vec<f32> = (0..frames)
        .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin())
        .collect();

    let mut plan_wet = RenderPlan::compile_with_latencies_and_inserts(
        &graph,
        master,
        RenderOptions::l1(frames, 2, sr, 1),
        &BTreeMap::new(),
        &inserts,
    )
    .expect("compile wet");
    for a in autos.get(&src).into_iter().flatten() {
        plan_wet.attach_device_param_automation(a.clone());
    }
    let mut s_wet: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    s_wet.insert(src, Box::new(BufferSource::new(mono.clone())));
    let out_wet = plan_wet.execute(s_wet).expect("exec wet");

    let mut plan_dry = RenderPlan::compile(&graph, master, RenderOptions::l1(frames, 2, sr, 1))
        .expect("compile dry");
    let mut s_dry: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    s_dry.insert(src, Box::new(BufferSource::new(mono)));
    let out_dry = plan_dry.execute(s_dry).expect("exec dry");

    assert_ne!(
        out_wet.digest, out_dry.digest,
        "automated chorus starting at static mix=0.0 must alter rendered output"
    );
}

#[test]
fn applied_device_param_names_are_all_automatable() {
    for name in APPLIED_DEVICE_PARAM_NAMES {
        let field = DeviceParamField::from_name(name)
            .unwrap_or_else(|| panic!("APPLIED_DEVICE_PARAM_NAMES entry `{name}` unknown"));
        assert!(
            field.is_automatable(),
            "APPLIED_DEVICE_PARAM_NAMES entry `{name}` is not automatable"
        );
    }
}
