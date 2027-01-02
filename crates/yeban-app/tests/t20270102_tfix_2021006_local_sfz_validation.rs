//! T-FIX-2021006 / ISS-MYBNCB5Y-978129：缺音源面板「选择本地 SFZ」必须
//! 在提交绑定前拒绝 0-region/空文件/缺样本 SFZ，失败不改动绑定、不报成功。

use std::path::PathBuf;

use yeban_app::cli::Language;
use yeban_app::missing_sounds::{LocalSfzReject, validate_local_sfz};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban_t2021006_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn tiny_wav() -> Vec<u8> {
    let frames = 8_u32;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&44_100_u32.to_le_bytes());
    bytes.extend_from_slice(&(44_100_u32 * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for index in 0..frames {
        let value = (index as i16 - 4) * 1000;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[test]
fn zero_region_empty_and_missing_sample_sfz_are_rejected() {
    let dir = temp_dir("reject");
    let empty = dir.join("empty.sfz");
    std::fs::write(&empty, b"").expect("write empty");
    assert!(matches!(
        validate_local_sfz(&empty),
        Err(LocalSfzReject::NoRegions)
    ));

    let junk = dir.join("junk.sfz");
    std::fs::write(
        &junk,
        b"just some garbage text without any playable region\n",
    )
    .expect("write junk");
    let err = validate_local_sfz(&junk).expect_err("0-region junk must be rejected");
    assert!(
        matches!(
            err,
            LocalSfzReject::NoRegions | LocalSfzReject::Unloadable(_)
        ),
        "{err:?}"
    );

    let missing = dir.join("missing_sample.sfz");
    std::fs::write(
        &missing,
        b"<region> sample=absent.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write missing sample sfz");
    let err = validate_local_sfz(&missing).expect_err("missing sample must be rejected");
    assert_eq!(
        err,
        LocalSfzReject::MissingSamples(vec!["absent.wav".to_owned()])
    );

    let zh = err.reason_in(Language::ZhCn);
    assert!(zh.contains("absent.wav") && zh.contains("1"), "{zh}");
    let en = err.reason_in(Language::EnUs);
    assert!(en.contains("absent.wav"), "{en}");
    let de = err.reason_in(Language::DeDe);
    assert!(de.contains("absent.wav"), "{de}");
}

#[test]
fn valid_sfz_with_present_sample_still_passes() {
    let dir = temp_dir("valid");
    std::fs::write(dir.join("good.wav"), tiny_wav()).expect("write wav");
    let valid = dir.join("valid.sfz");
    std::fs::write(
        &valid,
        b"<region> sample=good.wav lokey=60 hikey=60 pitch_keycenter=60\n",
    )
    .expect("write valid sfz");
    assert_eq!(validate_local_sfz(&valid), Ok(()));
}
