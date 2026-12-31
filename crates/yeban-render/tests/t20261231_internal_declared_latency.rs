//! ISS-MYA8UWM3-45E6AC: an InternalEffect declaring `latency_samples`
//! (params empty, so no DSP stage delays the signal) must not delete the
//! musical onset in an offline render. The declared latency has to be
//! realised as chain delay so PDC onset trim restores the onset intact,
//! on a source track and on the master alike; a bypassed declaration
//! must stay inert.

use std::collections::BTreeMap;

use yeban_model::{
    DeviceDefinition, DeviceKind, EntityId, RoutingEdge, RoutingGraph, RoutingKind, TrackKind,
    TrackV3,
};
use yeban_render::inserts::project_inserts;
use yeban_render::render::{
    AudioSource, BlockContext, RenderError, RenderOptions, RenderPlan, track_latencies,
};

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

fn declared_device(latency_samples: u32, bypassed: bool) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: "Declared".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed,
        params: Vec::new(),
        latency_samples,
        plugin: None,
        ir_asset: None,
    }
}

/// Render an impulse at frame 10 through one source track into master,
/// with the declared-latency device placed on `on_master`'s track or the
/// source track. Returns (peak frame, peak value, pre-master peak,
/// longest path frames).
fn render_impulse(latency: u32, bypassed: bool, on_master: bool) -> (usize, f32, f32, u32) {
    let sr = 48_000_u32;
    let src = EntityId::new();
    let master = EntityId::new();
    let device = declared_device(latency, bypassed);
    let src_track = TrackV3 {
        id: src,
        devices: if on_master {
            Vec::new()
        } else {
            vec![device.clone()]
        },
        ..TrackV3::default()
    };
    let master_track = TrackV3 {
        id: master,
        kind: TrackKind::Master,
        devices: if on_master { vec![device] } else { Vec::new() },
        ..TrackV3::default()
    };
    let mut tracks = BTreeMap::new();
    tracks.insert(src, src_track);
    tracks.insert(master, master_track);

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
    let graph = RoutingGraph {
        nodes: vec![src, master],
        edges,
    };

    let frames = 512_u64;
    let options = RenderOptions {
        compensate_output_latency: true,
        ..RenderOptions::l1(frames, 2, sr, 1)
    };
    let latencies = track_latencies(&tracks, sr);
    let inserts = project_inserts(&tracks, sr, 120.0);
    let mut plan = RenderPlan::compile_with_latencies_and_inserts(
        &graph, master, options, &latencies, &inserts,
    )
    .expect("compile");
    let longest = plan.longest_path_frames();

    let mut mono = vec![0.0_f32; frames as usize + latency as usize + 64];
    mono[10] = 0.5;
    let mut sources: BTreeMap<EntityId, Box<dyn AudioSource>> = BTreeMap::new();
    sources.insert(src, Box::new(BufferSource { mono, position: 0 }));
    let out = plan.execute(sources).expect("execute");
    assert_eq!(out.frames, frames);
    let (peak_frame, peak) = (0..out.frames as usize)
        .map(|frame| (frame, out.samples[frame * 2].abs()))
        .fold((0_usize, 0.0_f32), |(bf, bv), (frame, value)| {
            if value > bv { (frame, value) } else { (bf, bv) }
        });
    (peak_frame, peak, out.pre_master_peak, longest)
}

#[test]
fn internal_declared_latency_on_track_keeps_onset() {
    for latency in [48_u32, 480] {
        let (peak_frame, peak, pre_master_peak, longest) = render_impulse(latency, false, false);
        assert_eq!(
            longest, latency,
            "declared latency stays in the PDC account"
        );
        assert_eq!(
            peak_frame, 10,
            "onset must survive onset trim (latency {latency})"
        );
        assert!((peak - 0.5).abs() < 1e-6, "file peak intact, got {peak}");
        assert!(
            (pre_master_peak - peak).abs() < 1e-6,
            "receipt pre-master peak must match the file peak: {pre_master_peak} vs {peak}"
        );
    }
}

#[test]
fn internal_declared_latency_on_master_keeps_onset() {
    let (peak_frame, peak, _pre, longest) = render_impulse(480, false, true);
    assert_eq!(longest, 480);
    assert_eq!(peak_frame, 10, "master onset must survive onset trim");
    assert!((peak - 0.5).abs() < 1e-6, "file peak intact, got {peak}");
}

#[test]
fn bypassed_declared_latency_is_inert() {
    let (peak_frame, peak, _pre, longest) = render_impulse(480, true, false);
    assert_eq!(longest, 0, "bypassed declaration must not enter PDC");
    assert_eq!(peak_frame, 10);
    assert!((peak - 0.5).abs() < 1e-6);
}
