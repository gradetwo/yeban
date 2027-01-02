//! `#include` 沙箱 / 展开顺序 / 宏跨文件生效的集成测试。

use std::fs;
use std::path::Path;

use yeban_sfz::{IncludeResolver, ParseLimits, SfzError, parse_sources};

mod support;

use support::TempDir;

fn write_file(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(&path, contents).expect("write fixture");
}

fn resolve_and_parse(root: &Path, entry: &str) -> Result<yeban_sfz::Instrument<'static>, SfzError> {
    let limits = ParseLimits::default();
    let resolver = IncludeResolver::new(root, limits).expect("base dir");
    let sources = resolver.resolve(entry)?;
    let leaked: &'static [yeban_sfz::SfzSource] = Box::leak(sources.into_boxed_slice());
    parse_sources(leaked, &limits)
}

#[test]
fn include_is_expanded_in_place_in_paste_order() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "inc.sfz", "<region>sample=inc.wav\n");
    write_file(
        root,
        "main.sfz",
        "<group>key=36\n#include \"inc.sfz\"\n<region>sample=main.wav\n",
    );

    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["inc.wav", "main.wav"]);
    assert_eq!(instrument.regions()[0].lokey, 36);
    assert_eq!(instrument.regions()[0].hikey, 36);
}

#[test]
fn define_in_main_file_applies_to_included_file() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "inc.sfz", "<region>key=$KICK sample=inc.wav\n");
    write_file(root, "main.sfz", "#define $KICK 36\n#include \"inc.sfz\"\n");

    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    assert_eq!(instrument.regions()[0].lokey, 36);
    assert_eq!(instrument.regions()[0].hikey, 36);
}

#[test]
fn relative_include_inside_a_subdirectory_resolves_from_the_base_dir() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "main.sfz", "#include \"parts/a.sfz\"\n");

    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    assert_eq!(instrument.regions()[0].sample, "a.wav");
}

#[test]
fn absolute_include_is_rejected() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"/etc/hosts.sfz\"\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeAbsolutePath { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn parent_directory_escape_is_rejected() {
    let dir = TempDir::new("sfz");
    let root = dir.path().join("base");
    fs::create_dir_all(&root).expect("base dir");
    write_file(dir.path(), "outside.sfz", "<region>sample=x.wav\n");
    write_file(&root, "main.sfz", "#include \"../outside.sfz\"\n");

    let error = resolve_and_parse(&root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeEscape { .. }),
        "unexpected: {error:?}"
    );
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_rejected_even_though_the_path_looks_relative() {
    let dir = TempDir::new("sfz");
    let base = dir.path().join("base");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&base).expect("base dir");
    fs::create_dir_all(&outside).expect("outside dir");
    write_file(&outside, "secret.sfz", "<region>sample=secret.wav\n");
    std::os::unix::fs::symlink(outside.join("secret.sfz"), base.join("link.sfz"))
        .expect("create symlink");
    write_file(&base, "main.sfz", "#include \"link.sfz\"\n");

    let error = resolve_and_parse(&base, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeEscape { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn include_cycle_is_detected() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "a.sfz", "#include \"b.sfz\"\n");
    write_file(root, "b.sfz", "#include \"a.sfz\"\n");

    let error = resolve_and_parse(root, "a.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeCycle { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn include_depth_limit_is_enforced() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    for index in 0..6 {
        write_file(
            root,
            &format!("f{index}.sfz"),
            &format!("#include \"f{}.sfz\"\n", index + 1),
        );
    }
    write_file(root, "f6.sfz", "<region>sample=deep.wav\n");

    let limits = ParseLimits {
        max_include_depth: 3,
        ..ParseLimits::default()
    };
    let resolver = IncludeResolver::new(root, limits).expect("base dir");
    let error = resolver.resolve("f0.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 3 }),
        "unexpected: {error:?}"
    );
}

#[test]
fn include_file_count_limit_is_enforced() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    for index in 0..4 {
        write_file(root, &format!("p{index}.sfz"), "<region>sample=x.wav\n");
    }
    write_file(
        root,
        "main.sfz",
        "#include \"p0.sfz\"\n#include \"p1.sfz\"\n#include \"p2.sfz\"\n#include \"p3.sfz\"\n",
    );

    let limits = ParseLimits {
        max_include_files: 2,
        ..ParseLimits::default()
    };
    let resolver = IncludeResolver::new(root, limits).expect("base dir");
    let error = resolver.resolve("main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeCountExceeded { limit: 2 }),
        "unexpected: {error:?}"
    );
}

#[test]
fn include_must_be_double_quoted() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "inc.sfz", "<region>sample=inc.wav\n");
    write_file(root, "main.sfz", "#include inc.sfz\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeNotQuoted { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn include_extension_must_be_sfz_or_sfzh() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "sample.wav", "not an sfz");
    write_file(root, "main.sfz", "#include \"sample.wav\"\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeUnsupportedExtension { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn missing_include_is_reported() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"nope.sfz\"\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeNotFound { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn non_utf8_include_is_reported_not_guessed() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    fs::write(root.join("bad.sfz"), [0xff, 0xfe, 0x00, 0x80]).expect("write bytes");
    write_file(root, "main.sfz", "#include \"bad.sfz\"\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::NotUtf8 { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn glob_include_matches_sorted_and_ignores_other_extensions() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/z.sfz", "<region>sample=z.wav\n");
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "parts/m.sfzh", "<region>sample=m.wav\n");
    write_file(root, "parts/skip.wav", "not sfz");
    write_file(
        root,
        "main.sfz",
        "#include \"parts/*.sfz\"\n#include \"parts/*.sfzh\"\n",
    );

    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["a.wav", "z.wav", "m.wav"]);
}

