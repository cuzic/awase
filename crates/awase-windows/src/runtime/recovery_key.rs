//! ADR-294: 回復キーの殻（配線だけ）。判断の核は [`crate::state::recovery_key`]（awase-ime-core、純粋）。
//!
//! 回復キー: エンジン ON キー（`keys.engine_on`）・`keys.ime_on` の修飾付きコンボ・トレイの「状態をリセット」・物理のひらがなキー。
//! どれも**内側の回復**（[`Runtime::recovery_inner`]: belief を旧・候補 Z の両方とも明示操作として開・かなへ、半角英数のトグル・
//! 戻り待ち・言語検出の由来・各種の保持・raw-tsf-literal の連続カウントの解除、`user_enabled` を ON）を必ず行う。
//! awase が持つキーは、入力中でなければ IME への書き込み（開は Engine の `SetOpen`〈押下 ID 付き、既存の合流点
//! `dispatch_set_open`〉、ひらがなは [`Runtime::recovery_mode_write`]）も行う。入力中かもしれない証拠が 1 つでもあれば書かない
//! （[`Runtime::recovery_composition_evidence`]）。
//!
//! 新しい actuation の order の起案入口は足さない（開は Engine の `SetOpen` を既存の経路で送るだけ）。

use super::Runtime;
use crate::hook;
use crate::state::recovery_key::{
    gji_wrote_recently, plan_mode_write, plan_recovery, CompositionEvidence, ModeWriteFacts,
    RecoveryPlan, RecoveryTrigger,
};

impl Runtime {
    /// 「入力中かもしれない」証拠を集める（ADR-294 決定2）。GJI の直近の書き込みの窓は既存の `GJI_CONFIRM_WINDOW_MS`
    /// （GJI の I/O を IME が開いている証拠とみなす窓）を流用する（新しい定数は足さない。実測が無いため）。
    pub(super) fn recovery_composition_evidence(&self) -> CompositionEvidence {
        use crate::tsf::observer::{
            gji_candidate_visible_now, gji_last_write_ms, ime_composition_active_now, tsf_obs,
            ActiveImeKind,
        };
        let gji = tsf_obs().active_ime_kind() == ActiveImeKind::GoogleJapaneseInput;
        CompositionEvidence {
            observed_composing: ime_composition_active_now(),
            tracked_stage: self.platform_state.ime.model().key_track().stage,
            z_tracked_stage: self.platform_state.ime.scope_shadow_view().track.stage,
            gji_candidate_visible: gji && gji_candidate_visible_now(),
            gji_recent_write: gji
                && gji_wrote_recently(
                    gji_last_write_ms(),
                    hook::current_tick_ms(),
                    crate::tuning::GJI_CONFIRM_WINDOW_MS,
                ),
        }
    }

    /// 回復の計画（証拠を集めて核を呼ぶだけ）。`consecutive` は回復キーを続けて押した 2 回目以降か（決定6）。
    pub(super) fn recovery_plan(
        &self,
        trigger: RecoveryTrigger,
        consecutive: bool,
    ) -> (RecoveryPlan, CompositionEvidence) {
        let evidence = self.recovery_composition_evidence();
        (plan_recovery(trigger, &evidence, consecutive), evidence)
    }

    /// 回復キーが入力モードの belief をかなへ上書きしてよいか（決定4′。閉の GJI が英数を保持すると分かっているときは偽）。
    pub(super) fn recovery_overwrites_mode(&self, was_open_before: bool) -> bool {
        let ime = crate::state::ime_kind::ImeKindId::from(
            crate::tsf::observer::tsf_obs().active_ime_kind(),
        );
        crate::state::recovery_key::overwrites_input_mode(
            was_open_before,
            crate::state::eisu_recovery::gji_retains_tracked_eisu(
                ime,
                self.platform_state.ime.model().key_track().conv,
            ),
        )
    }

    /// 内側の回復（IME へは何も送らない）。
    ///
    /// - `belief`: awase が持つキーは `Some(overwrite_mode)`（開の明示意図・かなを書く）。物理のひらがなキーは `None`
    ///   （belief は打鍵の予測だけで入れる。`PlatformState::apply_recovery_inner` の doc）。
    /// - `enable_user`: 真なら `user_enabled` を ON にする（`EnableForRecovery`）。awase が持つキーでは Engine 自身も ON にする
    ///   （エンジン ON キー・`keys.ime_on` のコンボ・`ForceEngineOn`）。物理のひらがなキーは偽（決定1(d)・所有者の決定 U2:
    ///   利用者が意図して無効にした状態を尊重する）。
    pub(super) fn recovery_inner(
        &mut self,
        trigger: RecoveryTrigger,
        enable_user: bool,
        belief: Option<bool>,
    ) {
        let tick = crate::state::TickMs(hook::current_tick_ms());
        let cleared = self.platform_state.apply_recovery_inner(tick, belief);
        if cleared.toggle_was_held {
            // トグル開始が与えた確認ゲートの期限延長と、走行中の古い hold の再設定を解除する（直接観測の手放しと同じ形）。
            self.platform
                .output
                .confirm_gate_deadline_override_ms
                .set(0);
            self.platform.output.bump_shift_conv_guard_gen();
        }
        // 保持は失わず再生する（窓が違えば捨てる）。ひらがなキーは、この打鍵自身の予測が直前に武装した
        // key_effect_open_hold（BUG-233 の保護。持ち越しではない）を解かない。古い保持があればこの打鍵自身が保持されている。
        self.resume_hold_release(
            None,
            crate::state::half_width_resume_hold::ReleaseReason::RecoveryKey,
        );
        self.focus_switch_hold_release_all("RecoveryKey");
        if trigger != RecoveryTrigger::HiraganaKey {
            self.key_effect_open_hold_release(
                None,
                crate::state::key_effect_open_hold::ReleaseReason::RecoveryKey,
            );
        }
        self.platform.output.composition.reset_consecutive_count();
        tracing::info!(
            "[recovery-key] trigger={} 内側の回復: belief={belief:?}(Some(上書き)=開・かなの明示操作、None=予測のみ) \
             toggle_was_held={} lang_detect={} dropped_return_pending={}",
            trigger.label(),
            cleared.toggle_was_held,
            cleared.lang_detect,
            cleared.dropped_return_pending,
        );
        if enable_user && !self.engine.is_user_enabled() {
            let ctx = self.build_ctx();
            let decision = self
                .engine
                .on_command(awase::engine::EngineCommand::EnableForRecovery, &ctx);
            self.execute_decision(decision);
        }
        self.notify_engine_refresh();
    }

