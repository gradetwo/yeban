//! 输出设备切换失败的人话文案（T-FIX-2015997）。
//!
//! 旧行为把原始错误链直出到 toast（`切换输出设备失败：音频设备打开失败:
//! audio backend error: IAudioClient::Initialize: …（HRESULT 0x88890008）；
//! 已回退到原输出设备`），310px 横幅只能放两行，尾部（含回退结果）被截断，
//! 且没有设备名、没有恢复动作。
//!
//! 现在的形状（见 `docs/UX-错误与提醒设计原则.md` §1–§2、§8）：
//! - toast 一句人话：先说结果（已继续使用哪台设备），再说哪台设备打不开、
//!   原因是什么、错误码是多少；超长时先去掉错误码（码仍在详情里），再均衡
//!   截断设备名/回退名，保证两行放得下；
//! - 完整错误链进详情文本（剪贴板 + stderr 日志），toast 上挂一个「复制详情」动作；
//! - 原因来自 HRESULT → 人话的映射，至少覆盖 WASAPI 初始化失败码；
//!   拿不到 HRESULT 时走无码模板，⛔ 不编造错误码。
//!
//! 所有用户可见文案都走 `tr!` / `trf!`（九语词表）；技术原文（错误链、
//! 设备名、HRESULT 码）不走翻译。

use yeban_engine::device::DeviceOpenFailureKind;

use crate::engine_host::EngineHostError;
use crate::i18n::tr;

/// toast 文案在 10px 字号下的两行宽度预算（px）。
///
/// 横幅宽 390px（带动作按钮时）：左右内边距 12px + 10px，圆点 6px，
/// 动作按钮 104px，关闭按钮 18px，间距 3 × 8px ⇒ 文本每行 216px，两行 432px。
/// 见 `crates/yeban-app/ui/app.slint` 的 toast 横幅。
pub const TOAST_MAX_TEXT_WIDTH_PX: usize = 432;

/// 文本宽度估算（px）：CJK/全角字符按 10px（1em），ASCII 按 5px（10px 字号下
/// 拉丁字母平均约 0.5em）。只用于截断预算，不是精确排版；真实字体的几个像素
/// 偏差只会让横幅按既有 `elide` 裁掉末尾标点，不会丢设备名与回退结果（结果在前）。
#[must_use]
pub fn toast_text_width_px(text: &str) -> usize {
    text.chars()
        .map(|ch| if is_wide(ch) { 10 } else { 5 })
        .sum()
}

fn is_wide(ch: char) -> bool {
    matches!(ch,
        '\u{2e80}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{20000}'..='\u{2ffff}'
        | '…')
}

/// 从错误文本里解析 HRESULT（`…（HRESULT 0x88890008）` 形式）。
/// 文本里可能有多个 `0x`，取最后一个 8 位十六进制码（HRESULT 在链尾）。
#[must_use]
pub fn hresult_from_error_text(text: &str) -> Option<u32> {
    let mut found = None;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let hex: String = text[i + 2..]
                .chars()
                .take_while(|ch| ch.is_ascii_hexdigit())
                .collect();
            if hex.len() == 8
                && let Ok(code) = u32::from_str_radix(&hex, 16)
            {
                found = Some(code);
            }
            i += 2 + hex.len();
        } else {
            i += 1;
        }
    }
    found
}

/// HRESULT → 人话原因的 msgid（中文源串，走 `tr!` 查九语词表）。
#[must_use]
pub fn reason_msgid_for_hresult(code: u32) -> &'static str {
    match code {
        // AUDCLNT_E_UNSUPPORTED_FORMAT：请求的格式设备不支持。
        0x8889_0008 => "格式不受支持",
        // AUDCLNT_E_DEVICE_INVALIDATED：设备已失效（被拔掉 / 被独占抢走）。
        0x8889_0004 => "设备已失效",
        // AUDCLNT_E_SERVICE_NOT_RUNNING：Windows 音频服务未运行。
        0x8889_000A => "音频服务未运行",
        // AUDCLNT_E_NOT_INITIALIZED：IAudioClient 未初始化。
        0x8889_0001 => "设备未初始化",
        // AUDCLNT_E_ENDPOINT_CREATE_FAILED：端点创建失败。
        0x8889_000B => "端点创建失败",
        // ERROR_NOT_FOUND：找不到该设备。
        0x8007_0490 => "找不到该设备",
        // RPC_E_CHANGED_MODE：COM 线程模式冲突。
        0x8001_0106 => "COM 模式冲突",
        _ => "后端返回错误",
    }
}

