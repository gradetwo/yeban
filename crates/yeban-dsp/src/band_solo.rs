//! 频段独奏（Band-Solo）监听滤波器（设计稿 `yeban-songmap-design.md` §7.3 P1/P2）。
//!
//! 面板上按住 Alt 点频率层某一行（如 Low-Mid 250–500 Hz）时，监听总线临时挂上
//! 本滤波器，只放过该频段、其它频段压下去，直接听该频段为什么发亮。再点一次
//! （同一频段）或换频段即切换 / 关闭。
//!
//! 实现：复用 [`crate::shaping`] 的 RBJ 二阶带通（`Biquad::bandpass`，峰值
//! 0 dB，`q` 定带宽）。中心频率取频段几何平均 `sqrt(lo·hi)`，`Q = fc / (hi − lo)`
//! ⇒ −3 dB 点恰好落在频段两端。滤波器是**监听侧**的，只作用在送往声卡的主总线
//! 输出块上（[`yeban_engine::rt::EngineRuntime::process_quantum`]），不进
//! 渲染、不进录音、不改工程。
//!
//! 实时纪律（与本 crate 其它器件一致）：`process_in_place` 内零堆分配；
//! 采样率在构造期给定，并在引擎快照边界随工程采样率用 [`BandSoloFilter::set_sample_rate`]
//! 重配（独奏中按新率重算中心/Q、清递推状态）；`set_band` 只换系数并清状态（换频段时旧递推不带入新频段，
//! 避免切换爆音）；无音频设备时滤波器照常存在、只是没有声音可滤（控制面模式下
//! `process_quantum` 仍被墙钟泵送驱动，状态与有设备时一致）。

use crate::shaping::Biquad;
use crate::song_overview::BAND_DEFINITIONS_HZ;

/// 频段独奏的频段数（与总览图频率层一致：8 频段，Sub → Air）。
pub const BAND_SOLO_COUNT: usize = 8;

/// 独奏滤波器缺省采样率（Hz）：调用方给的采样率非法（非有限 / ≤ 0）时回退到它。
const DEFAULT_SAMPLE_RATE_HZ: f32 = 48_000.0;

/// 第 `band` 频段的中心频率（Hz，几何平均 `sqrt(lo·hi)`）。
///
/// 频段定义与总览图频率层同一份表（[`BAND_DEFINITIONS_HZ`]，设计稿 §4.1）。
/// 越界下标返回 `None`。
#[must_use]
pub fn band_center_hz(band: usize) -> Option<f32> {
    let [lo, hi] = *BAND_DEFINITIONS_HZ.get(band)?;
    Some(libm::sqrtf(lo * hi))
}

/// 第 `band` 频段的品质因数 `Q = fc / (hi − lo)`。
///
/// −3 dB 点恰好落在频段两端：独奏该频段时，相邻频段在交界处正好 −3 dB，
/// 听到的就是“这个频段本身”，不是被邻段漏进来的声音。
/// 越界下标返回 `None`。
#[must_use]
pub fn band_q(band: usize) -> Option<f32> {
    let [lo, hi] = *BAND_DEFINITIONS_HZ.get(band)?;
    let fc = libm::sqrtf(lo * hi);
    Some(fc / (hi - lo))
}

/// 立体声带通独奏滤波器（监听侧，一只实例同时滤左右声道）。
///
/// 未激活（`band() == None`）时 `process_in_place` 是空操作，输出与输入逐位一致；
/// 激活时两声道各走同一节 RBJ 带通（状态独立，系数相同）。
///
/// 采样率可随工程切换：引擎在每个快照 revision 调 [`BandSoloFilter::set_sample_rate`]，
/// 独奏中的同一频段会按新率重算中心频率/Q（采样率不变时零开销）。
pub struct BandSoloFilter {
    filter: Biquad,
    sample_rate: f32,
    band: Option<usize>,
}

impl BandSoloFilter {
    /// 新建一个未激活的独奏滤波器。
    ///
    /// `sample_rate` 非法（非有限 / ≤ 0）时回退到 48 kHz，⛔ 不 panic、不记 NaN 系数。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            DEFAULT_SAMPLE_RATE_HZ
        };
        Self {
            filter: Biquad::identity(),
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
    ///
    /// 由引擎在**快照边界**调用（与 `params` / 声相平滑器同一处 revision 门槛）：
    /// 采样率不变时直接返回，⛔ 不重算 `tan`；独奏中则按新率重配同一频段的
    /// 中心与 Q 并清递推状态（避免旧率系数带进来的一声爆音）。未激活时只记住
    /// 新率，下一次 [`Self::set_band`] 直接用新率配系数。
    ///
    /// 非法率必须**忽略**而不是回退到 48 kHz：一次瞬态的非法值不得把已武装的
    /// 独奏打回默认率（T-FIX-73 原案；构造期 `new` 的非法回退不受影响）。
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
            self.filter = Biquad::identity();
            return;
        };
        let Some(q) = band_q(band) else {
            self.band = None;
            self.filter = Biquad::identity();
            return;
        };
        let fc = fc.clamp(1.0, self.sample_rate * 0.499);
        self.filter.bandpass(self.sample_rate, fc, q);
        self.filter.clear_state();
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
    ///
    /// 越界下标（`>= BAND_SOLO_COUNT`）按 `None` 处理：⛔ 不配非法系数、不 panic。
    /// 中心频率钳到奈奎斯特之内（采样率很低时 Air 段中心会超限，钳住才有意义）。
    pub fn set_band(&mut self, band: Option<usize>) {
        let Some(band) = band.filter(|&b| b < BAND_SOLO_COUNT) else {
            self.band = None;
            self.filter = Biquad::identity();
            return;
        };
        self.band = Some(band);
        self.rebuild_for_band(band);
    }

    /// 就地滤一对左右声道缓冲（长度取两者较短者）。
    ///
    /// 未激活时是空操作（不读不写，逐位直通）；实时路径零分配。
    pub fn process_in_place(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.band.is_none() {
            return;
        }
        let frames = left.len().min(right.len());
        if self.filter.is_state_zero()
            && left[..frames].iter().all(|&s| s.to_bits() == 0)
            && right[..frames].iter().all(|&s| s.to_bits() == 0)
        {
            return;
        }
        // ⭐ T-FIX-941：二阶递推的 `v1`/`v2` 是**跨样本历史**。一个 `NaN`/`±∞`
        // 样本写进去后，`v = x − a1·v1 − a2·v2` 会把非有限值永远留在状态里，
        // 后续干净输入也救不回来（与 `shaping` 的三级 biquad 同一条理由）。
        // 入口走 meter 的公共钳位：`NaN → 0`、`±∞` 与超过 4× 满量程的有限值
        // → `±MAX_LINEAR_MAGNITUDE`。这样 `f32::MAX` 也不会在递推里乘成 `inf`
        // 再毒化历史。正常监听电平（|x| ≤ 16）逐位不变。
        for sample in &mut left[..frames] {
            *sample = crate::meter::sanitize_sample(*sample);
        }
        for sample in &mut right[..frames] {
            *sample = crate::meter::sanitize_sample(*sample);
        }
        self.filter.process_in_place(left, right, frames);
    }

    /// 当前系数在 `freq_hz` 处的幅频响应（dB；未激活时为 0 dB）。
    ///
    /// 诊断 / 测试用：实时路径不调用它。
    #[must_use]
    pub fn response_db(&self, freq_hz: f32) -> f32 {
        if self.band.is_none() {
            0.0
        } else {
            self.filter.response_db(freq_hz, self.sample_rate)
        }
    }
}
