//! T-FIX-2021208 (ISS-MYC9JW12-EB6DE5): `~/` export paths were asymmetric —
//! `yeban_render_master` path `~/x.wav` failed with IO_ERROR while
//! `yeban_export_stems` outDir `~/x` silently wrote a literal `./~/x`
//! under the server cwd and named `~/x` in its manifestPath. Both tools
//! must expand `~` to the home directory through one shared helper, echo
//! the resolved path, and loudly reject when no home can be located.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::json;
use yeban_mcp::domain::render;
use yeban_mcp::domain::stems::{STEMS_MANIFEST_FILE_NAME, export_with_overwrite, validate, write};
use yeban_model::{AssetHash, samples};

fn render_path(path: &str) -> Result<PathBuf, String> {
    let arguments = json!({ "format": "wav", "sampleRate": 48000, "path": path });
    let request = render::validate(arguments.as_object().expect("arguments object"))
        .map_err(|fault| format!("{fault:?}"))?;
    assert_eq!(
        request.to_value()["path"],
        json!(request.path.as_ref().map(|p| p.display().to_string())),
        "render request echo must name the resolved path"
    );
    request.path.ok_or_else(|| "path missing".to_owned())
}

fn stems_out_dir(out_dir: &str) -> Result<PathBuf, String> {
    let arguments = json!({ "outDir": out_dir });
    let request = validate(
        yeban_mcp::Locale::default(),
        arguments.as_object().expect("arguments object"),
    )
    .map_err(|fault| format!("{fault:?}"))?;
    assert_eq!(
        request.to_value()["outDir"],
        json!(request.out_dir.display().to_string()),
        "stems request echo must name the resolved outDir"
    );
    Ok(request.out_dir)
}

#[test]
fn tilde_paths_expand_uniformly_for_render_master_and_export_stems() {
    let home = std::env::temp_dir().join(format!(
        "yeban-2021208-home-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&home).expect("create fake home");
    let literal_tilde = std::env::current_dir()
        .expect("cwd")
        .join("~")
        .join("bb2021208-stems");
    let literal_before = literal_tilde.exists();
    let saved_home = std::env::var_os("HOME");
    let saved_profile = std::env::var_os("USERPROFILE");
    // SAFETY: this binary has a single test, so no parallel test reads
    // HOME or USERPROFILE while they point at the fake home.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);
    }

    let result = (|| -> Result<(), String> {
        // render_master: ~/x.wav expands, and outputs[] items agree.
        assert_eq!(render_path("~/bb2021208.wav")?, home.join("bb2021208.wav"));
        assert_eq!(render_path("~")?, home);
        let outputs = json!({ "outputs": [{ "path": "~/bb2021208-batch.wav" }] });
        let specs = render::parse_outputs(outputs.as_object().expect("outputs object"))
            .map_err(|fault| format!("{fault:?}"))?
            .ok_or("outputs missing")?;
        assert_eq!(specs[0].path, home.join("bb2021208-batch.wav"));

        // export_stems: ~/x expands and the real export lands there,
        // with manifestPath naming the resolved location.
        assert_eq!(
            stems_out_dir("~/bb2021208-stems")?,
            home.join("bb2021208-stems")
        );
        let arguments = json!({ "outDir": "~/bb2021208-stems", "overwrite": true });
        let request = validate(
            yeban_mcp::Locale::default(),
            arguments.as_object().expect("arguments object"),
        )
        .map_err(|fault| format!("{fault:?}"))?;
        let project = samples::demo_project();
        let assets: BTreeMap<AssetHash, Vec<u8>> =
            samples::demo_project_assets().into_iter().collect();
        let batch = export_with_overwrite(&project, &home, &request, 0, &assets, true)
            .map_err(|fault| format!("{fault:?}"))?;
        let response = write(&batch).map_err(|fault| format!("{fault:?}"))?;
        let manifest = home.join("bb2021208-stems").join(STEMS_MANIFEST_FILE_NAME);
        assert!(manifest.is_file(), "manifest must exist at {manifest:?}");
        assert_eq!(
            response["manifestPath"],
            json!(manifest.display().to_string()),
            "{response}"
        );
        assert_eq!(
            literal_tilde.exists(),
            literal_before,
            "no literal ./~/ directory may be created under the cwd"
        );

        // Non-tilde forms are untouched: absolute, relative, ~user.
        assert_eq!(
            render_path("/tmp/bb2021208.wav")?,
            PathBuf::from("/tmp/bb2021208.wav")
        );
        assert_eq!(
            stems_out_dir("relative-stems")?,
            PathBuf::from("relative-stems")
        );
        assert_eq!(
            render_path("~other/bb2021208.wav")?,
            PathBuf::from("~other/bb2021208.wav")
        );

        // No locatable home: both tools loudly reject instead of
        // falling back to a literal ~ path.
        // SAFETY: same single-test binary as above.
        unsafe {
            std::env::remove_var("HOME");
            std::env::remove_var("USERPROFILE");
        }
        assert!(
            render_path("~/bb2021208.wav").is_err(),
            "render_master must reject ~/ when HOME is unset"
        );
        assert!(
            stems_out_dir("~/bb2021208-stems").is_err(),
            "export_stems must reject ~/ when HOME is unset"
        );
        Ok(())
    })();

    // SAFETY: same single-test binary as above.
    unsafe {
        match saved_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match saved_profile {
            Some(value) => std::env::set_var("USERPROFILE", value),
            None => std::env::remove_var("USERPROFILE"),
        }
    }
    let _ = std::fs::remove_dir_all(&home);
    result.expect("tilde path expansion");
}
