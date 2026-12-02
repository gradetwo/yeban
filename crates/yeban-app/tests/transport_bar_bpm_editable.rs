//! T-FIX-2001986：活顶栏 `transport_bar.slint` 的 TEMPO 从"点击循环 124/128/140"
//! 升级为"单击进入编辑态、输入任意 BPM 回车提交"。
//!
//! ## 本文件要证的句子（ISS-MX2DLZJ0-5079AB）
//!
//! 顶栏 BPM 数值不再是只能点击循环的只读读数：它有一个真的 `TextInput`（草稿），
//! 单击读数进入编辑态，回车把用户输入原样交给宿主 `bpm-commit`，宿主
//! `wire_bpm_commit` 解析 / `MIN_BPM..=MAX_BPM` 校验 / 提交 `Op::SetTempo`。
//! 于是 120 可达、90 / 100 / 128.5 等任意合法值可设，非法值不提交并回退权威读数。
//!
//! ## 判据（源码文本层，红对照见每条）
//!
//! | 判据 | 证的事 | 红对照（修复前） |
//! | :--- | :--- | :--- |
//! | ① 编辑面存在 | `transport_bar.slint` 有 `bpm-input := ImeAwareTextInput`，绑草稿 `bpm-draft` | 修复前没有 TextInput ⇒ 红 |
//! | ② 提交=str | `accepted` 把草稿交 `bpm-commit`，且该回调由 app.slint 原样转给主窗口 | 修复前只有 `change-bpm(int)` ⇒ 红 |
//! | ③ 点击进编辑 | `bpm_touch.clicked` 置 `bpm-editing=true` 并 `focus()`，不再循环 | 修复前是 `change-bpm(next-bpm)` ⇒ 红 |
//! | ④ 草稿不冒充权威 | 读数 Text 绑 `bpm-display`、编辑框绑 `bpm-draft`，二者分离 | 修复前读数即唯一值 ⇒ 红 |
//! | ⑤ 小数可达 | 宿主提交通路解析 f64（不是 int），区间 20..999 | 若仍用 `change-bpm(int)` ⇒ 红 |
//! | ⑥ 无障碍/文案 | `transport-bpm-field` 从 known-absent 升级为真实登记；新 tooltip 文案入八语 | 修复前登记是 known-absent ⇒ 红 |
//!
//! 这些是**契约层**判据；端到端提交行为（输入 90 ⇒ 工程 90、非法回退）由
//! `tests/ui_bpm_field.rs` 的 `invoke_bpm_commit` 行为判据覆盖，二者共用同一条宿主链。

fn manifest_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(manifest_dir().join(rel))
        .unwrap_or_else(|e| panic!("读 {rel} 失败: {e}"))
}

#[test]
fn active_transport_bar_bpm_is_editable_and_commits_arbitrary_values() {
    let bar = read("ui/transport_bar.slint");
    let app = read("ui/app.slint");
    let host = read("src/host.rs");
    let elements = read("src/elements.rs");

    // ① 真 TextInput 编辑面存在，绑草稿 bpm-draft（不是直接绑 bpm-display）。
    assert!(
        bar.contains("bpm-input := ImeAwareTextInput"),
        "活顶栏必须有真 IME-aware TextInput 编辑面 `bpm-input`"
    );
    assert!(
        bar.contains("text <=> root.bpm-draft"),
        "编辑面必须绑草稿 bpm-draft，⛔ 不把敲一半的值直接写进权威 bpm-display"
    );

    // ② accepted 把草稿文本交给 bpm-commit(string)，且 app.slint 原样转给主窗口。
    assert!(
        bar.contains("root.bpm-commit(root.bpm-draft)"),
        "回车必须把草稿原样交给 bpm-commit"
    );
    assert!(
        bar.contains("callback bpm-commit(string)"),
        "TransportHeaderBar 必须声明 callback bpm-commit(string)"
    );
    assert!(
        app.contains("bpm-commit(text) => { root.bpm-commit(text); }"),
        "app.slint 必须把走带栏 bpm-commit 原样转给主窗口"
    );
    assert!(
        host.contains("ui.on_bpm_commit"),
        "宿主必须注册 on_bpm_commit（wire_bpm_commit）"
    );

    // ③ 单击读数进入编辑态并聚焦，不再调用 change-bpm 循环。
    assert!(
        bar.contains("root.bpm-editing = true;"),
        "单击读数必须置 bpm-editing=true 进入编辑态"
    );
    assert!(
        bar.contains("bpm-input.focus()"),
        "进入编辑态必须把焦点交给输入框"
    );
    assert!(
        !bar.contains("root.change-bpm(next-bpm)"),
        "⛔ 不得再保留点击循环 change-bpm(next-bpm)：它会让任意 BPM 不可达"
    );

    // ④ 读数 Text 绑权威 bpm-display，编辑框绑草稿，二者分离；Esc 作废草稿。
    assert!(
        bar.contains("text: root.bpm-display;"),
        "读数 Text 必须显示权威 bpm-display"
    );
    assert!(
        bar.contains("root.bpm-draft = root.bpm-display;"),
        "Esc / 起稿必须以权威读数初始化或回退草稿"
    );

    // ⑤ 宿主提交通路解析 f64、按 MIN_BPM..=MAX_BPM 校验（支持 90 / 128.5 等任意值）。
    assert!(
        host.contains("text.trim().parse::<f64>()"),
        "宿主必须把敲入文本解析为 f64（支持小数 BPM）"
    );
    assert!(
        host.contains("yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM"),
        "宿主必须按模型合法区间校验 BPM"
    );
    assert!(
        host.contains("yeban_model::Op::SetTempo { old_bpm, new_bpm }"),
        "合法 BPM 必须走 Op::SetTempo 提交（不绕过工程模型）"
    );

    // ⑥ 无障碍登记升级 + 新 tooltip 文案入八语词表。
    let field_is_registered = elements.contains(
        "registry.add(\n            \"transport-bpm-field\",\n            ElementKind::TextInput,",
    );
    assert!(
        field_is_registered,
        "transport-bpm-field 必须从 known-absent 升级为真实 TextInput 登记"
    );
    assert!(
        !elements.contains("\"活顶栏的 BPM 只是只读读数（点击循环 124/128/140），不是 TextInput\""),
        "⛔ 旧的 known-absent 缺席理由必须删除"
    );
    let new_msgid = "工程主速度： 点击编辑输入 (20-999, 支持小数)";
    for locale in [
        "en-US", "de-DE", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ] {
        let po = read(&format!("translations/{locale}/LC_MESSAGES/yeban-app.po"));
        assert!(
            po.contains(&format!("msgid \"{new_msgid}\"")),
            "{locale} 词表必须有新 tooltip/标签 msgid"
        );
    }
}
