//! ADR-294: 回復キーの殻（配線だけ）。判断の核は [`crate::state::recovery_key`]（awase-ime-core、純粋）。
//!
//! 回復キー: エンジン ON キー（`keys.engine_on`）・`keys.ime_on` の修飾付きコンボ・トレイの「状態をリセット」・物理のひらがなキー。
//! どれも**内側の回復**（[`Runtime::recovery_inner`]: belief を旧・候補 Z の両方とも明示操作として開・かなへ、半角英数のトグル・
//! 戻り待ち・言語検出の由来・各種の保持・raw-tsf-literal の連続カウントの解除、`user_enabled` を ON）を必ず行う。
//! awase が持つキーは、入力中でなければ IME への書き込み（開は Engine の `SetOpen`〈押下 ID 付き、既存の合流点
//! `dispatch_set_open`〉、ひらがなは [`Runtime::recovery_mode_write`]）も行う。入力中かもしれない証拠が 1 つでもあれば書かない
//! （[`Runtime::recovery_composition_evidence`]）。
//!
//! 閉じる方向の回復キー（決定9、`keys.ime_off` の修飾付きコンボ、既定 Ctrl+無変換）は、旧・Z とも明示操作として閉にし、
//! 持ち越し状態を解き、入力中でも Engine の `SetOpen{false}`（押下 ID 付き、TsfNative でも already-matched を省略しない）で書く。
//! `user_enabled` は変えない（`key_pipeline.rs::kp_recovery_key_after_decision`）。
//!
//! 新しい actuation の order の起案入口は足さない（開閉は Engine の `SetOpen` を既存の経路で送るだけ）。

