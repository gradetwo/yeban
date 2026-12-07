//! ⭐ 任务单 `#271`：采样器路径的**根**推导 —— 委托 [`yeban_sfz::sample_roots`] 唯一实现。
//!
//! 此前因依赖边界约束在 MCP 内重算了一份；现已下移至 `yeban-sfz::sample_roots`，
//! `yeban-app` 与 `yeban-mcp` 共用同一份代码，消除双份漂移风险。

#[cfg(test)]
pub(crate) use yeban_sfz::sample_roots::{LibraryPlatform, preset_library_root};
pub(crate) use yeban_sfz::sample_roots::{
    SAMPLE_LIBRARY_ENV, library_root, library_root_is_explicit, repo_root, runtime_asset_root,
};

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// ⭐ 与 app `tests/sample_library.rs` **同一组**期望字面量（判据 6 的第一条）。
    #[test]
    fn the_platform_formula_matches_the_app_literals() {
        let home = Path::new("/Users/crow");
        let xdg = Path::new("/home/crow/.local/share");
        let appdata = Path::new(r"C:\Users\crow\AppData\Roaming");
        let macos =
            preset_library_root(LibraryPlatform::MacOs, Some(home), Some(xdg), Some(appdata));
        let linux_xdg =
            preset_library_root(LibraryPlatform::Linux, Some(home), Some(xdg), Some(appdata));
        let linux_default =
            preset_library_root(LibraryPlatform::Linux, Some(home), None, Some(appdata));
        let linux_none = preset_library_root(LibraryPlatform::Linux, None, None, None);
        let windows = preset_library_root(
            LibraryPlatform::Windows,
            Some(home),
            Some(xdg),
            Some(appdata),
        );
        assert_eq!(
            macos,
            PathBuf::from("/Users/crow/Library/Application Support/dev.yeban.app/Samples")
        );
        assert_eq!(
            linux_xdg,
            PathBuf::from("/home/crow/.local/share/yeban/samples")
        );
        assert_eq!(
            linux_default,
            PathBuf::from("/Users/crow/.local/share/yeban/samples")
        );
        assert_eq!(linux_none, PathBuf::from("yeban/samples"));
        assert_eq!(
            windows,
            PathBuf::from(r"C:\Users\crow\AppData\Roaming").join("yeban/samples")
        );
    }

    /// 仓库根是工作区根。
    #[test]
    fn the_repository_root_is_the_workspace_root() {
        let root = repo_root();
        assert!(
            root.join("Cargo.toml").is_file(),
            "仓库根必须有根清单: {}",
            root.display()
        );
        assert!(
            root.join("crates/yeban-mcp").is_dir(),
            "仓库根必须是工作区根: {}",
            root.display()
        );
    }
}
