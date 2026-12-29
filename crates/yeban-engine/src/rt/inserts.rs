//! 轨道与泳道插入链实时处理。

use yeban_dsp::device_param::DelayField;
use yeban_dsp::oversample::OS_TAPS;
use yeban_model::EntityId;

use crate::block::DEFAULT_BLOCK_FRAMES;
use crate::insert::{CANONICAL_INSERT_STAGES, InsertStage};

use super::{BranchShare, PDC_SLOTS, track_slot_range};

/// 把 `share.track_scratch[..frames]` 里的**单声道**缓冲送过本轨已武装的插入链：
// 实时路径把各读数传指针、不另建结构体；7 参数上限只是风格 lint。
#[allow(clippy::too_many_arguments)]
pub(super) fn process_insert_chain(
    share: &mut BranchShare<'_>,
    track: EntityId,
    frames: usize,
    current_db: &mut f32,
    detector_db: &mut f32,
    key_slot: Option<usize>,
    stereo: bool,
    noise_scale: f32,
) -> bool {
    let frames = frames.min(DEFAULT_BLOCK_FRAMES);
    let mut seen = false;

    let (stage_order, stage_len) = {
        let range = track_slot_range(
            &share.armed_track_stage_orders[..*share.armed_track_stage_order_slots],
            track,
        );
        if !range.is_empty() {
            share.armed_track_stage_orders[range.start].1
        } else if *share.armed_track_stage_order_slots >= PDC_SLOTS {
            (CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8)
        } else {
            (CANONICAL_INSERT_STAGES, 0)
        }
    };
    for &stage in &stage_order[..usize::from(stage_len).min(stage_order.len())] {
        match stage {
            InsertStage::SampleDelay => {
                for index in track_slot_range(
                    &share.armed_sample_delays[..*share.armed_sample_delay_slots],
                    track,
                ) {
                    if !share.armed_sample_delays[index].1 {
                        continue;
                    }
                    let device = &mut share.sample_delay_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        device.process_pair(left, right);
                    } else {
                        device.process_mono(&mut share.track_scratch[..frames]);
                    }
                    *share.insert_sample_delay_frames =
                        share.insert_sample_delay_frames.wrapping_add(frames as u64);
                }
            }
            InsertStage::Noise => {
                for index in
                    track_slot_range(&share.armed_noises[..*share.armed_noise_slots], track)
                {
                    if !share.armed_noises[index].1 {
                        continue;
                    }
                    let params = share.armed_noise_params[index];
                    if params.is_identity() {
                        continue;
                    }
                    let noise = &mut share.noise_pool[index];
                    let (left, right) = share.reverb_scratch.split_at_mut(1);
                    left[0][..frames].fill(0.0);
                    right[0][..frames].fill(0.0);
                    noise.process_in_place(
                        &mut left[0][..frames],
                        &mut right[0][..frames],
                        params,
                        share.insert_sample_rate,
                    );
                    if stereo {
                        for frame in 0..frames {
                            share.track_scratch[frame] += left[0][frame] * noise_scale;
                            share.track_scratch_r[frame] += right[0][frame] * noise_scale;
                        }
                    } else {
                        for frame in 0..frames {
                            share.track_scratch[frame] +=
                                (left[0][frame] + right[0][frame]) * 0.5 * noise_scale;
                        }
                    }
                }
            }
            InsertStage::Strip => {
                for index in
                    track_slot_range(&share.armed_strips[..*share.armed_insert_slots], track)
                {
                    let (_, Some(strip)) = &mut share.armed_strips[index] else {
                        continue;
                    };
                    let before_reductions = strip.gain_reduction_count();
                    let before_frames = strip.processed_frames();
                    let key_pair =
                        key_slot
                            .filter(|&slot| share.key_tap_filled[slot])
                            .map(|slot| {
                                (
                                    &share.key_taps[slot][..frames],
                                    &share.key_taps_r[slot][..frames],
                                )
                            });
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key, key_r)) = key_pair {
                            strip.process_stereo_with_key(left, right, key, key_r);
                        } else {
                            strip.process_stereo(left, right);
                        }
                    } else if let Some((key, _)) = key_pair {
                        strip.process_mono_with_key(&mut share.track_scratch[..frames], key);
                    } else {
                        strip.process_mono(&mut share.track_scratch[..frames]);
                    }
                    let reduced = strip
                        .gain_reduction_count()
                        .saturating_sub(before_reductions);
                    *share.insert_gain_reductions =
                        share.insert_gain_reductions.wrapping_add(reduced);
                    let processed = strip.processed_frames().saturating_sub(before_frames);
                    *share.insert_strip_frames = share.insert_strip_frames.wrapping_add(processed);
                    let reduction_db = strip.max_gain_reduction_db();
                    if reduction_db > *share.insert_max_reduction_db {
                        *share.insert_max_reduction_db = reduction_db;
                    }
                    let measured_current_db = strip.current_gain_reduction_db();
                    if measured_current_db > *current_db {
                        *current_db = measured_current_db;
                    }
                    let measured_detector_db = strip.detector_level_db();
                    if measured_detector_db > *detector_db {
                        *detector_db = measured_detector_db;
                    }
                    seen = true;
                }
            }
            InsertStage::Modulation => {
                for index in track_slot_range(
                    &share.armed_modulations[..*share.armed_modulation_slots],
                    track,
                ) {
                    if !share.armed_modulations[index].1 {
                        continue;
                    }
                    let device = &mut share.modulation_pool[index];
                    if !device.is_active() {
                        continue;
                    }
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        device.process_stereo(left, right);
                    } else {
                        device.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Transient => {
                for index in track_slot_range(
                    &share.armed_transients[..*share.armed_transient_slots],
                    track,
                ) {
                    if !share.armed_transients[index].1 {
                        continue;
                    }
                    let params = share.armed_transient_params[index];
                    let transient = &mut share.transient_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        transient.process_in_place(left, right, params, share.insert_sample_rate);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        transient.process_in_place(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            params,
                            share.insert_sample_rate,
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
            InsertStage::Tape => {
                for index in track_slot_range(&share.armed_tapes[..*share.armed_tape_slots], track)
                {
                    if !share.armed_tapes[index].1 {
                        continue;
                    }
                    let tape = &mut share.tape_pool[index];
                    if tape.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        tape.process(
                            left,
                            right,
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    } else if tape.is_active() {
                        share.tape_io[0][..frames].copy_from_slice(&share.track_scratch[..frames]);
                        share.tape_io[1][..frames].copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.tape_io.split_at_mut(1);
                        tape.process(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] =
                                (share.tape_io[0][frame] + share.tape_io[1][frame]) * 0.5;
                        }
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Gate => {
                let gate_key_pair =
                    key_slot
                        .filter(|&slot| share.key_tap_filled[slot])
                        .map(|slot| {
                            (
                                &share.key_taps[slot][..frames],
                                &share.key_taps_r[slot][..frames],
                            )
                        });
                for index in track_slot_range(&share.armed_gates[..*share.armed_gate_slots], track)
                {
                    if !share.armed_gates[index].1 {
                        continue;
                    }
                    let gate = &mut share.gate_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key_l, key_r)) = gate_key_pair {
                            gate.process_stereo_with_key(left, right, key_l, key_r);
                        } else {
                            gate.process_stereo(left, right);
                        }
                    } else if let Some((key_l, _)) = gate_key_pair {
                        gate.process_mono_with_key(&mut share.track_scratch[..frames], key_l);
                    } else {
                        gate.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Crusher => {
                for index in
                    track_slot_range(&share.armed_crushers[..*share.armed_crusher_slots], track)
                {
                    if !share.armed_crushers[index].1 {
                        continue;
                    }
                    let params = share.armed_crusher_params[index];
                    let crusher = &mut share.crusher_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        crusher.process_in_place(left, right, params, share.insert_sample_rate);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        crusher.process_in_place(
                            &mut left[0][..frames],
                            &mut right[0][..frames],
                            params,
                            share.insert_sample_rate,
                        );
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
            InsertStage::Comb => {
                for index in track_slot_range(&share.armed_combs[..*share.armed_comb_slots], track)
                {
                    if !share.armed_combs[index].1 {
                        continue;
                    }
                    let params = share.armed_comb_params[index].sanitised();
                    if params.is_identity() {
                        continue;
                    }
                    let [comb_l, comb_r] = &mut share.comb_pool[index];
                    comb_l.process_in_place_mix(
                        &mut share.track_scratch[..frames],
                        params.mix,
                        params.output_db,
                        params.ceiling_db,
                    );
                    if stereo {
                        comb_r.process_in_place_mix(
                            &mut share.track_scratch_r[..frames],
                            params.mix,
                            params.output_db,
                            params.ceiling_db,
                        );
                    }
                }
            }
            InsertStage::Clipper => {
                for index in
                    track_slot_range(&share.armed_clippers[..*share.armed_clipper_slots], track)
                {
                    if !share.armed_clippers[index].1 {
                        continue;
                    }
                    let clipper = &mut share.clipper_pool[index];
                    if clipper.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        clipper.process(left, right);
                    } else if clipper.is_active() {
                        clipper.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::AmpCab => {
                for index in
                    track_slot_range(&share.armed_amp_cabs[..*share.armed_amp_cab_slots], track)
                {
                    if !share.armed_amp_cabs[index].1 {
                        continue;
                    }
                    let amp = &mut share.amp_cab_pool[index];
                    if amp.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        amp.process_stereo(left, right);
                    } else if amp.params().is_active() {
                        amp.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::VocalRider => {
                for index in track_slot_range(
                    &share.armed_vocal_riders[..*share.armed_vocal_rider_slots],
                    track,
                ) {
                    if !share.armed_vocal_riders[index].1 {
                        continue;
                    }
                    let rider = &mut share.vocal_rider_pool[index];
                    if rider.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        rider.process_block(left, right);
                    } else if rider.params().is_active() {
                        rider.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::DeEsser => {
                for index in
                    track_slot_range(&share.armed_deessers[..*share.armed_deesser_slots], track)
                {
                    if !share.armed_deessers[index].1 {
                        continue;
                    }
                    let deess = &mut share.deesser_pool[index];
                    if deess.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        deess.process_stereo(left, right);
                    } else if deess.params().is_active() {
                        deess.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Exciter => {
                for index in
                    track_slot_range(&share.armed_exciters[..*share.armed_exciter_slots], track)
                {
                    if !share.armed_exciters[index].1 {
                        continue;
                    }
                    let exc = &mut share.exciter_pool[index];
                    if !exc.params().is_active() {
                        continue;
                    }
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        exc.process_stereo(left, right);
                    } else {
                        let right = &mut share.reverb_scratch[0][..frames];
                        right.copy_from_slice(&share.track_scratch[..frames]);
                        exc.process_stereo(&mut share.track_scratch[..frames], right);
                    }
                }
            }
            InsertStage::VocalShifter => {
                for index in track_slot_range(
                    &share.armed_vocal_shifters[..*share.armed_vocal_shifter_slots],
                    track,
                ) {
                    if !share.armed_vocal_shifters[index].1 {
                        continue;
                    }
                    let shifter = &mut share.vocal_shifter_pool[index];
                    if shifter.params().is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        shifter.process_block(left, right);
                    } else if shifter.params().is_active() {
                        shifter.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::MultibandComp => {
                for index in track_slot_range(
                    &share.armed_multibands[..*share.armed_multiband_slots],
                    track,
                ) {
                    if !share.armed_multibands[index].1 {
                        continue;
                    }
                    let mb = &mut share.multiband_pool[index];
                    if !mb.params().is_active() {
                        continue;
                    }
                    let key_pair =
                        key_slot
                            .filter(|&slot| share.key_tap_filled[slot])
                            .map(|slot| {
                                (
                                    &share.key_taps[slot][..frames],
                                    &share.key_taps_r[slot][..frames],
                                )
                            });
                    let low_only = mb.params().sidechain_low_only;
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        if let Some((key_l, key_r)) = key_pair {
                            mb.process_stereo_with_key(left, right, key_l, key_r, low_only);
                        } else {
                            mb.process_stereo(left, right);
                        }
                    } else if let Some((key_l, _)) = key_pair {
                        mb.process_mono_with_key(
                            &mut share.track_scratch[..frames],
                            key_l,
                            low_only,
                        );
                    } else {
                        mb.process_mono(&mut share.track_scratch[..frames]);
                    }
                }
            }
            InsertStage::Reverb => {
                for index in
                    track_slot_range(&share.armed_reverbs[..*share.armed_reverb_slots], track)
                {
                    if !share.armed_reverbs[index].1 {
                        continue;
                    }
                    let reverb = &mut share.reverb_pool[index];
                    if reverb.is_active() && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        reverb.process(left, right);
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    } else if reverb.is_active() {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        reverb.process(&mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Convolution => {
                for index in track_slot_range(&share.armed_convs[..*share.armed_conv_slots], track)
                {
                    if !share.armed_convs[index].1 {
                        continue;
                    }
                    let conv = &mut share.conv_pool[index];
                    if conv.is_active() && stereo {
                        for frame in 0..frames {
                            share.conv_scratch[2 * frame] = share.track_scratch[frame];
                            share.conv_scratch[2 * frame + 1] = share.track_scratch_r[frame];
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = share.conv_scratch[2 * frame];
                            share.track_scratch_r[frame] = share.conv_scratch[2 * frame + 1];
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    } else if conv.is_active() {
                        for frame in 0..frames {
                            let mono = share.track_scratch[frame];
                            share.conv_scratch[2 * frame] = mono;
                            share.conv_scratch[2 * frame + 1] = mono;
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.conv_scratch[2 * frame]
                                + share.conv_scratch[2 * frame + 1])
                                * 0.5;
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Delay => {
                for index in
                    track_slot_range(&share.armed_delays[..*share.armed_delay_slots], track)
                {
                    if !share.armed_delays[index].1 {
                        continue;
                    }
                    let params = share.armed_delay_params[index];
                    if DelayField::Mix.sanitise(params.mix) != 0.0 && stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        let delay = &mut share.delay_pool[index];
                        delay.process(params, left, right);
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    } else if DelayField::Mix.sanitise(params.mix) != 0.0 && !params.ping_pong {
                        let delay = &mut share.delay_pool[index];
                        delay.process_mono(params, &mut share.track_scratch[..frames]);
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    } else if DelayField::Mix.sanitise(params.mix) != 0.0 {
                        share.delay_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.delay_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.delay_scratch.split_at_mut(1);
                        let delay = &mut share.delay_pool[index];
                        delay.process(params, &mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.delay_scratch[0][frame]
                                + share.delay_scratch[1][frame])
                                * 0.5;
                        }
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Limiter => {
                for index in
                    track_slot_range(&share.armed_limiters[..*share.armed_limiter_slots], track)
                {
                    if !share.armed_limiters[index].1 {
                        continue;
                    }
                    let limiter = &mut share.limiter_pool[index];
                    if stereo {
                        let (left, right) = (
                            &mut share.track_scratch[..frames],
                            &mut share.track_scratch_r[..frames],
                        );
                        limiter.process_stereo(left, right);
                    } else {
                        share.reverb_scratch[0][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        share.reverb_scratch[1][..frames]
                            .copy_from_slice(&share.track_scratch[..frames]);
                        let (left, right) = share.reverb_scratch.split_at_mut(1);
                        limiter.process_stereo(&mut left[0][..frames], &mut right[0][..frames]);
                        for frame in 0..frames {
                            share.track_scratch[frame] = (share.reverb_scratch[0][frame]
                                + share.reverb_scratch[1][frame])
                                * 0.5;
                        }
                    }
                }
            }
        }
    }

    if let Some(slot) = share
        .external_effects
        .iter()
        .find(|slot| slot.track() == track)
    {
        if stereo {
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let _ = slot.process(frames, left, right);
        } else {
            share.track_scratch_r[..frames].copy_from_slice(&share.track_scratch[..frames]);
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let _ = slot.process(frames, left, right);
            for frame in 0..frames {
                left[frame] = (left[frame] + right[frame]) * 0.5;
            }
        }
    }

    seen
}

/// ⭐ 把 `share.lane_scratch(_r)[..frames]` 里**一组**的立体声信号送过该组的
pub(super) fn process_lane_insert_chain(
    share: &mut BranchShare<'_>,
    slot: usize,
    frames: usize,
    current_db: &mut f32,
    detector_db: &mut f32,
    key: Option<(usize, f32)>,
) -> bool {
    let frames = frames.min(DEFAULT_BLOCK_FRAMES);
    let mut seen = false;

    let (stage_order, stage_len) = share
        .armed_lane_stage_orders
        .get(slot)
        .copied()
        .unwrap_or((CANONICAL_INSERT_STAGES, CANONICAL_INSERT_STAGES.len() as u8));
    for &stage in &stage_order[..usize::from(stage_len).min(stage_order.len())] {
        match stage {
            InsertStage::SampleDelay => {
                if share
                    .armed_lane_sample_delays
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let device = &mut share.lane_sample_delay_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    device.process_pair(left, right);
                    *share.insert_sample_delay_frames =
                        share.insert_sample_delay_frames.wrapping_add(frames as u64);
                }
            }
            InsertStage::Noise => {
                if share.armed_lane_noises.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_noise_params[slot];
                    if !params.is_identity() {
                        let noise = &mut share.lane_noise_pool[slot];
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        noise.process_in_place(left, right, params, share.insert_sample_rate);
                    }
                }
            }
            InsertStage::Strip => {
                let (_, _, strip) = &mut share.armed_lane_strips[slot];
                if let Some(strip) = strip {
                    let before_reductions = strip.gain_reduction_count();
                    let before_frames = strip.processed_frames();
                    let key_filled = key.is_some_and(|(tap, _)| {
                        tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                    });
                    if key_filled {
                        let (tap, gain) = key.unwrap_or((0, 1.0));
                        for frame in 0..frames {
                            share.reverb_scratch[0][frame] =
                                share.lane_key_taps_l[tap][frame] * gain;
                            share.reverb_scratch[1][frame] =
                                share.lane_key_taps_r[tap][frame] * gain;
                        }
                        let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        strip.process_stereo_with_key(
                            left,
                            right,
                            &key_l[0][..frames],
                            &key_r[0][..frames],
                        );
                    } else {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        strip.process_stereo(left, right);
                    }
                    let reduced = strip
                        .gain_reduction_count()
                        .saturating_sub(before_reductions);
                    *share.insert_gain_reductions =
                        share.insert_gain_reductions.wrapping_add(reduced);
                    let processed = strip.processed_frames().saturating_sub(before_frames);
                    *share.lane_insert_frames = share.lane_insert_frames.wrapping_add(processed);
                    let reduction_db = strip.max_gain_reduction_db();
                    if reduction_db > *share.insert_max_reduction_db {
                        *share.insert_max_reduction_db = reduction_db;
                    }
                    let measured_current_db = strip.current_gain_reduction_db();
                    if measured_current_db > *current_db {
                        *current_db = measured_current_db;
                    }
                    let measured_detector_db = strip.detector_level_db();
                    if measured_detector_db > *detector_db {
                        *detector_db = measured_detector_db;
                    }
                    seen = true;
                }
            }
            InsertStage::Modulation => {
                if share
                    .armed_lane_modulations
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let device = &mut share.lane_modulation_pool[slot];
                    if device.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        device.process_stereo(left, right);
                    }
                }
            }
            InsertStage::Transient => {
                if share
                    .armed_lane_transients
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let params = share.armed_lane_transient_params[slot];
                    let transient = &mut share.lane_transient_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    transient.process_in_place(left, right, params, share.insert_sample_rate);
                }
            }
            InsertStage::Tape => {
                if share.armed_lane_tapes.get(slot).copied().unwrap_or(false) {
                    let tape = &mut share.lane_tape_pool[slot];
                    if tape.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        tape.process(
                            left,
                            right,
                            &mut share.tape_upsampled[..2 * frames],
                            &mut share.tape_scratch[..OS_TAPS - 1 + 2 * frames],
                        );
                        *share.insert_tape_frames =
                            share.insert_tape_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Gate => {
                if share.armed_lane_gates.get(slot).copied().unwrap_or(false) {
                    let gate = &mut share.lane_gate_pool[slot];
                    let key_filled = key.is_some_and(|(tap, _)| {
                        tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                    });
                    if key_filled {
                        let (tap, gain) = key.unwrap_or((0, 1.0));
                        for frame in 0..frames {
                            share.reverb_scratch[0][frame] =
                                share.lane_key_taps_l[tap][frame] * gain;
                            share.reverb_scratch[1][frame] =
                                share.lane_key_taps_r[tap][frame] * gain;
                        }
                        let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        gate.process_stereo_with_key(
                            left,
                            right,
                            &key_l[0][..frames],
                            &key_r[0][..frames],
                        );
                    } else {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        gate.process_stereo(left, right);
                    }
                }
            }
            InsertStage::Crusher => {
                if share
                    .armed_lane_crushers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let params = share.armed_lane_crusher_params[slot];
                    let crusher = &mut share.lane_crusher_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    crusher.process_in_place(left, right, params, share.insert_sample_rate);
                }
            }
            InsertStage::Comb => {
                if share.armed_lane_combs.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_comb_params[slot].sanitised();
                    if !params.is_identity() {
                        let [comb_l, comb_r] = &mut share.lane_comb_pool[slot];
                        comb_l.process_in_place_mix(
                            &mut share.lane_scratch[..frames],
                            params.mix,
                            params.output_db,
                            params.ceiling_db,
                        );
                        comb_r.process_in_place_mix(
                            &mut share.lane_scratch_r[..frames],
                            params.mix,
                            params.output_db,
                            params.ceiling_db,
                        );
                    }
                }
            }
            InsertStage::Clipper => {
                if share
                    .armed_lane_clippers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let clipper = &mut share.lane_clipper_pool[slot];
                    if clipper.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        clipper.process(left, right);
                    }
                }
            }
            InsertStage::AmpCab => {
                if share
                    .armed_lane_amp_cabs
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let amp = &mut share.lane_amp_cab_pool[slot];
                    if amp.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        amp.process_stereo(left, right);
                    }
                }
            }
            InsertStage::DeEsser => {
                if share
                    .armed_lane_deessers
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let deess = &mut share.lane_deesser_pool[slot];
                    if deess.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        deess.process_stereo(left, right);
                    }
                }
            }
            InsertStage::VocalRider => {
                if share
                    .armed_lane_vocal_riders
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let rider = &mut share.lane_vocal_rider_pool[slot];
                    if rider.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        rider.process_block(left, right);
                    }
                }
            }
            InsertStage::Exciter => {
                if share
                    .armed_lane_exciters
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let exc = &mut share.lane_exciter_pool[slot];
                    if exc.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        exc.process_stereo(left, right);
                    }
                }
            }
            InsertStage::VocalShifter => {
                if share
                    .armed_lane_vocal_shifters
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let shifter = &mut share.lane_vocal_shifter_pool[slot];
                    if shifter.params().is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        shifter.process_block(left, right);
                    }
                }
            }
            InsertStage::MultibandComp => {
                if share
                    .armed_lane_multibands
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let mb = &mut share.lane_multiband_pool[slot];
                    if mb.params().is_active() {
                        let key_filled = key.is_some_and(|(tap, _)| {
                            tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[tap]
                        });
                        if key_filled {
                            let (tap, gain) = key.unwrap_or((0, 1.0));
                            for frame in 0..frames {
                                share.reverb_scratch[0][frame] =
                                    share.lane_key_taps_l[tap][frame] * gain;
                                share.reverb_scratch[1][frame] =
                                    share.lane_key_taps_r[tap][frame] * gain;
                            }
                            let (key_l, key_r) = share.reverb_scratch.split_at_mut(1);
                            let (left, right) = (
                                &mut share.lane_scratch[..frames],
                                &mut share.lane_scratch_r[..frames],
                            );
                            let low_only = mb.params().sidechain_low_only;
                            mb.process_stereo_with_key(
                                left,
                                right,
                                &key_l[0][..frames],
                                &key_r[0][..frames],
                                low_only,
                            );
                        } else {
                            let (left, right) = (
                                &mut share.lane_scratch[..frames],
                                &mut share.lane_scratch_r[..frames],
                            );
                            mb.process_stereo(left, right);
                        }
                    }
                }
            }
            InsertStage::Reverb => {
                if share.armed_lane_reverbs.get(slot).copied().unwrap_or(false) {
                    let reverb = &mut share.lane_reverb_pool[slot];
                    if reverb.is_active() {
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        reverb.process(left, right);
                        *share.insert_reverb_frames =
                            share.insert_reverb_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Convolution => {
                if share.armed_lane_convs.get(slot).copied().unwrap_or(false) {
                    let conv = &mut share.lane_conv_pool[slot];
                    if conv.is_active() {
                        for frame in 0..frames {
                            share.conv_scratch[2 * frame] = share.lane_scratch[frame];
                            share.conv_scratch[2 * frame + 1] = share.lane_scratch_r[frame];
                        }
                        conv.process(&mut share.conv_scratch[..2 * frames]);
                        for frame in 0..frames {
                            share.lane_scratch[frame] = share.conv_scratch[2 * frame];
                            share.lane_scratch_r[frame] = share.conv_scratch[2 * frame + 1];
                        }
                        *share.insert_convolution_frames =
                            share.insert_convolution_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Delay => {
                if share.armed_lane_delays.get(slot).copied().unwrap_or(false) {
                    let params = share.armed_lane_delay_params[slot];
                    if DelayField::Mix.sanitise(params.mix) != 0.0 {
                        let delay = &mut share.lane_delay_pool[slot];
                        let (left, right) = (
                            &mut share.lane_scratch[..frames],
                            &mut share.lane_scratch_r[..frames],
                        );
                        delay.process(params, left, right);
                        *share.insert_delay_frames =
                            share.insert_delay_frames.wrapping_add(frames as u64);
                    }
                }
            }
            InsertStage::Limiter => {
                if share
                    .armed_lane_limiters
                    .get(slot)
                    .copied()
                    .unwrap_or(false)
                {
                    let limiter = &mut share.lane_limiter_pool[slot];
                    let (left, right) = (
                        &mut share.lane_scratch[..frames],
                        &mut share.lane_scratch_r[..frames],
                    );
                    limiter.process_stereo(left, right);
                }
            }
        }
    }

    seen
}
