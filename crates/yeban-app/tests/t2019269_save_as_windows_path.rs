//! T-FIX-2019269 F3 red/green: the CLI must not hand Windows-illegal paths to the OS.
//!
//! `--save-as` used to build a `PathBuf` straight from argv, so `CON.yeban`, a
//! trailing dot/space or `C:foo.yeban` reached Windows, which silently renamed
//! the file or failed with a bare I/O error. The CLI now runs the very same
//! checks as the save dialog (`save_path::parse_save_path`); these assertions
//! pin the shared rules and the stable category labels the error message uses,
//! and pin that non-Windows platforms keep the old passthrough behaviour.

use yeban_app::cli;
use yeban_app::save_path::{SavePathError, parse_save_path};

fn category_of(input: &str) -> &'static str {
    match parse_save_path(input) {
        Ok(parsed) => panic!("{input:?} should be refused, parsed {parsed:?}"),
        Err(error) => error.category(),
    }
}

#[test]
fn reserved_device_name_is_refused_with_its_category() {
    assert!(matches!(
        parse_save_path("CON.yeban"),
        Err(SavePathError::ReservedName(_))
    ));
    assert_eq!(category_of("CON.yeban"), "reserved-device-name");
    assert_eq!(category_of(r"C:\Work\nul.yeban"), "reserved-device-name");
    assert_eq!(category_of("com1"), "reserved-device-name");
}

#[test]
fn trailing_dot_or_space_is_refused_with_its_category() {
    assert_eq!(
        category_of(r"C:\Work\project.yeban."),
        "trailing-dot-or-space"
    );
    assert_eq!(
        category_of(r"C:\Work\project.yeban "),
        "trailing-dot-or-space"
    );
    assert_eq!(category_of("project."), "trailing-dot-or-space");
}

#[test]
fn drive_relative_path_is_refused_with_its_category() {
    assert!(matches!(
        parse_save_path("C:foo.yeban"),
        Err(SavePathError::DriveRelative(_))
    ));
    assert_eq!(category_of("C:foo.yeban"), "drive-relative");
}

#[test]
fn every_category_is_a_stable_ascii_label() {
    let samples = [
        ("", "empty"),
        (r"C:foo.yeban", "drive-relative"),
        (r"\Users\me\a.yeban", "rooted-without-drive"),
        (r"C:\Work\", "missing-file-name"),
        (r"C:\Work\a:b.yeban", "invalid-file-name-char"),
        (r"C:\Work\a.yeban.", "trailing-dot-or-space"),
        ("CON.yeban", "reserved-device-name"),
    ];
    for (input, want) in samples {
        assert_eq!(category_of(input), want, "input = {input:?}");
    }
    let too_long = format!("{}.yeban", "a".repeat(300));
    assert_eq!(category_of(&too_long), "file-name-too-long");
}

#[test]
fn legal_paths_still_parse() {
    for input in [
        "project.yeban",
        r"C:\Work\project.yeban",
        r"C:/Work/project.yeban",
        r"\\server\share\dir\project.yeban",
    ] {
        assert!(parse_save_path(input).is_ok(), "{input:?} must stay legal");
    }
}

/// The CLI only validates on Windows; elsewhere argv reaches the OS unchanged.
#[test]
fn cli_save_as_keeps_platform_passthrough() {
    let args: Vec<String> = ["--save-as", "CON.yeban"]
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    let parsed = cli::parse(&args);
    if cfg!(windows) {
        let error = parsed.expect_err("Windows must refuse the reserved device name");
        assert_eq!(error.exit_code(), cli::EXIT_USAGE);
        let text = error.to_string();
        assert!(
            text.contains("reserved-device-name"),
            "error must name the category: {text}"
        );
        assert!(
            text.contains("--save-as"),
            "error must name the flag: {text}"
        );
    } else {
        let options = parsed.expect("non-Windows keeps the historical passthrough");
        assert_eq!(
            options.save_as.as_deref(),
            Some(std::path::Path::new("CON.yeban"))
        );
    }
}
