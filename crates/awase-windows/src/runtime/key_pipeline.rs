#![allow(unsafe_code)]
// Win32 API 呼び出しに unsafe が必須(lib.rsのクレート全体allowから個別移管、Task #9)
//! キーイベント処理パイプライン
//!
//! `on_key_event_impl` の処理を段階的に分割したもの。
//! フックコールバック本体から `Runtime::process_key_event` を呼ぶことで
//! 同じ動作をより読みやすい形で表現する。

use super::resume_hold::notify_done;
use crate::hook;
use crate::hook::CallbackResult;
use crate::key_effect_io::{KeymapCacheShellExt as _, RuntimeTableCacheShellExt as _};
use crate::runtime::transport::PlanPhysicalKey as _;
use crate::state::evidence::IntentWitness;
use crate::state::focus_probe_plan::{plan_focus_probe, FocusProbeEffect};
use crate::state::half_width_alnum::{
    ExitOwnership, HalfWidthAlnumAction, HalfWidthAlnumEffect, ShiftSide,
};
use crate::state::half_width_resume_hold::ReleaseReason;
use crate::state::observation_store::FocusProbeOpenStatus;
use crate::win32::post_to_main_thread;
use crate::{Runtime, TIMER_IME_REFRESH, WM_EXECUTE_EFFECTS, WM_KANA_LOCK_WARNING_CHANGED};
use awase::engine::{Effect, InputEffect, InputModeState, KanaLockStreak, WarnAction};
use awase::platform::TsfComposition as _;
use awase::types::{KeyAction, KeyEventType, RawKeyEvent, ShadowImeAction};

use crate::journal::{ShadowToggleRecord, ShadowToggleStep};
use crate::state::explicit_press::ShadowIntentKind as IntentKind;

/// `ShadowImeAction` の journal・ログ用の名前(`?` を使わず固定文字列で出す。網羅的な `match`)。
const fn shadow_action_label(action: ShadowImeAction) -> &'static str {
    match action {
        ShadowImeAction::TurnOn => "TurnOn",
        ShadowImeAction::TurnOff => "TurnOff",
        ShadowImeAction::Toggle => "Toggle",
    }
}

/// `ShadowIntentKind` の journal・ログ用の名前。
const fn shadow_intent_kind_label(kind: IntentKind) -> &'static str {
    match kind {
        IntentKind::SyncKey => "SyncKey",
        IntentKind::PhysicalImeKey => "PhysicalImeKey",
    }
}

impl Runtime {
    /// キーイベント処理エントリポイント
    pub(crate) fn process_key_event(&mut self, event: RawKeyEvent) -> CallbackResult {
        self.kp_run_inner(event, false)
    }

    /// TIMER_IME_OFF_RESCUE 満了時の再処理エントリポイント。
    /// 救済窓 defer をスキップして即時処理する（無限ループ防止）。
    pub(crate) fn replay_ime_off_rescue_event(&mut self, event: RawKeyEvent) -> CallbackResult {
        self.kp_run_inner(event, true)
    }

    /// パイプライン実装。`skip_rescue_defer=true` で救済窓 defer をスキップ。
    #[expect(clippy::cognitive_complexity)]
    #[expect(clippy::too_many_lines)]
    fn kp_run_inner(&mut self, mut event: RawKeyEvent, skip_rescue_defer: bool) -> CallbackResult {
        // ADR-223 段階 1: 取り込み時に読んだ入力言語を belief に反映する(ctx を組む前。同じ打鍵から通過になる)。
        self.lang_check_apply(&event);
        self.enrich_ime_relevance(&mut event);
        self.enrich_key_role(&mut event);
        self.enrich_thumb_key_role(&event);

        // Phase A: 既存の pending IME OFF rescue を解決する。
        // 現在 event が Ctrl↑ なら保留キーを破棄（thumb shift 防止）、
        // それ以外なら救済中止（原 event を発火 → IME OFF）。
        // Ctrl↑ 以外は skip_rescue_defer=true でネスト呼び出しし、
        // 再 defer による無限ループを防ぐ。
        if let Some(pending_event) = self.take_ime_off_rescue_pending() {
            let is_ctrl_up = matches!(event.event_type, KeyEventType::KeyUp)
                && crate::vk::is_ctrl_variant(event.vk_code);
            if is_ctrl_up {
                // Ctrl↑ within 50ms: 「Ctrl+他キー中の誤打 無変換」を破棄する。
                // ctrl=false で発火すると NICOLA FSM が PendingThumb に入り thumb shift に
                // 化けてしまうため、無変換を消費する（IME OFF も発火しない）。
                tracing::info!(
                    "[ime-off-rescue] Ctrl↑ within 50ms → 無変換 vk=0x{:02X} を破棄（thumb shift 防止）",
                    pending_event.vk_code
                );
                // 続けて現在 event (Ctrl↑) を通常処理する
            } else {
                tracing::info!(
                    "[ime-off-rescue] non-Ctrl↑ event 到着 → 保留 vk=0x{:02X} を IME OFF として発火",
                    pending_event.vk_code
                );
                let inner_result = self.kp_run_inner(pending_event, true);
                // PassThrough なら reinject + WM_EXECUTE_EFFECTS（フックコールバックと同じ後処理）
                if matches!(inner_result, CallbackResult::PassThrough) {
                    self.executor.enqueue_reinject(pending_event);
                    post_to_main_thread(WM_EXECUTE_EFFECTS);
                }
                // 続けて現在 event を通常処理する
            }
        }

        // ADR-245 追補 2 R2(Opus r3 M-4'): Phase A の入れ子(`kp_run_inner(pending, true)`)の中で保持が始まったなら、
        // 今の打鍵(`deliver_key_event` の先頭を既に通過している)も保持の末尾へ入れて、追い越さない。
        if self.resume_hold_on_key(&event) {
            return CallbackResult::Consumed;
        }
        // ADR-292 P: Phase A の入れ子で予測の開が立って武装したなら、今の打鍵から保持を始める(追い越さない)。
        // ime-off-rescue の再生(`skip_rescue_defer == true`: タイマーの `replay_ime_off_rescue_event` と Phase A の
        // 入れ子の `kp_run_inner(pending_event, true)`)は対象外(`key_effect_open_hold_on_delivery` と同じ)。
        if !skip_rescue_defer && self.key_effect_open_hold_on_key(&event) {
            return CallbackResult::Consumed;
        }

        self.kp_stage_focus_probe();
        // ADR-245: 戻り待ちの窓に戻って最初の打鍵の手前で、半角英数トグルを復元する（idle-conv-check の読みより先）。
        if self.kp_stage_half_width_return(&event) {
            // ADR-245 追補 2 R2: 戻った窓の最初の打鍵を保持した(R1 の観測が記録されたら再生する)。
            return CallbackResult::Consumed;
        }
        self.kp_stage_idle_conv_check(&event);
        // ADR-208 D1（PR #419 Opus M-4）: 同じ打鍵で Engine が `SetOpen` を出すキー（`keys.ime_on/off/toggle`・自動検出トグル等）
        // では、shadow の書き込みを抑止して Engine に任せる（衝突を書く前に静的に解く）。ctx は shadow の判断**前**の
        // belief で組む（トグル型の向きが `!ctx.ime_on` で決まる）。上の段が belief を変えうるので、ここで評価し直す
        // （段の前の評価と式は同じ `engine_owns_open_key`、ADR-245 R4-2）。
        let engine_owns_open_key =
            self.engine_owns_open_key(&event) || self.engine_owns_engine_toggle_key(&event);
        let shadow_toggled = self.kp_stage_shadow_ime_toggle(&event, engine_owns_open_key);
        self.settle_fkey_role_latch(&event, shadow_toggled);

        // ADR-129: ライブクエリ（`hook::thumb_down_timestamps()`）は使わない。
        // drain replay 中に「replay を実行している"今"」の値を誤って読んでしまう
        // ため、`hook.rs::build_raw_key_event` が capture 時点で埋め込んだ
        // スナップショットをそのまま使う。ライブ配送と drain replay が同一の
        // 値の出所（capture-time snapshot）を共有することになり、両者の分岐が
        // 構造的に無くなる。
        let (left_thumb_down, right_thumb_down) = (
            event.left_thumb_down_snapshot,
            event.right_thumb_down_snapshot,
        );
        let belief = self.platform_state.ime.engine_belief();
        let ctx = super::build_input_context(
            belief.open,
            belief.input_mode,
            self.platform_state.ime.belief.is_japanese_ime(),
            crate::tsf::observer::ime_composition_active_now(),
            &event.modifier_snapshot,
            left_thumb_down,
            right_thumb_down,
        );
        // [engine-input] order-bug 調査用: drain と inline の処理順序を可視化する。
        // event.timestamp はユーザー押下時刻(us)、now はエンジン入力到達時刻(us)。
        // delay_ms が大きいほど drain 経由（古い event_ts が遅延処理されている）。
        // state は on_input 直前の FSM 状態、pending_drain は INPUT_DEFER の未処理件数。
        //
        // Ctrl 残留調査用: modifier_snapshot は hook 時点 (capture 時) の Ctrl/Shift/Alt/Win、
        // gas_ctrl は engine 入力到達時の `GetAsyncKeyState(VK_CONTROL)` 生値 (= OS が思う
        // 物理 Ctrl)、extra は injection marker (0=物理キー、INJECTED/IME_KANJI_MARKER=自己注入)。
        // この 3 つが揃うと「engine 認識/OS 認識/由来」が一行で判別でき、SendInput 後に
        // OS 側 Ctrl がスタックしているか、modifier_snapshot が古い値で残っているかを切り分けられる。
        let now_us = hook::now_timestamp_us();
        let delay_ms = now_us.saturating_sub(event.timestamp) / 1000;
        let pending_drain = crate::INPUT_DEFER.pending_len_nonblocking();
        let gate_active = crate::OUTPUT_GATE.is_active();
        let mods = event.modifier_snapshot;
        // SAFETY: GetAsyncKeyState はスレッドセーフで任意のスレッドから呼べる。
        let gas_ctrl = unsafe {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
            GetAsyncKeyState(i32::from(crate::vk::VK_CONTROL.0)) < 0
        };
        // phys_ctrl は PHYSICAL_KEY_STATE (SendInput 非影響) での Ctrl 押下状態。
        // gas_ctrl と乖離する場合、synthetic KeyUp が SendInput されて
        // GetAsyncKeyState が汚染されている可能性がある。
        let phys_ctrl = hook::is_physical_key_down(crate::vk::VK_LCONTROL)
            || hook::is_physical_key_down(crate::vk::VK_RCONTROL);
        tracing::debug!(
            "[engine-input] vk=0x{:02X} {:?} ts={}us delay={}ms state={} \
             mods(c={} s={} a={} w={}) gas_ctrl={} phys_ctrl={} extra=0x{:X} \
             pending_drain={} gate_active={} l_thumb={:?} r_thumb={:?} \
             [diag-ctx] ime_on={} japanese={} input_mode={:?} composing={}",
            event.vk_code,
            event.event_type,
            event.timestamp,
            delay_ms,
            self.engine.debug_state_label(),
            mods.ctrl,
            mods.shift,
            mods.alt,
            mods.win,
            gas_ctrl,
            phys_ctrl,
            event.extra_info,
            pending_drain.map_or_else(|| "?".to_owned(), |n| n.to_string()),
            gate_active,
            ctx.left_thumb_down,
            ctx.right_thumb_down,
            ctx.ime_on,
            ctx.is_japanese_ime,
            ctx.input_mode,
            ctx.composing,
        );
        if !mods.ctrl && phys_ctrl {
            tracing::warn!(
                "[engine-input] CTRL MISMATCH: mods.ctrl=false だが phys_ctrl=true (vk=0x{:02X} {:?}) \
                 → synthetic Ctrl↑ が GetAsyncKeyState を汚染した可能性がある",
                event.vk_code, event.event_type,
            );
        }
        // Phase B: Ctrl+無変換 IME OFF ミスタイプ救済の defer 判定。
        // 「Ctrl↓ → 他キー consume → 無変換↓」の並びなら 50ms 救済窓を設けて defer する。
        // 「Ctrl↓ → 直後に 無変換↓」の意図的チョードでは ctrl_consumed_since_down=false なので
        // ここを通過せず engine が即 IME OFF を発火する。
        if !skip_rescue_defer
            && matches!(event.event_type, KeyEventType::KeyDown)
            && event.modifier_snapshot.ctrl
            && hook::ctrl_consumed_since_down()
            && self.engine.matches_ime_off(&ctx, &event)
        {
            tracing::debug!(
                "[ime-off-rescue] vk=0x{:02X} を 50ms 保留 (Ctrl consumed)",
                event.vk_code
            );
            self.set_ime_off_rescue_pending(event);
            return CallbackResult::Consumed;
        }

        // ADR-294: 回復キー（エンジン ON キー・`keys.ime_on`/`keys.ime_off` の修飾付きコンボ）か。`on_input` が `user_enabled`・
        // active を変える前に照合する。回復の前の開（ひらがなキーを送ってよいかの条件）も今の belief で控える。
        let recovery_key = self
            .engine
            .recovery_key_of(&ctx, &event)
            .map(Self::recovery_trigger_of);
        let recovery_was_open = belief.open;
        // ADR-294 決定6(U4(a)): 回復キーを続けて押したか（間に他のキーの押下が無い。リピート・修飾キー単独は数えない）。
        // 閉じる方向の回復キー（決定9、常に書く）は数えず、他のキーとして続きを切る（`counts_for_repeat`）。
        let recovery_consecutive = matches!(event.event_type, KeyEventType::KeyDown)
            && !event.injected
            && self.platform_state.gate.recovery_repeat.note_key_down(
                crate::state::recovery_key::RepeatKeyFacts {
                    // 窓の比較(同じプロセスの別の窓・タブでも切る)。前面の窓は回復キーのときだけ読む。
                    recovery_window: recovery_key.filter(|t| t.counts_for_repeat()).map(|_| {
                        crate::state::recovery_key::RepeatWindow::Foreground(
                            crate::win32::foreground_scope().hwnd,
                        )
                    }),
                    auto_repeat: event.was_down,
                    modifier_only: crate::vk::classify_modifier(event.vk_code).is_some(),
                },
            );
        let state_before = self.engine.debug_state_label();
        let mut decision = self.engine.on_input(event, &ctx);
        // ADR-255: エンジンが素通しにした打鍵だけ、`[[keymap]]` の遅いルール（`ime = "off"`）を照合する。
        // journal の記録・`kp_stage_post_decision`・`kp_stage_execute` より前に消費へ格上げする（決定2）。
        self.kp_stage_late_keymap(&event, &ctx, &mut decision);
        // ADR-213 P2d-2: settle 中の SetOpen 除去（旧 `strip_ime_set_open_if_settling`）は撤去した。
        // SetOpen は明示操作だけが出し、settle 直後の書き込みも受け付けられると実測した。
        let state_after = self.engine.debug_state_label();
        // 配送判断(physical)をここで一度だけ確定させ、KeyInput journal 記録と
        // kp_stage_execute の実処理の両方に同じ値を渡す（BUG-90 調査: 以前は
        // journal 記録用に独立して再計算しており、理論上わずかな乖離窓が
        // あった。詳細は `PhysicalKeyDisposition::suppress_reason` のコメント
        // 参照。decision だけでは実際に OS へ届いたかが journal から
        // 分からなかった点が調査のきっかけ）。
        let profile = self.platform.current_app_profile();
        let active_ime_kind = crate::tsf::observer::tsf_obs().active_ime_kind();
        let physical = crate::runtime::PhysicalKeyDisposition::plan(
            &event,
            profile,
            shadow_toggled,
            active_ime_kind,
        );
        let physical = self.kp_latch_keyup_to_keydown_disposition(&event, physical);
        // ADR-169: JournalEntry::KeyInput の本番構築点はここ1箇所のみ
        // （`tests/architecture_guard.rs` の出現数固定テストで保証）。
        // OS auto-repeat の畳み込み判定に使う `was_down` は
        // `event.was_down`（`hook.rs::HOOK_STATE.physical_key_state` の
        // `swap` 由来、capture時点のスナップショット）をそのまま使う。
        self.platform_state.ime.journal.record_key_input(
            crate::journal::JournalEntry::KeyInput {
                event: crate::journal::KeyEventSummary::from_raw(&event),
                state_before,
                state_after,
                decision: crate::journal::DecisionKind::from_decision(&decision),
                physical: crate::journal::PhysicalDispositionSummary::new(
                    physical.suppress_reason(&event, profile),
                ),
                // プレースホルダー値: record_key_input() が
                // MergeIntoPrevious/NewEntry いずれの経路でも上書きするため
                // ここでの実際の値は意味を持たない（呼び出し規約）。
                repeat_count: 1,
                last_timestamp_us: event.timestamp,
                last_elapsed_ms: 0,
            },
            event.was_down,
        );

        // ADR-294: 入力中かもしれないなら、回復キーの IME への書き込み（Engine の SetOpen）を取り除く。
        let recovery = recovery_key
            .map(|key| self.kp_recovery_key_gate(key, recovery_consecutive, &mut decision));

        self.kp_stage_post_decision(&decision, &event);
        if let Some((trigger, plan)) = recovery {
            self.kp_recovery_key_after_decision(trigger, plan, recovery_was_open);
        }

        // Ctrl 系 KeyUp で chord barrier を解除する。
        // chord 状態の判断は ImeStateHub.on_ctrl_key_up() に集約（パイプラインは VK 分類のみ担う）。
        if !matches!(event.event_type, KeyEventType::KeyDown)
            && crate::vk::is_ctrl_variant(event.vk_code)
        {
            let tick_ms = crate::state::TickMs(hook::current_tick_ms());
            self.platform_state
                .ime
                .on_ctrl_key_up(event.vk_code, tick_ms);
        }

        let callback = self.kp_stage_execute(decision, &event, profile, physical);
        for entry in self.platform.drain_journal_entries() {
            self.platform_state.ime.journal.absorb(entry);
        }
        callback
    }

    /// `[[keymap]]` の遅いルール（`ime = "off"`、ADR-255）の照合と発動。エンジンの判断（`on_input`）の直後、
    /// 素通し（`PassThrough`/`PassThroughWith`）のときだけ呼ぶ位置に置く。判断は純粋関数
    /// [`plan_late_keymap`](crate::state::late_keymap_plan::plan_late_keymap)、ここは事実の収集と実行だけ。
    ///
    /// 発動したら (1) `force_consume`（effects は保つ）、(2) `to` を effects の**末尾**に `SendKeys` で積む
    /// （その場で SendInput しない。先行の素通しの文字・遷移の flush を追い越さないため、R7-M1）、
    /// (3) `record_shell_consumed` で消費した Down をエンジンの `KeyLifecycle` に登録する
    /// （KeyUp・自動リピートはエンジンが回収する。`keymap_latch` には積まない）。
    fn kp_stage_late_keymap(
        &mut self,
        event: &RawKeyEvent,
        ctx: &awase::engine::InputContext,
        decision: &mut awase::engine::Decision,
    ) {
        use crate::state::ime_kind::ImeKindId;
        use crate::state::late_keymap_plan::{
            late_keymap_reinject_events, plan_late_keymap, resolve_direct_input_effect,
            LateKeymapFacts, LateKeymapPlan,
        };
        if !matches!(event.event_type, KeyEventType::KeyDown) {
            return;
        }
        // エンジンが消費した打鍵(NICOLA 入力中の親指など)は、事実を集める前に抜ける(Opus #598 S4)。
        // `plan_late_keymap` も `decision_passed_through` で同じ判断をするが、毎打鍵の I/O とログを避ける。
        if decision.is_consumed() {
            return;
        }
        let Some(send_vks) = self
            .platform_state
            .keymap
            .active_keymaps
            .find_late_match(event.vk_code, event.modifier_snapshot)
        else {
            return;
        };
        let tip = crate::tsf::observer::tsf_obs().table_ime_kind();
        let gji_effect = if tip == Some(ImeKindId::Gji) {
            self.key_effect_keymap
                .get_gji(hook::current_tick_ms())
                .map(|keymap| keymap.gji_direct_input_effect(event.vk_code.0))
        } else {
            None
        };
        let facts = LateKeymapFacts {
            engine_inactive_by_ime_off: self.engine.ime_off_inactive(ctx),
            decision_passed_through: !decision.is_consumed(),
            was_down: event.was_down,
            injected: event.injected,
            impersonated: event.impersonated,
            has_ime_function: self.engine.key_has_ime_function(event),
            direct_input_effect: resolve_direct_input_effect(tip, gji_effect),
            input_relay: matches!(
                self.platform.current_app_profile(),
                crate::focus::class_names::AppImeProfile::InputRelay
            ),
            // ADR-245 の「戻り待ち」(条件7b)。本番で積む `suspend_toggle_for_return` の配線(ADR-245 PR 2)は
            // まだ develop に無く、現状は常に偽だが、読み出しは今配線しておく(付け替え忘れを防ぐ。Opus #598 S1)。
            half_width_return_pending: self
                .platform_state
                .gate
                .half_width_alnum
                .has_return_pending(),
            composing: ctx.composing,
        };
        match plan_late_keymap(facts) {
            LateKeymapPlan::Fire => {
                self.platform_state
                    .ime
                    .journal
                    .record(crate::journal::JournalEntry::LateKeymap {
                        record: crate::journal::LateKeymapRecord {
                            vk_code: event.vk_code.0,
                            fired: true,
                            send_keys: Some(send_vks.len()),
                            skip_reason: None,
                        },
                    });
                decision.force_consume();
                // `SendKeys` ではなく `ReinjectKey`（Down→Up の対）で積む。物理 Space の素通しと同じ経路に乗せ、
                // 先行の素通し文字と FIFO で並ぶ（Opus #598 B1・M1。理由は `late_keymap_reinject_events`）。
                for reinject in late_keymap_reinject_events(event, &send_vks) {
                    decision.push_effect(Effect::Input(InputEffect::ReinjectKey(reinject)));
                }
                self.engine.record_shell_consumed(event);
            }
            LateKeymapPlan::Skip(reason) => {
                self.platform_state
                    .ime
                    .journal
                    .record(crate::journal::JournalEntry::LateKeymap {
                        record: crate::journal::LateKeymapRecord {
                            vk_code: event.vk_code.0,
                            fired: false,
                            send_keys: None,
                            skip_reason: Some(reason.label()),
                        },
                    });
            }
        }
    }

    /// BUG-173追補: KeyUp の配送を、対応する最初の KeyDown の配送に揃える（純粋部は
    /// `key_effect_runtime::keyup_follows_keydown`）。無変換/変換と role F13〜F24 は別の所有者
    /// （`thumb_or_role_fkey_disposition` のステートレス再評価 / `key_role_latch`）が Down/Up を揃えるため、
    /// 注入イベントとともに対象外。記録するのは `plan()` の判定値であり、実際に OS へ届いたかではない。
    fn kp_latch_keyup_to_keydown_disposition(
        &mut self,
        event: &RawKeyEvent,
        physical: crate::runtime::PhysicalKeyDisposition,
    ) -> crate::runtime::PhysicalKeyDisposition {
        use crate::runtime::PhysicalKeyDisposition::{Allow, Suppress};
        let input = crate::state::key_effect_runtime::KeyUpLatchInput {
            scan: event.scan_code,
            is_down: event.event_type == KeyEventType::KeyDown,
            is_up: event.event_type == KeyEventType::KeyUp,
            was_down: event.was_down,
            relevant: event.ime_relevance.shadow_action.is_some(),
            excluded: event.injected
                || matches!(
                    event.vk_code,
                    crate::vk::VK_CONVERT | crate::vk::VK_NONCONVERT
                )
                || crate::vk::is_role_fkey(event.vk_code),
        };
        let suppress = crate::state::key_effect_runtime::keyup_follows_keydown(
            &mut self.platform_state.gate.shadow_key_down_disposition,
            input,
            physical == Suppress,
        );
        if suppress {
            Suppress
        } else {
            Allow
        }
    }

    /// フォーカス切替直後の非同期プローブ
    fn kp_stage_focus_probe(&mut self) {
        // Step 5: focus_transition_pending: bool は InputBarrier::FocusTransition に置換。
        // 最初のキー入力で barrier を consume する (one-shot 動作維持)。
        if !self.platform_state.ime.consume_focus_barrier() {
            return;
        }

        // キャプチャ（async タスク内で使う）
        let probe_started_ms = hook::current_tick_ms();
        let obs = crate::state::ObservedState::from_snapshot(crate::tsf::observer::tsf_obs());
        let gji_last_io_ms = obs.gji_last_io_ms;
        let active_ime_kind = obs.active_ime_kind;
        let last_focus_change_ms = self.platform_state.focus.last_focus_change_ms;
        // Imm32Unavailable (Chrome 等) は probe.ime_on が常に None のため、
        // shadow_on がフォールバック値として使われる。
        // applied_open() は前ウィンドウの状態を引き継ぐことがあるため
        // (例: UWP の applied=true が Chrome フォーカス後もリセットされない)、
        // フォーカス変更後にキャッシュリストア済みの desired を反映する
        // effective_open() を使う。
        let shadow_on = self.platform_state.ime.effective_open();
        // spawn 時にチケットをキャプチャ。apply_focus_probe 完了時に epoch/hwnd を照合し
        // stale な観測を棄却する（ADR-106 決定3）。
        let ticket = crate::state::probe_admission::ImmLikeTicket {
            fence: self.focus_fence(),
        };

        win32_async::spawn_local(async move {
            let probe = crate::ime::read_ime_state_fast_async().await;
            let _ = crate::with_app(|app| {
                crate::probe_rejection_stats::admit_epoch_in_app(
                    app,
                    ticket,
                    "[FocusProbe] epoch rejected (focus changed since probe spawn)",
                    |app, accepted| {
                        app.apply_focus_probe(
                            probe,
                            probe_started_ms,
                            gji_last_io_ms,
                            last_focus_change_ms,
                            shadow_on,
                            active_ime_kind,
                            accepted,
                        );
                    },
                );
            });
        });
    }

