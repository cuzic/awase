//! ADR-294（回復キー）の性質テストと、既知の報告の型の回帰テスト。
//!
//! 殻（`runtime/recovery_key.rs`・`runtime/key_pipeline.rs`、`#[cfg(windows)]`）が呼ぶ Linux でも動く部分
//! （核 `recovery_key::plan_recovery`、`PlatformState::apply_recovery_inner`、`ImeStateHub::assumed_hiragana_prediction_events`、
//! Engine の `recovery_key_of`・`on_input`・`ForceEngineOn`・`EnableForRecovery`・`Decision::remove_ime_set_open`）を、
//! 殻と同じ順で呼ぶ。到達しうる状態の組（旧 belief・候補 Z・半角英数のトグル・戻り待ち・言語検出の由来・
//! Engine の `user_enabled`・入力中か否か）から、回復キーを 1 回押すと次がそろうことを固定する（ADR-294 決定1・5）:
//! (b) 旧と Z の両方が開・かな、(c) 半角英数のトグル・戻り待ち・言語検出の由来が無い、(d) `user_enabled` が ON・Engine が活性、
//! 入力中かもしれないなら IME への書き込みの指令（`SetOpen`）が出ない。
//!
//! 閉じる方向の回復キー（決定9、Ctrl+無変換 = `RecoveryTrigger::ImeOffCombo`）は、1 回押すと旧・Z とも閉、追跡の段階が
//! None、持ち越し状態の解除、`user_enabled` は変わらず、入力中でも書き込みの指令（`SetOpen{false}`）が出る。

use super::foreground_scope::ForegroundScope;
use super::hub_clock::HubClock;
use super::ime_event::{
    ImeEvent, InputModeApplyResult, InputModeApplyStrategy, ObservationConfidence,
    ObservationSource, UserIntentSource,
};
use super::key_effect_predictor::{KeyTrack, PredictedEffect, Prediction, Stage};
use super::recovery_key::{
    overwrites_input_mode, plan_recovery, CompositionEvidence, RecoveryBeliefWrite,
    RecoveryTrigger, RepeatKeyFacts, RepeatWindow,
};
use super::scope_belief::{kana_on, WindowFacts};
use super::{PlatformState, TickMs};
use awase::config::{ConfirmMode, ParsedKeyCombo};
use awase::engine::{
    Decision, Engine, EngineCommand, ImeEffect, InputContext, InputModeState, NicolaFsm,
    RecoveryKey, SpecialKeyCombos,
};
use awase::scanmap::KeyboardModel;
use awase::types::{
    ImeRelevance, KeyClassification, KeyEventType, ModifierState, PressId, RawKeyEvent, ScanCode,
    VkCode,
};
use awase::yab::YabLayout;
use proptest::prelude::*;

const VK_CONVERT: VkCode = VkCode(0x1C);
const VK_NONCONVERT: VkCode = VkCode(0x1D);
const BASE_TICK: u64 = 10_000_000;

fn ps() -> PlatformState {
    let mut ps = PlatformState::for_test(HubClock::manual(BASE_TICK, std::time::Instant::now()));
    ps.ime.set_engine_belief_z(true);
    // 候補 Z のスコープ（読めない窓: Chrome/Windows Terminal 型。IMM 系の観測は反証に使わない）。
    ps.ime.scope_shadow_focus(
        1,
        WindowFacts {
            imm_trusted: false,
            inherit_open_on_entry: false,
            new_thread: false,
            on_lean: true,
        },
        TickMs(BASE_TICK),
    );
    ps.ime.scope_shadow_end_focus(TickMs(BASE_TICK));
    ps
}

fn engine() -> Engine {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../layout/nicola.yab");
    let content = std::fs::read_to_string(path).expect("nicola.yab");
    let layout = YabLayout::parse(&content, KeyboardModel::Jis).expect("nicola.yab");
    let fsm = NicolaFsm::new(layout, VK_NONCONVERT, VK_CONVERT, 100, ConfirmMode::Wait, 0);
    let combo = |ctrl, shift| ParsedKeyCombo {
        ctrl,
        shift,
        alt: false,
        vk: VK_CONVERT,
    };
    let mut e = Engine::new(
        fsm,
        SpecialKeyCombos {
            engine_on: vec![combo(true, true)],
            engine_off: vec![],
            ime_on: vec![combo(true, false)],
            // 決定9: 既定の Ctrl+無変換。
            ime_off: vec![ParsedKeyCombo {
                ctrl: true,
                shift: false,
                alt: false,
                vk: VK_NONCONVERT,
            }],
            ime_toggle: vec![],
        },
    );
    e.set_prev_active(true);
    e
}

fn ctx_of(ps: &PlatformState, ctrl: bool, shift: bool) -> InputContext {
    let b = ps.ime.engine_belief();
    InputContext {
        ime_on: b.open,
        input_mode: b.input_mode,
        is_japanese_ime: true,
        composing: false,
        modifiers: ModifierState {
            ctrl,
            alt: false,
            shift,
            win: false,
        },
        left_thumb_down: None,
        right_thumb_down: None,
    }
}

fn convert_down(ctrl: bool, shift: bool) -> RawKeyEvent {
    thumb_down(
        VK_CONVERT,
        ScanCode(0x79),
        KeyClassification::RightThumb,
        ctrl,
        shift,
    )
}

/// 無変換の Down（決定9 の Ctrl+無変換）。
fn nonconvert_down(ctrl: bool) -> RawKeyEvent {
    thumb_down(
        VK_NONCONVERT,
        ScanCode(0x7B),
        KeyClassification::LeftThumb,
        ctrl,
        false,
    )
}

