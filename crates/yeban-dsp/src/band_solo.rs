//! 频段独奏（Band-Solo）监听滤波器（设计稿 `yeban-songmap-design.md` §7.3 P1/P2）。

use crate::shaping::Biquad;
use crate::song_overview::BAND_DEFINITIONS_HZ;

/// 频段独奏的频段数（与总览图频率层一致：8 频段，Sub → Air）。
pub const BAND_SOLO_COUNT: usize = 8;

/// 独奏滤波器缺省采样率（Hz）：调用方给的采样率非法（非有限 / ≤ 0）时回退到它。
const DEFAULT_SAMPLE_RATE_HZ: f32 = crate::DEFAULT_SAMPLE_RATE_F32;

/// 频段切换 / 开关时的无咔哒交叉淡变时长（秒，约 5 ms）。
const BAND_SWITCH_XFADE_SEC: f32 = 0.005;

/// 第 `band` 频段的中心频率（Hz，几何平均 `sqrt(lo·hi)`）。
#[must_use]
pub fn band_center_hz(band: usize) -> Option<f32> {
    let [lo, hi] = *BAND_DEFINITIONS_HZ.get(band)?;
    Some(libm::sqrtf(lo * hi))
}

/// 第 `band` 频段的品质因数 `Q = fc / (hi − lo)`。
#[must_use]
pub fn band_q(band: usize) -> Option<f32> {
    let [lo, hi] = *BAND_DEFINITIONS_HZ.get(band)?;
    let fc = libm::sqrtf(lo * hi);
    Some(fc / (hi - lo))
}

/// 立体声四阶带通独奏滤波器（两节级联，每侧滚降 12 dB/oct，中心恒 0 dB）。
/// 频段切换或启停时执行约 5 ms 平滑交叉淡变（零堆分配），消除监听切换瞬态咔哒声。
pub struct BandSoloFilter {
    filters: [Biquad; 2],
    prev_filters: [Biquad; 2],
    prev_active: bool,
    xfade_pos: usize,
    xfade_len: usize,
    sample_rate: f32,
    band: Option<usize>,
}

impl BandSoloFilter {
    /// 新建一个未激活的独奏滤波器。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            DEFAULT_SAMPLE_RATE_HZ
        };
        Self {
            filters: [Biquad::identity(); 2],
            prev_filters: [Biquad::identity(); 2],
            prev_active: false,
            xfade_pos: 0,
            xfade_len: 0,
            sample_rate,
            band: None,
        }
    }

    /// 构造期或快照更新后的采样率（Hz）。
    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 采样率变化时重新配系数；非法值（非有限 / ≤ 0）忽略，保留原率。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if !sample_rate.is_finite() || sample_rate <= 0.0 {
            return;
        }
        if (self.sample_rate - sample_rate).abs() < f32::EPSILON {
            return;
        }
        self.sample_rate = sample_rate;
        self.xfade_pos = 0;
        self.xfade_len = 0;
        if let Some(band) = self.band {
            self.rebuild_for_band(band);
        }
    }

    /// 按当前采样率给 `band` 配系数并清状态；频段越界时退回未激活。
    fn rebuild_for_band(&mut self, band: usize) {
        let Some(fc) = band_center_hz(band) else {
            self.band = None;
            self.filters = [Biquad::identity(); 2];
            return;
        };
        let Some(q) = band_q(band) else {
            self.band = None;
            self.filters = [Biquad::identity(); 2];
            return;
        };
        let fc = fc.clamp(1.0, self.sample_rate * 0.499);
        for filter in &mut self.filters {
            filter.bandpass(self.sample_rate, fc, q);
            filter.clear_state();
        }
    }

    /// 当前独奏的频段（`None` = 未激活，直通）。
    #[must_use]
    pub fn band(&self) -> Option<usize> {
        self.band
    }

    /// 是否已激活（独奏中）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.band.is_some()
    }

    /// 设定独奏频段：`Some(band)` 激活，`None` 关闭（直通）。
    /// 频段或启停状态发生变化时自动启动约 5 ms 零分配平滑交叉淡变，避免切换爆音。
    pub fn set_band(&mut self, band: Option<usize>) {
        let next_band = band.filter(|&b| b < BAND_SOLO_COUNT);
        if next_band == self.band {
            return;
        }
        // 保存旧滤波器状态作为淡出分支
        self.prev_filters = self.filters;
        self.prev_active = self.band.is_some();
        self.xfade_pos = 0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            self.xfade_len =
                libm::roundf(self.sample_rate * BAND_SWITCH_XFADE_SEC).clamp(16.0, 4096.0) as usize;
        }
        match next_band {
            Some(b) => {
                self.band = Some(b);
                self.rebuild_for_band(b);
            }
            None => {
                self.band = None;
                self.filters = [Biquad::identity(); 2];
            }
        }
    }

    /// 就地滤一对左右声道缓冲（长度取两者较短者）。
    pub fn process_in_place(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }

        // 若正处于频段切换/启停的 5 ms 交叉淡变窗口内，按 64 帧栈块平滑过渡（零堆分配）
        let mut offset = 0usize;
        if self.xfade_pos < self.xfade_len {
            let xfade_rem = (self.xfade_len - self.xfade_pos).min(frames);
            let inv_len = 1.0 / (self.xfade_len as f32);
            let new_active = self.band.is_some();
            let mut old_l_buf = [0.0_f32; 64];
            let mut old_r_buf = [0.0_f32; 64];
            let mut new_l_buf = [0.0_f32; 64];
            let mut new_r_buf = [0.0_f32; 64];
            let mut done = 0usize;
            while done < xfade_rem {
                let chunk = (xfade_rem - done).min(64);
                for i in 0..chunk {
                    let sl = if left[done + i].is_finite() {
                        left[done + i]
                    } else {
                        0.0
                    };
                    let sr = if right[done + i].is_finite() {
                        right[done + i]
                    } else {
                        0.0
                    };
                    old_l_buf[i] = sl;
                    old_r_buf[i] = sr;
                    new_l_buf[i] = sl;
                    new_r_buf[i] = sr;
                }
                if self.prev_active {
                    let [p0, p1] = &mut self.prev_filters;
                    Biquad::process_cascade2_sanitized(
                        p0,
                        p1,
                        &mut old_l_buf[..chunk],
                        &mut old_r_buf[..chunk],
                        chunk,
                    );
                }
                if new_active {
                    let [s0, s1] = &mut self.filters;
                    Biquad::process_cascade2_sanitized(
                        s0,
                        s1,
                        &mut new_l_buf[..chunk],
                        &mut new_r_buf[..chunk],
                        chunk,
                    );
                }
                for i in 0..chunk {
                    self.xfade_pos += 1;
                    let u = (self.xfade_pos as f32 * inv_len).min(1.0);
                    // C1 平滑 Hermite 淡变曲线：3u^2 - 2u^3
                    let t = u * u * (3.0 - 2.0 * u);
                    left[done + i] = old_l_buf[i] * (1.0 - t) + new_l_buf[i] * t;
                    right[done + i] = old_r_buf[i] * (1.0 - t) + new_r_buf[i] * t;
                }
                done += chunk;
            }
            offset = xfade_rem;
            if offset >= frames {
                return;
            }
        }

        if self.band.is_none() {
            return;
        }
        let rem_left = &mut left[offset..frames];
        let rem_right = &mut right[offset..frames];
        let rem_frames = rem_left.len();
        if self.filters[0].is_state_zero()
            && self.filters[1].is_state_zero()
            && rem_left.iter().all(|&s| s.to_bits() == 0)
            && rem_right.iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        let [s0, s1] = &mut self.filters;
        Biquad::process_cascade2_sanitized(s0, s1, rem_left, rem_right, rem_frames);
    }

    /// 当前系数在 `freq_hz` 处的幅频响应（dB；未激活时为 0 dB）。
    #[must_use]
    pub fn response_db(&self, freq_hz: f32) -> f32 {
        if self.band.is_none() {
            0.0
        } else {
            self.filters[0].response_db(freq_hz, self.sample_rate)
                + self.filters[1].response_db(freq_hz, self.sample_rate)
        }
    }
}

