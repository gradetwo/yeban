//! T-FIX-2005359 丙组内容判据：五风格八角色均已实写，且逐角色生成可听、
//! 确定、同风格内互不相同的鼓谱。`main_a`/`fill_phrase` 保留母版，六个占位
//! 角色（intro/main_b/sparse/busy/breakdown/drop）不得再带 `derived`。

use yeban_theory::{
    DrumGenParams, DrumLoopRole, factory_drum_style, generate_drum_pattern_for_role,
    uncovered_pattern_keys,
};

const GROUP_C: [&str; 5] = ["house", "techno", "tech-house", "melodic-techno", "edm"];

#[test]
fn group_c_six_roles_are_authored_and_generate_distinct_audible_phrases() {
    for id in GROUP_C {
        let style = factory_drum_style(id).unwrap().unwrap();
        assert!(
            uncovered_pattern_keys(&style).is_empty(),
            "{id}: 仍有未覆盖的 pattern key"
        );
        let mut generated = Vec::new();
        for role in DrumLoopRole::ALL {
            let phrase = style.drum_loop(role);
            assert!(!phrase.derived, "{id} {}: 仍是派生占位", role.as_str());
            let params = DrumGenParams {
                bars: 2,
                fill: false,
                ..DrumGenParams::default()
            };
            let notes = generate_drum_pattern_for_role(&style, &params, role).unwrap();
            assert!(!notes.is_empty(), "{id} {}: 生成结果为空", role.as_str());
            assert!(
                !generated.contains(&notes),
                "{id} {}: 与同风格其它角色逐音符相同",
                role.as_str()
            );
            assert_eq!(
                notes,
                generate_drum_pattern_for_role(&style, &params, role).unwrap(),
                "{id} {}: 同输入必须确定",
                role.as_str()
            );
            println!("{id} {}: {} notes", role.as_str(), notes.len());
            generated.push(notes);
        }
    }
}