fn thumb_down(
    vk_code: VkCode,
    scan_code: ScanCode,
    key_classification: KeyClassification,
    ctrl: bool,
    shift: bool,
) -> RawKeyEvent {
    RawKeyEvent {
        vk_code,
        scan_code,
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 1_000,
        key_classification,
        physical_pos: None,
        ime_relevance: ImeRelevance::default(),
        modifier_key: None,
        modifier_snapshot: ModifierState {
            ctrl,
            alt: false,
            shift,
            win: false,
        },
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        was_down: false,
        press_id: Some(PressId::new(42)),
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    }
}

fn has_set_open(d: &Decision) -> bool {
    match d {
        Decision::Consume { effects } | Decision::PassThroughWith { effects } => effects
            .iter()
            .any(|e| matches!(e, awase::engine::Effect::Ime(ImeEffect::SetOpen { .. }))),
        Decision::PassThrough => false,
    }
}

/// 回復の前の状態（到達しうる組）。
#[derive(Debug, Clone)]
struct Before {
    /// 旧の明示の開閉（`None` は明示操作なし）。
    old_open_intent: Option<bool>,
    /// Z が明示操作として英数（#949 型の `z-explicit` 英数。半角英数のトグル ON の写像）。
    z_explicit_eisu: bool,
    /// 旧の入力モードの観測（Medium 以上で受け入れられる）。
    old_mode_observed: Option<InputModeState>,
    /// 入力中の段階の予測（旧・Z の追跡に入る）。
    stage: Stage,
    /// 半角英数の持続トグル（`None` = 無し、`Some(lang_detect)`）。
    toggle: Option<bool>,
    /// 戻り待ち（別の窓で入って離れた）。
    return_pending: bool,
    user_enabled: bool,
    /// 観測の composing・GJI の候補窓・直近の GJI の書き込み。
    observed_composing: bool,
    gji_candidate_visible: bool,
    gji_recent_write: bool,
}

fn arb_before() -> impl Strategy<Value = Before> {
    (
        prop::option::of(any::<bool>()),
        any::<bool>(),
        prop::option::of(prop_oneof![
            Just(InputModeState::ObservedEisu),
            Just(InputModeState::ObservedRomaji),
            Just(InputModeState::ObservedKana),
        ]),
        prop_oneof![
            Just(Stage::None),
            Just(Stage::Typing),
            Just(Stage::ConvSpace),
            Just(Stage::Indeterminate),
        ],
        prop::option::of(any::<bool>()),
        any::<bool>(),
        any::<bool>(),
        (any::<bool>(), any::<bool>(), any::<bool>()),
    )
        .prop_map(
            |(
                old_open_intent,
                z_explicit_eisu,
                old_mode_observed,
                stage,
                toggle,
                return_pending,
                user_enabled,
                (observed_composing, gji_candidate_visible, gji_recent_write),
            )| Before {
                old_open_intent,
                z_explicit_eisu,
                old_mode_observed,
                stage,
                toggle,
                return_pending,
                user_enabled,
                observed_composing,
                gji_candidate_visible,
                gji_recent_write,
            },
        )
}

fn arb_trigger() -> impl Strategy<Value = RecoveryTrigger> {
    prop_oneof![
        Just(RecoveryTrigger::EngineOnKey),
        Just(RecoveryTrigger::ImeOnCombo),
        Just(RecoveryTrigger::ImeOffCombo),
        Just(RecoveryTrigger::TrayReset),
        Just(RecoveryTrigger::HiraganaKey),
    ]
}

/// 状態を組み立てる（本番の事象・口だけを使う）。
fn build(b: &Before) -> (PlatformState, Engine) {
    let mut ps = ps();
    let mut t = BASE_TICK + 10;
    let mut tick = || {
        t += 10;
        TickMs(t)
    };
    if let Some(open) = b.old_open_intent {
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: open,
                source: UserIntentSource::Command,
            },
            tick(),
        );
    }
    if b.z_explicit_eisu {
        ps.ime.dispatch_event(
            ImeEvent::InputModeApplied {
                mode: InputModeState::ObservedEisu,
                strategy: InputModeApplyStrategy::UserHalfWidthAlnumToggle,
                result: InputModeApplyResult::Applied,
            },
            tick(),
        );
    }
    if let Some(mode) = b.old_mode_observed {
        ps.ime.dispatch_event(
            ImeEvent::InputModeObserved {
                mode,
                source: ObservationSource::MozcShm,
                confidence: ObservationConfidence::High,
            },
            tick(),
        );
    }
    if b.stage != Stage::None {
        ps.ime.apply_key_effect_prediction(
            Prediction {
                effect: PredictedEffect {
                    open: None,
                    mode: None,
                },
                track: KeyTrack {
                    conv: None,
                    stage: b.stage,
                },
            },
            tick(),
        );
        let track = KeyTrack {
            conv: None,
            stage: b.stage,
        };
        ps.ime.scope_shadow_key(
            Some(super::scope_belief::ScopeEvent::Track { track }),
            tick(),
        );
    }
    let hwa = &mut ps.gate.half_width_alnum;
    if b.return_pending {
        hwa.commit_enter_imc(ForegroundScope { pid: 7, hwnd: 0x70 });
        let _ = hwa.suspend_toggle_for_return(tick());
    }
    if let Some(lang_detect) = b.toggle {
        hwa.commit_enter_gji(ForegroundScope { pid: 8, hwnd: 0x80 });
        if lang_detect {
            hwa.mark_entered_by_lang_detect();
        }
    }
    let mut engine = engine();
    let ctx = ctx_of(&ps, false, false);
    // 本番は belief が変わるたびに `notify_engine_refresh` が活性を同期する。
    let _ = engine.on_command(EngineCommand::RefreshState, &ctx);
    if !b.user_enabled {
        let _ = engine.on_command(EngineCommand::ToggleEngine, &ctx);
    }
    (ps, engine)
}

