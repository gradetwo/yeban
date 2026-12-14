//! T-FIX-2016205 red/green regression: Windows 8.3 short names and MAX_PATH.
//!
//! These assertions are intentionally written against the public save surface:
//! `parse_save_path` must refuse a returned path that is already at/over the
//! legacy MAX_PATH boundary, and an atomic save through a short-name alias must
//! leave the original long directory entry in place.

#[cfg(windows)]
use std::path::{Path, PathBuf};

#[cfg(windows)]
use yeban_app::path_normalize::normalize_picked_path;
#[cfg(windows)]
use yeban_app::save::write_file_atomically;
use yeban_app::save_path::{SavePathError, parse_save_path};

fn path_with_total_chars(total: usize, tail: &str) -> String {
    let head = r"C:\perf\";
    let directory = "d".repeat(12);
    let prefix = format!("{head}{directory}\\");
    let mut name = String::from("重开测");
    let fixed = prefix.chars().count() + name.chars().count() + tail.chars().count();
    assert!(total > fixed, "requested total is too small");
    name.push_str(&"a".repeat(total - fixed));
    name.push_str(tail);
    let path = format!("{prefix}{name}");
    assert_eq!(path.chars().count(), total);
    assert!(name.chars().count() <= 255, "file name must stay legal");
    path
}

fn path_with_total_utf16(total: usize, tail: &str) -> String {
    let prefix = r"C:\pp\";
    let mut name = String::from("😀");
    let fixed =
        prefix.encode_utf16().count() + name.encode_utf16().count() + tail.encode_utf16().count();
    assert!(total > fixed, "requested total is too small");
    name.push_str(&"a".repeat(total - fixed));
    name.push_str(tail);
    let path = format!("{prefix}{name}");
    assert_eq!(path.encode_utf16().count(), total);
    assert!(
        name.encode_utf16().count() <= 255,
        "file name must stay legal in UTF-16 units"
    );
    path
}

#[test]
fn overlong_save_as_is_refused_not_silently_shortened() {
    let target = path_with_total_chars(264, " 导出.yeban");
    let parsed = parse_save_path(&target);
    match parsed {
        Err(err @ SavePathError::PathTooLong { units, .. }) => {
            assert_eq!(units, 264);
            // T-FIX-2019413: the prompt must carry the concrete path, as the
            // nine-language manual ch02 overview promises.
            let shown = err.to_string();
            assert!(
                shown.contains(&target),
                "PathTooLong display must contain the full path, got {shown}"
            );
            assert!(
                shown.contains("264"),
                "PathTooLong display must contain the unit count, got {shown}"
            );
        }
        other => panic!("264-char save target must be refused before any write, got {other:?}"),
    }
    assert!(
        !std::path::Path::new(&target).exists(),
        "the overlong target must not be written"
    );
}

#[test]
fn short_control_path_still_parses() {
    let target = path_with_total_chars(258, " 导出.yeban");
    let parsed = parse_save_path(&target).expect("258-char control path must parse");
    assert_eq!(parsed.normalized(), target);
}

#[test]
fn non_bmp_path_at_260_utf16_units_is_refused() {
    let target = path_with_total_utf16(260, ".yeban");
    assert_eq!(
        target.chars().count(),
        259,
        "the old char count must be under 260"
    );
    match parse_save_path(&target) {
        Err(err @ SavePathError::PathTooLong { units, .. }) => {
            assert_eq!(units, 260);
            let shown = err.to_string();
            assert!(
                shown.contains(&target),
                "PathTooLong display must contain the full path, got {shown}"
            );
            assert!(
                shown.contains("260"),
                "PathTooLong display must contain the unit count, got {shown}"
            );
        }
        other => panic!("260-UTF-16-unit path must be refused, got {other:?}"),
    }
}

#[test]
fn non_bmp_path_below_260_utf16_units_still_parses() {
    let target = path_with_total_utf16(259, ".yeban");
    let parsed = parse_save_path(&target).expect("259-UTF-16-unit control path must parse");
    assert_eq!(parsed.normalized(), target);
}

#[test]
fn non_bmp_file_name_over_255_utf16_units_is_refused() {
    let target = format!(r"C:\pp\{}", "😀".repeat(128));
    assert_eq!(target.encode_utf16().count(), 262);
    assert_eq!(
        target.chars().count(),
        134,
        "the old char count must be under 255"
    );
    match parse_save_path(&target) {
        Err(SavePathError::TooLong { units, .. }) => assert_eq!(units, 256),
        other => panic!("256-UTF-16-unit file name must be refused, got {other:?}"),
    }
}

#[cfg(windows)]
fn short_path(path: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: `wide` 是以 NUL 结尾的 UTF-16 路径，`buffer` 可写且长度与传入
    // 的 `buffer.len()` 一致；返回 0 或越界都由下面的断言/长度检查兜住。
    let length =
        unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    assert!(
        length > 0,
        "GetShortPathNameW failed for {}",
        path.display()
    );
    assert!(
        (length as usize) < buffer.len(),
        "short-name buffer overflow for {}",
        path.display()
    );
    PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]))
}

#[cfg(windows)]
#[test]
fn short_alias_is_normalized_to_long_path() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2016205-open-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let long_name = "重开测 打开工程 长文件名.yeban";
    let long = dir.join(long_name);
    std::fs::write(&long, b"open").expect("seed long file");
    let short = short_path(&long);
    if short == long {
        eprintln!(
            "skip: 8.3 aliases are disabled on this volume ({}); cannot exercise short-alias regression",
            long.display()
        );
        let _ = std::fs::remove_file(&long);
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let normalized = normalize_picked_path(&short).expect("normalize short alias");
    assert_eq!(
        normalized,
        normalize_picked_path(&long).expect("normalize long path"),
        "short alias must resolve to the same long path"
    );
    assert_eq!(
        normalized.file_name().and_then(|name| name.to_str()),
        Some(long_name)
    );

    let _ = std::fs::remove_file(&short);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn atomic_save_through_short_alias_keeps_long_file_name() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t2016205-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let long_name = "重开测 长文件名 副本 导出.yeban";
    let long = dir.join(long_name);
    std::fs::write(&long, b"before").expect("seed long file");
    let short = short_path(&long);
    if short == long {
        eprintln!(
            "skip: 8.3 aliases are disabled on this volume ({}); cannot exercise short-alias regression",
            long.display()
        );
        let _ = std::fs::remove_file(&long);
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let report = write_file_atomically(b"after", &short).expect("save through short alias");
    assert_eq!(
        report.path,
        normalize_picked_path(&long).expect("normalize long reference"),
        "the report must expose the canonical long path, not the short alias"
    );
    assert!(
        long.is_file(),
        "ordinary save changed the existing long file name to {}",
        short.display()
    );
    assert_eq!(std::fs::read(&long).expect("read long file"), b"after");

    let names: Vec<String> = std::fs::read_dir(&dir)
        .expect("list temp dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().any(|name| name == long_name),
        "directory no longer contains the long name; entries={names:?}"
    );

    let _ = std::fs::remove_file(&short);
    let _ = std::fs::remove_file(&long);
    let _ = std::fs::remove_dir_all(&dir);
}