    /// TsfNative アイドル時の変換モード確認
    ///
    /// TsfNative (WezTerm 等) は通常ポーリングが無効のため、タスクバーから入力モードを
    /// 変更しても `belief.input_mode` が更新されない。
    /// TYPING_IDLE_MS 以上アイドル後の最初の KeyDown でのみ conv を読み、
    /// モード変化を検出したら belief を更新する。
    ///
    /// ## cold start の特別処理
    ///
    /// `output_in_flight_ms() == u64::MAX`（まだ一度も awase が文字を送信していない）の場合、
    /// IMM32 ブリッジが WezTerm 等で ROMAN ビットをローマ字モードでも正しく報告しないことがある。
    /// この状態では NATIVE/ROMAN の組み合わせが曖昧になるため、明確に判定できる
    /// 英数モード（ROMAN=0 かつ NATIVE=0）のみ検出し、それ以外はスキップする。
    ///
    /// awase が一度でも warmup を行い `ImmSetConversionStatus(conv | ROMAN)` を確立した後は
    /// ROMAN ビット変化を「ユーザーによるモード切替」として信頼できる。
    fn kp_stage_idle_conv_check(&mut self, event: &RawKeyEvent) {
        let _ = self.kp_stage_idle_conv_check_inner(event, false, None);
    }

    /// フォーカス復帰後 resync（report `01M0VGJ2M5KQHD1D9V7HAMBHNT`）のトリガー用。
    ///
    /// `app/mod.rs` の trigger 分岐で `RawKeyEvent::starts_focus_resync()` が true の
    /// 最初のキーが到着したとき、そのキーを `INPUT_DEFER` へ退避すると同時に呼ぶ。
    /// 通常の `kp_stage_idle_conv_check` と同じガード・同じ conv 読み取りチェーンを
    /// 使うが、ガード3（タイピング停止判定）のみバイパスする
    /// （`is_first_key_after_focus=true`）。ガード1・2・4は必ず効く。
    ///
    /// `generation` は `FocusResyncGate::consume_and_close()` が返した世代番号。
    /// conv 読み取り完了時、この世代がまだ現行（＝ハード期限タイマーがまだ
    /// 先に閉じていない）ことを確認してから belief を適用し、gate を閉じて
    /// drain を post する。世代が古ければ（期限が先に発火済み）結果を破棄する。
    ///
    /// 戻り値: 呼び出し元（`app/mod.rs`）はこの `true` のときだけハード期限
    /// タイマーを武装すること。ガード（shift ガード／`should_run_idle_conv_check`
    /// 不通過）で同期的に弾かれた場合は既に gate が閉じているため `false` を返す
    /// ——期限タイマーを張っても無害（`open_if_current` が世代不一致で無視する）だが、
    /// 「成功パスでは無駄な `WM_TIMER` を残さない」という設計意図と矛盾するため、
    /// 呼び出し元が武装をスキップできるようにする（BUG-77 code review 追補2巡目）。
    pub(crate) fn kp_trigger_focus_resync(&mut self, event: &RawKeyEvent, generation: u64) -> bool {
        self.kp_stage_idle_conv_check_inner(event, true, Some(generation))
    }

