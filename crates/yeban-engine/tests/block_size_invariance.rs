//! 实时渲染块长不变性测试（P1-4）：验证不同宿主回调块长（64 / 128 / 256 / 512 帧）
//! 驱动 `EngineRuntime::process_quantum` 产出的立体声音频逐样本一致且无 NaN/Inf。

use yeban_engine::meter::meter_channel;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};

fn render_with_block_size(block_frames: usize, total_frames: usize) -> Vec<f32> {
    assert_eq!(
        total_frames % block_frames,
        0,
        "total_frames must be a multiple of block_frames"
    );

    let project = yeban_model::samples::filled_project();
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("compile snapshot");
    let slot = SnapshotSlot::new(snapshot);
    let (retire, _queue) = retire_channel(64);
    let (mut sender, receiver) = event_channel(64);
    let (publisher, _collector) = meter_channel(4096);
    let mut runtime = EngineRuntime::new(&slot, retire, receiver, publisher);

    let _ = sender.publish(&[EngineEvent::Transport {
        command: TransportCommand::Play,
    }]);

    let mut out = Vec::with_capacity(total_frames * 2);
    let mut buf = vec![0.0_f32; block_frames * 2];
    let blocks = total_frames / block_frames;
    for _ in 0..blocks {
        buf.fill(0.0);
        runtime.process_quantum(&mut buf, 2);
        out.extend_from_slice(&buf);
    }
    out
}

#[test]
fn process_quantum_is_invariant_across_block_sizes() {
    let total_frames = 2048;
    let reference = render_with_block_size(128, total_frames);

    assert!(
        reference.iter().all(|s| s.is_finite()),
        "reference 128-frame render produced non-finite samples"
    );
    let rms = (reference
        .iter()
        .map(|&s| (s as f64) * (s as f64))
        .sum::<f64>()
        / reference.len() as f64)
        .sqrt();
    assert!(
        rms > 1e-4,
        "expected audible playback from filled_project, got RMS={rms}"
    );

    for block_frames in [64usize, 256, 512] {
        let candidate = render_with_block_size(block_frames, total_frames);
        assert_eq!(candidate.len(), reference.len());
        let mut max_abs_diff = 0.0_f32;
        for (&a, &b) in reference.iter().zip(candidate.iter()) {
            assert!(
                b.is_finite(),
                "non-finite sample at block_frames={block_frames}"
            );
            let diff = (a - b).abs();
            if diff > max_abs_diff {
                max_abs_diff = diff;
            }
        }
        assert!(
            max_abs_diff <= 1e-5,
            "block_frames={block_frames} diverged from 128-frame reference: max_abs_diff={max_abs_diff}"
        );
    }
}
