//! 高速二进制管道吹管物理建模评估器：供 Python CMA-ES 真实录音标定直接调用精确 Rust 吹管引擎。
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：
//!   inst_id: u32 (0=suona, 1=xun, 2=dizi, 3=dongxiao)
//!   n_samples: u32
//!   f0_hz: f32
//!   breath: f32
//!   params[12]: [f32; 12]
//! 响应：
//!   prescreen_penalty: f32 (0.0 表示通过 0.05ms 解析预筛；>0.0 表示未通过，后续样本全 0)
//!   samples: [f32; n_samples] (单声道 0.5*(L+R))

use std::io::{self, Read, Write};
use yeban_dsp::coupled_winds::{
    CoupledDiziEngine, CoupledDongxiaoEngine, CoupledSuonaEngine, CoupledXunEngine, DiziParams,
    DongxiaoParams, JetWindControl, SuonaControl, SuonaParams, XunControl, XunParams,
    prescreen_dizi, prescreen_dongxiao, prescreen_suona, prescreen_xun,
};

const FS: f32 = 48_000.0;
const WARMUP_SAMPLES: usize = 16_800; // 0.35s 预热进入稳态自激

fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_f32<R: Read>(r: &mut R) -> io::Result<f32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(f32::from_le_bytes(b))
}