    /// 戻り値: 非同期 conv 読み取りを spawn した（＝resync の場合、gate がまだ
    /// active で呼び出し元がハード期限タイマーを武装すべき）なら `true`。
    /// いずれかのガードで同期的に return した場合は `false`。
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            is_first_key_after_focus = is_first_key_after_focus,
            resync_generation = resync_generation
        )
    )]
    fn kp_stage_idle_conv_check_inner(
        &mut self,
        event: &RawKeyEvent,
        is_first_key_after_focus: bool,
        resync_generation: Option<u64>,
    ) -> bool {
        // Shift conv 安全網のブリップ中、または左Shift単独タップによる半角英数
        // 持続トグル中（`kp_stage_shift_conv_guard`）は凍結する。conv=0x00000000 は
        // awase 自身が意図的に設定した状態であり、ObservedEisu → DirectInput
        // （IME OFF 落ち）に反応させてはならない。Shift 解放時の復元が
        // explicit IME action として抑止を引き継ぐ。
        if self
            .platform_state
            .gate
            .half_width_alnum
            .freezes_conv_observation()
        {
            self.close_focus_resync_gate_if_current(resync_generation);
            return false;
        }
        let output_idle_ms_at_spawn = self.platform.output_in_flight_ms();
        let now_tick_at_spawn = crate::state::TickMs(hook::current_tick_ms());
        let explicit_action_ms_at_spawn = self.platform_state.ime.last_explicit_ime_action_ms_raw();
        let explicit_age = self
            .platform_state
            .ime
            .explicit_ime_action_age_ms(now_tick_at_spawn);
        let is_tsf_native = self
            .platform
            .current_app_profile()
            .is_effectively_tsf_native(self.platform.focus.class_name());
        if !awase::engine::should_run_idle_conv_check(
            matches!(event.event_type, KeyEventType::KeyDown),
            is_tsf_native,
            output_idle_ms_at_spawn,
            explicit_age,
            crate::tuning::TYPING_IDLE_MS,
            crate::tuning::EXPLICIT_IME_SUPPRESS_MS,
            is_first_key_after_focus,
            event.ime_relevance.is_ime_mode_key,
        ) {
            // explicit IME 操作直後のスキップのみデバッグログを残す
            // （KeyDown・TsfNative・idle の 3 条件を通過した上で explicit_age だけが残っている場合）
            if matches!(event.event_type, KeyEventType::KeyDown)
                && is_tsf_native
                && (output_idle_ms_at_spawn > crate::tuning::TYPING_IDLE_MS
                    || is_first_key_after_focus)
                && explicit_age < crate::tuning::EXPLICIT_IME_SUPPRESS_MS
            {
                tracing::debug!(
                    "[idle-conv-check] TsfNative: explicit IME action {}ms ago → スキップ (suppress={}ms)",
                    explicit_age,
                    crate::tuning::EXPLICIT_IME_SUPPRESS_MS,
                );
            }
            self.close_focus_resync_gate_if_current(resync_generation);
            return false;
        }

        // BUG-34（docs/known-bugs.md）: get_ime_conversion_mode_raw_timeout は
        // SendMessageTimeoutW(SMTO_ABORTIFHUNG) ベースで、ハング判定が確定するまで
        // 実質 timeout_ms を無視して ~5s ブロックしうる。エンジンスレッド上で同期に
        // 呼ぶとメッセージループが詰まり打鍵が消える。offload してワーカースレッドで
        // 実行する。
        //
        // 多重 in-flight 防止: GJI が本当にハングしている間、断続的なタイピングで
        // offload 呼び出しが積み上がるのを防ぐ（1 件 in-flight の間は新規 spawn しない）。
        //
        // BUG-34 横展開レビュー指摘: 完了 closure（下記 `with_app`）が再入で `None` を
        // 返した場合、フラグを戻す機会が失われ、以後 idle-conv-check が永久に発火
        // しなくなる恐れがあった。spawn 時刻を持たせ、
        // `IME_APPLY_PENDING_TIMEOUT_MS`（BUG-34 のハング境界 + マージン）を超えていれば「放棄された」とみなして
        // 新規 spawn を許可することで自己回復させる。
        // BUG-77 code review 追補: この in-flight フラグは「通常の idle-conv-check」の
        // 多重 spawn 防止専用であり、resync（`resync_generation.is_some()`）はこれを
        // 共有しない。resync は `FocusResyncGate` の one-shot 消費（`consume_and_close`
        // を呼べるのはフォーカス変更ごとに1回だけ）で既に多重 spawn しない構造になって
        // おり、この spam ガードを必要としない。共有すると、無関係な通常キー
        // （例: Ctrl+V）が偶然先に in-flight を掴んでいた場合、resync 対象キーの
        // 読み取りが「in-flight のためスキップ」に落ちて gate が即座に閉じられ、
        // resync が一度も実際の conv を読まないまま defer 中のキーが stale な belief
        // で drain されてしまう（BUG-77 の再発）。resync は常に自分専用の読み取りを
        // spawn し、共有フラグの読み書きを一切行わない。
        let now_ms_for_gate = hook::current_tick_ms();
        if resync_generation.is_none() {
            if let Some(since) = self.platform_state.gate.idle_conv_check_in_flight_since_ms {
                let elapsed = now_ms_for_gate.saturating_sub(since);
                if elapsed < crate::tuning::IME_APPLY_PENDING_TIMEOUT_MS {
                    tracing::debug!(
                        "[idle-conv-check] 前回の conv 読み取りが in-flight のためスキップ"
                    );
                    return false;
                }
                tracing::warn!(
                    "[idle-conv-check] 前回の in-flight が {elapsed}ms 未解放 → 放棄されたとみなし再武装"
                );
            }
            self.platform_state.gate.idle_conv_check_in_flight_since_ms = Some(now_ms_for_gate);
        }

        // spawn 時にチケットをキャプチャ。apply_idle_conv_check 完了時に epoch/hwnd を照合し
        // フォーカスが変わっていれば stale な観測を棄却する（kp_stage_focus_probe と同型、
        // ADR-106 決定3）。`accepted.fence`（decision3）を decision4 の
        // `ConvModeMgr::observe()` monotonic guard にもそのまま使う——`ImmLikeTicket` は
        // 元々 epoch のみを追跡していたため、同一プロセス内でウィンドウだけが変わる
        // ケース（`focus_epoch` はプロセス変更でのみ進む）を捕まえるために ImmLikeTicket
        // 自体に hwnd を持たせた。
        let ticket = crate::state::probe_admission::ImmLikeTicket {
            fence: self.focus_fence(),
        };
        // BUG-34 横展開 Step0-a: 自己出力の再検証を conv_mutation_seq のビット一致に
        // 一本化する（旧 output_in_flight_ms ベースの last_send 比較は
        // apply_idle_conv_check 側で撤去、下記 doc 参照）。
        let conv_mutation_seq_at_spawn = crate::conv_mutation::current();
        // ADR-140 Step1 決定A/C: probe/actuation フェンスの spawn 時スナップショット。
        // `get_ime_conversion_mode_fenced_async` がこの値と issue 直前
        // （メイン/ワーカー両スレッド）で再比較し、spawn 以降に GJI actuation が
        // 発行されていれば OS 呼び出し自体を発行せず Abandoned を返す。
        let probe_actuation_fence_at_spawn = crate::probe_actuation_fence::current();
        // ADR-140 Step1 決定I / 実装レビュー指摘M1: abandon 率の分母として、
        // probe を実際に spawn した回数を記録する（resync/通常を分けて数える
        // のは record_abandoned と同じ理由、probe_actuation_fence module doc 参照）。
        crate::probe_actuation_fence::record_spawned(resync_generation);
        win32_async::spawn_local(async move {
            let outcome = crate::ime::get_ime_conversion_mode_fenced_async(
                10,
                probe_actuation_fence_at_spawn,
            )
            .await;
            // 実装レビュー指摘m1: with_app は再入時に None を返しうる
            // （下記 spawn_local body 冒頭のコメント参照）。abandon カウンタは
            // app 状態に依存しないので、with_app の外・outcome が確定した直後に
            // 記録することで、再入による取りこぼしを避ける。
            if matches!(
                outcome,
                crate::probe_actuation_fence::FencedProbeOutcome::Abandoned
            ) {
                crate::probe_actuation_fence::record_abandoned(resync_generation);
            }
            let _ = crate::with_app(|app| {
                let conv = match outcome {
                    // ADR-140 Step1 決定E/F: フェンス不一致で abandon した場合は
                    // 純粋な読み取り失敗（FencedProbeOutcome::Read(None)）とは区別し、
                    // resync 経路では gate を閉じない（ハード期限タイマーに引き取らせる
                    // ——`kp_trigger_focus_resync` が spawn 時点で同期的に武装済みの
                    // deadline が必ず拾う、`close_focus_resync_gate_if_current` を
                    // 呼ばないだけで安全）。通常経路では in-flight フラグだけ解放する。
                    crate::probe_actuation_fence::FencedProbeOutcome::Abandoned => {
                        if resync_generation.is_none() {
                            app.platform_state.gate.idle_conv_check_in_flight_since_ms = None;
                        }
                        return;
                    }
                    crate::probe_actuation_fence::FencedProbeOutcome::Read(conv) => conv,
                };
                if resync_generation.is_none() {
                    app.platform_state.gate.idle_conv_check_in_flight_since_ms = None;
                }
                // BUG-77 code review 追補(2巡目): 世代照合は belief 適用の**前**に行う。
                // 以前は apply_idle_conv_check を呼んだ後に世代照合していたため、
                // ハード期限が先に発火した後（BUG-34 で conv 読みが数秒ブロックした
                // ケース）に遅れて届いた結果がそのまま belief に書き込まれてしまい、
                // タイピング中に突然 force-ON が飛ぶ BUG-31/BUG-70 系の事故を生んでいた。
                // `close_focus_resync_gate_if_current` は「resync_generation が None
                // （通常呼び出し、gate に無関係）なら常に true」「Some(gen) なら
                // gate を閉じられた（＝自分の世代がまだ現行だった）ときだけ true」を
                // 返すので、false の場合は conv の有無を問わず belief 適用ごと破棄する。
                if !app.close_focus_resync_gate_if_current(resync_generation) {
                    return;
                }
                let Some(conv) = conv else { return };
                crate::probe_rejection_stats::admit_epoch_in_app(
                    app,
                    ticket,
                    "[idle-conv-check] epoch rejected (focus changed since read spawn)",
                    |app, accepted| {
                        app.apply_idle_conv_check(
                            conv,
                            conv_mutation_seq_at_spawn,
                            probe_actuation_fence_at_spawn,
                            explicit_action_ms_at_spawn,
                            accepted.fence,
                        );
                    },
                );
            });
        });
        true
    }

    /// resync 対象キーの conv チェックが完了・スキップ・棄却されたとき呼ぶ。
    ///
    /// `resync_generation` が `None`（通常の idle-conv-check 呼び出し）なら resync
    /// gate に一切関与せず常に `true` を返す。`Some(gen)` のときは
    /// `FocusResyncGate::open_if_current` で世代照合する——world-first として
    /// gate を閉じられた（＝自分の世代がまだ現行だった）場合のみ `true` を返し、
    /// ハード期限タイマーを kill してから drain を post する
    /// （`should_post_drain` で `OUTPUT_GATE` に委譲するかどうかも判定する）。
    ///
    /// **呼び出し元は戻り値が `false` のとき、conv 結果があっても belief 適用
    /// （`apply_idle_conv_check`）を行ってはならない**（BUG-77 code review 追補
    /// 2巡目: 世代が古い＝ハード期限が先に発火済みの結果は破棄する契約）。
    fn close_focus_resync_gate_if_current(&mut self, resync_generation: Option<u64>) -> bool {
        let Some(generation) = resync_generation else {
            return true;
        };
        let opened = crate::focus_resync::FOCUS_RESYNC.open_if_current(generation);
        if opened {
            self.platform.timer.kill(crate::TIMER_FOCUS_RESYNC);
            if crate::state::focus_resync_policy::should_post_drain(
                crate::tsf::probe_bridge::OUTPUT_GATE.is_active(),
            ) {
                crate::tsf::probe_bridge::post_drain_output_queue();
            }
        }
        opened
    }

    /// `get_ime_conversion_mode_raw_timeout_async` の結果を self に適用する
    /// （`with_app` 内で呼ぶ）。`kp_stage_idle_conv_check` の旧同期ロジックを
    /// async 完了後に実行する版。
    ///
    /// 読み取りが in-flight の間（旧同期コードでは起こり得なかった隙間）に、
    /// awase 自身が (a) shift ガードを立てる、(b) explicit IME 操作を記録する、
    /// (c) conv ワードを変えうる書き込みを送る、(d) GJI actuation の issue と
    /// 交錯する（ADR-140 Step1 決定D チェックポイント3）のいずれかを行っていたら、
    /// 読み取った `conv` は awase 自身の遷移途中を拾った汚染値の可能性がある。
    /// spawn 時のスナップショット（`conv_mutation_seq_at_spawn` /
    /// `probe_actuation_fence_at_spawn` / `explicit_action_ms_at_spawn`）と apply
    /// 時点を突き合わせて、これらが起きていないことを再確認してから適用する。
    fn apply_idle_conv_check(
        &mut self,
        conv: u32,
        conv_mutation_seq_at_spawn: u64,
        probe_actuation_fence_at_spawn: u64,
        explicit_action_ms_at_spawn: u64,
        spawn_fence: crate::state::probe_admission::FocusFence,
    ) {
        // (a) shift ガード再検証: spawn 後に kp_stage_shift_conv_guard が立てた可能性がある。
        if self
            .platform_state
            .gate
            .half_width_alnum
            .freezes_conv_observation()
        {
            tracing::debug!(
                "[idle-conv-check] apply 時に shift ガードが有効 → 読み取り結果 conv=0x{conv:08X} を破棄"
            );
            return;
        }

        let now_tick = crate::state::TickMs(hook::current_tick_ms());

        // (b) explicit IME 操作の再検証（値の一致比較）: spawn 後に Ctrl+変換/無変換 や
        // shift-conv-guard の note_explicit_ime_action が発生していないかを、経過時間
        // ではなく `last_explicit_ime_action_ms` の値そのものの一致で判定する。
        //
        // 旧実装は apply 時点の経過時間 (`explicit_ime_action_age_ms`) を
        // `EXPLICIT_IME_SUPPRESS_MS` と比較していたが、`get_ime_conversion_mode_raw_timeout_async`
        // が BUG-34（`SendMessageTimeoutW(SMTO_ABORTIFHUNG)` が指定タイムアウトを無視して
        // 数秒ブロックしうる、docs/known-bugs.md）で長時間ブロックすると、spawn 直後に
        // 明示操作（Shift 押下による shift-conv-guard 突入等）が起きても、apply 時点では
        // 経過時間が閾値を超えてしまい素通りしていた。値の一致比較なら、遅延の長さに
        // 関わらず「spawn〜apply の間に明示操作があった」事実だけで確実に棄却できる。
        if self.platform_state.ime.last_explicit_ime_action_ms_raw() != explicit_action_ms_at_spawn
        {
            tracing::debug!(
                "[idle-conv-check] apply 時に spawn 後の explicit IME action を検出 → \
                 読み取り結果 conv=0x{conv:08X} を破棄 (spawn={explicit_action_ms_at_spawn}ms)"
            );
            return;
        }
        // 旧版はここに「`explicit_ime_action_age_ms(now) < EXPLICIT_IME_SUPPRESS_MS` なら破棄」の足切りがあったが、
        // 撤去した(ECRS DD2-01 = DD4-02、2026-10-21。2 人が独立に同じ結論)。spawn 前のガード 4
        // (`should_run_idle_conv_check`)が `explicit_age >= EXPLICIT_IME_SUPPRESS_MS` を保証しており、上の (b) が
        // `last_explicit_ime_action_ms` の値の一致で「spawn〜apply の間に新しい明示操作が無い」ことを保証するので、
        // apply 時の age は spawn 時の age 以上(時刻は単調)で、この足切りは常に偽になる。
        // (BUG-34 追補が否定したのは「経過時間で spawn〜apply 間の変化を判定する」パターン。(b) の値一致がそれを担う。)

        // (c) 自己出力の再検証: spawn〜apply の間に awase 自身が conv ワードを
        // 変えうる書き込み（VK_DBE_*/VK_KANA/VK_CONVERT 送信）を行っていれば、
        // conv は遷移途中を拾った可能性が高い。
        //
        // BUG-34 横展開 Step0-a: 旧実装は `output_in_flight_ms()`（最終送信からの
        // 経過 ms）を絶対時刻に換算して突き合わせていたが、`Output::send_keys` が
        // 冒頭・末尾で呼ぶ `mark_send()` は **NICOLA の通常の文字出力（conv を
        // 一切変えない）でも呼ばれる**ため、打鍵のたびにこの fence が誤って
        // 落ちていた。しかも `send_eager_tsf_warmup` が呼ぶ `send_eager_warmup_vk_pair`
        // （本来検出すべき自己出力の代表例）は `mark_send` を一切通らないため、
        // 検出すべきものを1つも捕捉できていなかった（過剰かつ不足の二重の
        // 誤判定）。`conv_mutation_seq`（`win32::send_input_safe` の唯一のゲート、
        // conv ワードを変えうる VK でのみ増分）のビット一致に置き換える。
        let conv_mutation_seq_now = crate::conv_mutation::current();
        if conv_mutation_seq_now != conv_mutation_seq_at_spawn {
            tracing::debug!(
                "[idle-conv-check] apply 時に自己出力(conv変異)を検出 \
                 (conv_mutation_seq {conv_mutation_seq_at_spawn}→{conv_mutation_seq_now}) → \
                 読み取り結果 conv=0x{conv:08X} を破棄"
            );
            return;
        }

        // (d) ADR-140 Step1 決定D チェックポイント3(apply): probe issue(main)/issue(worker)
        // の2チェックポイント（`crate::ime::get_ime_conversion_mode_fenced_async`）は
        // いずれも「issue する前」の
        // 検査であり、issue 後〜結果が返るまでの間（`SendMessageTimeoutW` 自体の
        // 所要時間中）に発行された actuation は捕捉できない。上の conv_mutation_seq
        // チェックと同型の比較を probe/actuation フェンスでも行い、この窓を塞ぐ。
        // ここに到達する時点で resync gate は既にクローズ済みのため（この関数は
        // `close_focus_resync_gate_if_current` の後に呼ばれる）、issue(main)/(worker)
        // のような「gate を閉じない」特別扱いはしない——読み取り結果を破棄するだけで
        // 汚染された conv が belief に適用されるのを防ぐという目的は達成される。
        // 実装レビュー指摘M3: この discard は abandon カウンタ（`record_abandoned`）
        // には数えない——ここに到達する時点で体感遅延は既にゼロ（resync gate
        // クローズ済み）であり、上の (a)(b)(c) discard も同様に数えていないのと
        // 整合させる。カウントすると、決定Iが分けた「resync 経路の abandon は
        // 体感遅延に直結する」という信号に、遅延ゼロの discard が混入し薄まる
        // （`probe_actuation_fence` module doc 参照）。
        let probe_actuation_fence_now = crate::probe_actuation_fence::current();
        if probe_actuation_fence_now != probe_actuation_fence_at_spawn {
            tracing::debug!(
                "[idle-conv-check] apply 時に GJI actuation との交錯を検出 \
                 (probe_actuation_fence {probe_actuation_fence_at_spawn}→{probe_actuation_fence_now}) → \
                 読み取り結果 conv=0x{conv:08X} を破棄"
            );
            return;
        }
        let in_flight = self.platform.output_in_flight_ms();

        // 変換モードを更新: idle-conv-check が conv を読んだタイミングで ConvModeMgr に通知する。
        // warmup の先頭 VK 選択と ImmSetConversionStatus の目標値決定に使われる。
        // ADR-106 決定4: 観測は spawn 時点の fence（epoch/hwnd）を運び、現在の値と
        // 異なれば（フォーカスが変わっていれば）棄却される（monotonic guard）。
        let conv_mode_changed = self.platform.output.conv_mode.observe(
            crate::state::conv_mode::ConvObservation {
                mode: awase::engine::ConvMode::from_u32(conv),
                read_at: now_tick,
                fence: spawn_fence,
                source: crate::state::conv_mode::ConvReadSource::IdleCheck,
            },
            self.focus_fence(),
        );

        // prev_conversion_mode(直近に観測した conv)を更新する。読み手は予測の入力 `conv_raw`(下の `conv_raw:`)だけ
        // (ADR-239。以前は分類の `input_mode_from_conversion` も読んでいたが、毎回リセットされて一度も結果を返さず撤去した)
        self.platform_state.ime.set_prev_conversion_mode(Some(conv));

        let current = self.platform_state.ime.input_mode();
        let is_cold = in_flight == u64::MAX;
        // Pure: conv ビットの解釈と engine 同期判断を conv_classify に委譲する。
        // kp_stage_idle_conv_check は TsfNative 専用（should_run_idle_conv_check のガード 2）で
        // ROMAN ビットが常に 0 のため is_roman_reliable=false。これにより classify_idle は
        // ひらがな conv で ObservedKana への downgrade を行わず、romaji-capable でない場合は
        // AssumedRomaji { ImmBridgeBroken } に回復する。
        //
        // `conv`（この tick で読んだ生値）ではなく `ConvModeMgr::get()`（直前の
        // `observe()` 済みのデバウンス確定値）を渡す。BUG-19: `conv` を直接
        // 渡すと、`GetForegroundWindow` 基準の読み取りが候補ウィンドウ等から一発だけ
        // 誤ったカタカナ conv を拾った際、warmup 側（ConvModeMgr 消費）は保護されても
        // こちら（belief 更新・engine 同期）は無防備なままになる。
        let effective_open = self.platform_state.ime.effective_open();
        let cm = self
            .platform
            .output
            .conv_mode
            .get()
            .unwrap_or_else(|| awase::engine::ConvMode::from_u32(conv));
        let transition = crate::state::conv_classify::classify_conv_transition(
            cm,
            current,
            is_cold,
            effective_open,
            conv_mode_changed,
            false,
        );
        // P1: リプレイ回帰基盤用に呼び出し全体を構造化記録する。実機でこの周辺の
        // バグに気づいたらダンプし、tests/journals/ のフィクスチャへ転記する
        // （docs/journal-replay-guide.md 参照）。
        self.platform_state
            .ime
            .journal
            .record(crate::journal::JournalEntry::ConvClassifyCall {
                conv,
                current,
                is_cold,
                effective_open,
                conv_mode_changed,
                is_roman_reliable: false,
                result: transition,
            });

        // Apply(1): input_mode belief の更新を dispatch する。
        // ここが key_pipeline 内で唯一の idle-conv-check InputModeObserved 構築点。
        match transition.input_mode_update {
            None => {
                tracing::debug!(
                    "[idle-conv-check] TsfNative: conv=0x{:08X}{} → belief {:?} 変更なし",
                    conv,
                    if is_cold && conv & crate::imm::IME_CMODE_ROMAN != 0 {
                        " cold-start"
                    } else {
                        ""
                    },
                    current,
                );
            }
            Some(new_mode) => {
                tracing::info!(
                    "[idle-conv-check] TsfNative: conv=0x{conv:08X} → belief {current:?}→{new_mode:?}"
                );
                // source=ConvBitsInference: 実態は conv ビット（ImmGetConversionStatus 由来）
                // からの input_mode 推定であり、ImmGetOpenStatus API 観測ではない。conv の
                // 読み取り自体は直接 API 成功なので confidence は High（sibling の focus-conv-check
                // FocusProbe/High・ImmCrossProbe/High と揃える）。source だけを正直に分離する。
                self.platform_state.ime.dispatch_event(
                    crate::state::ime_event::ImeEvent::InputModeObserved {
                        mode: new_mode,
                        source: crate::state::ime_event::ObservationSource::ConvBitsInference,
                        confidence: crate::state::ime_event::ObservationConfidence::High,
                    },
                    now_tick,
                );
            }
        }

        // Apply(2): engine 同期を 1 経路で dispatch する（従来 5 箇所の
        // handle_engine_set_open をここに集約）。
        self.kp_apply_conv_engine_sync(transition.engine, conv, now_tick);
    }

    /// idle-conv-check の engine 同期を単一経路で適用する。
    ///
    /// 従来 `kp_stage_idle_conv_check` の 5 箇所に散っていた `handle_engine_set_open`
    /// 呼び出しを、純関数 `classify_conv_transition` が返す `EngineSync` に基づく
    /// 1 箇所の dispatch に集約する。
    fn kp_apply_conv_engine_sync(
        &mut self,
        engine: crate::state::conv_classify::EngineSync,
        conv: u32,
        now_tick: crate::state::TickMs,
    ) {
        use crate::state::conv_classify::EngineSync;
        match engine {
            EngineSync::None => return,
            EngineSync::ReportOpenInference(reason) => {
                // KatakanaShadowOff/NativeToggleShadowOff: engine を actuate せず
                // ObserverReported として記録するだけにとどめる。desired_open は
                // 変更されないため、実際に補正が必要かは既存の drift correction
                // 経路（check_drift_correction、BUG-20 で OFF 方向も修正済み）に
                // 委ねる（2026-07-08 BUG-19 再発対策）。
                tracing::info!(
                    "[idle-conv-check] TsfNative: conv observation open=true reason={reason:?} \
                     (conv=0x{conv:08X}) → ObserverReported として記録 (engine は actuate しない)"
                );
                self.platform_state
                    .ime
                    .report_conv_open_inference(true, reason, now_tick);
                // このブランチは desired ≠ observed の乖離を記録するだけで自らは
                // actuate しない（上記コメント通り BUG-19 対策）。実際の補正判断は
                // `ir_apply_drift_correction`（`TIMER_IME_REFRESH` 発火時のみ実行）に
                // 委ねられるが、TsfNative では `explicit_intent` 確定後にこのタイマーが
                // 恒久停止する設計のため、ここで明示的に蹴らないと乖離が無期限に
                // 検出されないまま残る（2026-08-04, BUG-51: 実機で最大8分放置された
                // 不具合）。ここで記録した観測は今まさに取得したばかりで新鮮なため
                // （`DRIFT_CORRECTION_OBS_MAX_AGE_MS` に対して十分に新しい）、
                // `may_change_ime` パススルーと同じ 20ms 遅延で安全に確認できる。
                self.schedule_ime_refresh(20);
                return;
            }
            EngineSync::SetOpen(reason) => {
                tracing::info!(
                    "[idle-conv-check] TsfNative: engine ON 同期 (conv=0x{conv:08X}, reason={reason:?})"
                );
            }
        }
        // conv 観測は明示操作ではなく、書き込みと対の副作用（TIMER_IME_REFRESH の kill・
        // 世代・`ImeApplyRequested`・抑制窓）は C2 では何も守らず害があったため持たない
        // （ADR-213 P2d-1）。残すのは PanicReset ガードの解除だけ。
        if crate::state::conv_classify::should_release_panic_guard(engine) {
            self.platform_state
                .ime
                .release_panic_reset_guard_on_positive_evidence();
        }
    }

    /// shadow IME トグルの判断の段を journal に記録する(ADR-250 段階 4-1)。構築点はここ 1 か所。
    /// 手書きの `[shadow-toggle]` ログの置き換えで、`emit_tracing` が元の行と同じレベル・target で出す。
    fn kp_note_shadow_toggle(&mut self, record: ShadowToggleRecord) {
        self.platform_state
            .ime
            .journal
            .record(crate::journal::JournalEntry::ShadowToggle { record });
    }

    /// Shadow IME トグル処理
    ///
    /// IME ON/OFF が変化したら `true` を返す。`kp_stage_execute` がこの値を見て
    /// Imm32Unavailable アプリで物理 IME キーを抑止すべきか判定する。
    // shadow IME belief トグルは分岐が本質的に多い。分割は挙動変更リスクが高いため
    // 複雑度警告のみ抑制する。
    #[expect(clippy::cognitive_complexity)]
    fn kp_stage_shadow_ime_toggle(
        &mut self,
        event: &RawKeyEvent,
        engine_owns_open_key: bool,
    ) -> bool {
        if !matches!(event.event_type, KeyEventType::KeyDown) {
            return false;
        }
        // ADR-093: VK_DBE_ALPHANUMERIC/KATAKANA/HIRAGANA/SBCSCHAR/DBCSCHAR
        // (0xF0-0xF4) は通常の物理キーボードには存在しない IME 専用の合成 VK
        // コードであり、この KeyDown が届くこと自体が「何らかの IME がこの
        // キーを処理・報告している」証拠になる。is_japanese_ime() は probe
        // ベースの確率的信念で、スリープ復帰/フォーカス変更直後の grace 期間中
        // 一時的に false を誤答しうる既知の弱点がある
        // (apply_focus_probe の non_ascii コメント参照)。この5 VK の受信を
        // is_japanese_ime() の即時 true 更新トリガーに使い、grace 中の
        // false 誤答を訂正する。
        //
        // false へのダウングレードには一切関与しない — この5 VK が「来ない」
        // ことは「日本語 IME でない」ことの証拠にはならない（既存の probe
        // ベースの downgrade 経路は変更しない）。
        //
        // **物理（非注入）イベントに限定する**（Opus コードレビュー指摘で
        // 追加した制約、当初案は BUG-14 の注入イベント除外より前に無条件で
        // 置いていた）。`is_japanese_ime()` は force-ON actuation ゲート
        // `is_eligible_for_ime_force_on()`（`state/platform_state.rs:599`、
        // `is_japanese_ime() && effective_open()`）を含む約10箇所の消費者を
        // 持つグローバルな belief であり、ここを true にすると次の打鍵から
        // force-ON 等の actuation 経路が新たに解禁される。注入イベント
        // （外部プロセスの SendInput、BUG-14 の実例では MS-IME/CTF 自身）を
        // 信頼して actuation の根拠にすると、BUG-14 と同じ「注入イベントを
        // 過度に信頼する」失敗の再発になりうるため、この upgrade は物理
        // キー入力のみに限定する（`event.injected` の判定自体は下記 BUG-14
        // ブロックの早期 return より前に確認する必要があるため、ここで直接見る）。
        if crate::vk::should_upgrade_is_japanese_ime(event.injected, event.vk_code) {
            self.platform_state.ime.set_is_japanese_ime(true);
        }
        // BUG-14: 注入イベント (LLKHF_INJECTED、awase 自身のマーカーなし = MS-IME/CTF 等の
        // SendInput) はユーザーの物理操作ではないため、SyncKey / PhysicalImeKey の
        // ユーザー意図に昇格させない。2026-07-06 実機: 外部注入 VK_DBE_HIRAGANA down+up
        // (hook 上では 0xF0 up + 0xF2 down に翻訳、0.5ms 間隔) が PhysicalImeKey と
        // 誤読され、ユーザーの Ctrl+無変換 IME OFF が Engine ON で上書きされ続けた。
        // OS への配送 (passthrough) は従来どおり維持し、実 IME 状態の追従は
        // may_change_ime → schedule_ime_refresh の観測経路に委ねる。
        // hook 層での swallow は不可 (MS-IME 自身の機能的注入を壊す、experiments.md
        // エントリ 04 で実証済み)。
        if event.injected {
            if event.ime_relevance.sync_direction.is_some()
                || event.ime_relevance.shadow_action.is_some()
            {
                // BUG-14: belief 追従は may_change_ime refresh 観測に委譲する(ADR-250 段階 4-1: 手書きログの置き換え)。
                self.kp_note_shadow_toggle(ShadowToggleRecord {
                    vk_code: Some(event.vk_code.0),
                    ..ShadowToggleRecord::new(ShadowToggleStep::InjectedNotPromoted)
                });
            }
            return false;
        }
        // /code-review指摘: 直後の`current`と同じ`effective_open()`を2回
        // 呼んでいた（間に belief を書き換える処理は無い）ため、1回にまとめる。
        let current = self.platform_state.ime.effective_open();
        // 同期キー (config sync_direction) > 物理 KANJI 等 (GJI/MS-IME 自動検出由来のshadow_action、
        // 非リピートなら `is_japanese_ime` は問わない。0x19 は TIP 同定済みのときだけ) の順で意図を採用する。
        // 無変換/変換単独タップの開閉（bare `keys.ime_*`／IME 設定由来の役割）はここを通らず、
        // エンジンの特殊キー照合・FSM の単独タップ解決が担う（ADR-206）。
        // 昇格する意図の選択（同期キー > 0x16/0x1A > 日本語 IME のときの shadow_action）は、ADR-208 L0 で
        // `state/explicit_press.rs::select_shadow_intent`（ungated）へ挙動を変えずに切り出した
        // （`explicit_press_delivery_with` の全列挙テストが同じ判断を Linux で呼ぶため）。
        // L2（ADR-208 D2）: 非リピートの押下は `is_japanese_ime` が偽でも昇格する（0x19 等が固着しないように）。
        let intent_kind = crate::state::explicit_press::select_shadow_intent(
            event,
            self.platform_state.ime.belief.is_japanese_ime(),
            // 0x19 は TIP 同定済み（GJI、または CLSID で同定できた MS-IME 本体）のときだけ昇格する（ADR-208 D2）。
            crate::tsf::observer::tsf_obs().table_ime_kind().is_some(),
        );
        let Some((action, kind)) = intent_kind else {
            return false;
        };
        // Engine が同じ打鍵の開閉を担う（`engine_owns_open_key`）なら、shadow は belief も書き込みも触らない。
        // belief・意図・eisu 救済は Engine の `SetOpen`（`kp_stage_post_decision`）が担う。物理は Engine の Consume が握る。
        if engine_owns_open_key {
            self.kp_note_shadow_toggle(ShadowToggleRecord {
                vk_code: Some(event.vk_code.0),
                ..ShadowToggleRecord::new(ShadowToggleStep::EngineOwnsOpenKey)
            });
            return false;
        }
        let new_val = action.resolve(current);
        let tick_ms = crate::state::TickMs(hook::current_tick_ms());
        // 診断ログ (2026-08-05 "IME OFF 後 FocusChange 無しで Engine が勝手に ON へ
        // 戻る" 再発報告の切り分け用): このステージが last_intent を書き換える唯一
        // 経路の一つでありながら、従来ここには INFO ログが一切無く、実機ログだけでは
        // どの VK がこの昇格を発火させたか判別できなかった。挙動は変更しない。
        // 2026-09-07 実験追加: awase が actuate しない委譲シナリオ
        // （半角/全角キー等、この関数は belief 追随のみ行いactuationは
        // しない）で、GJI 自身がこの物理キーに反応したかを事後に
        // gji_write_ops/gji_other_ops のバックグラウンドポーリング
        // （`[gji-io]`、tsf/gji_monitor.rs）と突き合わせて検証できる
        // よう、判断時点の累積値をベースラインとして残す（診断専用、
        // 判定ロジックには使わない。project_adr151_force_on_rescue_
        // observation_experiment_2026_09_07 参照）。
        self.kp_note_shadow_toggle(ShadowToggleRecord {
            vk_code: Some(event.vk_code.0),
            scan_code: Some(event.scan_code.0),
            action: Some(shadow_action_label(action)),
            kind: Some(shadow_intent_kind_label(kind)),
            injected: Some(event.injected),
            current_open: Some(current),
            new_open: Some(new_val),
            gji_write_ops: Some(crate::tsf::observer::gji_write_ops()),
            gji_other_ops: Some(crate::tsf::observer::gji_other_ops()),
            gji_other_bytes: Some(crate::tsf::observer::gji_other_bytes()),
            ..ShadowToggleRecord::new(ShadowToggleStep::IntentPromoted)
        });
        // witness は「注入されていない実キーイベント」の存在証明（BUG-14 の
        // 型化、ADR-089 §2.2）。上の `event.injected` 早期 return と同じ条件を
        // 型側でも要求するため、ここで None になることは無い。
        match kind {
            IntentKind::SyncKey => {
                let Some(witness) = IntentWitness::from_sync_key(event) else {
                    return false;
                };
                self.platform_state
                    .ime
                    .write_sync_key(witness, new_val, tick_ms);
            }
            IntentKind::PhysicalImeKey => {
                let Some(witness) = IntentWitness::from_physical(event) else {
                    return false;
                };
                self.platform_state
                    .ime
                    .write_physical_key(witness, new_val, tick_ms);
            }
        }
        if self.platform_state.ime.effective_open() == current {
            // 診断ログ (2026-07-06 "IME-OFF Engine-ON" 報告の切り分け用): belief が
            // 既に new_val と一致しているため apply-ime/dispatch-ime に到達せず、
            // 実 OS IME が別経路 (物理キー直結等) で乖離していても訂正されない。
            // hook.rs の [hook] IME-mode ログと突き合わせ、直前に対応する KeyDown
            // (vk=0xF0 等) が self_injected=false で到達していたか確認すること。
            self.kp_note_shadow_toggle(ShadowToggleRecord {
                vk_code: Some(event.vk_code.0),
                action: Some(shadow_action_label(action)),
                kind: Some(shadow_intent_kind_label(kind)),
                current_open: Some(current),
                ..ShadowToggleRecord::new(ShadowToggleStep::NoOp)
            });

            // TurnOn 系キー（ひらがな/かな 等）は IME が既に open でも「英数から
            // ひらがなへ戻す」ユーザー操作として意味を持つ。OFF→ON 遷移が起きない
            // ためこの上の eisu_reset_on_ime_on（UserImeOnEisuReset）は発火しないので、
            // ここで同様の stale ObservedEisu 救済を別途行う（2026-07-09 MS Edge/MS-IME
            // で実発生: IME open のまま conv だけ Eisu に固着すると、ひらがなキーを
            // 押しても復帰できなかった）。
            //
            // ADR-203 (ii): belief が既に ON でも、ON 系キー（OFF を見逃した後の ON 等）では GjiFsm を開き直す。
            if matches!(action, ShadowImeAction::TurnOn) {
                self.kp_reopen_gji_fsm(
                    crate::state::gji_direct_mechanism::ReopenSource::ShadowNoop,
                );
            }
            if let Some(new_mode) = crate::state::eisu_recovery::eisu_reset_on_turn_on_while_open(
                matches!(action, ShadowImeAction::TurnOn),
                self.platform_state.ime.input_mode(),
            ) {
                // 半角英数持続トグルON中は、通常のObservedEisu→AssumedRomaji書き戻しを
                // スキップしてトグルOFF処理そのものを呼ぶ。実convとbeliefの整合を保つ
                // ため（2026-07-11 codexレビュー: 単に書き戻すとbeliefだけromaji-capable
                // に戻り実convは半角英数のままの壊れた中間状態になる）。
                if self.platform_state.gate.half_width_alnum.is_toggle_active() {
                    self.kp_note_shadow_toggle(ShadowToggleRecord::new(
                        ShadowToggleStep::TurnOnDelegatedToToggleOff,
                    ));
                    self.kp_restore_kana_from_half_width(false, ExitOwnership::FromToggle);
                } else {
                    self.apply_input_mode_correction(
                        new_mode,
                        crate::state::ime_event::InputModeApplyStrategy::UserTurnOnEisuReset,
                        tick_ms,
                    );
                    self.kp_note_shadow_toggle(ShadowToggleRecord::new(
                        ShadowToggleStep::TurnOnEisuReset,
                    ));
                }
            }
            // ADR-208 D4（L3a）: belief が既に向きと一致していても、この押下の物理キーが Suppress される窓では
            // 実 IME へ誰も応答しない（外から実 IME が変わった・読み取りが嘘のとき固着する、S-3）。
            return self.kp_shadow_noop_write(event, new_val, tick_ms);
        }
        self.platform_state.ime.on_ime_toggled();
        // ADR-203 (ii): OFF→ON に倒した瞬間は GjiFsm を開き直す（ON 方向のみ。向きは belief 次第で
        // Imm32Unavailable では逆になりうるため OFF は同期しない）。
        if self.platform_state.ime.effective_open() {
            self.kp_reopen_gji_fsm(crate::state::gji_direct_mechanism::ReopenSource::ShadowToggle);
        }

        // OFF→ON の場合、stale な ObservedEisu を先回りで訂正する。
        // ObservedEisu は engine activation を NotRomajiInput で塞ぎ、activation 側の
        // 救済 (PostSetOpenEisuReset) は Decision 経由 SetOpen(true) 限定のため、
        // この経路で訂正しないと Imm32Unavailable アプリ（観測経路なし）では
        // engine が永久に inactive のままになる（2026-07-06 MS Edge で実発生）。
        // ユーザーが明示的に IME を ON にした時点で IME はひらがなモードで再開する
        // ため、過去の英数観測は stale（eisu guard の保護対象と衝突しない）。
        //
        // ただし GJI は閉→開で変換モードを保持する（`docs/adr/191-gji-state-scope-spec.md`、BUG-159）。
        // 追跡中の変換モードが英数と既知なら、ひらがなに直さず保持した英数のままにする
        // （`gji_retains_tracked_eisu`。MS-IME 本体は 0x19 へ戻るので従来どおりリセット）。
        let mode_retained = crate::state::eisu_recovery::gji_retains_tracked_eisu(
            crate::state::ime_kind::ImeKindId::from(
                crate::tsf::observer::tsf_obs().active_ime_kind(),
            ),
            self.platform_state.ime.model().key_track().conv,
        );
        if let Some(new_mode) = crate::state::eisu_recovery::eisu_reset_on_ime_on(
            !current && self.platform_state.ime.effective_open(),
            self.platform_state.ime.input_mode(),
            mode_retained,
        ) {
            // 半角英数持続トグルON中は、通常のObservedEisu→AssumedRomaji書き戻しを
            // スキップしてトグルOFF処理そのものを呼ぶ（E節の理由は上の分岐と同じ）。
            if self.platform_state.gate.half_width_alnum.is_toggle_active() {
                self.kp_note_shadow_toggle(ShadowToggleRecord::new(
                    ShadowToggleStep::ImeOnDelegatedToToggleOff,
                ));
                self.kp_restore_kana_from_half_width(false, ExitOwnership::FromToggle);
            } else {
                self.apply_input_mode_correction(
                    new_mode,
                    crate::state::ime_event::InputModeApplyStrategy::UserImeOnEisuReset,
                    tick_ms,
                );
                self.kp_note_shadow_toggle(ShadowToggleRecord::new(
                    ShadowToggleStep::ImeOnEisuReset,
                ));
            }
        }

        // ON→OFF の場合、OS IME を明示的に OFF にする。
        // 【2026-09-17 訂正、ADR-179（旧178） round4/round8】旧コメントは「deactivation は
        // SetOpen(false) を生成しないため、このブロックが必要」としていたが誤り。
        // `Engine::transition_activation` は（当時）active→inactive 遷移でも自動で
        // `SetOpen(false)` を発行していた。ADR-213 P2b/P2c で観測・RefreshState 由来の遷移は
        // SetOpen を出さなくなり、この書き込みが shadow toggle の唯一の実書き込みになった。
        // このブロックが必要な本当の理由は、TSF モード (WezTerm 等) では物理キー
        // reinject だけでは OS IME が OFF にならない（IME 自身がこの物理キーに
        // 反応して状態を変えるとは限らない）ため、awase 自身が明示的に actuate する
        // 経路を用意する必要がある、という点にある。
        //
        // Imm32Unavailable (Chrome/Edge) では読み戻しができないため、latch が true の
        // うちに strategy chain を起動して、冪等な直接キー送信へつなぐ。
        //
        // IMM クロスプロセス対応アプリ (WezTerm 等の TSF mode) は SendMessageTimeoutW を
        // 含む sync `set_ime_open_cross_process` がフック内で `with_app` 再入を引き起こす
        // ため、async に spawn_local + OutputActiveGuard で dispatch する。
        // それ以外 (GjiDirect / MsImeDirect) は SendInput-only で非ブロッキングなので sync。
        //
        // ADR-213 決定1: ON/OFF とも明示 actuation（`current` と `effective_open()` は
        // 冒頭の no-op 判定で必ず食い違っている）。
        self.kp_shadow_actuate(
            self.platform_state.ime.effective_open(),
            event.press_id,
            tick_ms,
        );
        tracing::debug!(
            "Shadow IME toggle: {} → {} (vk=0x{:02X}, source={:?})",
            if current { "ON" } else { "OFF" },
            if self.platform_state.ime.effective_open() {
                "ON"
            } else {
                "OFF"
            },
            event.vk_code,
            kind,
        );
        true
    }

    /// shadow toggle の no-op 分岐（belief が既に押下の向き〈キーの意味 `key_target`〉と一致）の書き込み（ADR-208 決定2 D4・L3a、S-3）。
    ///
    /// `plan` と shadow 判断の循環は**固定点**で解く: `plan(shadow_toggled=false)` を先に評価し、Suppress なら書いて
    /// `true`（後段の本物の `plan(true)` が評価される）を返す。Allow（物理が IME に届く窓）なら書かない（INV-L1 の
    /// 「ちょうど一方」。BUG-113 の二重送信を作らない）。リピート（`press_id=None`）と TsfNative（BUG-124 の実機 A/B 〈L3'〉まで
    /// 段階制御、`shadow_noop_write_target`）は従来どおり書かない。同じ押下で Engine が出すキーは呼び出し前に除外済み
    /// （`engine_owns_open_key`）で、他の経路の予約とは `kp_shadow_actuate` の `claim_press_write` で重ならない。
    fn kp_shadow_noop_write(
        &mut self,
        event: &RawKeyEvent,
        key_target: bool,
        tick_ms: crate::state::TickMs,
    ) -> bool {
        let profile = self.platform.current_app_profile();
        let plan0 = crate::runtime::PhysicalKeyDisposition::plan(
            event,
            profile,
            false,
            crate::tsf::observer::tsf_obs().active_ime_kind(),
        );
        let effectively_tsf_native =
            profile.is_effectively_tsf_native(self.platform.focus.class_name());
        // 書く向きはキーの意味（belief ではない）。PanicReset ガード等で belief が動かず `current != key_target` の
        // まま no-op に入っても、逆向きを書かない（M-1）。
        let Some(open) = crate::state::explicit_press::shadow_noop_write_target(
            event.press_id.is_some(),
            effectively_tsf_native,
            plan0 == crate::runtime::PhysicalKeyDisposition::Suppress,
            key_target,
        ) else {
            return false;
        };
        self.kp_note_shadow_toggle(ShadowToggleRecord {
            vk_code: Some(event.vk_code.0),
            new_open: Some(open),
            ..ShadowToggleRecord::new(ShadowToggleStep::NoOpWriteInSuppressWindow)
        });
        self.kp_shadow_actuate(open, event.press_id, tick_ms);
        true
    }

    /// shadow toggle が belief を `open` に倒した直後の、OS IME への明示 actuation
    /// （ADR-213 決定1。ON→OFF・OFF→ON を1本にまとめる）。
    ///
    /// 物理キーは `shadow_toggled` で Suppress されるため、ここで書かないと実 IME は
    /// 開閉しない。`Decision` の effect を経由しないので C3（`strip_ime_set_open_if_settling`）
    /// には落とされない（settle 中でもユーザーのキーへの応答として書く）。
    ///
    /// - `applied` が直前の belief と食い違う（`Some(open)`。この関数は belief が `!open` から
    ///   `open` に倒れたとき、または no-op 分岐から呼ばれる〈L3a の `kp_shadow_noop_write`、belief==`open`〉）なら、view の `shadow_on` を未知（`None`）として渡す
    ///   （GjiDirect の already-matched 省略で、Suppress された物理キーの応答が消えるのを防ぐ。M1）。
    /// - 書き込みで `note_explicit_ime_action` を呼ぶ（idle-conv-check の抑制窓。M4）。
    /// - ImmCross が先頭の窓は async（`with_app` 再入回避）。ON は（撤去した）executor の ActivationSync と同じ
    ///   `Targeted`+`decide_dispatch_conv_after_open`（ROMAN 補完と宛先 hwnd 捕獲）。
    ///
    /// IMM クロスプロセス対応アプリ (WezTerm 等の TSF mode) は SendMessageTimeoutW を含む sync
    /// `set_ime_open_cross_process` がフック内で `with_app` 再入を引き起こすため async に
    /// `spawn_local` + OutputActiveGuard で dispatch する。それ以外 (GjiDirect / MsImeDirect) は
    /// SendInput-only で非ブロッキングなので sync。
    fn kp_shadow_actuate(
        &mut self,
        open: bool,
        press: Option<awase::types::PressId>,
        tick_ms: crate::state::TickMs,
    ) {
        use crate::state::ime_actuation_decision::DecisionSite;
        // ADR-208 D1: この押下で既に同じ向きを書いた（reinject・drain replay・Ctrl 救済の 50ms 保留の再処理で
        // 同じ `RawKeyEvent` が再び来た場合）なら書かない。order の発行直前に予約する（ImmCross の async は
        // 完了が後から届くため、完了時の記録では二重送信を防げない）。`press=None`（自動リピート）は従来どおり書く判断に回す。
        let claim = self.platform_state.ime.claim_press_write(
            press,
            open,
            crate::state::press_ledger::PressSource::Shadow,
        );
        if !claim.writes() {
            self.kp_note_shadow_toggle(ShadowToggleRecord {
                new_open: Some(open),
                claim: Some(claim.label()),
                ..ShadowToggleRecord::new(ShadowToggleStep::ClaimDeclined)
            });
            return;
        }
        self.platform_state.ime.note_explicit_ime_action(tick_ms);
        // P2c で ActivationSync（打鍵前に予約した TIMER_IME_REFRESH を kill していた経路）を撤去したため、この書き込みの
        // 直後に予約済みの refresh → drift correction が同じ向きを重ねうる（BUG-113 型。PR #408 Opus M-1 が strip 経路で
        // 同じ kill を足していた）。書き込みの前に打鍵前の refresh 予約を kill する。完了後の refresh は
        // `on_ime_apply_complete` が改めて予約する（書き込み後の観測で再評価）。
        self.platform.timer.kill(TIMER_IME_REFRESH);
        let caller = if open {
            DecisionSite::ShadowToggleOn
        } else {
            DecisionSite::ShadowToggleOff
        };
        // D1: 押下の書き込みは `applied` が向きと一致していても省略の根拠にしない（`explicit_press_applied_pair`）。
        // 以前は shadow 経路だけが無条件に降格していた（PR #408）。`press=None`（自動リピート）は従来の `applied` のまま。
        let applied = crate::state::ime_actuation_decision::explicit_press_applied_pair(
            self.platform_state
                .ime
                .model()
                .applied_state()
                .applied_open(),
            open,
            press.is_some(),
        );
        let mut view = self.platform.build_ime_control_view(applied);
        view.belief_input_mode = self.platform_state.ime.input_mode();
        let imm_first = crate::ime_controller::ImeController::imm_cross_is_first_applicable(&view);
        if imm_first {
            if !open {
                // async 完了前から ImeModel を OFF に確定させる（ADR-098 決定5/6-a:
                // 直前の `!effective_open()` 確認 + 直後の実 ImmCross apply を伴うため、
                // belief laundering ではなく正当な pre-actuation write）。
                self.platform_state.ime.record_confirmed(false, tick_ms.0);
            }
            // ADR-090 §2.A A-1（shadow）: 起案は spawn_local の**外**で行う
            // ——future の中では `with_app` 再入で `ImeStateHub` に届かない（ADR-090 §4.2）。
            let order = self
                .issue_actuation_order(
                    open,
                    if open {
                        "shadow_toggle_on"
                    } else {
                        "shadow_toggle_off"
                    },
                )
                .with_press(press);
            let focus_gen = self.platform.output.ime_mode_focus_gen.get();
            let conv_after_open: crate::ime::ConvAfterOpen =
                crate::state::ime_actuation_decision::decide_dispatch_conv_after_open(
                    (&view).into(),
                    open,
                )
                .into();
            let guard = crate::tsf::probe_bridge::OutputActiveGuard::begin();
            win32_async::spawn_local(async move {
                let reason = crate::state::ime_event::OpenApplyReason::ShadowToggle;
                // ON: 旧 ActivationSync と同じ Targeted（ROMAN 補完と宛先捕獲）。
                // OFF: 宛先の捕獲（ADR-086 INV-14）は未移行のため `Untargeted`（Phase C）。
                // `run_open_chain_async` の呼び出し箇所は1つに保つ（architecture_guard）。
                let (op, site) = if open {
                    let Some(target) = crate::ime::ActuationTarget::capture(focus_gen).await else {
                        tracing::debug!(
                            "[shadow-toggle] capture 失敗（フォーカス無し） → UnsafeToToggle"
                        );
                        crate::runtime::message_handlers::post_async_ime_apply_complete(
                            open,
                            awase::platform::ImeOpenOutcome::UnsafeToToggle,
                            None,
                            reason,
                        );
                        drop(guard);
                        return;
                    };
                    (
                        crate::runtime::open_chain::ImmCrossOp::Targeted {
                            target,
                            conv_after_open,
                            focus_gen,
                        },
                        DecisionSite::DispatchImeSetOpen,
                    )
                } else {
                    (
                        crate::runtime::open_chain::ImmCrossOp::Untargeted,
                        DecisionSite::RunOpenChainAsync,
                    )
                };
                // ADR-089 §2.3 Phase B: ImmCross を機構チェーンの**要素**として実行する。
                // ADR-163 Part D S-8対応: OFF の `site` は force-on bootstrap 経路と同値のため
                // `caller` で区別する。
                let outcome =
                    crate::runtime::open_chain::run_open_chain_async(order, op, site, Some(caller))
                        .await;
                // 書き込み後に await 中にフォーカスが変わっていたら、完了を `UnsafeToToggle`
                // （記録を動かさない）に落とす。generation の無い完了が新しい窓の applied を
                // `Confirmed` にしてしまうのを防ぐ（PR #408 Opus M-3）。取得できない（再入）ときは一致扱い。
                let outcome = if crate::with_app(|app| app.platform.output.ime_mode_focus_gen.get())
                    .is_some_and(|g| g != focus_gen)
                {
                    awase::platform::ImeOpenOutcome::UnsafeToToggle
                } else {
                    outcome
                };
                // `with_app` を握らず WM 経由で `on_ime_apply_complete` へ（再入で黙って消えない）。
                crate::runtime::message_handlers::post_async_ime_apply_complete(
                    open, outcome, None, reason,
                );
                drop(guard);
            });
        } else {
            let order = self
                .issue_actuation_order(
                    open,
                    if open {
                        "shadow_toggle_on_sync"
                    } else {
                        "shadow_toggle_off_sync"
                    },
                )
                .with_press(press);
            let (outcome, mut record) = crate::ime_controller::ImeController::apply(order, &view);
            // 同期の書き込みが何も送らなかったなら予約を解く（同じ押下の Engine 経路が書ける。async は解けない）。
            if crate::state::press_ledger::outcome_sent_nothing(outcome) {
                self.platform_state.ime.release_press_write(press, open);
            }
            // `site` は `Sync` のまま（replay の chain 再導出を保つ）、呼び出し元は `caller` で識別する。
            record.caller = Some(caller);
            self.platform_state
                .ime
                .journal
                .record(crate::journal::JournalEntry::ActuationDecision { record });
            self.on_ime_apply_complete(
                open,
                outcome,
                None,
                crate::state::ime_event::OpenApplyReason::ShadowToggle,
            );
        }
        self.kp_note_shadow_toggle(ShadowToggleRecord {
            new_open: Some(open),
            imm_first: Some(imm_first),
            ..ShadowToggleRecord::new(ShadowToggleStep::ExplicitApplyDispatched)
        });
    }

    /// Engine 判断後の後処理（IME 制御キー検出 + may_change_ime パススルー）
    fn kp_stage_post_decision(&mut self, decision: &awase::engine::Decision, event: &RawKeyEvent) {
        if let Some(new_ime_on) = decision.find_ime_set_open() {
            // IME-ON コンボ（既定: Ctrl+変換）は現在の IME 状態によらず SetOpen(true) を
            // 無条件で再発行する（`build_ime_set_open_decision` の「二重 enqueue 防止」
            // コメント参照）。このため handle_engine_set_open で belief を更新する前に
            // 「このイベント処理前は既に IME ON だったか」を控えておく必要がある
            // （2026-07-11 ユーザー要望: IME-ON コンボを IME ON 中に押したら、ひらがな +
            // ローマ字入力 + CapsLock OFF へリセットする。既に OFF→ON の場合は従来通り
            // 単純に ON にするだけで良い）。
            let was_open_before = self.platform_state.ime.effective_open();
            // 診断ログ用スナップショット (2026-08-05): handle_engine_set_open 呼び出し前の
            // last_intent を控えておく。この呼び出しが last_intent を書き換えるため、後で「遷移直前は
            // 本当に明示意図があったか」を確認するには呼び出し前に読む必要がある。
            let last_intent_before = self.platform_state.ime.explicit_intent();
            self.platform.timer.kill(TIMER_IME_REFRESH);
            let tick_ms = crate::state::TickMs(hook::current_tick_ms());
            // generation の払い出し・belief の更新（chord フィルタ）・IntentStore への明示意図の記録
            // （`applied` のときだけ）はハブの 1 関数（ADR-241 決定2）。Engine が発行する SetOpen は
            // 明示操作だけ（ADR-213 P2b/P2c）なので記録してよい（理由は `on_engine_set_open_request` の doc）。
            let applied = self.platform_state.ime.on_engine_set_open_request(
                new_ime_on,
                event.modifier_snapshot.ctrl,
                tick_ms,
            );
            // 2026-08-05: 実機再発報告（IME OFF 後 FocusChange 無しで Engine が勝手に
            // ON へ戻る）の切り分けのため debug → info に格上げし、遷移直前の
            // last_intent 内訳を追加した。この分岐は Engine の active/inactive が実際に
            // 遷移した時だけ通るため、毎 tick 出るログではない（低頻度）。
            tracing::info!(
                "IME control: preconditions.ime_on = {new_ime_on} (SetOpenRequest), \
                 was_open_before={was_open_before} last_intent_before={last_intent_before:?} \
                 poll suspended{}",
                if applied {
                    ""
                } else {
                    " [chord barrier active → skipped]"
                }
            );

            // IME-ON コンボを IME ON 中に押したときの「ひらがな＋ローマ字＋CapsLock OFF」へのリセット
            // （2026-07-11 ユーザー要望、BUG-50。旧: 既定の `Ctrl+変換` の一致だけで `kp_reset_to_hiragana_romaji_capsoff`）は、
            // ADR-294 で回復キー全体（`keys.engine_on`・`keys.ime_on` の修飾付きコンボ、カスタマイズした組を含む）の
            // `kp_recovery_key_after_decision` → `recovery_mode_write` へ移した（入力中は書かない）。

            // SetOpen(true) 後 input_mode=ObservedEisu が残ると engine が NotRomajiInput で
            // inactive になり、VK_KANJI 送信後も 1500ms 間 NICOLA が処理されない。
            // VK_KANJI 送信により GJI はひらがなへ遷移するため ObservedEisu は stale。
            // AssumedRomaji にリセットして engine を即座に活性化する。
            // (1500ms 後の idle-conv-check で GJI 実状態を再確認・訂正する)
            // 判定は shadow toggle 経路 (UserImeOnEisuReset) と共通の純関数に集約。
            // ただし GJI は閉→開で変換モードを保持する（BUG-159、shadow toggle 経路と同じ規則）。追跡中の変換モードが
            // 英数と既知なら、ひらがなに直さず保持した英数のままにする（ADR-206 決定5: 無変換/変換の単独タップも
            // この経路で開くようになり、`false` 固定だと awase だけ AssumedRomaji に戻ってリテラルの `ka` が出る）。
            let mode_retained = crate::state::eisu_recovery::gji_retains_tracked_eisu(
                crate::state::ime_kind::ImeKindId::from(
                    crate::tsf::observer::tsf_obs().active_ime_kind(),
                ),
                self.platform_state.ime.model().key_track().conv,
            );
            if let Some(new_mode) = crate::state::eisu_recovery::eisu_reset_on_ime_on(
                applied && new_ime_on,
                self.platform_state.ime.input_mode(),
                mode_retained,
            ) {
                // 半角英数持続トグルON中は、通常のObservedEisu→AssumedRomaji書き戻しを
                // スキップしてトグルOFF処理そのものを呼ぶ（E節、shadow_ime_toggle側の
                // 2箇所と同じ理由）。
                if self.platform_state.gate.half_width_alnum.is_toggle_active() {
                    tracing::info!(
                        "[post-decision] SetOpen(true)（半角英数トグルON中）→ トグルOFF処理へ委譲"
                    );
                    self.kp_restore_kana_from_half_width(false, ExitOwnership::FromToggle);
                } else {
                    // これは外部観測ではなく、awase 自身が直前に発行した SetOpen(true) の
                    // 帰結を先読みする能動的な訂正のため InputModeApplied で表現する
                    // (InputModeObserved を使うと「ImmGetOpenStatus で観測した」という
                    // 存在しない API 呼び出しを偽装することになる)。
                    self.apply_input_mode_correction(
                        new_mode,
                        crate::state::ime_event::InputModeApplyStrategy::PostSetOpenEisuReset,
                        tick_ms,
                    );
                    tracing::info!(
                        "[post-decision] SetOpen(true) + ObservedEisu → AssumedRomaji にリセット \
                         (engine 即活性化)"
                    );
                }
            }
        }

        if !decision.is_consumed()
            && event.ime_relevance.may_change_ime
            && matches!(event.event_type, KeyEventType::KeyDown)
        {
            self.schedule_ime_refresh(20);
            tracing::debug!("may_change_ime key passed through → IME refresh scheduled (20ms)");
            self.kp_arm_external_change_watch(event);
        }

        self.kp_stage_mode_key_follow(decision, event);
        self.kp_stage_key_effect_track(decision, event);

        self.kp_stage_shift_conv_guard(event);
    }

    /// Engine の回復キーの種類を核の回復の種類へ写す（ADR-294）。
    const fn recovery_trigger_of(
        key: awase::engine::RecoveryKey,
    ) -> crate::state::recovery_key::RecoveryTrigger {
        use crate::state::recovery_key::RecoveryTrigger;
        match key {
            awase::engine::RecoveryKey::EngineOn => RecoveryTrigger::EngineOnKey,
            awase::engine::RecoveryKey::ImeOnCombo => RecoveryTrigger::ImeOnCombo,
            awase::engine::RecoveryKey::ImeOffCombo => RecoveryTrigger::ImeOffCombo,
        }
    }

    /// ADR-294: 回復キーの計画を立て、入力中かもしれないなら Engine の `SetOpen` を取り除く（IME へ書かない）。
    /// 閉じる方向の回復キー（決定9）は入力中でも書く（計画の `ime_write` が常に真）。
    fn kp_recovery_key_gate(
        &mut self,
        trigger: crate::state::recovery_key::RecoveryTrigger,
        consecutive: bool,
        decision: &mut awase::engine::Decision,
    ) -> (
        crate::state::recovery_key::RecoveryTrigger,
        crate::state::recovery_key::RecoveryPlan,
    ) {
        let (plan, evidence) = self.recovery_plan(trigger, consecutive);
        if !plan.ime_write && decision.remove_ime_set_open() {
            tracing::info!(
                "[recovery-key] trigger={} 入力中かもしれない → IME へ書かない (SetOpen を取り除いた) evidence={evidence:?}",
                trigger.label()
            );
        }
        if plan.ime_write {
            // 決定2(U1)・決定9: この押下の開（閉じる方向は閉）は TsfNative でも already-matched を省略しない。
            self.platform_state
                .ime
                .mark_recovery_press(decision.find_ime_set_open_press(), trigger.opens_ime());
            if !trigger.opens_ime() && evidence.may_be_composing() {
                tracing::info!(
                    "[recovery-key] trigger={} 入力中かもしれないが閉じる方向は 1 回で IME へ書く (決定9、未確定の文字の扱いは IME に任せる) evidence={evidence:?}",
                    trigger.label()
                );
            } else if consecutive && evidence.may_be_composing() {
                tracing::info!(
                    "[recovery-key] trigger={} 続けて 2 回目 → 入力中とみなされていても IME へ書く (決定6) evidence={evidence:?}",
                    trigger.label()
                );
            } else if evidence.may_be_composing() {
                // 開く方向・1 回目・入力中: 既定（2 回目で書く）ならここへ来ない。来るのは recovery_while_composing = first_press のときだけ。
                tracing::info!(
                    "[recovery-key] trigger={} 入力中かもしれないが 1 回目で IME へ書く (recovery_while_composing={:?}) evidence={evidence:?}",
                    trigger.label(),
                    self.recovery_while_composing
                );
            }
        }
        (trigger, plan)
    }

    /// ADR-294: 回復キーの決定の後処理（`kp_stage_post_decision` の後。Engine の SetOpen 由来の belief の更新より後に、
    /// 内側の回復で旧・Z の両方を開・かなへ揃える）。入力中でなければひらがなへの書き込みも行う。
    ///
    /// 閉じる方向（決定9、Ctrl+無変換）: 旧・Z の両方を明示操作として閉にし（段階を消す）、持ち越し状態を解く。`user_enabled` は
    /// 変えず、ひらがなへの書き込みもしない（閉は Engine の `SetOpen{false}` が押下 ID 付きで書く）。
    fn kp_recovery_key_after_decision(
        &mut self,
        trigger: crate::state::recovery_key::RecoveryTrigger,
        plan: crate::state::recovery_key::RecoveryPlan,
        was_open_before: bool,
    ) {
        if !trigger.opens_ime() {
            self.recovery_inner(
                trigger,
                false,
                Some(crate::state::recovery_key::RecoveryBeliefWrite {
                    open: false,
                    overwrite_mode: false,
                    ime_write: plan.ime_write,
                }),
            );
            return;
        }
        let overwrite_mode = self.recovery_overwrites_mode(was_open_before);
        self.recovery_inner(
            trigger,
            true,
            Some(crate::state::recovery_key::RecoveryBeliefWrite {
                open: true,
                overwrite_mode,
                ime_write: plan.ime_write,
            }),
        );
        if plan.ime_write {
            self.recovery_mode_write(was_open_before);
        }
    }

    /// IME-ON コンボ（既定: Ctrl+変換）を IME 既に ON の状態で押した場合のリセット動作。
    ///
    /// ユーザー要望 (2026-07-11):「Ctrl+変換 で IME-OFF のときは IME-ON だけど、
    /// IME-ON のときは ひらがな・ローマ字・Caps OFF にしてほしい」。IME-OFF→ON は
    /// 既存の `SetOpen(true)` のみで達成されるため変更不要。ここでは「既に ON だった」
    /// 場合にだけ追加で: ひらがな＋ローマ字入力へ conv を寄せ（全角/半角・記号入力等の
    /// 無関係なビットは保持しつつ NATIVE|FULLSHAPE|ROMAN を立てて KATAKANA を落とす）、
    /// 実 OS の Caps Lock を OFF にする。トレイメニューの「状態をリセット」
    /// (`TrayCommand::ResetState`、`tray.rs`) と同じ変換モードのマスクを使う。
    /// `focus_gen`（`Output::ime_mode_focus_gen`）は呼び出し元が起案時点で読んで渡す
    /// （ADR-086 §7-3: `ime.rs` は Runtime/Output の内部状態に依存しないため）。
    ///
    /// `caps_lock_off` が偽なら Caps Lock には触れない（`config.general.caps_lock_reset`。好みで切れる）。
    pub(super) fn kp_reset_to_hiragana_romaji_capsoff(
        focus_gen: crate::state::focus_gen::FocusGen,
        caps_lock_off: bool,
    ) {
        // Caps Lock はトグル表示灯の読み取り (GetKeyState) + 条件付き SendInput のみで、
        // クロスプロセス IMM 呼び出しを含まないためフックスレッドから直接呼んで安全
        // （`is_physical_key_down`/`GetAsyncKeyState` 等、他の同期呼び出しと同水準）。
        // SAFETY: is_caps_lock_on / toggle_caps_lock は Win32 API を呼ぶのみ。
        // メインスレッド（フックスレッド）から呼んでいる。
        if !caps_lock_off {
            tracing::info!(
                "[ime-on-combo] caps_lock_reset が回復キーを含まない → Caps Lock には触れない"
            );
        } else if unsafe { crate::ime::is_caps_lock_on() } {
            unsafe { crate::ime::toggle_caps_lock() };
            tracing::info!("[ime-on-combo] IME 既に ON → Caps Lock を OFF に");
        }
        tracing::info!(
            "[ime-on-combo] IME 既に ON → ひらがな＋ローマ字入力へリセット \
             (NATIVE|FULLSHAPE|ROMAN を立て KATAKANA を落とす)"
        );
        // IMC read/write はクロスプロセスメッセージを含むため、フックスレッドから直接
        // 呼ばず shift-conv-guard と同じパターンで spawn_local する。現在の conv を
        // 読んでから mask するのは、記号入力等の無関係なビットを保持するため
        // （target を丸ごと置換するので、事前に現在値を読んでマスク計算してから渡す）。
        //
        // ADR-086 INV-14: capture はブロック先頭・他の await より前に置く
        // （opus レビュー指摘 2026-08-08、executor.rs/cold_warmup.rs で capture を
        // 後置していたバグの教訓）。read（get_ime_conv_for_target）と write
        // （set_ime_conv_for_target）の両方に同じ検証済み target を使い回すことで、
        // 「別窓の conv を読んで自窓に書く」不整合を避ける。
        //
        // スコープ注意: この経路は conv_mutation_allowed ゲートも
        // actuate_conv_mode の unconfirm() も通っていない（既存のまま）。
        // INV-14（ターゲット同一性）は満たすが INV-1（単一窓口経由）は
        // 未達のまま — ConvModeTarget に read-modify-write 用の variant が無く、
        // actuate_conv_mode 経由にすると conv_mutation_allowed 却下が新たに
        // 効いて挙動が変わってしまうため、今回は見送る。
        win32_async::spawn_local(async move {
            let Some(target) = crate::ime::ActuationTarget::capture(focus_gen).await else {
                tracing::debug!("[ime-on-combo] capture 失敗（フォーカス無し） → リセット中止");
                return;
            };
            let current = crate::ime::get_ime_conv_for_target(target, 50).await;
            let set_mask = crate::imm::IME_CMODE_NATIVE
                | crate::imm::IME_CMODE_FULLSHAPE
                | crate::imm::IME_CMODE_ROMAN;
            let clear_mask = crate::imm::IME_CMODE_KATAKANA;
            let mask_target = current.map_or(set_mask, |c| (c | set_mask) & !clear_mask);
            let outcome = crate::ime::set_ime_conv_for_target(target, Some(mask_target), || {
                crate::with_app(|runtime| runtime.platform.output.ime_mode_focus_gen.get())
                    .unwrap_or_else(|| focus_gen.next())
            })
            .await;
            if !matches!(outcome, crate::ime::ActuationOutcome::Written) {
                tracing::warn!(
                    "[ime-on-combo] ひらがな＋ローマ字リセットの conv write に失敗: {outcome:?}"
                );
            }
        });
    }

    /// ADR-205（BUG-172）: 外部プロセスが注入した IME キー（awase 自身の注入は含まない）は、BUG-14 によりユーザー意図に
    /// 昇格させない。読めない窓では実状態の追随が観測に委ねられるが、この直後の refresh は打鍵中扱いで届かないため、
    /// 短い監視窓を開いて prefetch 済みの読みの変化を拾う。
    fn kp_arm_external_change_watch(&mut self, event: &RawKeyEvent) {
        if event.injected && self.external_change_watch_applies() {
            self.platform_state
                .ime
                .arm_external_change_watch(hook::current_tick_ms());
        }
    }

    /// ADR-187 follow（ADR-191で全IMEモードキーへ一般化）: Engine OFF のとき、モードキーは FSM を通らず `PassThrough` 判定でそのまま OS へ渡る。
    /// FSM 経由の送出（`executor::dispatch_effect` の `SendKeys`）と同じく、通過マークを立てて 20ms 後に
    /// IME を読み直す（古い明示意図は観測の直後に捨てる、`ir_stage_observe`）。awase が既に IME キーとして
    /// 扱う（`shadow_action` を持つ、opt-in の Toggle 等）キーは従来の経路に任せる。
    /// `kp_stage_post_decision` の cognitive_complexity 上限のため別関数にしている。
    fn kp_stage_mode_key_follow(
        &mut self,
        decision: &awase::engine::Decision,
        event: &RawKeyEvent,
    ) {
        if decision.is_consumed()
            || !matches!(event.event_type, KeyEventType::KeyDown)
            || event.injected
            || !crate::state::mode_key_pass::mode_key_follow_admits_repeat(
                event.was_down,
                event.vk_code.0,
            )
            || !crate::vk::is_followed_mode_key(event.vk_code)
            || event.ime_relevance.shadow_action.is_some()
            || event.ime_relevance.sync_direction.is_some()
        {
            return;
        }
        // ADR-188: Shift 付きを含め、GJI × Imm32Unavailable では直接観測の窓を開く（基準値なしで窓内の読みを
        // belief と照合する）。変換中（候補窓が出ている間）は開かない（読み取りを増やさない、M2）。
        let watch_kind = self
            .direct_mode_key_watch_kind()
            .filter(|_| !crate::tsf::observer::ime_composition_active_now());
        if let Some(kind) = watch_kind {
            let now_ms = hook::current_tick_ms();
            let hold = self.kp_direct_watch_hold_admission(kind, event, now_ms);
            self.platform_state
                .ime
                .arm_direct_external_change_watch(now_ms, hold);
            self.schedule_ime_refresh(20);
        }
        // Shift 押下中（Shift+無変換/変換 = ATOK ではかな⇔半角英数で開閉を変えない、ADR-186 残る問題2）は
        // 通過マークを立てない（`mode_key_follow_admits_modifiers`、レビュー round3 N8）。立てると観測の直後に
        // 明示意図を捨て、desired を観測へ書き換える。Ctrl/Alt/Win は見ない——Ctrl+無変換→Ctrl+変換
        // （Ctrl 保持のまま、spike `--resync` のリセット操作）を追随の対象外にしてはならない。
        if !crate::state::mode_key_pass::mode_key_follow_admits_modifiers(
            event.modifier_snapshot.shift,
        ) {
            return;
        }
        let now = hook::current_tick_ms();
        let readable = self.can_use_imm32_cross_process();
        self.platform_state
            .ime
            .arm_mode_key_pass_mark(now, readable);
        self.schedule_ime_refresh(20);
        tracing::info!(
            "[mode-key-follow] mode key PassThrough(vk=0x{:02X}): IME refresh scheduled (20ms)",
            event.vk_code.0
        );
    }

    /// ADR-256（所有者決定「役割のないキーに限定」）: 直接観測の窓を開くこの打鍵で、直前の awase の書き込みを窓へ引き継いで
    /// よいか。このキーが GJI の表に行を持たない（GJI × 無修飾 × F13〜F24）と確かめられたときだけ `Admitted`。判定は純関数
    /// `awase_write_hold_admission`、ここはキーマップの取得（予測と同じ `KeymapCache::get_gji`）だけ。
    fn kp_direct_watch_hold_admission(
        &mut self,
        kind: crate::state::ime_kind::ImeKindId,
        event: &RawKeyEvent,
        now_ms: u64,
    ) -> crate::state::external_change_watch::HoldAdmission {
        let m = event.modifier_snapshot;
        let fkey = match kind {
            crate::state::ime_kind::ImeKindId::Gji => self
                .key_effect_keymap
                .get_gji(now_ms)
                .map(|k| k.gji_fkey_function(event.vk_code.0)),
            crate::state::ime_kind::ImeKindId::MsIme => None,
        };
        crate::state::external_change_watch::awase_write_hold_admission(
            kind,
            fkey,
            m.shift || m.ctrl || m.alt || m.win,
        )
    }

    /// 物理キーの押下ごとに、打鍵時点の予測と隠れ状態の追跡（`kp_predict_key_effect`）を呼ぶ。
    /// 修飾キー付きの打鍵は予測・追跡しない（`modifiers_suppress_prediction`。ただし GJI/Mozc 系の 0xF0〜0xF4 の Ctrl・Shift・Alt 付きと MS-IME 本体の 0xF2 の Ctrl 付きは ADR-281 で素のキーとして扱う）。キーマップは
    /// `KeymapCache`が版の変化時だけ読む（打鍵ごとにconfig1.dbを読まない）。
    /// - 表が持つキー（モードキー、Space/Esc/Enter/BS等）: エンジンが消費せずIMEへ通したときだけ。
    ///   ADR-189の固定セット（`shadow_action`）と同期キー（`sync_direction`）は従来の経路に任せる。
    /// - 表に無いキー（文字キー）: エンジンが消費しても（ローマ字をIMEへ再注入して入力中にするため）
    ///   変換中の段階を戻す追跡だけを更新する。修飾キー単体は対象外。
    fn kp_stage_key_effect_track(
        &mut self,
        decision: &awase::engine::Decision,
        event: &RawKeyEvent,
    ) {
        let m = event.modifier_snapshot;
        let facts = crate::state::key_effect_predictor::KeyTrackFacts {
            vk: event.vk_code.0,
            is_physical_key_down: matches!(event.event_type, KeyEventType::KeyDown)
                && !event.injected,
            is_modifier_key: crate::vk::classify_modifier(event.vk_code).is_some(),
            ctrl: m.ctrl,
            alt: m.alt,
            shift: m.shift,
            win: m.win,
            was_down: event.was_down,
            consumed: decision.is_consumed(),
            has_shadow_action: event.ime_relevance.shadow_action.is_some(),
            has_sync_direction: event.ime_relevance.sync_direction.is_some(),
            // ADR-281: 修飾付きのモードキーを素のキーと同じに扱う IME・キー（`kp_predict_key_effect` が表を選ぶ条件と同じ見方）。
            mode_key_modifiers: {
                let obs = crate::tsf::observer::tsf_obs();
                obs.active_ime_kind()
                    .mode_key_modifiers(obs.ms_ime_native_identified())
            },
        };
        // BUG-222: 打鍵列からの英数判定で入ったトグル中の素の F2 は、トグルを出る契機にする（予測より先）。
        self.kp_exit_lang_detect_toggle_on_hiragana(event);
        let Some(passive_rule_eligible) =
            crate::state::key_effect_predictor::plan_key_effect_track(&facts)
        else {
            return;
        };
        // ADR-188 案2: FSM がこの打鍵の前に送り直す親指（保留中の単独タップ）の効果を予測に重ねる。
        let resent = crate::state::key_effect_predictor::fsm_resent_mode_keys(decision);
        // ADR-294 決定3: 物理のひらがなキー（自動リピートを除く。修飾の扱いは予測と同じ〈ADR-281〉）は回復キー。
        let hiragana_recovery = event.vk_code == crate::vk::VK_DBE_HIRAGANA && !event.was_down;
        self.kp_predict_key_effect(
            event.vk_code,
            passive_rule_eligible,
            &resent,
            hiragana_recovery,
        );
    }

    /// BUG-222（所有者決定 2026-10-26）: ADR-263 `ime_on_eisu` が入れた半角英数トグル中に、素のひらがなキー（F2）が
    /// 物理で押されたら、トグルを OS 書き込みなしで手放し、belief の `ObservedEisu` を `AssumedRomaji` に戻して Engine を
    /// 活性にする。キーは IME にそのまま届く（Mozc のクライアントは F2 を特殊キーとして処理する）。
    ///
    /// 判断は `HalfWidthAlnumState::plan_exit_on_hiragana_key`（純粋）。左Shift単独タップの手動のトグルは変えない
    /// （`024ca336`→`6b1e91b8` の取り下げの影響を自動の入りに閉じ込める）。実 IME が応答しなかったときは Engine だけ ON に
    /// なりうるので、手放した時点の `conv_raw` をログに残す（後の `[idle-conv-check]`・`[mozc-shm]` と突き合わせる）。
    fn kp_exit_lang_detect_toggle_on_hiragana(&mut self, event: &RawKeyEvent) {
        use crate::state::half_width_alnum::HiraganaKeyFacts;
        if !self
            .platform_state
            .gate
            .half_width_alnum
            .is_entered_by_lang_detect()
        {
            return;
        }
        let m = event.modifier_snapshot;
        let facts = HiraganaKeyFacts {
            vk: event.vk_code.0,
            is_fresh_physical_key_down: matches!(event.event_type, KeyEventType::KeyDown)
                && !event.injected
                && !event.was_down,
            modifier_held: m.ctrl || m.alt || m.shift || m.win,
            ime_is_gji_family: crate::tsf::observer::tsf_obs().active_ime_kind()
                == crate::tsf::observer::ActiveImeKind::GoogleJapaneseInput,
            window_is_tsf_native: self
                .platform
                .current_app_profile()
                .is_effectively_tsf_native(self.platform.focus.class_name()),
        };
        if !self
            .platform_state
            .gate
            .half_width_alnum
            .plan_exit_on_hiragana_key(&facts)
        {
            return;
        }
        if !self
            .platform_state
            .gate
            .half_width_alnum
            .abandon_on_observed_follow()
        {
            return;
        }
        // トグル開始が与えた確認ゲートの期限延長と、走行中の古い hold の再設定を解除する（直接観測の手放しと同じ形）。
        self.platform
            .output
            .confirm_gate_deadline_override_ms
            .set(0);
        self.platform.output.bump_shift_conv_guard_gen();
        tracing::info!(
            "[lang-detect-exit] 打鍵列から入った半角英数トグル中に F2 → トグルを手放す (OS 書き込みなし、BUG-222)。\
             実 IME が hiragana になったかは後続の [idle-conv-check] conv と [mozc-shm] で確認する"
        );
        let tick_ms = crate::state::TickMs(hook::current_tick_ms());
        if let Some(new_mode) = crate::state::eisu_recovery::eisu_reset_on_turn_on_while_open(
            true,
            self.platform_state.ime.input_mode(),
        ) {
            self.apply_input_mode_correction(
                new_mode,
                crate::state::ime_event::InputModeApplyStrategy::UserTurnOnEisuReset,
                tick_ms,
            );
        }
        self.kp_note_shadow_toggle(ShadowToggleRecord {
            vk_code: Some(event.vk_code.0),
            ..ShadowToggleRecord::new(ShadowToggleStep::TurnOnEisuReset)
        });
        self.notify_engine_refresh();
    }

    /// ADR-203 (ii): 確かな ON 系イベント（物理キー予測 ON・shadow toggle ON。`sync_direction` の on キーは
    /// shadow toggle の2分岐に含まれ、独立した呼び出しは無い）で `GjiFsm` を開き直す（`GjiEvent::Reopen`）。awase は IME へ書かないので Unwarranted 経路では
    /// `GjiFsmSync` の receipt が届かず、GjiFsm が OffCold/OnWarm に取り残されて毎打鍵 per-VK confirm →
    /// StaleConfirm → ESC で未確定文字が消える（BUG-170、`c8bc1adc` 以降）。
    ///
    /// 発火は「GjiFsm 戦略のとき（`f2_warmup_owned`、種別推測ではなく戦略の実体。INV-42）」かつ
    /// 候補窓が不可視のときだけ（`reopen_obligation`）。`GjiFsm` 側も `OnCold`/`OnComposing` では何もしない。
    pub(super) fn kp_reopen_gji_fsm(
        &mut self,
        source: crate::state::gji_direct_mechanism::ReopenSource,
    ) {
        if !self.platform.output.f2_warmup_owned() {
            return;
        }
        let Some(sync) = crate::state::gji_direct_mechanism::reopen_obligation(
            crate::tsf::observer::gji_candidate_visible_now(),
            source,
        ) else {
            return;
        };
        crate::state::gji_direct_mechanism::GjiSyncSink::sync_gji(&mut self.platform, sync);
        for entry in self.platform.drain_journal_entries() {
            self.platform_state.ime.journal.absorb(entry);
        }
    }

    /// ADR-260 決定1: 開状態の英数トグルの入力モードを予測しない窓（窓内の IME の読みが効いている窓）か。次の**すべて**:
    /// GJI の直接観測の窓が働く（`Imm32Unavailable`）、現在のスコープでフォーカスを得てから `conversion_mode` の読みが成功済み、
    /// 学習済みの IMM 能力が `Unavailable` でない（一太郎のように読み自体ができない窓を除く）。窓別の規則（ADR-209）の設定とは独立。
    fn kp_observable_toggle_guard(&self) -> bool {
        self.direct_mode_key_watch_kind() == Some(crate::state::ime_kind::ImeKindId::Gji)
            && self.platform_state.ime.conv_read_ok_now()
            && self.platform.focus.imm_capability(
                self.platform.focus.process_name(),
                self.platform.focus.class_name(),
            ) != Some(crate::focus::classifier::ImmCapability::Unavailable)
    }

    /// ADR-191 決定3・4: 通したキーの効果を、学習した表（`key_effect_predictor`）から**打鍵の時点で**予測して
    /// beliefへ反映する（awaseはIMEへ書かない）。観測を待たないので、読めないアプリ（TsfNative等）でも
    /// Engineが即追随する。後続の観測（`MODE_KEY_PASS_*`の読み直し）がsettle後に照合し、食い違えば観測が勝つ
    /// （`ImeModel`のfence、`[key-effect-miss]`）。GJI/Microsoft IME本体（CLSID で同定できたもの）以外（ATOK等・未検出・IMM32 HKLのみ）・表に無い・非決定のセルは予測しない。
    ///
    /// 変換モード5種・変換中の段階は`ImeModel::key_track`（隠れ状態）で追跡する。モードキーだけでなく、
    /// Space/Esc/Enter/BS・文字キーも通して追跡状態を更新する（変換中の出入りが打鍵履歴で決まるため）。
    /// ADR-189の固定セット（半角/全角）は`shadow_action`を持つ間この関数に来ない（呼び出し側が除外）。
    ///
    /// `resent`（ADR-188 案2）: FSM がこの打鍵の前に IME へ送り直すモードキー（`fsm_resent_mode_keys`）。予測はその効果を
    /// 重ねた状態から引く（`predict_after_resent`）。重ねないと、送り直した無変換の効果が抜けた予測が付き、窓内の
    /// 正しい読みを予測優先のガード（`follow_direct_read_in_scope`、c353bcbb）が捨てる。
    ///
    /// `hiragana_recovery`（ADR-294 決定3）: 物理のひらがなキーの押下。予測が無ければ開・ひらがなとみなし
    /// （`kp_recover_hiragana_without_table`）、表が開・かなを示せば表のまま内側の回復を行い、それ以外は表に従う。
    fn kp_predict_key_effect(
        &mut self,
        vk: awase::types::VkCode,
        passive_rule_eligible: bool,
        resent: &[u16],
        hiragana_recovery: bool,
    ) {
        use crate::state::key_effect_predictor::PredictInput;
        use crate::state::recovery_key::HiraganaKeyRecovery;
        use crate::tsf::observer::{tsf_obs, ActiveImeKind};
        let obs = tsf_obs();
        let now_ms = hook::current_tick_ms();
        // ADR-260: キーマップの借用（下）より前に計算する。
        let observable_toggle_guard = self.kp_observable_toggle_guard();
        // GJI: config1.db のキーマップ。Microsoft IME本体: **TIP の CLSID が Microsoft IME 本体と一致したときだけ**
        // （`ms_ime_native_identified`）レジストリのキー割り当て。`active_ime_kind() == MicrosoftIme` は「GJI 以外」の
        // 意味で ATOK・Japanist・未知の TIP・IMM32 HKL も含み、`ime_kind_detected()` も「CLSID 判定が一度でも走った」
        // でしかないので、どちらも本体の表を当てる根拠にならない（レビュー round2 NB1）。
        let keymap = match obs.active_ime_kind() {
            ActiveImeKind::GoogleJapaneseInput => self.key_effect_keymap.get_gji(now_ms),
            ActiveImeKind::MicrosoftIme if obs.ms_ime_native_identified() => {
                self.key_effect_keymap_native.get_native(now_ms)
            }
            ActiveImeKind::MicrosoftIme => None,
        };
        // 表が無い（IME が同定できない・キーマップが読めない）ときは予測しない。ADR-294 決定3: ひらがなキーだけは
        // 下で「開・ひらがな」とみなす。
        if keymap.is_none() && !hiragana_recovery {
            return;
        }
        let ime = &self.platform_state.ime;
        let open_before = ime.effective_open();
        let composing = crate::tsf::observer::ime_composition_active_now();
        let (prediction, z_event) = match keymap {
            None => (None, None),
            Some(keymap) => {
                // ADR-195段階4: 学習済み表（T3の永続化データ）が検証を通れば同梱表の代わりに使う。
                // `KeyEffectPredicted`（belief更新）に使う。actuationの許可リストを広げる判定には使わない
                // （半角/全角のToggleを外す縮小方向だけ`enrich_key_role`が役割判定の中で参照する、ADR-195追記・ADR-199決定6-2）。
                let override_table = if self.use_learned_keymap_table {
                    self.key_effect_runtime_table.get_for_keymap(now_ms, keymap)
                } else {
                    None
                };
                // ADR-209: 窓の種類の判定だけをここで行い、規則そのものは純関数（`predict_with_override`）にある。
                let unreadable = self.predict_henkan_open_in_unreadable_windows && {
                    let profile = self.platform.current_app_profile();
                    !profile.can_use_imm32_cross_process()
                        && profile != crate::focus::class_names::AppImeProfile::InputRelay
                };
                let input = PredictInput {
                    open: open_before,
                    mode: ime.input_mode(),
                    conv_raw: self.platform_state.ime.belief.prev_conversion_mode(),
                    composing,
                    // 持続半角英数トグル中は、awase が書いた conv=0 を知らない古い追跡を使わない（ADR-244 M-2、BUG-192）。
                    track: ime.model().key_track().without_conv_while_half_width_alnum(
                        self.platform_state.gate.half_width_alnum.is_toggle_active(),
                    ),
                    unreadable,
                    passive_rule_eligible,
                    observable_toggle_guard,
                };
                // ADR-282 V1: 候補 Z の shadow 自身の予測(観測のみ)。入力は Z の読み出しと Z のスコープの追跡で、それ以外は旧と同じ。
                let z_view = ime.scope_shadow_view();
                let z_input = PredictInput {
                    open: z_view.open,
                    mode: z_view.input_mode,
                    track: z_view.track.without_conv_while_half_width_alnum(
                        self.platform_state.gate.half_width_alnum.is_toggle_active(),
                    ),
                    ..input
                };
                let z_event = keymap
                    .predict_after_resent(resent, vk.0, &z_input, override_table)
                    .map(|p| {
                        crate::state::scope_belief::scope_event_of_prediction(
                            crate::state::scope_belief::is_table_key(vk.0),
                            &p,
                            &z_view,
                            now_ms,
                        )
                    });
                (
                    keymap.predict_after_resent(resent, vk.0, &input, override_table),
                    z_event,
                )
            }
        };
        // ADR-294 決定3（所有者の決定）: ひらがなキーは、表に行が無い（分からない）なら開・ひらがなとみなす。表の行と同じ形で
        // 旧・Z へ写し、下の共通の後処理（GjiFsm の開き直し・key_effect_open_hold の武装・Engine の再評価）を通す。
        // 表が開・かな以外（トグル等）を示すなら表に従う。
        let hiragana = hiragana_recovery.then(|| {
            crate::state::recovery_key::hiragana_key_recovery(
                prediction.as_ref().map(|p| &p.effect),
                open_before,
            )
        });
        let (prediction, z_event) = if hiragana == Some(HiraganaKeyRecovery::AssumeOpenKana) {
            let (p, z) = self
                .platform_state
                .ime
                .assumed_hiragana_prediction_events(crate::state::TickMs(now_ms));
            tracing::info!(
                "[key-effect-predict] vk=0xF2: 予測表に行が無い → 開・ひらがなとみなす (ADR-294)"
            );
            (Some(p), Some(z))
        } else {
            (prediction, z_event)
        };
        let Some(prediction) = prediction else {
            self.platform_state
                .ime
                .scope_shadow_key(z_event, crate::state::TickMs(now_ms));
            tracing::debug!(
                "[key-effect-predict] vk=0x{:02X} open={} composing={} resent={:02X?}: no prediction",
                vk.0,
                open_before,
                composing,
                resent
            );
            return;
        };
        tracing::info!(
            "[key-effect-predict] vk=0x{:02X} open={:?} mode={:?} track={:?} resent={:02X?}",
            vk.0,
            prediction.effect.open,
            prediction.effect.mode,
            prediction.track,
            resent
        );
        let tick = crate::state::TickMs(hook::current_tick_ms());
        self.platform_state
            .ime
            .apply_key_effect_prediction(prediction, tick);
        self.platform_state.ime.scope_shadow_key(z_event, tick);
        // ADR-203 (ii): 予測で ON になったら GjiFsm を開き直す（BUG-170）。
        if prediction.effect.open == Some(true) {
            self.kp_reopen_gji_fsm(crate::state::gji_direct_mechanism::ReopenSource::Predict);
            // ADR-292 P(BUG-233): 予測の開を mozc-shm で確かめるまで、次の打鍵から Engine に入る前で保持する(武装だけ。
            // この打鍵自身は通常どおり処理済み)。条件の判断は純粋側の `KeyEffectOpenHold::arm`。
            self.key_effect_open_hold_arm();
        }
        // 予測をEngineへ即反映する（active遷移の検知）。
        if !prediction.effect.is_noop() {
            self.notify_engine_refresh();
        }
        // ADR-294 決定3: 開・かなとみなした・表が開・かなを示すひらがなキーは、内側の回復も行う（表に従う場合は行わない）。
        if hiragana.is_some_and(|h| h != HiraganaKeyRecovery::FollowTable) {
            // 所有者の決定 U2: ひらがなキーは user_enabled を ON に戻さない。belief は上の予測で入れた（開の明示意図は書かない。
            // 書くと予測〈key_effect〉が消えて BUG-233 の保持と柵が外れ、drift correction の授権にもなる。PR #965 レビュー 1・2）。
            self.recovery_inner(
                crate::state::recovery_key::RecoveryTrigger::HiraganaKey,
                false,
                None,
            );
        }
    }

    /// 左Shift単独タップによる「IME-ON 半角英数」持続トグル判定
    /// （BUG-15 撤去 + BUG-25 新機能、2026-07-11。チョード安全網は 2026-08-09 撤去、
    /// 詳細は known-bugs.md BUG-15 追補9参照）。
    ///
    /// # チョード安全網は撤去済み（2026-08-09）
    ///
    /// かつては MS-IME の（設定で無効化不可能な）「Shift 単独タップで英数モードに
    /// 切替える」誤検知対策として、Shift+文字キーのチョード（`.yab` Shift 面）を
    /// engine が consume する際にも無条件で conv を英数へ→かなへ書き戻していた
    /// （BUG-15）。しかし BUG-25 で ASCII 素通し経路（`shift_plane_halfwidth`）を
    /// 撤去して以降、Shift 面は `should_use_shift_plane`/`shift_face_reduce` が
    /// 常に `.yab` の値をそのまま Unicode 直接注入する（IME 経由の
    /// 素通しは発生しない）ため、この安全網はチョードの出力そのものには
    /// 一切必要なくなっていた。それにもかかわらず conv を一時的に英数へ倒す
    /// 副作用だけが残り、(a) LINE（Qt/ImmCross）でその窓に着弾した全角記号
    /// （`'！'` 等）が半角化される実害と、(b) BUG-58（チョードのたびに
    /// `OutputActiveGuard` と shift-conv-guard 復元が循環待ちして毎回 ~5 秒
    /// フリーズする）の直接の引き金という2つの実害を生んでいた。チョードに対する
    /// 先書き込みそのものを撤去したことで、どちらも構造的に発生しなくなる
    /// （BUG-58 は案E で既に緩和済みだったが、根本原因はこの先書き込み自体だった）。
    ///
    /// # 左Shift単独タップの持続トグル（維持）
    ///
    /// 左Shift の押下→解放の間に他の非注入物理キーが一切来なかった場合のみ
    /// 「単独タップ」と判定し、`HalfWidthAlnumState::commit_enter_imc`/
    /// `commit_enter_gji` でトグルを立てる（IME-ON 半角英数の持続トグルへ
    /// 移行）。**conv=0x0000 の実書き込みは
    /// この確定した瞬間（`kp_shift_conv_guard_key_up`）に初めて行う** —
    /// 旧実装のように Shift down 時点で判別未確定のまま先書き込みはしない。
    /// もう一度単独タップしたら `kp_restore_kana_from_half_width` でかな入力へ
    /// 復元してトグルを解除する。右Shift**単独タップ**はトグルの「緊急解除」
    /// として働く（トグル非アクティブ時の右Shiftタップ・チョードは何もしない）。
    /// 左右いずれの**チョード**（Shiftを押しながら他キーを打ち、その後Shiftを
    /// 離す＝大文字入力の用途）もトグルを解除しない（BUG-25追補9・追補11）。
    ///
    /// ADR-097 の親指+小指シフト複合面は、この関数が `kp_stage_execute` より前に
    /// 非 Shift の KeyDown で `HalfWidthAlnumState::note_physical_key_down` を
    /// 呼び候補を折る順序にも依存する。
    /// この順序を変える場合は、Shift+親指+文字が左Shift単独タップとして
    /// 誤判定されないことを再確認すること。
    fn kp_stage_shift_conv_guard(&mut self, event: &RawKeyEvent) {
        use awase::types::ModifierKey;

        // BUG-239（issue #944）: NumLock ON の Shift+矢印でキーボードが挟む偽の Shift
        // （`scan 0x22A`、`SCANCODE_SIMULATED`）は、単独タップ候補の開始・完了・取り消しの
        // どれにも使わない。偽の Down で候補を立て直し、偽の Up で単独タップと判定して
        // 範囲選択中に半角英数トグルが入切していた。候補の取り消しは、挟まった矢印自身の
        // KeyDown（下の `note_physical_key_down`）が担う。
        if event.modifier_key == Some(ModifierKey::Shift)
            && crate::state::half_width_alnum::is_simulated_shift_scan(event.scan_code)
        {
            return;
        }

        // Shift 以外の物理キー（左右それぞれ自身を除く）の KeyDown で単独タップ
        // 候補を折る。左右のShiftは互いに相手の候補も折る対象（LShift down →
        // RShift down → LShift up を誤って単独タップ扱いしないため、
        // 2026-07-11 codex レビュー指摘。右Shift側もBUG-25追補11で対称に
        // 追加）。自己注入は対象外（BUG-14 と同じ理由: 他プロセスの
        // SendInput をユーザーの物理操作として扱わない）。
        if matches!(event.event_type, KeyEventType::KeyDown) && !event.injected {
            self.platform_state
                .gate
                .half_width_alnum
                .note_physical_key_down(event.vk_code);
        }

        if event.modifier_key != Some(ModifierKey::Shift) || event.injected {
            return;
        }
        if matches!(event.event_type, KeyEventType::KeyDown) {
            self.kp_shift_conv_guard_key_down(event);
            return;
        }
        self.kp_shift_conv_guard_key_up(event);
    }

    fn kp_shift_conv_guard_key_down(&mut self, event: &RawKeyEvent) {
        // 左右Shift・他modifier無し → タップ候補開始（対称）。
        if !event.modifier_snapshot.ctrl
            && !event.modifier_snapshot.alt
            && !event.modifier_snapshot.win
        {
            if event.vk_code == crate::vk::VK_LSHIFT {
                self.platform_state
                    .gate
                    .half_width_alnum
                    .arm_tap(ShiftSide::Left);
            } else if event.vk_code == crate::vk::VK_RSHIFT {
                self.platform_state
                    .gate
                    .half_width_alnum
                    .arm_tap(ShiftSide::Right);
            }
        }

        // Ctrl/Alt/Win チョード（ショートカット）では判定自体を発動しない。
        if event.modifier_snapshot.ctrl
            || event.modifier_snapshot.alt
            || event.modifier_snapshot.win
        {
            return;
        }

        // 常に pending を立てる: `half_width_alnum_toggle_active` 中でも、この
        // Shift down に対応する KeyUp でトグルOFF/右Shift緊急解除の判定を走らせる
        // 必要がある。立て忘れると KeyUp 側の `take()` が false になり、2回目の
        // 左Shiftタップも右Shift緊急解除も一切発火しなくなる
        // （2026-07-11 codex レビューで発覚）。
        self.platform_state.gate.half_width_alnum.arm_guard();

        let toggle_active = self.platform_state.gate.half_width_alnum.is_toggle_active();
        if toggle_active {
            // 既に conv=0x0000 のはず。何もしない。
            return;
        }
        // ADR-245 R4-1: 戻り待ちがあるときは、エンジン OFF など文脈が偽でもガードを落とさない
        // (KeyUp の Exit〈FromResume〉に届かせる)。戻り待ちがあるときだけ前面スコープを読む。
        let pending_for_scope = self.half_width_return_entry_for_foreground().is_some();

        // かな入力コンテキストのみ: IME ON・engine 有効・conv 書込権限。左Shift
        // 単独タップによる持続トグルは、この条件を満たさない限り
        // `kp_shift_conv_guard_key_up` 側でも確定させない（かつては conv の
        // 先書き込みをここで行っていたための早期 override クリアだったが、
        // 先書き込み自体を撤去したので pending を落とすだけで足りる）。
        let entry_context_ok = self.platform_state.ime.effective_open()
            && self.platform_state.ime.belief.is_japanese_ime()
            && self.engine.is_user_enabled()
            && self.platform.output.conv_mutation_allowed.get();
        if crate::state::half_width_alnum::shift_key_down_disarms_guard(
            toggle_active,
            pending_for_scope,
            entry_context_ok,
        ) {
            self.platform_state.gate.half_width_alnum.disarm_guard();
        }

        // NOTE（2026-08-09、known-bugs.md BUG-15 追補9）: 以前はここで
        // 判別未確定のまま無条件に conv=0x0000（IME-ON 半角英数）を先書き込み
        // していた（Shift+文字キーのチョード全般への MS-IME 誤検知対策
        // 「安全網」、BUG-15/BUG-25）。BUG-25 で ASCII 素通し経路
        // （`shift_plane_halfwidth`）を撤去して以降、Shift 面のチョードは
        // `shift_face_reduce` が `.yab` の値をそのまま Unicode 直接注入する
        // だけになっており、半角英数モードへの実際の需要は無かった。それにも
        // かかわらずこの先書き込みが (a) LINE（Qt/ImmCross）で全角記号
        // （`'！'` 等）がその窓に着弾すると半角化される実害、(b) BUG-58
        // （チョードのたびに `OutputActiveGuard` と復元が循環待ちして
        // 毎回 ~5 秒フリーズする）の直接の引き金、という2つの実害を生んでいた
        // ため撤去した。左Shift単独タップによる持続トグル（BUG-25）の
        // conv=0x0000 書き込みは `kp_shift_conv_guard_key_up` の
        // 「本物の単独タップと確定した瞬間」に一本化した。
    }

    fn kp_shift_conv_guard_key_up(&mut self, event: &RawKeyEvent) {
        if !self.platform_state.gate.half_width_alnum.take_guard() {
            return;
        }
        let active_ime_kind = crate::tsf::observer::tsf_obs().active_ime_kind();
        let uses_imc_conv_write =
            active_ime_kind == crate::tsf::observer::ActiveImeKind::MicrosoftIme;
        // かな入力コンテキストのみ: IME ON・日本語IME・engine 有効の3条件
        // （conv 書込権限は含まない——それは `kp_stage_shift_conv_guard` 側の
        // disarm_guard 判定にのみ効く別軸の条件）。policy（entry_policy、
        // `HalfWidthAlnumState`内部で判定）とは独立な外部条件をまとめて
        // 1個のboolにする。
        let entry_ime_ok = self.platform_state.ime.effective_open()
            && self.platform_state.ime.belief.is_japanese_ime()
            && self.engine.is_user_enabled();

        // `kp_stage_shift_conv_guard` はこの関数を Shift（左右いずれか）の
        // KeyUp でのみ呼ぶため、`event.vk_code` は VK_LSHIFT か VK_RSHIFT の
        // いずれか。
        let side = if event.vk_code == crate::vk::VK_LSHIFT {
            ShiftSide::Left
        } else {
            ShiftSide::Right
        };

        // ADR-107 決定5は当初 Composition 中の GJI entry をブロックしていたが、
        // 実機検証（known-bugs.md BUG-25追補5・ユーザー確認2026-08-27）で
        // preedit 非破壊・成功が再現したため緩和した。MS-IME entry は元々
        // composition を一切見ていない（IMC write は non-invasive な conv
        // セットのため composition 中でも安全）。
        //
        // `HalfWidthAlnumEffect` は「MS-IME/GJI どちらのトグルへ移行するか」を
        // `EnterViaImcWrite`/`EnterViaGjiSendInput` の2 variant として表現する
        // （旧実装は単一の `Enter` variant 内で `uses_imc_conv_write` による
        // if/else を書いていたが、`HalfWidthAlnumState::on_shift_up` へ計画
        // ロジックを移すのに合わせ、呼び出し元がガード条件を再判定せず
        // 網羅的に扱えるよう2 variant に分けた）。
        // ADR-245 決定6: 戻り待ちがあるときだけ前面スコープを読む(`toggle_held` が真のときは不要)。
        let return_entry = if self.platform_state.gate.half_width_alnum.is_toggle_active() {
            None
        } else {
            self.half_width_return_entry_for_foreground()
        };
        match self.platform_state.gate.half_width_alnum.on_shift_up(
            side,
            entry_ime_ok,
            uses_imc_conv_write,
            return_entry.is_some(),
        ) {
            HalfWidthAlnumEffect::EnterViaImcWrite => {
                self.kp_enter_half_width_alnum_imc(
                    crate::state::ConvMutationReason::ShiftSoloTapCounter,
                    "左Shift単独タップ",
                );
            }
            HalfWidthAlnumEffect::EnterViaGjiSendInput => {
                let _ = self.kp_enter_half_width_alnum_gji(true, "左Shift単独タップ");
            }
            HalfWidthAlnumEffect::ExitRestoreKana { ownership } => {
                // 戻り待ちから解く Exit は、エントリを取り出す(INV-B の「1 回」。ADR-245 決定4・6)。
                if let (ExitOwnership::FromResume, Some((scope, _))) = (ownership, return_entry) {
                    let _ = self
                        .platform_state
                        .gate
                        .half_width_alnum
                        .take_return_pending(scope);
                }
                // 2回目の左Shiftタップ（トグルOFF）・右Shift（トグルの緊急解除）:
                // 復元を実行する。
                //
                // ADR-084（BUG-49 追補2、round-6 レビュー指摘）: entry でキャップ付き
                // に延長した confirm-then-transmit ゲートの期限を、ここ（hold 終了）
                // を起点とするフレッシュな猶予に差し替える。値の導出根拠は
                // `SHIFT_CONV_GUARD_RELEASE_CONFIRM_MS` の doc コメント（tuning.rs）
                // 参照。MS-IME 限定の confirm-then-transmit ゲート操作であり、
                // GJI の SendInput トグル許可条件とは独立に保つ。
                if uses_imc_conv_write {
                    self.platform.output.confirm_gate_deadline_override_ms.set(
                        hook::current_tick_ms()
                            + crate::tuning::SHIFT_CONV_GUARD_RELEASE_CONFIRM_MS,
                    );
                }
                self.kp_restore_kana_from_half_width(true, ownership);
            }
            HalfWidthAlnumEffect::Nothing => {}
        }

        // チョード（Shift+文字キー）でトグル非アクティブ: conv には一切
        // 触れていないため何もしない（2026-08-09、known-bugs.md BUG-15
        // 追補9でチョード安全網を撤去）。
    }

    /// 半角英数トグルへ入る（MS-IME の IMC write 経路）。左Shift単独タップ（`reason = ShiftSoloTapCounter`）と、
    /// ADR-263 `ime_on_eisu` の英数判定（`reason = LangDetectEnglish`）が共有する。`trigger` はログ用。
    pub(super) fn kp_enter_half_width_alnum_imc(
        &mut self,
        reason: crate::state::ConvMutationReason,
        trigger: &str,
    ) {
        // 本物の単独タップ、1回目 → 半角英数トグルへ移行。conv=0x0000 の
        // 実書き込みはここで初めて行う（2026-08-09、known-bugs.md BUG-15
        // 追補9: チョード安全網の先書き込み撤去に伴い、持続トグルの entry
        // write もここへ一本化した。旧実装は Shift down 時点で判別未確定の
        // まま先書きしていた）。IMC経路は `actuate_conv_mode` の**前**に
        // 無条件でlatchを立てる（§3原則2、挙動を変えないこと）。
        self.platform_state
            .gate
            .half_width_alnum
            .commit_enter_imc(crate::win32::foreground_scope());
        tracing::info!("[shift-conv-guard] {trigger} → 半角英数トグルON (conv=0x0000 書き込み)");
        let now_tick = crate::state::TickMs(hook::current_tick_ms());
        // ADR-290(BUG-230): mozc-shmの観測ベースの手放し判定のedge-triggerの基準点(F2)。
        self.platform_state
            .gate
            .half_width_alnum
            .mark_entered_tick(now_tick);
        self.platform_state.ime.note_explicit_ime_action(now_tick);
        // ADR-084 P1/INV-1/INV-2: 書き込みと belief 無効化を
        // `Runtime::actuate_conv_mode` に集約（`runtime/conv_actuation.rs`）。
        let actuated = self.actuate_conv_mode(
            crate::state::ConvModeTarget::HalfWidthAlnum,
            reason,
            now_tick,
        );
        // BUG-242(PR #958 レビュー推奨1): この入りの書き込みの通し番号。却下(書き込みなし)なら `None`。
        let write_seq = (actuated == crate::state::ConvActuationOutcome::Actuated).then(|| {
            (
                self.platform.output.conv_write_issued_seq.get(),
                std::rc::Rc::clone(&self.platform.output.conv_write_completed_seq),
            )
        });
        // ADR-084（BUG-49 追補2）: confirm-then-transmit ゲート（BUG-13、
        // `Output::ms_ime_gate_defer`）の期限を、トグルON中は
        // `SHIFT_CONV_GUARD_ENTRY_SUSPEND_CAP_MS` 分だけ延長する（詳細は
        // 旧 entry 実装のコメントを参照、known-bugs.md BUG-15 追補9）。
        self.platform
            .output
            .confirm_gate_deadline_override_ms
            .set(hook::current_tick_ms() + crate::tuning::SHIFT_CONV_GUARD_ENTRY_SUSPEND_CAP_MS);
        self.platform.output.bump_shift_conv_guard_gen();
        // 送信の 150ms 後に conv を読み、書き込みが効いていなければトグルを取り消す（BUG-242、issue #950。
        // Windows Terminal〈InputSite、TSF ネイティブ〉では `Written` でも実 IME はひらがなのままだった）。
        // 150ms は書き込みの起動から数えるので、読む前に書き込みの完了を確かめる(未完了なら取り消さない。
        // 書き込み前の NATIVE を読んで取り消し、後から英数が届く形を作らない。PR #958 レビュー推奨1)。
        win32_async::spawn_local(async move {
            win32_async::sleep_ms(150).await;
            let write_completed_before_read = write_seq
                .as_ref()
                .is_none_or(|(seq, completed)| completed.get() >= *seq);
            let conv = win32_async::offload(|| unsafe {
                crate::ime::get_ime_conversion_mode_raw_timeout(50)
            })
            .await;
            match conv {
                Some(c) => {
                    let native = c & crate::imm::IME_CMODE_NATIVE != 0;
                    tracing::info!(
                        "[shift-conv-guard] entry verify (150ms後): conv=0x{c:08X} \
                             NATIVE={native} ({})",
                        if native {
                            "未だひらがな側 → 半角英数化は未反映"
                        } else {
                            "英数モードに変化した"
                        }
                    );
                }
                None => {
                    tracing::info!(
                        "[shift-conv-guard] entry verify (150ms後): conv 読み取り失敗 (None)"
                    );
                }
            }
            if !write_completed_before_read {
                tracing::info!(
                    "[shift-conv-guard] entry verify: 英数の書き込みが読みの前に完了していない → 判断に使わない (BUG-242)"
                );
            }
            let _ = crate::with_app(|app| {
                app.kp_apply_half_width_entry_verify(now_tick, write_completed_before_read, conv);
            });
        });
        self.apply_input_mode_correction(
            InputModeState::ObservedEisu,
            crate::state::ime_event::InputModeApplyStrategy::UserHalfWidthAlnumToggle,
            now_tick,
        );
    }

    /// BUG-242: IMC 経路の入りの 150ms 後の読み（`conv`）で、英数の書き込みが効いていなければトグルを取り消す。
    ///
    /// 判断は `state/half_width_alnum.rs::plan_entry_verify`（純関数）。取り消しは OS へ書かない（実 IME は既に
    /// かな側）。belief は ADR-291 D1′ と同じ形（`AssumedRomaji{UserHalfWidthAlnumToggleOff}` ×
    /// `UserHalfWidthAlnumToggle`）で戻し、旧 `ImeModel` と候補Z の両方に届かせ、Engine の活性を再評価する
    /// （タイマー由来の tick なので、呼ばないと次の打鍵まで `NotRomajiInput` のまま）。
    fn kp_apply_half_width_entry_verify(
        &mut self,
        entry_tick: crate::state::TickMs,
        write_completed_before_read: bool,
        conv: Option<u32>,
    ) {
        let conv_native = conv.map(|c| c & crate::imm::IME_CMODE_NATIVE != 0);
        let plan = self.platform_state.gate.half_width_alnum.plan_entry_verify(
            entry_tick,
            crate::win32::foreground_scope(),
            write_completed_before_read,
            conv_native,
        );
        if plan != crate::state::half_width_alnum::EntryVerifyPlan::Revert
            || !self
                .platform_state
                .gate
                .half_width_alnum
                .abandon_on_observed_follow()
        {
            return;
        }
        self.platform
            .output
            .confirm_gate_deadline_override_ms
            .set(0);
        self.platform.output.bump_shift_conv_guard_gen();
        tracing::info!(
            "[shift-conv-guard] entry verify: IMC への英数の書き込みが効いていない (NATIVE のまま) → \
             半角英数トグルを取り消す (OS 書き込みなし、BUG-242)"
        );
        let tick_ms = crate::state::TickMs(hook::current_tick_ms());
        self.apply_input_mode_correction(
            InputModeState::AssumedRomaji {
                reason: awase::engine::AssumedReason::UserHalfWidthAlnumToggleOff,
            },
            crate::state::ime_event::InputModeApplyStrategy::UserHalfWidthAlnumToggle,
            tick_ms,
        );
        self.notify_engine_refresh();
    }

    /// 半角英数トグルへ入る（GJI の `VK_DBE_ALPHANUMERIC` SendInput 経路）。送信に成功して belief を進めたら `true`。
    /// 左Shift単独タップ（`prepend_synthetic_shift_up = true`）と、ADR-263 `ime_on_eisu` の英数判定（`false`。
    /// Shift 起点ではない）が共有する。`trigger` はログ用。
    pub(super) fn kp_enter_half_width_alnum_gji(
        &mut self,
        prepend_synthetic_shift_up: bool,
        trigger: &str,
    ) -> bool {
        let now_tick = crate::state::TickMs(hook::current_tick_ms());
        // GJI経路はSendInput成功後のみcommitする（真のcommit-on-success、
        // §3原則2）。
        if self.platform.output.send_gji_half_width_alnum_toggle(
            HalfWidthAlnumAction::Enter,
            self.platform_state.ime.effective_open(),
            prepend_synthetic_shift_up,
        ) {
            self.platform_state
                .gate
                .half_width_alnum
                .commit_enter_gji(crate::win32::foreground_scope());
            // ADR-290(BUG-230): mozc-shmの観測ベースの手放し判定のedge-triggerの基準点(F2)。
            self.platform_state
                .gate
                .half_width_alnum
                .mark_entered_tick(now_tick);
            tracing::info!(
                "[shift-conv-guard] {trigger} → GJI 半角英数トグルON \
                         (VK_DBE_ALPHANUMERIC)"
            );
            self.platform_state.ime.note_explicit_ime_action(now_tick);
            self.apply_input_mode_correction(
                InputModeState::ObservedEisu,
                crate::state::ime_event::InputModeApplyStrategy::UserHalfWidthAlnumToggle,
                now_tick,
            );
            true
        } else {
            false
        }
    }

    /// GJI の exit SendInput を送り、呼び出し元が belief 補正
    /// （`apply_input_mode_correction(AssumedRomaji)`）を続けてよいかを返す。
    ///
    /// `false`（＝呼び出し元は即 return すべき）を返すのは
    /// `prepend_synthetic_shift_up == true`（＝ `kp_shift_conv_guard_key_up` 起点、
    /// ユーザーが今まさに同じアプリで左Shift2回目タップ/右Shift緊急解除を
    /// 行っている）かつ SendInput が見送られた場合のみ。GJI には MS-IME 分岐の
    /// ような IMC write の保険（640ms リトライループ）が無いため、この場合に
    /// belief だけ AssumedRomaji へ進めると、実 GJI は半角英数のままなのに
    /// engine が pass-through を抜けて生ローマ字を送る——追補3と同型の実害に
    /// なる。ラッチを true に戻し、次のタップ/緊急解除で再試行できるようにする。
    ///
    /// それ以外（`prepend_synthetic_shift_up == false`、＝フォーカス変更・
    /// shadow toggle・post-decision の3系統からの呼び出し）は SendInput が
    /// 見送られても常に `true` を返す。これらは「ユーザーが今まさに再試行できる
    /// 文脈」ではなく、呼び出し元自身の belief 補正をこの関数への委譲に
    /// 置き換えている（例: `ir_notify_focus_changed` はフォーカス変更時に必ず
    /// belief を解決する前提、`kp_stage_shadow_ime_toggle`/
    /// `kp_stage_post_decision` は独自の `new_mode` 補正を破棄してこの関数に
    /// 委ねている）。ここで `false` を返すとそれら3系統すべてで belief 補正が
    /// 永久に走らず、engine が `NotRomajiInput` のまま固着する（Opus敵対的
    /// コードレビュー2巡目で発見）。ラッチも false のまま（`mem::replace` で
    /// 既に消費済み）にする——古いアプリの半角英数状態を新しい文脈に持ち越して
    /// 再試行させても意味がない。
    fn kp_send_gji_restore_exit(&mut self, prepend_synthetic_shift_up: bool) -> bool {
        let sent = self.platform.output.send_gji_half_width_alnum_toggle(
            HalfWidthAlnumAction::Exit,
            self.platform_state.ime.effective_open(),
            prepend_synthetic_shift_up,
        );
        if sent {
            return true;
        }
        if prepend_synthetic_shift_up {
            self.platform_state
                .gate
                .half_width_alnum
                .rearm_after_failed_gji_exit(crate::state::TickMs(hook::current_tick_ms()));
            tracing::warn!(
                "[shift-conv-guard] GJI 半角英数トグル exit の SendInput を見送った \
                 (Win/Alt押下中 or effective_open=false)。実GJIは半角英数のままの \
                 可能性が高いため belief を据え置き、ラッチを true に戻して再試行に備える"
            );
            false
        } else {
            tracing::warn!(
                "[shift-conv-guard] GJI 半角英数トグル exit の SendInput を見送った \
                 (Win/Alt押下中 or effective_open=false、呼び出し元はフォーカス変更/\
                 shadow toggle/post-decision)。実GJIは半角英数のままの可能性が \
                 あるが、呼び出し元の文脈上belief補正は必須のため続行する"
            );
            true
        }
    }

    /// ADR-208 D1: この打鍵で Engine が `SetOpen` を出す（`keys.ime_on/off/toggle` 等）か。ctx は呼んだ時点の belief で組む。
    ///
    /// 式はここ 1 か所、評価は `kp_run_inner` で 2 回（ADR-245 R4-2）: 半角英数の戻り待ちの段の前（行 2 の事実用）と、
    /// その段の後（`kp_stage_shadow_ime_toggle` に渡す値。段が belief を変えたとき `matches_ime_set_open` の結果が
    /// 変わりうる〈`is_bare_thumb` が `ctx.input_mode` に依る〉ので、計算を前へ寄せて 1 回で共有してはいけない）。
    fn engine_owns_open_key(&self, event: &RawKeyEvent) -> bool {
        matches!(event.event_type, KeyEventType::KeyDown)
            && self
                .engine
                .matches_ime_set_open(&self.pre_shadow_ctx(event), event)
                .is_some()
    }

    /// この打鍵がエンジン ON/OFF のコンボに一致するか。一致すると Engine が消費して IME に届かないので、
    /// shadow toggle で belief を反転させない（issue #986: `Ctrl+漢字` を半角/全角〈0xF3/0xF4、shadow の
    /// Toggle〉にも一致させたため）。
    fn engine_owns_engine_toggle_key(&self, event: &RawKeyEvent) -> bool {
        matches!(event.event_type, KeyEventType::KeyDown)
            && self
                .engine
                .matches_engine_toggle(&self.pre_shadow_ctx(event), event)
    }

    /// shadow の判断**前**の belief で組んだ `InputContext`（トグル型の向きが `!ctx.ime_on` で決まる）。
    fn pre_shadow_ctx(&self, event: &RawKeyEvent) -> awase::engine::InputContext {
        let belief = self.platform_state.ime.engine_belief();
        super::build_input_context(
            belief.open,
            belief.input_mode,
            self.platform_state.ime.belief.is_japanese_ime(),
            crate::tsf::observer::ime_composition_active_now(),
            &event.modifier_snapshot,
            event.left_thumb_down_snapshot,
            event.right_thumb_down_snapshot,
        )
    }

    /// 現在の前面スコープに一致する半角英数の戻り待ち(ADR-245 決定6)。戻り待ちが空のときは
    /// `foreground_scope()` を呼ばない(決定2、S2-3)。寿命切れはここで捨てる。
    pub(super) fn half_width_return_entry_for_foreground(
        &mut self,
    ) -> Option<(
        crate::state::foreground_scope::ForegroundScope,
        crate::state::half_width_alnum::ReturnPendingEntry,
    )> {
        let hwa = &mut self.platform_state.gate.half_width_alnum;
        if !hwa.has_return_pending() {
            return None;
        }
        let pruned = hwa.prune_return_pending(
            crate::state::TickMs(hook::current_tick_ms()),
            crate::tuning::HWND_CACHE_MAX_AGE_MS,
        );
        if pruned > 0 {
            tracing::info!("[half-width-return] 寿命切れの戻り待ちを {pruned} 件捨てた");
        }
        let scope = crate::win32::foreground_scope();
        hwa.find_return_pending(scope).map(|entry| (scope, entry))
    }

    /// GJI のひらがなキー(F2)が SET と確かめられるか(ADR-245 決定8)。予測器への 2 問は純ヘルパー
    /// `hiragana_key_is_set` の中。表は `kp_predict_key_effect` と同じ選び方(同梱表 + 検証済みの学習済み表)。
    pub(super) fn kp_hiragana_key_is_set_gji(&mut self) -> Option<bool> {
        let now_ms = hook::current_tick_ms();
        let keymap = self.key_effect_keymap.get_gji(now_ms)?;
        let learned = if self.use_learned_keymap_table {
            self.key_effect_runtime_table.get_for_keymap(now_ms, keymap)
        } else {
            None
        };
        // `unreadable` は結果に影響しない(`hiragana_key_is_set_is_independent_of_unreadable`)。
        crate::state::key_effect_predictor::hiragana_key_is_set(keymap, learned, false)
    }

    /// ADR-245 決定3・5: 半角英数トグルを戻り待ちにして離れた窓へ戻り、最初の打鍵の手前で復元する段。
    ///
    /// 判断は `state/half_width_alnum.rs::plan_key_stage`(純関数)。ここは事実の収集と実行だけ。送信は
    /// `kp_restore_kana_from_half_width`(`ExitOwnership::FromResume`)に残す。戻り待ちが空なら何もしない。
    fn kp_stage_half_width_return(&mut self, event: &RawKeyEvent) -> bool {
        use crate::state::half_width_alnum::{KeyStageFacts, KeyStagePlan};
        let is_fresh_key_down =
            matches!(event.event_type, KeyEventType::KeyDown) && !event.injected && !event.was_down;
        // 修飾キー自身と KeyUp・リピートは評価しない(`plan_key_stage` の行 0・1 と同じ結論。呼ぶ前に抜けて負荷を避ける)。
        if !is_fresh_key_down || event.modifier_key.is_some() {
            return false;
        }
        let Some((scope, entry)) = self.half_width_return_entry_for_foreground() else {
            return false;
        };
        let now = crate::state::TickMs(hook::current_tick_ms());
        let uses_imc_conv_write_now = crate::tsf::observer::tsf_obs().active_ime_kind()
            == crate::tsf::observer::ActiveImeKind::MicrosoftIme;
        let is_thumb_key = matches!(
            event.key_classification,
            awase::types::KeyClassification::LeftThumb
                | awase::types::KeyClassification::RightThumb
        );
        let is_ime_mode_role_key = event.ime_relevance.shadow_action.is_some()
            || event.ime_relevance.sync_direction.is_some()
            || self.engine_owns_open_key(event);
        let m = event.modifier_snapshot;
        let physical_modifier_down = m.ctrl
            || m.alt
            || m.shift
            || m.win
            || [
                crate::vk::VK_LSHIFT,
                crate::vk::VK_RSHIFT,
                crate::vk::VK_LCONTROL,
                crate::vk::VK_RCONTROL,
                crate::vk::VK_LMENU,
                crate::vk::VK_RMENU,
                crate::vk::VK_LWIN,
                crate::vk::VK_RWIN,
            ]
            .into_iter()
            .any(hook::is_physical_key_down);
        // 予測器への問いは GJI で、判断が行 4 に届きうるときだけ(戻り待ちがスコープと一致したときだけ計算する)。
        let hiragana_key_is_set = if entry.uses_imc_conv_write {
            None
        } else {
            self.kp_hiragana_key_is_set_gji()
        };
        let facts = KeyStageFacts {
            is_fresh_key_down,
            entry,
            now,
            max_age_ms: crate::tuning::HWND_CACHE_MAX_AGE_MS,
            uses_imc_conv_write_now,
            is_modifier_key: false,
            is_ime_mode_role_key,
            is_thumb_key,
            effective_open: self.platform_state.ime.effective_open(),
            app_disabled: hook::is_focus_app_disabled(),
            hiragana_key_is_set,
            physical_modifier_down,
        };
        let plan = crate::state::half_width_alnum::plan_key_stage(&facts);
        tracing::debug!(
            "[half-width-return] vk=0x{:02X} plan={plan:?} entry={entry:?}",
            event.vk_code.0
        );
        if plan.consumes_entry() {
            let _ = self
                .platform_state
                .gate
                .half_width_alnum
                .take_return_pending(scope);
        }
        let mut held = false;
        match plan {
            KeyStagePlan::Nothing | KeyStagePlan::Deferred => {}
            KeyStagePlan::Drop(reason) => {
                tracing::info!(
                    "[half-width-return] 戻り待ちを捨てた (送信なし): {}",
                    reason.label()
                );
            }
            KeyStagePlan::RebuildToggle => {
                // 注入せずにトグルを立て直し、belief を ObservedEisu にする(次の左 Shift タップで Exit)。
                // idle-conv-check より前の段なので、復元と同じく明示的 IME 操作として抑止する(S3-1)。
                tracing::info!(
                    "[half-width-return] GJI のひらがなキーが SET と確かめられない → 注入せずトグルを立て直す"
                );
                self.kp_rebuild_half_width_toggle(entry, now);
            }
            KeyStagePlan::Resume => {
                tracing::info!("[half-width-return] 戻った窓の最初の打鍵 → 半角英数トグルを復元");
                if entry.uses_imc_conv_write {
                    self.platform.output.confirm_gate_deadline_override_ms.set(
                        hook::current_tick_ms()
                            + crate::tuning::SHIFT_CONV_GUARD_RELEASE_CONFIRM_MS,
                    );
                }
                // ADR-245 追補 2 R2: IMC 経路で R1 の観測を予約できるときは、この打鍵を保持する(R1 の観測が記録されたら
                // 再生する)。予約できなければ従来どおり(保持せず素通し)。保持の開始は復元の起案より前に行う
                // (復元タスクが完了の札を持つため)。
                held = entry.uses_imc_conv_write
                    && self
                        .resume_observation_ticket(ExitOwnership::FromResume)
                        .is_some_and(|ticket| self.resume_hold_start(event, ticket));
                self.kp_restore_kana_from_half_width(false, ExitOwnership::FromResume);
                // 復元タスクへ渡されなかった札(書き込みを行わなかった等)は、その場で通知して保持を解放する。
                if let Some((_, token)) = self.pending_resume_r1.take() {
                    token.notify(ReleaseReason::NotOwner);
                }
            }
        }
        held
    }

    /// 注入せずにトグルを立て直し、belief を `ObservedEisu` にする(ADR-245 決定 8 の `RebuildToggle` の実行。BUG-220 の
    /// 打鍵列の判定による入りも同じ実行を使う)。戻り待ちの取り出しは呼び出し側が済ませている。
    pub(super) fn kp_rebuild_half_width_toggle(
        &mut self,
        entry: crate::state::half_width_alnum::ReturnPendingEntry,
        now: crate::state::TickMs,
    ) {
        self.platform_state
            .gate
            .half_width_alnum
            .rebuild_toggle_from_entry(entry, now);
        self.platform_state.ime.note_explicit_ime_action(now);
        self.apply_input_mode_correction(
            InputModeState::ObservedEisu,
            crate::state::ime_event::InputModeApplyStrategy::UserHalfWidthAlnumToggle,
            now,
        );
    }

    /// ImmCrossProbe の読み(`read_ime_state_full_async` の結果)を High の観測として記録する。FocusProbe の
    /// ImmCrossProbe と、ADR-245 追補 2 R1(MS-IME 本体の復元の書き込み直後の読み直し、`resume = true`)が共有する。
    ///
    /// 手順は括り出す前と同じ: `write_imm_cross_probe` → `effective_open()` を読む → `classify_fetched_snapshot` →
    /// 英数の候補の更新 → `InputModeObserved`(ImmCrossProbe/High)。新しい観測元・belief の更新経路は作らない。
    /// 呼び出し側は admission(`admit_epoch_in_app`)を通した `accepted` を渡す。floor の判定は呼び出し側で行う
    /// (R1 自身の記録は floor を通さない)。
    pub(super) fn record_imm_cross_probe_observation(
        &mut self,
        snap: &crate::ime::ImeSnapshot,
        open: bool,
        read_started: crate::state::TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
        resume: bool,
    ) {
        let tick_ms = read_started;
        let ime = &mut self.platform_state.ime;
        // ON/OFF: High confidence (ImmCrossProbe source)
        ime.write_imm_cross_probe(open, tick_ms, accepted);
        if resume {
            // 段階 1(ADR-245 追補 2 決定 5): 書き込み直後の読みが開・閉のどちらを返すかの分布を CI で数える。
            tracing::info!(
                "[ImmCrossProbe/resume] child-hwnd IME={open} conv={:?} → High confidence 観測記録",
                snap.conversion_mode.map(|c| format!("0x{c:08X}"))
            );
        } else {
            tracing::debug!("[ImmCrossProbe] child-hwnd IME={open} → High confidence 観測記録");
        }
        // input_mode: Observe → pure decision → belief
        // classify_fetched_snapshot = classify_ime_snapshot の同期 wrapper。
        // ObservedEisu stale 回復を含む全 input_mode 判定をここに集約する。
        let update = crate::observer::ime_observer::classify_fetched_snapshot(
            snap,
            tick_ms.0,
            ime.effective_open(),
            ime.is_force_on_guard_active(),
            ime.input_mode(),
            ime.belief.eisu_candidate(),
            self.platform.focus.process_name(),
        );
        // ADR-238: 英数の候補も更新する(この経路は `input_mode` だけを dispatch するので、
        // 候補の更新を `apply_ime_update` 経由で受けられない)。
        ime.apply_eisu_candidate_update(update.eisu_candidate);
        if let Some(mode) = update.new_input_mode {
            use crate::state::ime_event::{ImeEvent, ObservationConfidence, ObservationSource};
            ime.dispatch_event(
                ImeEvent::InputModeObserved {
                    mode,
                    source: ObservationSource::ImmCrossProbe,
                    confidence: ObservationConfidence::High,
                },
                tick_ms,
            );
        }
    }

    /// 復元タスクが持つ R1 の ticket と、R2(保持)の完了の札を取り出す。Resume の段が保持を始めていれば、その段が採った
    /// ticket と札を渡す。無ければ(通常のトグル OFF・保持しない Resume)自分で採り、札は無い。
    fn take_resume_r1(
        &mut self,
        ownership: ExitOwnership,
    ) -> (
        Option<crate::state::probe_admission::ImmLikeTicket>,
        Option<super::resume_hold::ResumeDoneToken>,
    ) {
        match self.pending_resume_r1.take() {
            Some((ticket, token)) => (Some(ticket), Some(token)),
            None => (self.resume_observation_ticket(ownership), None),
        }
    }

    /// ADR-245 追補 2 R1 を予約できるなら、読みの宛先の ticket を返す(Resume の判断の時点で、同期に採る)。
    ///
    /// 前提: MS-IME 本体の戻り待ちの復元(`FromResume`)で、FocusProbe の ImmCrossProbe と同じ条件
    /// (`AppImeProfile::Standard` かつ `is_japanese_ime`)、かつフォーカス追跡が前面窓に追いついていること
    /// (`lang_detect_focus_in_sync()` に `tracked_root != 0` を足したもの。追跡側の root が未確定のときは、同一プロセスの
    /// 別窓で B の fence を採りうる)。満たさなければ `None`(R1 は何もしない=PR 2 のままの挙動)。
    fn resume_observation_ticket(
        &self,
        ownership: ExitOwnership,
    ) -> Option<crate::state::probe_admission::ImmLikeTicket> {
        if ownership != ExitOwnership::FromResume {
            return None;
        }
        let eligible = matches!(
            self.platform.current_app_profile(),
            crate::focus::classify::AppImeProfile::Standard,
        ) && self.platform_state.ime.belief.is_japanese_ime()
            && self.platform.focus.current.root_hwnd != 0
            && self.lang_detect_focus_in_sync();
        if !eligible {
            tracing::debug!(
                "[ImmCrossProbe/resume] 予約しない (プロファイル/日本語 IME/フォーカス追跡の一致が揃わない)"
            );
            return None;
        }
        Some(crate::state::probe_admission::ImmLikeTicket {
            fence: self.focus_fence(),
        })
    }

    /// 「IME-ON 半角英数」からかな入力への復元（トグルOFF・安全網の復元の共通処理）。
    ///
    /// 責務は belief 更新 + 復元注入 + `half_width_alnum_toggle_active=false` に
    /// 限定する（2026-07-11 codex レビュー: `kp_stage_shadow_ime_toggle` /
    /// `kp_stage_post_decision` 側の既存の物理キー disposition 処理と二重に
    /// 物理キーを扱わないようにするため）。
    ///
    /// `prepend_synthetic_shift_up`: 呼び出し元がまだ物理 Shift up の reinject を
    /// 行っていない（＝ OS 視点でまだ Shift 押下中）場合は true にする。
    /// `kp_shift_conv_guard_key_up` から呼ぶ場合は常に true、フォーカス変更や他の
    /// IME-ON キー起点（E/F 節）から呼ぶ場合は物理 Shift が押されているとは
    /// 限らないため false。
    ///
    /// `ownership`(ADR-245 決定4): 通常の exit は `FromToggle`(`begin_restore_kana` の旧値が OS 書き込みの権利)、
    /// 戻り待ちから取り出した exit は `FromResume`(取り出しが権利。`toggle_held` は既に偽なので
    /// `begin_restore_kana` を呼ばない)。OS 書き込みを別関数へ切り出さないこと
    /// (`actuation_call_guard` の許可リストは呼び出し元の関数名で照合する)。
    pub(crate) fn kp_restore_kana_from_half_width(
        &mut self,
        prepend_synthetic_shift_up: bool,
        ownership: ExitOwnership,
    ) {
        let was_toggle_active = match ownership {
            ExitOwnership::FromToggle => self
                .platform_state
                .gate
                .half_width_alnum
                .begin_restore_kana(),
            ExitOwnership::FromResume => false,
        };
        let owns_write =
            crate::state::half_width_alnum::exit_owns_write(ownership, was_toggle_active);
        let now_tick = crate::state::TickMs(hook::current_tick_ms());
        // idle-conv-check が復元途中の conv=0x0000 を読んで ObservedEisu →
        // DirectInput に落とさないよう、明示的 IME 操作として抑止する。
        self.platform_state.ime.note_explicit_ime_action(now_tick);
        // 次の kana 送信は msime-ready ゲートに IMC の NATIVE を確認させる
        // （MS-IME の誤切替が復元 write より後に来ても先頭文字をリテラル化させない）。
        self.platform
            .output
            .ime_mode_fsm
            .borrow_mut()
            .unconfirm("shift-conv-guard release");
        // BUG-25/ADR-107: MS-IME と GJI の両方に entry が存在しうるが、exit の
        // 実装は共有しない。MS-IME は既存の scan 付き VK_DBE_HIRAGANA 注入 +
        // IMC write/verify-retry ループを維持し、GJI は SendInput の F2 を1回だけ
        // 送る。`was_toggle_active` が false の再入では OS 書き込みを行わず、
        // GJI の非冪等トグル二重送信を防ぐ（INV-B）。
        let active_ime_kind = crate::tsf::observer::tsf_obs().active_ime_kind();
        if !owns_write {
            tracing::debug!(
                "[shift-conv-guard] 半角英数トグル復元 write をスキップ (already inactive)"
            );
        } else if active_ime_kind == crate::tsf::observer::ActiveImeKind::MicrosoftIme {
            // IMC の conv write だけでは新 MS-IME (TSF-native) の実モードが英数から戻らない
            // （2026-07-07 実機: [shift-release] の IMC write/read は 0x19/NATIVE を返すのに
            // 実モードは半角英数のままで、ユーザーが物理かなキーを押すと復帰した。
            // 英数→かな方向の IMM→TSF 反映だけが壊れている。かな→英数方向の hold 側は
            // IMC write で実際に効く）。ユーザーの手動回復と同じ VK_DBE_HIRAGANA を注入する。
            //
            // 注入は scan code 付き（make_tsf_key_input, MapVirtualKeyW → JIS で 0x70）で
            // 送ること。scan=0x0 の send_ime_mode_key では MS-IME (TSF) がモードキーとして
            // 処理しない（2026-07-07 実機: [ime-mode] SendInput vk=0xF2 scan=0x0 発火後も
            // 半角英数のまま。物理かなキーの reinject (scan=0x70) と TSF warmup の F2
            // (make_tsf_key_input) は効く — 差分は scan の有無のみ）。
            // 下の IMC write/verify は保険として残す（GJI では未検証、無効でも実害は
            // ログ警告のみ）。
            //
            // ただし scan 付き VK_DBE_HIRAGANA 注入自体にもハザードがある
            // （known-bugs.md BUG-15 追補7: 「解放側 F2=scan 0x70 も実 OFF でかなロック
            // トグルの同族ハザード」）。実 IME が確実に ON でない限り注入してはならない
            // という追補7の教訓を、hold 中より窓が長い持続トグルにも徹底するため、
            // `effective_open()==false` の場合は注入をスキップし IMC write のみに
            // 留める（フォーカス変更で他アプリに切り替わった直後等を想定）。
            // ADR-086 INV-13 の例外（確定、§4 INV-13/§5 Phase 3 item 3 参照）:
            // 以下の VK_DBE_HIRAGANA 注入は SendInput ベースであり、IMC write と
            // 違って宛先 hwnd を指定できない（SendInput は配送時点のフォーカス先へ
            // 届く）。`ActuationTarget` のターゲット同一性検証（INV-14）は
            // この経路には構造的に適用できないと判断済み——`SendInput` を使う
            // 書き込み全般に共通する構造的な制約であり、この箇所固有の先送りではない。
            // Win/Alt が押下中は VK_DBE_HIRAGANA 注入自体をスキップする。
            //
            // Win: `tsf/send.rs::send_eager_warmup_vk_pair`(ADR-212 P4 で撤去済み) と同じ理由
            // （Win を押したまま送ると Win+F2 として届き、Win↑ 時にスタート
            // メニューが開く）。あちらは唯一の判定点 `hook::win_key_held()`
            // を使っており、ここも同じ関数を使うことで判定基準を統一する。
            //
            // Alt: 実機診断（2026-08-17、専用プローブツールでの検証）で、
            // Alt 押下中に合成 VK_DBE_HIRAGANA を送ると MS-IME の「Alt+かな」
            // ローマ字⇔JISかな直接入力切替ショートカット（BUG-61/62 で
            // 物理キー押下について確認済みの機構）と同様に解釈され、実際に
            // JIS かな直接入力へ切り替わることを確認した（`hook.rs` の
            // 既存 Alt+かなガードは `VK_KANA`/`VK_DBE_ROMAN`/`VK_DBE_NOROMAN`
            // のみを対象とし、自己注入キー〈`is_self_injected`〉は無条件に
            // 素通しするため、awase 自身のこの注入は対象外だった）。
            //
            // Shift のように synthetic な modifier-up を同一バッチへ前置する
            // 案も検討したが、Alt/Win は単独タップで OS のメニュー系機能
            // （`SC_KEYMENU`/スタートメニュー）を起動する特殊な扱いを受けており、
            // 実機未検証のままそれを回避する細工を追加するリスクを避け、
            // 検証済みの Win ガードと同じ「スキップ」方式に統一した。
            // スキップした場合、直後の IMC write リトライ（保険、上記コメント
            // 参照）だけが残るため実モードの復元は保証されないが、これは
            // Win ガード導入時から許容されている既存のトレードオフと同じ。
            // BUG-25/ADR-107: この判定は `Output::send_gji_half_width_alnum_toggle`
            // のGJI側ガードと同一のハザード（Win+VKでスタートメニュー、
            // Alt+かなでJISかな直接入力切替）に基づく。判定点は
            // `hook::ime_mode_key_injection_blocked_by_modifier()` に共有した。
            let blocking_modifier_held = hook::ime_mode_key_injection_blocked_by_modifier();
            if self.platform_state.ime.effective_open() && !blocking_modifier_held {
                let mut f2_inputs = Vec::with_capacity(3);
                if prepend_synthetic_shift_up {
                    // 呼び出し元が物理 Shift up の reinject をまだ行っていない場合、OS
                    // 視点ではまだ Shift 押下中。Shift+ひらがなキー = カタカナ切替に
                    // 化けないよう、synthetic Shift up を同一バッチの先頭に入れる
                    // （物理は解放済みなので restore 不要。後続の本物の Shift up
                    // reinject と二重になるが KeyUp の重複は無害）。
                    f2_inputs.push(crate::tsf::output::make_tsf_key_input(
                        crate::vk::VK_SHIFT,
                        true,
                    ));
                }
                f2_inputs.push(crate::tsf::output::make_tsf_key_input(
                    crate::vk::VK_DBE_HIRAGANA,
                    false,
                ));
                f2_inputs.push(crate::tsf::output::make_tsf_key_input(
                    crate::vk::VK_DBE_HIRAGANA,
                    true,
                ));
                let _ = crate::win32::send_input_safe(&f2_inputs);
                tracing::debug!(
                    "[shift-conv-guard] VK_DBE_HIRAGANA (scan 付き) 注入 → ひらがなモード復元"
                );
            } else if blocking_modifier_held {
                tracing::debug!(
                    "[shift-conv-guard] Win/Alt 押下中のため VK_DBE_HIRAGANA 注入をスキップ \
                     (IMC write のみ。Alt+かな誤発火/Win+F2のスタートメニュー起動を防ぐ)"
                );
            } else {
                tracing::debug!(
                    "[shift-conv-guard] effective_open()=false のため VK_DBE_HIRAGANA 注入をスキップ \
                     (IMC write のみ、BUG-15 追補7の教訓)"
                );
            }
            // charset 軸（ひらがな/カタカナ等）の追跡を 2026-08-17 ADR-094 で撤去した
            // のに伴い、切替前がカタカナだったかに関わらず常にローマ字ひらがなへ復元する
            // （かつては KATAKANA ビット込みで復元していたが、ADR-091 決定3 §D3.1 の
            // 「charset 軸は追跡しない」を徹底する）。
            let target_conv = crate::imm::IME_CMODE_NATIVE
                | crate::imm::IME_CMODE_FULLSHAPE
                | crate::imm::IME_CMODE_ROMAN;
            tracing::info!("[shift-conv-guard] かな入力へ復元 (target=0x{target_conv:08X})");

            // pass-5 レビュー指摘（blocking）: このリトライタスクは detached
            // (`spawn_local`) で、完了は Shift タップ間隔より遅れうる。起動時点の
            // 世代を捕獲し、以後の全 override 書き込み（延長・クリア双方）の
            // 前提条件にする。捕獲後に新しい hold が始まる（=
            // `shift_conv_guard_gen` が進む）と、このタスクは即座に
            // 自分がもう override の所有者でないと分かり、上書きも
            // 無関係な conv write も一切行わずに終了する。
            let owner_gen = self.platform.output.shift_conv_guard_gen.get();
            // ADR-086 INV-14: hwnd は起案時点（＝今、owner_gen 捕獲と同一の同期
            // 区間）で1回だけ capture し、全リトライ試行で使い回す（opus
            // アドバーサリアルレビュー 2026-08-08: 毎試行 capture は capture/verify
            // が数 ms 差のライブクエリ2連発になりほぼ確実に一致するため INV-14 が
            // 事実上 no-op 化する。1回の capture + 各試行での verify_still_current
            // が正しい設計）。`ime_mode_focus_gen` は `shift_conv_guard_gen` と
            // 同一イベント（`on_ime_mode_focus_changed`）で同時に bump されるため、
            // フォーカス変更は既存の `still_owner` チェックで先に検知される
            // （時間軸のフェンスは既存。ADR-086 が足すのは hwnd＝空間軸の検証）。
            let focus_gen = self.platform.output.ime_mode_focus_gen.get();
            // ADR-245 追補 2 R1: 書き込みが最初に `Written` を返した直後に A の開閉を読み直して記録する。
            // R2(保持)の札を持っているなら、Resume の段が採った ticket と一緒に受け取る。無ければ(通常のトグル OFF・
            // 保持しない Resume)従来どおり自分で採る。
            let (mut r1_ticket, mut done_token) = self.take_resume_r1(ownership);

            win32_async::spawn_local(async move {
                // MS-IME の誤切替は shift up の後いつ来るか不定（実測: 478ms 後の
                // idle-conv-check で観測 = 上限 478ms）。冪等な IMC write を
                // 160ms 間隔で最大 4 回（0/160/320/480ms、実測上限をカバー）打ち、
                // NATIVE が確認できた時点で打ち切る。
                const RETRY_INTERVAL_MS: u32 = 160;
                const MAX_TRIES: u32 = 4;
                let Some(target) = crate::ime::ActuationTarget::capture(focus_gen).await else {
                    tracing::debug!("[shift-conv-guard] capture 失敗（フォーカス無し） → 復元中止");
                    notify_done(&mut done_token, ReleaseReason::CaptureFailed);
                    return;
                };
                for attempt in 0..MAX_TRIES {
                    // ADR-084（BUG-49 追補2、Opus レビュー指摘1・pass-5 指摘）:
                    // リトライが続いている限り confirm-gate の猶予を「今から
                    // SHIFT_CONV_GUARD_RELEASE_CONFIRM_MS」へ押し出し続ける。
                    // key_up 冒頭の一度きりの設定だけでは、このループ自体が
                    // 実測 ~478ms・設計上最大 ~640ms かかりうることに追従できず、
                    // 復元完了前に confirm-gate の期限が切れて BUG-49 が
                    // release 側で再発しうる（実際に一度この形で再発を確認済み）。
                    // 世代が捕獲時点と一致する場合のみ書く。不一致なら別の hold
                    // が既に開始しているということであり、このループは即座に
                    // 打ち切る（override 書き込みはおろか、以後の IMC write も
                    // 行わない — 対象ウィンドウ/hold が既に自分のものではない）。
                    let extend_result = crate::with_app(|runtime| {
                        runtime.platform.output.extend_confirm_gate_override(
                            owner_gen,
                            hook::current_tick_ms()
                                + crate::tuning::SHIFT_CONV_GUARD_RELEASE_CONFIRM_MS,
                        )
                    });
                    let still_owner = extend_result.unwrap_or_else(|| {
                        // `with_app` の再入は起きないはずだが（この呼び出しは
                        // await 前・他の with_app のネスト無し）、万一 None が
                        // 返った場合に沈黙で猶予が更新されないと BUG-49 が
                        // 無警告で再発するため、痕跡を残す。
                        tracing::warn!(
                            "[shift-conv-guard] 復元リトライ #{attempt}: with_app 再入 \
                             (None) により override 更新をスキップ"
                        );
                        false
                    });
                    if !still_owner {
                        tracing::debug!(
                            "[shift-conv-guard] 復元リトライ #{attempt}: 新しい hold が \
                             開始された (gen 不一致) ため中断"
                        );
                        notify_done(&mut done_token, ReleaseReason::NotOwner);
                        return;
                    }
                    let outcome =
                        crate::ime::set_ime_conv_for_target(target, Some(target_conv), || {
                            crate::with_app(|runtime| {
                                runtime.platform.output.ime_mode_focus_gen.get()
                            })
                            .unwrap_or_else(|| focus_gen.next())
                        })
                        .await;
                    match outcome {
                        crate::ime::ActuationOutcome::Written => {
                            if let Some(ticket) = r1_ticket.take() {
                                // ADR-245 追補 2 R1: 160ms のスリープの前に開閉を読み直して記録する。記録 → 札の通知の順
                                // (通知を記録より先に走らせない。M-3')。
                                let reason = observe_after_restore_write(ticket).await;
                                notify_done(&mut done_token, reason);
                            }
                        }
                        crate::ime::ActuationOutcome::Failed => {
                            tracing::warn!("[shift-conv-guard] conv 復元 write #{attempt} 失敗");
                            // R2 の札は 160ms のスリープをまたいで持たない(R1 は後の試行の最初の Written で行う)。
                            notify_done(&mut done_token, ReleaseReason::FirstWriteFailed);
                        }
                        crate::ime::ActuationOutcome::Aborted(reason) => {
                            // GenStale はこの直前の still_owner チェックとほぼ同じ条件
                            // （ime_mode_focus_gen と shift_conv_guard_gen は同一イベントで
                            // 同時に bump される）だが、念のための多重防御として残す。
                            // TargetMoved は capture 後にフォーカスだけが動いた
                            // （gen 更新が伴わない）ケースの検知。どちらも同じ
                            // capture 済み target のまま次の試行を続ける（write は冪等）。
                            tracing::warn!(
                                "[shift-conv-guard] conv 復元 write #{attempt}: Aborted({reason:?})"
                            );
                            notify_done(&mut done_token, ReleaseReason::FirstWriteFailed);
                        }
                    }
                    win32_async::sleep_ms(RETRY_INTERVAL_MS).await;
                    // opus レビュー指摘（2026-08-08）: write は capture 済み target に
                    // 固定したのに、打ち切り判定の read だけライブクエリのままだと
                    // write 先と read 先が別ウィンドウになりうる（write が Aborted
                    // でフォーカスが別窓 B へ移っていた場合、ライブ read は B の
                    // conv を読んで「NATIVE 確認 → 復元完了」と誤判定し、A の復元を
                    // 打ち切ってしまう）。read も同じ target（write と同一 hwnd）を
                    // 使う。
                    let conv = crate::ime::get_ime_conv_for_target(target, 10).await;
                    if let Some(c) = conv {
                        if c & crate::imm::IME_CMODE_NATIVE != 0 {
                            tracing::debug!(
                                "[shift-conv-guard] conv=0x{c:08X} NATIVE 確認 (#{attempt}) → 復元完了"
                            );
                            // 復元完了。confirm-gate は通常どおり
                            // `is_native_ready()` で即座に解決するため override は
                            // もう不要 — 次回無関係な hold まで残らないよう戻す
                            // （ただし自分がまだ所有者の場合のみ。既に次の hold が
                            // 始まっていればそちらの override を壊してはならない）。
                            let _ = crate::with_app(|runtime| {
                                runtime
                                    .platform
                                    .output
                                    .clear_confirm_gate_override(owner_gen);
                            });
                            return;
                        }
                    }
                }
                tracing::warn!(
                    "[shift-conv-guard] conv 復元 {MAX_TRIES} 回で NATIVE 未確認のまま終了"
                );
                // 復元が最終的に失敗した場合は override を解除し、通常の安全弁
                // （IMC 未確認なら give-up latch）へ戻す。延長したまま放置すると
                // 本当に IMC が読めない環境でも give-up が永久に立たなくなる。
                // 世代が一致する場合のみ（次の hold の override を壊さない）。
                let _ = crate::with_app(|runtime| {
                    runtime
                        .platform
                        .output
                        .clear_confirm_gate_override(owner_gen);
                });
            });
        } else {
            // `ActiveImeKind` は GoogleJapaneseInput/MicrosoftIme の2値のみ
            // （tsf/observer.rs）。この else は「MicrosoftIme ではない」＝GJI を
            // 意味する（was_toggle_active は上の `if !was_toggle_active` で
            // 既に除外済み）。3値目が将来追加された場合は debug ビルドで検知する。
            debug_assert_eq!(
                active_ime_kind,
                crate::tsf::observer::ActiveImeKind::GoogleJapaneseInput,
                "ActiveImeKind に想定外のバリアントが追加された可能性がある"
            );
            if !self.kp_send_gji_restore_exit(prepend_synthetic_shift_up) {
                return;
            }
        }

        self.apply_input_mode_correction(
            InputModeState::AssumedRomaji {
                reason: awase::engine::AssumedReason::UserHalfWidthAlnumToggleOff,
            },
            crate::state::ime_event::InputModeApplyStrategy::UserHalfWidthAlnumToggle,
            now_tick,
        );
    }

    /// Effects の実行（フックからキューに委譲）
    ///
    /// `profile`/`physical`（物理 IME キーを OS に届けるかの配送判断、Decision とは
    /// 独立）は呼び出し元（`kp_run_inner`）が KeyInput journal 記録と共有するため
    /// 既に確定済みの値を受け取る（BUG-90 調査: 以前はここで独立に再計算しており
    /// journal 記録値との理論上の乖離窓があった）。判断ロジック自体は
    /// `PhysicalKeyDisposition::plan` のドキュメントコメント参照:
    /// - Imm32Unavailable (Chrome/Edge) / TsfNative (WezTerm/Windows Terminal) で GJI/MS-IME
    ///   が actuate する場合: KeyDown は shadow_toggle 発火時のみ Suppress。KeyUp は `plan()` 上は常に
    ///   Suppress だが、直前に `kp_latch_keyup_to_keydown_disposition` が最初の KeyDown の配送に揃える。
    ///   awase 自身が apply-ime で VK_IME_ON/OFF 等を SendInput 済みなので物理キーを
    ///   届けると二重制御になる（TsfNative + GJI の実例: BUG-46）。
    /// - ImmCross (LINE/Qt): Down/Up 共に Suppress。set_ime_open_cross_process で IME 制御済み。
    fn kp_stage_execute(
        &mut self,
        decision: awase::engine::Decision,
        event: &RawKeyEvent,
        profile: crate::focus::class_names::AppImeProfile,
        physical: crate::runtime::PhysicalKeyDisposition,
    ) -> CallbackResult {
        if let Some(reason) = physical.suppress_reason(event, profile) {
            tracing::debug!(
                "[{reason}] key suppress vk={:#04x} {:?} (physical disposition)",
                event.vk_code,
                event.event_type
            );
        }

        // F2 (VK_DBE_HIRAGANA) KeyDown: cold 化・GjiFsm 通知（`composition_native_f2_down`）。
        // 物理 F2 は常に Allow（BUG-173）。awase は代わりの `VK_IME_ON` を送らない。
        // A5/A6（Opus レビュー）: auto-repeat では cold 化を繰り返さない。F2 を親指キーに
        // 割り当てている構成では NICOLA の同時打鍵入力であって IME モードキーではない（BUG-115）。
        if event.vk_code == crate::vk::VK_DBE_HIRAGANA
            && matches!(event.event_type, KeyEventType::KeyDown)
            && !event.was_down
            && !crate::gji_charset_autodetect::is_configured_thumb_key(event.vk_code)
        {
            self.platform.composition_native_f2_down();
        }

        self.kp_stage_kana_lock_warn(&decision);

        let result = self.executor.execute_from_hook(
            &mut self.platform,
            &mut self.platform_state.ime,
            decision,
            event,
            physical,
        );
        // sync path の outcome を on_ime_apply_complete（B+C+D+E）に渡す。
        // Filter mode では IME effects がキューへ委譲されるため通常は空。
        self.dispatch_outcomes(result.sync_outcomes);

        if result.has_pending {
            post_to_main_thread(WM_EXECUTE_EFFECTS);
        }

        result.callback
    }

    /// VK/TSF の romaji 送信直前に OS のかな入力ロックを読む。
    fn kp_stage_kana_lock_warn(&mut self, decision: &awase::engine::Decision) {
        if !decision_contains_romaji_send(decision) {
            return;
        }

        let before = self.kana_lock_hysteresis.streak();
        // SAFETY: key pipeline は Runtime のメッセージループスレッド上で実行される。
        let reading = unsafe { crate::observer::kana_lock::read_kana_lock() };
        let action = self.kana_lock_hysteresis.observe(reading);
        let after = self.kana_lock_hysteresis.streak();
        if streak_side(before) != streak_side(after) {
            tracing::debug!("[kana-lock] streak transition: {before:?} -> {after:?}");
        }

        match action {
            WarnAction::None => {}
            WarnAction::Warn => {
                // SAFETY: 診断ログ用の読み取りのみ。メッセージループスレッド上で呼ぶ。
                let fg_class = unsafe { crate::observer::kana_lock::foreground_class_name() };
                tracing::warn!(
                    "[kana-lock] OS かな入力ロックを検知しました \
                     (reading={reading:?} streak={after:?} fg_class={fg_class})"
                );
                post_to_main_thread(WM_KANA_LOCK_WARNING_CHANGED);
            }
            WarnAction::ClearWarned => {
                tracing::warn!("[kana-lock] OS かな入力ロック解除を検知しました");
                post_to_main_thread(WM_KANA_LOCK_WARNING_CHANGED);
            }
        }
    }
}

