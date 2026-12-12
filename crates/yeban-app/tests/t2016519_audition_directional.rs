//! T-FIX-2016519：方向性盲听键（裁决 3591 F-02）。
//!
//! - 前提复现：`[`（`Action::AuditionMain`）与 `]`（`Action::AuditionProposal`）此前都落到
//!   同一个 `invoke_audition_toggle()`，按哪键都只是翻转同一开关。
//! - 修复判据：`[` 恒听主线（不在盲听里就保持主线，幂等）；`]` 恒听 AI 提案分支
//!   （已在盲听里就不再动作，不重排切换帧，幂等）。两键各按两次都只产生一次状态变化。

use std::cell::RefCell;
use std::rc::Rc;

use yeban_app::bridge::demo_project;
use yeban_app::engine_host::{AuditionSwitchOutcome, AuditionTarget, EngineHost};

fn host() -> EngineHost {
    let project = Rc::new(RefCell::new(demo_project()));
    let mut engine = EngineHost::new();
    engine.reload(&project.borrow(), 0).expect("引擎重建");
    engine.stop();
    engine
}

fn switch_frame(engine: &mut EngineHost) -> Option<u64> {
    engine
        .runtime_for_criteria()
        .and_then(|runtime| runtime.audition_switch_frame())
}

#[test]
fn premise_shared_toggle_would_flip_on_every_press() {
    // 前提复现：旧路径（toggle）在"没有提案工程"时连停都做不了，且两次按键必然一来一回。
    // 这里只证明"翻转"语义与"定死一侧"不同：翻转第二次一定把第一次的结果撤掉。
    let mut engine = host();
    let main = demo_project();
    let proposal = main.clone();
    assert_eq!(
        engine.toggle_audition(&main, &proposal),
        yeban_app::engine_host::AuditionOutcome::Started
    );
    assert!(engine.is_auditioning());
    assert_eq!(
        engine.toggle_audition(&main, &proposal),
        yeban_app::engine_host::AuditionOutcome::Stopped
    );
    assert!(!engine.is_auditioning());
}

#[test]
fn bracket_left_holds_main_and_is_idempotent() {
    let mut engine = host();
    assert!(!engine.is_auditioning());

    // 已经在主线：按两次 `[` 都必须是"什么都不做"，而不是开盲听。
    for press in 1..=2 {
        let outcome = engine.switch_audition_to(AuditionTarget::Main, None, None);
        eprintln!("[ press {press} ] = {outcome:?}");
        assert_eq!(outcome, AuditionSwitchOutcome::AlreadyMain);
        assert!(
            !engine.is_auditioning(),
            "第 {press} 次按 [ 之后必须仍在主线"
        );
        assert_eq!(engine.audition_target(), None);
    }
}

#[test]
fn bracket_right_holds_proposal_and_is_idempotent() {
    let mut engine = host();
    let main = demo_project();
    let proposal = main.clone();

    let first = engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal));
    eprintln!("[ 1st ] = {first:?} target={:?}", engine.audition_target());
    assert_eq!(
        first,
        AuditionSwitchOutcome::Started,
        "第一次按 ] 必须真的开起盲听"
    );
    assert!(engine.is_auditioning());
    assert_eq!(engine.audition_target(), Some(AuditionTarget::Proposal));
    let frame_after_first = switch_frame(&mut engine);

    let second = engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal));
    eprintln!("[ 2nd ] = {second:?} frame={:?}", switch_frame(&mut engine));
    assert_eq!(
        second,
        AuditionSwitchOutcome::AlreadyProposal,
        "重复按 ] 必须幂等"
    );
    assert!(engine.is_auditioning(), "重复按 ] 不得把盲听关掉");
    assert_eq!(
        switch_frame(&mut engine),
        frame_after_first,
        "重复按 ] 不得重排切换帧"
    );
}

#[test]
fn brackets_alternate_and_stay_idempotent() {
    let mut engine = host();
    let main = demo_project();
    let proposal = main.clone();

    // ] → 提案侧
    assert_eq!(
        engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal)),
        AuditionSwitchOutcome::Started
    );
    // [ → 回主线
    assert_eq!(
        engine.switch_audition_to(AuditionTarget::Main, None, None),
        AuditionSwitchOutcome::Stopped
    );
    assert!(!engine.is_auditioning());
    // 再按 [ → 已在主线，幂等
    assert_eq!(
        engine.switch_audition_to(AuditionTarget::Main, None, None),
        AuditionSwitchOutcome::AlreadyMain
    );
    // 再按 ] → 重新开起
    assert_eq!(
        engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal)),
        AuditionSwitchOutcome::Started
    );
    // 再按 ] → 幂等
    assert_eq!(
        engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal)),
        AuditionSwitchOutcome::AlreadyProposal
    );
    assert!(engine.is_auditioning());
}