use super::Runtime;
use crate::hook;
use crate::state::recovery_key::{
    plan_mode_write, plan_recovery_with, CompositionEvidence, ModeWriteFacts, RecoveryPlan,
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
    /// 入力中の開く方向の回復キーの扱いは利用者の設定（`general.recovery_while_composing`）。
    pub(super) fn recovery_plan(
        &self,
        trigger: RecoveryTrigger,
        consecutive: bool,
    ) -> (RecoveryPlan, CompositionEvidence) {
        let evidence = self.recovery_composition_evidence();
        (
            plan_recovery_with(
                trigger,
                &evidence,
                consecutive,
                self.recovery_while_composing,
            ),
            evidence,
        )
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
    /// - IMC の読み書き（NATIVE|FULLSHAPE|ROMAN、KATAKANA を落とす、Caps Lock OFF〈`general.caps_lock_reset` が回復キーを含まなければ
    ///   Caps Lock には触れない〉）: 既存の Ctrl+変換 のリセット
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
                self.caps_lock_reset.on_recovery_key(),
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
    /// `message_handlers::handle_wm_tray_restart_recovery`。宛先は古いプロセスが控えた窓。控えた窓が前面でなければ同じく前面に
    /// 戻してから書く。新しいプロセスが前面に戻せなければ書かない）。
    #[allow(unsafe_code)] // Caps Lock の解除が Win32 の GetKeyState・SendInput を呼ぶ
    pub(crate) fn reset_all_for_recovery(
        &mut self,
        ime_target: Option<windows::Win32::Foundation::HWND>,
    ) {
        // Caps Lock を解除する（2 つの入口〈トレイの「状態をリセット」・再起動の後の新しいプロセス〉で共有する。PR #968 の
        // レビュー: 以前は `handle_wm_command` の分岐の中にあり、再起動の経路では解除されなかった）。
        // `general.caps_lock_reset` がトレイを含まない（`recovery_keys_only`・`never`）なら触れない（利用者の好み）。
        // SAFETY: Win32 の `GetKeyState`・`SendInput` を呼ぶだけ。メインスレッドから呼んでいる。
        if self.caps_lock_reset.on_tray_reset() {
            unsafe {
                if crate::ime::is_caps_lock_on() {
                    crate::ime::toggle_caps_lock();
                }
            }
        } else {
            tracing::info!(
                "[recovery-key] caps_lock_reset がトレイを含まない → Caps Lock には触れない"
            );
        }
        let plan = self.recovery_tray_plan(ime_target.map_or(0, |h| h.0 as isize));
        self.recovery_from_tray(plan, ime_target);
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
    /// panic_reset と後始末を共有する（`reset_input_state_head`/`reset_input_state_tail`）: 保留のフラッシュ、控えた窓への IMM の
    /// 書き込み、修飾キー・物理キー・`[[keymap]]` のラッチの解放、chord barrier・sync key gate の解除、IME 状態の再取得。IME への
    /// 宛先はメニューを開く前に控えた窓（`ime_target`、前面はトレイ自身・メニューなので使わない）で、読める窓かも控えた窓の種類で
    /// 決める。読める窓では控えた窓へ閉→開・ひらがなを同期で書く。控えた窓の未確定の文字は取り消せない（閉→開で IME に任せる）。
    ///
    /// belief の明示操作（旧・Z とも開・かな、段階を消す。panic_reset の `apply_panic_reset` は使わない）と、読めない窓での Engine の
    /// `SetOpen(true)`（押下 ID 付き、回復キーの開として控える。BUG-182 の経路）は、書き込み先がその時点のスコープ・前面なので、
    /// **控えた窓を前面に戻し、スコープがその窓になってから出す**（[`Self::tray_reset_bring_to_front`]・
    /// [`Self::tray_reset_pending_on_refresh`]。PR #968 の 3 回目のレビュー: メニューの後は前面・スコープが数秒間トレイの窓のまま）。
    /// ひらがなキー・捕獲した窓への IMC の書き込み（[`Self::recovery_mode_write`]）は使わない。最後に、IME がかな入力モード
    /// （BUG-106）と分かれば案内を出す（別スレッドのダイアログ）。
    pub(crate) fn recovery_from_tray(
        &mut self,
        plan: RecoveryPlan,
        ime_target: Option<windows::Win32::Foundation::HWND>,
    ) {
        let kana_input = crate::state::recovery_key::kana_input_detected(
            self.platform.tray.kana_lock_warned(),
            crate::tsf::read_os_kana_lock(),
        );
        // 前のリセットの待ちは捨てる（今回のリセットが置き換える）。
        self.tray_reset_pending_clear();
        // 宛先はメニューを開く前に控えた窓（前面はトレイ自身・メニュー。PR #965 の 4 回目のレビュー）。読める窓かも控えた窓の
        // 種類で決める（今のフォーカスで決めると、Chrome 等で BUG-182 の経路の SetOpen が出ない）。
        let target = crate::state::recovery_key::reset_target(
            crate::state::recovery_key::ResetCaller::TrayReset,
            ime_target.map(|h| h.0 as isize),
        );
        // 同期の後始末（控えた窓への IMM の書き込み・修飾キー・ラッチ）。
        self.reset_input_state_head(target, plan.cancel_composition);
        let readable = ime_target.is_some_and(|hwnd| {
            self.platform
                .app_profile_for_hwnd(hwnd)
                .can_use_imm32_cross_process()
        });
        // 内側の回復のうち、スコープに依らない部分（保持の解除・`user_enabled`〈`EnableForRecovery` は IME へ書かない〉）。
        // belief はスコープが控えた窓になってから書く（下）。
        self.recovery_inner(RecoveryTrigger::TrayReset, true, None);
        let target_root = ime_target.map(|h| crate::focus::classify::root_hwnd_of(h.0 as usize));
        let current = self.current_scope_root();
        let step = crate::tray_recovery::plan_tray_write(target_root, current);
        tracing::info!(
            "[recovery-key] tray-reset: 宛先={ime_target:?} 根={target_root:?} 今のスコープ={current:?} → {step:?} readable={readable}"
        );
        // 最後の手段なので閉の GJI の英数の保持（決定4′）も上書きする（読める窓では上の書き込みがひらがなにする）。
        let pending = crate::tray_recovery::PendingTrayWrite {
            target_root: target_root.unwrap_or(0),
            write: crate::state::recovery_key::RecoveryBeliefWrite {
                open: true,
                overwrite_mode: true,
                ime_write: plan.ime_write,
            },
            readable,
        };
        match step {
            crate::tray_recovery::TrayWritePlan::Nothing => {
                // 控えた窓が無い（メニューを開く前の `get_gui_thread_info_with_timeout` がフォーカスの窓を返さなかった、再起動の
                // 後に窓が無かった、窓が消えた）。前面はトレイ自身なので IME へも belief へも書かない（PR #965 の 5 回目のレビュー）。
                tracing::warn!("[recovery-key] tray-reset: 対象の窓が無い → IME へも belief へも書かない（保持の解除・user_enabled・後始末だけ）");
                self.platform.tray.show_balloon(
                    "awase",
                    "状態をリセットしました（対象のウィンドウが分からなかったため IME の状態は変えていません。入力していたウィンドウをクリックしてから、トレイの「状態をリセット」をお試しください）",
                );
            }
            crate::tray_recovery::TrayWritePlan::WriteNow => self.tray_reset_write(pending),
            crate::tray_recovery::TrayWritePlan::BringToFront => {
                self.tray_reset_bring_to_front(pending);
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

    /// 控えた窓を前面に戻し（`SetForegroundWindow`。トレイのメニューの後は awase が前面のプロセスなので許される）、スコープが
    /// その窓になるのを待つ（ADR-294 決定8）。待ちは refresh の完了（[`Self::tray_reset_pending_on_refresh`]）を契機にし、期限は
    /// 一発タイマー `TIMER_TRAY_RESET_FOREGROUND`（既存の `tuning::FOCUS_SWITCH_HOLD_MAX_MS` を流用: フォーカス変更の検知から
    /// refresh が新しい窓を反映するまでの実測最大 228ms + マージン。新しい定数は足さない）。断られたらすぐ諦める。
    #[allow(unsafe_code)] // SetForegroundWindow を呼ぶ
    fn tray_reset_bring_to_front(&mut self, pending: crate::tray_recovery::PendingTrayWrite) {
        let root = windows::Win32::Foundation::HWND(pending.target_root as *mut core::ffi::c_void);
        self.tray_reset_pending = Some(pending);
        self.platform.timer.set(
            crate::TIMER_TRAY_RESET_FOREGROUND,
            std::time::Duration::from_millis(crate::tuning::FOCUS_SWITCH_HOLD_MAX_MS),
        );
        // SAFETY: `SetForegroundWindow` は任意の値のハンドルを受け付ける（無効なら FALSE を返す）。メインスレッドから呼んでいる。
        let ok =
            unsafe { windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(root) }.as_bool();
        tracing::info!("[recovery-key] tray-reset: 控えた窓を前面に戻す root={root:?} ok={ok}");
        if !ok {
            self.tray_reset_pending_step(crate::tray_recovery::PendingEvent::ForegroundRefused);
        }
    }

    /// refresh が終わった（フォーカスの追跡が今のスコープを確立した後。`run_ime_refresh`・`run_ime_refresh_with_prefetched`）。
    /// 前面に戻した後の待ちがあれば、スコープが控えた窓になったかを見る。
    pub(super) fn tray_reset_pending_on_refresh(&mut self) {
        if self.tray_reset_pending.is_some() {
            let scope = self.current_scope_root();
            self.tray_reset_pending_step(crate::tray_recovery::PendingEvent::RefreshSettled(scope));
        }
    }

    /// `TIMER_TRAY_RESET_FOREGROUND`（一発タイマー）の満了。冒頭で自ら kill するのは呼び出し側（`message_handlers`）。
    pub(crate) fn tray_reset_pending_on_timer(&mut self) {
        self.tray_reset_pending_step(crate::tray_recovery::PendingEvent::Deadline);
    }

    /// 待ちの状態機械（`tray_recovery::PendingTrayWrite::step`）を 1 歩進め、書く・諦めるを実行する。
    fn tray_reset_pending_step(&mut self, event: crate::tray_recovery::PendingEvent) {
        let Some(pending) = self.tray_reset_pending else {
            return;
        };
        match pending.step(event) {
            crate::tray_recovery::PendingStep::Wait => {}
            crate::tray_recovery::PendingStep::Write => {
                self.tray_reset_pending_clear();
                tracing::info!("[recovery-key] tray-reset: スコープが控えた窓になった → belief を書く {event:?}");
                self.tray_reset_write(pending);
            }
            crate::tray_recovery::PendingStep::GiveUp => {
                self.tray_reset_pending_clear();
                tracing::warn!(
                    "[recovery-key] tray-reset: 控えた窓を前面に戻せなかった {event:?} → belief・SetOpen は書かない readable={}",
                    pending.readable
                );
                if pending.balloon_on_give_up() {
                    self.platform.tray.show_balloon(
                        "awase",
                        "状態をリセットしました（対象のウィンドウが前面に無いため IME は開いていません。入力していたウィンドウをクリックしてから、トレイの「状態をリセット」をお試しください）",
                    );
                }
            }
        }
    }

    /// 待ちを捨てる（タイマーも止める）。
    fn tray_reset_pending_clear(&mut self) {
        self.tray_reset_pending = None;
        self.platform.timer.kill(crate::TIMER_TRAY_RESET_FOREGROUND);
    }

    /// スコープが控えた窓のときの書き込み: belief の明示操作（旧・Z とも開・かな、段階を消す、決定7）と、読めない窓での Engine の
    /// `SetOpen(true)`（届く先の前面は控えた窓。`force_engine_on` は押下 ID を載せ、回復キーの開として控える = U1）。
    fn tray_reset_write(&mut self, pending: crate::tray_recovery::PendingTrayWrite) {
        let tick = crate::state::TickMs(hook::current_tick_ms());
        let _ = self
            .platform_state
            .apply_recovery_inner(tick, Some(pending.write));
        self.notify_engine_refresh();
        if pending.queues_engine_set_open() {
            self.force_engine_on();
        }
    }
}