#[test]
fn glob_include_without_matches_is_an_error() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"parts/*.sfz\"\n");

    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "unexpected: {error:?}"
    );
}

#[test]
fn recursive_glob_is_bounded_and_ordered() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "kit/a.sfz", "<region>sample=deep_a.wav\n");
    write_file(root, "kit/sub/b.sfz", "<region>sample=deep_b.wav\n");
    write_file(root, "main.sfz", "#include \"kit/**/*.sfz\"\n");

    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["deep_a.wav", "deep_b.wav"]);
}

/// 在 `root` 下建一条 `f0.sfz -> f1.sfz -> ...` 的 include 链，末个文件里放一个 region。
fn build_chain(root: &Path, count: usize) {
    for index in 0..count {
        let body = if index + 1 == count {
            "<region>sample=deep.wav\n".to_string()
        } else {
            format!("#include \"f{}.sfz\"\n", index + 1)
        };
        write_file(root, &format!("f{index}.sfz"), &body);
    }
}

#[test]
fn include_depth_limit_is_exact() {
    let limits = ParseLimits {
        max_include_depth: 3,
        ..ParseLimits::default()
    };
    let dir = TempDir::new("sfz");
    let root = dir.path();
    build_chain(root, 3);
    IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("f0.sfz")
        .expect("exactly the depth cap is accepted");

    let deep = TempDir::new("sfz");
    let deep_root = deep.path();
    build_chain(deep_root, 4);
    let error = IncludeResolver::new(deep_root, limits)
        .expect("base dir")
        .resolve("f0.sfz")
        .expect_err("one level past the cap");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 3 }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn include_file_count_limit_is_exact() {
    let limits = ParseLimits {
        max_include_files: 2,
        ..ParseLimits::default()
    };
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "p0.sfz", "<region>sample=p0.wav\n");
    write_file(root, "p1.sfz", "<region>sample=p1.wav\n");
    write_file(root, "one.sfz", "#include \"p0.sfz\"\n");
    IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("one.sfz")
        .expect("entry plus one include is exactly the cap");

    write_file(
        root,
        "two.sfz",
        "#include \"p0.sfz\"\n#include \"p1.sfz\"\n",
    );
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("two.sfz")
        .expect_err("one file past the cap");
    assert!(
        matches!(error, SfzError::IncludeCountExceeded { limit: 2 }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn an_include_of_a_directory_is_not_a_file() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    fs::create_dir_all(root.join("d.sfz")).expect("create dir");
    write_file(root, "main.sfz", "#include \"d.sfz\"\n");
    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeNotAFile { .. }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn globs_skip_dot_entries() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "parts/.hidden.sfz", "<region>sample=hidden.wav\n");
    write_file(root, "main.sfz", "#include \"parts/*.sfz\"\n");
    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["a.wav"]);
}

#[cfg(unix)]
#[test]
fn a_recursive_glob_does_not_descend_into_a_symlinked_directory() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "kit/a.sfz", "<region>sample=direct.wav\n");
    write_file(root, "elsewhere/b.sfz", "<region>sample=through_link.wav\n");
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("kit/linked"))
        .expect("create dir symlink");
    write_file(root, "main.sfz", "#include \"kit/**/*.sfz\"\n");
    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["direct.wav"]);
}

