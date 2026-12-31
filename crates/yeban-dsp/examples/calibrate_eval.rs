//! 高速二进制管道物理建模评估器：供 Python CMA-ES 真实录音参数反演直接调用精确 Rust 引擎。
//!
//! 协议（小端序循环流，EOF 退出）：
//! 请求：
//!   inst_id: u32 (0=guqin, 1=erhu, 2=pipa, 3=sanxian, 4=guzheng)
//!   n_samples: u32
//!   f0_hz: f32
//!   extra[8]: [f32; 8] (弹拨乐用前5项 CalibratedPluckParams；二胡用全部8项 CalibratedErhuParams)
//!   port_gain: f32
//!   port_delay_samples: u32
//!   body arrays: h_c[M], h_s[M], b0[P*M], b1[P*M], c0[P*M], c1[P*M],
//!                wt0[M], wt1[M], wp0[M], wp1[M], bp0[M], bp1[M], yb0[P*P], sb[P*P]
//! 响应：
//!   samples: [f32; n_samples] (单声道 0.5*(L+R))

use std::io::{self, Read, Write};
use yeban_dsp::coupled_body::CoupledVibroAcousticBody;
use yeban_dsp::coupled_strings::{
    CalibratedErhuParams, CalibratedPluckParams, CoupledErhuEngine, CoupledGuqinEngine,
    CoupledGuzhengEngine, CoupledPipaEngine, CoupledSanxianEngine,
};

const FS: f32 = 48_000.0;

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

fn read_arr_1d<R: Read, const N: usize>(r: &mut R) -> io::Result<[f32; N]> {
    let mut bytes = vec![0u8; N * 4];
    r.read_exact(&mut bytes)?;
    let mut out = [0.0f32; N];
    for (i, slot) in out.iter_mut().enumerate() {
        let o = i * 4;
        *slot = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
    }
    Ok(out)
}

fn read_arr_2d<R: Read, const A: usize, const B: usize>(r: &mut R) -> io::Result<[[f32; B]; A]> {
    let mut bytes = vec![0u8; A * B * 4];
    r.read_exact(&mut bytes)?;
    let mut out = [[0.0f32; B]; A];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, slot) in row.iter_mut().enumerate() {
            let o = (i * B + j) * 4;
            *slot = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        }
    }
    Ok(out)
}

fn read_body<R: Read, const M: usize, const P: usize>(
    r: &mut R,
) -> io::Result<CoupledVibroAcousticBody<M, P, 32>> {
    let port_gain = read_f32(r)?;
    let port_delay = read_u32(r)? as usize;
    let h_c = read_arr_1d::<R, M>(r)?;
    let h_s = read_arr_1d::<R, M>(r)?;
    let b0 = read_arr_2d::<R, P, M>(r)?;
    let b1 = read_arr_2d::<R, P, M>(r)?;
    let c0 = read_arr_2d::<R, P, M>(r)?;
    let c1 = read_arr_2d::<R, P, M>(r)?;
    let wt0 = read_arr_1d::<R, M>(r)?;
    let wt1 = read_arr_1d::<R, M>(r)?;
    let wp0 = read_arr_1d::<R, M>(r)?;
    let wp1 = read_arr_1d::<R, M>(r)?;
    let bp0 = read_arr_1d::<R, M>(r)?;
    let bp1 = read_arr_1d::<R, M>(r)?;
    let yb0 = read_arr_2d::<R, P, P>(r)?;
    let sb = read_arr_2d::<R, P, P>(r)?;
    Ok(CoupledVibroAcousticBody::from_precomputed(
        h_c, h_s, b0, b1, c0, c1, wt0, wt1, wp0, wp1, bp0, bp1, port_gain, port_delay, yb0, sb,
    ))
}

fn pluck_params(e: &[f32; 8]) -> CalibratedPluckParams {
    CalibratedPluckParams {
        loop_gain: e[0],
        lp_alpha: e[1],
        pluck_pos: e[2],
        hardness: e[3],
        body_lp_alpha: e[4],
    }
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
        let extra = read_arr_1d::<_, 8>(&mut reader)?;

        let mut out_bytes = Vec::with_capacity(n_samples * 4);
        match inst_id {
            0 => {
                let body = read_body::<_, 44, 14>(&mut reader)?;
                let mut eng =
                    CoupledGuqinEngine::with_body_and_params(body, pluck_params(&extra), FS);
                eng.pluck(f0, 0.95, false);
                for _ in 0..n_samples {
                    let (l, r) = eng.process_sample();
                    out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                }
            }
            1 => {
                let body = read_body::<_, 20, 4>(&mut reader)?;
                let ep = CalibratedErhuParams {
                    mu_s: extra[0],
                    mu_d: extra[1],
                    v0: extra[2],
                    beta: extra[3],
                    bow_force_scale: extra[4],
                    seg_lp: extra[5],
                    finger_lp_press: extra[6],
                    body_lp_alpha: extra[7],
                };
                let mut eng = CoupledErhuEngine::with_body_and_params(body, ep, FS);
                // 预热 0.25s 进入稳态亥姆霍兹自激后再采集，消除起弓瞬态偏差
                eng.set_bow_state(f0, 0.28, 0.22, 0.015, 0.06);
                for _ in 0..12_000 {
                    let _ = eng.process_sample();
                }
                for _ in 0..n_samples {
                    let (l, r) = eng.process_sample();
                    out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                }
            }
            2 => {
                let body = read_body::<_, 28, 8>(&mut reader)?;
                let mut eng =
                    CoupledPipaEngine::with_body_and_params(body, pluck_params(&extra), FS);
                eng.pluck(f0, 1.0);
                for _ in 0..n_samples {
                    let (l, r) = eng.process_sample();
                    out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                }
            }
            3 => {
                let body = read_body::<_, 24, 6>(&mut reader)?;
                let mut eng =
                    CoupledSanxianEngine::with_body_and_params(body, pluck_params(&extra), FS);
                eng.pluck(f0, 1.0);
                for _ in 0..n_samples {
                    let (l, r) = eng.process_sample();
                    out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                }
            }
            4 => {
                let body = read_body::<_, 36, 12>(&mut reader)?;
                let mut eng =
                    CoupledGuzhengEngine::with_body_and_params(body, pluck_params(&extra), FS);
                eng.pluck(f0, 0.95);
                for _ in 0..n_samples {
                    let (l, r) = eng.process_sample();
                    out_bytes.extend_from_slice(&(0.5 * (l + r)).to_le_bytes());
                }
            }
            _ => break,
        }
        writer.write_all(&out_bytes)?;
        writer.flush()?;
    }
    Ok(())
}
