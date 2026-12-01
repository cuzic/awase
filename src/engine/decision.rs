//! 公開 API 型定義: Decision, Effect, InputContext, EngineCommand

use std::time::Duration;

use smallvec::SmallVec;

use crate::config::ParsedKeyCombo;
use crate::types::{ContextChange, KeyAction, RawKeyEvent, Timestamp};
use crate::yab::YabLayout;

use super::fsm_types::ModifierState;
use super::mode_state::InputModeState;

// 旧 DecisionOrigin / platform::EffectOrigin は 2026-07-06 の到達不能パス監査
// (A9/B6) で段階的に撤去 — Speculative/PendingTimer/Unknown は構築ゼロ、残る
// NicolaFsm/Bypass も読み手が「常に EngineIntent」へ畳む変換 1 箇所だけで、
// SetOpen の origin を区別する消費者が存在しなかった。

// ── 副作用モデル（Effect / Decision / InputContext）──

/// ヒープ確保なしで 0〜4 個の Effect を格納できるインライン Vec。
pub type EffectVec = SmallVec<[Effect; 4]>;

/// 入力・出力に関する副作用
#[derive(Debug, Clone)]
pub enum InputEffect {
    /// キーアクションを出力する
    SendKeys(Vec<KeyAction>),
    /// キーをそのまま再注入する（IME OFF 時の deferred key 用）
    ReinjectKey(RawKeyEvent),
}

/// タイマーに関する副作用
#[derive(Debug, Clone)]
pub enum TimerEffect {
    /// タイマーを設定する
    Set { id: usize, duration: Duration },
    /// タイマーをキャンセルする
    Kill(usize),
}

/// IME 制御に関する副作用
#[derive(Debug, Clone)]
pub enum ImeEffect {
    /// IME の ON/OFF を設定する（常に Engine の意図。観測同期は別経路）。
    ///
    /// `press`: この要求を起こしたユーザー打鍵（非リピート KeyDown）の押下 ID（ADR-208 決定2 D1）。
    /// コンボ（Ctrl+変換等）・`keys.ime_*` はその打鍵の ID、無変換/変換の単独タップは保留開始 KeyDown の ID
    /// （KeyUp/タイムアウトの確定まで `PendingThumbData` が運ぶ）。自動リピートの Down・タイマー由来等で
    /// 押下に結びつかないものは `None`（従来どおり `applied` の already-matched 省略に任せる）。
    SetOpen {
        open: bool,
        press: Option<crate::types::PressId>,
    },
    // 旧 RequestRefresh は 2026-07-06 の到達不能パス監査で撤去（構築サイトゼロ）。
}

/// UI に関する副作用
#[derive(Debug, Clone)]
pub enum UiEffect {
    /// エンジンの有効/無効が変わった。
    EngineStateChanged { enabled: bool },
}

/// アプリケーション全体の副作用を表す宣言型。
/// Engine は Effect を返すだけで、実行は呼び出し側が行う。
#[derive(Debug, Clone)]
pub enum Effect {
    Input(InputEffect),
    Timer(TimerEffect),
    Ime(ImeEffect),
    Ui(UiEffect),
}

// ── Activation 状態モデル ──

/// Engine の実効有効状態。
///
/// 旧 `Pending(PendingReason)`（フォーカス変更直後の観測待ち 3 値目）は
/// 2026-07-06 の到達不能パス監査で撤去 — `compute_state` が一度も生成せず、
/// フォーカス遷移の grace は awase-windows 側の `InputBarrier::FocusTransition`
/// が実装している。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationState {
    Active,
    Inactive(InactiveReason),
}

/// 不活性の確定理由
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InactiveReason {
    /// ユーザーがホットキー等で明示的に無効化
    UserDisabled,
    /// IME が OFF（shadow=OFF が確定）
    ImeOff,
    /// ローマ字以外の入力方式（かな入力等）
    NotRomajiInput,
    /// 日本語以外の IME（英語、中国語等）
    NotJapaneseIme,
    // 旧 NonTextFocus は 2026-07-06 の到達不能パス監査で撤去（compute_state が
    // 生成せず、非テキストフォーカスの扱いは focus 層の classifier が担う）。
}