#[test]
fn glob_match_quota_is_exact() {
    let limits = ParseLimits {
        max_glob_matches: 2,
        ..ParseLimits::default()
    };
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "parts/b.sfz", "<region>sample=b.wav\n");
    write_file(root, "main.sfz", "#include \"parts/*.sfz\"\n");
    IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect("exactly the match cap is accepted");

    write_file(root, "parts/c.sfz", "<region>sample=c.wav\n");
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("one match past the cap");
    assert!(
        matches!(error, SfzError::GlobMatchesExceeded { limit: 2, .. }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn glob_scanned_quota_is_exact() {
    let limits = ParseLimits {
        max_glob_scanned: 2,
        ..ParseLimits::default()
    };
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "parts/b.sfz", "<region>sample=b.wav\n");
    write_file(root, "main.sfz", "#include \"parts/*.sfz\"\n");
    IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect("two directory entries are exactly the cap");

    write_file(root, "parts/c.sfz", "<region>sample=c.wav\n");
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("one entry past the cap");
    assert!(
        matches!(error, SfzError::GlobScanExceeded { limit: 2, .. }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn a_backslash_separator_is_normalized() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "sub/a.sfz", "<region>sample=sub.wav\n");
    write_file(root, "main.sfz", "#include \"sub\\a.sfz\"\n");
    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    assert_eq!(instrument.regions()[0].sample, "sub.wav");
}

#[test]
fn the_resolver_define_cap_boundary_is_exact() {
    let limits = ParseLimits {
        max_defines: 2,
        ..ParseLimits::default()
    };
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(
        root,
        "two.sfz",
        "#define $A 1\n#define $B 2\n<region>sample=a.wav\n",
    );
    IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("two.sfz")
        .expect("exactly two defines fit");

    write_file(
        root,
        "three.sfz",
        "#define $A 1\n#define $B 2\n#define $C 3\n<region>sample=a.wav\n",
    );
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("three.sfz")
        .expect_err("one define past the cap");
    assert!(
        matches!(error, SfzError::TooManyDefines { limit: 2 }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn the_source_byte_cap_boundary_is_exact() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    let body = "<region>sample=a.wav\n";
    write_file(root, "exact.sfz", body);
    let exact = ParseLimits {
        max_source_bytes: body.len(),
        ..ParseLimits::default()
    };
    IncludeResolver::new(root, exact)
        .expect("base dir")
        .resolve("exact.sfz")
        .expect("a file of exactly the cap is accepted");

    let one_less = ParseLimits {
        max_source_bytes: body.len() - 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, one_less)
        .expect("base dir")
        .resolve("exact.sfz")
        .expect_err("one byte past the cap");
    assert!(
        matches!(
            error,
            SfzError::SourceTooLarge { len, limit, .. }
                if len == body.len() && limit == body.len() - 1
        ),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn the_resolver_line_byte_cap_boundary_is_exact() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    let body = "<region>sample=a.wav\n";
    write_file(root, "exact.sfz", body);
    let exact = ParseLimits {
        max_line_bytes: body.len(),
        ..ParseLimits::default()
    };
    IncludeResolver::new(root, exact)
        .expect("base dir")
        .resolve("exact.sfz")
        .expect("a line of exactly the cap is accepted");

    let one_less = ParseLimits {
        max_line_bytes: body.len() - 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, one_less)
        .expect("base dir")
        .resolve("exact.sfz")
        .expect_err("one byte past the cap");
    assert!(
        matches!(
            error,
            SfzError::LineTooLong { len, limit, .. }
                if len == body.len() && limit == body.len() - 1
        ),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn include_error_line_numbers_are_one_based() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(
        root,
        "main.sfz",
        "<region>sample=a.wav\n#include \"missing.sfz\"\n",
    );
    let error = resolve_and_parse(root, "main.sfz").expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeNotFound { line: 2, .. }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn a_segment_after_an_include_keeps_the_right_first_line() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "inc.sfz", "<region>sample=inc.wav\n");
    write_file(
        root,
        "main.sfz",
        "#include \"inc.sfz\"\n<region>sample=second.wav\n#include \"inc.sfz\"\n<region>sample=fourth.wav\n",
    );
    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let lines: Vec<usize> = instrument
        .regions()
        .iter()
        .map(|region| region.source_line)
        .collect();
    assert_eq!(lines, vec![1, 2, 1, 4]);
}

#[test]
fn the_default_include_depth_is_the_registered_constant() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    build_chain(root, 16);
    IncludeResolver::new(root, ParseLimits::default())
        .expect("base dir")
        .resolve("f0.sfz")
        .expect("the default depth admits 16 files");

    let deep = TempDir::new("sfz");
    let deep_root = deep.path();
    build_chain(deep_root, 17);
    let error = IncludeResolver::new(deep_root, ParseLimits::default())
        .expect("base dir")
        .resolve("f0.sfz")
        .expect_err("the default depth rejects 17 files");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 16 }),
        "unexpected verdict: {error:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_wildcard_glob_does_not_descend_into_a_symlinked_directory() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "elsewhere/b.sfz", "<region>sample=through_link.wav\n");
    fs::create_dir_all(root.join("kit")).expect("create kit dir");
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("kit/linked"))
        .expect("create dir symlink");
    write_file(root, "main.sfz", "#include \"kit/*/b.sfz\"\n");
    let error = resolve_and_parse(root, "main.sfz").expect_err("the link must not match");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "unexpected verdict: {error:?}"
    );
}

/// 在 `link` 处建一个指向 `target` 的**目录 junction**（免特权）。
#[cfg(windows)]
fn create_dir_junction(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;

    assert!(
        target.is_dir(),
        "`mklink /j` 的前提：**目标目录必须已存在** ({})",
        target.display()
    );
    if let Some(parent) = link.parent() {
        assert!(
            parent.is_dir(),
            "`mklink /j` 的前提：**链接的父目录必须已存在** ({})",
            parent.display()
        );
    }

    let command = format!("mklink /j \"{}\" \"{}\"", link.display(), target.display());
    let output = std::process::Command::new("cmd")
        .args(["/C"])
        .raw_arg(format!("\"{command}\""))
        .output()
        .expect("起 cmd 建目录 junction");
    assert!(
        output.status.success(),
        "mklink /j 必须成功（否则本判据在 Windows 上不可构造）\n  \
         命令行: cmd /C \"{command}\"\n  status={:?}\n  stdout={}\n  stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// ⭐ **极小探针**：先问 CI"能不能建目录 junction"，再谈大判据。
#[cfg(windows)]
#[test]
fn a_directory_junction_can_be_created_without_elevation() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "elsewhere/b.sfz", "<region>sample=x.wav\n");
    fs::create_dir_all(root.join("kit")).expect("create kit dir");
    create_dir_junction(&root.join("kit/linked"), &root.join("elsewhere"));
    assert!(
        root.join("kit/linked/b.sfz").is_file(),
        "junction 必须能穿到目标 ⇒ 它确实是个目录链接（而不是普通目录）"
    );
}

