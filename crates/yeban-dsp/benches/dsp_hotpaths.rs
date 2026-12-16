//! P1-11: `yeban-dsp` 核心热路径基准套件（零额外依赖，`cargo bench -p yeban-dsp` 直接可跑）。
//!
//! 覆盖 DSP 热路径：立体声延迟（`Delay`）、真峰值限制器（`Limiter`）、
//! 复音合成器（`PolySynth`）在 48 kHz / 256-frame 实时量子下的每块中位数与 P95 耗时。

use std::hint::black_box;
use std::time::Instant;
use yeban_dsp::DEFAULT_SAMPLE_RATE_HZ;
use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::limiter::Limiter;
use yeban_dsp::polysynth::{NoteEvent, PolySynth, PolySynthTables};

const BLOCK: usize = 256;
const WARMUP: usize = 32;
const ITERS: usize = 256;

fn bench_block(name: &str, mut f: impl FnMut()) {
    for _ in 0..WARMUP {
        f();
    }
    let mut samples_ns = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t0 = Instant::now();
        f();
        samples_ns.push(t0.elapsed().as_nanos());
    }
    samples_ns.sort_unstable();
    let median = samples_ns[samples_ns.len() / 2];
    let p95 = samples_ns[(samples_ns.len() * 95) / 100];
    println!(
        "{name:<28} median={median:>8} ns/block   p95={p95:>8} ns/block   (256 frames @ {DEFAULT_SAMPLE_RATE_HZ}Hz)"
    );
}

fn main() {
    let mut buf_l = [0.25_f32; BLOCK];
    let mut buf_r = [-0.25_f32; BLOCK];

    // 1. Stereo Delay (256-frame block)
    let mut delay = Delay::new();
    let delay_params = DelayParams::default();
    bench_block("dsp/delay_stereo_256", || {
        delay.process(delay_params, &mut buf_l, &mut buf_r);
        black_box(&buf_l);
        black_box(&buf_r);
    });

    // 2. Stereo True-Peak Limiter (256-frame block)
    let mut limiter: Limiter = Limiter::new();
    bench_block("dsp/limiter_stereo_256", || {
        let clipped = limiter.process_stereo(&mut buf_l, &mut buf_r);
        black_box(clipped);
        black_box(&buf_l);
    });

    // 3. PolySynth (4-voice chord, 256-frame block)
    let tables = PolySynthTables::from_recipes(&[]);
    let mut synth: PolySynth = PolySynth::new(DEFAULT_SAMPLE_RATE_HZ);
    for freq in [261.63_f32, 329.63, 392.00, 523.25] {
        synth.note_on(NoteEvent::new(0, 480_000, freq, 0.25), &tables);
    }
    let mut pos: u64 = 0;
    bench_block("dsp/polysynth_4v_256", || {
        buf_l.fill(0.0);
        synth.render(&tables, pos, &mut buf_l);
        pos += BLOCK as u64;
        black_box(&buf_l);
    });
}