impl ActivationState {
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    /// `Inactive` を `ContextChange` にマップする（flush 理由として使用）。
    ///
    /// # Panics
    ///
    /// `Active` 状態で呼ばれた場合にパニックする。
    #[must_use]
    pub const fn to_context_change(self) -> ContextChange {
        match self {
            Self::Inactive(InactiveReason::UserDisabled) => ContextChange::EngineDisabled,
            Self::Inactive(
                InactiveReason::ImeOff
                | InactiveReason::NotRomajiInput
                | InactiveReason::NotJapaneseIme,
            ) => ContextChange::ImeOff,
            Self::Active => {
                panic!("to_context_change called on non-inactive state")
            }
        }
    }
}

/// Engine の判断結果（副作用なし、値で消費される）。
///
/// `consumed: bool` ではなく enum で意味を固定する。
/// `PassThrough` なのに `SendKeys` が入る、といった不整合を型で防ぐ。
#[derive(Debug)]
pub enum Decision {
    /// キーを素通しする（副作用なし）
    PassThrough,
    /// キーを素通しするが副作用を伴う（例: IME トグルキーの pass-through + キャッシュ更新要求）
    PassThroughWith { effects: EffectVec },
    /// キーを消費する（副作用あり or なし）
    Consume { effects: EffectVec },
}

impl Decision {
    #[must_use]
    pub const fn pass_through() -> Self {
        Self::PassThrough
    }

    #[must_use]
    pub const fn pass_through_with(effects: EffectVec) -> Self {
        Self::PassThroughWith { effects }
    }

    #[must_use]
    pub fn consumed() -> Self {
        Self::Consume {
            effects: EffectVec::new(),
        }
    }

    #[must_use]
    pub const fn consumed_with(effects: EffectVec) -> Self {
        Self::Consume { effects }
    }

    /// Consume バリアントかどうかを返す
    #[must_use]
    pub const fn is_consumed(&self) -> bool {
        matches!(self, Self::Consume { .. })
    }

    /// `PassThrough`/`PassThroughWith` を `Consume`/`ConsumeWith` へ格上げする。
    /// 既に `Consume` なら no-op。Effects は絶対に落とさない（ADR-112 決定2）。
    ///
    /// `KeyLifecycle` が「対応する KeyDown を Consume した」と記録している KeyUp に
    /// 対して、`Engine::on_input` の唯一の出口でこれを呼ぶことで、FSM 自身が
    /// （意図的にせよ設計漏れにせよ）`PassThrough` を返した場合でも、KeyDown を
    /// OS へ渡していない以上 KeyUp も OS へ渡してはならないという不変条件を
    /// 機械的に保証する。
    pub fn force_consume(&mut self) {
        if matches!(self, Self::PassThrough | Self::PassThroughWith { .. }) {
            let effects = std::mem::take(self.effects_mut());
            *self = Self::Consume { effects };
        }
    }

    /// effects に追加する。PassThrough なら PassThroughWith に昇格。
    pub fn push_effect(&mut self, effect: Effect) {
        self.effects_mut().push(effect);
    }

    /// Effects 内に `ImeEffect::SetOpen` があればその値を返す。
    /// フックコールバックで IME 制御キー検出後に即座に preconditions を更新するために使う。
    #[must_use]
    pub fn find_ime_set_open(&self) -> Option<bool> {
        let effects = match self {
            Self::Consume { effects } | Self::PassThroughWith { effects } => effects,
            Self::PassThrough => return None,
        };
        for effect in effects {
            if let Effect::Ime(ImeEffect::SetOpen { open, .. }) = effect {
                return Some(*open);
            }
        }
        None
    }