    /// awase が持つ回復キーの、ひらがなへの書き込み（入力中でないときだけ呼ぶ）。開は Engine の `SetOpen` が別に送る。
    ///
    /// - IMC の読み書き（NATIVE|FULLSHAPE|ROMAN、KATAKANA を落とす、Caps Lock OFF）: 既存の Ctrl+変換 のリセット
    ///   （`kp_reset_to_hiragana_romaji_capsoff`）をそのまま使う。以前は既定のコンボ（Ctrl+変換）の一致だけで呼んでいた。
    /// - IME 自身のひらがなキー（scan 付き VK_DBE_HIRAGANA）: 開いていた IME で、そのキーがかなへ SET すると分かるときだけ
    ///   （[`plan_mode_write`]。IMM が効かない窓〈TSF ネイティブ・Imm32Unavailable〉で効く経路）。
    #[allow(unsafe_code)] // send_ime_mode_key_with_shift_release_prefix が Win32 SendInput を呼ぶ
    pub(super) fn recovery_mode_write(&mut self, was_open_before: bool) {
        use crate::tsf::observer::{tsf_obs, ActiveImeKind};
        let obs = tsf_obs();
        let ime = match obs.active_ime_kind() {
            ActiveImeKind::GoogleJapaneseInput => crate::state::ime_kind::ImeKindId::Gji,
            ActiveImeKind::MicrosoftIme => crate::state::ime_kind::ImeKindId::MsIme,
        };
        let gji_hiragana_key_is_set = if ime == crate::state::ime_kind::ImeKindId::Gji {
            self.kp_hiragana_key_is_set_gji()
        } else {
            None
        };
        let facts = ModeWriteFacts {
            ime,
            ms_ime_native: obs.ms_ime_native_identified(),
            gji_hiragana_key_is_set,
            was_open_before,
            blocking_modifier_held: hook::ime_mode_key_injection_blocked_by_modifier(),
        };
        let plan = plan_mode_write(&facts);
        tracing::info!("[recovery-key] ひらがなの書き込み: {plan:?} facts={facts:?}");
        if plan.imc {
            Self::kp_reset_to_hiragana_romaji_capsoff(
                self.platform.output.ime_mode_focus_gen.get(),
            );
        }
        if plan.hiragana_key {
            self.platform
                .output
                .ime_mode_fsm
                .borrow_mut()
                .unconfirm("recovery-key");
            // SAFETY: Win32 SendInput を呼ぶ。メインスレッド（メッセージループ）から呼んでいる。
            let sent = unsafe {
                crate::ime::send_ime_mode_key_with_shift_release_prefix(
                    crate::vk::VK_DBE_HIRAGANA,
                    false,
                )
            };
            if !sent {
                tracing::warn!("[recovery-key] ひらがなキーの送信を見送った（Win 押下中）");
            }
        }
    }

    /// トレイの「状態をリセット」の計画（ADR-294 決定4）。IMM の書き込み（メニューを開く前の対象の窓へ、`set_ime_mode_for_target`）は
    /// 呼び出し元（`message_handlers.rs`）が `ime_write` のときだけ行い、その後で [`Self::recovery_from_tray`] を呼ぶ。
    /// 続けて押したかの追跡（決定6）では、トレイ同士・同じ対象の窓（`target`）だけを続きとみなす。
    pub(crate) fn recovery_tray_plan(&mut self, target: isize) -> RecoveryPlan {
        let consecutive = self
            .platform_state
            .gate
            .recovery_repeat
            .note_tray_reset(target);
        let (plan, evidence) = self.recovery_plan(RecoveryTrigger::TrayReset, consecutive);
        tracing::info!(
            "[recovery-key] tray-reset plan={plan:?} composing={} consecutive={consecutive} evidence={evidence:?}",
            evidence.may_be_composing()
        );
        plan
    }

    /// トレイの「状態をリセット」の内側の回復と開の書き込み。メニューの操作中は前面の窓が定まらないので、ひらがなキー・
    /// 捕獲した窓への IMC の書き込み（[`Self::recovery_mode_write`]）は使わない（対象の窓へは呼び出し元が IMM で書く）。
    pub(crate) fn recovery_from_tray(&mut self, plan: RecoveryPlan) {
        let was_open_before = self.platform_state.ime.engine_belief().open;
        let overwrite_mode = self.recovery_overwrites_mode(was_open_before);
        // 無変換ソロ連打の緊急停止（ADR-055 追補）等で user_enabled が false になっていても、必ず Engine ON まで復帰させる。
        // 入力中は IME へ書かない（`SetOpen` を出さない `EnableForRecovery`）。
        self.recovery_inner(
            RecoveryTrigger::TrayReset,
            !plan.ime_write,
            Some(overwrite_mode),
        );
        if plan.ime_write {
            // `force_engine_on` は押下 ID を載せ、回復キーの開として控える（TsfNative でも already-matched を省略しない、U1）。
            self.force_engine_on();
        }
    }
}
