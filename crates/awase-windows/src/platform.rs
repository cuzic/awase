#![allow(unsafe_code)]
// Win32 API 呼び出しに unsafe が必須(lib.rsのクレート全体allowから個別移管、Task #9)
//! Windows 実装の `PlatformRuntime`。
//!
//! `Output`, `SystemTray`, フォーカス検出フィールド群, `Win32Timer` を束ね、
//! `PlatformRuntime` トレイトを実装する。

use std::time::Duration;

use awase::platform::{PlatformRuntime, TsfComposition};
use awase::types::{KeyAction, RawKeyEvent};

use crate::focus::class_names::AppImeProfile;
use crate::focus::classifier::ImmCapability;
use crate::focus::tracker::FocusTracker;
use crate::output::Output;
use crate::timer::Win32Timer;
use crate::tray::SystemTray;

use crate::state::event_origin::Generation;
use crate::state::ConvModeAuthority;

/// Windows 固有のプラットフォーム実装
pub struct WindowsPlatform {
    pub output: Output,
    pub tray: SystemTray,
    pub timer: Win32Timer,
    /// フォーカス追跡の全状態（ウィンドウ情報・判定キャッシュ・IME キャッシュ等）。
    pub(crate) focus: FocusTracker,
    stamper: crate::journal::JournalStamper,
    pending_journal_entries: Vec<crate::journal::JournalEnvelope>,
    active_tsf_probe_started_ms: Option<(u64, u64)>,
    probe_tick_index: u32,
    suppressed_probe_ticks: u32,
    suppressed_literal_confirms: u16,
    pending_literal_vk: Option<PendingLiteralVk>,
    /// ADR-227: give-up の証拠の判定(純粋)と、runtime が取り出すまでの 1 件。
    giveup_tracker: crate::tsf::literal_facts::GiveUpTracker,
    pending_giveup: Option<crate::tsf::literal_facts::GiveUpEvidence>,
    /// ADR-258 段階0: 1回目の literal 疑いの証拠(runtime が journal に記録するだけ。arm しない)。
    pending_first_literal: Option<crate::tsf::literal_facts::FirstLiteralEvidence>,
    /// ADR-293 10節step4: direct actuationの宛先(`(tid, pid, cmd_window_handle)`)。
    /// `runtime/mozc_shm_shadow.rs`がversion 6ブロックを読むたびに
    /// `set_mozc_direct_readiness`で更新する(読まなかった・`cmd_window_handle == 0`の
    /// ときは`None`)。`mozc_direct_target()`が`mozc_target()`と同じ`(tid,pid)`かを
    /// 照合してから使う——フォーカスが変わった直後、古いスレッド宛の値を誤って使わない。
    mozc_direct: Option<(u32, u32, u64)>,
    /// ADR-293 10節step6(拒否時の収束): `report_mozc_shm`が`classify_own_request`の
    /// `ConsumedUnusable`(ackの`Rejected`、**一時的な拒否**)を見た`(tid,pid)`。
    /// `mozc_direct_target()`はこの対象と一致する間`None`を返す
    /// (`decide_chain`/`mechanism_applicable`がMozcDirectを使わなくなる)。
    /// `mark_mozc_direct_unusable`で立て、次のフォーカス変更(`mozc_shm_shadow.rs`の
    /// `focus_changed`)で`clear_mozc_direct_unusable`が解除する。
    ///
    /// **一時的な拒否(ack `Rejected`)専用**(Opusレビュー`opus-review-step2to6` M5)。
    /// 「ackが一度も来ない(経路自体が死んでいる)」場合は`mozc_direct_circuit_broken`
    /// (プロセス全体、round2 R2-2)を使う——両者を同じフラグで扱うと、名前の不一致等で
    /// 経路が死んでいる場合もフォーカス変更のたびに再試行→2秒Held→失敗、を繰り返して
    /// しまう(1回ごとに操作1回分の損失)。
    mozc_direct_unusable_for: Option<(u32, u32)>,
    /// ADR-293 10節step6(Opusレビュー`opus-review-step2to6` M5→round2 R2-2):
    /// 「nonce有りの送信にackが一度も来ないままcap超過」をプロセス全体の回路遮断として
    /// 持つ(窓の`(tid,pid)`単位ではない)。round1は`(tid,pid,cmd_window_handle)`の
    /// 単一スロットで持っていたが、窓A→窓B→窓Aのように複数の窓を行き来すると
    /// 新しいマークが前のマークを上書きしてしまい、行き来するたびに「使用可能→2秒Held→
    /// 失敗→使用不可」を繰り返して操作を失い続ける事故が起きていた(round2 R2-2)。
    /// 名前の不一致やワイヤー不一致のような原因はプロセス全体に効くので、
    /// プロセス全体で止めるほうが原因に合っている。
    ///
    /// round2 R2-3: 解除は`cmd_window_handle`の変化ではなく、forkからの本物のack
    /// (`last_cmd_nonce`が`hook::last_issued_direct_actuation_nonce()`と一致、結果を
    /// 問わない)を1回でも観測したときに行う——「経路が生きている証拠」を見た時点で
    /// 遮断する理由が消えるため。`cmd_window_handle`の変化だけを解除条件にすると、
    /// Mozcが単に遅かっただけ(cap直後に本物のackが`Applied`で届く)の場合でも、
    /// そのアプリのプロセスが終わるまで永久にMozcDirectを使わなくなってしまう。
    mozc_direct_circuit_broken: bool,
}

#[derive(Debug, Clone, Copy)]
struct PendingLiteralVk {
    cold_seq: u64,
    vk: u16,
    idx: u16,
    last_idx: u16,
    target: crate::tsf::literal_facts::DetectTarget,
    sent_at_ms: u64,
}

impl std::fmt::Debug for WindowsPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsPlatform").finish_non_exhaustive()
    }
}

impl WindowsPlatform {
    // ── コンストラクタ ────────────────────────────────────────────────────────