/// Windows 对偶：`**` 递归 glob ⛔ 不得下探进**链接目录**（与 `#[cfg(unix)]` 那条同语义）。
#[cfg(windows)]
#[test]
fn a_recursive_glob_does_not_descend_into_a_junctioned_directory() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "kit/a.sfz", "<region>sample=direct.wav\n");
    write_file(root, "elsewhere/b.sfz", "<region>sample=through_link.wav\n");
    create_dir_junction(&root.join("kit/linked"), &root.join("elsewhere"));
    write_file(root, "main.sfz", "#include \"kit/**/*.sfz\"\n");
    let instrument = resolve_and_parse(root, "main.sfz").expect("resolves");
    let samples: Vec<&str> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.as_ref())
        .collect();
    assert_eq!(samples, vec!["direct.wav"]);
}

/// Windows 对偶：`kit/*/b.sfz` 的通配符非末段展开 ⛔ 不得穿过**链接目录**。
#[cfg(windows)]
#[test]
fn a_wildcard_glob_does_not_descend_into_a_junctioned_directory() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "elsewhere/b.sfz", "<region>sample=through_link.wav\n");
    fs::create_dir_all(root.join("kit")).expect("create kit dir");
    create_dir_junction(&root.join("kit/linked"), &root.join("elsewhere"));
    write_file(root, "main.sfz", "#include \"kit/*/b.sfz\"\n");
    let error = resolve_and_parse(root, "main.sfz").expect_err("the link must not match");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn an_unterminated_include_string_is_reported() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"inc.sfz\n");
    let error = IncludeResolver::new(root, ParseLimits::default())
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeUnterminated { line: 1 }),
        "unexpected verdict: {error:?}"
    );
    assert_eq!(error.to_string(), "line 1: unterminated #include string");
}

#[test]
fn an_empty_include_path_is_reported() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"\"\n");
    let error = IncludeResolver::new(root, ParseLimits::default())
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeEmptyPath { line: 1 }),
        "unexpected verdict: {error:?}"
    );
    assert_eq!(error.to_string(), "line 1: #include path is empty");
}

#[test]
fn an_include_path_with_a_nul_byte_is_reported() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "main.sfz", "#include \"a\0b.sfz\"\n");
    let error = IncludeResolver::new(root, ParseLimits::default())
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("must reject");
    assert!(
        matches!(error, SfzError::IncludeInvalidPath { line: 1, .. }),
        "unexpected verdict: {error:?}"
    );
    assert!(
        error.to_string().contains("is not a valid filesystem path"),
        "unexpected message: {error}"
    );
}

#[test]
fn a_base_that_is_not_a_directory_is_an_io_error() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "plain.sfz", "<region>sample=a.wav\n");
    let error = IncludeResolver::new(root.join("plain.sfz"), ParseLimits::default())
        .expect_err("a file is not a base directory");
    assert!(
        matches!(error, SfzError::Io { .. }),
        "unexpected verdict: {error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("include base is not a directory"),
        "unexpected message: {error}"
    );
}

#[test]
fn base_dir_reports_the_canonical_sandbox_root() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    let resolver = IncludeResolver::new(root, ParseLimits::default()).expect("base dir");
    assert_eq!(
        resolver.base_dir(),
        fs::canonicalize(root).expect("canonical root")
    );
    fs::create_dir_all(root.join("sub")).expect("create sub dir");
    let via_parent =
        IncludeResolver::new(root.join("sub/.."), ParseLimits::default()).expect("base dir via ..");
    assert_eq!(via_parent.base_dir(), resolver.base_dir());
}

#[test]
fn the_glob_depth_cap_truncates_silently() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "kit/sub/deep.sfz", "<region>sample=deep.wav\n");
    write_file(root, "main.sfz", "#include \"kit/**/*.sfz\"\n");
    let found = resolve_and_parse(root, "main.sfz").expect("the default depth finds it");
    assert_eq!(found.regions()[0].sample, "deep.wav");

    let limits = ParseLimits {
        max_glob_depth: 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("a truncated walk leaves no match");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "the truncation is silent, so the verdict is `IncludeNoMatch`: {error:?}"
    );
}