/// 押す前の belief（決定4′ の比較用）。
#[derive(Debug, Clone, Copy)]
struct BeliefBefore {
    old_mode: InputModeState,
    z_mode: InputModeState,
    user_enabled: bool,
}

/// 殻と同じ順で回復キーを 1 回押す。`consecutive` は続けて押した 2 回目以降か（決定6）、`gji_retains` は閉→開で英数を保持すると
/// 分かっている GJI か（決定4′）。戻り値: (IME への書き込みの指令〈`SetOpen`〉が出たか, 入力モードを上書きしたか)。
fn press(
    ps: &mut PlatformState,
    engine: &mut Engine,
    trigger: RecoveryTrigger,
    evidence: &CompositionEvidence,
    consecutive: bool,
    gji_retains: bool,
) -> (bool, bool) {
    let tick = TickMs(BASE_TICK + 10_000);
    let plan = plan_recovery(trigger, evidence, consecutive);
    assert!(plan.inner);
    let was_open_before = ps.ime.engine_belief().open;
    // ひらがなキーは IME 自身がかなへ SET する（表の予測と同じ）ので、決定4′ の対象外。
    // ひらがなキーは IME 自身がかなへ SET する（表の予測と同じ）、トレイは最後の手段（決定8）なので、決定4′ の対象外。
    let overwrite = trigger.opens_ime()
        && (matches!(
            trigger,
            RecoveryTrigger::HiraganaKey | RecoveryTrigger::TrayReset
        ) || overwrites_input_mode(was_open_before, gji_retains));
    let wrote = match trigger {
        RecoveryTrigger::ImeOffCombo => {
            // 決定9: Ctrl+無変換。入力中でも書き(`SetOpen{false}` を取り除かない)、belief は旧・Z とも閉の明示操作。
            // `user_enabled` は変えない。
            let user_enabled_before = engine.is_user_enabled();
            let ctx = ctx_of(ps, true, false);
            let ev = nonconvert_down(true);
            assert_eq!(
                engine.recovery_key_of(&ctx, &ev),
                Some(RecoveryKey::ImeOffCombo),
                "閉じる方向の回復キーとして照合される"
            );
            let mut d = engine.on_input(ev, &ctx);
            assert!(d.is_consumed());
            if !plan.ime_write {
                let _ = d.remove_ime_set_open();
            }
            assert_eq!(d.find_ime_set_open(), Some(false), "閉を書く指令");
            assert_eq!(
                d.find_ime_set_open_press(),
                Some(PressId::new(42)),
                "押下 ID が載る(殻が回復の閉として控える)"
            );
            ps.apply_recovery_inner(
                tick,
                Some(RecoveryBeliefWrite {
                    open: false,
                    overwrite_mode: false,
                    ime_write: plan.ime_write,
                }),
            );
            assert_eq!(
                engine.is_user_enabled(),
                user_enabled_before,
                "閉じる方向は user_enabled を変えない"
            );
            has_set_open(&d)
        }
        RecoveryTrigger::EngineOnKey | RecoveryTrigger::ImeOnCombo => {
            let shift = trigger == RecoveryTrigger::EngineOnKey;
            let ctx = ctx_of(ps, true, shift);
            let ev = convert_down(true, shift);
            let key = engine.recovery_key_of(&ctx, &ev);
            assert_eq!(
                key,
                Some(if shift {
                    RecoveryKey::EngineOn
                } else {
                    RecoveryKey::ImeOnCombo
                }),
                "回復キーとして照合される"
            );
            let mut d = engine.on_input(ev, &ctx);
            if !plan.ime_write {
                let _ = d.remove_ime_set_open();
            }
            let wrote = has_set_open(&d);
            ps.apply_recovery_inner(
                tick,
                Some(RecoveryBeliefWrite {
                    open: true,
                    overwrite_mode: overwrite,
                    ime_write: plan.ime_write,
                }),
            );
            assert!(
                engine.is_user_enabled(),
                "awase の回復キーは Engine 自身が user_enabled を ON にする"
            );
            wrote
        }
        RecoveryTrigger::TrayReset => {
            // 決定8: 常に書く。入力中なら先に未確定の文字を取り消す（殻は `reset_input_state_head(plan.cancel_composition)`）。
            assert!(plan.ime_write, "トレイは常に書く");
            assert_eq!(plan.cancel_composition, evidence.may_be_composing());
            ps.apply_recovery_inner(
                tick,
                Some(RecoveryBeliefWrite {
                    open: true,
                    overwrite_mode: overwrite,
                    ime_write: plan.ime_write,
                }),
            );
            // 殻（`recovery_from_tray`）と同じ: user_enabled を ON にし、読めない窓では Engine の SetOpen(true) を積む。
            let ctx = ctx_of(ps, false, false);
            let _ = engine.on_command(EngineCommand::EnableForRecovery, &ctx);
            let d = engine.on_command(EngineCommand::ForceEngineOn, &ctx);
            has_set_open(&d)
        }
        RecoveryTrigger::HiraganaKey => {
            // 表に行が無いひらがなキー（01M48BAF 型）。キー自体は IME へ素通しし、awase は何も書かない。belief は予測だけで入れ、
            // 開の明示意図は書かない。`user_enabled` は戻さない（U2）。
            let (p, z) = ps.ime.assumed_hiragana_prediction_events(tick);
            ps.ime.apply_key_effect_prediction(p, tick);
            ps.ime.scope_shadow_key(Some(z), tick);
            ps.apply_recovery_inner(tick, None);
            false
        }
    };
    let ctx = ctx_of(ps, false, false);
    let _ = engine.on_command(EngineCommand::RefreshState, &ctx);
    (wrote, overwrite)
}

