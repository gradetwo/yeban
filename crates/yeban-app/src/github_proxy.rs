//! GitHub 代理加速（GH-PROXY）。
//!
//! 国内网络访问 GitHub 音源/资源常超时或龟速。本模块在**发起 HTTP 请求前**
//! 把 GitHub 系 URL 前置一层公共加速代理域名（gh-proxy.org / gh-proxy.com），
//! 由代理节点在境外回源并流式回传，规避跨境链路问题。
//!
//! 设计约束：
//! - **纯函数、零 I/O**：[`accelerate`] / [`accelerate_into`] 只做字符串判断与拼接，
//!   开关状态由调用方从 [`crate::settings`] 读入后传入。便于单测钉死改写规则。
//! - **幂等**：已经是代理前缀的 URL 不再重复加；非 GitHub 域名（如 archive.org、
//!   本地镜像、`file://`）原样返回，绝不改写用户自定义的直连源。
//! - **域名白名单**：只加速 GitHub 官方域名，避免把任意第三方 URL 偷偷送过代理。
//! - **默认关闭**：代理是可选的网络优化，是否启用由用户在设置菜单里决定。

use crate::settings;

/// 主代理域名（文档主推，直链加速稳定）。
pub const GH_PROXY_PRIMARY: &str = "https://gh-proxy.org/";
/// 备用代理域名（主域名异常时可切换；两个域名互为镜像）。
pub const GH_PROXY_FALLBACK: &str = "https://gh-proxy.com/";

/// 需要加速的 GitHub 官方域名后缀（小写、不含端口）。
///
/// 覆盖：仓库页/release/archive（github.com）、raw 资源、media（demo 用的
/// media.githubusercontent.com）、codeload（源码归档）、gist、API、静态资产。
const GITHUB_HOSTS: [&str; 8] = [
    "github.com",
    "raw.githubusercontent.com",
    "media.githubusercontent.com",
    "codeload.github.com",
    "gist.githubusercontent.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "githubusercontent.com",
];

/// 该 URL 是否指向 GitHub 官方域名（用于决定是否加速）。
///
/// 解析 `scheme://host/...` 的 host 部分，逐字（含边界）匹配白名单；
/// `raw.github.com`（历史域名）、`gist.github.com` 也在 github.com 后缀覆盖内。
#[must_use]
pub fn is_github_url(url: &str) -> bool {
    let Some(rest) = url.split_once("://").map(|(_, rest)| rest) else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .split('@')
        .next_back()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    GITHUB_HOSTS
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

/// URL 是否已经带过代理前缀（幂等保护）。
fn already_proxied(url: &str) -> bool {
    url.to_ascii_lowercase().starts_with(GH_PROXY_PRIMARY)
        || url.to_ascii_lowercase().starts_with(GH_PROXY_FALLBACK)
}

/// 在开关打开时把 GitHub URL 前置代理域名；否则原样返回。
///
/// 这是**默认主域名**版本（[`GH_PROXY_PRIMARY`]）。
#[must_use]
pub fn accelerate(url: &str, enabled: bool) -> String {
    accelerate_into(url, enabled, GH_PROXY_PRIMARY)
}

/// 同上，但可指定代理域名前缀（[`GH_PROXY_PRIMARY`] / [`GH_PROXY_FALLBACK`]）。
///
/// 规则：
/// - `enabled == false` ⇒ 原样；
/// - 非 GitHub 域名 ⇒ 原样；
/// - 已带代理前缀 ⇒ 原样（幂等）；
/// - 否则 ⇒ `{proxy_prefix}{original_url}`（保留原始 `https://`）。
#[must_use]
pub fn accelerate_into(url: &str, enabled: bool, proxy_prefix: &str) -> String {
    if !enabled || already_proxied(url) || !is_github_url(url) {
        return url.to_owned();
    }
    // 保证代理前缀恰好以一个 `/` 结尾：`https://gh-proxy.org/` + `https://github.com/...`。
    // ⚠ 不能 trim 掉斜杠——否则拼出 `https://gh-proxy.orghttps://...`（无效 URL）。
    let mut prefix = proxy_prefix.to_owned();
    while prefix.ends_with('/') {
        prefix.pop();
    }
    format!("{prefix}/{url}")
}

/// 从持久化设置读取「GitHub 代理加速」开关（默认关闭）。
#[must_use]
pub fn enabled_from_settings() -> bool {
    settings::resolve_github_proxy(settings::load().github_proxy)
}

/// 根据当前设置加速一个 URL（下载执行点的便捷入口）。
#[must_use]
pub fn accelerate_if_enabled(url: &str) -> String {
    accelerate(url, enabled_from_settings())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = "https://github.com/owner/repo/releases/download/v1.0/piano.zip";
    const RAW: &str = "https://raw.githubusercontent.com/owner/repo/main/catalog.json";
    const MEDIA: &str =
        "https://media.githubusercontent.com/media/owner/repo/main/demos/song/yeban.yeban";

    #[test]
    fn github_urls_are_recognised() {
        for url in [
            RELEASE,
            RAW,
            MEDIA,
            "https://codeload.github.com/owner/repo/zip/refs/heads/main",
            "https://api.github.com/repos/owner/repo/releases/latest",
            "https://gist.githubusercontent.com/u/abc/raw/file.txt",
            "https://objects.githubusercontent.com/x/y",
        ] {
            assert!(is_github_url(url), "应识别为 GitHub URL: {url}");
        }
    }

    #[test]
    fn non_github_urls_are_left_alone() {
        for url in [
            "https://archive.org/download/piano/piano.zip",
            "https://example.com/file.zip",
            "file:///tmp/local.sfz",
        ] {
            assert!(!is_github_url(url), "不应识别为 GitHub URL: {url}");
            assert_eq!(accelerate(url, true), url);
        }
    }

    #[test]
    fn disabled_keeps_original() {
        assert_eq!(accelerate(RELEASE, false), RELEASE);
    }

    #[test]
    fn enabled_prepends_primary_proxy() {
        assert_eq!(
            accelerate(RELEASE, true),
            format!("{GH_PROXY_PRIMARY}{RELEASE}")
        );
        assert_eq!(accelerate(RAW, true), format!("{GH_PROXY_PRIMARY}{RAW}"));
        assert_eq!(
            accelerate(MEDIA, true),
            format!("{GH_PROXY_PRIMARY}{MEDIA}")
        );
    }

    #[test]
    fn fallback_domain_is_respected() {
        assert_eq!(
            accelerate_into(RELEASE, true, GH_PROXY_FALLBACK),
            format!("{GH_PROXY_FALLBACK}{RELEASE}")
        );
    }

    #[test]
    fn already_proxied_url_is_idempotent() {
        let once = accelerate(RELEASE, true);
        assert_eq!(accelerate(&once, true), once);
        let fallback = accelerate_into(RELEASE, true, GH_PROXY_FALLBACK);
        assert_eq!(accelerate(&fallback, true), fallback);
    }
}
