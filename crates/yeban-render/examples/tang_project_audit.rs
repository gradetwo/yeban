//! Offline Tang project solo-stem audit tool.
use std::env;
use std::fs;
use std::path::PathBuf;
use yeban_model::{DeviceKind, EntityId, TrackKind, YebanProjectV1};
use yeban_render::engine_source::ArmedSfzInput;
use yeban_render::song_overview::RenderSettings;
use yeban_render::song_overview::render_project_to_buffer;

fn stats(buf: &[f32]) -> (f32, f32, usize) {
    let mut sum_sq = 0.0f64;
    let mut pk = 0.0f32;
    let mut clips = 0usize;
    for &s in buf {
        let a = s.abs();
        if a > pk {
            pk = a;
        }
        if a > 1.0 {
            clips += 1;
        }
        sum_sq += (s as f64) * (s as f64);
    }
    let rms = (sum_sq / (buf.len().max(1) as f64)).sqrt() as f32;
    let rms_db = 20.0 * rms.max(1e-9).log10();
    (rms_db, pk, clips)
}

fn write_wav_f32(path: &PathBuf, sr: u32, channels: u16, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: sr,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    for &s in samples {
        w.write_sample(s).expect("write sample");
    }
    w.finalize().expect("finalize wav");
}

fn to_mono(stereo: &[f32]) -> Vec<f32> {
    stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| 0.5 * (c[0] + c[1]))
        .collect()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: tang_project_audit <project.json> <out_dir> [--dry]");
        std::process::exit(1);
    }
    let json_path = PathBuf::from(&args[1]);
    let out_dir = PathBuf::from(&args[2]);
    let dry_mode = args.iter().any(|a| a == "--dry");
    fs::create_dir_all(&out_dir).expect("mkdir out_dir");

    let raw = fs::read_to_string(&json_path).expect("read project.json");
    let mut project: YebanProjectV1 = serde_json::from_str(&raw).expect("parse project.json");

    if dry_mode {
        for track in project.tracks.values_mut() {
            if matches!(track.kind, TrackKind::AuxReturn) {
                track.mute = true;
            }
            track.volume_db = 0.0;
            track.pan = 0.0;
            for dev in &mut track.devices {
                if !matches!(dev.kind, DeviceKind::InternalInstrument) {
                    dev.bypassed = true;
                }
            }
        }
    }

    let settings = RenderSettings::default();

    // 1. Full mix
    let mix = render_project_to_buffer(&project, &settings, |_, _| ArmedSfzInput::default())
        .expect("render mix");
    let (rms_db, pk, clips) = stats(&mix.samples);
    let dur = (mix.samples.len() / 2) as f32 / 48000.0;
    println!(
        "MIX  {:28} | dur={:4.1}s | rms={:6.1}dB pk={:.4} clips={}",
        if dry_mode { "DRY_MIX" } else { "FULL_MIX" },
        dur,
        rms_db,
        pk,
        clips
    );
    write_wav_f32(&out_dir.join("mix_stereo.wav"), 48000, 2, &mix.samples);
    write_wav_f32(
        &out_dir.join("mix_mono.wav"),
        48000,
        1,
        &to_mono(&mix.samples),
    );

    // 2. Truly isolated solo stems (one by one, muting all other Midi/Audio tracks)
    let mut midi_ids: Vec<(EntityId, String)> = project
        .tracks
        .values()
        .filter(|t| matches!(t.kind, TrackKind::Midi) && !t.mute)
        .map(|t| (t.id, t.name.clone()))
        .collect();
    midi_ids.sort_by(|a, b| a.1.cmp(&b.1));

    for (idx, (tid, tname)) in midi_ids.iter().enumerate() {
        let mut solo_proj = project.clone();
        for t in solo_proj.tracks.values_mut() {
            if matches!(t.kind, TrackKind::Midi | TrackKind::Audio) {
                t.mute = t.id != *tid;
            }
            if dry_mode && matches!(t.kind, TrackKind::AuxReturn) {
                t.mute = true;
            }
        }
        let stem = render_project_to_buffer(&solo_proj, &settings, |_, _| ArmedSfzInput::default())
            .expect("render solo stem");
        let (s_rms, s_pk, s_clips) = stats(&stem.samples);
        println!(
            "SOLO [{}] {:26} | rms={:6.1}dB pk={:.4} clips={}",
            idx, tname, s_rms, s_pk, s_clips
        );
        let safe_name: String = tname
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c > '\u{007f}' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        write_wav_f32(
            &out_dir.join(format!("solo_{}_{}.wav", idx, safe_name)),
            48000,
            1,
            &to_mono(&stem.samples),
        );
    }
}