    /// `WindowsPlatform` を構築する。
    ///
    /// conv mode 権限の初期値は `Output::conv_mutation_allowed`（`false`）が保持する。
    /// 初期化後の権限変更は `set_conv_mode_authority()` 経由で行うこと。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        output: Output,
        tray: SystemTray,
        timer: Win32Timer,
        focus: FocusTracker,
        stamper: crate::journal::JournalStamper,
    ) -> Self {
        let sent_input_stamper = stamper.clone();
        crate::win32::install_sent_input_stamp_source(Box::new(move || {
            sent_input_stamper.reserve()
        }));
        Self {
            output,
            tray,
            timer,
            focus,
            stamper,
            pending_journal_entries: Vec::new(),
            active_tsf_probe_started_ms: None,
            probe_tick_index: 0,
            suppressed_probe_ticks: 0,
            suppressed_literal_confirms: 0,
            pending_literal_vk: None,
            giveup_tracker: crate::tsf::literal_facts::GiveUpTracker::default(),
            pending_giveup: None,
            pending_first_literal: None,
            mozc_direct: None,
            mozc_direct_unusable_for: None,
            mozc_direct_circuit_broken: false,
        }
    }

    pub(crate) fn drain_journal_entries(&mut self) -> Vec<crate::journal::JournalEnvelope> {
        // `win32::send_input_safe` が溜めた「awase が実際に送ったキー」を journal へ移す。
        // seq/elapsed_ms は発行時に採番済み（`JournalStamper::reserve`）なので、遅れて drain
        // されても因果順・10 分窓の判定は送信時刻のまま。
        for batch in crate::win32::drain_sent_input_trace() {
            let entry = crate::journal::JournalEntry::SentInput {
                issue_us: batch.issue_us,
                accepted: batch.accepted,
                events: batch.events.into_iter().map(Into::into).collect(),
            };
            match batch.stamp {
                Some((seq, elapsed_ms)) => {
                    if self.pending_journal_entries.len() >= 4096 {
                        self.pending_journal_entries.remove(0);
                    }
                    self.pending_journal_entries
                        .push(crate::journal::JournalEnvelope {
                            seq,
                            elapsed_ms,
                            entry,
                        });
                }
                None => self.push_journal_entry(entry),
            }
        }
        std::mem::take(&mut self.pending_journal_entries)
    }

    pub(crate) fn gji_state_label(&self) -> String {
        self.output.gji_state_label()
    }

    fn push_journal_entry(&mut self, entry: crate::journal::JournalEntry) {
        if self.pending_journal_entries.len() >= 4096 {
            self.pending_journal_entries.remove(0);
        }
        self.pending_journal_entries.push(self.stamper.stamp(entry));
    }

    fn note_gji_transition(&mut self, trigger: impl Into<String>, state_before: String) {
        let state_after = self.gji_state_label();
        self.push_journal_entry(crate::journal::JournalEntry::GjiFsmTransition {
            trigger: trigger.into(),
            state_before,
            state_after,
        });
    }

    /// `GjiAction::StartProbe` ハンドラから呼ぶ。ADR-123: `pending_deferred`
    /// （probe 実行中に届いた別モーラの VK 退避キュー）が非ゼロのまま
    /// この probe が開始しようとしているかを journal に記録する
    /// （issue #148 の根本原因である「追い越し」の直接シグナル）。
    /// `dispatch_gji_response` 本体の cognitive complexity を抑えるため
    /// 別関数に切り出している。
    fn note_tsf_probe_started_from_gji_action(&mut self, probe_id: crate::tsf::gji_fsm::ProbeId) {
        let pending_deferred_len = self.output.pending_deferred_len();
        if pending_deferred_len > 0 {
            // この probe が pending_deferred をまだ flush されていない状態で
            // 追い越して開始しようとしている(issue #148 の根本原因そのもの)。
            tracing::warn!(
                "[gji-fsm] StartProbe probe_id={probe_id:?} が pending_deferred \
                 {pending_deferred_len} VK(s) をflush前に追い越して開始 (ADR-123)"
            );
        }
        self.push_journal_entry(crate::journal::JournalEntry::TsfProbeStarted {
            source: "GjiAction::StartProbe".to_owned(),
            // ADR-123 round 2 (architect) 指摘の修正: 以前はここに probe_id
            // をそのまま入れていたが、cold_seq とは別の採番空間であり
            // 読み違いの原因になっていた。
            cold_seq: self.output.composition.cold_start_count().value(),
            probe_id: Some(u64::from(probe_id.0)),
            gji_state: self.gji_state_label(),
            consecutive_at_start: self.output.composition.consecutive_count(),
            pending_deferred_len,
        });
    }

    fn note_tsf_probe_completed(
        &mut self,
        outcome: impl Into<String>,
        cold_seq: Option<u64>,
        probe_id: Option<u64>,
    ) {
        let now = crate::hook::current_tick_ms();
        let elapsed_ms = self
            .active_tsf_probe_started_ms
            .take()
            .map_or(0, |(started_ms, _)| now.saturating_sub(started_ms));
        self.push_journal_entry(crate::journal::JournalEntry::TsfProbeCompleted {
            outcome: outcome.into(),
            cold_seq,
            probe_id,
            elapsed_ms,
            tick_count: self.probe_tick_index,
            gji_state: self.gji_state_label(),
        });
    }

    fn reset_probe_tick_counters(&mut self) {
        self.flush_pending_literal_vk_as_aborted();
        self.probe_tick_index = 0;
        self.suppressed_probe_ticks = 0;
        self.suppressed_literal_confirms = 0;
    }

    fn note_literal_detect_record(
        &mut self,
        record: crate::tsf::literal_facts::LiteralDetectRecord,
        since_vk_sent_ms: u64,
    ) {
        if crate::journal_policy::literal_detect_is_notable(&record) {
            let suppressed_confirms = self.suppressed_literal_confirms;
            self.suppressed_literal_confirms = 0;
            self.push_journal_entry(crate::journal::JournalEntry::LiteralDetect {
                record,
                suppressed_confirms,
                since_vk_sent_ms,
            });
        } else {
            self.suppressed_literal_confirms = self.suppressed_literal_confirms.saturating_add(1);
        }
    }

    fn flush_pending_literal_vk_as_aborted(&mut self) {
        let Some(pending) = self.pending_literal_vk.take() else {
            return;
        };
        let now = crate::hook::current_tick_ms();
        let record = crate::tsf::literal_facts::LiteralDetectRecord {
            cold_seq: Generation::new(pending.cold_seq),
            facts: crate::tsf::literal_facts::LiteralDetectFacts {
                verdict: crate::tsf::literal_facts::LiteralVerdict::AbortedNoVerdict,
                route: crate::tsf::literal_facts::DetectRoute::ProbeEnd,
                path: crate::tsf::literal_facts::DetectPath::PerVk,
                target: pending.target,
                vk: Some(pending.vk),
                idx: pending.idx,
                last_idx: pending.last_idx,
                evidence: crate::tsf::literal_facts::DetectEvidence::default(),
            },
            consecutive_before: self.output.composition.consecutive_count(),
            gave_up: false,
            backs: 0,
            escape_composition: false,
            session_marked: false,
            romaji: None,
        };
        self.note_literal_detect_record(record, now.saturating_sub(pending.sent_at_ms));
    }

    fn consume_literal_detect_trace(
        &mut self,
        trace: crate::tsf::literal_facts::LiteralDetectTrace,
        terminal_timer: bool,
    ) {
        for item in trace.0 {
            match item {
                crate::tsf::literal_facts::LiteralDetectTraceItem::VkSent {
                    cold_seq,
                    vk,
                    idx,
                    last_idx,
                    target,
                } => {
                    self.giveup_tracker
                        .note_vk_sent(self.output.ime_mode_focus_gen.get());
                    self.pending_literal_vk = Some(PendingLiteralVk {
                        cold_seq,
                        vk,
                        idx,
                        last_idx,
                        target,
                        sent_at_ms: crate::hook::current_tick_ms(),
                    });
                }
                crate::tsf::literal_facts::LiteralDetectTraceItem::Verdict(record) => {
                    tracing::debug!(
                        "[giveup-follow] record verdict={:?} gave_up={} consecutive_before={} tracker_before={:?}",
                        record.facts.verdict,
                        record.gave_up,
                        record.consecutive_before,
                        self.giveup_tracker
                    );
                    // ADR-258 段階0: 1回目の literal 疑い(`note_record` が数える前に判定する。tracker は変えない)。
                    if let Some(first) = self.giveup_tracker.first_literal_evidence(&record) {
                        self.pending_first_literal = Some(first);
                    }
                    if let Some(evidence) = self.giveup_tracker.note_record(&record) {
                        tracing::debug!(
                            "[giveup-follow] give-up の証拠を保持 cold={} focus_gen={}",
                            evidence.cold_seq,
                            evidence.focus_gen
                        );
                        self.pending_giveup = Some(evidence);
                    }
                    let since_vk_sent_ms = self.pending_literal_vk.take().map_or(0, |pending| {
                        crate::hook::current_tick_ms().saturating_sub(pending.sent_at_ms)
                    });
                    self.note_literal_detect_record(record, since_vk_sent_ms);
                }
            }
        }
        if terminal_timer {
            self.flush_pending_literal_vk_as_aborted();
        }
    }

    /// ADR-258 段階0: 1回目の literal 疑いの証拠を 1 件取り出す(runtime の `TIMER_TSF_PROBE` が give-up の証拠の後に呼ぶ)。
    pub(crate) fn take_first_literal_evidence(
        &mut self,
    ) -> Option<crate::tsf::literal_facts::FirstLiteralEvidence> {
        self.pending_first_literal.take()
    }

    /// ADR-227: give-up の証拠を 1 件取り出す(runtime の `TIMER_TSF_PROBE` が `advance_tsf_probe` の直後に呼ぶ)。
    pub(crate) fn take_giveup_evidence(
        &mut self,
    ) -> Option<crate::tsf::literal_facts::GiveUpEvidence> {
        self.pending_giveup.take()
    }

    // ── Output 委譲メソッド ──────────────────────────────────────────────────

    /// conv mode 制御権限を更新する (H-3-e)。
    ///
    /// エンジンが有効になったとき `AwaseOwned`、無効になったとき `UserOwned` を渡す。
    /// 現在の呼び出し元は `AwaseOwned` / `UserOwned` のみを渡す。
    ///
    /// conv mutation 可否の唯一の実体は `Output::conv_mutation_allowed`（Cell<bool>）で、
    /// `send_eager_tsf_warmup` / probe warmup がこのフラグを self-gate に使う。
    /// `AwaseOwned` かどうかだけが即時ゲートに効くため、ここでその bool を push する。
    pub(crate) fn set_conv_mode_authority(&self, authority: ConvModeAuthority) {
        self.output
            .set_conv_mutation_allowed(authority.allows_conv_mutation());
    }

    /// フォーカス変更時の FocusChange cold マークを Output に通知する（ime_refresh 用）。
    pub(crate) fn mark_composition_cold_focus_change(&self) {
        self.output
            .mark_composition_cold(crate::output::ColdReason::FocusChange);
    }

    /// GJI 候補ウィンドウが現在表示中かどうか（Ctrl bypass 判定用）。
    ///
    /// `GjiFsm` の状態遷移は WM_* 処理を経由するため数百 ms の遅延がある。
    /// ここでは observer が AtomicBool で即時更新する値を直接読む。
    // Platform の他メソッドと対称な API 配置のため、状態はグローバル observer から
    // 読むが `&self` を維持する（呼び出し側の `self.method()` 記法との一貫性）。
    #[allow(clippy::unused_self)]
    pub(crate) fn is_composition_warm_in_tsf(&self) -> bool {
        crate::tsf::observer::gji_candidate_visible_now()
    }

    /// composition キャンセル後の内部状態更新（Ctrl+key パススルー・
    /// `[[keymap]]` の `target_vk` 送信、いずれも IME ショートカット横取り
    /// 防止のためのキャンセル）。
    ///
    /// IMM32 の `cancel_ime_composition()` を呼んだ直後に続けて呼ぶこと。
    /// `reason` は journal・診断用に呼び出し元の文脈を正しく記録するため
    /// 呼び出し元が指定する（実装レビュー m-2、`CtrlKeyBypass` 固定だと
    /// `[[keymap]]` 起因のキャンセルも「Ctrl bypass が原因」と誤誘導する）。
    pub(crate) fn on_composition_cancel(&mut self, reason: crate::output::ColdReason) {
        self.output.mark_composition_cold(reason);
        self.gji_on_composition_reset();
    }

    /// フォーカス変更を Output に通知し、warm epoch をリセットする（runtime 用）。
    pub(crate) fn notify_focus_changed(&self) {
        self.output.on_focus_changed();
    }

    /// `send_keys()` が開始した TSF/GJI probe がまだ完了していないか。
    pub(crate) fn has_pending_tsf_work(&self) -> bool {
        self.output.has_pending_tsf_work()
    }

    // ── TIMER_TSF_PROBE / raw TSF literal ─────────────────────────────────

    /// TIMER_TSF_PROBE ハンドラ。`Output::step_probe` に委譲し、タイマー命令と GJI FSM 応答を処理する。
    pub fn advance_tsf_probe(&mut self) {
        // tick() より前に drain する: VK_A+BS atomic batch で SHOW+HIDE が最初の tick 前に
        // 完了した場合、composition_was_seen フラグは tick() が参照する前にセットされる必要がある。
        // drain を tick() の後に置くと、最初の tick で composition_was_seen=false になり
        // Phase 1 即再送に落ちて IPC race が再発する。
        self.drain_pending_composition_events();
        let state_before_step = self.gji_state_label();
        let result = self.output.step_probe();
        let state_after_step = self.gji_state_label();
        self.probe_tick_index = self.probe_tick_index.saturating_add(1);
        let terminal_timer = matches!(
            result.timer_cmd,
            crate::output::TimerCommand::Kill {
                id: crate::TIMER_TSF_PROBE
            }
        );
        self.consume_literal_detect_trace(result.literal_detect, terminal_timer);
        let notable = crate::journal_policy::ProbeTickFacts {
            state_changed: state_before_step != state_after_step,
            needs_composition_reset: result.needs_gji_composition_reset,
            has_gji_response: result.gji_response.is_some(),
            completed: result.completed_cold_seq.is_some(),
            terminal_timer,
            is_first_tick: self.probe_tick_index == 1,
        }
        .is_notable();
        if notable {
            let suppressed = self.suppressed_probe_ticks;
            self.suppressed_probe_ticks = 0;
            self.push_journal_entry(crate::journal::JournalEntry::GjiFsmTransition {
                trigger: format!(
                    "TsfProbeTick(#{}, skipped={suppressed})",
                    self.probe_tick_index
                ),
                state_before: state_before_step,
                state_after: state_after_step,
            });
        } else {
            self.suppressed_probe_ticks = self.suppressed_probe_ticks.saturating_add(1);
        }
        if result.needs_gji_composition_reset {
            self.gji_on_composition_reset();
        }
        // step_probe 内（SacrificialResend 等）で発生したイベントを追加で drain する。
        self.drain_pending_composition_events();
        if let Some(gji_resp) = result.gji_response {
            self.dispatch_gji_response(&gji_resp);
        }
        if result.completed_cold_seq.is_some() {
            self.note_tsf_probe_completed("Done", result.completed_cold_seq, None);
        }
        self.apply_timer_command(result.timer_cmd);
    }

    // ── GjiFsm ディスパッチャ ────────────────────────────────────────────────

    /// `GjiFsm::on_event` / `on_timeout` の結果を処理し、タイマー操作とアクションを実行する。
    pub(crate) fn dispatch_gji_response(
        &mut self,
        response: &timed_fsm::Response<
            crate::tsf::gji_fsm::GjiAction,
            crate::tsf::gji_fsm::GjiTimer,
        >,
    ) {
        self.dispatch_gji_response_from(
            crate::state::gji_direct_mechanism::GjiSyncOrigin::Actuation,
            response,
        );
    }

    /// [`Self::dispatch_gji_response`] の起点付き版（ADR-203 決定3）。起点で分けていた Unicode long-cold の
    /// reinit は ADR-212 P3/P5 で撤去したので、`_origin` は今は使わない（同期の呼び出し側が起点を渡す形は残す）。
    pub(crate) fn dispatch_gji_response_from(
        &mut self,
        _origin: crate::state::gji_direct_mechanism::GjiSyncOrigin,
        response: &timed_fsm::Response<
            crate::tsf::gji_fsm::GjiAction,
            crate::tsf::gji_fsm::GjiTimer,
        >,
    ) {
        use crate::tsf::gji_fsm::{GjiAction, GjiTimer};
        use timed_fsm::TimerCommand;
        for cmd in &response.timers {
            match cmd {
                TimerCommand::Set {
                    id: GjiTimer::LongIdle,
                    duration,
                } => {
                    tracing::debug!(
                        "[gji-fsm] LongIdle timer set duration={}ms",
                        duration.as_millis()
                    );
                    self.timer.set(crate::TIMER_GJI_LONG_IDLE, *duration);
                }
                TimerCommand::Kill {
                    id: GjiTimer::LongIdle,
                } => {
                    self.timer.kill(crate::TIMER_GJI_LONG_IDLE);
                }
            }
        }
        for action in &response.actions {
            match action {
                GjiAction::StartProbe { probe_id, params } => {
                    tracing::debug!(
                        "[gji-fsm] StartProbe probe_id={probe_id:?} long={}",
                        params.is_long_cold
                    );
                    self.output.gji_store_probe_id(*probe_id);
                    let now_ms = crate::hook::current_tick_ms();
                    self.active_tsf_probe_started_ms = Some((now_ms, u64::from(probe_id.0)));
                    self.reset_probe_tick_counters();
                    self.note_tsf_probe_started_from_gji_action(*probe_id);
                }
                GjiAction::CancelProbe { probe_id } => {
                    if self.output.gji_current_probe_id() == Some(*probe_id) {
                        tracing::debug!("[gji-fsm] CancelProbe probe_id={probe_id:?}");
                        // pending_tsf / OUTPUT_GATE ガード / probe_id を一括キャンセルする。
                        self.output.cancel_probe();
                        self.timer.kill(crate::TIMER_TSF_PROBE);
                        // ADR-123 `/code-review` 指摘: cancel 時点の
                        // `cold_start_count()` は StartProbe 時点と一致する保証がない
                        // （別の cold-mark を挟んでいる可能性がある）ため推測せず、
                        // probe_id のみを突合キーとして記録する。
                        self.note_tsf_probe_completed(
                            "Canceled",
                            None,
                            Some(u64::from(probe_id.0)),
                        );
                    }
                }
                // 実際の送信は Output が担うため FSM の SendInput/SendInputDirect は無視する。
                GjiAction::SendInput { .. } | GjiAction::SendInputDirect(..) => {}
                // ADR-103 決定5-a: pending（romaji の shadow）を破棄したことを明示的な
                // 行為として記録する。副作用は無い（実データの破棄は GjiFsm 内部の
                // 状態上書きで既に完了しており、ここはログ・診断専用）。
                GjiAction::DiscardPending { count, reason } => {
                    tracing::debug!("[gji-fsm] DiscardPending count={count} reason={reason:?}");
                }
            }
        }
    }

    // ── 物理 F2 の cold 化 ─────────────────────────────────────────────────────

    /// 物理 F2 (VK_DBE_HIRAGANA) KeyDown の cold 化・GjiFsm 通知。
    ///
    /// 物理 F2 は素通し（BUG-173）なので `VK_IME_ON` は送らない（送ると F2 と VK_IME_ON の
    /// SendInput 2連送になり、ADR-149/BUG-113 の「@」の必要条件を作る）。`eager_warmup_sent_ms` の latch もしない
    /// （唯一の読み手 `compute_focus_probe_grace` はフォーカス変更で 0 に戻された値をフォーカス直後の最初の打鍵で読むため、
    /// F2 の latch は読まれない。BUG-06 の「新F2から500ms待機」自体も 2026-07-18 に撤去済み。Opus round2 R2-6）。
    /// cold にするかは `tsf::cold_reason::physical_f2_marks_cold` が決める:
    /// - 非 warm: cold mark と GjiFsm reset のみ。
    /// - warm の GJI 系: 何もしない（BUG-31: warm 中の無関係な物理 IME キーで cold 化すると、直後の無関係な
    ///   タイピングが cold-start 経路に落ちて GJI 候補ウィンドウ可視性のレースで文字が消える）。
    /// - warm の Mozc 系で、ADR-270 の確認を張る窓（`mozc_compose_check_applies`、Windows Terminal・WezTerm）:
    ///   cold にする（BUG-209。確認は cold の送信でしか張られない）。他の窓では確認が張られないので cold にしない
    ///   （無益な保持を入れない。PR #809 再レビュー N1）。
    ///
    /// 旧 Tsf 注入モード（`force_tsf`）では warm でも `NativeF2Consumed` で cold にしていたが、
    /// Tsf 注入経路の撤去（2026-10-22、ADR-0004 追記）で分岐ごと削除した（Mozc 系の分だけ上で残す）。
    pub(crate) fn composition_native_f2_down(&mut self) {
        let warm = self.output.is_composition_warm();
        let mozc_check = warm && {
            // SAFETY: Win32 GetForegroundWindow + GetClassName; returns empty string on failure.
            let fg_class = unsafe { crate::ime::get_foreground_window_class() };
            crate::focus::class_names::mozc_compose_check_applies(
                crate::tsf::observer::gji_evidence_absent(),
                &fg_class,
            )
        };
        if crate::tsf::cold_reason::physical_f2_marks_cold(warm, mozc_check) {
            self.output
                .mark_composition_cold(crate::output::ColdReason::F2NonTsf);
            self.gji_on_composition_reset();
        }
    }

    // ── GjiFsm イベント通知 ──────────────────────────────────────────────────

    /// フォーカス変更を GjiFsm に通知する（`ir_post_focus_change_snapshot` から呼ぶ）。
    pub(crate) fn gji_on_focus_change(&mut self) {
        if crate::tsf::observer::discard_pending_composition_events() {
            tracing::debug!(
                "[gji-fsm] FocusChange: 前セッションの保留 composition イベント(SHOW/HIDE)を破棄"
            );
        }
        let gji_idle_ms = crate::tsf::observer::gji_idle_ms();
        let state_before = self.gji_state_label();
        let resp = self
            .output
            .gji_on_event(crate::tsf::gji_fsm::GjiEvent::FocusChange { gji_idle_ms });
        self.note_gji_transition(
            format!("FocusChange(gji_idle_ms={gji_idle_ms})"),
            state_before,
        );
        self.dispatch_gji_response(&resp);
        // ImeModeFsm: フォーカス変更で Unknown に戻す（次の IMC 確認待ち）。
        // on_ime_mode_focus_changed が ime_mode_focus_gen をインクリメントするため、
        // spawn_local の前に gen を取得して closure にキャプチャする。
        self.output.on_ime_mode_focus_changed();
        let ime_mode_gen = self.output.ime_mode_focus_gen.get();
        // FocusChange 直後に IMC を 1 回ポーリングして初期状態を Unknown → 実値に更新する。
        // sacr-warmup 開始前から Off/Hiragana が判明するため cold 判定の精度が上がる。
        // with_app 再入を避けるため spawn_local でメインループに戻してから実行する。
        //
        // BUG-59: この読み取りは「TSF compose sink が実際に準備完了しているか」を
        // 確認したものではなく、単なる参考値（cold 判定を早めるためのヒント）。
        // `update_ime_mode_from_imc`（`confirmed=true` を立てる）を使うと、
        // `Output::ms_ime_gate_defer`（BUG-13 の confirm-then-transmit ゲート）が
        // 「安全に送信してよい」と誤認し、フォーカス変更直後の未準備な状態へ
        // romaji を即送信して先頭文字がリテラル化した。`confirmed` を立てない
        // `update_ime_mode_hint_from_imc` を使うこと。
        //
        // ADR-140 Step1b（`/code-review max`指摘）: `kp_stage_idle_conv_check_inner`
        // と全く同型のクロスプロセス conv 読み取りでありながらフェンス対象外
        // だった。hint専用（confirmed を立てない）ため severity は低いが、
        // GJI actuation と交錯した値で cold 判定のヒントが歪むこと自体は
        // 避けられる（`crate::probe_actuation_fence` module doc 参照）。
        //
        // Step1b 実装後レビュー指摘: 兄弟2箇所（`start_ms_ime_ready_poll`/
        // `send_chrome_gji_reinit_and_poll`）はS2対応でcheckpoint3（read完了直後の
        // フェンス再比較、`SendMessageTimeoutW` in-flight中の交錯を捕まえる）を
        // 追加したが、この箇所だけ抜けていた。severityが低い（confirmedを立てない
        // hint専用）ことに変わりはないが、同型の交錯防止を一貫させるため追加する。
        let probe_actuation_fence_at_spawn = crate::probe_actuation_fence::current();
        win32_async::spawn_local(async move {
            let outcome = crate::ime::get_ime_conversion_mode_fenced_async(
                50,
                probe_actuation_fence_at_spawn,
            )
            .await;
            let conv = match outcome {
                crate::probe_actuation_fence::FencedProbeOutcome::Abandoned => {
                    tracing::debug!(
                        "[ime-mode] FocusProbe: GJI actuation との交錯を検知 → hint更新をabandon"
                    );
                    return;
                }
                crate::probe_actuation_fence::FencedProbeOutcome::Read(_)
                    if crate::probe_actuation_fence::current()
                        != probe_actuation_fence_at_spawn =>
                {
                    tracing::debug!(
                        "[ime-mode] FocusProbe: checkpoint3でGJI actuationとの交錯を検知 \
                         → hint更新をabandon"
                    );
                    return;
                }
                crate::probe_actuation_fence::FencedProbeOutcome::Read(conv) => conv,
            };
            let _ = crate::with_app(|runtime| {
                let current_gen = runtime.platform.output.ime_mode_focus_gen.get();
                if current_gen == ime_mode_gen {
                    runtime.platform.output.update_ime_mode_hint_from_imc(conv);
                } else {
                    tracing::debug!(
                        "[ime-mode] FocusProbe: stale gen={ime_mode_gen} current={current_gen} → skip"
                    );
                }
            });
        });
    }

    /// IME ON を GjiFsm に通知する（`on_ime_applied(open=true)` から呼ぶ）。
    pub(crate) fn gji_on_ime_on(&mut self) {
        let gji_idle_ms = crate::tsf::observer::gji_idle_ms();
        let state_before = self.gji_state_label();
        let resp = self
            .output
            .gji_on_event(crate::tsf::gji_fsm::GjiEvent::ImeOn { gji_idle_ms });
        self.note_gji_transition(format!("ImeOn(gji_idle_ms={gji_idle_ms})"), state_before);
        self.dispatch_gji_response(&resp);
    }

    /// ADR-203 (i)/(ii): belief 起点で `GjiFsm` を同期する（`trigger` に発生元を残す）。
    /// `event_for` は `gji_idle_ms` から `GjiEvent` を作る。
    ///
    /// 起点は `sync.origin()`（`GjiFsmSync` の variant が唯一の出所）から取る。ここで
    /// `GjiSyncOrigin` を直書きすると、新しい variant の起点の取り違えがテストで検出できない
    /// （`architecture_guard::gji_sync_origin_comes_from_the_sync_variant`）。
    fn gji_sync_from_belief(
        &mut self,
        sync: crate::state::gji_direct_mechanism::GjiFsmSync,
        trigger: &str,
        event_for: impl FnOnce(u64) -> crate::tsf::gji_fsm::GjiEvent,
    ) {
        // 前提違反は FSM を更新する前に検出する（更新後だと panic しても状態が変わってしまう）。
        debug_assert!(
            matches!(
                sync.origin(),
                crate::state::gji_direct_mechanism::GjiSyncOrigin::BeliefSync
            ),
            "gji_sync_from_belief は belief 起点の同期専用: {sync:?}"
        );
        let gji_idle_ms = crate::tsf::observer::gji_idle_ms();
        let state_before = self.gji_state_label();
        let resp = self.output.gji_on_event(event_for(gji_idle_ms));
        self.note_gji_transition(
            format!("{trigger}(gji_idle_ms={gji_idle_ms})"),
            state_before,
        );
        self.dispatch_gji_response_from(sync.origin(), &resp);
    }

    fn dispatch_gji_event(
        &mut self,
        trigger: impl Into<String>,
        event: crate::tsf::gji_fsm::GjiEvent,
    ) {
        let state_before = self.gji_state_label();
        let resp = self.output.gji_on_event(event);
        self.note_gji_transition(trigger, state_before);
        self.dispatch_gji_response(&resp);
    }

    /// IME OFF を GjiFsm に通知する（`on_ime_applied(open=false)` から呼ぶ）。
    pub(crate) fn gji_on_ime_off(&mut self) {
        if crate::tsf::observer::discard_pending_composition_events() {
            tracing::debug!(
                "[gji-fsm] ImeOff: 前セッションの保留 composition イベント(SHOW/HIDE)を破棄"
            );
        }
        self.dispatch_gji_event("ImeOff", crate::tsf::gji_fsm::GjiEvent::ImeOff);
    }

    /// TIMER_GJI_LONG_IDLE ハンドラ。LongIdle タイムアウトを GjiFsm に通知する。
    pub(crate) fn gji_on_timer_long_idle(&mut self) {
        let state_before = self.gji_state_label();
        let resp = self.output.gji_on_long_idle();
        self.note_gji_transition("LongIdleTimeout", state_before);
        self.dispatch_gji_response(&resp);
    }

    /// IME ON/OFF やフォーカス変化なしに composition context が無効化されたことを GjiFsm に通知する。
    ///
    /// `on_reinject_key`（確定キー）・`composition_native_f2_down`（非 TSF の F2）や
    /// `mark_cold_raw_tsf`（`step_probe` 経由）から呼ぶ。
    pub(crate) fn gji_on_composition_reset(&mut self) {
        // `gji_on_focus_change` と同じパターン: 実測 idle を観測して渡す。
        // GjiFsm 側の `handle_composition_reset` がこれを `ColdKind::classify` に
        // かけ、genuinely warm（Short）なら cold へ倒さず `OnWarm` を維持する
        // （BUG-33 追補3: 弱い代理指標のみで無条件に cold 化していた回帰の修正）。
        let gji_idle_ms = crate::tsf::observer::gji_idle_ms();
        self.dispatch_gji_event(
            format!("CompositionReset(gji_idle_ms={gji_idle_ms})"),
            crate::tsf::gji_fsm::GjiEvent::CompositionReset { gji_idle_ms },
        );
    }

    /// GJI candidate SHOW → GjiFsm::StartComposition を dispatch する。
    ///
    /// `observation_event_proc` が `pending_start_composition` を set した後、
    /// `advance_tsf_probe` / `send_keys` で `take_pending_start_composition()` が true を返したときに呼ぶ。
    pub(crate) fn gji_on_start_composition(&mut self) {
        tracing::debug!("[gji-fsm] StartComposition (candidate SHOW)");
        self.dispatch_gji_event(
            "StartComposition(candidate SHOW)",
            crate::tsf::gji_fsm::GjiEvent::StartComposition,
        );
    }

    /// GJI candidate HIDE → GjiFsm::EndComposition を dispatch する。
    ///
    /// `observation_event_proc` が `pending_end_composition` を set した後、
    /// `advance_tsf_probe` / `send_keys` で `take_pending_end_composition()` が true を返したときに呼ぶ。
    /// `OnComposing` 以外の状態ではスキップする（GjiFsm 側でも無視される）。
    pub(crate) fn gji_on_end_composition(&mut self) {
        if self.output.gji_is_composing() {
            tracing::debug!("[gji-fsm] EndComposition (candidate HIDE)");
            self.dispatch_gji_event(
                "EndComposition(candidate HIDE)",
                crate::tsf::gji_fsm::GjiEvent::EndComposition,
            );
            // BUG-24 追補: 候補ウィンドウ HIDE = IME セッションの終了。次のセッションの
            // 最初の1文字は改めて literal-detect の確認を受けるようリセットする。
            crate::tsf::observer::reset_literal_session_confirmed();
        }
    }

    /// candidate SHOW/HIDE → StartComposition/EndComposition の pending フラグを drain する。
    ///
    /// `advance_tsf_probe` と `send_keys` の末尾で呼ぶ。
    /// StartComposition を先に dispatch してから EndComposition を dispatch する順序を保つ。
    fn drain_pending_composition_events(&mut self) {
        if crate::tsf::observer::take_pending_start_composition() {
            self.gji_on_start_composition();
        }
        if crate::tsf::observer::take_pending_end_composition() {
            self.gji_on_end_composition();
        }
    }

    /// WM_DRAIN_OUTPUT_QUEUE ハンドラ用: raw TSF literal 回収 + probe タイマーをセット。
    ///
    /// `output.flush_raw_tsf_literal_recovery()` は内部で
    /// `send_romaji_batched` を呼ぶため、`send_keys()` と同様に `GjiFsm::KeyInput` の
    /// `Response`（`pending_gji_key_responses`）や `composition_reset` フラグが
    /// 発生しうる。`platform.send_keys` を経由しないため、`drain_output_post_send_effects`
    /// で同じ後処理を補完する（BUG-28: これを怠ると `pending_gji_key_responses` が
    /// 次の実 `send_keys()` 呼び出しまで滞留し、溜まった分がまとめて stale な
    /// `StartProbe` として burst 発火する。docs/known-bugs.md 参照）。
    pub fn flush_raw_tsf_literal_recovery(&mut self) {
        let outcome = self.output.flush_raw_tsf_literal_recovery();
        let outcome = match outcome {
            crate::output::RawRecoveryOutcome::Flushed {
                vk_count,
                focus_hwnd_changed,
            } => crate::journal::DeferredRecoveryOutcomeSummary::Flushed {
                vk_count,
                focus_hwnd_changed,
            },
            crate::output::RawRecoveryOutcome::DiscardedStale {
                backs,
                romaji_present,
                deferred_vk_count,
                focus_hwnd_changed,
            } => crate::journal::DeferredRecoveryOutcomeSummary::DiscardedStale {
                backs,
                romaji_present,
                deferred_vk_count,
                focus_hwnd_changed,
            },
        };
        let facts = match outcome {
            crate::journal::DeferredRecoveryOutcomeSummary::DiscardedStale { .. } => {
                crate::journal_policy::DeferredRecoveryFlushFacts::DiscardedStale
            }
            crate::journal::DeferredRecoveryOutcomeSummary::SkippedWhilePolling => {
                crate::journal_policy::DeferredRecoveryFlushFacts::SkippedWhilePolling
            }
            crate::journal::DeferredRecoveryOutcomeSummary::Flushed {
                vk_count,
                focus_hwnd_changed,
            } => crate::journal_policy::DeferredRecoveryFlushFacts::Flushed {
                vk_count,
                focus_hwnd_changed,
            },
        };
        if crate::journal_policy::deferred_recovery_flush_is_notable(facts) {
            self.push_journal_entry(crate::journal::JournalEntry::DeferredRecoveryFlush {
                trigger: "raw_recovery",
                outcome,
            });
        }
        self.drain_output_post_send_effects();
    }

    /// `output.send_keys()` / `output.flush_raw_tsf_literal_recovery()` の直後に共通で
    /// 必要な後処理をまとめる（BUG-28）。
    ///
    /// `GjiFsm::KeyInput` の `Response` は `push_key_response` で
    /// `pending_gji_key_responses` に一旦バッファされ、ここで初めて dispatch・ログ出力
    /// （`"[gji-fsm] StartProbe probe_id=..."` 等）される。この関数を呼ばずに
    /// `output.send_keys()`/`output.flush_raw_tsf_literal_recovery()` だけ呼ぶと、
    /// バッファされた `Response` が次にこの関数が呼ばれるまで滞留し続ける。
    fn drain_output_post_send_effects(&mut self) {
        // ADR-128: drain-before-send（`output/vk_send.rs`）が実際に flush した
        // 件数を journal 化する。`JournalStamper::stamp` は push 時に
        // seq/elapsed_ms を採番するため、ここ（全送信直後、`drain_journal_entries`
        // より前）で変換しないと「flush が resend より前に発火した」ことを
        // journal 上で示せず、後続entryより
        // 後ろの seq になってしまう（round: 実装後コードレビュー指摘）。
        //
        // `deferred_recovery_flush_is_notable` の判定はこの呼び出し元
        // （`vk_count` は既に `n > 0` でガード済み）では常に true になるが、
        // 意図的に外していない——ADR-123 変更D が確立した「notability は
        // journal_policy.rs の1箇所だけで判定する」という単一判定点を
        // 崩すと、将来 policy 側の閾値を変えても drain_before_send 側だけ
        // 追随し忘れる退行を招く（/code-review 指摘・検討のうえ据え置き）。
        let vk_count = self.output.take_pending_drain_before_send_flush();
        if vk_count > 0 {
            let facts = crate::journal_policy::DeferredRecoveryFlushFacts::Flushed {
                vk_count,
                focus_hwnd_changed: None,
            };
            if crate::journal_policy::deferred_recovery_flush_is_notable(facts) {
                self.push_journal_entry(crate::journal::JournalEntry::DeferredRecoveryFlush {
                    trigger: "drain_before_send",
                    outcome: crate::journal::DeferredRecoveryOutcomeSummary::Flushed {
                        vk_count,
                        focus_hwnd_changed: None,
                    },
                });
            }
        }
        // KeyInput shadow routing: LongIdle タイマーリセット等を処理する。
        // Vec で取り出すのは、1回の送信で複数文字を送る際に全 Response（StartProbe 含む）を
        // 保存するため。Option だと後の文字が前の StartProbe Response を上書きしてしまう。
        for resp in self.output.drain_pending_gji_key_responses() {
            self.dispatch_gji_response(&resp);
        }
        // SymbolVkSent 等の CompositionReset フラグを drain する。
        if self.output.take_composition_reset() {
            self.gji_on_composition_reset();
        }
        // candidate SHOW/HIDE (observation_event_proc) → StartComposition/EndComposition
        self.drain_pending_composition_events();
        // cold-start 時に pending_tsf が設定された場合は 10ms タイマーを起動してプローブを進める。
        if let Some(cmd) = self.output.pending_tsf_timer() {
            self.apply_timer_command(cmd);
        }
    }

    /// `TimerCommand` を受け取り、Win32 タイマー操作を実行する。
    pub(crate) fn apply_timer_command(&mut self, cmd: crate::output::TimerCommand) {
        match cmd {
            crate::output::TimerCommand::Continue { id, delay } => self.timer.set(id, delay),
            crate::output::TimerCommand::Kill { id } => self.timer.kill(id),
        }
    }
}