/// 稳定分类 → 人话原因的 msgid。
#[must_use]
pub fn reason_msgid_for_kind(kind: DeviceOpenFailureKind) -> &'static str {
    match kind {
        DeviceOpenFailureKind::Busy => "设备正被其他程序占用",
        DeviceOpenFailureKind::Missing => "设备不可用",
        DeviceOpenFailureKind::PermissionDenied => "系统拒绝了设备访问",
        DeviceOpenFailureKind::Other => "后端返回错误",
    }
}

/// 错误文本 + 稳定分类 → 人话原因 msgid。
///
/// 优先看 HRESULT（WASAPI 初始化失败码最具体）；没有可识别的 HRESULT 时
/// 按 `Missing` / `Busy` 分类；其余一律走通用兜底。
#[must_use]
pub fn reason_msgid_for(error_text: &str, kind: DeviceOpenFailureKind) -> &'static str {
    // 权限拒绝优先（T-FIX-2019438）：文本特征与结构化分类共用引擎单份判定。
    if kind == DeviceOpenFailureKind::PermissionDenied
        || yeban_engine::device::is_permission_denied_error_text(error_text)
    {
        return "系统拒绝了设备访问";
    }
    if let Some(code) = hresult_from_error_text(error_text) {
        let mapped = reason_msgid_for_hresult(code);
        if mapped != "后端返回错误" {
            return mapped;
        }
    }
    reason_msgid_for_kind(kind)
}

/// `EngineHostError` → 人话原因 msgid（设备类错误才细分；其余走通用兜底）。
#[must_use]
pub fn switch_failure_reason(error: &EngineHostError) -> &'static str {
    match error {
        EngineHostError::Device(device_error) => {
            reason_msgid_for(&device_error.to_string(), device_error.open_failure_kind())
        }
        _ => "后端返回错误",
    }
}

/// 显示名截断：超过 `max_chars` 个字符时保留前 `max_chars - 1` 个 + `…`。
#[must_use]
pub fn truncate_display_name(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_owned();
    }
    let kept: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// 设备名在 toast/详情里的显示名：`None`（下拉框里的「系统默认」项）或空串时显示「系统默认」。
/// 被选设备与回退设备共用（同一逻辑只定义一次）。
#[must_use]
pub fn display_name_or_system_default(name: Option<&str>) -> String {
    // T-FIX-2019865：入参是设备选择键（可能带稳定标识），只显示名称部分。
    match name {
        Some(name) if !name.is_empty() => yeban_engine::device::device_key_name(name).to_owned(),
        _ => tr("系统默认"),
    }
}

fn compose_toast(fallback: &str, device: &str, reason: &str, code: Option<u32>) -> String {
    match code {
        Some(code) => crate::trf!(
            "已继续使用「{}」：无法打开输出设备「{}」（{}，0x{}）。",
            fallback,
            device,
            reason,
            format!("{code:08X}")
        ),
        None => crate::trf!(
            "已继续使用「{}」：无法打开输出设备「{}」（{}）。",
            fallback,
            device,
            reason
        ),
    }
}

/// 设备名在 toast 里至少保留的字符数（`CABLE Input…` 仍可辨认是哪台设备）。
const TOAST_DEVICE_NAME_MIN_CHARS: usize = 12;
/// 回退名在 toast 里至少保留的字符数。
const TOAST_FALLBACK_NAME_MIN_CHARS: usize = 8;

/// 输出切换失败的 toast 文案（一句人话 + 错误码 + 回退结果）。
///
/// 结果（已继续使用哪台设备）放最前：超长时尾部被截断，丢的是原因不是结果。
/// 超长时按顺序降级，保证中文态两行（432px）放得下：
/// 1. 先去掉错误码（码仍在详情文本与日志里，一键可复制）；
/// 2. 再均衡截断设备名/回退名（设备名至少留 12 字符，仍可辨认）。
///
/// 非中文语言文案更长时仍可能超行，此时尾部按横幅既有 `elide` 截断。
#[must_use]
pub fn output_switch_failure_toast(
    device: Option<&str>,
    fallback: Option<&str>,
    error: &EngineHostError,
) -> String {
    let reason = tr(switch_failure_reason(error));
    let code = hresult_from_error_text(&error.to_string());
    let device_name = display_name_or_system_default(device);
    let fallback_name = display_name_or_system_default(fallback);
    let full = compose_toast(&fallback_name, &device_name, &reason, code);
    if toast_text_width_px(&full) <= TOAST_MAX_TEXT_WIDTH_PX {
        return full;
    }
    let mut device_shown = device_name;
    let mut fallback_shown = fallback_name;
    loop {
        let text = compose_toast(&fallback_shown, &device_shown, &reason, None);
        if toast_text_width_px(&text) <= TOAST_MAX_TEXT_WIDTH_PX {
            return text;
        }
        // 缩较长的那一个；各留最低字符数，保住可辨认的前缀。
        if device_shown.chars().count() > fallback_shown.chars().count()
            && device_shown.chars().count() > TOAST_DEVICE_NAME_MIN_CHARS
        {
            device_shown = truncate_display_name(&device_shown, device_shown.chars().count() - 1);
        } else if fallback_shown.chars().count() > TOAST_FALLBACK_NAME_MIN_CHARS {
            fallback_shown =
                truncate_display_name(&fallback_shown, fallback_shown.chars().count() - 1);
        } else if device_shown.chars().count() > TOAST_DEVICE_NAME_MIN_CHARS {
            device_shown = truncate_display_name(&device_shown, device_shown.chars().count() - 1);
        } else {
            return text;
        }
    }
}

