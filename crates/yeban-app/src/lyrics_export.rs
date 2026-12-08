//! `--export-lyrics <path.lrc>` —— 歌词时间轴的**批处理出口**。

use std::path::{Path, PathBuf};

use yeban_model::YebanProjectV1;

use crate::save::{SaveError, SaveReport, write_file_atomically};

/// 导出成功后回执行的第一段（稳定前缀，判据与脚本据此切片）。
pub const RECEIPT_PREFIX: &str = "exported-lyrics:";

/// 一次导出的实测读数（回执行的**唯一**来源：⛔ 不从入参抄）。
#[derive(Debug)]
pub struct LyricsExportReport {
    /// 实际落点（`write_file_atomically` 报的那个路径）。
    pub path: PathBuf,
    /// 实际字节数。
    pub bytes: usize,
    /// 实际写出的歌词行数（无词工程 ⇒ 0）。
    pub lines: usize,
}

impl LyricsExportReport {
    /// 回执行（**一行**，字段顺序即契约）。
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{RECEIPT_PREFIX} path={} bytes={} lines={}",
            self.path.display(),
            self.bytes,
            self.lines,
        )
    }
}

/// 导出失败的两种来源（退出码由 `cli::CliError` 统一给：都是 `EXIT_EXPORT`）。
#[derive(Debug)]
pub enum LyricsExportError {
    /// LRC 文本算不出来（病态 BPM 等 —— 已校验的工程不会走到这里）。
    Convert {
        /// 模型层的原样裁决。
        reason: String,
    },
    /// 落盘失败。
    Save {
        /// 目标路径。
        path: PathBuf,
        /// 落盘层原样裁决。
        source: SaveError,
    },
}

impl core::fmt::Display for LyricsExportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Convert { reason } => write!(formatter, "{reason}"),
            Self::Save { path, source } => {
                write!(formatter, "写入 `{}` 失败: {source}", path.display())
            }
        }
    }
}

/// 把工程的歌词时间轴算成 LRC 并**原子**落盘，返回实测读数。
pub fn export_lyrics(
    project: &YebanProjectV1,
    path: &Path,
) -> Result<LyricsExportReport, LyricsExportError> {
    let lrc = yeban_model::lyrics::lyrics_to_lrc_converged(project, None).map_err(|error| {
        LyricsExportError::Convert {
            reason: error.to_string(),
        }
    })?;
    let lines = yeban_model::lyrics::converged_lyric_lines(project)
        .map_err(|error| LyricsExportError::Convert {
            reason: error.to_string(),
        })?
        .len();
    let report: SaveReport =
        write_file_atomically(lrc.as_bytes(), path).map_err(|source| LyricsExportError::Save {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(LyricsExportReport {
        path: report.path,
        bytes: report.bytes,
        lines,
    })
}