#[test]
fn every_include_side_quota_field_is_wired_to_a_reachable_check() {
    let full = ParseLimits::unlimited();

    let dir = TempDir::new("sfz");
    let root = dir.path();
    let body = "<region>sample=a.wav\n";
    write_file(root, "one.sfz", body);
    IncludeResolver::new(root, full)
        .expect("base dir")
        .resolve("one.sfz")
        .expect("unlimited accepts the file");
    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_source_bytes: 10,
            ..full
        },
    )
    .expect("base dir")
    .resolve("one.sfz")
    .expect_err("source byte cap");
    assert!(
        matches!(error, SfzError::SourceTooLarge { len, limit, .. } if len == body.len() && limit == 10),
        "{error:?}"
    );

    write_file(root, "leaf.sfz", body);
    write_file(root, "top.sfz", "#include \"leaf.sfz\"\n");
    IncludeResolver::new(root, full)
        .expect("base dir")
        .resolve("top.sfz")
        .expect("unlimited accepts one nesting level");
    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_include_depth: 0,
            ..full
        },
    )
    .expect("base dir")
    .resolve("top.sfz")
    .expect_err("depth cap");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 0 }),
        "{error:?}"
    );

    IncludeResolver::new(root, full)
        .expect("base dir")
        .resolve("top.sfz")
        .expect("unlimited accepts two files");
    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_include_files: 1,
            ..full
        },
    )
    .expect("base dir")
    .resolve("top.sfz")
    .expect_err("file count cap");
    assert!(
        matches!(error, SfzError::IncludeCountExceeded { limit: 1 }),
        "{error:?}"
    );

    write_file(root, "parts/a.sfz", body);
    write_file(root, "parts/b.sfz", body);
    write_file(root, "glob.sfz", "#include \"parts/*.sfz\"\n");
    IncludeResolver::new(root, full)
        .expect("base dir")
        .resolve("glob.sfz")
        .expect("unlimited accepts two matches");
    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_glob_matches: 1,
            ..full
        },
    )
    .expect("base dir")
    .resolve("glob.sfz")
    .expect_err("match cap");
    assert!(
        matches!(error, SfzError::GlobMatchesExceeded { limit: 1, .. }),
        "{error:?}"
    );

    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_glob_scanned: 1,
            ..full
        },
    )
    .expect("base dir")
    .resolve("glob.sfz")
    .expect_err("scan cap");
    assert!(
        matches!(error, SfzError::GlobScanExceeded { limit: 1, .. }),
        "{error:?}"
    );

    write_file(root, "kit/sub/deep.sfz", body);
    write_file(root, "deep.sfz", "#include \"kit/**/*.sfz\"\n");
    IncludeResolver::new(root, full)
        .expect("base dir")
        .resolve("deep.sfz")
        .expect("unlimited walks to the bottom");
    let error = IncludeResolver::new(
        root,
        ParseLimits {
            max_glob_depth: 1,
            ..full
        },
    )
    .expect("base dir")
    .resolve("deep.sfz")
    .expect_err("truncated walk");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "the glob depth cap is the one silent cap: {error:?}"
    );
}

#[test]
fn source_and_payload_paths_are_the_display_relative_path() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "inc.sfz", "<region>sample=inc.wav\n");
    write_file(
        root,
        "main.sfz",
        "<region>sample=main.wav\n#include \"inc.sfz\"\n#include \"parts/*.sfz\"\n<region>sample=tail.wav\n",
    );
    let limits = ParseLimits::default();
    let sources = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect("resolves");
    let paths: Vec<&str> = sources.iter().map(|source| source.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["main.sfz", "inc.sfz", "parts/a.sfz", "main.sfz"]
    );

    write_file(root, "bad.sfz", "#include \"missing/inc.sfz\"\n");
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("bad.sfz")
        .expect_err("must reject");
    assert!(
        matches!(&error, SfzError::IncludeNotFound { line: 1, path } if path == "missing/inc.sfz"),
        "unexpected verdict: {error:?}"
    );

    write_file(root, "big.sfz", "<region>sample=a.wav\n");
    let tight = ParseLimits {
        max_source_bytes: 10,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, tight)
        .expect("base dir")
        .resolve("big.sfz")
        .expect_err("must reject");
    assert!(
        matches!(&error, SfzError::SourceTooLarge { path, len, limit } if path == "big.sfz" && *len == 21 && *limit == 10),
        "unexpected verdict: {error:?}"
    );

    fs::write(root.join("bin.sfz"), [0xff, 0xfe, 0x00]).expect("write non-utf8 bytes");
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("bin.sfz")
        .expect_err("must reject");
    assert!(
        matches!(&error, SfzError::NotUtf8 { path } if path == "bin.sfz"),
        "unexpected verdict: {error:?}"
    );

    write_file(root, "a.sfz", "#include \"b.sfz\"\n");
    write_file(root, "b.sfz", "#include \"a.sfz\"\n");
    let error = IncludeResolver::new(root, limits)
        .expect("base dir")
        .resolve("a.sfz")
        .expect_err("must reject");
    assert!(
        matches!(&error, SfzError::IncludeCycle { path } if path == "a.sfz"),
        "unexpected verdict: {error:?}"
    );
}

