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
    plan_mode_write, plan_recovery, CompositionEvidence, ModeWriteFacts, RecoveryPlan,
    RecoveryTrigger,
};

impl Runtime {
    /// 「入力中かもしれない」証拠を集める（ADR-294 決定2）。ADR-295 の閉の保留と同じ収集（`ImeStateHub::composition_evidence_at`）を使う:
    /// OS 側の事実は `tsf/observer.rs::composition_facts_now`（GJI の直近の書き込みの窓は既存の `GJI_CONFIRM_WINDOW_MS`）、
    /// Z の段階と GJI の候補窓の可視は「今のフォーカスへ移った後」のものだけ（PR #967 で統合。窓を移った後に残った古い段階・
    /// 候補窓では書き込みを止めないので、窓を移った後の回復キーは 1 回で書ける）。
    pub(super) fn recovery_composition_evidence(&self) -> CompositionEvidence {
        self.platform_state
            .ime
            .composition_evidence_at(hook::current_tick_ms())
            .1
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
    /// - `belief`: awase が持つキーは `Some(RecoveryBeliefWrite)`（開の明示意図・かなを書く。IME へ書くなら段階も消す、決定7）。物理のひらがなキーは `None`
    ///   （belief は打鍵の予測だけで入れる。`PlatformState::apply_recovery_inner` の doc）。
    /// - `enable_user`: 真なら `user_enabled` を ON にする（`EnableForRecovery`）。awase が持つキーでは Engine 自身も ON にする
    ///   （エンジン ON キー・`keys.ime_on` のコンボ・`ForceEngineOn`）。物理のひらがなキーは偽（決定1(d)・所有者の決定 U2:
    ///   利用者が意図して無効にした状態を尊重する）。
    pub(super) fn recovery_inner(
        &mut self,
        trigger: RecoveryTrigger,
        enable_user: bool,
        belief: Option<crate::state::recovery_key::RecoveryBeliefWrite>,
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

    /// ADR-294 決定8: トレイの「状態をリセット」の単一の入口（計画 → [`Self::recovery_from_tray`]）。`ime_target` はリセットの
    /// 対象の窓（トレイではメニューを開く前のフォーカスの窓、無ければ `None`）。トレイの「再起動」「管理者として再起動」の後の
    /// 新しいプロセスも、フックを入れてメッセージループが動き出した後にこの入口を呼ぶ（ADR-294 段階2、
    /// `message_handlers::handle_wm_tray_restart_recovery`。宛先は古いプロセスが控えた窓）。`scope_at_menu` は控えた窓と比べる
    /// スコープ: トレイは右クリックの時点のスコープ（`tray::menu_scope_root`。メニューを開くと今のスコープは awase 自身のトレイの
    /// 窓へ移る）、`None` は今のスコープ（再起動の後の新しいプロセス）。
    #[allow(unsafe_code)] // Caps Lock の解除が Win32 の GetKeyState・SendInput を呼ぶ
    pub(crate) fn reset_all_for_recovery(
        &mut self,
        ime_target: Option<windows::Win32::Foundation::HWND>,
        scope_at_menu: Option<crate::tray_recovery::ScopeRoot>,
    ) {
        // Caps Lock を解除する（2 つの入口〈トレイの「状態をリセット」・再起動の後の新しいプロセス〉で共有する。PR #968 の
        // レビュー: 以前は `handle_wm_command` の分岐の中にあり、再起動の経路では解除されなかった）。
        // SAFETY: Win32 の `GetKeyState`・`SendInput` を呼ぶだけ。メインスレッドから呼んでいる。
        unsafe {
            if crate::ime::is_caps_lock_on() {
                crate::ime::toggle_caps_lock();
            }
        }
        let plan = self.recovery_tray_plan(ime_target.map_or(0, |h| h.0 as isize));
        let scope = scope_at_menu.unwrap_or_else(|| self.current_scope_root());
        self.recovery_from_tray(plan, ime_target, scope);
    }

    /// 今のスコープ（belief の行）の窓（ADR-294 決定8）。トップレベル（`GetAncestor(GA_ROOT)`）と、awase 自身のプロセスの窓か。
    pub(crate) fn current_scope_root(&self) -> crate::tray_recovery::ScopeRoot {
        let current = &self.platform.focus.current;
        let root = match current.root_hwnd {
            0 => crate::focus::classify::root_hwnd_of(current.hwnd),
            root => root,
        };
        crate::tray_recovery::ScopeRoot::of(root, current.pid, std::process::id())
    }

    /// トレイの「状態をリセット」の計画（ADR-294 決定8: 最後の手段。入力中の判定で書き込みを止めず、入力中かもしれないなら
    /// 先に未確定の文字を取り消す）。`target` はメニューを開く前のフォーカスの窓。続けて押したかの追跡（決定6）にはトレイ同士・
    /// 同じ対象の窓だけを記録するが、トレイの計画はそれを使わない（1 回で必ず書く）。
    pub(crate) fn recovery_tray_plan(&mut self, target: isize) -> RecoveryPlan {
        let _ = self
            .platform_state
            .gate
            .recovery_repeat
            .note_tray_reset(target);
        let (plan, evidence) = self.recovery_plan(RecoveryTrigger::TrayReset, false);
        tracing::info!(
            "[recovery-key] tray-reset plan={plan:?} composing={} evidence={evidence:?}",
            evidence.may_be_composing()
        );
        plan
    }

    /// トレイの「状態をリセット」（ADR-294 決定8: どんな状態からでも 1 回でモード固着から脱却する、最後の手段）。
    ///
    /// panic_reset と後始末を共有する（`reset_input_state_head`/`reset_input_state_tail`）: 保留のフラッシュ、IME への書き込み、
    /// 修飾キー・物理キー・`[[keymap]]` のラッチの解放、chord barrier・sync key gate の解除、IME 状態の再取得。IME への宛先は
    /// メニューを開く前に控えた窓（`ime_target`、前面はトレイ自身・メニューなので使わない）で、読める窓かも控えた窓の種類で
    /// 決める。読める窓では控えた窓へ閉→開・ひらがな、読めない窓では Engine の `SetOpen(true)`（押下 ID 付き、回復キーの開として
    /// 控える。BUG-182 の経路。控えた窓と `scope_root` の窓が同じときだけ）。belief も同じときだけ書く（`TrayResetScope`）。控えた窓の未確定の文字は取り消せない（閉→開で IME に任せる、ADR-294 決定8）。belief は
    /// panic_reset の `apply_panic_reset` ではなく ADR-294 の回復（旧・Z とも明示操作の開・かな、段階を消す）で書く（二重に
    /// 書かない）。ひらがなキー・捕獲した窓への IMC の書き込み（[`Self::recovery_mode_write`]）は使わない。最後に、IME がかな入力
    /// モード（BUG-106）と分かれば案内を出す（別スレッドのダイアログ）。
    pub(crate) fn recovery_from_tray(
        &mut self,
        plan: RecoveryPlan,
        ime_target: Option<windows::Win32::Foundation::HWND>,
        scope_root: crate::tray_recovery::ScopeRoot,
    ) {
        let kana_input = crate::state::recovery_key::kana_input_detected(
            self.platform.tray.kana_lock_warned(),
            crate::tsf::read_os_kana_lock(),
        );
        // 宛先はメニューを開く前に控えた窓（前面はトレイ自身・メニュー。PR #965 の 4 回目のレビュー）。読める窓かも控えた窓の
        // 種類で決める（今のフォーカスで決めると、Chrome 等で BUG-182 の経路の SetOpen が出ない）。
        let target = crate::state::recovery_key::reset_target(
            crate::state::recovery_key::ResetCaller::TrayReset,
            ime_target.map(|h| h.0 as isize),
        );
        self.reset_input_state_head(target, plan.cancel_composition);
        // 最後の手段なので閉の GJI の英数の保持（決定4′）も上書きする（読める窓では上の書き込みがひらがなにする）。
        let readable = ime_target.is_some_and(|hwnd| {
            self.platform
                .app_profile_for_hwnd(hwnd)
                .can_use_imm32_cross_process()
        });
        // 書き込みの範囲（ADR-294 決定8、所有者の決定 2026-12-01）: 控えた窓とスコープ（belief の行。トレイは右クリックの時点、
        // 再起動は今。awase 自身の窓なら無視する）の窓をトップレベル（`GetAncestor(GA_ROOT)`）で比べる。同じときだけ belief（開・かなの明示操作）を書き、読めない窓では Engine の `SetOpen` を
        // 積む。窓が無い・違うときは belief を書かない（IME へ書かない・別の窓へ書くのに、このスコープへ明示操作を入れると drift
        // correction が開を書きうる）。違うときの読めない窓では `SetOpen` も積まない（届く先は前面で、控えた窓ではない）。
        // 保持の解除・`user_enabled`（`EnableForRecovery` は IME へ書かない）・後始末は常に行う。
        let scope = crate::tray_recovery::TrayResetScope::classify(
            ime_target.map(|h| crate::focus::classify::root_hwnd_of(h.0 as usize)),
            scope_root,
        );
        tracing::info!(
            "[recovery-key] tray-reset: 宛先={ime_target:?} 比べるスコープ={scope_root:?} 今のスコープ={:?} → {scope:?} readable={readable}",
            self.current_scope_root()
        );
        self.recovery_inner(
            RecoveryTrigger::TrayReset,
            true,
            scope
                .writes_belief()
                .then_some(crate::state::recovery_key::RecoveryBeliefWrite {
                    overwrite_mode: true,
                    ime_write: plan.ime_write,
                }),
        );
        if ime_target.is_none() {
            // 控えた窓が無い（メニューを開く前の `get_gui_thread_info_with_timeout` がフォーカスの窓を返さなかった、または再起動の
            // 後に窓が無かった）。前面はトレイ自身なので IME へは書かない（PR #965 の 5 回目のレビュー）。利用者に伝える。
            tracing::warn!("[recovery-key] tray-reset: 対象の窓が無い → IME へも belief へも書かない（保持の解除・user_enabled・後始末だけ）");
            self.platform.tray.show_balloon(
                "awase",
                "状態をリセットしました（対象のウィンドウが分からなかったため IME の状態は変えていません。入力していたウィンドウをクリックしてから、トレイの「状態をリセット」をお試しください）",
            );
        } else if !readable {
            if scope.may_queue_engine_set_open() {
                // `force_engine_on` は押下 ID を載せ、回復キーの開として控える（TsfNative でも already-matched を省略しない、U1）。
                self.force_engine_on();
            } else {
                // 読めない窓で控えた窓と前面が違う: IME の開を控えた窓へ届ける手段が無い（ADR-294 決定8）。
                tracing::warn!("[recovery-key] tray-reset: 控えた窓（読めない窓）が今のスコープの窓と違う → IME の開を書けない");
                self.platform.tray.show_balloon(
                    "awase",
                    "状態をリセットしました（対象のウィンドウが前面に無いため IME は開いていません。入力していたウィンドウをクリックしてから、トレイの「状態をリセット」をお試しください）",
                );
            }
        }
        self.reset_input_state_tail();
        if kana_input {
            tracing::info!(
                "[recovery-key] tray-reset: かな入力モード（BUG-106）を検出 → 案内を出す"
            );
            crate::tray::show_kana_lock_help_dialog();
        }
    }
}