    /// Effects 内の最初の `ImeEffect::SetOpen` の押下 ID を返す（`SetOpen` が無い、または押下に結びつかないなら `None`）。
    #[must_use]
    pub fn find_ime_set_open_press(&self) -> Option<crate::types::PressId> {
        let effects = match self {
            Self::Consume { effects } | Self::PassThroughWith { effects } => effects,
            Self::PassThrough => return None,
        };
        effects.iter().find_map(|effect| match effect {
            Effect::Ime(ImeEffect::SetOpen { press, .. }) => *press,
            _ => None,
        })
    }

    /// まだ押下 ID を持たない `SetOpen` に `press` を載せる（Engine の入口が、打鍵の ID を効果へ伝える。ADR-208 D1）。
    /// 既に ID を持つもの・`SetOpen` 以外は変えない。
    pub fn stamp_set_open_press(&mut self, press: Option<crate::types::PressId>) {
        let Some(press) = press else {
            return;
        };
        let effects = match self {
            Self::Consume { effects } | Self::PassThroughWith { effects } => effects,
            Self::PassThrough => return,
        };
        for effect in effects {
            if let Effect::Ime(ImeEffect::SetOpen { press: slot, .. }) = effect {
                slot.get_or_insert(press);
            }
        }
    }

    /// ADR-294: `SetOpen` の効果を取り除く（回復キーを入力中に押したとき、IME への書き込みを行わないため）。
    /// 取り除いたら `true`。`Consume`/`PassThroughWith` の区別は変えない。
    pub fn remove_ime_set_open(&mut self) -> bool {
        let effects = match self {
            Self::Consume { effects } | Self::PassThroughWith { effects } => effects,
            Self::PassThrough => return false,
        };
        let before = effects.len();
        effects.retain(|e| !matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })));
        effects.len() != before
    }

    /// effects の先頭に `prefix` を挿入する。
    ///
    /// 空の prefix は no-op。PassThrough なら `effects_mut()` 経由で PassThroughWith に昇格する。
    pub fn prepend_effects(&mut self, prefix: EffectVec) {
        if prefix.is_empty() {
            return;
        }
        let effects = self.effects_mut();
        let mut new_effects = prefix;
        new_effects.extend(effects.drain(..));
        *effects = new_effects;
    }

    /// effects への可変参照。PassThrough なら PassThroughWith に昇格して空 EffectVec を返す。
    #[must_use]
    pub fn effects_mut(&mut self) -> &mut EffectVec {
        match self {
            Self::Consume { effects } | Self::PassThroughWith { effects } => effects,
            Self::PassThrough => {
                // PassThrough に effect を足すと PassThroughWith になる（Consume ではない）。
                // Consume にすると元のキーイベントが OS に渡らなくなり、
                // IME ON/OFF キーが奪われて 2回押しが必要になる等の不具合を引き起こす。
                *self = Self::PassThroughWith {
                    effects: EffectVec::new(),
                };
                let Self::PassThroughWith { effects } = self else {
                    unreachable!("just assigned PassThroughWith")
                };
                effects
            }
        }
    }
}

/// Engine が判断に使う外部コンテキスト（読み取り専用）。
///
/// # 設計ルール
/// - OS 由来の「瞬間値」のみを含む（ポーリングで変わる可能性のある値）
/// - Engine 内部で保持できる永続状態は Engine 側に寄せる
/// - 副作用結果を反映したい場合は Effect 経由で表現する
/// - このフィールドを増やす前に、Engine 内部状態で代替できないか検討すること
#[derive(Debug, Clone, Copy)]
pub struct InputContext {
    // ── Environment preconditions ──
    /// IME が ON か（Platform 層がアトミック変数から取得、shadow 反映済み）
    pub ime_on: bool,
    /// 入力方式の確度付き状態（ObservedRomaji / AssumedRomaji / ObservedKana / Unknown）
    pub input_mode: InputModeState,
    /// 日本語 IME がアクティブか（MS-IME, Google, ATOK 等）
    pub is_japanese_ime: bool,
    /// IME の composition window が現在表示中か（`EVENT_OBJECT_IME_SHOW`/`HIDE` 由来）。
    ///
    /// 無変換/変換キーの単独タップ生VK送出（`NicolaFsm::timeout_pending_thumb`）が
    /// composition 中の MS-IME 既定機能（かな/カタカナ切替・再変換）を誤発火させるのを
    /// 防ぐための近似シグナル。
    pub composing: bool,
    // ── Physical key state (provided by Platform) ──
    /// 修飾キー状態（OS 実状態 — コンボキー検出・NicolaFsm の OsModifierHeld 判定用）
    pub modifiers: ModifierState,
    /// 左親指キー押下時刻（None = 非押下）
    pub left_thumb_down: Option<Timestamp>,
    /// 右親指キー押下時刻（None = 非押下）
    pub right_thumb_down: Option<Timestamp>,
}