#[test]
fn every_include_side_quota_at_zero_fires_its_own_check() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "one.sfz", "x"); // 1 字节
    write_file(root, "leaf.sfz", "<region>sample=a.wav\n");
    write_file(root, "top.sfz", "#include \"leaf.sfz\"\n");
    write_file(root, "parts/a.sfz", "<region>sample=a.wav\n");
    write_file(root, "glob.sfz", "#include \"parts/*.sfz\"\n");
    write_file(root, "kit/sub/deep.sfz", "<region>sample=deep.wav\n");
    write_file(root, "deep.sfz", "#include \"kit/**/*.sfz\"\n");

    let cases: &[(&str, ParseLimits, &str)] = &[
        (
            "one.sfz",
            ParseLimits {
                max_source_bytes: 0,
                ..ParseLimits::default()
            },
            "source bytes",
        ),
        (
            "top.sfz",
            ParseLimits {
                max_include_depth: 0,
                ..ParseLimits::default()
            },
            "depth",
        ),
        (
            "top.sfz",
            ParseLimits {
                max_include_files: 0,
                ..ParseLimits::default()
            },
            "files",
        ),
        (
            "glob.sfz",
            ParseLimits {
                max_glob_matches: 0,
                ..ParseLimits::default()
            },
            "matches",
        ),
        (
            "glob.sfz",
            ParseLimits {
                max_glob_scanned: 0,
                ..ParseLimits::default()
            },
            "scanned",
        ),
        (
            "deep.sfz",
            ParseLimits {
                max_glob_depth: 0,
                ..ParseLimits::default()
            },
            "glob depth",
        ),
    ];
    for (entry, limits, label) in cases {
        let error = IncludeResolver::new(root, *limits)
            .expect("base dir")
            .resolve(entry)
            .expect_err("a zero quota must be observable");
        let matches_variant = match *label {
            "source bytes" => matches!(error, SfzError::SourceTooLarge { limit: 0, .. }),
            "depth" => matches!(error, SfzError::IncludeDepthExceeded { limit: 0 }),
            "files" => matches!(error, SfzError::IncludeCountExceeded { limit: 0 }),
            "matches" => matches!(error, SfzError::GlobMatchesExceeded { limit: 0, .. }),
            "scanned" => matches!(error, SfzError::GlobScanExceeded { limit: 0, .. }),
            _ => matches!(error, SfzError::IncludeNoMatch { .. }),
        };
        assert!(matches_variant, "{label}: unexpected verdict {error:?}");
    }
}

