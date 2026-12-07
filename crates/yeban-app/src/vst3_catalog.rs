//! VST3 精选目录（T-FIX-1001 第二期）。
//!
//! 目录数据来自 gradetwo/yeban-extras 的 plugins/plugins.json（格式见同仓
//! plugins.schema.json）；本 crate 内置一份快照，离线可用，下载始终走厂商官方地址，
//! ⛔ 本项目不分发任何插件二进制。
//!
//! 口径：
//! - 只收免费/开源；downloads 只写厂商真正提供的平台；
//! - 安装 = 从官方 URL 下载到用户选择的目录，进度/成功/失败全部可见（响亮回执）；
//! - 入口只在 GUI（MCP 与 TUI 不接 VST3）。

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 内置目录快照（与 extras 的 plugins.json 逐字同步；更新时整文件替换）。
pub const CATALOG_JSON: &str = include_str!("../assets/vst3-catalog.json");

/// 十类之一。
pub const CATEGORIES: [&str; 10] = [
    "synthesizer",
    "sampler",
    "drum-machine",
    "reverb",
    "delay",
    "eq",
    "compressor",
    "distortion",
    "modulation",
    "mastering",
];

/// 双语简介。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Intro {
    /// 中文简介（必填；校验要求非空）。
    pub zh: String,
    /// 英文简介（必填；校验要求非空）。
    pub en: String,
}

/// 某平台的下载项。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Download {
    /// 该平台安装包的官方下载地址（必填，必须是 https 地址）。
    pub url: String,
    /// 该平台提供的插件格式（如 `VST3`、`AU`；必填，至少一项）。
    pub formats: Vec<String>,
    #[serde(default)]
    /// 安装包大小（字节；缺省为 `None`，表示厂商未给出；有值时须 ≥ 0）。
    pub size_bytes: Option<u64>,
    #[serde(default)]
    /// 安装包的 SHA-256 校验值（64 位小写十六进制；缺省为 `None`，表示厂商未给出）。
    pub sha256: Option<String>,
}

/// 目录条目。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Entry {
    /// 插件唯一标识（kebab-case，如 `vital`；校验要求唯一）。
    pub id: String,
    /// 插件显示名（如 `Vital`；必填，非空；参与关键字检索）。
    pub name: String,
    /// 开发者或厂商名（如 `Matt Tytel`；必填，非空；参与关键字检索）。
    pub developer: String,
    /// 所属类别，十类之一（`synthesizer`、`sampler`、`drum-machine`、`reverb`、`delay`、`eq`、`compressor`、`distortion`、`modulation`、`mastering`；参与关键字检索）。
    pub category: String,
    /// 许可证名（如 `GPL-3.0`；必填，非空）。
    pub license: String,
    #[serde(default)]
    /// 许可证全文地址（须是 https 地址；缺省为 `None`，表示未给出）。
    pub license_url: Option<String>,
    /// 厂商发布的版本号（字符串或 `null`；JSON 里必填，`null` 表示厂商未注明版本，界面显示“未注明”）。
    pub version: Option<String>,
    /// 插件官网首页（必填，必须是 https 地址）。
    pub homepage: String,
    /// 厂商下载页（必填，必须是 https 地址；官方未给直链时指向下载页，见 `notes`）。
    pub download_page: String,
    /// 双语简介（中英必填，校验要求均非空）。
    pub intro: Intro,
    /// 按平台分的下载项（键为 `windows`／`macos`／`linux`，至少一个平台；校验要求每个地址 https 且格式非空）。
    pub downloads: BTreeMap<String, Download>,
    /// 是否可免费使用（目录只收免费／开源插件）。
    pub free_use: bool,
    /// 使用前是否须在厂商处注册／登录账号（如 Vital 须免费账号）。
    pub registration_required: bool,
    #[serde(default)]
    /// 注册／登录相关的人话说明（如“需免费 Vital 账号，首次启动须登录”；缺省为 `None`）。
    pub registration_note: Option<String>,
    #[serde(default)]
    /// 补充说明（如官方未给直链安装包、下载页跳转等；缺省为 `None`）。
    pub notes: Option<String>,
    #[serde(default)]
    /// 检索关键词（如 `wavetable`；缺省为空，参与关键字检索）。
    pub tags: Vec<String>,
}