fn belief_before(ps: &PlatformState, engine: &Engine) -> BeliefBefore {
    BeliefBefore {
        old_mode: ps.ime.input_mode(),
        z_mode: ps.ime.scope_shadow_view().input_mode,
        user_enabled: engine.is_user_enabled(),
    }
}

fn assert_recovered(
    ps: &PlatformState,
    engine: &Engine,
    trigger: RecoveryTrigger,
    before: BeliefBefore,
    overwrite: bool,
) {
    let now = TickMs(BASE_TICK + 10_000);
    if trigger == RecoveryTrigger::ImeOffCombo {
        assert_closed(ps, engine, before);
        return;
    }
    // (b) 旧と Z の両方が開・かな（決定4′: 閉の GJI が英数を保持する組は入力モードを上書きしない）。
    assert!(ps.ime.effective_open_at(now), "旧の開");
    let z = ps.ime.scope_shadow_view();
    assert!(z.open, "Z の開: {z:?}");
    if overwrite {
        assert!(
            ps.ime.input_mode().is_romaji_capable(),
            "旧のかな: {:?}",
            ps.ime.input_mode()
        );
        assert!(kana_on(z.open, z.input_mode), "Z の開・かな: {z:?}");
    } else {
        assert_eq!(
            ps.ime.input_mode(),
            before.old_mode,
            "入力モードは上書きしない"
        );
        assert_eq!(z.input_mode, before.z_mode, "Z の入力モードは上書きしない");
    }
    // 両方が開で入力中の段階を追跡しているときは、段階を消さないよう開の明示操作を書かない（開のまま）。
    if !super::recovery_key::stage_may_be_composing(z.track.stage) {
        assert_eq!(z.basis, "z-explicit", "Z は明示操作として開");
    }
    // (c) 持ち越し状態の解除。
    let hwa = &ps.gate.half_width_alnum;
    assert!(!hwa.is_toggle_active());
    assert!(!hwa.has_return_pending());
    assert!(!hwa.is_entered_by_lang_detect());
    // (d) awase の回復キーは user_enabled を ON に、ひらがなキーは変えない（U2）。
    if trigger == RecoveryTrigger::HiraganaKey {
        assert_eq!(engine.is_user_enabled(), before.user_enabled);
        // belief は予測で入れ、開の明示意図は書かない（PR #965 レビュー 1・2）。予測（BUG-233 の保持・柵の根拠）は残る。
        assert!(ps
            .ime
            .model()
            .key_effect()
            .is_some_and(|p| p.open == Some(true)));
    } else {
        assert!(engine.is_user_enabled());
    }
    if engine.is_user_enabled() && overwrite {
        assert!(engine.compute_active(&ctx_of(ps, false, false)));
    }
}

