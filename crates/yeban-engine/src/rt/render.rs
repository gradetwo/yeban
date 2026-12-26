//! 实时渲染分支：轨道音源、泳道分组、插入链、发送与总线汇流。

use yeban_model::EntityId;

use crate::block::{AudioBlock, DEFAULT_BLOCK_FRAMES};
use crate::cc_state::TrackControlChangeBank;
use crate::mixer::PanLaw;
use crate::routing::RoutingPlan;
use crate::rt_probe::{self, RtDiagEvent};
use crate::snapshot::EngineSnapshot;
use crate::synth::{NoteSchedule, SynthEngine};

use super::bus_mix::{
    SendTable, add_route_scaled, render_panned_into, render_panned_into_smoothed,
    render_panned_pair_into, render_panned_pair_into_smoothed, route_panned, sum_into_bus,
    sum_into_bus_smoothed, sum_pair_into_bus, sum_pair_into_bus_smoothed, sum_stereo_into_bus,
};
use super::inserts::{process_insert_chain, process_lane_insert_chain};
use super::{
    BranchShare, edges_share_one_shift, has_armed_insert_devices, is_strip_only_insert, send_armed,
    track_multiband_gr_db, track_slot_range,
};

/// ⭐ **SFZ 掐尾组是否被 lane 分组拆开**（期 5）：与离线
pub(super) fn lane_choke_split(
    prepared: &crate::sfz_instrument::PreparedSfz,
    groups: &[crate::snapshot::LaneGroupParams],
) -> bool {
    let mut assign = [usize::MAX; 128];
    for (index, group) in groups.iter().enumerate() {
        for &key in group.keys() {
            let slot = &mut assign[usize::from(key)];
            if *slot == usize::MAX {
                *slot = index;
            }
        }
    }
    let assignment_set = |mask: [u64; 2]| -> u32 {
        let mut set = 0u32;
        for (word, bits_word) in mask.iter().enumerate() {
            let mut bits = *bits_word;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                let key = word * 64 + bit;
                let partition = assign[key];
                set |= if partition == usize::MAX {
                    1u32 << 31
                } else {
                    1u32 << partition
                };
                bits &= bits - 1;
            }
        }
        set
    };
    let mut has_any_off_by = false;
    for region in prepared.regions() {
        if region.off_by() != 0 {
            has_any_off_by = true;
        }
    }
    if !has_any_off_by {
        return false;
    }
    for trigger in prepared.regions() {
        let group = trigger.group();
        if group == 0 {
            continue;
        }
        let trigger_set = assignment_set(trigger.key_mask());
        if trigger_set == 0 {
            continue;
        }
        let victim_mask = prepared.choke_victim_key_mask(group);
        let victim_set = assignment_set(victim_mask);
        if victim_set != 0 && (trigger_set | victim_set).count_ones() > 1 {
            return true;
        }
    }
    false
}

