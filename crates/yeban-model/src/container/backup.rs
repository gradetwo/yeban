//! Rotating `.bak`, `.bak.1` .. `.bak.(N-1)` backup files shared by app and MCP saves.

use std::fs::File;
use std::path::{Path, PathBuf};

use super::{ContainerLimits, read_project_document_header_from_reader};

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

/// Return the main project path when `path` names one of its rotating backups
/// (`<name>.yeban.bak` or `<name>.yeban.bak.<N>`), otherwise `None`.
#[must_use]
pub fn project_path_for_backup(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    let (project_name, generation) = if let Some(stem) = file_name.strip_suffix(".bak") {
        (stem, 0usize)
    } else {
        let (stem, suffix) = file_name.rsplit_once(".bak.")?;
        (stem, suffix.parse::<usize>().ok()?)
    };
    if generation == 0 && file_name.ends_with(".bak.0") {
        return None;
    }
    if !project_name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("yeban"))
    {
        return None;
    }
    Some(path.with_file_name(project_name))
}

/// List existing backup generations for `path` in newest-first order (`0..`).
#[must_use]
pub fn list_project_backups(path: &Path, max_generations: usize) -> Vec<PathBuf> {
    (0..max_generations)
        .map(|g| backup_path_for(path, g))
        .filter(|candidate| candidate.is_file())
        .collect()
}

fn staging_backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak.tmp");
    PathBuf::from(name)
}

/// Probe `path` as a readable `.yeban` container (ZIP structure, per-entry CRC,
/// required entries, and project header version gate). Streams non-header entries
/// through a fixed 64 KiB buffer, so validating a backup adds no whole-file copy.
///
/// # Errors
/// Returns the container/IO error text when `path` cannot be read as a `.yeban` container.
pub fn validate_project_container_file(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    read_project_document_header_from_reader(&mut file, &ContainerLimits::default())
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// One pre-existing backup generation that failed container validation during rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptBackup {
    /// Backup path that failed validation.
    pub path: PathBuf,
    /// Generation index (`0` = `.bak`, `k` = `.bak.k`).
    pub generation: usize,
    /// Size in bytes observed before removal was attempted.
    pub bytes: u64,
    /// Container/IO error that disqualified the backup.
    pub error: String,
    /// Whether the corrupt file was removed from the backup chain.
    pub discarded: bool,
}

/// Result of a backup rotation, including any corrupt pre-existing generations it discarded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BackupRotation {
    /// Newest backup written (`<path>.bak`), or `None` when rotation was skipped.
    pub newest: Option<PathBuf>,
    /// Pre-existing backup generations discarded because they were not readable containers.
    pub corrupt_backups: Vec<CorruptBackup>,
}

/// Discard pre-existing backup generations that are not readable `.yeban` containers
/// so corrupt files never get promoted deeper into the recovery chain.
fn discard_corrupt_backups(path: &Path, keep: usize) -> Vec<CorruptBackup> {
    let mut corrupt = Vec::new();
    for generation in 0..keep {
        let candidate = backup_path_for(path, generation);
        if !candidate.is_file() {
            continue;
        }
        let Err(error) = validate_project_container_file(&candidate) else {
            continue;
        };
        let bytes = std::fs::metadata(&candidate)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let discarded = std::fs::remove_file(&candidate).is_ok();
        corrupt.push(CorruptBackup {
            path: candidate,
            generation,
            bytes,
            error,
            discarded,
        });
    }
    corrupt
}

/// Shift surviving valid backups one generation older while closing gaps left by
/// discarded corrupt entries, and drop anything pushed past `keep - 1`.
fn shift_generations(path: &Path, keep: usize, valid: &[(usize, PathBuf)]) {
    // `valid` is newest-first. A leading contiguous prefix (gen == index) moves
    // upward by one (must be processed newest-to-oldest of that prefix); after
    // the first hole every source gen is >= target gen (processed oldest-to-newest
    // so downward/equal moves never clobber an unprocessed source).
    let first_hole = valid
        .iter()
        .enumerate()
        .position(|(index, (generation, _))| *generation != index)
        .unwrap_or(valid.len());
    for (index, (generation, source)) in valid.iter().enumerate().skip(first_hole) {
        let target_generation = index + 1;
        if target_generation >= keep {
            let _ = std::fs::remove_file(source);
            continue;
        }
        if target_generation != *generation {
            let _ = std::fs::rename(source, backup_path_for(path, target_generation));
        }
    }
    for index in (0..first_hole).rev() {
        let (_, source) = &valid[index];
        let target_generation = index + 1;
        if target_generation >= keep {
            let _ = std::fs::remove_file(source);
            continue;
        }
        let _ = std::fs::rename(source, backup_path_for(path, target_generation));
    }
}