/// 顶层目录。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Catalog {
    /// 目录格式版本（整数，≥ 1；当前快照为 1）。
    pub version: u32,
    /// 目录快照更新日期（`YYYY-MM-DD`，如 `2026-11-28`）。
    pub updated: String,
    /// 目录条目列表（至少一条；校验要求 id 唯一）。
    pub plugins: Vec<Entry>,
}

impl Catalog {
    /// 解析内置快照并校验；格式错误必须响亮（Err 带字段级原因）。
    ///
    /// # Errors
    ///
    /// JSON 解析失败或校验发现问题时返回人读错误串。
    pub fn load_builtin() -> Result<Self, String> {
        let catalog: Self = serde_json::from_str(CATALOG_JSON)
            .map_err(|error| format!("VST3 目录 JSON 解析失败: {error}"))?;
        let problems = catalog.validate();
        if problems.is_empty() {
            Ok(catalog)
        } else {
            Err(format!("VST3 目录校验失败: {}", problems.join("; ")))
        }
    }

    /// 字段级校验：id 唯一且 kebab-case、类别在白名单、许可与简介非空、
    /// 至少一个平台、URL 必须 https。
    #[must_use]
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.plugins.is_empty() {
            problems.push("plugins 为空".to_owned());
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.plugins {
            let id = entry.id.as_str();
            if !seen.insert(id.to_owned()) {
                problems.push(format!("{id}: id 重复"));
            }
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                || id.starts_with('-')
                || id.ends_with('-')
                || id.contains("--")
            {
                problems.push(format!("{id}: id 必须是 kebab-case"));
            }
            if !CATEGORIES.contains(&entry.category.as_str()) {
                problems.push(format!("{id}: 未知类别 {}", entry.category));
            }
            if entry.license.trim().is_empty() {
                problems.push(format!("{id}: license 为空"));
            }
            if entry.intro.zh.trim().is_empty() || entry.intro.en.trim().is_empty() {
                problems.push(format!("{id}: intro 必须中英都有"));
            }
            if entry.downloads.is_empty() {
                problems.push(format!("{id}: downloads 至少一个平台"));
            }
            for (os, download) in &entry.downloads {
                if !["windows", "macos", "linux"].contains(&os.as_str()) {
                    problems.push(format!("{id}: 未知平台 {os}"));
                }
                if !download.url.starts_with("https://") {
                    problems.push(format!("{id}/{os}: 下载地址必须 https"));
                }
                if download.formats.is_empty() {
                    problems.push(format!("{id}/{os}: formats 为空"));
                }
                if let Some(sha) = &download.sha256
                    && (sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    problems.push(format!("{id}/{os}: sha256 不是 64 位十六进制"));
                }
            }
            if !entry.homepage.starts_with("https://") {
                problems.push(format!("{id}: homepage 必须 https"));
            }
        }
        problems
    }

    /// 关键字检索：大小写不敏感，命中 name / developer / category / tags。
    /// 空串返回全部（保持目录顺序 ⇒ 界面稳定）。
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&Entry> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.plugins.iter().collect();
        }
        self.plugins
            .iter()
            .filter(|entry| {
                entry.name.to_lowercase().contains(&needle)
                    || entry.developer.to_lowercase().contains(&needle)
                    || entry.category.to_lowercase().contains(&needle)
                    || entry
                        .tags
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// 按 id 取条目。
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.plugins.iter().find(|entry| entry.id == id)
    }
}

/// 当前平台键（windows / macos / linux）。
#[must_use]
pub fn host_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// 安装目标：官方地址 + 保存文件名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    /// 官方下载地址（取自该平台 `Download.url`，必须是 https 地址）。
    pub url: String,
    /// 保存文件名（取自下载地址的最后一段，去除 `?`／`#` 后缀；地址无可用文件名时退化为 `{id}-{platform}.zip`）。
    pub file_name: String,
}

