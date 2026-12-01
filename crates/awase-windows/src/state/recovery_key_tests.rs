//! ADR-294（回復キー）の性質テストと、既知の報告の型の回帰テスト。
//!
//! 殻（`runtime/recovery_key.rs`・`runtime/key_pipeline.rs`、`#[cfg(windows)]`）が呼ぶ Linux でも動く部分
//! （核 `recovery_key::plan_recovery`、`PlatformState::apply_recovery_inner`、`ImeStateHub::assumed_hiragana_prediction_events`、
//! Engine の `recovery_key_of`・`on_input`・`ForceEngineOn`・`EnableForRecovery`・`Decision::remove_ime_set_open`）を、
//! 殻と同じ順で呼ぶ。到達しうる状態の組（旧 belief・候補 Z・半角英数のトグル・戻り待ち・言語検出の由来・
//! Engine の `user_enabled`・入力中か否か）から、回復キーを 1 回押すと次がそろうことを固定する（ADR-294 決定1・5）:
//! (b) 旧と Z の両方が開・かな、(c) 半角英数のトグル・戻り待ち・言語検出の由来が無い、(d) `user_enabled` が ON・Engine が活性、
//! 入力中かもしれないなら IME への書き込みの指令（`SetOpen`）が出ない。

use super::foreground_scope::ForegroundScope;
use super::hub_clock::HubClock;
use super::ime_event::{
    ImeEvent, InputModeApplyResult, InputModeApplyStrategy, ObservationConfidence,
    ObservationSource, UserIntentSource,
};
use super::key_effect_predictor::{KeyTrack, PredictedEffect, Prediction, Stage};
use super::recovery_key::{plan_recovery, CompositionEvidence, RecoveryTrigger};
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
            ime_off: vec![],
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
    RawKeyEvent {
        vk_code: VK_CONVERT,
        scan_code: ScanCode(0x79),
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 1_000,
        key_classification: KeyClassification::RightThumb,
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

/// 殻と同じ順で回復キーを 1 回押す。戻り値: IME への書き込みの指令（`SetOpen`）が出たか。
fn press(
    ps: &mut PlatformState,
    engine: &mut Engine,
    trigger: RecoveryTrigger,
    evidence: &CompositionEvidence,
) -> bool {
    let tick = TickMs(BASE_TICK + 10_000);
    let plan = plan_recovery(trigger, evidence);
    assert!(plan.inner);
    let wrote = match trigger {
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
            ps.apply_recovery_inner(tick);
            // 殻（`recovery_inner`）と同じ: Engine 自身が ON にしていなければ（ここでは起きないはず）ON にする。
            assert!(
                engine.is_user_enabled(),
                "回復キーは Engine 自身が user_enabled を ON にする"
            );
            wrote
        }
        RecoveryTrigger::TrayReset => {
            ps.apply_recovery_inner(tick);
            let ctx = ctx_of(ps, false, false);
            let d = engine.on_command(
                if plan.ime_write {
                    EngineCommand::ForceEngineOn
                } else {
                    EngineCommand::EnableForRecovery
                },
                &ctx,
            );
            has_set_open(&d)
        }
        RecoveryTrigger::HiraganaKey => {
            // 表に行が無いひらがなキー（01M48BAF 型）。キー自体は IME へ素通しし、awase は何も書かない。
            let (p, z) = ps.ime.assumed_hiragana_prediction_events(tick);
            ps.ime.apply_key_effect_prediction(p, tick);
            ps.ime.scope_shadow_key(Some(z), tick);
            ps.apply_recovery_inner(tick);
            let ctx = ctx_of(ps, false, false);
            let d = engine.on_command(EngineCommand::EnableForRecovery, &ctx);
            has_set_open(&d)
        }
    };
    let ctx = ctx_of(ps, false, false);
    let _ = engine.on_command(EngineCommand::RefreshState, &ctx);
    wrote
}

fn assert_recovered(ps: &PlatformState, engine: &Engine) {
    let now = TickMs(BASE_TICK + 10_000);
    // (b) 旧と Z の両方が開・かな。
    assert!(ps.ime.effective_open_at(now), "旧の開");
    assert!(
        ps.ime.input_mode().is_romaji_capable(),
        "旧のかな: {:?}",
        ps.ime.input_mode()
    );
    let z = ps.ime.scope_shadow_view();
    assert!(kana_on(z.open, z.input_mode), "Z の開・かな: {z:?}");
    // 両方が開で入力中の段階を追跡しているときは、段階を消さないよう開の明示操作を書かない（開のまま）。
    if !super::recovery_key::stage_may_be_composing(z.track.stage) {
        assert_eq!(z.basis, "z-explicit", "Z は明示操作として開");
    }
    // (c) 持ち越し状態の解除。
    let hwa = &ps.gate.half_width_alnum;
    assert!(!hwa.is_toggle_active());
    assert!(!hwa.has_return_pending());
    assert!(!hwa.is_entered_by_lang_detect());
    // (d) user_enabled が ON で、Engine は活性。
    assert!(engine.is_user_enabled());
    assert!(engine.compute_active(&ctx_of(ps, false, false)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// ADR-294 決定5: どの到達しうる状態からでも、回復キーを 1 回押すと (b)(c)(d) がそろい、入力中かもしれないなら
    /// IME への書き込みの指令が出ない（ひらがなキーは常に出ない）。
    #[test]
    fn one_recovery_key_press_recovers(b in arb_before(), trigger in arb_trigger()) {
        let (mut ps, mut engine) = build(&b);
        let evidence = CompositionEvidence {
            observed_composing: b.observed_composing,
            tracked_stage: ps.ime.model().key_track().stage,
            z_tracked_stage: ps.ime.scope_shadow_view().track.stage,
            gji_candidate_visible: b.gji_candidate_visible,
            gji_recent_write: b.gji_recent_write,
        };
        let composing = evidence.may_be_composing();
        let wrote = press(&mut ps, &mut engine, trigger, &evidence);
        assert_recovered(&ps, &engine);
        if composing || trigger == RecoveryTrigger::HiraganaKey {
            prop_assert!(!wrote, "入力中・ひらがなキーでは IME へ書かない");
        } else {
            prop_assert!(wrote, "入力中でなければ awase の回復キーは開を書く");
        }
        // 入力中の段階は消さない（入力中の回復で追跡を壊さない）。旧・Z とも。
        if b.stage != Stage::None && b.old_open_intent != Some(false) {
            prop_assert_eq!(ps.ime.model().key_track().stage, b.stage);
        }
    }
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
    let wrote = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::EngineOnKey,
        &CompositionEvidence::default(),
    );
    assert!(wrote);
    assert_recovered(&ps, &engine);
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
    let _ = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::ImeOnCombo,
        &CompositionEvidence::default(),
    );
    assert_recovered(&ps, &engine);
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
    let wrote = press(
        &mut ps,
        &mut engine,
        RecoveryTrigger::HiraganaKey,
        &CompositionEvidence::default(),
    );
    assert!(!wrote);
    assert_recovered(&ps, &engine);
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
        let wrote = press(
            &mut ps,
            &mut engine,
            RecoveryTrigger::TrayReset,
            &CompositionEvidence {
                observed_composing: composing,
                ..CompositionEvidence::default()
            },
        );
        assert_eq!(wrote, !composing);
        assert_recovered(&ps, &engine);
    }
}
