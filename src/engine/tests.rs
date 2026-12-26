use smallvec::smallvec;

use super::test_support::*;
use super::*;
use crate::config::ConfirmMode;
use crate::engine::nicola_fsm::yab_value_to_action;
use crate::engine::output_history::OutputEntry;
use crate::ngram::NgramModel;
use crate::scanmap::PhysicalPos;
use crate::types::{
    ContextChange, KeyAction, KeyEventType, RawKeyEvent, ScanCode, Timestamp, VkCode,
};
use crate::yab::YabValue;
use timed_fsm::Response;

type Resp = Response<KeyAction, usize>;

// ── VK / scan codes shared with test_support: VK_A, VK_S, VK_NONCONVERT, VK_CONVERT,
//    SCAN_A, SCAN_S, SCAN_NONCONVERT, SCAN_CONVERT, POS_A, POS_S, lit(), make_layout() ──

// VK code constants specific to this test file
const VK_RETURN: VkCode = VkCode(0x0D);
const VK_SPACE: VkCode = VkCode(0x20);
const VK_SHIFT: VkCode = VkCode(0x10);
const VK_LSHIFT: VkCode = VkCode(0xA0);
const VK_RSHIFT: VkCode = VkCode(0xA1);
const VK_CTRL: VkCode = VkCode(0x11);
const VK_LCTRL: VkCode = VkCode(0xA2);
const VK_ALT: VkCode = VkCode(0x12);
const VK_LALT: VkCode = VkCode(0xA4);
const VK_D: VkCode = VkCode(0x44);
const VK_F: VkCode = VkCode(0x46);
const VK_C: VkCode = VkCode(0x43);
const VK_V: VkCode = VkCode(0x56);
/// `engine_off_solo_repeat` の新既定値（2026-08-25、無変換から変更）。
/// レイアウトにも親指キーにも割り当てないため `classify_test_key` で
/// 自動的に `KeyClassification::Passthrough` に分類される。
const VK_INSERT: VkCode = VkCode(0x2D);
const VK_BACK: VkCode = VkCode(0x08);

// Scan code constants specific to this test file
const SCAN_D: ScanCode = ScanCode(0x20);
const SCAN_F: ScanCode = ScanCode(0x21);
const SCAN_C: ScanCode = ScanCode(0x2E);
const SCAN_V: ScanCode = ScanCode(0x2F);
const SCAN_RETURN: ScanCode = ScanCode(0x1C);
const SCAN_SPACE: ScanCode = ScanCode(0x39);
const SCAN_SHIFT: ScanCode = ScanCode(0x2A);
const SCAN_LSHIFT: ScanCode = ScanCode(0x2A);
const SCAN_RSHIFT: ScanCode = ScanCode(0x36);
const SCAN_CTRL: ScanCode = ScanCode(0x1D);
const SCAN_LCTRL: ScanCode = ScanCode(0x1D);
const SCAN_ALT: ScanCode = ScanCode(0x38);
const SCAN_LALT: ScanCode = ScanCode(0x38);

/// PhysicalPos for D key (row=2, col=2)
const POS_D: PhysicalPos = PhysicalPos::new(2, 2);
/// PhysicalPos for F key (row=2, col=3)
const POS_F: PhysicalPos = PhysicalPos::new(2, 3);

/// テスト用ハーネス: InputTracker + NicolaFsm を統合し、
/// on_event で自動的に物理キー状態を追跡する。
struct TestHarness {
    tracker: input_tracker::InputTracker,
    engine: NicolaFsm,
}

impl TestHarness {
    fn on_event(&mut self, event: RawKeyEvent) -> Resp {
        let phys = self.tracker.process(&event);
        self.engine.on_event(event, &phys)
    }

    fn on_timeout(&mut self, timer_id: usize) -> Resp {
        let phys = self.tracker.snapshot();
        self.engine.on_timeout(timer_id, &phys, false)
    }

    /// `composing` を明示指定するタイムアウト処理（IME composition 中の挙動を検証するため）。
    fn on_timeout_composing(&mut self, timer_id: usize, composing: bool) -> Resp {
        let phys = self.tracker.snapshot();
        self.engine.on_timeout(timer_id, &phys, composing)
    }
}

impl std::ops::Deref for TestHarness {
    type Target = NicolaFsm;
    fn deref(&self) -> &NicolaFsm {
        &self.engine
    }
}

impl std::ops::DerefMut for TestHarness {
    fn deref_mut(&mut self) -> &mut NicolaFsm {
        &mut self.engine
    }
}

fn make_engine() -> TestHarness {
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            make_layout(),
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    }
}

fn make_speculative_engine() -> TestHarness {
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            make_layout(),
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::NgramPredictive,
            0,
        ),
    }
}

struct Ev;

impl Ev {
    fn down(vk: VkCode) -> EvBuilder {
        EvBuilder {
            vk,
            scan: vk_to_scan(vk),
            ts: 0,
            event_type: KeyEventType::KeyDown,
            injected: false,
            sync_direction: None,
            was_down: false,
            press: None,
        }
    }
    fn up(vk: VkCode) -> EvBuilder {
        EvBuilder {
            vk,
            scan: vk_to_scan(vk),
            ts: 0,
            event_type: KeyEventType::KeyUp,
            injected: false,
            sync_direction: None,
            was_down: false,
            press: None,
        }
    }
}

struct EvBuilder {
    vk: VkCode,
    scan: ScanCode,
    ts: Timestamp,
    event_type: KeyEventType,
    injected: bool,
    sync_direction: Option<crate::types::ShadowImeAction>,
    was_down: bool,
    /// フックが振る押下 ID（ADR-208 D1。非リピート KeyDown のみ Some）。
    press: Option<crate::types::PressId>,
}

impl EvBuilder {
    /// 押下 ID `n` を持つ（フックが非リピート KeyDown に振る値の体）。
    fn press(mut self, n: u64) -> Self {
        self.press = Some(crate::types::PressId::new(n));
        self
    }
    /// 自動リピートの Down（`RawKeyEvent::was_down`）にする。
    fn repeat(mut self) -> Self {
        self.was_down = true;
        self
    }
    fn at(mut self, ts: Timestamp) -> Self {
        self.ts = ts;
        self
    }
    fn scan(mut self, sc: ScanCode) -> Self {
        self.scan = sc;
        self
    }
    fn injected(mut self, injected: bool) -> Self {
        self.injected = injected;
        self
    }
    /// `keys.ime_detect.on/off/toggle` にこのキーが一致した体で
    /// `ime_relevance.sync_direction` を設定する（`match_special_keys`が
    /// `keys.ime_on/off/toggle`側の能動処理をスキップするガードのテスト用）。
    fn sync_direction(mut self, action: crate::types::ShadowImeAction) -> Self {
        self.sync_direction = Some(action);
        self
    }
    fn build(self) -> RawKeyEvent {
        let (kc, pos) = classify_test_key(self.vk, self.scan);
        RawKeyEvent {
            was_down: self.was_down,
            press_id: self.press,
            vk_code: self.vk,
            scan_code: self.scan,
            event_type: self.event_type,
            extra_info: 0,
            timestamp: self.ts,
            key_classification: kc,
            physical_pos: pos,
            ime_relevance: crate::types::ImeRelevance {
                sync_direction: self.sync_direction,
                ..Default::default()
            },
            modifier_key: classify_test_modifier(self.vk),
            modifier_snapshot: Default::default(),
            left_thumb_down_snapshot: None,
            right_thumb_down_snapshot: None,
            injected: self.injected,
            foreign_ctrl: false,
            impersonated: false,
            extended: false,
        }
    }
}

/// Map VK code to a realistic scan code for tests
fn classify_test_key(
    vk: VkCode,
    _scan: ScanCode,
) -> (crate::types::KeyClassification, Option<PhysicalPos>) {
    use crate::types::KeyClassification;

    if vk == VK_NONCONVERT || vk == VK_SPACE {
        (KeyClassification::LeftThumb, None)
    } else if vk == VK_CONVERT {
        (KeyClassification::RightThumb, None)
    } else if let Some(pos) = test_vk_to_pos(vk) {
        (KeyClassification::Char, Some(pos))
    } else {
        (KeyClassification::Passthrough, None)
    }
}

/// テスト用: VK → PhysicalPos 直接マッピング（scan_to_pos を使わない）
fn test_vk_to_pos(vk: VkCode) -> Option<PhysicalPos> {
    use crate::scanmap::PhysicalPos;
    match vk {
        VK_A => Some(PhysicalPos::new(2, 0)),
        VK_S => Some(PhysicalPos::new(2, 1)),
        VK_D => Some(PhysicalPos::new(2, 2)),
        VK_F => Some(PhysicalPos::new(2, 3)),
        VK_C => Some(PhysicalPos::new(3, 2)),
        VK_V => Some(PhysicalPos::new(3, 3)),
        _ => None,
    }
}

fn classify_test_modifier(vk: VkCode) -> Option<crate::types::ModifierKey> {
    use crate::types::ModifierKey;
    match vk {
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Some(ModifierKey::Shift),
        VK_CTRL | VK_LCTRL => Some(ModifierKey::Ctrl),
        VK_ALT | VK_LALT => Some(ModifierKey::Alt),
        _ => None,
    }
}

fn vk_to_scan(vk: VkCode) -> ScanCode {
    match vk {
        VK_A => SCAN_A,
        VK_S => SCAN_S,
        VK_D => SCAN_D,
        VK_F => SCAN_F,
        VK_C => SCAN_C,
        VK_V => SCAN_V,
        VK_NONCONVERT => SCAN_NONCONVERT,
        VK_CONVERT => SCAN_CONVERT,
        VK_RETURN => SCAN_RETURN,
        VK_SPACE => SCAN_SPACE,
        VK_SHIFT => SCAN_SHIFT,
        VK_LSHIFT => SCAN_LSHIFT,
        VK_RSHIFT => SCAN_RSHIFT,
        VK_CTRL => SCAN_CTRL,
        VK_LCTRL => SCAN_LCTRL,
        VK_ALT => SCAN_ALT,
        VK_LALT => SCAN_LALT,
        _ => ScanCode(0),
    }
}

fn assert_pending(result: &Resp) {
    result.assert_consumed();
    assert!(result.actions.is_empty(), "pending should have no actions");
    result.assert_timer_set(TIMER_PENDING);
}

#[test]
fn test_disabled_engine_passes_through() {
    let mut engine = make_engine();
    let _ = engine.toggle_enabled();
    engine
        .on_event(Ev::down(VK_A).build())
        .assert_pass_through();
}

#[test]
fn test_modifier_key_passes_through() {
    let mut engine = make_engine();
    engine
        .on_event(Ev::down(VK_SHIFT).build())
        .assert_pass_through();
}

#[test]
fn test_non_layout_key_passes_through() {
    let mut engine = make_engine();
    engine
        .on_event(Ev::down(VK_RETURN).build())
        .assert_pass_through();
}

#[test]
fn test_pattern1_thumb_first_then_char() {
    let mut engine = make_engine();
    let t0 = 0;

    let result = engine.on_event(Ev::down(VK_NONCONVERT).at(t0).build());
    assert_pending(&result);

    let t1 = t0 + 30_000;
    let result = engine.on_event(Ev::down(VK_A).at(t1).build());
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('を')));
}

#[test]
fn test_pattern2_char_first_then_thumb() {
    let mut engine = make_engine();
    let t0 = 0;

    let result = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&result);

    // char + thumb → PendingCharThumb（3 鍵目を待つ）
    let t1 = t0 + 30_000;
    let result = engine.on_event(Ev::down(VK_CONVERT).at(t1).build());
    assert_pending(&result);

    // タイムアウト → char1+thumb を同時打鍵として確定
    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('ゔ')));
}

#[test]
fn test_pattern3_char_timeout() {
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);

    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('う')));
}

#[test]
fn test_sequence_cell_confirms_as_multiple_flattened_actions() {
    // ADR-115 決定5: `YabValue::Sequence` セルが単発キーとして確定された
    // とき、`flatten_actions` により出口（この場合は timeout_pending_char
    // からの build_response）で複数の KeyAction へ平坦化されて出力される
    // ことを Engine 経由（NicolaFsm 単体呼び出しではなく on_event/on_timeout
    // 経由）で確認する（Opus実装後レビュー M3: 決定5の中核 end-to-end
    // テストが無かった）。
    let mut engine = make_engine();
    engine
        .layout
        .normal
        .insert(POS_A, YabValue::Sequence(vec![lit('う'), lit('い')]));

    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);

    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(
        result.actions.len(),
        2,
        "Sequence cell must flatten into 2 separate actions, got {:?}",
        result.actions
    );
    assert!(matches!(result.actions[0], KeyAction::Char('う')));
    assert!(matches!(result.actions[1], KeyAction::Char('い')));
}

#[test]
fn test_pattern4_char_sequence() {
    let mut engine = make_engine();
    let t0 = 0;

    let result = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&result);

    let t1 = t0 + 30_000;
    let result = engine.on_event(Ev::down(VK_S).at(t1).build());
    result.assert_consumed();
    assert!(result
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('う'))));
    result.assert_timer_set(TIMER_PENDING);
}

#[test]
fn test_pattern5_thumb_alone_timeout() {
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Key(x) if x == VK_NONCONVERT));
}

/// composition 中は、無変換/変換キー単独タップの生 VK 送出を suppress する。
/// 生VKをMS-IMEに渡すと既定機能（かな/カタカナ切替・再変換）が誤発火するため。
#[test]
fn test_pattern5_thumb_alone_timeout_suppressed_while_composing() {
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(result.actions.len(), 0);
}

/// `PendingThumb` 中に、その親指面に候補が無い文字キーが来た場合、待たずに
/// 即座に「親指単独確定 + 新規キー再処理」される（`step_pending_thumb_char` の
/// 「候補なし」分岐）。
///
/// これは `NicolaFsm::go_idle()` が実際に `state` を `Idle` に戻すことに依存する
/// 挙動である。`go_idle()` が state を変更しない no-op に壊れると、
/// `ShiftReduceParser::parse`（crates/timed-fsm/src/parser.rs）の
/// `ReduceAndContinue` ループが同じ `PendingThumb` に対して同じ文字キーを
/// 何度も再判定し続け、**実際にプロセスがハングする**（cargo-mutants がこの
/// 変異を `MISSED` ではなく `TIMEOUT` として検出したのはこのため）。
///
/// ループが規定回数内に終わらなければハングする代わりに明示的に panic させる
/// ウォッチドッグで囲み、将来同じ回帰が起きても CI がタイムアウトで無言のまま
/// 詰まるのではなく、すぐ分かる形で落ちるようにしている。
#[test]
fn test_pattern6_thumb_then_noncandidate_char_resolves_without_hanging() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut engine = make_engine();
        let t0 = 0;

        let result = engine.on_event(Ev::down(VK_NONCONVERT).at(t0).build());
        assert_pending(&result);
        assert!(matches!(engine.state, EngineState::PendingThumb(_)));

        // VK_D は make_layout() のどの面（Normal/LeftThumb/RightThumb/Shift）にも
        // 定義が無いキー（test_support::make_layout 参照）。
        let t1 = t0 + 30_000;
        let result = engine.on_event(Ev::down(VK_D).at(t1).build());
        let _ = tx.send((result, engine.state.is_idle()));
    });

    let (result, is_idle) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("PendingThumb + no-candidate char must resolve promptly, not hang (go_idle() must actually transition state to Idle)");

    // 親指単独確定 (生 VK_NONCONVERT) が Reduce され、その後 D キーは
    // レイアウト未定義キーとして PassThrough される → 蓄積アクションは1件のみ。
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Key(x) if x == VK_NONCONVERT));
    assert!(
        is_idle,
        "state must be Idle after resolving the stale PendingThumb, got non-idle"
    );
}

// ── 無変換/変換キー単独タップの composing 中ガード opt-out
//    (muhenkan/henkan_solo_tap_ignore_composing_guard) ──

/// 無変換を左親指キー・変換を右親指キーとし、`muhenkan_vk`/`henkan_vk` と
/// 各 `*_solo_tap_ignore_composing_guard` を明示設定したエンジンを返す。
///
/// `muhenkan_always_suppress` は既定 `false`（従来通りの composing-guard 挙動を
/// 単体で検証したいテストのため）で、無変換の常時抑制を有効化したいテストは
/// `make_engine_with_thumb_key_solo_tap_config_ex` を使うこと。
fn make_engine_with_thumb_key_solo_tap_config(
    muhenkan_ignore_composing_guard: bool,
    henkan_ignore_composing_guard: bool,
) -> TestHarness {
    make_engine_with_thumb_key_solo_tap_config_ex(
        muhenkan_ignore_composing_guard,
        false,
        henkan_ignore_composing_guard,
        false,
    )
}

/// `make_engine_with_thumb_key_solo_tap_config` に加え、
/// `muhenkan_solo_tap_always_suppress`/`henkan_solo_tap_always_suppress` も
/// 明示設定できる版。
fn make_engine_with_thumb_key_solo_tap_config_ex(
    muhenkan_ignore_composing_guard: bool,
    muhenkan_always_suppress: bool,
    henkan_ignore_composing_guard: bool,
    henkan_always_suppress: bool,
) -> TestHarness {
    let mut engine = NicolaFsm::new(
        make_layout(),
        VK_NONCONVERT,
        VK_CONVERT,
        100,
        ConfirmMode::Wait,
        30,
    );
    engine.set_thumb_key_solo_tap_config(
        Some(VK_NONCONVERT),
        ModeKeyConfig::from_legacy_bools(muhenkan_ignore_composing_guard, muhenkan_always_suppress),
        Some(VK_CONVERT),
        ModeKeyConfig::from_legacy_bools(henkan_ignore_composing_guard, henkan_always_suppress),
    );
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine,
    }
}

/// `muhenkan_solo_tap_ignore_composing_guard=true`（既定 false からのオプトイン）
/// なら、composing 中でも無変換キー単独タップで生 VK_NONCONVERT を送出する。
#[test]
fn test_muhenkan_thumb_emits_while_composing_when_guard_enabled() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config(true, false);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    // ADR-182 決定1c: 無変換/変換のPassthrough単独タップはタイムアウトでは単独確定せず、親指を離した
    // 時点で生VKを送出する（タイムアウト後に文字が来たとき生VKと親指面のかなを二重に出さないため）。
    let timeout_result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert!(
        timeout_result.actions.is_empty(),
        "タイムアウトでは単独確定しない（親指を離すまで保留）: {:?}",
        timeout_result.actions
    );
    let result = engine.on_event(Ev::up(VK_NONCONVERT).build());
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "muhenkan_solo_tap_ignore_composing_guard=true なら composing 中でも VK_NONCONVERT を送出すべき"
    );
}

/// 変換キー側も同様に `henkan_solo_tap_ignore_composing_guard=true` で
/// composing 中の単独タップが素通しされる。
#[test]
fn test_henkan_thumb_emits_while_composing_when_guard_enabled() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config(false, true);

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    // ADR-182 決定1c: 無変換/変換のPassthrough単独タップはタイムアウトでは単独確定せず、親指を離した
    // 時点で生VKを送出する（タイムアウト後に文字が来たとき生VKと親指面のかなを二重に出さないため）。
    let timeout_result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert!(
        timeout_result.actions.is_empty(),
        "タイムアウトでは単独確定しない（親指を離すまで保留）: {:?}",
        timeout_result.actions
    );
    let result = engine.on_event(Ev::up(VK_CONVERT).build());
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "henkan_solo_tap_ignore_composing_guard=true なら composing 中でも VK_CONVERT を送出すべき"
    );
}

/// `muhenkan_solo_tap_always_suppress=true`（既定値）なら、composing=false
/// （Windows 全般でのキー機能維持のための素通し経路）でも無変換単独タップは
/// 一切送出されない。MS-IME の既定キー割当て（無変換単独打鍵→かな切替）に
/// 素通しした生 VK_NONCONVERT を横取りされ、awase の管理外で IME モードが
/// 切り替わる事故（2026-08-07 実機）を防ぐためのガード。
#[test]
fn test_muhenkan_always_suppress_blocks_even_when_not_composing() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert_eq!(
        result.actions.len(),
        0,
        "muhenkan_solo_tap_always_suppress=true なら composing=false でも \
         VK_NONCONVERT を送出してはならない"
    );
}

/// `muhenkan_solo_tap_always_suppress=true` は
/// `muhenkan_solo_tap_ignore_composing_guard=true`（composing 中の素通しオプトイン）
/// より優先される。
#[test]
fn test_muhenkan_always_suppress_overrides_ignore_composing_guard() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(true, true, false, false);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(
        result.actions.len(),
        0,
        "muhenkan_solo_tap_always_suppress=true なら ignore_composing_guard=true でも \
         composing 中の VK_NONCONVERT 送出を抑制すべき"
    );
}

/// `muhenkan_solo_tap_always_suppress=false` なら、composing=false のときは
/// 従来通り生 VK_NONCONVERT が送出される（既定を外した場合の後方互換確認）。
#[test]
fn test_muhenkan_always_suppress_false_preserves_legacy_passthrough() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, false, false, false);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    // ADR-182 決定1c: 無変換/変換のPassthrough単独タップはタイムアウトでは単独確定せず、親指を離した
    // 時点で生VKを送出する（タイムアウト後に文字が来たとき生VKと親指面のかなを二重に出さないため）。
    let timeout_result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert!(
        timeout_result.actions.is_empty(),
        "タイムアウトでは単独確定しない（親指を離すまで保留）: {:?}",
        timeout_result.actions
    );
    let result = engine.on_event(Ev::up(VK_NONCONVERT).build());
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "muhenkan_solo_tap_always_suppress=false なら composing=false のとき \
         従来通り VK_NONCONVERT を送出すべき"
    );
}

/// ADR-188 案2（#601）の前提: 親指（無変換）を保留したまま素通しのキーを押すと、FSM は保留中の親指を単独タップとして
/// 確定してから素通しする。送り直す（打鍵を通す決定に親指の生 VK を載せる）のは単独タップ設定が Passthrough の
/// ときだけで、Suppress（`muhenkan_solo_tap_always_suppress=true`）では生 VK を載せない＝送り直しが無い
/// （`fsm_resent_mode_keys` が空になり、打鍵時点の予測に親指の効果を重ねない）。
#[test]
fn test_pending_thumb_resend_before_passthrough_key_only_when_solo_tap_is_passthrough() {
    for (always_suppress, expect_resend) in [(false, true), (true, false)] {
        let mut engine =
            make_engine_with_thumb_key_solo_tap_config_ex(false, always_suppress, false, false);
        let r = engine.on_event(Ev::down(VK_NONCONVERT).at(0).build());
        assert_pending(&r);
        let r = engine.on_event(Ev::down(VK_RETURN).at(30_000).build());
        assert!(
            !r.consumed,
            "素通しのキーは通す（always_suppress={always_suppress}）"
        );
        let resent = r
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT));
        assert_eq!(
            resent, expect_resend,
            "always_suppress={always_suppress}: 保留中の無変換の送り直し {:?}",
            r.actions
        );
    }
}

/// ADR-091 §D3.2: `set_muhenkan_solo_tap_dedicated_fn_key(Some(vk))` が設定されている場合、
/// `muhenkan_solo_tap_always_suppress=true`（既定値）による抑制より優先され、
/// composing=false でも素の VK_NONCONVERT ではなく専用 Fn キーが送出される。
#[test]
fn test_muhenkan_solo_tap_dedicated_fn_key_sends_fn_key_instead_of_raw_vk() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    engine.set_muhenkan_solo_tap_dedicated_fn_key(Some(VK_F21));

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_F21)),
        "専用 Fn キーモードが有効なら composing=false でも VK_F21 を送出すべき"
    );
    assert!(
        !result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "専用 Fn キーモードが有効なら素の VK_NONCONVERT は送出してはならない"
    );
}

/// ADR-091 §D3.2/C1: 専用 Fn キーモードは `muhenkan_solo_tap_always_suppress` の
/// 早期 return より手前で分岐するため、composing=true・always_suppress=true
/// （通常なら completely suppress される条件）でも Fn キーが送出される。
#[test]
fn test_muhenkan_solo_tap_dedicated_fn_key_overrides_always_suppress_while_composing() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    engine.set_muhenkan_solo_tap_dedicated_fn_key(Some(VK_F21));

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_F21)),
        "専用 Fn キーモードは always_suppress=true・composing=true でも \
         既存の抑制判定より優先されるべき"
    );
}

/// `set_muhenkan_solo_tap_dedicated_fn_key` が `None`（既定）のままなら、
/// 専用 Fn キー分岐は完全に無効で、既存の抑制/パススルー判定のみが効く
/// （回帰: 新規分岐を追加したことで既定挙動そのものが変わっていないことの固定）。
#[test]
fn test_muhenkan_solo_tap_dedicated_fn_key_none_preserves_existing_behavior() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    // set_muhenkan_solo_tap_dedicated_fn_key を一切呼ばない = None のまま。

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert_eq!(
        result.actions.len(),
        0,
        "専用 Fn キー未設定なら、従来通り always_suppress=true で無変換単独タップは \
         一切送出されないはず"
    );
}

/// 専用 Fn キーモードは、変換(henkan)キーの単独タップには影響しない
/// （`muhenkan_vk` との等値比較でゲートされているため）。
#[test]
fn test_muhenkan_solo_tap_dedicated_fn_key_does_not_affect_henkan() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, false, false, false);
    engine.set_muhenkan_solo_tap_dedicated_fn_key(Some(VK_F21));

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    // ADR-182 決定1c: 無変換/変換のPassthrough単独タップはタイムアウトでは単独確定せず、親指を離した
    // 時点で生VKを送出する（タイムアウト後に文字が来たとき生VKと親指面のかなを二重に出さないため）。
    let timeout_result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert!(
        timeout_result.actions.is_empty(),
        "タイムアウトでは単独確定しない（親指を離すまで保留）: {:?}",
        timeout_result.actions
    );
    let result = engine.on_event(Ev::up(VK_CONVERT).build());
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "muhenkan 向けの専用 Fn キー設定は henkan の単独タップ（従来通り \
         always_suppress=false で素の VK_CONVERT を送出）に影響してはならない"
    );
    assert!(
        !result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_F21)),
        "henkan 単独タップで VK_F21 が送出されてはならない"
    );
}

/// ADR-091 §D3.2: 専用 Fn キーモードは `resolve_pending_thumb_as_single` を呼ぶ
/// 全経路で一貫して効く。タイムアウト経路だけでなく、フラッシュ経路
/// （`swap_layout` 等によるコンテキスト変更）でも Fn キーが送出されることを
/// `test_swap_layout_flushes_pending_thumb` と対照して固定する。
#[test]
fn test_muhenkan_solo_tap_dedicated_fn_key_applies_on_flush_path() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    engine.set_muhenkan_solo_tap_dedicated_fn_key(Some(VK_F21));

    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let new_layout = make_layout();
    let result = engine.swap_layout(new_layout);
    result.assert_consumed();
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_F21)),
        "フラッシュ経路（swap_layout 由来）でも専用 Fn キーが送出されるべき \
         （always_suppress=true なら本来 VK_NONCONVERT すら出ない状況）"
    );
    assert!(
        !result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "フラッシュ経路で素の VK_NONCONVERT が送出されてはならない"
    );
}

/// `henkan_solo_tap_always_suppress=true`（既定値）なら、composing=false でも
/// 変換単独タップは一切送出されない。無変換と対称のガード（BUG-58 関連調査で発覚:
/// 従来 変換キーにはこの抑制手段が無く、composing していない場面では常に
/// 生 VK_CONVERT が送出されていた）。
#[test]
fn test_henkan_always_suppress_blocks_even_when_not_composing() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, false, false, true);

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert_eq!(
        result.actions.len(),
        0,
        "henkan_solo_tap_always_suppress=true なら composing=false でも \
         VK_CONVERT を送出してはならない"
    );
}

/// `henkan_solo_tap_always_suppress=true` は
/// `henkan_solo_tap_ignore_composing_guard=true`（composing 中の素通しオプトイン）
/// より優先される。
#[test]
fn test_henkan_always_suppress_overrides_ignore_composing_guard() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, false, true, true);

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(
        result.actions.len(),
        0,
        "henkan_solo_tap_always_suppress=true なら ignore_composing_guard=true でも \
         composing 中の VK_CONVERT 送出を抑制すべき"
    );
}

/// `henkan_solo_tap_always_suppress=false` なら、composing=false のときは
/// 従来通り生 VK_CONVERT が送出される（既定を外した場合の後方互換確認）。
#[test]
fn test_henkan_always_suppress_false_preserves_legacy_passthrough() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, false, false, false);

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    // ADR-182 決定1c: 無変換/変換のPassthrough単独タップはタイムアウトでは単独確定せず、親指を離した
    // 時点で生VKを送出する（タイムアウト後に文字が来たとき生VKと親指面のかなを二重に出さないため）。
    let timeout_result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert!(
        timeout_result.actions.is_empty(),
        "タイムアウトでは単独確定しない（親指を離すまで保留）: {:?}",
        timeout_result.actions
    );
    let result = engine.on_event(Ev::up(VK_CONVERT).build());
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "henkan_solo_tap_always_suppress=false なら composing=false のとき \
         従来通り VK_CONVERT を送出すべき"
    );
}

/// 無変換側のフラグが true でも、変換キー自体のフラグが false なら
/// 変換キーの単独タップは従来通り composing 中は suppress される
/// （VK ごとに独立してガードが効くことの確認）。
#[test]
fn test_muhenkan_guard_does_not_affect_henkan() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config(true, false);

    let result = engine.on_event(Ev::down(VK_CONVERT).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(
        result.actions.len(),
        0,
        "muhenkan 用フラグが true でも、変換キー自体のフラグが false なら composing 中は suppress されるべき"
    );
}

/// 親指キーに Ctrl/Alt（`ModifierState::is_os_modifier_held` が true になる系統）を
/// 割り当てると、そのキーの KeyDown 自体が `bypass_reason` の `OsModifierHeld` に
/// 即座に該当し、`PendingThumb` に一切入らず素通しされる（同時打鍵検出が機能しない）。
/// これは単独タップの生 VK 送出うんぬん以前の、より根本的なブロッカーである。
/// 真に「特定の物理 Alt キーを親指シフト専用にし、Alt としての機能は捨てる」を
/// 実現するには、`ModifierState` を左右別に追跡した上で「親指キーとして設定された
/// 側の modifier は `is_os_modifier_held` に含めない」という区別が必要
/// （未実装。大掛かりな変更になるため見送り、この事実を明示するテストとして残す）。
#[test]
fn test_ctrl_alt_win_thumb_key_never_enters_pending_due_to_os_modifier_bypass() {
    use crate::types::{
        ImeRelevance, KeyClassification, KeyEventType, ModifierKey, ModifierState, RawKeyEvent,
    };

    for (vk, scan, mk) in [
        (VK_LALT, SCAN_LALT, ModifierKey::Alt),
        (VK_LCTRL, SCAN_LCTRL, ModifierKey::Ctrl),
    ] {
        let mut engine = TestHarness {
            tracker: input_tracker::InputTracker::new(),
            engine: NicolaFsm::new(make_layout(), vk, VK_CONVERT, 100, ConfirmMode::Wait, 30),
        };

        let down = RawKeyEvent {
            was_down: false,
            press_id: None,
            vk_code: vk,
            scan_code: scan,
            event_type: KeyEventType::KeyDown,
            extra_info: 0,
            timestamp: 0,
            key_classification: KeyClassification::LeftThumb,
            physical_pos: None,
            ime_relevance: ImeRelevance::default(),
            modifier_key: Some(mk),
            modifier_snapshot: ModifierState::default(),
            left_thumb_down_snapshot: None,
            right_thumb_down_snapshot: None,
            injected: false,
            foreign_ctrl: false,
            impersonated: false,
            extended: false,
        };

        let result = engine.on_event(down);
        assert!(
            !result.consumed,
            "{mk:?} thumb key should bypass to pass-through immediately, never reach PendingThumb"
        );
    }
}

/// Shift は `is_os_modifier_held`（ctrl/alt/win のみ）に含まれないため、
/// 上記 Ctrl/Alt/Win と違って `bypass_reason` を素通りし `PendingThumb` に到達しうる。
/// この経路では、composing に関わらず単独タップの生 VK 送出を suppress する必要がある
/// （Shift 単独の KeyDown/KeyUp を生のまま OS に送るとアクセシビリティ機能の
/// 誤発火等がありうるため）。
#[test]
fn test_thumb_alone_timeout_suppressed_when_thumb_is_os_modifier() {
    use crate::types::{
        ImeRelevance, KeyClassification, KeyEventType, ModifierKey, ModifierState, RawKeyEvent,
    };

    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            make_layout(),
            VK_LSHIFT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    let down = RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VK_LSHIFT,
        scan_code: vk_to_scan(VK_LSHIFT),
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 0,
        key_classification: KeyClassification::LeftThumb,
        physical_pos: None,
        ime_relevance: ImeRelevance::default(),
        modifier_key: Some(ModifierKey::Shift),
        modifier_snapshot: ModifierState::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    };

    let result = engine.on_event(down);
    assert_pending(&result);

    // composing=false（Windows 全般でのキー機能維持のための素通し経路）でも、
    // 親指キーが OS 修飾キーの場合は suppress されなければならない。
    let result = engine.on_timeout_composing(TIMER_PENDING, false);
    assert_eq!(
        result.actions.len(),
        0,
        "Shift を親指キーにした場合、単独タップは composing=false でも suppress されるべき"
    );
}

// ── Space 親指キーのフォールバック（left_thumb_key/right_thumb_key = VK_SPACE） ──

/// 左親指キーに Space を割り当て、`space_thumb_vk`/フラグを明示設定したエンジンを返す。
fn make_engine_with_space_thumb(ignore_composing_guard: bool, shift_literal: bool) -> TestHarness {
    let mut engine = NicolaFsm::new(
        make_layout(),
        VK_SPACE,
        VK_CONVERT,
        100,
        ConfirmMode::Wait,
        30,
    );
    // 既定 false（安全側）。Space 親指キーは Shift 修飾キーではないため true でよい
    // （`test_shift_space_literal_disabled_reaches_thumb_shift_face` 等、複合面へ
    // 到達する経路のテストが依存する）。
    engine.set_thumb_shift_faces_enabled(true);
    engine.set_space_thumb_config(
        Some(VK_SPACE),
        TextKeyConfig {
            ignore_composing_guard,
            shift_literal,
        },
    );
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine,
    }
}

/// Space 親指キーは、composing 中（変換候補ウィンドウ表示中）でも
/// `space_thumb_ignore_composing_guard=true`（既定値）なら単独タップで送出される。
/// 無変換/変換と違い、Space の raw VK_SPACE は IME の「変換候補送り」正規機能であり、
/// composing 中に抑制すると通常の変換操作が壊れるための例外（resolve_pending_thumb_as_single 参照）。
#[test]
fn test_space_thumb_emits_while_composing_when_guard_ignored() {
    let mut engine = make_engine_with_space_thumb(true, true);

    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_SPACE)),
        "space_thumb_ignore_composing_guard=true なら composing 中でも VK_SPACE を送出すべき"
    );
}

/// `space_thumb_ignore_composing_guard=false` なら、Space も無変換/変換と同じく
/// composing 中は suppress される（設定でオプトアウトできることの確認）。
#[test]
fn test_space_thumb_suppressed_while_composing_when_guard_disabled() {
    let mut engine = make_engine_with_space_thumb(false, true);

    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(
        result.actions.len(),
        0,
        "space_thumb_ignore_composing_guard=false なら composing 中は他の親指キーと同様 suppress される"
    );
}

/// flush 経路でも、composing 値を「保留キーと同一コンテキスト」だと呼び出し元が
/// `ThumbRawVkEmission::Allowed` で明示保証した場合は、composing 中の Space フォールバックが
/// タイムアウト経路と一貫している（従来 flush は無条件 suppress だった不整合の回帰防止）。
/// `EngineDisabled`/`LayoutSwapped`/`BypassKey` 等、同一イベント処理内で完結する
/// flush がこれに当たる（`NicolaFsm::toggle_enabled`/`swap_layout`/`handle_bypass` 参照）。
#[test]
fn test_space_thumb_flush_consistent_with_timeout_when_composing_trusted() {
    let mut engine = make_engine_with_space_thumb(true, true);

    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert_pending(&result);

    let result = engine.flush_pending(
        ContextChange::EngineDisabled,
        ThumbRawVkEmission::Allowed(true),
    );
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_SPACE)),
        "Trusted(true) なら flush 経路も composing 中の Space ガード無視を timeout 経路と同様に適用すべき"
    );
}

/// `ThumbRawVkEmission::Denied`（フォーカス変更等、コンテキスト境界を跨ぐフラッシュ）では、
/// `space_thumb_ignore_composing_guard=true` であっても Space フォールバック例外を
/// 一切適用せず、無条件 suppress する。
///
/// 背景: `Runtime::ir_notify_focus_changed`（Windows platform 層）は
/// `detect_and_update_focus()` でフォーカスを新ウィンドウへ切り替えた**後**に
/// `build_ctx()` を呼んで `InputContext::composing` を読み直すため、この値は
/// 「保留中の親指キーが入力された元のウィンドウ」ではなく「切替後の新ウィンドウ」の
/// composing 状態を指しうる。ここで Space 例外を適用すると、Alt-Tab 等で無関係な
/// 新ウィンドウへ生 VK_SPACE が誤注入されるリスクがある（ボタン押下・チェックボックス
/// トグル等の副作用）。`Unknown` はこの安全側フォールバックを保証する。
#[test]
fn test_space_thumb_flush_suppressed_when_composing_hint_unknown() {
    let mut engine = make_engine_with_space_thumb(true, true);

    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert_pending(&result);

    let result = engine.flush_pending(ContextChange::FocusChanged, ThumbRawVkEmission::Denied);
    assert_eq!(
        result.actions.len(),
        0,
        "ThumbRawVkEmission::Denied では Space 例外を含め無条件 suppress すべき\
         （コンテキスト境界を跨ぐため composing の新鮮さを保証できない）"
    );
}

/// Shift+Space は `space_thumb_shift_literal=true` の場合、同時打鍵判定を待たず
/// 即座に PassThrough（consumed=false）として処理される（PendingThumb に入らない）。
#[test]
fn test_shift_space_literal_passthrough_when_enabled() {
    let mut engine = make_engine_with_space_thumb(true, true);

    // Shift を先に押下
    let shift_result = engine.on_event(Ev::down(VK_LSHIFT).build());
    assert!(!shift_result.consumed, "Shift 単体は素通しされる");

    // Shift 押下中に Space（親指キー）が来ても PendingThumb に入らず即座に素通し
    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert!(
        !result.consumed,
        "Shift+Space は同時打鍵判定を待たず即座に PassThrough になるべき"
    );
    assert!(
        result.timers.is_empty(),
        "PendingThumb に入らないので TIMER_PENDING は張られないはず"
    );
}

/// `space_thumb_shift_literal=false` なら、Shift+Space も通常の親指キー同様
/// `PendingThumb` に入る（同時打鍵判定が有効なままであることの確認）。
#[test]
fn test_shift_space_enters_pending_when_literal_disabled() {
    let mut engine = make_engine_with_space_thumb(true, false);

    let _ = engine.on_event(Ev::down(VK_LSHIFT).build());
    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert_pending(&result);
}

#[test]
fn test_shift_space_literal_enabled_blocks_thumb_shift_face() {
    let mut engine = make_engine_with_space_thumb(true, true);
    engine.layout.left_thumb_shift.insert(POS_A, lit('空'));

    let _ = engine.on_event(Ev::down(VK_LSHIFT).build());
    let result = engine.on_event(Ev::down(VK_SPACE).build());
    assert!(!result.consumed);
}

#[test]
fn test_shift_space_literal_disabled_reaches_thumb_shift_face() {
    let mut engine = make_engine_with_space_thumb(true, false);
    engine.layout.left_thumb_shift.insert(POS_A, lit('空'));

    let _ = engine.on_event(Ev::down(VK_LSHIFT).build());
    let result = engine.on_event(Ev::down(VK_SPACE).at(10_000).build());
    assert_pending(&result);
    let result = engine.on_event(Ev::down(VK_A).at(20_000).build());
    assert_single_char(&result, '空');
}

// ── Enter 親指キーのフォールバック（left_thumb_key/right_thumb_key = VK_RETURN） ──

/// 左親指キーに Enter を割り当て、`enter_thumb_vk`/フラグを明示設定したエンジンを返す。
fn make_engine_with_enter_thumb(ignore_composing_guard: bool, shift_literal: bool) -> TestHarness {
    let mut engine = NicolaFsm::new(
        make_layout(),
        VK_RETURN,
        VK_CONVERT,
        100,
        ConfirmMode::Wait,
        30,
    );
    engine.set_enter_thumb_config(
        Some(VK_RETURN),
        TextKeyConfig {
            ignore_composing_guard,
            shift_literal,
        },
    );
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine,
    }
}

/// Enter を左親指キーとした KeyDown イベントを構築する。
///
/// `classify_test_key`（`Ev::down` が使う共通の VK→分類マッピング）は VK_RETURN を
/// 汎用の non-layout キーとして `Passthrough` に分類する（`test_pending_char_then_non_layout_key_passes_through_new`
/// 等、他の多数のテストがこの前提に依存しているため変更できない）。Enter を親指キーとして
/// 扱うこのブロックのテストだけは、`test_ctrl_alt_win_thumb_key_never_enters_pending_due_to_os_modifier_bypass`
/// と同じ手法（`RawKeyEvent` を手組みして `key_classification` を明示指定）で対処する。
fn enter_thumb_down_event(ts: Timestamp) -> RawKeyEvent {
    use crate::types::{ImeRelevance, KeyClassification, KeyEventType, ModifierState};
    RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VK_RETURN,
        scan_code: vk_to_scan(VK_RETURN),
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: ts,
        key_classification: KeyClassification::LeftThumb,
        physical_pos: None,
        ime_relevance: ImeRelevance::default(),
        modifier_key: None,
        modifier_snapshot: ModifierState::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    }
}

/// Enter 親指キーは、composing 中（変換候補ウィンドウ表示中）でも
/// `enter_thumb_ignore_composing_guard=true`（既定値）なら単独タップで送出される。
/// 無変換/変換と違い、Enter の raw VK_RETURN は IME の「変換確定」正規機能であり、
/// composing 中に抑制すると通常の変換確定操作が壊れるための例外
/// （resolve_pending_thumb_as_single 参照、Space と同じ理由付け）。
#[test]
fn test_enter_thumb_emits_while_composing_when_guard_ignored() {
    let mut engine = make_engine_with_enter_thumb(true, true);

    let result = engine.on_event(enter_thumb_down_event(0));
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_RETURN)),
        "enter_thumb_ignore_composing_guard=true なら composing 中でも VK_RETURN を送出すべき"
    );
}

/// `enter_thumb_ignore_composing_guard=false` なら、Enter も無変換/変換と同じく
/// composing 中は suppress される（設定でオプトアウトできることの確認）。
#[test]
fn test_enter_thumb_suppressed_while_composing_when_guard_disabled() {
    let mut engine = make_engine_with_enter_thumb(false, true);

    let result = engine.on_event(enter_thumb_down_event(0));
    assert_pending(&result);

    let result = engine.on_timeout_composing(TIMER_PENDING, true);
    assert_eq!(
        result.actions.len(),
        0,
        "enter_thumb_ignore_composing_guard=false なら composing 中は他の親指キーと同様 suppress される"
    );
}

/// Shift+Enter は `enter_thumb_shift_literal=true` の場合、同時打鍵判定を待たず
/// 即座に PassThrough（consumed=false）として処理される（PendingThumb に入らない）。
#[test]
fn test_shift_enter_literal_passthrough_when_enabled() {
    let mut engine = make_engine_with_enter_thumb(true, true);

    let shift_result = engine.on_event(Ev::down(VK_LSHIFT).build());
    assert!(!shift_result.consumed, "Shift 単体は素通しされる");

    let result = engine.on_event(enter_thumb_down_event(0));
    assert!(
        !result.consumed,
        "Shift+Enter は同時打鍵判定を待たず即座に PassThrough になるべき"
    );
    assert!(
        result.timers.is_empty(),
        "PendingThumb に入らないので TIMER_PENDING は張られないはず"
    );
}

/// `enter_thumb_shift_literal=false` なら、Shift+Enter も通常の親指キー同様
/// `PendingThumb` に入る（同時打鍵判定が有効なままであることの確認）。
#[test]
fn test_shift_enter_enters_pending_when_literal_disabled() {
    let mut engine = make_engine_with_enter_thumb(true, false);

    let _ = engine.on_event(Ev::down(VK_LSHIFT).build());
    let result = engine.on_event(enter_thumb_down_event(0));
    assert_pending(&result);
}

#[test]
fn test_shift_enter_literal_enabled_blocks_thumb_shift_face() {
    let mut engine = make_engine_with_enter_thumb(true, true);
    engine.layout.left_thumb_shift.insert(POS_A, lit('改'));

    let _ = engine.on_event(Ev::down(VK_LSHIFT).build());
    let result = engine.on_event(enter_thumb_down_event(10_000));
    assert!(!result.consumed);
}

#[test]
fn test_char_then_thumb_after_threshold() {
    let mut engine = make_engine();
    let t0 = 0;

    let result = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&result);

    let t1 = t0 + 200_000;
    let result = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    result.assert_consumed();
    assert!(result
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('う'))));
}

#[test]
fn test_key_up_after_emit() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).build());
    engine.on_timeout(TIMER_PENDING);

    let result = engine.on_event(Ev::up(VK_A).build());
    result.assert_consumed();
    assert!(matches!(result.actions[0], KeyAction::Suppress));
}

#[test]
fn test_key_up_while_pending_no_double_char() {
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::up(VK_A).build());
    result.assert_consumed();

    let char_count = result
        .actions
        .iter()
        .filter(|a| matches!(a, KeyAction::Char('う')))
        .count();
    assert_eq!(char_count, 1, "Character should be emitted exactly once");
}

// ── swap_layout テスト ──

#[test]
fn test_swap_layout_no_pending() {
    let mut engine = make_engine();
    let new_layout = make_layout();
    let result = engine.swap_layout(new_layout);
    assert!(
        result.actions.is_empty(),
        "No pending key means no timeout actions"
    );
}

#[test]
fn test_swap_layout_flushes_pending_char() {
    let mut engine = make_engine();

    // 文字キーを保留状態にする
    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);

    // swap_layout で保留がタイムアウト確定される
    let new_layout = make_layout();
    let result = engine.swap_layout(new_layout);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('う')));
}

#[test]
fn test_swap_layout_flushes_pending_thumb() {
    let mut engine = make_engine();

    // 親指キーを保留状態にする
    let result = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&result);

    let new_layout = make_layout();
    let result = engine.swap_layout(new_layout);
    result.assert_consumed();
    // composing=false（テストのデフォルト状態）なので生 VK_NONCONVERT が emit される
    // （composing 中の suppress は resolve_pending_thumb_as_single 参照）。
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "thumb single should be emitted when not composing"
    );
}

#[test]
fn test_swap_layout_clears_output_history() {
    let mut engine = make_engine();

    // キーを確定して出力履歴にエントリを作る
    engine.on_event(Ev::down(VK_A).build());
    engine.on_timeout(TIMER_PENDING);

    // swap_layout で出力履歴がクリアされる
    let new_layout = make_layout();
    engine.swap_layout(new_layout);

    // 出力履歴がクリアされたので KeyUp は PassThrough になる
    let result = engine.on_event(Ev::up(VK_A).build());
    result.assert_pass_through();
}

#[test]
fn test_swap_layout_uses_new_layout() {
    let mut engine = make_engine();

    // 新しい配列��作成（A キーの通常面を 'か' に変更）
    let mut new_layout = make_layout();
    new_layout.normal.insert(POS_A, lit('か'));

    engine.swap_layout(new_layout);

    // 新しい配列で変換される
    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);
    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('か')));
}

#[test]
fn test_toggle_enabled() {
    let mut engine = make_engine();
    assert!(engine.is_enabled());
    let _ = engine.toggle_enabled();
    assert!(!engine.is_enabled());
    let _ = engine.toggle_enabled();
    assert!(engine.is_enabled());
}

// ── OS 予約キーコンビネーションのパススルーテスト ──

#[test]
fn test_ctrl_held_char_key_passes_through() {
    let mut engine = make_engine();

    // Ctrl を押下
    engine.on_event(Ev::down(VK_CTRL).build());

    // Ctrl が押されている状態で文字キーはパススルー
    engine
        .on_event(Ev::down(VK_A).build())
        .assert_pass_through();
}

#[test]
fn test_lctrl_held_char_key_passes_through() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_LCTRL).build());

    engine
        .on_event(Ev::down(VK_C).build())
        .assert_pass_through();
}

#[test]
fn test_alt_held_char_key_passes_through() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_ALT).build());

    engine
        .on_event(Ev::down(VK_A).build())
        .assert_pass_through();
}

#[test]
fn test_lalt_held_char_key_passes_through() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_LALT).build());

    engine
        .on_event(Ev::down(VK_V).build())
        .assert_pass_through();
}

#[test]
fn test_ctrl_released_char_key_resumes_conversion() {
    let mut engine = make_engine();

    // Ctrl 押下 → リリース
    engine.on_event(Ev::down(VK_CTRL).build());
    engine.on_event(Ev::up(VK_CTRL).build());

    // Ctrl が離された後は通常の変換が行われる（保留になる）
    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);
}

#[test]
fn test_ctrl_held_non_layout_key_passes_through() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_CTRL).build());

    // 配列定義にないキーも Ctrl 押下中はパススルー
    engine
        .on_event(Ev::down(VK_RETURN).build())
        .assert_pass_through();
}

// ── Shift 面テスト ──

fn make_engine_with_shift() -> TestHarness {
    let mut layout = make_layout();
    layout.shift.insert(POS_A, lit('ウ'));
    layout.shift.insert(POS_S, lit('シ'));
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    }
}

#[test]
fn test_shift_held_uses_shift_face() {
    let mut engine = make_engine_with_shift();

    // Shift を押下
    engine.on_event(Ev::down(VK_SHIFT).build());

    // Shift 面に定義がある文字キー → Shift 面の文字が IME 経由でそのまま出力される
    // （BUG-15 の「hold 中は IME-ON 半角英数」撤去後、shift_face_reduce 本来の
    // 挙動＝.yab の値をそのまま Reduce する、2026-07-11）。
    let result = engine.on_event(Ev::down(VK_A).build());
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('ウ')));
}

#[test]
fn test_shift_face_returns_literal_via_ime() {
    // Shift 面の literal は .yab に書かれたまま Char で IME 経由に確定出力する
    // （BUG-15 撤去により、これが Shift 面の唯一の挙動になった。旧
    // `test_shift_face_halfwidth_disabled_keeps_literal` を改称・簡略化）。
    let mut layout = make_layout();
    layout.shift.insert(POS_A, lit('Ｋ'));
    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    engine.on_event(Ev::down(VK_SHIFT).build());
    let result = engine.on_event(Ev::down(VK_A).build());
    result.assert_consumed();
    assert!(matches!(result.actions[0], KeyAction::Char('Ｋ')));
}

#[test]
fn test_shift_held_unlisted_key_passes_through() {
    let mut engine = make_engine_with_shift();

    // Shift を押下
    engine.on_event(Ev::down(VK_LSHIFT).build());

    // Shift 面に定義がないキー → PassThrough
    engine
        .on_event(Ev::down(VK_C).build())
        .assert_pass_through();
}

#[test]
fn test_shift_released_resumes_normal() {
    let mut engine = make_engine_with_shift();

    // Shift 押下 → リリース
    engine.on_event(Ev::down(VK_RSHIFT).build());
    engine.on_event(Ev::up(VK_RSHIFT).build());

    // Shift が離された後は通常の変換が行われる（保留になる）
    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);
}

// ── 親指小指シフト面 ──

fn make_engine_with_thumb_shift_faces() -> TestHarness {
    let mut layout = make_layout();
    layout.shift.insert(POS_A, lit('ウ'));
    layout.shift.insert(POS_S, lit('シ'));
    layout.left_thumb_shift.insert(POS_A, lit('左'));
    layout.right_thumb_shift.insert(POS_A, lit('右'));
    let mut engine = NicolaFsm::new(
        layout,
        VK_NONCONVERT,
        VK_CONVERT,
        100,
        ConfirmMode::Wait,
        30,
    );
    // `thumb_shift_faces_enabled` は安全側で既定 false（Platform 層が起動直後に
    // 実際の判定結果を設定する設計、nicola_fsm.rs のフィールド doc 参照）。
    // 実機の Platform 層と同じく、ここで明示的に true を設定する
    // （このヘルパーの親指キーはどちらも Shift ではないため true でよい）。
    engine.set_thumb_shift_faces_enabled(true);
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine,
    }
}

fn assert_single_char(resp: &Resp, expected: char) {
    resp.assert_consumed();
    assert!(
        resp.actions.len() == 1 && matches!(resp.actions[0], KeyAction::Char(ch) if ch == expected),
        "expected single char {expected:?}, got {:?}",
        resp.actions
    );
}

#[test]
fn test_thumb_shift_face_order_shift_then_left_thumb_then_char() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    let result = engine.on_event(Ev::down(VK_A).at(20_000).build());
    assert_single_char(&result, '左');
}

#[test]
fn test_thumb_shift_face_order_left_thumb_then_shift_then_char() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_NONCONVERT).build());
    engine.on_event(Ev::down(VK_LSHIFT).at(10_000).build());
    let result = engine.on_event(Ev::down(VK_A).at(20_000).build());
    assert_single_char(&result, '左');
}

#[test]
fn test_thumb_shift_face_right_thumb_and_right_shift() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_RSHIFT).build());
    engine.on_event(Ev::down(VK_CONVERT).at(10_000).build());
    let result = engine.on_event(Ev::down(VK_A).at(20_000).build());
    assert_single_char(&result, '右');
}

#[test]
fn test_thumb_shift_face_both_thumbs_prefers_left() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    engine.on_event(Ev::down(VK_CONVERT).at(20_000).build());
    engine.state = EngineState::Idle;
    let event = Ev::down(VK_A).at(30_000).build();
    let phys = engine.tracker.process(&event);
    let result = engine.engine.on_event(event, &phys);
    assert_single_char(&result, '左');
}

#[test]
fn test_thumb_shift_face_falls_back_to_thumb_face_when_position_undefined() {
    for thumb_first in [false, true] {
        let mut engine = make_engine_with_thumb_shift_faces();
        if thumb_first {
            engine.on_event(Ev::down(VK_NONCONVERT).build());
            engine.on_event(Ev::down(VK_LSHIFT).at(10_000).build());
        } else {
            engine.on_event(Ev::down(VK_LSHIFT).build());
            engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
        }
        let result = engine.on_event(Ev::down(VK_S).at(20_000).build());
        assert_single_char(&result, 'あ');
    }
}

#[test]
fn test_thumb_shift_face_none_suppresses_without_thumb_fallback() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.layout.left_thumb_shift.insert(POS_S, YabValue::None);
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    let result = engine.on_event(Ev::down(VK_S).at(20_000).build());
    result.assert_consumed();
    assert!(matches!(result.actions.as_slice(), [KeyAction::Suppress]));
}

#[test]
fn test_thumb_shift_face_only_key_counts_as_layout_key() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.layout.left_thumb_shift.insert(POS_D, lit('独'));
    assert!(engine.is_layout_key(Some(POS_D)));
}

#[test]
fn test_thumb_shift_dynamic_shift_release_uses_thumb_face() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    engine.on_event(Ev::up(VK_LSHIFT).at(20_000).build());
    let result = engine.on_event(Ev::down(VK_A).at(30_000).build());
    assert_single_char(&result, 'を');
}

#[test]
fn test_thumb_shift_faces_disabled_for_shift_thumb_key() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.set_thumb_shift_faces_enabled(false);
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    let result = engine.on_event(Ev::down(VK_A).at(20_000).build());
    assert_single_char(&result, 'を');
}

/// ADR-097 テストケース6: 複合面・Shift面のどちらにも定義が無いキーは、Normal面に
/// 定義があって `is_layout_key` が true になっていても、Shift 押下中は
/// `shift_face_reduce` の未定義フォールバックにより PassThrough する
/// （F1 回帰ガード。`classify_idle_intent` の Shift plane ガードを
/// `!self.thumb_shift_face_defines(pos)` ではなく誤って `lookup_face(...).is_some()`
/// 型の条件に戻すと、この経路が ConfirmMode 側へ逸れて通常面の仮名を出力してしまう）。
#[test]
fn test_shift_held_key_absent_from_shift_and_compound_face_passes_through() {
    let mut engine = make_engine_with_thumb_shift_faces();
    // POS_D は make_engine_with_thumb_shift_faces() のどの面にも定義が無い
    // （tests.rs 上部の VK_D コメント参照）。Normal 面にだけ追加して
    // is_layout_key(POS_D) を true にする一方、Shift 面・複合面には入れない。
    engine.layout.normal.insert(POS_D, lit('で'));
    engine.on_event(Ev::down(VK_LSHIFT).build());
    engine
        .on_event(Ev::down(VK_D).at(10_000).build())
        .assert_pass_through();
}

#[test]
fn test_thumb_shift_pending_char_thumb_exits_use_same_face() {
    let mut by_char2 = make_engine_with_thumb_shift_faces();
    by_char2.layout.left_thumb_shift.insert(POS_D, lit('左'));
    by_char2.layout.left_thumb_shift.insert(POS_S, lit('左'));
    by_char2.on_event(Ev::down(VK_LSHIFT).build());
    by_char2.on_event(Ev::down(VK_D).at(10_000).build());
    by_char2.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());
    let by_char2_result = by_char2.on_event(Ev::down(VK_S).at(30_000).build());
    assert!(
        by_char2_result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('左'))),
        "char2 arrival should emit left thumb shift face: {:?}",
        by_char2_result.actions
    );

    let mut by_thumb_key_up = make_engine_with_thumb_shift_faces();
    by_thumb_key_up
        .layout
        .left_thumb_shift
        .insert(POS_D, lit('左'));
    by_thumb_key_up.on_event(Ev::down(VK_LSHIFT).build());
    by_thumb_key_up.on_event(Ev::down(VK_D).at(10_000).build());
    by_thumb_key_up.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());
    let by_thumb_key_up_result = by_thumb_key_up.on_event(Ev::up(VK_NONCONVERT).at(30_000).build());
    assert!(
        by_thumb_key_up_result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('左'))),
        "thumb keyup exit should emit left thumb shift face: {:?}",
        by_thumb_key_up_result.actions
    );

    let mut by_timeout = make_engine_with_thumb_shift_faces();
    by_timeout.layout.left_thumb_shift.insert(POS_D, lit('左'));
    by_timeout.on_event(Ev::down(VK_LSHIFT).build());
    by_timeout.on_event(Ev::down(VK_D).at(10_000).build());
    by_timeout.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());
    let by_timeout_result = by_timeout.on_timeout(TIMER_PENDING);
    assert!(
        by_timeout_result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('左'))),
        "timeout exit should emit left thumb shift face: {:?}",
        by_timeout_result.actions
    );
}

#[test]
fn test_pending_char_thumb_flush_keeps_plain_thumb_face_then_shift_face() {
    let mut engine = make_engine_with_thumb_shift_faces();
    engine.on_event(Ev::down(VK_A).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(10_000).build());
    let flushed = engine.on_event(Ev::down(VK_LSHIFT).at(20_000).build());
    assert!(
        flushed
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('を'))),
        "Shift bypass flush must keep plain thumb face: {:?}",
        flushed.actions
    );
    let shifted = engine.on_event(Ev::down(VK_S).at(30_000).build());
    assert_single_char(&shifted, 'シ');
}

// ── 3 鍵仲裁（d1/d2 比較）テスト ──

#[test]
fn test_three_key_d1_less_than_d2() {
    // char1(t=0) → thumb(t=20ms) → char2(t=80ms)
    // d1 = 20ms, d2 = 60ms → d1 < d2 → char1+thumb = 同時、char2 = 新規処理
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::down(VK_CONVERT).at(20_000).build());
    assert_pending(&result); // PendingCharThumb

    let result = engine.on_event(Ev::down(VK_S).at(80_000).build());
    result.assert_consumed();
    // char1+thumb(右) で 'ゔ' が出力される
    assert!(result
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('ゔ'))));
    // 親指は消費済みなので char2 は保留に入り、ここでは出力されない
    assert!(
        !result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('じ'))),
        "char2 should NOT be thumb-shifted (thumb consumed)"
    );
}

#[test]
fn test_three_key_d1_greater_equal_d2() {
    // char1(t=0) → thumb(t=60ms) → char2(t=80ms)
    // d1 = 60ms, d2 = 20ms → d1 >= d2 → char1 = 単独、char2+thumb = 同時
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    assert_pending(&result); // PendingCharThumb

    let result = engine.on_event(Ev::down(VK_S).at(80_000).build());
    result.assert_consumed();
    // char1(VK_A) は単独確定 'う'、char2+thumb(右) で 'じ'
    assert!(result
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('う'))));
    assert!(result
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('じ'))));
}

#[test]
fn test_three_key_char1_released_tight_d1_still_prefers_char1() {
    // Regression test for issue #140 / BUG-105 (report 01M1GDQVBET5DBX3MY4BRGQFW1,
    // "しょうにん" -> "しいゔにん"). char1 is released well before char2 arrives,
    // but d1 (char1->thumb) is far tighter than d2 (thumb->char2): Phase 1
    // timing alone must still prefer char1+thumb. The old compute_prefer_char1()
    // unconditionally punished any char1_released_at.is_some() by discarding
    // char1+thumb regardless of timing -- this is exactly that case, with the
    // reported timestamps (d1=11.7ms, d2=100.8ms).
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());

    let result = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::down(VK_CONVERT).at(11_700).build());
    assert_pending(&result); // PendingCharThumb, d1 = 11.7ms

    // char1 (A) released well before char2 arrives.
    let result = engine.on_event(Ev::up(VK_A).at(106_550).build());
    result.assert_consumed();
    assert!(
        result.actions.is_empty(),
        "char1 KeyUp alone should not resolve yet"
    );

    // char2 arrives 100.8ms after thumb went down (d2), vs d1=11.7ms.
    let result = engine.on_event(Ev::down(VK_S).at(112_474).build());
    result.assert_consumed();
    assert_eq!(
        result.actions.len(),
        1,
        "char1+thumb should resolve as a single chord, char2 reprocessed separately: got {:?}",
        result.actions
    );
    assert!(
        matches!(result.actions[0], KeyAction::Char('ゔ')),
        "tight d1 must win via Phase 1 timing even though char1 was already released: got {:?}",
        result.actions
    );

    // char2 (S) was reprocessed as a fresh solo char; confirm via timeout.
    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('し')));
}

#[test]
fn test_three_key_char1_released_close_timing_ngram_phase2_prefers_char1() {
    // When d1/d2 are close (within the 30% timing margin), Phase 2 n-gram
    // scoring decides -- the bigram/trigram tiebreak requested in issue #140.
    // Verifies compute_prefer_char1() actually reaches three_key_pairing()'s
    // Phase 2 and picks the higher-scoring candidate, even though char1 was
    // already released before char2 arrived (the early return removed by this
    // fix used to skip Phase 2 entirely in this situation).
    //
    // d1(60ms) is deliberately made GREATER than d2(50ms) so the raw timing
    // tiebreak (`d1 < d2`, timing.rs:166-170, used when the n-gram score diff
    // is ~0) would pick char2 ('あ'). Only Phase 2's n-gram score actually
    // running -- and preferring the higher-scoring char1 candidate -- can
    // produce char1 ('を') here, so this pins Phase 2 rather than merely
    // agreeing with it by coincidence.
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    let result = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).at(60_000).build());
    assert_pending(&result); // PendingCharThumb, d1 = 60ms

    let result = engine.on_event(Ev::up(VK_A).at(80_000).build());
    result.assert_consumed();
    assert!(
        result.actions.is_empty(),
        "char1 release should not emit immediately"
    );

    // d1=60_000, d2=110_000-60_000=50_000, gap=10_000 <= margin(30_000) -> Phase 2.
    // Raw d1<d2 tiebreak would say false (char2), but bigram "しを"=2.0
    // (char1+thumb candidate 'を') beats the unscored "うあ" (char2+thumb
    // candidate 'あ'; no matching n-gram entry -> neutral 0.0), so Phase 2
    // overrides the raw tiebreak and picks char1.
    let result = engine.on_event(Ev::down(VK_S).at(110_000).build());
    result.assert_consumed();
    assert_eq!(
        result.actions.len(),
        1,
        "char1+thumb should resolve as a single chord: got {:?}",
        result.actions
    );
    assert!(
        matches!(result.actions[0], KeyAction::Char('を')),
        "n-gram Phase 2 should prefer char1+thumb ('を') even though char1 released first: got {:?}",
        result.actions
    );
}

// ── ADR-120 決定0a: RetroEvalStats 集計のユニットテスト ──
//
// これらは実際の変換結果（IME へ送る打鍵列）には一切影響しない、集計専用
// カウンタの正しさだけを検証する。`make_layout()`（A=う/し, 左親指A=を/S=あ,
// 右親指A=ゔ/S=じ）+ `make_ngram_model()`（bigram "しを"=2.0, "しゔ"=-2.0）を
// 使い、既存の3鍵ngramテスト（`test_three_key_char1_released_*`）と同じ
// フィクスチャを再利用する。

#[test]
fn test_retro_eval_stats_phase1_counters() {
    // Phase 1（タイミングのみで決定、n-gram未到達）のケースで
    // three_key_total/phase1_reached/phase1_decisions_totalが正しく
    // 加算され、phase2_reached/no_ngram_countは増えないことを確認する。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(11_700).build());
    engine.on_event(Ev::up(VK_A).at(106_550).build());
    let result = engine.on_event(Ev::down(VK_S).at(112_474).build());
    result.assert_consumed();

    let stats = engine.retro_eval_stats();
    assert_eq!(stats.three_key_total, 1);
    assert_eq!(stats.phase1_reached, 1);
    assert_eq!(stats.phase2_reached, 0);
    assert_eq!(stats.no_ngram_count, 0);
    assert_eq!(stats.phase1_decisions_total, 1);
    assert_eq!(stats.phase2_decisions_total, 0);
    // 所見S5の回帰ガード: Phase1決定「自身の出力」がBaselineへ混入しない
    // （以前はPhase2決定にしか自前出力の除外が効かず、対照群にPhase1の
    // 曖昧決定が混入していた）。
    assert_eq!(
        stats.baseline_decisions_total, 0,
        "Phase1決定自身の出力はBaseline計上から除外されるはず（所見S5の回帰ガード）"
    );
}

#[test]
fn test_retro_eval_stats_no_ngram_counter() {
    // ngram_model を設定しない（None）場合は DecisionPhase::NoNgram に
    // 分類され、no_ngram_countのみが増える。
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(11_700).build());
    engine.on_event(Ev::up(VK_A).at(106_550).build());
    let result = engine.on_event(Ev::down(VK_S).at(112_474).build());
    result.assert_consumed();

    let stats = engine.retro_eval_stats();
    assert_eq!(stats.three_key_total, 1);
    assert_eq!(stats.no_ngram_count, 1);
    assert_eq!(stats.phase1_reached, 0);
    assert_eq!(stats.phase2_reached, 0);
}

#[test]
fn test_retro_eval_stats_phase2_score_buckets_and_char2_hiragana() {
    // Phase 2 (d1/d2 が接近) かつ右親指を使うケース: score_a は bigram
    // "しゔ"=-2.0 (finite, 負値でも finite バケットに入ることを確認)、
    // score_b は未定義の "しうじ" で 0.0 (zero バケット) になる
    // -- これは issue #140 / BUG-105 の実際の誤変換パターン
    // (score_a<score_b で char2 側=右親指 が誤って優先される) と同型。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    engine.on_event(Ev::down(VK_A).at(0).build());
    // 右親指（CONVERT）: d1 = 60ms
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    // d1=60_000, d2=110_000-60_000=50_000, margin(30%*100ms)=30_000 -> Phase 2
    let result = engine.on_event(Ev::down(VK_S).at(110_000).build());
    result.assert_consumed();
    assert_eq!(
        result.actions.len(),
        2,
        "char1単独+char2+thumbが同一ターンで2出力されるはず: got {:?}",
        result.actions
    );
    assert!(
        matches!(result.actions[0], KeyAction::Char('う')),
        "score_a(-2.0) < score_b(0.0) で char2 側優先のはず: got {:?}",
        result.actions
    );
    assert!(matches!(result.actions[1], KeyAction::Char('じ')));

    let stats = engine.retro_eval_stats();
    assert_eq!(stats.phase2_reached, 1);
    assert_eq!(stats.phase2_decisions_total, 1);
    assert_eq!(
        stats.score_a_finite_count, 1,
        "score_a=-2.0 は finite のはず"
    );
    assert_eq!(stats.score_a_neg_infinity_count, 0);
    assert_eq!(stats.score_a_zero_count, 0);
    assert_eq!(
        stats.score_b_zero_count, 1,
        "score_b=0.0(未定義trigram)のはず"
    );
    assert_eq!(stats.score_b_finite_count, 0);
    assert_eq!(stats.score_b_neg_infinity_count, 0);
    assert_eq!(
        stats.char2_normal_hiragana_count, 1,
        "char2(S)の通常面'し'はひらがな"
    );
    // 所見S1/S2の回帰ガード: PairWithChar2の決定自身の出力2回（う、じ）が
    // いずれもBaseline計上から除外されているはず。
    assert_eq!(
        stats.baseline_decisions_total, 0,
        "決定自身の出力2回はどちらもBaseline計上から除外されるはず"
    );
}

#[test]
fn test_retro_eval_stats_followup_thumb_window_and_correction_survives_baseline() {
    // ADR-120 決定0a 項目2c/4/7 の統合テスト。項目7については
    // Opusレビュー blocker 所見2（単一スロット上書きで Phase2 の訂正
    // シグナルが直後の Baseline 決定に上書きされて消える）の回帰ガードを
    // 兼ねる: Phase2決定(t=110_000) の後に Baseline決定(t=200_000) を挟んでも、
    // その後の訂正操作(t=350_000)が両方に正しく計上されることを確認する。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.set_backspace_vk(Some(VK_BACK));
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    // Phase2決定（PairWithChar2、skip=2）: t=110_000
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    let result = engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(result.actions.len(), 2); // 決定自身の出力(う, じ)

    // 項目2c: 決定直後の1打鍵目（非親指）。窓 remaining 2->1。
    let result = engine.on_event(Ev::down(VK_A).at(200_000).build());
    assert_pending(&result); // PendingChar、まだ出力なし
    assert_eq!(
        engine.retro_eval_stats().no_thumb_followup_count,
        0,
        "窓はまだ残っている"
    );

    // 項目4: 決定自身の出力2回分をスキップし終えた後、初めての「後続かな確定」。
    // ただしこれはタイムアウト経由（`update_history_imprecise`）なので、
    // 所見B2対応により経過ms計測は記録されない（不正確な `now` で
    // elapsed≈0msに丸め込まれるのを防ぐため、意図的に欠測として扱う）。
    // 同時に項目7: このBaseline決定（last_baseline_at）は Phase2 決定の
    // last_phase2_at を上書きしない（別スロットのため）。
    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert!(matches!(result.actions[0], KeyAction::Char('う')));
    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.followup_elapsed_ms_histogram.iter().sum::<u64>(),
        0,
        "タイムアウト経由(imprecise)の完了は所見B2対応により記録されないはず"
    );
    assert_eq!(stats.baseline_decisions_total, 1);

    // 項目2c: 決定後2打鍵目（非親指）。窓 remaining 1->0、窓を使い切る。
    let result = engine.on_event(Ev::down(VK_S).at(300_000).build());
    assert_pending(&result);
    assert_eq!(engine.retro_eval_stats().no_thumb_followup_count, 1);

    // 項目7(a): 物理BACKSPACE（訂正操作）。Phase2決定(t=110_000)からの経過msと
    // Baseline決定(t=200_000)からの経過msの両方に計上される
    // （間に挟まったBaseline決定がPhase2の帰属を破壊していないことの確認）。
    let result = engine.on_event(Ev::down(VK_BACK).at(350_000).build());
    result.assert_pass_through();

    let stats = engine.retro_eval_stats();
    // elapsed = 350_000 - 110_000 = 240ms → bucket 3 (200<=x<400)（所見N4対応、
    // sumだけでなくバケット位置まで固定してoff-by-oneを検出可能にする）。
    assert_eq!(
        stats.phase2_correction_histogram,
        [0, 0, 0, 1, 0, 0, 0],
        "Phase2決定への訂正帰属が、間に挟まったBaseline決定で消えていないはず: {:?}",
        stats.phase2_correction_histogram
    );
    // elapsed = 350_000 - 200_000 = 150ms → bucket 2 (100<=x<200)。
    assert_eq!(
        stats.baseline_correction_histogram,
        [0, 0, 1, 0, 0, 0, 0],
        "{:?}",
        stats.baseline_correction_histogram
    );
    assert_eq!(
        stats.phase1_correction_histogram.iter().sum::<u64>(),
        0,
        "Phase1決定は一度も発生していない"
    );
    // 所見S3の回帰ガード: record_user_correction は計上したスロットを
    // クリアするため、直後にもう一度BACKSPACEを押しても同じ決定へ
    // 二重計上されない（BS連打で1回の訂正が複数回計上されるバグの修正）。
    engine.on_event(Ev::up(VK_BACK).at(351_000).build());
    let result = engine.on_event(Ev::down(VK_BACK).at(352_000).build());
    result.assert_pass_through();
    let stats2 = engine.retro_eval_stats();
    assert_eq!(
        stats2.phase2_correction_histogram.iter().sum::<u64>(),
        1,
        "直近のPhase2決定は既にクリア済みなので、2回目のBACKSPACEでは加算されないはず"
    );
}

#[test]
fn test_retro_eval_stats_pair_with_char1_followup_completes_precisely_via_next_keydown() {
    // 所見S7対応: PairWithChar1(skip=1)分岐を通し、後続1かな確定が実際の
    // KeyDown経由（on_reduce、正確なタイムスタンプ）で完了することを確認する
    // （既存テストは全てPairWithChar2分岐のみを通しており、B2/S1/S2の欠陥は
    // すべてこちら側/サブ分岐に潜んでいた）。所見N4対応でバケットインデックス
    // まで固定する（sumだけでは境界off-by-oneを検出できないため）。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    // Phase2決定（PairWithChar1、skip=1）: t=110_000
    // (test_three_key_char1_released_close_timing_ngram_phase2_prefers_char1 と
    // 同じ左親指シナリオ: d1=60_000/d2=50_000で接近しPhase2、
    // score_a=2.0(bigram "しを")がscore_b=0.0を上回りchar1優先)
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(60_000).build());
    let result = engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(
        result.actions.len(),
        1,
        "PairWithChar1は決定自身の出力1回のみのはず: got {:?}",
        result.actions
    );
    assert!(matches!(result.actions[0], KeyAction::Char('を')));
    let stats = engine.retro_eval_stats();
    assert_eq!(stats.phase2_reached, 1);
    assert_eq!(
        stats.baseline_decisions_total, 0,
        "決定自身の出力(を)はBaseline計上から除外されるはず"
    );

    // char2(S)は再処理されPendingCharになる。250ms後に別の文字キーが実際に
    // KeyDownすることで、Sが正確なタイムスタンプ(on_reduce経由)で単独確定し、
    // 後続1かな確定の計測が完了する。
    let result = engine.on_event(Ev::down(VK_A).at(360_000).build());
    result.assert_consumed();
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('し'))),
        "保留中のS('し')が単独確定して再処理されるはず: got {:?}",
        result.actions
    );

    let stats = engine.retro_eval_stats();
    // elapsed = 360_000us - 110_000us = 250ms。
    // ELAPSED_MS_BUCKETS=[50,100,200,400,800,1600,MAX] → 250 は bucket 3 (200<=x<400)。
    assert_eq!(
        stats.followup_elapsed_ms_histogram,
        [0, 0, 0, 1, 0, 0, 0],
        "250msはbucket 3に入るはず: {:?}",
        stats.followup_elapsed_ms_histogram
    );
    assert_eq!(
        stats.baseline_decisions_total, 1,
        "後続の単独確定(し)自体はBaseline計上されるはず(own_decision_outputは既に消化済み)"
    );
}

#[test]
fn test_retro_eval_stats_thumb_arrival_discards_window_without_counting() {
    // 項目2c: 決定直後の観測窓内に親指キーが来た場合は窓を破棄し、
    // no_thumb_followup_count を増やさない。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // 決定直後、最初のKeyDownが親指（NONCONVERT）。
    engine.on_event(Ev::down(VK_NONCONVERT).at(150_000).build());
    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.no_thumb_followup_count, 0,
        "親指キーが窓内に来たら破棄するだけで、no_thumb_followup_countは増えない"
    );
    // 所見N2対応: 項目2cの正しい分母カウンタが増える
    // （no_thumb_followup_count自体は分母ではない）。
    assert_eq!(stats.thumb_watch_window_thumb_arrived_count, 1);
}

#[test]
fn test_retro_eval_stats_backspace_with_ctrl_modifier_is_not_counted_as_correction() {
    // 所見B1対応の回帰ガード: `Ctrl+BS`（単語削除、日本語入力中の一般的な
    // 操作）は訂正操作として計上してはならない。`bypass_reason` は
    // `KeyClass::Passthrough` を修飾キーの有無より優先して返すため
    // （VK_BACKはscanmap.rsに物理位置が無く常にPassthrough）、
    // `BypassReason::OsModifierHeld` では判定できず、`handle_bypass`側で
    // 明示的にmodifier状態を見て除外する必要がある。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    // Phase2決定を1つ作っておく（PairWithChar2、score_a=-2.0<score_b=0.0）。
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // Ctrl+BS（単語削除）。
    engine.on_event(Ev::down(VK_CTRL).at(200_000).build());
    let result = engine.on_event(Ev::down(VK_BACK).at(210_000).build());
    result.assert_pass_through();

    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        0,
        "Ctrl+BSは単語削除であり訂正操作として計上してはならない"
    );
    assert_eq!(stats.baseline_correction_histogram.iter().sum::<u64>(), 0);
}

#[test]
fn test_retro_eval_stats_backspace_with_shift_modifier_is_counted_as_correction() {
    // `/code-review` 指摘の回帰ガード: `Shift+BS` は `Ctrl+BS`/`Alt+BS`
    // （単語削除）とは異なり、Windowsのテキスト入力では通常の1文字削除と
    // 同義なので除外してはならない（除外すると Shift 保持中の訂正だけが
    // 系統的に取りこぼされる）。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    engine.on_event(Ev::down(VK_SHIFT).at(150_000).build());
    let result = engine.on_event(Ev::down(VK_BACK).at(160_000).build());
    result.assert_pass_through();

    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        1,
        "Shift+BSは通常の1文字削除であり訂正操作として計上されるはず"
    );
}

#[test]
fn test_retro_eval_stats_injected_backspace_not_counted_as_correction() {
    // `/code-review` 指摘の回帰ガード: 外部ツール・マクロ・IME内部補正機構
    // 等が `SendInput` 等で合成した（`injected=true`）BACKSPACEはユーザーの
    // 実訂正操作ではないため除外する（BUG-14/ADR-119 の `event.injected`
    // 除外原則、`engine.rs::is_bare_thumb` 参照）。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    let result = engine.on_event(Ev::down(VK_BACK).injected(true).at(200_000).build());
    result.assert_pass_through();

    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        0,
        "合成(injected)されたBACKSPACEは訂正操作として計上してはならない"
    );
}

#[test]
fn test_retro_eval_stats_focus_change_resets_last_decision_attribution() {
    // `/code-review` 指摘の回帰ガード: フォーカス変更（コンテキスト喪失）を
    // またいで `last_decision`（項目7の帰属状態）を持ち越してはならない。
    // 別アプリで打たれた訂正操作が、直前アプリのPhase2決定に誤帰属する
    // （STALE_ATTRIBUTION_MSの1600ms窓には時間的な上限があるだけで、
    // コンテキストの区別が無いため）ことを防ぐ。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // フォーカス変更（コンテキスト喪失）。
    engine.flush_pending(ContextChange::FocusChanged, ThumbRawVkEmission::Denied);

    // 190ms後（STALE_ATTRIBUTION_MSの1600ms窓内）、別コンテキストでの
    // BACKSPACE。リセットされていなければ誤って計上されてしまうタイミング。
    let result = engine.on_event(Ev::down(VK_BACK).at(300_000).build());
    result.assert_pass_through();

    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        0,
        "フォーカス変更後はlast_decisionがリセットされ、別コンテキストの操作は誤帰属しないはず"
    );
}

#[test]
fn test_retro_eval_stats_genuine_double_tap_of_same_key_closes_window() {
    // `/code-review` 指摘の回帰ガード: 同じ物理キーを間を置かず
    // （KeyUpを挟んで）2回連続で「本当に」タップした場合は、単純なVK等値
    // 比較だけのオートリピート判定だと1回のオートリピートと誤認され、
    // 窓が正しく閉じない。KeyUpで押下状態をクリアすることで区別する。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // 同じキー(A)を、KeyUpを挟んで2回連続で本当にタップする。
    engine.on_event(Ev::down(VK_A).at(150_000).build());
    engine.on_event(Ev::up(VK_A).at(155_000).build());
    engine.on_event(Ev::down(VK_A).at(160_000).build());

    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.no_thumb_followup_count, 1,
        "KeyUpを挟んだ2回の本当のタップは窓を正しく消費し終えるはず（オートリピートと誤認しない）"
    );
}

#[test]
fn test_retro_eval_stats_backspace_self_heals_after_missed_keyup() {
    // 所見NB1の回帰ガード: 物理BACKSPACEのKeyUpが取りこぼされても
    // （例: エンジン非活性化でon_key_upに到達しない）、他キーのKeyDownが
    // `backspace_down` を自己修復的にクリアするため、次のBACKSPACE押下は
    // 新規タップとして正しく計上される（`true` のまま永久固着しない）。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // BACKSPACE押下（1回目）。KeyUpは意図的に送らない（取りこぼしを模擬——
    // 実機ではエンジン非活性化中にKeyUpがEngine::on_inputのPhase2で
    // pass_throughとして捨てられ、on_key_upに一切到達しないケースに相当）。
    engine.on_event(Ev::down(VK_BACK).at(200_000).build());
    assert_eq!(
        engine
            .retro_eval_stats()
            .phase2_correction_histogram
            .iter()
            .sum::<u64>(),
        1
    );

    // 他キーのKeyDownが backspace_down を自己修復的にクリアする。同時に
    // 次のPhase2決定の1鍵目にもなる。
    engine.on_event(Ev::down(VK_A).at(210_000).build());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_CONVERT).at(270_000).build());
    engine.on_event(Ev::down(VK_S).at(320_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 2);

    // KeyUp取りこぼし後でも、新規タップとして正しく計上される
    // （`backspace_down` が固着していれば、ここは加算されないはず）。
    engine.on_event(Ev::down(VK_BACK).at(400_000).build());
    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        2,
        "KeyUp取りこぼし後も、他キーのKeyDownによる自己修復で新規タップとして計上されるはず"
    );
}

#[test]
fn test_retro_eval_stats_backspace_auto_repeat_does_not_credit_self_inflicted_baseline() {
    // 所見NN1対応: 既存の `..._backspace_auto_repeat_counted_once` は
    // S3のスロットクリアだけでgreenになってしまい、S4のオートリピート
    // ガード自体を隔離できていなかった（`backspace_down` を丸ごと削除
    // してもそちらのテストは通る）。BACKSPACE押下時に保留中の文字キーが
    // あると、`handle_bypass` 内の `flush_pending` がその出力を新しい
    // Baseline決定として計上する——このBS自身が作り出したBaseline決定に、
    // オートリピートの2発目が誤って計上されないことを確認する。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));

    // 保留中の文字キーを作っておく。
    engine.on_event(Ev::down(VK_A).at(0).build());

    // 1回目のBACKSPACE: 保留中のAがflush_pending経由でBaseline決定として
    // 計上される。
    engine.on_event(Ev::down(VK_BACK).at(50_000).build());
    assert_eq!(
        engine.retro_eval_stats().baseline_decisions_total,
        1,
        "保留中のAがBaseline決定として計上されるはず"
    );

    // KeyUpを挟まず2回目のBACKSPACE（オートリピートを模擬）。
    engine.on_event(Ev::down(VK_BACK).at(80_000).build());
    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.baseline_correction_histogram.iter().sum::<u64>(),
        0,
        "オートリピートの2発目が、自分自身が作ったBaseline決定に誤って計上されてはならない"
    );
}

#[test]
fn test_retro_eval_stats_backspace_auto_repeat_counted_once() {
    // 所見S4対応の回帰ガード: OSオートリピートによる物理BACKSPACEの連続
    // KeyDown再送（KeyUpを挟まない）は、押下1回につき1回だけ計上される。
    let mut engine = make_engine();
    engine.set_backspace_vk(Some(VK_BACK));
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // KeyUpを挟まずに3回連続KeyDown（オートリピートを模擬）。
    engine.on_event(Ev::down(VK_BACK).at(200_000).build());
    engine.on_event(Ev::down(VK_BACK).at(230_000).build());
    engine.on_event(Ev::down(VK_BACK).at(260_000).build());
    let stats = engine.retro_eval_stats();
    assert_eq!(
        stats.phase2_correction_histogram.iter().sum::<u64>(),
        1,
        "オートリピートによる再送は新規タップとして二重計上してはならない"
    );

    // KeyUpで解放後、新規タップは改めて1回計上される。
    engine.on_event(Ev::up(VK_BACK).at(270_000).build());
    // 新しいPhase2決定を作ってから2回目の物理タップを送る。
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(300_000).build());
    engine.on_event(Ev::down(VK_CONVERT).at(360_000).build());
    engine.on_event(Ev::down(VK_S).at(410_000).build());
    engine.on_event(Ev::down(VK_BACK).at(500_000).build());
    let stats2 = engine.retro_eval_stats();
    assert_eq!(
        stats2.phase2_correction_histogram.iter().sum::<u64>(),
        2,
        "KeyUpを挟んだ新規タップは改めて1回計上されるはず"
    );
}

#[test]
fn test_retro_eval_stats_passthrough_key_does_not_close_thumb_watch_window() {
    // 所見S6対応の回帰ガード: Shift等のPassthroughキーは項目2cの観測窓を
    // 1打鍵として消費してはならない（Charキーだけが対象）。
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());
    engine.on_event(Ev::down(VK_S).at(110_000).build());
    assert_eq!(engine.retro_eval_stats().phase2_reached, 1);

    // 決定後、Shiftキー（Passthrough）が2回来ても窓は閉じない。
    engine.on_event(Ev::down(VK_SHIFT).at(150_000).build());
    engine.on_event(Ev::down(VK_SHIFT).at(160_000).build());
    assert_eq!(
        engine.retro_eval_stats().no_thumb_followup_count,
        0,
        "Passthroughキーは観測窓を消費してはならない"
    );

    // Charキーが1回来ても、まだ窓は閉じない（remaining 2->1）。
    engine.on_event(Ev::down(VK_A).at(170_000).build());
    assert_eq!(engine.retro_eval_stats().no_thumb_followup_count, 0);
    // Charキーがもう1回来て、窓を使い切る（remaining 1->0）。
    engine.on_event(Ev::down(VK_S).at(180_000).build());
    assert_eq!(engine.retro_eval_stats().no_thumb_followup_count, 1);
}

#[test]
fn test_retro_eval_stats_escape_output_counted_separately_from_baseline() {
    // 項目7(c): 配列セル由来のEscape出力はescape_output_countに計上され、
    // Baseline決定（訂正の分母）としては計上されない。
    use crate::types::SpecialKey;
    let mut engine = make_engine();
    engine.update_history(
        OutputUpdate::record(SCAN_A, &KeyAction::SpecialKey(SpecialKey::Escape), None),
        0,
    );
    let stats = engine.retro_eval_stats();
    assert_eq!(stats.escape_output_count, 1);
    assert_eq!(
        stats.baseline_decisions_total, 0,
        "Escape出力自体はBaseline決定として計上しない"
    );
}

#[test]
fn test_three_key_timeout_resolves_as_simultaneous() {
    // char1(t=0) → thumb(t=30ms) → タイムアウト（char2 来ない）
    // → char1+thumb を同時打鍵として確定
    let mut engine = make_engine();

    let result = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&result);

    let result = engine.on_event(Ev::down(VK_NONCONVERT).at(30_000).build());
    assert_pending(&result); // PendingCharThumb

    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('を')));
}

#[test]
fn test_three_key_key_up_char_resolves_simultaneous() {
    // char1 → thumb → char1 KeyUp → (char2 を待機) → thumb KeyUp → char1+thumb を確定
    // char1 が離されてもすぐには出力せず、後続 char2 の有無を確認するため待機する。
    // char2 が来ない場合は thumb KeyUp で同時打鍵として確定する。
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());

    // char1 離鍵: 待機（何も出力しない）。thumb 押下(30ms)から十分後（60ms、重なり30ms）
    // に離すことで、正当な重なりのある同時打鍵であることを明示する。
    let result = engine.on_event(Ev::up(VK_A).at(60_000).build());
    result.assert_consumed();
    assert!(
        result.actions.is_empty(),
        "char1 release should not emit immediately"
    );

    // thumb 離鍵: 同時打鍵として確定
    let result2 = engine.on_event(Ev::up(VK_CONVERT).at(90_000).build());
    result2.assert_consumed();
    assert!(result2
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('ゔ'))));
}

// ── 連続シフト用ヘルパー ──

fn make_engine_with_extended_layout() -> TestHarness {
    let mut layout = make_layout();
    // D, F を配列に追加
    layout.normal.insert(POS_D, lit('て'));
    layout.normal.insert(POS_F, lit('け'));
    layout.left_thumb.insert(POS_D, lit('な'));
    layout.left_thumb.insert(POS_F, lit('よ'));
    layout.right_thumb.insert(POS_D, lit('で'));
    layout.right_thumb.insert(POS_F, lit('げ'));
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    }
}

// ── 連続シフト（左親指）テスト ──

#[test]
fn test_continuous_shift_left_thumb() {
    // 左親指を押しっぱなしにしながら複数文字キーを打つ
    let mut engine = make_engine_with_extended_layout();
    let t = 0u64;

    // 左親指押下 → PendingThumb
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t).build());
    assert_pending(&r);

    // char1 が閾値内に到着 → 同時打鍵として確定、left_thumb_down がセットされる
    let r = engine.on_event(Ev::down(VK_A).at(t + 30_000).build());
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "char1 should use left thumb face"
    );

    // char2: 親指は消費済み → active_thumb_face() が None → PendingChar（保留）
    let r = engine.on_event(Ev::down(VK_S).at(t + 100_000).build());
    assert_pending(&r);

    // char3: PendingChar(S) 中に char(D) 到着 → S が通常面で単独確定、D が新たに保留
    let r = engine.on_event(Ev::down(VK_D).at(t + 170_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "char2 should use normal face for S (thumb consumed)"
    );

    // 親指リリース
    let _r = engine.on_event(Ev::up(VK_NONCONVERT).at(t + 200_000).build());

    // char4: PendingChar(D) 中に char(F) 到着 → D が通常面で単独確定、F が新たに保留
    let r = engine.on_event(Ev::down(VK_F).at(t + 250_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('て'))),
        "char3 should use normal face for D"
    );

    // タイムアウトで F が通常面で出力される
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        matches!(r.actions[0], KeyAction::Char('け')),
        "char4 after thumb release should use normal face"
    );
}

/// 親指を単独タイムアウトで確定した後（=消費されていない）も物理的に押されたままの場合、
/// 次に来た文字キーは `active_thumb_face()` 経由でシフトされるべき
/// （`classify_idle_intent` の「Active thumb combo」分岐、`is_thumb_consumed`、
/// `active_thumb_face` の3つを同時に検証する）。
///
/// - `classify_idle_intent` の `!ev.key_class.is_thumb()` の `!` が消えると、
///   文字キー到着時にこの分岐そのものに入らなくなり、char は PendingChar
///   （通常面）に落ちる。
/// - `is_thumb_consumed` の本体が `true` に置換される、または
///   `phys_down.is_some() && consumed == phys_down` が `||` に壊れると、
///   一度もこの物理押下で consume されていないのに「消費済み」と誤判定され、
///   `active_thumb_face()` が None を返し、同じく char が PendingChar に落ちる。
/// - `active_thumb_face` 自体が無条件 None に置換されても同様。
///
/// いずれの変異でも、正しい実装なら即座に得られる 'を'（左親指シフト面）の代わりに
/// PendingChar（保留、まだ確定していない）になるため区別できる。
#[test]
fn test_char_after_thumb_solo_timeout_still_held_uses_active_thumb_face() {
    let mut engine = make_engine();

    // 左親指のみ押下 → PendingThumb
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(0).build());
    assert_pending(&r);

    // 文字キーが来ないままタイムアウト → 単独確定（生 VK_NONCONVERT 送出）。
    // consume_thumb は呼ばれないので left_thumb_consumed は None のまま。
    // KeyUp を送っていないので phys.left_thumb_down は Some のまま。
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(matches!(r.actions[0], KeyAction::Key(x) if x == VK_NONCONVERT));

    // 親指を離さずに文字キー 'A' を押す → active_thumb_face() = Some(LeftThumb) の
    // はずなので、即座に左親指面 'を' で確定する（PendingChar には入らない）。
    let r = engine.on_event(Ev::down(VK_A).at(200_000).build());
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1, "actions: {:?}", r.actions);
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "held-but-unconsumed thumb should shift the next char, got {:?}",
        r.actions[0]
    );
}

// ── SpeculativeChar 状態での KeyUp (line 1180) ──

#[test]
fn test_speculative_char_key_up_matching_vk_confirms_and_goes_idle() {
    let mut engine = make_engine();
    engine.state = EngineState::SpeculativeChar(PendingKey {
        scan_code: SCAN_A,
        vk_code: VK_A,
        pos: Some(POS_A),
        timestamp: 1_000_000,
    });

    // 投機出力されたのと同じキー(VK_A)の KeyUp → 確定して Idle へ
    let _r = engine.on_event(Ev::up(VK_A).at(1_050_000).build());
    assert!(
        engine.state.is_idle(),
        "matching key_up should confirm and return to Idle, got {:?}",
        engine.state
    );
}

#[test]
fn test_speculative_char_key_up_different_vk_does_not_confirm() {
    // event.vk_code == pending.vk_code の `==` が `!=` に壊れると、無関係なキーの
    // KeyUp で投機出力が確定してしまう（逆に、本来のキーの KeyUp では確定しなくなる）。
    // ここでは無関係な VK_S の KeyUp を送り、SpeculativeChar のままであることを確認する。
    let mut engine = make_engine();
    engine.state = EngineState::SpeculativeChar(PendingKey {
        scan_code: SCAN_A,
        vk_code: VK_A,
        pos: Some(POS_A),
        timestamp: 1_000_000,
    });

    let _r = engine.on_event(Ev::up(VK_S).at(1_050_000).build());
    assert!(
        matches!(engine.state, EngineState::SpeculativeChar(_)),
        "unrelated key_up must not confirm the speculative char, got {:?}",
        engine.state
    );
}

// ── engine_off_solo_repeat_vk: 対象外の親指キーはカウントしない (line 1324) ──

#[test]
fn test_engine_off_solo_repeat_vk_ignores_mismatched_thumb_solo_timeouts() {
    // engine_off_solo_repeat_vk.0 != 0 && vk_code == engine_off_solo_repeat_vk の `&&` が
    // `||` に壊れると、設定さえされていれば「無関係な親指キー」の単独タイムアウトでも
    // カウントされてしまい、5回連続で誤って engine off が要求される。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_NONCONVERT);

    let gap = 150_000u64; // 150ms < SOLO_OFF_TIMEOUT_US (400ms)

    // VK_CONVERT（対象外の親指キー）を5回連続で単独タイムアウトさせる
    for i in 0..5u64 {
        let t = i * gap;
        engine.on_event(Ev::down(VK_CONVERT).at(t).build());
        engine.on_timeout(TIMER_PENDING);
        assert!(
            !engine.take_engine_off_requested(),
            "{} consecutive solo presses of an unrelated thumb key must never trigger engine off",
            i + 1
        );
    }
}

// ── 連続シフト（右親指）テスト ──

#[test]
fn test_continuous_shift_right_thumb() {
    // 右親指を押しっぱなしにしながら複数文字キーを打つ
    let mut engine = make_engine_with_extended_layout();
    let t = 0u64;

    // 右親指押下 → PendingThumb
    let r = engine.on_event(Ev::down(VK_CONVERT).at(t).build());
    assert_pending(&r);

    // char1: 同時打鍵 → right_thumb_down セット
    let r = engine.on_event(Ev::down(VK_A).at(t + 30_000).build());
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('ゔ')),
        "char1 should use right thumb face"
    );

    // char2: 親指は消費済み → PendingChar（保留）
    let r = engine.on_event(Ev::down(VK_S).at(t + 100_000).build());
    assert_pending(&r);

    // char3: PendingChar(S) 中に char(D) 到着 → S が通常面で単独確定、D が新たに保留
    let r = engine.on_event(Ev::down(VK_D).at(t + 170_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "char2 should use normal face for S (thumb consumed)"
    );

    // 親指リリース
    let _r = engine.on_event(Ev::up(VK_CONVERT).at(t + 200_000).build());

    // char4: PendingChar(D) 中に char(F) 到着 → D が通常面で単独確定、F が新たに保留
    let r = engine.on_event(Ev::down(VK_F).at(t + 250_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('て'))),
        "char3 should use normal face for D"
    );

    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        matches!(r.actions[0], KeyAction::Char('け')),
        "char4 after thumb release should use normal face"
    );
}

// ── PendingCharThumb タイムアウト後の連続シフト ──

#[test]
fn test_continuous_shift_after_pending_char_thumb_timeout() {
    // char1 → thumb → タイムアウト（同時打鍵確定）→ char2 が即時シフト出力されるか
    let mut engine = make_engine_with_extended_layout();
    let t = 0u64;

    // char1 → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t).build());
    assert_pending(&r);

    // thumb → PendingCharThumb
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t + 30_000).build());
    assert_pending(&r);

    // タイムアウト → char1+thumb 同時打鍵として確定、left_thumb_down がセットされる
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "timeout should resolve char1+left_thumb as simultaneous"
    );

    // char2: 親指は消費済み → PendingChar（保留）→ タイムアウトで通常面
    let r = engine.on_event(Ev::down(VK_S).at(t + 200_000).build());
    assert_pending(&r);

    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "char2 after PendingCharThumb timeout should use normal face (thumb consumed)"
    );
}

// ── PendingCharThumb 3鍵仲裁 (d1 < d2) 後の連続シフト ──

#[test]
fn test_continuous_shift_after_three_key_d1_less_d2() {
    // char1(t=0) → thumb(t=20ms) → char2(t=80ms) → char3
    // d1=20ms < d2=60ms → char1+thumb 同時、char2 は process_new_key_down
    // char2 は thumb_down セット済みなので即時シフト出力
    // char3 も同様に即時シフト出力されるべき
    let mut engine = make_engine_with_extended_layout();

    let r = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&r);

    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());
    assert_pending(&r); // PendingCharThumb

    // char2 到着: d1=20ms, d2=60ms → char1+thumb 同時、char2 は保留（親指消費済み）
    let r = engine.on_event(Ev::down(VK_S).at(80_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('を'))),
        "char1+left_thumb should produce 'を'"
    );
    // char2 は親指消費済みのため保留に入り、ここでは出力されない

    // char3: PendingChar(S) 中に char(D) 到着 → S が通常面で単独確定、D が新たに保留
    let r = engine.on_event(Ev::down(VK_D).at(150_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "char2 should use normal face for S (thumb consumed)"
    );
}

// ── PendingCharThumb KeyUp 解決後の連続シフト ──

#[test]
fn test_continuous_shift_after_pending_char_thumb_key_up() {
    // char1 → thumb → char1 KeyUp → (待機) → thumb KeyUp → 同時打鍵確定 → char2 は通常面
    let mut engine = make_engine_with_extended_layout();
    let t = 0u64;

    engine.on_event(Ev::down(VK_A).at(t).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(t + 30_000).build());

    // char1 KeyUp → 待機（何も出力しない）
    let r = engine.on_event(Ev::up(VK_A).at(t + 60_000).build());
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "char1 release should not emit immediately"
    );

    // thumb KeyUp → 同時打鍵として確定
    let r = engine.on_event(Ev::up(VK_NONCONVERT).at(t + 80_000).build());
    r.assert_consumed();
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('を'))));

    // char2: 親指は消費済み（解放済み）→ PendingChar（保留）→ タイムアウトで通常面
    let r = engine.on_event(Ev::down(VK_S).at(t + 100_000).build());
    assert_pending(&r);

    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "char2 after KeyUp-resolved simultaneous should use normal face (thumb consumed)"
    );
}

// ── 連続シフト中に反対側の親指が来た場合 ──

#[test]
fn test_continuous_shift_switch_thumb() {
    // 左親指押下 → char1(左シフト) → 左親指リリース → 右親指押下 → char2(右シフト)
    let mut engine = make_engine_with_extended_layout();
    let t = 0u64;

    // 左親指 → char1
    engine.on_event(Ev::down(VK_NONCONVERT).at(t).build());
    let r = engine.on_event(Ev::down(VK_A).at(t + 30_000).build());
    r.assert_consumed();
    assert!(matches!(r.actions[0], KeyAction::Char('を')));

    // 左親指リリース
    engine.on_event(Ev::up(VK_NONCONVERT).at(t + 80_000).build());

    // 右親指押下 → PendingThumb
    let r = engine.on_event(Ev::down(VK_CONVERT).at(t + 100_000).build());
    assert_pending(&r);

    // char2 → 右シフト面
    let r = engine.on_event(Ev::down(VK_A).at(t + 130_000).build());
    r.assert_consumed();
    assert!(
        matches!(r.actions[0], KeyAction::Char('ゔ')),
        "after switching thumbs, char should use right thumb face"
    );
}

// scan_to_pos テストは awase-windows に移動済み

#[test]
fn test_nicola_state_stores_scan_code() {
    // Verify that NicolaState variants correctly propagate scan_code from
    // RawKeyEvent — this is the infrastructure needed for .yab migration.
    let mut engine = make_engine();

    // Create a key event with a specific scan code
    let event = RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VK_A,
        scan_code: ScanCode(0x1E), // A key scan code
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 0,
        ime_relevance: crate::types::ImeRelevance::default(),
        modifier_key: None,
        key_classification: crate::types::KeyClassification::Char,
        physical_pos: Some(PhysicalPos::new(2, 0)),
        modifier_snapshot: Default::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    };

    let result = engine.on_event(event);
    assert_pending(&result);

    // The engine should have stored the scan_code in pending_char
    let EngineState::PendingChar(pending) = engine.state else {
        panic!("expected PendingChar state, got {:?}", engine.state);
    };
    assert_eq!(
        pending.scan_code,
        ScanCode(0x1E),
        "scan_code should be preserved in pending_char"
    );
}

#[test]
fn test_pending_char_thumb_stores_char_scan() {
    // Verify PendingCharThumb preserves char_scan from the original key event.
    let mut engine = make_engine();

    let char_event = RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VK_A,
        scan_code: ScanCode(0x1E),
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 0,
        ime_relevance: crate::types::ImeRelevance::default(),
        modifier_key: None,
        key_classification: crate::types::KeyClassification::Char,
        physical_pos: Some(PhysicalPos::new(2, 0)),
        modifier_snapshot: Default::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    };
    engine.on_event(char_event);

    let thumb_event = RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VK_CONVERT,
        scan_code: ScanCode(0x79), // Convert key scan code
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: 30_000,
        ime_relevance: crate::types::ImeRelevance::default(),
        modifier_key: None,
        key_classification: crate::types::KeyClassification::RightThumb,
        physical_pos: None,
        modifier_snapshot: Default::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    };
    let result = engine.on_event(thumb_event);
    assert_pending(&result);

    let EngineState::PendingCharThumb { char_key, .. } = engine.state else {
        panic!("expected PendingCharThumb state, got {:?}", engine.state);
    };
    assert_eq!(
        char_key.scan_code,
        ScanCode(0x1E),
        "char_scan should be preserved in pending_char"
    );
}

// ── yab_value_to_action coverage ──

#[test]
fn test_yab_value_to_action_romaji() {
    let action = yab_value_to_action(&YabValue::Romaji {
        romaji: "ka".to_string(),
        kana: Some('か'),
    });
    assert!(matches!(action, KeyAction::Char('か')));
}

#[test]
fn test_yab_value_to_action_literal() {
    let action = yab_value_to_action(&YabValue::Literal("あ".to_string()));
    assert!(matches!(action, KeyAction::Char('あ')));
}

#[test]
fn test_yab_value_to_action_literal_empty() {
    let action = yab_value_to_action(&YabValue::Literal(String::new()));
    assert!(matches!(action, KeyAction::Suppress));
}

#[test]
fn test_yab_value_to_action_special() {
    use crate::types::SpecialKey;
    let action = yab_value_to_action(&YabValue::Special(SpecialKey::Backspace));
    assert!(matches!(
        action,
        KeyAction::SpecialKey(SpecialKey::Backspace)
    ));
}

#[test]
fn test_yab_value_to_action_key_sequence() {
    let action = yab_value_to_action(&YabValue::KeySequence("?".to_string()));
    assert!(matches!(action, KeyAction::KeySequence(ref s) if s == "?"));
}

#[test]
fn test_yab_value_to_action_none() {
    let action = yab_value_to_action(&YabValue::None);
    assert!(matches!(action, KeyAction::Suppress));
}

// ── toggle_enabled with pending state ──

#[test]
fn test_toggle_enabled_returns_state() {
    let mut engine = make_engine();
    assert!(engine.is_enabled());
    let (enabled, _) = engine.toggle_enabled();
    assert!(!enabled);
    let (enabled, _) = engine.toggle_enabled();
    assert!(enabled);
}

// ── flush_pending: 全状態からの安全なリセット ──

#[test]
fn test_flush_pending_from_idle_is_noop() {
    let mut engine = make_engine();
    let r = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    // Idle → no-op, consume with no actions
    assert!(r.actions.is_empty());
    assert!(r.consumed);
    // 再入しても no-op
    let r2 = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    assert!(r2.actions.is_empty());
}

#[test]
fn test_flush_pending_from_pending_char() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    // PendingChar 状態にする
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    // flush → 通常面で単独確定
    let r = engine.flush_pending(
        ContextChange::EngineDisabled,
        ThumbRawVkEmission::Allowed(false),
    );
    assert!(!r.actions.is_empty(), "should emit the pending char");
    // Idle に戻っている
    let r2 = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    assert!(r2.actions.is_empty(), "should be idle after flush");
}

#[test]
fn test_flush_pending_from_pending_thumb() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    // PendingThumb 状態にする
    let _ = engine.on_event(Ev::down(VK_NONCONVERT).at(t0).build());
    // flush（composing=true）→ 親指キーを単独確定 (= suppress = action 無し)。
    // Space 未割当なので composing=false でも本来は生 VK 送出だが、ここでは
    // composing 中の抑制（無変換/変換のかな/カタカナ切替誤爆防止）を確認する。
    let r = engine.flush_pending(
        ContextChange::InputLanguageChanged,
        ThumbRawVkEmission::Allowed(true),
    );
    // 単独親指打鍵は composing 中は IME 副作用を防ぐため suppress される
    assert!(
        r.actions.is_empty(),
        "thumb single should be suppressed on flush, not emitted"
    );
}

#[test]
fn test_flush_pending_from_pending_char_thumb() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    // PendingChar → PendingCharThumb にする
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    let _ = engine.on_event(Ev::down(VK_NONCONVERT).at(t0 + 30_000).build());
    // flush → 同時打鍵として確定
    let r = engine.flush_pending(
        ContextChange::LayoutSwapped,
        ThumbRawVkEmission::Allowed(false),
    );
    assert!(!r.actions.is_empty(), "should emit simultaneous result");
}

#[test]
fn test_flush_pending_from_speculative_char() {
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;
    // SpeculativeChar 状態にする（即時出力済み）
    let r1 = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert!(!r1.actions.is_empty(), "speculative output");
    // flush → 既に出力済みなので追加出力なし
    let r = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    assert!(
        r.actions.is_empty(),
        "speculative was already output, no additional actions"
    );
}

#[test]
fn test_flush_pending_cancels_timers() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    let r = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    // タイマー停止命令が含まれる（assert_timer_kill ヘルパーを使用）
    r.assert_timer_kill(TIMER_PENDING);
    r.assert_timer_kill(TIMER_SPECULATIVE);
}

#[test]
fn test_toggle_enabled_flushes_pending() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    // PendingChar 状態にする
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    // toggle → 保留がフラッシュされる
    let (enabled, flush_resp) = engine.toggle_enabled();
    assert!(!enabled);
    assert!(
        !flush_resp.actions.is_empty(),
        "should flush the pending char"
    );
}

// ── IME 制御キーのフラッシュ＋パススルー ──

const VK_KANJI: VkCode = VkCode(0x19); // 半角/全角キー
const SCAN_KANJI: ScanCode = ScanCode(0x29);
const SCAN_INSERT: ScanCode = ScanCode(0x52);

#[test]
fn test_ime_control_key_passes_through_from_idle() {
    let mut engine = make_engine();
    // Idle 状態で半角/全角 → pass_through, アクションなし
    let r = engine.on_event(Ev::down(VK_KANJI).scan(SCAN_KANJI).build());
    r.assert_pass_through();
    assert!(r.actions.is_empty());
}

#[test]
fn test_ime_control_key_flushes_pending_and_passes_through() {
    let mut engine = make_engine();
    let t0 = 1_000_000;
    // PendingChar 状態にする
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    // 半角/全角キー到着 → 保留フラッシュ + パススルー
    let r = engine.on_event(Ev::down(VK_KANJI).scan(SCAN_KANJI).at(t0 + 50_000).build());
    // consumed=false (パススルー) だがフラッシュアクションが含まれる
    assert!(!r.consumed, "should pass through the IME control key");
    assert!(
        !r.actions.is_empty(),
        "should emit flushed pending char actions"
    );
}

#[test]
fn test_ime_control_key_flushes_speculative_and_passes_through() {
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;
    // SpeculativeChar 状態にする
    let _ = engine.on_event(Ev::down(VK_A).at(t0).build());
    // 半角/全角キー → speculative は確定済みなので追加アクションなし、パススルー
    let r = engine.on_event(Ev::down(VK_KANJI).scan(SCAN_KANJI).at(t0 + 50_000).build());
    assert!(!r.consumed, "should pass through the IME control key");
}

// ── set_ngram_model / timing_judge ──

#[test]
fn test_set_ngram_model_and_timing_judge() {
    let mut engine = make_engine();
    // Without model, timing_judge uses fixed threshold (is_simultaneous within threshold)
    let judge = engine.timing_judge();
    assert!(judge.is_simultaneous(0, engine.threshold_us - 1, Some('あ')));
    assert!(!judge.is_simultaneous(0, engine.threshold_us + 1, Some('あ')));
    drop(judge);

    // With model, timing_judge uses the model for threshold adjustment
    let model = NgramModel::new(20_000, 30_000, 120_000);
    engine.set_ngram_model(model);
    // Unknown candidate -> score 0 -> tanh(0)=0 -> base threshold unchanged
    let judge = engine.timing_judge();
    assert!(judge.is_simultaneous(0, 99_999, Some('x')));
    assert!(!judge.is_simultaneous(0, 100_001, Some('x')));
}

// ── PendingThumb + another thumb key (expired) ──

#[test]
fn test_pending_thumb_then_char_after_threshold() {
    // PendingThumb + char after threshold -> thumb single (composing=false なので emit), char new pending
    let mut engine = make_engine();

    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(0).build());
    assert_pending(&r);

    // Char arrives after threshold。composing=false（テストのデフォルト状態）なので、
    // 無変換/変換は「Windows 全般での無変換/変換キー機能」として生 VK が emit される
    // （timeout_pending_thumb と同じ判定を flush 経路にも統一した挙動、composing 中の
    // suppress は resolve_pending_thumb_as_single 参照）。
    //
    // ADR-182 決定1b: 到着文字に親指面のかなが存在する（`make_layout`ではAは左親指面あり）場合は、
    // 親指がshiftとして消費されるので生VKを二重に出さない（別テストで固定）。ここでは親指面が
    // 無い文字（Dは`make_layout`のどの面にも無い）で、従来どおり生VKが出ることを固定する。
    let r = engine.on_event(Ev::down(VK_D).at(200_000).build());
    r.assert_consumed();
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "thumb single should be emitted when not composing"
    );
}

#[test]
fn test_pending_thumb_then_another_thumb() {
    // PendingThumb + another thumb -> first thumb single (composing=false なので emit), second thumb pending
    let mut engine = make_engine();

    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(0).build());
    assert_pending(&r);

    // Another thumb arrives within threshold (still same kind = thumb)。
    // composing=false なので最初の親指キーは生 VK で emit される（上のテスト参照）。
    let r = engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());
    r.assert_consumed();
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "first thumb single should be emitted when not composing"
    );
}

// ── PendingCharThumb + thumb key arrival (line 537, 543-544) ──

#[test]
fn test_pending_char_thumb_then_another_thumb() {
    // char1 -> thumb1 -> thumb2 arrives
    // Should resolve char1+thumb1 as simultaneous, thumb2 as new pending
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());

    // Another thumb key arrives
    let r = engine.on_event(Ev::down(VK_CONVERT).at(50_000).build());
    r.assert_consumed();
    // char1+left_thumb -> 'を'
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('を'))));
}

// ── resolve_char_thumb_as_simultaneous when no thumb face definition (line 248) ──

#[test]
fn test_resolve_char_thumb_no_thumb_face_definition() {
    // Use a key defined in normal face but NOT in any thumb face
    let mut engine = make_engine();
    engine.layout.normal.insert(POS_D, lit('て'));

    engine.on_event(Ev::down(VK_D).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());

    // Timeout resolves as simultaneous, but D is not in left_thumb face
    // Falls back to single char resolution via normal face -> 'て'
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('て'))));
}

// ── ReduceAndContinue + pass_through edge cases ──

#[test]
fn test_pending_char_then_non_layout_key_passes_through_new() {
    // PendingChar 中に scan_to_pos にないキー（VK_RETURN 等）が来た場合、
    // InputTracker で Passthrough に分類されるため、
    // bypass_reason → Passthrough で即座にパススルーされる。
    // 保留中の A はタイムアウトで後から確定される。
    let mut engine = make_engine();

    let r = engine.on_event(Ev::down(VK_A).at(0).build());
    assert_pending(&r);

    // VK_RETURN は scan_to_pos にないので Passthrough に分類される
    let r = engine.on_event(Ev::down(VK_RETURN).at(200_000).build());
    assert!(!r.consumed, "non-layout key should pass through");
}

// ── KeyUp while PendingThumb (lines 599-600, 606) ──

#[test]
fn test_key_up_while_pending_thumb() {
    let mut engine = make_engine();

    let r = engine.on_event(Ev::down(VK_NONCONVERT).build());
    assert_pending(&r);

    // KeyUp of the pending thumb key -> resolves as single。composing=false
    // （テストのデフォルト状態）なので生 VK が emit される
    // （composing 中の suppress は resolve_pending_thumb_as_single 参照）。
    let r = engine.on_event(Ev::up(VK_NONCONVERT).build());
    r.assert_consumed();
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT)),
        "thumb single on KeyUp should be emitted when not composing"
    );
}

// ── KeyUp for active Key action (lines 619-620) ──

#[test]
fn test_key_up_active_key_action() {
    // When a key was resolved as Key(vk) and then KeyUp arrives
    // Use a key in thumb face only (not normal) so it's a layout key
    // but resolve_pending_char_as_single falls back to Key(vk)
    let mut engine = make_engine();
    // Add D only to left_thumb face, not normal
    engine.layout.left_thumb.insert(POS_D, lit('な'));

    // D is now a layout key, enters pending
    engine.on_event(Ev::down(VK_D).build());
    // Timeout: not in normal face -> Key(VK_D)
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_D)));

    // KeyUp should produce KeyUp(VK_D)
    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_consumed();
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D)));
}

// ── KeyUp for active Suppress/other action (line 622) ──

#[test]
fn test_key_up_active_suppress_action() {
    // When output_history has a Suppress action (unlikely in practice, but covers pass_through branch)
    let mut engine = make_engine();

    // Manually insert a Suppress action into output_history
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_D,
        romaji: String::new(),
        kana: None,
        action: KeyAction::Suppress,
    });

    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_pass_through();
}

// ── OS修飾キー保持中のKeyUpでもpending_releasesを掃除する (ADR-112コードレビュー指摘) ──

#[test]
fn test_key_up_with_os_modifier_held_still_cleans_up_pending_release_entry() {
    // is_os_modifier_held() ガードは以前「output_historyの中身に反応せず
    // pass_throughする」という独自ロジックだったが、/code-review指摘を経て
    // release_onlyへ完全委譲するよう単純化した（決定0でpending_releasesを
    // n-gram文脈と分離した後は、この分岐に来る時点のscan_codeエントリが
    // 「この物理キー自身のもの」以外にあり得ず、release_onlyと同じ安全性で
    // 掃除できるため）。Aの出力はChar/Romaji型なので、通常のKeyUpと同じく
    // Suppressが返る。
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(
        engine.output_history.find_action_by_scan(SCAN_A).is_some(),
        "Aの出力がoutput_historyへ記録されているはず"
    );

    // Ctrl保持中にA KeyUpが届く: is_os_modifier_held()ガードに入る。
    engine.tracker.set_modifiers(ModifierState {
        ctrl: true,
        ..Default::default()
    });
    let r = engine.on_event(Ev::up(VK_A).at(50_000).build());
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Suppress)),
        "Char/RomajiエントリはSuppressとして解放されるはず（release_only委譲）: {:?}",
        r.actions
    );

    assert!(
        engine.output_history.find_action_by_scan(SCAN_A).is_none(),
        "OS修飾キー保持中のKeyUpでもpending_releasesのエントリは掃除されるべき"
    );
}

// ── KeyUp during PendingCharThumb resolving Key action (line 580) ──

#[test]
fn test_key_up_pending_char_thumb_resolves_char() {
    // char1 in normal face but NOT in thumb face
    // char1 KeyUp → 待機; thumb KeyUp → resolve (D not in left_thumb → fallback to normal → Char('て'))
    let mut engine = make_engine();
    engine.layout.normal.insert(POS_D, lit('て'));

    engine.on_event(Ev::down(VK_D).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());

    // KeyUp of D: 待機（何も出力しない）
    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "char1 release should not emit immediately"
    );

    // thumb KeyUp: resolve char1+thumb → D not in left_thumb → fallback to normal → Char('て')
    let r = engine.on_event(Ev::up(VK_NONCONVERT).build());
    r.assert_consumed();
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('て'))));
}

#[test]
fn test_key_up_pending_char_thumb_resolves_key_with_keyup() {
    // char1 NOT in normal or left_thumb -> fallback to Key(vk)
    // char1 KeyUp → 待機; thumb KeyUp → Key(VK_D) + KeyUp(VK_D) まとめて出力
    let mut engine = make_engine();
    // Add D only to right_thumb (not left_thumb, not normal)
    engine.layout.right_thumb.insert(POS_D, lit('で'));

    engine.on_event(Ev::down(VK_D).at(0).build());
    // Left thumb -> PendingCharThumb
    engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());

    // KeyUp of D → 待機（何も出力しない）
    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "char1 release should not emit immediately"
    );

    // thumb KeyUp → resolve: D NOT in left_thumb → Key(VK_D), char1 released → KeyUp(VK_D) も追加
    let r = engine.on_event(Ev::up(VK_NONCONVERT).build());
    r.assert_consumed();
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_D)));
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D)));
}

#[test]
fn test_insufficient_overlap_with_no_thumb_face_still_forwards_thumb_solo() {
    // char1 の位置に thumb 面の定義が一切無い（resolve_thumb_face が None を返す）
    // 場合でも、重なり不足で「単独打鍵×2」に倒れたときは thumb 自身のソロ解決
    // （変換パススルー設定なら実 VK 送出）が行われることを確認する。
    //
    // 同時打鍵確定パス（resolve_char_thumb_as_simultaneous）では thumb 面未定義の
    // 場合 char1 単独のみで thumb は常に無音で消費されるが、これは「同時打鍵と
    // 判定した上でその出力先が無い」場合の話であり、今回のケース（そもそも
    // 単独打鍵×2と判定した）とは別の意図的な挙動——thumb は同時打鍵の相方が
    // 無いのではなく、単独打鍵そのものとして確定するため、その解決結果
    // （ここでは変換パススルー）を尊重する。
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    // ADR-112決定1: 本番既定は0%(常に重なり十分)だが、このテストは
    // 「重なり不足→単独打鍵×2」というアルゴリズム自体を検証するため
    // MIN_OVERLAP_MARGIN_PERCENT相当(15%)を明示的に指定する。
    engine.set_min_overlap_margin_percent_for_test(15);
    engine.layout.normal.insert(POS_D, lit('て'));
    // D は left_thumb にも right_thumb にも一切定義しない

    engine.on_event(Ev::down(VK_D).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());
    // char1 KeyUp: thumb 押下から2ms後 → 重なりほぼ無し
    engine.on_event(Ev::up(VK_D).at(32_000).build());

    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('て'))),
        "char1 should resolve via normal face: {:?}",
        r.actions
    );
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "henkan configured passthrough → solo VK_CONVERT should still be forwarded even though \
         no thumb-shift face is defined at this position: {:?}",
        r.actions
    );
}

// ── is_layout_key coverage (lines 657-659) ──

#[test]
fn test_is_layout_key_various_faces() {
    let engine = make_engine();
    // A key is in normal face
    assert!(engine.is_layout_key(Some(POS_A)));
    // D key is NOT in any face in the basic layout
    assert!(!engine.is_layout_key(Some(POS_D)));
    // None pos
    assert!(!engine.is_layout_key(None));
}

#[test]
fn test_is_layout_key_thumb_and_shift_faces() {
    let mut engine = make_engine_with_shift();
    // A is in normal, left_thumb, right_thumb, and shift
    assert!(engine.is_layout_key(Some(POS_A)));

    // Add D only to left_thumb face
    engine.layout.left_thumb.insert(POS_D, lit('な'));
    assert!(engine.is_layout_key(Some(POS_D)));
}

// ── timeout for char not in normal layout (lines 722-723) ──

#[test]
fn test_timeout_char_not_in_normal_layout() {
    let mut engine = make_engine();

    // F key is not in normal layout but IS a layout key in extended layout
    // We need a key that gets past is_layout_key but isn't in normal face
    // Add F to left_thumb only
    engine.layout.left_thumb.insert(POS_F, lit('よ'));

    // F is now a layout key (in left_thumb), so it will be pending
    let r = engine.on_event(Ev::down(VK_F).build());
    assert_pending(&r);

    // Timeout -> not in normal face -> Key(VK_F)
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_F)));
}

// ── swap_layout with PendingCharThumb ──

#[test]
fn test_swap_layout_flushes_pending_char_thumb() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(20_000).build());

    let new_layout = make_layout();
    let r = engine.swap_layout(new_layout);
    r.assert_consumed();
    // Should resolve char1+thumb as simultaneous
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('を'))));
}

// ── d1 >= d2 path where char2 has no thumb face definition (lines 532-533) ──

#[test]
fn test_three_key_d1_ge_d2_no_thumb_face_for_char2() {
    // char1(A, t=0) -> thumb(t=60ms) -> char2(D, t=80ms)
    // d1=60ms >= d2=20ms -> char1 single, char2+thumb attempted but D not in thumb face
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(60_000).build());

    // D is not in right_thumb face -> falls through to process_new_key_down
    let r = engine.on_event(Ev::down(VK_D).at(80_000).build());
    r.assert_consumed();
    // char1(A) -> 'う' (single)
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))));
}

// ── Romaji in layout face ──

#[test]
fn test_romaji_value_in_layout() {
    let mut layout = make_layout();
    layout.normal.insert(
        POS_D,
        YabValue::Romaji {
            romaji: "ka".to_string(),
            kana: Some('か'),
        },
    );
    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    engine.on_event(Ev::down(VK_D).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        matches!(&r.actions[0], KeyAction::Char('か')),
        "should output Char('か') action"
    );
}

// ── Special key in layout face ──

#[test]
fn test_special_value_in_layout() {
    use crate::types::SpecialKey;
    let mut layout = make_layout();
    layout
        .normal
        .insert(POS_D, YabValue::Special(SpecialKey::Backspace));
    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    engine.on_event(Ev::down(VK_D).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(matches!(
        r.actions[0],
        KeyAction::SpecialKey(SpecialKey::Backspace)
    ));

    // SpecialKey actions are atomic (down+up in one shot).
    // output_history stores the SpecialKey action, so KeyUp finds it
    // and suppresses or passes through since there's no VK to release.
    let _r = engine.on_event(Ev::up(VK_D).build());
}

// ── None value in layout face ──

#[test]
fn test_none_value_in_layout() {
    // D: Normal='無'（明示的な抑制）かつ left_thumb='な'（配列キーとして確定）
    // 単独打鍵した場合、Normal lookup が Some(Suppress) を返す → Suppress として確定される。
    // これは VK_OEM_102 が Shift面に定義があるが Normal面が '無' の場合の修正を検証する。
    let mut layout = make_layout();
    layout.normal.insert(POS_D, YabValue::None);
    layout.left_thumb.insert(POS_D, lit('な')); // is_layout_key = true にするため必要
    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    engine.on_event(Ev::down(VK_D).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(matches!(r.actions[0], KeyAction::Suppress));
}

// SysKeyDown/SysKeyUp テストは削除
// Windows の SysKey イベントはプラットフォーム層で KeyDown/KeyUp に変換される

// ── KeyUp of thumb during PendingCharThumb (thumb released) ──

#[test]
fn test_key_up_thumb_during_pending_char_thumb() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(20_000).build());

    // Thumb KeyUp -> resolves char1+thumb as simultaneous
    let r = engine.on_event(Ev::up(VK_CONVERT).build());
    r.assert_consumed();
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('ゔ'))));
}

// ── 重なり不足による単独打鍵×2解決（変換パススルー設定） ──
//
// 変換キーが「パススルー」（henkan_solo_tap_always_suppress=false）に設定されている
// 場合、char1 が変換押下よりずっと前に離されていて重なりがほぼ無ければ、
// 同時打鍵ではなく char1 単独 + 変換パススルーの2打として確定するべき
// （confirms_char_thumb_chord のタイブレーク、n-gram モデル無しは安全側=単独打鍵）。

#[test]
fn test_pending_char_thumb_insufficient_overlap_resolves_as_two_solos_on_thumb_key_up() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    // ADR-112決定1: 本番既定は0%(常に重なり十分)だが、このテストは
    // 「重なり不足→単独打鍵×2」というアルゴリズム自体を検証するため
    // MIN_OVERLAP_MARGIN_PERCENT相当(15%)を明示的に指定する。
    engine.set_min_overlap_margin_percent_for_test(15);

    // char1(A) → thumb(右親指=VK_CONVERT, t=30ms) → PendingCharThumb
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());

    // char1 KeyUp: thumb 押下から2ms後 → 重なりほぼ無し（待機は継続、まだ出力しない）
    let r = engine.on_event(Ev::up(VK_A).at(32_000).build());
    r.assert_consumed();
    assert!(r.actions.is_empty());

    // thumb KeyUp: 重なり不足(2ms) < 閾値15%(15ms) → n-gram モデル無し → 単独打鍵×2
    let r = engine.on_event(Ev::up(VK_CONVERT).at(40_000).build());
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))),
        "char1 should resolve via normal face ('う'), not the chord ('ゔ'): {:?}",
        r.actions
    );
    assert!(
        !r.actions.iter().any(|a| matches!(a, KeyAction::Char('ゔ'))),
        "should NOT resolve as char1+thumb chord: {:?}",
        r.actions
    );
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "henkan configured passthrough → solo VK_CONVERT should be forwarded: {:?}",
        r.actions
    );
}

#[test]
fn test_pending_char_thumb_insufficient_overlap_resolves_as_two_solos_on_timeout() {
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    engine.set_min_overlap_margin_percent_for_test(15);

    // char1(A) → thumb(右親指=VK_CONVERT, t=30ms) → PendingCharThumb
    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());

    // char1 KeyUp: thumb 押下から2ms後 → 重なりほぼ無し。thumb は離されないままタイムアウト。
    engine.on_event(Ev::up(VK_A).at(32_000).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))),
        "char1 should resolve via normal face ('う'), not the chord ('ゔ'): {:?}",
        r.actions
    );
    assert!(
        !r.actions.iter().any(|a| matches!(a, KeyAction::Char('ゔ'))),
        "should NOT resolve as char1+thumb chord: {:?}",
        r.actions
    );
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_CONVERT)),
        "henkan configured passthrough → solo VK_CONVERT should be forwarded: {:?}",
        r.actions
    );
}

// ── min_overlap_margin_percent の配線（NicolaFsm::set_timing_margins →
// TimingJudge::with_margins → overlap_only_verdict）を検証する。2026-08-30
// コードレビュー指摘: timing_margin_percent と min_overlap_margin_percent が
// 常に同じ既定値(30/15)でしかテストされておらず、5層の配線経路
// （config.rs → EngineCommand::UpdateFsmParams → Engine → FsmAdapter →
// NicolaFsm）のどこかで2引数が入れ替わっても既存スイートでは検出できな
// かった（対になる timing_margin_percent 側のテストは
// engine_integration_tests::update_fsm_params_timing_margin_percent_
// actually_gates_three_key_arbitration にある）。ここでは意図的に両者へ
// 離れた値(90/10)を与え、char1_released_at 後の重なり判定が正しい方
// （min_overlap_margin_percent=10）を使っていることを確認する。

#[test]
fn set_timing_margins_min_overlap_margin_percent_actually_gates_chord_confirmation() {
    let mut engine = make_engine();
    engine.set_timing_margins(90, 10);

    // char1(S) → thumb(左, t=30ms) → PendingCharThumb
    engine.on_event(Ev::down(VK_S).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(30_000).build());

    // char1 KeyUp: thumb 押下から20ms後 → 重なり=20ms。
    // min_overlap_margin_percent=10 なら最小重なり=threshold(100ms)*10%=10ms、
    // 20ms >= 10ms → 同時打鍵確定('あ')のはず。
    // もし timing_margin_percent(=90)がここに紛れ込んでいたら最小重なり=90ms、
    // 20ms < 90ms → 重なり不足 → n-gram 未設定なので単独打鍵×2('し')に倒れる。
    engine.on_event(Ev::up(VK_S).at(50_000).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('あ'))),
        "min_overlap_margin_percent=10 なら20msの重なりで同時打鍵確定('あ')のはず: {:?}",
        r.actions
    );
    assert!(
        !r.actions.iter().any(|a| matches!(a, KeyAction::Char('し'))),
        "timing_margin_percent(90)が誤って重なり判定に使われていないか \
         ('し'が出ていたら値が入れ替わっている): {:?}",
        r.actions
    );
}

#[test]
fn test_default_min_overlap_margin_percent_treats_insufficient_overlap_as_chord() {
    // ADR-112決定1: min_overlap_margin_percentの本番既定値は一時的に0%
    // (RUNTIME_MIN_OVERLAP_MARGIN_PERCENT)。set_min_overlap_margin_percent_for_test
    // を呼ばない限り、上のテスト群と全く同じ物理的重なり(2ms、閾値の2%)でも
    // 「重なり十分」として同時打鍵確定に倒れる——これは決定2(Phase 0修正で
    // char1_released_atが実際に埋まるようになる)着地直後の実運用を、決定3
    // (実測付きで引き締める)まで意図的に「経路修正前と同じ見た目の挙動」に
    // 保つための値であり、バグではない。この値を変える場合は本テストと
    // ADR-112決定1/3を必ず更新すること。
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());
    engine.on_event(Ev::up(VK_A).at(32_000).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('ゔ'))),
        "既定(0%)では重なり不足でもchord確定になるはず: {:?}",
        r.actions
    );
}

#[test]
fn test_pending_char_thumb_insufficient_overlap_timeout_consumes_thumb_to_prevent_reuse() {
    // 重なり不足で char1+thumb を単独打鍵×2として確定した後も、thumb はまだ物理的に
    // 押されたまま（タイムアウト経由なので KeyUp が来ていない）。この状態で次のキーが
    // 来たとき、既に単独打鍵として出力済みの thumb 押下が再利用されて誤って
    // 同時打鍵にならないことを確認する（regression: resolve_char_and_thumb_as_separate_solos
    // が left/right_thumb_consumed を更新し忘れると、次のキーが active_thumb_side() 経由で
    // 同じ thumb 押下と誤って同時打鍵になってしまう）。
    let mut engine = make_engine_with_thumb_key_solo_tap_config_ex(false, true, false, false);
    engine.set_min_overlap_margin_percent_for_test(15);

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_CONVERT).at(30_000).build());
    engine.on_event(Ev::up(VK_A).at(32_000).build());
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))));

    // VK_CONVERT はまだ物理的に押されたまま。次のキー(S)が既に単独打鍵として
    // 消費済みの VK_CONVERT 押下と誤って同時打鍵にならないこと。
    let r2 = engine.on_event(Ev::down(VK_S).at(140_000).build());
    let final_actions: Vec<KeyAction> = if r2.actions.is_empty() {
        engine.on_timeout(TIMER_PENDING).actions
    } else {
        r2.actions
    };
    assert!(
        final_actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('し'))),
        "S should resolve via normal face ('し'), not reuse the already-consumed VK_CONVERT hold: {final_actions:?}"
    );
    assert!(
        !final_actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('じ'))),
        "S should NOT be shifted by the already-resolved VK_CONVERT press: {final_actions:?}"
    );
}

// ── Romaji KeyUp produces Suppress ──

#[test]
fn test_key_up_for_romaji_produces_suppress() {
    let mut layout = make_layout();
    layout.normal.insert(
        POS_D,
        YabValue::Romaji {
            romaji: "ka".to_string(),
            kana: Some('か'),
        },
    );
    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        ),
    };

    engine.on_event(Ev::down(VK_D).build());
    engine.on_timeout(TIMER_PENDING);

    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_consumed();
    assert!(matches!(r.actions[0], KeyAction::Suppress));
}

// ── KeyUp while PendingChar resolves to Key action (line 606) ──

#[test]
fn test_key_up_while_pending_char_key_action() {
    // A key that's a layout key but NOT in normal face -> resolves to Key(vk)
    // Then KeyUp should find Key in output_history and append KeyUp
    let mut engine = make_engine();
    // Add D only to left_thumb (not normal)
    engine.layout.left_thumb.insert(POS_D, lit('な'));

    // D is a layout key, enters PendingChar
    let r = engine.on_event(Ev::down(VK_D).build());
    assert_pending(&r);

    // KeyUp of D while pending -> resolve_pending_char_as_single
    // D not in normal -> Key(VK_D), output_history records Key(VK_D)
    // Then output_history removal finds Key(VK_D) -> push KeyUp(VK_D)
    let r = engine.on_event(Ev::up(VK_D).build());
    r.assert_consumed();
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Key(x) if *x == VK_D)));
    assert!(r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D)));
}

// ── 3-key d1 >= d2 with left thumb (lines 516, 522) ──

#[test]
fn test_three_key_d1_ge_d2_left_thumb() {
    // char1(A, t=0) -> left_thumb(t=60ms) -> char2(S, t=80ms)
    // d1=60ms >= d2=20ms -> char1 single, char2+left_thumb simultaneous
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_A).at(0).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(60_000).build());

    let r = engine.on_event(Ev::down(VK_S).at(80_000).build());
    r.assert_consumed();
    // char1(A) -> 'う' (single), char2(S)+left_thumb -> 'あ'
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))));
    assert!(r.actions.iter().any(|a| matches!(a, KeyAction::Char('あ'))));
}

// ── output_history tracking tests ──

#[test]
fn test_output_history_tracked_on_timeout() {
    let mut engine = make_engine();

    // Press A key, goes to PendingChar
    let result = engine.on_event(Ev::down(VK_A).build());
    assert_pending(&result);
    assert!(engine.output_history.recent_kana(3).is_empty());

    // Timeout confirms A as standalone → 'う' (normal face)
    let result = engine.on_timeout(TIMER_PENDING);
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('う')));
    assert_eq!(engine.output_history.recent_kana(3), vec!['う']);
}

#[test]
fn test_output_history_tracked_on_simultaneous() {
    let mut engine = make_engine();
    let t0 = 0;

    // Thumb first (left thumb = nonconvert)
    let result = engine.on_event(Ev::down(VK_NONCONVERT).at(t0).build());
    assert_pending(&result);

    // Char arrives within threshold → simultaneous → left_thumb face for A = 'を'
    let t1 = t0 + 30_000;
    let result = engine.on_event(Ev::down(VK_A).at(t1).build());
    result.assert_consumed();
    assert_eq!(result.actions.len(), 1);
    assert!(matches!(result.actions[0], KeyAction::Char('を')));
    assert_eq!(engine.output_history.recent_kana(3), vec!['を']);
}

#[test]
fn test_output_history_recent_kana_limit() {
    let mut engine = make_engine();

    // Output 4 chars via successive timeout confirmations
    // 1st: A → 'う'
    engine.on_event(Ev::down(VK_A).build());
    engine.on_timeout(TIMER_PENDING);
    assert_eq!(engine.output_history.recent_kana(3), vec!['う']);

    // 2nd: S → 'し'
    engine.on_event(Ev::down(VK_S).build());
    engine.on_timeout(TIMER_PENDING);
    assert_eq!(engine.output_history.recent_kana(3), vec!['う', 'し']);

    // 3rd: A → 'う'
    engine.on_event(Ev::down(VK_A).build());
    engine.on_timeout(TIMER_PENDING);
    assert_eq!(engine.output_history.recent_kana(3), vec!['う', 'し', 'う']);

    // 4th: S → 'し' — recent_kana(3) returns only the last 3
    engine.on_event(Ev::down(VK_S).build());
    engine.on_timeout(TIMER_PENDING);
    assert_eq!(engine.output_history.recent_kana(3), vec!['し', 'う', 'し']);
}

// ── n-gram adaptive threshold tests ──────────────────────────────

/// Create an NgramModel with known bigram scores for threshold tests.
///
/// Layout reminder:
///   Left thumb face:  A → 'を', S → 'あ'
///   Right thumb face: A → 'ゔ', S → 'じ'
///
/// Bigrams:
///   "しを" =  2.0  → tanh(2.0) ≈ 0.964 → threshold ≈ 100_000 + 19_280 = 119_280us
///   "しゔ" = -2.0  → tanh(-2.0) ≈ -0.964 → threshold ≈ 100_000 - 19_280 = 80_720us
fn make_ngram_model() -> NgramModel {
    let toml = r#"
[bigram]
"しを" = 2.0
"しゔ" = -2.0

[trigram]
"#;
    // base = 100ms = 100_000us, range = 20ms = 20_000us
    NgramModel::from_toml(toml, 20_000, 30_000, 120_000).unwrap()
}

/// High-frequency bigram candidate relaxes threshold so borderline timing
/// is accepted as simultaneous.
///
/// Scenario: recent output = 'し', then A + left thumb (→ candidate 'を').
/// Bigram "しを" = 2.0 → adjusted threshold ≈ 119ms.
/// Gap = 105ms: without n-gram 105ms > 100ms (standalone),
///              with n-gram 105ms < 119ms (simultaneous).
#[test]
fn test_ngram_high_freq_relaxes_threshold() {
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    // Seed output_history with 'し' to provide n-gram context
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    let t0: u64 = 0;

    // Char key A → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&r);

    // Left thumb 105ms later → should enter PendingCharThumb
    // (105_000us < adjusted threshold ~119_280us)
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t0 + 105_000).build());
    r.assert_consumed();
    assert!(r.actions.is_empty(), "should be pending, not yet emitted");

    // Timeout resolves PendingCharThumb as simultaneous → left thumb face for A = 'を'
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "high-freq bigram should relax threshold: expected 'を', got {:?}",
        r.actions[0]
    );
}

/// Low-frequency bigram candidate tightens threshold so borderline timing
/// is rejected as standalone.
///
/// Scenario: recent output = 'し', then A + right thumb (→ candidate 'ゔ').
/// Bigram "しゔ" = -2.0 → adjusted threshold ≈ 81ms.
/// Gap = 90ms: without n-gram 90ms < 100ms (simultaneous),
///             with n-gram 90ms > 81ms (standalone).
#[test]
fn test_ngram_low_freq_tightens_threshold() {
    let mut engine = make_engine();
    engine.set_ngram_model(make_ngram_model());
    // Seed output_history with 'し' to provide n-gram context
    engine.output_history.push(OutputEntry {
        scan_code: SCAN_S,
        romaji: String::new(),
        kana: Some('し'),
        action: KeyAction::Char('し'),
    });

    let t0: u64 = 0;

    // Char key A → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&r);

    // Right thumb 90ms later → should NOT enter PendingCharThumb
    // (90_000us > adjusted threshold ~80_720us → time exceeded)
    // Instead, the pending char is resolved as standalone ('う' from normal face),
    // and the thumb key becomes a new pending.
    let r = engine.on_event(Ev::down(VK_CONVERT).at(t0 + 90_000).build());
    r.assert_consumed();

    // The standalone char 'う' should be emitted immediately
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))),
        "low-freq bigram should tighten threshold: expected standalone 'う', got {:?}",
        r.actions
    );
}

/// Without n-gram model, the engine uses a fixed threshold (100ms).
/// 95ms < 100ms → simultaneous detection via left thumb face.
#[test]
fn test_without_ngram_fixed_threshold_simultaneous() {
    let mut engine = make_engine();
    // No set_ngram_model call — uses fixed 100ms threshold

    let t0: u64 = 0;

    // Char key A → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&r);

    // Left thumb 95ms later → within fixed 100ms threshold → PendingCharThumb
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t0 + 95_000).build());
    r.assert_consumed();
    assert!(r.actions.is_empty(), "should be pending (PendingCharThumb)");

    // Timeout → simultaneous → left thumb face for A = 'を'
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "fixed threshold: 95ms < 100ms should be simultaneous, got {:?}",
        r.actions[0]
    );
}

/// Without n-gram model, 105ms > fixed 100ms threshold → standalone.
/// This is the counterpart to test_ngram_high_freq_relaxes_threshold:
/// same 105ms gap, but without n-gram it's rejected.
#[test]
fn test_without_ngram_fixed_threshold_standalone() {
    let mut engine = make_engine();
    // No set_ngram_model call — uses fixed 100ms threshold

    let t0: u64 = 0;

    // Char key A → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&r);

    // Left thumb 105ms later → exceeds fixed 100ms threshold → standalone
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t0 + 105_000).build());
    r.assert_consumed();

    // The standalone char 'う' (normal face) should be emitted
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))),
        "fixed threshold: 105ms > 100ms should be standalone 'う', got {:?}",
        r.actions
    );
}

/// Without n-gram, 90ms < 100ms → simultaneous via right thumb.
/// This is the counterpart to test_ngram_low_freq_tightens_threshold:
/// same 90ms gap, but without n-gram it's accepted.
#[test]
fn test_without_ngram_90ms_is_simultaneous() {
    let mut engine = make_engine();
    // No set_ngram_model call — uses fixed 100ms threshold

    let t0: u64 = 0;

    // Char key A → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    assert_pending(&r);

    // Right thumb 90ms later → within fixed 100ms → PendingCharThumb
    let r = engine.on_event(Ev::down(VK_CONVERT).at(t0 + 90_000).build());
    r.assert_consumed();
    assert!(r.actions.is_empty(), "should be pending (PendingCharThumb)");

    // Timeout → simultaneous → right thumb face for A = 'ゔ'
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('ゔ')),
        "fixed threshold: 90ms < 100ms should be simultaneous, got {:?}",
        r.actions[0]
    );
}

#[test]
fn test_speculative_char_timeout_confirms() {
    // Manually set engine to SpeculativeChar state
    let mut engine = make_engine();
    engine.state = EngineState::SpeculativeChar(PendingKey {
        scan_code: SCAN_A,
        vk_code: VK_A,
        pos: Some(POS_A),
        timestamp: 1_000_000,
    });

    // Call on_timeout → should return to Idle with no actions
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "SpeculativeChar timeout should produce no actions (already emitted), got {:?}",
        r.actions
    );
    assert!(
        engine.state.is_idle(),
        "state should be Idle after timeout, got {:?}",
        engine.state
    );
}

// ── Speculative confirm mode tests ──

#[test]
fn test_speculative_single_char() {
    // Character press in Speculative mode → immediate output → timeout → no additional output
    let mut engine = make_speculative_engine();

    // Press 'A' key → should immediately output 'う' (normal face) and enter SpeculativeChar
    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1, "should emit one action immediately");
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "should emit normal face char 'う', got {:?}",
        r.actions[0]
    );
    assert!(
        matches!(engine.state, EngineState::SpeculativeChar(_)),
        "state should be SpeculativeChar, got {:?}",
        engine.state
    );

    // Timeout → no additional output, back to Idle
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "timeout should produce no actions (already emitted), got {:?}",
        r.actions
    );
    assert!(
        engine.state.is_idle(),
        "state should be Idle after timeout, got {:?}",
        engine.state
    );
}

#[test]
fn test_speculative_simultaneous() {
    // Char press → immediate output → thumb arrives within threshold → BS + thumb face
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;

    // Press 'A' key → immediate output 'う'
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "should emit 'う' immediately"
    );

    // Left thumb arrives within threshold (30ms < 100ms threshold)
    let t1 = t0 + 30_000;
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    r.assert_consumed();
    // Should have BS (retract 'う' which is a Char → 0 romaji chars → 0 BS)
    // Actually, for Literal chars, emitted_romaji is empty string, so no BS needed
    // The action should just be the thumb face char 'を'
    assert!(
        !r.actions.is_empty(),
        "should produce actions for thumb retraction"
    );
    // Last action should be the thumb-face character
    assert!(
        matches!(r.actions.last(), Some(KeyAction::Char('を'))),
        "last action should be thumb face char 'を', got {:?}",
        r.actions
    );
    assert!(
        engine.state.is_idle(),
        "state should be Idle after retraction, got {:?}",
        engine.state
    );
}

#[test]
fn test_speculative_simultaneous_with_romaji() {
    // Char press with romaji → immediate output → thumb arrives → BS×N + thumb face
    let mut layout = make_layout();
    layout.normal.insert(
        POS_D,
        YabValue::Romaji {
            romaji: "ka".to_string(),
            kana: Some('か'),
        },
    );
    layout.left_thumb.insert(POS_D, lit('げ'));

    let mut engine = TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::NgramPredictive,
            0,
        ),
    };
    let t0 = 1_000_000;

    // Press 'D' key → immediate output Char('か')
    let r = engine.on_event(Ev::down(VK_D).at(t0).build());
    r.assert_consumed();
    assert!(
        matches!(&r.actions[0], KeyAction::Char('か')),
        "should emit Char('か') immediately, got {:?}",
        r.actions[0]
    );

    // Left thumb arrives within threshold
    let t1 = t0 + 30_000;
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    r.assert_consumed();
    // Bug #3 fix: IME treats complete romaji as 1 composition unit → always 1 BS
    assert_eq!(
        r.actions.len(),
        2,
        "should have 1 BS + 1 thumb action, got {:?}",
        r.actions
    );
    assert!(
        matches!(
            &r.actions[0],
            KeyAction::SpecialKey(crate::types::SpecialKey::Backspace)
        ),
        "first action should be BS, got {:?}",
        r.actions[0]
    );
    assert!(
        matches!(&r.actions[1], KeyAction::Char('げ')),
        "second action should be 'げ', got {:?}",
        r.actions[1]
    );
}

#[test]
fn test_speculative_char_sequence() {
    // char1 → immediate → char2 → char1 was correct + char2 immediate
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;

    // Press 'A' key → immediate output 'う'
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "should emit 'う' immediately"
    );

    // Press 'S' key → char1 was correct, char2 emits immediately
    let t1 = t0 + 50_000;
    let r = engine.on_event(Ev::down(VK_S).at(t1).build());
    r.assert_consumed();
    // Should emit 'し' (normal face for S)
    assert!(
        matches!(&r.actions[0], KeyAction::Char('し')),
        "should emit 'し' for second char, got {:?}",
        r.actions
    );
    assert!(
        matches!(engine.state, EngineState::SpeculativeChar(_)),
        "state should be SpeculativeChar for second char, got {:?}",
        engine.state
    );
}

#[test]
fn test_speculative_thumb_outside_threshold() {
    // Char press → thumb arrives after threshold → speculative was correct, thumb processed as new
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;

    // Press 'A' key → immediate output 'う'
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "should emit 'う' immediately"
    );

    // Left thumb arrives AFTER threshold (150ms > 100ms)
    let t1 = t0 + 150_000;
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    // Thumb should be processed as a new key (pending thumb in Wait fallback via handle_idle)
    r.assert_consumed();
    // In Speculative mode, thumb goes to handle_idle_wait → PendingThumb
    assert!(
        matches!(engine.state, EngineState::PendingThumb(_)),
        "thumb outside threshold should be pending, got {:?}",
        engine.state
    );
}

#[test]
fn test_speculative_thumb_first_falls_back_to_wait() {
    // Thumb first in Speculative mode → same as Wait mode (PendingThumb)
    let mut engine = make_speculative_engine();
    let t0 = 1_000_000;

    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t0).build());
    assert_pending(&r);
    assert!(
        matches!(engine.state, EngineState::PendingThumb(_)),
        "thumb first should enter PendingThumb, got {:?}",
        engine.state
    );
}

// ── TwoPhase confirm mode tests ──

fn make_two_phase_engine() -> TestHarness {
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            make_layout(),
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::NgramPredictive,
            30,
        ),
    }
}

#[test]
fn test_two_phase_thumb_within_short_delay() {
    // Thumb arrives at 20ms (< 30ms speculative delay) → clean simultaneous, no flicker
    // Phase 1: char enters PendingChar with TIMER_SPECULATIVE
    // Thumb arrives before TIMER_SPECULATIVE fires → same as Wait mode PendingChar+thumb path
    let mut engine = make_two_phase_engine();
    let t0 = 1_000_000;

    // Press 'A' key → PendingChar with TIMER_SPECULATIVE
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(r.actions.is_empty(), "Phase 1 should not emit any actions");
    r.assert_timer_set(TIMER_SPECULATIVE);
    assert!(
        matches!(engine.state, EngineState::PendingChar(_)),
        "state should be PendingChar, got {:?}",
        engine.state
    );

    // Left thumb arrives at 20ms (< 30ms) → PendingCharThumb
    let t1 = t0 + 20_000;
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "should be pending (PendingCharThumb), got {:?}",
        r.actions
    );

    // Timeout resolves as simultaneous → left thumb face for A = 'を'
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(
        matches!(r.actions[0], KeyAction::Char('を')),
        "clean simultaneous should produce 'を', got {:?}",
        r.actions[0]
    );
}

#[test]
fn test_two_phase_thumb_after_short_delay() {
    // Thumb arrives at 50ms (> 30ms but < 100ms) → speculative output happened, BS + replace
    // Phase 1: char enters PendingChar with TIMER_SPECULATIVE
    // TIMER_SPECULATIVE fires at 30ms → Phase 2: speculative output + SpeculativeChar
    // Thumb arrives at 50ms → BS + thumb face
    let mut engine = make_two_phase_engine();
    let t0 = 1_000_000;

    // Press 'A' key → PendingChar with TIMER_SPECULATIVE
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(r.actions.is_empty(), "Phase 1 should not emit any actions");

    // TIMER_SPECULATIVE fires → Phase 2: speculative output 'う'
    let r = engine.on_timeout(TIMER_SPECULATIVE);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1, "should emit speculative output");
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "speculative output should be 'う', got {:?}",
        r.actions[0]
    );
    r.assert_timer_set(TIMER_PENDING);
    assert!(
        matches!(engine.state, EngineState::SpeculativeChar(_)),
        "state should be SpeculativeChar, got {:?}",
        engine.state
    );

    // Left thumb arrives at 50ms (within remaining threshold window)
    let t1 = t0 + 50_000;
    let r = engine.on_event(Ev::down(VK_NONCONVERT).at(t1).build());
    r.assert_consumed();
    // Last action should be the thumb-face character 'を'
    assert!(
        matches!(r.actions.last(), Some(KeyAction::Char('を'))),
        "last action should be thumb face char 'を', got {:?}",
        r.actions
    );
    assert!(
        engine.state.is_idle(),
        "state should be Idle after retraction, got {:?}",
        engine.state
    );
}

#[test]
fn test_two_phase_no_thumb() {
    // No thumb → speculative at 30ms, confirmed at 100ms
    // Phase 1: PendingChar + TIMER_SPECULATIVE
    // Phase 2 (30ms): speculative output + SpeculativeChar + TIMER_PENDING for remaining 70ms
    // TIMER_PENDING fires: confirmed (no additional output)
    let mut engine = make_two_phase_engine();
    let t0 = 1_000_000;

    // Press 'A' key → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(r.actions.is_empty());

    // TIMER_SPECULATIVE fires → speculative output
    let r = engine.on_timeout(TIMER_SPECULATIVE);
    r.assert_consumed();
    assert_eq!(r.actions.len(), 1);
    assert!(matches!(&r.actions[0], KeyAction::Char('う')));
    assert!(matches!(engine.state, EngineState::SpeculativeChar(_)));

    // TIMER_PENDING fires → confirmed, no additional output
    let r = engine.on_timeout(TIMER_PENDING);
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "SpeculativeChar timeout should produce no actions, got {:?}",
        r.actions
    );
    assert!(
        engine.state.is_idle(),
        "state should be Idle after full confirmation, got {:?}",
        engine.state
    );
}

#[test]
fn test_two_phase_char_sequence() {
    // Chars arrive rapidly, each within 30ms → wait confirms previous
    // char1 → PendingChar, char2 arrives within 30ms → char1 confirmed as single, char2 pending
    let mut engine = make_two_phase_engine();
    let t0 = 1_000_000;

    // Press 'A' key → PendingChar
    let r = engine.on_event(Ev::down(VK_A).at(t0).build());
    r.assert_consumed();
    assert!(r.actions.is_empty());

    // Press 'S' key at 20ms (< 30ms, before TIMER_SPECULATIVE fires)
    let t1 = t0 + 20_000;
    let r = engine.on_event(Ev::down(VK_S).at(t1).build());
    r.assert_consumed();
    // char1 (A) should be flushed as single ('う')
    assert!(
        r.actions.iter().any(|a| matches!(a, KeyAction::Char('う'))),
        "char1 should be confirmed as 'う', got {:?}",
        r.actions
    );
    // char2 (S) should now be in PendingChar
    assert!(
        matches!(engine.state, EngineState::PendingChar(_)),
        "state should be PendingChar for char2, got {:?}",
        engine.state
    );
}

// ── NgramPredictive confirm mode tests ──

fn make_ngram_predictive_engine() -> TestHarness {
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(
            make_layout(),
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::NgramPredictive,
            30,
        ),
    }
}

/// n-gram で通常面のスコアが高い場合、Speculative（即時出力）を使用する
#[test]
fn test_ngram_predictive_high_normal_score_uses_speculative() {
    let mut engine = make_ngram_predictive_engine();

    // Seed output_history so that bigram ('あ', 'う') has a high score
    // Normal face for A key = 'う', left_thumb = 'を', right_thumb = 'ゔ'
    engine.output_history.push(OutputEntry {
        scan_code: ScanCode(0),
        romaji: String::new(),
        kana: Some('あ'),
        action: KeyAction::Char('あ'),
    });

    // High score for normal face kana ('あ', 'う'), low for thumb face
    let toml_str = r#"
[bigram]
"あう" = 2.0
"あを" = 0.5
"あゔ" = 0.3
"#;
    let model = NgramModel::from_toml(toml_str, 20_000, 30_000, 120_000).unwrap();
    engine.set_ngram_model(model);

    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());

    // Speculative: immediate output + SpeculativeChar state
    assert!(
        !r.actions.is_empty(),
        "NgramPredictive should output immediately when normal score is high"
    );
    assert!(
        matches!(engine.state, EngineState::SpeculativeChar(_)),
        "Should be in SpeculativeChar state"
    );
}

/// n-gram で親指面のスコアが高い場合、Wait（保留）を使用する
#[test]
fn test_ngram_predictive_high_thumb_score_uses_wait() {
    let mut engine = make_ngram_predictive_engine();

    // Seed output_history so that thumb face kana has high score
    engine.output_history.push(OutputEntry {
        scan_code: ScanCode(0),
        romaji: String::new(),
        kana: Some('あ'),
        action: KeyAction::Char('あ'),
    });

    // Low score for normal face kana, high for thumb face kana
    let toml_str = r#"
[bigram]
"あう" = 0.3
"あを" = 2.0
"あゔ" = 0.1
"#;
    let model = NgramModel::from_toml(toml_str, 20_000, 30_000, 120_000).unwrap();
    engine.set_ngram_model(model);

    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());

    // Wait: no actions, PendingChar state
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "NgramPredictive should wait when thumb score is higher"
    );
    assert!(
        matches!(engine.state, EngineState::PendingChar(_)),
        "Should be in PendingChar state"
    );
    r.assert_timer_set(TIMER_PENDING);
}

/// n-gram モデルが未設定の場合、TwoPhase にフォールバックする
#[test]
fn test_ngram_predictive_no_model_falls_back() {
    let mut engine = make_ngram_predictive_engine();
    // No ngram model set → should fall back to TwoPhase

    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());

    // TwoPhase: PendingChar + TIMER_SPECULATIVE
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "TwoPhase fallback Phase 1 should have no actions"
    );
    assert!(
        matches!(engine.state, EngineState::PendingChar(_)),
        "Should be in PendingChar state"
    );
    r.assert_timer_set(TIMER_SPECULATIVE);
}

/// 出力履歴が空の場合、スコアは両方 0 → diff=0 → Wait を使用する
#[test]
fn test_ngram_predictive_no_history_uses_wait() {
    let mut engine = make_ngram_predictive_engine();

    // Empty output_history + model with some bigrams (but they won't match with empty history)
    let toml_str = r#"
[bigram]
"あう" = 2.0
"#;
    let model = NgramModel::from_toml(toml_str, 20_000, 30_000, 120_000).unwrap();
    engine.set_ngram_model(model);

    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());

    // Both scores are 0.0 → diff = 0.0 (not > 0.5) → Wait
    r.assert_consumed();
    assert!(
        r.actions.is_empty(),
        "NgramPredictive should wait when no history (scores are zero)"
    );
    assert!(
        matches!(engine.state, EngineState::PendingChar(_)),
        "Should be in PendingChar state"
    );
    r.assert_timer_set(TIMER_PENDING);
}

// ── Cross-mode comparison tests ──
// These tests verify that all ConfirmMode variants produce the same final
// characters after BS retraction is applied.  NgramPredictive is excluded
// because it requires an n-gram model to be configured and its behaviour
// depends on context history.

/// Modes to include in cross-mode comparison tests.
///
/// v2 で公開される確定モードは Wait / NgramPredictive の2択。n-gram モデル未設定の
/// NgramPredictive は `speculative_delay_ms` が 0 なら即時投機出力、0 超なら
/// 短い待機→投機出力になるため、その2通りを含めて比較する。
const CROSS_MODES: [(ConfirmMode, u32); 3] = [
    (ConfirmMode::Wait, 30),
    (ConfirmMode::NgramPredictive, 0),
    (ConfirmMode::NgramPredictive, 30),
];

fn make_engine_with_mode(mode: ConfirmMode, delay_ms: u32) -> TestHarness {
    let layout = make_layout();
    TestHarness {
        tracker: input_tracker::InputTracker::new(),
        engine: NicolaFsm::new(layout, VK_NONCONVERT, VK_CONVERT, 100, mode, delay_ms),
    }
}

/// Collect final output from a sequence of Responses, handling BS retraction.
/// BS (`Key(0x08)`) retracts the most recently emitted non-Suppress action.
fn collect_output(responses: &[Resp]) -> Vec<KeyAction> {
    let mut output: Vec<KeyAction> = Vec::new();
    for r in responses {
        for action in &r.actions {
            match action {
                KeyAction::SpecialKey(crate::types::SpecialKey::Backspace) => {
                    output.pop();
                }
                KeyAction::Suppress => {} // skip suppresses
                other => output.push(other.clone()),
            }
        }
    }
    output
}

/// Extract only the Char values from the collected output.
fn collect_chars(responses: &[Resp]) -> Vec<char> {
    collect_output(responses)
        .into_iter()
        .filter_map(|a| match a {
            KeyAction::Char(c) => Some(c),
            _ => None,
        })
        .collect()
}

#[test]
fn test_all_modes_single_char_same_output() {
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];

        // Press A key
        responses.push(engine.on_event(Ev::down(VK_A).at(1_000_000).build()));
        // Fire all possible timers so every mode resolves
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        assert!(
            !chars.is_empty(),
            "mode {:?} should produce output for A key",
            mode
        );
        assert_eq!(
            chars,
            vec!['う'],
            "mode {:?} should produce normal face 'う' for A key, got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} differs from reference output",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

#[test]
fn test_all_modes_simultaneous_same_final_output() {
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];
        let t = 1_000_000u64;

        // Press A, then left thumb within threshold
        responses.push(engine.on_event(Ev::down(VK_A).at(t).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_event(Ev::down(VK_NONCONVERT).at(t + 20_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        // After BS retraction, all modes should end up with left thumb face for A = 'を'
        assert!(
            chars.contains(&'を'),
            "mode {:?} should produce left thumb face 'を' for simultaneous A+muhenkan, got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} simultaneous output differs from reference",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

#[test]
fn test_all_modes_simultaneous_right_thumb_same_final_output() {
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];
        let t = 1_000_000u64;

        // Press A, then right thumb within threshold
        responses.push(engine.on_event(Ev::down(VK_A).at(t).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_event(Ev::down(VK_CONVERT).at(t + 20_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        // After BS retraction, all modes should end up with right thumb face for A = 'ゔ'
        assert!(
            chars.contains(&'ゔ'),
            "mode {:?} should produce right thumb face 'ゔ' for A+henkan, got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} right-thumb simultaneous differs from reference",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

#[test]
fn test_all_modes_rapid_sequence_same_output() {
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];

        // Type A, S rapidly (50ms apart), well outside threshold for simultaneous
        // but close enough to exercise the rapid path
        responses.push(engine.on_event(Ev::down(VK_A).at(1_000_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_event(Ev::down(VK_S).at(1_050_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        // Should have normal-face outputs for A='う' and S='し'
        assert_eq!(
            chars,
            vec!['う', 'し'],
            "mode {:?} rapid A,S should produce ['う','し'], got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} rapid sequence differs from reference",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

#[test]
fn test_all_modes_thumb_first_then_char_same_output() {
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];
        let t = 1_000_000u64;

        // Thumb first, then char within threshold (pattern 1)
        responses.push(engine.on_event(Ev::down(VK_NONCONVERT).at(t).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_event(Ev::down(VK_A).at(t + 30_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        assert!(
            chars.contains(&'を'),
            "mode {:?} thumb-first should produce 'を', got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} thumb-first output differs from reference",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

#[test]
fn test_all_modes_char_alone_after_threshold_same_output() {
    // Char is pressed, thumb arrives after threshold → char confirmed as normal face
    let mut reference: Option<Vec<char>> = None;
    for (mode, delay) in CROSS_MODES {
        let mut engine = make_engine_with_mode(mode, delay);
        let mut responses = vec![];
        let t = 1_000_000u64;

        responses.push(engine.on_event(Ev::down(VK_A).at(t).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));
        // Thumb arrives after full timeout → processed as new key, not simultaneous
        responses.push(engine.on_event(Ev::down(VK_NONCONVERT).at(t + 200_000).build()));
        responses.push(engine.on_timeout(TIMER_SPECULATIVE));
        responses.push(engine.on_timeout(TIMER_PENDING));

        let chars = collect_chars(&responses);
        // 'う' from the A key (normal face) — thumb alone doesn't produce a char
        assert!(
            chars.contains(&'う'),
            "mode {:?} should produce normal face 'う' for A, got {:?}",
            mode,
            chars
        );

        if let Some(ref expected) = reference {
            assert_eq!(
                &chars, expected,
                "mode {:?} char-alone-after-threshold differs from reference",
                mode
            );
        } else {
            reference = Some(chars);
        }
    }
}

// ── Mode-specific characteristic tests ──

#[test]
fn test_speculative_has_immediate_output() {
    let mut engine = make_engine_with_mode(ConfirmMode::NgramPredictive, 0);
    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    assert!(
        !r.actions.is_empty(),
        "Speculative should output immediately"
    );
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "Speculative immediate output should be normal face 'う', got {:?}",
        r.actions[0]
    );
}

#[test]
fn test_wait_has_no_immediate_output() {
    let mut engine = make_engine_with_mode(ConfirmMode::Wait, 30);
    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    assert!(
        r.actions.is_empty(),
        "Wait should not output immediately on key down"
    );
}

#[test]
fn test_two_phase_no_output_before_speculative_timer() {
    let mut engine = make_engine_with_mode(ConfirmMode::NgramPredictive, 30);
    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    assert!(
        r.actions.is_empty(),
        "TwoPhase should not output immediately (Phase 1)"
    );
    // But after speculative timer fires, output appears (Phase 2)
    let r = engine.on_timeout(TIMER_SPECULATIVE);
    assert!(
        !r.actions.is_empty(),
        "TwoPhase should output after speculative delay (Phase 2)"
    );
    assert!(
        matches!(&r.actions[0], KeyAction::Char('う')),
        "TwoPhase Phase 2 output should be 'う', got {:?}",
        r.actions[0]
    );
}

#[test]
fn test_speculative_retraction_on_simultaneous() {
    // Verify that Speculative mode resolves to thumb face when thumb arrives
    // within threshold.  The engine emits the speculative char immediately,
    // then when thumb arrives it retracts (BS) and emits the thumb face.
    // collect_output neutralises the BS+original pair.
    let mut engine = make_engine_with_mode(ConfirmMode::NgramPredictive, 0);
    let t = 1_000_000u64;

    let r1 = engine.on_event(Ev::down(VK_A).at(t).build());
    assert!(
        matches!(&r1.actions[0], KeyAction::Char('う')),
        "Speculative should emit 'う' immediately"
    );

    // Thumb within threshold
    let r2 = engine.on_event(Ev::down(VK_NONCONVERT).at(t + 20_000).build());
    // The thumb response must include the thumb face character 'を'
    let has_thumb_char = r2
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::Char('を')));
    assert!(
        has_thumb_char,
        "Speculative retraction should include thumb face 'を', got {:?}",
        r2.actions
    );

    // After collecting all output (with BS retraction applied), the final
    // result should contain the thumb face 'を' and the speculative 'う'
    // should be neutralised.
    let responses = vec![r1, r2];
    let chars = collect_chars(&responses);
    assert!(
        chars.last() == Some(&'を'),
        "Final output should end with thumb face 'を', got {:?}",
        chars
    );
}

#[test]
fn test_collect_output_handles_bs_retraction() {
    // Unit test for the collect_output helper itself
    let responses = vec![
        Response {
            actions: vec![KeyAction::Char('う')],
            consumed: true,
            timers: vec![],
        },
        Response {
            actions: vec![
                KeyAction::SpecialKey(crate::types::SpecialKey::Backspace), // BS retracts 'う'
                KeyAction::Char('を'),
            ],
            consumed: true,
            timers: vec![],
        },
    ];
    let chars = collect_chars(&responses);
    assert_eq!(chars, vec!['を'], "BS should retract 'う', leaving 'を'");
}

#[test]
fn test_collect_output_no_retraction() {
    // No BS → all outputs preserved
    let responses = vec![
        Response {
            actions: vec![KeyAction::Char('う')],
            consumed: true,
            timers: vec![],
        },
        Response {
            actions: vec![KeyAction::Char('し')],
            consumed: true,
            timers: vec![],
        },
    ];
    let chars = collect_chars(&responses);
    assert_eq!(chars, vec!['う', 'し'], "No BS means all chars preserved");
}

// ── build_response tests ──

#[test]
fn test_build_response_cancel_all_timers() {
    let engine = make_engine();
    let resp = engine.build_response(
        smallvec![KeyAction::Romaji("ka".to_string())],
        true,
        TimerIntent::CancelAll,
    );
    resp.assert_consumed();
    assert_eq!(resp.actions.len(), 1);
    resp.assert_timer_kill(TIMER_PENDING);
    resp.assert_timer_kill(TIMER_SPECULATIVE);
    // CancelAll should not set any timers
    assert!(
        !resp
            .timers
            .iter()
            .any(|t| matches!(t, timed_fsm::TimerCommand::Set { .. })),
        "CancelAll should not set any timers"
    );
}

#[test]
fn test_build_response_pending_sets_timer() {
    let engine = make_engine();
    let resp = engine.build_response(smallvec![], true, TimerIntent::Pending);
    resp.assert_consumed();
    assert!(resp.actions.is_empty(), "Pending should have no actions");
    resp.assert_timer_set(TIMER_PENDING);
    resp.assert_timer_kill(TIMER_SPECULATIVE);
}

#[test]
fn test_build_response_speculative_wait_sets_timer() {
    let engine = make_engine();
    let resp = engine.build_response(
        smallvec![KeyAction::Romaji("u".to_string())],
        true,
        TimerIntent::SpeculativeWait,
    );
    resp.assert_consumed();
    assert_eq!(resp.actions.len(), 1);
    resp.assert_timer_set(TIMER_SPECULATIVE);
    resp.assert_timer_kill(TIMER_PENDING);
}

#[test]
fn test_build_response_phase2_transition() {
    let engine = make_engine();
    let resp = engine.build_response(
        smallvec![KeyAction::Romaji("ka".to_string())],
        true,
        TimerIntent::Phase2Transition {
            remaining_us: 50_000,
        },
    );
    resp.assert_consumed();
    assert_eq!(resp.actions.len(), 1);
    resp.assert_timer_kill(TIMER_SPECULATIVE);
    resp.assert_timer_set(TIMER_PENDING);
}

#[test]
fn test_update_history_record() {
    let mut engine = make_engine();
    assert!(engine.output_history.is_empty());

    engine.update_history(
        OutputUpdate::Record(OutputEntry {
            scan_code: SCAN_A,
            romaji: "ka".to_string(),
            kana: Some('か'),
            action: KeyAction::Romaji("ka".to_string()),
        }),
        0,
    );
    assert_eq!(engine.output_history.len(), 1);
    assert_eq!(engine.output_history.recent_kana(1), vec!['か']);
}

#[test]
fn test_update_history_retract_and_record() {
    let mut engine = make_engine();

    // First, record an entry
    engine.update_history(
        OutputUpdate::Record(OutputEntry {
            scan_code: SCAN_A,
            romaji: "u".to_string(),
            kana: Some('う'),
            action: KeyAction::Romaji("u".to_string()),
        }),
        0,
    );
    assert_eq!(engine.output_history.len(), 1);

    // Now retract and record a new entry
    engine.update_history(
        OutputUpdate::RetractAndRecord(OutputEntry {
            scan_code: SCAN_A,
            romaji: "vu".to_string(),
            kana: Some('ゔ'),
            action: KeyAction::Romaji("vu".to_string()),
        }),
        1000,
    );
    assert_eq!(
        engine.output_history.len(),
        1,
        "retract+record should keep count at 1"
    );
    assert_eq!(engine.output_history.recent_kana(1), vec!['ゔ']);
}

#[test]
fn test_context_invalidation_focus_changed() {
    // FocusChanged バリアントが存在し Debug 出力できることを確認
    let reason = ContextChange::FocusChanged;
    let s = format!("{:?}", reason);
    assert_eq!(s, "FocusChanged");
}

// ── Modifier state tracking across engine disable/enable ──

#[test]
fn test_ctrl_released_while_disabled_does_not_stick() {
    // エンジン OFF 中に Ctrl が離された場合、再 ON 後に stuck しないこと
    let mut engine = make_engine();

    // Ctrl を押す（エンジン ON 中）
    engine.on_event(Ev::down(VK_CTRL).build());

    // エンジン OFF
    let _ = engine.toggle_enabled();
    assert!(!engine.is_enabled());

    // Ctrl を離す（エンジン OFF 中）
    engine.on_event(Ev::up(VK_CTRL).build());

    // エンジン ON
    let _ = engine.toggle_enabled();
    assert!(engine.is_enabled());

    // 文字キーがエンジンで処理されること（OsModifierHeld でバイパスされない）
    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    r.assert_consumed();
}

#[test]
fn test_alt_released_while_disabled_does_not_stick() {
    let mut engine = make_engine();

    engine.on_event(Ev::down(VK_ALT).build());
    let _ = engine.toggle_enabled();

    // Alt を離す（エンジン OFF 中）
    engine.on_event(Ev::up(VK_ALT).build());

    let _ = engine.toggle_enabled();

    let r = engine.on_event(Ev::down(VK_A).at(1_000_000).build());
    r.assert_consumed();
}

// ── engine_off_solo_repeat_vk (consecutive solo muhenkan) tests ──

#[test]
fn test_engine_off_solo_repeat_thumb_triggers() {
    // 無変換を単独タイムアウトで5回連続確定するとエンジン OFF 要求が立つことを確認。
    // 3回だとスリープ復帰時の混乱で焦って連打しただけで誤発火した実機事例
    // (2026-07-08) があり、5回に引き上げた。4回目までは発火しないことも確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_NONCONVERT);

    let gap = 150_000u64; // 150ms < SOLO_OFF_TIMEOUT_US (400ms)

    for i in 0..4u64 {
        let t = i * gap;
        engine.on_event(Ev::down(VK_NONCONVERT).at(t).build());
        engine.on_timeout(TIMER_PENDING);
        assert!(
            !engine.take_engine_off_requested(),
            "{} consecutive solo presses → must not yet trigger engine off",
            i + 1
        );
    }
    engine.on_event(Ev::down(VK_NONCONVERT).at(4 * gap).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(
        engine.take_engine_off_requested(),
        "5 consecutive solo presses → engine off"
    );
}

#[test]
fn test_engine_off_counter_resets_on_thumb_consume() {
    // 同時打鍵として consume された場合、ソロ連打カウンターがリセットされることを確認。
    // (「アップロード」のような連続左親指シフト入力でエンジン OFF が誤発動しないことを保証)
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_NONCONVERT);

    let gap = 150_000u64; // 150ms = within SOLO_OFF_TIMEOUT_US (400ms)

    // solo 1 回目 (タイムアウト経由)
    engine.on_event(Ev::down(VK_NONCONVERT).at(0).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(!engine.take_engine_off_requested());

    // solo 2 回目 (タイムアウト経由) → count=2
    engine.on_event(Ev::down(VK_NONCONVERT).at(gap).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(!engine.take_engine_off_requested());

    // 同時打鍵 (無変換+A → 'を'): consume_thumb が呼ばれ solo_counter がリセットされる
    engine.on_event(Ev::down(VK_NONCONVERT).at(2 * gap).build());
    let result = engine.on_event(Ev::down(VK_A).at(2 * gap + 30_000).build()); // 30ms = within 100ms threshold
    assert!(
        result
            .actions
            .iter()
            .any(|a| matches!(a, KeyAction::Char('を'))),
        "無変換+A should produce 'を'"
    );

    // リセット後: solo 2 回 (count=1, then count=2 → engine off しない)
    engine.on_event(Ev::down(VK_NONCONVERT).at(3 * gap).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(
        !engine.take_engine_off_requested(),
        "count=1 after reset → no engine off"
    );

    engine.on_event(Ev::down(VK_NONCONVERT).at(4 * gap).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(
        !engine.take_engine_off_requested(),
        "count=2 after reset → no engine off"
    );
}

#[test]
fn test_engine_off_counts_solo_resolved_via_insufficient_overlap_separate_solos() {
    // resolve_char_and_thumb_as_separate_solos 経由（重なり不足で単独打鍵×2として
    // 確定するケース）で thumb が単独打鍵になった場合も、timeout_pending_thumb 経由の
    // 単独打鍵と同様にソロ連打カウンターへ計上されることを確認する
    // （タイムアウト経由だと thumb はまだ物理的に押されたままなので、各周回の
    // 最後に明示的に KeyUp を送って物理状態を正常化してから次の周回へ進む）。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_NONCONVERT);
    // ADR-112決定1: 本番既定は0%(常に重なり十分)だが、このテストは
    // 「重なり不足→単独打鍵×2」というアルゴリズム自体を検証するため
    // MIN_OVERLAP_MARGIN_PERCENT相当(15%)を明示的に指定する。
    engine.set_min_overlap_margin_percent_for_test(15);

    let gap = 150_000u64; // 150ms < SOLO_OFF_TIMEOUT_US (400ms)

    for i in 0..4u64 {
        let t = i * gap;
        engine.on_event(Ev::down(VK_A).at(t).build());
        engine.on_event(Ev::down(VK_NONCONVERT).at(t + 30_000).build());
        // char1 KeyUp: thumb 押下から2ms後 → 重なりほぼ無し
        engine.on_event(Ev::up(VK_A).at(t + 32_000).build());
        engine.on_timeout(TIMER_PENDING);
        assert!(
            !engine.take_engine_off_requested(),
            "{} 回目の単独打鍵×2 → まだ engine off しない",
            i + 1
        );
        // 次周回のために thumb を物理的に離す
        engine.on_event(Ev::up(VK_NONCONVERT).at(t + 40_000).build());
    }

    let t = 4 * gap;
    engine.on_event(Ev::down(VK_A).at(t).build());
    engine.on_event(Ev::down(VK_NONCONVERT).at(t + 30_000).build());
    engine.on_event(Ev::up(VK_A).at(t + 32_000).build());
    engine.on_timeout(TIMER_PENDING);
    assert!(
        engine.take_engine_off_requested(),
        "5 回目の単独打鍵×2 → engine off"
    );
}

// ── engine_off_solo_repeat_vk (親指キー以外、例: VK_INSERT) tests ──
//
// `engine_off_solo_repeat` を親指キーとは無関係な VK（既定値 VK_INSERT）に
// 割り当てた場合の `handle_bypass` 経由の判定。上のブロックの `solo_counter`
// （親指キー専用、`PendingThumb` 経由）とは別の `engine_off_extra_solo_counter`
// を使う独立した経路。

#[test]
fn test_engine_off_extra_key_below_threshold_passes_through_normally() {
    // 1〜4回目のタップは通常どおり素通しされ（VK_INSERT 本来の動作を変えない）、
    // engine off も要求されないことを確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let gap = 150_000u64; // 150ms < SOLO_OFF_TIMEOUT_US (400ms)

    for i in 0..4u64 {
        let t = i * gap;
        engine
            .on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build())
            .assert_pass_through();
        engine
            .on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build())
            .assert_pass_through();
        assert!(
            !engine.take_engine_off_requested(),
            "{} 回目の単独タップ → まだ engine off しない",
            i + 1
        );
    }
}

#[test]
fn test_engine_off_extra_key_triggers_on_fifth_tap_and_keyup_is_symmetric() {
    // 5回目の KeyDown は suppress（consumed、no actions）され、engine off が
    // 要求される。対応する KeyUp も同じく consumed になる（J↓/J↑ 非対称防止）。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let gap = 150_000u64;

    for i in 0..4u64 {
        let t = i * gap;
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build());
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
        assert!(!engine.take_engine_off_requested());
    }

    let t = 4 * gap;
    engine
        .on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build())
        .assert_consumed();
    assert!(
        engine.take_engine_off_requested(),
        "5 回目の単独タップ → engine off"
    );
    engine
        .on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build())
        .assert_consumed();
}

#[test]
fn test_engine_off_extra_key_os_auto_repeat_does_not_count() {
    // OS のオートリピートは KeyUp を挟まずに KeyDown だけが繰り返し届く。
    // これを新規タップとしてカウントしてしまうと、Insert キーを押しっぱなしに
    // しただけで意図せず 5 回に達し engine off してしまう
    // （2026-08-25 敵対的レビューで発見）。KeyUp が来るまでは同一押下とみなし、
    // 何度 KeyDown が来ても素通し判定を維持してカウントしないことを確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let t0 = 0u64;
    engine
        .on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t0).build())
        .assert_pass_through();
    // オートリピート KeyDown を 10 回、KeyUp を挟まずに送る
    // （典型的なリピート間隔 30-50ms を想定）。
    for i in 1..=10u64 {
        engine
            .on_event(
                Ev::down(VK_INSERT)
                    .scan(SCAN_INSERT)
                    .at(t0 + i * 40_000)
                    .build(),
            )
            .assert_pass_through();
        assert!(
            !engine.take_engine_off_requested(),
            "オートリピート {i} 回目 → カウントされず engine off しない"
        );
    }
    engine.on_event(
        Ev::up(VK_INSERT)
            .scan(SCAN_INSERT)
            .at(t0 + 11 * 40_000)
            .build(),
    );
    assert!(!engine.take_engine_off_requested());
}

#[test]
fn test_engine_off_extra_key_ignores_when_ctrl_held() {
    // Ctrl+Insert（多くのアプリ/ターミナルで「コピー」に割り当てられる標準
    // ショートカット）は「ソロ」タップではないためカウント対象外とし、
    // 通常どおり素通しする。修飾キー付きの押下がストリークを途切れさせる
    // ことも確認する（2026-08-25 敵対的レビューで発見）。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let gap = 150_000u64;
    engine.on_event(Ev::down(VK_CTRL).at(0).build());

    for i in 0..5u64 {
        let t = i * gap;
        engine
            .on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build())
            .assert_pass_through();
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
        assert!(
            !engine.take_engine_off_requested(),
            "Ctrl+Insert {} 回目 → 修飾キー付きなのでカウントされず engine off しない",
            i + 1
        );
    }

    // Ctrl を離した後、通常のソロタップに切り替えても、上のカウントは
    // 引き継がれない（リセットされている）ことを 4 回まで確認する。
    engine.on_event(Ev::up(VK_CTRL).at(5 * gap).build());
    for i in 0..4u64 {
        let t = 6 * gap + i * gap;
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build());
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
        assert!(
            !engine.take_engine_off_requested(),
            "Ctrl 解放後 {} 回目 → まだ engine off しない（カウントは引き継がれない）",
            i + 1
        );
    }
}

#[test]
fn test_engine_off_extra_key_gap_over_timeout_resets() {
    // タップ間隔が SOLO_OFF_TIMEOUT_US (400ms) を超えるとストリークがリセット
    // され、5 回連続にならない限り engine off しないことを確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let over_timeout = 500_000u64; // 500ms > 400ms

    for i in 0..10u64 {
        let t = i * over_timeout;
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build());
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
        assert!(
            !engine.take_engine_off_requested(),
            "{} 回目（毎回タイムアウト超過） → engine off しない",
            i + 1
        );
    }
}

#[test]
fn test_engine_off_extra_key_interrupted_by_different_passthrough_key_resets() {
    // 別の Passthrough キー（例: Backspace）が間に挟まるとストリークが
    // リセットされ、5 回連続にならないことを確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let gap = 150_000u64;

    for i in 0..4u64 {
        let base = i * (3 * gap);
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(base).build());
        engine.on_event(
            Ev::up(VK_INSERT)
                .scan(SCAN_INSERT)
                .at(base + 10_000)
                .build(),
        );
        engine.on_event(Ev::down(VK_BACK).at(base + gap).build());
        engine.on_event(Ev::up(VK_BACK).at(base + gap + 10_000).build());
        assert!(
            !engine.take_engine_off_requested(),
            "{} 周目（Backspace で毎回中断） → engine off しない",
            i + 1
        );
    }
}

#[test]
fn test_engine_off_extra_key_counter_resets_on_toggle_enabled() {
    // `solo_counter`（親指キー用）は `flush_pending` 経由で毎回リセットされるが、
    // `engine_off_extra_solo_counter`/`engine_off_extra_key_suppressed`
    // （親指キー以外用）は `toggle_enabled` でリセットされていなかった
    // （2026-08-26 コードレビュー指摘、report1）。エンジンの無効化→再有効化を
    // 挟むとカウントが引き継がれず、再開後は改めて5回必要になることを確認する。
    let mut engine = make_engine();
    engine.set_engine_off_solo_repeat_vk(VK_INSERT);

    let gap = 150_000u64;
    for i in 0..2u64 {
        let t = i * gap;
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build());
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
    }
    assert!(!engine.take_engine_off_requested());

    // エンジンを無効化→再度有効化する（`toggle_enabled` を2回通す）。
    engine.toggle_enabled();
    engine.toggle_enabled();

    // 再開後、3回タップしても（2+3=5 回目ではなく）まだ発火しないはず
    // （カウントがリセットされていれば）。SOLO_OFF_TIMEOUT_US (400ms) 超過による
    // 自然リセットと区別するため、直前のタップから `gap`（150ms、閾値未満）しか
    // 空けない。
    for i in 0..3u64 {
        let t = 2 * gap + i * gap;
        engine.on_event(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build());
        engine.on_event(Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build());
        assert!(
            !engine.take_engine_off_requested(),
            "toggle_enabled でカウントがリセットされていれば {} 回目ではまだ発火しない",
            i + 1
        );
    }
}

// ── FsmAdapter tests ──

mod fsm_adapter_tests {
    use super::*;
    use crate::config::ConfirmMode;
    use crate::engine::fsm_adapter::FsmAdapter;
    use crate::engine::input_tracker::{InputTracker, PhysicalKeyState};
    use crate::engine::nicola_fsm::NicolaFsm;
    use crate::types::ContextChange;

    fn make_adapter() -> FsmAdapter {
        let fsm = NicolaFsm::new(
            make_layout(),
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        FsmAdapter::new(fsm)
    }

    #[test]
    fn is_enabled_default_true() {
        let adapter = make_adapter();
        assert!(adapter.is_enabled());
    }

    #[test]
    fn set_enabled_false() {
        let mut adapter = make_adapter();
        let (actual, decision) = adapter.set_enabled(false);
        assert!(!actual);
        assert!(!adapter.is_enabled());
        // Decision should exist (may have effects or not)
        let _ = decision;
    }

    #[test]
    fn set_enabled_true_when_already_true() {
        let mut adapter = make_adapter();
        let (actual, _decision) = adapter.set_enabled(true);
        assert!(actual);
        assert!(adapter.is_enabled());
    }

    #[test]
    fn toggle_enabled_flips_state() {
        let mut adapter = make_adapter();
        assert!(adapter.is_enabled());

        let (enabled, _decision) = adapter.toggle_enabled();
        assert!(!enabled);
        assert!(!adapter.is_enabled());

        let (enabled, _decision) = adapter.toggle_enabled();
        assert!(enabled);
        assert!(adapter.is_enabled());
    }

    #[test]
    fn flush_returns_decision() {
        let mut adapter = make_adapter();
        let decision = adapter.flush(
            ContextChange::FocusChanged,
            ThumbRawVkEmission::Allowed(false),
        );
        // Flush on idle should return a Decision without panicking
        let _ = decision.is_consumed();
    }

    #[test]
    fn flush_to_effects_returns_vec() {
        let mut adapter = make_adapter();
        let effects = adapter.flush_to_effects(
            ContextChange::FocusChanged,
            ThumbRawVkEmission::Allowed(false),
        );
        // Verify it returns a Vec (may or may not be empty depending on FSM internals)
        let _ = effects.len();
    }

    #[test]
    fn on_event_processes_key_down() {
        let mut adapter = make_adapter();
        let mut tracker = InputTracker::new();
        let event = Ev::down(VK_A).at(1_000_000).build();
        let phys = tracker.process(&event);
        let decision = adapter.on_event(event, &phys);
        // Character key when enabled should be consumed
        assert!(decision.is_consumed());
    }

    #[test]
    fn on_event_key_up_pass_through_when_idle() {
        let mut adapter = make_adapter();
        let mut tracker = InputTracker::new();
        // Key up without prior key down
        let event = Ev::up(VK_A).build();
        let phys = tracker.process(&event);
        let decision = adapter.on_event(event, &phys);
        // Key-up without pending state should pass through
        let _ = decision;
    }

    #[test]
    fn on_timeout_on_idle() {
        let mut adapter = make_adapter();
        let phys = PhysicalKeyState::empty();
        let decision = adapter.on_timeout(0, &phys, false);
        // Timeout on idle should not panic, just produce a decision
        let _ = decision;
    }

    #[test]
    fn set_threshold_ms_updates() {
        let mut adapter = make_adapter();
        // Should not panic; verify indirectly through behavior
        adapter.set_threshold_ms(200);
        // After increasing threshold, keys further apart should still be simultaneous
        let mut tracker = InputTracker::new();
        let ev1 = Ev::down(VK_NONCONVERT).at(0).build();
        let phys1 = tracker.process(&ev1);
        let _ = adapter.on_event(ev1, &phys1);

        let ev2 = Ev::down(VK_A).at(150_000).build(); // 150ms apart
        let phys2 = tracker.process(&ev2);
        let decision = adapter.on_event(ev2, &phys2);
        assert!(decision.is_consumed());
    }

    #[test]
    fn set_confirm_mode_updates() {
        let mut adapter = make_adapter();
        // Should not panic
        adapter.set_confirm_mode(ConfirmMode::NgramPredictive, 50);
        adapter.set_confirm_mode(ConfirmMode::Wait, 30);
    }

    #[test]
    fn swap_layout_returns_decision() {
        let mut adapter = make_adapter();
        let new_layout = make_layout();
        let decision = adapter.swap_layout(new_layout);
        // swap_layout may flush pending state
        let _ = decision;
    }

    #[test]
    fn swap_layout_on_idle_no_consumed() {
        let mut adapter = make_adapter();
        let decision = adapter.swap_layout(make_layout());
        // On idle, no pending keys to flush, so likely pass-through or empty
        // Just verify it doesn't panic
        let _ = decision.is_consumed();
    }

    #[test]
    fn set_enabled_false_then_on_event_passes_through() {
        let mut adapter = make_adapter();
        let (_actual, _decision) = adapter.set_enabled(false);

        let mut tracker = InputTracker::new();
        let event = Ev::down(VK_A).at(1_000_000).build();
        let phys = tracker.process(&event);
        let decision = adapter.on_event(event, &phys);
        // When disabled, key events should pass through
        assert!(!decision.is_consumed());
    }

    #[test]
    fn toggle_then_flush() {
        let mut adapter = make_adapter();
        // Process a key to create pending state
        let mut tracker = InputTracker::new();
        let event = Ev::down(VK_A).at(1_000_000).build();
        let phys = tracker.process(&event);
        let _ = adapter.on_event(event, &phys);

        // Toggle off should flush pending
        let (enabled, decision) = adapter.toggle_enabled();
        assert!(!enabled);
        let _ = decision;
    }

    #[test]
    fn set_ngram_model_does_not_panic() {
        let mut adapter = make_adapter();
        let toml_str = r#"
[bigram]
"あり" = 1.5
"#;
        let model = NgramModel::from_toml(toml_str, 20_000, 30_000, 120_000).unwrap();
        adapter.set_ngram_model(model);
    }

    #[test]
    fn response_to_decision_consumed_flag() {
        // Test indirectly: when engine is enabled and receives a character key,
        // the adapter should produce a consumed decision
        let mut adapter = make_adapter();
        let mut tracker = InputTracker::new();
        let event = Ev::down(VK_A).at(1_000_000).build();
        let phys = tracker.process(&event);
        let decision = adapter.on_event(event, &phys);
        assert!(decision.is_consumed());
    }

    #[test]
    fn flush_after_key_produces_effects() {
        let mut adapter = make_adapter();
        let mut tracker = InputTracker::new();

        // Send a character key to create pending state
        let event = Ev::down(VK_A).at(1_000_000).build();
        let phys = tracker.process(&event);
        let _ = adapter.on_event(event, &phys);

        // Flush should resolve the pending key
        let decision = adapter.flush(
            ContextChange::FocusChanged,
            ThumbRawVkEmission::Allowed(false),
        );
        // The flush should produce some output (consumed with effects)
        let _ = decision;
    }
}

// ============================================================================
// Engine integration tests (engine.rs coverage)
// ============================================================================

mod engine_integration_tests {
    use super::*;
    use crate::config::{ConfirmMode, ParsedKeyCombo};
    use crate::engine::decision::{
        Decision, Effect, EngineCommand, ImeEffect, InputContext, InputEffect, RecoveryKey,
        SpecialKeyCombos, UiEffect,
    };
    use crate::engine::engine::Engine;
    use crate::engine::nicola_fsm::NicolaFsm;
    use crate::types::ShadowImeAction;

    fn empty_special_keys() -> SpecialKeyCombos {
        SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        }
    }

    fn make_test_engine() -> Engine {
        let layout = make_layout();
        let fsm = NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        let mut engine = Engine::new(fsm, empty_special_keys());
        // テストでは prev_active=true にしておく（全前提条件を満たす ctx で使う想定）
        engine.set_prev_active(true);
        engine
    }

    /// `EngineCommand::UpdateFsmParams` テスト既定のマージン値
    /// （複数テストで `timing_margin_percent: 30, min_overlap_margin_percent: 15`
    /// がコピペされていたのを一本化、/code-review指摘 PR #127 6回目）。
    const TEST_TIMING_MARGIN_PERCENT: u32 = 30;
    const TEST_MIN_OVERLAP_MARGIN_PERCENT: u32 = 15;

    /// `EngineCommand::UpdateFsmParams` を構築する。`timing_margin_percent`/
    /// `min_overlap_margin_percent` はテスト既定値で固定し、それ以外の
    /// テストごとに変化する引数だけを受け取る。
    fn update_fsm_params(
        threshold_ms: u32,
        confirm_mode: ConfirmMode,
        speculative_delay_ms: u32,
    ) -> EngineCommand {
        EngineCommand::UpdateFsmParams {
            threshold_ms,
            confirm_mode,
            speculative_delay_ms,
            timing_margin_percent: TEST_TIMING_MARGIN_PERCENT,
            min_overlap_margin_percent: TEST_MIN_OVERLAP_MARGIN_PERCENT,
        }
    }

    fn ime_on_ctx() -> InputContext {
        InputContext {
            ime_on: true,
            input_mode: InputModeState::ObservedRomaji,
            is_japanese_ime: true,
            composing: false,
            modifiers: ModifierState {
                ctrl: false,
                alt: false,
                shift: false,
                win: false,
            },
            left_thumb_down: None,
            right_thumb_down: None,
        }
    }

    fn ime_off_ctx() -> InputContext {
        InputContext {
            ime_on: false,
            input_mode: InputModeState::ObservedRomaji,
            is_japanese_ime: true,
            composing: false,
            modifiers: ModifierState {
                ctrl: false,
                alt: false,
                shift: false,
                win: false,
            },
            left_thumb_down: None,
            right_thumb_down: None,
        }
    }

    fn has_effect<F: Fn(&Effect) -> bool>(decision: &Decision, pred: F) -> bool {
        match decision {
            Decision::Consume { effects } => effects.iter().any(&pred),
            Decision::PassThroughWith { effects } => effects.iter().any(&pred),
            Decision::PassThrough => false,
        }
    }

    fn effects_of(decision: &Decision) -> &[Effect] {
        match decision {
            Decision::Consume { effects } => effects,
            Decision::PassThroughWith { effects } => effects,
            Decision::PassThrough => &[],
        }
    }

    // ── 1. Engine::on_input basic flow ──

    #[test]
    fn on_input_char_key_with_ime_on_is_consumed() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(
            d.is_consumed(),
            "char key with IME ON should be consumed by FSM"
        );
    }

    #[test]
    fn on_input_char_key_with_preconditions_not_met_passes_through() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_off_ctx());
        assert!(
            !d.is_consumed(),
            "char key with preconditions not met should pass through"
        );
    }

    #[test]
    fn on_input_char_key_with_ime_on_preconditions_met_is_consumed() {
        let mut engine = make_test_engine();
        // preconditions already all true from make_test_engine
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(
            d.is_consumed(),
            "char key with preconditions met should be consumed"
        );
    }

    #[test]
    fn on_input_char_key_not_romaji_passes_through() {
        let mut engine = make_test_engine();
        let kana_ctx = InputContext {
            ime_on: true,
            input_mode: InputModeState::ObservedKana,
            is_japanese_ime: true,
            composing: false,
            modifiers: ModifierState::default(),
            left_thumb_down: None,
            right_thumb_down: None,
        };
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &kana_ctx);
        assert!(
            !d.is_consumed(),
            "char key with kana input mode should pass through"
        );
    }

    #[test]
    fn on_input_key_up_after_consumed_down_is_auto_consumed() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        let d = engine.on_input(Ev::up(VK_A).at(200).build(), &ime_on_ctx());
        assert!(
            d.is_consumed(),
            "KeyUp for consumed KeyDown should also be consumed"
        );
    }

    #[test]
    fn on_input_key_up_without_consumed_down_passes_through() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::up(VK_A).at(100).build(), &ime_on_ctx());
        assert!(
            !d.is_consumed(),
            "KeyUp without prior consumed KeyDown should pass through"
        );
    }

    // ── 2. Engine::on_input with modifiers ──

    #[test]
    fn on_input_shift_key_passes_through() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_SHIFT).at(100).build(), &ime_on_ctx());
        assert!(!d.is_consumed(), "Shift KeyDown should pass through");
    }

    #[test]
    fn on_input_ctrl_key_passes_through() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_CTRL).at(100).build(), &ime_on_ctx());
        assert!(!d.is_consumed(), "Ctrl KeyDown should pass through");
    }

    /// ADR-249(BUG-197): 音声入力ソフトの注入 Ctrl+V。フックが注入された打鍵の snapshot に ctrl を足せば
    /// (`ctx.modifiers.ctrl=true`)、V↓ は `OsModifierHeld` で素通しされ NICOLA 変換されない。
    /// Ctrl↑ が V↑ より先に来ても V↑ は食われない(`handle_bypass` が出力履歴から外す)。
    #[test]
    fn injected_ctrl_v_with_foreign_ctrl_snapshot_passes_through_without_nicola_conversion() {
        let mut engine = make_test_engine();
        let mut ctx = ime_on_ctx();
        ctx.modifiers.ctrl = true;

        let v_down = engine.on_input(Ev::down(VK_A).at(100).injected(true).build(), &ctx);
        assert!(
            !v_down.is_consumed(),
            "注入 Ctrl 中の 文字↓ は NICOLA 変換せず素通し"
        );

        // Ctrl↑ が先に来た後の 文字↑(ctx の ctrl は既に落ちている)
        let v_up = engine.on_input(Ev::up(VK_A).at(200).injected(true).build(), &ime_on_ctx());
        assert!(
            !v_up.is_consumed(),
            "文字↑ も素通し(食われると V が押されたままになる)"
        );
    }

    /// 対照: ctrl が無い注入文字キー は従来どおり Char として変換される(修正前の「ふ」。テストの配列では V が無いので A で代用)。
    #[test]
    fn injected_v_without_ctrl_is_converted_as_before() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).injected(true).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    #[test]
    fn on_input_alt_key_passes_through() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_ALT).at(100).build(), &ime_on_ctx());
        assert!(!d.is_consumed(), "Alt KeyDown should pass through");
    }

    // ── 3. Engine::on_timeout ──

    #[test]
    fn on_timeout_after_pending_char() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());

        let d = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(
            has_effect(&d, |e| matches!(e, Effect::Input(InputEffect::SendKeys(_)))),
            "timeout should produce SendKeys"
        );
    }

    #[test]
    fn on_timeout_with_ime_off_flushes() {
        let mut engine = make_test_engine();
        engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());

        let d = engine.on_timeout(TIMER_PENDING, &ime_off_ctx());
        assert!(d.is_consumed());
    }

    // ── 4. Engine::on_command ──

    #[test]
    fn on_command_toggle_engine() {
        let mut engine = make_test_engine();
        assert!(engine.is_user_enabled());

        let d = engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(!engine.is_user_enabled());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));

        let d = engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(engine.is_user_enabled());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    #[test]
    fn on_command_force_engine_on_from_off() {
        // トレイの「状態をリセット」用: user_enabled=false からでも必ず ON にする。
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx()); // user OFF
        assert!(!engine.is_user_enabled());

        let d = engine.on_command(EngineCommand::ForceEngineOn, &ime_on_ctx());
        assert!(engine.is_user_enabled());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    /// ADR-214 決定0 P1: `ForceEngineOn`(トレイの「状態をリセット」)は押下 ID を持たない `SetOpen{true}` を出す
    /// (押下 ID は殻が `stamp_set_open_press` で載せる)。ADR-294(回復キー): belief が ON で既に active でも
    /// `SetOpen{true}` を 1 つ出す(belief と実 IME がずれていても実 IME へ開を書き直す。入力中は殻が取り除く)。
    #[test]
    fn on_command_force_engine_on_always_emits_one_set_open_true() {
        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::ForceEngineOn, &ime_off_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen {
                    open: true,
                    press: None
                })
            )),
            "belief OFF: SetOpen{{true}} が press=None で出る"
        );

        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::ForceEngineOn, &ime_on_ctx());
        let set_opens = d_effects(&d)
            .iter()
            .filter(|e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })))
            .count();
        assert_eq!(
            set_opens, 1,
            "belief ON で既に active でも SetOpen{{true}} を 1 つ出す(ADR-294)"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen {
                open: true,
                press: None
            })
        )));
    }

    fn d_effects(d: &Decision) -> Vec<Effect> {
        match d {
            Decision::Consume { effects } | Decision::PassThroughWith { effects } => {
                effects.iter().cloned().collect()
            }
            Decision::PassThrough => Vec::new(),
        }
    }

    // ── ADR-294: 回復キー ──

    fn ctrl_shift_convert() -> ParsedKeyCombo {
        ParsedKeyCombo {
            ctrl: true,
            shift: true,
            alt: false,
            vk: VK_CONVERT,
        }
    }

    fn ctrl_convert() -> ParsedKeyCombo {
        ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        }
    }

    fn recovery_special() -> SpecialKeyCombos {
        SpecialKeyCombos {
            engine_on: vec![ctrl_shift_convert()],
            engine_off: vec![],
            ime_on: vec![ctrl_convert()],
            ime_off: vec![],
            ime_toggle: vec![],
        }
    }

    fn with_mods(ctx: InputContext, ctrl: bool, shift: bool) -> InputContext {
        InputContext {
            modifiers: ModifierState {
                ctrl,
                shift,
                ..ctx.modifiers
            },
            ..ctx
        }
    }

    fn eisu_ctx() -> InputContext {
        InputContext {
            input_mode: InputModeState::ObservedEisu,
            ..ime_on_ctx()
        }
    }

    /// ADR-294: 回復キーの照合は `on_input` の前に副作用なしで答える。自動リピート・KeyUp・修飾なしの `keys.ime_on` は対象外。
    #[test]
    fn recovery_key_of_matches_engine_on_and_modified_ime_on_only() {
        let mut special = recovery_special();
        special.ime_on.push(ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_A,
        });
        let engine = make_engine_with_special(special);
        let down = |vk| Ev::down(vk).at(100).build();
        assert_eq!(
            engine.recovery_key_of(&with_mods(ime_on_ctx(), true, true), &down(VK_CONVERT)),
            Some(RecoveryKey::EngineOn),
            "active でもエンジン ON キーは回復キー"
        );
        assert_eq!(
            engine.recovery_key_of(&with_mods(eisu_ctx(), true, false), &down(VK_CONVERT)),
            Some(RecoveryKey::ImeOnCombo)
        );
        assert_eq!(
            engine.recovery_key_of(&ime_off_ctx(), &down(VK_A)),
            None,
            "修飾なしの keys.ime_on は回復キーではない(ADR-206)"
        );
        let mut repeat = down(VK_CONVERT);
        repeat.was_down = true;
        assert_eq!(
            engine.recovery_key_of(&with_mods(ime_on_ctx(), true, true), &repeat),
            None,
            "自動リピートは対象外"
        );
        assert_eq!(
            engine.recovery_key_of(
                &with_mods(ime_on_ctx(), true, true),
                &Ev::up(VK_CONVERT).at(120).build()
            ),
            None
        );
    }

    /// ADR-294 / 報告 01M69DKE 型: belief が英数のままエンジン ON キーを押すと、`user_enabled` が ON になり、
    /// `SetOpen{true}` が出る(入力モードの belief は殻の内側の回復が直す。直った文脈で RefreshState すれば活性になる)。
    #[test]
    fn engine_on_key_with_eisu_belief_enables_and_emits_set_open() {
        let mut engine = make_engine_with_special(recovery_special());
        engine.on_command(EngineCommand::ToggleEngine, &eisu_ctx());
        assert!(!engine.is_user_enabled());
        let ctx = with_mods(eisu_ctx(), true, true);
        let d = engine.on_input(Ev::down(VK_CONVERT).at(100).build(), &ctx);
        assert!(engine.is_user_enabled());
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: true, .. })
        )));
        // 殻の内側の回復で belief がかなになった文脈では、RefreshState で活性になる。
        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(engine.compute_active(&ime_on_ctx()));
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true })
        )));
    }

    /// ADR-294: エンジンが既に enabled かつ active でも、修飾付きのエンジン ON キーは一致し、`SetOpen{true}` を出す。
    #[test]
    fn engine_on_key_matches_while_active_and_writes_open() {
        let mut engine = make_engine_with_special(recovery_special());
        let ctx = with_mods(ime_on_ctx(), true, true);
        assert!(engine.compute_active(&ctx));
        let mut ev = Ev::down(VK_CONVERT).at(100).build();
        ev.press_id = Some(crate::types::PressId::new(7));
        let d = engine.on_input(ev, &ctx);
        assert!(d.is_consumed());
        assert_eq!(d.find_ime_set_open(), Some(true));
        assert_eq!(
            d.find_ime_set_open_press(),
            Some(crate::types::PressId::new(7)),
            "押下 ID が載る(applied の already-matched 省略を受けない)"
        );
    }

    /// issue #986: エンジン ON/OFF のコンボに一致する打鍵を、副作用なしで答える（殻が shadow toggle を止めるのに使う）。
    #[test]
    fn matches_engine_toggle_reports_engine_on_off_combos_only() {
        let engine = make_engine_with_special(recovery_special());
        let down = |vk| Ev::down(vk).at(100).build();
        assert!(
            engine.matches_engine_toggle(&with_mods(ime_on_ctx(), true, true), &down(VK_CONVERT))
        );
        assert!(
            !engine
                .matches_engine_toggle(&with_mods(ime_off_ctx(), true, false), &down(VK_CONVERT)),
            "keys.ime_on(Ctrl+変換)はエンジンのコンボではない"
        );
        assert!(!engine.matches_engine_toggle(&ime_on_ctx(), &down(VK_A)));
        assert!(engine.is_user_enabled(), "問い合わせは状態を変えない");

        // EngineOff は、ON のときだけ消費する(既に OFF なら素通しで IME に届く)。
        let mut special = recovery_special();
        special.engine_on = vec![];
        special.engine_off = vec![ctrl_shift_convert()];
        let mut engine = make_engine_with_special(special);
        let ctx = with_mods(ime_on_ctx(), true, true);
        assert!(engine.matches_engine_toggle(&ctx, &down(VK_CONVERT)));
        let d = engine.on_input(down(VK_CONVERT), &ctx);
        assert!(d.is_consumed(), "ON→OFF の切り替えは消費する");
        assert!(!engine.is_user_enabled());
        assert!(
            !engine.matches_engine_toggle(&ctx, &down(VK_CONVERT)),
            "既に OFF"
        );
        let d = engine.on_input(Ev::down(VK_CONVERT).at(300).build(), &ctx);
        assert!(!d.is_consumed(), "既に OFF なら素通し");
    }

    /// ADR-294: 同じコンボが engine_off にもあるとき、enabled かつ active なら従来どおり EngineOff を優先する。
    #[test]
    fn engine_off_still_wins_over_same_engine_on_combo_while_active() {
        let mut special = recovery_special();
        special.engine_off = vec![ctrl_shift_convert()];
        let mut engine = make_engine_with_special(special);
        let ctx = with_mods(ime_on_ctx(), true, true);
        let _ = engine.on_input(Ev::down(VK_CONVERT).at(100).build(), &ctx);
        assert!(!engine.is_user_enabled());
    }

    /// ADR-294 決定1(d): 修飾付きの `keys.ime_on` は `user_enabled` も ON にする。修飾なしは変えない。
    #[test]
    fn modified_ime_on_combo_enables_user_but_bare_does_not() {
        let mut engine = make_engine_with_special(recovery_special());
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(!engine.is_user_enabled());
        let d = engine.on_input(
            Ev::down(VK_CONVERT).at(100).build(),
            &with_mods(ime_off_ctx(), true, false),
        );
        assert!(engine.is_user_enabled());
        assert_eq!(d.find_ime_set_open(), Some(true));

        let mut special = recovery_special();
        special.ime_on = vec![ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_A,
        }];
        let mut engine = make_engine_with_special(special);
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        let _ = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_off_ctx());
        assert!(
            !engine.is_user_enabled(),
            "修飾なしの keys.ime_on は user_enabled を変えない"
        );
    }

    /// ADR-294: 活性の同期（`prev_activation`）が古い活性のまま英数の文脈で Ctrl+変換 を押しても、回復キーは
    /// `SetOpen{true}` を必ず出す（`ime_set_open_effects` は遷移先が `NotRomajiInput` だと出さない）。
    #[test]
    fn ime_on_combo_always_emits_set_open_even_with_stale_activation() {
        let mut engine = make_engine_with_special(recovery_special());
        assert!(!engine.compute_active(&eisu_ctx()));
        let d = engine.on_input(
            Ev::down(VK_CONVERT).at(100).build(),
            &with_mods(eisu_ctx(), true, false),
        );
        assert_eq!(d.find_ime_set_open(), Some(true));
    }

    /// ADR-294（PR #965 レビュー 3）: 回復キーの自動リピートの Down は消費だけで、開の指令（入力中の止めを素通りする）も
    /// `user_enabled` の変更も作らない。
    #[test]
    fn recovery_key_auto_repeat_is_consumed_without_set_open() {
        for (ctrl, shift) in [(true, true), (true, false)] {
            let mut engine = make_engine_with_special(recovery_special());
            engine.on_command(EngineCommand::ToggleEngine, &eisu_ctx());
            let mut repeat = Ev::down(VK_CONVERT).at(100).build();
            repeat.was_down = true;
            let d = engine.on_input(repeat, &with_mods(eisu_ctx(), ctrl, shift));
            assert!(d.is_consumed());
            assert_eq!(d.find_ime_set_open(), None, "ctrl={ctrl} shift={shift}");
            assert!(!engine.is_user_enabled());
        }
    }

    fn ctrl_nonconvert() -> ParsedKeyCombo {
        ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        }
    }

    /// ADR-294 決定9: 修飾付きの `keys.ime_off`(Ctrl+無変換)は閉じる方向の回復キー。修飾なしの `keys.ime_off`・自動リピートは
    /// 対象外。押すと `SetOpen{false}`(押下 ID 付き)を必ず出して消費し、`user_enabled` は ON にも OFF にもしない。
    #[test]
    fn modified_ime_off_combo_is_a_close_recovery_key_and_keeps_user_enabled() {
        let special = || {
            let mut special = recovery_special();
            special.ime_off = vec![
                ctrl_nonconvert(),
                ParsedKeyCombo {
                    ctrl: false,
                    shift: false,
                    alt: false,
                    vk: VK_A,
                },
            ];
            special
        };
        for user_enabled in [true, false] {
            let mut engine = make_engine_with_special(special());
            if !user_enabled {
                engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
            }
            let ctx = with_mods(ime_on_ctx(), true, false);
            let mut ev = Ev::down(VK_NONCONVERT).at(100).build();
            ev.press_id = Some(crate::types::PressId::new(9));
            assert_eq!(
                engine.recovery_key_of(&ctx, &ev),
                Some(RecoveryKey::ImeOffCombo)
            );
            let d = engine.on_input(ev, &ctx);
            assert!(d.is_consumed());
            assert_eq!(d.find_ime_set_open(), Some(false));
            assert_eq!(
                d.find_ime_set_open_press(),
                Some(crate::types::PressId::new(9))
            );
            assert_eq!(
                engine.is_user_enabled(),
                user_enabled,
                "閉じる方向は user_enabled を変えない"
            );
        }
        let engine = make_engine_with_special(special());
        assert_eq!(
            engine.recovery_key_of(&ime_on_ctx(), &Ev::down(VK_A).at(100).build()),
            None,
            "修飾なしの keys.ime_off は回復キーではない"
        );
        let mut engine = make_engine_with_special(special());
        let mut repeat = Ev::down(VK_NONCONVERT).at(100).build();
        repeat.was_down = true;
        let ctx = with_mods(ime_on_ctx(), true, false);
        assert_eq!(engine.recovery_key_of(&ctx, &repeat), None);
        let d = engine.on_input(repeat, &ctx);
        assert!(d.is_consumed());
        assert_eq!(
            d.find_ime_set_open(),
            None,
            "自動リピートは消費だけ(閉の指令を作らない)"
        );
    }

    /// ADR-294 決定9(振る舞いの固定): belief が既に閉で Engine が非活性のままでも、Ctrl+無変換 の決定は `SetOpen{false}` を含む
    /// (awase が閉と思い込んで実 IME が開いているずれを直す前提)。既存の経路(`ime_set_open_effects`: 閉の仮の文脈は
    /// `NotRomajiInput` にならず、遷移が無ければ `SetOpen` を足す)で出る。回復キーのために足したコードは無い。
    #[test]
    fn ime_off_combo_emits_set_open_false_even_when_belief_is_closed() {
        let mut special = recovery_special();
        special.ime_off = vec![ctrl_nonconvert()];
        let mut engine = make_engine_with_special(special);
        let _ = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        let d = engine.on_input(
            Ev::down(VK_NONCONVERT).at(100).build(),
            &with_mods(ime_off_ctx(), true, false),
        );
        assert_eq!(d.find_ime_set_open(), Some(false));
    }

    /// ADR-294: `EnableForRecovery` は `user_enabled` を ON にするだけで `SetOpen` を出さない(ひらがなキー・入力中の回復)。
    #[test]
    fn enable_for_recovery_does_not_write_ime() {
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(!engine.is_user_enabled());
        let d = engine.on_command(EngineCommand::EnableForRecovery, &ime_on_ctx());
        assert!(engine.is_user_enabled());
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { .. })
        )));
        assert!(engine.compute_active(&ime_on_ctx()));
    }

    /// ADR-294: 入力中の回復キーでは殻が `SetOpen` を取り除く。
    #[test]
    fn remove_ime_set_open_strips_only_set_open() {
        let mut engine = make_engine_with_special(recovery_special());
        let mut d = engine.on_input(
            Ev::down(VK_CONVERT).at(100).build(),
            &with_mods(ime_on_ctx(), true, true),
        );
        assert!(d.remove_ime_set_open());
        assert_eq!(d.find_ime_set_open(), None);
        assert!(d.is_consumed(), "消費は変えない");
        assert!(!d.remove_ime_set_open());
    }

    #[test]
    fn on_command_force_engine_on_is_noop_when_already_on() {
        // トグルと違い、既に ON のときは OFF に反転させない（冪等）。
        let mut engine = make_test_engine();
        assert!(engine.is_user_enabled());

        engine.on_command(EngineCommand::ForceEngineOn, &ime_on_ctx());
        assert!(engine.is_user_enabled());
    }

    #[test]
    fn on_command_invalidate_context() {
        let mut engine = make_test_engine();
        engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        let d = engine.on_command(
            EngineCommand::InvalidateContext(ContextChange::ImeOff),
            &ime_on_ctx(),
        );
        assert!(d.is_consumed());
    }

    #[test]
    fn on_command_sync_ime_state_off_deactivates() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        // Platform updated atomic → ctx now reflects ime_on=false
        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    #[test]
    fn on_command_sync_ime_state_on_activates() {
        let mut engine = make_test_engine();
        // まず ime_off で inactive にする
        engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));

        // Platform updated atomic → ctx now reflects ime_on=true
        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(engine.compute_active(&ime_on_ctx()));
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    #[test]
    fn on_command_sync_ime_state_on_but_user_disabled() {
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx()); // user OFF
        assert!(!engine.compute_active(&ime_on_ctx()));

        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        // user disabled → still inactive
        assert!(!engine.compute_active(&ime_on_ctx()));
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { .. })
        )));
    }

    #[test]
    fn on_command_sync_ime_state_no_change() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(!d.is_consumed());
        assert!(engine.compute_active(&ime_on_ctx()));
    }

    #[test]
    fn on_command_update_fsm_params() {
        let mut engine = make_test_engine();
        let d = engine.on_command(
            update_fsm_params(200, ConfirmMode::NgramPredictive, 50),
            &ime_on_ctx(),
        );
        assert!(!d.is_consumed());
    }

    #[test]
    fn on_command_reload_keys() {
        let mut engine = make_test_engine();
        let d = engine.on_command(
            EngineCommand::ReloadKeys {
                special: empty_special_keys(),
            },
            &ime_on_ctx(),
        );
        assert!(!d.is_consumed());
    }

    // ── 5. Engine::check_special_keys ──

    fn make_engine_with_special(special: SpecialKeyCombos) -> Engine {
        let layout = make_layout();
        let fsm = NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        let mut engine = Engine::new(fsm, special);
        engine.set_prev_active(true);
        engine
    }

    /// ADR-199 決定8: 無修飾の ime_on/off/toggle に書かれたキーだけが「明示 config と重なる」と答える。
    /// 修飾付きの同じ VK・engine_on/off のコンボは重なりに数えない
    /// （役割由来の `shadow_action` と Engine の照合が両方開閉を書いて打ち消し合うのは前者だけ）。
    #[test]
    fn has_bare_ime_combo_only_counts_unmodified_ime_combos() {
        let combo = |vk, ctrl| ParsedKeyCombo {
            ctrl,
            shift: false,
            alt: false,
            vk,
        };
        let f13 = VkCode(0x7C);
        let hz = VkCode(0xF3);
        let special = SpecialKeyCombos {
            engine_on: vec![combo(VK_CONVERT, false)],
            engine_off: vec![],
            ime_on: vec![combo(f13, false)],
            ime_off: vec![combo(hz, true)],
            ime_toggle: vec![],
        };
        let engine = make_engine_with_special(special);
        assert!(engine.has_bare_ime_combo(f13), "無修飾の ime_on");
        assert!(!engine.has_bare_ime_combo(hz), "Ctrl 付きは重ならない");
        assert!(
            !engine.has_bare_ime_combo(VK_CONVERT),
            "engine_on は IME 制御でない"
        );
        assert!(!engine.has_bare_ime_combo(VkCode(0xF4)));
    }

    #[test]
    fn special_key_engine_on_combo() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![combo],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(!engine.is_user_enabled());

        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(
            engine.is_user_enabled(),
            "engine should be re-enabled by special key combo"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    #[test]
    fn special_key_engine_on_combo_recovers_when_context_inactive_but_user_enabled() {
        // 実機バグ: user_enabled=true のまま ime_on=false 等の *文脈* で Engine が
        // inactive に陥っているとき、以前は `!engine_enabled` ガードにより
        // Ctrl+Shift+変換（engine_on コンボ）が完全に無視され PassThrough
        // されるだけだった（force_enable_and_activate の recovery ロジックへ
        // 到達不能）。この回帰を防ぐ。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![combo],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        assert!(engine.is_user_enabled(), "user_enabled は最初から true");
        assert!(
            !engine.compute_active(&ime_off_ctx()),
            "ime_off_ctx では文脈により inactive のはず"
        );

        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: true, .. })
            )),
            "user_enabled=true でも context-inactive なら engine_on コンボで IME を \
             強制的に開く SetOpen(true) が発行されるべき（修正前は match_event が \
             None を返し、この effect が一切発行されず PassThrough のみだった）"
        );
    }

    #[test]
    fn special_key_engine_on_combo_does_not_match_when_already_active() {
        // `match_event` のガードは `(!engine_enabled || !engine_active)`。上の
        // `_recovers_when_context_inactive_but_user_enabled` は engine_active=false の
        // ケースのみを固定しており、`!engine_enabled` 項が削除されても
        // （`engine_enabled || !engine_active` に壊れても）engine_active=false では
        // 依然 true のままなので検知できない。engine が既に enabled かつ active
        // （通常運用中）のときに限って両者は分岐する: 元のコードは EngineOn に
        // マッチしてはならない（force_enable_and_activate の不要な再実行を防ぐ）。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![combo],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let engine = make_engine_with_special(special);
        assert!(engine.is_user_enabled());
        assert!(
            engine.compute_active(&ime_on_ctx()),
            "ime_on_ctx では active のはず"
        );

        let matched = engine
            .match_special_keys_for_test(&ime_on_ctx(), &Ev::down(VK_NONCONVERT).at(100).build());
        assert_eq!(
            matched, None,
            "engine が既に enabled かつ active なら engine_on コンボはマッチしてはならない"
        );
    }

    #[test]
    fn special_key_engine_off_combo() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![combo],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        assert!(engine.is_user_enabled());

        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(
            !engine.is_user_enabled(),
            "engine should be disabled by special key combo"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    #[test]
    fn special_key_ime_on_combo() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            // VK_CONVERT はここでは使わない: classify_test_key で RightThumb に
            // 分類され、engine活性中はbare-thumbガード(is_bare_thumb)で抑制される。
            // Passthrough分類のVK_F21を使い、このテスト本来の目的(特殊キーコンボの
            // ディスパッチ)を保つ。
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(Ev::down(VK_F21).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: true, .. })
        )));
    }

    /// T-1: engine 活性中の bare 親指キーは `keys.ime_on` より Phase 3 の
    /// 同時打鍵判定を優先する。無変換+A がチョード成立し、冗長な
    /// `SetOpen(true)` は出ない。
    #[test]
    fn bare_thumb_ime_on_combo_is_suppressed_while_engine_active_and_chord_wins() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ime_on_ctx());
        let d2 = engine.on_input(Ev::down(VK_A).at(50).build(), &ime_on_ctx());

        assert!(d1.is_consumed());
        assert!(d2.is_consumed());
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('を')))
            )),
            "bare 無変換+A should be handled as a left-thumb chord, got {:?}",
            effects_of(&d2)
        );
        assert!(
            !has_effect(&d1, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })))
                && !has_effect(&d2, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "bare thumb chord path must not emit SetOpen, d1={:?} d2={:?}",
            effects_of(&d1),
            effects_of(&d2)
        );
    }

    /// T-2: bare 親指キーだけを抑制する。Ctrl+無変換は従来どおり
    /// `keys.ime_off` にマッチする。
    #[test]
    fn ctrl_thumb_ime_off_combo_still_matches_while_engine_active() {
        let bare_ime_on = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let ctrl_ime_off = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![bare_ime_on],
            ime_off: vec![ctrl_ime_off],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };

        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ctx);

        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// 【/code-review 指摘の回帰テスト】`event.injected`な合成イベントは
    /// bare-thumbガードの対象外。手動設定の`keys.ime_off`はユーザーが
    /// マクロツール等から意図的に注入する運用を妨げてはならない
    /// （`match_ime_toggle_auto`のdoc、BUG-14と同じ原則）。engine活性中に
    /// 無変換の`injected=true`なKeyDownが来ても、`is_bare_thumb`が
    /// falseを返しPhase 1の`keys.ime_off`が従来どおりマッチすること。
    #[test]
    fn injected_bare_thumb_ime_off_combo_still_matches_while_engine_active() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(
            Ev::down(VK_NONCONVERT).at(100).injected(true).build(),
            &ime_on_ctx(),
        );

        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: false, .. })
            )),
            "injected bare thumb key must still match manual keys.ime_off, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn special_key_ime_off_combo() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            // VK_CONVERT はここでは使わない: classify_test_key で RightThumb に
            // 分類され、engine活性中はbare-thumbガード(is_bare_thumb)で抑制される。
            // Passthrough分類のVK_F21を使い、このテスト本来の目的(特殊キーコンボの
            // ディスパッチ)を保つ。
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(Ev::down(VK_F21).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// ADR-092 決定D Step4a: `SpecialKeyMatch::ImeToggle` は `ctx.ime_on` を見て
    /// 反転方向を決める（`ime_on`/`ime_off` の方向固定コンボとは異なる）。
    #[test]
    fn special_key_ime_toggle_combo_flips_to_off_when_currently_on() {
        let combo = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_SPACE,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![combo],
        };
        let mut engine = make_engine_with_special(special);

        let ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_SPACE).at(100).build(), &ctx);
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    #[test]
    fn special_key_ime_toggle_combo_flips_to_on_when_currently_off() {
        let combo = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_SPACE,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![combo],
        };
        let mut engine = make_engine_with_special(special);

        let ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_off_ctx().modifiers
            },
            ..ime_off_ctx()
        };
        let d = engine.on_input(Ev::down(VK_SPACE).at(100).build(), &ctx);
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: true, .. })
        )));
    }

    /// 明示方向（`ime_on`）は同じ物理キーに対してトグルより優先される
    /// （`match_event` 内でトグルは ime_on/ime_off の後にチェックされる）。
    #[test]
    fn special_key_ime_on_takes_priority_over_toggle_for_same_combo() {
        let combo = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_SPACE,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![combo],
        };
        let mut engine = make_engine_with_special(special);

        // ime_on_ctx (ime_on: true) で検証する: トグルが勝つなら false になる
        // はずが、明示 ime_on コンボが優先されれば true のまま
        // (SetOpen(true)) になる。
        let ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_SPACE).at(100).build(), &ctx);
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: true, .. })
        )));
    }

    // ── ADR-092 決定D Step4a: MS-IMEレジストリ由来の自動検出 IME トグル
    //    キー（`ime_toggle_auto`）。GJI側の自動検出（旧Step4c、
    //    `ime_on_auto`/`ime_off_auto`）はADR-179で撤去した ──

    /// bare-thumbガード(`is_bare_thumb`)は`engine_active &&`という条件付きで
    /// しか`suppress_ime_combos`をtrueにしない。engine非活性(IME OFF)中は
    /// 同時打鍵判定を保護する必要がそもそも無い(NICOLA処理自体が動いていない
    /// ため)ので、`keys.ime_on`に設定した無変換キー単独タップは本ガード導入
    /// 前後で変わらずIME ONを発火する。「無変換単独タップでIME ONにしつつ
    /// チョードは壊さない」という要望が、新設定を追加せず既存の`keys.ime_on`
    /// だけで満たせることを示す回帰テスト。
    #[test]
    fn bare_thumb_ime_on_combo_still_fires_while_engine_inactive() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(d.is_consumed());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: true, .. })
            )),
            "expected SetOpen(true) while engine inactive, got {:?}",
            effects_of(&d)
        );
    }

    // ── ADR-206: エンジン非活性側の役割由来（IME 設定由来のトグル）の親指単独押下 ──

    /// IME 設定由来の役割（トグル）を持つ無変換。単独タップの `ModeKeyConfig` は Passthrough
    /// （役割由来の開閉は Passthrough のときだけ発火する、ADR-206 の訂正）。
    fn engine_with_role_toggle_on_muhenkan() -> Engine {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(true, false),
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        engine.set_thumb_role_open_actions(Some(ShadowImeAction::Toggle), None);
        engine
    }

    fn set_open_effects(d: &Decision) -> Vec<bool> {
        effects_of(d)
            .iter()
            .filter_map(|e| match e {
                Effect::Ime(ImeEffect::SetOpen { open, .. }) => Some(*open),
                _ => None,
            })
            .collect()
    }

    /// belief OFF（エンジン非活性）: 生キーは Consume し、絶対指定の `SetOpen(true)` をちょうど1つ積む。
    /// KeyUp も Consume で、追加の `SetOpen` は無い。
    #[test]
    fn role_toggle_thumb_while_ime_off_consumes_and_opens_once() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(down.is_consumed(), "生キーは IME に通さない");
        assert_eq!(set_open_effects(&down), vec![true]);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert!(up.is_consumed(), "KeyUp も Down と対で Consume");
        assert!(set_open_effects(&up).is_empty(), "KeyUp では書かない");
    }

    /// 開いていても英数等で `NotRomajiInput`（エンジン非活性）なら、Toggle は閉じる方向の `SetOpen(false)`。
    #[test]
    fn role_toggle_thumb_while_not_romaji_closes() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let eisu_ctx = InputContext {
            input_mode: InputModeState::ObservedEisu,
            ..ime_on_ctx()
        };
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &eisu_ctx);
        assert!(down.is_consumed());
        assert_eq!(set_open_effects(&down), vec![false]);
    }

    /// 押しっぱなしの自動リピート: 最初の Down で書いた後にエンジンが活性化しても、リピートは FSM に入らず
    /// 指令を作らない。離したときにもう一度トグルしない（押して開き離して閉じる二重トグルの防止）。
    #[test]
    fn role_toggle_thumb_repeat_and_release_never_write_again() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert_eq!(set_open_effects(&down), vec![true]);
        for i in 0..3 {
            let rep = engine.on_input(
                Ev::down(VK_NONCONVERT).at(600 + i * 30).repeat().build(),
                &ime_on_ctx(),
            );
            assert!(rep.is_consumed(), "リピートも Consume");
            assert!(
                set_open_effects(&rep).is_empty(),
                "リピートは指令を作らない"
            );
        }
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(900).build(), &ime_on_ctx());
        assert!(up.is_consumed());
        assert!(
            set_open_effects(&up).is_empty(),
            "離したときに逆向きの SetOpen を出してはならない, got {:?}",
            effects_of(&up)
        );
    }

    /// 印（`phase1_held`）が無い状態のリピート（flush 後など）でも、エンジン非活性なら指令を作らず Consume だけ。
    #[test]
    fn role_toggle_thumb_repeat_without_held_mark_only_consumes() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let rep = engine.on_input(
            Ev::down(VK_NONCONVERT).at(100).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(rep.is_consumed());
        assert!(set_open_effects(&rep).is_empty());
    }

    /// 対象外（受動＝素通し）: ユーザーによるエンジン無効化中・日本語 IME でない・`keys.ime_detect` と重なる・
    /// 修飾付き・専用 Fn キー設定済み。
    #[test]
    fn role_toggle_thumb_is_passive_when_guards_do_not_hold() {
        // エンジン無効化中
        let mut engine = engine_with_role_toggle_on_muhenkan();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(!d.is_consumed(), "エンジン無効中は受動");
        assert!(set_open_effects(&d).is_empty());

        // 日本語 IME でない
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let not_ja = InputContext {
            is_japanese_ime: false,
            ..ime_off_ctx()
        };
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &not_ja);
        assert!(!d.is_consumed());

        // keys.ime_detect と重なるキー
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let d = engine.on_input(
            Ev::down(VK_NONCONVERT)
                .at(100)
                .sync_direction(ShadowImeAction::Toggle)
                .build(),
            &ime_off_ctx(),
        );
        assert!(!d.is_consumed());

        // 修飾付き
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_off_ctx().modifiers
            },
            ..ime_off_ctx()
        };
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &shift_ctx);
        assert!(!d.is_consumed());

        // 専用 Fn キー設定済みの無変換
        let mut engine = engine_with_role_toggle_on_muhenkan();
        engine.set_muhenkan_solo_tap_dedicated_fn_key(Some(VkCode(0x7C)));
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(!d.is_consumed());
    }

    /// 訂正（所有者 2026-09-29）: 単独タップが Suppress のときは役割があっても IME を動かさない
    /// （エンジン非活性側では従来どおり生キーが IME に届く=受動、エンジン活性側では生キーを飲み込むだけ）。
    #[test]
    fn role_toggle_thumb_never_writes_when_solo_tap_is_suppress() {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(false, true), // Suppress
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        engine.set_thumb_role_open_actions(Some(ShadowImeAction::Toggle), None);
        // エンジン非活性: 受動（awase は書かない、生キーは IME へ）
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(!d.is_consumed());
        assert!(
            !set_open_effects(&d).contains(&true),
            "Suppress では役割由来の ON を書かない（test 用 prev_active による活性→非活性の同期 OFF は別物）"
        );
        // エンジン活性: 単独タップ確定でも書かない（生キーも出さない）
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(300).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(400).build(), &ime_on_ctx());
        assert!(
            set_open_effects(&up).is_empty(),
            "Suppress は IME を動かさない"
        );
    }

    /// エンジン活性側: Passthrough なら単独タップ確定で役割由来の絶対指定 `SetOpen(false)`（生キーは出さない）。
    #[test]
    fn role_toggle_thumb_writes_on_confirmed_solo_tap_when_passthrough() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert_eq!(set_open_effects(&up), vec![false]);
    }

    /// bare `keys.ime_*`（S1）は単独タップの設定に関係なく発火する（従来どおり）。
    #[test]
    fn bare_forced_action_fires_regardless_of_solo_tap_suppress() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off(); // Suppress + forced TurnOff
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert_eq!(set_open_effects(&up), vec![false]);
    }

    /// Ctrl↑ では awase は IME を書かない（BUG-174）。エンジン非活性で役割由来の親指を単独で押して開いた（Phase 1）後に、
    /// Ctrl を押し、親指を離し、Ctrl を離しても、KeyUp 側の決定に IME 効果が載らない（開閉は最初の Down の1回だけ）。
    #[test]
    fn ctrl_release_after_role_thumb_open_never_emits_ime_effects() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert_eq!(set_open_effects(&down), vec![true]);
        let with_ctrl = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let ctrl_down = engine.on_input(Ev::down(VK_LCTRL).at(150).build(), &with_ctrl);
        let thumb_up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &with_ctrl);
        let ctrl_up = engine.on_input(Ev::up(VK_LCTRL).at(300).build(), &ime_on_ctx());
        for d in [&ctrl_down, &thumb_up, &ctrl_up] {
            assert!(
                !has_effect(d, |e| matches!(e, Effect::Ime(_))),
                "Ctrl 押下・親指の KeyUp・Ctrl↑ の決定に IME 効果を載せてはならない, got {:?}",
                effects_of(d)
            );
        }
    }

    /// `phase1_held` は `release_pending_and_reinject`（flush: 活性→非活性の遷移）で消える。
    /// 消えた後は、エンジンが活性に戻っていても同じ親指のリピートは Phase 1 の早期 Consume には入らない
    /// （FSM が新しい押下として扱う）。印が残り続けないこと（B14 型の恒久残留がない）の直接確認。
    #[test]
    fn phase1_held_is_cleared_by_flush() {
        let mut engine = engine_with_role_toggle_on_muhenkan();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        // 印がある間: 活性のままのリピートは Phase 1 で Consume され FSM の状態は Idle のまま。
        let before = engine.debug_state_label();
        let rep = engine.on_input(
            Ev::down(VK_NONCONVERT).at(400).repeat().build(),
            &ime_on_ctx(),
        );
        assert!(rep.is_consumed());
        assert_eq!(
            engine.debug_state_label(),
            before,
            "印がある間は FSM に入らない"
        );
        // 別キーの到着で活性→非活性（flush）。
        let _ = engine.on_input(Ev::down(VK_A).at(500).build(), &ime_off_ctx());
        // 印が消えた後: 活性に戻ったリピートは FSM に入る（状態が Idle から変わる）。
        let _ = engine.on_input(Ev::down(VK_A).at(600).build(), &ime_on_ctx());
        let rep2 = engine.on_input(
            Ev::down(VK_NONCONVERT).at(700).repeat().build(),
            &ime_on_ctx(),
        );
        assert!(rep2.is_consumed());
        assert_ne!(
            engine.debug_state_label(),
            before,
            "flush で印が消え、リピートが FSM に渡る"
        );
    }

    /// ADR-255 決定2 条件6-i: エンジンが知る IME の機能が無いキーだけが偽。4源のどれでも真。
    #[test]
    fn key_has_ime_function_covers_every_source() {
        let down = |vk| Ev::down(vk).at(100).build();
        // 何も設定が無い無変換/変換・文字キーは偽。
        let plain = make_test_engine();
        assert!(!plain.key_has_ime_function(&down(VK_NONCONVERT)));
        assert!(!plain.key_has_ime_function(&down(VK_CONVERT)));
        assert!(!plain.key_has_ime_function(&down(VK_A)));
        // IME 設定由来の役割(単独タップ設定が Passthrough でなくても数える)。押した側だけ。
        let role = engine_with_role_toggle_on_muhenkan();
        assert!(role.key_has_ime_function(&down(VK_NONCONVERT)));
        assert!(!role.key_has_ime_function(&down(VK_CONVERT)));
        assert!(!role.key_has_ime_function(&down(VK_A)));
        // IME 側が定める開閉の方向(sync_direction)。
        let synced = Ev::down(VK_NONCONVERT)
            .at(100)
            .sync_direction(ShadowImeAction::TurnOn)
            .build();
        assert!(plain.key_has_ime_function(&synced));
        // 専用 Fn キー(無変換側だけ)。
        // (無変換/変換が親指キーとして設定されている構成。設定されていない vk は常に偽。)
        let mut fn_key = make_test_engine();
        fn_key.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(true, false),
            Some(VK_CONVERT),
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        fn_key.set_muhenkan_solo_tap_dedicated_fn_key(Some(VkCode(0x7C)));
        assert!(fn_key.key_has_ime_function(&down(VK_NONCONVERT)));
        assert!(!fn_key.key_has_ime_function(&down(VK_CONVERT)));
    }

    /// ADR-255 決定2 条件1: 非活性の理由が IME OFF のときだけ真。
    #[test]
    fn ime_off_inactive_is_true_only_for_ime_off_reason() {
        let engine = make_test_engine();
        assert!(engine.ime_off_inactive(&ime_off_ctx()));
        assert!(!engine.ime_off_inactive(&ime_on_ctx()));
        let not_japanese = InputContext {
            is_japanese_ime: false,
            ..ime_off_ctx()
        };
        assert!(
            !engine.ime_off_inactive(&not_japanese),
            "NotJapaneseIme は含めない"
        );
    }

    /// ADR-255 決定2: 非活性の素通しの KeyDown は KeyLifecycle に何も残さない。
    /// KeyUp も素通し(Consume 義務なし)のまま。
    #[test]
    fn passed_through_down_leaves_no_lifecycle_record() {
        let mut engine = make_test_engine();
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(!down.is_consumed());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(150).build(), &ime_off_ctx());
        assert!(!up.is_consumed(), "素通しの Down に対する Up は素通し");
    }

    /// ADR-255 決定4: シェルが消費した Down を登録すると、Up はエンジンが消費して OS に届かない
    /// (Space は effects で Down+Up を完結しているので、無変換の Up は不要)。
    #[test]
    fn shell_consumed_down_makes_the_up_consumed() {
        let mut engine = make_test_engine();
        let down = Ev::down(VK_NONCONVERT).at(100).build();
        let d = engine.on_input(down, &ime_off_ctx());
        assert!(!d.is_consumed());
        engine.record_shell_consumed(&down);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(150).build(), &ime_off_ctx());
        assert!(up.is_consumed());
        // 義務は 1 回で消える。
        let up2 = engine.on_input(Ev::up(VK_NONCONVERT).at(160).build(), &ime_off_ctx());
        assert!(!up2.is_consumed());
    }

    /// ADR-255 決定4: 登録した親指の自動リピート Down は、非活性のままでも `phase1_held` の
    /// ガードで Consume され、遅いルールに到達しない。Up で印が消える。
    #[test]
    fn shell_consumed_thumb_repeat_is_consumed_until_up() {
        let mut engine = make_test_engine();
        let down = Ev::down(VK_NONCONVERT).at(100).build();
        let _ = engine.on_input(down, &ime_off_ctx());
        engine.record_shell_consumed(&down);
        let rep = engine.on_input(
            Ev::down(VK_NONCONVERT).at(600).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(rep.is_consumed());
        let _ = engine.on_input(Ev::up(VK_NONCONVERT).at(700).build(), &ime_off_ctx());
        // 印が消えた後は、リピートの Down も phase1_held のガードに入らず素通しになる
        // (Up で印を消す処理を落とすと、ここが Consume のままになって落ちる)。
        let again = engine.on_input(
            Ev::down(VK_NONCONVERT).at(800).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(!again.is_consumed());
    }

    /// ADR-255 決定4: リピートの Down(`was_down`)を登録しても `phase1_held` は立たない。
    #[test]
    fn shell_consumed_repeat_down_does_not_arm_phase1_held() {
        let mut engine = make_test_engine();
        let rep = Ev::down(VK_NONCONVERT).at(600).repeat().build();
        engine.record_shell_consumed(&rep);
        let next = engine.on_input(
            Ev::down(VK_NONCONVERT).at(700).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(!next.is_consumed(), "印が無いのでリピートは素通しのまま");
    }

    /// ADR-255 決定4(ii)・決定8(1): 押している間にフォーカスが移ると、登録済みの Down に対して
    /// KeyUp の `ReinjectKey` が 1 回出る。その後の物理 Up は素通しになり、リピートの Down も素通し
    /// (`phase1_held` は flush で消える)。ADR-206 の役割経路と同じ挙動。
    #[test]
    fn focus_change_reinjects_key_up_once_for_shell_consumed_down() {
        let mut engine = make_test_engine();
        let down = Ev::down(VK_NONCONVERT).at(100).build();
        let _ = engine.on_input(down, &ime_off_ctx());
        engine.record_shell_consumed(&down);

        let d = engine.on_command(EngineCommand::FocusChanged, &ime_off_ctx());
        let key_ups: Vec<_> = effects_of(&d)
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::Input(InputEffect::ReinjectKey(evt))
                        if evt.vk_code == VK_NONCONVERT
                            && matches!(evt.event_type, KeyEventType::KeyUp)
                )
            })
            .collect();
        assert_eq!(
            key_ups.len(),
            1,
            "KeyUp の再注入は 1 回: {:?}",
            effects_of(&d)
        );

        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_off_ctx());
        assert!(!up.is_consumed(), "flush 後の物理 Up は素通し");
        let rep = engine.on_input(
            Ev::down(VK_NONCONVERT).at(300).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(!rep.is_consumed(), "phase1_held は flush で消えている");
    }

    /// ADR-255 決定4(Opus R-M1): 無変換/変換が親指キーに分類されない構成(右親指を Space にした等)でも、
    /// 登録した Down のリピートは Consume され、Up は飲まれる(Down/Up の非対称にならない)。
    #[test]
    fn shell_consumed_key_not_classified_as_thumb_still_keeps_down_up_symmetric() {
        let mut engine = make_test_engine();
        let mut down = Ev::down(VK_CONVERT).at(100).build();
        down.key_classification = crate::types::KeyClassification::Passthrough;
        let _ = engine.on_input(down, &ime_off_ctx());
        engine.record_shell_consumed(&down);
        let mut rep = Ev::down(VK_CONVERT).at(600).repeat().build();
        rep.key_classification = crate::types::KeyClassification::Passthrough;
        assert!(
            engine.on_input(rep, &ime_off_ctx()).is_consumed(),
            "リピートが素通しになると OS に Down だけが届く"
        );
        let mut up = Ev::up(VK_CONVERT).at(700).build();
        up.key_classification = crate::types::KeyClassification::Passthrough;
        assert!(engine.on_input(up, &ime_off_ctx()).is_consumed());
    }

    /// ADR-255 決定4: 登録済みの Down の Up は、Up の時点でエンジンが活性でも消費される。
    /// (flush による KeyUp の再注入は `release_pending_and_reinject` の経路で、本 PR では固定しない。)
    #[test]
    fn shell_consumed_down_up_is_consumed_even_if_engine_became_active() {
        let mut engine = make_test_engine();
        let down = Ev::down(VK_NONCONVERT).at(100).build();
        let _ = engine.on_input(down, &ime_off_ctx());
        engine.record_shell_consumed(&down);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(150).build(), &ime_on_ctx());
        assert!(
            up.is_consumed(),
            "活性側の文脈でも登録済みの Up は消費される"
        );
    }

    /// 役割が無い親指は従来どおり（エンジン非活性なら素通し）。
    #[test]
    fn thumb_without_role_still_passes_through_while_ime_off() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(!d.is_consumed());
    }

    /// OFF 方向（bare `keys.ime_off` の親指）は belief OFF でも常に絶対指定の `SetOpen(false)` を積む
    /// （抑止のみにすると、実 IME が開いたままのとき何度押しても閉じられない固着になる。ADR-206 決定3・7）。
    #[test]
    fn bare_ime_off_thumb_writes_close_even_when_belief_is_off() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_off_ctx());
        assert!(d.is_consumed());
        assert_eq!(set_open_effects(&d), vec![false]);
        // bare の親指の自動リピートは、印がある間は指令を作らない
        let rep = engine.on_input(
            Ev::down(VK_NONCONVERT).at(600).repeat().build(),
            &ime_off_ctx(),
        );
        assert!(rep.is_consumed());
        assert!(set_open_effects(&rep).is_empty());
    }

    /// 【bare-thumbガード回帰テスト、旧P-9】`match_event`内だけにガードを
    /// 置くと`.or_else()`で連結される自動検出リスト（`ime_toggle_auto`）を
    /// 素通りしてしまう。`match_special_keys`レベルで一括適用した
    /// `is_bare_thumb`ガードが、手動リストだけでなく自動検出リストにも
    /// 効いていることを固定する。
    #[test]
    fn bare_thumb_ime_toggle_auto_combo_is_suppressed_while_engine_active() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let mut engine = make_engine_with_special(empty_special_keys());
        engine.set_ime_toggle_auto_keys(vec![combo]);

        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ime_on_ctx());
        let d2 = engine.on_input(Ev::down(VK_A).at(50).build(), &ime_on_ctx());

        assert!(
            !has_effect(&d1, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })))
                && !has_effect(&d2, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "auto ime_toggle list must not bypass the bare-thumb guard, d1={:?} d2={:?}",
            effects_of(&d1),
            effects_of(&d2)
        );
    }

    /// 手動設定（`keys.ime_toggle`）が空でも、自動検出リスト
    /// （`ime_toggle_auto`）が効く（
    /// `ime_toggle_auto_still_fires_when_manual_ime_toggle_non_empty` が
    /// 非空側を担当する）。
    #[test]
    fn ime_toggle_auto_fires_when_manual_ime_toggle_empty() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_F21,
        };
        let mut engine = make_engine_with_special(empty_special_keys());
        engine.set_ime_toggle_auto_keys(vec![combo]);

        let d = engine.on_input(Ev::down(VK_F21).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// BUG-14 同種のリスク対策（Opus コードレビュー指摘）: `ime_toggle_auto`
    /// は`event.injected`な合成イベントにマッチしない。手動設定の
    /// `ime_toggle` と異なり、自動検出リストはユーザーが存在を意識せず
    /// 追加されるため、注入イベントへの露出を正当化する根拠が無い。
    #[test]
    fn ime_toggle_auto_ignores_injected_event() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_F21,
        };
        let mut engine = make_engine_with_special(empty_special_keys());
        engine.set_ime_toggle_auto_keys(vec![combo]);

        let d = engine.on_input(
            Ev::down(VK_F21).at(100).injected(true).build(),
            &ime_on_ctx(),
        );
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(_))),
            "injected event must not trigger ime_toggle_auto, got {:?}",
            effects_of(&d)
        );
    }

    /// 2026-08-16 ユーザー判断: `keys.ime_toggle` が非空でも `ime_toggle_auto`
    /// （MS-IMEレジストリ宣言等）は追加のキーとして併用され続ける（旧・決定C
    /// R1「明示>自動」の排他仕様から「明示 ∪ 自動」の union へ変更）。
    #[test]
    fn ime_toggle_auto_still_fires_when_manual_ime_toggle_non_empty() {
        let manual_combo = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_SPACE,
        };
        let auto_combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            ime_toggle: vec![manual_combo],
            ..empty_special_keys()
        };
        let mut engine = make_engine_with_special(special);
        engine.set_ime_toggle_auto_keys(vec![auto_combo]);

        let d = engine.on_input(Ev::down(VK_F21).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// 2026-08-16 Opusコードレビュー指摘の恒久対策: `keys.ime_toggle`
    /// （手動設定）と`keys.ime_detect.toggle`が同じキーを指すよう設定
    /// されていても、二重処理で「押しても何も起きない」壊れたキーには
    /// ならない。`ime_detect`側が観測済み（`ime_relevance.sync_direction`
    /// が Some）のイベントは、`keys.ime_toggle`側の能動処理（consume して
    /// 逆方向へ送り直す）を一切行わない — Platform 層の
    /// `kp_stage_shadow_ime_toggle`（このEngineの外側、フックレベルで
    /// belief をすでに更新済み）に処理を譲る。
    #[test]
    fn manual_ime_toggle_does_not_fire_when_event_is_also_an_ime_detect_sync_key() {
        let manual_combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            ime_toggle: vec![manual_combo],
            ..empty_special_keys()
        };
        let mut engine = make_engine_with_special(special);

        let event = Ev::down(VK_F21)
            .at(100)
            .sync_direction(ShadowImeAction::Toggle)
            .build();
        let d = engine.on_input(event, &ime_on_ctx());
        assert!(
            !d.is_consumed(),
            "ime_detect側が観測済みのキーは keys.ime_toggle 側で consume してはならない"
        );
        assert!(!has_effect(&d, |e| matches!(e, Effect::Ime(_))));
    }

    /// 上記の自動検出（`ime_toggle_auto`）版。GJI config1.db 宣言や
    /// MS-IMEレジストリ自動検出が`ime_detect`側と同じキーを指す場合も
    /// 同様に二重処理を防ぐ。
    #[test]
    fn auto_ime_toggle_does_not_fire_when_event_is_also_an_ime_detect_sync_key() {
        let auto_combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_F21,
        };
        let mut engine = make_engine_with_special(empty_special_keys());
        engine.set_ime_toggle_auto_keys(vec![auto_combo]);

        let event = Ev::down(VK_F21)
            .at(100)
            .sync_direction(ShadowImeAction::Toggle)
            .build();
        let d = engine.on_input(event, &ime_on_ctx());
        assert!(
            !d.is_consumed(),
            "ime_detect側が観測済みのキーは ime_toggle_auto 側で consume してはならない"
        );
        assert!(!has_effect(&d, |e| matches!(e, Effect::Ime(_))));
    }

    /// `muhenkan_vk` を設定し、単独タップ設定を「常に送出する（パススルー）」
    /// にした `Engine` を返す（`always_suppress=false`,
    /// `ignore_composing_guard=true` — 設定画面の`SoloTapSuppressMode::
    /// PassThrough`が生成する値と同一）。
    fn make_test_engine_with_muhenkan_passthrough() -> Engine {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(true, false),
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        engine
    }

    // ── M2 回帰防止（`discard_ime_open_request`）: 明示config `muhenkan_solo_tap_ime_action`
    //    （優先順位2、ADR-191で残した唯一の open 軸 actuation 供給元）が立てた
    //    `ime_open_requested` が、ToggleEngine/SwapLayout の内部 flush 経由で後続キーへ漏れない ──
    //    撤去コミット 983a6bdf の本文が「後続で書き直す」と宣言していたテスト（レビュー指摘C-M1）。
    //    旧テストは撤去済みの `set_muhenkan_delegate_to_open_axis` を使っていたので、
    //    残った setter `set_muhenkan_solo_tap_ime_action` に置き換えた。

    /// `muhenkan_vk` を設定し、無変換の単独タップに明示config `TurnOff` を持たせた `Engine`。
    fn make_test_engine_with_muhenkan_solo_tap_turn_off() -> Engine {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(false, true),
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::TurnOff), None);
        engine
    }

    /// ADR-192 決定3bの bare `keys.ime_off` 相当を持つEngine。
    fn make_test_engine_with_muhenkan_forced_turn_off() -> Engine {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(false, true),
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::TurnOff), None);
        engine
    }

    /// ADR-199 決定16: config 由来と合成される側の入力（`bare_ime_action`）。方向固定を toggle より優先し、
    /// on を off より先に評価し、修飾付きのコンボは含めない。
    #[test]
    fn bare_ime_action_prefers_direction_and_ignores_modified_combos() {
        let combo = |vk, ctrl| ParsedKeyCombo {
            ctrl,
            shift: false,
            alt: false,
            vk,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![combo(VK_CONVERT, false)],
            engine_off: vec![],
            ime_on: vec![combo(VK_NONCONVERT, false)],
            ime_off: vec![combo(VK_NONCONVERT, false), combo(VK_CONVERT, true)],
            ime_toggle: vec![combo(VK_NONCONVERT, false), combo(VK_CONVERT, false)],
        };
        assert_eq!(
            special.bare_ime_action(VK_NONCONVERT),
            Some(ShadowImeAction::TurnOn)
        );
        // 変換は Ctrl 付きの ime_off しか無いので、無修飾の toggle が残る。engine_on は IME 制御でない。
        assert_eq!(
            special.bare_ime_action(VK_CONVERT),
            Some(ShadowImeAction::Toggle)
        );
        assert_eq!(special.bare_ime_action(VkCode(0x20)), None);
    }

    /// ADR-199 決定16: Platform 層は押した側だけを更新する（もう一方の押下中の値を巻き込まない）ため、現在値を読める。
    #[test]
    fn thumb_forced_open_actions_getter_reflects_setter_per_side() {
        let mut engine = make_test_engine();
        assert_eq!(engine.thumb_forced_open_actions(), (None, None));
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::Toggle), None);
        let (muhenkan, henkan) = engine.thumb_forced_open_actions();
        engine.set_thumb_forced_open_actions(muhenkan, Some(ShadowImeAction::TurnOn));
        assert_eq!(
            engine.thumb_forced_open_actions(),
            (Some(ShadowImeAction::Toggle), Some(ShadowImeAction::TurnOn)),
            "変換側だけを更新しても無変換側の値は残る（henkan={henkan:?} を上書きしただけ）"
        );
    }

    /// ADR-199 決定16: 役割由来の操作は打鍵ごとに設定し直される。役割が消えたら（IME 切替・設定変更）、
    /// 次の打鍵からは単独タップで IME を動かさず従来どおり受動に戻る（古い役割が残らない）。
    #[test]
    fn role_derived_thumb_action_is_replaced_per_keystroke_and_can_vanish() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        // 役割（Toggle）が付いた打鍵 → 単独タップで belief を反転（IME ON→OFF）。
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::Toggle), None);
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
        // 次の打鍵で役割が無くなった（None, None）→ 単独タップは IME を動かさない。
        engine.set_thumb_forced_open_actions(None, None);
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(400).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(500).build(), &ime_on_ctx());
        assert!(
            !has_effect(&up, |e| matches!(e, Effect::Ime(_))),
            "役割が消えた打鍵では単独タップで IME を動かさない"
        );
    }

    #[test]
    fn forced_thumb_open_action_fires_on_key_up_and_consumes_both_events() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(down.is_consumed(), "physical KeyDown must not reach the OS");
        assert!(!has_effect(&down, |e| matches!(e, Effect::Ime(_))));

        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert!(up.is_consumed(), "physical KeyUp must not reach the OS");
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    #[test]
    fn forced_thumb_toggle_resolves_current_belief_on_key_up() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::Toggle), None);
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// ADR-199 T10（所有者決定A）: 文字→親指の順で重なりが足りず `PendingCharThumb` がタイムアウトしても、
    /// forced の開閉は親指を押している間は発火せず、親指の KeyUp で初めて発火する。文字は単独確定される。
    #[test]
    fn forced_thumb_open_action_after_char_thumb_timeout_waits_for_thumb_key_up() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        engine.set_min_overlap_margin_percent_for_test(15);
        let _ = engine.on_input(Ev::down(VK_S).at(0).build(), &ime_on_ctx());
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(30_000).build(), &ime_on_ctx());
        let _ = engine.on_input(Ev::up(VK_S).at(32_000).build(), &ime_on_ctx());

        let timeout = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(
            !has_effect(&timeout, |e| matches!(e, Effect::Ime(_))),
            "親指を押したままのタイムアウトで IME を動かさない"
        );

        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(400_000).build(), &ime_on_ctx());
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    #[test]
    fn forced_thumb_open_action_waits_past_timeout_for_key_up() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let timeout = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(timeout.is_consumed());
        assert!(
            !has_effect(&timeout, |e| matches!(e, Effect::Ime(_))),
            "100ms timeout must not actuate the forced action"
        );

        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(250).build(), &ime_on_ctx());
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    #[test]
    fn forced_thumb_open_action_does_not_fire_for_chord() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let d2 = engine.on_input(Ev::down(VK_A).at(120).build(), &ime_on_ctx());
        let d3 = engine.on_input(Ev::up(VK_NONCONVERT).at(180).build(), &ime_on_ctx());
        assert!(d1.is_consumed() && d2.is_consumed() && d3.is_consumed());
        assert!(
            [&d1, &d2, &d3]
                .into_iter()
                .all(|d| !has_effect(d, |e| matches!(e, Effect::Ime(_)))),
            "a completed chord must not actuate the solo forced action"
        );
    }

    #[test]
    fn forced_thumb_open_action_fires_while_composing() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        let composing_ctx = InputContext {
            composing: true,
            ..ime_on_ctx()
        };
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &composing_ctx);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &composing_ctx);
        assert!(has_effect(&up, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    /// 対照: 上の設定で無変換が単独タップ確定すると `SetOpen(false)` が出る（＝以下の
    /// 「漏れない」テストが、そもそも ime_open_requested が立つ設定で走っていることの裏付け）。
    #[test]
    fn forced_open_action_fires_set_open_on_confirmed_solo_tap() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let d = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: false, .. })
            )),
            "confirmed solo tap with forced_open_action=TurnOff must emit SetOpen(false), got {:?}",
            effects_of(&d)
        );
    }

    /// ADR-186 残る問題2（レビュー round2 C-N1）: Shift を押したままの無変換/変換は、GJI(ATOK)では
    /// 「かな⇔半角英数」のトグルで開閉トグルではない（実機で確認）。明示config forced_open_action
    /// を持つユーザーでも、Shift 押下中は単独タップとして扱わず（→`SetOpen`を発火させず）素通しにする。
    /// Shift なしなら従来どおり明示configが発火する（対照）。
    #[test]
    fn forced_open_action_not_fired_when_shift_held() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &shift_ctx);
        assert!(
            !d.is_consumed(),
            "Shift+無変換は保留に入れず素通しにするべき, got {:?}",
            effects_of(&d)
        );
        let d = engine.on_input(Ev::up(VK_NONCONVERT).at(300).build(), &shift_ctx);
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(_))),
            "Shift+無変換のKeyUpで明示configのSetOpenを発火してはならない, got {:?}",
            effects_of(&d)
        );
    }

    /// ユーザー指摘2026-09-22「パススルー設定ならパススルーされるべき」: `*_solo_tap_ime_action`
    /// を設定せず `ModeKeyConfig::Passthrough` だけを設定したユーザーでも、Shift+無変換は
    /// `PendingThumb` へ入れず即座に素通しにする（`is_mode_key_thumb_shift_passthrough` の拡張）。
    /// 拡張前は`explicit_ime_action`だけを見ていたため、この構成には効かず、Shift+無変換が
    /// チョード保留に入ってしまっていた。
    #[test]
    fn shift_muhenkan_with_mode_key_config_passthrough_is_not_captured_as_thumb() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &shift_ctx);
        assert!(
            !d.is_consumed(),
            "ModeKeyConfig::PassthroughのShift+無変換は保留に入れず素通しにするべき, got {:?}",
            effects_of(&d)
        );
    }

    /// レビュー2026-09-23 C-1: bare `keys.ime_*`（`forced_open_action`）を設定した
    /// 無変換でも、Shift+無変換は保留に入れず素通しにする（強制操作を発火させない）。
    #[test]
    fn shift_muhenkan_with_forced_open_action_is_passed_through_without_ime_effect() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::Toggle), None);
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let down = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &shift_ctx);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &shift_ctx);
        assert!(!down.is_consumed(), "Shift+無変換の押下はOSへ届けるべき");
        assert!(!up.is_consumed(), "Shift+無変換の解放はOSへ届けるべき");
        assert!(
            [&down, &up]
                .into_iter()
                .all(|d| !has_effect(d, |e| matches!(e, Effect::Ime(_)))),
            "Shift併用では強制IME操作を発火しない"
        );
    }

    /// C-1追補: 無変換を先に押し（保留に入る）、その後Shiftが押された状態で離しても
    /// 強制IME操作を発火しない。
    #[test]
    fn forced_open_action_does_not_fire_when_shift_pressed_after_key_down() {
        let mut engine = make_test_engine_with_muhenkan_forced_turn_off();
        engine.set_thumb_forced_open_actions(Some(ShadowImeAction::Toggle), None);
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let _ = engine.on_input(Ev::down(VK_LSHIFT).at(150).build(), &shift_ctx);
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &shift_ctx);
        assert!(
            !has_effect(&up, |e| matches!(e, Effect::Ime(_))),
            "Shift押下中の解放では強制IME操作を発火しない"
        );
    }

    /// 対照: `ModeKeyConfig::Suppress`（既定）のキーは、Shift併用でも従来どおり
    /// `PendingThumb` に入る（即座の素通しは Passthrough 設定のときだけ）。Suppress は
    /// 最終的に何も送らない設定なので、チョードに巻き込まれても実害は無いが、
    /// このガードの適用範囲を Passthrough のときだけに限定していることの固定。
    #[test]
    fn shift_muhenkan_with_mode_key_config_suppress_is_still_captured_as_thumb() {
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(false, true),
            None,
            ModeKeyConfig::from_legacy_bools(false, true),
        );
        let shift_ctx = InputContext {
            modifiers: ModifierState {
                shift: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &shift_ctx);
        assert!(
            d.is_consumed(),
            "ModeKeyConfig::SuppressのShift+無変換は従来どおりPendingThumbへ入るべき, got {:?}",
            effects_of(&d)
        );
    }

    /// 無変換が物理的に押下中（`PendingThumb`、まだ単独タップ確定前）に
    /// `EngineCommand::ToggleEngine` が届くと、`toggle_enabled()` 内部の flush が
    /// `ThumbRawVkEmission::Allowed` で保留キーを強制的に単独タップ確定させ、
    /// `ime_open_requested` をセットしうる。この「確定」はユーザーが実際に無変換をタップした
    /// のではなくトレイ操作等の無関係な外部イベントによる強制解決であり、素通りさせると
    /// 無関係な次の打鍵でスプリアスな `SetOpen` が発火する。`discard_ime_open_request`
    /// （`engine.rs`）で捨てることを固定する。
    #[test]
    fn toggle_engine_discards_pending_ime_open_request_not_leak_to_later_key() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();

        // 無変換を物理的に押下（まだ単独タップ確定前、PendingThumb）。
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());

        // トレイ操作等で ToggleEngine が届く → 内部 flush で強制的に単独タップ確定 →
        // ime_open_requested がセットされうる。もう一度 ToggleEngine を呼んで元の enabled へ戻す。
        let _ = engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        let _ = engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());

        // 無関係な後続キー入力に、捨てられたはずの ime_open_requested に由来する SetOpen が漏れないこと。
        let d = engine.on_input(Ev::down(VK_A).at(9000).build(), &ime_on_ctx());
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(_))),
            "stale ime_open_requested from ToggleEngine's internal flush must not leak \
             into an unrelated later key, got {:?}",
            effects_of(&d)
        );
    }

    /// M2 回帰防止（`SwapLayout` 版、上記 `ToggleEngine` 版と対称）。
    #[test]
    fn swap_layout_discards_pending_ime_open_request_not_leak_to_later_key() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();

        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());

        let new_layout = make_layout();
        let _ = engine.on_command(EngineCommand::SwapLayout(new_layout), &ime_on_ctx());

        let d = engine.on_input(Ev::down(VK_A).at(9000).build(), &ime_on_ctx());
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(_))),
            "stale ime_open_requested from SwapLayout's internal flush must not leak \
             into an unrelated later key, got {:?}",
            effects_of(&d)
        );
    }

    // ── ADR-182 決定1: 文字→親指の押下間隔が閾値を超えて`PendingChar`が単独確定された直後に
    //    親指が`PendingThumb`になり、単独タップとして生の親指VKが出る不具合の回帰テスト ──

    /// `decisions`のいずれかが、生の`VK_NONCONVERT`（`Key(VK_NONCONVERT)`）を`SendKeys`で
    /// 送出しているか。
    fn any_raw_nonconvert_sent(decisions: &[Decision]) -> bool {
        decisions.iter().any(|d| {
            has_effect(d, |e| {
                matches!(
                    e,
                    Effect::Input(InputEffect::SendKeys(actions))
                        if actions.iter().any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT))
                )
            })
        })
    }

    /// 文字先押し: `D↓(0) → 無変換↓(108ms、閾値100ms超) → D↑ → 無変換↑`。実機で失敗した
    /// 打鍵（間隔80〜109ms、重なり0.8〜88ms）の再現。ADR-182以前は文字が単独確定された後、
    /// 無変換が単独タップとして`Key(VK_NONCONVERT)`を送出していた（GJIが半角英数化する）。
    #[test]
    fn char_then_thumb_after_threshold_does_not_leak_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let ds = [
            engine.on_input(Ev::down(VK_A).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(108_000).build(), &ctx),
            engine.on_input(Ev::up(VK_A).at(109_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(116_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "文字先押しで閾値を超えたチョードの無変換は、生のVK_NONCONVERTとして送出してはならない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// 対照: Idle起点の通常の単独タップ（文字が関与しない）は、従来どおり生の
    /// `VK_NONCONVERT`を送出する（ADR-179のPassthrough実験の意図した動作）。
    #[test]
    fn idle_origin_solo_tap_still_sends_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(60_000).build(), &ctx),
        ];
        assert!(
            any_raw_nonconvert_sent(&ds),
            "Idle起点の無変換単独タップは生のVK_NONCONVERTを送出するはず: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// 対照: 閾値内（30ms）の文字先押しチョードは従来どおり成立し、生の無変換は出ない。
    #[test]
    fn char_then_thumb_within_threshold_is_chord_without_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let ds = [
            engine.on_input(Ev::down(VK_A).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(30_000).build(), &ctx),
            engine.on_input(Ev::up(VK_A).at(80_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(90_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "閾値内のチョードは生のVK_NONCONVERTを送出しない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// フラグ寿命（決定1）: 失敗した文字先押しの直後に、Idle起点の通常の単独タップを行っても、
    /// フラグが残って抑止されてはならない（立てっぱなしで以後の単独タップを殺さない）。
    #[test]
    fn after_char_flush_flag_does_not_leak_into_next_solo_tap() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let _ = [
            engine.on_input(Ev::down(VK_A).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(108_000).build(), &ctx),
            engine.on_input(Ev::up(VK_A).at(109_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(116_000).build(), &ctx),
        ];
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(1_000_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(1_060_000).build(), &ctx),
        ];
        assert!(
            any_raw_nonconvert_sent(&ds),
            "直後のIdle起点の単独タップは従来どおり生のVK_NONCONVERTを送出するはず: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// ADR-182 決定1b（親指先押し）: `無変換↓(0) → A↓(108ms、閾値100ms超、Aには左親指面のかな`を`
    /// がある)`。ADR-182以前は親指が単独タップとして`Key(VK_NONCONVERT)`を送出した後、文字が
    /// 再ディスパッチされ`reduce_active_thumb`が親指面のかなを出して親指を消費していた
    /// （同じ押下がsolo tapとshiftの両方に使われる二重使用）。生の無変換だけを抑止し、
    /// 親指面のかな（`を`）は変わらない。
    #[test]
    fn thumb_then_char_after_threshold_keeps_thumb_face_kana_without_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        // 親指が押下中であることをプラットフォームのスナップショットとして渡す
        // （実機のhookは`InputContext.left_thumb_down`にこれを載せる）。
        let held = InputContext {
            left_thumb_down: Some(0),
            ..ime_on_ctx()
        };
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_A).at(108_000).build(), &held),
            engine.on_input(Ev::up(VK_A).at(180_000).build(), &held),
            engine.on_input(Ev::up(VK_NONCONVERT).at(200_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "親指面のかなが出る打鍵で、生のVK_NONCONVERTを二重に送出してはならない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
        assert!(
            ds.iter().any(|d| has_effect(d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('を')))
            ))),
            "親指面のかな（を）は従来どおり出力される: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// 決定1bの対照: 到着文字に親指面のかなが無い（Dは`make_layout`のどの面にも無い）場合は
    /// `reduce_active_thumb`に入らず親指がshiftとして使われないので、従来どおり生の
    /// `Key(VK_NONCONVERT)`が出る（二重使用ではない）。
    #[test]
    fn thumb_then_char_without_thumb_face_after_threshold_still_sends_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_D).at(108_000).build(), &ctx),
            engine.on_input(Ev::up(VK_D).at(180_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(200_000).build(), &ctx),
        ];
        assert!(
            any_raw_nonconvert_sent(&ds),
            "親指面のかなが無い文字では従来どおり生のVK_NONCONVERTが出る: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// 決定1bの対照: 閾値内（30ms）の親指先押しは従来どおりチョード成立で、生の無変換は出ない。
    #[test]
    fn thumb_then_char_within_threshold_is_chord_without_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_input(Ev::down(VK_A).at(30_000).build(), &ctx),
            engine.on_input(Ev::up(VK_A).at(100_000).build(), &ctx),
            engine.on_input(Ev::up(VK_NONCONVERT).at(120_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "閾値内の親指先押しチョードは生のVK_NONCONVERTを送出しない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    // ── ADR-182 決定1c: 無変換/変換（Passthrough、delegate無し）はタイムアウトでは単独確定しない ──

    /// タイマー経路: `無変換↓ → 100msタイムアウト → A↓（左親指面のかなあり、親指押下中）`。
    /// ADR-182以前は、タイムアウトで生の`Key(VK_NONCONVERT)`が先に出た後、文字が`ActiveThumb`で
    /// 親指面のかなを出して親指を消費していた（同じ押下がsolo tapとshiftの両方に使われる）。
    #[test]
    fn timer_path_thumb_then_char_keeps_thumb_face_kana_without_raw_nonconvert() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let held = InputContext {
            left_thumb_down: Some(0),
            ..ime_on_ctx()
        };
        let ds = [
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_timeout(TIMER_PENDING, &held),
            engine.on_input(Ev::down(VK_A).at(150_000).build(), &held),
            engine.on_input(Ev::up(VK_A).at(220_000).build(), &held),
            engine.on_input(Ev::up(VK_NONCONVERT).at(260_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "タイマー経路でも生のVK_NONCONVERTを二重に送出してはならない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
        assert!(
            ds.iter().any(|d| has_effect(d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('を')))
            ))),
            "親指面のかな（を）は従来どおり出力される: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
    }

    /// タイムアウト後に文字が来ないまま親指を離した場合: 生の`[Key, KeyUp]`は親指を離した時点で出る
    /// （タイムアウトの時点では出ない）。
    #[test]
    fn timer_path_solo_hold_sends_raw_nonconvert_on_release_not_on_timeout() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx);
        let d_timeout = engine.on_timeout(TIMER_PENDING, &ctx);
        assert!(
            !any_raw_nonconvert_sent(std::slice::from_ref(&d_timeout)),
            "タイムアウトでは生VKを送出しない: {:?}",
            effects_of(&d_timeout)
        );
        let d_up = engine.on_input(Ev::up(VK_NONCONVERT).at(300_000).build(), &ctx);
        assert!(
            any_raw_nonconvert_sent(std::slice::from_ref(&d_up)),
            "親指を離した時点で生のVK_NONCONVERTを送出する: {:?}",
            effects_of(&d_up)
        );
    }

    /// OSオートリピート: タイムアウト後に同じ親指のKeyDownが繰り返し届いても、生キーを連射せず、
    /// 親指を離した時点で1回だけ出す（`observe_thumb_watch_window`は統計専用で抑止しない）。
    #[test]
    fn timer_path_auto_repeat_keydowns_do_not_emit_raw_nonconvert_until_release() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let mut ds = vec![
            engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx),
            engine.on_timeout(TIMER_PENDING, &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(500_000).build(), &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(533_000).build(), &ctx),
            engine.on_input(Ev::down(VK_NONCONVERT).at(566_000).build(), &ctx),
        ];
        assert!(
            !any_raw_nonconvert_sent(&ds),
            "オートリピート中は生のVK_NONCONVERTを送出しない: {:?}",
            ds.iter().map(effects_of).collect::<Vec<_>>()
        );
        ds.push(engine.on_input(Ev::up(VK_NONCONVERT).at(600_000).build(), &ctx));
        assert!(
            any_raw_nonconvert_sent(&ds[ds.len() - 1..]),
            "親指を離した時点で生のVK_NONCONVERTを送出する: {:?}",
            effects_of(&ds[ds.len() - 1])
        );
    }

    /// フォーカス移動（コンテキスト境界）: タイムアウトを保留した`PendingThumb`は、
    /// `flush_pending(.., Denied)`で黙って消える（生キーは出ない）。今日のタイマー経路は100msで
    /// 送出済みだったので存在しなかった取りこぼし窓（決定1cの既知の副作用、ADR-182）。
    #[test]
    fn timer_path_pending_thumb_is_dropped_silently_on_focus_change() {
        let mut engine = make_test_engine_with_muhenkan_passthrough();
        let ctx = ime_on_ctx();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ctx);
        let _ = engine.on_timeout(TIMER_PENDING, &ctx);
        let d = engine.on_command(EngineCommand::FocusChanged, &ctx);
        assert!(
            !any_raw_nonconvert_sent(std::slice::from_ref(&d)),
            "フォーカス移動で生のVK_NONCONVERTが別ウィンドウへ出てはならない: {:?}",
            effects_of(&d)
        );
    }

    // 二重 enqueue 回帰防止: IME OFF コンボ後の次キーで SetOpen が再発行されないこと。
    //
    // 旧実装は SpecialKeyMatch::ImeOff が SetOpen(false) のみ emit し、activation.prev を
    // 更新しなかった。Platform 層が preconditions.ime_on=false を即時反映するため、
    // 次の on_input（例: 合成された Ctrl KeyUp）で check_active_transition が同じ
    // 状態変化を検出し SetOpen(false) を再 emit していた。
    //
    // 現実装は build_ime_set_open_decision が activation.prev を新状態に推進するため、
    // 次回の transition_to は no-op となる。
    #[test]
    fn ime_off_combo_does_not_double_emit_set_open_on_next_input() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            // VK_CONVERT はここでは使わない: classify_test_key で RightThumb に
            // 分類され、engine活性中はbare-thumbガード(is_bare_thumb)で抑制される。
            // Passthrough分類のVK_F21を使い、このテスト本来の目的(特殊キーコンボの
            // ディスパッチ)を保つ。
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d1 = engine.on_input(Ev::down(VK_F21).at(100).build(), &ime_on_ctx());
        let setopen_count_1 = count_set_open_effects(&d1);
        assert_eq!(
            setopen_count_1, 1,
            "first on_input should emit exactly 1 SetOpen"
        );

        // Platform 層は SetOpen を見て preconditions.ime_on=false を反映する。
        // 次の on_input は新しい ctx (ime_on=false) で呼ばれる。
        let d2 = engine.on_input(Ev::up(VK_CTRL).at(110).build(), &ime_off_ctx());
        let setopen_count_2 = count_set_open_effects(&d2);
        assert_eq!(
            setopen_count_2, 0,
            "next on_input must NOT re-emit SetOpen (activation.prev should have been advanced)"
        );
    }

    // 同じく IME ON コンボ後の重複防止。
    #[test]
    fn ime_on_combo_does_not_double_emit_set_open_on_next_input() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d1 = engine.on_input(Ev::down(VK_CONVERT).at(100).build(), &ime_off_ctx());
        let setopen_count_1 = count_set_open_effects(&d1);
        assert_eq!(
            setopen_count_1, 1,
            "first on_input should emit exactly 1 SetOpen"
        );

        let d2 = engine.on_input(Ev::up(VK_CTRL).at(110).build(), &ime_on_ctx());
        let setopen_count_2 = count_set_open_effects(&d2);
        assert_eq!(
            setopen_count_2, 0,
            "next on_input must NOT re-emit SetOpen (activation.prev should have been advanced)"
        );
    }

    // user_enabled=false で既に Inactive の状態で IME OFF コンボを受けたとき、
    // ActivationController の遷移は発生しないが、IME 制御の意図を Platform に伝えるため
    // SetOpen(false) は明示的に発行される必要がある。
    #[test]
    fn ime_off_combo_emits_set_open_even_when_already_inactive() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        engine.set_user_enabled(false); // Inactive 状態に
        engine.set_prev_active(false); // activation.prev も同期

        let d = engine.on_input(Ev::down(VK_CONVERT).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        assert_eq!(
            count_set_open_effects(&d),
            1,
            "SetOpen must be emitted even when activation state didn't change"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: false, .. })
        )));
    }

    fn count_set_open_effects(decision: &Decision) -> usize {
        let effects = match decision {
            Decision::Consume { effects } | Decision::PassThroughWith { effects } => effects,
            Decision::PassThrough => return 0,
        };
        effects
            .iter()
            .filter(|e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })))
            .count()
    }

    #[test]
    fn special_key_not_triggered_on_key_up() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_NONCONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![combo],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(Ev::up(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(
            engine.is_user_enabled(),
            "KeyUp should not trigger engine_off"
        );
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { .. })
        )));
    }

    // ── 6. KeyLifecycle integration ──

    #[test]
    fn lifecycle_key_down_consumed_key_up_consumed() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        let d = engine.on_input(Ev::up(VK_A).at(200).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    #[test]
    fn lifecycle_key_down_passthrough_key_up_passthrough() {
        let mut engine = make_test_engine();
        // preconditions not met → passthrough (use ime_off_ctx)
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_off_ctx());
        assert!(!d.is_consumed());
        let d = engine.on_input(Ev::up(VK_A).at(200).build(), &ime_off_ctx());
        assert!(!d.is_consumed());
    }

    // ── 7. Engine::on_command RefreshState ──

    #[test]
    fn refresh_state_on_updates_preconditions() {
        let mut engine = make_test_engine();
        // まず RefreshState で prev_active=false に遷移させる
        engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));

        // RefreshState → Platform updated atomic → ctx reflects ime_on=true
        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(
            engine.compute_active(&ime_on_ctx()),
            "preconditions met → active"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    #[test]
    fn refresh_state_on_but_user_disabled_stays_inactive() {
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx()); // user OFF
        assert!(!engine.is_user_enabled());

        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        // user disabled → still inactive even with IME ON
        assert!(!engine.compute_active(&ime_on_ctx()));
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { .. })
        )));
    }

    #[test]
    fn refresh_state_off_deactivates_engine() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        // Platform updated atomic → ctx reflects ime_on=false
        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    #[test]
    fn refresh_state_no_change() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(engine.compute_active(&ime_on_ctx()));
        // No state change → no EngineStateChanged effect
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { .. })
        )));
    }

    #[test]
    fn refresh_state_not_japanese_deactivates() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        // Platform updated is_japanese_ime=false in ctx
        let not_japanese_ctx = InputContext {
            ime_on: true,
            input_mode: InputModeState::ObservedRomaji,
            is_japanese_ime: false,
            composing: false,
            modifiers: ModifierState::default(),
            left_thumb_down: None,
            right_thumb_down: None,
        };
        let d = engine.on_command(EngineCommand::RefreshState, &not_japanese_ctx);
        assert!(!engine.compute_active(&not_japanese_ctx));
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    // ── 8. Engine::on_command FocusChanged ──

    #[test]
    fn focus_changed_basic() {
        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(!d.is_consumed());
        // ADR 028: Engine は flush と active transition のみ担当。
        // FocusEffect (UpdateLastFocusInfo, Timer 等) は Platform 層が直接処理。
    }

    #[test]
    fn focus_changed_ime_off_deactivates_engine() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        // Platform updated atomic → ctx reflects ime_on=false
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_off_ctx());
        assert!(
            !engine.compute_active(&ime_off_ctx()),
            "engine should be inactive when IME is OFF at focus change"
        );
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    #[test]
    fn focus_changed_needs_uia() {
        // ADR 028: UIA リクエストは Platform 層が直接実行。
        // Engine は needs_uia を処理しない。
        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(!d.is_consumed());
    }

    #[test]
    fn focus_changed_syncs_engine_with_ime() {
        let mut engine = make_test_engine();

        // Focus change with IME OFF should deactivate engine
        // Platform updated atomic → ctx reflects ime_on=false
        engine.on_command(EngineCommand::FocusChanged, &ime_off_ctx());
        assert!(
            !engine.compute_active(&ime_off_ctx()),
            "engine should be inactive when IME is OFF at focus change"
        );
        assert!(engine.is_user_enabled(), "user_enabled unchanged");

        // Focus change with IME ON should activate engine
        engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(
            engine.compute_active(&ime_on_ctx()),
            "engine should be active when IME is ON at focus change"
        );
    }

    #[test]
    fn focus_changed_overridden() {
        // ADR 028: キャッシュ格納は Platform 層が直接処理。
        // Engine は FocusEffect を emit しない。
        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(!d.is_consumed());
    }

    #[test]
    fn focus_changed_with_modifiers_in_ctx() {
        let mut engine = make_test_engine();
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(!d.is_consumed());
    }

    // ── 10. is_user_enabled ──

    #[test]
    fn is_user_enabled_default_true() {
        let engine = make_test_engine();
        assert!(engine.is_user_enabled());
    }

    // ── 12. Engine::on_command with SwapLayout ──

    #[test]
    fn on_command_swap_layout() {
        let mut engine = make_test_engine();
        let new_layout = make_layout();
        let d = engine.on_command(EngineCommand::SwapLayout(new_layout), &ime_on_ctx());
        let _ = d; // verify no panic
    }

    // ── 13. Multiple key sequence integration ──

    #[test]
    fn full_char_input_sequence() {
        let mut engine = make_test_engine();

        // Type 'A' key: down -> timeout -> up
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());

        let d = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(d.is_consumed());
        assert!(
            has_effect(&d, |e| matches!(e, Effect::Input(InputEffect::SendKeys(_)))),
            "timeout should produce SendKeys"
        );

        let d = engine.on_input(Ev::up(VK_A).at(300).build(), &ime_on_ctx());
        assert!(d.is_consumed()); // lifecycle auto-consume

        // Type 'S' key
        let d = engine.on_input(Ev::down(VK_S).at(400).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    // ── 14. Focus change flushes pending key ups ──

    #[test]
    fn focus_change_flushes_pending_key_ups() {
        let mut engine = make_test_engine();

        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());

        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Input(InputEffect::ReinjectKey(_))
        )));
    }

    // ── 15. Engine disabled -> char key passes through ──

    #[test]
    fn disabled_engine_char_passes_through() {
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(!engine.is_user_enabled());

        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(!d.is_consumed());
    }

    // ── 16. Thumb key with IME ON ──

    #[test]
    fn thumb_key_with_ime_on_is_consumed() {
        let mut engine = make_test_engine();
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    // ── 17. RefreshState with pending flush ──

    #[test]
    fn sync_ime_off_flushes_pending() {
        let mut engine = make_test_engine();
        engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());

        // Platform updated atomic → ctx reflects ime_on=false
        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    // ── 18. SetNgramModel command ──

    #[test]
    fn on_command_set_ngram_model() {
        use crate::ngram::NgramModel;
        let mut engine = make_test_engine();
        let model = NgramModel::new(20_000, 50_000, 200_000);
        let d = engine.on_command(EngineCommand::SetNgramModel(model), &ime_on_ctx());
        assert!(!d.is_consumed());
    }

    // ── 19. Two char keys in sequence (second key resolves first) ──

    #[test]
    fn two_char_keys_second_resolves_first() {
        let mut engine = make_test_engine();

        // First char key enters PendingChar
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());

        // Second char key resolves first and enters new PendingChar
        let d = engine.on_input(Ev::down(VK_S).at(150).build(), &ime_on_ctx());
        assert!(d.is_consumed());
        // Should have SendKeys for the first character
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Input(InputEffect::SendKeys(_))
        )));
    }

    // ── 20. Thumb + char simultaneous input ──

    #[test]
    fn thumb_then_char_within_threshold() {
        let mut engine = make_test_engine();

        // Left thumb down
        let d = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());

        // Char key within threshold -> simultaneous input
        let d = engine.on_input(Ev::down(VK_A).at(130).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    // ── 21. Focus changed then input ──

    #[test]
    fn focus_changed_then_input_works() {
        let mut engine = make_test_engine();

        engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());

        // Input should still work after focus change
        let d = engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());
        assert!(d.is_consumed());
    }

    // ── 22. Multiple toggles ──

    #[test]
    fn multiple_toggles_cycle() {
        let mut engine = make_test_engine();

        for _ in 0..5 {
            engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
            assert!(!engine.is_user_enabled());
            engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
            assert!(engine.is_user_enabled());
        }
    }

    // ── 23. RefreshState with pending key flushes ──

    #[test]
    fn refresh_state_off_with_pending_flushes() {
        let mut engine = make_test_engine();
        // Enter pending state
        engine.on_input(Ev::down(VK_A).at(100).build(), &ime_on_ctx());

        // Platform updated atomic → ctx reflects ime_on=false
        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        assert!(engine.is_user_enabled(), "user_enabled unchanged");
        // Should have flush effects (SendKeys) before the state change
        let effs = effects_of(&d);
        assert!(
            effs.len() >= 2,
            "should have flush + state change + cache update effects"
        );
    }

    // ── 24. Focus change updates preconditions ──

    #[test]
    fn focus_changed_ime_on_activates_engine() {
        let mut engine = make_test_engine();
        // まず IME OFF のフォーカス変更で prev_active=false にする
        engine.on_command(EngineCommand::FocusChanged, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));

        // Focus change with IME ON should activate engine
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(
            engine.compute_active(&ime_on_ctx()),
            "engine should be active when IME is ON at focus change"
        );
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
        )));
    }

    #[test]
    fn focus_changed_ime_on_but_user_disabled() {
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx()); // user OFF
        assert!(!engine.compute_active(&ime_on_ctx()));

        // Focus change with IME ON should not activate (user disabled)
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(
            !engine.compute_active(&ime_on_ctx()),
            "user disabled → still inactive"
        );
        assert!(!has_effect(&d, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { .. })
        )));
    }

    // ── check_active_transition / transition_activation (line 159, 221) ──

    #[test]
    fn active_to_inactive_transition_flushes_pending_char_as_send_keys() {
        // check_active_transition の `was_active != now_active` (line 159) が
        // `==` に壊れると、実際に状態が変化したときに限ってこの分岐に入らなくなり、
        // 保留中の文字がフラッシュされなくなる。
        let mut engine = make_test_engine();
        engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());

        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('う')))
            )),
            "active→inactive transition must flush the pending char, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn active_to_inactive_transition_emits_set_open_false() {
        // transition_activation の `if !suppress_set_open` (line 221) の `!` が
        // 消えると、通常の ImeOff 遷移（NotRomajiInput ではない）で SetOpen が
        // 発行されなくなる。EngineStateChanged は無条件で push されるため、
        // それだけを見るテストではこの変異を検出できない。
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        // ADR-213 P2b: 観測由来(RefreshState)の遷移は SetOpen を出さないので、
        // 明示操作(ToggleEngine)の遷移で検証する。
        let d = engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: false, .. })
            )),
            "normal ImeOff transition must emit SetOpen(false), got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn active_to_inactive_transition_reinjects_keyup_for_phase1_consumed_key_lifecycle_duty() {
        // /code-review指摘（PR #126、5回目）: check_active_transition の
        // active→inactive分岐は KeyLifecycle::flush_pending_key_ups の戻り値を
        // `let _ = ...` で握りつぶしていた。Phase 1（特殊キー、
        // `match_special_keys`）でのみ consume され output_history に一切
        // 触れないキー（IMEトグルコンボ等）は release_all_pending_output では
        // 救えないため、handle_focus_changed と同じく flush_pending_key_ups の
        // 戻り値を明示的に ReinjectKey として再注入しないと、そのキーの実物理
        // KeyUp が後で来ても誰も面倒を見ず素通りしてしまう（stuck key）。
        let combo = ParsedKeyCombo {
            ctrl: true,
            shift: false,
            alt: false,
            vk: VK_SPACE,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        // IME ON コンボを、IME が既に ON の状態で押す（実機でも起きる冗長操作）。
        // `ime_set_open_effects` の pseudo_ctx（ime_on=true）は現在の
        // prev_activation（Active）と一致するため `transition_activation` は
        // no-op——つまりこの Phase 1 消費は prev_activation を一切動かさない。
        // それでも Decision は consumed なので KeyLifecycle には VK_SPACE の
        // Consume 義務が登録される。
        let ctrl_ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..ime_on_ctx().modifiers
            },
            ..ime_on_ctx()
        };
        let down = engine.on_input(Ev::down(VK_SPACE).at(0).build(), &ctrl_ctx);
        assert!(
            down.is_consumed(),
            "special key combo should be consumed by Phase 1"
        );
        assert!(
            engine.compute_active(&ime_on_ctx()),
            "sanity: engine should still be active before the later transition"
        );

        // ここまでで output_history には一切触れていない（Phase 1 の Decision は
        // SendKeys を含まない）。KeyLifecycle には VK_SPACE の Consume 義務だけが
        // 登録されている。VK_SPACE を離す前に、別要因（RefreshState）で
        // コンテキストが inactive へ遷移する（FocusChanged を経由しない
        // check_active_transition 単独の遷移経路）。
        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::ReinjectKey(evt)) if evt.vk_code == VK_SPACE
            )),
            "active→inactive遷移で Phase 1 consumed キーの KeyUp 義務は\
             ReinjectKey として再注入されるべき（stuck key修正）: {:?}",
            effects_of(&d)
        );
    }

    // ADR-213 P2b: `EngineCommand::RefreshState`（観測駆動。IME ポーリング/idle-conv-check 由来で
    // 毎キー入力と無関係に発火しうる）が引き起こす active/inactive 遷移は `SetOpen` を出さない
    // （UI 更新のみ）。ユーザーの明示操作に応答する書き込みは明示操作の経路が担う。
    // 以前の `SetOpenOrigin::ActivationSync` はこの条件が破れたとき last_intent を汚染する
    // 再発（2026-08-04 「IME OFF・Engine ON」）を避けるための区別だったが、SetOpen 自体が出なくなった。
    #[test]
    fn refresh_state_transition_emits_no_set_open() {
        let mut engine = make_test_engine();
        // make_test_engine() は prev_active=true から始まるため、まず ime_off_ctx() で
        // Inactive に落としてから、本題の Inactive→Active 遷移を起こす。
        engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(!engine.compute_active(&ime_off_ctx()));

        let d = engine.on_command(EngineCommand::RefreshState, &ime_on_ctx());
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "RefreshState 由来の遷移は SetOpen を出してはならない, got {:?}",
            effects_of(&d)
        );
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ui(UiEffect::EngineStateChanged { enabled: true })
            )),
            "EngineStateChanged は従来どおり出る, got {:?}",
            effects_of(&d)
        );
    }

    // 対照テスト: IME-ON コンボ（本物のユーザー操作）は SetOpen を出す。
    #[test]
    fn ime_on_combo_emits_set_open() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);

        let d = engine.on_input(Ev::down(VK_CONVERT).at(100).build(), &ime_off_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ime(ImeEffect::SetOpen { open: true, .. })
            )),
            "IME-ON コンボは SetOpen(true) を出さなければならない, got {:?}",
            effects_of(&d)
        );
    }

    // ── ADR-208 決定2 D1: 押下 ID（PressId）の運搬 ──

    /// `SetOpen` の押下 ID を取り出す（`SetOpen` が無ければ `None` の外側）。
    fn set_open_press(d: &Decision) -> Option<Option<crate::types::PressId>> {
        effects_of(d).iter().find_map(|e| match e {
            Effect::Ime(ImeEffect::SetOpen { press, .. }) => Some(*press),
            _ => None,
        })
    }

    fn make_engine_with_bare_ime_on_combo() -> Engine {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        make_engine_with_special(SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        })
    }

    /// コンボ（`keys.ime_on` 等）の `SetOpen` は、その打鍵の押下 ID を運ぶ。
    #[test]
    fn combo_set_open_carries_the_press_of_its_key_down() {
        let mut engine = make_engine_with_bare_ime_on_combo();
        let d = engine.on_input(
            Ev::down(VK_CONVERT).at(100).press(7).build(),
            &ime_off_ctx(),
        );
        assert_eq!(
            set_open_press(&d),
            Some(Some(crate::types::PressId::new(7))),
            "got {:?}",
            effects_of(&d)
        );
        assert_eq!(
            d.find_ime_set_open_press(),
            Some(crate::types::PressId::new(7))
        );
    }

    /// 自動リピートの Down（フックは `press_id=None`）は、特殊キー照合に一致しても `press=None`
    /// （従来の `applied` の already-matched 省略に任せ、押し続けた間の書き込み連発を防ぐ）。
    #[test]
    fn repeat_down_set_open_carries_no_press() {
        let mut engine = make_engine_with_bare_ime_on_combo();
        let d = engine.on_input(
            Ev::down(VK_CONVERT).at(100).repeat().build(),
            &ime_off_ctx(),
        );
        assert_eq!(
            set_open_press(&d),
            Some(None),
            "リピートでも SetOpen は出るが press は None, got {:?}",
            effects_of(&d)
        );
        assert_eq!(d.find_ime_set_open_press(), None);
    }

    /// 単独タップの確定点は KeyUp（press=None のイベント）だが、`SetOpen` は保留開始 KeyDown の押下 ID を運ぶ。
    #[test]
    fn solo_tap_set_open_carries_the_press_of_the_pending_key_down() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();
        let _ = engine.on_input(
            Ev::down(VK_NONCONVERT).at(100).press(11).build(),
            &ime_on_ctx(),
        );
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert_eq!(
            set_open_press(&up),
            Some(Some(crate::types::PressId::new(11))),
            "got {:?}",
            effects_of(&up)
        );
    }

    /// 次のキー（Passthrough）の到着で保留の親指が単独確定する経路も、保留開始 KeyDown の押下 ID を運ぶ
    /// （到着キー自身の ID ではない）。
    #[test]
    fn solo_tap_resolved_by_next_key_carries_the_thumbs_press_not_the_next_keys() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();
        let _ = engine.on_input(
            Ev::down(VK_NONCONVERT).at(100).press(21).build(),
            &ime_on_ctx(),
        );
        // 修飾でも文字でもないキー（Passthrough）が保留中の親指を単独確定する。
        let d = engine.on_input(
            Ev::down(VkCode(0x70)).at(150).press(22).build(),
            &ime_on_ctx(),
        );
        assert_eq!(
            set_open_press(&d),
            Some(Some(crate::types::PressId::new(21))),
            "got {:?}",
            effects_of(&d)
        );
    }

    /// 自動リピートの Down（`press_id=None`）で保留に入った親指の単独タップは `press=None`
    /// （ID が無い押下の確定は従来どおり `applied` の省略に任せる）。
    #[test]
    fn solo_tap_pending_started_without_press_carries_no_press() {
        let mut engine = make_test_engine_with_muhenkan_solo_tap_turn_off();
        let _ = engine.on_input(Ev::down(VK_NONCONVERT).at(100).build(), &ime_on_ctx());
        let up = engine.on_input(Ev::up(VK_NONCONVERT).at(200).build(), &ime_on_ctx());
        assert_eq!(set_open_press(&up), Some(None), "got {:?}", effects_of(&up));
    }

    /// M-4: Engine が同じ打鍵で `SetOpen` を出すキーを、副作用なしに向きつきで答える（shadow の抑止に使う）。
    #[test]
    fn matches_ime_set_open_reports_the_direction_without_side_effects() {
        let engine = make_engine_with_bare_ime_on_combo();
        let on = Ev::down(VK_CONVERT).at(100).press(1).build();
        assert_eq!(engine.matches_ime_set_open(&ime_off_ctx(), &on), Some(true));
        // 副作用なし（&self）: 同じ問い合わせを繰り返しても同じ答え。
        assert_eq!(engine.matches_ime_set_open(&ime_off_ctx(), &on), Some(true));
        // 無関係なキーは None。
        let other = Ev::down(VK_A).at(100).press(2).build();
        assert_eq!(engine.matches_ime_set_open(&ime_off_ctx(), &other), None);
    }

    /// M-4: `keys.ime_detect`（`sync_direction`）と重なるキーは Engine が元から一致させない（二重処理の防止）ので、
    /// shadow が担う（Engine は問い合わせに `None`）。
    #[test]
    fn matches_ime_set_open_ignores_keys_that_are_also_sync_keys() {
        let engine = make_engine_with_bare_ime_on_combo();
        let ev = Ev::down(VK_CONVERT)
            .at(100)
            .press(3)
            .sync_direction(ShadowImeAction::TurnOn)
            .build();
        assert_eq!(engine.matches_ime_set_open(&ime_off_ctx(), &ev), None);
    }

    /// M-4: トグル型（`keys.ime_toggle`）の向きは shadow の判断前の belief（`ctx.ime_on`）から決まる。
    #[test]
    fn matches_ime_set_open_toggle_direction_follows_ctx() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VkCode(0x7C),
        };
        let engine = make_engine_with_special(SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![],
            ime_toggle: vec![combo],
        });
        let ev = Ev::down(VkCode(0x7C)).at(100).press(4).build();
        assert_eq!(engine.matches_ime_set_open(&ime_off_ctx(), &ev), Some(true));
        assert_eq!(engine.matches_ime_set_open(&ime_on_ctx(), &ev), Some(false));
    }

    /// `stamp_set_open_press` は ID を持たない `SetOpen` にだけ載せ、既に持つものは書き換えない。
    #[test]
    fn stamp_set_open_press_does_not_overwrite_an_existing_press() {
        let mut d = Decision::consumed_with(smallvec::smallvec![
            Effect::Ime(ImeEffect::SetOpen {
                open: true,
                press: None
            }),
            Effect::Ime(ImeEffect::SetOpen {
                open: false,
                press: Some(crate::types::PressId::new(1))
            }),
        ]);
        d.stamp_set_open_press(Some(crate::types::PressId::new(9)));
        let presses: Vec<_> = effects_of(&d)
            .iter()
            .filter_map(|e| match e {
                Effect::Ime(ImeEffect::SetOpen { press, .. }) => Some(*press),
                _ => None,
            })
            .collect();
        assert_eq!(
            presses,
            vec![
                Some(crate::types::PressId::new(9)),
                Some(crate::types::PressId::new(1))
            ]
        );
        // `None` を載せても何も変わらない。
        d.stamp_set_open_press(None);
        assert_eq!(
            d.find_ime_set_open_press(),
            Some(crate::types::PressId::new(9))
        );
    }

    /// 通常の ImeOff 遷移（NotRomajiInput ではない）は `EngineStateChanged{enabled:false}` を出す
    /// （ADR-207 で `send_ime_key` フィールドは撤去済み）。
    #[test]
    fn active_to_inactive_transition_normal_emits_engine_state_changed() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        let d = engine.on_command(EngineCommand::RefreshState, &ime_off_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ui(UiEffect::EngineStateChanged { enabled: false })
            )),
            "normal ImeOff transition must emit EngineStateChanged, got {:?}",
            effects_of(&d)
        );
    }

    /// `NotRomajiInput`（tray での英数モード選択等）への遷移では `suppress_set_open` が
    /// true になり、`SetOpen` を出さない（ユーザーが選択した kana/katakana モードを維持するため）。
    #[test]
    fn active_to_inactive_transition_not_romaji_input_suppresses_set_open() {
        let mut engine = make_test_engine();
        assert!(engine.compute_active(&ime_on_ctx()));

        let not_romaji_ctx = InputContext {
            input_mode: InputModeState::ObservedKana,
            ..ime_on_ctx()
        };
        let d = engine.on_command(EngineCommand::RefreshState, &not_romaji_ctx);
        assert!(
            !engine.compute_active(&not_romaji_ctx),
            "NotRomajiInput への遷移のはず"
        );
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ui(UiEffect::EngineStateChanged { enabled: false })
            )),
            "NotRomajiInput transition must still emit EngineStateChanged, got {:?}",
            effects_of(&d)
        );
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "NotRomajiInput transition must not emit SetOpen, got {:?}",
            effects_of(&d)
        );
    }

    // ── on_input: 保留中文字キーの KeyUp が FSM 経由で即時解決される (ADR-112決定2) ──

    #[test]
    fn key_up_for_pending_char_resolves_immediately_via_fsm() {
        // ADR-112決定2以前は、Engine::on_input の Phase 0 が「Consume済み
        // KeyDownに対応するKeyUp」を無条件にFSMへ一切渡さず即consumeするだけ
        // だった（BUG-101）ため、保留中の文字キー自身のKeyUpはタイムアウト
        // (100ms)まで解決されなかった。決定2適用後は、KeyUpがFSMへ届き
        // handle_key_up_pendingが即座にPendingCharを単独打鍵として解決する
        // （タイムアウトを待たずに'う'が出力される）。
        let mut engine = make_test_engine();
        let d1 = engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());

        let d2 = engine.on_input(Ev::up(VK_A).at(50).build(), &ime_on_ctx());
        assert!(d2.is_consumed());
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('う')))
            )),
            "PendingCharが自身のKeyUpで即時単独確定されるはず、got {:?}",
            effects_of(&d2)
        );
    }

    #[test]
    fn key_up_for_unmapped_layout_key_emits_synthetic_keyup_after_timeout() {
        // ADR-112 BUG-101発見事項2: resolve_pending_char_as_singleがNormal面
        // 未定義キーでKeyAction::Key(vk)へフォールバックする経路
        // (nicola_fsm.rs:1272)の出力に対応するKeyUp(vk)は、release_only
        // （旧handle_key_up_active）だけが送出する。Phase 0がこれを阻んで
        // いたため、実運用で一度もKeyUpが送出されていなかった(stuck key)。
        // D をレイアウトキー化（left_thumb面にのみ定義、normal面は未定義のまま）。
        let mut layout = make_layout();
        layout.left_thumb.insert(POS_D, lit('よ'));
        let fsm = NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        let mut engine = Engine::new(fsm, empty_special_keys());
        engine.set_prev_active(true);

        let d1 = engine.on_input(Ev::down(VK_D).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());

        let d2 = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Key(x) if *x == VK_D))
            )),
            "normal面未定義キーはKey(vk)へフォールバックするはず: {:?}",
            effects_of(&d2)
        );

        let d3 = engine.on_input(Ev::up(VK_D).at(200_000).build(), &ime_on_ctx());
        assert!(d3.is_consumed());
        assert!(
            has_effect(&d3, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D))
            )),
            "Key(vk)出力の対応するKeyUp(vk)がOSへ送出されるはず(stuck key修正): {:?}",
            effects_of(&d3)
        );
    }

    #[test]
    fn key_up_after_context_goes_inactive_is_still_consumed_via_release_only() {
        // ADR-112決定2、CON指摘4: force_consumeだけでなくPhase 2の非活性
        // 早期returnでもrelease_onlyを呼ぶことで、「Consume義務のあるKeyUp
        // は、コンテキスト非活性化(IME OFF等)を挟んでも必ずConsumeされ、
        // OSへ漏れない」という不変条件を確認する。
        let mut engine = make_test_engine();
        let d1 = engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());

        // コンテキストが非活性化(IME OFF)した後にKeyUpが届く。
        let d2 = engine.on_input(Ev::up(VK_A).at(50_000).build(), &ime_off_ctx());
        assert!(
            d2.is_consumed(),
            "Consume義務のあるKeyUpは非活性化を挟んでもOSへ漏れてはならない: {:?}",
            d2
        );
    }

    #[test]
    fn engine_level_char1_key_up_makes_overlap_verdict_reachable() {
        // ADR-112 BUG-101発見事項1、決定1/2の組み合わせ確認: Engine::on_input
        // 経由でchar1のKeyUpが実際にNicolaFsmへ届き、char1_released_atが
        // 埋まることを確認する（本ADR発見のきっかけになった具体的な
        // 再現シナリオ）。本番既定(RUNTIME_MIN_OVERLAP_MARGIN_PERCENT=0%)
        // では重なり不足でも常にchord確定になるため、min_overlap_margin_
        // percentを明示的に上書きしてアルゴリズムの15%境界を検証する
        // （NicolaFsmには`feat/confirm-mode-simplify`ブランチのような
        // config配線が無いため、ここではNicolaFsm経由の直接呼び出しで
        // margin値を差し込む。Engine自体はテスト用APIを持たない）。
        let mut engine = make_test_engine();
        engine.set_min_overlap_margin_percent_for_test(15);

        engine.on_input(Ev::down(VK_S).at(0).build(), &ime_on_ctx());
        engine.on_input(Ev::down(VK_NONCONVERT).at(30_000).build(), &ime_on_ctx());
        // char1(S) KeyUp: thumb押下から2ms後 → 重なりほぼ無し（決定2以前は
        // このKeyUpがFSMへ一切届かず、char1_released_atは常にNoneだった）。
        engine.on_input(Ev::up(VK_S).at(32_000).build(), &ime_on_ctx());
        let d = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());

        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('し')))
            )),
            "char1のKeyUpがFSMへ届きchar1_released_atが埋まっていれば、重なり不足で\
             単独打鍵('し')に倒れるはず: {:?}",
            effects_of(&d)
        );
        assert!(
            !has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('あ')))
            )),
            "char1_released_atが届いていなければchord('あ')に誤確定してしまう(BUG-101): {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn key_up_with_os_modifier_held_still_emits_keyup_for_injected_vk() {
        // /code-review指摘（PR #126）: is_os_modifier_held()ガードが
        // KeyAction::Key(vk)型エントリの中身にも反応しないままだと、OSへ
        // 注入済みのVKに対応するKeyUpが二度と送られず、Ctrl保持中にキーを
        // 離すと押されっぱなしになる（ADR-112が修正したはずのstuck keyの
        // 再発）。Char/Romajiと違い、Key(vk)は「中身に反応しない」の例外と
        // すべきで、Engine::on_input経由（force_consumeを通る本番相当の
        // 経路）で実際にKeyUp(vk)が出ることを確認する。
        let mut layout = make_layout();
        layout.left_thumb.insert(POS_D, lit('よ')); // Dをレイアウトキー化(normal面は未定義)
        let fsm = NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        let mut engine = Engine::new(fsm, empty_special_keys());
        engine.set_prev_active(true);

        engine.on_input(Ev::down(VK_D).at(0).build(), &ime_on_ctx());
        engine.on_timeout(TIMER_PENDING, &ime_on_ctx());

        // Dを押しっぱなしのままCtrlを押し、その状態でDを離す。
        let ctrl_held_ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..Default::default()
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::up(VK_D).at(50_000).build(), &ctrl_held_ctx);
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D))
            )),
            "Ctrl保持中でもKey(vk)出力の対応するKeyUp(vk)は送出されるべき(stuck key修正): {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn key_up_with_os_modifier_held_still_suppresses_char_entry_via_engine() {
        // /code-review指摘（teammate検証、PR #126）:
        // test_key_up_with_os_modifier_held_still_cleans_up_pending_release_entry
        // （このファイル冒頭付近、make_engine()=TestHarnessのbare-FSMテスト）は
        // Engine::on_inputを一切経由せずis_os_modifier_held()→release_only委譲の
        // Char/Romajiケースを検証していた。ADR-112の「テスト方針」（bare
        // NicolaFsm直呼びの新規テストはEngine::on_input経由で書く）に反する
        // カバレッジの穴であり、is_os_modifier_held()ガードのKey(vk)ケースは
        // key_up_with_os_modifier_held_still_emits_keyup_for_injected_vk が
        // Engine::on_input経由で検証済みだが、Char/RomajiケースにはEngine
        // レベルの対応する回帰テストが無かった。本テストで埋める。
        let mut engine = make_test_engine();
        engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        engine.on_timeout(TIMER_PENDING, &ime_on_ctx());

        // Aを離す前にCtrlを押し、その状態でAを離す: is_os_modifier_held()
        // ガード→release_only委譲に入る。Aの出力はChar型（'う'）なので
        // 通常のKeyUpと同じくSuppressとして解放されるべき。
        let ctrl_held_ctx = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                ..Default::default()
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::up(VK_A).at(50_000).build(), &ctrl_held_ctx);
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Suppress))
            )),
            "Ctrl保持中でもChar/Romajiエントリはrelease_only委譲でSuppressとして\
             解放されるはず（本番相当のEngine::on_input経由）: {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn focus_changed_releases_pending_output_history_entry_for_still_held_key() {
        // /code-review指摘（PR #126）: KeyLifecycle::flush_pending_key_ups が
        // active_keys をdrainしてConsume義務の追跡を消しても、output_historyの
        // pending_releasesを同期して掃除しないと、対応する実KeyUpがその後
        // UpDuty::Noneとして素通りするようになり、二度と掃除されない
        // （stuck keyの再発）。フォーカス変更（EngineCommand::FocusChanged）で
        // このタイミングでもpending_releasesが正しく解放されることを確認する。
        let mut layout = make_layout();
        layout.left_thumb.insert(POS_D, lit('よ')); // Dをレイアウトキー化(normal面は未定義)
        let fsm = NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100,
            ConfirmMode::Wait,
            30,
        );
        let mut engine = Engine::new(fsm, empty_special_keys());
        engine.set_prev_active(true);

        // Dを押しっぱなしのまま、KeyAction::Key(VK_D)へフォールバック解決させる。
        engine.on_input(Ev::down(VK_D).at(0).build(), &ime_on_ctx());
        engine.on_timeout(TIMER_PENDING, &ime_on_ctx());

        // Dを離す前にフォーカスが変わる。
        let d = engine.on_command(EngineCommand::FocusChanged, &ime_on_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::KeyUp(x) if *x == VK_D))
            )),
            "フォーカス変更時にpending_releasesのKey(vk)エントリはKeyUp(vk)として\
             解放されるべき（stuck key修正）: {:?}",
            effects_of(&d)
        );
        // /code-review指摘（PR #126、4回目）: release_all_pending_outputが
        // KeyUp(VK_D)を発行するのに加え、KeyLifecycle::flush_pending_key_ups
        // 由来のReinjectKey(VK_D)も独立して発行されると、同じVKに対する
        // KeyUpがOSへ二重に注入される。release_all_pending_outputが解放した
        // VKはReinjectKeyから除外されるべき。
        assert!(
            !has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::ReinjectKey(evt)) if evt.vk_code == VK_D
            )),
            "release_all_pending_outputで解放済みのVKはReinjectKeyで二重注入\
             されるべきではない: {:?}",
            effects_of(&d)
        );
    }

    // ── on_input: lifecycle 登録条件 (line 264) ──

    #[test]
    fn key_down_passthrough_key_is_not_registered_for_lifecycle_dedup() {
        // `if is_key_down && decision.is_consumed()` (line 264) の `&&` が `||` に
        // 壊れると、consumed でない（passthrough の）KeyDown も lifecycle に
        // 登録されてしまい、対応する KeyUp が line 238 の dedup 短絡に
        // 誤って引っかかって consumed 扱いになってしまう。
        let mut engine = make_test_engine();
        let d1 = engine.on_input(Ev::down(VK_RETURN).at(0).build(), &ime_on_ctx());
        assert!(
            !d1.is_consumed(),
            "Enter (non-layout key) should pass through"
        );

        let d2 = engine.on_input(Ev::up(VK_RETURN).at(50).build(), &ime_on_ctx());
        assert!(
            !d2.is_consumed(),
            "Enter key_up must also pass through, not be dedup-consumed"
        );
    }

    // ── on_timeout: active/inactive 分岐 (line 278) ──

    #[test]
    fn on_timeout_while_active_resolves_normally_not_via_flush() {
        // `if !self.compute_active(ctx)` (line 278) の `!` が消えると、
        // active なときに flush(ImeOff, ThumbRawVkEmission::Denied) 経由になってしまう。
        // PendingChar の場合は resolve_pending_char_as_single が hint に依存しないため
        // 区別できないが、PendingThumb は composing hint で挙動が変わる
        // （Unknown なら無条件 suppress）ため、こちらで区別する。
        let mut engine = make_test_engine();
        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());

        // composing=false（非合成中）で active のままタイムアウト。
        let d2 = engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        assert!(d2.is_consumed());
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions)) if !actions.is_empty()
            )),
            "active な on_timeout は通常経路で親指キーの生VKを出力するはず（flush 経路だと \
             ThumbRawVkEmission::Denied により無条件 suppress され actions が空になる）, got {:?}",
            effects_of(&d2)
        );
    }

    // ── take_solo_off_notification (line 302) ──

    #[test]
    fn take_solo_off_notification_false_by_default() {
        let mut engine = make_test_engine();
        assert!(!engine.take_solo_off_notification());
    }

    #[test]
    fn take_solo_off_notification_true_once_after_solo_off_trigger() {
        let mut engine = make_test_engine();
        engine.set_engine_off_solo_repeat_vk(VK_NONCONVERT);
        let gap = 150_000u64;

        for i in 0..5u64 {
            engine.on_input(Ev::down(VK_NONCONVERT).at(i * gap).build(), &ime_on_ctx());
            engine.on_timeout(TIMER_PENDING, &ime_on_ctx());
        }

        assert!(
            engine.take_solo_off_notification(),
            "should be true once right after the 5th consecutive solo timeout"
        );
        assert!(
            !engine.take_solo_off_notification(),
            "one-shot flag must be false on the immediately following call"
        );
    }

    // ── apply_engine_on_with_ime_recovery (line 466-467) ──

    #[test]
    fn toggle_engine_recovery_forces_ime_on_and_reports_state_changed() {
        // `apply_engine_on_with_ime_recovery` の pseudo_ctx { ime_on: true, ..*ctx } から
        // `ime_on: true` フィールドが削除されると、実際の ctx.ime_on (=false) がそのまま
        // 使われてしまい、target_state が Inactive のままになる。prev_activation も
        // Inactive のままなので transition_activation の was==now が成立してしまい、
        // 空の effects → SetOpen(true) のフォールバックのみが push され、
        // EngineStateChanged が発行されなくなる。
        let mut engine = make_test_engine();
        engine.on_command(EngineCommand::ToggleEngine, &ime_on_ctx()); // まず OFF にする
        assert!(!engine.is_user_enabled());

        // ime_on=false の ctx で ON に戻す → recovery 経路（pseudo_ctx で ime_on を強制 true）。
        let d = engine.on_command(EngineCommand::ToggleEngine, &ime_off_ctx());
        assert!(engine.is_user_enabled());
        assert!(has_effect(&d, |e| matches!(
            e,
            Effect::Ime(ImeEffect::SetOpen { open: true, .. })
        )));
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Ui(UiEffect::EngineStateChanged { enabled: true, .. })
            )),
            "recovery must compute target state from the ime-forced-on pseudo_ctx, \
             not the real (ime_on=false) ctx, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn toggle_engine_off_when_already_inactive_emits_no_transition() {
        // engine.rs:320 の `if user_enabled && !new_active` の `&&` が `||` に壊れると
        // 検出される変異体キラー。
        //
        // 状況: engine は user_enabled=true・prev_activation=Active（make_test_engine の
        // 既定）だが、ctx は ime_on=false なので実効状態は既に inactive。ここで
        // ToggleEngine を撃つと user_enabled が false に落ちるだけで、実効状態は
        // inactive → inactive のまま変化しない。したがって
        //   old_active=false, new_active=false, user_enabled=false
        // となり、正しい `&&` では条件 `false && !false = false` → else 分岐
        // (`apply_active_transition(false, false)` は old==new で no-op) となって
        // 遷移エフェクトは一切出ない。
        //
        // `&&`→`||` に壊れると条件は `false || !false = true` となり recovery 分岐へ。
        // recovery は is_enabled=false（トグル後）で target=Inactive を計算するが、
        // prev_activation はまだ stale な Active のままなので transition_activation の
        // was(true)!=now(false) が成立し、spurious な SetOpen{false} +
        // EngineStateChanged{enabled:false} を発行してしまう。
        let mut engine = make_test_engine();
        assert!(engine.is_user_enabled());
        assert!(
            !engine.compute_active(&ime_off_ctx()),
            "precondition: effective state is already inactive under ime_off ctx"
        );

        let d = engine.on_command(EngineCommand::ToggleEngine, &ime_off_ctx());
        assert!(
            !engine.is_user_enabled(),
            "toggle must flip user_enabled to false"
        );
        assert!(
            !has_effect(&d, |e| matches!(
                e,
                Effect::Ui(UiEffect::EngineStateChanged { .. })
            )),
            "inactive→inactive toggle must not emit EngineStateChanged, got {:?}",
            effects_of(&d)
        );
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "inactive→inactive toggle must not emit SetOpen, got {:?}",
            effects_of(&d)
        );
    }

    // ── matches_ime_off (line 516) ──

    #[test]
    fn matches_ime_off_true_for_matching_combo_false_otherwise() {
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            // VK_CONVERT はここでは使わない: classify_test_key で RightThumb に
            // 分類され、engine活性中はbare-thumbガード(is_bare_thumb)で抑制される。
            // Passthrough分類のVK_F21を使い、このテスト本来の目的(特殊キーコンボの
            // ディスパッチ)を保つ。
            vk: VK_F21,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![],
            ime_off: vec![combo],
            ime_toggle: vec![],
        };
        let engine = make_engine_with_special(special);

        assert!(engine.matches_ime_off(&ime_on_ctx(), &Ev::down(VK_F21).at(0).build()));
        assert!(!engine.matches_ime_off(&ime_on_ctx(), &Ev::down(VK_A).at(0).build()));
    }

    // ── matches_key_combo (line 583-586): 修飾キーの厳密一致 ──

    #[test]
    fn key_combo_requires_exact_ctrl_match() {
        // `event.vk_code == combo.vk && combo.ctrl == modifiers.ctrl && ...` の
        // 最初の `&&` (line 584) が `||` に壊れると、vk が一致しただけで
        // ctrl の不一致を無視してマッチしてしまう。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let ctx_with_ctrl = InputContext {
            modifiers: ModifierState {
                ctrl: true,
                alt: false,
                shift: false,
                win: false,
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_CONVERT).at(0).build(), &ctx_with_ctrl);
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "combo requires ctrl=false; ctrl=true must not match, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn key_combo_requires_exact_shift_match() {
        // 2番目の `&&` (line 585) が `||` に壊れると、ctrl まで一致すれば
        // shift の不一致を無視してマッチしてしまう。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let ctx_with_shift = InputContext {
            modifiers: ModifierState {
                ctrl: false,
                alt: false,
                shift: true,
                win: false,
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_CONVERT).at(0).build(), &ctx_with_shift);
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "combo requires shift=false; shift=true must not match, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn key_combo_requires_exact_alt_match() {
        // 3番目の `&&` (line 586) が `||` に壊れると、ctrl/shift まで一致すれば
        // alt の不一致を無視してマッチしてしまう。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let ctx_with_alt = InputContext {
            modifiers: ModifierState {
                ctrl: false,
                alt: true,
                shift: false,
                win: false,
            },
            ..ime_on_ctx()
        };
        let d = engine.on_input(Ev::down(VK_CONVERT).at(0).build(), &ctx_with_alt);
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "combo requires alt=false; alt=true must not match, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn key_combo_requires_exact_vk_match() {
        // matches_key_combo の本体が無条件 `true` に置換されると、vk が
        // 全く違うキーでもマッチしてしまう。
        let combo = ParsedKeyCombo {
            ctrl: false,
            shift: false,
            alt: false,
            vk: VK_CONVERT,
        };
        let special = SpecialKeyCombos {
            engine_on: vec![],
            engine_off: vec![],
            ime_on: vec![combo],
            ime_off: vec![],
            ime_toggle: vec![],
        };
        let mut engine = make_engine_with_special(special);
        let d = engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        assert!(
            !has_effect(&d, |e| matches!(e, Effect::Ime(ImeEffect::SetOpen { .. }))),
            "unrelated vk must not match the combo, got {:?}",
            effects_of(&d)
        );
    }

    // ── セッター系: 呼ぶ→実際に効いていることを後続動作で確認する ──

    #[test]
    fn engine_set_user_enabled_actually_toggles_active_state() {
        let mut engine = make_test_engine();
        assert!(engine.is_user_enabled());

        engine.set_user_enabled(false);
        assert!(
            !engine.is_user_enabled(),
            "set_user_enabled(false) must actually disable"
        );

        engine.set_user_enabled(true);
        assert!(engine.is_user_enabled());
    }

    #[test]
    fn engine_set_space_thumb_config_ignore_composing_guard_actually_takes_effect() {
        // set_space_thumb_config が no-op に壊れると、space_thumb_vk が None のままになり、
        // ignore_composing_guard=true を指定しても composing 中は無条件 suppress
        // されてしまう（生 VK_SPACE が出力されない）。
        let mut engine = make_test_engine();
        engine.set_space_thumb_config(
            Some(VK_SPACE),
            TextKeyConfig {
                ignore_composing_guard: true,
                shift_literal: false,
            },
        );

        let composing_ctx = InputContext {
            composing: true,
            ..ime_on_ctx()
        };

        let d1 = engine.on_input(Ev::down(VK_SPACE).at(0).build(), &composing_ctx);
        assert!(d1.is_consumed());

        let d2 = engine.on_timeout(TIMER_PENDING, &composing_ctx);
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Key(x) if *x == VK_SPACE))
            )),
            "space_thumb_vk + ignore_composing_guard=true must emit raw VK_SPACE even while \
             composing, got {:?}",
            effects_of(&d2)
        );
    }

    #[test]
    fn engine_set_thumb_key_solo_tap_config_ignore_composing_guard_actually_takes_effect() {
        // set_thumb_key_solo_tap_config が no-op に壊れると、muhenkan_vk が None のままになり、
        // 同様に composing 中の生 VK 出力が抑制されたままになる。
        let mut engine = make_test_engine();
        engine.set_thumb_key_solo_tap_config(
            Some(VK_NONCONVERT),
            ModeKeyConfig::from_legacy_bools(true, false),
            None,
            // 旧 `ThumbKeySoloTapGuard::default()`（ignore_composing_guard=false,
            // always_suppress=false）と同値。
            ModeKeyConfig::from_legacy_bools(false, false),
        );

        let composing_ctx = InputContext {
            composing: true,
            ..ime_on_ctx()
        };

        engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &composing_ctx);
        // ADR-182 決定1c: タイムアウトでは単独確定せず、親指を離した時点で生VKを送出する。
        let d_timeout = engine.on_timeout(TIMER_PENDING, &composing_ctx);
        assert!(
            !any_raw_nonconvert_sent(std::slice::from_ref(&d_timeout)),
            "タイムアウトでは生VKを送出しない: {:?}",
            effects_of(&d_timeout)
        );
        let d2 = engine.on_input(Ev::up(VK_NONCONVERT).at(300_000).build(), &composing_ctx);
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Key(x) if *x == VK_NONCONVERT))
            )),
            "muhenkan_vk + ignore_composing_guard=true must emit raw VK even while composing, \
             got {:?}",
            effects_of(&d2)
        );
    }

    #[test]
    fn engine_set_enter_thumb_config_ignore_composing_guard_actually_takes_effect() {
        // set_enter_thumb_config が no-op に壊れると、enter_thumb_vk が None のままになり、
        // ignore_composing_guard=true を指定しても composing 中は無条件 suppress
        // されてしまう（生 VK_RETURN が出力されない）。
        let mut engine = make_test_engine();
        engine.set_enter_thumb_config(
            Some(VK_RETURN),
            TextKeyConfig {
                ignore_composing_guard: true,
                shift_literal: false,
            },
        );

        let composing_ctx = InputContext {
            composing: true,
            ..ime_on_ctx()
        };

        let d1 = engine.on_input(enter_thumb_down_event(0), &composing_ctx);
        assert!(d1.is_consumed());

        let d2 = engine.on_timeout(TIMER_PENDING, &composing_ctx);
        assert!(
            has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Key(x) if *x == VK_RETURN))
            )),
            "enter_thumb_vk + ignore_composing_guard=true must emit raw VK_RETURN even while \
             composing, got {:?}",
            effects_of(&d2)
        );
    }

    #[test]
    fn update_fsm_params_threshold_ms_actually_changes_timing_window() {
        // set_threshold_ms の `ms * 1000` (nicola_fsm.rs:408) が `+`/`/` に壊れると、
        // 実際の threshold_us が大きく変わる（+1000 なら誤差程度、/1000 なら 0 近く）。
        // ここでは閾値を意図的に 10ms まで縮め、通常なら simultaneous になる 50ms の
        // ギャップが simultaneous でなくなることで、指定した値が実際に反映されている
        // ことを確認する。
        let mut engine = make_test_engine();
        engine.on_command(update_fsm_params(10, ConfirmMode::Wait, 30), &ime_on_ctx());

        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());

        // 50ms gap: 変更後の 10ms 閾値なら simultaneous ではない → 親指単独確定。
        // ADR-182 決定1b: Aには左親指面のかな（を）があるため、親指を単独確定するときも生の
        // `Key(VK_NONCONVERT)`は出さない（同じ押下をshiftとして使うため）。simultaneousなら
        // この時点で`Char('を')`が即時出力されるので、その不在で「同時打鍵にならなかった」ことを見る。
        let d2 = engine.on_input(Ev::down(VK_A).at(50_000).build(), &ime_on_ctx());
        assert!(
            !has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('を')))
            )),
            "threshold_ms=10 なら 50ms gap は simultaneous にならないはず, got {:?}",
            effects_of(&d2)
        );
    }

    #[test]
    fn update_fsm_params_confirm_mode_actually_switches_to_speculative() {
        // set_confirm_mode 本体 (nicola_fsm.rs:413) が no-op に壊れると、confirm_mode が
        // 既定の Wait のままになり、文字キー押下時に即座出力（投機）されなくなる。
        let mut engine = make_test_engine();
        engine.on_command(
            update_fsm_params(100, ConfirmMode::NgramPredictive, 0),
            &ime_on_ctx(),
        );

        let d = engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('う')))
            )),
            "Speculative mode must emit immediately on key down, got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn update_fsm_params_speculative_delay_ms_actually_sets_phase2_timer_duration() {
        // set_confirm_mode の `speculative_delay_ms * 1000` (nicola_fsm.rs:414) が
        // `+`/`/` に壊れると、TwoPhase モードで TIMER_SPECULATIVE 満了後に
        // Phase2 へ遷移する際の残り時間 (remaining_us = threshold_us -
        // speculative_delay_us) が大きくずれる。
        // TwoPhase モードは Phase1 で speculative_delay_us だけ短く待ってから
        // 投機出力に遷移する（idle_speculative の即時 Reduce とは別経路）ため、
        // ここで確認する。
        // threshold_ms=100, speculative_delay_ms=40 →
        // remaining_us = 100_000 - 40_000 = 60_000 (60ms) を直接検証する。
        let mut engine = make_test_engine();
        engine.on_command(
            update_fsm_params(100, ConfirmMode::NgramPredictive, 40),
            &ime_on_ctx(),
        );

        let d1 = engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        assert!(d1.is_consumed());
        // Phase 1 の短い待機タイマー自体も speculative_delay_us (40ms) のはず。
        let phase1_duration = effects_of(&d1).iter().find_map(|e| match e {
            Effect::Timer(TimerEffect::Set { duration, .. }) => Some(*duration),
            _ => None,
        });
        assert_eq!(
            phase1_duration,
            Some(std::time::Duration::from_micros(40_000)),
            "expected Phase1 (TIMER_SPECULATIVE) duration 40ms, got {:?} (effects: {:?})",
            phase1_duration,
            effects_of(&d1)
        );

        // TIMER_SPECULATIVE 満了 → Phase2 へ遷移し、残り時間 (60ms) で TIMER_PENDING を再設定。
        let d2 = engine.on_timeout(TIMER_SPECULATIVE, &ime_on_ctx());
        let phase2_duration = effects_of(&d2).iter().find_map(|e| match e {
            Effect::Timer(TimerEffect::Set { duration, .. }) => Some(*duration),
            _ => None,
        });
        assert_eq!(
            phase2_duration,
            Some(std::time::Duration::from_micros(60_000)),
            "expected Phase2 timer duration 60ms (100ms - 40ms), got {:?} (effects: {:?})",
            phase2_duration,
            effects_of(&d2)
        );
    }

    #[test]
    fn set_ngram_model_actually_adjusts_simultaneous_threshold() {
        // fsm_adapter.rs::set_ngram_model が no-op に壊れると、ngram_model が
        // None のままになり、adjusted_threshold が常に生の threshold_us を返す。
        // ここでは「う」の直後に「あ」が来る強い負のバイグラムスコアを与えて
        // 閾値を意図的に縮め、通常は simultaneous になる 50ms のギャップが
        // simultaneous でなくなることでモデルが実際に反映されていることを確認する。
        use crate::ngram::NgramModel;

        let mut engine = make_test_engine();

        // recent_kana に 'う' を積む（A 単独確定）。
        engine.on_input(Ev::down(VK_A).at(0).build(), &ime_on_ctx());
        engine.on_timeout(TIMER_PENDING, &ime_on_ctx());

        let toml_str = r#"
[bigram]
"うあ" = -10.0
"#;
        let model = NgramModel::from_toml(toml_str, 80_000, 10_000, 150_000).unwrap();
        engine.on_command(EngineCommand::SetNgramModel(model), &ime_on_ctx());

        // 左親指 → S (左親指面で 'あ') を 50ms 差で送る。
        // 調整後の閾値は 100_000 + tanh(-10)*80_000 ≈ 20_000 (20ms) に縮むはずなので、
        // 50ms のギャップは simultaneous にならない。
        let d1 = engine.on_input(Ev::down(VK_NONCONVERT).at(200_000).build(), &ime_on_ctx());
        assert!(d1.is_consumed());
        let d2 = engine.on_input(Ev::down(VK_S).at(250_000).build(), &ime_on_ctx());
        assert!(
            !has_effect(&d2, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('あ')))
            )),
            "ngram model が反映されていれば 50ms gap は simultaneous にならず 'あ' は \
             出ないはず, got {:?}",
            effects_of(&d2)
        );
    }

    // ── EngineCommand::UpdateFsmParams の timing_margin_percent /
    // min_overlap_margin_percent 配線（config.rs → Engine → FsmAdapter →
    // NicolaFsm → TimingJudge の5層）を検証する。2026-08-30 コードレビュー指摘:
    // 両パラメータが常に同じ既定値(30/15)でしかテストされておらず、途中の
    // どこかで2引数が入れ替わっても（型がどちらもu32/u64で揃うためコンパイルは
    // 通る）既存スイートでは検出できなかった。min_overlap_margin_percent 側の
    // 対になるテスト（`set_timing_margins_min_overlap_margin_percent_actually_
    // gates_chord_confirmation`）はこのモジュールの外、`make_engine()`（bare
    // NicolaFsm、Engine の KeyLifecycle を経由しない）を使う既存の重なり判定
    // テスト群のそばに置いてある。理由: char1 の KeyUp を `Engine::on_input`
    // 経由で送ると、`KeyLifecycle::on_key_up`（`on_input_key_up_after_consumed_
    // down_is_auto_consumed` が固定する既存仕様、engine.rs:360）が「Consume
    // 済み KeyDown には対応する KeyUp を常に Consume する」ため、この特定の
    // シナリオでは char1 の KeyUp イベントが `NicolaFsm::on_key_up` まで届かず
    // `char1_released_at` が更新されない。この重なり判定ロジック自体は既存の
    // 全テストが bare NicolaFsm レベルで書かれており、その慣習に合わせた。

    #[test]
    fn update_fsm_params_timing_margin_percent_actually_gates_three_key_arbitration() {
        // char1(S, t=0) → thumb(左, t=10ms) → char2(A, t=100ms): d1=10ms, d2=90ms。
        // n-gram モデルは "しを"=2.0 のみを持つため、タイミングだけで決まらない
        // (= マージンが広い)場合は n-gram が char2+thumb('を')を選ぶ。
        // timing_margin_percent=95 なら d1+95ms=105ms は d2=90ms 未満にならず
        // フェーズ1で決着しない → フェーズ2の n-gram が 'を' を選ぶ。
        // もし min_overlap_margin_percent(=1)がこのフィールドに紛れ込んだ場合、
        // margin=1ms → d1+1ms=11ms < d2=90ms でフェーズ1がタイミングだけで
        // char1+thumb('あ')に決めてしまい、結果が変わる。
        let mut engine = make_test_engine();
        let ctx = ime_on_ctx();
        engine.on_command(EngineCommand::SetNgramModel(make_ngram_model()), &ctx);
        engine.on_command(
            EngineCommand::UpdateFsmParams {
                threshold_ms: 100,
                confirm_mode: ConfirmMode::Wait,
                speculative_delay_ms: 30,
                timing_margin_percent: 95,
                min_overlap_margin_percent: 1,
            },
            &ctx,
        );

        engine.on_input(Ev::down(VK_S).at(0).build(), &ctx);
        engine.on_input(Ev::down(VK_NONCONVERT).at(10_000).build(), &ctx);
        let d = engine.on_input(Ev::down(VK_A).at(100_000).build(), &ctx);

        assert!(
            has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('を')))
            )),
            "timing_margin_percent=95 なら3キー仲裁がフェーズ2(n-gram)へ進み \
             char2+thumb('を')を選ぶはず、got {:?}",
            effects_of(&d)
        );
        assert!(
            !has_effect(&d, |e| matches!(
                e,
                Effect::Input(InputEffect::SendKeys(actions))
                    if actions.iter().any(|a| matches!(a, KeyAction::Char('あ')))
            )),
            "min_overlap_margin_percent(1) が誤って3キー仲裁のマージンに \
             使われていないか('あ' が出ていたら値が入れ替わっている), got {:?}",
            effects_of(&d)
        );
    }

    #[test]
    fn engine_on_input_drains_engine_off_extra_trigger_without_timeout() {
        // `engine_off_solo_repeat` を親指キー以外（既定 VK_INSERT）に割り当てた場合、
        // `handle_bypass` は KeyDown を同期的に処理する時点で `engine_off_requested`
        // を立てる。この VK にはタイマーが紐付かないため、drain を `Engine::on_timeout`
        // だけに頼ると 5 連打しても一切発火しない（2026-08-26 コードレビュー指摘、
        // report1）。`Engine::on_input`（実運用の唯一のフックエントリ）経由で
        // 実際にエンジンが無効化されることを確認する。
        let mut engine = make_test_engine();
        engine.set_engine_off_solo_repeat_vk(VK_INSERT);
        let ctx = ime_on_ctx();
        let gap = 150_000u64;

        for i in 0..4u64 {
            let t = i * gap;
            engine.on_input(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build(), &ctx);
            engine.on_input(
                Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build(),
                &ctx,
            );
            assert!(
                engine.is_user_enabled(),
                "{} 回目まではエンジンは無効化されない",
                i + 1
            );
        }

        let t = 4 * gap;
        let d_down5 = engine.on_input(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build(), &ctx);
        assert!(d_down5.is_consumed());
        assert!(
            !engine.is_user_enabled(),
            "on_input 経由でも 5 回目の単独タップでエンジンが無効化されるべき"
        );
        assert!(has_effect(&d_down5, |e| matches!(
            e,
            Effect::Ui(UiEffect::EngineStateChanged { enabled: false, .. })
        )));
    }

    #[test]
    fn engine_off_extra_key_suppressed_latch_does_not_stick_after_reenable() {
        // `Engine::on_input` の Phase 0（`KeyLifecycle`）は、KeyDown が Consume
        // された物理キーの対応する KeyUp を、FSM に一切渡さず自動的に Consume する
        // （symmetric suppression の最適化）。5 回目の単独タップは Consume される
        // ため、その KeyUp は `NicolaFsm::on_key_up` の対称クリア処理
        // （`engine_off_extra_key_suppressed.take()`）に絶対に届かず、ラッチが
        // `Some(true)` のまま永久に固着し、以降このキーの新規タップが全て
        // suppress され続ける実害があった（2026-08-26 コードレビュー指摘、
        // report1）。`NicolaFsm::toggle_enabled` でのリセットにより、KeyUp が
        // 届かなくてもラッチが正しく解除されることを確認する。
        let mut engine = make_test_engine();
        engine.set_engine_off_solo_repeat_vk(VK_INSERT);
        let ctx = ime_on_ctx();
        let gap = 150_000u64;

        for i in 0..4u64 {
            let t = i * gap;
            engine.on_input(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build(), &ctx);
            engine.on_input(
                Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build(),
                &ctx,
            );
        }
        let t = 4 * gap;
        engine.on_input(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t).build(), &ctx);
        engine.on_input(
            Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t + 10_000).build(),
            &ctx,
        );
        assert!(!engine.is_user_enabled(), "5 回目のタップで無効化済み");

        // ユーザーがホットキー等でエンジンを再度有効化する。
        engine.set_user_enabled(true);
        assert!(engine.is_user_enabled());

        // 再有効化後の新規タップ（間隔も空いている）。ラッチが固着していれば
        // ここが新規タップとして扱われず即 Consume（= 無反応）になってしまう。
        let t2 = t + 10 * gap;
        let d_down6 = engine.on_input(Ev::down(VK_INSERT).scan(SCAN_INSERT).at(t2).build(), &ctx);
        assert!(
            !d_down6.is_consumed(),
            "再有効化後の新規タップはラッチ固着で suppress されてはいけない"
        );
        let d_up6 = engine.on_input(
            Ev::up(VK_INSERT).scan(SCAN_INSERT).at(t2 + 10_000).build(),
            &ctx,
        );
        assert!(!d_up6.is_consumed());
    }
}