impl PlatformRuntime for WindowsPlatform {
    // ── キー出力 ──

    fn send_keys(&mut self, actions: &[KeyAction]) {
        // ADR-203 (i) level 突合: エンジンがローマ字を IME 経由で送ろうとしているのに GjiFsm が
        // OffCold のままなら、同期漏れ（c8bc1adc 以降 Unwarranted 経路・GjiFsm 作り直し等）の証拠。
        // per-VK confirm を毎打鍵通る状態（→ StaleConfirm → ESC、BUG-170）に固着させないため、
        // belief 起点で ON 同期する。判定は state/gji_direct_mechanism.rs の純粋関数、実行は sync_gji。
        //
        // 安い条件（送信内容・モード・戦略・OffCold）を先に評価し、Mutex を lock する
        // `probe_or_recovery_in_flight()` は突合が成立しそうなときだけ呼ぶ（毎回の send_keys で
        // lock しない。フックの応答時間に効く経路）。
        if crate::state::gji_direct_mechanism::needs_belief_sync_on(
            crate::state::gji_direct_mechanism::send_carries_romaji(actions),
            self.output.f2_warmup_owned(),
            self.output.gji_is_off_cold(),
            false,
        ) && !self.output.probe_or_recovery_in_flight()
        {
            crate::state::gji_direct_mechanism::GjiSyncSink::sync_gji(
                self,
                crate::state::gji_direct_mechanism::GjiFsmSync::OnImeOnBelief,
            );
        }
        self.output.send_keys(actions);
        self.drain_output_post_send_effects();
    }