/// 決定9: 閉じる方向の回復キーの後の状態。旧・Z とも閉(明示操作)、追跡の段階が None、持ち越し状態の解除、
/// `user_enabled` は押す前のまま、Engine は非活性。
fn assert_closed(ps: &PlatformState, engine: &Engine, before: BeliefBefore) {
    let now = TickMs(BASE_TICK + 10_000);
    assert!(!ps.ime.effective_open_at(now), "旧の閉");
    let z = ps.ime.scope_shadow_view();
    assert!(!z.open, "Z の閉: {z:?}");
    assert_eq!(z.basis, "z-explicit", "Z は明示操作として閉");
    assert_eq!(ps.ime.model().key_track().stage, Stage::None, "旧の段階");
    assert_eq!(z.track.stage, Stage::None, "Z の段階");
    assert_eq!(ps.ime.explicit_intent(), Some(false), "閉の明示意図");
    let hwa = &ps.gate.half_width_alnum;
    assert!(!hwa.is_toggle_active());
    assert!(!hwa.has_return_pending());
    assert!(!hwa.is_entered_by_lang_detect());
    assert_eq!(engine.is_user_enabled(), before.user_enabled);
    assert!(!engine.compute_active(&ctx_of(ps, false, false)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// ADR-294 決定5: どの到達しうる状態からでも、回復キーを 1 回押すと (b)(c)(d) がそろい、入力中かもしれないなら
    /// IME への書き込みの指令が出ない（続けて押した 2 回目は書く。ひらがなキーは常に書かない）。
    #[test]
    fn one_recovery_key_press_recovers(
        b in arb_before(),
        trigger in arb_trigger(),
        consecutive in any::<bool>(),
        gji_retains in any::<bool>(),
    ) {
        let (mut ps, mut engine) = build(&b);
        let evidence = CompositionEvidence {
            observed_composing: b.observed_composing,
            tracked_stage: ps.ime.model().key_track().stage,
            z_tracked_stage: ps.ime.scope_shadow_view().track.stage,
            gji_candidate_visible: b.gji_candidate_visible,
            gji_recent_write: b.gji_recent_write,
        };
        let composing = evidence.may_be_composing();
        let before = belief_before(&ps, &engine);
        let (wrote, overwrite) =
            press(&mut ps, &mut engine, trigger, &evidence, consecutive, gji_retains);
        assert_recovered(&ps, &engine, trigger, before, overwrite);
        let expect_write = match trigger {
            RecoveryTrigger::HiraganaKey => false,
            RecoveryTrigger::TrayReset | RecoveryTrigger::ImeOffCombo => true,
            RecoveryTrigger::EngineOnKey | RecoveryTrigger::ImeOnCombo => !composing || consecutive,
        };
        prop_assert_eq!(
            wrote,
            expect_write,
            "awase のキーは入力中の 1 回目は書かず、トレイは常に書き、ひらがなキーは書かない"
        );
        if wrote {
            // 決定7: IME へ書き込んだら旧・Z の両方の追跡の段階を消す（古い入力中の段階を残さない）。
            prop_assert_eq!(ps.ime.model().key_track().stage, Stage::None);
            prop_assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
        } else if b.stage != Stage::None && b.old_open_intent != Some(false) {
            // 書かなかった（入力中の 1 回目・ひらがなキー）なら、入力中の段階は消さない。旧・Z とも。
            prop_assert_eq!(ps.ime.model().key_track().stage, b.stage);
            prop_assert_eq!(ps.ime.scope_shadow_view().track.stage, b.stage);
        }
    }
}

/// ADR-294 決定6（所有者の決定 U4(a)）: 入力中とみなされる状態で、1 回目は書かず、続けて押した 2 回目は書く。間に文字キーを
/// 挟むと続きが切れ、自動リピート・修飾キー単独の押し直しは数えない。
#[test]
fn second_consecutive_recovery_key_writes_while_composing() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: false,
        old_mode_observed: None,
        stage: Stage::Typing,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let evidence = CompositionEvidence {
        tracked_stage: ps.ime.model().key_track().stage,
        ..CompositionEvidence::default()
    };
    assert!(
        evidence.may_be_composing(),
        "前提: 古い Typing の追跡で入力中とみなされる"
    );
    const A: RepeatWindow = RepeatWindow::Foreground(0xA);
    let key = |recovery_key: bool, auto_repeat, modifier_only| RepeatKeyFacts {
        recovery_window: recovery_key.then_some(A),
        auto_repeat,
        modifier_only,
    };
    let push = |ps: &mut PlatformState, engine: &mut Engine, f: RepeatKeyFacts| -> bool {
        let consecutive = ps.gate.recovery_repeat.note_key_down(f);
        if f.recovery_window.is_some() && !f.auto_repeat {
            press(
                ps,
                engine,
                RecoveryTrigger::EngineOnKey,
                &evidence,
                consecutive,
                false,
            )
            .0
        } else {
            false
        }
    };
    assert!(
        !push(&mut ps, &mut engine, key(true, false, false)),
        "1 回目は書かない"
    );
    // 決定7: 書かなかった 1 回目は段階を残す。
    assert_eq!(ps.ime.model().key_track().stage, Stage::Typing);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::Typing);
    assert!(
        !push(&mut ps, &mut engine, key(true, true, false)),
        "リピートは数えない"
    );
    let _ = push(&mut ps, &mut engine, key(false, false, true));
    assert!(
        push(&mut ps, &mut engine, key(true, false, false)),
        "続けて 2 回目は書く（修飾キー単独の押し直しは挟んでよい）"
    );
    // 決定7: 書いた 2 回目は旧・Z の両方の段階を消す。
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
    let _ = push(&mut ps, &mut engine, key(false, false, false));
    assert!(
        !push(&mut ps, &mut engine, key(true, false, false)),
        "間に文字キーを挟むと 1 回目に戻る"
    );
    // PR #965 再レビュー: 窓を切り替えた後の 1 回目は書かない（窓 A の 1 回目の続きにしない）。
    assert!(
        push(&mut ps, &mut engine, key(true, false, false)),
        "前提: 続けて 2 回目"
    );
    ps.gate.recovery_repeat.reset_on_focus_change();
    assert!(
        !push(&mut ps, &mut engine, key(true, false, false)),
        "窓を切り替えた後の 1 回目は書かない"
    );
    // PR #965 3 回目のレビュー: 同じプロセスの別の窓・タブ（前面の窓が違う）で押した 1 回目も書かない。
    assert!(
        push(&mut ps, &mut engine, key(true, false, false)),
        "前提: 窓 A で続けて 2 回目"
    );
    let other_window = RepeatKeyFacts {
        recovery_window: Some(RepeatWindow::Foreground(0xB)),
        auto_repeat: false,
        modifier_only: false,
    };
    assert!(
        !push(&mut ps, &mut engine, other_window),
        "別の窓での 1 回目は書かない"
    );
    // エンジンより前に返ったキー（NonText の窓・`[[keymap]]`・`[[post_bypass]]`）も続きを切る。
    ps.gate.recovery_repeat.note_other_key_down(false, false);
    assert!(
        !push(&mut ps, &mut engine, key(true, false, false)),
        "エンジンより前に返ったキーの後の回復キーは 1 回目"
    );
}

/// PR #965 レビュー 1・2: 物理のひらがなキーの回復は開の明示意図を書かない。打鍵の予測（`key_effect`、BUG-233 の保持の武装と
/// `KEY_EFFECT_SETTLE_MS` の柵の根拠）が残り、明示意図（`last_intent`）が立たない（drift correction の授権にならない）。
/// U2: user_enabled は戻さない。
#[test]
fn hiragana_key_recovery_keeps_prediction_and_writes_no_intent() {
    let b = Before {
        old_open_intent: None,
        z_explicit_eisu: true,
        old_mode_observed: Some(InputModeState::ObservedEisu),
        stage: Stage::None,
        toggle: Some(true),
        return_pending: false,
        user_enabled: false,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::HiraganaKey,
        &CompositionEvidence::default(),
        false,
        false,
    );
    assert!(!wrote);
    assert_recovered(
        &ps,
        &engine,
        RecoveryTrigger::HiraganaKey,
        before,
        overwrite,
    );
    assert!(ps
        .ime
        .model()
        .key_effect()
        .is_some_and(|p| p.open == Some(true)));
    assert_eq!(ps.ime.explicit_intent(), None, "開の明示意図を書かない");
    assert!(
        !engine.is_user_enabled(),
        "U2: ひらがなキーは user_enabled を戻さない"
    );
}

