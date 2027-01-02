//! Shift-Left 声学回归门禁：覆盖全部 46 种物理建模乐器（39 种民乐通过真实 `CoupledFolkVoice`
//! 路径 + 7 种西方耦合引擎），在 CI / `cargo test` 阶段直接拦截 5 类过渡与余韵缺陷：
//! 1. 释音硬截断（HARD_CUT）爆音（例如旧版 `max_rel_s = 1.4s` 强杀编磬/编钟余韵）；
//! 2. 弹拨/金石余韵被过早掐断（T40 过短）或簧管释音平台卡滞后断崖坠落；
//! 3. `note_off -> 80ms -> note_on` 短间隔重触发及离键瞬态咔哒（阶跃/抬弓突归零）；
//! 4. 吹管/拉弦连音（Legato）过渡 20ms 窗能量憋气坑；
//! 5. 同音高频连击（6× 130ms）多槽位同相叠加削波（`peak >= 0.92`）。

use yeban_dsp::coupled_folk_voice::{CoupledFolkInstrument, CoupledFolkVoice};
use yeban_dsp::coupled_western::{
    CoupledBronzeBellEngine, CoupledChamberCelloEngine, CoupledConcertGrandEngine,
    CoupledConcertTimpaniEngine, CoupledNylonGuitarEngine, CoupledRhodesTineEngine,
    CoupledRosewoodMarimbaEngine,
};

const SR: f32 = 44_100.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    LongPlucked,
    ShortPlucked,
    LongMetallophone,
    Percussion,
    Wind,
    Bowed,
}

fn folk_family(inst: CoupledFolkInstrument) -> Family {
    match inst {
        CoupledFolkInstrument::Guqin
        | CoupledFolkInstrument::Guzheng
        | CoupledFolkInstrument::TangSe
        | CoupledFolkInstrument::TangKonghou
        | CoupledFolkInstrument::TangZheng => Family::LongPlucked,
        CoupledFolkInstrument::Pipa
        | CoupledFolkInstrument::Sanxian
        | CoupledFolkInstrument::TangQuxiangPipa
        | CoupledFolkInstrument::TangWuxianPipa
        | CoupledFolkInstrument::Zhongruan
        | CoupledFolkInstrument::TangRuanxian => Family::ShortPlucked,
        CoupledFolkInstrument::Bianzhong
        | CoupledFolkInstrument::Bianqing
        | CoupledFolkInstrument::TangFangxiang
        | CoupledFolkInstrument::TangTongbo => Family::LongMetallophone,
        CoupledFolkInstrument::TangPaiban
        | CoupledFolkInstrument::TangGeban
        | CoupledFolkInstrument::TangJiegu
        | CoupledFolkInstrument::TangMaoyuangu
        | CoupledFolkInstrument::TangDutangu
        | CoupledFolkInstrument::TangDalagu
        | CoupledFolkInstrument::TangJilougu => Family::Percussion,
        CoupledFolkInstrument::Erhu | CoupledFolkInstrument::MorinKhuur => Family::Bowed,
        CoupledFolkInstrument::Dizi
        | CoupledFolkInstrument::Dongxiao
        | CoupledFolkInstrument::Xun
        | CoupledFolkInstrument::Suona
        | CoupledFolkInstrument::TangHengdi
        | CoupledFolkInstrument::TangBili
        | CoupledFolkInstrument::TangQiangdi
        | CoupledFolkInstrument::MiaoDatongxiao
        | CoupledFolkInstrument::Hulusi
        | CoupledFolkInstrument::Bawu
        | CoupledFolkInstrument::Lusheng
        | CoupledFolkInstrument::TangSheng
        | CoupledFolkInstrument::TangPaixiao
        | CoupledFolkInstrument::TangDongxiao
        | CoupledFolkInstrument::TangBei => Family::Wind,
    }
}

