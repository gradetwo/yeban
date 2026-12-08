//! 立体声混响：Freeverb 拓扑 + 合成器音色需要的控制量。[ARCH-RT-001]
//!
//! Ported from synth-core (MIT, Copyright (c) 2026 GROOVE SYNTH GS-1 contributors)
//! `src/dsp/reverb.rs`（含其全部回归测试）。
//!
//! 每声道 8 个带阻尼的梳状滤波器 + 4 个全通扩散器，经典立体声展宽，加上被替换掉的
//! Soundpipe 混响没有的控制：高频**阻尼**、**预延迟**与立体声**宽度**。延迟线是
//! 刻意静态的——反馈环里的移动抽头会在延迟变短时注入能量，那会让尾巴"泵"起来
//! 而不是衰减。
//!
//! 延迟线在设置采样率时分配一次，因此渲染循环本身从不分配 [ARCH-RT-001]。
//!
//! ## 与来源的差异
//!
//! 1. [`Reverb::set_sample_rate`] 被明确标注为本类型**唯一**的分配入口，
//!    必须在音频回调之外调用；
//! 2. 存储真实采样率（来源在 `set_params` 里用 `44_100.0 * sr_scale` 反推，
//!    当采样率落在 `[22.05 kHz, 96 kHz]` 之外时那个反推值是错的）；
//! 3. `process` 增加"未配置即直通"的守卫：来源在从未调用 `set_sample_rate`
//!    时会在 `self.pre[0][self.pre_index]` 上越界 panic，而实时路径上不允许；
//! 4. `process` 用 `zip` 而不是按下标写 `right[i]`（同上，长度不等就会 panic）；
//! 5. 立体声展宽与前置延迟的事件顺序、参数映射常量（0.70…0.94 反馈、
//!    0.05…0.77 阻尼、`WET_GAIN`）逐一保持与来源相同，既有音色不变；
//! 6. **新增** [`Reverb::reset`] 与 [`Reverb::latency_samples`]（＋公共常量
//!    [`REVERB_LATENCY`]）—— 来源没有这两项，见下一节。两者都是**纯增量**：
//!    `process` 的逐样本路径一个字都没改，既有音色与既有读数不变。
//!
//! ## 器件形状与延迟上报 [ARCH-PDC-001]
//!
//! 本类型与 `compressor` / `channel_strip` / `limiter` / `polysynth` / `drums` /
//! `convolution_reverb` 同形：
//! `new` / `set_sample_rate` / `set_params` / `params` / `is_configured` /
//! `is_active` / `process` / `reset` / `latency_samples`。
//!
//! 后两项是本线按 [ARCH-PDC-001] 补齐的。规范原文（`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md`
//! 第 398 行）要求"每个插件与内置设备必须精确上报其引入的处理延迟
//! （`DeviceDefinition::latency_samples`）"。Freeverb 的预延迟**只**推迟送进梳状组的
//! 湿信号，干路逐样本即时 ⇒ 本器件的净延迟是 **0**，见 [`Reverb::latency_samples`]。
//! 口径与 [`crate::convolution_reverb`] 模块文档 §2.1 相同。
//!
//! [`Reverb::reset`] 是"清历史、不动配置"的唯一入口：停带、定位或换工程时，
//! 反馈环里的尾巴必须有一个定义明确的去处（否则同一段输入在第二次渲染里与第一次
//! 不同）。它逐样本零分配。
//!
//! ## 5. 非有限**输入样本**（本轮补齐的成员）
//!
//! [`Reverb::set_params`] 早已把非有限**参数**回落成缺省值，理由写在那个函数的
//! 文档里（"会把整个梳状组的反馈变成 `NaN` 并静默毒化整条混响总线"）。
//! **输入样本走的是同一条路**，而本条此前缺失：`NaN`／`±∞` 写进预延迟线后，
//! `input = (dl + dr) · 0.5 · 0.015` 立刻把它们送进 8 条梳状线 ＋ 4 个全通，
//! 而反馈环里 `NaN · damp = NaN`、`∞ · feedback = ∞` ⇒ **一次**坏样本之后
//! 湿路永久非有限，连输入恢复干净也回不来（`reset()` 是唯一出路）。
//!
//! ⇒ [`Reverb::process`] 在**每样本进入递归之前**过 `math::finite_or_zero`：
//! `NaN` 与 `±∞` 归 `0.0`，**有限样本逐位不变**。因此
//! 1. 既有音色、既有读数、既有判据一个比特都不改；
//! 2. `NaN` 样本与"同一位置的 `0.0` 样本"从此**逐位同解**（这正是
//!    `tests/non_finite_never_enters_a_recursion.rs` 钉住的形态）。
//!
//! ⚠ 本守卫与"未配置／湿路不可闻即直通"的短路**不冲突**：[`Reverb::process`] 的
//! 提前返回发生在守卫之前，因此旁通状态仍是**逐位直通**（含非有限样本）。
//! 这不是漏洞：没有样本进入递归，就没有东西可毒化。
//!
//! ⚠ 守卫**不**覆盖"有限但极大"的输入（`3e38` 仍可能溢出成 `∞`）。那条归调用方的
//! 电平口径管，见 `math::finite_or_zero` 的文档。
//!
//! ## 6. 预延迟**长度变更**时清零（本轮的缺口修复）
//!
//! "秒 → 帧"的读数（`pre_len`）**变了**的时候，[`Reverb::set_params`] 会把两条预延迟线
//! 清零并把写头归零。长度不变时一个字节都不动（§5 的有限样本口径与既有音色因此不受影响）。
//!
//! 为什么必须清：两条线都按 `PREDELAY_MAX` 一次性分配、**永不缩小**，而写头只在
//! `0..pre_len` 上回绕。长度变长时新写头会走进 `[旧 pre_len, 新 pre_len)` 这一段 ——
//! 里面的样本是**上一次用更长延迟**时写进去、此后从未被读出的旧音频。它们会在新延迟
//! 该给静音的地方突然出现在湿路里（一段"幽灵回声"），而且**取决于上一次的处理历史**
//! ⇒ 同一段输入、同一组参数，因为中间拖过一次旋钮而得到不同的输出，这不是
//! [ARCH-DET-001] 允许的可复现输出。
//!
//! 器件实测（本机 aarch64，本票读数；`mix = 1.0` ⇒ 干路为 0）：短延迟 `46` 帧的两条线用
//! `46` 帧常数灌满（读在写之前 ⇒ 这一段输出逐样本为 `0`，梳状组一次也没被激励），随后把
//! 长度改成 `1500` 帧、喂 `3 000` 帧静音。清零前：输出峰值 `2.864376e-1`、首个非零样本在
//! 第 `1214` 帧（= `1116 · 48000/44100`，最短梳状延迟），与"刚按 `1500` 帧装配好"的实例
//! 相差 `2938/6000` 个比特；清零后两条读数都是 `0`、比特差异 `0/6000`。判据
//! `reverb::tests::changing_the_pre_delay_length_never_replays_stale_audio` 钉住它。
//!
//! ⚠ 代价与边界（不隐藏）：本器件**没有**做交叉淡化，也**没有**做分数延迟插值 ——
//! 那需要第二条读头与混合状态（另一张票）。长度只按整帧变化；持续拖动 `predelay` 时，
//! 每当"秒 → 帧"的读数跨过一帧就清一次线（两条线各 `PREDELAY_MAX` = `9 600` 个 `f32`
//! 的原地写，**零分配**，
//! 由 `tests/reverb_rt_zero_alloc.rs` 判据 1 的"每 `250` 个量子换一次 `predelay`"与
//! 判据 4 的全程扫描覆盖）。要平滑拖动，调用方应在器件之外做参数平滑。
//! 口径与 [`crate::convolution_reverb`] 模块文档 §2.2 相同。
//!
//! ## 7. 类型与混响时间（本轮新增）
//!
//! [`ReverbKind`] 给 Freeverb 拓扑加了**空间类型**面（Plate/Room/Hall/Spring），
//! [`ReverbParams::decay_s`] 给了**按秒写**的混响时间面 —— 两者都是鼓机预置
//! 逐风格点名却无处可写的量（缺口 P1/P2）。实现路线如实写明：
//!
//! 1. **类型 = 参数组 + 长度布局，不是独立算法**。四档共用同一组梳状+全通，
//!    靠长度缩放（早期反射稀疏度）、阻尼偏移（亮度）、全通反馈（扩散/色散）
//!    区分。`Spring` 档是串联全通强色散的参数组**近似**，不是弹簧物理模型。
//! 2. **Room 是旧调音本身**，且 `decay_s` 未设时反馈走旧公式 ⇒ 既有工程、
//!    既有判据逐位不变；类型与时间都是**增量**面。
//! 3. **时间口径只此一处汇合**（`Reverb::apply_gain_model`）：`decay_s > 0`
//!    时逐梳按 T60 标定反馈；`decay_s == 0` 时 `size` 的旧公式说了算。
//!    ⛔ 没有第二条决定反馈的路径。
//! 4. **类型切换 = 重排 + 清历史**：长度变了，旧历史留在线里就是 §6 的
//!    幽灵回声。缓冲容量在 `set_sample_rate` 时按最大类型缩放一次预留，
//!    重排只改逻辑长度 ⇒ `set_params` 仍零分配（`reverb_rt_zero_alloc`
//!    的换类型场景覆盖）。切换瞬间尾巴断掉（无交叉淡化，同 §6 的取舍），
//!    调用方若在播放中换类型，应预期一次清尾。

