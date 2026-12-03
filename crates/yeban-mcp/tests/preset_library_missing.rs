//! 判据：采样库整库缺失时 `yeban_list_presets` 给**一条结构化说明**，⛔ 不吐六条
//! `FileNotFound`（T-FIX-2004885 重做 T-FIX-1924，base `97a9d3c85`）。
//!
//! ## 本文件要证的句子
//!
//! 1. **缺库**（`YEBAN_SAMPLE_LIBRARY` 指到空目录，显式库根是权威）⇒ 六个系统预制
//!    一条都不作为“可用预制”列出，顶层 `sampleLibraryMissing` 为对象，带
//!    `message`（点名 9.4 GiB 与六个）`sizeBytes` `downloadSize` 与
//!    `download.action = sample-library-download`，且 `affectedPresetIds` 恰六条。
//! 2. **库在**（同一进程内把变量指回仓库 `assets/samples/`）⇒ `sampleLibraryMissing`
//!    为 `null`，六条系统预制照常列出、`sampleStatus.sfzPresent` 全为真。
//! 3. 控制面常量与结构化信息同源：`SAMPLE_LIBRARY_DOWNLOAD_SIZE` = `"9.4 GiB"`，
//!    `sample_library_download_info()` 的 `sizeBytes` 与 `SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES` 相等。
//!
//! ⚠ 单 `#[test]`：这条判据要在同一进程里换两次 `YEBAN_SAMPLE_LIBRARY`，
//! 而 `sample_roots` 每次调用重读环境变量（既有口径），所以必须串行。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;
use yeban_mcp::domain::preset;

const ENV: &str = "YEBAN_SAMPLE_LIBRARY";

/// 环境变量的 RAII 守卫：退出时恢复原值，⛔ 不把测试痕迹留给后续判据。
struct EnvGuard(Option<OsString>);

impl EnvGuard {
    fn set(value: &Path) -> Self {
        let previous = std::env::var_os(ENV);
        // SAFETY: 本文件只有这一个 `#[test]`，测试线程内没有别人读该变量。
        unsafe { std::env::set_var(ENV, value) };
        Self(previous)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: 同上，单测试串行。
        unsafe {
            match self.0.take() {
                Some(value) => std::env::set_var(ENV, value),
                None => std::env::remove_var(ENV),
            }
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("工作区根")
        .to_path_buf()
}

#[test]
fn sample_library_missing_is_one_structured_state_and_clears_when_the_library_is_there() {
    // ① 缺库：显式指向一个空目录。
    let empty = std::env::temp_dir().join(format!(
        "yeban-2004885-empty-library-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&empty).expect("临时空库根");
    {
        let _guard = EnvGuard::set(&empty);
        let listing = preset::list_presets_json("all", None);

        let missing = listing
            .get("sampleLibraryMissing")
            .expect("顶层必须有 sampleLibraryMissing 字段（哪怕为 null）");
        assert!(
            missing.is_object(),
            "空库根时 sampleLibraryMissing 必须是对象"
        );
        assert_eq!(missing["reason"], Value::from("sampleLibraryMissing"));
        assert_eq!(missing["missing"], Value::from(true));
        assert_eq!(missing["size"], Value::from("9.4 GiB"));
        assert_eq!(
            missing["sizeBytes"].as_u64(),
            Some(preset::SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES)
        );
        assert_eq!(missing["downloadSize"], Value::from("9.4 GiB"));
        assert_eq!(
            missing["download"]["action"],
            Value::from("sample-library-download")
        );
        let message = missing["message"].as_str().expect("message 必须是字符串");
        assert!(message.contains("9.4 GiB"), "说明必须点名体积：{message}");
        assert!(message.contains('6'), "说明必须点名六个工厂预制：{message}");

        let affected = missing["affectedPresetIds"]
            .as_array()
            .expect("affectedPresetIds 必须是数组");
        assert_eq!(affected.len(), 6, "六个工厂预制全部受影响");
        assert!(
            affected
                .iter()
                .all(|id| id.as_str().is_some_and(|id| id.starts_with("sys:"))),
            "受影响的必须全是系统预制：{affected:?}"
        );

        let rows = listing["presets"].as_array().expect("presets 必须是数组");
        assert!(
            rows.iter()
                .all(|row| row["kind"].as_str() != Some("system")),
            "整库缺失时不让六个 FileNotFound 条目冒充“可用预制”：{rows:?}"
        );
        assert_eq!(
            listing["count"].as_u64(),
            Some(rows.len() as u64),
            "count 必须跟过滤后的行数一致（⛔ 不要把被移除的六条算进去）"
        );
    }

    // ② 库在：显式指回仓库 `assets/samples/`，缺失状态必须消失。
    let library = repo_root().join("assets/samples");
    assert!(
        library.is_dir(),
        "仓库样本目录必须存在：{}",
        library.display()
    );
    let _guard = EnvGuard::set(&library);
    let listing = preset::list_presets_json("system", None);
    assert!(
        listing["sampleLibraryMissing"].is_null(),
        "库在时 sampleLibraryMissing 必须是 null，实际 {}",
        listing["sampleLibraryMissing"]
    );
    let rows = listing["presets"].as_array().expect("presets 必须是数组");
    assert_eq!(rows.len(), 6, "库在时六条系统预制必须照常列出");
    for row in rows {
        assert_eq!(
            row["sampleStatus"]["sfzPresent"],
            Value::from(true),
            "库在时每条的 sfzPresent 必须为真：{row}"
        );
    }

    // ③ 控制面常量与结构化信息同源。
    assert_eq!(preset::SAMPLE_LIBRARY_DOWNLOAD_SIZE, "9.4 GiB");
    let info = preset::sample_library_download_info();
    assert_eq!(
        info["sizeBytes"].as_u64(),
        Some(preset::SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES)
    );
    assert_eq!(
        info["size"],
        Value::from(preset::SAMPLE_LIBRARY_DOWNLOAD_SIZE)
    );
    assert_eq!(
        info["entry"],
        Value::from(preset::SAMPLE_LIBRARY_DOWNLOAD_ENTRY)
    );
}