fn decision_contains_romaji_send(decision: &awase::engine::Decision) -> bool {
    let effects = match decision {
        awase::engine::Decision::PassThrough => return false,
        awase::engine::Decision::PassThroughWith { effects }
        | awase::engine::Decision::Consume { effects } => effects,
    };
    effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::Input(InputEffect::SendKeys(actions)) if actions_contain_romaji(actions)
        )
    })
}

fn actions_contain_romaji(actions: &[KeyAction]) -> bool {
    actions.iter().any(|action| match action {
        // Char/KeySequence/Romajiに加えKeyも対象にする: `.yab`配列定義外のキーは
        // nicola_fsm::resolve_pending_char_as_single が Key(vk_code) にフォール
        // バックし、これも send_keys 経由で生VK押下として送信される(output/mod.rs)。
        // ROMANビットが落ちていれば同じくJISかな解釈の対象になるため、KeyUp/
        // CtrlChord/SpecialKey/Suppress とは違いサンプリング対象に含める。
        KeyAction::Char(_)
        | KeyAction::KeySequence(_)
        | KeyAction::Romaji(_)
        | KeyAction::Key(_) => true,
        KeyAction::Sequence(items) => actions_contain_romaji(items),
        _ => false,
    })
}

const fn streak_side(streak: KanaLockStreak) -> Option<bool> {
    match streak {
        KanaLockStreak::None => None,
        KanaLockStreak::Off(_) => Some(false),
        KanaLockStreak::On(_) => Some(true),
    }
}