fn rotate_project_backups_inner(
    path: &Path,
    keep: usize,
    hard_link: bool,
) -> std::io::Result<BackupRotation> {
    if keep == 0 {
        return Ok(BackupRotation::default());
    }
    let is_project = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yeban"));
    if !is_project || !path.is_file() {
        return Ok(BackupRotation::default());
    }
    let staged = staging_backup_path(path);
    let _ = std::fs::remove_file(&staged);
    if !hard_link {
        if let Err(err) = std::fs::copy(path, &staged) {
            let _ = std::fs::remove_file(&staged);
            return Err(err);
        }
    } else if std::fs::hard_link(path, &staged).is_err()
        && let Err(err) = std::fs::copy(path, &staged)
    {
        let _ = std::fs::remove_file(&staged);
        return Err(err);
    }
    let corrupt_backups = discard_corrupt_backups(path, keep);
    let corrupt_paths: std::collections::BTreeSet<&Path> = corrupt_backups
        .iter()
        .filter(|entry| !entry.discarded)
        .map(|entry| entry.path.as_path())
        .collect();
    let valid: Vec<(usize, PathBuf)> = (0..keep)
        .filter_map(|generation| {
            let candidate = backup_path_for(path, generation);
            (candidate.is_file() && !corrupt_paths.contains(candidate.as_path()))
                .then_some((generation, candidate))
        })
        .collect();
    shift_generations(path, keep, &valid);
    let newest = backup_path_for(path, 0);
    if let Err(err) = std::fs::rename(&staged, &newest) {
        let _ = std::fs::remove_file(&staged);
        return Err(err);
    }
    Ok(BackupRotation {
        newest: Some(newest),
        corrupt_backups,
    })
}

/// Rotate existing backup files and copy the current `.yeban` file into `<path>.bak`.
///
/// Stages the copy into `<path>.bak.tmp` BEFORE shifting older generations so an I/O
/// failure (e.g. disk full) never drops the oldest backup or leaves a truncated `.bak`.
/// Pre-existing backup generations are validated as readable `.yeban` containers first;
/// unreadable generations are discarded (and reported in [`BackupRotation::corrupt_backups`])
/// instead of being promoted deeper into the chain.
///
/// Only acts when `path` is an existing regular file with extension `.yeban` and
/// `keep > 0`.
///
/// # Errors
/// Returns an I/O error when staging or renaming the new `.bak` fails.
pub fn rotate_project_backups(path: &Path, keep: usize) -> std::io::Result<BackupRotation> {
    rotate_project_backups_inner(path, keep, false)
}

