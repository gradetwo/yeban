//! 实时渲染量子主体 `EngineRuntime::render_block`（零分配、零锁、零 I/O）。

use yeban_model::EntityId;

use crate::block::DEFAULT_BLOCK_FRAMES;
use crate::cc_state::TrackControlChangeBank;
use crate::input_monitor::{discard_input_monitor, drain_input_monitor_smoothed_chunk};
use crate::insert::{
    BitCrusher, CANONICAL_INSERT_STAGES, ChannelStrip, InsertStage, TransientShaper,
};
use crate::metronome::render_quantum as render_metronome_quantum;
use crate::param::{
    MASTER_PAN_LEFT_SLOT, MASTER_PAN_RIGHT_SLOT, SEND_GAIN_SLOT, SEND_SLOTS,
    STRIP_OUTPUT_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT, decode_amp_cab_field,
    decode_clipper_field, decode_comb_field, decode_conv_field, decode_crusher_field,
    decode_deesser_field, decode_delay_field, decode_exciter_field, decode_gate_field,
    decode_limiter_field, decode_midi_cc, decode_mod_field, decode_multiband_comp_field,
    decode_noise_field, decode_reverb_field, decode_sample_delay_field, decode_strip_field,
    decode_tape_field, decode_transient_field, decode_vocal_rider_field,
    decode_vocal_shifter_field,
};
use crate::ring::{EngineEvent, TransportCommand};
use crate::rt_probe::{self, RtDiagEvent};
use crate::synth::MAX_TRACK_SLOTS;
use crate::transport::TransportEffect;

use super::audition::{arm_or_apply_handoff, arm_scene_launch, blend_equal_power};
use super::bus_mix::{pan_bus, pan_bus_smoothed, saturate_bus_to_finite, scale_bus};
use super::render::{cursor_schedules, lane_choke_split, render_branch};
use super::{
    BranchShare, EngineRuntime, LANE_INSERT_SLOTS, LANE_KEY_TAP_SLOTS, PDC_SLOTS, master_last,
    track_multiband_gr_db, track_slot_range,
};

#[inline]
fn tempo_bpm_at_frame(current: &crate::snapshot::EngineSnapshot, frame: u64) -> f64 {
    let Some(points) = current.tempo_points() else {
        return current.bpm();
    };
    let idx = points.partition_point(|p| p.frame <= frame);
    if idx == 0 {
        current.bpm()
    } else {
        points[idx - 1].bpm_micro as f64 / 1_000_000.0
    }
}