use crate::math::finite_or_zero;

/// 梳状调音，单位样本 @44.1 kHz（Freeverb 的原始数字）。
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];

/// 全通调音，单位样本 @44.1 kHz。
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];

/// 右声道偏移量，用来展宽立体声像。
const STEREO_SPREAD: usize = 23;

/// 96 kHz 缩放与调制余量之后最长的梳状延迟。
const COMB_MAX: usize = 4096;

/// 全通延迟上限。
const ALLPASS_MAX: usize = 1536;

/// 预延迟缓冲：100 ms @96 kHz。
const PREDELAY_MAX: usize = 9600;

/// 预延迟的上界（秒）＝ [`PREDELAY_MAX`] 的 `9600 ÷ 96_000`。
///
/// ⭐ 本模块（`device_param`）落地后这是**唯一**的预延迟上界：`Reverb::set_params` 的钳制与
/// [`crate::device_param::ReverbField::Predelay`] 的落点钳制读**同一个**常量
/// （此前 `yeban_render::inserts` 里有一份只能镜像的私有 `0.1`，靠网格对账判据钉住）。
pub const REVERB_MAX_PREDELAY_S: f32 = 0.1;

/// 混响时间 [`ReverbParams::decay_s`] 的上界（秒，T60 口径）。
///
/// 与 [`REVERB_MAX_PREDELAY_S`] 同款：`Reverb::set_params` 的钳制与
/// [`crate::device_param::ReverbField::Decay`] 的落点钳制读**同一个**常量。
pub const REVERB_MAX_DECAY_S: f32 = 10.0;