/// 为某条目/平台算安装目标；该平台没有构建时返回 None（界面必须响亮说无此平台）。
#[must_use]
pub fn install_target(entry: &Entry, platform: &str) -> Option<InstallTarget> {
    let download = entry.downloads.get(platform)?;
    let file_name = download
        .url
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty() && name.contains('.'))
        .map_or_else(
            || format!("{}-{platform}.zip", entry.id),
            |name| name.split(['?', '#']).next().unwrap_or(name).to_owned(),
        );
    Some(InstallTarget {
        url: download.url.clone(),
        file_name,
    })
}

/// 下载失败的人读回执（GUI 直接显示，⛔ 不吞）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFailure {
    /// 下载失败的人话回执（带 URL 与原因，GUI 直接显示，不吞掉）。
    pub message: String,
}

/// VST3 下载进度投递节流（T-FIX-2014203 / LAT-U15）：两次投递至少隔 100ms，
/// 或进度前进 ≥1 个百分点就立刻投递。终态（成功/失败）由下载线程结束后的
/// 另一次 `invoke_from_event_loop` 单独投递，不经过这道门。
pub const VST3_DOWNLOAD_PROGRESS_INTERVAL_MS: u64 = 100;

/// VST3 下载进度是否值得投递一次（纯函数，合成时间可测）。
///
/// 规则与 `sound_library::should_emit_progress` 同形：百分点变化立刻发，
/// 否则至少隔 [`VST3_DOWNLOAD_PROGRESS_INTERVAL_MS`] 再发。
#[must_use]
pub fn should_emit_vst3_download_progress(
    percent: i32,
    last_percent: i32,
    elapsed_ms: u128,
) -> bool {
    percent != last_percent || elapsed_ms >= u128::from(VST3_DOWNLOAD_PROGRESS_INTERVAL_MS)
}

/// 从官方地址下载安装包到 dir：.part → 成功改名，失败删除半成品并返回响亮原因。
///
/// # Errors
///
/// HTTP 非 2xx、网络错误、落盘错误都会返回带 URL 与原因的 InstallFailure。
pub fn download_installer<F>(
    target: &InstallTarget,
    dir: &Path,
    mut progress: F,
) -> Result<PathBuf, InstallFailure>
where
    F: FnMut(u64, Option<u64>),
{
    std::fs::create_dir_all(dir).map_err(|error| InstallFailure {
        message: format!("创建下载目录 {} 失败: {error}", dir.display()),
    })?;
    let final_path = dir.join(&target.file_name);
    let part = final_path.with_extension(format!(
        "{}.part",
        final_path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("download")
    ));
    let response = ureq::get(&target.url)
        .call()
        .map_err(|error| InstallFailure {
            message: format!("下载失败（{}）: {error}", target.url),
        })?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(&part).map_err(|error| InstallFailure {
        message: format!("写入 {} 失败: {error}", part.display()),
    })?;
    let mut received = 0_u64;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => {
                let _ = std::fs::remove_file(&part);
                return Err(InstallFailure {
                    message: format!("下载中断（{}）: {error}", target.url),
                });
            }
        };
        if let Err(error) = file.write_all(&buffer[..read]) {
            let _ = std::fs::remove_file(&part);
            return Err(InstallFailure {
                message: format!("写入 {} 失败: {error}", part.display()),
            });
        }
        received += read as u64;
        progress(received, total);
    }
    file.flush().map_err(|error| InstallFailure {
        message: format!("落盘 {} 失败: {error}", part.display()),
    })?;
    drop(file);
    std::fs::rename(&part, &final_path).map_err(|error| InstallFailure {
        message: format!("改名 {} 失败: {error}", final_path.display()),
    })?;
    Ok(final_path)
}

/// 界面行（GUI 只读标量/数组，避免把结构体搬进 Slint）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRow {
    /// 插件唯一标识（取自 `Entry.id`）。
    pub id: String,
    /// 行标题（`{name} · {developer}`）。
    pub title: String,
    /// 行元信息（`{category} · {license} · v{version}`，版本未注明时写“未注明”）。
    pub meta: String,
    /// 可用平台（`downloads` 的键映射为 `Win`／`macOS`／`Linux`，以 ` / ` 连接）。
    pub platforms: String,
}