/// ⭐ **lane 化轨的声源段**（逐件处理，期 5）：把一条 lane 化轨渲染进
#[allow(clippy::too_many_arguments)]
fn render_lane_track_source(
    share: &mut BranchShare<'_>,
    synth: &mut SynthEngine,
    current: &EngineSnapshot,
    routing: &RoutingPlan,
    track: EntityId,
    frames: usize,
    block_start_frame: u64,
    cc: Option<&dyn Fn(u8) -> u8>,
    insert_current_db: &mut f32,
    insert_detector_db: &mut f32,
    insert_current_seen: &mut bool,
) {
    let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
    let groups: &[crate::snapshot::LaneGroupParams] = current.lane_groups(&track).unwrap_or(&[]);
    let parts: &[NoteSchedule] = current.lane_schedules(&track).unwrap_or(&[]);

    for (index, group) in groups.iter().enumerate() {
        let &first_key = some_or_continue!(group.keys().first());
        let tap = some_or_continue!(routing.lane_key_tap_slot(&track, index));
        if tap >= share.lane_key_taps_l.len() {
            continue;
        }
        let part = parts.get(index);
        let (left, right) = (
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        synth.render_group_stereo_with_cc(track, first_key, part, prepared_sfz, left, right, cc);
        share.lane_key_taps_l[tap][..frames].copy_from_slice(&share.lane_scratch[..frames]);
        share.lane_key_taps_r[tap][..frames].copy_from_slice(&share.lane_scratch_r[..frames]);
        share.lane_key_tap_filled[tap] = true;
    }

    share.track_scratch[..frames].fill(0.0);
    share.track_scratch_r[..frames].fill(0.0);
    for (index, group) in groups.iter().enumerate() {
        let &first_key = some_or_continue!(group.keys().first());
        let part = parts.get(index);
        let from_tap = routing.lane_key_tap_slot(&track, index).filter(|tap| {
            *tap < share.lane_key_tap_filled.len() && share.lane_key_tap_filled[*tap]
        });
        if let Some(tap) = from_tap {
            share.lane_scratch[..frames].copy_from_slice(&share.lane_key_taps_l[tap][..frames]);
            share.lane_scratch_r[..frames].copy_from_slice(&share.lane_key_taps_r[tap][..frames]);
        } else {
            let (left, right) = (
                &mut share.lane_scratch[..frames],
                &mut share.lane_scratch_r[..frames],
            );
            synth.render_group_stereo_with_cc(
                track,
                first_key,
                part,
                prepared_sfz,
                left,
                right,
                cc,
            );
        }
        let has_notes = part.is_some_and(|schedule| !schedule.is_empty());
        if has_notes {
            let slot = share.armed_lane_strips[..*share.armed_lane_slots]
                .iter()
                .position(|(id, key, _)| *id == track && *key == first_key);
            if let Some(slot) = slot {
                let key = routing.lane_key_route_for(&track, index).and_then(|route| {
                    routing
                        .lane_key_tap_slot(&track, route.source_group())
                        .map(|tap| (tap, route.key_gain()))
                });
                if process_lane_insert_chain(
                    share,
                    slot,
                    frames,
                    insert_current_db,
                    insert_detector_db,
                    key,
                ) {
                    *insert_current_seen = true;
                }
            }
        }
        share.lane_pdc.apply_pair(
            track,
            Some(first_key),
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        if let Some(pan) = group.pan() {
            let (gain_l, gain_r) = crate::mixer::centered_pan_gains(pan, PanLaw::default());
            if (gain_l, gain_r) != (1.0, 1.0) {
                for frame in 0..frames {
                    share.lane_scratch[frame] *= gain_l;
                    share.lane_scratch_r[frame] *= gain_r;
                }
            }
        }
        if let Some(gain) = group.gain()
            && gain != 1.0
        {
            for frame in 0..frames {
                share.lane_scratch[frame] *= gain;
                share.lane_scratch_r[frame] *= gain;
            }
        }
        for route in routing.routes(&track) {
            if let Some(lane_key) = route.source_lane()
                && group.keys().contains(&lane_key)
                && let Some(bus_slot) = routing.slot_of(&route.destination())
            {
                let (bus_l, bus_r) = share.routing_buses[bus_slot].stereo_mut();
                add_route_scaled(
                    &mut bus_l[..frames],
                    &mut bus_r[..frames],
                    &share.lane_scratch[..frames],
                    &share.lane_scratch_r[..frames],
                    route.gain(),
                );
            }
        }
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }

    if let Some(remainder) = parts.get(groups.len()) {
        let (left, right) = (
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        synth.render_track_stereo_with_cc(track, Some(remainder), prepared_sfz, left, right, cc);
        share.lane_pdc.apply_pair(
            track,
            None,
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }

    if let Some(clips) = current.audio_clip_schedule(&track) {
        share.lane_scratch[..frames].fill(0.0);
        share.lane_scratch_r[..frames].fill(0.0);
        crate::audio_clip::mix_into(
            clips,
            block_start_frame,
            &mut share.lane_scratch[..frames],
            &mut share.lane_scratch_r[..frames],
        );
        for frame in 0..frames {
            share.track_scratch[frame] += share.lane_scratch[frame];
            share.track_scratch_r[frame] += share.lane_scratch_r[frame];
        }
    }
}

/// ⭐ **游标对齐用的调度视图**（期 5）：lane 轨的**轨游标**对齐到**余量
pub(super) fn cursor_schedules(
    snapshot: &EngineSnapshot,
    master: EntityId,
) -> impl Iterator<Item = (&EntityId, &NoteSchedule)> + '_ {
    snapshot
        .schedules()
        .iter()
        .filter(move |(id, _)| **id != master)
        .map(|(id, schedule)| (id, snapshot.lane_remainder_schedule(id).unwrap_or(schedule)))
}

/// **渲染一条分支**的逐轨材料到 `out`（逐轨合成 → 电平 → PDC → 声相 → 汇入母线）。
#[allow(clippy::too_many_arguments)]
pub(super) fn render_branch(
    share: &mut BranchShare<'_>,
    synth: &mut SynthEngine,
    out: &mut AudioBlock<DEFAULT_BLOCK_FRAMES>,
    current: &EngineSnapshot,
    frames: usize,
    running: bool,
    quantum: u64,
    block_start_frame: u64,
    process_master_chain: bool,
    process_sends: bool,
) -> usize {
    let master = current.master();
    let mut produced = 0usize;
    out.silence();
    out.set_frames(frames);
    share.bank.begin_quantum();
    {
        let send_slots = *share.armed_send_slots;
        share.armed_send_replay[..send_slots].copy_from_slice(&share.armed_send_gain[..send_slots]);
        share.send_advanced[..send_slots].fill(false);
    }
    let routing = current.routing();
    let key_tap_len = routing.len().min(share.key_tap_filled.len());
    if key_tap_len > 0 {
        share.key_tap_filled[..key_tap_len].fill(false);
    }
    let lane_tap_len = routing
        .lane_key_tap_slots()
        .min(share.lane_key_tap_filled.len());
    if lane_tap_len > 0 {
        share.lane_key_tap_filled[..lane_tap_len].fill(false);
    }
    let buses_needed = routing.uses_buses();
    if buses_needed {
        for bus in share.routing_buses[..routing.len()].iter_mut() {
            bus.silence();
            bus.set_frames(frames);
        }
        for stash in share.node_stash[..routing.len()].iter_mut() {
            stash.silence();
            stash.set_frames(frames);
        }
    }

    let metered_tracks = current.tracks().keys().filter(|id| **id != master).count();
    let track_budget = share.scratch_meters.len().saturating_sub(1);
    if metered_tracks > track_budget {
        *share.meter_capacity_drops = share
            .meter_capacity_drops
            .wrapping_add((metered_tracks - track_budget) as u64);
        rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
    }
    let mut insert_current_db = 0.0f32;
    let mut insert_detector_db = f32::NEG_INFINITY;
    let mut insert_current_seen = false;
    let cc_bank: &TrackControlChangeBank = share.control_change;

    // ⭐ 多核并行子图调度：当存在 ≥ 2 条可并行独立轨道且工作池已启用时，
    // 在零分配预分配槽上并行渲染各轨合成器/SFZ/鼓机/音频片段，随后按确定性轨序汇入总线与主输出。
    let mut parallel_job_ids = [EntityId::default(); crate::synth::MAX_PARALLEL_TRACK_JOBS];
    let mut parallel_job_count = 0usize;
    if running && share.rt_pool.worker_count() > 0 && current.tracks().len() > 2 {
        let mut jobs = [crate::synth::ParallelTrackJob {
            track: EntityId::default(),
            schedule: None,
            sfz: None,
            clips: None,
            block_start_frame,
            stereo_track: false,
            clip_stereo: false,
        }; crate::synth::MAX_PARALLEL_TRACK_JOBS];
        for id in current.tracks().keys() {
            if *id == master || parallel_job_count >= crate::synth::MAX_PARALLEL_TRACK_JOBS {
                continue;
            }
            let track = *id;
            if current.frozen_audio(&track).is_some()
                || current.external_instrument_for(&track).is_some()
                || (!share.lane_active_tracks.is_empty()
                    && share.lane_active_tracks.contains(&track))
            {
                continue;
            }
            let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
            let stereo_track = prepared_sfz.is_some_and(|plan| {
                plan.regions_with_pan() > 0
                    || plan.regions_with_cc_pan() > 0
                    || plan.has_multichannel_samples()
            });
            let clips = current.audio_clip_schedule(&track);
            let clip_stereo = clips.is_some_and(|schedule| schedule.has_stereo_pcm());
            jobs[parallel_job_count] = crate::synth::ParallelTrackJob {
                track,
                schedule: current.schedule(&track),
                sfz: prepared_sfz,
                clips,
                block_start_frame,
                stereo_track,
                clip_stereo,
            };
            parallel_job_ids[parallel_job_count] = track;
            parallel_job_count += 1;
        }
        if parallel_job_count >= 2 {
            synth.render_tracks_parallel(
                &jobs[..parallel_job_count],
                share.parallel_scratch_l,
                share.parallel_scratch_r,
                frames,
                Some(cc_bank),
                share.rt_pool,
            );
        } else {
            parallel_job_count = 0;
        }
    }
    let mut parallel_cursor = 0usize;

    let mut track_ordinal = 0usize;
    for id in current.tracks().keys() {
        if *id == master {
            continue;
        }
        let current_ordinal = track_ordinal;
        track_ordinal += 1;
        let track = *id;
        let routing_slot = routing.slot_of(&track);
        let has_incoming = routing_slot.is_some_and(|s| routing.has_incoming_at(s));
        let frozen_bake = current.frozen_audio(&track);
        let frozen = frozen_bake.is_some();
        let process_bus_inserts =
            !frozen && buses_needed && has_incoming && has_armed_insert_devices(share, &track);
        let defer_own_to_forward = buses_needed && has_incoming && !process_bus_inserts;
        let metered_at_forward =
            defer_own_to_forward && routing_slot.is_some_and(|s| !routing.routes_at(s).is_empty());
        let prepared_sfz = current.sfz_plan(&track).map(|plan| plan.prepared());
        let stereo_track = running
            && prepared_sfz.is_some_and(|plan| {
                plan.regions_with_pan() > 0
                    || plan.regions_with_cc_pan() > 0
                    || plan.has_multichannel_samples()
            });
        let lane_active = running
            && (!share.lane_active_tracks.is_empty() && share.lane_active_tracks.contains(&track));
        let clip_stereo = running
            && current
                .audio_clip_schedule(&track)
                .is_some_and(|schedule| schedule.has_stereo_pcm());
        let external_instrument = current.external_instrument_for(&track);
        let pair_track =
            stereo_track || lane_active || clip_stereo || frozen || external_instrument.is_some();
        let track_params = current.tracks().get(&track);
        let track_audible = match share.solo_mode {
            crate::mixer::SoloMode::Sip => current.is_track_audible(&track),
            crate::mixer::SoloMode::Pfl | crate::mixer::SoloMode::Afl => {
                track_params.is_some_and(|p| !p.is_muted())
            }
        };
        let track_is_solo_tap = share.solo_mode != crate::mixer::SoloMode::Sip
            && track_params.is_some_and(|p| p.is_soloed() && !p.is_muted());

        if let Some(bake) = frozen_bake {
            if running && track_audible {
                let (left, right) = bake.slice(block_start_frame, frames);
                share.track_scratch[..left.len()].copy_from_slice(left);
                share.track_scratch[left.len()..frames].fill(0.0);
                share.track_scratch_r[..right.len()].copy_from_slice(right);
                share.track_scratch_r[right.len()..frames].fill(0.0);
            } else {
                share.track_scratch[..frames].fill(0.0);
                share.track_scratch_r[..frames].fill(0.0);
            }
        } else if let Some(ext_inst) = external_instrument {
            share.track_scratch[..frames].fill(0.0);
            share.track_scratch_r[..frames].fill(0.0);
            if running && track_audible {
                const MAX_EXT_MIDI_EVENTS: usize = 256;
                let mut midi_events = [crate::external::ExternalMidiEvent {
                    sample_offset: 0,
                    channel: 0,
                    pitch: 0,
                    velocity: 0.0,
                    kind: crate::external::ExternalMidiKind::NoteOn,
                }; MAX_EXT_MIDI_EVENTS];
                let mut midi_count = 0usize;
                if !current.macro_midi_cc().is_empty() {
                    for (&(_, controller), &val) in
                        current.macro_midi_cc().range((track, 0u8)..=(track, 127u8))
                    {
                        if midi_count >= MAX_EXT_MIDI_EVENTS {
                            break;
                        }
                        midi_events[midi_count] = crate::external::ExternalMidiEvent {
                            sample_offset: 0,
                            channel: 0,
                            pitch: controller,
                            velocity: val.clamp(0.0, 1.0),
                            kind: crate::external::ExternalMidiKind::ControlChange,
                        };
                        midi_count += 1;
                    }
                }
                let block_end_frame = block_start_frame.saturating_add(frames as u64);
                if let Some(schedule) = current.schedule(&track) {
                    let notes = schedule.notes();
                    let start_idx = schedule.first_sounding_index(block_start_frame);
                    for note in &notes[start_idx..] {
                        if note.start_sample() >= block_end_frame {
                            break;
                        }
                        if note.start_sample() >= block_start_frame
                            && midi_count < MAX_EXT_MIDI_EVENTS
                        {
                            midi_events[midi_count] = crate::external::ExternalMidiEvent {
                                sample_offset: (note.start_sample() - block_start_frame) as u32,
                                channel: 0,
                                pitch: note.pitch(),
                                velocity: f32::from(note.velocity()) / 127.0,
                                kind: crate::external::ExternalMidiKind::NoteOn,
                            };
                            midi_count += 1;
                        }
                        if note.end_sample() >= block_start_frame
                            && note.end_sample() < block_end_frame
                            && midi_count < MAX_EXT_MIDI_EVENTS
                        {
                            midi_events[midi_count] = crate::external::ExternalMidiEvent {
                                sample_offset: (note.end_sample() - block_start_frame) as u32,
                                channel: 0,
                                pitch: note.pitch(),
                                velocity: 0.0,
                                kind: crate::external::ExternalMidiKind::NoteOff,
                            };
                            midi_count += 1;
                        }
                    }
                }
                ext_inst.process(
                    frames,
                    &midi_events[..midi_count],
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
        } else if lane_active {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            render_lane_track_source(
                share,
                synth,
                current,
                routing,
                track,
                frames,
                block_start_frame,
                track_cc,
                &mut insert_current_db,
                &mut insert_detector_db,
                &mut insert_current_seen,
            );
        } else if parallel_cursor < parallel_job_count && parallel_job_ids[parallel_cursor] == track
        {
            let job_idx = parallel_cursor;
            parallel_cursor += 1;
            share.track_scratch[..frames]
                .copy_from_slice(&share.parallel_scratch_l[job_idx][..frames]);
            if pair_track {
                share.track_scratch_r[..frames]
                    .copy_from_slice(&share.parallel_scratch_r[job_idx][..frames]);
            }
            if stereo_track {
                *share.stereo_track_frames = share.stereo_track_frames.wrapping_add(frames as u64);
            }
        } else if running && stereo_track {
            let (left, right) = (
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_track_stereo_with_cc(
                track,
                current.schedule(&track),
                prepared_sfz,
                left,
                right,
                track_cc,
            );
            if let Some(clips) = current.audio_clip_schedule(&track) {
                crate::audio_clip::mix_into(
                    clips,
                    block_start_frame,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
            *share.stereo_track_frames = share.stereo_track_frames.wrapping_add(frames as u64);
        } else if running {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_track_with_cc(
                track,
                current.schedule(&track),
                prepared_sfz,
                &mut share.track_scratch[..frames],
                track_cc,
            );
            if let Some(clips) = current.audio_clip_schedule(&track) {
                if clip_stereo {
                    share.track_scratch_r[..frames].copy_from_slice(&share.track_scratch[..frames]);
                }
                crate::audio_clip::mix_into(
                    clips,
                    block_start_frame,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            }
        } else if synth.has_active_live_voices(track) {
            let track_cc_probe = |controller: u8| cc_bank.value_for(track, controller);
            let track_cc: Option<&dyn Fn(u8) -> u8> = if cc_bank.is_armed_for(track) {
                Some(&track_cc_probe)
            } else {
                None
            };
            synth.render_live_voices_with_sources(
                track,
                current.sfz_plan(&track).map(|plan| plan.prepared()),
                &mut share.track_scratch[..frames],
                track_cc,
            );
        } else {
            share.track_scratch[..frames].fill(0.0);
        }
        if !track_audible {
            share.track_scratch[..frames].fill(0.0);
            if pair_track {
                share.track_scratch_r[..frames].fill(0.0);
            }
        }
        let track_noise_scale = track_params.map_or(0.0, |params| {
            if track_audible {
                crate::synth::track_gain(params.volume_db())
            } else {
                0.0
            }
        });
        if !process_bus_inserts
            && !frozen
            && process_insert_chain(
                share,
                track,
                frames,
                &mut insert_current_db,
                &mut insert_detector_db,
                routing_slot.and_then(|s| routing.key_route_at(s)),
                pair_track,
                track_noise_scale,
            )
        {
            insert_current_seen = true;
        }
        if process_master_chain
            && track_is_solo_tap
            && share.solo_mode == crate::mixer::SoloMode::Pfl
        {
            let inv = if track_noise_scale > 1e-6 {
                1.0 / track_noise_scale
            } else {
                1.0
            };
            for i in 0..frames {
                let l = share.track_scratch[i] * inv;
                let r = if pair_track {
                    share.track_scratch_r[i] * inv
                } else {
                    l
                };
                share.cue_scratch_l[i] += l;
                share.cue_scratch_r[i] += r;
            }
            *share.cue_has_solo_tap = true;
        }
        if pair_track {
            share.params.apply_pair(
                track,
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
        } else {
            share
                .params
                .apply(track, &mut share.track_scratch[..frames]);
        }
        let mod_routes = current.mod_routes();
        let mod_route_limit = mod_routes
            .len()
            .min(super::MAX_MOD_ROUTES)
            .min(share.mod_env_states.len());
        let mut mod_vol_offset = 0.0f32;
        let mut mod_pan_offset = 0.0f32;
        let mut mod_vol_target: Option<(f32, f32)> = None;
        let mut mod_pan_target: Option<f32> = None;
        if mod_route_limit > 0 {
            let time_s = (block_start_frame as f64) / f64::from(current.sample_rate().max(1));
            for (route_idx, route) in mod_routes[..mod_route_limit].iter().enumerate() {
                let val = super::eval_rt_mod_source(
                    route.source,
                    time_s,
                    share.mod_env_states[route_idx],
                );
                match route.target {
                    crate::snapshot::RtModTarget::TrackVolume {
                        track_id,
                        static_db,
                        static_gain,
                    } if track_id == track => {
                        mod_vol_offset += route.depth * val;
                        mod_vol_target = Some((static_db, static_gain));
                    }
                    crate::snapshot::RtModTarget::TrackPan {
                        track_id,
                        static_pan,
                    } if track_id == track => {
                        mod_pan_offset += route.depth * val;
                        mod_pan_target = Some(static_pan);
                    }
                    _ => {}
                }
            }
            if process_master_chain {
                for (route_idx, route) in mod_routes[..mod_route_limit].iter().enumerate() {
                    if let crate::snapshot::RtModSource::EnvFollower {
                        source_track_id,
                        attack_coeff,
                        release_coeff,
                    } = route.source
                        && source_track_id == track
                    {
                        let mut env = share.mod_env_states[route_idx];
                        for i in 0..frames {
                            let s = if pair_track {
                                share.track_scratch[i]
                                    .abs()
                                    .max(share.track_scratch_r[i].abs())
                            } else {
                                share.track_scratch[i].abs()
                            };
                            let c = if s > env { attack_coeff } else { release_coeff };
                            env = c * env + (1.0 - c) * s;
                        }
                        share.mod_env_states[route_idx] = env;
                    }
                }
            }
        }
        if current_ordinal < share.mod_gain_smoothers.len() {
            if let Some((static_db, static_gain)) = mod_vol_target {
                let mod_db =
                    (static_db + mod_vol_offset).clamp(-96.0, yeban_model::NOMINAL_GAIN_MAX_DB);
                let ratio = if static_gain > 1e-6 {
                    crate::synth::track_gain(mod_db) / static_gain
                } else {
                    1.0
                };
                share.mod_gain_smoothers[current_ordinal].set_target(ratio);
                share.mod_gain_active[current_ordinal] = true;
                for i in 0..frames {
                    let g = share.mod_gain_smoothers[current_ordinal].process();
                    share.track_scratch[i] *= g;
                    if pair_track {
                        share.track_scratch_r[i] *= g;
                    }
                }
            } else if share.mod_gain_active[current_ordinal] {
                share.mod_gain_smoothers[current_ordinal].set_target(1.0);
                for i in 0..frames {
                    let g = share.mod_gain_smoothers[current_ordinal].process();
                    share.track_scratch[i] *= g;
                    if pair_track {
                        share.track_scratch_r[i] *= g;
                    }
                }
                if share.mod_gain_smoothers[current_ordinal].is_settled() {
                    share.mod_gain_active[current_ordinal] = false;
                }
            }
        }
        if !process_bus_inserts && let Some(slot) = routing_slot.and_then(|s| routing.key_tap_at(s))
        {
            share.key_taps[slot][..frames].copy_from_slice(&share.track_scratch[..frames]);
            if pair_track {
                share.key_taps_r[slot][..frames].copy_from_slice(&share.track_scratch_r[..frames]);
            } else {
                share.key_taps_r[slot][..frames].fill(0.0);
            }
            share.key_tap_filled[slot] = true;
        }
        if !process_bus_inserts && !metered_at_forward && produced < track_budget {
            let meter_source: &[f32] = if pair_track {
                for index in 0..frames {
                    let left = share.track_scratch[index];
                    let right = share.track_scratch_r[index];
                    share.reverb_scratch[0][index] = if left.abs() >= right.abs() {
                        left
                    } else {
                        right
                    };
                }
                &share.reverb_scratch[0][..frames]
            } else {
                &share.track_scratch[..frames]
            };
            if let Some(frame) = share.bank.measure(track, quantum, meter_source) {
                let mb_gr = track_multiband_gr_db(
                    &share.armed_multibands[..*share.armed_multiband_slots],
                    share.multiband_pool,
                    track,
                );
                share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                produced += 1;
            } else {
                *share.meter_capacity_drops = share.meter_capacity_drops.wrapping_add(1);
                rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
            }
        }
        let routes = routing_slot.map_or(&[][..], |s| routing.routes_at(s));
        let track_edges_uniform = edges_share_one_shift(share.edge_pdc, &track, routes);
        if track_edges_uniform && !defer_own_to_forward && !process_bus_inserts {
            if pair_track {
                share.pdc.apply_pair(
                    &track,
                    &mut share.track_scratch[..frames],
                    &mut share.track_scratch_r[..frames],
                );
            } else {
                share.pdc.apply(&track, &mut share.track_scratch[..frames]);
            }
        }
        if pair_track {
            let _ = share.phase_bank.apply_pair(
                &track,
                &mut share.track_scratch[..frames],
                &mut share.track_scratch_r[..frames],
            );
        } else {
            let _ = share
                .phase_bank
                .apply(&track, &mut share.track_scratch[..frames]);
        }
        let pan_index = if current_ordinal < *share.armed_pan_slots
            && share.pan_gains[current_ordinal].0 == track
        {
            Some(current_ordinal)
        } else {
            share.pan_gains[..*share.armed_pan_slots]
                .iter()
                .position(|(id, _, _)| *id == track)
        };
        if let Some(idx) = pan_index {
            if let Some(static_pan) = mod_pan_target {
                let mod_pan = (static_pan + mod_pan_offset).clamp(-1.0, 1.0);
                let (gl, gr) = crate::mixer::centered_pan_gains(mod_pan, current.pan_law());
                share.armed_pan_l[idx].set_target(gl);
                share.armed_pan_r[idx].set_target(gr);
                share.armed_pan_armed[idx] = true;
                if current_ordinal < share.mod_pan_active.len() {
                    share.mod_pan_active[current_ordinal] = true;
                }
            } else if current_ordinal < share.mod_pan_active.len()
                && share.mod_pan_active[current_ordinal]
            {
                share.armed_pan_l[idx].set_target(share.pan_gains[idx].1);
                share.armed_pan_r[idx].set_target(share.pan_gains[idx].2);
                share.mod_pan_active[current_ordinal] = false;
            }
        }
        if process_master_chain
            && track_is_solo_tap
            && share.solo_mode == crate::mixer::SoloMode::Afl
        {
            let (afl_l, afl_r) = pan_index.map_or((1.0f32, 1.0f32), |idx| {
                if share.armed_pan_armed[idx] {
                    (
                        share.armed_pan_l[idx].value(),
                        share.armed_pan_r[idx].value(),
                    )
                } else {
                    (share.pan_gains[idx].1, share.pan_gains[idx].2)
                }
            });
            for i in 0..frames {
                let l = share.track_scratch[i] * afl_l;
                let r = (if pair_track {
                    share.track_scratch_r[i]
                } else {
                    share.track_scratch[i]
                }) * afl_r;
                share.cue_scratch_l[i] += l;
                share.cue_scratch_r[i] += r;
            }
            *share.cue_has_solo_tap = true;
        }
        let single_unit_to_master = routes.is_empty()
            || (routes.len() == 1
                && routes[0].destination() == master
                && routes[0].gain() == 1.0
                && !(process_sends && send_armed(share, &routes[0])));
        let mut sends = SendTable {
            edges: &share.armed_sends[..*share.armed_send_slots],
            slots: *share.armed_send_slots,
            gains: &mut *share.armed_send_gain,
            armed: share.armed_send_armed,
            replay: &*share.armed_send_replay,
            advanced: &mut *share.send_advanced,
            frames: &mut *share.send_automation_frames,
            enabled: process_sends,
        };

        macro_rules! route_panned_or_per_edge {
            ($frames:expr) => {{
                if track_edges_uniform {
                    route_panned(
                        routes,
                        routing,
                        current,
                        master,
                        &share.reverb_scratch[0][..$frames],
                        &share.reverb_scratch[1][..$frames],
                        out,
                        share.routing_buses,
                        &mut sends,
                    );
                } else {
                    share.track_scratch[..$frames]
                        .copy_from_slice(&share.reverb_scratch[0][..$frames]);
                    share.track_scratch_r[..$frames]
                        .copy_from_slice(&share.reverb_scratch[1][..$frames]);
                    for route in routes {
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            first[0][..$frames].copy_from_slice(&share.track_scratch[..$frames]);
                            second[0][..$frames].copy_from_slice(&share.track_scratch_r[..$frames]);
                        }
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            share.edge_pdc.apply_pair(
                                &track,
                                &route.destination(),
                                &mut first[0][..$frames],
                                &mut second[0][..$frames],
                            );
                        }
                        route_panned(
                            core::slice::from_ref(route),
                            routing,
                            current,
                            master,
                            &share.reverb_scratch[0][..$frames],
                            &share.reverb_scratch[1][..$frames],
                            out,
                            share.routing_buses,
                            &mut sends,
                        );
                    }
                }
            }};
        }
        if defer_own_to_forward {
            if let Some(stash_index) = routing_slot {
                if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
                    let (left_source, right_source) = if pair_track {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                        )
                    } else {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch[..frames],
                        )
                    };
                    let (stash_left, stash_right) = share.node_stash[stash_index].stereo_mut();
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            left_source,
                            right_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            left_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                    *share.pan_automation_frames =
                        share.pan_automation_frames.wrapping_add(frames as u64);
                } else {
                    let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                        (share.pan_gains[index].1, share.pan_gains[index].2)
                    });
                    let (stash_left, stash_right) = share.node_stash[stash_index].stereo_mut();
                    if pair_track {
                        render_panned_pair_into(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut stash_left[..frames],
                            &mut stash_right[..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
            }
        } else if process_bus_inserts {
            if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                }
                *share.pan_automation_frames =
                    share.pan_automation_frames.wrapping_add(frames as u64);
            } else {
                let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                    (share.pan_gains[index].1, share.pan_gains[index].2)
                });
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
            }
            if let Some(bus_index) = routing_slot {
                sum_stereo_into_bus(
                    &mut share.routing_buses[bus_index],
                    &share.reverb_scratch[0][..frames],
                    &share.reverb_scratch[1][..frames],
                    frames,
                );
            }
        } else if let Some(index) = pan_index.filter(|index| share.armed_pan_armed[*index]) {
            if single_unit_to_master {
                if pair_track {
                    sum_pair_into_bus_smoothed(
                        out,
                        &share.track_scratch[..frames],
                        &share.track_scratch_r[..frames],
                        &mut share.armed_pan_l[index],
                        &mut share.armed_pan_r[index],
                    );
                } else {
                    sum_into_bus_smoothed(
                        out,
                        &share.track_scratch[..frames],
                        &mut share.armed_pan_l[index],
                        &mut share.armed_pan_r[index],
                    );
                }
            } else {
                {
                    let (left_source, right_source) = if pair_track {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                        )
                    } else {
                        (
                            &share.track_scratch[..frames],
                            &share.track_scratch[..frames],
                        )
                    };
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            left_source,
                            right_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    } else {
                        render_panned_into_smoothed(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            left_source,
                            &mut share.armed_pan_l[index],
                            &mut share.armed_pan_r[index],
                        );
                    }
                }
                route_panned_or_per_edge!(frames);
            }
            *share.pan_automation_frames = share.pan_automation_frames.wrapping_add(frames as u64);
        } else {
            let (gain_l, gain_r) = pan_index.map_or((1.0f32, 1.0f32), |index| {
                (share.pan_gains[index].1, share.pan_gains[index].2)
            });
            if single_unit_to_master {
                if pair_track {
                    sum_pair_into_bus(
                        out,
                        &share.track_scratch[..frames],
                        &share.track_scratch_r[..frames],
                        gain_l,
                        gain_r,
                    );
                } else {
                    sum_into_bus(out, &share.track_scratch[..frames], gain_l, gain_r);
                }
            } else {
                {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    if pair_track {
                        render_panned_pair_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            &share.track_scratch_r[..frames],
                            gain_l,
                            gain_r,
                        );
                    } else {
                        render_panned_into(
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                            &share.track_scratch[..frames],
                            gain_l,
                            gain_r,
                        );
                    }
                }
                route_panned_or_per_edge!(frames);
            }
        }
    }

    if buses_needed {
        let slots = routing.slots();
        for wave in routing.parallel_waves() {
            // ⭐ 多核并行子图调度（Bus 波次）：当同波次内存在 ≥ 2 条互不依赖的纯汇总总线且工作池已启用时，
            // 跨核并行执行每条总线的输出级（gate/gain/pan）与 node_stash 叠加，结果写入互不重叠的
            // `parallel_scratch_l/r[job_idx]`，随后主线程仍按严格确定性波次顺序执行计量、PDC 与下游路由。
            let mut bus_wave_jobs = [(0usize, crate::snapshot::BusOutputStage::default());
                crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut bus_wave_count = 0usize;
            if share.rt_pool.worker_count() > 0 && wave.len() >= 2 {
                let max_jobs = crate::synth::MAX_PARALLEL_TRACK_JOBS
                    .min(share.parallel_scratch_l.len())
                    .min(share.parallel_scratch_r.len());
                for &index in wave {
                    if bus_wave_count >= max_jobs {
                        break;
                    }
                    let node = &slots[index];
                    if routing.routes_at(index).is_empty() || !routing.has_incoming_at(index) {
                        continue;
                    }
                    let processing_bus = has_armed_insert_devices(share, node)
                        && current.frozen_audio(node).is_none();
                    if !processing_bus {
                        let bus_output =
                            current.bus_output_stage(index).copied().unwrap_or_default();
                        bus_wave_jobs[bus_wave_count] = (index, bus_output);
                        bus_wave_count += 1;
                    }
                }
                if bus_wave_count >= 2 {
                    struct BusSendMutPtr<T>(*mut T);
                    impl<T> BusSendMutPtr<T> {
                        #[inline]
                        fn ptr(&self) -> *mut T {
                            self.0
                        }
                    }
                    // SAFETY: 每个工作线程仅按严格唯一的 `job_idx` 写 `parallel_scratch_l/r[job_idx]`，
                    // 并只读 `routing_buses[index]` 与 `node_stash[index]`；波次屏障返回后才会继续主线程访问。
                    unsafe impl<T: Send> Sync for BusSendMutPtr<T> {}
                    // SAFETY: 每个工作线程仅按严格唯一的 `job_idx` 写 `parallel_scratch_l/r[job_idx]`，
                    // 并只读 `routing_buses[index]` 与 `node_stash[index]`；波次屏障返回后才会继续主线程访问。
                    unsafe impl<T: Send> Send for BusSendMutPtr<T> {}

                    let out_l_ptr = BusSendMutPtr(share.parallel_scratch_l.as_mut_ptr());
                    let out_r_ptr = BusSendMutPtr(share.parallel_scratch_r.as_mut_ptr());
                    let routing_buses: &[AudioBlock<DEFAULT_BLOCK_FRAMES>] = &*share.routing_buses;
                    let node_stash: &[AudioBlock<DEFAULT_BLOCK_FRAMES>] = &*share.node_stash;
                    let jobs_slice = &bus_wave_jobs[..bus_wave_count];

                    share.rt_pool.execute_wave(bus_wave_count, |job_idx| {
                        let (bus_index, bus_output) = jobs_slice[job_idx];
                        let bus_left = routing_buses[bus_index].left();
                        let bus_right = routing_buses[bus_index].right();
                        let stash_left = node_stash[bus_index].left();
                        let stash_right = node_stash[bus_index].right();
                        // SAFETY: `job_idx < bus_wave_count <= parallel_scratch_{l,r}.len()` 且各工作线程 `job_idx` 唯一。
                        let (dst_l, dst_r) = unsafe {
                            (
                                core::slice::from_raw_parts_mut(
                                    out_l_ptr.ptr().add(job_idx).cast::<f32>(),
                                    frames,
                                ),
                                core::slice::from_raw_parts_mut(
                                    out_r_ptr.ptr().add(job_idx).cast::<f32>(),
                                    frames,
                                ),
                            )
                        };
                        if bus_output.is_identity() {
                            dst_l.copy_from_slice(&bus_left[..frames]);
                            dst_r.copy_from_slice(&bus_right[..frames]);
                        } else {
                            let n = frames
                                .min(bus_left.len())
                                .min(bus_right.len())
                                .min(dst_l.len())
                                .min(dst_r.len());
                            let base_gain = bus_output.gate() * bus_output.gain();
                            if base_gain == 0.0 {
                                dst_l[..n].fill(0.0);
                                dst_r[..n].fill(0.0);
                            } else if matches!(bus_output.pan_mode(), yeban_model::PanMode::TruePan)
                                && bus_output.pan() != 0.0
                            {
                                let pan = bus_output.pan();
                                for frame in 0..n {
                                    let (nl, nr) = yeban_dsp::math::apply_true_pan(
                                        bus_left[frame],
                                        bus_right[frame],
                                        pan,
                                    );
                                    dst_l[frame] = nl * base_gain;
                                    dst_r[frame] = nr * base_gain;
                                }
                            } else {
                                let scale_l = base_gain * bus_output.pan_left();
                                let scale_r = base_gain * bus_output.pan_right();
                                if scale_l == 0.0 && scale_r == 0.0 {
                                    dst_l[..n].fill(0.0);
                                    dst_r[..n].fill(0.0);
                                } else {
                                    for frame in 0..n {
                                        dst_l[frame] = bus_left[frame] * scale_l;
                                        dst_r[frame] = bus_right[frame] * scale_r;
                                    }
                                }
                            }
                        }
                        for frame in 0..frames {
                            dst_l[frame] += stash_left[frame];
                            dst_r[frame] += stash_right[frame];
                        }
                    });
                } else {
                    bus_wave_count = 0;
                }
            }
            // ⭐ 多核并行子图调度（processing_bus 插入链波次）：当同波次内存在 ≥ 2 条仅挂载独立 ChannelStrip
            // 的处理总线时，跨核并发执行每条总线的立体声 ChannelStrip，再按严格波次顺序合并统计量。
            let mut proc_bus_jobs =
                [(0usize, 0usize, 0usize); crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut proc_bus_stats = [(0u64, 0u64, 0.0f32, 0.0f32, 0.0f32, false);
                crate::synth::MAX_PARALLEL_TRACK_JOBS];
            let mut proc_bus_count = 0usize;
            if share.rt_pool.worker_count() > 0 && wave.len() >= 2 {
                let max_jobs = crate::synth::MAX_PARALLEL_TRACK_JOBS;
                let strips_len = *share.armed_insert_slots;
                for &index in wave {
                    if proc_bus_count >= max_jobs {
                        break;
                    }
                    let node = &slots[index];
                    if routing.routes_at(index).is_empty()
                        || !routing.has_incoming_at(index)
                        || current.frozen_audio(node).is_some()
                        || routing.key_route_at(index).is_some()
                        || !is_strip_only_insert(share, node)
                    {
                        continue;
                    }
                    let range = track_slot_range(&share.armed_strips[..strips_len], *node);
                    if !range.is_empty() {
                        proc_bus_jobs[proc_bus_count] = (index, range.start, range.end);
                        proc_bus_count += 1;
                    }
                }
                if proc_bus_count >= 2 {
                    struct ProcSendMutPtr<T>(*mut T);
                    impl<T> ProcSendMutPtr<T> {
                        #[inline]
                        fn ptr(&self) -> *mut T {
                            self.0
                        }
                    }
                    // SAFETY: 每个 job 的 `bus_index` 唯一，且 `strip_start..strip_end` 在已按 `EntityId` 排序的
                    // `armed_strips` 中严格互不重叠；`proc_bus_stats[job_idx]` 按唯一 `job_idx` 写入。
                    unsafe impl<T: Send> Sync for ProcSendMutPtr<T> {}
                    // SAFETY: 与上条同理——指针只被持有唯一 `job_idx` 的 job 解引用，
                    // 且各 job 的 `strip_start..strip_end` 严格互不重叠；`T: Send` 保证所指数据可跨线程发送。
                    unsafe impl<T: Send> Send for ProcSendMutPtr<T> {}

                    let buses_ptr = ProcSendMutPtr(share.routing_buses.as_mut_ptr());
                    let strips_ptr = ProcSendMutPtr(share.armed_strips.as_mut_ptr());
                    let stats_ptr = ProcSendMutPtr(proc_bus_stats.as_mut_ptr());
                    let jobs_slice = &proc_bus_jobs[..proc_bus_count];

                    share.rt_pool.execute_wave(proc_bus_count, |job_idx| {
                        let (bus_index, strip_start, strip_end) = jobs_slice[job_idx];
                        // SAFETY: `bus_index` 与 `strip_start..strip_end` 在同波次各 job 间严格互不重叠。
                        let (bus_left, bus_right) =
                            unsafe { (*buses_ptr.ptr().add(bus_index)).stereo_mut() };
                        let mut reduced = 0u64;
                        let mut processed = 0u64;
                        let mut max_red = 0.0f32;
                        let mut cur_db = 0.0f32;
                        let mut det_db = f32::NEG_INFINITY;
                        let mut seen = false;
                        for s_idx in strip_start..strip_end {
                            // SAFETY: `s_idx` 属于当前 job 独占区间。
                            let slot = unsafe { &mut *strips_ptr.ptr().add(s_idx) };
                            if let (_, Some(strip)) = slot {
                                let before_red = strip.gain_reduction_count();
                                let before_fr = strip.processed_frames();
                                strip.process_stereo(
                                    &mut bus_left[..frames],
                                    &mut bus_right[..frames],
                                );
                                reduced = reduced.wrapping_add(
                                    strip.gain_reduction_count().saturating_sub(before_red),
                                );
                                processed = processed.wrapping_add(
                                    strip.processed_frames().saturating_sub(before_fr),
                                );
                                max_red = max_red.max(strip.max_gain_reduction_db());
                                cur_db = cur_db.max(strip.current_gain_reduction_db());
                                det_db = det_db.max(strip.detector_level_db());
                                seen = true;
                            }
                        }
                        // SAFETY: `job_idx < proc_bus_count` 且各工作线程唯一。
                        unsafe {
                            *stats_ptr.ptr().add(job_idx) =
                                (reduced, processed, max_red, cur_db, det_db, seen);
                        }
                    });
                } else {
                    proc_bus_count = 0;
                }
            }
            let mut proc_bus_cursor = 0usize;
            let mut bus_wave_cursor = 0usize;

            for &index in wave {
                let node = &slots[index];
                let routes = routing.routes_at(index);
                if routes.is_empty() {
                    continue;
                }
                if !routing.has_incoming_at(index) {
                    continue;
                }
                let processing_bus =
                    has_armed_insert_devices(share, node) && current.frozen_audio(node).is_none();
                if processing_bus {
                    let precomputed_proc_bus = proc_bus_cursor < proc_bus_count
                        && proc_bus_jobs[proc_bus_cursor].0 == index;
                    if precomputed_proc_bus {
                        let (reduced, processed, max_red, cur_db, det_db, seen) =
                            proc_bus_stats[proc_bus_cursor];
                        proc_bus_cursor += 1;
                        *share.insert_gain_reductions =
                            share.insert_gain_reductions.wrapping_add(reduced);
                        *share.insert_strip_frames =
                            share.insert_strip_frames.wrapping_add(processed);
                        if max_red > *share.insert_max_reduction_db {
                            *share.insert_max_reduction_db = max_red;
                        }
                        if cur_db > insert_current_db {
                            insert_current_db = cur_db;
                        }
                        if det_db > insert_detector_db {
                            insert_detector_db = det_db;
                        }
                        if seen {
                            insert_current_seen = true;
                        }
                        *share.bus_insert_frames =
                            share.bus_insert_frames.wrapping_add(frames as u64);
                        let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                        share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
                        share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
                    } else {
                        {
                            let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                            share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
                            share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
                        }
                        if process_insert_chain(
                            share,
                            *node,
                            frames,
                            &mut insert_current_db,
                            &mut insert_detector_db,
                            routing.key_route_at(index),
                            true, // ⭐ stage 15：总线插入链走立体声
                            1.0,
                        ) {
                            insert_current_seen = true;
                        }
                        *share.bus_insert_frames =
                            share.bus_insert_frames.wrapping_add(frames as u64);
                        {
                            let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                            bus_left[..frames].copy_from_slice(&share.track_scratch[..frames]);
                            bus_right[..frames].copy_from_slice(&share.track_scratch_r[..frames]);
                        }
                    }
                    if produced < track_budget {
                        for frame in 0..frames {
                            let left = share.track_scratch[frame];
                            let right = share.track_scratch_r[frame];
                            share.reverb_scratch[0][frame] = if left.abs() >= right.abs() {
                                left
                            } else {
                                right
                            };
                        }
                        if let Some(frame) =
                            share
                                .bank
                                .measure(*node, quantum, &share.reverb_scratch[0][..frames])
                        {
                            let mb_gr = track_multiband_gr_db(
                                &share.armed_multibands[..*share.armed_multiband_slots],
                                share.multiband_pool,
                                *node,
                            );
                            share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                            produced += 1;
                        } else {
                            *share.meter_capacity_drops =
                                share.meter_capacity_drops.wrapping_add(1);
                            rt_probe::note_suppressed(RtDiagEvent::MeterCapacityDrop);
                        }
                    }
                }
                let precomputed_bus =
                    bus_wave_cursor < bus_wave_count && bus_wave_jobs[bus_wave_cursor].0 == index;
                if precomputed_bus {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    first[0][..frames]
                        .copy_from_slice(&share.parallel_scratch_l[bus_wave_cursor][..frames]);
                    second[0][..frames]
                        .copy_from_slice(&share.parallel_scratch_r[bus_wave_cursor][..frames]);
                    bus_wave_cursor += 1;
                } else {
                    let bus_output = current.bus_output_stage(index).copied().unwrap_or_default();
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        let (bus_left, bus_right) = share.routing_buses[index].stereo_mut();
                        if bus_output.is_identity() {
                            first[0][..frames].copy_from_slice(bus_left);
                            second[0][..frames].copy_from_slice(bus_right);
                        } else {
                            let frames = frames
                                .min(bus_left.len())
                                .min(bus_right.len())
                                .min(first[0].len())
                                .min(second[0].len());
                            let base_gain = bus_output.gate() * bus_output.gain();
                            if base_gain == 0.0 {
                                first[0][..frames].fill(0.0);
                                second[0][..frames].fill(0.0);
                            } else if matches!(bus_output.pan_mode(), yeban_model::PanMode::TruePan)
                                && bus_output.pan() != 0.0
                            {
                                let pan = bus_output.pan();
                                for frame in 0..frames {
                                    let (nl, nr) = yeban_dsp::math::apply_true_pan(
                                        bus_left[frame],
                                        bus_right[frame],
                                        pan,
                                    );
                                    first[0][frame] = nl * base_gain;
                                    second[0][frame] = nr * base_gain;
                                }
                            } else {
                                let scale_l = base_gain * bus_output.pan_left();
                                let scale_r = base_gain * bus_output.pan_right();
                                if scale_l == 0.0 && scale_r == 0.0 {
                                    first[0][..frames].fill(0.0);
                                    second[0][..frames].fill(0.0);
                                } else {
                                    for frame in 0..frames {
                                        first[0][frame] = bus_left[frame] * scale_l;
                                        second[0][frame] = bus_right[frame] * scale_r;
                                    }
                                }
                            }
                        }
                    }
                    if !processing_bus {
                        let stash_left = share.node_stash[index].left();
                        let stash_right = share.node_stash[index].right();
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        for frame in 0..frames {
                            first[0][frame] += stash_left[frame];
                            second[0][frame] += stash_right[frame];
                        }
                    }
                }
                if !processing_bus && produced < track_budget {
                    let (first, second) = share.reverb_scratch.split_at_mut(1);
                    let frame = share.bank.measure_bus_stereo(
                        *node,
                        quantum,
                        &first[0][..frames],
                        &second[0][..frames],
                    );
                    let mb_gr = track_multiband_gr_db(
                        &share.armed_multibands[..*share.armed_multiband_slots],
                        share.multiband_pool,
                        *node,
                    );
                    share.scratch_meters[produced] = frame.with_multiband_gr_db(mb_gr);
                    produced += 1;
                }
                let uniform_edges = edges_share_one_shift(share.edge_pdc, node, routes);
                if uniform_edges {
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        share.pdc.apply_pair(
                            node,
                            &mut first[0][..frames],
                            &mut second[0][..frames],
                        );
                    }
                    route_panned(
                        routes,
                        routing,
                        current,
                        master,
                        &share.reverb_scratch[0][..frames],
                        &share.reverb_scratch[1][..frames],
                        out,
                        share.routing_buses,
                        &mut SendTable {
                            edges: &share.armed_sends[..*share.armed_send_slots],
                            slots: *share.armed_send_slots,
                            gains: &mut *share.armed_send_gain,
                            armed: share.armed_send_armed,
                            replay: &*share.armed_send_replay,
                            advanced: &mut *share.send_advanced,
                            frames: &mut *share.send_automation_frames,
                            enabled: process_sends,
                        },
                    );
                } else {
                    {
                        let (first, second) = share.reverb_scratch.split_at_mut(1);
                        share.track_scratch[..frames].copy_from_slice(&first[0][..frames]);
                        share.track_scratch_r[..frames].copy_from_slice(&second[0][..frames]);
                    }
                    let mut sends = SendTable {
                        edges: &share.armed_sends[..*share.armed_send_slots],
                        slots: *share.armed_send_slots,
                        gains: &mut *share.armed_send_gain,
                        armed: share.armed_send_armed,
                        replay: &*share.armed_send_replay,
                        advanced: &mut *share.send_advanced,
                        frames: &mut *share.send_automation_frames,
                        enabled: process_sends,
                    };
                    for route in routes {
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            first[0][..frames].copy_from_slice(&share.track_scratch[..frames]);
                            second[0][..frames].copy_from_slice(&share.track_scratch_r[..frames]);
                        }
                        {
                            let (first, second) = share.reverb_scratch.split_at_mut(1);
                            share.edge_pdc.apply_pair(
                                node,
                                &route.destination(),
                                &mut first[0][..frames],
                                &mut second[0][..frames],
                            );
                        }
                        route_panned(
                            core::slice::from_ref(route),
                            routing,
                            current,
                            master,
                            &share.reverb_scratch[0][..frames],
                            &share.reverb_scratch[1][..frames],
                            out,
                            share.routing_buses,
                            &mut sends,
                        );
                    }
                }
            }
        }
    }

    if process_master_chain && has_armed_insert_devices(share, &master) {
        {
            let (bus_left, bus_right) = out.stereo_mut();
            share.track_scratch[..frames].copy_from_slice(&bus_left[..frames]);
            share.track_scratch_r[..frames].copy_from_slice(&bus_right[..frames]);
        }
        if process_insert_chain(
            share,
            master,
            frames,
            &mut insert_current_db,
            &mut insert_detector_db,
            routing.master_key_route(),
            true, // ⭐ stage 15：主总线插入链走立体声
            1.0,
        ) {
            insert_current_seen = true;
        }
        {
            let (bus_left, bus_right) = out.stereo_mut();
            bus_left[..frames].copy_from_slice(&share.track_scratch[..frames]);
            bus_right[..frames].copy_from_slice(&share.track_scratch_r[..frames]);
        }
        *share.master_insert_frames = share.master_insert_frames.wrapping_add(frames as u64);
    }

    if insert_current_seen {
        *share.insert_current_reduction_db = insert_current_db;
        *share.insert_detector_level_db = Some(insert_detector_db);
    }
    produced
}
