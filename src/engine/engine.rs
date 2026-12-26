//! 新 Engine: NicolaFsm + 特殊キー処理を統合するラッパー。
//!
//! `on_input` / `on_timeout` / `on_command` が唯一のエントリポイント。
//! OS API を一切呼ばず、副作用は `Decision` として返す。
//!
//! # 設計方針
//!
//! Engine は near-pure function として設計されている。
//! - 物理キー状態（修飾キー、親指キー）は Platform 層が InputTracker で追跡し、
//!   InputContext 経由で毎回渡す
//! - IME ガード（遷移中のキーバッファリング）は Platform 層が担当する
//! - Engine は InputContext のスナップショットだけで判断する（先読みしない）

use crate::config::ParsedKeyCombo;
use crate::types::{
    ContextChange, KeyAction, KeyClassification, KeyEventType, RawKeyEvent, ShadowImeAction, VkCode,
};

use super::decision::{
    ActivationState, Decision, Effect, EffectVec, EngineCommand, ImeEffect, InactiveReason,
    InputContext, InputEffect, RecoveryKey, SpecialKeyCombos, UiEffect,
};
use super::fsm_adapter::FsmAdapter;
use super::fsm_types::{ModeKeyConfig, ModifierState, TextKeyConfig, ThumbRawVkEmission};
use super::input_tracker::PhysicalKeyState;
use super::key_lifecycle::{KeyLifecycle, UpDuty};
use super::nicola_fsm::NicolaFsm;

/// 特殊キーコンボのマッチ結果
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(super) enum SpecialKeyMatch {
    EngineOn,
    EngineOff,
    ImeOn,
    ImeOff,
    /// IME の ON/OFF を反転する（ADR-092 決定D Step4a）。
    ImeToggle,
}

/// 統合エンジン: NicolaFsm + 特殊キー処理
///
/// Engine の有効状態は2軸で決まる:
/// - `user_enabled`: ユーザーの意図（ホットキー/トレイで操作）= FSM の `enabled` フラグ
/// - 環境前提条件: `InputContext { ime_on, is_romaji, is_japanese_ime, ... }` — Platform 層が毎回渡す
/// - 実効状態: `compute_state(ctx)` が `ActivationState::Active` を返すとき
///
/// Engine は前提条件を内部にキャッシュしない。毎回の呼び出しで Platform 層から受け取る。
///
/// `on_input` が唯一のキーイベントエントリポイント。
/// OS API を一切呼ばず、副作用は `Decision` として返す。
#[allow(missing_debug_implementations)]
pub struct Engine {
    adapter: FsmAdapter,
    special_keys: SpecialKeyCombos,
    /// 自動検出された IME トグルキー（ADR-092 決定D Step4a、MS-IME
    /// レジストリの `KeyAssignmentCtrlSpace`/`KeyAssignmentShiftSpace` 由来。
    /// GJI側のconfig1.db由来検出〈旧Step4c〉はADR-179で撤去し、無変換/
    /// 変換は親指キー配置に関わらず`shadow_action` override経由の
    /// follow-only経路へ一本化した）。
    /// `special_keys.ime_toggle`（ユーザーが `config.toml` に明示設定した分）
    /// とは別に保持し、`config.toml` へは一切書き込まない（決定C: Manual は
    /// 永続化、AutoDetected はライブ計算のみ）。`special_keys.ime_toggle` の
    /// 内容に関わらず常に併用される（2026-08-16 ユーザー判断、明示 ∪ 自動。
    /// 既定で `ime_on`/`ime_off`/`ime_toggle` が非空なため、旧・決定C R1の
    /// 「手動が非空なら自動を一切見ない」仕様のままでは自動検出が既定設定の
    /// ユーザーには永久に効かなかった）。
    ime_toggle_auto: Vec<ParsedKeyCombo>,
    /// キーの Down/Up ペア追跡
    lifecycle: KeyLifecycle,
    /// 直前の実効状態（遷移検知用）
    prev_activation: ActivationState,
    /// 直近の `on_timeout` でソロ連打緊急 OFF が発動したかの 1 ショットフラグ。
    /// Platform 層がトレイ通知を出すかどうかの判定に使う（`take_solo_off_notification`）。
    solo_off_notify: bool,
    /// ADR-206: Phase 1（特殊キー照合）で KeyDown を Consume した**親指キー**の VK。
    /// 最初の Down で開閉を書くとエンジンが活性化するため、自動リピートの Down は Phase 1 に来ず
    /// FSM に新しい PendingThumb として入り、離した時に `forced_open_action` がもう一度発火してしまう
    /// （押して開き離して閉じる二重トグル）。この印がある間の同じ VK の `was_down` Down は Phase 1 の前で
    /// `Decision::consumed()` を返して FSM に渡さない。同じ VK の KeyUp・非リピート Down（置き直し）・
    /// `release_pending_and_reinject`（flush・フォーカス変更）で更新/消去する。印が残っても失われるのは押下1回で、永続しない。
    phase1_held: Option<VkCode>,
}

impl Engine {
    #[must_use]
    pub const fn new(fsm: NicolaFsm, special_keys: SpecialKeyCombos) -> Self {
        Self {
            adapter: FsmAdapter::new(fsm),
            special_keys,
            ime_toggle_auto: Vec::new(),
            lifecycle: KeyLifecycle::new(),
            prev_activation: ActivationState::Inactive(InactiveReason::UserDisabled),
            solo_off_notify: false,
            phase1_held: None,
        }
    }

    /// MS-IME レジストリ自動検出（Ctrl+Space/Shift+Space）または GJI
    /// config1.db（`GjiImeKeys.toggle`）由来の IME トグルキーを設定する
    /// （ADR-092 決定D Step4a/Step4c）。IME 種別確定イベントのたびに呼び直され、
    /// 呼ばれるたびに丸ごと置き換わる（決定C R2、計算は毎回やり直す）。
    pub fn set_ime_toggle_auto_keys(&mut self, keys: Vec<ParsedKeyCombo>) {
        self.ime_toggle_auto = keys;
    }

    /// ソロ N 連打でエンジン OFF を発動するキーを設定する。
    /// `VkCode(0)` を渡すと機能を無効にする。
    pub const fn set_engine_off_solo_repeat_vk(&mut self, vk: VkCode) {
        self.adapter.set_engine_off_solo_repeat_vk(vk);
    }

    /// Space 親指キーのフォールバック挙動を設定する。
    ///
    /// `space_thumb_vk` は `left_thumb_key`/`right_thumb_key` のいずれかが
    /// Space (`VK_SPACE`) に解決された場合の VK コード（Platform 層が判定して渡す。
    /// どちらも Space でなければ `None`）。`ignore_composing_guard`/`shift_literal`
    /// は `GeneralConfig` の同名フィールドにそのまま対応する。
    pub const fn set_space_thumb_config(
        &mut self,
        space_thumb_vk: Option<VkCode>,
        config: TextKeyConfig,
    ) {
        self.adapter.set_space_thumb_config(space_thumb_vk, config);
    }

    /// ADR-120 決定0a 項目7(a)専用: 物理 BACKSPACE の VK コードを設定する
    /// （Platform 層が判定して渡す。未呼び出しなら項目7(a)の集計は行わない）。
    pub const fn set_backspace_vk(&mut self, vk: Option<VkCode>) {
        self.adapter.set_backspace_vk(vk);
    }

    /// ADR-120 決定0a: 3キー仲裁の判定過程・訂正発生を観測する累積カウンタを返す。
    /// 起動からの累積値であり、実際の変換結果には一切影響しない
    /// （`crates/awase-windows/src/bug_report.rs` からの読み取り用途）。
    #[must_use]
    pub const fn retro_eval_stats(&self) -> &crate::engine::retro_eval_stats::RetroEvalStats {
        self.adapter.retro_eval_stats()
    }

    /// 無変換/変換キー単独タップの composing 中ガードの扱いを設定する。
    ///
    /// `muhenkan_vk`/`henkan_vk` は `left_thumb_key`/`right_thumb_key` がそれぞれ
    /// 無変換/変換に解決された場合の VK コード（Platform 層が判定して渡す。
    /// 割り当てられていなければ `None`）。各 `ignore_composing_guard` は
    /// `GeneralConfig` の同名フィールドにそのまま対応する。
    /// `muhenkan`/`henkan` の各フィールドは `GeneralConfig` の同名フィールド
    /// （`muhenkan_solo_tap_ignore_composing_guard`/`muhenkan_solo_tap_always_suppress`/
    /// `henkan_solo_tap_ignore_composing_guard`/`henkan_solo_tap_always_suppress`）に
    /// そのまま対応する。
    pub const fn set_thumb_key_solo_tap_config(
        &mut self,
        muhenkan_vk: Option<VkCode>,
        muhenkan: ModeKeyConfig,
        henkan_vk: Option<VkCode>,
        henkan: ModeKeyConfig,
    ) {
        self.adapter
            .set_thumb_key_solo_tap_config(muhenkan_vk, muhenkan, henkan_vk, henkan);
    }