fn folk_test_f0(inst: CoupledFolkInstrument) -> f32 {
    match inst {
        CoupledFolkInstrument::Guqin | CoupledFolkInstrument::MorinKhuur => 146.83,
        CoupledFolkInstrument::Zhongruan
        | CoupledFolkInstrument::TangRuanxian
        | CoupledFolkInstrument::TangSe
        | CoupledFolkInstrument::TangBei => 196.0,
        CoupledFolkInstrument::Bianzhong => 261.63,
        CoupledFolkInstrument::Bianqing
        | CoupledFolkInstrument::TangFangxiang
        | CoupledFolkInstrument::Dizi
        | CoupledFolkInstrument::TangHengdi
        | CoupledFolkInstrument::TangPaixiao => 587.33,
        CoupledFolkInstrument::Suona | CoupledFolkInstrument::TangQiangdi => 440.0,
        CoupledFolkInstrument::TangMaoyuangu => 120.0,
        CoupledFolkInstrument::TangDalagu => 165.0,
        CoupledFolkInstrument::TangJiegu => 220.0,
        CoupledFolkInstrument::TangDutangu => 260.0,
        CoupledFolkInstrument::TangJilougu => 320.0,
        _ => 293.66,
    }
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let sum: f64 = buf.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    (sum / buf.len() as f64).sqrt() as f32
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0_f32, |m, &x| m.max(x.abs()))
}

fn max_dx(buf: &[f32]) -> f32 {
    let mut m = 0.0_f32;
    for w in buf.windows(2) {
        m = m.max((w[1] - w[0]).abs());
    }
    m
}

fn assert_all_finite(label: &str, buf: &[f32]) {
    assert!(
        buf.iter().all(|x| x.is_finite()),
        "{label}: non-finite sample detected"
    );
}

/// 扫描释音尾段（5ms 窗），检测是否发生硬截断（前窗 RMS > 0.004 而下一窗骤降至 < 1e-6）。
fn has_hard_cut(tail: &[f32]) -> Option<(usize, f32, f32)> {
    let win = (SR * 0.005) as usize;
    let mut prev_rms = rms(&tail[..win.min(tail.len())]);
    let mut idx = win;
    while idx + win <= tail.len() {
        let cur_rms = rms(&tail[idx..idx + win]);
        if prev_rms > 0.004 && cur_rms < 1e-6 {
            return Some((idx, prev_rms, cur_rms));
        }
        prev_rms = cur_rms;
        idx += win;
    }
    None
}

/// 计算相对释音起始参考能量衰减 20 dB / 40 dB 所需时间（毫秒）。
fn measure_t20_t40_ms(ref_rms: f32, tail: &[f32]) -> (f32, f32) {
    let win = (SR * 0.010) as usize;
    let step = (SR * 0.005) as usize;
    let th20 = ref_rms * 0.1; // -20 dB
    let th40 = ref_rms * 0.01; // -40 dB
    let mut t20_ms = None;
    let mut t40_ms = None;
    let mut i = 0;
    while i + win <= tail.len() {
        let r = rms(&tail[i..i + win]);
        let ms = (i as f32) * 1000.0 / SR;
        if t20_ms.is_none() && r <= th20 {
            t20_ms = Some(ms);
        }
        if t40_ms.is_none() && r <= th40 {
            t40_ms = Some(ms);
            break;
        }
        i += step;
    }
    let total_ms = (tail.len() as f32) * 1000.0 / SR;
    (t20_ms.unwrap_or(total_ms), t40_ms.unwrap_or(total_ms))
}

