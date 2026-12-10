//! 软件 GL 上的渲染后端选择（T-FIX-2016191，T-FIX-2016302 返工裁决 3364）。
//!
//! 背景：本机（无 DRM 渲染节点 ⇒ Mesa 只能落到 llvmpipe）跑 43 轨 / 4802 片段工程时，
//! Slint 默认的 GL 后端每帧重绘整窗：`frame.paint` p50 39 ms、帧间隔 p50 49 ms
//! （≈20 fps），播放头可见更新只有 20 Hz；同一个二进制加 `SLINT_BACKEND=winit-software`
//! 后是 63 次/秒（顶到 60 fps）。软件渲染器按脏区增量重绘，这里选它。
//!
//! 只影响"GL 实际是软件光栅"的机器：真 GPU 机器有 DRM 渲染节点，保持默认 GL；
//! 显式给了 `SLINT_BACKEND` 的用户一律不覆盖。
//!
//! 返工（裁决 3364）：缺 DRM 推断仅限 Linux。`/dev/dri` 只在 Linux 上存在，
//! Windows/macOS 上读不到渲染节点不代表没有真 GPU；非 Linux 上缺 DRM
//! 不得推断软件 GL，必须保持原渲染器选择。环境已声明软件 GL
//! （`LIBGL_ALWAYS_SOFTWARE`/`GALLIUM_DRIVER`）与平台无关，仍按原规则处理。

/// 用户可显式指定渲染后端的变量（Slint 原生读取）。
pub const BACKEND_ENV: &str = "SLINT_BACKEND";

/// Slint 的软件渲染器后端名（脏区增量重绘）。
pub const SOFTWARE_BACKEND: &str = "winit-software";

/// 软件光栅的 `GALLIUM_DRIVER` 取值（其余取值按硬件驱动处理）。
const SOFTWARE_GALLIUM: [&str; 3] = ["llvmpipe", "softpipe", "swrast"];

/// **纯判定**：环境变量是否已经说明"GL 只能是软件光栅"。
///
/// `libgl_always_software` 非空且不是 `0`，或 `gallium_driver` 取软件驱动名。
#[must_use]
pub fn env_implies_software_gl(
    libgl_always_software: Option<&str>,
    gallium_driver: Option<&str>,
) -> bool {
    let forced = libgl_always_software.is_some_and(|value| !matches!(value.trim(), "" | "0"));
    let gallium = gallium_driver.is_some_and(|value| {
        SOFTWARE_GALLIUM
            .iter()
            .any(|name| value.trim().eq_ignore_ascii_case(name))
    });
    forced || gallium
}

/// **纯判定**：是否把渲染后端改成软件渲染器（`None` = 不动）。
///
/// - `explicit`：用户已设的 `SLINT_BACKEND`（尊重用户，永不被覆盖）；
/// - `software_gl`：见 [`env_implies_software_gl`]（与平台无关）；
/// - `drm_render_node`：本机是否存在 `/dev/dri/renderD*`（有节点 ⇒ 可能是真 GPU）；
/// - `drm_inference`：缺 DRM 推断是否适用——仅 Linux，调用方传
///   `cfg!(target_os = "linux")`；非 Linux 上即使无 DRM 节点也不强制软件渲染器
///   （返工裁决 3364）。
#[must_use]
pub fn backend_override(
    explicit: Option<&str>,
    software_gl: bool,
    drm_render_node: bool,
    drm_inference: bool,
) -> Option<&'static str> {
    if explicit.is_some_and(|value| !value.trim().is_empty()) {
        return None;
    }
    if software_gl || (drm_inference && !drm_render_node) {
        return Some(SOFTWARE_BACKEND);
    }
    None
}

/// 本机是否有 DRM 渲染节点（`/dev/dri/renderD128` 之类）。
///
/// 注意：返回值只在 Linux 上有推断意义。非 Linux 机器上 `/dev/dri` 不存在，
/// 本函数返回 `false`，但调用方不得据此推断软件 GL——平台门在
/// [`backend_override`] 的 `drm_inference` 参数（返工裁决 3364）。
#[must_use]
pub fn has_drm_render_node() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
}