/// エンジン切替・IME 制御の特殊キーコンボを集約する構造体。
#[derive(Debug)]
pub struct SpecialKeyCombos {
    pub engine_on: Vec<ParsedKeyCombo>,
    pub engine_off: Vec<ParsedKeyCombo>,
    pub ime_on: Vec<ParsedKeyCombo>,
    pub ime_off: Vec<ParsedKeyCombo>,
    /// IME トグルキー（ADR-092 決定D Step4a）。`ime_on`/`ime_off` の後に
    /// マッチさせること（明示方向優先、`SpecialKeyCombos::match_event` 参照）。
    pub ime_toggle: Vec<ParsedKeyCombo>,
}

/// Engine への外部コマンド
#[derive(Debug)]
pub enum EngineCommand {
    /// エンジンの有効/無効を切り替える
    ToggleEngine,
    /// 外部コンテキスト喪失（IME OFF、言語切替等）
    InvalidateContext(ContextChange),
    /// 配列を切り替える
    SwapLayout(YabLayout),
    /// 特殊キーコンボを再読み込みする
    ReloadKeys { special: SpecialKeyCombos },
    /// FSM パラメータを更新する
    UpdateFsmParams {
        threshold_ms: u32,
        confirm_mode: crate::config::ConfirmMode,
        speculative_delay_ms: u32,
        /// 3キー仲裁のタイミングマージン（%、`GeneralConfig::timing_margin_percent`）
        timing_margin_percent: u32,
        /// 重なり不足判定のマージン（%、`GeneralConfig::min_overlap_margin_percent`）
        min_overlap_margin_percent: u32,
    },
    /// n-gram モデルを設定する
    SetNgramModel(crate::ngram::NgramModel),
    /// IME 状態を再チェックする（Platform 層がアトミック変数を更新済み）
    RefreshState,
    /// 前面プロセスが変更された（デバウンス後に Platform 層が検出、ADR 028）
    FocusChanged,
    /// `user_enabled` を無条件で true にする（トグルではなく強制 ON）。
    /// トレイの「状態をリセット」等、現在の ON/OFF に関わらず必ず有効化したい場合に使う。
    ForceEngineOn,
    /// ADR-294: 回復キーの内側の回復のうち、`user_enabled` を ON にするだけ（IME へは何も書かない）。
    /// 物理のひらがなキー（IME 自身が処理する）と、入力中に押された awase の回復キーが使う。
    /// active の遷移は `RefreshState` と同じく `SetOpen` を出さない（ADR-213 P2b）。
    EnableForRecovery,
}

/// ADR-294: awase が持つ回復キー（冪等なキー）の種類。`keys.ime_toggle` は冪等でないので含めない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryKey {
    /// `keys.engine_on`（既定 Ctrl+Shift+変換）。
    EngineOn,
    /// `keys.ime_on` のうち修飾（Ctrl・Shift・Alt）付きのコンボ（既定 Ctrl+変換）。修飾なしの単独キー（ADR-206 の役割）は含めない。
    ImeOnCombo,
    /// `keys.ime_off` のうち修飾（Ctrl・Shift・Alt）付きのコンボ（既定 Ctrl+無変換）。閉じる方向の回復キー（ADR-294 決定9）。
    /// 修飾なしの単独キー（無変換単独など、ADR-206 の役割）は含めない。
    ImeOffCombo,
}

