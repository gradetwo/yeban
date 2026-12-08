//! `[BASELINE-001]` 的**离线渲染吞吐**测量。

use std::time::Instant;

use yeban_render::render::{RenderOptions, RenderPlan};

#[allow(dead_code)]
#[path = "support/reference_project_a.rs"]
mod reference_project_a;

use reference_project_a::{reference_project, tone_sources};

fn main() {
    let mut args = std::env::args().skip(1);
    let tracks: u32 = args.next().map_or(32, |v| v.parse().expect("轨数"));
    let seconds: u64 = args.next().map_or(30, |v| v.parse().expect("秒数"));

    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: usize = 2;

    let frames = seconds * u64::from(SAMPLE_RATE);
    let audio_seconds = frames as f64 / f64::from(SAMPLE_RATE);

    for threads in [Some(1usize), None] {
        let (graph, master, source_nodes) = reference_project(tracks, None);
        let options = RenderOptions {
            threads,
            ..RenderOptions::l1(frames, CHANNELS, SAMPLE_RATE, 0x5EED)
        };

        let mut plan = RenderPlan::compile(&graph, master, options).expect("图应可编译");
        let sources = tone_sources(&source_nodes);

        let started = Instant::now();
        let output = plan.execute(sources).expect("渲染应成功");
        let wall = started.elapsed();

        let wall_seconds = wall.as_secs_f64();
        let realtime_x = if wall_seconds > 0.0 {
            audio_seconds / wall_seconds
        } else {
            f64::INFINITY
        };
        let digest = output
            .digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let label = match threads {
            Some(n) => n.to_string(),
            None => "auto".to_owned(),
        };

        println!(
            "BENCH baseline=001 name=render_reference_project_a tracks={tracks} \
             frames={frames} audio_seconds={audio_seconds:.3} channels={CHANNELS} \
             sample_rate={SAMPLE_RATE} threads={label} wall_ms={} realtime_x={realtime_x:.1} \
             longest_path_frames={} blocks={} digest={digest}",
            wall.as_millis(),
            output.longest_path_frames,
            output.blocks,
        );
    }

    println!(
        "BENCH baseline=001 note=\"托管 runner 读数只给数量级; 达标判定需在指定参考机器上复跑\""
    );
}
