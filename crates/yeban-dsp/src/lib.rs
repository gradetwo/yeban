//! # yeban-dsp — 纯数学 DSP 原语
#![forbid(unsafe_code)]

pub mod amp_cab;
pub mod audio_clip_transform;
pub mod band_solo;
pub mod block;
pub mod channel_strip;
pub mod clipper;
pub mod comb;
pub mod compressor;
pub mod convolution;
pub mod convolution_reverb;
pub mod convolution_stereo;
/// 零堆分配无延迟双向声固耦合实时物理建模内核（Tustin 预畸变 + MIMO 桥散射 + Friedlander 隐式弓弦）。
pub mod coupled_body;
/// 9 大中国民族耦合声学物理建模乐器的统一实时 MIDI/CC 声部封装（零堆分配）。
pub mod coupled_drums;
pub mod coupled_folk_voice;
pub mod coupled_metallophone;
/// 半解析瑞利-里兹声固耦合求解器导出的五种民族乐器预计算无源预设。
pub mod coupled_presets;
/// 基于零延迟双向声固耦合内核的古琴、二胡、琵琶、三弦、古筝实时物理建模引擎。
pub mod coupled_strings;
/// 基于三大统一无源物理内核的中国民乐管乐引擎（唢呐、陶埙、竹笛、洞箫）与 CMA-ES 预筛器。
pub mod coupled_western;
pub mod coupled_winds;
pub mod deesser;
pub mod delay;
pub mod denoise;
pub mod device_param;
pub mod drums;
pub mod envelope;
/// 古琴数字波导物理建模声部（3 阶 Lagrange 时变延迟 + 拨弦梳状 + 动态丝弦摩擦声 + 通透琴体共振）。
pub mod erhu_dwg;
pub mod exciter;
pub mod filter;
/// 民族拉弦与竹管吹奏乐器 72 字节参数律物理建模（二胡、马头琴、竹笛、洞箫）。
pub mod folk_law;
pub mod gate;
pub mod guqin_dwg;
/// 工作区统一默认采样率（Hz，与 `yeban_model::DEFAULT_SAMPLE_RATE_HZ` 对齐）。
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;
/// 工作区统一默认采样率（`f32` 形式）。
pub const DEFAULT_SAMPLE_RATE_F32: f32 = 48_000.0;
/// 工作区统一默认采样率（`f64` 形式）。
pub const DEFAULT_SAMPLE_RATE_F64: f64 = 48_000.0;

pub mod limiter;
pub mod loop_window;
pub mod loudness;
pub mod math;
/// 民族金石体鸣物理建模声部（编钟、编磬）。
pub mod metallophone_modal;
pub mod meter;
/// 原生模态共振器核心（T-FIX-317）：四模型 + 噪声/mallet 激励 + 单共振器声部。
pub mod modal;
/// 实测模态包络 + 音高对齐残差层合成器（YMR1，用于琵琶与古琴）。
pub mod modal_residual;
pub mod modulation;
pub mod multiband_comp;
pub mod noise;
pub mod noise_source;
pub mod oscillator;
pub mod oversample;
pub mod phase_align_auto;
pub mod pitch_bandlimit;
/// 民族弹拨乐器双极化数字波导物理建模声部（古筝、中阮、三弦）。
pub mod plucked_dwg;
pub mod polysynth;
/// 民族簧管物理建模声部（葫芦丝、巴乌、芦笙、唢呐）。
pub mod reed_dwg;
pub mod reverb;
pub mod sample_delay;
pub mod sample_edit;
pub mod shaping;
pub mod silence;
pub mod slicer;
pub mod smoothing;
pub mod song_overview;
pub mod song_overview_report;
pub mod stem_sep;
/// 唐代燕乐木击节拍乐器物理建模（拍板、歌板，零堆分配）。
pub mod tang_percussion;
pub mod tape;
/// 几百字节参数律音色建模（60 字节物理建模乐器律 + 54 字节合成器基因组）。
pub mod timbre_law;
pub mod vocal_chunk;
pub mod vocal_per_note_eq;
pub mod vocal_pitch_shift;
pub mod vocal_refine;
pub mod vocal_rider;
pub mod vocal_shifter;
pub mod vocal_timemap;
pub mod voice_filter;
pub mod wind_dwg;

/// 采样率的合法性下限（Hz）。所有需要采样率的构造/配置入口都用它做钳制，
pub const MIN_SAMPLE_RATE: f32 = 1_000.0;

/// Shared assertions for unit tests.
#[cfg(test)]
pub(crate) mod test_util {
    pub(crate) fn assert_close(actual: f32, expected: f32, tol: f32) {
        assert!(
            (actual - expected).abs() <= tol,
            "actual {actual} != expected {expected} (tol {tol})"
        );
    }
}