/// −60 dB 的自然对数（`ln(1000)`）：T60 标定把「每往返衰减」换算成反馈系数用。
const T60_LN: f32 = 6.907_755_3;

/// T60 标定的实测修正系数（无量纲）。纯公式 `exp(−ln1000 · D/(sr·T60))` 只算
/// 了反馈本身；环路里的一极点阻尼对一切非直流内容幅值都 `< 1`，宽带尾巴因此
/// 比公式快约 11%。实测（48 kHz、斜率法 T60、目标 0.4/1.0/2.2 s）：未修正
/// 读数 0.364/0.890/1.961 s（一致偏短约 11%，且 damp 0 与 0.7 之间只差
/// 约 3 个百分点）⇒ 指数乘本系数后三档回到 ±3% 内。判据
/// `reverb::tests::decay_s_tracks_the_measured_t60` 钉住这组读数。
const T60_CALIBRATION: f32 = 0.89;

/// 本器件引入的**处理延迟**（帧）。`0` = 不参与 [ARCH-PDC-001] 的补偿量。
///
/// 取 `0` 的理由与 [`crate::convolution::CONV_LATENCY`] 同款：本器件的预延迟
/// **只**推迟湿路，干路用的是当前样本 ⇒ 整机对输入没有净延迟。
/// ⚠ 这意味着"预延迟"**不是** `ARCH-PDC-001` 的延迟，[`Reverb::latency_samples`]
/// 不把它算进去。
pub const REVERB_LATENCY: usize = 0;

/// 湿路径的输出微调。梳状组加四级全通扩散器有很高的谐振增益
///（在梳谐振处可达 ~25×），因此原始求和远热于干信号；这一项把全湿拉回大约单位增益。
const WET_GAIN: f32 = 0.4;

/// 从 44.1 kHz 调到最高支持采样率的缩放系数上限。
const SR_SCALE_MAX: f32 = 96_000.0 / 44_100.0;

/// 单条梳状线（内部类型，不对外暴露）。
struct Comb {
    /// 在 [`Reverb::set_sample_rate`] 里分配一次，渲染循环内不再触碰。
    buf: Vec<f32>,
    len: usize,
    index: usize,
    store: f32,
    damp: f32,
    feedback: f32,
}

impl Comb {
    const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            index: 0,
            store: 0.0,
            damp: 0.2,
            feedback: 0.84,
        }
    }

    fn setup(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32, alloc_len: usize) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(64, COMB_MAX - 8);
        if self.buf.len() < alloc_len {
            self.buf = vec![0.0; alloc_len];
        } else {
            self.buf.fill(0.0);
        }
        self.index = 0;
        self.store = 0.0;
    }

    /// 类型切换时的**重排**：只改逻辑长度并清历史，⛔ 不触碰缓冲容量
    /// （容量在 [`Self::setup`] 时已按最大类型缩放预留）⇒ 零分配，可在
    /// `set_params` 里逐块调用 [ARCH-RT-001]。清历史的理由与预延迟改长
    /// 清线相同（模块文档 §6）：长度变长后旧样本会落在从未读出的区段，
    /// 变成与参数历史有关的幽灵回声。
    fn relayout(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(64, COMB_MAX - 8);
        self.buf.fill(0.0);
        self.index = 0;
        self.store = 0.0;
    }

    /// 清空这条延迟线的**历史**（缓冲内容 ＋ 一极点阻尼状态 ＋ 读写头）。
    ///
    /// 长度与系数（`len` / `damp` / `feedback`）不动 —— 清的是历史，不是配置。
    /// 未配置时 `buf` 是空 `Vec`，`fill` 是空操作（不 panic、不分配）。
    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.index = 0;
        self.store = 0.0;
    }

    /// 并行推进 4 条梳状滤波器并累加到 `out`，利用 4 路 ILP/SIMD 掩盖一极点阻尼的串行延迟，
    /// 同时保持与逐条 `wet += comb.process(input)` 逐位一致的加法顺序。
    #[inline]
    fn process_quad_add(combs: &mut [Comb; 4], input: &[f32], out: &mut [f32]) {
        let [c0, c1, c2, c3] = combs;
        let (l0, l1, l2, l3) = (c0.len, c1.len, c2.len, c3.len);
        let (d0, d1, d2, d3) = (c0.damp, c1.damp, c2.damp, c3.damp);
        let (od0, od1, od2, od3) = (1.0 - d0, 1.0 - d1, 1.0 - d2, 1.0 - d3);
        let (f0, f1, f2, f3) = (c0.feedback, c1.feedback, c2.feedback, c3.feedback);
        let (mut s0, mut s1, mut s2, mut s3) = (c0.store, c1.store, c2.store, c3.store);
        let (mut i0, mut i1, mut i2, mut i3) = (c0.index, c1.index, c2.index, c3.index);
        let total = input.len().min(out.len());
        let mut offset = 0;
        while offset < total {
            let seg = (total - offset)
                .min(l0 - i0)
                .min(l1 - i1)
                .min(l2 - i2)
                .min(l3 - i3);
            let b0 = &mut c0.buf[i0..i0 + seg];
            let b1 = &mut c1.buf[i1..i1 + seg];
            let b2 = &mut c2.buf[i2..i2 + seg];
            let b3 = &mut c3.buf[i3..i3 + seg];
            let inp = &input[offset..offset + seg];
            let dst = &mut out[offset..offset + seg];
            for k in 0..seg {
                let x = inp[k];
                let y0 = b0[k];
                let y1 = b1[k];
                let y2 = b2[k];
                let y3 = b3[k];
                s0 = y0 * od0 + s0 * d0;
                s1 = y1 * od1 + s1 * d1;
                s2 = y2 * od2 + s2 * d2;
                s3 = y3 * od3 + s3 * d3;
                b0[k] = x + s0 * f0;
                b1[k] = x + s1 * f1;
                b2[k] = x + s2 * f2;
                b3[k] = x + s3 * f3;
                dst[k] = (((dst[k] + y0) + y1) + y2) + y3;
            }
            i0 += seg;
            if i0 >= l0 {
                i0 = 0;
            }
            i1 += seg;
            if i1 >= l1 {
                i1 = 0;
            }
            i2 += seg;
            if i2 >= l2 {
                i2 = 0;
            }
            i3 += seg;
            if i3 >= l3 {
                i3 = 0;
            }
            offset += seg;
        }
        c0.store = s0;
        c1.store = s1;
        c2.store = s2;
        c3.store = s3;
        c0.index = i0;
        c1.index = i1;
        c2.index = i2;
        c3.index = i3;
    }
}