/// フォーカスプローブの IME 更新抑制シグナルをまとめた値
///
/// shadow_grace は probe_admission の FocusEpoch 照合に置き換え済みのため
/// このフラグには含まれない。
struct FocusProbeGraceFlags {
    gji_grace_active: bool,
    gji_idle_ms: u64,
}

/// ADR-245 追補 2 R1: 復元の書き込みが最初に `Written` を返した直後に、A の開閉を読み直して記録する。
///
/// floor(これ以前に始まった ImmCrossProbe の読みを棄却する下限)を立ててから読み、FocusProbe の ImmCrossProbe と同じ経路
/// (`record_imm_cross_probe_observation`、ImmCrossProbe/High)で記録する。R1 自身の記録は floor を通さない。
/// 戻り値は完了の札の通知の理由: 記録できたときだけ `Observed`、`ime_on` が読めなければ `ReadNone`、admission の棄却や
/// `with_app` の再入で記録に届かなければ `Rejected`。
async fn observe_after_restore_write(
    ticket: crate::state::probe_admission::ImmLikeTicket,
) -> ReleaseReason {
    let floor_at = crate::state::TickMs(hook::current_tick_ms());
    let _ = crate::with_app(|runtime| {
        runtime
            .platform
            .output
            .resume_restore_floor
            .set(Some(floor_at));
    });
    let read_started = crate::state::TickMs(hook::current_tick_ms());
    let snap = crate::ime::read_ime_state_full_async().await;
    let mut reason = ReleaseReason::Rejected;
    let _ = crate::with_app(|app| {
        let Some(open) = snap.ime_on else {
            reason = ReleaseReason::ReadNone;
            tracing::info!("[ImmCrossProbe/resume] ime_on=None (読めず、記録なし)");
            return;
        };
        let recorded = crate::probe_rejection_stats::admit_epoch_in_app(
            app,
            ticket,
            "[ImmCrossProbe/resume] epoch rejected (focus changed since restore)",
            |app, accepted| {
                app.record_imm_cross_probe_observation(&snap, open, read_started, accepted, true);
            },
        );
        if recorded.is_some() {
            reason = ReleaseReason::Observed;
        }
    });
    reason
}