#[cfg(test)]
mod tests {
    use smallvec::smallvec;

    use super::*;

    fn test_effect() -> Effect {
        Effect::Ui(UiEffect::EngineStateChanged { enabled: true })
    }

    // ── Decision factory methods ──

    #[test]
    fn pass_through_creates_pass_through() {
        let d = Decision::pass_through();
        assert!(matches!(d, Decision::PassThrough));
    }

    #[test]
    fn consumed_creates_consume_with_empty_effects() {
        let d = Decision::consumed();
        match d {
            Decision::Consume { effects } => assert!(effects.is_empty()),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    #[test]
    fn consumed_with_creates_consume_with_effects() {
        let d = Decision::consumed_with(smallvec![test_effect()]);
        match d {
            Decision::Consume { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    #[test]
    fn pass_through_with_creates_pass_through_with() {
        let d = Decision::pass_through_with(smallvec![test_effect()]);
        match d {
            Decision::PassThroughWith { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected PassThroughWith, got {:?}", other),
        }
    }

    // ── is_consumed ──

    #[test]
    fn is_consumed_true_for_consume() {
        assert!(Decision::consumed().is_consumed());
    }

    #[test]
    fn is_consumed_false_for_pass_through() {
        assert!(!Decision::pass_through().is_consumed());
    }

    #[test]
    fn is_consumed_false_for_pass_through_with() {
        assert!(!Decision::pass_through_with(smallvec![]).is_consumed());
    }

    // ── force_consume (ADR-112 決定2) ──

    #[test]
    fn force_consume_on_pass_through_becomes_consume_with_empty_effects() {
        let mut d = Decision::pass_through();
        d.force_consume();
        match d {
            Decision::Consume { effects } => assert!(effects.is_empty()),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    #[test]
    fn force_consume_on_pass_through_with_becomes_consume_preserving_effects() {
        let mut d = Decision::pass_through_with(smallvec![test_effect(), test_effect()]);
        d.force_consume();
        match d {
            Decision::Consume { effects } => assert_eq!(effects.len(), 2),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    #[test]
    fn force_consume_on_consume_is_noop() {
        let mut d = Decision::consumed_with(smallvec![test_effect()]);
        d.force_consume();
        match d {
            Decision::Consume { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    // ── push_effect ──

    #[test]
    fn push_effect_on_pass_through_promotes_to_pass_through_with() {
        let mut d = Decision::pass_through();
        d.push_effect(test_effect());
        // PassThrough + effect should become PassThroughWith, NOT Consume.
        // Consuming here would steal IME control keys from the OS.
        assert!(!d.is_consumed());
        match d {
            Decision::PassThroughWith { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected PassThroughWith, got {:?}", other),
        }
    }

    #[test]
    fn push_effect_on_consume_appends() {
        let mut d = Decision::consumed_with(smallvec![test_effect()]);
        d.push_effect(test_effect());
        match d {
            Decision::Consume { effects } => assert_eq!(effects.len(), 2),
            other => panic!("expected Consume, got {:?}", other),
        }
    }

    #[test]
    fn push_effect_on_pass_through_with_appends() {
        let mut d = Decision::pass_through_with(smallvec![test_effect()]);
        d.push_effect(test_effect());
        match d {
            Decision::PassThroughWith { effects } => assert_eq!(effects.len(), 2),
            other => panic!("expected PassThroughWith, got {:?}", other),
        }
    }

    #[test]
    fn effects_mut_on_pass_through_promotes_to_pass_through_with() {
        let mut d = Decision::pass_through();
        let effects = d.effects_mut();
        assert!(effects.is_empty());
        effects.push(test_effect());
        // PassThrough + effect should become PassThroughWith, NOT Consume.
        assert!(!d.is_consumed());
        match d {
            Decision::PassThroughWith { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected PassThroughWith, got {:?}", other),
        }
    }

    // ── prepend_effects ──

    /// `prepend_effects` は `prefix` を既存 effects の先頭に挿入する。`prefix.is_empty()`
    /// の早期 return が壊れて no-op 化すると、activation 遷移の effect（SetOpen 等）が
    /// 決定から静かに脱落する。
    #[test]
    fn prepend_effects_orders_prefix_before_existing() {
        let mut d = Decision::consumed_with(smallvec![test_effect()]);
        d.prepend_effects(smallvec![Effect::Ime(ImeEffect::SetOpen {
            open: true,
            press: None
        })]);
        match d {
            Decision::Consume { effects } => {
                assert_eq!(effects.len(), 2);
                assert!(matches!(
                    effects[0],
                    Effect::Ime(ImeEffect::SetOpen { open: true, .. })
                ));
                assert!(matches!(
                    effects[1],
                    Effect::Ui(UiEffect::EngineStateChanged { .. })
                ));
            }
            other => panic!("expected Consume, got {other:?}"),
        }
    }

    #[test]
    fn prepend_effects_is_noop_for_empty_prefix() {
        let mut d = Decision::consumed_with(smallvec![test_effect()]);
        d.prepend_effects(smallvec![]);
        match d {
            Decision::Consume { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected Consume, got {other:?}"),
        }
    }

    /// `PassThrough` への `prepend_effects` は `effects_mut()` 経由で `PassThroughWith`
    /// に昇格するはず（`effects_mut_on_pass_through_promotes_to_pass_through_with` の
    /// `prepend_effects` 版）。
    #[test]
    fn prepend_effects_on_pass_through_promotes_to_pass_through_with() {
        let mut d = Decision::pass_through();
        d.prepend_effects(smallvec![test_effect()]);
        assert!(!d.is_consumed());
        match d {
            Decision::PassThroughWith { effects } => assert_eq!(effects.len(), 1),
            other => panic!("expected PassThroughWith, got {other:?}"),
        }
    }

    // ── find_ime_set_open ──

    #[test]
    fn find_ime_set_open_returns_none_for_pass_through() {
        assert_eq!(Decision::pass_through().find_ime_set_open(), None);
    }

    #[test]
    fn find_ime_set_open_finds_set_open_among_other_effects() {
        let d = Decision::consumed_with(smallvec![
            test_effect(),
            Effect::Ime(ImeEffect::SetOpen {
                open: false,
                press: None
            }),
        ]);
        assert_eq!(d.find_ime_set_open(), Some(false));
    }

    // 2026-07-05: フォーカス遷移 settle 期間中に Engine が発行した SetOpen effect を
    // 呼び出し側 (key_pipeline.rs の kp_run_inner) が effects_mut().retain() で
    // 取り除く際に使う、まさにそのパターンを固定するテスト。
    // これを怠ると decision.effects に SetOpen が残ったまま kp_stage_execute に渡り、
    // 実際に SendInput(VK_IME_OFF 等) が発行されてしまう (belief 側だけフィルタしても
    // 効果がない、という2026-07-05 の実機バグの再発防止)。
    #[test]
    fn retaining_non_set_open_effects_removes_set_open_but_keeps_others() {
        let mut d = Decision::consumed_with(smallvec![
            test_effect(),
            Effect::Ime(ImeEffect::SetOpen {
                open: false,
                press: None
            }),
        ]);
        assert_eq!(d.find_ime_set_open(), Some(false));

        d.effects_mut()
            .retain(|e| !matches!(e, Effect::Ime(ImeEffect::SetOpen { .. })));

        assert_eq!(
            d.find_ime_set_open(),
            None,
            "SetOpen effect が取り除かれた後は見つからない"
        );
        match d {
            Decision::Consume { effects } => {
                assert_eq!(effects.len(), 1, "SetOpen 以外の effect は残る");
            }
            other => panic!("expected Consume, got {:?}", other),
        }
    }
}