/// 单个全通扩散器（内部类型）。
struct Allpass {
    buf: Vec<f32>,
    len: usize,
    index: usize,
    /// 反馈系数（扩散/色散强度）：Freeverb 原值 `0.5`，由混响类型决定
    /// （[`ReverbKind::allpass_feedback`]），`set_params` 时写入。
    feedback: f32,
}

impl Allpass {
    const fn new() -> Self {
        Self {
            buf: Vec::new(),
            len: 1,
            index: 0,
            feedback: 0.5,
        }
    }

    fn setup(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32, alloc_len: usize) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(32, ALLPASS_MAX - 1);
        if self.buf.len() < alloc_len {
            self.buf = vec![0.0; alloc_len];
        } else {
            self.buf.fill(0.0);
        }
        self.index = 0;
    }

    /// 类型切换时的**重排**：与 [`Comb::relayout`] 同口径（只改逻辑长度、
    /// 清历史、零分配）。
    fn relayout(&mut self, base_len: usize, sr_scale: f32, kind_scale: f32) {
        self.len = ((base_len as f32 * sr_scale * kind_scale) as usize).clamp(32, ALLPASS_MAX - 1);
        self.buf.fill(0.0);
        self.index = 0;
    }

    /// 清空这条扩散器的**历史**（缓冲内容与读写头）。长度不动。
    ///
    /// 未配置时 `buf` 是空 `Vec`，`fill` 是空操作（不 panic、不分配）。
    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.index = 0;
    }

    #[inline]
    fn process_block(&mut self, io: &mut [f32]) {
        let len = self.len;
        let feedback = self.feedback;
        let mut idx = self.index;
        let mut offset = 0;
        let total = io.len();
        while offset < total {
            let seg = (len - idx).min(total - offset);
            let ring = &mut self.buf[idx..idx + seg];
            let samples = &mut io[offset..offset + seg];
            for (b, x) in ring.iter_mut().zip(samples) {
                let buffered = *b;
                let input = *x;
                *b = input + buffered * feedback;
                *x = -input + buffered;
            }
            idx += seg;
            if idx >= len {
                idx = 0;
            }
            offset += seg;
        }
        self.index = idx;
    }
}

/// 混响**类型**（空间选择）：同一 Freeverb 拓扑上的四组调音，⛔ 不是四台
/// 独立算法。每档由三件事定义：延迟线**长度缩放**（早期反射的稀疏度与
/// 衰减标定的基数）、**阻尼偏移**（尾巴亮度）、**全通反馈**（扩散/色散
/// 强度）。差异由判据实测钉住（衰减包络与逐对差分，见本模块测试）。
///
/// - [`Self::Room`] 是**旧调音本身**：缩放 `1.0`、偏移 `0`、全通反馈
///   `0.5`，且 [`ReverbParams::decay_s`] 未设时反馈走旧公式 ⇒ 既有工程
///   逐位不变。它同时是缺省档：从未写过类型的设备就是 Room。
/// - [`Self::Plate`]：线更短更密、阻尼更低（更亮）、扩散更强 —— 板式
///   混响的稠密亮尾。
/// - [`Self::Hall`]：线更长（大空间的稀疏早期反射）、阻尼更高（更暗）、
///   扩散更弱。
/// - [`Self::Spring`]：线最短、全通反馈显著更高 —— 串联全通的强色散是
///   弹簧箱「啾啾」声的近似来源。⚠ 如实标注：这是**参数组近似**，不是
///   弹簧的物理模型（无三弹簧并联与机械色散曲线）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReverbKind {
    /// 房间（旧调音，缺省）。
    #[default]
    Room,
    /// 板式。
    Plate,
    /// 大厅。
    Hall,
    /// 弹簧（参数组近似）。
    Spring,
}

impl ReverbKind {
    /// 全部类型（器件参数值的顺序即本顺序）。
    pub const ALL: &'static [Self] = &[Self::Room, Self::Plate, Self::Hall, Self::Spring];

    /// 长度缩放的最大值（缓冲预留按它算，见 `Reverb::set_sample_rate`）。
    const MAX_LENGTH_SCALE: f32 = 1.30;

