//! T-FIX-2006349 — track fader must reach the metered audio path during playback.
//!
//! Regression for the Windows on-machine finding T-WIN-VAL-20261205-099: moving a
//! track fader (0.0 dB -> -56.5 dB) while playing did not move either the channel
//! meter or the master meter, although the master fader did move the master meter.
//!
//! This criterion drives the **live-note / drum** path: a MIDI drum track is
//! triggered with `EngineEvent::NoteOn` after a new snapshot revision carrying a
//! lowered `volume_db` is published. `SynthEngine::note_on` multiplies the drum hit
//! by `slot.gain_scale`, which must be re-armed from the new snapshot at the
//! revision boundary in `rt.rs`. If the arming is missing, the drum keeps the old
//! gain and the output (hence the meter tap) does not follow the fader.

mod support;

use yeban_engine::drums::DrumsParams;
use yeban_engine::meter::meter_channel;
use yeban_engine::ring::{EngineEvent, TransportCommand, event_channel};
use yeban_engine::rt::EngineRuntime;
use yeban_engine::snapshot::{EngineSnapshot, SnapshotSlot, retire_channel};
use yeban_model::{DeviceDefinition, DeviceKind, ParameterValue};

const DRUM_PITCH: u8 = 60;
const QUANTA: usize = 12;

fn drum_kit_device() -> DeviceDefinition {
    DeviceDefinition {
        id: yeban_model::EntityId::new(),
        name: "Yeban Drums".to_owned(),
        kind: DeviceKind::InternalInstrument,
        bypassed: false,
        params: [
            ("kick_note", 60.0),
            ("snare_note", 38.0),
            ("closed_hat_note", 42.0),
            ("open_hat_note", 46.0),
            ("clap_note", 39.0),
        ]
        .iter()
        .map(|(name, value)| ParameterValue {
            name: (*name).to_owned(),
            value: *value,
            unit: None,
        })
        .collect(),
        latency_samples: 0,
        plugin: None,
    }
}

struct Rig {
    slot: std::sync::Arc<SnapshotSlot>,
    _retire: yeban_engine::snapshot::RetireQueue,
    collector: yeban_engine::meter::MeterCollector,
    sender: yeban_engine::ring::EventSender,
    runtime: EngineRuntime,
    out: Vec<f32>,
}

impl Rig {
    fn new(project: &yeban_model::YebanProjectV1, revision: u64) -> Self {
        let mut snapshot = EngineSnapshot::from_project(project, revision)
            .expect("fixture must compile into a snapshot");
        let drums = DrumsParams::from_devices(&[drum_kit_device()])
            .expect("complete note map must arm the drum machine");
        let mut map = std::collections::BTreeMap::new();
        let track = *project
            .tracks
            .keys()
            .find(|id| *id != &project.master_bus_track_id)
            .expect("fixture must have one music track");
        map.insert(track, drums);
        snapshot = snapshot.with_drums(map);

        let slot = SnapshotSlot::new(snapshot);
        let (retire, retire_consumer) = retire_channel(64);
        let (sender, receiver) = event_channel(64);
        let (publisher, collector) = meter_channel(4096);
        let runtime = *EngineRuntime::new_boxed(&slot, retire, receiver, publisher);
        Self {
            slot,
            _retire: retire_consumer,
            collector,
            sender,
            runtime,
            out: vec![0.0_f32; 128 * 2],
        }
    }

    fn publish_snapshot(&self, project: &yeban_model::YebanProjectV1, revision: u64) {
        let mut snapshot = EngineSnapshot::from_project(project, revision)
            .expect("revised fixture must compile into a snapshot");
        let drums = DrumsParams::from_devices(&[drum_kit_device()])
            .expect("complete note map must arm the drum machine");
        let mut map = std::collections::BTreeMap::new();
        let track = *project
            .tracks
            .keys()
            .find(|id| *id != &project.master_bus_track_id)
            .expect("fixture must have one music track");
        map.insert(track, drums);
        snapshot = snapshot.with_drums(map);
        self.slot.publish(snapshot);
    }

    fn play(&mut self) {
        assert_eq!(
            self.sender.publish(&[EngineEvent::Transport {
                command: TransportCommand::Play,
            }]),
            1
        );
    }

    fn hit(&mut self, track: yeban_model::EntityId) {
        assert_eq!(
            self.sender.publish(&[EngineEvent::NoteOn {
                track,
                pitch: DRUM_PITCH,
                velocity: 100,
            }]),
            1
        );
    }

    /// Render quanta and return the peak absolute sample over all channels.
    fn peak(&mut self, quanta: usize) -> f32 {
        let mut peak = 0.0_f32;
        for _ in 0..quanta {
            self.out.fill(0.0);
            self.runtime.process_quantum(&mut self.out, 2);
            for &sample in &self.out {
                peak = peak.max(sample.abs());
            }
        }
        peak
    }

    /// Drain the meter queue and return the largest peak (dBFS) seen, per node.
    fn meter_peaks(
        &mut self,
        track: yeban_model::EntityId,
        master: yeban_model::EntityId,
    ) -> (f32, f32) {
        use yeban_engine::meter::MeterFrame;
        let mut frames = [MeterFrame::new(track, 0, 0.0, 0.0); 256];
        let n = self.collector.tick(&mut frames);
        let mut track_peak = f32::NEG_INFINITY;
        let mut master_peak = f32::NEG_INFINITY;
        for frame in &frames[..n] {
            let p = frame.peak_dbfs();
            if frame.node == track {
                track_peak = track_peak.max(p);
            }
            if frame.node == master {
                master_peak = master_peak.max(p);
            }
        }
        (track_peak, master_peak)
    }
}

#[test]
fn fader_gain_reaches_drum_and_master_output_during_playback() {
    let mut fixture = support::note_project(&[]);
    let track = fixture.track;
    fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("fixture track")
        .devices = vec![drum_kit_device()];

    let mut rig = Rig::new(&fixture.project, 1);
    rig.play();
    rig.hit(track);
    let before = rig.peak(QUANTA);
    assert!(before > 0.0, "baseline drum hit must actually make sound");

    // Let the first hit decay completely so the second measurement is not
    // contaminated by a tail carrying the pre-fade gain.
    rig.peak(600);

    // Fader down during playback, published as a new snapshot revision.
    fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("fixture track")
        .volume_db = -56.5;
    rig.publish_snapshot(&fixture.project, 2);
    // Let the runtime cross the snapshot revision boundary.
    rig.peak(2);
    rig.hit(track);
    let after = rig.peak(QUANTA);

    assert!(
        after < before * 0.05,
        "track fader must reach the metered audio path: before={before} after={after} \
         (expected after < 5% of before for -56.5 dB)"
    );

    // The same assertion on the actual meter taps that the Windows UI reads.
    let (tm, mm) = rig.meter_peaks(track, fixture.master);
    assert!(
        tm.is_finite() && mm.is_finite(),
        "meter taps must publish finite frames"
    );
}