    /// 無変換単独タップの専用 Fn キー変換モード（ADR-091 §D3.2）を設定する。
    /// `GeneralConfig::muhenkan_solo_tap_dedicated_fn_key` を解決した VK コードを
    /// 渡す。`set_thumb_key_solo_tap_config` とは独立して呼び出せる。
    pub const fn set_muhenkan_solo_tap_dedicated_fn_key(&mut self, vk: Option<VkCode>) {
        self.adapter.set_muhenkan_solo_tap_dedicated_fn_key(vk);
    }

    /// ADR-192 決定3b: Platform 層で bare `keys.ime_*` と分類した
    /// 無変換/変換の強制 open 軸操作を設定する。
    pub const fn set_thumb_forced_open_actions(
        &mut self,
        muhenkan: Option<ShadowImeAction>,
        henkan: Option<ShadowImeAction>,
    ) {
        self.adapter.set_thumb_forced_open_actions(muhenkan, henkan);
    }

    /// ADR-206: IME 設定由来の役割（`ModeKeyConfig` が Passthrough のときだけ発火）を設定する。
    pub const fn set_thumb_role_open_actions(
        &mut self,
        muhenkan: Option<ShadowImeAction>,
        henkan: Option<ShadowImeAction>,
    ) {
        self.adapter.set_thumb_role_open_actions(muhenkan, henkan);
    }

    /// 現在設定されている役割由来の open 軸操作 `(無変換, 変換)`（押した側だけを更新するため）。
    #[must_use]
    pub const fn thumb_role_open_actions(
        &self,
    ) -> (Option<ShadowImeAction>, Option<ShadowImeAction>) {
        self.adapter.thumb_role_open_actions()
    }

    /// 現在設定されている無変換/変換の強制 open 軸操作 `(無変換, 変換)`（bare `keys.ime_*` 由来）。
    #[must_use]
    pub const fn thumb_forced_open_actions(
        &self,
    ) -> (Option<ShadowImeAction>, Option<ShadowImeAction>) {
        self.adapter.thumb_forced_open_actions()
    }

    /// 修飾なしの `vk` が、明示された IME 制御コンボ（`ime_on`/`ime_off`/`ime_toggle`、自動検出トグル）に
    /// 含まれるか（ADR-199 決定8）。含まれるキーには役割由来の `shadow_action` を付けない:
    /// 付けると1回の押下で Engine の照合と役割の両方が開閉を書き、打ち消し合う。
    #[must_use]
    pub fn has_bare_ime_combo(&self, vk: VkCode) -> bool {
        let bare = |k: &ParsedKeyCombo| k.vk == vk && !k.ctrl && !k.shift && !k.alt;
        self.special_keys.ime_on.iter().any(bare)
            || self.special_keys.ime_off.iter().any(bare)
            || self.special_keys.ime_toggle.iter().any(bare)
            || self.ime_toggle_auto.iter().any(bare)
    }

    /// 修飾なしの `vk` に対する、明示 config（`ime_on`/`ime_off`/`ime_toggle`）由来の open 軸操作
    /// （[`SpecialKeyCombos::bare_ime_action`]）。ADR-199 決定16 で無変換/変換の役割由来の操作と合成するときの、
    /// config 側の値（config が優先する）。
    #[must_use]
    pub fn bare_ime_action(&self, vk: VkCode) -> Option<ShadowImeAction> {
        self.special_keys.bare_ime_action(vk)
    }

    /// Enter 親指キーのフォールバック挙動を設定する。
    ///
    /// `enter_thumb_vk` は `left_thumb_key`/`right_thumb_key` のいずれかが
    /// Enter (`VK_RETURN`) に解決された場合の VK コード（Platform 層が判定して渡す。
    /// どちらも Enter でなければ `None`）。`ignore_composing_guard`/`shift_literal`
    /// は `GeneralConfig` の同名フィールドにそのまま対応する。
    pub const fn set_enter_thumb_config(
        &mut self,
        enter_thumb_vk: Option<VkCode>,
        config: TextKeyConfig,
    ) {
        self.adapter.set_enter_thumb_config(enter_thumb_vk, config);
    }

    /// 親指+小指シフト複合面の有効/無効を設定する。
    pub const fn set_thumb_shift_faces_enabled(&mut self, enabled: bool) {
        self.adapter.set_thumb_shift_faces_enabled(enabled);
    }

    /// 3キー仲裁・重なり判定のタイミングマージンを設定する
    /// （`GeneralConfig::timing_margin_percent`/`min_overlap_margin_percent`）。
    /// 起動時（`bootstrap.rs`）から呼ぶ。reload 時は `UpdateFsmParams` 経由。
    pub fn set_timing_margins(
        &mut self,
        timing_margin_percent: u32,
        min_overlap_margin_percent: u32,
    ) {
        self.adapter
            .set_timing_margins(timing_margin_percent, min_overlap_margin_percent);
    }

    /// `GeneralConfig` の調整可能フィールドを一括反映する
    /// （`NicolaFsm::apply_general_config` 参照、/code-review指摘、
    /// PR #127、7回目）。起動時（`bootstrap.rs`）から呼ぶ。
    pub fn apply_general_config(&mut self, config: &crate::config::GeneralConfig) {
        self.set_timing_margins(
            config.timing_margin_percent,
            config.min_overlap_margin_percent,
        );
    }

    /// InputContext から実効状態を `ActivationState` で返す。
    ///
    /// 判定順: user_enabled → is_japanese_ime → ime_on → is_romaji
    /// 各条件が false のとき対応する `InactiveReason` を返す。
    #[must_use]
    pub const fn compute_state(&self, ctx: &InputContext) -> ActivationState {
        if !self.adapter.is_enabled() {
            return ActivationState::Inactive(InactiveReason::UserDisabled);
        }
        if !ctx.is_japanese_ime {
            return ActivationState::Inactive(InactiveReason::NotJapaneseIme);
        }
        if !ctx.ime_on {
            return ActivationState::Inactive(InactiveReason::ImeOff);
        }
        if !ctx.input_mode.is_romaji_capable() {
            return ActivationState::Inactive(InactiveReason::NotRomajiInput);
        }
        ActivationState::Active
    }

    /// エンジンが非活性で、その理由が IME OFF か（ADR-255 決定2 条件1）。
    /// `UserDisabled`/`NotJapaneseIme`/`NotRomajiInput` は含めない。判断は
    /// `compute_state` のままで、呼び出し側が再実装しない。
    #[must_use]
    pub const fn ime_off_inactive(&self, ctx: &InputContext) -> bool {
        matches!(
            self.compute_state(ctx),
            ActivationState::Inactive(InactiveReason::ImeOff)
        )
    }

    /// このキーに、エンジンが知る IME の機能（遅いルールが奪ってはならないもの）があるか
    /// （ADR-255 決定2 条件6-i の4源）: bare の `keys.ime_*`・明示の IME 制御コンボ・専用 Fn キー・
    /// 強制 open 軸操作・IME 設定由来の役割（`thumb_role_open_actions`、単独タップ設定が Passthrough かどうかは
    /// 問わない）・IME 側が定める開閉の方向（`ime_relevance.sync_direction`）。
    /// `thumb_open_role_action` は流用しない（役割があっても単独タップ設定が Passthrough でないとき `None` を返す
    /// ので、「役割なし」と読むと IME を開く手段を奪う）。判断はここに閉じ、殻は再実装しない。
    #[must_use]
    pub fn key_has_ime_function(&self, event: &RawKeyEvent) -> bool {
        let vk = event.vk_code;
        self.special_keys.bare_ime_action(vk).is_some()
            || self.has_bare_ime_combo(vk)
            || self.adapter.thumb_has_ime_function(vk)
            || event.ime_relevance.sync_direction.is_some()
    }

    /// シェルが（エンジンの判断の後で）消費した KeyDown を、エンジンの `KeyLifecycle` に登録する
    /// （ADR-255 決定4）。エンジンは素通しの KeyDown を記録しないので、シェルが消費したときは
    /// この口で「対応する KeyUp を消費する義務」と、最初の押下なら `phase1_held` を立てる。
    /// **エンジンの判断（活性/非活性・FSM の状態）は変えない**。
    ///
    /// `phase1_held` は `is_bare_thumb` を見ずに立てる（Opus レビュー R-M1）: `LeftThumb`/`RightThumb` への
    /// 分類は設定した親指キーにしか付かず（`hook.rs::classify_key`）、右親指を Space にした構成では
    /// 変換は `Passthrough` になる。そこで立てないと、リピートの Down が素通しになり、Up だけが
    /// 飲まれる Down/Up の非対称になる。ガードは vk だけで判定するので、親指でなくても働く。
    /// リピートの Down（`was_down`）と KeyUp は何もしない（KeyUp を登録すると次の Up が飲まれる）。
    pub fn record_shell_consumed(&mut self, event: &RawKeyEvent) {
        if !matches!(event.event_type, KeyEventType::KeyDown) {
            debug_assert!(false, "record_shell_consumed は KeyDown だけに呼ぶ");
            return;
        }
        self.lifecycle.on_key_down_consumed(event);
        if !event.was_down {
            self.phase1_held = Some(event.vk_code);
        }
    }

    /// InputContext から実効状態を bool で返す（後方互換 API）。
    #[must_use]
    pub const fn compute_active(&self, ctx: &InputContext) -> bool {
        self.compute_state(ctx).is_active()
    }

