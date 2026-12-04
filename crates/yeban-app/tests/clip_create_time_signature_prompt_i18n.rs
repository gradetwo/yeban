//! T-FIX-2005572：拍号非法提示须按当前语言显示（审计 010）。
//!
//! 审计 FAIL：实现侧拍号非法只有中文常量
//! [`CLIP_CREATE_BAD_TIME_SIGNATURE_REASON`] 且 GUI 直接展示，未走 @tr；
//! 八种非中文手册已写本地化文本（fr / ko / pt-BR 三语实际引的是英文原文或
//! 中英混写，见 PREMISE.md §2——本单不改手册，九语词表按各语正写法给）。
//!
//! 机制（见 PREMISE.md §"机制抉择"）：字面 Slint `@tr` 对动态 Rust 回执串
//! 不可实现（@tr 只收字面量；`i18n_coverage` 双向禁孤儿 .po 条目；裸中文
//! 字面量比较触发 `no_unrouted_chinese_literals`；原因码要改
//! `clip-create-reason` 属性语义）。本单走代码库已认可的 Rust 侧动态回执
//! 字符串机制（`docs/app-i18n-notes.md` §1.2/§9，T-FIX-914 前例）：
//! `bridge::clip_create_reason_in` 九语闭集表 + `current_language()`，
//! 在 `report_rejected_with_reason` 的显示出口翻译，日志仍记中文原文。
//!
//! ## 要证的句子（三腿）
//!
//! | 腿 | 断言 |
//! | :--- | :--- |
//! | A | 分母 0 的工程上 `clip_create_ops_on` 仍返回中文常量（实现侧口径不变的钉子） |
//! | B | 九语表按 `Language::ALL` 顺序取词；中文项等于常量；九条非空且两两不同；未知原因原样透传 |
//! | C | 活窗口上，拒绝出口按当前语言显示拍号非法提示（九语逐一验证）；未知原因逐语透传 |
//!
//! ## 红对照说明
//!
//! 分母 0 的工程**不能**用来建活窗口——`ViewState::from_project` 在
//! `bridge.rs:6970` 调 `bar_length_ticks(project.time_signature)?`，分母 0
//! 时投影直接失败；因此端到端（建窗 → 点建片段 → 读提示条）不可行。
//! 三腿分解是诚实覆盖：腿 A 钉"实现返回该原因"，腿 C 钉"出口按当前语言
//! 显示"，`wire_clip_create` 本身不改动、其透传已有
//! `gesture_rejection_visible` 判据 ③ 覆盖。红对照：测试先写，干净树上
//! 编译失败（`clip_create_reason_in` 不存在）即红；实现后绿。

#![allow(unused)]
use std::rc::Rc;

use slint::ComponentHandle as _;
use yeban_app::bridge::{
    self, CLIP_CREATE_BAD_TIME_SIGNATURE_REASON, CLIP_CREATE_NO_TRACK_REASON, ViewState,
};
use yeban_app::cli::Language;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::{TimeSignature, YebanProjectV1};
use yeban_model::samples::filled_project;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

/// 一次提交用的时间戳（与其余界面判据同一个值，⛔ 不引入时钟依赖）。
const NOW_MS: u64 = 1_760_000_000_000;

/// 九语期望文案（`Language::ALL` 顺序：zh / en / fr / es / pt-BR / ja / ko / ru / de）。
/// en / de / es / ja / ru 与各语手册 `ch02-projects.tex` 引用的本地化文本逐字一致；
/// fr / pt-BR / ko 的手册引的是英文原文或中英混写，本单按各语正写法给出干净翻译。
const EXPECTED: [&str; 9] = [
    "拍号非法，无法计算片段长度",
    "invalid time signature, cannot compute clip length",
    "Signature temporelle invalide, impossible de calculer la longueur du clip",
    "indicación de compás no válida, no se puede calcular la longitud del clip",
    "Fórmula de compasso inválida, não é possível calcular o comprimento do clipe",
    "拍子が不正で、クリップ長を計算できません",
    "박자가 잘못되어 클립 길이를 계산할 수 없습니다",
    "некорректный размер такта, нельзя вычислить длину клипа",
    "ungültige Taktart, Clip-Länge nicht berechenbar",
];

/// 语言切换是进程级全局量（`CURRENT_LANGUAGE`），同文件内的测试用同一把锁串行。
static LANGUAGE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 一条接了建片段按钮的活窗口（生产同一个 `wire_clip_create`）。
fn live_window(project: &YebanProjectV1, tag: &str) -> (LivePort<MainWindow>, Rc<UndoPort>) {
    let view = ViewState::from_project(project).expect("投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            format!("<判据 {tag}>"),
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开撤销会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1440, 900), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    host::wire_clip_create(live.ui(), &port);
    (live, port)
}