/// 启动期**唯一**的后端选择入口：命中就写 `SLINT_BACKEND`，并打一行机器可读读数。
///
/// 必须在建窗（Slint 后端初始化）之前调用。
pub fn apply_at_startup() {
    let explicit = std::env::var(BACKEND_ENV).ok();
    let libgl = std::env::var("LIBGL_ALWAYS_SOFTWARE").ok();
    let gallium = std::env::var("GALLIUM_DRIVER").ok();
    let software_gl = env_implies_software_gl(libgl.as_deref(), gallium.as_deref());
    let drm = has_drm_render_node();
    // T-FIX-2016302（裁决 3364）：缺 DRM 推断仅限 Linux；非 Linux 保持原渲染器选择。
    let drm_inference = cfg!(target_os = "linux");
    let chosen = backend_override(explicit.as_deref(), software_gl, drm, drm_inference);
    let reason = match (chosen.is_some(), explicit.as_deref(), software_gl) {
        (false, Some(_), _) => "explicit-backend",
        (false, None, _) => "hardware-gl",
        (true, _, true) => "software-gl-env",
        (true, _, false) => "no-drm-render-node",
    };
    eprintln!(
        "RENDERER-CHOICE backend={} reason={reason} drm_render_node={drm} drm_inference={drm_inference} software_gl={software_gl}",
        chosen.or(explicit.as_deref()).unwrap_or("slint-default")
    );
    if let Some(backend) = chosen {
        // SAFETY: 建窗前、单线程启动期，此时还没有别的线程读环境变量。
        unsafe { std::env::set_var(BACKEND_ENV, backend) };
    }
}

#[cfg(test)]
mod tests {
    use super::{SOFTWARE_BACKEND, backend_override, env_implies_software_gl};

    #[test]
    fn explicit_backend_is_never_overridden() {
        assert_eq!(
            backend_override(Some("winit-femtovg"), false, false, true),
            None
        );
        assert_eq!(
            backend_override(Some("winit-femtovg"), true, false, true),
            None
        );
        assert_eq!(
            backend_override(Some("winit-software"), false, true, true),
            None
        );
        assert_eq!(
            backend_override(Some("winit-femtovg"), false, false, false),
            None
        );
    }

    #[test]
    fn software_gl_or_missing_drm_picks_software_renderer() {
        assert_eq!(
            backend_override(None, true, true, true),
            Some(SOFTWARE_BACKEND),
            "环境已声明软件 GL：即使有渲染节点也走软件渲染器"
        );
        assert_eq!(
            backend_override(None, false, false, true),
            Some(SOFTWARE_BACKEND),
            "Linux 上没有 DRM 渲染节点：Mesa 只能软件光栅"
        );
        assert_eq!(
            backend_override(None, false, true, true),
            None,
            "真 GPU 保持默认 GL"
        );
        assert_eq!(backend_override(Some("  "), false, true, true), None);
    }

    #[test]
    fn environment_hints_are_read_conservatively() {
        assert!(env_implies_software_gl(Some("1"), None));
        assert!(env_implies_software_gl(None, Some("LLVMPipe")));
        assert!(env_implies_software_gl(None, Some(" swrast ")));
        assert!(!env_implies_software_gl(Some("0"), None));
        assert!(!env_implies_software_gl(Some(""), None));
        assert!(!env_implies_software_gl(None, Some("radeonsi")));
        assert!(!env_implies_software_gl(None, None));
    }

    // T-FIX-2016302（裁决 3364）：缺 DRM 推断限 Linux。非 Linux 上即使
    // has_drm_render_node() 为 false，也不得强制软件渲染器；环境已声明
    // 软件 GL 时仍按原规则走软件渲染器（与平台无关）。
    #[test]
    fn missing_drm_does_not_force_software_off_linux() {
        assert_eq!(
            backend_override(None, false, false, false),
            None,
            "非 Linux：无 DRM 节点也不强制软件渲染器，保持原渲染器选择"
        );
        assert_eq!(
            backend_override(None, false, true, false),
            None,
            "非 Linux：有 DRM 节点同样保持默认 GL"
        );
        assert_eq!(
            backend_override(None, true, false, false),
            Some(SOFTWARE_BACKEND),
            "非 Linux：环境已声明软件 GL 时仍走软件渲染器"
        );
    }
}
