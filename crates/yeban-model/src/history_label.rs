//! 撤销/重做历史标签的稳定键注册表（T-FIX-2016692，裁决 3874）。
//!
//! 新提交存 `label_key`（中文 msgid 稳定键）+ `label_params`，展示层按当前
//! 语言查词表渲染；旧 `history.dag` 只有自由文本 `message` 时，用本表把
//! 已知旧文案映射到同一稳定键，未命中者原样显示。注册表是唯一定义处：
//! 生产点不逐个改写，写入时在 `CommitGraph::insert_commit` 单点派生。

/// 一条历史标签的稳定键与参数（参数按 `{}` 占位顺序）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryLabel {
    /// 稳定键（中文 msgid，词表以它为源串）。
    pub key: String,
    /// 占位参数（无占位时为空）。
    pub params: Vec<String>,
}

/// 已知旧文案 → 稳定键（审计 152 的 106 个唯一字面量 + 静音/独奏开关两条）。
pub const LEGACY_LABEL_KEYS: &[(&str, &str)] = &[
    ("GUI: 切换轨冻结", "切换轨道冻结"),
    ("a11y: set note velocity", "设置音符力度"),
    ("add automation point", "添加自动化点"),
    ("add playback marker", "添加播放标记"),
    ("add/edit automation point", "添加/编辑自动化点"),
    ("aether: 新建音符", "新建音符"),
    ("aether: 步进格", "步进格编辑"),
    ("aether: 设备参数", "设备参数"),
    ("bypass all devices", "旁通全部设备"),
    ("clear clip fade", "清除片段淡入淡出"),
    ("clear micro timing", "清除微时值"),
    ("cli --apply-ops", "应用操作（命令行）"),
    ("connect routing", "连接路由"),
    ("create folder track", "创建文件夹轨道"),
    ("create midi clip", "创建 MIDI 片段"),
    ("create send", "创建发送"),
    ("create track", "创建轨道"),
    ("cut automation", "剪切自动化"),
    ("cut clip", "剪切片段"),
    ("cut notes", "剪切音符"),
    ("cycle automation point curve", "切换自动化点曲线"),
    ("cycle automation write mode", "切换自动化写入模式"),
    ("cycle compressor ratio", "切换压缩比"),
    ("cycle sidechain key source", "切换侧链键源"),
    ("delete automation point", "删除自动化点"),
    ("delete clip", "删除片段"),
    ("delete playback marker", "删除播放标记"),
    ("delete selection", "删除选区"),
    ("delete track", "删除轨道"),
    ("disconnect routing", "断开路由"),
    ("drag automation point", "拖动自动化点"),
    ("drag clip fade", "拖动片段淡入淡出"),
    ("duplicate clip placement", "复制片段放置"),
    ("duplicate selection", "复制选区"),
    ("eraser: delete note", "橡皮擦：删除音符"),
    ("fade clip", "片段淡入淡出"),
    ("generate drum pattern", "生成鼓型"),
    ("humanize clip", "人性化片段"),
    ("import audio", "导入音频"),
    ("import midi", "导入 MIDI"),
    ("import musicxml", "导入 MusicXML"),
    ("insert mixer channel eq", "插入混音通道 EQ"),
    ("install instrument", "安装乐器"),
    ("knife: split note", "切刀：分割音符"),
    ("merge clip placements", "合并片段放置"),
    ("midi input notes", "MIDI 输入音符"),
    ("midi live note", "MIDI 实时音符"),
    ("midi quickstart", "MIDI 快速上手"),
    ("move device", "移动设备"),
    ("move master device", "移动主设备"),
    ("move track into folder", "将轨道移入文件夹"),
    ("move track out of folder", "将轨道移出文件夹"),
    ("move track", "移动轨道"),
    ("mute clip", "静音片段"),
    ("nudge clip by ms", "按毫秒微移片段"),
    ("nudge selection", "微移选区"),
    ("numeric: set note velocity", "数值设置音符力度"),
    ("paste automation", "粘贴自动化"),
    ("paste clip", "粘贴片段"),
    ("paste notes", "粘贴音符"),
    ("pencil: add note", "铅笔：添加音符"),
    (
        "piano-roll: auto create midi track",
        "钢琴卷帘：自动创建 MIDI 轨道",
    ),
    (
        "piano-roll: auto install instrument",
        "钢琴卷帘：自动安装乐器",
    ),
    ("place imported audio clip", "放置导入的音频片段"),
    ("quantize clip", "量化片段"),
    ("record audio clip", "录制音频片段"),
    ("record audio take", "录制音频条"),
    ("record automation: track pan", "录制自动化：轨道声像"),
    ("record automation: track volume", "录制自动化：轨道音量"),
    ("remove device", "移除设备"),
    ("remove insert", "移除插入效果"),
    ("remove master device", "移除主设备"),
    ("remove send", "移除发送"),
    ("rename clip", "重命名片段"),
    ("rename playback marker", "重命名播放标记"),
    ("rename track", "重命名轨道"),
    ("resize clip duration", "调整片段时长"),
    ("resize drum pattern", "调整鼓型长度"),
    ("resize selection duration", "调整选区时长"),
    ("rewire routing", "重新连接路由"),
    ("select: move clip", "选择：移动片段"),
    ("set clip audio transform", "设置片段音频变换"),
    ("set clip fade", "设置片段淡入淡出"),
    ("set clip gain", "设置片段增益"),
    ("set device eq curve", "设置设备 EQ 曲线"),
    ("set macro", "设置宏"),
    ("set note channel", "设置音符通道"),
    ("set send gain", "设置发送增益"),
    ("set tempo", "设置速度"),
    (
        "set track sampler octave override",
        "设置轨道采样器八度覆盖",
    ),
    ("set track sampler", "设置轨道采样器"),
    (
        "simulate a pre-fix project without the asset index",
        "模拟无资产索引的旧工程",
    ),
    ("split clip at playhead", "在播放头处分割片段"),
    ("toggle automation read", "切换自动化读取"),
    ("toggle folder collapse", "切换文件夹折叠"),
    ("toggle track polarity", "切换轨道极性"),
    ("toggle track solo safe", "切换轨道独奏安全"),
    ("trim clip edge at playhead", "在播放头处修剪片段边缘"),
    ("trim clip", "修剪片段"),
    ("velocity: adjust note velocity", "力度：调整音符力度"),
    ("velocity: restore default", "力度：恢复默认"),
    ("人声润色并写回片段", "人声润色并写回片段"),
    ("写入钢琴卷帘表情泳道控制点", "写入钢琴卷帘表情泳道控制点"),
    ("冻结轨道（烘焙 WAV）", "冻结轨道（烘焙 WAV）"),
    ("工程信息", "工程信息"),
    ("重命名工程", "重命名工程"),
    ("音频转 MIDI 片段", "音频转 MIDI 片段"),
    ("toggle track mute", "切换轨道静音"),
    ("toggle track solo", "切换轨道独奏"),
];