/// Rotate existing backup files and link (falling back to staged copy) the current `.yeban`
/// file into `<path>.bak`. ONLY safe when the caller replaces `path` atomically via temp-file
/// rename (never truncating `path` in place). Corrupt pre-existing backups are discarded and
/// reported exactly like [`rotate_project_backups`].
///
/// # Errors
/// Returns an I/O error when staging or renaming the new `.bak` fails.
pub fn rotate_project_backups_for_atomic_replace(
    path: &Path,
    keep: usize,
) -> std::io::Result<BackupRotation> {
    rotate_project_backups_inner(path, keep, true)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_BACKUP_GENERATIONS, backup_path_for, list_project_backups, project_path_for_backup,
        rotate_project_backups, rotate_project_backups_for_atomic_replace,
        validate_project_container_file,
    };
    use std::collections::BTreeMap;

    fn container(version: &str) -> Vec<u8> {
        crate::container::write_project_container(
            &crate::project::YebanProjectV1::default(),
            version.as_bytes(),
            &BTreeMap::new(),
        )
        .expect("valid container")
    }

    #[test]
    fn backup_path_roundtrip_recognizes_generations() {
        let dir = std::path::Path::new("/tmp/yeban-project.yeban");
        assert_eq!(
            project_path_for_backup(&backup_path_for(dir, 0)),
            Some(dir.to_path_buf())
        );
        assert_eq!(
            project_path_for_backup(&backup_path_for(dir, 3)),
            Some(dir.to_path_buf())
        );
        assert_eq!(project_path_for_backup(dir), None);
        assert_eq!(
            project_path_for_backup(std::path::Path::new("/tmp/x.bak")),
            None
        );
    }

    #[test]
    fn rotate_project_backups_keeps_bounded_generations_newest_first() {
        let dir = std::env::temp_dir().join(format!("yeban-bak-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");

        for version in 1..=6 {
            if project.is_file() {
                let res = rotate_project_backups(&project, 3).expect("rotate");
                assert_eq!(res.newest, Some(backup_path_for(&project, 0)));
                assert!(res.corrupt_backups.is_empty());
            }
            std::fs::write(&project, container(&format!("v{version}"))).expect("write");
        }
        let backups = list_project_backups(&project, DEFAULT_BACKUP_GENERATIONS);
        assert_eq!(
            backups.len(),
            3,
            "only 3 generations should remain: {backups:?}"
        );
        assert_eq!(std::fs::read(&backups[0]).unwrap(), container("v5"));
        assert_eq!(std::fs::read(&backups[1]).unwrap(), container("v4"));
        assert_eq!(std::fs::read(&backups[2]).unwrap(), container("v3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_replace_rotation_preserves_previous_backup_and_cleans_staging() {
        let dir = std::env::temp_dir().join(format!("yeban-bak-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");
        std::fs::write(&project, container("v1")).expect("write v1");
        rotate_project_backups_for_atomic_replace(&project, 3).expect("rotate 1");
        let temp = dir.join("song.yeban.tmp");
        std::fs::write(&temp, container("v2")).expect("write v2");
        std::fs::rename(&temp, &project).expect("rename v2");
        assert_eq!(
            std::fs::read(backup_path_for(&project, 0)).unwrap(),
            container("v1")
        );
        rotate_project_backups_for_atomic_replace(&project, 3).expect("rotate 2");
        std::fs::write(&temp, container("v3")).expect("write v3");
        std::fs::rename(&temp, &project).expect("rename v3");
        let backups = list_project_backups(&project, DEFAULT_BACKUP_GENERATIONS);
        assert_eq!(backups.len(), 2);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), container("v2"));
        assert_eq!(std::fs::read(&backups[1]).unwrap(), container("v1"));
        assert!(!dir.join("song.yeban.bak.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_bak_is_discarded_and_not_promoted_while_valid_siblings_stay_compact() {
        let dir = std::env::temp_dir().join(format!("yeban-bak-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let project = dir.join("song.yeban");
        std::fs::write(&project, container("main")).expect("write main");
        std::fs::write(backup_path_for(&project, 0), b"POISONED-BACKUP").expect("poison .bak");
        std::fs::write(backup_path_for(&project, 1), container("older-valid"))
            .expect("write .bak.1");

        let rotation = rotate_project_backups_for_atomic_replace(&project, 4).expect("rotate");
        assert_eq!(rotation.corrupt_backups.len(), 1);
        let discarded = &rotation.corrupt_backups[0];
        assert_eq!(discarded.generation, 0);
        assert!(discarded.discarded);
        assert!(discarded.error.contains("EocdNotFound") || !discarded.error.is_empty());

        let backups = list_project_backups(&project, 4);
        assert_eq!(
            backups,
            vec![backup_path_for(&project, 0), backup_path_for(&project, 1)],
            "chain must stay compact after dropping corrupt .bak"
        );
        assert!(validate_project_container_file(&backups[0]).is_ok());
        assert_eq!(std::fs::read(&backups[0]).unwrap(), container("main"));
        assert_eq!(
            std::fs::read(&backups[1]).unwrap(),
            container("older-valid")
        );
        assert!(!dir.join("song.yeban.bak.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