// ===========================================================================
// 腿 A：分母 0 的工程上 `clip_create_ops_on` 仍返回中文常量
// ===========================================================================
#[test]
fn ops_on_a_zero_denominator_project_returns_the_chinese_constant() {
    let mut project = filled_project();
    project.time_signature = TimeSignature {
        numerator: 4,
        denominator: 0,
    };
    let track = bridge::display_track(&project, None).expect("展示轨");
    let reason =
        bridge::clip_create_ops_on(&project, Some(track)).expect_err("分母 0 必须拒绝建片段");
    assert_eq!(
        reason, CLIP_CREATE_BAD_TIME_SIGNATURE_REASON,
        "实现侧必须仍返回中文常量（翻译只发生在显示出口）"
    );
}

// ===========================================================================
// 腿 B：九语表按 `Language::ALL` 顺序取词；中文项等于常量；未知原因透传
// ===========================================================================
#[test]
fn the_nine_language_table_covers_every_language() {
    let langs = Language::ALL;
    assert_eq!(langs.len(), 9, "Language::ALL 必须是九语闭集");
    assert_eq!(EXPECTED.len(), 9, "期望表必须是九条");
    for (index, lang) in langs.iter().enumerate() {
        let localized = bridge::clip_create_reason_in(CLIP_CREATE_BAD_TIME_SIGNATURE_REASON, *lang);
        assert_eq!(
            localized, EXPECTED[index],
            "语言 {lang:?} 的文案必须与期望一致"
        );
        assert!(!localized.is_empty(), "语言 {lang:?} 的文案不得为空");
    }
    assert_eq!(
        EXPECTED[0], CLIP_CREATE_BAD_TIME_SIGNATURE_REASON,
        "中文项必须等于现有常量（⛔ 不手抄第二份中文）"
    );
    for (i, first) in EXPECTED.iter().enumerate() {
        for second in EXPECTED.iter().skip(i + 1) {
            assert_ne!(
                first, second,
                "九语文案必须两两不同（第 {i} 条与后面的某条撞了）"
            );
        }
    }
    for lang in langs.iter() {
        assert_eq!(
            bridge::clip_create_reason_in(CLIP_CREATE_NO_TRACK_REASON, *lang),
            CLIP_CREATE_NO_TRACK_REASON,
            "未知原因必须原样透传（语言 {lang:?}）"
        );
        assert_eq!(
            bridge::clip_create_reason_in("其它原因", *lang),
            "其它原因",
            "未知原因必须原样透传（语言 {lang:?}）"
        );
    }
}

// ===========================================================================
// 腿 C：活窗口上，拒绝出口按当前语言显示拍号非法提示（九语逐一验证）
// ===========================================================================
#[test]
fn the_rejection_outlet_shows_the_localized_prompt_in_every_language() {
    let _language_guard = LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let project = filled_project();
    let (live, port) = live_window(&project, "拍号非法提示九语");
    let ui = live.ui();
    let before = port.display().commit_count;

    for (index, lang) in Language::ALL.iter().enumerate() {
        host::apply_language(ui, *lang);
        assert_eq!(
            host::current_language(),
            *lang,
            "apply_language 必须切换当前语言"
        );
        host::report_rejected_with_reason(ui, "新建片段", CLIP_CREATE_BAD_TIME_SIGNATURE_REASON);
        let toast = ui.get_toast_message();
        assert!(
            toast.contains("新建片段没有生效"),
            "提示条必须点名动作，语言 {lang:?} 实测 {toast:?}"
        );
        assert!(
            toast.contains(EXPECTED[index]),
            "提示条必须用当前语言写原因，语言 {lang:?} 实测 {toast:?}"
        );
        if *lang != Language::ZhCn {
            assert!(
                !toast.contains(CLIP_CREATE_BAD_TIME_SIGNATURE_REASON),
                "非中文界面不得出现中文原因，语言 {lang:?} 实测 {toast:?}"
            );
        }
        assert!(ui.get_toast_is_error(), "拒绝提示必须带错误样式");
        assert!(ui.get_show_floating_toast(), "拒绝提示必须点亮提示条");
        assert_eq!(
            port.display().commit_count,
            before,
            "拒绝必须零提交（语言 {lang:?}）"
        );
    }

    // 透传腿：未知原因在各语下仍逐字出现。
    for lang in Language::ALL.iter() {
        host::apply_language(ui, *lang);
        host::report_rejected_with_reason(ui, "新建片段", CLIP_CREATE_NO_TRACK_REASON);
        let toast = ui.get_toast_message();
        assert!(
            toast.contains(CLIP_CREATE_NO_TRACK_REASON),
            "未知原因必须逐字透传，语言 {lang:?} 实测 {toast:?}"
        );
    }

    // 恢复中文，避免影响同进程其它测试。
    host::apply_language(ui, Language::ZhCn);
}
