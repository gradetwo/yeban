//! Golden 图目录约定与**分平台严禁混用**检查 —— `[UI-MCP-003]`。

use std::path::{Component, Path, PathBuf};

/// Golden 图库的根目录（相对 `yeban-app` crate 根）。
pub const GOLDEN_ROOT: &str = "tests/golden";

/// Golden 图所属平台。取值即目录名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PlatformTag {
    /// Linux：字体走 FreeType/fontconfig。
    Linux,
    /// macOS：字体走 CoreText。
    Macos,
    /// Windows：字体走 DirectWrite。
    Windows,
    /// 其它平台：按 §12.5 没有基准图集，视觉回归不得静默通过与跳过。
    Other,
}

impl PlatformTag {
    /// 当前编译目标所属的平台标签。
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }

    /// 目录名。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Other => "other",
        }
    }

    /// 从目录名解析。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "linux" => Some(Self::Linux),
            "macos" => Some(Self::Macos),
            "windows" => Some(Self::Windows),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// 该平台是否有规范意义上的独立基准图集。
    #[must_use]
    pub const fn has_reference_library(self) -> bool {
        matches!(self, Self::Linux | Self::Macos | Self::Windows)
    }
}

/// 目录 / 归属检查的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoldenError {
    /// 文件名不合法（空、含路径分隔符、非 `.png`）。
    BadName {
        /// 原始输入。
        name: String,
    },
    /// 路径不符合 `tests/golden/<platform>/<name>.png` 的形状。
    NotAPlatformScopedPath {
        /// 出错的路径。
        path: String,
    },
    /// 基准图所属平台与当前平台不一致 —— `[UI-MCP-003]` 明文禁止跨平台混用。
    CrossPlatformGolden {
        /// 基准图所属平台。
        golden: PlatformTag,
        /// 当前平台。
        current: PlatformTag,
    },
    /// 基准图文件缺失 —— 恢复比对时不得静默跳过（假绿）。
    MissingReference {
        /// 当前平台。
        platform: PlatformTag,
        /// 缺失的基准图路径。
        path: String,
    },
    /// 当前平台没有规范基准图集（例如 `Other`）。
    NoReferenceLibraryForPlatform {
        /// 当前平台。
        current: PlatformTag,
    },
}

impl core::fmt::Display for GoldenError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::BadName { name } => write!(
                f,
                "Golden 名非法: `{name}` (只允许不含路径分隔符的 `<name>.png`)"
            ),
            Self::NotAPlatformScopedPath { path } => write!(
                f,
                "Golden 路径必须形如 `{GOLDEN_ROOT}/<platform>/<name>.png`, 实际 `{path}` \
                 [UI-MCP-003]"
            ),
            Self::CrossPlatformGolden { golden, current } => write!(
                f,
                "跨平台 Golden 混用: 基准图属于 `{}`, 当前平台是 `{}` —— \
                 [UI-MCP-003] 严禁跨平台混用同一张基准图 (字体光栅化差异)",
                golden.as_str(),
                current.as_str()
            ),
            Self::MissingReference { platform, path } => write!(
                f,
                "平台 `{}` 缺基准图 `{path}`: 视觉回归未被判定, 不得静默通过 [UI-MCP-003]",
                platform.as_str()
            ),
            Self::NoReferenceLibraryForPlatform { current } => write!(
                f,
                "平台 `{}` 没有规范基准图集, 视觉回归不得静默跳过 [UI-MCP-003]",
                current.as_str()
            ),
        }
    }
}

impl core::error::Error for GoldenError {}

/// 组装某个 Golden 图的路径：`<yeban-app>/tests/golden/<platform>/<name>.png`。
///
/// 以本 crate 的 `CARGO_MANIFEST_DIR` 为锚（同级 `yeban-app`），不依赖进程 CWD。
pub fn golden_path(platform: PlatformTag, name: &str) -> Result<PathBuf, GoldenError> {
    validate_name(name)?;
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../yeban-app")
        .join(GOLDEN_ROOT)
        .join(platform.as_str())
        .join(format!("{name}.png")))
}