/// 把检索结果压成界面行。
#[must_use]
pub fn rows(entries: &[&Entry]) -> Vec<CatalogRow> {
    entries
        .iter()
        .map(|entry| CatalogRow {
            id: entry.id.clone(),
            title: format!("{} · {}", entry.name, entry.developer),
            meta: format!(
                "{} · {} · v{}",
                entry.category,
                entry.license,
                entry.version.as_deref().unwrap_or("未注明")
            ),
            platforms: entry
                .downloads
                .keys()
                .map(|os| match os.as_str() {
                    "windows" => "Win",
                    "macos" => "macOS",
                    "linux" => "Linux",
                    _ => "?",
                })
                .collect::<Vec<_>>()
                .join(" / "),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_parses_and_validates() {
        let catalog = Catalog::load_builtin().expect("内置目录必须可解析且通过校验");
        assert!(
            catalog.plugins.len() >= 26,
            "首批至少 26 条，实测 {}",
            catalog.plugins.len()
        );
        let categories: std::collections::BTreeSet<&str> = catalog
            .plugins
            .iter()
            .map(|entry| entry.category.as_str())
            .collect();
        assert_eq!(categories.len(), 10, "十类必须全覆盖: {categories:?}");
        assert_eq!(catalog.updated, "2026-11-28");
    }

    #[test]
    fn search_matches_name_developer_category_and_tags() {
        let catalog = Catalog::load_builtin().expect("目录");
        let reverbs = catalog.search("reverb");
        assert!(
            reverbs
                .iter()
                .any(|entry| entry.id == "valhalla-supermassive"),
            "reverb 检索必须命中 Valhalla Supermassive"
        );
        let by_dev = catalog.search("voxengo");
        assert!(
            by_dev.len() >= 3,
            "Voxengo 至少 3 条，实测 {}",
            by_dev.len()
        );
        let by_tag = catalog.search("wavetable");
        assert!(by_tag.iter().any(|entry| entry.id == "vital"));
        assert_eq!(catalog.search("").len(), catalog.plugins.len());
        assert!(catalog.search("no-such-plugin").is_empty());
    }

    #[test]
    fn install_target_is_absent_for_platforms_the_vendor_does_not_ship() {
        let catalog = Catalog::load_builtin().expect("目录");
        let sforzando = catalog.get("sforzando").expect("sforzando");
        assert!(
            install_target(sforzando, "linux").is_none(),
            "sforzando 没有 Linux 构建，必须响亮返回 None"
        );
        let target = install_target(sforzando, "windows").expect("windows 目标");
        assert!(target.url.starts_with("https://"));
        assert_eq!(install_target(sforzando, "beos"), None);
    }

    #[test]
    fn download_failure_carries_a_loud_receipt() {
        let target = InstallTarget {
            url: "https://127.0.0.1:1/never.zip".to_owned(),
            file_name: "never.zip".to_owned(),
        };
        let dir = std::env::temp_dir().join("yeban-vst3-catalog-test");
        let failure = download_installer(&target, &dir, |_, _| {}).expect_err("必须失败");
        assert!(
            failure.message.contains("下载失败") && failure.message.contains("127.0.0.1:1"),
            "失败回执必须带 URL 与原因，实测 {}",
            failure.message
        );
        assert!(!dir.join("never.zip").exists(), "失败不得留下目标文件");
    }

    /// T-FIX-2014203 / LAT-U15 判据：VST3 下载进度节流门 —— 百分点变化立刻发，
    /// 否则至少隔 100ms；合成时间钉边界。
    #[test]
    fn vst3_download_progress_emit_is_throttled_by_percent_or_time() {
        // 百分点变化 ⇒ 立刻发（哪怕刚发过）；首发（last = -1）也立刻发。
        assert!(should_emit_vst3_download_progress(11, 10, 0));
        assert!(should_emit_vst3_download_progress(0, -1, 0));
        // 百分点没变且时间未到 ⇒ 不发（这正是无节流时洪泛的根源）。
        assert!(!should_emit_vst3_download_progress(10, 10, 0));
        assert!(!should_emit_vst3_download_progress(10, 10, 99));
        // 到了 100ms ⇒ 发。
        assert!(should_emit_vst3_download_progress(10, 10, 100));
        assert!(should_emit_vst3_download_progress(10, 10, 500));
    }
}