/// PR #965 レビュー 5（決定4′）: 閉の GJI で英数を追跡しているときに Ctrl+変換。開は書くが入力モードは英数のまま
/// （GJI は閉→開で英数を保持する。かなへ上書きすると BUG-159 のリテラルが出る。develop の振る舞いを保つ）。
#[test]
fn closed_gji_with_tracked_eisu_keeps_mode_on_ime_on_combo() {
    let b = Before {
        old_open_intent: Some(false),
        z_explicit_eisu: true,
        old_mode_observed: Some(InputModeState::ObservedEisu),
        stage: Stage::None,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    assert!(!ps.ime.engine_belief().open, "前提: 閉");
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::ImeOnCombo,
        &CompositionEvidence::default(),
        false,
        true,
    );
    assert!(wrote);
    assert!(!overwrite);
    assert_recovered(&ps, &engine, RecoveryTrigger::ImeOnCombo, before, overwrite);
    assert_eq!(
        ps.ime.engine_belief().input_mode,
        InputModeState::ObservedEisu
    );
}

/// 報告 01M69DKE 型: belief が英数（旧・Z とも）のまま、エンジン ON キーを押しても Engine が戻らなかった。
#[test]
fn report_01m69dke_engine_on_key_with_eisu_belief_recovers() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: true,
        old_mode_observed: Some(InputModeState::ObservedEisu),
        stage: Stage::None,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    assert!(
        !engine.compute_active(&ctx_of(&ps, false, false)),
        "前提: 英数で非活性"
    );
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::EngineOnKey,
        &CompositionEvidence::default(),
        false,
        false,
    );
    assert!(wrote);
    assert_recovered(
        &ps,
        &engine,
        RecoveryTrigger::EngineOnKey,
        before,
        overwrite,
    );
}

/// #949 型: Z が `z-explicit` の英数（半角英数のトグル ON の写像）のまま、旧だけかなへ戻っていた。Ctrl+変換 で両方戻る。
#[test]
fn issue_949_z_explicit_eisu_recovers_with_ime_on_combo() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: true,
        old_mode_observed: Some(InputModeState::ObservedRomaji),
        stage: Stage::None,
        toggle: Some(false),
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    assert_eq!(
        ps.ime.engine_belief().input_mode,
        InputModeState::ObservedEisu,
        "前提: Engine が読む Z は英数"
    );
    let before = belief_before(&ps, &engine);
    let (_, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::ImeOnCombo,
        &CompositionEvidence::default(),
        false,
        false,
    );
    assert_recovered(&ps, &engine, RecoveryTrigger::ImeOnCombo, before, overwrite);
}

/// 報告 01M48BAF 型: 予測表に行の無いひらがなキー。開・ひらがなとみなして内側の回復を行い、IME へは何も足さない。
#[test]
fn report_01m48baf_hiragana_key_without_table_row_recovers() {
    let b = Before {
        old_open_intent: Some(false),
        z_explicit_eisu: true,
        old_mode_observed: None,
        stage: Stage::None,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::HiraganaKey,
        &CompositionEvidence::default(),
        false,
        false,
    );
    assert!(!wrote);
    assert_recovered(
        &ps,
        &engine,
        RecoveryTrigger::HiraganaKey,
        before,
        overwrite,
    );
}

/// 報告 01M5ZZY7 型: 半角英数のトグル中（戻り待ちもある）にトレイの「状態をリセット」。入力中でなければ開を書き、
/// 入力中なら書かずに内側だけ戻す。どちらもトグル・戻り待ちが解ける。
#[test]
fn report_01m5zzy7_tray_reset_during_toggle_recovers() {
    for composing in [false, true] {
        let b = Before {
            old_open_intent: Some(true),
            z_explicit_eisu: true,
            old_mode_observed: Some(InputModeState::ObservedEisu),
            stage: Stage::None,
            toggle: Some(false),
            return_pending: true,
            user_enabled: false,
            observed_composing: composing,
            gji_candidate_visible: false,
            gji_recent_write: false,
        };
        let (mut ps, mut engine) = build(&b);
        assert!(ps.gate.half_width_alnum.is_toggle_active());
        let before = belief_before(&ps, &engine);
        let (wrote, overwrite) = press(
            &mut ps,
            &mut engine,
            RecoveryTrigger::TrayReset,
            &CompositionEvidence {
                observed_composing: composing,
                ..CompositionEvidence::default()
            },
            false,
            false,
        );
        assert!(
            wrote,
            "決定8: トレイは入力中でも書く（入力中なら先に未確定の文字を取り消す）"
        );
        assert_recovered(&ps, &engine, RecoveryTrigger::TrayReset, before, overwrite);
    }
}

/// ADR-294 決定7(所有者の決定): 入力中でない状態(証拠は観測の composing だけ・段階は無い〈開の窓で古い Typing を消した後〉ではなく、
/// 段階が残っていても書くときの例として続けて 2 回目以外)で回復キーを押すと書き、旧・Z の段階が None になる。ここでは
/// 段階が残っている状態で、入力中の証拠として段階を数えない計画(続けて 2 回目)ではなく、観測の証拠なしの通常の 1 回目を見る
/// (段階が None なら入力中ではない)。
#[test]
fn recovery_key_writes_and_clears_stage_when_not_composing() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: true,
        old_mode_observed: None,
        stage: Stage::None,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::ImeOnCombo,
        &CompositionEvidence::default(),
        false,
        false,
    );
    assert!(wrote);
    assert_recovered(&ps, &engine, RecoveryTrigger::ImeOnCombo, before, overwrite);
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
}