    /// `output_history` の `pending_releases` を解放し、`KeyLifecycle` に残る
    /// Consume 義務も同期して解放して `effects` に追記する（ADR-112コードレビュー
    /// 指摘）。コンテキストを丸ごと喪失する場面（`check_active_transition` の
    /// active→inactive分岐・`handle_focus_changed`）で共通して必要になる処理を
    /// 一本化した（/code-review 指摘: 元は両呼び出し元に同一ロジックが
    /// コピペされており、将来の修正が片方だけに適用され再発するリスクが
    /// あった）。
    ///
    /// 呼び出し順序が重要: `release_all_pending_output`（`output_history` 側）を
    /// 先に呼び、それが発行した `KeyUp(vk)` の VK 集合を、`flush_pending_key_ups`
    /// （`KeyLifecycle` 側）の再注入から除外する。これをしないと、`output_history`
    /// に記録済みの同じ物理キーに対して独立した KeyUp が二重に注入される
    /// （/code-review 指摘）。
    fn release_pending_and_reinject(&mut self, effects: &mut EffectVec) {
        let released_output_effects = self.adapter.release_all_pending_output();
        // release_all_pending_output は高々1件の SendKeys effect しか積まない
        // ため、この集合は実質「今押されている物理キー」の数のオーダー
        // （通常0〜数件）に収まる。HashSet ではなく Vec + 線形探索で十分
        // （/code-review 指摘）。
        let released_vks: Vec<VkCode> = released_output_effects
            .iter()
            .filter_map(|e| match e {
                Effect::Input(InputEffect::SendKeys(actions)) => Some(actions.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|a| match a {
                KeyAction::KeyUp(vk) => Some(*vk),
                _ => None,
            })
            .collect();
        // Phase 1（特殊キー等）でのみ consume され output_history にエントリを
        // 残さないキーは release_all_pending_output ではカバーされないため、
        // flush_pending_key_ups の戻り値を明示的に ReinjectKey として再注入する。
        // これを捨てていると、そのキーの実物理 KeyUp が後で来たとき
        // take_key_up_duty は既に空になった active_keys から UpDuty::None を
        // 返し、Engine が非活性であれば生の KeyUp がそのまま OS へ通ってしまう。
        let pending_key_ups = self.lifecycle.flush_pending_key_ups();
        self.phase1_held = None;
        for evt in pending_key_ups {
            if !released_vks.contains(&evt.vk_code) {
                effects.push(Effect::Input(InputEffect::ReinjectKey(evt)));
            }
        }
        effects.extend(released_output_effects);
    }

    /// 実効状態の遷移を検知し、必要な Effect（flush, UI 通知）を返す。
    fn check_active_transition(&mut self, ctx: &InputContext) -> EffectVec {
        let new_state = self.compute_state(ctx);
        let was_active = self.prev_activation.is_active();
        let now_active = new_state.is_active();
        let mut effects = EffectVec::new();

        // [diag-engine-active] BUG-42系（belief と engine active state の乖離、
        // 「IME ON なのに Engine OFF のまま」）の切り分け用の一時的な診断ログ。
        // 既存の `Engine {activated,deactivated}` ログは active/inactive が
        // "遷移した" 場合にしか出ないため、ime_on=true のまま何らかの理由で
        // 非活性が継続している（＝遷移が起きない）ケースを毎キー入力ごとに
        // 可視化する。遷移の有無を問わず出すため tracing::debug! で十分な頻度に留める。
        if ctx.ime_on && !now_active {
            tracing::debug!(
                "[diag-engine-active] ime_on=true なのに非活性: reason={:?} \
                 romaji_capable={} japanese={} user_enabled={} was_active={} input_mode={:?}",
                new_state,
                ctx.input_mode.is_romaji_capable(),
                ctx.is_japanese_ime,
                self.adapter.is_enabled(),
                was_active,
                ctx.input_mode,
            );
        }

        if was_active != now_active {
            if !now_active {
                // active → inactive: 保留キーをフラッシュ。
                // ctx.composing はこの呼び出し時点の最新値であり、保留キーが入力された
                // 時点と同一ウィンドウ/コンテキストである保証がない（フォーカス変更に
                // 伴う non-active 化等）ため Denied を渡し、保留中の親指キーによる
                // 生の機能VK送出（Space フォールバック等）を無条件禁止する
                // （`ThumbRawVkEmission` の doc 参照。かな出力には無関係）。
                let reason = new_state.to_context_change();
                let flush = self
                    .adapter
                    .flush_to_effects(reason, ThumbRawVkEmission::Denied);
                effects.extend(flush);
                self.release_pending_and_reinject(&mut effects);
            }
            tracing::info!(
                "Engine {} (ime={}, romaji={}, japanese={}, user={}, reason={:?})",
                if now_active {
                    "activated"
                } else {
                    "deactivated"
                },
                ctx.ime_on,
                ctx.input_mode.is_romaji_capable(),
                ctx.is_japanese_ime,
                self.adapter.is_enabled(),
                new_state,
            );
        }

        // ADR-213 決定3(P2b): 観測・RefreshState 由来の遷移は SetOpen を出さない（ユーザーの
        // キーに応答する書き込みは shadow toggle の明示 actuation が担う）。UI 更新は従来どおり。
        let transition_effects = self.transition_activation(new_state, false);
        effects.extend(transition_effects);
        effects
    }

    /// 実効状態を新しい状態に遷移させ、変化があった場合に SetOpen + UiEffect を返す。
    ///
    /// inactive → active: OS IME を強制的に開く（"nonaiyo" 問題対策）
    /// active → inactive: OS IME を強制的に閉じる（対称性のため）
    ///   ただし NotRomajiInput（tray での英数モード選択等）の場合は SetOpen(false) を出さない。
    ///   ユーザーが既に望むモード（全角英数等）を選択済みなので、VK_DBE_ALPHANUMERIC を
    ///   追加送信すると全角英数→半角英数のような意図しない conv 変化が起きる。
    /// 同じ状態: 空の EffectVec
    ///
    /// `emit_set_open`: false なら `SetOpen` を出さない（`EngineStateChanged` は出す。ADR-213 P2b）。
    ///
    fn transition_activation(
        &mut self,
        new_state: ActivationState,
        emit_set_open: bool,
    ) -> EffectVec {
        let was_active = self.prev_activation.is_active();
        let now_active = new_state.is_active();
        let mut effects = EffectVec::new();

        if was_active != now_active {
            let suppress_set_open = matches!(
                new_state,
                ActivationState::Inactive(InactiveReason::NotRomajiInput)
            );
            if !suppress_set_open && emit_set_open {
                effects.push(Effect::Ime(ImeEffect::SetOpen {
                    open: now_active,
                    press: None,
                }));
            }
            // NotRomajiInput の場合は SetOpen が不要。
            // ユーザーが選択した kana/katakana モードをそのまま維持する。
            effects.push(Effect::Ui(UiEffect::EngineStateChanged {
                enabled: now_active,
            }));
            self.prev_activation = new_state;
        }
        effects
    }

    /// キーイベントの統合エントリポイント。
    ///
    /// 処理フロー:
    /// 1. KeyUp の Consume 義務を予約（`UpDuty`、まだ Decision は確定しない）
    /// 2. 特殊キー（エンジン ON/OFF + IME 制御）
    /// 3. 実効状態チェック + 遷移検知
    /// 4. NicolaFsm 処理
    /// 5. 唯一の出口で、義務があれば `force_consume` により Consume へ格上げ
    ///
    /// ADR-112 決定2: 旧実装は Phase 1（KeyUp 自動追跡）が「Consume 済み
    /// KeyDown に対応する KeyUp」を早期 return で即 `Decision::consumed()` に
    /// し、`NicolaFsm::on_key_up` 配下の KeyUp 処理（`handle_key_up_pending_
    /// char_thumb` の重なり判定含む）が実運用で一切呼ばれないという構造的
    /// リグレッション（BUG-101）を生んでいた。本実装は「OS へ漏らさない」
    /// という義務の予約と、「イベントを FSM に渡すかどうか」を分離し、
    /// イベントは義務の有無によらず常に FSM まで届ける。義務があれば、
    /// この関数の唯一の出口で機械的に Consume へ格上げする（Effects は
    /// 落とさない）。
    pub fn on_input(&mut self, event: RawKeyEvent, ctx: &InputContext) -> Decision {
        let is_key_down = matches!(event.event_type, KeyEventType::KeyDown);
        let up_duty = if is_key_down {
            UpDuty::None
        } else {
            if self.phase1_held == Some(event.vk_code) {
                self.phase1_held = None;
            }
            self.lifecycle.take_key_up_duty(event.vk_code)
        };

        let mut decision = self.on_input_body(event, ctx, is_key_down, up_duty);
        if up_duty == UpDuty::Consume {
            decision.force_consume();
        }
        decision
    }

    /// `on_input` の本体（Phase 1〜4）。`up_duty` は Phase 2 の非活性早期 return
    /// でのみ参照する——非活性中に Consume 義務のある KeyUp が来た場合、
    /// chord 判定（`state`）を一切再開せず、`release_only` で `output_history`
    /// の解放索引の掃除と対応する `KeyUp` の発行だけを行う
    /// （`flush(ContextChange::ImeOff)` と同じ「コンテキストを失ったら
    /// 同時打鍵判定を再開しない」方針）。それ以外の経路は旧実装の
    /// Phase 1〜3 と同一。
    fn on_input_body(
        &mut self,
        event: RawKeyEvent,
        ctx: &InputContext,
        is_key_down: bool,
        up_duty: UpDuty,
    ) -> Decision {
        // ADR-206: Phase 1 で Consume した親指の自動リピートは Phase 1 に閉じる（FSM に新しい PendingThumb として入れない）。
        if is_key_down && event.was_down && self.phase1_held == Some(event.vk_code) {
            return Decision::consumed();
        }

        // Phase 1: Special keys (engine toggle + IME control)
        if is_key_down {
            if let Some(decision) = self.check_special_keys(ctx, &event) {
                if decision.is_consumed() {
                    self.lifecycle.on_key_down_consumed(&event);
                    if !event.was_down && Self::is_bare_thumb(&event, ctx.modifiers) {
                        self.phase1_held = Some(event.vk_code);
                    }
                }
                return decision;
            }
        }

        // Phase 2: Active state check + transition detection
        let transition_effects = self.check_active_transition(ctx);
        if !self.compute_active(ctx) {
            if up_duty == UpDuty::Consume {
                let mut decision = self.adapter.release_only(&event);
                decision.prepend_effects(transition_effects);
                return decision;
            }
            if transition_effects.is_empty() {
                return Decision::pass_through();
            }
            return Decision::pass_through_with(transition_effects);
        }

        // Phase 3: NicolaFsm
        let phys = PhysicalKeyState::from_ctx(ctx, &event);
        let mut decision = self.adapter.on_event(event, &phys);
        if is_key_down && decision.is_consumed() {
            self.lifecycle.on_key_down_consumed(&event);
        }

        // ソロ連打によるエンジン OFF トリガー（`on_timeout` と同じ扱いをここにも必要）。
        // `engine_off_solo_repeat` を親指キー以外の VK（既定 VK_INSERT）に割り当てた
        // 場合、`handle_bypass` は該当キーの KeyDown を同期的に処理する時点で
        // `engine_off_requested` を立てる。この VK にはタイマーが紐付かないため
        // `on_timeout` は永久に呼ばれず、drain をそちらだけに頼ると 5 連打しても
        // 何も起きない（2026-08-26 コードレビュー指摘、report1）。
        if self.adapter.take_engine_off_requested() {
            tracing::info!("Engine OFF triggered by consecutive solo key presses");
            self.solo_off_notify = true;
            return self.apply_special_key_match(&SpecialKeyMatch::EngineOff, ctx);
        }

        decision.prepend_effects(transition_effects);
        self.apply_ime_open_request(&mut decision, ctx);
        decision
    }

    /// タイマー満了時のエントリポイント。
    pub fn on_timeout(&mut self, timer_id: usize, ctx: &InputContext) -> Decision {
        let phys = PhysicalKeyState::from_ctx_snapshot(ctx);

        // Engine が非活性なら on_timeout せず flush（コンテキスト喪失）。
        // 非活性化の理由（IME OFF・フォーカス変更等）を問わず、保留キーが入力された
        // 時点と同一コンテキストである保証がないため Denied を渡す。
        if !self.compute_active(ctx) {
            return self
                .adapter
                .flush(ContextChange::ImeOff, ThumbRawVkEmission::Denied);
        }

        let mut decision = self.adapter.on_timeout(timer_id, &phys, ctx.composing);

        // ソロ連打によるエンジン OFF トリガー
        if self.adapter.take_engine_off_requested() {
            tracing::info!("Engine OFF triggered by consecutive solo key presses");
            self.solo_off_notify = true;
            return self.apply_special_key_match(&SpecialKeyMatch::EngineOff, ctx);
        }

        self.apply_ime_open_request(&mut decision, ctx);
        decision
    }

    /// `NicolaFsm::take_ime_open_requested`（ADR-092 決定D Step4b、無変換/変換
    /// 単独タップの IME open 軸への肩代わり）を確認し、あれば `decision` の
    /// 既存の効果（キー抑止・タイマー等）を保ったまま `Effect::Ime(SetOpen)`
    /// を追加する。`Effect::Ime(SetOpen)` の
    /// 既存の消費経路（`awase-windows::key_pipeline::kp_stage_post_decision`）
    /// で `UserIntentSource::Command`（「awase エンジン内部の判断」）として
    /// 記録される——新しい witness 種別は不要（Opus コードレビュー指摘、
    /// 当初案の `SyncKey` witness は無変換/変換の毎打鍵で誤発火する致命的な
    /// 欠陥があった）。
    fn apply_ime_open_request(&mut self, decision: &mut Decision, ctx: &InputContext) {
        let Some(request) = self.adapter.take_ime_open_requested() else {
            return;
        };
        let new_open = request.action.resolve(ctx.ime_on);
        tracing::info!(
            "IME open axis delegated (solo tap, key semantics absorption) → {new_open} press={:?}",
            request.press
        );
        // ime_on/ime_off コンボキーと同じ `ime_set_open_effects` を経由する
        // （`prev_activation` を進めて次打鍵での重複 SetOpen を防ぐため必須、
        // 直接 push_effect してはならない。上のdoc参照）。
        // ADR-208 決定2 D1: 単独タップの確定点（KeyUp/タイムアウト/次のキー）は保留開始 KeyDown と別のイベントなので、
        // 保留開始の押下 ID（`PendingThumbData::press_id`）を `SetOpen.press` へ運ぶ。
        let mut effects = self.ime_set_open_effects(ctx, new_open);
        for effect in &mut effects {
            if let Effect::Ime(ImeEffect::SetOpen { press, .. }) = effect {
                *press = request.press;
            }
        }
        for effect in effects {
            decision.push_effect(effect);
        }
    }

    /// `ime_open_requested`（あれば）を適用せずに捨てる。`on_command` の
    /// `ToggleEngine`/`SwapLayout` アーム専用（コメント参照）。
    ///
    /// `on_input`/`on_timeout` は `apply_ime_open_request` を必ず呼ぶため、
    /// このワンショットチャネルが「取り出されないまま残留し、無関係な
    /// 次のイベントで誤発火する」経路を `on_command` の全アームで塞ぐ必要が
    /// ある（Opus コードレビュー指摘: `ToggleEngine`/`SwapLayout` は
    /// `on_command` 経由でのみ到達し、どちらも取り出し漏れがあった）。
    const fn discard_ime_open_request(&mut self) {
        let _ = self.adapter.take_ime_open_requested();
    }

    /// 直近の `on_timeout` でソロ連打緊急 OFF が発動したかを取得する（1 ショット）。
    ///
    /// Platform 層がトレイ通知等でユーザーに「engine が緊急停止したこと」と
    /// 復帰方法を知らせるために使う。通常の `Ctrl+Shift+変換/無変換` による
    /// 意図的な engine on/off ではこのフラグは立たない。
    pub fn take_solo_off_notification(&mut self) -> bool {
        std::mem::take(&mut self.solo_off_notify)
    }

    /// 外部コマンドの統合エントリポイント。
    ///
    /// `toggle_engine`, `invalidate_engine_context`, `swap_layout` 等の個別メソッドを
    /// 単一のディスパッチに集約する。
    pub fn on_command(&mut self, cmd: EngineCommand, ctx: &InputContext) -> Decision {
        match cmd {
            EngineCommand::ToggleEngine => {
                let old_active = self.compute_active(ctx);
                let (user_enabled, mut decision) = self.adapter.toggle_enabled();
                let new_active = self.compute_active(ctx);
                tracing::info!(
                    "Engine user_enabled toggled: {} (active: {})",
                    if user_enabled { "ON" } else { "OFF" },
                    if new_active { "ON" } else { "OFF" },
                );
                if user_enabled && !new_active {
                    // ユーザーが明示的に有効化したが ime_on=false 等で active になれない。
                    // pseudo_ctx で IME 強制 ON + tray 更新を行う。
                    self.apply_engine_on_with_ime_recovery(ctx, &mut decision);
                } else {
                    self.apply_active_transition(old_active, new_active, &mut decision);
                }
                // `self.adapter.toggle_enabled()` 内部の flush が保留中の親指キーを
                // 「単独タップ確定」として解決しうるため、ADR-092 Step4b の
                // `ime_open_requested` がセットされている可能性がある（Opus
                // コードレビュー指摘）。しかしこれはユーザーが無変換/変換を実際に
                // タップしたのではなく、トレイ操作等の無関係な外部イベントによって
                // 強制的に解決されたものであり、「単独タップ=IME切替意図」という
                // ただでさえ推定である解釈（決定D Step4bのリスク1参照）をさらに弱める。
                // 適用せず捨てる（次の無関係な打鍵でスプリアスな SetOpen が
                // 発火する回帰を防ぐ）。
                self.discard_ime_open_request();
                decision
            }
            // InvalidateContext は外部コンテキスト喪失（IME OFF・言語切替等）の汎用通知
            // であり、composing が保留キーと同一コンテキストか保証できないため Denied。
            EngineCommand::InvalidateContext(reason) => {
                self.adapter.flush(reason, ThumbRawVkEmission::Denied)
            }
            EngineCommand::SwapLayout(layout) => {
                let decision = self.adapter.swap_layout(layout);
                // ToggleEngine と同じ理由（上記コメント参照）で discard する。
                self.discard_ime_open_request();
                decision
            }
            EngineCommand::ReloadKeys { special } => {
                self.special_keys = special;
                Decision::pass_through()
            }
            EngineCommand::UpdateFsmParams {
                threshold_ms,
                confirm_mode,
                speculative_delay_ms,
                timing_margin_percent,
                min_overlap_margin_percent,
            } => {
                self.adapter.set_threshold_ms(threshold_ms);
                self.adapter
                    .set_confirm_mode(confirm_mode, speculative_delay_ms);
                self.adapter
                    .set_timing_margins(timing_margin_percent, min_overlap_margin_percent);
                Decision::pass_through()
            }
            EngineCommand::SetNgramModel(model) => {
                self.adapter.set_ngram_model(model);
                Decision::pass_through()
            }
            EngineCommand::RefreshState => {
                // Platform 層がアトミック変数を更新済み。ctx に反映されている。
                let effects = self.check_active_transition(ctx);
                if effects.is_empty() {
                    Decision::pass_through()
                } else {
                    Decision::pass_through_with(effects)
                }
            }
            EngineCommand::FocusChanged => self.handle_focus_changed(ctx),
            EngineCommand::ForceEngineOn => self.force_enable_and_activate(ctx, "force"),
            EngineCommand::EnableForRecovery => {
                let (_, mut decision) = self.adapter.set_enabled(true);
                tracing::info!("Engine user_enabled ON (recovery, no IME write)");
                let effects = self.check_active_transition(ctx);
                for e in effects {
                    decision.push_effect(e);
                }
                decision
            }
        }
    }

    /// フォーカス変更の観測結果を処理し、コンテキスト無効化等の Decision を返す。
    /// フォーカス変更（前面プロセス変更）の処理。
    ///
    /// デバウンス後に Platform 層が前面プロセスの変化を検出した場合のみ呼ばれる（ADR 028）。
    /// focus_kind / app_kind / last_focus_info / キャッシュの更新は Platform 層で完了済み。
    /// Engine は pending flush と lifecycle 整合のみ担当する。
    fn handle_focus_changed(&mut self, ctx: &InputContext) -> Decision {
        let mut effects = EffectVec::new();

        // アプリ切替: 前のウィンドウで入力途中だったキーを別のウィンドウに持ち越さない。
        // ctx.composing はこの時点で既に新ウィンドウの状態を指しうる
        // （フォーカス切替が先に完了してから build_ctx() が呼ばれるため）ので、
        // Denied を渡して保留中の親指キーによる生の機能VK送出（Space フォールバック等）
        // を無条件禁止する。VK_SPACE 等が別ウィンドウへ誤注入されるのを防ぐ安全側の選択。
        let flush_effects = self
            .adapter
            .flush_to_effects(ContextChange::FocusChanged, ThumbRawVkEmission::Denied);
        effects.extend(flush_effects);

        // output_history の pending_releases を同期して掃除する（ADR-112
        // コードレビュー指摘）。フォーカス変更は実効状態（active/inactive）の
        // 遷移を伴わないことがあり（例: 両方とも日本語IMEのウィンドウ間の
        // 切替）、その場合 check_active_transition 内の同種の掃除は発火しない。
        // release_pending_and_reinject は実効状態を問わず無条件に発火するため、
        // ここでも同期して呼ぶ必要がある（下の check_active_transition が
        // 追加で掃除を試みても、この時点で空になっているため無害）。
        self.release_pending_and_reinject(&mut effects);

        // 実効状態の遷移を検知
        let transition_effects = self.check_active_transition(ctx);
        effects.extend(transition_effects);

        Decision::pass_through_with(effects)
    }

    /// user_enabled のみ
    #[must_use]
    pub const fn is_user_enabled(&self) -> bool {
        self.adapter.is_enabled()
    }

    /// 診断用: 現在の FSM 状態を短い文字列で返す。
    /// `[engine-input]` ログで `on_input` 呼び出し前の状態を可視化するために使用。
    #[must_use]
    pub fn debug_state_label(&self) -> String {
        self.adapter.debug_state_label()
    }

    /// user_enabled を直接設定する（テスト・初期化用）
    pub fn set_user_enabled(&mut self, enabled: bool) {
        let _ = self.adapter.set_enabled(enabled);
    }

    /// 前回の実効状態を直接設定する（テスト・初期化用）。
    pub const fn set_prev_active(&mut self, active: bool) {
        self.prev_activation = if active {
            ActivationState::Active
        } else {
            ActivationState::Inactive(InactiveReason::UserDisabled)
        };
    }

    // ── 内部メソッド ──

    /// user_enabled 変更後の active 遷移を Decision に反映する。
    ///
    /// 呼び出し元（`EngineCommand::ToggleEngine` / `EngineOn`・`EngineOff` コンボ）は
    /// いずれもユーザーの明示操作が引き金のため、明示操作として SetOpen を出す
    /// （`check_active_transition` 由来の遷移は SetOpen を出さない。ADR-213 P2b）。
    fn apply_active_transition(
        &mut self,
        old_active: bool,
        new_active: bool,
        decision: &mut Decision,
    ) {
        if old_active != new_active {
            // prev_activation を呼び出し時点の実際の状態に同期してから遷移させる
            self.prev_activation = if old_active {
                ActivationState::Active
            } else {
                ActivationState::Inactive(InactiveReason::UserDisabled)
            };

            let new_state = if new_active {
                ActivationState::Active
            } else {
                ActivationState::Inactive(InactiveReason::UserDisabled)
            };
            let effects = self.transition_activation(new_state, true);
            for e in effects {
                decision.push_effect(e);
            }
        }
    }

    /// エンジン有効化時に IME が OFF で active になれない場合の回復処理。
    ///
    /// `user_enabled=true` だが `ime_on=false` 等で `compute_active` が false のとき、
    /// pseudo_ctx (ime_on=true) で目標状態を計算し `transition_activation` を実行する。
    /// これにより `ImeEffect::SetOpen{true}` と `UiEffect::EngineStateChanged{true}` が
    /// 発行され、IME 強制 ON と tray 更新が行われる。
    ///
    /// `is_japanese_ime=false` 等で IME を ON にしても active になれない場合は
    /// `SetOpen{true}` のみ追加する（意図を Platform 層に伝えるため）。
    ///
    /// EngineOn コンボ・`ForceEngineOn` コマンドいずれもユーザーの明示操作が引き金のため
    fn apply_engine_on_with_ime_recovery(&mut self, ctx: &InputContext, decision: &mut Decision) {
        let pseudo_ctx = InputContext {
            ime_on: true,
            ..*ctx
        };
        let target_state = self.compute_state(&pseudo_ctx);
        let effects = self.transition_activation(target_state, true);
        if effects.is_empty() {
            decision.push_effect(Effect::Ime(ImeEffect::SetOpen {
                open: true,
                press: None,
            }));
        } else {
            for e in effects {
                decision.push_effect(e);
            }
        }
    }

    /// `open` を反映した擬似 `InputContext` で新 `ActivationState` を求め、
    /// `transition_activation` で `SetOpen + EngineStateChanged` を発行する
    /// （ユーザー明示操作起点）。状態が遷移
    /// しない場合（例: `user_enabled=false` で既に Inactive）は `SetOpen` のみを
    /// 明示的に追加する（IME 制御の意図を Platform 層に伝えるため）。
    ///
    /// # 二重 enqueue 防止
    ///
    /// `transition_activation` で `prev_activation` を新状態に推進するため、
    /// 次回の `check_active_transition` は no-op となり、構造的に重複を排除する。
    /// **呼び出し元は必ずこのヘルパー経由で `SetOpen` 効果を生成すること**
    /// （`build_ime_set_open_decision`/`apply_ime_open_request` 共通。Opus
    /// コードレビュー指摘: `apply_ime_open_request` が当初これを経由せず
    /// `Decision::push_effect` で `SetOpen` を直接追加していたため
    /// `prev_activation` が進まず、次の打鍵で `ActivationSync` 起点の重複
    /// `SetOpen` + 不要な `EngineStateChanged` が再発火する回帰があった）。
    fn ime_set_open_effects(&mut self, ctx: &InputContext, open: bool) -> EffectVec {
        let pseudo_ctx = InputContext {
            ime_on: open,
            ..*ctx
        };
        let new_state = self.compute_state(&pseudo_ctx);
        let was_active = self.prev_activation.is_active();
        let now_active = new_state.is_active();

        let mut effects = self.transition_activation(new_state, true);
        if was_active == now_active {
            // 状態遷移なし → transition_activation は空 effects を返す。
            // IME 制御の意図 (SetOpen) は明示的に追加する。
            effects.push(Effect::Ime(ImeEffect::SetOpen { open, press: None }));
        }
        effects
    }

    /// IME ON/OFF コンボキーに対する Decision を構築する（`ime_set_open_effects`
    /// 参照）。
    fn build_ime_set_open_decision(&mut self, ctx: &InputContext, open: bool) -> Decision {
        Decision::consumed_with(self.ime_set_open_effects(ctx, open))
    }

    /// 与えられたイベントが IME OFF コンボキーにマッチするかを副作用なしで返す。
    ///
    /// Platform 層が「即時 IME OFF か 50ms 救済窓 か」を判断するための先読み用 API。
    /// 状態は何も変更しないので `&self`。
    #[must_use]
    pub fn matches_ime_off(&self, ctx: &InputContext, event: &RawKeyEvent) -> bool {
        matches!(
            self.match_special_keys(ctx, event),
            Some(SpecialKeyMatch::ImeOff)
        )
    }

    /// この打鍵に対して Engine が `SetOpen(ExplicitUserAction)` を出す（`keys.ime_on/off/toggle`・自動検出トグル・
    /// 非活性時の役割由来の単独押下）なら、その向きを副作用なしで返す（ADR-208 決定2 D1、PR #419 Opus M-4）。
    ///
    /// Platform 層が shadow toggle の判断の**前**に呼び、Engine が同じ打鍵の開閉を担うキーでは shadow の書き込みを
    /// 抑止する（衝突を書く前に静的に解く。同じ打鍵で shadow と Engine の 2 経路が逆向きに書くと、ImmCross が先頭の窓では
    /// 両方 async で勝ち負けが保証されない）。`ctx` は shadow の判断**前**の値で組む（トグル型は `!ctx.ime_on` が向きに効く）。
    /// `keys.ime_detect`（`sync_direction`）と重なるキーは `match_special_keys` が元から一致させない（二重処理の防止）。
    /// エンジン ON/OFF コンボ（`EngineOn`/`EngineOff`）は IME の開閉キーではないので `None`。
    #[must_use]
    pub fn matches_ime_set_open(&self, ctx: &InputContext, event: &RawKeyEvent) -> Option<bool> {
        match self.match_special_keys(ctx, event)? {
            SpecialKeyMatch::ImeOn => Some(true),
            SpecialKeyMatch::ImeOff => Some(false),
            SpecialKeyMatch::ImeToggle => Some(!ctx.ime_on),
            SpecialKeyMatch::EngineOn | SpecialKeyMatch::EngineOff => None,
        }
    }

    /// この打鍵がエンジン ON/OFF のコンボ（`keys.engine_on`/`engine_off`）に一致し、Engine がキーを消費するか
    /// （副作用なし）。
    ///
    /// 消費したキーは IME に届かないので、Platform 層はそのキーが IME の開閉キー（例: `Ctrl+漢字` に一致させた
    /// 半角/全角、issue #986）でも shadow toggle で belief を動かさない。`EngineOn` は常に消費する（ADR-294）。
    /// `EngineOff` は既に OFF なら素通し（`set_enabled` の同じ状態は no-op）なので、そのときは偽を返す。
    #[must_use]
    pub fn matches_engine_toggle(&self, ctx: &InputContext, event: &RawKeyEvent) -> bool {
        match self.match_special_keys(ctx, event) {
            Some(SpecialKeyMatch::EngineOn) => true,
            Some(SpecialKeyMatch::EngineOff) => self.adapter.is_enabled(),
            _ => false,
        }
    }

    /// 変換/無変換系の特殊キーのコンボマッチのみを行う純粋判定メソッド（副作用なし）。
    fn match_special_keys(
        &self,
        ctx: &InputContext,
        event: &RawKeyEvent,
    ) -> Option<SpecialKeyMatch> {
        let engine_active = self.compute_active(ctx);
        // engine 活性中の「修飾なし親指キー単独押下」は IME 系コンボ全体から
        // 除外し、Phase 3 の同時打鍵判定へ渡す。engine_on/engine_off は
        // 緊急復帰経路を塞がないよう対象外のままにする。
        let suppress_ime_combos = engine_active && Self::is_bare_thumb(event, ctx.modifiers);

        self.special_keys
            .match_event(
                event,
                ctx.modifiers,
                self.adapter.is_enabled(),
                engine_active,
                suppress_ime_combos,
            )
            .or_else(|| {
                (!suppress_ime_combos)
                    .then(|| self.match_ime_toggle_auto(ctx, event))
                    .flatten()
            })
            .or_else(|| {
                // ADR-206: 自動リピートの Down は指令を作らない（`check_special_keys` が Consume だけ返す）。
                (!event.was_down)
                    .then(|| self.thumb_open_role_action(ctx, event))
                    .flatten()
                    .map(Self::special_match_of_open_action)
            })
    }

    /// ADR-206: エンジン非活性（IME OFF、または開いていても英数等の `NotRomajiInput`）のとき、
    /// 開閉の役割（IME 設定由来のトグル、または bare `keys.ime_*`）を持つ親指キーの単独押下が要求する open 軸操作。
    /// 生キーを IME に通さず、awase が belief に従う絶対指定の `SetOpen` を1回書くための入口
    /// （エンジン活性側は FSM の KeyUp 解決＝`forced_open_action`）。
    ///
    /// ユーザーがエンジンを無効化している間・日本語 IME でない間・`keys.ime_detect` と重なるキー
    /// （`sync_direction`、`match_event` と同じ二重処理の防止）・専用 Fn キー設定済みの無変換は対象外（受動）。
    /// bare `keys.ime_*` は `match_event` が先に一致するので、ここに来るのは実質、役割由来だけ。
    fn thumb_open_role_action(
        &self,
        ctx: &InputContext,
        event: &RawKeyEvent,
    ) -> Option<ShadowImeAction> {
        if self.compute_active(ctx)
            || !ctx.is_japanese_ime
            || !self.adapter.is_enabled()
            || !Self::is_bare_thumb(event, ctx.modifiers)
            || event.ime_relevance.sync_direction.is_some()
        {
            return None;
        }
        self.adapter
            .thumb_open_role_action(event.vk_code, ctx.composing)
    }

    const fn special_match_of_open_action(action: ShadowImeAction) -> SpecialKeyMatch {
        match action {
            ShadowImeAction::TurnOn => SpecialKeyMatch::ImeOn,
            ShadowImeAction::TurnOff => SpecialKeyMatch::ImeOff,
            ShadowImeAction::Toggle => SpecialKeyMatch::ImeToggle,
        }
    }

    /// 修飾キーを伴わない親指キーの**物理**単独押下か。Phase 1/Phase 1.5 の
    /// 判定が食い違わないよう、親指キーの bare 判定はここに集約する。
    ///
    /// `event.injected` は false 扱いにする（BUG-14 と同じ原則、
    /// `match_ime_toggle_auto` の doc 参照）。手動設定の `ime_on`/`ime_off`/
    /// `ime_toggle` はユーザーがマクロツール等から意図的に注入する運用を
    /// 妨げてはならないため、注入イベントをこのガードで抑制対象にしない。
    ///
    /// 既知の限界（`/code-review` 指摘）: `event.key_classification` は
    /// `general.left_thumb_key`/`right_thumb_key` に設定した**任意の** VK に
    /// 対して `LeftThumb`/`RightThumb` を返す（`hook.rs::classify_key`）。
    /// 一方 `resolve_pending_thumb_as_single`（`nicola_fsm.rs`）が
    /// `dedicated_fn_key`/開閉の役割（`forced_open_action`）等の特別扱いをするのは
    /// `muhenkan_vk`/`henkan_vk` が `Some` のとき、すなわち
    /// `bootstrap.rs`/`runtime/mod.rs` が `VK_NONCONVERT`/`VK_CONVERT`
    /// **限定**でフィルタして設定した場合のみ。無変換/変換以外を
    /// `left_thumb_key`/`right_thumb_key` に設定したユーザーが同じキーを
    /// `keys.ime_on`/`ime_off`/`ime_toggle` にも設定していると、engine
    /// 活性中の単独タップは（チョードと衝突しなくなる代わりに）
    /// `resolve_pending_thumb_as_single` の既定分岐（Suppress/Passthrough）
    /// に落ち、そのコンボは発火しない。`validate_thumb_key_in_ime_combos`
    /// （`config.rs`）の警告はこの一般ケースもカバーするが、この経路自体の
    /// 単体テストは無変換/変換限定（`classify_test_key` が他 VK を
    /// Thumb に分類しないため）。将来この2つの「親指キー判定」を
    /// 単一の情報源に統合するのが望ましい。
    #[must_use]
    pub(crate) const fn is_bare_thumb(event: &RawKeyEvent, m: ModifierState) -> bool {
        !event.injected
            && matches!(
                event.key_classification,
                KeyClassification::LeftThumb | KeyClassification::RightThumb
            )
            && !m.is_os_modifier_held()
            && !m.shift
    }

    /// 自動検出由来の IME トグルキー（`ime_toggle_auto`、MS-IMEレジストリの
    /// `KeyAssignmentCtrlSpace`/`KeyAssignmentShiftSpace`由来、ADR-092
    /// 決定D Step4a）とのマッチ判定。2026-08-16 ユーザー判断で、手動設定
    /// （`keys.ime_toggle`）の**追加**として働く（排他ではない）。
    /// `event.injected`な合成イベントは対象外（BUG-14と同じ原則、
    /// `is_bare_thumb`のdoc参照）。
    fn match_ime_toggle_auto(
        &self,
        ctx: &InputContext,
        event: &RawKeyEvent,
    ) -> Option<SpecialKeyMatch> {
        if event.injected || event.ime_relevance.sync_direction.is_some() {
            return None;
        }
        self.ime_toggle_auto
            .iter()
            .any(|k| matches_key_combo(*k, event, ctx.modifiers))
            .then_some(SpecialKeyMatch::ImeToggle)
    }

    /// テスト専用: `match_special_keys` を公開する。
    ///
    /// `SpecialKeyCombos::match_event` の `(!engine_enabled || !engine_active)` ガードは、
    /// engine が既に enabled かつ active（通常運用中）のときは `!engine_enabled` 項が
    /// 効いて EngineOn コンボにマッチしないことが不変条件。`Decision`/`Effect` 経由の
    /// 観測では enabled かつ active な状態での再マッチはほぼ無効果（`force_enable_and_activate`
    /// が実質 no-op を返す）で区別できないため、この不変条件を直接検証する脱出口を設ける。
    /// 本番コードから呼んではならない。
    #[cfg(test)]
    pub(super) fn match_special_keys_for_test(
        &self,
        ctx: &InputContext,
        event: &RawKeyEvent,
    ) -> Option<SpecialKeyMatch> {
        self.match_special_keys(ctx, event)
    }

    /// テスト用: 重なり不足判定のマージンを上書きする（ADR-112決定1参照）。
    #[cfg(test)]
    pub(super) fn set_min_overlap_margin_percent_for_test(&mut self, pct: u64) {
        self.adapter.set_min_overlap_margin_percent_for_test(pct);
    }

    /// `user_enabled` を無条件で true にし、IME recovery を伴う activate 処理を行う。
    ///
    /// `SpecialKeyMatch::EngineOn`（`Ctrl+Shift+変換` キーコンボ経由）と
    /// `EngineCommand::ForceEngineOn`（トレイの「状態をリセット」等、外部コマンド経由）の
    /// 両方から呼ばれる共通ロジック。`trigger` はログ表示用のラベル。
    ///
    /// ADR-294（回復キー）: 状態の遷移の有無に関わらず `SetOpen{true}` を必ず 1 つ含める。押下 ID が載るので
    /// `applied` の already-matched 省略を受けず、実 IME へ開を書く（エンジンが既に active でも、belief と実 IME が
    /// ずれていれば書き直す）。入力中に押されたときは殻がこの `SetOpen` を取り除く（`Decision::remove_ime_set_open`）。
    fn force_enable_and_activate(&mut self, ctx: &InputContext, trigger: &str) -> Decision {
        let old_active = self.compute_active(ctx);
        let (_, mut decision) = self.adapter.set_enabled(true);
        let new_active = self.compute_active(ctx);
        tracing::info!("Engine user_enabled ON ({trigger}, active={new_active})");
        if new_active {
            self.apply_active_transition(old_active, new_active, &mut decision);
        } else {
            // ime_on=false 等で active になれない → pseudo_ctx で IME 強制 ON
            self.apply_engine_on_with_ime_recovery(ctx, &mut decision);
        }
        if decision.find_ime_set_open().is_none() {
            decision.push_effect(Effect::Ime(ImeEffect::SetOpen {
                open: true,
                press: None,
            }));
        }
        decision
    }

    /// ADR-294: この打鍵が awase の回復キー（`keys.engine_on`、`keys.ime_on`・`keys.ime_off` の修飾付きコンボ）か（副作用なし）。
    ///
    /// Platform 層が `on_input` の**前**に呼ぶ（`on_input` が `user_enabled`・active を変えると照合の条件が変わるため）。
    /// 自動リピートの Down（`was_down`）・KeyUp は対象外。修飾なしの `keys.ime_on`・`keys.ime_off`（無変換/変換の単独キー、
    /// ADR-206 の役割を含む）は対象外（単独タップの開は ADR-206 決定5 の GJI の英数の保持を守る。閉じる方向も同じ理由で
    /// 単独キーを含めない、ADR-294 決定9）。
    #[must_use]
    pub fn recovery_key_of(&self, ctx: &InputContext, event: &RawKeyEvent) -> Option<RecoveryKey> {
        if !matches!(event.event_type, KeyEventType::KeyDown) || event.was_down {
            return None;
        }
        match self.match_special_keys(ctx, event)? {
            SpecialKeyMatch::EngineOn => Some(RecoveryKey::EngineOn),
            SpecialKeyMatch::ImeOn if Self::has_combo_modifier(ctx.modifiers) => {
                Some(RecoveryKey::ImeOnCombo)
            }
            SpecialKeyMatch::ImeOff if self.is_modified_ime_off_combo(ctx, event) => {
                Some(RecoveryKey::ImeOffCombo)
            }
            _ => None,
        }
    }

    /// ADR-294 決定9: この打鍵が `keys.ime_off` に設定した**修飾付き**のコンボ（既定 Ctrl+無変換）に一致するか。
    /// 開閉の役割由来の一致（`thumb_open_role_action`、Shift だけを押した親指キーも bare とみなす）は含めず、設定の値で見る。
    fn is_modified_ime_off_combo(&self, ctx: &InputContext, event: &RawKeyEvent) -> bool {
        self.special_keys
            .ime_off
            .iter()
            .any(|c| (c.ctrl || c.shift || c.alt) && matches_key_combo(*c, event, ctx.modifiers))
    }

    /// コンボの修飾（Ctrl・Shift・Alt）のどれかが押されているか（`matches_key_combo` が比べる 3 つ）。
    const fn has_combo_modifier(m: ModifierState) -> bool {
        m.ctrl || m.shift || m.alt
    }

    /// `SpecialKeyMatch` に応じた状態変更と `Decision` 生成を行う副作用適用メソッド。
    fn apply_special_key_match(&mut self, m: &SpecialKeyMatch, ctx: &InputContext) -> Decision {
        match m {
            SpecialKeyMatch::EngineOn => {
                // ADR-294: 回復キーは awase が消費する（`keys.ime_on` のコンボ〈`consumed_with`〉と揃える。
                // 以前は `user_enabled` が既に真のとき素通しになり、アプリ・IME にもコンボが届いていた）。
                let mut decision = self.force_enable_and_activate(ctx, "key combo");
                decision.force_consume();
                decision
            }
            SpecialKeyMatch::EngineOff => {
                let old_active = self.compute_active(ctx);
                let (_, mut decision) = self.adapter.set_enabled(false);
                let new_active = self.compute_active(ctx);
                tracing::info!("Engine user_enabled OFF (key combo, active={new_active})");
                self.apply_active_transition(old_active, new_active, &mut decision);
                decision
            }
            SpecialKeyMatch::ImeOn => {
                tracing::info!("IME ON (key combo)");
                // ADR-294 決定1(d): 修飾付きの `keys.ime_on` は回復キー。`user_enabled` も ON にする
                // （修飾なしの単独キー〈ADR-206 の役割〉は従来どおり変えない）。
                let prefix =
                    if Self::has_combo_modifier(ctx.modifiers) && !self.adapter.is_enabled() {
                        let (_, mut d) = self.adapter.set_enabled(true);
                        tracing::info!("Engine user_enabled ON (ime-on combo, ADR-294)");
                        std::mem::take(d.effects_mut())
                    } else {
                        EffectVec::new()
                    };
                let recovery = Self::has_combo_modifier(ctx.modifiers);
                let mut decision = self.build_ime_set_open_decision(ctx, true);
                decision.prepend_effects(prefix);
                // ADR-294: 回復キーは `SetOpen{true}` を必ず含める（`ime_set_open_effects` は遷移先が `NotRomajiInput` の
                // 非活性だと出さないことがある。`prev_activation` が古い活性のままのとき）。
                if recovery && decision.find_ime_set_open().is_none() {
                    decision.push_effect(Effect::Ime(ImeEffect::SetOpen {
                        open: true,
                        press: None,
                    }));
                }
                decision
            }
            SpecialKeyMatch::ImeOff => {
                tracing::info!("IME OFF (key combo)");
                // ADR-294 決定9: 修飾付きの `keys.ime_off` は閉じる方向の回復キー。`SetOpen{false}` は既存の経路で必ず含まれる
                // （閉の仮の文脈〈`ime_on = false`〉では状態が `NotRomajiInput` にならないので、`ime_set_open_effects` は遷移の
                // 有無に関わらず `SetOpen{false}` を出す。開く方向の `ImeOn` の保険は要らない）。`user_enabled` は変えない。
                self.build_ime_set_open_decision(ctx, false)
            }
            SpecialKeyMatch::ImeToggle => {
                // `ctx.ime_on` は belief（`InputContext::ime_on`）であり、drift 時は
                // トグル方向が反転しうる——既存の `ImeDetectConfig.toggle` 経由の
                // VK_KANJI トグルと同じ弱点で、新規リスクではない。
                let new_open = !ctx.ime_on;
                tracing::info!("IME Toggle (key combo) → {new_open}");
                self.build_ime_set_open_decision(ctx, new_open)
            }
        }
    }

    /// 変換/無変換系の特殊キーを一括チェックし、一致した場合は状態変更して結果を返す。
    fn check_special_keys(&mut self, ctx: &InputContext, event: &RawKeyEvent) -> Option<Decision> {
        // ADR-206 不変条件: 自動リピートの Down は開閉の指令を作らない。`phase1_held` が flush 等で消えた後でも、
        // 役割由来の入口ではリピートを Consume するだけにする（生キーを IME に通さず、二重に書かない）。
        if event.was_down && self.thumb_open_role_action(ctx, event).is_some() {
            return Some(Decision::consumed());
        }
        let m = self.match_special_keys(ctx, event)?;
        // ADR-294（PR #965 レビュー 3）: 回復キー（エンジン ON キー・修飾付きの `keys.ime_on`・`keys.ime_off`）の自動リピートの
        // Down は消費だけ（開閉の指令も `user_enabled` の変更も作らない）。回復は最初の Down が行い、殻の入力中の止め
        // （`recovery_key_of` はリピートで `None`）を素通りして IME へ書かないようにする。閉じる方向（決定9）も物理の
        // ひらがなキーと同様にリピートでは何も足さない。
        if event.was_down
            && (matches!(m, SpecialKeyMatch::EngineOn)
                || (matches!(m, SpecialKeyMatch::ImeOn) && Self::has_combo_modifier(ctx.modifiers))
                || (matches!(m, SpecialKeyMatch::ImeOff)
                    && self.is_modified_ime_off_combo(ctx, event)))
        {
            return Some(Decision::consumed());
        }
        let mut decision = self.apply_special_key_match(&m, ctx);
        // ADR-208 決定2 D1: コンボ（Ctrl+変換等）・`keys.ime_*` の `SetOpen` に、その打鍵の押下 ID を載せる。
        // 自動リピートの Down は `event.press_id` が `None` なので載らない（特殊キー照合はリピートでも一致するが、
        // 従来どおり `applied` の already-matched 省略に任せる）。
        decision.stamp_set_open_press(event.press_id);
        Some(decision)
    }
}

#[allow(clippy::suspicious_operation_groupings)]
fn matches_key_combo(combo: ParsedKeyCombo, event: &RawKeyEvent, modifiers: ModifierState) -> bool {
    event.vk_code == combo.vk
        && combo.ctrl == modifiers.ctrl
        && combo.shift == modifiers.shift
        && combo.alt == modifiers.alt
}

impl SpecialKeyCombos {
    /// 修飾なしの `vk` に対する open 軸操作。通常の特殊キー照合と同じく方向固定を toggle より優先し、
    /// on を off より先に評価する（ADR-192 決定3b。Platform 層の `thumb_forced_open_actions` と
    /// ADR-199 決定16 の役割合成が共有する）。
    #[must_use]
    pub fn bare_ime_action(&self, vk: VkCode) -> Option<ShadowImeAction> {
        let contains_bare = |combos: &[ParsedKeyCombo]| {
            combos
                .iter()
                .any(|combo| combo.vk == vk && !combo.ctrl && !combo.shift && !combo.alt)
        };
        if contains_bare(&self.ime_on) {
            Some(ShadowImeAction::TurnOn)
        } else if contains_bare(&self.ime_off) {
            Some(ShadowImeAction::TurnOff)
        } else if contains_bare(&self.ime_toggle) {
            Some(ShadowImeAction::Toggle)
        } else {
            None
        }
    }

    /// エンジン有効状態を考慮したうえでコンボマッチを行い、最初に一致した種別を返す。
    ///
    /// 副作用なし。`engine_enabled` は `adapter.is_enabled()` の値を、`engine_active` は
    /// `compute_active(ctx)` の値を渡すこと。
    fn match_event(
        &self,
        event: &RawKeyEvent,
        modifiers: ModifierState,
        engine_enabled: bool,
        engine_active: bool,
        suppress_ime_combos: bool,
    ) -> Option<SpecialKeyMatch> {
        // エンジン ON コンボキー。
        //
        // `!engine_enabled`（ユーザーが明示的に無効化した）だけでなく
        // `!engine_active`（`user_enabled=true` のまま ime_on=false 等の
        // *文脈*で inactive に陥っているケース）でもマッチさせる。後者を
        // 見逃すと、Engine が context 起因で inactive のとき Ctrl+Shift+変換 が
        // 完全に無反応になり（`match_event` が None を返し PassThrough
        // されるだけ）、実測ログで「IME ON だが Engine Off から何をしても
        // 復旧できない」事象の一因になっていた（`force_enable_and_activate` の
        // recovery ロジック自体は存在するのに、この経路からは到達不能だった）。
        //
        // ADR-294（回復キー）: エンジンが enabled かつ active のときも、エンジン ON キーは回復キーとして一致させる
        // （belief と実 IME・持ち越し状態がずれていても active に見えることがある）。ただし (1) engine 活性中の修飾なし
        // 親指キー（`suppress_ime_combos`）は従来どおり一致させない（同時打鍵の判定へ渡す）、(2) 同じコンボが
        // `engine_off` にもあるときは、enabled かつ active なら従来どおり EngineOff を優先する。
        let engine_on_hit = self
            .engine_on
            .iter()
            .any(|k| matches_key_combo(*k, event, modifiers));
        if engine_on_hit && (!engine_enabled || !engine_active) {
            return Some(SpecialKeyMatch::EngineOn);
        }
        if engine_enabled
            && self
                .engine_off
                .iter()
                .any(|k| matches_key_combo(*k, event, modifiers))
        {
            return Some(SpecialKeyMatch::EngineOff);
        }
        if engine_on_hit && !suppress_ime_combos {
            return Some(SpecialKeyMatch::EngineOn);
        }

        // IME 制御キー（エンジン状態に関わらずチェック）
        //
        // 注: 以前は「押されたキーが NICOLA 親指シフトキーなら IME ON/OFF コンボ
        // 判定から除外する」ガードがあったが（Engine の thumb_vks フィールド経由、
        // d8727f5 で導入）、VK_NONCONVERT を親指キーに割り当てた設定では Ctrl+無変換
        // などの特殊コンボが一切効かなくなる回帰を招いたため 9e879cf で除去した。
        // ModifierTiming の grace 猶予廃止（OS 実状態のみ使用）で誤マッチリスクも
        // 解消済み。thumb_vks フィールド自体もその後 write-only の死んだ状態として撤去。
        //
        // `event.ime_relevance.sync_direction.is_some()`（このキーが
        // `keys.ime_detect.on/off/toggle` にも一致する）の間は、この3チェックを
        // 一切行わない（2026-08-16 Opusコードレビュー指摘の恒久対策）。
        // `ime_detect` 側は「素通し前提でawaseは belief を追随するだけ」の
        // 観測専用機構であり、その観測は Platform 層の
        // `kp_stage_shadow_ime_toggle` がこの `match_event` より**前**に
        // 無条件で実行し belief を既に更新済み（Engine 側では止められない）。
        // 同じキーをここでも能動的にconsumeして逆方向へ送り直すと、1回の
        // 押下で「観測が belief を反転→ここが反転後の belief を読んで
        // 逆方向へ再反転しキーをconsume」という二重処理になり、キーを
        // 押しても何も起きなくなる（`keys.ime_toggle`既定値VK_KANJIが
        // `keys.ime_detect.toggle`既定値「漢字」と衝突していた実例で発覚）。
        // 既定値では衝突しないよう調整済みだが、ユーザーが手動で同じキーを
        // 両方に設定した場合も構造的に壊れないよう、ここで一括ガードする。
        if event.ime_relevance.sync_direction.is_none() && !suppress_ime_combos {
            if self
                .ime_on
                .iter()
                .any(|k| matches_key_combo(*k, event, modifiers))
            {
                tracing::debug!(
                    "[special-key] IME ON match: vk={:#06X} ctrl={} shift={} alt={} extra_info={:#x}",
                    event.vk_code,
                    modifiers.ctrl,
                    modifiers.shift,
                    modifiers.alt,
                    event.extra_info
                );
                return Some(SpecialKeyMatch::ImeOn);
            }
            if self
                .ime_off
                .iter()
                .any(|k| matches_key_combo(*k, event, modifiers))
            {
                tracing::debug!(
                    "[special-key] IME OFF match: vk={:#06X} ctrl={} shift={} alt={} extra_info={:#x}",
                    event.vk_code,
                    modifiers.ctrl,
                    modifiers.shift,
                    modifiers.alt,
                    event.extra_info
                );
                return Some(SpecialKeyMatch::ImeOff);
            }
            // ime_on/ime_off（方向固定、明示指定）の後にトグルをチェックする
            // （ADR-092 決定D Step4a、明示方向優先）。
            if self
                .ime_toggle
                .iter()
                .any(|k| matches_key_combo(*k, event, modifiers))
            {
                tracing::debug!(
                    "[special-key] IME Toggle match: vk={:#06X} ctrl={} shift={} alt={} extra_info={:#x}",
                    event.vk_code,
                    modifiers.ctrl,
                    modifiers.shift,
                    modifiers.alt,
                    event.extra_info
                );
                return Some(SpecialKeyMatch::ImeToggle);
            }
        }

        None
    }
}
