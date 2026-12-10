//! T-FIX-2016172：冻结轨零拷贝摘要必须与旧“先交错再哈希”逐位一致。
//! 覆盖空帧、非整块边界、随机位型，以及左右不等长时按较短声道截断的旧行为。

use yeban_render::render::RenderOutput;

fn old_interleaved_digest(left: &[f32], right: &[f32]) -> [u8; 32] {
    let frames = left.len().min(right.len());
    let mut interleaved = Vec::with_capacity(frames * 2);
    for (&l, &r) in left.iter().zip(right) {
        interleaved.push(l);
        interleaved.push(r);
    }
    RenderOutput::digest_of(&interleaved)
}

fn lcg_bits(seed: u64) -> f32 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    x ^= x >> 33;
    f32::from_bits((x >> 32) as u32)
}

#[test]
fn stereo_digest_matches_interleaved_for_all_chunk_boundaries() {
    let mut left = vec![0.0f32];
    let mut right = vec![-0.0f32];
    for seed in 0..1024u64 {
        left.push(lcg_bits(seed));
        right.push(lcg_bits(seed ^ 0xA5A5_5A5A_1234_5678));
    }
    left.extend([
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MIN_POSITIVE,
    ]);
    right.extend([f32::NEG_INFINITY, f32::NAN, -0.0, -f32::MIN_POSITIVE]);

    for frames in [0usize, 1, 2, 511, 512, 513, 1024, left.len()] {
        let l = &left[..frames.min(left.len())];
        let r = &right[..frames.min(right.len())];
        assert_eq!(
            RenderOutput::digest_of_stereo(l, r),
            old_interleaved_digest(l, r),
            "frames={frames} 摘要必须逐位一致"
        );
    }
}

#[test]
fn stereo_digest_truncates_to_shorter_channel_like_old_path() {
    let l = [1.0f32, -2.0, 3.0, 4.0];
    let r = [-1.0f32, 2.0, -3.0];
    assert_eq!(
        RenderOutput::digest_of_stereo(&l, &r),
        old_interleaved_digest(&l, &r),
        "不等长时必须与 zip 语义一致，只算 min(frames) 帧"
    );
}

#[test]
fn stereo_digest_large_buffer_is_bit_stable_across_repeats() {
    let frames = 1_048_576usize;
    let left: Vec<f32> = (0..frames).map(|i| lcg_bits(i as u64)).collect();
    let right: Vec<f32> = (0..frames).map(|i| lcg_bits(i as u64 + 7)).collect();
    let first = RenderOutput::digest_of_stereo(&left, &right);
    let second = RenderOutput::digest_of_stereo(&left, &right);
    assert_eq!(first, second);
    assert_eq!(first, old_interleaved_digest(&left, &right));
}