/// ADR-294 決定7: 古い `Typing` が残っていても、IME へ書く(エンジン ON キーの続けて 2 回目)なら段階を消す。
#[test]
fn stale_typing_stage_is_cleared_when_the_recovery_writes() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: false,
        old_mode_observed: None,
        stage: Stage::Typing,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let evidence = CompositionEvidence {
        tracked_stage: ps.ime.model().key_track().stage,
        z_tracked_stage: ps.ime.scope_shadow_view().track.stage,
        ..CompositionEvidence::default()
    };
    let (wrote, _) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::EngineOnKey,
        &evidence,
        false,
        false,
    );
    assert!(!wrote, "1 回目は書かない");
    assert_eq!(
        ps.ime.model().key_track().stage,
        Stage::Typing,
        "段階は残る"
    );
    let (wrote, _) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::EngineOnKey,
        &evidence,
        true,
        false,
    );
    assert!(wrote, "続けて 2 回目は書く");
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
}

/// ADR-294 決定8(所有者の決定): トレイの「状態をリセット」は最後の手段。入力中(古い段階・観測の composing)でも 1 回で書き、
/// 入力中なら取り消しの指令(`cancel_composition`)が出て、旧・Z の段階が消え、内側の回復がそろう。
#[test]
fn tray_reset_writes_once_even_while_composing_and_cancels_the_composition() {
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: true,
        old_mode_observed: Some(InputModeState::ObservedEisu),
        stage: Stage::Typing,
        toggle: Some(true),
        return_pending: true,
        user_enabled: false,
        observed_composing: true,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let evidence = CompositionEvidence {
        observed_composing: true,
        tracked_stage: ps.ime.model().key_track().stage,
        z_tracked_stage: ps.ime.scope_shadow_view().track.stage,
        ..CompositionEvidence::default()
    };
    let plan = plan_recovery(RecoveryTrigger::TrayReset, &evidence, false);
    assert!(plan.ime_write && plan.cancel_composition);
    let before = belief_before(&ps, &engine);
    let (wrote, overwrite) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::TrayReset,
        &evidence,
        false,
        true,
    );
    assert!(wrote);
    assert!(
        overwrite,
        "最後の手段なので閉の GJI の英数の保持も上書きする"
    );
    assert_recovered(&ps, &engine, RecoveryTrigger::TrayReset, before, overwrite);
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
}

/// PR #967(ADR-295 決定1‴ と同じ規則に ADR-294 決定2 をそろえた): 入力中に別の窓へ移って戻ると、候補 Z のスコープの行には古い
/// `Typing` が残る(ADR-282 §4.5)が、戻ってから打鍵が無いので書き込みの止めの証拠にしない。回復キーの 1 回目で IME へ書き、
/// 旧・Z の段階が消える(旧の段階は窓切替で既に None)。
#[test]
fn stale_z_stage_after_window_round_trip_does_not_block_the_first_recovery_write() {
    use super::ime_event::{HwndId, ImePolicyProfile};
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: false,
        old_mode_observed: None,
        stage: Stage::Typing,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, mut engine) = build(&b);
    let facts = WindowFacts {
        imm_trusted: false,
        inherit_open_on_entry: false,
        new_thread: false,
        on_lean: true,
    };
    let t = BASE_TICK + 1_000;
    for (i, (hwnd, scope)) in [(0x2000_usize, 2), (0x1000, 1)].into_iter().enumerate() {
        let at = TickMs(t + 60_000 * i as u64);
        ps.ime.dispatch_event(
            ImeEvent::FocusChanged {
                from: None,
                to: HwndId(hwnd),
                profile: ImePolicyProfile::TsfNative,
                focus_epoch: 10 + i as u64,
            },
            at,
        );
        ps.ime.scope_shadow_focus(scope, facts, at);
        ps.ime.scope_shadow_end_focus(at);
    }
    assert_eq!(
        ps.ime.scope_shadow_view().track.stage,
        Stage::Typing,
        "Z の行には古い段階が残る"
    );
    let evidence = ps.ime.composition_evidence_at(t + 70_000).1;
    assert!(
        !evidence.may_be_composing(),
        "戻ってから打鍵の無い古い段階は書き込みの止めの証拠にしない: {evidence:?}"
    );
    let (wrote, _) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::EngineOnKey,
        &evidence,
        false,
        false,
    );
    assert!(wrote, "回復キーの 1 回目で書く");
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::None);
}

/// PR #967: `apply_recovery_belief` の「入力中の段階を消さない」判定も、Z の段階は今のフォーカスへ移った後のものだけを見る。
/// IME へは書かない(`ime_write=false`)、旧・Z とも開、段階は Z の古い行にだけある(窓の往復の後)とき、開の意図を書き、古い段階を消す。
#[test]
fn recovery_belief_without_ime_write_clears_stale_z_stage_after_window_round_trip() {
    use super::ime_event::{HwndId, ImePolicyProfile};
    let b = Before {
        old_open_intent: Some(true),
        z_explicit_eisu: false,
        old_mode_observed: None,
        stage: Stage::Typing,
        toggle: None,
        return_pending: false,
        user_enabled: true,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    };
    let (mut ps, _engine) = build(&b);
    let facts = WindowFacts {
        imm_trusted: false,
        inherit_open_on_entry: false,
        new_thread: false,
        on_lean: true,
    };
    let t = BASE_TICK + 1_000;
    for (i, (hwnd, scope)) in [(0x2000_usize, 2), (0x1000, 1)].into_iter().enumerate() {
        let at = TickMs(t + 60_000 * i as u64);
        ps.ime.dispatch_event(
            ImeEvent::FocusChanged {
                from: None,
                to: HwndId(hwnd),
                profile: ImePolicyProfile::TsfNative,
                focus_epoch: 10 + i as u64,
            },
            at,
        );
        ps.ime.scope_shadow_focus(scope, facts, at);
        ps.ime.scope_shadow_end_focus(at);
    }
    let at = TickMs(t + 70_000);
    assert!(
        ps.ime.effective_open_at(at) && ps.ime.scope_shadow_view().open,
        "旧・Z とも開"
    );
    assert_eq!(ps.ime.model().key_track().stage, Stage::None);
    assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::Typing);
    assert!(ps.ime.explicit_intent().is_none());
    ps.ime.apply_recovery_belief(
        at,
        RecoveryBeliefWrite {
            open: true,
            overwrite_mode: true,
            ime_write: false,
        },
    );
    assert!(ps.ime.explicit_intent().is_some(), "開の意図を書く");
    assert_eq!(
        ps.ime.scope_shadow_view().track.stage,
        Stage::None,
        "Z の古い段階を消す"
    );
}

