//! 采样器路径的**存入归一化**（纯函数，不读环境、不查存在性、不碰磁盘）。

use std::path::{Component, Path};

/// 采样器路径存入 `TrackV3::sampler` 之前的归一化。
#[must_use]
pub fn normalize_sampler_path_for_storage(library_root: &Path, path: &str) -> String {
    let raw = Path::new(path);
    if !raw.has_root() {
        return path.to_owned();
    }
    if library_root.as_os_str().is_empty() {
        return path.to_owned();
    }
    let relative = ok_or_return!(raw.strip_prefix(library_root), path.to_owned());
    if relative.as_os_str().is_empty() {
        return path.to_owned();
    }
    if relative
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return path.to_owned();
    }
    let mut stored = String::from("assets/samples");
    for component in relative.components() {
        stored.push('/');
        stored.push_str(&component.as_os_str().to_string_lossy());
    }
    stored
}
