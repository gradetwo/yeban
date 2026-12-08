//! # 本机零依赖验证脚手架（**不是** cargo 目标）

#![allow(dead_code)]

#[path = "../src/dither.rs"]
mod dither;
#[path = "../src/pdc.rs"]
mod pdc;
#[path = "../src/rf64.rs"]
mod rf64;
#[path = "../src/sum.rs"]
mod sum;
#[path = "../../yeban-midi/src/vlq.rs"]
mod vlq;

use dither::DitherRng;

/// 脚手架自带的确定性随机源（同 `dither.rs` 内的测试脚手架, 算法与
struct ScaffoldRng(u32);

impl dither::DitherRng for ScaffoldRng {
    fn next_unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x as f32 / u32::MAX as f32
    }
}

/// 模拟"离线渲染 → 汇聚 → 抖动 → 母带字节流"的**纯计算骨架**:
fn render_master_bytes(track_order: &[usize], seed: u32) -> Vec<u8> {
    let tracks: Vec<(u32, Vec<f32>)> = (0..8)
        .map(|track| {
            let mut buffer = vec![0.0f32; 64];
            let mut noise = ScaffoldRng(seed ^ (track as u32).wrapping_mul(0x9E37_79B9));
            for slot in &mut buffer {
                *slot = (noise.next_unit() - 0.5) * 1.0e6 * ((track % 3) as f32 + 1.0);
            }
            ((track as u32).wrapping_mul(37).wrapping_add(11), buffer)
        })
        .collect();

    let produced: Vec<(u32, Vec<f32>)> = track_order.iter().map(|&i| tracks[i].clone()).collect();
    let ordered = sum::fixed_order(produced);

    let mut master = vec![0.0f32; 64];
    let contributions: Vec<(&[f32], f32)> = ordered
        .iter()
        .enumerate()
        .map(|(index, buffer)| (buffer.as_slice(), 1.0 / (index as f32 + 1.0)))
        .collect();
    sum::reduce_ordered(&contributions, &mut master);

    let peak = master.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    if peak > 0.0 {
        for slot in &mut master {
            *slot /= peak;
        }
    }
    let mut rng = ScaffoldRng(seed);
    dither::quantize(&master, dither::BitDepth::Int24, &mut rng).to_le_bytes()
}

#[cfg(test)]
mod scaffold_tests {
    use super::*;

    /// **核心判据（ARCH-DET-002 的端到端形式, 本机可跑）**:
    #[test]
    fn master_bytes_are_bit_identical_across_completion_orders() {
        let reference = render_master_bytes(&[0, 1, 2, 3, 4, 5, 6, 7], 0x00C0_FFEE);
        for order in [
            [7usize, 6, 5, 4, 3, 2, 1, 0],
            [3, 0, 6, 1, 7, 2, 5, 4],
            [5, 4, 3, 2, 1, 0, 7, 6],
            [1, 2, 3, 4, 5, 6, 7, 0],
        ] {
            let bytes = render_master_bytes(&order, 0x00C0_FFEE);
            assert_eq!(
                bytes, reference,
                "完成顺序 {order:?} 改变了母带字节流 —— 汇聚没有走固定顺序"
            );
        }
    }

    /// **变异敏感度自证**: 把汇聚改成"按完成顺序"（不排序）, 同一条判据必须变红。
    #[test]
    fn completion_order_reduction_is_detectably_different() {
        fn render_unsorted(track_order: &[usize]) -> Vec<u8> {
            let tracks: Vec<Vec<f32>> = (0..8)
                .map(|track| {
                    let mut buffer = vec![0.0f32; 64];
                    let mut noise =
                        ScaffoldRng(0x00C0_FFEE ^ (track as u32).wrapping_mul(0x9E37_79B9));
                    for slot in &mut buffer {
                        *slot = (noise.next_unit() - 0.5) * 1.0e6 * ((track % 3) as f32 + 1.0);
                    }
                    buffer
                })
                .collect();
            let mut master = vec![0.0f32; 64];
            for (index, &track) in track_order.iter().enumerate() {
                sum::accumulate_into(&tracks[track], &mut master, 1.0 / (index as f32 + 1.0));
            }
            let mut bytes = Vec::with_capacity(master.len() * 4);
            for sample in master {
                bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
            }
            bytes
        }
        let forward = render_unsorted(&[0, 1, 2, 3, 4, 5, 6, 7]);
        let backward = render_unsorted(&[7, 6, 5, 4, 3, 2, 1, 0]);
        assert_ne!(
            forward, backward,
            "测试数据无法暴露浮点非结合律 —— 换一组更极端的幅值"
        );
    }