    fn reinject_key(&mut self, event: &RawKeyEvent) {
        use crate::RawKeyEventExt as _;
        unsafe { event.reinject() };
    }

    // ── タイマー ──

    fn set_timer(&mut self, id: usize, duration: Duration) {
        self.timer.set(id, duration);
    }

    fn kill_timer(&mut self, id: usize) {
        self.timer.kill(id);
    }

    // ── IME ──

    fn set_ime_open(&mut self, open: bool) -> bool {
        // IMM32 API で直接 open/close できないアプリ（Imm32Unavailable / TSF-native）では
        // get_gui_thread_info + send_ime_control が ~200ms タイムアウトしてブロックする。
        // 早期 return して IMM32 経由のクロスプロセス呼び出しをスキップする。
        if !self.current_app_profile().can_use_imm32_cross_process() {
            return false;
        }
        // `set_ime_open_cross_process` は SendMessageTimeoutW を含むため、メインスレッドで
        // 同期実行すると `with_app` 再入トリガーになる。ワーカースレッドに offload する
        // async ラッパーを spawn_local で fire-and-forget する。
        // 戻り値の semantics は「dispatch 成功」(= profile 互換) に変更。実際の SendMessage
        // 結果は呼び出し側に届かない（旧 API の sync bool に依存していた診断ログは廃止）。
        //
        // ADR-293(BUG-234、Opusレビュー指摘3-a): `(tid,pid)`はspawnする前(同期)に捕獲する
        // (`build_ime_control_view`と同じ計算)。`OwnSend`のスタンプは、spawnしたasyncブロックの
        // 中で実際の書き込み結果(`set_ime_open_cross_process_async`の戻り値)が`true`だったとき
        // だけ行う——この関数自体の戻り値`true`(dispatch成功)はスタンプの条件にしない
        // (書けなくてもdispatchはされるため、以前はこの関数の戻り値だけでスタンプしており、
        // 書き込みが失敗してもスタンプが立ってしまっていた)。
        let own_send_target = self.mozc_target();
        win32_async::spawn_local(async move {
            let written = crate::ime::set_ime_open_cross_process_async(open).await;
            if written {
                if let Some((tid, pid)) = own_send_target {
                    crate::hook::note_own_send(open, tid, pid, None);
                }
            }
        });
        true
    }