#[test]
fn a_truncated_glob_is_indistinguishable_from_a_real_miss() {
    let limits = ParseLimits {
        max_glob_depth: 1,
        ..ParseLimits::default()
    };

    let truncated_dir = TempDir::new("sfz");
    let truncated_root = truncated_dir.path();
    write_file(
        truncated_root,
        "kit/sub/deep.sfz",
        "<region>sample=deep.wav\n",
    );
    write_file(truncated_root, "main.sfz", "#include \"kit/**/*.sfz\"\n");

    let empty_dir = TempDir::new("sfz");
    let empty_root = empty_dir.path();
    write_file(empty_root, "main.sfz", "#include \"kit/**/*.sfz\"\n");

    let truncated = IncludeResolver::new(truncated_root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("the walk is truncated");
    let missing = IncludeResolver::new(empty_root, limits)
        .expect("base dir")
        .resolve("main.sfz")
        .expect_err("there is genuinely nothing to match");

    assert_eq!(
        truncated, missing,
        "a truncated walk must be indistinguishable from a real miss"
    );
    assert_ne!(
        truncated,
        SfzError::IncludeNoMatch {
            line: 1,
            pattern: "kit/*.sfz".to_string()
        },
        "a different pattern must not compare equal"
    );
}

#[test]
fn every_include_side_quota_is_exact_at_its_limit() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "tiny.sfz", "x"); // 1 字节，且扩展名合法
    write_file(root, "leaf.sfz", "<region>sample=a.wav\n");
    write_file(root, "main.sfz", "#include \"leaf.sfz\"\n");
    write_file(root, "only/one.sfz", "<region>sample=one.wav\n");
    write_file(root, "glob.sfz", "#include \"only/*.sfz\"\n");
    write_file(root, "kit/sub/deep.sfz", "<region>sample=deep.wav\n");
    write_file(root, "deep.sfz", "#include \"kit/**/*.sfz\"\n");

    let limits = ParseLimits {
        max_source_bytes: 1,
        ..ParseLimits::default()
    };
    assert!(
        IncludeResolver::new(root, limits)
            .expect("base")
            .resolve("tiny.sfz")
            .is_ok()
    );
    let limits = ParseLimits {
        max_source_bytes: 0,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve("tiny.sfz")
        .expect_err("cap 0");
    assert!(
        matches!(error, SfzError::SourceTooLarge { limit: 0, .. }),
        "{error:?}"
    );

    let limits = ParseLimits {
        max_include_depth: 2,
        ..ParseLimits::default()
    };
    assert!(
        IncludeResolver::new(root, limits)
            .expect("base")
            .resolve("main.sfz")
            .is_ok()
    );
    let limits = ParseLimits {
        max_include_depth: 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve("main.sfz")
        .expect_err("one include needs depth 2");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 1 }),
        "{error:?}"
    );

    let limits = ParseLimits {
        max_include_files: 2,
        ..ParseLimits::default()
    };
    assert!(
        IncludeResolver::new(root, limits)
            .expect("base")
            .resolve("main.sfz")
            .is_ok()
    );
    let limits = ParseLimits {
        max_include_files: 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve("main.sfz")
        .expect_err("files 1");
    assert!(
        matches!(error, SfzError::IncludeCountExceeded { limit: 1 }),
        "{error:?}"
    );

    let limits = ParseLimits {
        max_glob_matches: 1,
        ..ParseLimits::default()
    };
    assert!(
        IncludeResolver::new(root, limits)
            .expect("base")
            .resolve("glob.sfz")
            .is_ok()
    );
    let limits = ParseLimits {
        max_glob_matches: 0,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve("glob.sfz")
        .expect_err("matches 0");
    assert!(
        matches!(error, SfzError::GlobMatchesExceeded { limit: 0, .. }),
        "{error:?}"
    );

    let limits = ParseLimits {
        max_glob_depth: 2,
        ..ParseLimits::default()
    };
    assert!(
        IncludeResolver::new(root, limits)
            .expect("base")
            .resolve("deep.sfz")
            .is_ok()
    );
    let limits = ParseLimits {
        max_glob_depth: 1,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve("deep.sfz")
        .expect_err("truncated");
    assert!(
        matches!(error, SfzError::IncludeNoMatch { .. }),
        "{error:?}"
    );
}

#[test]
fn a_duplicate_define_overrides_identically_on_both_insertion_paths() {
    let dir_a = TempDir::new("sfz");
    let root_a = dir_a.path();
    write_file(
        root_a,
        "main.sfz",
        "#define $A 1\n#define $A 2\n<region>sample=$A.wav\n",
    );
    eprintln!(
        "[R187-PROBE include_sandbox::a_duplicate_define_overrides_identically_on_both_insertion_paths] R215③ 两条插入路径：parser-side 与 resolver-side 都要跑（仅供阅读）"
    );
    let instrument_a = resolve_and_parse(root_a, "main.sfz").expect("path A parses");
    let sample_a = instrument_a.regions()[0].sample.to_string();
    assert_eq!(sample_a, "2.wav", "parser-side path: last define must win");

    let dir_b = TempDir::new("sfz");
    let root_b = dir_b.path();
    write_file(root_b, "defs.sfz", "#define $D parts\n#define $D other\n");
    write_file(root_b, "other/a.sfz", "<region>sample=other.wav\n");
    write_file(
        root_b,
        "main.sfz",
        "#include \"defs.sfz\"\n#include \"$D/a.sfz\"\n",
    );
    let instrument_b = resolve_and_parse(root_b, "main.sfz").expect("path B parses");
    let samples_b: Vec<String> = instrument_b
        .regions()
        .iter()
        .map(|r| r.sample.to_string())
        .collect();
    assert_eq!(
        samples_b,
        vec![String::from("other.wav")],
        "resolver-side path: last define must win (got {samples_b:?})"
    );

    let dir_c = TempDir::new("sfz");
    let root_c = dir_c.path();
    write_file(root_c, "defs.sfz", "#define $D other\n#define $D missing\n");
    write_file(root_c, "other/a.sfz", "<region>sample=other.wav\n");
    write_file(
        root_c,
        "main.sfz",
        "#include \"defs.sfz\"\n#include \"$D/a.sfz\"\n",
    );
    let saw_other = match resolve_and_parse(root_c, "main.sfz") {
        Err(_) => false,
        Ok(instrument) => instrument
            .regions()
            .iter()
            .any(|r| r.sample.contains("other.wav")),
    };
    assert!(
        !saw_other,
        "R215③ behaviour arm: the SECOND define points at a missing dir, so `other.wav` must NOT appear"
    );
}

/// `#include` 夹在一行中间（真实语料 `salamander-grand/Data/notes.txt` 的写法）：
#[test]
fn an_inline_include_is_pasted_at_its_position_in_the_line() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "parts/key.sfz", "key=36\n");
    write_file(root, "parts/region.sfz", "<region>sample=inline.wav\n");
    write_file(
        root,
        "main.sfz",
        "<group> #include \"parts/key.sfz\" lovel=1 hivel=26 #include \"parts/region.sfz\"\n",
    );

    let instrument = resolve_and_parse(root, "main.sfz").expect("inline includes resolve");
    assert_eq!(
        instrument.regions().len(),
        1,
        "被 include 的 `<region>` 必须生效"
    );
    let region = &instrument.regions()[0];
    assert_eq!(
        (region.lokey, region.hikey),
        (36, 36),
        "前一个 include 的 key 作用于 group"
    );
    assert_eq!(
        (region.lovel, region.hivel),
        (1, 26),
        "include 之后的行内文本仍是同一个 group"
    );
    assert_eq!(region.sample, "inline.wav");
}

/// `.txt` 是合法的 include 目标（150 条真实语料；`salamander-grand` / `mtg-solo-sax`）。
#[test]
fn a_txt_fragment_can_be_included_and_contributes_regions() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "Data/region.txt", "<region>sample=from_txt.wav\n");
    write_file(root, "main.sfz", "#include \"Data/region.txt\"\n");

    let instrument = resolve_and_parse(root, "main.sfz").expect("txt include resolves");
    assert_eq!(instrument.regions()[0].sample, "from_txt.wav");
}