#[cfg(test)]
mod fourth_order_isolation_tests {
    use super::{BandSoloFilter, band_center_hz};

    #[test]
    fn fourth_order_band_solo_keeps_unity_at_center_and_deeply_rejects_out_of_band() {
        let mut solo = BandSoloFilter::new(48_000.0);
        solo.set_band(Some(3)); // Mid band
        let fc = band_center_hz(3).expect("band 3 exists");
        let at_center = solo.response_db(fc);
        let decade_above = solo.response_db((fc * 10.0).min(20_000.0));
        assert!(
            at_center.abs() < 0.05,
            "四阶带通中心频率应保持 0 dB 单位增益，实际 {at_center:.4} dB"
        );
        assert!(
            decade_above < -32.0,
            "四阶带通十倍频程外衰减应深于 -32 dB（双节级联 12 dB/oct），实际 {decade_above:.2} dB"
        );
    }

    #[test]
    fn band_switch_crossfade_eliminates_boundary_click() {
        let sr = 48_000.0_f32;
        let mut solo = BandSoloFilter::new(sr);
        let seg = 4096usize;
        let total = seg * 3;
        let mut l: Vec<f32> = (0..total)
            .map(|i| {
                let t = i as f32 / sr;
                0.35 * libm::sinf(core::f32::consts::TAU * 120.0 * t)
                    + 0.35 * libm::sinf(core::f32::consts::TAU * 1000.0 * t)
            })
            .collect();
        let mut r = l.clone();

        // Segment 0: bypass -> switch to band 0 at seg -> switch to band 3 at 2*seg
        solo.process_in_place(&mut l[0..seg], &mut r[0..seg]);
        solo.set_band(Some(0));
        solo.process_in_place(&mut l[seg..seg * 2], &mut r[seg..seg * 2]);
        solo.set_band(Some(3));
        solo.process_in_place(&mut l[seg * 2..], &mut r[seg * 2..]);

        let jump1 = (l[seg] - l[seg - 1]).abs();
        let jump2 = (l[seg * 2] - l[seg * 2 - 1]).abs();
        assert!(
            jump1 < 0.06,
            "绕过切到独奏频段边界跳变应平滑无爆音，实际 jump1={jump1:.4}"
        );
        assert!(
            jump2 < 0.06,
            "独奏频段切换边界跳变应平滑无爆音，实际 jump2={jump2:.4}"
        );
    }
}
