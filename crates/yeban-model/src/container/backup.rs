//! Rotating `.bak`, `.bak.1` .. `.bak.(N-1)` backup files shared by app and MCP saves.

use std::path::{Path, PathBuf};

/// Default number of backup generations retained on disk (`.bak` + `.bak.1`..`.bak.4`).
pub const DEFAULT_BACKUP_GENERATIONS: usize = 5;

/// Return the backup path for generation `gen` (`0` = `<path>.bak`, `k > 0` = `<path>.bak.{k}`).
#[must_use]
pub fn backup_path_for(path: &Path, generation: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    if generation == 0 {
        name.push(".bak");
    } else {
        name.push(format!(".bak.{generation}"));
    }
    PathBuf::from(name)
}

/// List existing backup generations for `path` in newest-first order (`0..`).
#[must_use]
pub fn list_project_backups(path: &Path, max_generations: usize) -> Vec<PathBuf> {
    (0..max_generations)
        .map(|g| backup_path_for(path, g))
        .filter(|candidate| candidate.is_file())
        .collect()
}

/// Rotate existing backup files and copy the current `.yeban` file into `<path>.bak`.
///
/// Only acts when `path` is an existing regular file with extension `.yeban` and
/// `keep > 0`. Returns the path of the newest backup written (or `Ok(None)` if skipped).
pub fn rotate_project_backups(path: &Path, keep: usize) -> std::io::Result<Option<PathBuf>> {
    if keep == 0 {
        return Ok(None);
    }
    let is_project = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yeban"));
    if !is_project || !path.is_file() {
        return Ok(None);
    }
    // Shift oldest -> newest: .bak.(keep-2) -> .bak.(keep-1), ..., .bak -> .bak.1.
    for generation in (1..keep).rev() {
        let older = backup_path_for(path, generation);
        let newer = backup_path_for(path, generation - 1);
        if newer.is_file() {
            let _ = std::fs::rename(&newer, &older);
        }
    }
    let newest = backup_path_for(path, 0);
    std::fs::copy(path, &newest)?;
    Ok(Some(newest))
}

/// Rotate existing backup files and link (falling back to copy) the current `.yeban` file
/// into `<path>.bak`. ONLY safe when the caller replaces `path` atomically via temp-file rename
/// (never truncating `path` in place).
pub fn rotate_project_backups_for_atomic_replace(
    path: &Path,
    keep: usize,
) -> std::io::Result<Option<PathBuf>> {
    if keep == 0 {
        return Ok(None);
    }
    let is_project = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yeban"));
    if !is_project || !path.is_file() {
        return Ok(None);
    }
    for generation in (1..keep).rev() {
        let older = backup_path_for(path, generation);
        let newer = backup_path_for(path, generation - 1);
        if newer.is_file() {
            let _ = std::fs::rename(&newer, &older);
        }
    }
    let newest = backup_path_for(path, 0);
    let _ = std::fs::remove_file(&newest);
    if std::fs::hard_link(path, &newest).is_err() {
        std::fs::copy(path, &newest)?;
    }
    Ok(Some(newest))
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_BACKUP_GENERATIONS, backup_path_for, list_project_backups, rotate_project_backups,
    };

    #[test]
    fn rotate_project_backups_keeps_bounded_generations_newest_first() {
        let dir = std::env::temp_dir().join(format!("yeban-bak-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");

        for version in 1..=6 {
            if project.is_file() {
                let res = rotate_project_backups(&project, 3).expect("rotate");
                assert_eq!(res, Some(backup_path_for(&project, 0)));
            }
            std::fs::write(&project, format!("v{version}")).expect("write");
        }
        let backups = list_project_backups(&project, DEFAULT_BACKUP_GENERATIONS);
        assert_eq!(
            backups.len(),
            3,
            "only 3 generations should remain: {backups:?}"
        );
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), "v5");
        assert_eq!(std::fs::read_to_string(&backups[1]).unwrap(), "v4");
        assert_eq!(std::fs::read_to_string(&backups[2]).unwrap(), "v3");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