/// A → B → C 三层：第三层的 `<region>` 必须出现在最终乐器里（递归真的走到底）。
#[test]
fn recursive_includes_reach_three_levels() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "c.sfz", "<region>sample=c.wav\n");
    write_file(root, "b.sfz", "#include \"c.sfz\"\n");
    write_file(root, "a.sfz", "#include \"b.sfz\"\n<region>sample=a.wav\n");

    let limits = ParseLimits::default();
    let resolver = IncludeResolver::new(root, limits).expect("base");
    let resolution = resolver
        .resolve_text_lossy("a.sfz", "#include \"b.sfz\"\n<region>sample=a.wav\n")
        .expect("resolves");
    assert!(resolution.issues.is_empty(), "三层都读得到 ⇒ 无 issue");
    let instrument = parse_sources(&resolution.sources, &limits).expect("parses");
    let samples: Vec<String> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.to_string())
        .collect();
    assert_eq!(
        samples,
        vec!["c.wav".to_string(), "a.wav".to_string()],
        "C 在 A 之前"
    );
}

/// 容错展开：缺失的 include **记一条**，其余 include／inline region 照常。
#[test]
fn lossy_resolution_records_a_missing_include_and_keeps_the_rest() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "inc.sfz", "<region>sample=inc.wav\n");
    write_file(
        root,
        "main.sfz",
        "<region>sample=main.wav\n#include \"missing.sfz\"\n#include \"inc.sfz\"\n",
    );

    let limits = ParseLimits::default();
    let resolver = IncludeResolver::new(root, limits).expect("base");
    let resolution = resolver
        .resolve_lossy("main.sfz")
        .expect("lossy resolve succeeds");
    assert_eq!(resolution.issues.len(), 1, "恰好一条缺失");
    assert_eq!(resolution.issues[0].line, 2);
    assert_eq!(resolution.issues[0].path, "missing.sfz");
    assert_eq!(
        resolution.issues[0].kind,
        yeban_sfz::IncludeIssueKind::NotFound
    );

    let instrument = parse_sources(&resolution.sources, &limits).expect("parses");
    let samples: Vec<String> = instrument
        .regions()
        .iter()
        .map(|region| region.sample.to_string())
        .collect();
    assert_eq!(samples, vec!["main.wav".to_string(), "inc.wav".to_string()]);
    assert!(
        format!("{}", resolution.issues[0]).contains("missing.sfz"),
        "记录必须可读"
    );
}

/// 容错档**不**吞掉结构性问题：成环与超深度仍然是 `Err`（⛔ 不无限递归）。
#[test]
fn lossy_resolution_still_rejects_cycles_and_depth_overruns() {
    let dir = TempDir::new("sfz");
    let root = dir.path();
    write_file(root, "a.sfz", "#include \"b.sfz\"\n");
    write_file(root, "b.sfz", "#include \"a.sfz\"\n");

    let limits = ParseLimits::default();
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve_lossy("a.sfz")
        .expect_err("cycle must be an error even in lossy mode");
    assert!(matches!(error, SfzError::IncludeCycle { .. }), "{error:?}");

    write_file(root, "c.sfz", "<region>sample=c.wav\n");
    write_file(root, "a.sfz", "#include \"b.sfz\"\n");
    write_file(root, "b.sfz", "#include \"c.sfz\"\n");
    let limits = ParseLimits {
        max_include_depth: 2,
        ..ParseLimits::default()
    };
    let error = IncludeResolver::new(root, limits)
        .expect("base")
        .resolve_lossy("a.sfz")
        .expect_err("depth 2 must be an error");
    assert!(
        matches!(error, SfzError::IncludeDepthExceeded { limit: 2 }),
        "{error:?}"
    );
}

/// ISS-MYAOAVQA-92B84B：空 loop 区间只让 loop 失效（one-shot 发声），
/// 警告不得声称 region 永不匹配。
#[test]
fn empty_loop_range_warning_says_loop_ignored_not_never_match() {
    let instrument = yeban_sfz::parse_text(
        "<region>sample=tone.wav key=60 loop_mode=loop_continuous loop_start=20000 loop_end=1000\n",
        &ParseLimits::default(),
    )
    .expect("parses");
    assert_eq!(instrument.regions().len(), 1);
    let region = &instrument.regions()[0];
    assert!(region.matches_key(60), "region still matches/sounds");
    assert!(region.loop_window().is_none(), "empty loop is ignored");
    let warnings: Vec<String> = instrument
        .warnings()
        .iter()
        .map(ToString::to_string)
        .collect();
    let joined = warnings.join(" | ");
    assert!(joined.contains("loop_start=20000"), "{joined}");
    assert!(joined.contains("one-shot"), "{joined}");
    assert!(!joined.contains("can never match"), "{joined}");
}

/// 对照：key 空区间确实永不匹配，警告文案保持不变。
#[test]
fn empty_key_range_warning_keeps_can_never_match() {
    let instrument = yeban_sfz::parse_text(
        "<region>sample=tone.wav lokey=100 hikey=50\n",
        &ParseLimits::default(),
    )
    .expect("parses");
    let joined = instrument
        .warnings()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(joined.contains("can never match"), "{joined}");
}