/// 输出切换失败的详情文本（剪贴板 + 日志用）：完整错误链 + 回退结果 + 可尝试的下一步。
/// 不截断、不翻译技术原文。
#[must_use]
pub fn output_switch_failure_detail(
    device: Option<&str>,
    fallback: Option<&str>,
    error: &EngineHostError,
) -> String {
    let device_name = display_name_or_system_default(device);
    let fallback_name = display_name_or_system_default(fallback);
    let lines = [
        crate::trf!("切换输出设备失败：{}", device_name),
        crate::trf!("原因：{}", error.to_string()),
        crate::trf!("已回退到：{}", fallback_name),
        tr("可尝试：换回扬声器；关闭占用该设备的程序；重新插拔设备或重启音频服务。"),
    ];
    lines.join("\n")
}

/// 缓冲切换进行中提示（T-FIX-2016853：与采样率提示同口径走词表）。
#[must_use]
pub fn buffer_switch_pending_text(frames: u32) -> String {
    crate::trf!("正在切换缓冲大小为 {} 帧…", frames)
}

/// 缓冲切换成功提示：固定块被设备接受才报「已生效」；被拒时明示实际跑
/// 后端默认（与状态行 `buffer_label` 同口径），绝不静默降级（T-FIX-2016853）。
#[must_use]
pub fn buffer_switch_success_text(frames: u32, fixed_block_accepted: bool) -> String {
    if fixed_block_accepted {
        crate::trf!("缓冲大小已切换为 {} 帧（已生效并保存）。", frames)
    } else {
        crate::trf!(
            "设备未接受 {} 帧固定缓冲，已按后端默认打开（档位已保存，实际缓冲见状态行）。",
            frames
        )
    }
}

/// 缓冲切换失败提示：已回退三处（设置/面板下标/走带栏读数）。
/// backend error 原文只进诊断日志，用户句不混英文技术细节（T-FIX-2019583）。
#[must_use]
pub fn buffer_switch_failure_text(error: &str) -> String {
    eprintln!("buffer size switch failed: {error}");
    crate::tr!("切换缓冲大小失败：当前设备不支持这个档位，已回退到原档位。详细原因已写入日志。")
}