fn read_params12<R: Read>(r: &mut R) -> io::Result<[f32; 12]> {
    let mut bytes = [0u8; 48];
    r.read_exact(&mut bytes)?;
    let mut out = [0.0f32; 12];
    for (i, slot) in out.iter_mut().enumerate() {
        let o = i * 4;
        *slot = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    }
    Ok(out)
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = io::BufWriter::new(stdout.lock());

    loop {
        let inst_id = match read_u32(&mut reader) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        let n_samples = read_u32(&mut reader)? as usize;
        let f0 = read_f32(&mut reader)?;
        let breath = read_f32(&mut reader)?;
        let p = read_params12(&mut reader)?;

        let mut out_bytes = Vec::with_capacity((n_samples + 1) * 4);
        match inst_id {
            0 => {
                let sp = SuonaParams {
                    kappa_apex: p[0],
                    r_staple: p[1],
                    tau_staple_ratio: p[2],
                    g_reed_0: p[3],
                    f_reed: p[4],
                    zeta_reed: p[5],
                    eps_beat: p[6],
                    f_c_base: p[7],
                    f_bell: p[8],
                    q_bell: p[9],
                    alpha_wall: p[10],
                };
                let ps = prescreen_suona(&sp, f0, FS);
                if !ps.passed {
                    out_bytes.extend_from_slice(&ps.penalty.max(1.0).to_le_bytes());
                    out_bytes.resize((n_samples + 1) * 4, 0);
                } else {
                    out_bytes.extend_from_slice(&0.0f32.to_le_bytes());
                    let mut eng = CoupledSuonaEngine::new(FS, sp);
                    let ctrl = SuonaControl {
                        breath_pressure: breath,
                        fingering_hz: f0,
                        open_holes: 3,
                        lip_bend: 0.0,
                        vocal_formant_hz: 900.0,
                        flutter: 0.0,
                        tongue_contact: 0.0,
                    };
                    for _ in 0..WARMUP_SAMPLES {
                        let _ = eng.tick(&ctrl);
                    }
                    for _ in 0..n_samples {
                        let (l, r) = eng.tick(&ctrl);
                        out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                    }
                }
            }
            1 => {
                let xp = XunParams {
                    q_helm_0: p[0],
                    r_emb_area: p[1],
                    b_jet_soft: p[2],
                    eta_bias_0: p[3],
                    r_vortex_nl: p[4],
                    kappa_turb: p[5],
                    fc1_ratio: p[6],
                    fc2_ratio: p[7],
                    alpha_clay_hf: p[8],
                };
                // 参考音频若为中高音，按合理大埙基准筒音映射（确保 f0 在 1.0..2.1 倍筒音内）
                let base_f0 = (f0 / 1.55).clamp(180.0, 340.0);
                let ps = prescreen_xun(&xp, base_f0, FS);
                if !ps.passed {
                    out_bytes.extend_from_slice(&ps.penalty.max(1.0).to_le_bytes());
                    out_bytes.resize((n_samples + 1) * 4, 0);
                } else {
                    out_bytes.extend_from_slice(&0.0f32.to_le_bytes());
                    let mut eng = CoupledXunEngine::new(FS, base_f0, xp);
                    let ctrl = XunControl {
                        breath_pressure: breath,
                        target_hz: f0,
                        custom_holes: None,
                        shade: 0.0,
                    };
                    for _ in 0..WARMUP_SAMPLES {
                        let _ = eng.tick(&ctrl);
                    }
                    for _ in 0..n_samples {
                        let (l, r) = eng.tick(&ctrl);
                        out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                    }
                }
            }
            2 => {
                let dp = DiziParams {
                    r_cork: p[0],
                    g_jet_0: p[1],
                    b_jet_ratio: p[2],
                    f_dimo: p[3],
                    zeta_dimo: p[4],
                    chi_dimo: p[5],
                    p_dimo_th: p[6],
                    beta_asym: p[7],
                    f_c_holes: p[8],
                    alpha_bamboo: p[9],
                    kappa_turb: p[10],
                };
                let ps = prescreen_dizi(&dp, f0, FS);
                if !ps.passed {
                    out_bytes.extend_from_slice(&ps.penalty.max(1.0).to_le_bytes());
                    out_bytes.resize((n_samples + 1) * 4, 0);
                } else {
                    out_bytes.extend_from_slice(&0.0f32.to_le_bytes());
                    let mut eng = CoupledDiziEngine::new(FS, dp);
                    let ctrl = JetWindControl {
                        breath_pressure: breath,
                        target_hz: f0,
                        embouchure_tightness: 0.45,
                        tongue_valve: 0.0,
                        flutter_depth: 0.0,
                        finger_slap_impulse: 0.0,
                        vib_ref_pressure: breath,
                    };
                    for _ in 0..WARMUP_SAMPLES {
                        let _ = eng.tick(&ctrl);
                    }
                    for _ in 0..n_samples {
                        let (l, r) = eng.tick(&ctrl);
                        out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                    }
                }
            }
            3 => {
                let dxp = DongxiaoParams {
                    g_jet_0: p[0],
                    b_jet_ratio: p[1],
                    f_emb_inertance: p[2],
                    f_c_holes: p[3],
                    alpha_bamboo: p[4],
                    kappa_velvet: p[5],
                    f_velvet_lp: p[6],
                    kappa_lip: p[7],
                };
                let ps = prescreen_dongxiao(&dxp, f0, FS);
                if !ps.passed {
                    out_bytes.extend_from_slice(&ps.penalty.max(1.0).to_le_bytes());
                    out_bytes.resize((n_samples + 1) * 4, 0);
                } else {
                    out_bytes.extend_from_slice(&0.0f32.to_le_bytes());
                    let mut eng = CoupledDongxiaoEngine::new(FS, dxp);
                    let ctrl = JetWindControl {
                        breath_pressure: breath,
                        target_hz: f0,
                        embouchure_tightness: 0.35,
                        tongue_valve: 0.0,
                        flutter_depth: 0.0,
                        finger_slap_impulse: 0.0,
                        vib_ref_pressure: breath,
                    };
                    for _ in 0..WARMUP_SAMPLES {
                        let _ = eng.tick(&ctrl);
                    }
                    for _ in 0..n_samples {
                        let (l, r) = eng.tick(&ctrl);
                        out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                    }
                }
            }
            _ => break,
        }
        writer.write_all(&out_bytes)?;
        writer.flush()?;
    }
    Ok(())
}
