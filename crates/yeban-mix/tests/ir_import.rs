//! T-FIX-2012501 真实 IR 导入判据：WAV/AIFF 烘焙数值与卷积接线。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
use yeban_mix::{BakedImpulseResponse, IrImportError, bake_impulse_response, convolution_of_baked};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, ParameterValue};

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

struct TempFile(PathBuf);

impl TempFile {
    fn new(extension: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!(
            "yeban-ir-{}-{}.{}",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed),
            extension
        ));
        std::fs::write(&path, bytes).expect("写测试 IR");
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn peak(ir: &BakedImpulseResponse) -> f32 {
    ir.left()
        .iter()
        .fold(0.0f32, |acc, value| acc.max(value.abs()))
}

fn wav_pcm16(channels: u16, sample_rate: u32, frames: &[Vec<i16>]) -> Vec<u8> {
    let mut data = Vec::new();
    for frame in frames {
        for sample in frame {
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn extended_80(sample_rate: u32) -> [u8; 10] {
    let exponent = 31 - sample_rate.leading_zeros();
    let normalized = f64::from(sample_rate) / 2f64.powi(exponent as i32);
    let mantissa = (normalized * 2f64.powi(63)) as u64;
    let biased = 16_383 + exponent;
    let mut out = [0u8; 10];
    out[0] = ((biased >> 8) & 0x7f) as u8;
    out[1] = (biased & 0xff) as u8;
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

fn aiff_pcm16(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut comm = Vec::new();
    comm.extend_from_slice(&1u16.to_be_bytes());
    comm.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    comm.extend_from_slice(&16u16.to_be_bytes());
    comm.extend_from_slice(&extended_80(sample_rate));
    let mut ssnd = Vec::new();
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    ssnd.extend_from_slice(&0u32.to_be_bytes());
    for sample in samples {
        ssnd.extend_from_slice(&sample.to_be_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"FORM");
    out.extend_from_slice(&((4 + 8 + comm.len() + 8 + ssnd.len()) as u32).to_be_bytes());
    out.extend_from_slice(b"AIFF");
    out.extend_from_slice(b"COMM");
    out.extend_from_slice(&(comm.len() as u32).to_be_bytes());
    out.extend_from_slice(&comm);
    out.extend_from_slice(b"SSND");
    out.extend_from_slice(&(ssnd.len() as u32).to_be_bytes());
    out.extend_from_slice(&ssnd);
    out
}

#[test]
fn stereo_wav_is_resampled_aligned_normalized_and_faded() {
    let mut frames = vec![vec![0i16; 2]; 64];
    frames[8][0] = 12_000;
    frames[10][1] = -8_000;
    for offset in 1..16 {
        frames[8 + offset][0] = (4_000 / i32::from(offset as i16)) as i16;
        frames[10 + offset][1] = (-2_500 / i32::from(offset as i16)) as i16;
    }
    let file = TempFile::new("wav", &wav_pcm16(2, 44_100, &frames));
    let baked = bake_impulse_response(file.path(), 48_000).expect("WAV 应可烘焙");
    assert_eq!(baked.sample_rate(), 48_000);
    assert_eq!(baked.source_channels(), 2);
    assert!(baked.right().is_some(), "立体声 WAV 必须保留右声道");
    assert!(baked.frames() > 0);
    assert_eq!(peak(&baked), 1.0, "归一化峰值必须恰为 1.0");
    assert!(
        baked.left()[0].abs() >= 0.05,
        "首波必须对齐到输出头部: {}",
        baked.left()[0]
    );
    assert_eq!(
        *baked.left().last().expect("非空"),
        0.0,
        "尾部淡出最后一帧必须为 0"
    );
}

#[test]
fn aiff_pcm_is_read_and_first_wave_is_trimmed() {
    let mut samples = vec![0i16; 32];
    samples[4] = 16_000;
    for offset in 1..8 {
        samples[4 + offset] = (1_000 / i32::from(offset as i16)) as i16;
    }
    let file = TempFile::new("aiff", &aiff_pcm16(48_000, &samples));
    let baked = bake_impulse_response(file.path(), 48_000).expect("AIFF 应可烘焙");
    assert_eq!(baked.source_channels(), 1);
    assert_eq!(baked.source_frames(), 32);
    assert_eq!(baked.trimmed_frames(), 4, "AIFF 首波前的 4 帧应被裁掉");
    assert_eq!(baked.frames(), 28);
    assert_eq!(baked.left()[0], 1.0);
    assert_eq!(baked.right(), None);
    // 归一化后逐帧钉住前 8 个数值（16000 为峰值，后续为整数商）。
    let expected = [
        1.0,
        1000.0 / 16000.0,
        500.0 / 16000.0,
        333.0 / 16000.0,
        250.0 / 16000.0,
        200.0 / 16000.0,
        166.0 / 16000.0,
        142.0 / 16000.0,
    ];
    for (index, expected) in expected.iter().enumerate() {
        assert!(
            (baked.left()[index] - expected).abs() <= 1.0e-6,
            "第 {index} 帧 {} != {expected}",
            baked.left()[index]
        );
    }
}

#[test]
fn bad_files_are_rejected_loudly() {
    let random = TempFile::new("bin", b"not an audio container");
    assert!(matches!(
        bake_impulse_response(random.path(), 48_000),
        Err(IrImportError::Unsupported(_))
    ));

    let silent = TempFile::new("wav", &wav_pcm16(1, 48_000, &vec![vec![0i16]; 8]));
    assert!(matches!(
        bake_impulse_response(silent.path(), 48_000),
        Err(IrImportError::Silent)
    ));

    let mut three = vec![vec![0i16; 3]; 8];
    three[0][0] = 1;
    let too_many = TempFile::new("wav", &wav_pcm16(3, 48_000, &three));
    assert!(matches!(
        bake_impulse_response(too_many.path(), 48_000),
        Err(IrImportError::TooManyChannels(3))
    ));
}

fn convolution_device() -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::default(),
        name: "Conv".to_owned(),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: vec![
            ParameterValue {
                name: "conv_dry".to_owned(),
                value: 0.0,
                unit: None,
            },
            ParameterValue {
                name: "conv_wet".to_owned(),
                value: 1.0,
                unit: None,
            },
            ParameterValue {
                name: "conv_ir_gain_db".to_owned(),
                value: 0.0,
                unit: None,
            },
        ],
        latency_samples: 0,
        plugin: None,
    }
}

#[test]
fn baked_ir_feeds_the_existing_convolution_plan_and_matches_direct_convolution() {
    let mut samples = vec![vec![0i16; 1]; 40];
    samples[3][0] = 10_000;
    samples[4][0] = -4_000;
    samples[5][0] = 2_000;
    let file = TempFile::new("wav", &wav_pcm16(1, 48_000, &samples));
    let baked = bake_impulse_response(file.path(), 48_000).expect("WAV 应可烘焙");
    let plan = convolution_of_baked(&convolution_device(), &baked).expect("卷积计划");
    assert_eq!(plan.ir(), baked.left());
    assert_eq!(plan.ir_r(), None);

    let mut shell = ConvolutionReverb::new();
    shell.set_sample_rate(48_000.0);
    assert_eq!(
        shell.set_stereo_impulse_response(plan.ir(), plan.ir()),
        plan.ir().len()
    );
    shell.set_params(ConvolutionReverbParams {
        pre_delay_s: 0.0,
        dry: 0.0,
        wet: 1.0,
        ir_gain_db: 0.0,
    });
    let frames = plan.ir().len();
    let mut block = vec![0.0f32; 2 * (frames + 16)];
    block[0] = 1.0;
    block[1] = 1.0;
    shell.process(&mut block);
    for (index, expected) in baked.left().iter().enumerate() {
        assert!(
            (block[2 * index] - expected).abs() <= 1.0e-5,
            "离线卷积第 {index} 帧: {} != {expected}",
            block[2 * index]
        );
    }
}