/// 取基准图并响亮校验存在性：平台无基准图集或文件缺失都返回错误，
/// 调用方不得 observe 后静默返回（那会把「未判定」伪装成通过）。
pub fn require_reference(platform: PlatformTag, name: &str) -> Result<PathBuf, GoldenError> {
    if !platform.has_reference_library() {
        return Err(GoldenError::NoReferenceLibraryForPlatform { current: platform });
    }
    let path = golden_path(platform, name)?;
    if !path.is_file() {
        return Err(GoldenError::MissingReference {
            platform,
            path: display(&path),
        });
    }
    Ok(path)
}

/// 从既有路径里读出它所属的平台标签。
pub fn platform_of(path: &Path) -> Result<PlatformTag, GoldenError> {
    let components: Vec<&str> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    if components.len() < 3 {
        return Err(GoldenError::NotAPlatformScopedPath {
            path: display(path),
        });
    }
    let platform_at = components.len() - 2;
    if components[platform_at - 1] != "golden" {
        return Err(GoldenError::NotAPlatformScopedPath {
            path: display(path),
        });
    }
    let tag = PlatformTag::parse(components[platform_at]).ok_or_else(|| {
        GoldenError::NotAPlatformScopedPath {
            path: display(path),
        }
    })?;
    let file = components[components.len() - 1];
    if !file.ends_with(".png") {
        return Err(GoldenError::NotAPlatformScopedPath {
            path: display(path),
        });
    }
    Ok(tag)
}

/// `[UI-MCP-003]` 的核心判据：基准图的平台标签必须等于当前平台。
pub fn check_platform_tag(path: &Path) -> Result<PlatformTag, GoldenError> {
    let current = PlatformTag::current();
    if !current.has_reference_library() {
        return Err(GoldenError::NoReferenceLibraryForPlatform { current });
    }
    let golden = platform_of(path)?;
    if golden != current {
        return Err(GoldenError::CrossPlatformGolden { golden, current });
    }
    Ok(golden)
}

/// 完整的"取基准图 + 归属校验"入口：任何调用方都不必记得先校验再使用。
pub fn reference_for_current_platform(name: &str) -> Result<PathBuf, GoldenError> {
    let path = golden_path(PlatformTag::current(), name)?;
    check_platform_tag(&path)?;
    Ok(path)
}

fn validate_name(name: &str) -> Result<(), GoldenError> {
    let bad = name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.ends_with(".png")
        || name.contains("..")
        || name.contains(char::is_whitespace);
    if bad {
        return Err(GoldenError::BadName {
            name: name.to_owned(),
        });
    }
    Ok(())
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_path_is_anchored_not_cwd_relative() {
        let path = golden_path(PlatformTag::Linux, "probe").expect("valid name");
        assert!(
            path.is_absolute(),
            "path must be anchored: {}",
            path.display()
        );
        let tail: Vec<&str> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect();
        assert_eq!(
            &tail[tail.len() - 5..],
            ["yeban-app", "tests", "golden", "linux", "probe.png"]
        );
    }

    #[test]
    fn missing_reference_fails_loudly() {
        let err = require_reference(PlatformTag::Linux, "definitely-absent-2019717")
            .expect_err("missing baseline must not pass silently");
        assert!(
            matches!(
                err,
                GoldenError::MissingReference {
                    platform: PlatformTag::Linux,
                    ..
                }
            ),
            "unexpected error: {err}"
        );
        assert!(err.to_string().contains("不得静默通过"), "{err}");
    }

    #[test]
    fn platform_without_reference_library_fails_loudly() {
        let err = require_reference(PlatformTag::Other, "probe")
            .expect_err("platform without a reference library must fail");
        assert!(
            matches!(
                err,
                GoldenError::NoReferenceLibraryForPlatform {
                    current: PlatformTag::Other
                }
            ),
            "unexpected error: {err}"
        );
    }
}