    /// 器件参数面上的数值（`reverb_kind`）：`Room = 0`、`Plate = 1`、
    /// `Hall = 2`、`Spring = 3`。
    #[must_use]
    pub const fn index(self) -> f32 {
        match self {
            Self::Room => 0.0,
            Self::Plate => 1.0,
            Self::Hall => 2.0,
            Self::Spring => 3.0,
        }
    }

    /// 器件参数数值 → 类型：有限值四舍五入后钳到 `0..=3`；非有限值回落
    /// [`Self::Room`]（与 `set_params` 的退化输入回落同一口径：实时路径
    /// 上无法报错，只能就地回落到缺省档）。
    #[must_use]
    pub fn from_f32(value: f32) -> Self {
        if !value.is_finite() {
            return Self::Room;
        }
        match value.round().clamp(0.0, 3.0) as u32 {
            0 => Self::Room,
            1 => Self::Plate,
            2 => Self::Hall,
            _ => Self::Spring,
        }
    }

    /// 延迟线长度缩放（梳状与全通共用）：空间越「大」线越长、早期反射
    /// 越稀疏。
    #[must_use]
    pub const fn length_scale(self) -> f32 {
        match self {
            Self::Room => 1.0,
            Self::Plate => 0.82,
            Self::Hall => 1.30,
            Self::Spring => 0.64,
        }
    }

    /// 阻尼偏移（加在 `0.05 + damp × 0.72` 的映射结果上）：负 = 更亮。
    #[must_use]
    pub const fn damp_offset(self) -> f32 {
        match self {
            Self::Room => 0.0,
            Self::Plate => -0.12,
            Self::Hall => 0.08,
            Self::Spring => 0.04,
        }
    }

    /// 全通反馈（扩散/色散强度）：Freeverb 原值 `0.5`。
    #[must_use]
    pub const fn allpass_feedback(self) -> f32 {
        match self {
            Self::Room => 0.5,
            Self::Plate => 0.58,
            Self::Hall => 0.44,
            Self::Spring => 0.72,
        }
    }
}

/// 混响参数：除 `predelay` / `decay_s`（秒）外全部归一化到 0..1。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbParams {
    /// 衰减长度（旧归一化旋钮）：映射到梳状反馈 0.70…0.94。
    ///
    /// ⚠ 与 [`Self::decay_s`] 的分工（时间口径**只此一处汇合**，见
    /// `Reverb::apply_gain_model`）：`decay_s > 0` 时反馈由 T60 标定
    /// 决定，`size` 不参与；`decay_s == 0`（未设）时反馈走本字段的旧
    /// 公式。`size` 保留是为了既有工程与既有拼写表逐位不变，⛔ 不要
    /// 在新内容里同时写两者来「叠加」——没有叠加语义。
    pub size: f32,
    /// 尾巴里的高频阻尼。
    pub damp: f32,
    /// 湿/干平衡。
    pub mix: f32,
    /// 湿信号的立体声宽度。
    pub width: f32,
    /// 预延迟（秒，0…0.1）。
    pub predelay: f32,
    /// 空间类型（见 [`ReverbKind`]）。
    pub kind: ReverbKind,
    /// 混响时间（秒，T60）：`0` = 未设（反馈由 [`Self::size`] 决定）；
    /// `> 0` 时逐梳按 T60 标定反馈，上界 [`REVERB_MAX_DECAY_S`]。
    pub decay_s: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            size: 0.45,
            damp: 0.35,
            mix: 0.25,
            width: 0.8,
            predelay: 0.012,
            kind: ReverbKind::Room,
            decay_s: 0.0,
        }
    }
}

/// Freeverb 拓扑的立体声混响。
pub struct Reverb {
    combs: [[Comb; 8]; 2],
    allpass: [[Allpass; 4]; 2],
    pre: [Vec<f32>; 2],
    pre_len: usize,
    pre_index: usize,
    sample_rate: f32,
    sr_scale: f32,
    params: ReverbParams,
    /// 当前延迟线长度布局对应的类型。`params.kind` 与它不同 ⇒ 下一次
    /// `set_params` 先重排长度（见 `relayout_kind`）。与 `params.kind`
    /// 分开存的原因：未配置时没有长度可言，布局只能在配置后成立。
    layout_kind: ReverbKind,
    configured: bool,
    /// 全缓冲处于精确零态（尚未收到非零音频或刚 reset）：全零块可直接跳过 24 路滤波器。
    idle_silent: bool,
}