    fn post_ime_refresh(&mut self) {
        // SetOpen 後の IME 状態反映に数十ms かかるため、即時ではなく
        // 統合タイマー経由で短い遅延後にリフレッシュする。
        // guard が active なら後続キーはバッファされるので安全。
        self.timer
            .set(crate::TIMER_IME_REFRESH, Duration::from_millis(20));
    }

    // ── トレイ ──

    fn update_tray(&mut self, enabled: bool) {
        self.tray.set_enabled(enabled);
    }

    fn show_balloon(&mut self, title: &str, message: &str) {
        self.tray.show_balloon(title, message);
    }

    fn set_tray_layout_name(&mut self, name: &str) {
        self.tray.set_layout_name(name);
    }
}

/// ADR-089 §2.4（INV-42）: `GjiFsm` 同期義務の実行口。
///
/// ungated 側（`state/gji_direct_mechanism.rs`）は `GjiFsm` に依存できないため
/// （ADR-065）、同期義務は `GjiFsmSync` という値で受け取り、実 FSM への写像を
/// ここだけが行う。1 回の同期は `output.gji_on_event(..)` が返す
/// `Response<GjiAction, GjiTimer>` を `dispatch_gji_response` へ流すところまでを
/// 含むため、`&mut GjiFsm` ではなく `&mut WindowsPlatform` が要る（§1.3(f)）。
impl crate::state::gji_direct_mechanism::GjiSyncSink for WindowsPlatform {
    fn sync_gji(&mut self, sync: crate::state::gji_direct_mechanism::GjiFsmSync) {
        use crate::state::gji_direct_mechanism::GjiFsmSync;
        match sync {
            GjiFsmSync::OnImeOn => self.gji_on_ime_on(),
            GjiFsmSync::OnImeOff => self.gji_on_ime_off(),
            GjiFsmSync::OnImeOnBelief => {
                self.gji_sync_from_belief(sync, "ImeOn(BeliefSync:level)", |gji_idle_ms| {
                    crate::tsf::gji_fsm::GjiEvent::ImeOn { gji_idle_ms }
                });
            }
            GjiFsmSync::Reopen(source) => {
                self.gji_sync_from_belief(sync, source.trigger(), |gji_idle_ms| {
                    crate::tsf::gji_fsm::GjiEvent::Reopen { gji_idle_ms }
                });
            }
        }
    }
}

