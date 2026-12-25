//! Resilience & round-trip integration tests for `yeban-decode`:
//! valid WAV decoding plus corrupt/truncated WAV, FLAC, OGG, and MP3 headers.

use std::path::Path;

use yeban_decode::{DecodeOptions, decode_bytes, decode_path, probe_path};

fn build_pcm16_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let bits_per_sample: u16 = 16;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;

    let mut out = Vec::with_capacity((44 + data_bytes) as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[test]
fn decode_valid_stereo_pcm16_wav_bytes() {
    let samples = [0i16, 16384, -16384, 8192, -8192, 0, 4096, -4096];
    let wav = build_pcm16_wav(48_000, 2, &samples);
    let asset = decode_bytes(&wav, &DecodeOptions::default()).expect("valid stereo WAV");
    assert_eq!(asset.sample_rate(), 48_000);
    assert_eq!(asset.channels(), 2);
    assert_eq!(asset.samples().len(), 8);
    assert!(asset.samples().iter().all(|s| s.is_finite()));
    assert!((asset.samples()[1] - 0.5).abs() < 1e-3);
    assert!((asset.samples()[2] + 0.5).abs() < 1e-3);
}

#[test]
fn decode_bytes_rejects_empty_garbage_and_corrupt_containers_without_panic() {
    let opts = DecodeOptions::default();

    let cases: &[(&str, &[u8])] = &[
        ("empty", b""),
        ("garbage", b"not an audio file at all 1234567890"),
        ("truncated_riff", b"RIFF\x24\x00\x00\x00WAVEfmt "),
        ("corrupt_flac", b"fLaC\x00\x00\x00\x22\xff\xff\xff\xff"),
        (
            "corrupt_ogg",
            b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00",
        ),
        (
            "corrupt_mp3_id3",
            b"ID3\x03\x00\x00\x00\x00\x00\x10\xff\xfb\x90",
        ),
    ];
    for (name, bytes) in cases {
        assert!(
            decode_bytes(bytes, &opts).is_err(),
            "case `{name}` should return Err rather than Ok or panic"
        );
    }

    // Zero-channel WAV header must be rejected cleanly.
    let zero_ch = build_pcm16_wav(48_000, 0, &[]);
    assert!(decode_bytes(&zero_ch, &opts).is_err());

    // Zero-sample-rate WAV header must be rejected cleanly.
    let zero_sr = build_pcm16_wav(0, 1, &[0, 0]);
    assert!(decode_bytes(&zero_sr, &opts).is_err());
}

#[test]
fn decode_and_probe_missing_path_return_err() {
    let missing = Path::new("/nonexistent/yeban_decode_missing_fixture.wav");
    assert!(decode_path(missing, &DecodeOptions::default()).is_err());
    assert!(probe_path(missing).is_err());
}
