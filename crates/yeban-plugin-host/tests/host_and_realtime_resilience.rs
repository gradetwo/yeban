//! End-to-end resilience & boundary tests for `yeban-plugin-host`:
//! - `StubInstrument` & `StubEffect` lifecycle, MIDI/audio rendering, parameter & state round-trips
//! - `PluginState` binary container encoding/decoding corruption & overflow resilience
//! - `SharedRealtime` shared-memory ring creation, open, bounds, fault signaling, and cleanup
//! - `Host::load` / `Host::load_effect` / `Vst3Module::open` resilience on missing or malformed inputs

use yeban_plugin_host::realtime::{MAX_FRAMES, SharedRealtime};
use yeban_plugin_host::stub::STUB_GAIN_PARAM_ID;
use yeban_plugin_host::{
    Host, MidiEvent, MidiEventKind, PluginInstance, PluginState, RealtimeFault, STUB_GAIN_ID,
    STUB_SINE_ID, StubEffect, StubInstrument, Vst3Module,
};

#[test]
fn stub_instrument_lifecycle_midi_params_and_state_roundtrip() {
    let mut inst = Host::load(STUB_SINE_ID, None).expect("load stub:sine");
    assert_eq!(inst.name(), STUB_SINE_ID);
    assert!(!inst.is_active());

    // Process before activate must fail cleanly.
    let mut out_l = vec![0.0f32; 64];
    let mut out_r = vec![0.0f32; 64];
    assert!(inst.process(&[], 64, &mut out_l, &mut out_r).is_err());

    // Parameter mutation while deactivated.
    let params = inst.parameters().expect("parameters");
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].id, STUB_GAIN_PARAM_ID);
    assert!(params[0].can_automate());
    inst.set_parameter(STUB_GAIN_PARAM_ID, 0.5)
        .expect("set gain while deactivated");
    let val = inst
        .parameter_value(STUB_GAIN_PARAM_ID)
        .expect("gain value");
    assert!((val - 0.5).abs() < 1e-6);

    // Save state, mutate gain, restore state.
    let saved = inst.save_state().expect("save_state");
    inst.set_parameter(STUB_GAIN_PARAM_ID, 0.25)
        .expect("set gain 0.25");
    inst.restore_state(&saved).expect("restore_state");
    let restored = inst
        .parameter_value(STUB_GAIN_PARAM_ID)
        .expect("restored gain");
    assert!((restored - 0.5).abs() < 1e-6);

    // Activate, render NoteOn -> non-zero finite audio, then NoteOff -> silence.
    inst.activate(48_000.0, 128).expect("activate");
    assert!(inst.is_active());
    assert!(inst.set_parameter(STUB_GAIN_PARAM_ID, 0.9).is_err());

    let note_on = [MidiEvent {
        sample_offset: 0,
        kind: MidiEventKind::NoteOn {
            channel: 0,
            pitch: 69,
            velocity: 1.0,
            note_id: 1,
        },
    }];
    inst.process(&note_on, 64, &mut out_l, &mut out_r)
        .expect("process note_on");
    let peak = out_l
        .iter()
        .chain(out_r.iter())
        .fold(0.0f32, |acc, &s| acc.max(s.abs()));
    assert!(peak > 0.1, "expected audible sine output, got peak={peak}");
    assert!(out_l.iter().all(|s| s.is_finite()));
    assert!(out_r.iter().all(|s| s.is_finite()));

    let note_off = [MidiEvent {
        sample_offset: 0,
        kind: MidiEventKind::NoteOff {
            channel: 0,
            pitch: 69,
            velocity: 0.0,
            note_id: 1,
        },
    }];
    inst.process(&note_off, 64, &mut out_l, &mut out_r)
        .expect("process note_off");
    assert!(out_l.iter().all(|&s| s == 0.0));

    inst.deactivate();
    assert!(!inst.is_active());

    // Injected save_state failure propagates cleanly.
    let mut failing = StubInstrument::new().with_save_state_error("injected failure");
    assert!(failing.save_state().is_err());
}

#[test]
fn stub_effect_gain_latency_and_state_roundtrip() {
    let mut fx = Host::load_effect(STUB_GAIN_ID, None).expect("load stub:gain");
    assert_eq!(fx.name(), STUB_GAIN_ID);

    let in_l = vec![0.4f32; 64];
    let in_r = vec![-0.8f32; 64];
    let mut out_l = vec![0.0f32; 64];
    let mut out_r = vec![0.0f32; 64];

    // Processing before activate returns Err.
    assert!(
        fx.process_audio(&[], &in_l, &in_r, &mut out_l, &mut out_r)
            .is_err()
    );

    fx.set_parameter(STUB_GAIN_PARAM_ID, 0.5)
        .expect("set stub effect gain");
    let saved = fx.save_state().expect("save effect state");

    fx.activate(48_000.0, 64).expect("activate stub effect");
    fx.process_audio(&[], &in_l, &in_r, &mut out_l, &mut out_r)
        .expect("process_audio");
    assert!((out_l[0] - 0.2).abs() < 1e-6);
    assert!((out_r[0] + 0.4).abs() < 1e-6);

    fx.deactivate();
    fx.set_parameter(STUB_GAIN_PARAM_ID, 1.0)
        .expect("reset gain");
    fx.restore_state(&saved).expect("restore effect state");
    assert!((fx.parameter_value(STUB_GAIN_PARAM_ID).unwrap_or(0.0) - 0.5).abs() < 1e-6);

    let custom_latency = StubEffect::with_latency(256);
    assert_eq!(custom_latency.latency_samples(), 256);
}