impl TsfComposition for WindowsPlatform {
    fn output_in_flight_ms(&self) -> u64 {
        self.output.ms_since_last_send()
    }

    fn is_composition_warm(&self) -> bool {
        self.output.is_composition_warm()
    }

    fn on_ime_applied(&mut self, open: bool, outcome: awase::platform::ImeOpenOutcome) {
        self.on_ime_applied_inner(open, outcome);
    }

    fn on_reinject_key(&mut self, vk: awase::types::VkCode, is_keydown: bool) {
        use crate::vk::VkCodeExt as _;

        if is_keydown && vk.is_composition_confirm_key() {
            // 確定キー KeyDown の reinject 時に cold 化する。warm であれば cold 化・GJI reset とも不要
            // （連続 typing 中の余分な cold 化が BUG-24 系の false positive〈不要な BS〉の温床になっていた、2026-07-11）。
            // `VK_IME_ON` の eager warmup は送らない（cold-start の安全網は per-VK confirm/literal 回収が担う。BUG-70 で
            // KeyUp 側は 2026-08-22 に削除済み。この KeyDown 側も、GJI の候補確定・EndComposition と同じ瞬間に
            // SendInput が重なる競合の形になっていたため削除、ADR-191 L182 の例外を改訂）。
            if self.output.is_composition_warm() {
                tracing::trace!(
                    "[composition] reinject KeyDown vk={vk:#04x} warm → cold化スキップ"
                );
                return;
            }
            tracing::debug!("[composition] reinject KeyDown vk={vk:#04x} → marking cold");
            self.output
                .mark_composition_cold(crate::output::ColdReason::ReinjectConfirmKey);
            self.gji_on_composition_reset();
        }
    }
}