impl EngineRuntime {
    /// 渲染一个量子（**实时路径**：零分配、零锁、零 I/O）。
    pub(super) fn render_block(
        &mut self,
        frames: usize,
        is_last_chunk: bool,
        tb_l: &mut [f32],
        tb_r: &mut [f32],
    ) -> bool {
        rt_probe::quantum_enter();
        let Self {
            snapshot,
            audition,
            audition_active,
            clip_launch_active,
            clip_launch_started,
            clip_launch_start_transport,
            clip_launch_end_frame,
            events,
            control_change,
            meters,
            block,
            band_solo,
            scratch_events,
            scratch_meters,
            track_scratch,
            track_scratch_r,
            monitor,
            monitor_bypass,
            monitor_smoothers,
            input_monitor,
            input_monitor_receiver,
            armed_quanta_per_second,
            armed_sample_rate,
            cue_scratch_l,
            cue_scratch_r,
            last_solo_mode,
            cue_has_solo_tap,
            mod_env_states,
            mod_gain_smoothers,
            mod_gain_active,
            mod_pan_active,
            mod_master_gain,
            mod_master_gain_active,
            mod_master_pan_active,
            rt_pool,
            parallel_scratch_l,
            parallel_scratch_r,
            routing_buses,
            node_stash,
            bank,
            synth,
            transport,
            transport_mirror,
            limiter,
            limiter_was_enabled,
            limiter_gain_reductions,
            limiter_max_reduction,
            limiter_current_reduction,
            armed_strips,
            armed_insert_slots,
            insert_gain_reductions,
            insert_max_reduction_db,
            insert_current_reduction_db,
            insert_detector_level_db,
            insert_strip_frames,
            insert_strip_capacity_drops,
            reverb_pool,
            armed_reverbs,
            armed_reverb_slots,
            armed_reverb_sample_rate,
            reverb_scratch,
            insert_reverb_frames,
            insert_reverb_rate_rejects,
            insert_reverb_capacity_drops,
            tape_pool,
            armed_tapes,
            armed_tape_slots,
            clipper_pool,
            armed_clippers,
            armed_clipper_slots,
            amp_cab_pool,
            armed_amp_cabs,
            armed_amp_cab_slots,
            multiband_pool,
            armed_multibands,
            armed_multiband_slots,
            deesser_pool,
            armed_deessers,
            armed_deesser_slots,
            exciter_pool,
            armed_exciters,
            armed_exciter_slots,
            vocal_rider_pool,
            armed_vocal_riders,
            armed_vocal_rider_slots,
            vocal_shifter_pool,
            armed_vocal_shifters,
            armed_vocal_shifter_slots,
            gate_pool,
            armed_gates,
            armed_gate_slots,
            limiter_pool,
            armed_limiters,
            armed_limiter_slots,
            armed_limiter_params,
            transient_pool,
            armed_transients,
            armed_transient_slots,
            armed_transient_params,
            crusher_pool,
            armed_crushers,
            armed_crusher_slots,
            armed_crusher_params,
            comb_pool,
            armed_combs,
            armed_comb_slots,
            armed_comb_params,
            noise_pool,
            armed_noises,
            armed_noise_slots,
            armed_noise_params,
            armed_tape_sample_rate,
            tape_io,
            tape_upsampled,
            tape_scratch,
            insert_tape_frames,
            insert_tape_capacity_drops,
            sample_delay_pool,
            armed_sample_delays,
            armed_sample_delay_slots,
            sample_delay_capacity,
            insert_sample_delay_frames,
            insert_sample_delay_capacity_rejects,
            insert_sample_delay_capacity_drops,
            conv_pool,
            armed_convs,
            armed_conv_slots,
            armed_conv_ir_hashes,
            armed_conv_sample_rate,
            conv_scratch,
            insert_convolution_frames,
            insert_convolution_rejects,
            insert_convolution_capacity_drops,
            delay_pool,
            armed_delays,
            armed_delay_slots,
            armed_delay_sample_rate,
            armed_delay_params,
            delay_scratch,
            modulation_pool,
            armed_modulations,
            armed_modulation_slots,
            insert_delay_frames,
            insert_delay_rate_rejects,
            insert_delay_capacity_drops,
            master_insert_frames,
            armed_lane_strips,
            armed_lane_slots,
            lane_reverb_pool,
            armed_lane_reverbs,
            lane_sample_delay_pool,
            armed_lane_sample_delays,
            lane_conv_pool,
            armed_lane_convs,
            armed_lane_conv_ir_hashes,
            lane_tape_pool,
            armed_lane_tapes,
            lane_delay_pool,
            armed_lane_delays,
            armed_lane_delay_params,
            lane_modulation_pool,
            armed_lane_modulations,
            lane_clipper_pool,
            armed_lane_clippers,
            lane_amp_cab_pool,
            armed_lane_amp_cabs,
            lane_multiband_pool,
            armed_lane_multibands,
            lane_deesser_pool,
            armed_lane_deessers,
            lane_exciter_pool,
            armed_lane_exciters,
            lane_vocal_rider_pool,
            armed_lane_vocal_riders,
            lane_vocal_shifter_pool,
            armed_lane_vocal_shifters,
            lane_gate_pool,
            armed_lane_gates,
            armed_track_stage_orders,
            armed_track_stage_order_slots,
            armed_lane_stage_orders,
            lane_limiter_pool,
            armed_lane_limiters,
            lane_transient_pool,
            armed_lane_transients,
            armed_lane_transient_params,
            lane_crusher_pool,
            armed_lane_crushers,
            armed_lane_crusher_params,
            lane_comb_pool,
            armed_lane_combs,
            armed_lane_comb_params,
            lane_noise_pool,
            armed_lane_noises,
            armed_lane_noise_params,
            lane_active_tracks,
            lane_active_track_count,
            lane_scratch,
            lane_scratch_r,
            lane_key_taps_l,
            lane_key_taps_r,
            lane_key_tap_filled,
            lane_key_edges_declared,
            lane_key_edges_evaluated,
            lane_key_edges_unevaluated,
            lane_group_capacity_drops,
            insert_lane_multi_device_drops,
            lane_choke_fallbacks,
            lane_bus_fallbacks,
            lane_group_drops_seen,
            lane_insert_frames,
            params,
            armed_master,
            armed_pan_gains,
            armed_pan_slots,
            armed_pan_l,
            armed_pan_r,
            armed_pan_armed,
            pan_automation_frames,
            stereo_track_frames,
            bus_insert_frames,
            pan_automation_value_rejects,
            pan_automation_resets,
            armed_sends,
            armed_send_slots,
            armed_send_gain,
            armed_send_armed,
            armed_send_replay,
            send_advanced,
            send_automation_frames,
            send_automation_value_rejects,
            send_automation_resets,
            send_capacity_drops,
            strip_output_gain_events,
            strip_output_gain_value_rejects,
            pdc,
            edge_pdc,
            lane_pdc,
            pdc_unarmed_nodes,
            pdc_edge_unarmed_edges,
            pdc_edge_clamped_frames,
            pdc_clamped_frames,
            lane_pdc_unarmed_groups,
            lane_pdc_clamped_frames,
            phase_bank,
            phase_unarmed_nodes,
            phase_clamped_frames,
            pdc_alignment_frames,
            engine_output_latency_frames,
            armed_revision,
            armed_master_gain,
            armed_master_pan_left,
            armed_master_pan_right,
            armed_master_pan_l,
            armed_master_pan_r,
            armed_master_pan_armed,
            master_pan_automation_frames,
            master_pan_automation_value_rejects,
            armed_metronome_enabled,
            armed_metronome_ticks_per_beat,
            armed_metronome_beats_per_bar,
            armed_metronome_grid_digest,
            metronome,
            armed_scheduled_notes,
            armed_note_schedule_drops,
            quanta,
            events_applied,
            note_steals,
            orphan_note_offs,
            event_bulk_pops,
            meter_frames,
            meter_bulk_publishes,
            meter_capacity_drops,
            pending_launch,
            scene_launches_applied,
            active_scene_id,
            scene_slots_applied,
            pending_handoff,
            handoffs_applied,
            key_taps,
            key_taps_r,
            key_tap_filled,
            ..
        } = self;

        let solo_mode = monitor.solo_mode();
        cue_scratch_l[..frames].fill(0.0);
        cue_scratch_r[..frames].fill(0.0);
        *cue_has_solo_tap = false;

        let current_snapshot = snapshot.begin_block();
        let mut early_armed = false;
        if !synth.has_armed_tracks()
            && let Some(current) = current_snapshot
        {
            let master = current.master();
            synth.begin_snapshot(
                current.sample_rate(),
                current.tracks().keys().filter(|id| **id != master),
                current.tones().iter().filter(|(id, _)| **id != master),
                current.drums().iter().filter(|(id, _)| **id != master),
            );
            synth.align_cursors(cursor_schedules(current, master));
            synth.set_track_gain_scales_with_mode(current, solo_mode);
            *last_solo_mode = solo_mode;
            synth.arm_lane_from_snapshot(current);
            if solo_mode != crate::mixer::SoloMode::Sip {
                synth.set_group_gain_scales_with_mode(current, solo_mode);
            }
            early_armed = true;
        }

        *quanta = quanta.wrapping_add(1);
        let quantum = *quanta;

        let mut applied = 0usize;
        let mut pedal_transition: Option<bool> = None;
        let mut cc_crossings: [(Option<EntityId>, u8, u8, u8); 8] = [(None, 0, 0, 0); 8];
        let mut cc_crossing_count = 0usize;
        let mut seeked = false;
        let mut event_idx = 0usize;
        let mut post_seek_start = 0usize;
        let drained = events.drain_with(scratch_events, |event| {
            let current_idx = event_idx;
            event_idx += 1;
            if !event.is_idle() {
                applied += 1;
            }
            if let EngineEvent::SetParam { target, value } = event {
                let pan_index =
                    if target.slot == TRACK_PAN_LEFT_SLOT || target.slot == TRACK_PAN_RIGHT_SLOT {
                        armed_pan_gains[..*armed_pan_slots]
                            .iter()
                            .position(|(id, _, _)| *id == target.entity)
                    } else {
                        None
                    };
                let master_pan = (target.slot == MASTER_PAN_LEFT_SLOT
                    || target.slot == MASTER_PAN_RIGHT_SLOT)
                    && target.entity == *armed_master;
                let send_index = if target.slot == SEND_GAIN_SLOT {
                    armed_sends[..*armed_send_slots]
                        .iter()
                        .position(|(id, _)| *id == target.entity)
                } else {
                    None
                };
                let strip_index = if target.slot == STRIP_OUTPUT_GAIN_SLOT {
                    armed_strips[..*armed_insert_slots]
                        .iter()
                        .position(|(id, strip)| *id == target.entity && strip.is_some())
                } else {
                    None
                };
                if let Some(index) = pan_index {
                    if !value.is_finite() || value < 0.0 {
                        *pan_automation_value_rejects =
                            pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == TRACK_PAN_LEFT_SLOT {
                            armed_pan_l[index].set_target(value);
                        } else {
                            armed_pan_r[index].set_target(value);
                        }
                        armed_pan_armed[index] = true;
                    }
                } else if master_pan {
                    if !value.is_finite() || value < 0.0 {
                        *master_pan_automation_value_rejects =
                            master_pan_automation_value_rejects.wrapping_add(1);
                    } else {
                        if target.slot == MASTER_PAN_LEFT_SLOT {
                            armed_master_pan_l.set_target(value);
                        } else {
                            armed_master_pan_r.set_target(value);
                        }
                        *armed_master_pan_armed = true;
                    }
                } else if let Some(index) = send_index {
                    if !value.is_finite() || value < 0.0 {
                        *send_automation_value_rejects =
                            send_automation_value_rejects.wrapping_add(1);
                    } else {
                        armed_send_gain[index].set_target(value);
                        armed_send_armed[index] = true;
                    }
                } else if let Some(index) = strip_index {
                    if !value.is_finite() || value < 0.0 {
                        *strip_output_gain_value_rejects =
                            strip_output_gain_value_rejects.wrapping_add(1);
                    } else if let Some((_, Some(strip))) = armed_strips.get_mut(index) {
                        strip.set_output_gain(value);
                        *strip_output_gain_events = strip_output_gain_events.wrapping_add(1);
                    } else {
                        let _ = params.accept(target, value, *armed_master);
                    }
                } else if let Some(field) = decode_strip_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_strips[..*armed_insert_slots], target.entity)
                        {
                            if let Some((_, Some(strip))) = armed_strips.get_mut(idx) {
                                let mut p = strip.params();
                                field.store(&mut p, value);
                                strip.set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_reverb_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_reverbs[..*armed_reverb_slots], target.entity)
                        {
                            if armed_reverbs[idx].1 {
                                let mut p = reverb_pool[idx].params();
                                field.store(&mut p, value);
                                reverb_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_conv_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_convs[..*armed_conv_slots], target.entity)
                        {
                            if armed_convs[idx].1 {
                                let mut p = conv_pool[idx].params();
                                field.store(&mut p, value);
                                conv_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_delays[..*armed_delay_slots], target.entity)
                        {
                            if armed_delays[idx].1 {
                                let p = &mut armed_delay_params[idx];
                                let clean = field.sanitise(value);
                                match field {
                                    yeban_dsp::device_param::DelayField::TimeS => {
                                        p.time_s = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Feedback => {
                                        p.feedback = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Mix => {
                                        p.mix = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::Damp => {
                                        p.damp = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::PingPong => {
                                        p.ping_pong = clean >= 0.5;
                                    }
                                    yeban_dsp::device_param::DelayField::OutputDb => {
                                        p.output_db = clean;
                                    }
                                    yeban_dsp::device_param::DelayField::CeilingDb => {
                                        p.ceiling_db = clean;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                } else if let Some(field) = decode_mod_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_modulations[..*armed_modulation_slots],
                            target.entity,
                        ) {
                            if armed_modulations[idx].1 {
                                let mut p = modulation_pool[idx].params();
                                field.store(&mut p, value);
                                modulation_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_sample_delay_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_sample_delays[..*armed_sample_delay_slots],
                            target.entity,
                        ) {
                            if armed_sample_delays[idx].1 {
                                let mut p = sample_delay_pool[idx].params();
                                field.store(&mut p, value);
                                sample_delay_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_tape_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_tapes[..*armed_tape_slots], target.entity)
                        {
                            if armed_tapes[idx].1 {
                                let mut p = tape_pool[idx].params();
                                field.store(&mut p, value);
                                tape_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_clipper_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_clippers[..*armed_clipper_slots], target.entity)
                        {
                            if armed_clippers[idx].1 {
                                let mut p = clipper_pool[idx].params();
                                field.store(&mut p, value);
                                clipper_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_gate_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_gates[..*armed_gate_slots], target.entity)
                        {
                            if armed_gates[idx].1 {
                                let mut p = *gate_pool[idx].params();
                                field.store(&mut p, value);
                                gate_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_amp_cab_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], target.entity)
                        {
                            if armed_amp_cabs[idx].1 {
                                let mut p = amp_cab_pool[idx].params();
                                field.store(&mut p, value);
                                amp_cab_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_multiband_comp_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_multibands[..*armed_multiband_slots],
                            target.entity,
                        ) {
                            if armed_multibands[idx].1 {
                                let mut p = multiband_pool[idx].params();
                                field.store(&mut p, value);
                                multiband_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_deesser_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_deessers[..*armed_deesser_slots], target.entity)
                        {
                            if armed_deessers[idx].1 {
                                let mut p = deesser_pool[idx].params();
                                field.store(&mut p, value);
                                deesser_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_rider_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_riders[..*armed_vocal_rider_slots],
                            target.entity,
                        ) {
                            if armed_vocal_riders[idx].1 {
                                let mut p = vocal_rider_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_rider_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_vocal_shifter_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                            target.entity,
                        ) {
                            if armed_vocal_shifters[idx].1 {
                                let mut p = vocal_shifter_pool[idx].params();
                                field.store(&mut p, value);
                                vocal_shifter_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_exciter_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_exciters[..*armed_exciter_slots], target.entity)
                        {
                            if armed_exciters[idx].1 {
                                let mut p = exciter_pool[idx].params();
                                field.store(&mut p, value);
                                exciter_pool[idx].set_params(p);
                            }
                        }
                    }
                } else if let Some(field) = decode_limiter_field(target.slot) {
                    if value.is_finite() {
                        let sr =
                            current_snapshot.map_or(48_000.0, |snap| snap.sample_rate() as f32);
                        for idx in
                            track_slot_range(&armed_limiters[..*armed_limiter_slots], target.entity)
                        {
                            if armed_limiters[idx].1 {
                                field.store(&mut armed_limiter_params[idx], value);
                                limiter_pool[idx].configure(armed_limiter_params[idx].config(sr));
                            }
                        }
                    }
                } else if let Some(field) = decode_transient_field(target.slot) {
                    if value.is_finite() {
                        for idx in track_slot_range(
                            &armed_transients[..*armed_transient_slots],
                            target.entity,
                        ) {
                            if armed_transients[idx].1 {
                                field.store(&mut armed_transient_params[idx], value);
                            }
                        }
                    }
                } else if let Some(field) = decode_crusher_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_crushers[..*armed_crusher_slots], target.entity)
                        {
                            if armed_crushers[idx].1 {
                                field.store(&mut armed_crusher_params[idx], value);
                            }
                        }
                    }
                } else if let Some(field) = decode_noise_field(target.slot) {
                    if value.is_finite() {
                        for idx in
                            track_slot_range(&armed_noises[..*armed_noise_slots], target.entity)
                        {
                            if armed_noises[idx].1 {
                                field.store(&mut armed_noise_params[idx], value);
                                if field == yeban_dsp::device_param::NoiseField::Seed {
                                    noise_pool[idx].reseed(armed_noise_params[idx].seed_u32());
                                }
                            }
                        }
                    }
                } else if let Some(field) = decode_comb_field(target.slot) {
                    if value.is_finite() {
                        let sr =
                            current_snapshot.map_or(48_000.0, |snap| snap.sample_rate() as f32);
                        for idx in
                            track_slot_range(&armed_combs[..*armed_comb_slots], target.entity)
                        {
                            if armed_combs[idx].1 {
                                field.store(&mut armed_comb_params[idx], value);
                                let sanitised = armed_comb_params[idx].sanitised();
                                armed_comb_params[idx] = sanitised;
                                if matches!(
                                    field,
                                    yeban_dsp::device_param::CombField::FreqHz
                                        | yeban_dsp::device_param::CombField::Resonance
                                ) {
                                    comb_pool[idx][0].tune(
                                        sr,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    comb_pool[idx][1].tune(
                                        sr,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                }
                            }
                        }
                    }
                } else if let Some(cc) = decode_midi_cc(target.slot) {
                    let sfz = current_snapshot.and_then(|snap| {
                        snap.sfz().get(&target.entity).map(|plan| plan.prepared())
                    });
                    let _ = synth.set_track_cc(target.entity, cc, value, sfz);
                } else {
                    let _ = params.accept(target, value, *armed_master);
                }
            }
            if let EngineEvent::Transport { command } = event {
                if matches!(
                    command,
                    crate::ring::TransportCommand::Stop | crate::ring::TransportCommand::Pause
                ) {
                    *pending_launch = None;
                    *pending_handoff = None;
                }
                if matches!(command, crate::ring::TransportCommand::Stop) {
                    *audition_active = false;
                    *clip_launch_active = false;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = false;
                    *clip_launch_end_frame = None;
                }
                if let crate::ring::TransportCommand::HandoffToTimeline { at_tick } = command {
                    arm_or_apply_handoff(
                        transport,
                        pending_handoff,
                        active_scene_id,
                        handoffs_applied,
                        at_tick,
                    );
                }
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                if let TransportEffect::Seeked { frames, .. } =
                    transport.apply_with_tempo(command, tempo_points)
                {
                    synth.seek(frames);
                    post_seek_start = current_idx + 1;
                    seeked = true;
                    metronome.request_resync(transport.position_ticks());
                }
            }
            if let EngineEvent::MpeExpression {
                track,
                channel,
                pitch_bend_semitones,
                pressure,
                slide,
            } = event
            {
                let _ =
                    synth.set_mpe_expression(track, channel, pitch_bend_semitones, pressure, slide);
            }
            if let EngineEvent::PitchBend { track, wheel } = event {
                synth.set_live_pitch_bend(track, wheel);
            }
            if let EngineEvent::ControlChange { controller, value } = event {
                let global_cc = control_change.global();
                let pedal_before = if controller & 0x7F == 64 {
                    global_cc.is_received(64) && global_cc.value(64) >= 64
                } else {
                    false
                };
                let cc_old = if global_cc.is_received(controller & 0x7F) {
                    global_cc.value(controller & 0x7F)
                } else {
                    0
                };
                let _ = control_change.apply_global(controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] = (None, controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
                if controller & 0x7F == 64 {
                    let pedal_after = (value & 0x7F) >= 64;
                    if pedal_before != pedal_after {
                        pedal_transition = Some(pedal_after);
                    }
                }
            }
            if let EngineEvent::TrackControlChange {
                track,
                controller,
                value,
            } = event
            {
                let cc_old = control_change
                    .received_for(track, controller & 0x7F)
                    .unwrap_or(0);
                let _ = control_change.apply_track(track, controller, value);
                let cc_new = value & 0x7F;
                if cc_old != cc_new && cc_crossing_count < cc_crossings.len() {
                    cc_crossings[cc_crossing_count] =
                        (Some(track), controller & 0x7F, cc_old, cc_new);
                    cc_crossing_count += 1;
                }
            }
            if let EngineEvent::SceneLaunch {
                scene_id,
                tempo_bpm,
                quantization,
                time_signature,
            } = event
            {
                let bar_grid = current_snapshot.and_then(|snapshot| snapshot.bar_grid());
                arm_scene_launch(
                    transport,
                    pending_launch,
                    scene_id,
                    tempo_bpm,
                    quantization,
                    time_signature,
                    bar_grid,
                );
            }
            if let EngineEvent::BandSolo { band } = event {
                band_solo.set_band(band.map(usize::from));
            }
            if let EngineEvent::ClipLaunch {
                switch_tick,
                end_tick,
                time_signature: _,
                start_transport,
            } = event
            {
                let position_frames = transport.position_frames();
                let switch_frame = transport.frames_for_tick(switch_tick);
                let end_frame = if start_transport {
                    switch_frame.saturating_add(transport.frames_for_tick(end_tick))
                } else {
                    transport.frames_for_tick(end_tick)
                };
                if end_frame > switch_frame && !*audition_active {
                    if let Some(branch) = audition.as_mut() {
                        branch.prepare(
                            current_snapshot
                                .map_or(yeban_model::DEFAULT_SAMPLE_RATE_HZ, |snapshot| {
                                    snapshot.sample_rate()
                                }),
                            switch_frame,
                            position_frames,
                        );
                    }
                    *audition_active = true;
                    *clip_launch_active = true;
                    *clip_launch_started = false;
                    *clip_launch_start_transport = start_transport;
                    *clip_launch_end_frame = Some(end_frame);
                }
            }
        });
        *event_bulk_pops = event_bulk_pops.wrapping_add(1);
        *events_applied = events_applied.wrapping_add(applied as u64);

        let mut produced = 0usize;
        let (have_input_buf, master_written) = if let Some(current) = current_snapshot {
            let master = current.master();

            if let Some(down) = pedal_transition {
                for (track, plan) in current.sfz() {
                    synth.set_sustain_pedal(*track, down, Some(plan.prepared()));
                }
                for track in current.tracks().keys() {
                    synth.set_sustain_pedal(*track, down, None);
                }
            }

            if seeked {
                synth.realign_cursors(cursor_schedules(current, master));
                synth.realign_group_cursors(current.lane_group_schedules());
            }

            let revision = current.revision();
            let solo_mode_changed = *last_solo_mode != solo_mode;
            if *armed_revision != Some(revision) {
                let sample_rate_changed = armed_quanta_per_second.is_none()
                    || *armed_sample_rate != current.sample_rate();
                if sample_rate_changed {
                    let quanta_per_second =
                        current.sample_rate() as f32 / DEFAULT_BLOCK_FRAMES as f32;
                    bank.set_quanta_per_second(quanta_per_second);
                    bank.set_sample_rate(current.sample_rate() as f32);
                    *armed_quanta_per_second = Some(quanta_per_second);
                    *armed_sample_rate = current.sample_rate();
                    let mod_sr = current.sample_rate() as f32;
                    for smoother in mod_gain_smoothers.iter_mut() {
                        smoother.set_sample_rate(mod_sr);
                    }
                    mod_master_gain.set_sample_rate(mod_sr);
                    params.set_sample_rate(current.sample_rate() as f32);
                    band_solo.set_sample_rate(current.sample_rate() as f32);
                }
                *armed_revision = Some(revision);
                if current.mod_routes().is_empty() {
                    mod_env_states.fill(0.0);
                }

                control_change.retain_tracks(|id| current.tracks().contains_key(&id));
                for (&track_id, plan) in current.sfz() {
                    let seeds = plan.prepared().cc_seeds();
                    if seeds.is_empty() {
                        continue;
                    }
                    seeds.for_each(|cc, value| {
                        let _ = control_change.seed_track(track_id, cc, value);
                    });
                }

                *armed_master = master;

                if !early_armed {
                    synth.begin_snapshot(
                        current.sample_rate(),
                        current.tracks().keys().filter(|id| **id != master),
                        current.tones().iter().filter(|(id, _)| **id != master),
                        current.drums().iter().filter(|(id, _)| **id != master),
                    );
                    synth.align_cursors(cursor_schedules(current, master));
                    synth.set_track_gain_scales_with_mode(current, solo_mode);
                    *last_solo_mode = solo_mode;
                    synth.arm_lane_from_snapshot(current);
                    if solo_mode != crate::mixer::SoloMode::Sip {
                        synth.set_group_gain_scales_with_mode(current, solo_mode);
                    }
                }
                transport.arm_with_tempo(
                    current.sample_rate(),
                    current.bpm(),
                    current.tempo_points(),
                );
                *armed_scheduled_notes = current.scheduled_notes() as u64;
                *armed_note_schedule_drops = current.note_schedule_drops();

                let shortfall = pdc.rearm(current.pdc());
                *pdc_unarmed_nodes = pdc_unarmed_nodes.wrapping_add(shortfall.unarmed_nodes as u64);
                *pdc_clamped_frames = pdc_clamped_frames.wrapping_add(shortfall.clamped_frames);
                let edge_shortfall = edge_pdc.rearm(current.pdc());
                let lane_shortfall = lane_pdc.rearm_from_snapshot(current);
                *lane_pdc_unarmed_groups =
                    lane_pdc_unarmed_groups.wrapping_add(lane_shortfall.unarmed_nodes as u64);
                *lane_pdc_clamped_frames =
                    lane_pdc_clamped_frames.wrapping_add(lane_shortfall.clamped_frames);
                *pdc_edge_unarmed_edges =
                    pdc_edge_unarmed_edges.wrapping_add(edge_shortfall.unarmed_nodes as u64);
                *pdc_edge_clamped_frames =
                    pdc_edge_clamped_frames.wrapping_add(edge_shortfall.clamped_frames);

                {
                    let mut phases: [(EntityId, i32, bool); PDC_SLOTS] =
                        [(EntityId::default(), 0, false); PDC_SLOTS];
                    let mut phase_count = 0usize;
                    let mut phase_overflow = 0usize;
                    let mut min_delay = 0i32;
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        min_delay = min_delay.min(params.delay_samples());
                    }
                    for (id, params) in current.tracks() {
                        if *id == master {
                            continue;
                        }
                        let delay = params.delay_samples();
                        let invert = params.invert_polarity();
                        if delay == 0 && !invert && min_delay == 0 {
                            continue;
                        }
                        if phase_count >= PDC_SLOTS {
                            phase_overflow += 1;
                            continue;
                        }
                        phases[phase_count] = (*id, delay, invert);
                        phase_count += 1;
                    }
                    let shortfall = phase_bank.rearm(&phases[..phase_count]);
                    *phase_unarmed_nodes = phase_unarmed_nodes
                        .wrapping_add(shortfall.unarmed_nodes as u64)
                        .wrapping_add(phase_overflow as u64);
                    *phase_clamped_frames =
                        phase_clamped_frames.wrapping_add(shortfall.clamped_frames);
                }

                *pdc_alignment_frames = current.pdc().total_latency();
                *engine_output_latency_frames = current.pdc().output_latency();

                let limiter_enabled = current.limiter_enabled();
                if limiter_enabled != *limiter_was_enabled {
                    limiter.reset();
                    *limiter_was_enabled = limiter_enabled;
                }

                self.armed_pan_law = current.pan_law();
                *armed_pan_slots = 0;
                let pan_sample_rate = current.sample_rate() as f32;
                for (id, params) in current.tracks() {
                    if *id == master || *armed_pan_slots >= MAX_TRACK_SLOTS {
                        continue;
                    }
                    let (gain_l, gain_r) = params.pan_gains(self.armed_pan_law);
                    let slot = *armed_pan_slots;
                    if armed_pan_gains[slot].0 != *id {
                        if armed_pan_armed[slot] {
                            *pan_automation_resets = pan_automation_resets.wrapping_add(1);
                        }
                        armed_pan_armed[slot] = false;
                    }
                    armed_pan_gains[slot] = (*id, gain_l, gain_r);
                    armed_pan_l[slot].set_sample_rate(pan_sample_rate);
                    armed_pan_r[slot].set_sample_rate(pan_sample_rate);
                    if !armed_pan_armed[slot] {
                        armed_pan_l[slot].snap_to(gain_l);
                        armed_pan_r[slot].snap_to(gain_r);
                    }
                    *armed_pan_slots += 1;
                }

                *armed_send_slots = 0;
                let send_sample_rate = current.sample_rate() as f32;
                let send_routing = current.routing();
                for node in send_routing.slots() {
                    for route in send_routing.routes(node) {
                        let Some(edge) = route.edge() else {
                            continue;
                        };
                        if *armed_send_slots >= SEND_SLOTS {
                            *send_capacity_drops = send_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_send_slots;
                        let static_gain = route.gain();
                        if armed_sends[slot].0 != edge {
                            if armed_send_armed[slot] {
                                *send_automation_resets = send_automation_resets.wrapping_add(1);
                            }
                            armed_send_armed[slot] = false;
                        }
                        armed_sends[slot] = (edge, static_gain);
                        armed_send_gain[slot].set_sample_rate(send_sample_rate);
                        if !armed_send_armed[slot] {
                            armed_send_gain[slot].snap_to(static_gain);
                        }
                        *armed_send_slots += 1;
                    }
                }

                *armed_master_gain = current.master_gain();
                *armed_master_pan_left = current.master_pan_left();
                *armed_master_pan_right = current.master_pan_right();
                armed_master_pan_l.set_sample_rate(current.sample_rate() as f32);
                armed_master_pan_r.set_sample_rate(current.sample_rate() as f32);
                if !*armed_master_pan_armed {
                    armed_master_pan_l.snap_to(current.master_pan_left());
                    armed_master_pan_r.snap_to(current.master_pan_right());
                }

                *armed_insert_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.strip().iter().copied() {
                        if *armed_insert_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_insert_slots;
                        let sample_rate = current.sample_rate() as f32;
                        match &mut armed_strips[slot] {
                            (existing, Some(strip)) if *existing == *id => {
                                strip.set_params(params);
                                strip.set_sample_rate(sample_rate);
                            }
                            entry => {
                                *entry = (*id, Some(ChannelStrip::new(params, sample_rate)));
                            }
                        }
                        *armed_insert_slots += 1;
                    }
                }

                *armed_modulation_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.modulation().iter().copied() {
                        if *armed_modulation_slots >= PDC_SLOTS && *id != master {
                            *insert_strip_capacity_drops =
                                insert_strip_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_modulation_slots;
                        let (existing, was_armed) = armed_modulations[slot];
                        if existing == *id && was_armed {
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                        } else {
                            modulation_pool[slot].reset();
                            modulation_pool[slot].set_sample_rate(current.sample_rate() as f32);
                            modulation_pool[slot].set_params(params);
                            armed_modulations[slot] = (*id, true);
                        }
                        *armed_modulation_slots += 1;
                    }
                }

                *armed_reverb_slots = 0;
                if current.sample_rate() == *armed_reverb_sample_rate {
                    for (id, insert) in master_last(current) {
                        for params in insert.reverb().iter().copied() {
                            if *armed_reverb_slots >= PDC_SLOTS && *id != master {
                                *insert_reverb_capacity_drops =
                                    insert_reverb_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_reverb_slots;
                            if slot >= reverb_pool.len() {
                                *insert_reverb_capacity_drops =
                                    insert_reverb_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let sample_rate = current.sample_rate() as f32;
                            let (existing, was_armed) = armed_reverbs[slot];
                            if existing == *id && was_armed {
                                reverb_pool[slot].set_params(params);
                            } else {
                                reverb_pool[slot].set_sample_rate(sample_rate);
                                reverb_pool[slot].set_params(params);
                                armed_reverbs[slot] = (*id, true);
                            }
                            *armed_reverb_slots += 1;
                        }
                    }
                } else {
                    *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                }

                *armed_conv_slots = 0;
                if current.sample_rate() == *armed_conv_sample_rate {
                    for (id, insert) in master_last(current) {
                        for plan in insert.convolution() {
                            if *armed_conv_slots >= PDC_SLOTS && *id != master {
                                *insert_convolution_capacity_drops =
                                    insert_convolution_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_conv_slots;
                            if slot >= conv_pool.len() {
                                *insert_convolution_capacity_drops =
                                    insert_convolution_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            if plan.ir_frames() == 0
                                || plan.ir_frames()
                                    > crate::insert::convolution_ir_capacity_frames(
                                        *armed_conv_sample_rate,
                                    )
                            {
                                *insert_convolution_rejects =
                                    insert_convolution_rejects.wrapping_add(1);
                                continue;
                            }
                            let (existing, was_armed) = armed_convs[slot];
                            if existing == *id
                                && was_armed
                                && armed_conv_ir_hashes[slot] == plan.ir_hash()
                            {
                                conv_pool[slot].set_params(plan.params());
                            } else {
                                let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                let accepted = conv_pool[slot].set_impulse_response(
                                    plan.ir(),
                                    plan.silence(),
                                    plan.silence(),
                                    right,
                                );
                                if accepted != plan.ir_frames() {
                                    *insert_convolution_rejects =
                                        insert_convolution_rejects.wrapping_add(1);
                                    continue;
                                }
                                conv_pool[slot].set_params(plan.params());
                                armed_convs[slot] = (*id, true);
                                armed_conv_ir_hashes[slot] = plan.ir_hash();
                            }
                            *armed_conv_slots += 1;
                        }
                    }
                } else {
                    let unarmed = current
                        .inserts()
                        .values()
                        .map(|insert| insert.convolution().len())
                        .sum::<usize>() as u64;
                    *insert_convolution_rejects = insert_convolution_rejects.wrapping_add(unarmed);
                }

                *armed_sample_delay_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.sample_delay().iter().copied() {
                        if *armed_sample_delay_slots >= PDC_SLOTS && *id != master {
                            *insert_sample_delay_capacity_drops =
                                insert_sample_delay_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        if params.is_identity() {
                            continue;
                        }
                        if params.delay_samples > *sample_delay_capacity {
                            *insert_sample_delay_capacity_rejects =
                                insert_sample_delay_capacity_rejects.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_sample_delay_slots;
                        let (existing, was_armed) = armed_sample_delays[slot];
                        if existing == *id && was_armed {
                            sample_delay_pool[slot].set_params(params);
                        } else {
                            sample_delay_pool[slot].reset();
                            sample_delay_pool[slot].set_params(params);
                            armed_sample_delays[slot] = (*id, true);
                        }
                        *armed_sample_delay_slots += 1;
                    }
                }

                let tape_rate_changed = current.sample_rate() != *armed_tape_sample_rate;
                *armed_tape_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.saturation().iter().copied() {
                        if *armed_tape_slots >= PDC_SLOTS && *id != master {
                            *insert_tape_capacity_drops =
                                insert_tape_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let slot = *armed_tape_slots;
                        let (existing, was_armed) = armed_tapes[slot];
                        if existing == *id && was_armed {
                            if tape_rate_changed {
                                tape_pool[slot].configure(current.sample_rate() as f32);
                            }
                            tape_pool[slot].set_params(params);
                        } else {
                            tape_pool[slot].configure(current.sample_rate() as f32);
                            tape_pool[slot].set_params(params);
                            armed_tapes[slot] = (*id, true);
                        }
                        *armed_tape_slots += 1;
                    }
                }
                *armed_tape_sample_rate = current.sample_rate();

                *armed_clipper_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.clipper().iter().copied() {
                        if *armed_clipper_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_clipper_slots;
                        clipper_pool[slot].set_params(params);
                        armed_clippers[slot] = (*id, true);
                        *armed_clipper_slots += 1;
                    }
                }
                let snap_rate_f32 = current.sample_rate() as f32;
                let prev_amp_cab_slots = *armed_amp_cab_slots;
                *armed_amp_cab_slots = 0;
                for (id, insert) in master_last(current) {
                    for (idx, params) in insert.amp_cab().iter().copied().enumerate() {
                        if *armed_amp_cab_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_amp_cab_slots;
                        let (existing, was_armed) = armed_amp_cabs[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            amp_cab_pool[slot].set_sample_rate(snap_rate_f32);
                            amp_cab_pool[slot].reset();
                        }
                        match insert.amp_cab_ir().get(idx).and_then(|ir| ir.as_ref()) {
                            Some(taps) => {
                                amp_cab_pool[slot].set_custom_cab_ir(taps);
                            }
                            None => {
                                amp_cab_pool[slot].clear_custom_cab_ir();
                            }
                        }
                        amp_cab_pool[slot].set_params(params);
                        armed_amp_cabs[slot] = (*id, true);
                        *armed_amp_cab_slots += 1;
                    }
                }
                for slot in *armed_amp_cab_slots..prev_amp_cab_slots {
                    armed_amp_cabs[slot].1 = false;
                }
                let prev_multiband_slots = *armed_multiband_slots;
                *armed_multiband_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.multiband_comp().iter().copied() {
                        if *armed_multiband_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_multiband_slots;
                        let (existing, was_armed) = armed_multibands[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            multiband_pool[slot].set_sample_rate(snap_rate_f32);
                            multiband_pool[slot].reset();
                        }
                        multiband_pool[slot].set_params(params);
                        armed_multibands[slot] = (*id, true);
                        *armed_multiband_slots += 1;
                    }
                }
                for slot in *armed_multiband_slots..prev_multiband_slots {
                    armed_multibands[slot].1 = false;
                }
                let prev_deesser_slots = *armed_deesser_slots;
                *armed_deesser_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.deesser().iter().copied() {
                        if *armed_deesser_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_deesser_slots;
                        let (existing, was_armed) = armed_deessers[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            deesser_pool[slot].set_sample_rate(snap_rate_f32);
                            deesser_pool[slot].reset();
                        }
                        deesser_pool[slot].set_params(params);
                        armed_deessers[slot] = (*id, true);
                        *armed_deesser_slots += 1;
                    }
                }
                for slot in *armed_deesser_slots..prev_deesser_slots {
                    armed_deessers[slot].1 = false;
                }
                let prev_exciter_slots = *armed_exciter_slots;
                *armed_exciter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.exciter().iter().copied() {
                        if *armed_exciter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_exciter_slots;
                        let (existing, was_armed) = armed_exciters[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            exciter_pool[slot].set_sample_rate(snap_rate_f32);
                            exciter_pool[slot].reset();
                        }
                        exciter_pool[slot].set_params(params);
                        armed_exciters[slot] = (*id, true);
                        *armed_exciter_slots += 1;
                    }
                }
                for slot in *armed_exciter_slots..prev_exciter_slots {
                    armed_exciters[slot].1 = false;
                }
                let prev_vocal_rider_slots = *armed_vocal_rider_slots;
                *armed_vocal_rider_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_rider().iter().copied() {
                        if *armed_vocal_rider_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_rider_slots;
                        let (existing, was_armed) = armed_vocal_riders[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_rider_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_rider_pool[slot].reset();
                        }
                        vocal_rider_pool[slot].set_params(params);
                        armed_vocal_riders[slot] = (*id, true);
                        *armed_vocal_rider_slots += 1;
                    }
                }
                for slot in *armed_vocal_rider_slots..prev_vocal_rider_slots {
                    armed_vocal_riders[slot].1 = false;
                }
                let prev_vocal_shifter_slots = *armed_vocal_shifter_slots;
                *armed_vocal_shifter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.vocal_shifter().iter().copied() {
                        if *armed_vocal_shifter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_vocal_shifter_slots;
                        let (existing, was_armed) = armed_vocal_shifters[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            vocal_shifter_pool[slot].set_sample_rate(snap_rate_f32);
                            vocal_shifter_pool[slot].reset();
                        }
                        vocal_shifter_pool[slot].set_params(params);
                        armed_vocal_shifters[slot] = (*id, true);
                        *armed_vocal_shifter_slots += 1;
                    }
                }
                for slot in *armed_vocal_shifter_slots..prev_vocal_shifter_slots {
                    armed_vocal_shifters[slot].1 = false;
                }
                let prev_gate_slots = *armed_gate_slots;
                *armed_gate_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.gate().iter().copied() {
                        if *armed_gate_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_gate_slots;
                        let (existing, was_armed) = armed_gates[slot];
                        if existing != *id || !was_armed || tape_rate_changed {
                            gate_pool[slot].set_sample_rate(snap_rate_f32);
                            gate_pool[slot].reset();
                        }
                        gate_pool[slot].set_params(params);
                        armed_gates[slot] = (*id, true);
                        *armed_gate_slots += 1;
                    }
                }
                for slot in *armed_gate_slots..prev_gate_slots {
                    armed_gates[slot].1 = false;
                }
                *armed_limiter_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.limiter().iter().copied() {
                        if *armed_limiter_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_limiter_slots;
                        let (existing, was_armed) = armed_limiters[slot];
                        if existing != *id || !was_armed {
                            limiter_pool[slot].reset();
                        }
                        limiter_pool[slot].configure(params.config(snap_rate_f32));
                        armed_limiter_params[slot] = params;
                        armed_limiters[slot] = (*id, true);
                        *armed_limiter_slots += 1;
                    }
                }
                *armed_transient_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.transient().iter().copied() {
                        if *armed_transient_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_transient_slots;
                        let (existing, was_armed) = armed_transients[slot];
                        if existing != *id || !was_armed {
                            transient_pool[slot] = TransientShaper::new();
                        }
                        armed_transient_params[slot] = params;
                        armed_transients[slot] = (*id, true);
                        *armed_transient_slots += 1;
                    }
                }
                *armed_crusher_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.crusher().iter().copied() {
                        if *armed_crusher_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_crusher_slots;
                        let (existing, was_armed) = armed_crushers[slot];
                        if existing != *id || !was_armed {
                            crusher_pool[slot] = BitCrusher::new();
                        }
                        armed_crusher_params[slot] = params;
                        armed_crushers[slot] = (*id, true);
                        *armed_crusher_slots += 1;
                    }
                }
                *armed_comb_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.comb().iter().copied() {
                        if *armed_comb_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_comb_slots;
                        let (existing, was_armed) = armed_combs[slot];
                        let sanitised = params.sanitised();
                        if existing != *id || !was_armed {
                            comb_pool[slot][0].reset();
                            comb_pool[slot][1].reset();
                        }
                        comb_pool[slot][0].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        comb_pool[slot][1].tune(
                            current.sample_rate() as f32,
                            sanitised.freq_hz,
                            sanitised.resonance,
                        );
                        armed_comb_params[slot] = sanitised;
                        armed_combs[slot] = (*id, true);
                        *armed_comb_slots += 1;
                    }
                }
                *armed_noise_slots = 0;
                for (id, insert) in master_last(current) {
                    for params in insert.noise().iter().copied() {
                        if *armed_noise_slots >= PDC_SLOTS && *id != master {
                            continue;
                        }
                        let slot = *armed_noise_slots;
                        let (existing, was_armed) = armed_noises[slot];
                        if existing != *id || !was_armed {
                            noise_pool[slot].reset();
                            noise_pool[slot].reseed(params.seed_u32());
                        }
                        armed_noise_params[slot] = params;
                        armed_noises[slot] = (*id, true);
                        *armed_noise_slots += 1;
                    }
                }

                *armed_delay_slots = 0;
                let sync_tempo_bpm = tempo_bpm_at_frame(current, transport.position_frames());
                if current.sample_rate() == *armed_delay_sample_rate {
                    for (id, insert) in master_last(current) {
                        for (index, params) in insert.delay().iter().copied().enumerate() {
                            let params = insert.delay_stages().get(index).map_or(params, |stage| {
                                yeban_dsp::device_param::delay_params_from_stage(
                                    stage,
                                    sync_tempo_bpm,
                                )
                            });
                            if *armed_delay_slots >= PDC_SLOTS && *id != master {
                                *insert_delay_capacity_drops =
                                    insert_delay_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let slot = *armed_delay_slots;
                            if slot >= delay_pool.len() {
                                *insert_delay_capacity_drops =
                                    insert_delay_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let (existing, was_armed) = armed_delays[slot];
                            if existing == *id && was_armed {
                                armed_delay_params[slot] = params;
                            } else {
                                delay_pool[slot].reset();
                                armed_delay_params[slot] = params;
                                armed_delays[slot] = (*id, true);
                            }
                            *armed_delay_slots += 1;
                        }
                    }
                } else {
                    *insert_delay_rate_rejects = insert_delay_rate_rejects.wrapping_add(1);
                }

                *armed_track_stage_order_slots = 0;
                for (id, insert) in master_last(current) {
                    if insert.is_empty() {
                        continue;
                    }
                    if *armed_track_stage_order_slots >= PDC_SLOTS && *id != master {
                        continue;
                    }
                    let track = *id;
                    let mut active_stages = CANONICAL_INSERT_STAGES;
                    let mut active_len: u8 = 0;
                    for &stage in insert.stage_order() {
                        let armed = match stage {
                            InsertStage::SampleDelay => armed_sample_delays[track_slot_range(
                                &armed_sample_delays[..*armed_sample_delay_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Noise => armed_noises
                                [track_slot_range(&armed_noises[..*armed_noise_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Strip => armed_strips
                                [track_slot_range(&armed_strips[..*armed_insert_slots], track)]
                            .iter()
                            .any(|(_, s)| s.is_some()),
                            InsertStage::Modulation => armed_modulations[track_slot_range(
                                &armed_modulations[..*armed_modulation_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Transient => armed_transients[track_slot_range(
                                &armed_transients[..*armed_transient_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Tape => armed_tapes
                                [track_slot_range(&armed_tapes[..*armed_tape_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Gate => armed_gates
                                [track_slot_range(&armed_gates[..*armed_gate_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Crusher => armed_crushers
                                [track_slot_range(&armed_crushers[..*armed_crusher_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Comb => armed_combs
                                [track_slot_range(&armed_combs[..*armed_comb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Clipper => armed_clippers
                                [track_slot_range(&armed_clippers[..*armed_clipper_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::AmpCab => armed_amp_cabs
                                [track_slot_range(&armed_amp_cabs[..*armed_amp_cab_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::VocalRider => armed_vocal_riders[track_slot_range(
                                &armed_vocal_riders[..*armed_vocal_rider_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::DeEsser => armed_deessers
                                [track_slot_range(&armed_deessers[..*armed_deesser_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Exciter => armed_exciters
                                [track_slot_range(&armed_exciters[..*armed_exciter_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::VocalShifter => armed_vocal_shifters[track_slot_range(
                                &armed_vocal_shifters[..*armed_vocal_shifter_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::MultibandComp => armed_multibands[track_slot_range(
                                &armed_multibands[..*armed_multiband_slots],
                                track,
                            )]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Reverb => armed_reverbs
                                [track_slot_range(&armed_reverbs[..*armed_reverb_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Convolution => armed_convs
                                [track_slot_range(&armed_convs[..*armed_conv_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Delay => armed_delays
                                [track_slot_range(&armed_delays[..*armed_delay_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                            InsertStage::Limiter => armed_limiters
                                [track_slot_range(&armed_limiters[..*armed_limiter_slots], track)]
                            .iter()
                            .any(|(_, a)| *a),
                        };
                        if armed {
                            active_stages[usize::from(active_len)] = stage;
                            active_len += 1;
                        }
                    }
                    if active_len > 0 {
                        let slot = *armed_track_stage_order_slots;
                        armed_track_stage_orders[slot] = (track, (active_stages, active_len));
                        *armed_track_stage_order_slots += 1;
                    }
                }

                {
                    let routing = current.routing();
                    let sample_rate = current.sample_rate() as f32;
                    *armed_lane_slots = 0;
                    let lane_reverb_rate_ok = current.sample_rate() == *armed_reverb_sample_rate;
                    if !lane_reverb_rate_ok
                        && current
                            .lane_chains()
                            .values()
                            .flatten()
                            .any(|group| !group.insert().reverb().is_empty())
                    {
                        *insert_reverb_rate_rejects = insert_reverb_rate_rejects.wrapping_add(1);
                    }
                    let lane_conv_rate_ok = current.sample_rate() == *armed_conv_sample_rate;
                    if !lane_conv_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().convolution().len())
                            .sum::<usize>() as u64;
                        *insert_convolution_rejects =
                            insert_convolution_rejects.wrapping_add(unarmed);
                    }
                    let lane_delay_rate_ok = current.sample_rate() == *armed_delay_sample_rate;
                    if !lane_delay_rate_ok {
                        let unarmed = current
                            .lane_chains()
                            .values()
                            .flatten()
                            .map(|group| group.insert().delay().len())
                            .sum::<usize>() as u64;
                        *insert_delay_rate_rejects =
                            insert_delay_rate_rejects.wrapping_add(unarmed);
                    }
                    for (track, groups) in current.lane_chains() {
                        for group in groups {
                            let insert = group.insert();
                            if insert.is_empty() {
                                continue;
                            }
                            for n in [
                                insert.strip().len(),
                                insert.reverb().len(),
                                insert.convolution().len(),
                                insert.sample_delay().len(),
                                insert.saturation().len(),
                                insert.delay().len(),
                                insert.modulation().len(),
                                insert.clipper().len(),
                                insert.gate().len(),
                                insert.limiter().len(),
                                insert.transient().len(),
                                insert.crusher().len(),
                                insert.comb().len(),
                                insert.noise().len(),
                                insert.amp_cab().len(),
                                insert.multiband_comp().len(),
                                insert.deesser().len(),
                                insert.exciter().len(),
                                insert.vocal_rider().len(),
                                insert.vocal_shifter().len(),
                            ] {
                                if n > 1 {
                                    *insert_lane_multi_device_drops =
                                        insert_lane_multi_device_drops.wrapping_add((n - 1) as u64);
                                }
                            }
                            if *armed_lane_slots >= LANE_INSERT_SLOTS {
                                continue;
                            }
                            let slot = *armed_lane_slots;
                            if slot >= lane_reverb_pool.len()
                                || slot >= lane_conv_pool.len()
                                || slot >= lane_delay_pool.len()
                            {
                                *insert_reverb_capacity_drops =
                                    insert_reverb_capacity_drops.wrapping_add(1);
                                *insert_convolution_capacity_drops =
                                    insert_convolution_capacity_drops.wrapping_add(1);
                                *insert_delay_capacity_drops =
                                    insert_delay_capacity_drops.wrapping_add(1);
                                continue;
                            }
                            let first_key = group.first_key();
                            let same_identity = armed_lane_strips[slot].0 == *track
                                && armed_lane_strips[slot].1 == first_key;
                            match insert.strip().first().copied() {
                                Some(params) => match &mut armed_lane_strips[slot] {
                                    (_, _, Some(strip)) if same_identity => {
                                        strip.set_params(params);
                                        strip.set_sample_rate(sample_rate);
                                    }
                                    entry => {
                                        *entry = (
                                            *track,
                                            first_key,
                                            Some(ChannelStrip::new(params, sample_rate)),
                                        );
                                    }
                                },
                                None => {
                                    armed_lane_strips[slot] = (*track, first_key, None);
                                }
                            }
                            if lane_reverb_rate_ok {
                                if let Some(params) = insert.reverb().first().copied() {
                                    if same_identity && armed_lane_reverbs[slot] {
                                        lane_reverb_pool[slot].set_params(params);
                                    } else {
                                        lane_reverb_pool[slot].set_sample_rate(sample_rate);
                                        lane_reverb_pool[slot].set_params(params);
                                        armed_lane_reverbs[slot] = true;
                                    }
                                } else {
                                    armed_lane_reverbs[slot] = false;
                                }
                            } else {
                                armed_lane_reverbs[slot] = false;
                            }
                            if lane_conv_rate_ok {
                                match insert.convolution().first() {
                                    Some(plan)
                                        if plan.ir_frames() > 0
                                            && plan.ir_frames()
                                                <= crate::insert::convolution_ir_capacity_frames(
                                                    *armed_conv_sample_rate,
                                                ) =>
                                    {
                                        if same_identity
                                            && armed_lane_convs[slot]
                                            && armed_lane_conv_ir_hashes[slot] == plan.ir_hash()
                                        {
                                            lane_conv_pool[slot].set_params(plan.params());
                                        } else {
                                            let right = plan.ir_r().unwrap_or_else(|| plan.ir());
                                            let accepted = lane_conv_pool[slot]
                                                .set_impulse_response(
                                                    plan.ir(),
                                                    plan.silence(),
                                                    plan.silence(),
                                                    right,
                                                );
                                            if accepted != plan.ir_frames() {
                                                *insert_convolution_rejects =
                                                    insert_convolution_rejects.wrapping_add(1);
                                                armed_lane_convs[slot] = false;
                                            } else {
                                                lane_conv_pool[slot].set_params(plan.params());
                                                armed_lane_convs[slot] = true;
                                                armed_lane_conv_ir_hashes[slot] = plan.ir_hash();
                                            }
                                        }
                                    }
                                    Some(_) => {
                                        *insert_convolution_rejects =
                                            insert_convolution_rejects.wrapping_add(1);
                                        armed_lane_convs[slot] = false;
                                    }
                                    None => {
                                        armed_lane_convs[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_convs[slot] = false;
                            }
                            match insert.sample_delay().first().copied() {
                                Some(params) if !params.is_identity() => {
                                    if params.delay_samples > *sample_delay_capacity {
                                        *insert_sample_delay_capacity_rejects =
                                            insert_sample_delay_capacity_rejects.wrapping_add(1);
                                        armed_lane_sample_delays[slot] = false;
                                    } else if same_identity && armed_lane_sample_delays[slot] {
                                        lane_sample_delay_pool[slot].set_params(params);
                                    } else {
                                        lane_sample_delay_pool[slot].reset();
                                        lane_sample_delay_pool[slot].set_params(params);
                                        armed_lane_sample_delays[slot] = true;
                                    }
                                }
                                _ => {
                                    armed_lane_sample_delays[slot] = false;
                                }
                            }
                            match insert.saturation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_tapes[slot] {
                                        if tape_rate_changed {
                                            lane_tape_pool[slot].configure(sample_rate);
                                        }
                                        lane_tape_pool[slot].set_params(params);
                                    } else {
                                        lane_tape_pool[slot].configure(sample_rate);
                                        lane_tape_pool[slot].set_params(params);
                                        armed_lane_tapes[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_tapes[slot] = false;
                                }
                            }
                            if lane_delay_rate_ok {
                                match insert.delay().first().copied() {
                                    Some(params) => {
                                        let params =
                                            insert.delay_stages().first().map_or(params, |stage| {
                                                yeban_dsp::device_param::delay_params_from_stage(
                                                    stage,
                                                    tempo_bpm_at_frame(
                                                        current,
                                                        transport.position_frames(),
                                                    ),
                                                )
                                            });
                                        if same_identity && armed_lane_delays[slot] {
                                            armed_lane_delay_params[slot] = params;
                                        } else {
                                            lane_delay_pool[slot].reset();
                                            armed_lane_delay_params[slot] = params;
                                            armed_lane_delays[slot] = true;
                                        }
                                    }
                                    None => {
                                        armed_lane_delays[slot] = false;
                                    }
                                }
                            } else {
                                armed_lane_delays[slot] = false;
                            }
                            match insert.modulation().first().copied() {
                                Some(params) => {
                                    if same_identity && armed_lane_modulations[slot] {
                                        lane_modulation_pool[slot].set_params(params);
                                    } else {
                                        lane_modulation_pool[slot]
                                            .set_sample_rate(*armed_reverb_sample_rate as f32);
                                        lane_modulation_pool[slot].reset();
                                        lane_modulation_pool[slot].set_params(params);
                                        armed_lane_modulations[slot] = true;
                                    }
                                }
                                None => {
                                    armed_lane_modulations[slot] = false;
                                }
                            }
                            match insert.clipper().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_clippers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_clipper_pool[slot].configure(sample_rate);
                                    }
                                    lane_clipper_pool[slot].set_params(params);
                                    armed_lane_clippers[slot] = true;
                                }
                                None => {
                                    armed_lane_clippers[slot] = false;
                                }
                            }
                            match insert.amp_cab().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_amp_cabs[slot]
                                        || tape_rate_changed
                                    {
                                        lane_amp_cab_pool[slot].set_sample_rate(sample_rate);
                                        lane_amp_cab_pool[slot].reset();
                                    }
                                    match insert.amp_cab_ir().first().and_then(|ir| ir.as_ref()) {
                                        Some(taps) => {
                                            lane_amp_cab_pool[slot].set_custom_cab_ir(taps);
                                        }
                                        None => {
                                            lane_amp_cab_pool[slot].clear_custom_cab_ir();
                                        }
                                    }
                                    lane_amp_cab_pool[slot].set_params(params);
                                    armed_lane_amp_cabs[slot] = true;
                                }
                                None => {
                                    armed_lane_amp_cabs[slot] = false;
                                }
                            }
                            match insert.multiband_comp().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_multibands[slot]
                                        || tape_rate_changed
                                    {
                                        lane_multiband_pool[slot].set_sample_rate(sample_rate);
                                        lane_multiband_pool[slot].reset();
                                    }
                                    lane_multiband_pool[slot].set_params(params);
                                    armed_lane_multibands[slot] = true;
                                }
                                None => {
                                    armed_lane_multibands[slot] = false;
                                }
                            }
                            match insert.deesser().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_deessers[slot]
                                        || tape_rate_changed
                                    {
                                        lane_deesser_pool[slot].set_sample_rate(sample_rate);
                                        lane_deesser_pool[slot].reset();
                                    }
                                    lane_deesser_pool[slot].set_params(params);
                                    armed_lane_deessers[slot] = true;
                                }
                                None => {
                                    armed_lane_deessers[slot] = false;
                                }
                            }
                            match insert.exciter().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_exciters[slot]
                                        || tape_rate_changed
                                    {
                                        lane_exciter_pool[slot].set_sample_rate(sample_rate);
                                        lane_exciter_pool[slot].reset();
                                    }
                                    lane_exciter_pool[slot].set_params(params);
                                    armed_lane_exciters[slot] = true;
                                }
                                None => {
                                    armed_lane_exciters[slot] = false;
                                }
                            }
                            match insert.vocal_rider().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_riders[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_rider_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_rider_pool[slot].reset();
                                    }
                                    lane_vocal_rider_pool[slot].set_params(params);
                                    armed_lane_vocal_riders[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_riders[slot] = false;
                                }
                            }
                            match insert.vocal_shifter().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_vocal_shifters[slot]
                                        || tape_rate_changed
                                    {
                                        lane_vocal_shifter_pool[slot].set_sample_rate(sample_rate);
                                        lane_vocal_shifter_pool[slot].reset();
                                    }
                                    lane_vocal_shifter_pool[slot].set_params(params);
                                    armed_lane_vocal_shifters[slot] = true;
                                }
                                None => {
                                    armed_lane_vocal_shifters[slot] = false;
                                }
                            }
                            match insert.gate().first().copied() {
                                Some(params) => {
                                    if !same_identity
                                        || !armed_lane_gates[slot]
                                        || tape_rate_changed
                                    {
                                        lane_gate_pool[slot].set_sample_rate(sample_rate);
                                        lane_gate_pool[slot].reset();
                                    }
                                    lane_gate_pool[slot].set_params(params);
                                    armed_lane_gates[slot] = true;
                                }
                                None => {
                                    armed_lane_gates[slot] = false;
                                }
                            }
                            match insert.limiter().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_limiters[slot] {
                                        lane_limiter_pool[slot].reset();
                                    }
                                    lane_limiter_pool[slot].configure(params.config(sample_rate));
                                    armed_lane_limiters[slot] = true;
                                }
                                None => {
                                    armed_lane_limiters[slot] = false;
                                }
                            }
                            match insert.transient().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_transients[slot] {
                                        lane_transient_pool[slot] = TransientShaper::new();
                                    }
                                    armed_lane_transient_params[slot] = params;
                                    armed_lane_transients[slot] = true;
                                }
                                None => {
                                    armed_lane_transients[slot] = false;
                                }
                            }
                            match insert.crusher().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_crushers[slot] {
                                        lane_crusher_pool[slot] = BitCrusher::new();
                                    }
                                    armed_lane_crusher_params[slot] = params;
                                    armed_lane_crushers[slot] = true;
                                }
                                None => {
                                    armed_lane_crushers[slot] = false;
                                }
                            }
                            match insert.comb().first().copied() {
                                Some(params) => {
                                    let sanitised = params.sanitised();
                                    if !same_identity || !armed_lane_combs[slot] {
                                        lane_comb_pool[slot][0].reset();
                                        lane_comb_pool[slot][1].reset();
                                    }
                                    lane_comb_pool[slot][0].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    lane_comb_pool[slot][1].tune(
                                        current.sample_rate() as f32,
                                        sanitised.freq_hz,
                                        sanitised.resonance,
                                    );
                                    armed_lane_comb_params[slot] = sanitised;
                                    armed_lane_combs[slot] = true;
                                }
                                None => {
                                    armed_lane_combs[slot] = false;
                                }
                            }
                            match insert.noise().first().copied() {
                                Some(params) => {
                                    if !same_identity || !armed_lane_noises[slot] {
                                        lane_noise_pool[slot].reset();
                                        lane_noise_pool[slot].reseed(params.seed_u32());
                                    }
                                    armed_lane_noise_params[slot] = params;
                                    armed_lane_noises[slot] = true;
                                }
                                None => {
                                    armed_lane_noises[slot] = false;
                                }
                            }
                            let mut active_stages = CANONICAL_INSERT_STAGES;
                            let mut active_len: u8 = 0;
                            for &stage in insert.stage_order() {
                                let armed = match stage {
                                    InsertStage::SampleDelay => armed_lane_sample_delays[slot],
                                    InsertStage::Noise => armed_lane_noises[slot],
                                    InsertStage::Gate => armed_lane_gates[slot],
                                    InsertStage::Strip => armed_lane_strips[slot].2.is_some(),
                                    InsertStage::Modulation => armed_lane_modulations[slot],
                                    InsertStage::Transient => armed_lane_transients[slot],
                                    InsertStage::Tape => armed_lane_tapes[slot],
                                    InsertStage::Crusher => armed_lane_crushers[slot],
                                    InsertStage::Comb => armed_lane_combs[slot],
                                    InsertStage::Clipper => armed_lane_clippers[slot],
                                    InsertStage::Reverb => armed_lane_reverbs[slot],
                                    InsertStage::Convolution => false,
                                    InsertStage::Delay => armed_lane_delays[slot],
                                    InsertStage::Limiter => armed_lane_limiters[slot],
                                    InsertStage::AmpCab => armed_lane_amp_cabs[slot],
                                    InsertStage::MultibandComp => armed_lane_multibands[slot],
                                    InsertStage::DeEsser => armed_lane_deessers[slot],
                                    InsertStage::VocalRider => armed_lane_vocal_riders[slot],
                                    InsertStage::VocalShifter => armed_lane_vocal_shifters[slot],
                                    InsertStage::Exciter => armed_lane_exciters[slot],
                                };
                                if armed {
                                    active_stages[usize::from(active_len)] = stage;
                                    active_len += 1;
                                }
                            }
                            armed_lane_stage_orders[slot] = (active_stages, active_len);
                            *armed_lane_slots += 1;
                        }
                    }

                    *lane_key_edges_declared =
                        lane_key_edges_declared.wrapping_add(routing.lane_edges_declared() as u64);
                    *lane_key_edges_evaluated = lane_key_edges_evaluated
                        .wrapping_add(routing.lane_edges_evaluated() as u64);
                    *lane_key_edges_unevaluated = lane_key_edges_unevaluated.wrapping_add(
                        (routing.lane_edges_declared() - routing.lane_edges_evaluated()) as u64,
                    );
                    let group_drops_total = synth.group_drops();
                    *lane_group_capacity_drops = lane_group_capacity_drops
                        .wrapping_add(group_drops_total - *lane_group_drops_seen);
                    *lane_group_drops_seen = group_drops_total;
                    *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(
                        routing
                            .lane_key_tap_slots()
                            .saturating_sub(LANE_KEY_TAP_SLOTS) as u64,
                    );
                    *lane_active_track_count = 0;
                    for (track, groups) in current.lane_chains() {
                        if groups.is_empty() || *track == master {
                            continue;
                        }
                        let synth_ok = synth.lane_groups_armed_for(track) == groups.len();
                        let chains_ok = groups.iter().all(|group| {
                            group.insert().is_empty()
                                || armed_lane_strips[..*armed_lane_slots]
                                    .iter()
                                    .any(|(id, key, _)| id == track && *key == group.first_key())
                        });
                        if !synth_ok {
                            continue;
                        }
                        if !chains_ok {
                            *lane_group_capacity_drops = lane_group_capacity_drops.wrapping_add(1);
                            continue;
                        }
                        let choke_split = current
                            .sfz_plan(track)
                            .is_some_and(|plan| lane_choke_split(plan.prepared(), groups));
                        if choke_split {
                            *lane_choke_fallbacks = lane_choke_fallbacks.wrapping_add(1);
                            continue;
                        }
                        let bus_fallback = routing.has_incoming_audio(track)
                            && (armed_strips[..*armed_insert_slots]
                                .iter()
                                .any(|(id, strip)| id == track && strip.is_some())
                                || armed_reverbs[..*armed_reverb_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track)
                                || armed_convs[..*armed_conv_slots]
                                    .iter()
                                    .any(|(id, armed)| *armed && id == track));
                        if bus_fallback {
                            *lane_bus_fallbacks = lane_bus_fallbacks.wrapping_add(1);
                            continue;
                        }
                        if *lane_active_track_count < lane_active_tracks.len() {
                            lane_active_tracks[*lane_active_track_count] = *track;
                            *lane_active_track_count += 1;
                        }
                    }
                }

                match current.metronome() {
                    Some(plan) => {
                        let grid_changed = *armed_metronome_grid_digest != plan.grid_digest();
                        *armed_metronome_enabled = true;
                        *armed_metronome_ticks_per_beat = plan.ticks_per_beat();
                        *armed_metronome_beats_per_bar = plan.beats_per_bar();
                        *armed_metronome_grid_digest = plan.grid_digest();
                        if grid_changed {
                            metronome.request_resync(transport.position_ticks());
                        }
                    }
                    None => {
                        *armed_metronome_enabled = false;
                        *armed_metronome_ticks_per_beat = 0;
                        *armed_metronome_beats_per_bar = 0;
                        *armed_metronome_grid_digest = 0;
                        metronome.silence();
                    }
                }
            }
            if solo_mode_changed {
                synth.set_track_gain_scales_with_mode(current, solo_mode);
                synth.set_group_gain_scales_with_mode(current, solo_mode);
                *last_solo_mode = solo_mode;
            }

            let running = transport.is_playing();
            {
                let cc_bank: &TrackControlChangeBank = &*control_change;
                for &event in &scratch_events[post_seek_start..drained] {
                    if let EngineEvent::NoteOn {
                        track,
                        pitch,
                        velocity,
                    } = event
                    {
                        let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        if synth.note_on_with_sources(
                            track,
                            pitch,
                            velocity,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            track_cc,
                            running,
                        ) {
                            *note_steals = note_steals.wrapping_add(1);
                        }
                    }
                    if let EngineEvent::NoteOff { track, pitch } = event
                        && !synth.note_off_with_sources(
                            track,
                            pitch,
                            current.sfz_plan(&track).map(|plan| plan.prepared()),
                            running,
                        )
                    {
                        *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                    }
                }
                for &(scope_track, controller, old, new) in &cc_crossings[..cc_crossing_count] {
                    for (track, plan) in current.sfz() {
                        if let Some(target) = scope_track
                            && target != *track
                        {
                            continue;
                        }
                        let track_cc_probe = |c: u8| cc_bank.value_for(*track, c);
                        let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(*track) {
                            Some(&track_cc_probe)
                        } else {
                            None
                        };
                        synth.trigger_cc(
                            *track,
                            plan.prepared(),
                            controller,
                            old,
                            new,
                            track_cc,
                            running,
                        );
                    }
                }
            }
            let block_start_frame = transport.position_frames();
            {
                let pan_slots = *armed_pan_slots;
                let mut share = BranchShare {
                    pdc: &mut *pdc,
                    edge_pdc: &mut *edge_pdc,
                    lane_pdc: &mut *lane_pdc,
                    phase_bank: &mut *phase_bank,
                    params: &mut *params,
                    control_change: &*control_change,
                    external_effects: current.external_effects(),
                    bank: &mut *bank,
                    armed_strips: &mut *armed_strips,
                    armed_insert_slots: &mut *armed_insert_slots,
                    reverb_pool: &mut *reverb_pool,
                    armed_reverbs: &mut *armed_reverbs,
                    armed_reverb_slots: &mut *armed_reverb_slots,
                    reverb_scratch: &mut *reverb_scratch,
                    tape_pool: &mut *tape_pool,
                    armed_tapes: &mut *armed_tapes,
                    armed_tape_slots: &mut *armed_tape_slots,
                    tape_io: &mut *tape_io,
                    tape_upsampled: &mut *tape_upsampled,
                    tape_scratch: &mut *tape_scratch,
                    clipper_pool: &mut *clipper_pool,
                    armed_clippers: &mut *armed_clippers,
                    armed_clipper_slots: &mut *armed_clipper_slots,
                    amp_cab_pool: &mut *amp_cab_pool,
                    armed_amp_cabs: &mut *armed_amp_cabs,
                    armed_amp_cab_slots: &mut *armed_amp_cab_slots,
                    multiband_pool: &mut *multiband_pool,
                    armed_multibands: &mut *armed_multibands,
                    armed_multiband_slots: &mut *armed_multiband_slots,
                    deesser_pool: &mut *deesser_pool,
                    armed_deessers: &mut *armed_deessers,
                    armed_deesser_slots: &mut *armed_deesser_slots,
                    exciter_pool: &mut *exciter_pool,
                    armed_exciters: &mut *armed_exciters,
                    armed_exciter_slots: &mut *armed_exciter_slots,
                    vocal_rider_pool: &mut *vocal_rider_pool,
                    armed_vocal_riders: &mut *armed_vocal_riders,
                    armed_vocal_rider_slots: &mut *armed_vocal_rider_slots,
                    vocal_shifter_pool: &mut *vocal_shifter_pool,
                    armed_vocal_shifters: &mut *armed_vocal_shifters,
                    armed_vocal_shifter_slots: &mut *armed_vocal_shifter_slots,
                    gate_pool: &mut *gate_pool,
                    armed_gates: &mut *armed_gates,
                    armed_gate_slots: &mut *armed_gate_slots,
                    limiter_pool: &mut *limiter_pool,
                    armed_limiters: &mut *armed_limiters,
                    armed_limiter_slots: &mut *armed_limiter_slots,
                    transient_pool: &mut *transient_pool,
                    armed_transients: &mut *armed_transients,
                    armed_transient_slots: &mut *armed_transient_slots,
                    armed_transient_params: &mut *armed_transient_params,
                    crusher_pool: &mut *crusher_pool,
                    armed_crushers: &mut *armed_crushers,
                    armed_crusher_slots: &mut *armed_crusher_slots,
                    armed_crusher_params: &mut *armed_crusher_params,
                    comb_pool: &mut *comb_pool,
                    armed_combs: &mut *armed_combs,
                    armed_comb_slots: &mut *armed_comb_slots,
                    armed_comb_params: &mut *armed_comb_params,
                    noise_pool: &mut *noise_pool,
                    armed_noises: &mut *armed_noises,
                    armed_noise_slots: &mut *armed_noise_slots,
                    armed_noise_params: &mut *armed_noise_params,
                    insert_sample_rate: current.sample_rate() as f32,
                    sample_delay_pool: &mut *sample_delay_pool,
                    armed_sample_delays: &mut *armed_sample_delays,
                    armed_sample_delay_slots: &mut *armed_sample_delay_slots,
                    insert_sample_delay_frames: &mut *insert_sample_delay_frames,
                    conv_pool: &mut *conv_pool,
                    armed_convs: &mut *armed_convs,
                    armed_conv_slots: &mut *armed_conv_slots,
                    conv_scratch: &mut *conv_scratch,
                    delay_pool: &mut *delay_pool,
                    armed_delays: &mut *armed_delays,
                    armed_delay_slots: &mut *armed_delay_slots,
                    armed_delay_params: &mut *armed_delay_params,
                    modulation_pool: &mut *modulation_pool,
                    armed_modulations: &mut *armed_modulations,
                    armed_modulation_slots: &mut *armed_modulation_slots,
                    delay_scratch: &mut *delay_scratch,
                    armed_pan_l: &mut *armed_pan_l,
                    armed_pan_r: &mut *armed_pan_r,
                    armed_pan_slots: &mut *armed_pan_slots,
                    armed_pan_armed: &mut *armed_pan_armed,
                    armed_sends: &armed_sends[..*armed_send_slots],
                    armed_send_slots: &*armed_send_slots,
                    armed_send_gain: &mut *armed_send_gain,
                    armed_send_armed: &*armed_send_armed,
                    armed_send_replay: &mut *armed_send_replay,
                    send_advanced: &mut *send_advanced,
                    send_automation_frames: &mut *send_automation_frames,
                    track_scratch: &mut *track_scratch,
                    track_scratch_r: &mut *track_scratch_r,
                    rt_pool: &*rt_pool,
                    parallel_scratch_l: &mut *parallel_scratch_l,
                    parallel_scratch_r: &mut *parallel_scratch_r,
                    routing_buses: &mut *routing_buses,
                    node_stash: &mut *node_stash,
                    scratch_meters: &mut *scratch_meters,
                    insert_gain_reductions: &mut *insert_gain_reductions,
                    insert_max_reduction_db: &mut *insert_max_reduction_db,
                    insert_current_reduction_db: &mut *insert_current_reduction_db,
                    insert_detector_level_db: &mut *insert_detector_level_db,
                    insert_strip_frames: &mut *insert_strip_frames,
                    insert_reverb_frames: &mut *insert_reverb_frames,
                    insert_convolution_frames: &mut *insert_convolution_frames,
                    insert_tape_frames: &mut *insert_tape_frames,
                    insert_delay_frames: &mut *insert_delay_frames,
                    master_insert_frames: &mut *master_insert_frames,
                    pan_automation_frames: &mut *pan_automation_frames,
                    stereo_track_frames: &mut *stereo_track_frames,
                    bus_insert_frames: &mut *bus_insert_frames,
                    meter_capacity_drops: &mut *meter_capacity_drops,
                    pan_gains: &armed_pan_gains[..pan_slots],
                    solo_mode,
                    cue_scratch_l: &mut *cue_scratch_l,
                    cue_scratch_r: &mut *cue_scratch_r,
                    cue_has_solo_tap: &mut *cue_has_solo_tap,
                    mod_env_states: &mut *mod_env_states,
                    mod_gain_smoothers: &mut *mod_gain_smoothers,
                    mod_gain_active: &mut *mod_gain_active,
                    mod_pan_active: &mut *mod_pan_active,
                    key_taps: &mut *key_taps,
                    key_taps_r: &mut *key_taps_r,
                    key_tap_filled: &mut key_tap_filled[..],
                    armed_lane_strips: &mut *armed_lane_strips,
                    armed_lane_slots: &mut *armed_lane_slots,
                    lane_reverb_pool: &mut *lane_reverb_pool,
                    armed_lane_reverbs: &mut *armed_lane_reverbs,
                    lane_sample_delay_pool: &mut *lane_sample_delay_pool,
                    armed_lane_sample_delays: &mut *armed_lane_sample_delays,
                    lane_conv_pool: &mut *lane_conv_pool,
                    armed_lane_convs: &mut *armed_lane_convs,
                    lane_tape_pool: &mut *lane_tape_pool,
                    armed_lane_tapes: &mut *armed_lane_tapes,
                    lane_delay_pool: &mut *lane_delay_pool,
                    armed_lane_delays: &mut *armed_lane_delays,
                    armed_lane_delay_params: &mut *armed_lane_delay_params,
                    lane_modulation_pool: &mut *lane_modulation_pool,
                    armed_lane_modulations: &mut *armed_lane_modulations,
                    lane_clipper_pool: &mut *lane_clipper_pool,
                    armed_lane_clippers: &mut *armed_lane_clippers,
                    lane_amp_cab_pool: &mut *lane_amp_cab_pool,
                    armed_lane_amp_cabs: &mut *armed_lane_amp_cabs,
                    lane_multiband_pool: &mut *lane_multiband_pool,
                    armed_lane_multibands: &mut *armed_lane_multibands,
                    lane_deesser_pool: &mut *lane_deesser_pool,
                    armed_lane_deessers: &mut *armed_lane_deessers,
                    lane_exciter_pool: &mut *lane_exciter_pool,
                    armed_lane_exciters: &mut *armed_lane_exciters,
                    lane_vocal_rider_pool: &mut *lane_vocal_rider_pool,
                    armed_lane_vocal_riders: &mut *armed_lane_vocal_riders,
                    lane_vocal_shifter_pool: &mut *lane_vocal_shifter_pool,
                    armed_lane_vocal_shifters: &mut *armed_lane_vocal_shifters,
                    lane_gate_pool: &mut *lane_gate_pool,
                    armed_lane_gates: &mut *armed_lane_gates,
                    armed_track_stage_orders: &mut *armed_track_stage_orders,
                    armed_track_stage_order_slots,
                    armed_lane_stage_orders: &mut *armed_lane_stage_orders,
                    lane_limiter_pool: &mut *lane_limiter_pool,
                    armed_lane_limiters: &mut *armed_lane_limiters,
                    lane_transient_pool: &mut *lane_transient_pool,
                    armed_lane_transients: &mut *armed_lane_transients,
                    armed_lane_transient_params: &mut *armed_lane_transient_params,
                    lane_crusher_pool: &mut *lane_crusher_pool,
                    armed_lane_crushers: &mut *armed_lane_crushers,
                    armed_lane_crusher_params: &mut *armed_lane_crusher_params,
                    lane_comb_pool: &mut *lane_comb_pool,
                    armed_lane_combs: &mut *armed_lane_combs,
                    armed_lane_comb_params: &mut *armed_lane_comb_params,
                    lane_noise_pool: &mut *lane_noise_pool,
                    armed_lane_noises: &mut *armed_lane_noises,
                    armed_lane_noise_params: &mut *armed_lane_noise_params,
                    lane_active_tracks: &lane_active_tracks[..*lane_active_track_count],
                    lane_scratch: &mut *lane_scratch,
                    lane_scratch_r: &mut *lane_scratch_r,
                    lane_key_taps_l: &mut *lane_key_taps_l,
                    lane_key_taps_r: &mut *lane_key_taps_r,
                    lane_key_tap_filled: &mut lane_key_tap_filled[..],
                    lane_insert_frames: &mut *lane_insert_frames,
                };
                produced = render_branch(
                    &mut share,
                    synth,
                    block,
                    current,
                    frames,
                    running,
                    quantum,
                    block_start_frame,
                    true,
                    true,
                );

                if *audition_active
                    && let Some(branch) = audition.as_mut()
                    && let Some(proposal) = branch.reader.begin_block()
                {
                    if branch.armed_revision != Some(proposal.revision()) {
                        branch.synth.begin_snapshot(
                            proposal.sample_rate(),
                            proposal.tracks().keys().filter(|id| **id != master),
                            proposal.tones().iter().filter(|(id, _)| **id != master),
                            proposal.drums().iter().filter(|(id, _)| **id != master),
                        );
                        branch
                            .synth
                            .align_cursors(cursor_schedules(proposal, master));
                        branch.synth.set_track_gain_scales(proposal);
                        branch.synth.arm_lane_from_snapshot(proposal);
                        branch.armed_revision = Some(proposal.revision());
                    }
                    let _ = render_branch(
                        &mut share,
                        &mut branch.synth,
                        &mut branch.block,
                        proposal,
                        frames,
                        running,
                        quantum,
                        block_start_frame,
                        false,
                        false,
                    );
                    blend_equal_power(
                        block,
                        &branch.block,
                        frames,
                        branch.frames_until_switch,
                        &branch.fade,
                    );
                    branch.blocks_read = branch.blocks_read.saturating_add(1);
                    branch.frames_until_switch =
                        branch.frames_until_switch.saturating_sub(frames as u64);
                    if *clip_launch_active && *clip_launch_started && *clip_launch_start_transport {
                        let (out_left, out_right) = block.stereo_mut();
                        for (index, (left, right)) in branch
                            .block
                            .left()
                            .iter()
                            .zip(branch.block.right())
                            .take(frames)
                            .enumerate()
                        {
                            out_left[index] = *left;
                            out_right[index] = *right;
                        }
                    }
                }
            }

            if *clip_launch_active
                && !*clip_launch_started
                && audition
                    .as_ref()
                    .is_some_and(|branch| branch.frames_until_switch == 0)
            {
                *clip_launch_started = true;
                if *clip_launch_start_transport && !transport.is_playing() {
                    let _ = transport.apply(TransportCommand::Play);
                }
            }

            if *clip_launch_active
                && let Some(end_frame) = *clip_launch_end_frame
                && block_start_frame.saturating_add(frames as u64) >= end_frame
            {
                *audition_active = false;
                *clip_launch_active = false;
                *clip_launch_started = false;
                *clip_launch_start_transport = false;
                *clip_launch_end_frame = None;
            }

            let master_routes = current.mod_routes();
            let mut master_vol_offset = 0.0f32;
            let mut master_pan_offset = 0.0f32;
            let mut master_vol_mod: Option<(f32, f32)> = None;
            let mut master_pan_mod: Option<f32> = None;
            if !master_routes.is_empty() {
                let time_s = (block_start_frame as f64) / f64::from(current.sample_rate().max(1));
                for (route_idx, route) in
                    master_routes.iter().take(super::MAX_MOD_ROUTES).enumerate()
                {
                    let val =
                        super::eval_rt_mod_source(route.source, time_s, mod_env_states[route_idx]);
                    match route.target {
                        crate::snapshot::RtModTarget::TrackVolume {
                            track_id,
                            static_db,
                            static_gain,
                        } if track_id == master => {
                            master_vol_offset += route.depth * val;
                            master_vol_mod = Some((static_db, static_gain));
                        }
                        crate::snapshot::RtModTarget::TrackPan {
                            track_id,
                            static_pan,
                        } if track_id == master => {
                            master_pan_offset += route.depth * val;
                            master_pan_mod = Some(static_pan);
                        }
                        _ => {}
                    }
                }
            }
            if let Some(static_pan) = master_pan_mod {
                let mod_pan = (static_pan + master_pan_offset).clamp(-1.0, 1.0);
                let (gl, gr) = crate::mixer::centered_pan_gains(mod_pan, current.pan_law());
                armed_master_pan_l.set_target(gl);
                armed_master_pan_r.set_target(gr);
                *armed_master_pan_armed = true;
                *mod_master_pan_active = true;
            } else if *mod_master_pan_active {
                armed_master_pan_l.set_target(*armed_master_pan_left);
                armed_master_pan_r.set_target(*armed_master_pan_right);
                *mod_master_pan_active = false;
            }

            if *armed_master_pan_armed {
                pan_bus_smoothed(block, &mut *armed_master_pan_l, &mut *armed_master_pan_r);
                *master_pan_automation_frames =
                    master_pan_automation_frames.wrapping_add(frames as u64);
            } else {
                let (master_pan_left, master_pan_right) =
                    (*armed_master_pan_left, *armed_master_pan_right);
                if master_pan_left != 1.0 || master_pan_right != 1.0 {
                    pan_bus(block, master_pan_left, master_pan_right);
                }
            }

            let master_gain = *armed_master_gain;
            if master_gain != 1.0 {
                scale_bus(block, master_gain);
            }

            let (master_left, master_right) = block.stereo_mut();
            params.apply_master(master_left, master_right);

            if let Some((static_db, static_gain)) = master_vol_mod {
                let mod_db =
                    (static_db + master_vol_offset).clamp(-96.0, yeban_model::NOMINAL_GAIN_MAX_DB);
                let ratio = if static_gain > 1e-6 {
                    crate::synth::track_gain(mod_db) / static_gain
                } else {
                    1.0
                };
                mod_master_gain.set_target(ratio);
                *mod_master_gain_active = true;
                for frame in 0..frames {
                    let g = mod_master_gain.process();
                    master_left[frame] *= g;
                    master_right[frame] *= g;
                }
            } else if *mod_master_gain_active {
                mod_master_gain.set_target(1.0);
                for frame in 0..frames {
                    let g = mod_master_gain.process();
                    master_left[frame] *= g;
                    master_right[frame] *= g;
                }
                if mod_master_gain.is_settled() {
                    *mod_master_gain_active = false;
                }
            }

            // Mix metronome click post-master fader/FX so click stays audible and clean
            // even when master gain is lowered or master processing is heavy (P0-5).
            if *armed_metronome_enabled && let Some(plan) = current.metronome() {
                render_metronome_quantum(metronome, plan, transport, block, frames);
            }

            if running {
                let tempo_points = current_snapshot
                    .and_then(|current| current.tempo_points())
                    .unwrap_or(&[]);
                transport.advance_frames_with_tempo(frames as u64, tempo_points);
                synth.advance(frames);
            }

            if let Some(launch) = pending_launch
                && (running || launch.start_transport)
                && launch.advance(frames as u64)
            {
                transport.retune(launch.tempo_bpm);
                if launch.start_transport && !transport.is_playing() {
                    transport.apply(crate::ring::TransportCommand::Play);
                }
                if let Some(scene_id) = launch.scene_id
                    && let Some(current) = snapshot.begin_block()
                    && let Some(slots) = current.scene_slots(&scene_id)
                {
                    *active_scene_id = Some(scene_id);
                    *scene_slots_applied = slots.len() as u64;
                }
                *pending_launch = None;
                *scene_launches_applied = scene_launches_applied.saturating_add(1);
            }

            if let Some(handoff) = *pending_handoff
                && transport.position_ticks() >= handoff.at_tick
            {
                arm_or_apply_handoff(
                    transport,
                    pending_handoff,
                    active_scene_id,
                    handoffs_applied,
                    handoff.at_tick,
                );
            }

            let before = limiter.reduction_count();
            {
                let limiter_frames = frames.min(block.capacity());
                let (left, right) = block.stereo_mut();
                saturate_bus_to_finite(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                if *limiter_was_enabled {
                    limiter
                        .process_stereo(&mut left[..limiter_frames], &mut right[..limiter_frames]);
                }
            }
            let reduced = limiter.reduction_count().saturating_sub(before);
            if reduced > 0 {
                *limiter_gain_reductions = limiter_gain_reductions.wrapping_add(reduced);
            }
            let reduction = 1.0 - limiter.gain();
            if reduction > *limiter_max_reduction {
                *limiter_max_reduction = reduction;
            }
            *limiter_current_reduction = reduction;

            let mut have_input_buf = false;
            if !*monitor_bypass && let Some(receiver) = input_monitor_receiver.as_mut() {
                let (mon_enabled, mon_armed, mon_gain, mon_lost) = input_monitor.snapshot();
                let (_, _, _, talkback_active, _, _) = monitor.snapshot_cue();
                let want_main = mon_enabled && mon_armed && !mon_lost;
                let want_cue_tb = talkback_active && !mon_lost;
                let n = frames.min(block.capacity()).min(tb_l.len()).min(tb_r.len());
                if want_main || want_cue_tb {
                    let smoother = monitor_smoothers.input_gain_smoother(mon_gain);
                    let _ = drain_input_monitor_smoothed_chunk(
                        receiver,
                        &mut tb_l[..n],
                        &mut tb_r[..n],
                        n,
                        smoother,
                        is_last_chunk,
                    );
                    have_input_buf = true;
                    if want_main {
                        let (left, right) = block.stereo_mut();
                        for i in 0..n {
                            left[i] += tb_l[i];
                            right[i] += tb_r[i];
                        }
                    }
                } else {
                    let _ = discard_input_monitor(receiver);
                }
            }
            let mut master_written = false;
            if produced < scratch_meters.len() {
                let mb_gr = track_multiband_gr_db(
                    &armed_multibands[..*armed_multiband_slots],
                    multiband_pool,
                    master,
                );
                scratch_meters[produced] = bank
                    .measure_master_bus_stereo(master, quantum, block.left(), block.right())
                    .with_multiband_gr_db(mb_gr);
                produced += 1;
                master_written = true;
            } else {
                *meter_capacity_drops = meter_capacity_drops.wrapping_add(1);
                rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
            }
            (have_input_buf, master_written)
        } else {
            let running = transport.is_playing();
            for &event in &scratch_events[post_seek_start..drained] {
                if let EngineEvent::NoteOn {
                    track,
                    pitch,
                    velocity,
                } = event
                    && synth.note_on_with_sources(track, pitch, velocity, None, None, running)
                {
                    *note_steals = note_steals.wrapping_add(1);
                }
                if let EngineEvent::NoteOff { track, pitch } = event
                    && !synth.note_off_with_sources(track, pitch, None, running)
                {
                    *orphan_note_offs = orphan_note_offs.wrapping_add(1);
                }
            }
            block.silence();
            block.set_frames(frames);
            let mut have_input_buf = false;
            if !*monitor_bypass && let Some(receiver) = input_monitor_receiver.as_mut() {
                let (mon_enabled, mon_armed, mon_gain, mon_lost) = input_monitor.snapshot();
                let (_, _, _, talkback_active, _, _) = monitor.snapshot_cue();
                let want_main = mon_enabled && mon_armed && !mon_lost;
                let want_cue_tb = talkback_active && !mon_lost;
                let n = frames.min(block.capacity()).min(tb_l.len()).min(tb_r.len());
                if want_main || want_cue_tb {
                    let smoother = monitor_smoothers.input_gain_smoother(mon_gain);
                    let _ = drain_input_monitor_smoothed_chunk(
                        receiver,
                        &mut tb_l[..n],
                        &mut tb_r[..n],
                        n,
                        smoother,
                        is_last_chunk,
                    );
                    have_input_buf = true;
                    if want_main {
                        let (left, right) = block.stereo_mut();
                        for i in 0..n {
                            left[i] += tb_l[i];
                            right[i] += tb_r[i];
                        }
                    }
                } else {
                    let _ = discard_input_monitor(receiver);
                }
            }
            rt_probe::note_suppressed(RtDiagEvent::NoSnapshot);
            (have_input_buf, false)
        };
        snapshot.end_block();

        if produced > 0 {
            if master_written && produced > 1 {
                scratch_meters.swap(0, produced - 1);
            }
            let published = meters.publish(&scratch_meters[..produced]);
            *meter_frames = meter_frames.wrapping_add(published as u64);
            *meter_bulk_publishes = meter_bulk_publishes.wrapping_add(1);
        }

        transport.publish(transport_mirror.as_ref());
        transport_mirror.store_clip_launch_active(*clip_launch_active && *clip_launch_started);
        have_input_buf
    }
}