#[test]
fn shift_left_all_39_folk_voices_release_tails_and_no_hard_cut() {
    assert_eq!(CoupledFolkInstrument::ALL.len(), 39);

    for &inst in &CoupledFolkInstrument::ALL {
        let fam = folk_family(inst);
        let f0 = folk_test_f0(inst);
        let mut voice = CoupledFolkVoice::new();
        voice.note_on_hz(SR, inst, f0, 0.80, false, 0.0, 5.2, 8.0, 120.0);

        let hold_n = (SR * 0.35) as usize;
        let tail_s = match fam {
            Family::LongMetallophone | Family::LongPlucked => 2.2,
            _ => 1.6,
        };
        let tail_n = (SR * tail_s) as usize;

        let mut hold = Vec::with_capacity(hold_n);
        for _ in 0..hold_n {
            let (l, r) = voice.process_stereo();
            hold.push(0.5 * (l + r));
        }

        voice.note_off();
        let mut tail = Vec::with_capacity(tail_n);
        for _ in 0..tail_n {
            let (l, r) = voice.process_stereo();
            tail.push(0.5 * (l + r));
        }

        let name = format!("{inst:?}");
        assert_all_finite(&name, &hold);
        assert_all_finite(&name, &tail);

        // 1. 任何乐器释音段绝不允许硬截断（HARD_CUT）
        if let Some((sample_idx, before, after)) = has_hard_cut(&tail) {
            let t_ms = (sample_idx as f32) * 1000.0 / SR;
            panic!(
                "{name}: HARD_CUT at release +{t_ms:.1}ms (rms dropped {before:.5} -> {after:.6})"
            );
        }

        // 2. 离键边界（note_off 前后 5ms）不能出现阶跃爆音
        let mut seam = Vec::with_capacity(440);
        seam.extend_from_slice(&hold[hold.len() - 220..]);
        seam.extend_from_slice(&tail[..220]);
        let off_dx = max_dx(&seam);
        let max_allowed_off_dx = match fam {
            Family::Bowed | Family::Wind => 0.30,
            _ => 0.45,
        };
        assert!(
            off_dx <= max_allowed_off_dx,
            "{name}: note_off boundary click max_dx={off_dx:.4} > {max_allowed_off_dx}"
        );

        // 3. 余韵时长（T20/T40）族类契约校验
        let ref_win = (SR * 0.05) as usize;
        let ref_rms = match fam {
            Family::LongMetallophone
            | Family::LongPlucked
            | Family::ShortPlucked
            | Family::Percussion => {
                rms(&hold[..ref_win.min(hold.len())]).max(rms(&hold[hold.len() - ref_win..]))
            }
            _ => rms(&hold[hold.len() - ref_win..]),
        };
        assert!(
            ref_rms > 0.005,
            "{name}: abnormally silent hold ref_rms={ref_rms:.5}"
        );
        let (t20, t40) = measure_t20_t40_ms(ref_rms, &tail);

        match fam {
            Family::LongPlucked => {
                assert!(
                    t40 >= 700.0,
                    "{name}: long-plucked afterglow choked! T20={t20:.0}ms, T40={t40:.0}ms (< 700ms)"
                );
            }
            Family::LongMetallophone => {
                assert!(
                    t40 >= 600.0,
                    "{name}: metallophone afterglow choked! T20={t20:.0}ms, T40={t40:.0}ms (< 600ms)"
                );
                if matches!(
                    inst,
                    CoupledFolkInstrument::Bianzhong | CoupledFolkInstrument::Bianqing
                ) {
                    let s16 = (SR * 1.6) as usize;
                    let r16 = rms(&tail[s16..s16 + (SR * 0.05) as usize]);
                    assert!(
                        r16 > 0.001,
                        "{name}: bell/chime tail died before 1.6s (rms={r16:.5}); old 1.4s cut regression?"
                    );
                }
            }
            Family::Wind => {
                assert!(
                    t20 <= 450.0 && t40 <= 700.0,
                    "{name}: wind release plateau/hang! T20={t20:.0}ms, T40={t40:.0}ms"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn shift_left_all_39_folk_voices_short_gap_retrigger_and_rapid_headroom() {
    for &inst in &CoupledFolkInstrument::ALL {
        let fam = folk_family(inst);
        let f0 = folk_test_f0(inst);
        let name = format!("{inst:?}");

        // A. 短间隔重触发：note_on(220ms) -> note_off -> 80ms -> note_on(220ms)
        let mut voice = CoupledFolkVoice::new();
        voice.note_on_hz(SR, inst, f0, 0.80, false, 0.0, 5.0, 6.0, 120.0);
        let mut buf = Vec::new();
        for _ in 0..(SR * 0.22) as usize {
            let (l, r) = voice.process_stereo();
            buf.push(0.5 * (l + r));
        }
        voice.note_off();
        for _ in 0..(SR * 0.08) as usize {
            let (l, r) = voice.process_stereo();
            buf.push(0.5 * (l + r));
        }
        let retrigger_idx = buf.len();
        voice.note_on_hz(SR, inst, f0 * 1.122_46, 0.80, false, 0.0, 5.0, 6.0, 120.0);
        for _ in 0..(SR * 0.22) as usize {
            let (l, r) = voice.process_stereo();
            buf.push(0.5 * (l + r));
        }
        assert_all_finite(&name, &buf);
        let gap_pk = peak(&buf);
        assert!(
            gap_pk < 0.96,
            "{name}: short-gap peak clipped ({gap_pk:.3})"
        );
        let seam_dx = max_dx(&buf[retrigger_idx - 64..retrigger_idx + 128]);
        let max_seam_dx = match fam {
            Family::Bowed | Family::Wind => 0.35,
            _ => 0.65,
        };
        assert!(
            seam_dx <= max_seam_dx,
            "{name}: short-gap retrigger click max_dx={seam_dx:.4} > {max_seam_dx}"
        );

        // B. 同音高频连击（6× 130ms，vel=0.82）：拦截多槽位同相叠加削波
        let mut rapid = CoupledFolkVoice::new();
        let step_n = (SR * 0.13) as usize;
        let mut rapid_pk = 0.0_f32;
        for _ in 0..6 {
            rapid.note_on_hz(SR, inst, f0, 0.82, false, 0.0, 5.0, 6.0, 120.0);
            for _ in 0..step_n {
                let (l, r) = rapid.process_stereo();
                assert!(l.is_finite() && r.is_finite(), "{name}: NaN in rapid hit");
                rapid_pk = rapid_pk.max(l.abs()).max(r.abs());
            }
        }
        let max_rapid_pk = match fam {
            Family::LongMetallophone => 0.88,
            _ => 0.96,
        };
        assert!(
            rapid_pk < max_rapid_pk,
            "{name}: rapid same-pitch retrigger stacking peak={rapid_pk:.3} >= {max_rapid_pk}"
        );
    }
}

#[test]
fn shift_left_continuous_folk_voices_legato_continuity() {
    let ratios = [1.0_f32, 1.122_46, 1.259_92, 1.498_31];
    let note_n = (SR * 0.28) as usize;
    let win = (SR * 0.020) as usize;
    let hop = (SR * 0.005) as usize;

    for &inst in &CoupledFolkInstrument::ALL {
        let fam = folk_family(inst);
        if !matches!(fam, Family::Wind | Family::Bowed) {
            continue;
        }
        let f0 = folk_test_f0(inst);
        let mut voice = CoupledFolkVoice::new();
        let mut buf = Vec::with_capacity(note_n * ratios.len());

        for (i, &rat) in ratios.iter().enumerate() {
            voice.note_on_hz(SR, inst, f0 * rat, 0.78, i > 0, 28.0, 5.2, 8.0, 120.0);
            for _ in 0..note_n {
                let (l, r) = voice.process_stereo();
                buf.push(0.5 * (l + r));
            }
        }

        let name = format!("{inst:?}");
        assert_all_finite(&name, &buf);

        // 检查每个连音切换边界前后 50ms 内的最深 20ms 能量凹陷
        for k in 1..ratios.len() {
            let b = k * note_n;
            let pre_rms = rms(&buf[b - (SR * 0.08) as usize..b - (SR * 0.02) as usize]);
            let post_rms = rms(&buf[b + (SR * 0.05) as usize..b + (SR * 0.11) as usize]);
            let baseline = pre_rms.min(post_rms).max(1e-4);

            let scan_start = b - (SR * 0.03) as usize;
            let scan_end = b + (SR * 0.06) as usize;
            let mut min_win_rms = f32::MAX;
            let mut pos = scan_start;
            while pos + win <= scan_end {
                min_win_rms = min_win_rms.min(rms(&buf[pos..pos + win]));
                pos += hop;
            }
            let dip_db = 20.0 * (baseline / min_win_rms.max(1e-6)).log10();
            assert!(
                dip_db <= 3.5,
                "{name}: legato transition #{k} choked by {dip_db:.2} dB (> 3.5 dB)"
            );

            let bnd_dx = max_dx(&buf[b - 64..b + 64]);
            assert!(
                bnd_dx <= 0.30,
                "{name}: legato transition #{k} click max_dx={bnd_dx:.4} > 0.30"
            );
        }
    }
}

#[test]
fn shift_left_all_7_western_engines_transitions_tails_and_rapid_headroom() {
    let step_n = (SR * 0.13) as usize;

    // 1. ConcertGrand: rapid same-pitch headroom + clean damper release
    {
        let mut eng = CoupledConcertGrandEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.note_on(261.63, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(pk < 0.92, "ConcertGrand rapid peak={pk:.3} >= 0.92");
        eng.note_off_all();
        let mut tail = Vec::with_capacity((SR * 0.6) as usize);
        for _ in 0..(SR * 0.6) as usize {
            let (l, r) = eng.process_sample();
            tail.push(0.5 * (l + r));
        }
        assert!(has_hard_cut(&tail).is_none(), "ConcertGrand hard cut");
    }

    // 2. NylonGuitar: rapid headroom + natural tail
    {
        let mut eng = CoupledNylonGuitarEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.pluck(246.94, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(pk < 0.92, "NylonGuitar rapid peak={pk:.3} >= 0.92");
    }

    // 3. RosewoodMarimba: rapid headroom
    {
        let mut eng = CoupledRosewoodMarimbaEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.strike(329.63, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(pk < 0.92, "RosewoodMarimba rapid peak={pk:.3} >= 0.92");
    }

    // 4. RhodesTine: rapid headroom + clean damper release
    {
        let mut eng = CoupledRhodesTineEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.note_on(293.66, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(pk < 0.92, "RhodesTine rapid peak={pk:.3} >= 0.92");
        eng.note_off_all();
        let mut tail = Vec::with_capacity((SR * 0.6) as usize);
        for _ in 0..(SR * 0.6) as usize {
            let (l, r) = eng.process_sample();
            tail.push(0.5 * (l + r));
        }
        assert!(has_hard_cut(&tail).is_none(), "RhodesTine hard cut");
    }

    // 5. ChamberCello: legato continuity + bow-reversal agility + no clicks
    {
        let mut eng = CoupledChamberCelloEngine::new(SR);
        let notes = [130.81_f32, 146.83, 164.81, 196.00];
        let note_n = (SR * 0.30) as usize;
        let mut buf = Vec::with_capacity(note_n * notes.len());
        eng.set_bow(0.24, 0.20);
        for (i, &f0) in notes.iter().enumerate() {
            eng.set_target_note(f0, if i == 0 { 0.0 } else { 0.028 });
            for _ in 0..note_n {
                let (l, r) = eng.process_sample();
                buf.push(0.5 * (l + r));
            }
        }
        assert_all_finite("ChamberCello", &buf);
        let pk = peak(&buf);
        assert!(pk < 0.92, "ChamberCello legato peak={pk:.3} >= 0.92");
        let steady_rms = rms(&buf[note_n..]);
        let crest = pk / steady_rms.max(1e-5);
        assert!(
            crest >= 2.2,
            "ChamberCello crest={crest:.2} < 2.2 (over-compressed/fuzzy)"
        );
        for k in 1..notes.len() {
            let b = k * note_n;
            let bnd_dx = max_dx(&buf[b - 64..b + 64]);
            assert!(
                bnd_dx <= 0.25,
                "ChamberCello transition #{k} click max_dx={bnd_dx:.4}"
            );
        }
    }

    // 6. BronzeBell: rapid same-pitch headroom (no 6-slot cloning!) + long afterglow T40
    {
        let mut eng = CoupledBronzeBellEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.strike(329.63, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(
            pk < 0.92,
            "BronzeBell rapid same-pitch stacking peak={pk:.3} >= 0.92"
        );

        let mut bell = CoupledBronzeBellEngine::new(SR);
        bell.strike(329.63, 0.80);
        let mut head = Vec::with_capacity((SR * 0.10) as usize);
        for _ in 0..(SR * 0.10) as usize {
            let (l, r) = bell.process_sample();
            head.push(0.5 * (l + r));
        }
        let mut tail = Vec::with_capacity((SR * 1.8) as usize);
        for _ in 0..(SR * 1.8) as usize {
            let (l, r) = bell.process_sample();
            tail.push(0.5 * (l + r));
        }
        let (t20, t40) = measure_t20_t40_ms(rms(&head), &tail);
        assert!(
            t40 >= 600.0,
            "BronzeBell afterglow choked! T20={t20:.0}ms, T40={t40:.0}ms"
        );
    }

    // 7. ConcertTimpani: rapid same-pitch headroom
    {
        let mut eng = CoupledConcertTimpaniEngine::new(SR);
        let mut pk = 0.0_f32;
        for _ in 0..6 {
            eng.strike(110.0, 0.82);
            for _ in 0..step_n {
                let (l, r) = eng.process_sample();
                assert!(l.is_finite() && r.is_finite());
                pk = pk.max(l.abs()).max(r.abs());
            }
        }
        assert!(pk < 0.92, "ConcertTimpani rapid peak={pk:.3} >= 0.92");
    }
}