// ── ADR-294 決定9: 閉じる方向の回復キー(Ctrl+無変換) ──

fn before_closing(stage: Stage, toggle: Option<bool>, user_enabled: bool) -> Before {
    Before {
        old_open_intent: Some(true),
        z_explicit_eisu: false,
        old_mode_observed: None,
        stage,
        toggle,
        return_pending: toggle.is_some(),
        user_enabled,
        observed_composing: false,
        gji_candidate_visible: false,
        gji_recent_write: false,
    }
}

/// 決定9: 入力中(Typing の追跡・観測の composing)に 1 回押しても、閉の指令が出て(続けて 2 回目を待たない)、旧・Z の段階が消える。
#[test]
fn ime_off_combo_writes_once_even_while_composing() {
    let (mut ps, mut engine) = build(&before_closing(Stage::Typing, None, true));
    let evidence = CompositionEvidence {
        observed_composing: true,
        tracked_stage: ps.ime.model().key_track().stage,
        z_tracked_stage: ps.ime.scope_shadow_view().track.stage,
        ..CompositionEvidence::default()
    };
    assert!(evidence.may_be_composing(), "前提: 入力中");
    let plan = plan_recovery(RecoveryTrigger::ImeOffCombo, &evidence, false);
    assert!(plan.ime_write && !plan.cancel_composition);
    let before = belief_before(&ps, &engine);
    let (wrote, _) = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::ImeOffCombo,
        &evidence,
        false,
        false,
    );
    assert!(wrote, "入力中でも 1 回で閉を書く");
    assert_closed(&ps, &engine, before);
}

/// 決定9: 半角英数のトグル(言語検出の由来を含む)・戻り待ち・追跡の段階が解ける。user_enabled は変わらない(OFF のままも ON のままも)。
#[test]
fn ime_off_combo_clears_toggle_and_stage_and_keeps_user_enabled() {
    for user_enabled in [true, false] {
        for lang_detect in [false, true] {
            let (mut ps, mut engine) = build(&before_closing(
                Stage::ConvSpace,
                Some(lang_detect),
                user_enabled,
            ));
            assert!(
                ps.gate.half_width_alnum.is_toggle_active(),
                "前提: トグル中"
            );
            let before = belief_before(&ps, &engine);
            let (wrote, _) = press(
                &mut ps,
                &mut engine,
                RecoveryTrigger::ImeOffCombo,
                &CompositionEvidence::default(),
                false,
                false,
            );
            assert!(wrote);
            assert_closed(&ps, &engine, before);
        }
    }
}

/// 決定9: 修飾なしの `keys.ime_off`(無変換単独)は閉じる方向の回復キーではない(ADR-206・BUG-159、U3 と同じ理由)。
/// 自動リピートの Down は消費だけで閉の指令を作らない。
#[test]
fn bare_ime_off_and_auto_repeat_are_not_close_recovery_keys() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../layout/nicola.yab");
    let content = std::fs::read_to_string(path).expect("nicola.yab");
    let layout = YabLayout::parse(&content, KeyboardModel::Jis).expect("nicola.yab");
    let fsm = NicolaFsm::new(layout, VK_NONCONVERT, VK_CONVERT, 100, ConfirmMode::Wait, 0);
    let bare = Engine::new(
        fsm,
        SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![ParsedKeyCombo {
                ctrl: false,
                shift: false,
                alt: false,
                vk: VK_NONCONVERT,
            }],
            ime_toggle: vec![],
        },
    );
    let ps = ps();
    assert_eq!(
        bare.recovery_key_of(&ctx_of(&ps, false, false), &nonconvert_down(false)),
        None,
        "修飾なしの無変換は対象外"
    );
    let mut engine = engine();
    let ctx = ctx_of(&ps, true, false);
    let mut repeat = nonconvert_down(true);
    repeat.was_down = true;
    repeat.press_id = None;
    assert_eq!(engine.recovery_key_of(&ctx, &repeat), None);
    let d = engine.on_input(repeat, &ctx);
    assert!(d.is_consumed());
    assert_eq!(d.find_ime_set_open(), None, "リピートは閉の指令を作らない");
}

/// 決定9: 閉じる方向は続けて押したかの追跡に数えない(他のキーとして続きを切る)。殻は `counts_for_repeat` が偽の回復キーで
/// `recovery_window: None` を渡す。Ctrl+変換 → Ctrl+無変換 → Ctrl+変換 の 3 回目は 1 回目に戻る。
#[test]
fn ime_off_combo_cuts_the_consecutive_chain() {
    const A: RepeatWindow = RepeatWindow::Foreground(0xA);
    let facts = |t: RecoveryTrigger| RepeatKeyFacts {
        recovery_window: t.counts_for_repeat().then_some(A),
        auto_repeat: false,
        modifier_only: false,
    };
    let mut ps = ps();
    let r = &mut ps.gate.recovery_repeat;
    assert!(!r.note_key_down(facts(RecoveryTrigger::ImeOnCombo)));
    assert!(!r.note_key_down(facts(RecoveryTrigger::ImeOffCombo)));
    assert!(
        !r.note_key_down(facts(RecoveryTrigger::ImeOnCombo)),
        "閉じる方向を挟むと 1 回目"
    );
}
