//! 频段独奏（Band-Solo）监听滤波器（设计稿 `yeban-songmap-design.md` §7.3 P1/P2）。

use crate::shaping::Biquad;
use crate::song_overview::BAND_DEFINITIONS_HZ;

/// 频段独奏的频段数（与总览图频率层一致：8 频段，Sub → Air）。
pub const BAND_SOLO_COUNT: usize = 8;

/// 独奏滤波器缺省采样率（Hz）：调用方给的采样率非法（非有限 / ≤ 0）时回退到它。
const DEFAULT_SAMPLE_RATE_HZ: f32 = 48_000.0;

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
pub struct BandSoloFilter {
    filters: [Biquad; 2],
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

    /// 设定独奏频段：`Some(band)` 激活（换频段时清递推状态），`None` 关闭（直通）。
    pub fn set_band(&mut self, band: Option<usize>) {
        let Some(band) = band.filter(|&b| b < BAND_SOLO_COUNT) else {
            self.band = None;
            self.filters = [Biquad::identity(); 2];
            return;
        };
        self.band = Some(band);
        self.rebuild_for_band(band);
    }

    /// 就地滤一对左右声道缓冲（长度取两者较短者）。
    pub fn process_in_place(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.band.is_none() {
            return;
        }
        let frames = left.len().min(right.len());
        if self.filters[0].is_state_zero()
            && self.filters[1].is_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        for sample in &mut left[..frames] {
            *sample = crate::meter::sanitize_sample(*sample);
        }
        for sample in &mut right[..frames] {
            *sample = crate::meter::sanitize_sample(*sample);
        }
        self.filters[0].process_in_place(left, right, frames);
        self.filters[1].process_in_place(left, right, frames);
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
}