    /// 判据: 固定格点上的"确定性"是**跨进程可复现**的, 不是"同一进程内两次调用相同"。
    #[test]
    fn master_bytes_are_reproducible() {
        let first = render_master_bytes(&[0, 1, 2, 3, 4, 5, 6, 7], 0x1234_5678);
        let second = render_master_bytes(&[0, 1, 2, 3, 4, 5, 6, 7], 0x1234_5678);
        assert_eq!(first, second);
        assert_eq!(first.len(), 64 * 3, "24-bit 母带每条样本 3 字节");
    }

    /// 判据: VLQ 的上界与 `midi.rs` 引用的常量一致, 且 4 字节边界恰为 `FF FF FF 7F`。
    #[test]
    fn vlq_boundary_matches_the_constant_used_by_the_midi_export() {
        assert_eq!(vlq::VLQ_MAX, 0x0FFF_FFFF);
        assert_eq!(
            vlq::encode(vlq::VLQ_MAX).expect("VLQ_MAX 必须可编码"),
            vec![0xFF, 0xFF, 0xFF, 0x7F]
        );
    }

    /// 判据: 超出 28 位的值必须在编码前被**拒绝**, 而不是被静默截断成一个
    #[test]
    fn vlq_rejects_values_beyond_28_bits() {
        let error = vlq::encode(vlq::VLQ_MAX + 1).expect_err("超出 28 位必须返回错误");
        assert_eq!(error.value, vlq::VLQ_MAX + 1);
    }

    /// 判据: 公开面的常量与派生量互相自洽（`bits`/`bytes_per_sample`/`scale`/满量程）。
    #[test]
    fn public_surface_constants_are_self_consistent() {
        assert_eq!(dither::TPDF_PEAK_LSB, 1.0);
        assert_eq!(dither::BitDepth::Int24.scale(), 8_388_608.0);
        assert_eq!(dither::BitDepth::Int16.scale(), 32_768.0);
        assert_eq!(dither::BitDepth::Int24.full_scale_min(), -8_388_608);
        assert_eq!(dither::BitDepth::Int24.full_scale_max(), 8_388_607);
        assert_eq!(
            dither::BitDepth::Int24.full_scale_max() + 1,
            -dither::BitDepth::Int24.full_scale_min()
        );

        let mut rng = ScaffoldRng(7);
        let buffer = dither::quantize(&[0.0, 0.5, -0.5], dither::BitDepth::Int16, &mut rng);
        assert_eq!(buffer.len(), 3);
        assert!(!buffer.is_empty());
        assert_eq!(buffer.depth(), dither::BitDepth::Int16);
        assert_eq!(buffer.byte_len(), 6);
        assert_eq!(buffer.to_le_bytes().len(), 6);

        let mut encoded = vec![0xAAu8];
        vlq::write_into(0x80, &mut encoded).expect("0x80 必须可编码");
        assert_eq!(encoded, vec![0xAA, 0x81, 0x00]);
    }

    /// 判据: `sum::fingerprint` 对位型敏感（`+0.0` vs `-0.0`）, 因此它真的能当
    #[test]
    fn fingerprint_is_bit_exact_not_value_approximate() {
        assert_ne!(sum::fingerprint(&[0.0]), sum::fingerprint(&[-0.0]));
        let mut rng = ScaffoldRng(3);
        let mut a = vec![0.0f32; 32];
        for slot in &mut a {
            *slot = rng.next_unit();
        }
        let mut b = a.clone();
        b[7] = f32::from_bits(a[7].to_bits() ^ 1);
        assert_ne!(a, b);
        assert_ne!(sum::fingerprint(&a), sum::fingerprint(&b));
    }
}
