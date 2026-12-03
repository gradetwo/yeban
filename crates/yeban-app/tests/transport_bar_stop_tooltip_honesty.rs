//! 判据：停止键 tooltip **不许**声称 `[Space]`（T-FIX-2003842）。
//!
//! 背景：`Space` 在宿主侧只绑 `Action::PlayPause`（`input.rs` 的 `Key::Space` 臂），
//! 停止键（Stop + SeekTicks(0)）没有 `Space` 绑定。旧 tooltip 写"停止播放并复位 [Space]"
//! 会让用户以为 Space 能停，实际只会暂停。本判据把这条口径钉在运行时与八语词表上。
//!
//! ## T-FIX-2005356 恢复说明（本文件曾退化成纯源码 grep）
//!
//! 旧判据只读 `.slint` 行与 `.po` 词条的字串，从未读过一次运行时提示：
//! 词条改对了、运行时却因翻译未加载或气泡绑错键而显示旧文案，旧判据照样绿。
//! 本文件恢复为活窗口判据（形见 `tests/floating_tooltip.rs`）：指针真悬停到
//! 停止/播放键上，读 `Theme.hover-tip` 的实时文本；八语种循环用
//! `host::apply_language` 真切换语言再悬停读提示（缺译 ⇒ `@tr` 回退中文
//! msgid ⇒ 红）；另加无窗口的输入交叉核对（裸 `Space` → `PlayPause`）。
//! 原 `.po` grep 测试由运行时语种循环取代：旧 msgid 残留只是死文本，
//! 无行为影响，不再单独立项。
//!
//! ## 判别力（改动 ⇒ 红）
//!
//! | 若改成 | 本判据 |
//! | :--- | :--- |
//! | 停止键 tooltip 改回带 `[Space]` | ① 红（实时提示文案） |
//! | 播放键 tooltip 丢了 `[Space]` | ② 红（"一刀切删干净"的回退） |
//! | 任一语种缺停止键译文（回退中文 msgid） | ③ 红（非中文语种读到中文 msgid） |
//! | 任一语种的停止提示误含 `Space` | ③ 红 |
//! | 裸 `Space` 被改绑到停止 | ④ 红（输入层交叉核对） |

use slint::ComponentHandle;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::input::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};
use yeban_app::scene::DemoScene;
use yeban_app::ui::Theme;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Size, UiTestPort};

/// 八个目标语言（与原词表口径一致；中文是 msgid 源语言，不在循环内，作对照）。
const TARGET_LOCALES: &[(Language, &str)] = &[
    (Language::EnUs, "en-US"),
    (Language::FrFr, "fr-FR"),
    (Language::EsEs, "es-ES"),
    (Language::PtBr, "pt-BR"),
    (Language::JaJp, "ja-JP"),
    (Language::KoKr, "ko-KR"),
    (Language::RuRu, "ru-RU"),
    (Language::DeDe, "de-DE"),
];

/// 停止键 tooltip 的中文 msgid（源语言文本；非中文语种读到它即翻译回退）。
const STOP_MSGID: &str = "停止播放并复位";

/// 活窗口装配（与 `tests/floating_tooltip.rs` 的 rig 一致：首帧语言先定
/// zh-CN，覆盖 Slint 按系统 locale 的自动选择）。
fn build_rig() -> LivePort<yeban_app::ui::MainWindow> {
    let view = ViewState::demo();
    let scene = DemoScene::from_view(&view);
    let port = LivePort::new(Size::new(1280, 800), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("LivePort 必须成功装配");
    host::apply_language(port.ui(), Language::ZhCn);
    port
}

/// 指针真悬停到指定控件中心，读实时 tooltip 文本。
///
/// 先移开指针再移回（同一坐标重复移动可能不触发新的悬停事件），保证
/// 每次读到的都是当前语言下的 fresh 文案。
fn hover_tip(port: &mut LivePort<yeban_app::ui::MainWindow>, id: &str) -> String {
    port.dispatch_pointer_move(500.0, 200.0)
        .expect("指针移开必须送达");
    let tree = port.refresh_tree(None).expect("必须能重抓控件树");
    let bounds = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("运行时控件树里找不到 `{id}`"))
        .bounds
        .unwrap_or_else(|| panic!("`{id}` 必须有几何包围盒"));
    let x = f64::from(bounds.x) + f64::from(bounds.width) / 2.0;
    let y = f64::from(bounds.y) + f64::from(bounds.height) / 2.0;
    port.dispatch_pointer_move(x, y).expect("指针移动必须送达");
    let theme = port.ui().global::<Theme<'_>>();
    assert!(
        theme.get_has_hover_tip(),
        "悬停 `{id}` 后 has-hover-tip 必须为真"
    );
    theme.get_hover_tip().to_string()
}

#[test]
fn stop_tooltip_does_not_claim_space() {
    let mut port = build_rig();
    let tip = hover_tip(&mut port, "transport-stop-button");
    assert_eq!(
        tip, STOP_MSGID,
        "悬停停止键必须读到「停止播放并复位」，实际: {tip:?}"
    );
    assert!(
        !tip.contains("Space"),
        "停止键 tooltip 不许声称 Space，实际: {tip:?}"
    );
}

#[test]
fn play_tooltip_still_claims_space() {
    let mut port = build_rig();
    let tip = hover_tip(&mut port, "transport-play-button");
    assert_eq!(
        tip, "播放 / 暂停走带 [Space]",
        "悬停播放键必须读到带 [Space] 的提示，实际: {tip:?}"
    );
}

#[test]
fn stop_tooltip_is_translated_in_every_target_locale() {
    let mut port = build_rig();
    for (lang, name) in TARGET_LOCALES {
        host::apply_language(port.ui(), *lang);
        let tip = hover_tip(&mut port, "transport-stop-button");
        assert!(!tip.is_empty(), "{name} 下停止键 tooltip 为空");
        assert!(
            !tip.contains("Space"),
            "{name} 下停止键 tooltip 误含 Space，实际: {tip:?}"
        );
        assert_ne!(
            tip, STOP_MSGID,
            "{name} 下停止键 tooltip 还是中文 msgid（翻译缺失，@tr 回退），实际: {tip:?}"
        );
    }
    // 对照：切回中文，读到的必须是 msgid 本身。
    host::apply_language(port.ui(), Language::ZhCn);
    let tip = hover_tip(&mut port, "transport-stop-button");
    assert_eq!(tip, STOP_MSGID, "中文对照：实际: {tip:?}");
}

#[test]
fn space_key_resolves_to_play_pause_only() {
    let mut ctx = InputContext::new();
    ctx.set_focus(Focus::MainCanvas);
    let space = LogicalKey::from_text(" ").expect("空格必须能解析为逻辑键");
    assert_eq!(
        ctx.resolve_logical(space, Modifiers::none()),
        Resolution::Action(Action::PlayPause),
        "裸 Space 只能是 PlayPause（暂停），不是停止"
    );
    let mut shift = Modifiers::none();
    shift.shift = true;
    assert_eq!(
        ctx.resolve_logical(space, shift),
        Resolution::Action(Action::ResumeFromCursor),
        "Shift+Space 是另一条入口（从光标处续播），不得与裸 Space 混同"
    );
}
