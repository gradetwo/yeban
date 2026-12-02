//! ⭐ T-FIX-126：`sample=` 的**根内**解析口径（词法判 != 文件系统判）。
//!
//! 本判据钉两件事：
//! ① `validate_sample_path` 拒绝 Windows **驱动器相对**路径（`C:foo.wav`）——旧判据只拦
//!    `C:/x`（第 3 字节是 `/`），于是 `C:foo.wav` 从"绝对"缝里漏过去；
//! ② `resolve_sample_under_root` 是唯一能拦住**符号链接**与**根外绝对路径**的口径：
//!    规范化后必须以规范化 root 为前缀，⛔ 不靠"看见 `..` 才算逃逸"。

use std::path::PathBuf;

use yeban_sfz::error::SfzError;
use yeban_sfz::instrument::{
    library_root_for_sfz, resolve_sample_under_root, resolve_sample_under_roots,
    validate_sample_path,
};

/// 一次性临时根：进程 id ＋ 纳秒 ＋ tag，⛔ 不引第三方 crate。
fn temp_root(tag: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "yeban-sfz-root-{tag}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("create temp root");
    root
}

#[test]
fn drive_relative_sample_paths_are_rejected_lexically() {
    for sample in ["C:foo.wav", "c:foo.wav", "Z:..\\x.wav", "C:"] {
        let error = validate_sample_path(sample)
            .expect_err(&format!("`{sample}` 必须被拒绝（驱动器相对路径）"));
        assert!(
            matches!(error, SfzError::SampleEscape { .. }),
            "`{sample}` 应落 SampleEscape，实际 {error:?}"
        );
    }
    assert!(validate_sample_path("samples/foo.wav").is_ok());
    assert!(matches!(
        validate_sample_path("C:/tmp/foo.wav").expect_err("drive-absolute 必须被拒绝"),
        SfzError::SampleAbsolutePath { .. }
    ));
}

#[test]
fn relative_sample_resolves_inside_root() {
    let root = temp_root("rel");
    std::fs::create_dir_all(root.join("samples")).expect("mkdir samples");
    let file = root.join("samples/foo.wav");
    std::fs::write(&file, b"RIFF").expect("write sample");

    let resolved =
        resolve_sample_under_root(&root, "samples/foo.wav").expect("根内相对路径必须通过");
    assert_eq!(resolved, file.canonicalize().expect("canonicalize sample"));
    assert!(resolved.starts_with(root.canonicalize().expect("canonicalize root")));
}

#[test]
fn absolute_sample_inside_root_still_loads() {
    let root = temp_root("abs");
    let file = root.join("a.wav");
    std::fs::write(&file, b"RIFF").expect("write sample");
    let absolute = file.canonicalize().expect("canonicalize");
    let resolved = resolve_sample_under_root(&root, &absolute.display().to_string())
        .expect("根内绝对路径必须通过");
    assert_eq!(resolved, absolute);
}

#[test]
fn absolute_sample_outside_root_is_escape() {
    let root = temp_root("absout");
    let outside = temp_root("outside").join("evil.wav");
    std::fs::write(&outside, b"RIFF").expect("write outside sample");
    let error = resolve_sample_under_root(&root, &outside.display().to_string())
        .expect_err("根外绝对路径必须被拒绝");
    assert!(
        matches!(error, SfzError::SampleEscape { .. }),
        "实际 {error:?}"
    );
}

/// ⭐ T-FIX-184：根外绝对路径**文件不存在**时仍必须是 [`SfzError::SampleEscape`]。
///
/// 修前 `canonicalize` 先失败 ⇒ 返回 `SampleInvalidPath`；`sample_editor` 的 FIX 3
/// 非致命分支据此 `parent.join(raw)` 把根外路径收回计划，随后按它读盘 ⇒ 根目录约束
/// 被“文件当前不存在”绕开。
#[test]
fn missing_absolute_sample_outside_root_is_escape() {
    let root = temp_root("absout-missing");
    let outside = temp_root("outside-missing").join("not-there.wav");
    assert!(!outside.exists(), "夹具必须不存在");
    let error = resolve_sample_under_root(&root, &outside.display().to_string())
        .expect_err("根外绝对路径即使不存在也必须判逃逸");
    assert!(
        matches!(error, SfzError::SampleEscape { .. }),
        "实际 {error:?}"
    );
}

/// 正对照（FIX 3 口径不变）：**根内**绝对路径缺失仍是 `SampleInvalidPath`，
/// 由调用方决定是否非致命。
#[test]
fn missing_absolute_sample_inside_root_stays_invalid_path() {
    let root = temp_root("absin-missing");
    let inside = root.join("not-there.wav");
    let error = resolve_sample_under_root(&root, &inside.display().to_string())
        .expect_err("根内缺失仍报错（非致命口径由调用方决定）");
    assert!(
        matches!(error, SfzError::SampleInvalidPath { .. }),
        "实际 {error:?}"
    );
}

#[test]
fn symlink_escape_is_rejected() {
    #[cfg(unix)]
    {
        let root = temp_root("link");
        let outside = temp_root("linked-out").join("evil.wav");
        std::fs::write(&outside, b"RIFF").expect("write outside sample");
        std::os::unix::fs::symlink(&outside, root.join("link.wav")).expect("symlink");
        let error =
            resolve_sample_under_root(&root, "link.wav").expect_err("符号链接指向根外必须被拒绝");
        assert!(
            matches!(error, SfzError::SampleEscape { .. }),
            "实际 {error:?}"
        );
    }
}

#[test]
fn dotdot_and_missing_files_are_loud() {
    let root = temp_root("dotdot");
    assert!(matches!(
        resolve_sample_under_root(&root, "../etc/passwd").expect_err("`..` 必须被拒绝"),
        SfzError::SampleEscape { .. }
    ));
    assert!(matches!(
        resolve_sample_under_root(&root, "samples/missing.wav").expect_err("缺文件必须报错"),
        SfzError::SampleInvalidPath { .. }
    ));
}

/// ⭐ T-FIX-444：标准 SFZ 库布局（`Programs/` 与 `Samples/` 同级）里，
/// `sample=..\Samples\...` 是**库内**合法路径；`../..` 越出库根仍必须判逃逸。
#[test]
fn library_layout_allows_programs_parent_samples_but_rejects_outside() {
    let library = temp_root("library");
    std::fs::create_dir_all(library.join("Programs")).expect("mkdir Programs");
    std::fs::create_dir_all(library.join("Samples")).expect("mkdir Samples");
    let sample = library.join("Samples/x.wav");
    std::fs::write(&sample, b"RIFF").expect("write sample");
    let sfz = library.join("Programs/prog.sfz");
    std::fs::write(&sfz, b"<region> sample=..\\Samples\\x.wav key=60").expect("write sfz");

    let base = sfz.parent().expect("sfz parent");
    let root = library_root_for_sfz(&sfz);
    assert_eq!(root, library, "库根应是含 Programs/Samples 的公共父目录");
    let resolved = resolve_sample_under_roots(base, &root, "..\\Samples\\x.wav")
        .expect("库内 ..\\Samples 必须可解析");
    assert_eq!(
        resolved,
        sample.canonicalize().expect("canonicalize sample")
    );

    let error = resolve_sample_under_roots(base, &root, "..\\..\\etc\\passwd")
        .expect_err("越出库根的 .. 必须被拒绝");
    assert!(
        matches!(error, SfzError::SampleEscape { .. }),
        "实际 {error:?}"
    );
}
