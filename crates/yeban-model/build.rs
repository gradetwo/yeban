//! 把**本次构建**的身份注入 `yeban-model`（T-FIX-2002211）。
//!
//! `writer_version` 之前只是 `env!("CARGO_PKG_VERSION")`，而工作区包版本恒为
//! `0.0.1` ⇒ 所有构建写出的工程字节完全相同，无法诊断“这份工程是哪个版本写的”。
//! 本脚本按以下顺序取一个 semver build metadata 令牌：
//!
//! 1. `YEBAN_BUILD_ID`（CI 可显式钉住，便于复现构建）；
//! 2. 仓库 `.git` 里的 HEAD 短 SHA（普通克隆与 linked worktree 都支持）；
//! 3. `unknown`（源码包没有 `.git` 时的诚实回退）。
//!
//! 只读取文件，不调用 `git`：构建环境可能没有 git，且读 HEAD 足够拿到提交身份。

use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=YEBAN_BUILD_ID");
    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("Cargo 必须提供 CARGO_MANIFEST_DIR"),
    );
    let package_version =
        std::env::var("CARGO_PKG_VERSION").expect("Cargo 必须提供 CARGO_PKG_VERSION");
    let build_id = std::env::var("YEBAN_BUILD_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| git_head_short(&manifest_dir))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=YEBAN_BUILD_VERSION={package_version}+{build_id}");
}

/// 定位仓库的 git 目录：普通克隆是 `.git/`，linked worktree 是 `.git` 文件。
fn git_dir(manifest_dir: &Path) -> Option<PathBuf> {
    let dot_git = manifest_dir.join("../../.git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    let path = Path::new(target);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        dot_git.parent()?.join(path)
    };
    resolved.is_dir().then_some(resolved)
}

/// linked worktree 的 refs 在 `commondir` 指向的共享仓库里。
fn common_git_dir(git_dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git_dir.join("commondir")).ok()?;
    let target = text.trim();
    let path = Path::new(target);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        git_dir.join(path)
    };
    resolved.is_dir().then_some(resolved)
}

fn read_ref(git_dir: &Path, common_dir: Option<&Path>, reference: &str) -> Option<String> {
    let mut candidates = vec![git_dir.join(reference)];
    if let Some(common) = common_dir {
        candidates.push(common.join(reference));
    }
    for path in candidates {
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(sha) = fs::read_to_string(&path) {
                let sha = sha.trim();
                if !sha.is_empty() {
                    return Some(sha.to_owned());
                }
            }
        }
    }
    // 已打包的 refs（`git gc` 之后常见）。
    for dir in std::iter::once(git_dir).chain(common_dir) {
        let packed = dir.join("packed-refs");
        if !packed.exists() {
            continue;
        }
        println!("cargo:rerun-if-changed={}", packed.display());
        if let Ok(text) = fs::read_to_string(&packed) {
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let Some((sha, name)) = line.split_once(' ') else {
                    continue;
                };
                if name == reference {
                    return Some(sha.to_owned());
                }
            }
        }
    }
    None
}

fn git_head_short(manifest_dir: &Path) -> Option<String> {
    let git_dir = git_dir(manifest_dir)?;
    let head_path = git_dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head_path.display());
    let head = fs::read_to_string(&head_path).ok()?;
    let head = head.trim();
    let commit = if let Some(reference) = head.strip_prefix("ref:") {
        read_ref(
            &git_dir,
            common_git_dir(&git_dir).as_deref(),
            reference.trim(),
        )?
    } else {
        head.to_owned()
    };
    let short: String = commit.chars().take(12).collect();
    if short.len() >= 7 && short.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("g{short}"))
    } else {
        None
    }
}
