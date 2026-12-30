//! ISS-MY84K6LR-86F225: concurrent `save_preset` calls from several MCP
//! processes sharing one user preset library all passed the plan-time
//! same-name check and landed duplicate same-name presets, every receipt
//! claiming `overwritten: false`. The write itself must re-check the name
//! under a cross-process lock so exactly one writer wins and the rest get
//! a loud conflict instead of silently duplicating the library entry.

use yeban_mcp::domain::preset::{
    delete_user_preset, rename_user_preset, user_library_presets, user_preset_path,
    write_user_preset_file,
};
use yeban_model::preset::Preset;

fn preset(id: &str, name: &str) -> Preset {
    Preset::parse(
        format!(
            r#"{{
                "format": 1,
                "id": "{id}",
                "name": "{name}",
                "instrument": "yeban-synth",
                "instrument_sfz": "",
                "scope": "track",
                "strip": {{}}
            }}"#
        )
        .as_bytes(),
    )
    .expect("preset JSON must parse")
}

#[test]
fn concurrent_same_name_writes_land_exactly_one_preset() {
    let scratch = std::env::temp_dir().join(format!(
        "yeban-t64-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let appdata = scratch.join("appdata");
    std::fs::create_dir_all(&appdata).expect("appdata dir");
    // SAFETY: this test binary contains a single test; the writer threads
    // below only read the environment after it is set.
    unsafe {
        std::env::set_var("HOME", &scratch);
        std::env::set_var("USERPROFILE", &scratch);
        std::env::set_var("XDG_DATA_HOME", scratch.join("xdg"));
        std::env::set_var("APPDATA", &appdata);
    }

    // Eight writers race the same name with distinct ids, as eight MCP
    // processes whose plan-time checks all saw an empty library would.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|index| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let id = format!("user:race{index}");
                let preset = preset(&id, "Race Name");
                let path = user_preset_path(&id).expect("preset path");
                barrier.wait();
                write_user_preset_file(&path, &preset).map(|()| id)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("writer thread"))
        .collect();
    let winners: Vec<_> = results.iter().filter(|result| result.is_ok()).collect();
    assert_eq!(
        winners.len(),
        1,
        "exactly one same-name writer may succeed, got {results:?}"
    );
    for result in results.iter().filter(|result| result.is_err()) {
        let message = format!("{:?}", result.as_ref().unwrap_err());
        assert!(
            message.contains("Race Name"),
            "losing writers must get a loud same-name conflict, got {message}"
        );
    }
    let (library, skipped) = user_library_presets();
    assert!(
        skipped.is_empty(),
        "library must stay parseable: {skipped:?}"
    );
    assert_eq!(
        library
            .iter()
            .filter(|(preset, _)| preset.name == "Race Name")
            .count(),
        1,
        "library must hold exactly one Race Name entry: {library:?}"
    );

    // Rewriting the winner under its own id (the overwrite:true path,
    // which reuses the existing id) still succeeds.
    let winner_id = winners[0].as_ref().unwrap().clone();
    let winner_path = user_preset_path(&winner_id).expect("winner path");
    write_user_preset_file(&winner_path, &preset(&winner_id, "Race Name"))
        .expect("same-id rewrite must succeed");

    // A second preset may not be renamed onto the taken name either.
    let other = preset("user:other", "Other Name");
    let other_path = user_preset_path("user:other").expect("other path");
    write_user_preset_file(&other_path, &other).expect("distinct name writes fine");
    assert!(
        rename_user_preset("user:other", "Race Name").is_err(),
        "rename onto a taken name must conflict"
    );
    rename_user_preset("user:other", "Renamed Other").expect("free rename succeeds");
    delete_user_preset("user:other").expect("delete succeeds");

    let _ = std::fs::remove_dir_all(&scratch);
}