impl WindowsPlatform {
    fn on_ime_applied_inner(&mut self, open: bool, outcome: awase::platform::ImeOpenOutcome) {
        use awase::platform::ImeOpenOutcome;
        // ADR-089 §2.4（INV-42/43）: `GjiFsm` 同期義務を `ActuationReceipt` として
        // 明示的に運ぶ。同期の要否を決める式は
        // `state/gji_direct_mechanism.rs::legacy_gji_sync_obligation` ただ 1 箇所で
        // あり（`outcome != UnsafeToToggle`）、ここに条件を書き足してはならない
        // ——profile 軸でも K 軸でもゲートしないことが INV-42 の本体である。
        //
        // receipt は **この呼び出しフレームのローカル値**として持ち、同じフレームで
        // settle する。`WindowsPlatform` のフィールドに持たせると
        // `receipt.settle(&mut self)` が `&mut self` からの二重可変借用になる
        // （ADR-089 §2.4 細目3）。
        let mut receipt = crate::state::gji_direct_mechanism::ActuationReceipt::new(open, outcome);
        // UnsafeToToggle: 送信しなかったので何もしない（executor 側で早期リターン済みだが念のため）
        if matches!(
            outcome,
            ImeOpenOutcome::UnsafeToToggle | ImeOpenOutcome::NotOwned | ImeOpenOutcome::Unwarranted
        ) {
            // 同期義務は無い（`legacy_gji_sync_obligation` が `None`）が、
            // settle 済みにしないと `Drop` の `debug_assert` が発火する。
            receipt.settle(self);
            return;
        }
        // IME 状態が変化したので GJI 候補ウィンドウの「見た」フラグをリセットする。
        // これをリセットしないと次の composition 検出で desync と誤判定される。
        crate::tsf::observer::reset_candidate_was_seen();
        // ImeModeFsm belief 更新（BUG-13）: 実際に適用が走った場合のみ unconfirmed 化する。
        // MsImeDirect は VK_IME_ON/OFF を送っても ImeModeFsm の belief を更新しないため、
        // ここが唯一の invalidate 点。これにより IME ON 遷移直後の送信が
        // ms_ime_gate_defer で IMC 確認を待つようになる。
        // AlreadyMatched は状態不変（確認済み belief を降格させない）、Failed は
        // 実状態が不明のため belief を汚さない。`AppliedWithoutSendInput`
        // （ADR-167、ImmCrossProcessStrategy経由）も実際に適用が走った
        // ケースなので`Applied`と同じ扱いにする。
        if outcome.wrote_open_state() {
            self.output
                .ime_mode_fsm
                .borrow_mut()
                .on_set_open_applied(open);
            if open {
                // 新しい IME ON 試行 → give-up latch を解除して再確認の機会を与える。
                self.output.ms_ime_gate_give_up.set(false);
                // pass-5 レビュー指摘（should-fix）: SetOpen(true) が適用された
                // ということは IME が OFF→ON へサイクルしたということであり、
                // `shift-conv-guard` の hold が前提としていた「conv=0x0000 を
                // 書いた直後」という状態はもはや成立しない（IME が一度 OFF に
                // なった時点で conv の意味が失われている）。`on_ime_mode_focus_changed`
                // と対称に、confirm-gate の override と所有権世代を併せて
                // クリア・無効化し、最大 `SHIFT_CONV_GUARD_ENTRY_SUSPEND_CAP_MS`
                // 分の猶予が無関係な後続の送信に残留しないようにする。
                self.output.confirm_gate_deadline_override_ms.set(0);
                self.output.bump_shift_conv_guard_gen();
            }
        }
        // 随伴 eager warmup（SetOpen(true) 直後の VK_IME_ON）は ADR-212 P4 で撤去した。
        if open {
            tracing::debug!("[composition] ImeEffect::SetOpen(true) → marking cold");
            self.output
                .mark_composition_cold(crate::output::ColdReason::SetOpenTrue);
        } else {
            tracing::debug!("[composition] ImeEffect::SetOpen(false) → marking cold (prevent warm+TSF Enter leak)");
            self.output
                .mark_composition_cold(crate::output::ColdReason::SetOpenFalse);
        }
        receipt.settle(self);
    }

