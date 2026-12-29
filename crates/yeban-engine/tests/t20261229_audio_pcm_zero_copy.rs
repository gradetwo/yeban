//! T-FIX-2020316 红/绿对照：`AudioPcm::from_vec` 必须零拷贝接管已解码的 `Vec<f32>` 分配。
//!
//! 修复前 `From<Vec<f32>> for Arc<[f32]>` 会新分配一块 Arc 头 + 整段样本并复制，
//! 大采样冷启解码峰值因此多出一整份 f32 缓冲（31.8M 帧立体声 ≈ 254 MB）。
//! `from_vec` 必须直接持有原 `Vec` 的分配（`Arc<Vec<f32>>`），指针逐字节相同。

use yeban_engine::audio_clip::AudioPcm;

#[test]
fn from_vec_reuses_the_decoded_allocation_without_copying() {
    let samples: Vec<f32> = (0..4096).map(|i| (i % 97) as f32 / 128.0).collect();
    let original_ptr = samples.as_ptr();
    let original_len = samples.len();
    let pcm = AudioPcm::from_vec(samples, 2, 48_000).expect("立体声交织 PCM 合法");
    assert_eq!(pcm.samples().len(), original_len);
    assert!(
        std::ptr::eq(pcm.samples().as_ptr(), original_ptr),
        "from_vec 不得重新分配/复制样本：原指针 {:p}，现指针 {:p}",
        original_ptr,
        pcm.samples().as_ptr()
    );
    assert_eq!(pcm.frames(), 2048);
    assert_eq!(pcm.channels(), 2);
    assert_eq!(pcm.sample_rate(), 48_000);
    let clone = pcm.clone();
    assert!(
        std::ptr::eq(clone.samples().as_ptr(), original_ptr),
        "clone 必须共享同一份样本分配"
    );
}

#[test]
fn new_arc_slice_and_from_vec_have_identical_semantics() {
    let values: Vec<f32> = (0..16).map(|i| i as f32 / 16.0).collect();
    let a = AudioPcm::new(std::sync::Arc::from(values.clone()), 1, 48_000).expect("合法");
    let b = AudioPcm::from_vec(values, 1, 48_000).expect("合法");
    assert_eq!(a, b, "两种构造的样本/声道/采样率必须逐项相等");
    assert_eq!(a.samples(), b.samples());
    assert!(AudioPcm::from_vec(vec![0.0; 3], 2, 48_000).is_err());
    assert!(AudioPcm::from_vec(vec![0.0; 8], 3, 48_000).is_err());
}