#[test]
fn plugin_state_container_roundtrip_and_corrupt_payload_rejection() {
    let state = PluginState {
        processor: vec![1, 2, 3, 4, 5],
        controller: vec![9, 8, 7],
    };
    let encoded = state.encode();
    let decoded = PluginState::decode(&encoded).expect("decode valid state");
    assert_eq!(decoded, state);

    // Empty, wrong magic, wrong version, truncated, and overflowing length fields must return Err.
    let bad_payloads: &[&[u8]] = &[
        b"",
        b"YBPGST01",
        b"BADMAGIC\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        // Version 2
        b"YBPGST01\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        // Processor length claims 0xFFFF_FFFF bytes
        b"YBPGST01\x01\x00\x00\x00\xff\xff\xff\xff\x00\x00\x00\x00",
        // Trailing garbage byte
        b"YBPGST01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x99",
    ];
    for (idx, payload) in bad_payloads.iter().enumerate() {
        assert!(
            PluginState::decode(payload).is_err(),
            "corrupt PluginState payload #{idx} should fail cleanly"
        );
    }
}

#[test]
fn shared_realtime_bounds_mapping_and_fault_signaling() {
    // Boundary rejections must not panic or leak mappings.
    assert!(SharedRealtime::create(0, 4).is_err());
    assert!(SharedRealtime::create(64, 0).is_err());
    assert!(SharedRealtime::create(MAX_FRAMES + 1, 2).is_err());

    let ring = SharedRealtime::create(64, 4).expect("create shared realtime ring");
    assert_eq!(ring.frames(), 64);
    assert_eq!(ring.slots(), 4);
    assert!(!ring.running());
    assert!(SharedRealtime::open("nonexistent_yeban_ring_xyz", 64, 4).is_err());
    assert!(!ring.shutdown());
    assert_eq!(ring.fault(), None);

    let peer = SharedRealtime::open(ring.name(), 64, 4).expect("open existing shared ring");
    peer.publish_done(0, 1);
    assert_eq!(ring.done_seq(), 1);

    peer.publish_fault(RealtimeFault::WorkerError);
    assert_eq!(ring.fault(), Some(RealtimeFault::WorkerError));
    assert!(!ring.running());

    let counters = ring.counters();
    assert_eq!(counters.underruns, 0);
    assert_eq!(counters.timeouts, 0);
}

#[test]
fn host_and_vst3_module_reject_missing_and_corrupt_paths_without_panicking() {
    assert!(Host::load("", None).is_err());
    assert!(Host::load("/nonexistent/yeban_missing.vst3", None).is_err());
    assert!(Host::load_effect("/nonexistent/yeban_missing.clap", None).is_err());
    assert!(Host::validate_plugin_path("../../../etc/passwd").is_err());

    let tmp_dir = std::env::temp_dir().join("yeban_plugin_host_resilience_test");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let corrupt_so = tmp_dir.join("not_a_plugin.vst3");
    std::fs::write(&corrupt_so, b"not a valid ELF or VST3 bundle").expect("write corrupt file");
    assert!(Vst3Module::load(corrupt_so.to_str().expect("utf8 path")).is_err());
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[cfg(unix)]
#[test]
fn realtime_host_subprocess_audio_roundtrip_and_crash_isolation() {
    use std::time::Duration;
    use yeban_plugin_host::{DEFAULT_SLOTS, RealtimeBlock, RealtimeHost};

    // Point isolation probe at the freshly compiled yeban-plugin-probe binary.
    // SAFETY: integration test runs in its own test binary and sets an absolute binary path.
    unsafe {
        std::env::set_var(
            "YEBAN_PLUGIN_PROBE_BIN",
            env!("CARGO_BIN_EXE_yeban-plugin-probe"),
        );
    }

    // 1. Healthy out-of-process gain stub: shared-memory audio round-trip succeeds.
    let mut gain_host =
        RealtimeHost::spawn_stub("gain", 64, DEFAULT_SLOTS).expect("spawn isolated gain stub");
    gain_host
        .activate(48_000.0, 64)
        .expect("activate isolated gain stub");
    assert!(gain_host.is_active());

    let in_l = vec![0.5f32; 64];
    let in_r = vec![-0.25f32; 64];
    let mut out_l = vec![0.0f32; 64];
    let mut out_r = vec![0.0f32; 64];

    // First block is transport-latency priming (Underrun), subsequent blocks return Ok.
    let mut got_ok = false;
    for _ in 0..20 {
        match gain_host.process_audio(&in_l, &in_r, &mut out_l, &mut out_r) {
            RealtimeBlock::Ok => {
                assert!((out_l[0] - 0.5).abs() < 1e-5);
                assert!((out_r[0] + 0.25).abs() < 1e-5);
                got_ok = true;
                break;
            }
            RealtimeBlock::Underrun => std::thread::sleep(Duration::from_millis(5)),
            RealtimeBlock::Fault(fault) => panic!("healthy gain stub faulted: {fault:?}"),
        }
    }
    assert!(got_ok, "expected healthy isolated subprocess to return Ok");

    // 2. Crashing out-of-process stub: host survives and surfaces Fault::Crashed.
    let mut crash_host =
        RealtimeHost::spawn_stub("crash", 64, DEFAULT_SLOTS).expect("spawn isolated crash stub");
    let _ = crash_host.activate(48_000.0, 64);
    let mut saw_fault = None;
    for _ in 0..40 {
        match crash_host.process_audio(&in_l, &in_r, &mut out_l, &mut out_r) {
            RealtimeBlock::Fault(fault) => {
                saw_fault = Some(fault);
                break;
            }
            RealtimeBlock::Ok | RealtimeBlock::Underrun => {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    assert!(
        matches!(
            saw_fault,
            Some(RealtimeFault::Crashed | RealtimeFault::WorkerError)
        ),
        "expected isolated crash fault, got {saw_fault:?}"
    );
    assert!(crash_host.fault_report().is_some());
}
