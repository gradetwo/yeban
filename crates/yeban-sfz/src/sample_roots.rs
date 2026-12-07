//! 采样库根与运行时资产根的唯一实现（`yeban-app` 与 `yeban-mcp` 共用）。
//!
//! 统一取代此前分别在 `yeban-app/src/samples.rs`、`yeban-app/src/sfz_load.rs` 与
//! `yeban-mcp/src/domain/sample_roots.rs` 各自维护的重复路径公式。

use std::path::{Path, PathBuf};

/// 覆盖采样库根的环境变量名：设置成非空路径即以它为准。
pub const SAMPLE_LIBRARY_ENV: &str = "YEBAN_SAMPLE_LIBRARY";

/// 内置采样清单相对仓库/资产根的路径。
pub const SAMPLE_MANIFEST_RELATIVE: &str = "assets/samples/manifest.json";

/// 预设库根的平台形状（纯函数参数，判据可在任意平台上读取三档读数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryPlatform {
    /// macOS：`<home>/Library/Application Support/dev.yeban.app/Samples`。
    MacOs,
    /// Linux：`$XDG_DATA_HOME/yeban/samples`，缺省 `<home>/.local/share/yeban/samples`。
    Linux,
    /// Windows：`%APPDATA%\yeban\samples`。
    Windows,
}

impl LibraryPlatform {
    /// 当前进程所在平台的形状（`cfg!` 只在此处出现一次）。
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// 预设采样库根的纯函数公式（不创建目录、不探测磁盘）。
#[must_use]
pub fn preset_library_root(
    platform: LibraryPlatform,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
    appdata: Option<&Path>,
) -> PathBuf {
    match platform {
        LibraryPlatform::MacOs => home
            .map_or_else(PathBuf::new, Path::to_path_buf)
            .join("Library/Application Support/dev.yeban.app/Samples"),
        LibraryPlatform::Linux => {
            if let Some(xdg) = xdg_data_home {
                xdg.join("yeban/samples")
            } else if let Some(home) = home {
                home.join(".local/share/yeban/samples")
            } else {
                PathBuf::from("yeban/samples")
            }
        }
        LibraryPlatform::Windows => appdata
            .map_or_else(PathBuf::new, Path::to_path_buf)
            .join("yeban/samples"),
    }
}

/// 采样库根是否由 `YEBAN_SAMPLE_LIBRARY` 显式指定（每次调用重读环境变量）。
#[must_use]
pub fn library_root_is_explicit() -> bool {
    std::env::var_os(SAMPLE_LIBRARY_ENV).is_some_and(|raw| !raw.is_empty())
}

/// 采样库根：`YEBAN_SAMPLE_LIBRARY` 非空时原样返回，否则按平台惯例推导。
///
/// 每次调用重读环境变量，不 `OnceLock` 缓存，也不创建目录。
#[must_use]
pub fn library_root() -> PathBuf {
    if let Some(raw) = std::env::var_os(SAMPLE_LIBRARY_ENV)
        && !raw.is_empty()
    {
        return PathBuf::from(raw);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    preset_library_root(
        LibraryPlatform::current(),
        home.as_deref(),
        xdg.as_deref(),
        appdata.as_deref(),
    )
}

/// 按给定可执行文件路径解析运行时资产根（找不到时返回相对根 `.`）。
#[must_use]
pub fn runtime_asset_root_for_exe(exe: Option<&Path>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(root) = std::env::var("YEBAN_ASSETS_ROOT")
        && !root.is_empty()
    {
        candidates.push(PathBuf::from(root));
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        candidates.push(dir.to_path_buf());
        candidates.push(dir.join("Resources"));
        candidates.push(dir.join("resources"));
        // macOS .app: Contents/MacOS/yeban-app -> Contents/Resources
        candidates.push(dir.join("../Resources"));
        // Linux DEB: /usr/bin/yeban -> /usr/share/yeban, /usr/lib/yeban/yeban-app -> /usr/share/yeban
        candidates.push(dir.join("../share/yeban"));
        candidates.push(dir.join("../../share/yeban"));
        candidates.push(dir.join(".."));
        candidates.push(dir.join("../.."));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    for candidate in candidates {
        let path = candidate.join(SAMPLE_MANIFEST_RELATIVE);
        if path.is_file() {
            return candidate.canonicalize().unwrap_or(candidate);
        }
    }
    PathBuf::from(".")
}

/// 当前进程的运行时资产根。
#[must_use]
pub fn runtime_asset_root() -> PathBuf {
    let exe = std::env::current_exe().ok();
    runtime_asset_root_for_exe(exe.as_deref())
}

/// 缓存后的仓库/资产根目录（内置 SFZ 清单相对路径的契约根）。
#[must_use]
pub fn repo_root() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(runtime_asset_root).as_path()
}