/// 单参数旧文案模式：(前缀, 稳定键)。
pub const LEGACY_LABEL_PATTERNS: &[(&str, &str)] = &[
    ("open ", "打开工程：{}"),
    ("merge proposal ", "合并提案 {}"),
    ("set mixer channel eq band ", "设置混音通道 EQ 第 {} 段"),
];

/// 双参数旧文案模式：(前缀, 中缀, 稳定键)。
pub const LEGACY_LABEL_PATTERNS2: &[(&str, &str, &str)] = &[
    ("apply preset ", " to ", "将预设「{}」应用到轨道 {}"),
    ("load plugin: ", " -> ", "加载插件：{} → {}"),
];

/// 把一条旧自由文本标签映射到稳定键+参数；未命中返回 `None`（原样显示）。
#[must_use]
pub fn history_label_for_message(message: &str) -> Option<HistoryLabel> {
    if let Some((_, key)) = LEGACY_LABEL_KEYS
        .iter()
        .find(|(legacy, _)| *legacy == message)
    {
        return Some(HistoryLabel {
            key: (*key).to_owned(),
            params: Vec::new(),
        });
    }
    for (prefix, key) in LEGACY_LABEL_PATTERNS {
        if let Some(param) = message.strip_prefix(prefix)
            && !param.is_empty()
        {
            return Some(HistoryLabel {
                key: (*key).to_owned(),
                params: vec![param.to_owned()],
            });
        }
    }
    for (prefix, infix, key) in LEGACY_LABEL_PATTERNS2 {
        if let Some(rest) = message.strip_prefix(prefix)
            && let Some((first, second)) = rest.split_once(infix)
            && !first.is_empty()
            && !second.is_empty()
        {
            return Some(HistoryLabel {
                key: (*key).to_owned(),
                params: vec![first.to_owned(), second.to_owned()],
            });
        }
    }
    None
}

/// 全部稳定键（供词表覆盖判据登记）。
#[must_use]
pub fn history_label_keys() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = LEGACY_LABEL_KEYS.iter().map(|(_, k)| *k).collect();
    keys.extend(LEGACY_LABEL_PATTERNS.iter().map(|(_, k)| *k));
    keys.extend(LEGACY_LABEL_PATTERNS2.iter().map(|(_, _, k)| *k));
    keys.sort_unstable();
    keys.dedup();
    keys
}