    /// `apply_ime_open` 用の `ImeControlView` を構築する。
    ///
    /// `applied` には呼び出し元が持つ `AppliedImeState::applied_open()` の戻り値を渡す。
    /// `None`（未適用・`AppliedImeState::Unknown`）は `ControlLog.shadow_on`
    /// の `None`（未知）へそのまま伝播する——`Some(false)`（確認済み OFF）
    /// と潰して混同してはならない（BUG-113 Blocker、docs/known-bugs.md 参照）。
    #[tracing::instrument(level = "debug", skip_all, fields(?applied))]
    pub(crate) fn build_ime_control_view(
        &self,
        applied: Option<bool>,
    ) -> crate::state::ImeControlView<'_> {
        let class_name = if self.focus.is_focused() {
            self.focus.class_name()
        } else {
            ""
        };
        let shadow_on = applied;
        // ADR-293(BUG-234): OwnSendのスタンプ先(`apply_mechanism`はOSから自前取得しない、
        // round6 V4-2)。
        let mozc_target = self.mozc_target();
        // ADR-293 10節step4: direct actuationの宛先(`cmd_window_handle`)。読めていなければ
        // `None`(= `mozc_direct_ready` も偽、`decide_chain`はCHAIN_GJI_ONLYのまま変えない)。
        let mozc_direct_cmd_window_handle = self.mozc_direct_target();
        crate::state::ImeControlView {
            focus: crate::state::FocusFacts {
                class_name,
                profile: self.current_app_profile(),
                // ADR-089 §6 Phase C item 12: 同期 ROMAN 補完（ADR-086 INV-14）の
                // `ActuationTarget` 照合基準。`executor.rs::dispatch_ime_set_open` の
                // async 経路が `ActuationTarget::capture(focus_gen)` に渡すのと同じ値。
                focus_gen: self.output.ime_mode_focus_gen.get(),
                mozc_target,
                mozc_direct_cmd_window_handle,
            },
            observed: crate::state::ObservedState::from_snapshot(crate::tsf::observer::tsf_obs()),
            control: crate::state::ControlLog { shadow_on },
            belief_input_mode: awase::engine::InputModeState::Unknown,
        }
    }

    /// 事前構築済みの `ImeControlView` を受け取る中核実装。
    ///
    /// `tsf_obs()` の重複呼び出しを避けるため view は呼び出し元が一度だけ構築して渡す。
    /// 戦略選択と実行は [`crate::ime_controller::ImeController`] が唯一の SSOT として担う。
    // PlatformRuntime 委譲メソッド群との一貫した API 配置のため
    // `&self` を維持する。
    #[allow(clippy::unused_self)]
    pub(crate) fn apply_ime_open_with_view(
        &self,
        order: crate::state::actuation_chain::ActuationOrder,
        view: &crate::state::ImeControlView<'_>,
    ) -> (
        awase::platform::ImeOpenOutcome,
        crate::state::actuation_decision_record::ActuationDecisionRecord,
    ) {
        let open = order.open();
        let (outcome, record) = crate::ime_controller::ImeController::apply(order, view);
        tracing::debug!("[apply-ime] open={open} → outcome={outcome:?}");
        (outcome, record)
    }

    /// `set_ime_open`（トレイトメソッド）の `ActuationOrder` 版
    /// （ADR-090 §2.A 設計案 3、§6 ステップ 5 item 20）。
    ///
    /// # なぜトレイトメソッドではなくこちらを使うのか
    ///
    /// `PlatformRuntime::set_ime_open(&mut self, open: bool) -> bool`
    /// （`src/platform.rs` の**トレイト定義**）には引数を足せない。実 actuation
    /// 入口 8 つのうち 2 つ（`ime_refresh.rs` の focus change 強制 OFF と
    /// drift correction の ImmCross 分岐）がそのトレイトメソッドを通っていたため、
    /// `WindowsPlatform` の inherent メソッドとして `ActuationOrder` を受ける
    /// 版を足し、そちらへ移した。**トレイトメソッド側は呼び出し元ゼロの
    /// 死んだ入口になる**（`ime_open_actuation_entry_points_are_accounted_for`
    /// が `.set_ime_open(` の本番呼び出し 0 件を固定する）。
    ///
    /// ADR-090 §2.A A-2（2026-09-19）: 授権が下りていない場合は書き込まず
    /// `false` を返す。**この関数は`ImeController::apply`/
    /// `run_open_chain_async`のチェーンを経由しないため、A-2着手時に
    /// この3つ目の合流点が見落とされていた**（`log_shadow_warrant`は
    /// 呼んでいたが`into_actuation()`のチェックが無く、warrantを計算した
    /// 直後に`drop(order)`で捨てて無条件書き込みしていた）。呼び出し元
    /// （`ime_refresh.rs`のfocus change強制OFF・drift correctionのImmCross
    /// 分岐）は既に戻り値を無視していないか確認済み——後者は`record_optimistic`
    /// を無条件で呼んでいたため、この修正と対で戻り値を見るよう直す。
    pub(crate) fn set_ime_open_ordered(
        &mut self,
        order: crate::state::actuation_chain::ActuationOrder,
    ) -> bool {
        crate::state::sync_actuation::log_shadow_warrant("set_ime_open", &order);
        let open = order.open();
        // `order` は**値で**受け取り、ここで消費する。1 つの `ActuationOrder`
        // = 高々 1 回の write という `Actuation` のアフィン性（ADR-089 INV-41）を、
        // チェーンを通らないこの経路でも保つため——参照で受けると同じ order で
        // 2 回書けてしまう。
        if order.into_actuation().is_none() {
            return false;
        }
        PlatformRuntime::set_ime_open(self, open)
    }

    // ── タイマー問い合わせ ──

    /// エンジンの親指シフト FSM タイマー（PENDING / SPECULATIVE）が活性かどうかを返す。
    ///
    /// タイピング中はフォーカス分類をスキップするためのガード判定に使用する。
    /// タイマー ID の詳細を focus 層に露出しないためのカプセル化。
    #[must_use]
    pub fn is_engine_processing(&self) -> bool {
        use awase::engine::{TIMER_PENDING, TIMER_SPECULATIVE};
        self.timer.is_active(TIMER_PENDING) || self.timer.is_active(TIMER_SPECULATIVE)
    }

    // ── フォーカス委譲メソッド ──

    /// 与えた窓の IME 制御プロファイル（ADR-294 決定8、トレイのリセットの対象の窓）。
    #[must_use]
    pub fn app_profile_for_hwnd(&self, hwnd: windows::Win32::Foundation::HWND) -> AppImeProfile {
        self.focus.profile_for_hwnd(hwnd)
    }

    /// フォーカス中アプリの IME 制御プロファイルを返す。
    #[must_use]
    pub const fn current_app_profile(&self) -> AppImeProfile {
        self.focus.current_profile()
    }

    /// ADR-293(BUG-234、Opusレビュー指摘3-g): `OwnSend`のスタンプ先の`(tid,pid)`——フォーカス中
    /// 窓のスレッド。`build_ime_control_view`・`set_ime_open`・`runtime/open_chain.rs::imm_cross_write`
    /// が同じ式を別々に計算していたのをこの1関数にまとめた(読み側`mozc_shm_shadow.rs`の計算式が
    /// 将来変わったとき、スタンプ側だけ取り残される実装バグを防ぐ——項目0の(tid,pid)一致判定は
    /// この2つの式が一致することに依存する)。フォーカス未取得・スレッドが取れない場合は`None`。
    #[must_use]
    pub fn mozc_target(&self) -> Option<(u32, u32)> {
        let hwnd_addr = self.focus.current.hwnd;
        let pid = self.focus.current.pid;
        if hwnd_addr == 0 || pid == 0 {
            return None;
        }
        let tid = crate::observer::mozc_shm::thread_of_window(hwnd_addr);
        (tid != 0).then_some((tid, pid))
    }

    /// ADR-293 10節step4: `mozc_shm_shadow.rs`が読んだdirect actuationの宛先を
    /// 更新する(`(tid, pid, cmd_window_handle)`。`cmd_window_handle == 0`
    /// ("まだ窓が無い")・version 6未満・読めなかったときは`None`)。読むたびに
    /// 無条件で上書きする(`mozc_shm.polling`等と同じ、古い値を残さない)。
    ///
    /// round2 R2-2でプロセス全体の回路遮断(`mozc_direct_circuit_broken`)に変えたため、
    /// ここで`cmd_window_handle`の変化を見て解除する処理は無くなった——解除は
    /// `clear_mozc_direct_circuit_broken_if_alive`(forkからの本物のackを見たとき)だけが行う。
    pub(crate) fn set_mozc_direct_readiness(&mut self, target: Option<(u32, u32, u64)>) {
        self.mozc_direct = target;
    }

    /// ADR-293 10節step4: 現在のフォーカス(`mozc_target()`)向けのdirect actuation宛先
    /// (`cmd_window_handle`)が分かっているか。`(tid,pid)`が`mozc_target()`と一致しない
    /// (フォーカスが変わった直後、まだ新しい値が来ていない)ときは`None`——古いスレッド宛の
    /// 宛先を使わない。10節step6: この対象が`mark_mozc_direct_unusable`で「使用不可」
    /// マークされている間も`None`(次のフォーカス変更まで、一時的な拒否)。Opusレビュー
    /// `opus-review-step2to6` round2 R2-2: プロセス全体が回路遮断(`mozc_direct_circuit_broken`)
    /// されている間も`None`(窓を問わない)。
    #[must_use]
    pub(crate) fn mozc_direct_target(&self) -> Option<u64> {
        if self.mozc_direct_circuit_broken {
            return None;
        }
        let target @ (tid, pid) = self.mozc_target()?;
        if self.mozc_direct_unusable_for == Some(target) {
            return None;
        }
        self.mozc_direct
            .filter(|&(t, p, _)| t == tid && p == pid)
            .map(|(_, _, handle)| handle)
    }

    /// ADR-293 10節step6: `(tid,pid)`をdirect actuation使用不可にする(一時的な拒否、
    /// `report_mozc_shm`が`ConsumedUnusable`を返したとき、呼び出し元`mozc_shm_shadow.rs`
    /// 経由)。次のフォーカス変更まで`mozc_direct_target()`がこの対象に対して`None`を返す。
    pub(crate) fn mark_mozc_direct_unusable(&mut self, target: (u32, u32)) {
        self.mozc_direct_unusable_for = Some(target);
    }

    /// ADR-293 10節step6: フォーカスが変わったら使用不可マークを解除する
    /// (`mozc_shm_shadow.rs`が`focus_changed`のときに呼ぶ)。
    pub(crate) fn clear_mozc_direct_unusable(&mut self) {
        self.mozc_direct_unusable_for = None;
    }

    /// Opusレビュー`opus-review-step2to6` M5→round2 R2-2: direct actuationの経路自体が
    /// 死んでいると判定し、**プロセス全体**を回路遮断する(`report_mozc_shm`が
    /// `ConsumedUnusableNoAck`を返したとき、nonce有りの送信にackが一度もcapまで来なかった、
    /// 呼び出し元`mozc_shm_shadow.rs`経由)。round1は`(tid,pid,cmd_window_handle)`単位の
    /// 単一スロットで持っていたが、窓を行き来するたびに前の窓のマークが上書きされ、
    /// 行き来するたびに操作を失い続ける事故があった(round2 R2-2)。名前の不一致や
    /// ワイヤー不一致のような原因はプロセス全体に効くので、プロセス全体で止める方が
    /// 原因に合っている。解除は`clear_mozc_direct_circuit_broken_if_alive`のみ。
    pub(crate) fn mark_mozc_direct_circuit_broken(&mut self) {
        if !self.mozc_direct_circuit_broken {
            // Opusレビュー`opus-review-step2to6` round3 R3-1: 遮断が立ったこと自体が
            // awase.logから分からないと、実測中に「MozcDirectが途中から動いていない」
            // ことを見落とす。原因のnonce・フォーカス中の対象を添える。
            tracing::warn!(
                target: "awase::mozc_shm",
                "[mozc-direct] circuit broken (nonce={} target={:?}): \
                 ackが一度もcapまで来なかった、プロセス全体でMozcDirectを使用不可にする",
                crate::hook::last_issued_direct_actuation_nonce(),
                self.mozc_target(),
            );
        }
        self.mozc_direct_circuit_broken = true;
    }

    /// Opusレビュー`opus-review-step2to6` round2 R2-3: forkからの本物のack
    /// (`ack_nonce`が自分の発行した最後のnonceと一致、結果〈`Applied`/`Rejected`〉を
    /// 問わない)を1回でも観測したら、回路遮断を解除する——「経路が生きている証拠」を
    /// 見た時点で、遮断する理由(経路が死んでいるという判定)が成り立たなくなるため。
    /// `cmd_window_handle`の変化だけを解除条件にすると、Mozcが単に遅かっただけ(cap直後に
    /// 本物のackが`Applied`で届く)の場合でも、そのアプリのプロセスが終わるまで永久に
    /// MozcDirectを使わなくなってしまう(round2 R2-3が指摘した新しい固着)。
    pub(crate) fn clear_mozc_direct_circuit_broken_if_alive(&mut self, ack_nonce: Option<u32>) {
        if !self.mozc_direct_circuit_broken {
            return;
        }
        if ack_nonce.is_some_and(|n| n == crate::hook::last_issued_direct_actuation_nonce()) {
            // round3 R3-1: 遮断と対になる解除もログに残す(いつ・どのnonceで戻ったか)。
            tracing::info!(
                target: "awase::mozc_shm",
                "[mozc-direct] circuit cleared (nonce={}): forkからの本物のackを観測した",
                crate::hook::last_issued_direct_actuation_nonce(),
            );
            self.mozc_direct_circuit_broken = false;
        }
    }

    /// 同一フォーカスプローブ内で取得済みの process_name を再利用して更新する。
    pub fn update_focus_info_with_process_name(
        &mut self,
        process_id: u32,
        class_name: String,
        hwnd: usize,
        process_name: Option<String>,
    ) {
        self.focus
            .update_with_process_name(process_id, class_name, hwnd, process_name);
    }

    /// IMM 能力キャッシュに学習結果を追加し、ファイルに永続化する。
    pub fn learn_imm_capability(
        &mut self,
        process_name: String,
        class_name: String,
        cap: ImmCapability,
    ) {
        self.focus
            .learn_imm_capability(process_name, class_name, cap);
    }

    /// 学習済みの IMM 能力を全て捨てる（BUG-108）。捨てた件数と、`cache.toml` へ反映できたかを返す。
    pub fn clear_imm_capability_cache(&mut self) -> (usize, bool) {
        self.focus.clear_imm_capability_cache()
    }

    /// `ImmGetDefaultIMEWnd`=NULL の観測を記録する（BUG-56: 閾値回連続で初めて確定）。
    pub fn record_imm_null_probe(&mut self, process_name: String, class_name: String) {
        self.focus.record_imm_null_probe(process_name, class_name);
    }

    /// 非 NULL 観測を得たら「疑い」カウントをクリアする（BUG-56）。
    pub fn clear_imm_pending_unavailable(&mut self, process_name: &str, class_name: &str) {
        self.focus
            .clear_imm_pending_unavailable(process_name, class_name);
    }
}