impl FocusProbeGraceFlags {
    const fn any(&self) -> bool {
        self.gji_grace_active
    }

    const fn primary_reason() -> &'static str {
        "gji-io"
    }
}

const fn compute_focus_probe_grace(
    now_ms: u64,
    gji_last_io_ms: u64,
    last_focus_change_ms: u64,
) -> FocusProbeGraceFlags {
    let gji_active_after_focus = gji_last_io_ms > 0 && gji_last_io_ms >= last_focus_change_ms;
    let gji_idle_ms = if gji_last_io_ms > 0 {
        now_ms.saturating_sub(gji_last_io_ms)
    } else {
        u64::MAX
    };
    let gji_grace_active =
        gji_active_after_focus && gji_idle_ms < crate::tuning::GJI_SETTLE_GRACE_MS;

    FocusProbeGraceFlags {
        gji_grace_active,
        gji_idle_ms,
    }
}

#[expect(clippy::option_if_let_else)]
fn build_ime_on_suffix(
    probe_ime_on: Option<bool>,
    suppressed_reason: Option<&'static str>,
    signals: &FocusProbeGraceFlags,
    probe_age_ms: u64,
    used_shadow_fallback: bool,
) -> String {
    if let Some(reason) = suppressed_reason {
        let detail = match reason {
            "gji-io" => format!("gji-io:{}ms", signals.gji_idle_ms),
            _ => format!("shadow:{probe_age_ms}ms"),
        };
        format!("(suppressed:{detail})")
    } else if probe_ime_on.is_none() && used_shadow_fallback {
        "(shadow)".to_string()
    } else if probe_ime_on.is_none() {
        "(stale)".to_string()
    } else {
        String::new()
    }
}