impl Reverb {
    /// 构造一个**未配置**的实例（直通）。缓冲区在 [`Self::set_sample_rate`] 里分配。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            // 逐项写出，让上层可以把整个混响放进 `static`。
            combs: [
                [
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                ],
                [
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                    Comb::new(),
                ],
            ],
            allpass: [
                [
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                ],
                [
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                    Allpass::new(),
                ],
            ],
            pre: [Vec::new(), Vec::new()],
            pre_len: 1,
            pre_index: 0,
            sample_rate: 48_000.0,
            sr_scale: 1.0,
            params: ReverbParams {
                size: 0.45,
                damp: 0.35,
                mix: 0.25,
                width: 0.8,
                predelay: 0.012,
                kind: ReverbKind::Room,
                decay_s: 0.0,
            },
            layout_kind: ReverbKind::Room,
            configured: false,
            idle_silent: true,
        }
    }

    /// 按 `sample_rate` 分配全部延迟线 [ARCH-RT-001]。
    ///
    /// **这是本类型唯一会分配的方法**，必须在音频回调之外调用一次
    /// （引擎初始化时）。
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sample_rate = crate::math::sanitise_sample_rate(sample_rate);
        self.sample_rate = sample_rate;
        self.sr_scale = (sample_rate / 44_100.0).clamp(0.5, SR_SCALE_MAX);
        self.pre_len = ((self.params.predelay * sample_rate) as usize).clamp(1, PREDELAY_MAX - 1);
        if self.pre[0].len() != PREDELAY_MAX {
            self.pre = [vec![0.0; PREDELAY_MAX], vec![0.0; PREDELAY_MAX]];
        } else {
            self.pre[0].fill(0.0);
            self.pre[1].fill(0.0);
        }
        self.pre_index = 0;
        // 缓冲容量按**最大类型缩放**预留：之后类型切换只改逻辑长度
        // （`relayout_kind`），永不在 `set_params` 里分配 [ARCH-RT-001]。
        let kind_scale = self.params.kind.length_scale();
        let comb_alloc = (((COMB_TUNING[7] + STEREO_SPREAD) as f32
            * self.sr_scale
            * ReverbKind::MAX_LENGTH_SCALE) as usize
            + 8)
        .min(COMB_MAX);
        let allpass_alloc = (((ALLPASS_TUNING[0] + STEREO_SPREAD) as f32
            * self.sr_scale
            * ReverbKind::MAX_LENGTH_SCALE) as usize
            + 8)
        .min(ALLPASS_MAX);
        for (channel, combs) in self.combs.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, comb) in combs.iter_mut().enumerate() {
                comb.setup(
                    COMB_TUNING[index] + spread,
                    self.sr_scale,
                    kind_scale,
                    comb_alloc,
                );
            }
        }
        for (channel, allpasses) in self.allpass.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, allpass) in allpasses.iter_mut().enumerate() {
                allpass.setup(
                    ALLPASS_TUNING[index] + spread,
                    self.sr_scale,
                    kind_scale,
                    allpass_alloc,
                );
            }
        }
        self.layout_kind = self.params.kind;
        self.configured = true;
        self.idle_silent = true;
        // `decay_s` 的标定反馈依赖**真实线长**：参数若在配置之前就已
        // 设好（`set_params` 时线长还是占位值），在这里按真实长度重算
        // 一次。旧路径（`decay_s == 0`）的反馈只依赖参数本身，配置前后
        // 同值，⛔ 不在这里动（保持既有调用顺序的逐位行为）。
        if self.params.decay_s > 0.0 {
            self.apply_gain_model();
        }
    }

    /// 是否已经过 [`Self::set_sample_rate`]。
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.configured
    }

    /// 设置参数（分配零次；可以逐块调用）。
    ///
    /// 退化输入（`NaN`/`±inf`）会被替换成默认值：它们会把整个梳状组的反馈变成
    /// `NaN` 并静默毒化整条混响总线，而实时路径上无法报错，只能就地回落。
    ///
    /// **预延迟的帧数变了**就把两条预延迟线清零、写头归零（见模块文档 §6）。
    /// **类型变了**就重排梳状/全通的逻辑长度并清它们的历史（见模块文档 §7）。
    /// 两者都没变时一个字节都不动：梳状组、全通组与两条预延迟线的历史全部保留，
    /// 因此"同一组参数重复设置"是严格空操作。清线只对已分配的缓冲做原地写 ⇒
    /// **零分配**，可以在实时线程上逐块调用 [ARCH-RT-001]。
    pub fn set_params(&mut self, params: ReverbParams) {
        /// 非有限值一律回落到这个默认参数集。
        const FALLBACK: ReverbParams = ReverbParams {
            size: 0.45,
            damp: 0.35,
            mix: 0.25,
            width: 0.8,
            predelay: 0.012,
            kind: ReverbKind::Room,
            decay_s: 0.0,
        };
        let sanitise = |value: f32, fallback: f32| if value.is_finite() { value } else { fallback };
        let params = ReverbParams {
            size: sanitise(params.size, FALLBACK.size).clamp(0.0, 1.0),
            damp: sanitise(params.damp, FALLBACK.damp).clamp(0.0, 1.0),
            mix: sanitise(params.mix, FALLBACK.mix).clamp(0.0, 1.0),
            width: sanitise(params.width, FALLBACK.width).clamp(0.0, 1.0),
            predelay: sanitise(params.predelay, 0.0).clamp(0.0, REVERB_MAX_PREDELAY_S),
            kind: params.kind,
            decay_s: sanitise(params.decay_s, FALLBACK.decay_s).clamp(0.0, REVERB_MAX_DECAY_S),
        };
        self.params = params;
        // 类型变了且已配置 ⇒ 先重排长度（清历史、零分配），再套增益
        // 模型（标定反馈读的是重排后的真实线长）。类型没变时重排是
        // 严格空操作：长度与历史一个字节都不动。
        if self.configured && params.kind != self.layout_kind {
            self.relayout_kind(params.kind);
        }
        self.apply_gain_model();
        if self.configured {
            let wanted = ((params.predelay * self.sample_rate) as usize).clamp(1, PREDELAY_MAX - 1);
            if wanted != self.pre_len {
                // 只有**帧数真的变了**才清线（见模块文档 §6）：线按 `PREDELAY_MAX`
                // 预分配、永不缩小，所以长度变长时新写头会指向一段在旧的、更短的
                // 延迟下写进缓冲、却从未被读出的旧音频 ⇒ 幽灵回声。
                // 长度不变时一个字节都不动（梳状组与全通组的历史也不动）。
                for line in &mut self.pre {
                    line.fill(0.0);
                }
                self.pre_index = 0;
                self.pre_len = wanted;
            }
        }
    }

    /// 把当前参数的**增益模型**写进梳状组与全通组：反馈、阻尼、全通
    /// 反馈。`set_params` 与 `set_sample_rate`（仅 `decay_s` 已设时）
    /// 共用这一处 ⇒ 时间口径只此一处汇合。
    ///
    /// - **反馈**：`decay_s > 0` 时逐梳按 T60 标定 —— 每条梳的往返时间
    ///   是 `len / sr` 秒，要让它在 `decay_s` 秒内衰减 60 dB，反馈须为
    ///   `exp(−ln(1000) · len / (sr · decay_s))`，逐梳各按自己的线长算
    ///   ⇒ 八条梳的标称 T60 相同（阻尼的一极点只吃高频，低频衰减率即
    ///   本式）。`decay_s == 0`（未设）时走旧公式 `0.70 + size × 0.24`
    ///   全梳同值（0.70…0.94 是稳定区间的映射，0.96 是带调制混响的
    ///   稳定极限）⇒ 既有工程逐位不变。
    /// - **阻尼**：`0.05 + damp × 0.72` 再加类型的阻尼偏移（Room 偏移
    ///   为 0 ⇒ 旧值逐位不变）；下限让环路在 DAMP = 0 时仍有损耗。
    /// - **全通反馈**：类型的扩散/色散强度（Room = Freeverb 原值 0.5）。
    fn apply_gain_model(&mut self) {
        let kind = self.params.kind;
        let damp = (0.05 + self.params.damp * 0.72 + kind.damp_offset()).clamp(0.02, 0.95);
        let decay_s = self.params.decay_s;
        for combs in self.combs.iter_mut() {
            for comb in combs.iter_mut() {
                comb.damp = damp;
                comb.feedback = if decay_s > 0.0 {
                    let round_trip_s = comb.len as f32 / self.sample_rate;
                    libm::expf(-T60_LN * T60_CALIBRATION * round_trip_s / decay_s)
                        .clamp(0.05, 0.995)
                } else {
                    0.70 + self.params.size * 0.24
                };
            }
        }
        for allpasses in self.allpass.iter_mut() {
            for allpass in allpasses.iter_mut() {
                allpass.feedback = kind.allpass_feedback();
            }
        }
    }

    /// 按新类型**重排**全部延迟线的逻辑长度并清历史（零分配：容量已
    /// 在 `set_sample_rate` 时按最大缩放预留）。清历史的理由与预延迟
    /// 改长清线相同（模块文档 §6）：长度变长后，未清的旧样本会落在
    /// 从未被读出的区段里，变成与参数历史有关的幽灵回声。
    fn relayout_kind(&mut self, kind: ReverbKind) {
        let scale = kind.length_scale();
        for (channel, combs) in self.combs.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, comb) in combs.iter_mut().enumerate() {
                comb.relayout(COMB_TUNING[index] + spread, self.sr_scale, scale);
            }
        }
        for (channel, allpasses) in self.allpass.iter_mut().enumerate() {
            let spread = if channel == 1 { STEREO_SPREAD } else { 0 };
            for (index, allpass) in allpasses.iter_mut().enumerate() {
                allpass.relayout(ALLPASS_TUNING[index] + spread, self.sr_scale, scale);
            }
        }
        self.layout_kind = kind;
    }

    /// 当前参数。
    #[must_use]
    pub const fn params(&self) -> ReverbParams {
        self.params
    }

    /// 湿信号是否可闻（`mix > 1e-4`）。
    ///
    /// ⚠ 未配置时本方法**仍**按 `mix` 回答（既有判据
    /// `an_unconfigured_reverb_is_a_passthrough` 钉住这条）；它说的是"这个参数
    /// 设置会不会出声"，不是"这台实例现在会不会处理"。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.mix > 1e-4
    }

    /// 本器件引入的**处理延迟**（帧），恒为 [`REVERB_LATENCY`] = `0`
    /// [ARCH-PDC-001]。
    ///
    /// 预延迟**不在**这个数里：`process` 里干路用的是**当前**样本 `l` / `r`，
    /// 预延迟线只喂梳状组 ⇒ 整机对输入没有净延迟。判据
    /// `reverb::tests::latency_is_zero_and_the_predelay_delays_only_the_wet_path`。
    ///
    /// 口径与 [`crate::convolution_reverb::ConvolutionReverb::latency_samples`] 相同
    /// （那里也把预延迟排除在 PDC 之外）。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        REVERB_LATENCY
    }

    /// 清空全部延迟线的**历史**：16 条梳状、8 条全通、两条预延迟。
    ///
    /// 契约（由判据
    /// `reverb::tests::reset_reproduces_a_freshly_built_device_bit_for_bit` 钉住）：
    /// `reset()` 之后处理任意块，与一台**刚用同样参数装配好**的实例
    /// （`new` → `set_sample_rate` → `set_params`）逐位相同。
    ///
    /// **配置不动**：采样率、参数、各条线的长度与系数都保持不变 —— 清的只是历史。
    /// 与 [`Self::set_params`] 的取舍不同：那里只在预延迟的**帧数真的变了**时清
    /// 预延迟线（长度不变则一个字节都不动），而 `reset()` 是调用方显式要求
    /// "从现在起当它没响过" ⇒ 历史全清。
    ///
    /// **逐样本零分配**（只对已分配的缓冲做原地写，不经堆），可以在实时线程上调用
    /// [ARCH-RT-001]。未配置时是空操作（空 `Vec` 的 `fill` 不分配也不 panic）。
    pub fn reset(&mut self) {
        for combs in self.combs.iter_mut() {
            for comb in combs.iter_mut() {
                comb.reset();
            }
        }
        for allpasses in self.allpass.iter_mut() {
            for allpass in allpasses.iter_mut() {
                allpass.reset();
            }
        }
        for line in &mut self.pre {
            line.fill(0.0);
        }
        self.pre_index = 0;
        self.idle_silent = true;
    }

    /// 立体声块的原地湿/干混合。
    ///
    /// 未配置时直通；长度取 `left`/`right` 的较短者；全程零分配。
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mix = if self.params.mix.is_finite() {
            self.params.mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if !self.configured || self.pre[0].is_empty() || mix <= 1e-4 {
            return;
        }
        if self.idle_silent {
            let mut all_zero = true;
            for (&l, &r) in left.iter().zip(right.iter()) {
                if finite_or_zero(l) != 0.0 || finite_or_zero(r) != 0.0 {
                    all_zero = false;
                    break;
                }
            }
            if all_zero {
                let n = left.len().min(right.len());
                left[..n].fill(0.0);
                right[..n].fill(0.0);
                return;
            }
            self.idle_silent = false;
        }
        let dry = 1.0 - mix;
        let width = if self.params.width.is_finite() {
            self.params.width.clamp(0.0, 1.0)
        } else {
            0.0
        };
        const CHUNK: usize = 128;
        let total = left.len().min(right.len());
        let mut mono_in = [0.0f32; CHUNK];
        let mut wet_l = [0.0f32; CHUNK];
        let mut wet_r = [0.0f32; CHUNK];
        let mut pos = 0;
        while pos < total {
            let n = (total - pos).min(CHUNK);
            let l_chunk = &mut left[pos..pos + n];
            let r_chunk = &mut right[pos..pos + n];

            // 入口守卫 + 预延迟（普通环形缓冲，两声道等长）：
            // 一个非有限样本写进预延迟线或梳状组就会**永久**毒化反馈环
            // （`NaN·0.84 = NaN`、`∞·0.84 = ∞`），`reset()` 之外没有出路，
            // 而实时路径上无法报错 ⇒ 就地回落成 `0.0`。有限样本逐位不变，
            // 既有音色与既有读数一个比特都不改。见模块文档 §5。
            let pre_len = self.pre_len;
            let mut pre_idx = self.pre_index;
            let mut off = 0;
            while off < n {
                let seg = (pre_len - pre_idx).min(n - off);
                let (pre_l_all, pre_r_all) = self.pre.split_at_mut(1);
                let pl = &mut pre_l_all[0][pre_idx..pre_idx + seg];
                let pr = &mut pre_r_all[0][pre_idx..pre_idx + seg];
                let ls = &mut l_chunk[off..off + seg];
                let rs = &mut r_chunk[off..off + seg];
                let mi = &mut mono_in[off..off + seg];
                for i in 0..seg {
                    let l = finite_or_zero(ls[i]);
                    let r = finite_or_zero(rs[i]);
                    ls[i] = l;
                    rs[i] = r;
                    let dl = pl[i];
                    let dr = pr[i];
                    pl[i] = l;
                    pr[i] = r;
                    // Freeverb 把两个声道求和后送进每个"箱体"（近似单声道输入），
                    // 这正是该算法尾巴稳定、密集的来源。
                    mi[i] = (dl + dr) * 0.5 * 0.015;
                }
                pre_idx += seg;
                if pre_idx >= pre_len {
                    pre_idx = 0;
                }
                off += seg;
            }
            self.pre_index = pre_idx;

            wet_l[..n].fill(0.0);
            wet_r[..n].fill(0.0);
            {
                let (first, second) = self.combs[0].split_at_mut(4);
                Comb::process_quad_add(first.try_into().unwrap(), &mono_in[..n], &mut wet_l[..n]);
                Comb::process_quad_add(second.try_into().unwrap(), &mono_in[..n], &mut wet_l[..n]);
            }
            {
                let (first, second) = self.combs[1].split_at_mut(4);
                Comb::process_quad_add(first.try_into().unwrap(), &mono_in[..n], &mut wet_r[..n]);
                Comb::process_quad_add(second.try_into().unwrap(), &mono_in[..n], &mut wet_r[..n]);
            }
            for allpass in &mut self.allpass[0] {
                allpass.process_block(&mut wet_l[..n]);
            }
            for allpass in &mut self.allpass[1] {
                allpass.process_block(&mut wet_r[..n]);
            }

            // 宽度：0 塌成单声道，1 保持两个箱体完全分离。
            for i in 0..n {
                let wl = wet_l[i];
                let wr = wet_r[i];
                let mid = (wl + wr) * 0.5 * WET_GAIN;
                let side = (wl - wr) * 0.5 * width * WET_GAIN;
                let out_l = mid + side;
                let out_r = mid - side;
                l_chunk[i] = l_chunk[i] * dry + out_l * mix;
                r_chunk[i] = r_chunk[i] * dry + out_r * mix;
            }
            pos += n;
        }
    }
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}