/// 无工程时只保存档位、下次打开工程生效的提示。
#[must_use]
pub fn buffer_switch_saved_text(frames: u32) -> String {
    crate::trf!("缓冲大小已保存为 {} 帧（下次打开工程时生效）。", frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_engine::device::DeviceError;

    /// 按当前语言渲染一条模板（单测里语言固定为中文，`tr` 返回 msgid 本身）。
    fn zh(template: &str, args: &[String]) -> String {
        crate::i18n::render(template, args)
    }

    /// T-FIX-2016853：固定块被拒时成功提示必须明示后端默认，不得声称已生效。
    #[test]
    fn buffer_switch_success_text_is_honest_about_backend_default() {
        let accepted = buffer_switch_success_text(512, true);
        assert!(accepted.contains("512"), "{accepted}");
        assert!(accepted.contains("已生效"), "{accepted}");
        let rejected = buffer_switch_success_text(512, false);
        assert!(rejected.contains("512"), "{rejected}");
        assert!(rejected.contains("后端默认"), "{rejected}");
        assert!(!rejected.contains("已生效"), "{rejected}");
    }

    /// T-FIX-2016853：缓冲提示四条走词表 msgid（中文源串形态锁定）。
    #[test]
    fn buffer_switch_texts_use_catalog_msgids() {
        assert_eq!(
            buffer_switch_pending_text(256),
            "正在切换缓冲大小为 256 帧…"
        );
        let failure = buffer_switch_failure_text("audio backend error: boom");
        assert!(failure.contains("已回退到原档位"), "{failure}");
        assert!(!failure.contains("backend error"), "{failure}");
        assert_eq!(
            buffer_switch_saved_text(256),
            "缓冲大小已保存为 256 帧（下次打开工程时生效）。"
        );
    }

    #[test]
    fn hresult_parses_wasapi_chain() {
        assert_eq!(
            hresult_from_error_text(
                "音频设备打开失败: audio backend error: IAudioClient::Initialize: \
                 拒绝访问（HRESULT 0x88890008）"
            ),
            Some(0x8889_0008)
        );
    }

    #[test]
    fn hresult_absent_returns_none() {
        assert_eq!(hresult_from_error_text("audio backend error: boom"), None);
        assert_eq!(hresult_from_error_text(""), None);
    }

    #[test]
    fn hresult_takes_last_code() {
        assert_eq!(
            hresult_from_error_text("0x11111111 …（HRESULT 0x88890008）"),
            Some(0x8889_0008)
        );
    }

    #[test]
    fn reason_maps_known_hresults() {
        assert_eq!(reason_msgid_for_hresult(0x8889_0008), "格式不受支持");
        assert_eq!(reason_msgid_for_hresult(0x8889_0004), "设备已失效");
        assert_eq!(reason_msgid_for_hresult(0x8889_000A), "音频服务未运行");
        assert_eq!(reason_msgid_for_hresult(0x8889_0001), "设备未初始化");
        assert_eq!(reason_msgid_for_hresult(0x8889_000B), "端点创建失败");
        assert_eq!(reason_msgid_for_hresult(0x8007_0490), "找不到该设备");
        assert_eq!(reason_msgid_for_hresult(0x8001_0106), "COM 模式冲突");
        assert_eq!(reason_msgid_for_hresult(0xDEAD_BEEF), "后端返回错误");
    }

    #[test]
    fn reason_prefers_hresult_over_kind() {
        // 有可识别 HRESULT 时不用分类兜底。
        assert_eq!(
            reason_msgid_for(
                "audio backend error: IAudioClient::Initialize: x（HRESULT 0x88890008）",
                DeviceOpenFailureKind::Other
            ),
            "格式不受支持"
        );
        // 无 HRESULT 时按分类走。
        assert_eq!(
            reason_msgid_for("audio backend error: busy", DeviceOpenFailureKind::Busy),
            "设备正被其他程序占用"
        );
        assert_eq!(
            reason_msgid_for("no device", DeviceOpenFailureKind::Missing),
            "设备不可用"
        );
        // 未知 HRESULT 也回落到分类（不编造原因）。
        assert_eq!(
            reason_msgid_for(
                "audio backend error: x（HRESULT 0xDEADBEEF）",
                DeviceOpenFailureKind::Busy
            ),
            "设备正被其他程序占用"
        );
    }

    #[test]
    fn reason_maps_permission_denied_without_false_positive() {
        // 结构化分类命中。
        assert_eq!(
            reason_msgid_for(
                "audio backend error: x",
                DeviceOpenFailureKind::PermissionDenied
            ),
            "系统拒绝了设备访问"
        );
        // 文本特征命中（后端映射成通用种类时）。
        assert_eq!(
            reason_msgid_for(
                "audio backend error: E_ACCESSDENIED (0x80070005)",
                DeviceOpenFailureKind::Other
            ),
            "系统拒绝了设备访问"
        );
        // 普通 Backend 不误报权限。
        assert_eq!(
            reason_msgid_for(
                "audio backend error: boom (HRESULT 0x88890008)",
                DeviceOpenFailureKind::Other
            ),
            "格式不受支持"
        );
        assert_eq!(
            reason_msgid_for("audio backend error: boom", DeviceOpenFailureKind::Other),
            "后端返回错误"
        );
    }

    #[test]
    fn switch_failure_reason_handles_error_variants() {
        let missing = EngineHostError::Device(DeviceError::NoDefaultOutputDevice);
        assert_eq!(switch_failure_reason(&missing), "设备不可用");
        let owner_thread = EngineHostError::Device(DeviceError::OwnerThread {
            reason: "IAudioClient::Initialize: x（HRESULT 0x88890008）".to_owned(),
        });
        assert_eq!(switch_failure_reason(&owner_thread), "格式不受支持");
        assert_eq!(
            switch_failure_reason(&EngineHostError::NoEngine),
            "后端返回错误"
        );
    }

    #[test]
    fn toast_contains_device_fallback_code_without_jargon() {
        let error = EngineHostError::Device(DeviceError::OwnerThread {
            reason: "IAudioClient::Initialize: 拒绝访问（HRESULT 0x88890008）".to_owned(),
        });
        let toast = output_switch_failure_toast(Some("CABLE In 16ch"), Some("扬声器"), &error);
        assert!(toast.contains("CABLE In 16ch"), "{toast}");
        assert!(toast.contains("扬声器"), "{toast}");
        assert!(toast.contains("0x88890008"), "{toast}");
        assert!(toast.contains("格式不受支持"), "{toast}");
        assert!(!toast.contains("IAudioClient"), "{toast}");
        assert!(!toast.contains("audio backend error"), "{toast}");
        assert!(!toast.contains("HRESULT"), "{toast}");
        assert!(
            toast_text_width_px(&toast) <= TOAST_MAX_TEXT_WIDTH_PX,
            "{toast} width={}",
            toast_text_width_px(&toast)
        );
    }

    #[test]
    fn toast_fits_two_lines_with_long_names() {
        let error = EngineHostError::Device(DeviceError::OwnerThread {
            reason: "IAudioClient::Initialize: x（HRESULT 0x88890008）".to_owned(),
        });
        let toast = output_switch_failure_toast(
            Some("CABLE Input (VB-Audio Virtual Cable)"),
            Some("CABLE Output (VB-Audio Virtual Cable)"),
            &error,
        );
        assert!(
            toast_text_width_px(&toast) <= TOAST_MAX_TEXT_WIDTH_PX,
            "{toast} width={}",
            toast_text_width_px(&toast)
        );
        // 截断后仍保留设备名前缀与回退结果；超长时先去掉错误码（码在详情里）。
        assert!(toast.contains("CABLE Input"), "{toast}");
        assert!(toast.contains("已继续使用"), "{toast}");
        assert!(toast.contains("格式不受支持"), "{toast}");
        assert!(!toast.contains("0x88890008"), "{toast}");
    }

    #[test]
    fn toast_without_hresult_uses_codeless_template() {
        let error = EngineHostError::Device(DeviceError::NoDefaultOutputDevice);
        let toast = output_switch_failure_toast(Some("CABLE In 16ch"), None, &error);
        assert!(toast.contains("设备不可用"), "{toast}");
        assert!(toast.contains("系统默认"), "{toast}");
        assert!(!toast.contains("0x"), "{toast}");
    }

    #[test]
    fn toast_none_device_shows_system_default() {
        // 下拉框里的「系统默认」项对应 None：被选设备与回退设备都显示「系统默认」。
        let error = EngineHostError::Device(DeviceError::NoDefaultOutputDevice);
        let toast = output_switch_failure_toast(None, None, &error);
        assert!(toast.contains("系统默认"), "{toast}");
        assert!(toast.contains("设备不可用"), "{toast}");
        let detail = output_switch_failure_detail(None, None, &error);
        assert!(detail.contains("切换输出设备失败：系统默认"), "{detail}");
        assert!(detail.contains("已回退到：系统默认"), "{detail}");
    }

    #[test]
    fn detail_keeps_full_chain_and_guidance() {
        let chain = "音频设备打开失败: audio backend error: IAudioClient::Initialize: \
                     拒绝访问（HRESULT 0x88890008）";
        let error = EngineHostError::Device(DeviceError::OwnerThread {
            reason: chain.to_owned(),
        });
        let detail = output_switch_failure_detail(Some("CABLE In 16ch"), Some("扬声器"), &error);
        assert!(detail.contains("CABLE In 16ch"), "{detail}");
        assert!(detail.contains(chain), "{detail}");
        assert!(detail.contains("已回退到：扬声器"), "{detail}");
        assert!(detail.contains("可尝试："), "{detail}");
    }

    #[test]
    fn width_estimator_counts_cjk_as_10_ascii_as_5() {
        assert_eq!(toast_text_width_px("扬声器"), 30);
        assert_eq!(toast_text_width_px("CABLE"), 25);
        assert_eq!(toast_text_width_px(""), 0);
    }

    #[test]
    fn zh_template_renders_in_order() {
        let out = zh(
            "已继续使用「{}」：无法打开输出设备「{}」（{}，0x{}）。",
            &[
                "扬声器".to_owned(),
                "CABLE In 16ch".to_owned(),
                "格式不受支持".to_owned(),
                "88890008".to_owned(),
            ],
        );
        assert_eq!(
            out,
            "已继续使用「扬声器」：无法打开输出设备「CABLE In 16ch」（格式不受支持，0x88890008）。"
        );
    }
}