impl Runtime {
    /// FocusProbe 系の guard 解除（`reset_detect_state`）を条件付きで呼ぶ共通ヘルパー。
    ///
    /// `plan_focus_probe` の `Record`/`NotObservable` アーム（ADR-106 決定2、BUG-92）
    /// はどちらも「effective open とみなせるなら guard を解除する」という同じ
    /// パターンを持つが、条件式自体は異なる（前者は観測値 `effective.get()`、
    /// 後者は観測できないため shadow 値 `probe.is_japanese_ime && shadow_on`）
    /// ため、呼び出し側（`plan_focus_probe`）で条件を評価してから `release_guard`
    /// として渡す（PR 109 コードレビュー指摘3）。
    fn release_detect_state_guard_if(&mut self, should_reset: bool) {
        if should_reset {
            self.platform_state.ime.reset_detect_state();
        }
    }
}

impl Runtime {
    /// read_ime_state_fast_async の結果を self に適用する（with_app 内で呼ぶ）。
    /// kp_stage_focus_probe の旧同期ロジックを async 完了後に実行する版。
    // FocusProbe 完了後の belief 適用は分岐が本質的に多い。分割・引数構造体化は
    // 挙動変更リスクが高いため複雑度・引数数の警告のみ抑制する。
    #[expect(clippy::needless_pass_by_value)]
    #[expect(clippy::cognitive_complexity)]
    #[allow(clippy::too_many_arguments)]
    fn apply_focus_probe(
        &mut self,
        probe: crate::ime::FastImeProbeResult,
        probe_started_ms: u64,
        gji_last_io_ms: u64,
        last_focus_change_ms: u64,
        shadow_on: bool,
        active_ime_kind: crate::tsf::observer::ActiveImeKind,
        accepted: crate::state::probe_admission::AcceptedObservation,
    ) {
        // epoch 照合は呼び出し元 (kp_stage_focus_probe の with_app 内) で完了済み。
        // ここではキャプチャ済みの AcceptedObservation をそのまま使う。

        let now_tick_ms = crate::state::TickMs(hook::current_tick_ms());
        let probe_age_ms = now_tick_ms.saturating_sub(probe_started_ms);
        let ime_on_before_probe = self.platform_state.ime.effective_open();

        let now_ms = now_tick_ms.0;
        let signals = compute_focus_probe_grace(now_ms, gji_last_io_ms, last_focus_change_ms);

        // スリープ復帰後など grace 期間中は read_ime_state_fast が一時的に
        // is_japanese_ime=false を返すことがある。
        // false へのダウングレードは grace active 中は行わない（true はいつでも更新）。
        if probe.is_japanese_ime || !signals.any() {
            self.platform_state
                .ime
                .set_is_japanese_ime(probe.is_japanese_ime);
        }

        let current_profile = self.platform.current_app_profile();
        // ADR-106 決定2: 観測できない状況（TsfNative/Imm32Unavailable、または probe 自体が
        // ime_on=None を返した場合）を bool へ潰さず型で運ぶ。`probe_ime_on` はログ表示
        // 専用の派生値であり、書き込み経路には使わない（下の match が Read/NotObservable
        // で完全に分岐する）。
        let status = FocusProbeOpenStatus::classify(probe.ime_on, current_profile);
        let probe_ime_on: Option<bool> = match status {
            FocusProbeOpenStatus::Read(v) => Some(v.get()),
            FocusProbeOpenStatus::NotObservable(_) => None,
        };
        if probe.ime_on.is_some() && probe_ime_on.is_none() {
            tracing::debug!(
                "FocusProbe: profile={current_profile:?} は IMM32 open status 非対応のため \
                 probe.ime_on={:?} を破棄",
                probe.ime_on
            );
        }

        // TsfNative/Imm32Unavailable では open status を信用しない。
        let used_shadow_fallback =
            matches!(status, FocusProbeOpenStatus::NotObservable(_)) && probe.is_japanese_ime;

        // PR 109 コードレビュー指摘3: 決定ロジックは `state::focus_probe_plan::
        // plan_focus_probe`（挙動不変抽出、Linux で全数テスト済み）へ切り出した。
        // ここは決定結果（`FocusProbeEffect`）を見て実際に書き込むだけの薄い
        // インタプリタ。NotObservable アームの背景（ADR-106 決定2、BUG-92:
        // shadow fallback の observation laundering を型で閉じた話）は
        // `plan_focus_probe`/`focus_probe_plan.rs` 側のドキュメントを参照。
        let suppressed_reason: Option<&'static str> = match plan_focus_probe(
            status,
            probe.is_japanese_ime,
            signals.any(),
            FocusProbeGraceFlags::primary_reason(),
            shadow_on,
        ) {
            FocusProbeEffect::Record {
                effective,
                release_guard,
            } => {
                self.release_detect_state_guard_if(release_guard);
                self.platform_state
                    .ime
                    .write_focus_probe(effective, now_tick_ms, accepted);
                None
            }
            FocusProbeEffect::Suppressed { reason } => Some(reason),
            FocusProbeEffect::NotObservable { release_guard } => {
                // TsfNative/Imm32Unavailable: IMM32 非対応のため観測できない
                // （ADR-106 決定2、BUG-92: shadow fallback の observation
                // laundering を型で閉じた話。決定ロジック自体は
                // `state::focus_probe_plan::plan_focus_probe` 側を参照）。
                self.release_detect_state_guard_if(release_guard);
                None
            }
        };

        // TsfNative フォーカス復帰時: conv mode を読んで ConvModeMgr（warmup 用）と
        // prev_conversion_mode を更新する。
        //
        // 【belief は更新しない】フォーカス変更直後に読んだ conv 値は、そのウィンドウの
        // 「たまたまの残留状態」であり、ユーザーが今このモードを望んでいるという signal
        // ではない（ALT+TAB でウィンドウを切り替えただけで、以前そのウィンドウが JIS かな
        // 等の状態で放置されていた場合、fresh read でそれを拾って belief をひらがな/ローマ字
        // から巻き戻してしまうバグの温床だった）。同一ウィンドウ内でタスクバーからモードを
        // 変更した場合は idle-conv-check（TYPING_IDLE_MS 経過後の次キー入力で発火）が
        // 正当なユーザー操作として拾うため、そちらに一本化する。
        if self
            .platform
            .current_app_profile()
            .is_effectively_tsf_native(self.platform.focus.class_name())
            && probe.is_japanese_ime
        {
            let in_flight = self.platform.output_in_flight_ms();
            // cold start: ROMAN ビットが信頼できないためスキップ
            if in_flight != u64::MAX {
                // BUG-34 横展開 C: この読み取りは apply_focus_probe 内で完全に同期
                // （直前・直後に await 点が無い）なため、conv_mutation_seq のような
                // spawn-to-apply 型の fence を足す意味はない（比較対象となる
                // 「spawn 時と apply 時」の間に何も起こり得ない）。一方で
                // SendMessageTimeoutW ベースの同期呼び出しであることは変わらないため、
                // Step0-c の SendHealth ブレーカで直近 slow 判定後は発行を見送る。
                //
                // 【完全な修正を見送った理由】この読み取りを probe の await と
                // 並行実行（join）に切り出せば、より応答性の良い設計にできる
                // （round-2 premortem の C 是正案）。ただしその場合は
                // ImmLikeTicket/focus-epoch 照合を新タスクにも引き継がせる必要があり
                // （既存の epoch fence を落とす退行を避けるため）、実機ソーク無しに
                // ここだけ先走ると新しい race を作り込む恐れがある。E-prep
                // （open_chain.rs::fallback_write）と同じ理由で、今回は見送る。
                if crate::send_health::blocking_allowed(hook::current_tick_ms()) {
                    // SAFETY: メッセージループスレッドから呼ぶ。10ms タイムアウト。
                    if let Some(conv) =
                        unsafe { crate::ime::get_ime_conversion_mode_raw_timeout(10) }
                    {
                        // ADR-106 決定4: この読み取りは完全に同期（await 点無し）なので、
                        // 観測の fence（= FocusProbe admission 済みの accepted.fence、
                        // ADR-106 決定3）は「現在」と常に一致する——将来
                        // focus-conv-check を非同期化する際も、observe() の
                        // monotonic guard がそのまま効くようにするための前提工事。
                        self.platform.output.conv_mode.observe(
                            crate::state::conv_mode::ConvObservation {
                                mode: awase::engine::ConvMode::from_u32(conv),
                                read_at: now_tick_ms,
                                fence: accepted.fence,
                                source: crate::state::conv_mode::ConvReadSource::FocusCheck,
                            },
                            accepted.fence,
                        );
                        self.platform_state.ime.set_prev_conversion_mode(Some(conv));
                        tracing::debug!(
                            "[focus-conv-check] TsfNative: conv=0x{conv:08X} 読み取り（belief 更新なし、\
                             フォーカス変更直後の値はユーザー意図の signal ではないため idle-conv-check に一任）"
                        );
                    }
                } else {
                    // warn: バグ報告に添付する awase.log（info レベル既定）に残す
                    // ため。BUG-34 横展開の切り分け材料。
                    tracing::warn!(
                        "[focus-conv-check] SendHealth degrade で conv 読み取りを見送り"
                    );
                }
            }
        }

        // ImmCross アプリ（Qt/LINE 等）: FocusProbe は hwndFocus（真の top-level
        // ウィンドウとは限らない、BUG-91 参照）の IMC を読むが、
        // GJI 使用時は child hwnd と IME 状態が異なる場合がある（Qt の IME コンテキスト分割）。
        // read_ime_state_full_async で child hwnd を正確に読み、High confidence 観測として記録する。
        // これにより FocusProbe (Low) が誤って false を返しても derive_any() で正しく上書きされる。
        //
        // エポック/hwnd 照合: FocusProbe の admit() 済み値を引き継ぐ（ADR-106 決定3）。
        // apply_focus_probe の呼び出し前に admission を通過しているため
        // accepted.fence は現在の値と等しいことが保証済み。
        if matches!(
            self.platform.current_app_profile(),
            crate::focus::classify::AppImeProfile::Standard,
        ) && probe.is_japanese_ime
        {
            let ticket = crate::state::probe_admission::ImmLikeTicket {
                fence: accepted.fence,
            };
            win32_async::spawn_local(async move {
                // 読み取りの**開始時刻**を観測の時刻にする（レビュー指摘A-M2）。await の後に取ると、最大300msの
                // 不応答窓を挟んだ場合に「届いた時刻」になり、打鍵直後（IMEがキーを処理する前）の古い読み取りが
                // 予測の fence（`KEY_EFFECT_SETTLE_MS`）を通過して予測を誤って照合・上書きする。OsPoll 経路と同じ規律。
                let read_started = crate::state::TickMs(hook::current_tick_ms());
                // SAFETY: read_ime_state_full_async は offload 済み — メインスレッド不要。
                let snap = crate::ime::read_ime_state_full_async().await;
                if let Some(open) = snap.ime_on {
                    let _ = crate::with_app(|app| {
                        // ADR-245 追補 2 R1: 復元の書き込みの前に始まった読みは、書き込み前の状態(閉・英数)を見うる。
                        // R1 の記録より後に着いて同じ枠を上書きしないよう棄却する(floor が無ければ従来どおり)。
                        if crate::state::resume_observation::read_predates_restore_write(
                            read_started,
                            app.platform.output.resume_restore_floor.get(),
                        ) {
                            tracing::debug!(
                                "[ImmCrossProbe] 復元の書き込みより前に始まった読みを棄却 (R1 floor)"
                            );
                            return;
                        }
                        crate::probe_rejection_stats::admit_epoch_in_app(
                            app,
                            ticket,
                            "[ImmCrossProbe] epoch rejected (focus changed since probe spawn)",
                            |app, inner_accepted| {
                                app.record_imm_cross_probe_observation(
                                    &snap,
                                    open,
                                    read_started,
                                    inner_accepted,
                                    false,
                                );
                            },
                        );
                    });
                }
            });
        }

        let ime_on_after_probe = self.platform_state.ime.effective_open();
        let input_mode_after_probe = self.platform_state.ime.input_mode();
        let ime_on_suffix = build_ime_on_suffix(
            probe_ime_on,
            suppressed_reason,
            &signals,
            probe_age_ms,
            used_shadow_fallback,
        );

        let gji_fields =
            if active_ime_kind == crate::tsf::observer::ActiveImeKind::GoogleJapaneseInput {
                format!(
                    " gji_io={}ms sig2={}",
                    if signals.gji_idle_ms == u64::MAX {
                        "never".to_string()
                    } else {
                        signals.gji_idle_ms.to_string()
                    },
                    signals.gji_grace_active,
                )
            } else {
                String::new()
            };
        tracing::info!(
            "FocusProbe +{}ms: ime_on={}{} mode={:?} [ime={:?}{}]",
            probe_age_ms,
            ime_on_after_probe,
            ime_on_suffix,
            input_mode_after_probe,
            active_ime_kind,
            gji_fields,
        );

        match suppressed_reason {
            Some(reason) => tracing::debug!(
                "FocusProbe: imc_open=false を抑制 (reason={reason}) — Engine deactivation を防止"
            ),
            None if used_shadow_fallback => tracing::debug!(
                "FocusProbe: TsfNative/Imm32Unavailable — 観測不能のため記録は行わず、shadow 値 \
                 {shadow_on} を guard 解除判定にのみ使用 [probe_age={probe_age_ms}ms]"
            ),
            None if probe.ime_on.is_none() => tracing::warn!(
                "FocusProbe: ime_on 未検出 — stale値 {ime_on_before_probe} \
                 [probe_age={probe_age_ms}ms]",
            ),
            None => {}
        }
    }
}

#[cfg(test)]
// `FocusProbeOpenStatus::classify` の分岐固定のみ。`classify` 後の副作用（何を
// 記録し、いつ guard を解除するか）は `state::focus_probe_plan::plan_focus_probe`
// 側が担当し、そちらの7テストで固定している（PR 109 コードレビュー指摘3）。
mod tests {
    use super::*;
    use crate::focus::class_names::AppImeProfile;
    use awase::engine::Decision;

    #[test]
    fn focus_probe_open_status_is_not_observable_for_imm32_unavailable() {
        assert!(matches!(
            FocusProbeOpenStatus::classify(Some(false), AppImeProfile::Imm32Unavailable),
            FocusProbeOpenStatus::NotObservable(AppImeProfile::Imm32Unavailable)
        ));
    }

    #[test]
    fn focus_probe_open_status_is_not_observable_for_tsf_native() {
        assert!(matches!(
            FocusProbeOpenStatus::classify(Some(false), AppImeProfile::TsfNative),
            FocusProbeOpenStatus::NotObservable(AppImeProfile::TsfNative)
        ));
    }

    #[test]
    fn focus_probe_open_status_is_not_observable_for_input_relay() {
        assert!(matches!(
            FocusProbeOpenStatus::classify(Some(true), AppImeProfile::InputRelay),
            FocusProbeOpenStatus::NotObservable(AppImeProfile::InputRelay)
        ));
    }

    #[test]
    fn focus_probe_open_status_is_read_for_standard() {
        let status = FocusProbeOpenStatus::classify(Some(false), AppImeProfile::Standard);
        let FocusProbeOpenStatus::Read(value) = status else {
            panic!("expected Read, got {status:?}");
        };
        assert!(!value.get());
    }

    #[test]
    fn focus_probe_open_status_is_not_observable_when_probe_returns_none_even_for_standard() {
        // Standard は can_use_imm32_cross_process()==true だが、probe 自体が
        // ime_on=None を返す（未フォーカス等）場合は NotObservable になる。
        assert!(matches!(
            FocusProbeOpenStatus::classify(None, AppImeProfile::Standard),
            FocusProbeOpenStatus::NotObservable(AppImeProfile::Standard)
        ));
    }

    fn send_keys_decision(actions: Vec<KeyAction>) -> Decision {
        Decision::consumed_with(
            [Effect::Input(InputEffect::SendKeys(actions))]
                .into_iter()
                .collect(),
        )
    }

    #[test]
    fn decision_contains_romaji_send_for_char_romaji_and_key_sequence() {
        use awase::types::VkCode;

        for action in [
            KeyAction::Char('な'),
            KeyAction::Romaji(String::from("na")),
            KeyAction::KeySequence(String::from("1")),
            // .yab配列定義外のキーはnicola_fsm::resolve_pending_char_as_singleが
            // Key(vk_code)にフォールバックし、これも生VK押下として送信される
            // (JISかな解釈の対象になりうる)。
            KeyAction::Key(VkCode(0x41)),
        ] {
            assert!(decision_contains_romaji_send(&send_keys_decision(vec![
                action
            ])));
        }
    }

    #[test]
    fn decision_contains_romaji_send_recurses_into_sequence() {
        let decision = send_keys_decision(vec![KeyAction::Sequence(vec![KeyAction::Char('な')])]);
        assert!(decision_contains_romaji_send(&decision));
    }

    #[test]
    fn decision_contains_romaji_send_ignores_non_romaji_vk_actions() {
        use awase::types::{SpecialKey, VkCode};

        for action in [
            KeyAction::SpecialKey(SpecialKey::Enter),
            KeyAction::KeyUp(VkCode(0x41)),
            KeyAction::CtrlChord(VkCode(0x41)),
            KeyAction::Suppress,
        ] {
            assert!(!decision_contains_romaji_send(&send_keys_decision(vec![
                action
            ])));
        }
    }
}
