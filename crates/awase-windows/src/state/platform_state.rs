use crate::focus::{AppKind, FocusKind};
use awase::engine::InputModeState;

use super::belief::ImeBelief;
use super::evidence::{self, IntentWitness, Observed};
use super::force_guard::{ForceGuard, ForceOnReason};
use super::hook_state::SyncKeyGate;
use super::ime_event::{
    ChordKind, HwndId, ImeEvent, ImeEventEnvelope, ImePolicyProfile, InputModeApplyResult,
    InputModeApplyStrategy, ObservationConfidence, ObservationSource, UserIntentSource,
};
use super::ime_event_log::ImeEventLog;
use super::ime_model::{AppliedImeState, ImeApplyAcceptance, ImeModel};
use super::input_barrier::InputBarrier;
use super::mode_key_pass::ModeKeyPassLatch;
use super::scoped_latch::ScopedOneShot;
use super::{ApplyGeneration, TickMs};
use crate::journal::{JournalEntry, UnifiedJournal};

// OS（フォアグラウンド）を読む殻。核の `_in_scope` 版を呼ぶ1行だけを置く（FCIS P2）。
#[cfg(windows)]
mod shell;

// ────────────────────────────────────────────────────────────────────────────
// ImeStateHub
// ────────────────────────────────────────────────────────────────────────────

/// IME 観測・判断を担う凝集ユニット。
///
/// `PlatformState` から IME 関連フィールドを切り出すことで、
/// 「観測」「フォーカス状態」「フック設定」の混在を解消する。
///
/// - `belief`        : input_mode / is_japanese_ime / prev_conversion_mode〈予測の `conv_raw` 用〉（IME ON/OFF 自体は shadow_model が SSOT）
/// - `shadow_model`  : IME ON/OFF と force_guards / observe_miss_monitor を持つ SSOT
#[derive(Debug)]
pub struct ImeStateHub {
    /// input_mode・is_japanese_ime・prev_conversion_mode を保持する。
    pub(crate) belief: ImeBelief,
    /// IME 状態変更 event の `seq` 採番器（ADR-232 D2: 旧リングバッファは撤去）。
    pub(crate) event_log: ImeEventLog,
    /// 時刻の供給元（実機は実時計、閉ループ・テストは仮想時計。`state/hub_clock.rs`）。
    clock: super::hub_clock::HubClock,
    /// 統合ジャーナル: エンジン + IME 両イベントを記録する。
    pub(crate) journal: UnifiedJournal,

    /// Shadow IME モデル (Step 1)。Phase 3a で recovery 統合済。
    /// IME ON/OFF (desired_open / applied_open) と force_guards / observe_miss_monitor を持つ SSOT。
    shadow_model: ImeModel,

    /// ユーザーが明示的に IME OFF にした最終時刻 (tick_ms)。
    ///
    /// `FocusChanged` でクリアされない永続フィールド。複数の rapid focus 変化が連続する
    /// 場合（仮想デスクトップ切替等）でも、最初のフォーカス変化後に `last_intent` が
    /// クリアされても guard が機能し続けるようにする。
    ///
    /// - SyncKey / PhysicalImeKey / Command による `target=false` で更新。
    /// - SyncKey / PhysicalImeKey / Command による `target=true` でリセット。
    /// - FocusChanged / Recovery / HwndCache ではリセットしない。
    ///
    /// BUG-48 修正（PR #44）により `Command` ソースは `handle_engine_set_open`
    /// 経由でのみ発行されるようになり、エンジン内部の対称 echo（旧 `ActivationSync`。
    /// ADR-213 P2c で撤去済み）とは完全に分離された。
    /// つまり `Command` は「Ctrl+無変換 等デフォルトキーバインドでの明示 IME OFF/ON」を
    /// 表す実ユーザー操作専用ソースであり、SyncKey/PhysicalImeKey と同じ扱いにできる。
    last_user_explicit_off_ms: u64,

    /// `last_user_explicit_off_ms` を記録した時点の前面プロセスの ID。0 = 不明（BUG-218）。
    ///
    /// フォーカスの検出は周期で動くので、追跡中の窓（`FocusStore`）は実際の前面より遅れることがある。
    /// 遅れている間に押された明示 OFF が「どのプロセスの中で押されたか」は、押した瞬間の前面を
    /// 読まないと分からない。TsfNative 窓へ入るときのキャッシュの ON 復元が、入場先と同じプロセスで
    /// 押された新しい OFF を古い ON で上書きしないための弁別子（`focus::tsf_cache_restore`）。
    last_user_explicit_off_pid: u32,

    /// 前面プロセスの読み口。実機は殻が `win32::foreground_scope` を渡す（state 層が Win32 に依存しない）。
    /// 既定は常に不明（テスト・閉ループ）。
    foreground_scope_source: fn() -> crate::state::foreground_scope::ForegroundScope,

    /// ADR-295: 閉の読みの保留に使う OS 側の事実(IME が GJI 系か・観測の composing・GJI の候補窓・直近の GJI の書き込み)の
    /// 読み口。引数は今の tick(ms)。実機は殻(`shell.rs`)が TSF の観測を読む関数を渡す。既定は全部偽(IME 不明 = 保留しない。
    /// テスト・閉ループ)。追跡の段階(旧・Z)はハブ自身が持つので、[`Self::composition_evidence_at`] が埋める。
    composition_source: fn(u64) -> crate::state::composition_evidence::OsCompositionFacts,
    /// ADR-295 U3: 保留した閉の読みの journal に添える窓のクラス名・スレッドの ID の読み口(引数は窓のハンドル)。
    /// 実機は殻が渡す。既定は取れない(`(None, None)`)。保留したときだけ呼ぶ。
    window_identity_source: fn(usize) -> (Option<String>, Option<u32>),
    /// ADR-295: 起動から保留した閉の読みの数(診断・閉ループのハーネスの仕分け用。判断には使わない)。
    closed_reads_held: u64,
    /// ADR-295 決定1⁗: 直近の窓切替(`FocusChanged`)のときの GJI の候補窓の SHOW の通番。これと今の通番が同じなら、候補窓の
    /// 可視は前の窓から残ったもので、閉の保留の証拠に数えない。
    candidate_show_seq_at_focus: Option<u32>,

    /// エンジンが明示的 IME ON/OFF を適用した最終時刻 (tick_ms)。0 = 未操作。
    ///
    /// `handle_engine_set_open` が実際に apply を実行したときに更新される。
    /// idle-conv-check が明示的 IME 操作直後に belief を上書きしないよう
    /// `EXPLICIT_IME_SUPPRESS_MS` の間スキップするために参照する。
    last_explicit_ime_action_ms: u64,

    /// 直近の `KeyEffectPredicted` を dispatch した打鍵が、値を付けた軸（時刻 `tick_ms`、ADR-260 決定2）。
    /// 直接観測の窓の読みを捨てる軸の判定に使う。`ImeModel::key_effect()` は新しい予測が触れない軸に前の未照合の値を持ち越し、
    /// 時刻も新しい打鍵のものにするので、軸の判定には使えない。
    press_axes: Option<(u64, super::external_change_watch::PressAxes)>,

    /// 現在のフォーカス先で、フォーカスを得てから `conversion_mode` を持つ IME の読みが 1 回以上成功したスコープ（ADR-260 決定1）。
    /// 窓内の読みが効く窓かの判定に使う。`FocusChanged` で失効する（プロセス全体の時刻にしない。別アプリで読めた直後に
    /// 観測の無い窓へ移ると、前の窓の読みで観測可能と誤判定する）。
    conv_read_ok_scope: Option<crate::state::foreground_scope::ForegroundScope>,

    /// 対象 (`HwndId`) ごとの明示意図ストア（ADR-087 §5 Phase 1' 配線、
    /// BUG-51 追補 v3）。
    ///
    /// `record_explicit_intent`（本物のユーザー操作と確定できる3箇所からのみ
    /// 呼ばれる）が書き込み、`effective_open()` が `FocusChanged` をまたいだ
    /// 明示意図の優先読み取りに使う。`issue_open_warrant()` への配線は
    /// まだ無く、Phase 3 本体のスコープ。
    intent_store: super::intent_store::IntentStore,

    /// ADR-294 決定2(U1)・決定9: awase の回復キーが出した `SetOpen` の押下 ID と向き(開く方向は開、閉じる方向〈Ctrl+無変換〉は
    /// 閉)。`dispatch_set_open` がこの押下のこの向きだけ、実質 TSF ネイティブの窓でも `applied` の already-matched 省略をしない
    /// (他の押下は ADR-208 L3' の A/B 待ちのまま)。
    recovery_press: Option<(awase::types::PressId, bool)>,

    /// 無変換/変換の生キーを IME 側へ通過させた直後だけ有効な一回マーク。
    ///
    /// ADR-187 follow 方式: 生キー配送の結果は awase には分からないため、短時間だけ
    /// typing-idle ガードを迂回して観測し、観測成功後に古い明示意図を捨てる。
    /// 寿命判断そのものは `state/mode_key_pass.rs::ModeKeyPassLatch`（Win32非依存）に委譲する
    /// （design-patterns-review.md 提案3）。ここは副作用（`intent_store`/`dispatch_event`）を
    /// 適用する側に回る。
    mode_key_pass_mark: ModeKeyPassLatch<crate::state::foreground_scope::ForegroundScope>,

    /// 外部注入の IME キー直後だけ開く短い監視窓（ADR-205、BUG-172）。読めない窓（`Imm32Unavailable`）で、
    /// 窓の中の prefetch 済みの開閉の読みが基準値から変わったときだけ実状態へ追随する。寿命・基準値の判断は
    /// `state/external_change_watch.rs`（Win32非依存）に委譲し、ここは副作用の適用側。
    external_change_watch: super::external_change_watch::ExternalChangeWatch<
        crate::state::foreground_scope::ForegroundScope,
    >,

    /// 最後に外部変化へ追随した時刻（ms）。追随の直後に、閉じる前の GJI I/O 推測が `ObserverPoll(true)` で
    /// 追随結果を上書きしないための柵（`observe_gji_after_focus` の第1引数）に使う（ADR-205 round3 m1）。
    last_external_change_ms: u64,
    /// 直前に journal へ記録した `MozcShm` の報告（開閉・窓・フォーカスの世代）。同じ報告が続くときは reduce だけして
    /// journal には書かない（観測の TTL を延ばすために毎 tick 報告するので、書くと State の枠〈2048〉が約 17 分で
    /// 入れ替わる。ADR-268 D1、レビュー M3）。値・窓・世代のどれかが変われば書く。
    last_mozc_shm_journaled: Option<(bool, HwndId, u64)>,

    /// `effective_open()` の IntentStore 分岐が `shadow_model` と異なる値を
    /// 返している（＝実際に override している）間 `true`。遷移時のみ INFO
    /// ログを出すための dedup 用（BUG-51 追補 v3）。`&self` の `effective_open()`
    /// から更新するため `Cell`——`ImeStateHub` は単一 UI スレッドが所有する
    /// （`with_app` パターン）ため `!Sync` でも問題ない。
    intent_override_logged: std::cell::Cell<bool>,
    /// 直近に返した `effective_open_at` の値(反転の診断ログ用、BUG-189)。値の判断には使わない。
    last_effective_open: std::cell::Cell<Option<bool>>,
    /// 直近に `[mrt-shadow]` を出した (旧, 新) の観測時刻(重複ログの抑止、ADR-233)。値の判断には使わない。
    last_mrt_shadow: std::cell::Cell<Option<(std::time::Instant, std::time::Instant)>>,

    /// [`ImeStateHub::resolve_warmup_ime_on`] の `off_drift_active` ゲートが
    /// `ApplyGeneration` 専用アロケータ（ADR-106 決定1）。`event_log.next_seq()`
    /// から独立しており、診断ログの記録有無と generation の一意性が無関係になる。
    generation_alloc: super::GenerationAllocator,

    /// 「この押下で既に書いた」の予約（`last_written_press`、ADR-208 決定2 D1）。belief ではない
    /// （`ImeModel` の外。`ImeEvent` を介さず、order の発行時点で `claim_press_write` が更新する）。
    press_ledger: super::press_ledger::PressLedger,

    /// ADR-282 V1: 候補 Z(スコープごとのラッチ、O8・O9)の shadow。**観測のみ**: 旧の belief・Engine・IME への書き込み・
    /// 意図・drift には何も入れず、旧との比較を journal(`JournalEntry::BeliefV2`)と `[belief-v2]` に残すだけ。
    /// 入力は `dispatch_event` を通る事象の写像(`scope_belief::scope_event_of`)・殻が渡す窓切替と Z 自身の打鍵の予測。
    scope_shadow: crate::state::scope_belief::ScopeBelief,
    /// 直近に比較した (旧の開, Z の開, 旧の開かつかな, Z の開かつかな)。変わったときだけ journal に残す。
    scope_shadow_last: Option<(bool, bool, bool, bool)>,
    /// 窓切替の処理の途中(`scope_shadow_focus` から `scope_shadow_end_focus` まで)は比較しない(旧の窓切替の後処理が
    /// 終わる前の中間の値を記録しない)。
    scope_shadow_hold: bool,
    /// ADR-282 V2: Engine の入力の belief([`Self::engine_belief`])を Z から読むか(設定 `general.belief_v2`、設定の既定は `true`〈V2-3〉。
    /// ここの初期値は偽で、起動時に設定から入る。ハーネス・単体テストは明示的に切り替えない限り旧)。
    engine_belief_z: bool,
}

/// ADR-282 V2: Engine の入力に渡す belief([`ImeStateHub::engine_belief`])。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineBelief {
    /// IME が開いているか(`InputContext::ime_on`)。
    pub open: bool,
    /// 入力モード(`InputContext::input_mode`)。
    pub input_mode: InputModeState,
}

/// [`ImeStateHub::capture_poll_state`] で取得する IME ポーリング入力スナップショット。
///
/// `poll_and_classify_ime` / `classify_fetched_snapshot` の 4 引数をひとつにまとめることで
/// `ir_poll_and_learn` 内の同一フィールド二重読み取りを解消する。
#[derive(Clone, Copy)]
pub(crate) struct ImePollState {
    pub(crate) ime_on: bool,
    pub(crate) force_guard: bool,
    pub(crate) input_mode: InputModeState,
    pub(crate) eisu_candidate: Option<crate::state::eisu_candidate::EisuCandidate>,
}

/// [`ImeStateHub::evaluate_drift`] の戻り値。定義は ungated な
/// `state/drift_correction.rs` へ移した（Linux ホストのテストから判定本体を呼ぶため）。
pub(crate) use super::drift_correction::DriftCorrection;

/// ADR-295: 保留するかを判断する閉の読み 1 件の事実(journal の記録にも使う)。
#[derive(Clone, Copy)]
struct HeldReadFacts {
    /// 経路(`observed` / `direct-follow` / `external-change`)。
    via: &'static str,
    source: ObservationSource,
    confidence: ObservationConfidence,
    /// 観測が持つ窓(無ければ今のフォーカス、どちらも無ければ `NULL`)。
    hwnd: HwndId,
    /// この読み自身の conv(直接観測の窓だけが持つ)。
    read_conv: Option<u32>,
    /// 呼び出し側が IME を同定して渡すとき(直接観測の窓)。`None` は OS 側の読み口の値を使う。
    gji_family_hint: Option<bool>,
}

/// ADR-283 G2(観測のみ、2026-10-28 Opus レビューを受けて直接配線から戻した): 字形(タスクバーの入力インジケーター)を
/// `ImeStateHub::dispatch_event_with_scope` が候補 Z へ事象をどう渡すか(issue #948・#949)。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeRoute {
    /// 既定: `scope_belief::scope_event_of` で写して渡し、旧と比べる。
    Mapped,
    /// 渡さず比べない。呼び出し元が旧の reduce の結果を見てから `scope_shadow_after_dispatch` で渡す。
    Deferred,
}

/// 候補 Z([`ImeStateHub::scope_shadow`])の証拠に入れたら、という**試算専用**の方針。本番の `scope_shadow` には付けない
/// ([`ImeStateHub::scope_shadow_glyph_preview`] がこの方針を付けたクローンで試算するだけ)。
///
/// G1 のオラクル(`belief_engine_glyph_comparison`、2026-10-28 実測。ただし #897 未マージ・golden 未コミットで
/// 本番の構成〔契機・読み時刻・`StateChange` の有無〕とは前提が異なる、Opus レビュー指摘 M1・M2 参照)では、
/// ここで選んだ値とその対抗案(2回一致あり・staleなし)との間で I1・I2・I3・I4 の件数に差が無かった(全て 0 件で引き分け)。
/// 引き分けのときの規則:
/// - `eisu`: ADR-283 の規則(「差が無ければ規則の少ない方」) に従い `SkipOnMsIme`((b)案)を採る。
/// - `two_reads`: オラクルで益が確認できなかったので、規則を増やさない(`false`)。
/// - `stale`: U-G2 の決定(事象ベースの鮮度)をそのまま採る(`true`)。
/// - `lag_ms`: 本番の `GLYPH_KEY_FENCE_MS`(実機の押下→字形の遅れの実測、1300ms)と同じにする。
const GLYPH_POLICY: crate::state::scope_belief::GlyphPolicy =
    crate::state::scope_belief::GlyphPolicy {
        lag_ms: crate::tuning::GLYPH_KEY_FENCE_MS,
        stale: true,
        two_reads: false,
        eisu: crate::state::scope_belief::EisuGlyph::SkipOnMsIme,
    };

impl ImeStateHub {
    /// 時計を注入して初期化する。`hook` に依存しないので、テスト・閉ループは仮想時計
    /// （`HubClock::manual`）を渡せる。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn with_clock(clock: super::hub_clock::HubClock, journal_clock: quanta::Clock) -> Self {
        Self {
            belief: ImeBelief::default(),
            event_log: ImeEventLog::default(),
            clock,
            journal: UnifiedJournal::new_with_clock(
                crate::journal::DEFAULT_CAPACITY,
                journal_clock,
            ),
            shadow_model: ImeModel::default(),
            last_user_explicit_off_ms: 0,
            last_user_explicit_off_pid: 0,
            foreground_scope_source: || crate::state::foreground_scope::ForegroundScope::INVALID,
            composition_source: |_| {
                crate::state::composition_evidence::OsCompositionFacts::default()
            },
            window_identity_source: |_| (None, None),
            closed_reads_held: 0,
            candidate_show_seq_at_focus: None,
            last_explicit_ime_action_ms: 0,
            press_axes: None,
            conv_read_ok_scope: None,
            intent_store: super::intent_store::IntentStore::default(),
            recovery_press: None,
            mode_key_pass_mark: ModeKeyPassLatch::new(),
            external_change_watch: super::external_change_watch::ExternalChangeWatch::new(),
            last_external_change_ms: 0,
            last_mozc_shm_journaled: None,
            intent_override_logged: std::cell::Cell::new(false),
            last_effective_open: std::cell::Cell::new(None),
            last_mrt_shadow: std::cell::Cell::new(None),
            generation_alloc: super::GenerationAllocator::new(),
            press_ledger: super::press_ledger::PressLedger::default(),
            // ADR-283 G2: 本番の Z には字形の方針を付けない(観測のみに戻す。`scope_shadow_glyph_preview` が
            // クローンに付けて試算する)。
            scope_shadow: crate::state::scope_belief::ScopeBelief::with_new_thread_prior(
                crate::tuning::KEY_EFFECT_SETTLE_MS,
            ),
            scope_shadow_last: None,
            scope_shadow_hold: false,
            engine_belief_z: false,
        }
    }
}

impl ImeStateHub {
    /// Event に seq を採番し、shadow_model に reduce して journal に記録する (Step 1)。
    ///
    /// `event_log.record_at()` だけを呼ぶより、こちらを使うと採番 + reduce が
    /// 同一 envelope で進む。write_* メソッドはこちらを使う。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    /// state/ 層が `hook::current_tick_ms()` を直接呼ばないよう注入する。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn dispatch_event(&mut self, event: ImeEvent, tick_ms: TickMs) {
        self.dispatch_event_with_scope(event, tick_ms, ScopeRoute::Mapped);
    }

    /// [`Self::dispatch_event`] の本体。`route` が [`ScopeRoute::Deferred`] なら、候補 Z へは何も渡さず比較もしない
    /// (呼び出し元が旧の reduce の結果を見てから [`Self::scope_shadow_after_dispatch`] で渡す)。issue #948・#949 の
    /// 直接観測の入力モードの読み(`follow_direct_read_in_scope`)だけが使う(`architecture_guard` が 1 件に固定)。
    fn dispatch_event_with_scope(&mut self, event: ImeEvent, tick_ms: TickMs, route: ScopeRoute) {
        // ADR-295: 入力中・変換中の IMM 系の「閉」の読みは、旧の belief にも候補 Z にも入れない(記録もしない)。
        if let ImeEvent::ObserverReported(o) = &event {
            let read = HeldReadFacts {
                via: "observed",
                source: o.source(),
                confidence: o.confidence(),
                hwnd: o.hwnd(),
                read_conv: None,
                gji_family_hint: None,
            };
            if self.holds_closed_read_while_composing(o.open(), tick_ms.0, read) {
                return;
            }
        }
        // ユーザー明示の IME OFF/ON を永続タイムスタンプに反映する。
        // FocusChanged で last_intent がクリアされても guard が機能し続けるよう、
        // ImeStateHub 側で独自に保持する。
        if let ImeEvent::UserImeSetIntent { target, source } = &event {
            if matches!(
                source,
                UserIntentSource::SyncKey
                    | UserIntentSource::PhysicalImeKey
                    | UserIntentSource::Command
            ) {
                if *target {
                    self.last_user_explicit_off_ms = 0;
                    self.last_user_explicit_off_pid = 0;
                } else {
                    self.last_user_explicit_off_ms = tick_ms.0;
                    self.last_user_explicit_off_pid = (self.foreground_scope_source)().pid;
                }
                // IntentStore への record() はここでは行わない（BUG-51 追補 v3 で移設）。
                // Command ソースは conv 由来の内部同期（EngineSync::DirectInput〈ADR-185で撤去済み〉 →
                // handle_engine_set_open → write_set_open_request）でも dispatch される
                // ため、このイベントだけでは「本物のユーザー操作」と区別できない。
                // 記録は実ユーザー操作と確定できる呼び出し元
                // （record_explicit_intent の doc 参照）が行う。
            }
        }
        // ADR-256（レビュー S3）: フォーカスが移ったら、awase の未確認の書き込み（控え・窓へ引き継いだもの）を捨てる。
        if matches!(
            event,
            ImeEvent::FocusChanged { .. } | ImeEvent::FocusHwndUpdated { .. }
        ) {
            self.external_change_watch.clear_awase_writes();
        }
        self.reset_window_facts_on_focus_changed(&event, tick_ms);
        // ADR-268 D1: 共有メモリの同じ報告の繰り返し（TTL を延ばすための毎 tick の報告）は、reduce はするが journal には書かない。
        let repeated_mozc_shm = match &event {
            ImeEvent::ObserverReported(o) if o.source() == ObservationSource::MozcShm => {
                let key = (o.open(), o.hwnd(), o.focus_epoch());
                let repeated = self.last_mozc_shm_journaled == Some(key);
                self.last_mozc_shm_journaled = Some(key);
                repeated
            }
            _ => false,
        };
        let (scope_event, compare) = match route {
            ScopeRoute::Mapped => self.scope_shadow_map(&event, tick_ms),
            ScopeRoute::Deferred => (None, false),
        };
        let time = self
            .event_log
            .record_at(&event, tick_ms, self.clock.now_instant());
        let envelope = ImeEventEnvelope { time, event };
        self.shadow_model.reduce(&envelope);
        if !repeated_mozc_shm {
            self.journal.record(JournalEntry::ImeEvent {
                event: envelope.event,
                event_seq: time.seq,
                tick_ms: time.tick_ms,
            });
        }
        self.scope_shadow_after_dispatch(scope_event, compare, tick_ms);
    }

    /// 窓切替(`FocusChanged`)で、窓ごとに控える事実を新しい窓の値にする(`dispatch_event_with_scope` から切り出した)。
    fn reset_window_facts_on_focus_changed(&mut self, event: &ImeEvent, tick_ms: TickMs) {
        // ADR-260 決定1: 読みが効く窓かの記録は、フォーカスを得てからの読みだけを数える（FocusChanged で失効）。
        if matches!(event, ImeEvent::FocusChanged { .. }) {
            self.conv_read_ok_scope = None;
        }
        // ADR-295 決定1⁗: この窓に入った時点の候補窓の SHOW の通番を控える。
        if matches!(event, ImeEvent::FocusChanged { .. }) {
            self.candidate_show_seq_at_focus =
                Some((self.composition_source)(tick_ms.0).gji_candidate_show_seq);
        }
    }

    /// ADR-282 V1: 事象を候補 Z の shadow へ写す(観測のみ。写す前の Z の読み出しと、今のフォーカスの世代で決める)。
    /// 2 つ目の値は、この事象の後に旧と Z を比べるか。窓切替(Z は殻の `scope_shadow_focus` が動かす)と打鍵の予測(殻の
    /// `scope_shadow_key` が Z の予測と一緒に比べる)は、ここでは比べない(旧だけが先に動いた中間の値を記録しない)。
    fn scope_shadow_map(
        &self,
        event: &ImeEvent,
        tick_ms: TickMs,
    ) -> (Option<crate::state::scope_belief::ScopeEvent>, bool) {
        let scope_event = crate::state::scope_belief::scope_event_of(
            event,
            &self.scope_shadow.view(),
            self.shadow_model.observations.current_fence().epoch,
            tick_ms.0,
        );
        let compare = crate::state::scope_belief::compares_after_dispatch(event);
        (scope_event, compare)
    }

    /// ADR-282 V1: 旧の reduce の後に、写した事象を Z の shadow へ渡して比べる。
    fn scope_shadow_after_dispatch(
        &mut self,
        scope_event: Option<crate::state::scope_belief::ScopeEvent>,
        compare: bool,
        tick_ms: TickMs,
    ) {
        let trigger = match scope_event {
            Some(crate::state::scope_belief::ScopeEvent::Explicit { .. }) => "explicit",
            Some(crate::state::scope_belief::ScopeEvent::Observed { .. }) => "observed",
            _ => "other",
        };
        if let Some(e) = scope_event {
            self.scope_shadow.evolve(e);
        }
        if compare {
            self.scope_shadow_compare(trigger, tick_ms, false);
        }
    }

    /// ADR-282 V1: 窓切替を Z の shadow へ渡す(観測のみ)。殻が、旧の窓切替の事象(`FocusChanged` など)を dispatch した直後に、
    /// スコープの鍵(`scope_belief::scope_key`)と窓の事実を添えて呼ぶ。比較は [`Self::scope_shadow_end_focus`] まで止める。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn scope_shadow_focus(
        &mut self,
        scope: crate::state::scope_belief::ScopeKey,
        facts: crate::state::scope_belief::WindowFacts,
        tick_ms: TickMs,
    ) {
        self.scope_shadow
            .evolve(crate::state::scope_belief::ScopeEvent::Focus {
                scope,
                facts,
                at_ms: tick_ms.0,
            });
        self.scope_shadow_hold = true;
    }

    /// ADR-282 V1: 窓切替の後処理が終わったら呼ぶ。比較を再開し、窓切替の時点の旧と Z を必ず 1 件残す。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn scope_shadow_end_focus(&mut self, tick_ms: TickMs) {
        self.scope_shadow_hold = false;
        self.scope_shadow_compare("focus", tick_ms, true);
    }

    /// ADR-282 V1: Z の shadow の読み出し(殻が Z 自身の打鍵の予測の入力を作るのに使う)。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn scope_shadow_view(&self) -> crate::state::scope_belief::ScopeView {
        self.scope_shadow.view()
    }

    /// 今の Z の shadow の窓の事実(殻が O5 の「直前の窓が読める Win32 の窓か」を判定するのに使う)。
    #[must_use]
    pub(crate) const fn scope_shadow_facts(
        &self,
    ) -> Option<crate::state::scope_belief::WindowFacts> {
        self.scope_shadow.focused_facts()
    }

    /// ADR-282 V1: 打鍵の後に呼ぶ。Z 自身の予測(`scope_belief::scope_event_of_prediction`、無ければ `None`)を Z へ渡し、
    /// 旧の予測(`apply_key_effect_prediction`)を反映した後の旧と比べる。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn scope_shadow_key(
        &mut self,
        event: Option<crate::state::scope_belief::ScopeEvent>,
        tick_ms: TickMs,
    ) {
        if let Some(e) = event {
            self.scope_shadow.evolve(e);
        }
        self.scope_shadow_compare("key", tick_ms, false);
    }

    /// ADR-283 G2(観測のみ): 今この字形の読み 1 件を候補 Z へ入れたら、Z の値が変わるか(**副作用なし**。本番の
    /// `scope_shadow` は変えない。[`GLYPH_POLICY`] を付けたクローンで試算する)。殻([`crate::runtime::indicator_glyph_shadow`])
    /// が、見本の表に照合してラベルが付いたとき(`LabelReading::Hit`)だけ呼ぶ。`event` は
    /// [`crate::state::scope_belief::ScopeEvent::Glyph`] 固定(呼び出し元が D4・D5 の `eligible`・D3-b の `ms_ime_native` を決める)。
    /// `eligible=false`・まだどのスコープにも入場していないときは `None`(対象外。核が無視するので試算しても情報が無い)。
    ///
    /// journal への記録は呼び出し元(`crate::runtime::indicator_glyph_shadow::preview_glyph_for_z`)の責任。belief は
    /// 読むだけで書かない。閉ループのハーネス(`tests/support/harness.rs`)からはまだ呼んでいない(2026-10-28 時点)。
    ///
    /// 比較は `(open, input_mode)` だけ(2026-10-28、Opus round2 R2-M2 の指摘: `ScopeView` を丸ごと比べると、字形が
    /// 読み取り時の値と同じ値を正しく読んだだけでも、根拠〔`basis`〕が `z-glyph` に変わる・打鍵の追跡〔`track`〕が
    /// 変わることで「違う」と判定されてしまい、「字形が Z の値を変えるか」を測れない)。
    #[must_use]
    pub fn scope_shadow_glyph_preview(
        &self,
        event: crate::state::scope_belief::ScopeEvent,
    ) -> Option<bool> {
        let crate::state::scope_belief::ScopeEvent::Glyph { eligible, .. } = event else {
            return None;
        };
        if !eligible || self.scope_shadow.focused_facts().is_none() {
            return None;
        }
        let before = self.scope_shadow.view();
        let mut trial = self.scope_shadow.clone().with_glyph(GLYPH_POLICY);
        trial.evolve(event);
        let after = trial.view();
        Some((after.open, after.input_mode) != (before.open, before.input_mode))
    }

    /// 旧の belief と Z の shadow を比べ、組が変わったとき(`always` なら必ず)journal に残す。食い違いの始まりと終わりは
    /// `[belief-v2]` として info でも出す。旧の値は `resolve_effective`(副作用なし)で読む。
    fn scope_shadow_compare(&mut self, trigger: &'static str, tick_ms: TickMs, always: bool) {
        use crate::state::scope_belief::{kana_on, mode_label};
        // 窓切替の後処理の途中と、まだ窓切替を受けていない(スコープが無い)間は比べない。
        if self.scope_shadow_hold || self.scope_shadow.focused_facts().is_none() {
            return;
        }
        let (resolution, decision) = self.resolve_effective(tick_ms);
        let old_open = decision.value;
        let old_basis = if decision.value == resolution.value {
            resolution.decided_by.label()
        } else {
            "intent-store"
        };
        let old_mode = self.shadow_model.input_mode();
        let z = self.scope_shadow.view();
        let key = (
            old_open,
            z.open,
            kana_on(old_open, old_mode),
            kana_on(z.open, z.input_mode),
        );
        let prev = self.scope_shadow_last.replace(key);
        if !always && prev == Some(key) {
            return;
        }
        let differs = |k: (bool, bool, bool, bool)| k.0 != k.1 || k.2 != k.3;
        if prev.map_or_else(|| differs(key), |p| differs(p) != differs(key)) {
            tracing::info!(
                "[belief-v2] {} trigger={trigger} old=(open={old_open} mode={} basis={old_basis}) \
                 z=(open={} mode={} basis={})",
                if differs(key) {
                    "食い違い開始"
                } else {
                    "食い違い終了"
                },
                mode_label(old_mode),
                z.open,
                mode_label(z.input_mode),
                z.basis,
            );
        }
        let facts = self.scope_shadow.focused_facts();
        self.journal.record(JournalEntry::BeliefV2 {
            record: crate::journal::BeliefV2Record {
                trigger,
                old_open,
                old_basis,
                old_mode: mode_label(old_mode),
                z_open: z.open,
                z_basis: z.basis,
                z_mode: mode_label(z.input_mode),
                open_differs: key.0 != key.1,
                kana_on_differs: key.2 != key.3,
                imm_trusted: facts.is_some_and(|f| f.imm_trusted),
                inherit_open_on_entry: facts.is_some_and(|f| f.inherit_open_on_entry),
                new_thread: facts.is_some_and(|f| f.new_thread),
            },
        });
    }

    /// 明示キー押下 `press` の向き `open` の書き込みを**予約**する（order の発行直前に呼ぶ。ADR-208 決定2 D1）。
    ///
    /// ImmCross の書き込みは async で完了が WM 経由で後から届くので、完了時でなく発行時に予約する
    /// （同じ打鍵の Engine の `SetOpen` が先に評価されて二重に送るのを防ぐ）。`UnsafeToToggle`/`Failed` で書けなくても
    /// 予約は解かない（同一押下内の再試行はしない。次の押下で直る）。判定は純粋な [`PressLedger::claim`]。
    /// 戻り値の `writes()` が `false`（同じ押下で既に書いた）なら、呼び出し側は order を発行せず書かない。
    /// 押下 ID の無い order（`press=None`）は記録に触れず `Unpressed`（従来どおり `applied` の省略に任せる）。
    ///
    /// 衝突（同じ押下で向きが違う経路）は journal（`PressWriteClaim`、派生の debug 行 `press write claim`）に残す。優先順位は Engine の明示コンボ > shadow
    /// （`state/press_ledger.rs` のモジュール doc）。
    pub(crate) fn claim_press_write(
        &mut self,
        press: Option<awase::types::PressId>,
        open: bool,
        source: super::press_ledger::PressSource,
    ) -> super::press_ledger::PressClaim {
        let claim = self.press_ledger.claim(press, open, source);
        if let Some(press) = press {
            self.journal.record(JournalEntry::PressWriteClaim {
                press: press.get(),
                open,
                source: source.label(),
                verdict: claim.label(),
            });
        }
        claim
    }

    /// 同期の書き込みが何も送らなかったとき（`press_ledger::outcome_sent_nothing`）、同一押下の予約を解く
    /// （次の経路〈同じ押下の Engine 等〉が改めて書ける。ADR-208 L1 / PR #419 Opus M-2）。async は完了が後から届くので解かない。
    pub(crate) fn release_press_write(&mut self, press: Option<awase::types::PressId>, open: bool) {
        if self.press_ledger.release(press, open) {
            if let Some(press) = press {
                self.journal.record(JournalEntry::PressWriteClaim {
                    press: press.get(),
                    open,
                    source: "release",
                    verdict: "released",
                });
            }
        }
    }

    /// shadow_model から派生した最新の explicit intent。
    ///
    /// (Step 2B 以降の SSOT。Priority 4-5 observer による上書きを block する根拠。)
    pub(crate) fn explicit_intent(&self) -> Option<bool> {
        self.shadow_model.last_intent.as_ref().map(|i| i.target)
    }

    /// 物理モードキーの打鍵時点で、表から予測した効果をbeliefへ反映する（ADR-191 決定3）。
    ///
    /// `ImeEvent::KeyEffectPredicted`の**唯一のdispatch元**。awaseはIMEへ書かない（生キーはそのまま通る）。
    /// 後から来る観測（settle後）が照合し、食い違えば観測が勝つ（`ImeModel::reduce`のfence）。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn apply_key_effect_prediction(
        &mut self,
        prediction: crate::state::key_effect_predictor::Prediction,
        tick_ms: TickMs,
    ) {
        // 開閉・入力モードも追跡状態も変わらない打鍵は何もしない。
        if prediction.effect.is_noop() && prediction.track == self.shadow_model.key_track() {
            return;
        }
        // ADR-260 決定2: 今回の打鍵が値を付けた軸を記録する（直接観測の窓の読みを捨てる軸の判定）。
        self.press_axes = Some((
            tick_ms.0,
            super::external_change_watch::PressAxes::from_effect(
                prediction.effect.open,
                prediction.effect.mode.is_some(),
            ),
        ));
        self.dispatch_event(
            ImeEvent::KeyEffectPredicted {
                open: prediction.effect.open,
                mode: prediction.effect.mode,
                track: prediction.track,
            },
            tick_ms,
        );
        // 開閉の予測は、この対象に残る古い明示意図（例: 起動直後の明示IME OFF）を置き換える。
        // `IntentStore`は`effective_open()`で`shadow_model`より優先されるので、消さないと予測が効かない
        // （読めないアプリでは観測が来ず、意図のTTL〈約30秒〉が切れるまで開閉の予測が無視される）。
        // 「同一対象では最新の決定が古い意図を置換する」という`IntentStore`自身の設計と、通過マークの
        // 観測（`consume_mode_key_pass_mark`）が同じ対象の意図を消す扱いに揃える。
        if prediction.effect.open.is_some() {
            if let Some(hwnd) = self.shadow_model.current_focus() {
                self.intent_store.remove(hwnd);
            }
        }
    }

    // ── 通過マーク（ADR-187）: 寿命判断は `ModeKeyPassLatch`（`state/mode_key_pass.rs`）に委譲する ──
    //
    // ここに残るのは、latch が返す判断・`PassEffect` を実際に適用する副作用（`intent_store.remove`・
    // `dispatch_event(ModeKeyPassedThrough)`）だけ（design-patterns-review.md 提案3）。
    // 各メソッドのシグネチャは委譲前と変えていない（呼び出し元・テストの変更を避けるため）。

    /// 無変換/変換の生キーを通過させたら呼ぶ（ADR-187）。現在のフォアグラウンドに対する一回マークを立てる。
    fn arm_mode_key_pass_mark_in_scope(
        &mut self,
        now_ms: u64,
        readable: bool,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        self.mode_key_pass_mark.arm(scope, now_ms, readable);
    }

    /// 立てた時点で読める窓だった通過マークが、窓の終了を待っているとき、その残り時間(ms)。
    /// 通過の途中で窓が読めなくなった（降格した）場合に、窓の終了時に`expire_mode_key_pass_mark`を呼ぶための
    /// 起床時刻に使う（読めない窓の`reschedule_ime_refresh`は通過マークが有効な間は何も予約しないため）。
    fn mode_key_pass_expiry_wait_ms_in_scope(
        &mut self,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<u64> {
        self.mode_key_pass_mark.expiry_wait_ms(
            now_ms,
            scope,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        )
    }

    /// awaseが実際にIMEへ書いた（`applied`を更新した）ことを、有効な通過マークへ記録する（BUG-158追補2）。
    fn note_awase_write_for_mode_key_pass_in_scope(
        &mut self,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        self.mode_key_pass_mark.note_awase_write(scope);
    }

    fn mode_key_pass_mark_live_in_scope(
        &mut self,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> bool {
        self.mode_key_pass_mark
            .live(now_ms, scope, crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS)
    }

    /// 通過マークの窓が切れるまでの残り時間(ms)。マークが無い/フォアグラウンドが変わった/窓が切れていれば`None`。
    /// 観測が失敗した通過の後、読み直しを窓の終了時の1回に絞るために使う（BUG-158）。
    fn mode_key_pass_window_remaining_ms_in_scope(
        &mut self,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<u64> {
        self.mode_key_pass_mark.window_remaining_ms(
            now_ms,
            scope,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        )
    }

    fn invalidate_intents_if_mode_key_pass_live_in_scope(
        &mut self,
        now_ms: u64,
        tick_ms: TickMs,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> bool {
        self.drop_intents_for_mode_key_pass_in_scope(now_ms, tick_ms, scope, false)
    }

    fn expire_mode_key_pass_mark_in_scope(
        &mut self,
        now_ms: u64,
        tick_ms: TickMs,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> bool {
        self.drop_intents_for_mode_key_pass_in_scope(now_ms, tick_ms, scope, true)
    }

    /// 判断は `ModeKeyPassLatch::drop_decision`（Win32非依存）。ここは`PassEffect`の適用のみ。
    fn drop_intents_for_mode_key_pass_in_scope(
        &mut self,
        now_ms: u64,
        tick_ms: TickMs,
        scope: crate::state::foreground_scope::ForegroundScope,
        on_expiry: bool,
    ) -> bool {
        let Some(effect) = self.mode_key_pass_mark.drop_decision(
            now_ms,
            scope,
            on_expiry,
            self.shadow_model.last_intent.is_some(),
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        ) else {
            return false;
        };
        if effect.remove_intent {
            if let Some(hwnd) = self.shadow_model.current_focus() {
                self.intent_store.remove(hwnd);
            }
        }
        if effect.pass_through {
            // 窓の終了時の破棄（`on_expiry`）は観測を得ていない: 意図だけ捨て、desired は書かない（A-N1）。
            self.pass_through_observed(tick_ms, !on_expiry, false);
        }
        true
    }

    // ── 外部変化の監視窓（ADR-205、BUG-172）──

    /// 外部注入の IME キーを見たら呼ぶ（読めない窓のみ）。現在のフォアグラウンドに対する監視窓を開く／延ばす。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn arm_external_change_watch_in_scope(
        &mut self,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        self.external_change_watch
            .arm(scope, now_ms, crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS);
    }

    /// 同じスコープの直近の読み(ADR-258 段階0 の journal 記録用。arm したら基準値になる値)。読むだけで状態は変えない。
    pub(crate) fn external_change_last_read_in_scope(
        &self,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<bool> {
        self.external_change_watch.last_read_for(scope)
    }

    /// 監視窓の基準値(ログ用。ADR-227 の give-up 契機で、追随が起きなかった理由を区別する)。
    pub(crate) fn external_change_baseline(&self) -> Option<bool> {
        self.external_change_watch.baseline()
    }

    /// 監視窓の残り時間(ms)。無い・切れた・フォアグラウンドが変わったなら`None`（`reschedule_ime_refresh`の読み直し予約用）。
    fn external_change_watch_remaining_ms_in_scope(
        &mut self,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<u64> {
        self.external_change_watch.remaining_ms(
            scope,
            now_ms,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        )
    }

    /// 最後に外部変化へ追随した時刻（ms）。0 は未追随。
    pub(crate) const fn last_external_change_ms(&self) -> u64 {
        self.last_external_change_ms
    }

    /// prefetch 済みの開閉の読み（`read`）を監視窓に照合し、窓の中で基準値から変わっていれば実状態へ追随する。
    ///
    /// 追随 = `ObserverPoll(v)` を記録 → 対象の明示意図（`IntentStore`）を削除 → `ModeKeyPassedThrough{align_desired:true}`
    /// （`last_intent` を捨て、`desired_open` を観測へ揃え、食い違う `applied` を未確認へ落とす）。awase は IME を書かない。
    /// 開く・閉じるの両方向を同じ規則で追随する（呼び出し側が GJI × Imm32Unavailable に限る）。戻り値は追随した値。
    /// どのフォーカスでも直近の読みは記録する（基準値の初期値になる）。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn follow_external_change_in_scope(
        &mut self,
        read: Option<bool>,
        now_ms: u64,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<bool> {
        // ADR-295: 入力中の閉の読みは監視窓にも照合しない(基準値・直近の読みを動かさず、入力の終了後の読みで変化を見る)。
        if read == Some(false)
            && self.holds_closed_read_while_composing(
                false,
                now_ms,
                HeldReadFacts {
                    via: "external-change",
                    source: ObservationSource::ObserverPoll,
                    confidence: ObservationConfidence::Medium,
                    hwnd: self.shadow_model.current_focus().unwrap_or(HwndId::NULL),
                    read_conv: None,
                    gji_family_hint: None,
                },
            )
        {
            return None;
        }
        let verdict = self.external_change_watch.observe(
            scope,
            now_ms,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
            read,
        );
        self.external_change_watch.record_read(scope, read);
        let super::external_change_watch::ChangeVerdict::Changed(v) = verdict else {
            return None;
        };
        self.write_observer_poll(v, tick_ms, accepted);
        if let Some(hwnd) = self.shadow_model.current_focus() {
            self.intent_store.remove(hwnd);
        }
        self.pass_through_observed(tick_ms, true, true);
        self.last_external_change_ms = now_ms;
        Some(v)
    }

    // ── 直接観測の窓（ADR-188、BUG-149/150 の Chrome 版）──

    /// 物理のモードキー通過／FSM 再送出を見たら呼ぶ（読めない窓＝GJI／同定済み MS-IME 本体 × `Imm32Unavailable`、ADR-244）。直接観測の窓を開く／延ばす。
    ///
    /// `hold`（ADR-256、[`super::external_change_watch::awase_write_hold_admission`]）: 窓を開いたキーが IME の状態を変えないと
    /// 確かめられたときだけ、未確認の awase の書き込みを窓へ引き継ぐ。それ以外は控えを捨て、窓内の読みを採る。
    ///
    /// crate 内（殻 `shell.rs` と単体テスト）だけが呼ぶ。閉ループのハーネスには公開しない（`PLATFORM_STATE_PUB_FNS` を増やさない）。
    pub(crate) fn arm_direct_external_change_watch_in_scope(
        &mut self,
        now_ms: u64,
        hold: super::external_change_watch::HoldAdmission,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        let had_pending = self.external_change_watch.has_pending_awase_write();
        self.external_change_watch.arm_direct(
            scope,
            now_ms,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
            hold.admitted(),
        );
        if had_pending && !hold.admitted() {
            tracing::info!(
                "[direct-follow] awase-write not carried hold={hold:?}: 窓を開いたキーが IME を変えうるので、未確認の awase の書き込みを引き継がない (ADR-256)"
            );
        }
        if let Some(w) = self.external_change_watch.carried_awase_write() {
            tracing::info!(
                "[direct-follow] awase-write carried open={w}: 窓の arm 時点で awase の書き込みが未確認 → 同じ値を読むまで窓内の読みを採らない (ADR-256、BUG-199)"
            );
        }
    }

    /// 直接観測の窓の中の prefetch 済みの読み（`read_open`・`read_conv`）を belief と照合し、食い違う軸へ追随する。
    ///
    /// 基準値を使わず（古い基準値による取りこぼし・逆追随が起きない）、窓も閉じない。追随は awase が IME を書かない:
    /// - 開閉の食い違い: `ObserverPoll(v)` → 対象の明示意図を削除 → `ModeKeyPassedThrough{align_desired, demote_applied}`
    ///   （ADR-205 と同じ 3 副作用。意図が残ると観測より優先されて Engine が OFF にならない、ADR-188 R1）。
    /// - 英数かどうかの食い違い: `InputModeObserved{ConvBitsInference, Medium}`（NATIVE ビットだけで決める、R2）。
    ///
    /// awase 自身が窓の最後の arm 以後に IME へ書いていたら（`last_explicit_ime_action_ms`）、GJI の処理前の読みで belief を
    /// 逆戻ししないよう採らない（R3）。打鍵時点の予測がこの打鍵に付いているときも採らない（予測に任せる）。
    /// 窓が無い・Direct でない・スコープ違いなら何もしない。戻り値は追随した軸。
    ///
    /// crate 内（殻 `shell.rs` と単体テスト）だけが呼ぶ。閉ループのハーネスには公開しない（`PLATFORM_STATE_PUB_FNS` を増やさない）。
    pub(crate) fn follow_direct_read_in_scope(
        &mut self,
        read_open: Option<bool>,
        read_conv: Option<u32>,
        now_ms: u64,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
        kind: crate::state::ime_kind::ImeKindId,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> Option<super::external_change_watch::DirectFollow> {
        // ADR-256: 窓の有無によらず、未確認の awase の書き込みを読みで確かめる（同じ値なら解く）。
        self.note_direct_read_for_awase_write(read_open, now_ms, scope);
        if !self.external_change_watch.direct_live(
            scope,
            now_ms,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        ) {
            return None;
        }
        let armed_at = self.external_change_watch.last_arm_ms()?;
        if self.last_explicit_ime_action_ms >= armed_at {
            return None;
        }
        // ADR-256（BUG-199）: 窓の arm より前に awase が SendInput で書いた開閉が、窓内でまだ読みに現れていない間は採らない。
        if self.awase_write_holds_direct_read(read_open, read_conv, tick_ms, armed_at, kind) {
            return None;
        }
        // 打鍵時点の予測（ADR-191 決定3）がこの打鍵に付いているキーは、予測に任せる。予測はキーの効果を先に反映済みで、
        // IME が処理を終えるのが窓（300ms）より遅いと、窓内の読みは処理前の古い状態を返す。それで予測を覆すと、
        // 後から IME が処理を終えても誰も追随しない（実測: MS-IME プリセットの 変換 で `[key-effect-miss]` を起こし
        // Engine が OFF のままになった、ADR-188 追記6）。観測が要るのは予測が効かない打鍵（Shift 付き・FSM の再送出）。
        // ADR-260 決定2: GJI では、今回の打鍵の予測が値を持つ軸だけ読みを採らない（持たない軸の読みは採る）。
        // 軸は `press_axes`（`apply_key_effect_prediction` が今回の `Prediction.effect` から記録）で決め、
        // `key_effect()`（持ち越しの未照合の軸を含む）は使わない。MS-IME 本体は従来どおり打鍵全体で採らない
        // （変換・無変換・ひらがな・F13 などの予測の後の回帰を測るまで、ADR-260 の範囲外）。
        let press_axes = self.press_axes.filter(|(at_ms, _)| *at_ms >= armed_at);
        if !matches!(kind, crate::state::ime_kind::ImeKindId::Gji)
            && self
                .shadow_model
                .key_effect()
                .is_some_and(|pred| pred.at_ms >= armed_at)
        {
            return None;
        }
        let mut follow = super::external_change_watch::classify_direct_read_for(
            kind,
            read_open,
            read_conv,
            self.effective_open_at(tick_ms),
            self.input_mode() == InputModeState::ObservedEisu,
        );
        if let (crate::state::ime_kind::ImeKindId::Gji, Some((_, axes))) = (kind, press_axes) {
            follow = super::external_change_watch::mask_follow_by_press_axes(follow, axes);
        }
        // ADR-295(BUG-219 型): 入力中の閉の追随は、観測の記録だけでなく意図の削除・`desired_open` の揃え
        // (`pass_through_observed`)もしない。開閉の軸だけを外し、入力モードの軸は今までどおり。
        if follow.open == Some(false)
            && self.holds_closed_read_while_composing(
                false,
                now_ms,
                HeldReadFacts {
                    via: "direct-follow",
                    source: ObservationSource::ObserverPoll,
                    confidence: ObservationConfidence::Medium,
                    hwnd: self.shadow_model.current_focus().unwrap_or(HwndId::NULL),
                    read_conv,
                    // 直接観測の窓は呼び出し側が IME を同定して渡す(GJI 系・同定済み MS-IME 本体)。
                    gji_family_hint: Some(matches!(kind, crate::state::ime_kind::ImeKindId::Gji)),
                },
            )
        {
            follow.open = None;
        }
        if follow.is_none() {
            return None;
        }
        if let Some(open) = follow.open {
            self.write_observer_poll(open, tick_ms, accepted);
            if let Some(hwnd) = self.shadow_model.current_focus() {
                self.intent_store.remove(hwnd);
            }
            self.pass_through_observed(tick_ms, true, true);
        }
        if let Some(eisu) = follow.eisu {
            let mode = if eisu {
                InputModeState::ObservedEisu
            } else {
                InputModeState::AssumedRomaji {
                    reason: awase::engine::AssumedReason::ImmBridgeBroken,
                }
            };
            // issue #948・#949(BUG-240・241): 候補 Z へは既定の写像(IMM 系として読めない窓で捨てる)を通さず、旧の reduce が
            // 受け入れたときだけ直接観測の事象として渡す(下)。
            self.dispatch_event_with_scope(
                ImeEvent::InputModeObserved {
                    mode,
                    source: ObservationSource::ConvBitsInference,
                    confidence: ObservationConfidence::Medium,
                },
                tick_ms,
                ScopeRoute::Deferred,
            );
            // ADR-260（Opus レビュー R1）: reduce の fence（`KEY_EFFECT_SETTLE_MS`）が、前の打鍵から持ち越された未照合の
            // 入力モードの予測を理由に、この観測を拒否することがある。その軸は「採った」ことにしない（戻り値・ログ・
            // ADR-245 の持続トグルの手放しが、実際には動いていない belief を前提にしないため）。窓が続く間の次の読みで採られる。
            let accepted = (self.input_mode() == InputModeState::ObservedEisu) == eisu;
            if !accepted {
                follow.eisu = None;
            }
            // Z も旧と同じ読みだけを受ける(旧が拒否した読みで Z だけがかなへ戻ると、持続トグルの手放し
            // 〈`should_abandon_on_observed_follow`〉が動かずトグルが残る。PR #960 Opus レビュー 3)。
            let scope_event = if accepted {
                crate::state::scope_belief::scope_event_of_direct_mode_read(
                    mode,
                    ObservationSource::ConvBitsInference,
                    ObservationConfidence::Medium,
                    tick_ms.0,
                )
            } else {
                None
            };
            self.scope_shadow_after_dispatch(scope_event, true, tick_ms);
        }
        if follow.is_none() {
            return None;
        }
        // 追随の直後に、閉じる前の GJI I/O 推測が結果を上書きしない柵（ADR-205 と同じ、ADR-188 M7）。
        self.last_external_change_ms = now_ms;
        Some(follow)
    }

    /// ADR-260 決定1: `conversion_mode` を持つ IME の読みがこのスコープで成功したことを記録する。
    pub(crate) fn note_conv_read_ok_in_scope(
        &mut self,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        if scope.is_valid() {
            self.conv_read_ok_scope = Some(scope);
        }
    }

    /// ADR-260 決定1: このスコープで、フォーカスを得てから `conversion_mode` の読みが成功したか（窓内の読みが効く窓か）。
    #[must_use]
    pub(crate) fn conv_read_ok_in_scope(
        &self,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> bool {
        scope.is_valid() && self.conv_read_ok_scope == Some(scope)
    }

    /// ADR-256: prefetch 済みの開閉の読みで、未確認の awase の書き込みを確かめる（同じ値なら解く。窓の有無によらず毎回）。
    /// 引き継いだ書き込みが未確認のまま窓が切れていたら、そのことをログに残す（計測用、挙動は変えない）。
    fn note_direct_read_for_awase_write(
        &mut self,
        read_open: Option<bool>,
        now_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        let confirmed = self
            .external_change_watch
            .confirm_awase_write(scope, read_open);
        if let Some(w) = confirmed.carried {
            tracing::info!(
                "[direct-follow] awase-write confirmed open={w}: 窓内で awase の書き込みと同じ値を読んだ → 保持を解く (ADR-256)"
            );
        }
        if let Some(w) = confirmed.pending {
            tracing::debug!("[direct-follow] awase-write confirmed before arm open={w} (ADR-256)");
        }
        // ADR-256（レビュー M1）: 引き継いだ書き込みが未確認のまま窓が切れたら、効果のあった保持の回数とともに残す
        // （保持が利用者の逆向きの操作を窓の全体で止めた頻度を数える。この後の `direct_live` が窓を捨てる）。
        if let Some((w, holds)) = self.external_change_watch.expired_unconfirmed_awase_write(
            scope,
            now_ms,
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        ) {
            tracing::info!(
                "[direct-follow] awase-write expired unconfirmed open={w} effective_holds={holds}: 窓の間に awase の書き込みと同じ値を一度も読まなかった (ADR-256)"
            );
        }
    }

    /// ADR-256（BUG-199）: 窓へ引き継いだ awase の書き込みがまだ読みに現れていないので、この窓内の読みを採らないか。
    /// GJI の処理が窓より遅いと、窓内の読みは awase の書き込み前の古い値を返し、それで意図を捨てると awase の書き込みを
    /// 覆して閉じた IME へローマ字を送る（R3 は arm 以後の書き込みしか守らない）。
    fn awase_write_holds_direct_read(
        &mut self,
        read_open: Option<bool>,
        read_conv: Option<u32>,
        tick_ms: TickMs,
        armed_at: u64,
        kind: crate::state::ime_kind::ImeKindId,
    ) -> bool {
        let carried = self.external_change_watch.carried_awase_write();
        if !super::external_change_watch::direct_read_held_by_awase_write(carried, read_open) {
            return false;
        }
        // 保持しなければ belief を動かしていた読み（予測のガードが捨てず、判定が追随する読み）だけを「効果あり」と数える
        // （レビュー S1。時間切れ・belief と同じ値・予測に任せる打鍵の読みは、保持しなくても結果が変わらない）。
        let predicted = self
            .shadow_model
            .key_effect()
            .is_some_and(|pred| pred.at_ms >= armed_at);
        let would_follow = !predicted
            && !super::external_change_watch::classify_direct_read_for(
                kind,
                read_open,
                read_conv,
                self.effective_open_at(tick_ms),
                self.input_mode() == InputModeState::ObservedEisu,
            )
            .is_none();
        if would_follow {
            self.external_change_watch.note_effective_hold();
            tracing::info!(
                "[direct-follow] awase-write held read_open={read_open:?} carried={carried:?}: 未確認の awase の書き込みと食い違う窓内の読みを採らない (ADR-256、BUG-199)"
            );
        } else {
            tracing::debug!(
                "[direct-follow] awase-write held (no effect) read_open={read_open:?} carried={carried:?} predicted={predicted} (ADR-256)"
            );
        }
        true
    }

    /// `ModeKeyPassedThrough` のdispatch元（ADR-187の「1箇所に限定」）。reducerは`last_intent`を捨て、
    /// `desired_open`を観測から導ける開閉へ揃える（BUG-157）。窓の間の揃えと、窓が切れた後の最初の成功観測での
    /// 揃え（BUG-158追補2）の両方がここを通る。
    fn pass_through_observed(
        &mut self,
        tick_ms: TickMs,
        align_desired: bool,
        demote_applied: bool,
    ) {
        self.dispatch_event(
            ImeEvent::ModeKeyPassedThrough {
                align_desired,
                demote_applied,
            },
            tick_ms,
        );
    }

    /// `desired_open` が起動時の初期値のまま（BUG-163）か。`true` の間、`desired_open` は awase の意図ではない。
    #[must_use]
    pub(crate) fn desired_is_placeholder(&self) -> bool {
        self.shadow_model.desired_is_placeholder()
    }

    /// 起動時の初期値のままの `desired_open` を、最初の成功観測へ**1回だけ**揃える（BUG-163、代案A）。
    ///
    /// 初期値 `true` は「観測が無いときの既定」で、awase が IME にそうしたい意図ではない。揃えないと、IME を閉じて起動したとき
    /// 最初の観測「閉」が初期値 `true` と比べられ、明示意図が無いのに drift 補正が発火する（`ir_apply_drift_correction`）。
    /// 揃える条件: 初期値のまま（`desired_is_placeholder`）、明示意図が無い（`last_intent`）、観測から導ける開閉
    /// （`derive_any`）がある。揃えたら（`ModeKeyPassedThrough { align_desired: true }` の reducer 経路、BUG-157 と同じ）
    /// 揃えた後の `desired_open` を返す。揃えなかったら `None`（読めない窓では観測が来るまで触れない）。
    ///
    /// 閉ループのハーネス `tests/support/harness.rs` からも呼ぶ。本番の呼び出し元は crate 内だけ。`desired_open` を書き換える口だが、
    /// 安全の根拠は `dispatch_event` と同じ（本番のハブが crate 外から届かないこと。`production_hub_is_unreachable_from_outside_the_crate`）。
    pub fn align_placeholder_desired(
        &mut self,
        now: std::time::Instant,
        tick_ms: TickMs,
    ) -> Option<bool> {
        if !self.shadow_model.desired_is_placeholder() || self.shadow_model.last_intent.is_some() {
            return None;
        }
        self.shadow_model.observations.derive_any(now)?;
        self.pass_through_observed(tick_ms, true, false);
        Some(self.shadow_model.desired_open())
    }

    /// 通過マークの窓が**切れた後**の最初の成功観測で、`desired_open`を観測へ揃える（BUG-158追補2）。
    /// 窓の間の観測が全て時間切れだった通過は、揃える機会が無いまま`observed ≠ desired`が続くため。
    /// 通過につき1回だけ。通過より後にawaseが書いた/新しい明示意図があるときは揃えない。
    /// 観測が成功したときに呼ぶ。揃えたら`true`。
    fn align_after_expired_mode_key_pass_in_scope(
        &mut self,
        now_ms: u64,
        tick_ms: TickMs,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> bool {
        if !self.mode_key_pass_mark.align_after_expired(
            now_ms,
            scope,
            self.shadow_model.last_intent.is_some(),
            crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
        ) {
            return false;
        }
        self.pass_through_observed(tick_ms, true, false);
        true
    }

    /// 非同期送信済み・未確認の actuation を記録する（`applied = Optimistic`）。
    ///
    /// ADR-098 決定6-a: 旧 `mirror_applied_open_with_ts(value, 0)` に相当する。
    /// `ts==0` というマジック値ではなく、呼び出し元がどちらの構築子を呼ぶかで
    /// `Optimistic`/`Confirmed` を選ばせることで、「時刻のつもりで渡した値が
    /// 副作用として Confirmed を意味してしまう」という取り違え（BUG-69 F2 の
    /// 発生機構）を型の形から消す。
    ///
    /// # INV-A97-1（決定0）と既知の例外
    ///
    /// 原則: `applied` は実際に OS actuation を試みた経路からのみ書く。
    /// ただし `record_confirmed` の呼び出し元5箇所のうち3箇所
    /// （`ir_post_focus_change_snapshot` の非TsfNative分岐、
    /// `focus_tracking.rs` の hard pre-sync、`process_deferred_keys`〈dead
    /// code〉）は actuation を伴わない belief ミラーであり、この不変条件の
    /// 対象外として ADR-098 決定5 で明示的に許容している（Standard/GJI
    /// プロファイルは `read_ime_state_full` で実状態を確認できるため、
    /// ミラーが誤りでも次の観測で自己修正される——TsfNative のような
    /// 観測不能プロファイルでのみ有害だったのが BUG-69 の本質）。新しい
    /// `record_confirmed`/`record_optimistic` 呼び出しを追加する際は、
    /// この5箇所のどれとも異なる新規パターンなら actuation 由来かどうかを
    /// 必ず確認すること。
    fn record_optimistic_in_scope(
        &mut self,
        open: bool,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        self.note_awase_write_for_mode_key_pass_in_scope(scope);
        self.shadow_model.applied = AppliedImeState::Optimistic(open);
        self.clear_pending_if_matches(open);
    }

    /// 完了が確認された actuation を記録する（`applied = Confirmed`）。
    ///
    /// ADR-098 決定6-a: 旧 `mirror_applied_open_with_ts(value, ts)`（`ts>0`）に相当。
    /// `at_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来、非ゼロ）。
    /// INV-A97-1 の既知の例外は `record_optimistic` の doc を参照。
    fn record_confirmed_in_scope(
        &mut self,
        open: bool,
        at_ms: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) {
        self.note_awase_write_for_mode_key_pass_in_scope(scope);
        self.shadow_model.confirm_applied(open, at_ms);
    }

    /// 同じ apply が完了した扱いになったので pending も clear する。
    fn clear_pending_if_matches(&mut self, value: bool) {
        if let Some(p) = &self.shadow_model.pending {
            if p.target == value {
                self.shadow_model.pending = None;
            }
        }
    }

    // ── Chord barrier ──

    pub(crate) const fn is_ctrl_ime_chord_active(&self) -> bool {
        self.shadow_model.is_ctrl_ime_chord_active()
    }

    pub(crate) fn active_chord_kind(&self) -> Option<ChordKind> {
        self.shadow_model.active_chord_kind()
    }

    /// Engine が SetOpen を要求したときの chord-aware 処理を一元化するメソッド。
    ///
    /// chord active + IME OFF の組み合わせは「chord transaction 中の二次要求」として
    /// フィルタする（write_set_open_request と ImeApplyRequested の両方をスキップ）。
    /// パイプラインがコード状態を直接参照しなくて済むよう、判断をここに集約する。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    ///
    /// 戻り値: apply 要求が実行されたか（ログ用）
    ///
    /// ADR-213 P2d-2: settle 中の SetOpen を belief 側でも落としていた
    /// `focus_transition_was_pending` フィルタは、executor 側の strip と対で撤去した
    /// （明示操作は settle 中も belief を書き、実書き込みも行う）。
    pub(crate) fn handle_engine_set_open(
        &mut self,
        target: bool,
        ctrl_held: bool,
        generation: ApplyGeneration,
        tick_ms: TickMs,
    ) -> bool {
        if super::explicit_press::engine_set_open_filtered_by_chord(
            self.is_ctrl_ime_chord_active(),
            target,
        ) {
            // chord transaction 中の二次 IME OFF 要求: フィルタ。
            // ChordEnded（Ctrl KeyUp）が barrier を解除するため、ここでは何もしない。
            //
            // 診断ログ (2026-08-05): 従来ここは完全無音だったため、実機ログだけでは
            // 「明示 OFF がこのフィルタでサイレント無効化された」ケースを他の原因と
            // 区別できなかった。挙動は変更しない。
            tracing::info!(
                "[chord-filter] SetOpen(false) request filtered: ctrl_ime_chord が既に active \
                 (last_intent/desired_open は更新されない)"
            );
            return false;
        }
        self.write_set_open_request(target, tick_ms);
        self.on_set_open_requested();
        self.dispatch_event(
            ImeEvent::ImeApplyRequested {
                target,
                generation,
                ctrl_held,
            },
            tick_ms,
        );
        self.last_explicit_ime_action_ms = tick_ms.0;
        true
    }

    /// Engine の明示 `SetOpen` を受けたときの belief 側の処理（旧 `runtime/key_pipeline.rs::kp_stage_post_decision`
    /// の SetOpen の部分、ADR-241 決定2）。
    ///
    /// generation を払い出して [`Self::handle_engine_set_open`] を呼び、適用されたときだけ IntentStore に
    /// `Command` の明示意図を記録する（BUG-51 追補 v3。chord フィルタで belief の書き込み自体がスキップされた場合は
    /// 記録しない）。Engine が発行する `SetOpen` は明示操作（IME/エンジン ON/OFF コンボ等）だけ
    /// （観測・RefreshState 由来の遷移は `SetOpen` を出さない。ADR-213 P2b/P2c）なので、記録してよい。
    /// 記録は**授権に効く**（`issue_self_actuation_order` の warrant は IntentStore を読む）。
    ///
    /// 戻り値: 適用されたか（`handle_engine_set_open` の戻り値）。
    pub(crate) fn on_engine_set_open_request(
        &mut self,
        target: bool,
        ctrl_held: bool,
        tick_ms: TickMs,
    ) -> bool {
        let generation = self.allocate_event_generation();
        let applied = self.handle_engine_set_open(target, ctrl_held, generation, tick_ms);
        if applied {
            self.record_explicit_intent(target, UserIntentSource::Command, tick_ms);
        }
        applied
    }

    /// Ctrl 系 KeyUp で chord barrier を解除する。
    ///
    /// パイプラインが chord 状態を直接参照しなくて済むよう、
    /// is_ctrl_ime_chord_active / active_chord_kind の参照をここに集約する。
    /// 呼び出し元は `crate::vk::is_ctrl_variant` チェック後に呼ぶこと。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    pub(crate) fn on_ctrl_key_up(&mut self, vk: awase::types::VkCode, tick_ms: TickMs) {
        if !self.is_ctrl_ime_chord_active() {
            return;
        }
        let kind = self
            .active_chord_kind()
            .unwrap_or(ChordKind::CtrlMuhenkanImeOff);
        self.dispatch_event(ImeEvent::ChordEnded { kind }, tick_ms);
        tracing::debug!("[ctrl-bypass] chord barrier cleared (Ctrl KeyUp vk=0x{vk:02X})");
    }

    // ── Input barrier ──

    /// フォーカス遷移 barrier が pending なら消費して true を返す。
    pub(crate) fn consume_focus_barrier(&mut self) -> bool {
        if self.shadow_model.is_focus_transition_pending() {
            self.shadow_model.input_barrier = None;
            true
        } else {
            false
        }
    }

    /// input_barrier を無条件クリアする（panic reset・フォーカス変更確定等）。
    pub(crate) const fn clear_input_barrier(&mut self) {
        self.shadow_model.input_barrier = None;
    }

    /// FocusTransition barrier が未設定なら設定する。
    pub(crate) fn try_set_focus_transition_barrier(
        &mut self,
        to_hwnd: HwndId,
        started_at: std::time::Instant,
    ) {
        if self.shadow_model.input_barrier.is_none() {
            let settle = self.shadow_model.app_policy.focus_settle_ms;
            self.shadow_model.input_barrier = Some(InputBarrier::FocusTransition {
                to_hwnd,
                started_seq: self.event_log.next_seq(),
                started_at,
                settle_until: started_at + std::time::Duration::from_millis(settle),
            });
        }
    }

    // ── Explicit intent timing ──

    /// 直近の明示的 IME 操作からの経過 ms。
    ///
    /// 未操作の場合は `u64::MAX` を返す。
    /// `EXPLICIT_IME_SUPPRESS_MS` との比較で idle-conv-check を抑制するために使う。
    ///
    /// `now_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    /// idle-conv-check 抑止用に「明示的 IME 操作」時刻を記録する。
    ///
    /// `handle_engine_set_open` 以外の能動的 IME 書き込み（Shift 解放時の conv 復元等）
    /// から呼ぶ。`EXPLICIT_IME_SUPPRESS_MS` の間 idle-conv-check がスキップされる。
    pub(crate) fn note_explicit_ime_action(&mut self, tick_ms: TickMs) {
        self.last_explicit_ime_action_ms = tick_ms.0;
    }

    pub(crate) fn explicit_ime_action_age_ms(&self, now_ms: TickMs) -> u64 {
        if self.last_explicit_ime_action_ms == 0 {
            return u64::MAX;
        }
        now_ms.saturating_sub(self.last_explicit_ime_action_ms)
    }

    /// `last_explicit_ime_action_ms` の生値（0 = 未操作）。
    ///
    /// idle-conv-check の spawn 時スナップショットと apply 時の値を突き合わせ、
    /// 「spawn〜apply の間に新しい明示的 IME 操作が起きたか」を経過時間ではなく
    /// 値の一致で判定するために使う。`explicit_ime_action_age_ms` の閾値判定
    /// （`EXPLICIT_IME_SUPPRESS_MS`）は、`get_ime_conversion_mode_raw_timeout_async`
    /// が BUG-34（`SendMessageTimeoutW(SMTO_ABORTIFHUNG)` が指定タイムアウトを無視して
    /// 数秒ブロックしうる）で長時間ブロックした場合、spawn 直後に明示操作が起きても
    /// apply 時点では age が閾値を超えてしまい素通りする穴がある。値の一致比較なら
    /// 遅延の長さに関わらず「spawn 後に何か明示操作があった」事実だけで棄却できる。
    pub(crate) fn last_explicit_ime_action_ms_raw(&self) -> u64 {
        self.last_explicit_ime_action_ms
    }

    /// フォーカス変化をまたいで持続するユーザー明示 IME OFF タイムスタンプ。
    ///
    /// `last_explicit_off_ms()` は `FocusChanged` で `last_intent` がクリアされると 0 に
    /// 戻るため、複数の rapid focus 変化（仮想デスクトップ切替等）では 2 回目以降の
    /// guard が機能しない。このメソッドは SyncKey / PhysicalImeKey / Command による明示 OFF
    /// のみを追跡し、FocusChanged でリセットしない。
    pub(crate) fn persistent_explicit_off_ms(&self) -> u64 {
        self.last_user_explicit_off_ms
    }

    /// `persistent_explicit_off_ms()` と、その OFF を押した時点の前面プロセス（BUG-218）。
    pub(crate) fn persistent_explicit_off(&self) -> crate::focus::tsf_cache_restore::ExplicitOff {
        crate::focus::tsf_cache_restore::ExplicitOff {
            at_ms: self.last_user_explicit_off_ms,
            pid: self.last_user_explicit_off_pid,
        }
    }

    /// 前面プロセスの読み口を差し替える。実機は殻（`state/platform_state/shell.rs`）が
    /// `win32::foreground_scope` を渡す。テストは固定値の関数を渡せる。
    #[must_use]
    pub(crate) fn with_foreground_scope_source(
        mut self,
        source: fn() -> crate::state::foreground_scope::ForegroundScope,
    ) -> Self {
        self.foreground_scope_source = source;
        self
    }

    /// ADR-295: 閉の読みの保留に使う OS 側の事実の読み口を差し替える。実機は殻(`shell.rs`)が渡す。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）も、格子の IME(GJI 系か)を渡すために呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn with_composition_source(
        mut self,
        source: fn(u64) -> crate::state::composition_evidence::OsCompositionFacts,
    ) -> Self {
        self.composition_source = source;
        self
    }

    /// ADR-295 U3: 保留した閉の読みの journal に添える窓のクラス名・スレッドの読み口を差し替える。実機は殻(`shell.rs`)が渡す。
    #[must_use]
    pub(crate) fn with_window_identity_source(
        mut self,
        source: fn(usize) -> (Option<String>, Option<u32>),
    ) -> Self {
        self.window_identity_source = source;
        self
    }

    /// ADR-295: 起動から保留した閉の読みの数(診断用。判断には使わない)。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）が、食い違いの仕分けで「実際に保留が起きたか」を見るために呼ぶ。
    #[must_use]
    pub const fn closed_reads_held(&self) -> u64 {
        self.closed_reads_held
    }

    /// ADR-295: テスト用に OS 側の事実の読み口を差し替える。
    #[cfg(test)]
    pub(crate) fn set_composition_source_for_test(
        &mut self,
        source: fn(u64) -> crate::state::composition_evidence::OsCompositionFacts,
    ) {
        self.composition_source = source;
    }

    /// ADR-295(ADR-294 決定2 と同じ証拠): 今「入力中かもしれない」証拠。OS 側の読み口の値に、旧の belief と候補 Z の
    /// 追跡の段階を足す。
    /// 戻り値の `bool` は、使用中の IME が GJI 系と同定されているか(OS 側の読み口の値)。
    pub(crate) fn composition_evidence_at(
        &self,
        now_ms: u64,
    ) -> (
        bool,
        crate::state::composition_evidence::CompositionEvidence,
    ) {
        let os = (self.composition_source)(now_ms);
        // 決定1⁗: 候補窓の可視は、今のフォーカスへ移ってから SHOW が来たときだけ数える(前の窓から残った可視を数えない)。
        let candidate_fresh = crate::state::composition_evidence::candidate_shown_since_focus(
            os.gji_candidate_show_seq,
            self.candidate_show_seq_at_focus,
        );
        (
            os.gji_family,
            crate::state::composition_evidence::CompositionEvidence {
                gji_candidate_visible: os.evidence.gji_candidate_visible && candidate_fresh,
                tracked_stage: self.shadow_model.key_track().stage,
                // レビュー要修正1: Z の段階は、今のフォーカスへ移ってから打鍵で書かれたものだけ(戻った窓の古い段階を数えない)。
                z_tracked_stage: self.scope_shadow.focused_stage_since_focus(),
                ..os.evidence
            },
        )
    }

    /// ADR-295: この開閉の読みを、入力中なので belief(旧・Z の両方)に入れず捨てるか。捨てるときはログと journal
    /// (`JournalEntry::ClosedReadHeld`、U3)に残す。判断は核の `composition_evidence::holds_closed_read`。
    fn holds_closed_read_while_composing(
        &mut self,
        open: bool,
        now_ms: u64,
        read: HeldReadFacts,
    ) -> bool {
        use crate::state::composition_evidence::{
            holds_closed_read, is_held_imm_source, stage_label,
        };
        if open || !is_held_imm_source(read.source) {
            return false;
        }
        let (os_gji_family, evidence) = self.composition_evidence_at(now_ms);
        let gji_family = read.gji_family_hint.unwrap_or(os_gji_family);
        if !holds_closed_read(read.source, open, gji_family, &evidence) {
            return false;
        }
        self.closed_reads_held += 1;
        // conv はこの読み自身の値だけ(直接観測の窓)。直前に観測した conv はここで読まない(ADR-239 の固定:
        // `prev_conversion_mode()` を読む本番コードは予測の入力の 1 か所だけ)。
        let conv = read.read_conv;
        let (class, thread_id) = if read.hwnd == HwndId::NULL {
            (None, None)
        } else {
            (self.window_identity_source)(read.hwnd.0)
        };
        tracing::info!(
            "[hold-closed-composing] via={} source={:?} confidence={:?} hwnd={:#x} class={class:?} tid={thread_id:?} \
             conv={conv:?} evidence={evidence:?}: 入力中の IMM 系の閉の読みを belief に入れない。入力の終了後の読みで決める (ADR-295)",
            read.via,
            read.source,
            read.confidence,
            read.hwnd.0,
        );
        self.journal.record(JournalEntry::ClosedReadHeld {
            record: crate::journal::ClosedReadHeldRecord {
                via: read.via,
                source: format!("{:?}", read.source),
                confidence: format!("{:?}", read.confidence),
                hwnd: (read.hwnd != HwndId::NULL).then_some(read.hwnd.0 as u64),
                class,
                thread_id,
                ime: "gji-family",
                observed_composing: evidence.observed_composing,
                tracked_stage: stage_label(evidence.tracked_stage),
                z_tracked_stage: stage_label(evidence.z_tracked_stage),
                gji_candidate_visible: evidence.gji_candidate_visible,
                gji_recent_write: evidence.gji_recent_write,
                conv,
            },
        });
        true
    }

    /// 共有メモリ（`MozcShm`）の観測の `(開閉, 観測からの経過 ms, 失効済みか)`。観測が無ければ `None`。
    ///
    /// BUG-219 の観測（`[imm-vs-shm]` ログ）専用の読み取り。belief・actuation の判断には使わない。
    pub(crate) fn mozc_shm_view(&self) -> Option<(bool, u64, bool)> {
        let now = self.clock.now_instant();
        self.model()
            .observations
            .observation(ObservationSource::MozcShm)
            .map(|o| {
                (
                    o.open,
                    u64::try_from(o.age(now).as_millis()).unwrap_or(u64::MAX),
                    o.is_expired(now),
                )
            })
    }

    /// `ImeModel::effective_open()`（Engine の `ctx.ime_on` に直結する belief）に、
    /// `IntentStore`（ADR-087 §5 Phase 1'、BUG-51 追補で配線）による上書きを重ねる。
    ///
    /// `ImeModel.last_intent` は `FocusChanged` で無条件にクリアされる
    /// （`ime_model.rs` の `has_user_explicit_intent()` 参照）。同一プロセス内の
    /// 別ウィンドウへの一瞬のフォーカス奪取（BUG-57 の Pushbullet 通知等）や、
    /// スリープ復帰直後のフォーカス再構築を挟むと、直前に押した明示 IME OFF/ON
    /// （Ctrl+無変換 等）の意図が `last_intent` から消え、`effective_open()` が
    /// 観測プールの `derive_open_filtered()`/`most_recent_trusted()` にフォールバック
    /// する。TsfNative（MS-IME 等、conv ビットからの間接推論しか観測源が無い
    /// プロファイル）ではこのフォールバックが `ConvOpenInference`
    /// （`NativeToggleShadowOff`（旧 `KatakanaShadowOff` を統合済み）、conv=NATIVE を「open」と誤読する
    /// BUG-55 由来の壊れた観測）1 件だけで確定してしまい、`desired_open` が正しく
    /// false のままでも `effective_open()` が true に反転する。`Engine::compute_state`
    /// はこれを直接 `ctx.ime_on` として使うため、実 IME は正しく OFF なのに Engine
    /// だけが ON へ再活性化する（2026-08-11 実機再発、`docs/known-bugs.md` BUG-51 追補、
    /// Opus 独立レビュー済み）。
    ///
    /// `IntentStore` は `HwndId` 単位で最後の明示意図を保持し、`FocusChanged` では
    /// クリアされない（ON/OFF 非対称 TTL、`intent_store.rs` 参照）。**同一対象への
    /// フォーカスが戻った場合に限り**、`last_intent` 消失後もこのエントリを
    /// `desired_open` の代わりに使うことで、上記の壊れた観測へのフォールバックを
    /// 回避する（ADR-087 §5 Phase 1' item8 が要求する配線）。`current_focus` は
    /// `FocusChanged`（PID 変化時のみ発火）でしか更新されないため、実効粒度は
    /// 「同一ウィンドウ」ではなく実質「最後に PID が変わった時点の対象」＝
    /// per-process に近い点に注意（pre-mortem #1 角度1/3）。
    ///
    /// **記録対象は本物のユーザー操作 3 箇所に限定される**（`record_explicit_intent`
    /// の doc 参照、BUG-51 追補 v3）。conv 由来の内部同期（`EngineSync::
    /// SetOpen(RomajiRecovered)`/`DirectInput`）はここに記録されない——v1 では
    /// これらも `UserImeSetIntent{Command}` 経由で記録され、壊れた conv 読み1件が
    /// `FocusChanged` を生き延びる偽の明示意図になるという、この override 自体が
    /// 生む新しい退行があった（pre-mortem #1 角度2）。
    ///
    /// `PanicReset` は同じ対象の `IntentStore` エントリを無条件に無効化する
    /// （`apply_panic_reset`、安全弁は時系列比較の余地なく常に最新の決定）。
    /// `HwndCacheRestored` はキャッシュの記録時刻が意図の記録時刻以上の場合のみ
    /// 無効化する（`apply_hwnd_cache_restore`、フォーカス滞在が短くキャッシュ
    /// 保存自体がスキップされた場合に新しい意図をより古いキャッシュへ明け渡さない
    /// ため、pre-mortem #2）。`reset_stale_ime_on_for_imm_broken`（BUG-16 系
    /// safety-net）は有効な `IntentStore` エントリがある間、`Low` confidence の
    /// 安全デフォルトをそもそも書かずに温存する（同、逆転防止）。
    ///
    /// 判定本体は `IntentStore::resolve_effective_open()`（`state/intent_store.rs`、
    /// `#[cfg(windows)]` の**外**）にあり、本メソッドはそこに INFO ログの重複排除を
    /// 被せるだけ。このモジュールは ungated（FCIS P4）なので、ここに書いた
    /// `mod tests` は Linux でも走る。判定本体だけの回帰は
    /// `tests/intent_store_effective_open.rs` にある。
    ///
    /// # 時刻の出どころ（追補4、2026-08-13 windows-build 失敗の原因）
    ///
    /// `IntentStore` の TTL 判定に使う「現在時刻」は
    /// `crate::hook::current_tick_ms()`（`GetTickCount64`、= OS 起動からの経過 ms）
    /// である。本番では `record_explicit_intent()` に渡る `tick_ms` も同じ
    /// `current_tick_ms()` 由来（`runtime/key_pipeline.rs` の 3 箇所すべて）なので
    /// 整合している。一方、`mod tests` が `TickMs(100)` のような**合成 tick** で
    /// エントリを記録してから引数なしの本メソッドを呼ぶと、実機では
    /// `GetTickCount64()` が数分〜数日を返すため `EXPLICIT_OFF_INTENT_TTL_MS`
    /// (30 秒) を必ず超え、**IntentStore 上書きが一度も発火しない**。合成 tick を
    /// 使うテストは必ず [`Self::effective_open_at`] を呼ぶこと。
    pub(crate) fn effective_open(&self) -> bool {
        self.effective_open_at(TickMs(self.clock.now_tick()))
    }

    /// [`Self::effective_open`] の判定本体。`now_ms` を明示的に受け取る版。
    ///
    /// 本番の呼び出し口は引数なしの [`Self::effective_open`] 一択（壁時計を読む）。
    /// 合成 tick でイベントを流すテストは、同じ時間軸を渡すためにこちらを使う。
    ///
    /// この形（時刻を注入する）が `state/mod.rs` の `TickMs` doc が定めた
    /// 「state/ 層は `hook::current_tick_ms()` を直接呼ばず、runtime 層から
    /// タイムスタンプを注入する」原則に沿う。`effective_open()` が壁時計を
    /// 読んでいるのは、その 29 箇所ある runtime 側呼び出し元をまだ書き換えて
    /// いないため（追補4 の残タスク、`docs/known-bugs.md` BUG-51 追補4 参照）。
    ///
    /// `shadow_model` の根拠判定（観測の鮮度）に使う `Instant` は `self.clock` から取る
    /// （旧実装は `shadow_model.effective_open()` が壁時計の `Instant::now()` を読んでいたため、
    /// 仮想時計では `now_ms` と時間軸が食い違った。`state/hub_clock.rs`）。
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn effective_open_at(&self, now_ms: TickMs) -> bool {
        let (resolution, decision) = self.resolve_effective(now_ms);
        let shadow = resolution.value;
        match decision.intent {
            Some(intent) if decision.value != shadow => {
                if !self.intent_override_logged.get() {
                    tracing::info!(
                        "[intent-store] effective_open override 開始: hwnd={:?} \
                         intent.open={} (source={:?}, age={}ms) shadow_model={shadow}",
                        intent.target,
                        intent.open,
                        intent.source,
                        now_ms.0.saturating_sub(intent.recorded_at_ms.0),
                    );
                    self.intent_override_logged.set(true);
                }
            }
            Some(_) => {
                if self.intent_override_logged.get() {
                    tracing::info!("[intent-store] effective_open override 終了 (shadow が一致)");
                    self.intent_override_logged.set(false);
                }
            }
            None => {
                if self.intent_override_logged.get() {
                    tracing::info!(
                        "[intent-store] effective_open override 終了 \
                         (intent 消失/期限切れ/フォーカス変更)"
                    );
                    self.intent_override_logged.set(false);
                }
            }
        }
        // 診断(BUG-189): 実効値が反転した瞬間に、どの根拠(明示意図/予測/観測/フォールバック)で決まったかを 1 行残す。
        // 値の判断には使わない。キー入力ごとに呼ばれるので、反転したときだけ出す。
        if self
            .last_effective_open
            .replace(Some(decision.value))
            .is_some_and(|prev| prev != decision.value)
        {
            tracing::info!(
                "[effective-open-flip] → {} decided_by={:?} shadow_model={shadow} intent_store_override={} {}",
                decision.value,
                resolution.decided_by,
                decision.value != shadow,
                FlipDiag::capture(&self.shadow_model, decision.intent, now_ms),
            );
        }
        // 診断(ADR-233): フォールバックに落ちたとき、旧と案 A' で選ぶ観測が食い違えば 1 行出す(値の判断には使わない)。
        let now_instant = self.clock.now_instant();
        if let Some(sh) = self.shadow_model.fallback_shadow(now_instant) {
            if sh.old.open != sh.new.open
                && self.last_mrt_shadow.replace(Some((sh.old.at, sh.new.at)))
                    != Some((sh.old.at, sh.new.at))
            {
                tracing::info!(
                    "[mrt-shadow] old={}({:?},{:?},age={}ms,hwnd={:?},epoch={:?}) new={}({:?},{:?},age={}ms,hwnd={:?},epoch={:?}) final={}",
                    sh.old.open,
                    sh.old.source,
                    sh.old.confidence,
                    sh.old.age(now_instant).as_millis(),
                    sh.old.hwnd,
                    sh.old.focus_epoch,
                    sh.new.open,
                    sh.new.source,
                    sh.new.confidence,
                    sh.new.age(now_instant).as_millis(),
                    sh.new.hwnd,
                    sh.new.focus_epoch,
                    decision.value,
                );
            }
        }
        decision.value
    }

    /// フォーカス切替直後の settle 期間内（`settle_until` 未経過）かどうか。
    pub(crate) fn is_focus_transition_settling(&self, now: std::time::Instant) -> bool {
        self.shadow_model.is_focus_transition_settling(now)
    }

    pub(crate) fn detect_miss_count(&self) -> u32 {
        self.shadow_model
            .observe_miss_monitor
            .consecutive_miss_count
    }

    pub(crate) fn is_force_on_guard_active(&self) -> bool {
        self.shadow_model.force_guards.requires_on()
    }

    /// awase が IME をこうしたい状態を返す（BugReport 診断用）。
    pub(crate) fn desired_open(&self) -> bool {
        self.shadow_model.desired_open()
    }

    /// 現在の入力モードを返す（SSOT = `shadow_model.input_mode`）。
    ///
    /// H-3-d 以降、`belief.input_mode` は private 化されたため、
    /// 呼び出し元はすべてこのメソッドを使うこと。
    pub(crate) fn input_mode(&self) -> InputModeState {
        self.shadow_model.input_mode()
    }

    /// ADR-282 V2: Engine の入力(`InputContext` の `ime_on`・`input_mode`)に渡す belief の**唯一の切替点**。
    ///
    /// `build_input_context` の呼び出し元はすべてここから読む(`tests/architecture_guard.rs` が固定)。設定
    /// `general.belief_v2`([`Self::set_engine_belief_z`])が偽なら旧(`effective_open`・`input_mode`)、真なら候補 Z の
    /// shadow の読み出し(フォーカス中のスコープの主張、無ければ O2・U3 の既定)。IME への書き込み・drift・授権は、どちらでも
    /// 旧の belief のまま(D8・D9)。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn engine_belief(&self) -> EngineBelief {
        if self.engine_belief_z {
            let z = self.scope_shadow.view();
            return EngineBelief {
                open: z.open,
                input_mode: z.input_mode,
            };
        }
        EngineBelief {
            open: self.effective_open(),
            input_mode: self.input_mode(),
        }
    }

    /// ADR-282 V2-2: Engine の入力の belief を Z から読むかを切り替える(設定 `general.belief_v2`)。起動時と設定の再読み込みで
    /// 呼ぶ(`tests/architecture_guard.rs` が固定)。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn set_engine_belief_z(&mut self, enabled: bool) {
        self.engine_belief_z = enabled;
    }

    /// 最後に actuator が成功させた IME 開閉状態の確信度を返す（BugReport 診断用）。
    pub(crate) fn applied_state(&self) -> AppliedImeState {
        self.shadow_model.applied_state()
    }

    /// `poll_and_classify_ime` / `classify_fetched_snapshot` に渡す 4 フィールドを一括取得する。
    ///
    /// `ir_poll_and_learn` で同じ 4 フィールドを 2 回読んでいた重複を解消する。
    pub(crate) fn capture_poll_state(&self) -> ImePollState {
        ImePollState {
            ime_on: self.effective_open(),
            force_guard: self.is_force_on_guard_active(),
            input_mode: self.input_mode(),
            eisu_candidate: self.belief.eisu_candidate(),
        }
    }

    /// 現在のアプリの focus settle 期間（ms、`AppImePolicy` 由来）。
    ///
    /// settle 中にスキップした force-ON の再試行スケジュールに使う。
    pub(crate) fn focus_settle_ms(&self) -> u64 {
        self.shadow_model.app_policy.focus_settle_ms
    }

    /// 現在のアプリの feedback（収束確認）方針（`AppImePolicy` 由来、ADR-080）。
    ///
    /// `ir_apply_drift_correction` が `Actuation` を構築する際に使う。
    pub(crate) fn default_feedback(&self) -> super::ime_actuation::FeedbackPolicy {
        self.shadow_model.app_policy.default_feedback
    }

    /// 次の `ApplyGeneration` を払い出す（ADR-106 決定1）。
    ///
    /// 専用アロケータ（`&mut self`）を使うため「読むだけで進まない」ことが
    /// 型で不可能——旧実装（`event_log.next_seq()` を読むだけ）は `&self` の
    /// ため呼び出し元が別途 `dispatch_event` しないと一意性が壊れる、型で
    /// 守られない契約に依存していた。
    pub(crate) fn allocate_event_generation(&mut self) -> ApplyGeneration {
        self.generation_alloc.allocate()
    }

    /// IMM-broken アプリで IME-ON が確認されたとき、`input_mode` を補正すべき値を返す。
    ///
    /// `ImeBelief::correction_for_imm_broken` と同じロジックを `shadow_model.input_mode`
    /// に対して適用する（H-3-d で `belief.input_mode` が private 化されたため移譲）。
    pub(crate) fn correction_for_imm_broken(&self) -> Option<InputModeState> {
        use awase::engine::AssumedReason;
        let mode = self.shadow_model.input_mode();
        if mode.is_romaji_capable() || matches!(mode, InputModeState::ObservedEisu) {
            return None;
        }
        Some(InputModeState::AssumedRomaji {
            reason: AssumedReason::ImmBridgeBroken,
        })
    }

    /// `ImeModel` への読み取り専用アクセス。
    ///
    /// 書き込みはすべて `dispatch_event()` 経由とすること。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn model(&self) -> &ImeModel {
        &self.shadow_model
    }

    /// 時計（`Copy`）。`HubClock::now_instant`・`now_tick` で現在時刻を読む。
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub const fn clock(&self) -> super::hub_clock::HubClock {
        self.clock
    }

    /// 仮想時計（`HubClock::Manual`）を進める。実時計では何もしない。
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn advance_clock_ms(&mut self, ms: u64) {
        self.clock.advance_ms(ms);
    }

    // ── warrant（ADR-087 / ADR-090 §2.A）──────────────────────────────────

    /// `issue_open_warrant()` が要求する状態一式を組み立てる**唯一の場所**
    /// （ADR-090 INV-48）。
    ///
    /// # なぜ 1 箇所に絞るのか
    ///
    /// `WarrantContext` の 8 材料のうち先頭 5 つ（`intent_store` / `obs` /
    /// `guards` / `policy` / `desired_open`）はすべて `ImeStateHub` 配下に
    /// あり、`intent_store` は**private フィールド**である。実 actuation 入口は
    /// 外部 8 経路あるので（ADR-090 §2.A.2(3)）、各入口がリテラルで
    /// `WarrantContext { .. }` を組み立てると `intent_store` の private を
    /// 崩すか、8 箇所に同じ組み立てが散る（ADR-087 §7 round4 N-A が
    /// `WarrantContext` を導入して避けたかったもの）。本メソッド 1 本だけが
    /// 読む形にすることで、private を維持したまま読み手を集約する。
    /// `tests/architecture_guard.rs::warrant_context_is_built_in_one_place` が
    /// 本番コードに `WarrantContext {` のリテラル構築が無いことを固定する。
    ///
    /// `now` / `now_ms` は呼び出し元が注入する（ADR-087 INV-23:
    /// `issue_open_warrant` は時刻を内部で取らない純粋関数。加えて `state/` 層は
    /// `hook::current_tick_ms()` を直接呼ばない規約）。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    #[must_use]
    pub fn warrant_context(
        &self,
        now: std::time::Instant,
        now_ms: TickMs,
    ) -> super::open_warrant::WarrantContext<'_> {
        super::open_warrant::WarrantContext {
            intent_store: &self.intent_store,
            obs: &self.shadow_model.observations,
            guards: &self.shadow_model.force_guards,
            policy: &self.shadow_model.app_policy,
            desired_open: self.shadow_model.desired_open(),
            is_japanese_ime: self.belief.is_japanese_ime(),
            now,
            now_ms,
        }
    }

    /// 実 actuation の 1 件を起案する（ADR-090 §2.A 設計案 1、INV-47）。
    ///
    /// 実 actuation 入口（外部 8 経路）はすべてこれを通る。
    /// `target` は `ImeModel::current_focus()`——`None`（フォーカス不明）の
    /// ときは `HwndId::NULL` を渡す。Step 1（`IntentStore::lookup`）が必ず
    /// 外れるだけで他の Step の判定は変わらない（ADR-090 A-R4）。
    ///
    /// **A-1（shadow）の時点では、返り値の `would_have_blocked` は
    /// ログ・journal にしか効かない。** 書き込みを止めるのは A-2。
    pub(crate) fn issue_actuation_order(
        &self,
        open: bool,
        origin: super::event_origin::EventOrigin,
        now: std::time::Instant,
        now_ms: TickMs,
    ) -> super::actuation_chain::ActuationOrder {
        let target = self.shadow_model.current_focus().unwrap_or(HwndId::NULL);
        let ctx = self.warrant_context(now, now_ms);
        super::actuation_chain::ActuationOrder::issue(open, target, &ctx, origin)
    }

    /// awase 自身の actuation（`EventSource::SelfActuated`）の order を、ハブの時計で起案する
    /// （ADR-090 §2.A A-1、INV-47）。
    ///
    /// executor の `DecisionExecutor` は `Runtime` を持たないため `Runtime::issue_actuation_order` を使えないが、
    /// 4 つの公開入口（`execute_from_hook` / `execute_from_loop` / `drain_deferred` / `on_output_guard_timer`）が
    /// **既に `ime: &mut ImeStateHub` を受け取っている**ので、それを `dispatch_ime_set_open`（核の
    /// `state::sync_actuation::dispatch_set_open`）まで通すだけで warrant を発行できる。
    ///
    /// **`crate::with_app` で `ImeStateHub` を取りに行ってはならない**——呼び出し元は
    /// 既に `with_app` の内側であり、再入すると panic せず `None` が返る。
    /// つまり「取れなかった」ことと「授権が下りなかった」が区別できない形で
    /// 静かに落ち、A-1 の shadow ログが測ろうとしている当のものが汚染される
    /// （ADR-090 §2.A.2(1)・§4.2）。
    ///
    /// 時刻はハブの時計（実機は `Instant::now()` と `hook::current_tick_ms()` を読む実時計、
    /// `state/platform_state/shell.rs`）。ADR-241 決定2 で `runtime/executor.rs` から移した（挙動は変えていない）。
    ///
    /// # 似た名前のメソッドとの違い（意図的に区別すること）
    ///
    /// - [`Self::issue_actuation_order`]: 最下層。`origin`/`now`/`now_ms` を呼び出し元が組み立てて渡す。
    ///   本メソッドの実装はこれをそのまま呼ぶ。
    /// - `Runtime::issue_actuation_order` / `Runtime::issue_actuation_order_with_origin`
    ///   （`runtime/mod.rs`）: `Runtime` を持つ呼び出し元向けの同型の便利メソッド。
    ///   本メソッドはそれの `ImeStateHub` 版（`Runtime` を持たない `DecisionExecutor` 用）であり、
    ///   **ロジックは意図的に重複している**（統合すると `DecisionExecutor` に `Runtime` 依存を持ち込む）。
    ///
    /// 2026-09-10、自由関数`issue_order`からメソッドへ変更した際、`Runtime::
    /// issue_actuation_order`と紛らわしいと指摘を受け`issue_self_actuation_order`
    /// にリネームした（常に`EventSource::SelfActuated`を組み立てることを名前に反映）。
    pub(crate) fn issue_self_actuation_order(
        &self,
        open: bool,
        strategy: &'static str,
    ) -> super::actuation_chain::ActuationOrder {
        let origin = super::event_origin::EventOrigin::new(
            super::event_origin::EventSource::SelfActuated { strategy },
            super::event_origin::Generation::INITIAL,
        );
        let now = self.clock.now_instant();
        let now_ms = TickMs(self.clock.now_tick());
        self.issue_actuation_order(open, origin, now, now_ms)
    }

    // ── Desired state / drift correction ──

    /// desired ≠ observed ドリフトが補正閾値を超えているか判定し、超えていれば補正情報を、
    /// 超えていなければ理由（`NoDrift`、E1）を返す。
    ///
    /// 明示意図は `evaluate_drift` が `model.last_intent` から作る（呼び出し側で渡さない）。
    ///
    /// `ConvOpenInference` は根拠にしない（BUG-173 追補3。`state/drift_correction.rs` 参照）。
    pub(crate) fn evaluate_drift(
        &self,
        now: std::time::Instant,
    ) -> Result<DriftCorrection, super::drift_correction::NoDrift> {
        // 判定本体は ungated な `state/drift_correction.rs`（Linux の
        // `tests/closed_loop_scenarios.rs` から呼べるように移した。ロジックは不変）。
        super::drift_correction::evaluate_drift(&self.shadow_model, now)
    }

    /// [`Self::evaluate_drift`] から理由を捨てたもの。本番の呼び出し元は `evaluate_drift` に移ったので、
    /// これは既存の単体テスト（`check_drift_correction_*`）の窓口として残している。
    #[cfg(test)]
    pub(crate) fn check_drift_correction(
        &self,
        now: std::time::Instant,
    ) -> Option<DriftCorrection> {
        self.evaluate_drift(now).ok()
    }

    /// IME apply 完了を記録する（D: generation 照合 dispatch）。
    ///
    /// ADR-108: generation 付き完了の `applied` 書き込みは `ImeModel::reduce()` に
    /// 集約する。戻り値は composition/warmup 副作用を駆動してよいかの判定であり、
    /// `applied` 更新の可否とは分離する。
    ///
    /// generation を持たない既存5経路は現状維持。target 一致で pending を解放し、
    /// `record_confirmed` で `applied` を書く。
    fn record_ime_apply_result_in_scope(
        &mut self,
        open: bool,
        outcome: awase::platform::ImeOpenOutcome,
        generation: Option<ApplyGeneration>,
        ts: u64,
        scope: crate::state::foreground_scope::ForegroundScope,
    ) -> ImeApplyAcceptance {
        // ADR-256（BUG-199）: SendInput で送った開閉の書き込み（`Applied`）は IME に届くのが遅れうるので、未確認として控える。
        // ImmCross（`AppliedWithoutSendInput`）は同期的に IMM の状態を変えるので控えない。
        if matches!(outcome, awase::platform::ImeOpenOutcome::Applied) {
            self.external_change_watch
                .note_awase_open_write(scope, open, ts);
        }
        let Some(generation) = generation else {
            let Some(effective) = super::ime_model::apply_result_effective_open(open, outcome)
            else {
                return ImeApplyAcceptance::NotSent;
            };
            // `ts` は常に `current_tick_ms()`（非ゼロ）由来——`on_ime_apply_complete`
            // の唯一の呼び出し元（`runtime/mod.rs`）がそうしている。よって
            // 常に `record_confirmed_in_scope`（ADR-098 決定6-a）。
            self.record_confirmed_in_scope(effective, ts, scope);
            return ImeApplyAcceptance::Accepted;
        };

        let acceptance = self
            .shadow_model
            .classify_apply_completion(open, outcome, generation);
        if matches!(acceptance, ImeApplyAcceptance::Stale) {
            tracing::debug!(
                "[ime-apply] stale completion ignored for side effects: target={open} \
                 outcome={outcome:?} generation={generation} pending={:?}",
                self.shadow_model.pending_generation()
            );
        }
        let event = ImeEvent::from_apply_outcome(open, outcome, generation);
        self.dispatch_event(event, TickMs(ts));
        acceptance
    }
}

// ── IME 操作ロジック ─────────────────────────────────────────────────────────
//
// PlatformState から委譲されるメソッド群。shadow_model / belief / event_log への
// 書き込みはすべてここに集約し、PlatformState からは直接 shadow_model を触らない。

impl ImeStateHub {
    /// observe_miss_monitor をリセットし、すべての force-on ガードを解除する。
    ///
    /// ユーザー操作（IME トグル・SetOpen 等）で「意図した状態」が確定したときに呼ぶ。
    pub(crate) fn reset_detect_state(&mut self) {
        self.shadow_model.observe_miss_monitor.record_success();
        self.shadow_model.force_guards.clear();
    }

    /// IME トグルが実際に適用されたことを記録する。
    pub(crate) fn on_ime_toggled(&mut self) {
        self.reset_detect_state();
    }

    /// conv 観測由来の engine ON 同期（`EngineSync::SetOpen`）が陽性証拠を得たとき、
    /// `PanicReset` ガードを解除する。
    ///
    /// 旧 `handle_conv_engine_on_sync` が `on_set_open_requested` 経由で全ガードを
    /// 消していたうちの、PanicReset 解除だけを引き継ぐ（ADR-213 P2d-1）。
    pub(crate) fn release_panic_reset_guard_on_positive_evidence(&mut self) {
        self.shadow_model
            .force_guards
            .remove(ForceOnReason::PanicReset);
    }

    /// Engine の SetOpen リクエスト直後に呼ぶ。
    pub(crate) fn on_set_open_requested(&mut self) {
        self.reset_detect_state();
    }

    /// panic_reset 向け全面リセット。
    ///
    /// belief・shadow_model を初期化し `PanicReset` force guard を立てる。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    pub(crate) fn apply_panic_reset(&mut self, tick_ms: TickMs) {
        self.dispatch_event(
            ImeEvent::InputModeApplied {
                mode: InputModeState::ObservedRomaji,
                strategy: InputModeApplyStrategy::PanicReset,
                result: InputModeApplyResult::Applied,
            },
            tick_ms,
        );
        self.belief.reset_for_panic();
        self.shadow_model.observe_miss_monitor.record_success();
        self.shadow_model.force_guards.clear();
        self.shadow_model.force_guards.add(ForceGuard {
            reason: ForceOnReason::PanicReset,
            generation: self.event_log.next_seq(),
        });
        // PanicReset は desired_open=true に戻すが last_intent を設定しない。
        // ForceGuard::PanicReset が IME ON を保証する。
        self.dispatch_event(ImeEvent::PanicReset { target: true }, tick_ms);
        // IntentStore（BUG-51 追補配線）: この対象に古い明示意図（例: 直前の明示
        // IME OFF）が残っていると、`effective_open()` の IntentStore 優先ロジックが
        // 全面リセットより古い意図を優先してしまう。「同一対象では最新の決定が
        // 古い意図を置換する」という IntentStore 自身の設計を守るため、無効化する。
        if let Some(hwnd) = self.shadow_model.current_focus() {
            self.intent_store.remove(hwnd);
        }
        // panic reset はフォーカスエポック/hwnd を変えない（同じフォーカスコンテキスト
        // 内のリセット）。
        let cur_fence = self.shadow_model.observations.current_fence();
        self.shadow_model
            .observations
            .clear_on_focus_change(cur_fence);
    }

    /// ADR-294 決定2(U1)・決定9: 回復キーの押下を、書く向き(`open`: 開く方向は真、閉じる方向は偽)とともに控える
    /// (`Decision::find_ime_set_open_press` の値)。
    pub(crate) fn mark_recovery_press(&mut self, press: Option<awase::types::PressId>, open: bool) {
        self.recovery_press = press.map(|p| (p, open));
    }

    /// `dispatch_set_open` から: この押下のこの向きの `SetOpen` が回復キーの書き込みか(一致したら控えを消費する)。
    pub(crate) fn take_recovery_press(
        &mut self,
        press: Option<awase::types::PressId>,
        open: bool,
    ) -> bool {
        let hit = press.is_some_and(|p| self.recovery_press == Some((p, open)));
        if hit {
            self.recovery_press = None;
        }
        hit
    }

    /// ADR-294（回復キー）の内側の回復のうち belief の部分: 旧の belief と候補 Z の両方を、明示操作として開・かなにする。
    /// IME へは何も送らない（IME への書き込みは殻が入力中でないときだけ別に行う）。
    ///
    /// - 開: `UserImeSetIntent{Command}`（`write_set_open_request`、IntentStore には記録しない）。ただし旧・Z の両方が既に開で、
    ///   どちらかの追跡が入力中の段階なら書かない（`UserImeSetIntent` は入力中の段階を消すので、入力中の回復で段階を消さない）。
    ///   この窓に残る閉の明示意図（IntentStore）は消す（`effective_open()` で優先されるため。開の意図は授権に効くので残す）。
    /// - かな: `InputModeApplied{RecoveryKey}`。旧の reduce と Z の写像（`scope_belief::scope_event_of`）の両方が受ける。
    /// - 直後の idle-conv-check が古い英数の読みで戻さないよう、明示操作として打刻する（`note_explicit_ime_action`）。
    ///
    /// `overwrite_mode`(決定4′、`recovery_key::overwrites_input_mode`): 偽なら入力モードは書かない(閉の GJI が英数を
    /// 保持すると分かっているとき。BUG-159)。
    ///
    /// 閉じる方向(`write.open == false`、決定9、Ctrl+無変換): 閉の明示意図(`UserImeSetIntent{Command}`)を必ず書く(旧・Z とも
    /// 閉、追跡の段階を消す。閉じる方向は入力中でも IME へ書くので、決定7 と同じく段階を残さない)。この窓に残る開の明示意図
    /// (IntentStore)は消す。入力モードは書かない。ADR-295(入力中の閉の保留)は IMM 系の観測の閉だけが対象で、この明示操作の
    /// 閉はすぐ効く。
    pub(crate) fn apply_recovery_belief(
        &mut self,
        tick_ms: TickMs,
        write: crate::state::recovery_key::RecoveryBeliefWrite,
    ) {
        use crate::state::recovery_key::{recovery_writes_intent, stage_may_be_composing};
        let open = write.open;
        let z = self.scope_shadow.view();
        // Z の段階は「今のフォーカスへ移った後」のものだけ(PR #967、ADR-295 決定1‴ と同じ規則)。
        let composing_stage = stage_may_be_composing(self.shadow_model.key_track().stage)
            || stage_may_be_composing(self.scope_shadow.focused_stage_since_focus());
        // 決定7・決定9: IME へ書き込むとき(閉じる方向は常に)は必ず書く(`UserImeSetIntent` の reduce が旧・Z の追跡の段階を
        // `None` に消す)。
        if recovery_writes_intent(write, self.effective_open() && z.open, composing_stage) {
            self.write_set_open_request(open, tick_ms);
        }
        // この窓に残る逆向きの明示意図(IntentStore)は消す(`effective_open()` で優先されるため。同じ向きの意図は授権に効くので残す)。
        if let Some(hwnd) = self.shadow_model.current_focus() {
            if self
                .intent_store
                .lookup(hwnd, tick_ms)
                .is_some_and(|r| r.open != open)
            {
                self.intent_store.remove(hwnd);
            }
        }
        // 入力モードは開く方向だけ書く(閉じる方向は書かない)。
        if open && write.overwrite_mode {
            self.dispatch_event(
                ImeEvent::InputModeApplied {
                    mode: crate::state::recovery_key::RECOVERED_MODE,
                    strategy: InputModeApplyStrategy::RecoveryKey,
                    result: InputModeApplyResult::Applied,
                },
                tick_ms,
            );
        }
        self.note_explicit_ime_action(tick_ms);
    }

    /// ADR-294 決定3: 予測表に行が無いひらがなキーを開・ひらがなとみなす予測（`recovery_key::assumed_hiragana_prediction`）を、
    /// 表の行と同じ形の旧の予測と候補 Z の事象（`scope_event_of_prediction` の明示操作）で返す（書かない。殻が表の予測と同じ
    /// `apply_key_effect_prediction`・`scope_shadow_key` で反映する）。
    pub(crate) fn assumed_hiragana_prediction_events(
        &self,
        tick_ms: TickMs,
    ) -> (
        crate::state::key_effect_predictor::Prediction,
        crate::state::scope_belief::ScopeEvent,
    ) {
        use crate::state::recovery_key::assumed_hiragana_prediction;
        let prediction = assumed_hiragana_prediction(self.shadow_model.key_track());
        let z_view = self.scope_shadow.view();
        let z_event = crate::state::scope_belief::scope_event_of_prediction(
            true,
            &assumed_hiragana_prediction(z_view.track),
            &z_view,
            tick_ms.0,
        );
        (prediction, z_event)
    }

    /// `ImeUpdate` を belief / shadow_model に反映する。
    ///
    /// `observer::ime_observer::poll_and_classify_ime()` の結果を受け取り、
    /// 状態への書き込みをここに集約する。判断ロジックを持たない純粋適用関数。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    pub(crate) fn apply_ime_update(
        &mut self,
        update: &crate::state::ime_update::ImeUpdate,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
    ) {
        if let Some(is_jp) = update.is_japanese_ime {
            self.belief.set_japanese_ime(is_jp);
        }
        if let Some(obs) = update.observer_poll {
            self.dispatch_event(
                ImeEvent::ObserverReported(
                    Observed::<evidence::ObserverPoll>::from_poll(&accepted, obs.value).into(),
                ),
                tick_ms,
            );
        }
        if update.increment_miss_count {
            self.shadow_model
                .observe_miss_monitor
                .record_miss(self.clock.now_instant());
            let miss = self
                .shadow_model
                .observe_miss_monitor
                .consecutive_miss_count;
            if miss == crate::IME_DETECT_MISS_THRESHOLD {
                tracing::warn!(
                    "IME detection failed {miss} consecutive times (force-ON was removed; recording only)"
                );
            }
        }
        if update.clear_force_on_panic_reset {
            self.shadow_model
                .force_guards
                .remove(ForceOnReason::PanicReset);
            self.shadow_model.observe_miss_monitor.record_success();
        }
        if let Some(mode) = update.new_input_mode {
            self.dispatch_event(
                ImeEvent::InputModeObserved {
                    mode,
                    source: ObservationSource::ObserverPoll,
                    confidence: ObservationConfidence::Medium,
                },
                tick_ms,
            );
        }
        if let Some(conv) = update.new_prev_conversion_mode {
            self.belief.set_prev_conversion_mode(Some(conv));
        }
        self.apply_eisu_candidate_update(update.eisu_candidate);
    }

    /// 英数モードの候補を更新する(ADR-238)。`apply_ime_update` と、`ImmCrossProbe` 経路(分類の結果の `input_mode` だけを
    /// dispatch する)から呼ぶ。
    pub(crate) fn apply_eisu_candidate_update(
        &mut self,
        update: crate::state::eisu_candidate::CandidateUpdate,
    ) {
        self.belief.apply_eisu_candidate_update(update);
    }

    /// 英数モードの候補の寿命の残り(ms)。候補が無い/寿命切れなら `None`(確認の読み直しの予約が使う)。
    pub(crate) fn eisu_candidate_remaining_ms(&self, now_ms: u64) -> Option<u64> {
        crate::state::eisu_candidate::candidate_remaining_ms(
            self.belief.eisu_candidate(),
            now_ms,
            crate::tuning::EISU_CANDIDATE_LIFETIME_MS,
        )
    }

    /// 英数モードの候補を捨てる(フォーカス変更時。`set_prev_conversion_mode(None)` と同じ場所で呼ぶ)。
    pub(crate) fn clear_eisu_candidate(&mut self) {
        self.belief
            .apply_eisu_candidate_update(crate::state::eisu_candidate::CandidateUpdate::Clear);
    }

    /// `hwnd_cache` の復元結果を belief / shadow_model に反映する。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    pub(crate) fn apply_hwnd_cache_restore(
        &mut self,
        snapshot: Option<crate::focus::hwnd_cache::HwndImeSnapshot>,
        tick_ms: TickMs,
    ) {
        if let Some(snap) = snapshot {
            // HwndCacheRestored は desired_open を回復するが last_intent を設定しない。
            // キャッシュ復元はユーザーの能動的操作ではなく、後続の実観測で上書き可能。
            self.dispatch_event(
                ImeEvent::HwndCacheRestored {
                    target: snap.ime_on,
                },
                tick_ms,
            );
            // IntentStore（BUG-51 追補 v3）: 無条件 remove() は「フォーカス滞在
            // 100ms 未満（MIN_FOCUS_DURATION_MS）だと退場時の cache 保存自体が
            // スキップされる」ケース（BUG-57 型のフォーカス奪取）で、たった今の
            // 新しい明示意図より古いキャッシュを勝たせてしまう（pre-mortem #2）。
            // 記録時刻を比較し、キャッシュのほうが新しい（意図と同時刻を含む）場合
            // のみ無効化する。意図の方が新しい場合はエントリを残し、
            // `effective_open()` が IntentStore を優先することで新しい意図を守る。
            //
            // 判定本体は `IntentStore::invalidate_for_cache_restore()`（ungated、
            // Linux CI で走る）にある。ここはログだけ（追補4）。
            if let Some(hwnd) = self.shadow_model.current_focus() {
                if let crate::state::intent_store::CacheRestoreVerdict::Kept {
                    intent_recorded_at_ms,
                } =
                    self.intent_store
                        .invalidate_for_cache_restore(hwnd, snap.recorded_ms, tick_ms)
                {
                    tracing::info!(
                        "[intent-store] cache restore より新しい明示意図を保持 \
                         (cache recorded_ms={} < intent recorded_at_ms={intent_recorded_at_ms})",
                        snap.recorded_ms,
                    );
                }
            }
            // キャッシュされた input_mode が ObservedEisu の場合、生の観測と同じ強さで
            // engine activation を塞がせない（cache_restore_eisu_guard 参照）。
            // 2026-07-09 MS Edge で実発生: Uwp⇔TsfNative フォーカス往復のたびに
            // 131 秒前の ObservedEisu キャッシュが復元され、eisu guard に阻まれて
            // engine が inactive のまま固着し続けた。
            let mode = crate::state::eisu_recovery::cache_restore_eisu_guard(snap.input_mode);
            self.dispatch_event(
                ImeEvent::InputModeApplied {
                    mode,
                    strategy: InputModeApplyStrategy::CacheRestore,
                    result: InputModeApplyResult::Applied,
                },
                tick_ms,
            );
        }
    }

    /// Imm32Unavailable (Chrome/Teams 等) 入場時に stale な `desired_open=false` を IME ON へ寄せ直す。
    ///
    /// TsfNative と同様だが、Imm32Unavailable では awase が IME 状態を制御できないため
    /// キャッシュが carry-over で汚染されやすい。キャッシュ値が「ユーザー明示の OFF」に
    /// 由来しない場合にのみ呼ぶこと（呼び出し側が stale 判定を行う）。
    ///
    /// `reset_to_off_for_tsf_native_cache_miss` と同様、これも「観測が何もない」ことを
    /// 根拠にした安全デフォルトの推測にすぎないため `UserImeSetIntent` は使わず
    /// `ObserverReported`（`HeuristicDefault`, Low confidence）として記録する。
    /// `desired_open` は書き換えない。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻（`GetTickCount64` 由来）。
    pub(crate) fn reset_stale_ime_on_for_imm_broken(
        &mut self,
        profile: ImePolicyProfile,
        tick_ms: TickMs,
    ) {
        if !self.belief.is_japanese_ime()
            || self
                .shadow_model
                .effective_open_at(self.clock.now_instant())
        {
            return;
        }
        if let Some(intent) = self.shadow_model.last_intent.as_ref() {
            tracing::debug!(
                "Imm32Unavailable entry: preserving ime_on=false (intent source={:?})",
                intent.source
            );
            return;
        }
        // IntentStore（BUG-51 追補 v3）: last_intent は FocusChanged でクリアされるが、
        // IntentStore の有効エントリは同一対象への明示意図がまだ生きていることを
        // 意味する。last_intent と同じ扱いで safety-net（HeuristicDefault ON）を
        // 書かずに温存する。エントリを消して heuristic を通すのは「観測ゼロの推測が
        // 明示意図に勝つ」逆転になるため行わない（pre-mortem #2）。
        if let Some(hwnd) = self.shadow_model.current_focus() {
            if let Some(intent) = self.intent_store.lookup(hwnd, tick_ms) {
                tracing::debug!(
                    "Imm32Unavailable entry: preserving stored intent open={} (source={:?})",
                    intent.open,
                    intent.source
                );
                return;
            }
        }
        tracing::info!(
            "Imm32Unavailable entry without trusted cache: 安全デフォルト ON を Low confidence \
             observation として記録 (no explicit intent, Japanese layout, IME state \
             uncontrollable in Imm32Unavailable)"
        );
        let focus_epoch = self.shadow_model.observations.current_fence().epoch;
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::HeuristicDefault>::at_startup(
                    profile,
                    true,
                    HwndId::NULL,
                    focus_epoch,
                )
                .into(),
            ),
            tick_ms,
        );
    }

    /// awase 起動後に作られたスレッドの IME は「閉」で始まる（`focus/thread_scope.rs`）。
    /// 純粋な Imm32Unavailable では開閉を読めないため、この規則を根拠に「閉」を Low confidence の
    /// `HeuristicDefault` として記録する（`reset_stale_ime_on_for_imm_broken` の ON 版と対）。
    /// ユーザー意図は偽装せず、`desired_open` も書き換えない。明示操作・より強い観測が
    /// 後から届けばそちらが優先される。
    pub(crate) fn assume_closed_for_new_thread(
        &mut self,
        profile: ImePolicyProfile,
        tick_ms: TickMs,
    ) {
        if !self.belief.is_japanese_ime() {
            return;
        }
        tracing::info!(
            "new-thread entry: IME は閉で始まる（awase 起動後に作られたスレッド）→ \
             安全デフォルト OFF を Low confidence observation として記録"
        );
        let focus_epoch = self.shadow_model.observations.current_fence().epoch;
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::HeuristicDefault>::at_startup(
                    profile,
                    false,
                    HwndId::NULL,
                    focus_epoch,
                )
                .into(),
            ),
            tick_ms,
        );
    }

    /// `belief.is_japanese_ime` を書く（`warrant_context` の材料）。
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn set_is_japanese_ime(&mut self, value: bool) {
        self.belief.set_japanese_ime(value);
    }

    /// ADR-223 段階 1: 打鍵の取り込み時に読んだ入力言語で `is_japanese_ime` を更新する。
    /// 不明(`None`)・同じ値なら何もしない。値が変わったら `true` を返す(呼び出し側が読み直しを 1 回だけ予約する)。
    pub(crate) fn observe_layout_language(&mut self, read: Option<bool>) -> bool {
        match read {
            Some(japanese) if japanese != self.belief.is_japanese_ime() => {
                self.belief.set_japanese_ime(japanese);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn set_prev_conversion_mode(&mut self, value: Option<u32>) {
        self.belief.set_prev_conversion_mode(value);
    }

    // ── イベント dispatch ヘルパ ──

    pub(crate) fn write_observer_poll(
        &mut self,
        value: bool,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
    ) {
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::ObserverPoll>::from_poll(&accepted, value).into(),
            ),
            tick_ms,
        );
    }

    /// 設定された同期キー由来の意図。`IntentWitness::from_sync_key` を通った
    /// 「注入されていない実キーイベント」がないと呼べない（ADR-089 §2.2、
    /// BUG-14 の型化）。source は witness が運ぶ。
    ///
    /// witness があるということは「注入されていない実キーイベントが存在した」
    /// ということなので、そのまま `record_explicit_intent` の前提
    /// （本物のユーザー操作）も満たす（BUG-51 追補 v3、ADR-089 §2.2 と同型）。
    pub(crate) fn write_sync_key(&mut self, witness: IntentWitness, value: bool, tick_ms: TickMs) {
        let source = witness.source();
        self.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: value,
                source,
            },
            tick_ms,
        );
        self.record_explicit_intent(value, source, tick_ms);
    }

    /// 実ユーザー操作と確定した明示 IME 意図を IntentStore に記録する
    /// (ADR-087 §5 Phase 1' 配線、BUG-51 追補 v3)。
    ///
    /// `dispatch_event` の `UserImeSetIntent` 分岐で record しないのは、
    /// `Command` ソースが conv 由来の内部同期（`EngineSync::DirectInput`（ADR-185で撤去済み））でも
    /// dispatch されるため。呼び出してよいのは以下の3箇所のみ:
    /// - `write_sync_key` / `write_physical_key`（物理 IME キーの shadow toggle。
    ///   `IntentWitness` が「注入されていない実キーイベント」を型で要求する）
    /// - `kp_stage_post_decision` の `SetOpenOrigin::ExplicitUserAction` 分岐
    ///   （IME ON/OFF コンボ、`applied=true` のときのみ）
    ///
    /// 例外: 閉ループのハーネス（`tests/support/harness.rs`）は `pub` なこのメソッドを直接呼ぶ
    /// （自前で作ったハブにだけ。本番のハブには crate の外から届かない。
    /// `tests/architecture_guard.rs::production_hub_is_unreachable_from_outside_the_crate`）。
    ///
    /// # どのガードが何を固定しているか（2026-08-13 訂正）
    ///
    /// v3 のこの doc は当初「3箇所のみ（`tests/architecture_guard.rs` で出現数を
    /// 固定）」と書いていたが、実際に固定されていたのは
    /// `intent_store_record_call_sites_are_limited_to_explicit_user_actions`
    /// による `self.intent_store.record(`（本ファイル内、1箇所＝本メソッド内）
    /// だけで、**`record_explicit_intent` 自身の呼び出し元の数は固定されて
    /// いなかった**（3箇所目のある `runtime/key_pipeline.rs` はそのガードの
    /// 走査対象ですらなかった）。BUG-51 追補を develop へ統合した際のレビューで
    /// 発覚し、`record_explicit_intent_call_sites_are_limited_to_real_user_actions`
    /// （`src/` 全走査でファイルごとの出現数を固定）を新設して穴を埋めた。
    /// 現在は 2 本のガードが二段で効く:
    /// - 「`IntentStore` へ record できるのは本メソッドだけ」＝ 前者
    /// - 「本メソッドを呼べるのは上記3箇所だけ」＝ 後者
    ///
    /// 閉ループのハーネス（`tests/support/harness.rs`）からも呼ぶ。本番の呼び出し元は crate 内だけ。
    pub fn record_explicit_intent(
        &mut self,
        target: bool,
        source: UserIntentSource,
        tick_ms: TickMs,
    ) {
        if let Some(hwnd) = self.shadow_model.current_focus() {
            self.intent_store.record(hwnd, target, source, tick_ms);
        }
    }

    /// 物理 IME キー由来の意図。`IntentWitness::from_physical` を通った
    /// 「注入されていない実キーイベント」がないと呼べない。
    ///
    /// `write_sync_key` と同様、witness の存在がそのまま
    /// `record_explicit_intent` の前提を満たす（BUG-51 追補 v3）。
    pub(crate) fn write_physical_key(
        &mut self,
        witness: IntentWitness,
        value: bool,
        tick_ms: TickMs,
    ) {
        let source = witness.source();
        self.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: value,
                source,
            },
            tick_ms,
        );
        self.record_explicit_intent(value, source, tick_ms);
    }

    pub(crate) fn write_set_open_request(&mut self, value: bool, tick_ms: TickMs) {
        self.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: value,
                source: UserIntentSource::Command,
            },
            tick_ms,
        );
    }

    /// `value` は [`super::observation_store::FocusProbeOpenStatus::Read`] からしか
    /// 得られない型（ADR-106 決定2）。belief 由来の `bool`（`effective_open()` 等）を
    /// 観測として書き込むコードは型検査で落ちる。
    pub(crate) fn write_focus_probe(
        &mut self,
        value: super::observation_store::ObservedOpenValue,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
    ) {
        // confidence は `Observed<FocusProbe>` 側で Low 固定
        // （`hwndFocus`——フォーカス中コントロールであり、真の top-level ウィンドウ
        // ではない（PR 109 コードレビュー指摘1 Step1、BUG-91）——の IMC を読むため
        // Qt/GJI 等では child hwnd と異なる場合がある。High confidence の
        // ImmCrossProbe が後から上書きする）。
        //
        // hwnd は `from_probe` 内部で `accepted.hwnd()`（ticket が spawn 時に捕まえ、
        // admission で現在値と照合済みの `hwndFocus`）を使う（ADR-106 決定3）。
        // 以前は `HwndId::NULL` 固定だったため、`ObservationStore::derive_filtered`
        // が hwnd も照合するようになると全ての FocusProbe 観測が常に棄却されて
        // しまっていた。
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::FocusProbe>::from_probe(&accepted, value.get()).into(),
            ),
            tick_ms,
        );
    }

    /// ImmCross 非同期プローブ結果を記録する（High confidence）。
    ///
    /// `read_ime_state_full_async` が child hwnd の IMM32 状態を読んだ後に呼ぶ。
    /// High confidence のため `derive_any()` で即採用される。
    /// `accepted` は `ImmLikeTicket::admit()` が返した `AcceptedObservation`
    /// （epoch/hwnd 照合済み、ADR-106 決定3）。hwnd は `from_cross_probe` 内部で
    /// `accepted.hwnd()`（`hwndFocus`。真の top-level ウィンドウではない——
    /// PR 109 コードレビュー指摘1 Step1、BUG-91）を使う——`write_focus_probe` と
    /// 同じ理由（`HwndId::NULL` 固定だと `derive_filtered` の hwnd 照合で常に
    /// 棄却されてしまう）。
    pub(crate) fn write_imm_cross_probe(
        &mut self,
        value: bool,
        tick_ms: TickMs,
        accepted: crate::state::probe_admission::AcceptedObservation,
    ) {
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::ImmCrossProbe>::from_cross_probe(&accepted, value).into(),
            ),
            tick_ms,
        );
    }

    /// idle-conv-check の conv ビット推論から得た IME open 状態を観測として記録する
    /// (`NativeToggleShadowOff`（旧 `KatakanaShadowOff` を統合済み）、`conv_classify::EngineSync::
    /// ReportOpenInference` 経由)。
    ///
    /// `desired_open` を直接書き換えない — `ObserverReported` として `observations`
    /// に記録するだけにとどめ、実際に補正が必要かどうかの判断は既存の drift
    /// correction 経路 (`check_drift_correction`) に委ねる。かつては
    /// `handle_engine_set_open(true)` を直接呼び `UserImeSetIntent{Command}` を偽装して
    /// `desired_open` を上書きしていたため、ユーザーの明示 OFF 直後でも engine が
    /// 勝手に ON へ戻る再発バグを起こした（2026-07-08, BUG-19 再発）。
    ///
    /// conv 由来の open 推論は間接観測（`ImmGetConversionStatus` の conv ビットから
    /// 「native/katakana ならおそらく open」と推測しているだけで、`ImmGetOpenStatus`
    /// を直接呼んでいるわけではない）のため confidence は `Medium` を上限とする
    /// (`GjiIoInference` と同じ「間接観測」区分)。
    ///
    /// `tick_ms`: 呼び出し元が取得した現在時刻。
    pub(crate) fn report_conv_open_inference(
        &mut self,
        open: bool,
        reason: crate::state::conv_classify::ConvSyncReason,
        tick_ms: TickMs,
    ) {
        tracing::debug!("[conv-open-inference] reason={reason:?} open={open}");
        let focus_epoch = self.shadow_model.observations.current_fence().epoch;
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::ConvOpenInference>::from_conv(
                    reason,
                    open,
                    HwndId::NULL,
                    focus_epoch,
                )
                .into(),
            ),
            tick_ms,
        );
    }

    /// `AppliedDemoted` の**唯一のdispatch元**（ADR-268 D4）。共有メモリの `tsf_open != effective_open` のとき、`applied`
    /// （awase 自身の書き込みの記録）を省略の根拠にしないよう未確認へ落とす。明示意図・`desired_open`・観測には触れない。
    /// `applied` が既に `Unknown` なら何もしない（journal に無駄な行を足さない）。
    fn demote_applied_for_mozc_shm_split(&mut self, tick_ms: TickMs) {
        if self.shadow_model.applied_state().applied_open().is_none() {
            return;
        }
        self.dispatch_event(
            ImeEvent::AppliedDemoted {
                cause: crate::state::ime_event::AppliedDemoteCause::MozcShmSplit,
            },
            tick_ms,
        );
    }

    /// ADR-268 D1・D3: mozc-readable の共有メモリの**受け入れた読み**を belief に使う（`runtime/mozc_shm_shadow.rs` から、
    /// 1 tick に 1 回）。IME へは何も書かない。
    ///
    /// 判断は純粋関数 `state::mozc_shm::decide_use`（R3'）。`Split`（`tsf_open != effective_open`）と `Held`
    /// （操作の直後で処理前かもしれない読み）は何もしない。`Use` は `ObserverReported(MozcShm, High)` を記録する。
    /// belief（`effective_open`）または `desired_open` と食い違うときは、外から変わったものとして既存の追随と同じ 3 手を行う:
    /// 観測の記録（上）→ 対象の明示意図（`IntentStore`）を削除 → `ModeKeyPassedThrough{align_desired, demote_applied}`
    /// （`last_intent` を捨て、`desired_open` を観測へ揃え、食い違う `applied` を未確認へ落とす）。
    /// 意図が残ると、観測より優先されて belief が直らない（ADR-268 D3、`resolve_open_at` の優先順）。
    ///
    /// ADR-292 D1b/G3（BUG-233）: `decide_use`へ渡す「食い違う読み用」のbaseline
    /// (`disagree_baseline_ms`)の合成はここで行う（`mozc_shm_reader_touches_belief_only_through_
    /// report_mozc_shm`の制約により、belief側=ここで行う必要があるが、`platform_state.rs`自体は
    /// 非Windowsでも`dead_code`許容でコンパイルされるため`crate::hook`〈`#[cfg(windows)]`〉を
    /// 直接呼べない。そのため呼び出し元〈`runtime/mozc_shm_shadow.rs`〉が`imm_cross_write_tick_ms`
    /// と`ime_actuation_send_tick_ms`〈awase自身がIMEの開閉/モードを動かす目的で実際に送信した
    /// 時刻〉の最大値を`ime_actuation_baseline_ms`として渡し、ここで`last_mode_key_tick_ms`
    /// （モードキーの予測/通過/明示意図、`FocusChanged`で消える）と組み合わせる。
    /// `last_mode_key_tick_ms`が無ければ(`FocusChanged`直後等)現状どおり`baseline_ms`
    /// (全フックコールバックで進むローリング値)に戻す(安全側)。
    ///
    /// ADR-293(BUG-234): `own_send`はawase自身が実際に送信できた最新の開閉方向を持つ送信
    /// （単一スロット、呼び出し元の`hook`から来る）。`read_target`は読んだブロックの
    /// `(tid,pid)`（`own_send`との一致確認に使う、5-2節項目0）。戻り値の2つ目は、呼び出し元が
    /// `own_send`を消すべきか（`classify_own_request`の判定、`hook`側のクリアは
    /// `platform_state.rs`からは呼べないため、呼び出し元〈`mozc_shm_shadow.rs`〉に伝え返す）。
    /// `ack`は`own_send.nonce`への確認(`classify_own_request`項目1、ADR-293 10節step2)。
    /// version 6共有メモリの生バイト解釈(`last_cmd_nonce`/`last_cmd_result`)から
    /// `OwnSendAck`への変換は、呼び出し元(`mozc_shm_shadow.rs`、10節step3「観測の殻」)が
    /// 行う。direct postの送信経路(5-1節、10節step4〜5、`ime_controller.rs::apply_mozc_direct`)が
    /// 実装された後も、awase自身が送信を試みなかった(own_send自体が無い)場合は`ack`も
    /// `None`のままで、`classify_own_request`項目1のnonce一致判定には到達しない(安全側)。
    ///
    /// 戻り値の3つ目(`unusable`)・4つ目(`dead_path`、10節step6「拒否時の収束」、Opusレビュー
    /// `opus-review-step2to6` M5で2つに分離)は、`classify_own_request`の判定に対応する:
    /// - `ConsumedUnusable`(項目1のack `Rejected`、一時的な拒否)→ `unusable=true, dead_path=false`。
    ///   経路は生きている(TIPが実際に応答した)ので、呼び出し元は次のフォーカス変更まで
    ///   `mozc_direct_ready`を偽にするだけ(`WindowsPlatform::mark_mozc_direct_unusable`)。
    /// - `ConsumedUnusableNoAck`(項目4でnonce有りのままcap超過、ackが一度も来なかった)→
    ///   `unusable=true, dead_path=true`。経路自体が死んでいる(名前の不一致等)可能性が高いので、
    ///   **プロセス全体**を回路遮断する(`WindowsPlatform::mark_mozc_direct_circuit_broken`、
    ///   round2 R2-2。窓単位だと窓を行き来するたびに再発した)。解除は、forkからの本物のackを
    ///   1回でも観測したとき(`WindowsPlatform::clear_mozc_direct_circuit_broken_if_alive`、
    ///   round2 R2-3)のみ——`cmd_window_handle`の変化では解除しない(Mozcが単に遅かった
    ///   だけの場合に永久除外されてしまうため)。
    /// - それ以外 → `unusable=false, dead_path=false`。`nonce`無しの送信が単に遅いだけの
    ///   `ClearNoOverride`は含まない(direct actuation自体を使っていない送信のcap超過まで
    ///   不使用にしない、round6 V3と同じ区別)。
    ///
    /// `evaluate_drift`は変更しない(3節R3、失われた書き込みは諦めてユーザーの再入力に委ねる
    /// 既存方針のまま)。
    ///
    /// **Pendingは「読みがbeliefと食い違うとき」だけHeldを強制する**(Opusレビュー指摘2-a)。
    /// `classify_own_request`のPending自体は「読みが`own_send.open`と不一致」を意味するだけで、
    /// `own_send.open`とbeliefの`effective_open`が食い違う(稀な)場合には読みがbeliefと一致している
    /// ことがあり、その場合はHeldを強制せず通常の`decide_use`に委ねる——beliefと一致する読みを
    /// 保留する理由は無く、不要に`ObserverReported`のdispatchを止めてMozcShm観測のTTLを消費する
    /// だけになる。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn report_mozc_shm(
        &mut self,
        shm: crate::state::mozc_shm::ShmState,
        update_tick_ms: u64,
        now_ms: u64,
        baseline_ms: u64,
        ime_actuation_baseline_ms: u64,
        own_send: Option<crate::state::mozc_shm::OwnSend>,
        ack: Option<crate::state::mozc_shm::OwnSendAck>,
        read_target: (u32, u32),
        tick_ms: TickMs,
    ) -> (crate::state::mozc_shm::ShmUse, bool, bool, bool) {
        use crate::state::mozc_shm::{classify_own_request, decide_use, OwnRequestVerdict, ShmUse};
        let effective = self.effective_open_at(tick_ms);
        let desired = self.shadow_model.desired_open();
        let last_mode_key_tick_ms = self.shadow_model.last_mode_key_tick_ms();
        let mut disagree_baseline_ms = last_mode_key_tick_ms.map_or(baseline_ms, |mode_key_ms| {
            mode_key_ms.max(ime_actuation_baseline_ms)
        });
        // own_sendの分類はSplitの早期returnより前に行う(5-2節冒頭、round7で確定した順序)——
        // スタンプのクリア判定は、この読みがSplitかどうかと無関係に行う。
        let verdict = classify_own_request(
            own_send,
            ack,
            read_target,
            shm.tsf_open,
            update_tick_ms,
            now_ms,
            last_mode_key_tick_ms,
            crate::tuning::MOZC_OPEN_CLOSE_SETTLE_MS,
        );
        // ADR-293 10節step6(Opusレビュー`opus-review-step2to6` M5): `ConsumedUnusable`
        // (項目1のRejected、一時的)と`ConsumedUnusableNoAck`(項目4でnonce有りのままcap超過、
        // 経路自体が死んでいる)を分けて呼び出し元へ伝え返す。`ClearNoOverride`
        // (nonce無しの送信が単に遅いだけ)は含めない——direct actuation自体は使っていない
        // 送信(SendVk/ImmCross)のcap超過まで不使用にしてしまうと、無関係にdirect
        // actuationを使用不可にする(round6 V3と同じ区別)。
        let (clear_own_send, pending, unusable, dead_path) = match verdict {
            OwnRequestVerdict::Unrelated => (false, false, false, false),
            OwnRequestVerdict::ClearNoOverride => (true, false, false, false),
            OwnRequestVerdict::ConsumedUnusable => (true, false, true, false),
            OwnRequestVerdict::ConsumedUnusableNoAck => (true, false, true, true),
            OwnRequestVerdict::Consumed { disagree_floor_ms } => {
                disagree_baseline_ms = disagree_baseline_ms.max(disagree_floor_ms);
                (true, false, false, false)
            }
            OwnRequestVerdict::Pending => (false, true, false, false),
        };
        // Splitはown_sendの判定より常に優先する(5-2節冒頭、decide_use自身のSplit判定と同じ条件)。
        // Pendingは、読みがbeliefまたはdesiredと食い違うときだけHeldを強制する(上記doc、2-a・
        // round2 N2)。decide_useのdisagrees判定(effective_openまたはdesired_openと食い違う)と
        // 同じ条件にする——effectiveだけを見ると、drift correctionの処理待ち(desiredと食い違う
        // がeffectiveとは一致する読み)がdecide_useの一致の高速路を通ってしまい、BUG-234と同じ
        // 「awase自身の送信の処理待ちを外部変化と誤認」でdesiredを元に戻してしまう(round2 N2の
        // 失敗シナリオ)。
        let forced_held = pending
            && shm.tsf_open == shm.effective_open
            && (shm.tsf_open != effective || shm.tsf_open != desired);
        let decision = if shm.tsf_open != shm.effective_open {
            ShmUse::Split
        } else if forced_held {
            ShmUse::Held
        } else {
            decide_use(
                shm,
                update_tick_ms,
                now_ms,
                baseline_ms,
                disagree_baseline_ms,
                crate::tuning::KEY_EFFECT_SETTLE_MS,
                effective,
                desired,
            )
        };
        if decision == ShmUse::Split {
            self.demote_applied_for_mozc_shm_split(tick_ms);
        }
        let ShmUse::Use { open, disagrees } = decision else {
            return (decision, clear_own_send, unusable, dead_path);
        };
        let fence = self.shadow_model.observations.current_fence();
        self.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::MozcShm>::from_shm(shm, open, fence.hwnd, fence.epoch).into(),
            ),
            tick_ms,
        );
        if disagrees {
            if let Some(hwnd) = self.shadow_model.current_focus() {
                self.intent_store.remove(hwnd);
            }
            self.pass_through_observed(tick_ms, true, true);
            self.last_external_change_ms = now_ms;
            tracing::info!(
                "[mozc-shm] follow external change open={open} effective_was={effective} desired_was={desired}"
            );
        }
        (decision, clear_own_send, unusable, dead_path)
    }

    /// belief の根拠の解決（副作用なし）: `shadow_model` の解決と、`IntentStore` の上書き。`effective_open_at`（診断のログを出す）と
    /// `belief_is_decided_by_glyph`（診断のログを出さない）が共有する。`resolve_effective_open(` の呼び出しはここの 1 箇所だけ。
    fn resolve_effective(
        &self,
        now_ms: TickMs,
    ) -> (
        crate::state::ime_model::OpenResolution,
        crate::state::intent_store::IntentOverride,
    ) {
        let resolution = self.shadow_model.resolve_open_at(self.clock.now_instant());
        let decision = self.intent_store.resolve_effective_open(
            self.shadow_model.current_focus(),
            resolution.value,
            now_ms,
        );
        (resolution, decision)
    }

    /// 今の belief が、字形の読みで決まっているか（ADR-273 R2・R3・R6。Q5 の「指標由来の belief」の判定）。
    ///
    /// **hub の層の最終的な理由**で見る: `resolve_open_at` の `decided_by` が字形で、かつ `IntentStore` が上書きしていないとき
    /// だけ真（`decided_by` だけで見ると、`IntentStore` が上書きしている場面を字形由来と数える。R6）。
    /// 殻は、字形が決めた belief で字形の見本にラベルを付けない（自己学習のループを作らない。R2）のに使う。
    #[must_use]
    pub(crate) fn belief_is_decided_by_glyph(&self, now_ms: TickMs) -> bool {
        use crate::state::ime_model::BaseDecision;
        let (resolution, decision) = self.resolve_effective(now_ms);
        matches!(
            resolution.decided_by.base,
            BaseDecision::IndicatorGlyph { .. }
        ) && decision.value == resolution.value
    }

    /// 今の `effective_open()` の値が、どの経路で決まったかの分類名（ADR-280 D4。journal 用。副作用なし・belief は書かない）。
    ///
    /// `IntentStore` が上書きしているときは `intent-store`、そうでなければ `shadow_model` の `DecidedBy`（`force-guard`・
    /// `explicit-intent`・`derive-high`・`derive-medium`・`most-recent-trusted`・`desired-fallback` など）。
    #[must_use]
    pub(crate) fn effective_open_basis(&self) -> &'static str {
        let (resolution, decision) = self.resolve_effective(TickMs(self.clock.now_tick()));
        if decision.value == resolution.value {
            resolution.decided_by.label()
        } else {
            "intent-store"
        }
    }

    /// 今のフォーカスの同一性（epoch + hwnd）。殻が字形の取り込みを依頼した時点の値として持ち、報告のときに
    /// [`Self::report_indicator_glyph`] へ渡す（取り込みの間にフォーカスが動いたかを見る。ADR-273 D1 の M8）。
    #[must_use]
    pub(crate) const fn focus_fence(&self) -> crate::state::probe_admission::FocusFence {
        self.shadow_model.observations.current_fence()
    }

    /// 字形の読みをどう扱うかの計画（副作用なし）。報告（`report_indicator_glyph`）と、記録だけの試算
    /// （`preview_indicator_glyph`）が共有する。
    fn plan_indicator_glyph(
        &self,
        reading: crate::state::indicator_glyph::LabelReading,
        read_fence: crate::state::probe_admission::FocusFence,
        foreground_in_sync: bool,
        tick_ms: TickMs,
    ) -> GlyphPlan {
        use crate::state::indicator_glyph::{
            fence_glyph, FenceCtx, FenceMiss, GlyphMiss, LabelReading,
        };
        // R1: mozc-readable の共有メモリの観測がある窓（失効したものを含む）。主な除外は殻の `block_present`（共有メモリの
        // ブロックの有無）で、ここはブロックの有無の遷移の補助。
        if self
            .shadow_model
            .observations
            .observation(ObservationSource::MozcShm)
            .is_some()
        {
            return GlyphPlan::MozcWindow;
        }
        // 取り込みを依頼した（または 1 回目に取り込んだ）時点の同一性と今が同じか。同じプロセスの中の欄の移動（hwnd）も見る。
        let focus_gen_unchanged = read_fence == self.focus_fence();
        let since_last_mode_key_ms = self.shadow_model.since_last_mode_key_ms(tick_ms.0);
        match reading {
            LabelReading::Miss(GlyphMiss::TooFar | GlyphMiss::Ambiguous) => {
                // 字形が表に無い状態に変わった。`Hit` と同じ柵（窓の同一性・前面の一致・モード系の入力の直後）を通ったときだけ、
                // 前の読みを取り消す（モードキーの直後は切り替わる途中の画像が曖昧になりやすく、柵の前の正しい読みを消さない）。
                if !focus_gen_unchanged {
                    GlyphPlan::Fenced(FenceMiss::FocusMoved)
                } else if !foreground_in_sync {
                    GlyphPlan::Fenced(FenceMiss::ForegroundOutOfSync)
                } else if since_last_mode_key_ms
                    .is_some_and(|ms| ms < crate::tuning::GLYPH_KEY_FENCE_MS)
                {
                    GlyphPlan::Fenced(FenceMiss::TooSoonAfterModeKey)
                } else {
                    GlyphPlan::Retract
                }
            }
            // 環境の要因の Miss（画像の不具合・一様な画像・表が空）は、今の窓の正しい読みを消さない。
            LabelReading::Miss(_) => GlyphPlan::Ignored,
            LabelReading::Hit(hit) => {
                let ctx = FenceCtx {
                    since_last_mode_key_ms,
                    focus_gen_unchanged,
                    foreground_in_sync,
                };
                match fence_glyph(hit, ctx) {
                    Ok(fenced) => GlyphPlan::Report(
                        Observed::<evidence::TaskbarGlyph>::from_glyph(
                            fenced,
                            read_fence.hwnd,
                            read_fence.epoch,
                        )
                        .into(),
                    ),
                    Err(miss) => GlyphPlan::Fenced(miss),
                }
            }
        }
    }

    /// ADR-273 D1・D4: タスクバーのインジケーターの**字形の読み**を belief に使う（`runtime/indicator_glyph_shadow.rs` から、
    /// 取り込み 1 回につき 1 回）。IME へは何も書かず、`desired_open`・`IntentStore` も書かない。
    ///
    /// `read_fence` は殻が**取り込みを処理した時点**の [`Self::focus_fence`]（1 回目は `first_read_fence` で追跡が追いついたとき
    /// だけ、2 回目は 1 回目の時点のもの）。今と違えば（プロセスの変化だけでなく、同じプロセスの中の別の欄への移動も）別の窓の字形
    /// なので捨てる。`Hit` は D4 の柵を `fence_glyph` で通したものだけ `ObserverReported(TaskbarGlyph, Medium)` にする。
    /// `Miss` は `TooFar`/`Ambiguous` のときだけ、同じ柵を通れば枠を消す（`IndicatorGlyphMissed`）。適格性（窓の種類・設定の段階）は
    /// 殻で済ませる。
    pub(crate) fn report_indicator_glyph(
        &mut self,
        reading: crate::state::indicator_glyph::LabelReading,
        read_fence: crate::state::probe_admission::FocusFence,
        foreground_in_sync: bool,
        tick_ms: TickMs,
    ) -> GlyphReport {
        match self.plan_indicator_glyph(reading, read_fence, foreground_in_sync, tick_ms) {
            GlyphPlan::MozcWindow => GlyphReport::MozcWindow,
            GlyphPlan::Ignored => GlyphReport::Ignored,
            GlyphPlan::Fenced(miss) => GlyphReport::Fenced(miss),
            GlyphPlan::Retract => {
                self.dispatch_event(ImeEvent::IndicatorGlyphMissed, tick_ms);
                GlyphReport::Retracted
            }
            GlyphPlan::Report(observation) => {
                self.dispatch_event(ImeEvent::ObserverReported(observation), tick_ms);
                GlyphReport::Reported
            }
        }
    }

    /// D2 の (a)〜(e) の試算（副作用なし）: この字形を今報告したら、belief を字形が決めるか（決めるなら今の belief と違うか）。
    /// モデルの試算（`reduce` を通す。予測の照合を含む）に、hub の層の `IntentStore` の上書きを掛ける: 意図が残っている間は
    /// 本物の belief は意図の値のままなので、決めない（R6 と同じ）。
    fn would_glyph_decide(
        &self,
        observation: evidence::AnyObservation,
        tick_ms: TickMs,
    ) -> Option<bool> {
        let sim =
            self.shadow_model
                .would_glyph_decide(observation, self.clock.now_instant(), tick_ms.0);
        if !sim.decided_by_glyph {
            return None;
        }
        let (_, decision) = self.resolve_effective(tick_ms);
        if decision.intent.is_some() {
            return None;
        }
        Some(sim.after != sim.before)
    }

    /// `report_indicator_glyph` が**どうなるか**を、何も記録せずに返す（設定が `observe` のときの journal 用。段階 2 の前提の件数を数える。
    /// belief には入れない）。柵を通る読み（`Reported`）のときは、それを今記録したら belief を字形が決めるか（`Some(flip)`）も返す。
    #[must_use]
    pub(crate) fn preview_indicator_glyph(
        &self,
        reading: crate::state::indicator_glyph::LabelReading,
        read_fence: crate::state::probe_admission::FocusFence,
        foreground_in_sync: bool,
        tick_ms: TickMs,
    ) -> GlyphPreview {
        let (report, decides) =
            match self.plan_indicator_glyph(reading, read_fence, foreground_in_sync, tick_ms) {
                GlyphPlan::MozcWindow => (GlyphReport::MozcWindow, None),
                GlyphPlan::Ignored => (GlyphReport::Ignored, None),
                GlyphPlan::Fenced(miss) => (GlyphReport::Fenced(miss), None),
                GlyphPlan::Retract => (GlyphReport::Retracted, None),
                GlyphPlan::Report(observation) => (
                    GlyphReport::Reported,
                    self.would_glyph_decide(observation, tick_ms),
                ),
            };
        GlyphPreview { report, decides }
    }
}

/// [`ImeStateHub::preview_indicator_glyph`] の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlyphPreview {
    pub report: GlyphReport,
    /// `Reported` のとき: 今記録したら字形が belief を決めるか。決めるなら `Some(flip)`（今の belief と違うか）
    pub decides: Option<bool>,
}

/// 字形の読みの扱いの計画（副作用なし）。
enum GlyphPlan {
    Report(evidence::AnyObservation),
    Retract,
    Fenced(crate::state::indicator_glyph::FenceMiss),
    Ignored,
    MozcWindow,
}

/// [`ImeStateHub::report_indicator_glyph`] の結果（journal・件数の記録用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlyphReport {
    /// 柵を通り、`ObserverReported` として記録した
    Reported,
    /// 柵を通らなかった（何も記録していない）
    Fenced(crate::state::indicator_glyph::FenceMiss),
    /// 字形が表に無い状態に変わったので、前の読みを取り消した
    Retracted,
    /// 環境の要因の `Miss`（画像の不具合・一様な画像・表が空）なので、何もしなかった
    Ignored,
    /// mozc-readable の共有メモリがある窓なので、何もしなかった（R1）
    MozcWindow,
}

impl GlyphReport {
    /// 柵を通って報告される（される）読みか。
    pub(crate) const fn is_reported(self) -> bool {
        matches!(self, Self::Reported)
    }

    /// journal 用の短い名前。
    pub(crate) const fn label(self) -> &'static str {
        use crate::state::indicator_glyph::FenceMiss;
        match self {
            Self::Reported => "reported",
            Self::Retracted => "miss-changed",
            Self::Ignored => "ignored",
            Self::MozcWindow => "mozc-window",
            Self::Fenced(FenceMiss::TooSoonAfterModeKey) => "fenced:too-soon",
            Self::Fenced(FenceMiss::FocusMoved) => "fenced:focus-moved",
            Self::Fenced(FenceMiss::ForegroundOutOfSync) => "fenced:out-of-sync",
        }
    }
}

#[cfg(test)]
impl ImeStateHub {
    pub(crate) fn set_desired_open_for_test(&mut self, value: bool) {
        self.shadow_model.set_desired_open_for_test(value);
    }

    pub(crate) fn clear_last_intent_for_test(&mut self) {
        self.shadow_model.last_intent = None;
    }
}

// ────────────────────────────────────────────────────────────────────────────
// FocusStore
// ────────────────────────────────────────────────────────────────────────────

/// フォーカスメタデータを集約する sub-struct。
///
/// `PlatformState` の Facade から内部委譲される。親を参照しない。
#[derive(Debug)]
pub(crate) struct FocusStore {
    pub app_kind: AppKind,
    pub focus_kind: FocusKind,
    /// 最後にフォアグラウンドプロセスが変わった時刻（ms, GetTickCount 系）。
    /// IME 診断ログで「フォーカス変更からの経過時間」を表示するために使う。
    pub last_focus_change_ms: u64,
    /// journal 専用: 最後に FocusTransition を記録した時刻（ms, GetTickCount 系）。
    ///
    /// プロセス変更以外の window / app_kind / focus_kind 変化も含む。既存の
    /// `last_focus_change_ms` はキャッシュ保存判定の意味を持つため流用しない。
    pub last_focus_transition_ms: u64,
    pub focus_debounce_ms: u32,
    pub ime_poll_interval_ms: u32,
    /// フォーカスプロセス変更のエポック番号。
    ///
    /// `on_focus_process_changed` のたびに `wrapping_add(1)` でインクリメントされる。
    /// probe の spawn 時にキャプチャし、完了時に照合することで「spawn 後にフォーカスが
    /// 変わったか」を時間ベースの競合なしに正確に判定できる（→ probe_admission モジュール）。
    pub focus_epoch: u64,
    /// 現在フォーカス中のプロセスが `config.app_overrides.disable_apps`
    /// にマッチし、awase が丸ごと無効化されているか（BUG-78 対策）。
    /// `runtime/focus_tracking.rs` がフォーカス変更のたびに更新する。
    pub app_disabled: bool,
}

impl FocusStore {
    pub(crate) fn new() -> Self {
        Self {
            app_kind: AppKind::Win32,
            focus_kind: FocusKind::Undetermined,
            last_focus_change_ms: 0,
            last_focus_transition_ms: 0,
            focus_debounce_ms: 50,
            ime_poll_interval_ms: 500,
            focus_epoch: 0,
            app_disabled: false,
        }
    }
}

impl Default for FocusStore {
    fn default() -> Self {
        Self::new()
    }
}

// ────────────────────────────────────────────────────────────────────────────
// GateStore
// ────────────────────────────────────────────────────────────────────────────

/// フックゲート・バイパス関連状態を集約する sub-struct。
///
/// `PlatformState` の Facade から内部委譲される。親を参照しない。
#[derive(Debug)]
pub(crate) struct GateStore {
    pub last_hook_activity_ms: u64,
    /// `[imm-vs-shm]` ログ（BUG-219 の観測、観測専用）を最後に出した時刻（ms）。1 秒に 1 行までに絞る。判定には使わない。
    pub last_imm_vs_shm_log_ms: u64,
    /// Ctrl+key bypass 直後 latch。
    ///
    /// Ctrl+非修飾キーが PassThrough として素通りした後、次の非修飾 non-Ctrl キー 1 つを
    /// 同じ前景スコープ内でだけ NICOLA エンジンをスキップして直接 passthrough させる。
    /// tmux prefix (Ctrl+J) → コマンドキー (n/p) のように、
    /// prefix 直後のコマンドキーが NICOLA に横取りされる問題を防ぐ。
    pub post_bypass: ScopedOneShot<crate::state::foreground_scope::ForegroundScope, PostBypassArm>,
    /// IME 同期キー直後のキー保留バッファ（旧 `ime_gate`）。
    pub sync_key_gate: SyncKeyGate,
    /// 左右Shift単独タップによる「IME-ON 半角英数」持続トグルの全状態
    /// （旧 `left_shift_tap_candidate`/`right_shift_tap_candidate`/
    /// `shift_conv_guard_pending`/`half_width_alnum_toggle_active` の4
    /// フィールドと、旧 `Runtime::half_width_alnum_toggle_policy` を統合）。
    ///
    /// `HalfWidthAlnumState` のフィールドは private。読み書きは
    /// `state/half_width_alnum.rs` のメソッド経由に限定する
    /// （`tests/architecture_guard.rs` が生フィールド名の本番出現数を
    /// 0 に固定する）。
    pub half_width_alnum: crate::state::half_width_alnum::HalfWidthAlnumState,
    /// `kp_stage_idle_conv_check` の conv 読み取り（offload 済み、`SendMessageTimeoutW`
    /// ベース）が in-flight かどうか。spawn 時の `hook::current_tick_ms()` を持つ
    /// （BUG-34 横展開レビュー指摘: 単なる bool だと、完了時に `with_app` が
    /// 再入で `None` を返した場合にフラグが永久に立ちっぱなしになり、以後
    /// idle-conv-check がプロセスの寿命いっぱい発火しなくなる。単なる bool 化
    /// 解除だけでなく、経過時間で自動的に「放棄された」とみなして再武装できる
    /// ようにするため `Option<u64>`（spawn 時刻）にする）。
    ///
    /// GJI が本当にハングしている間に断続的なタイピングが続くと、idle ゲートを
    /// 通過するたびに新しい offload 呼び出しが積み上がりワーカースレッドが増え続ける。
    /// 1 件 in-flight の間は新規 spawn をスキップし、完了時（epoch 棄却時も含む）に
    /// `with_app` 内で必ず `None` へ戻す。それに加えて、spawn からの経過時間が
    /// `crate::tuning::IME_APPLY_PENDING_TIMEOUT_MS`（BUG-34 のハング境界 + マージン。旧 `IDLE_CONV_CHECK_IN_FLIGHT_STALE_MS` と同じ根拠・同じ値だったので 1 つに統合、ECRS DD4-03）を超えていれば in-flight とはみなさず
    /// 新規 spawn を許可する（完了取りこぼし時の自己回復）。
    pub idle_conv_check_in_flight_since_ms: Option<u64>,
    /// BUG-173追補: `shadow_action` を持つ IME 系キーの最初の KeyDown の配送結果（scan_code, Suppress したか）。
    /// KeyUp を Down に揃えるためのラッチ（`key_effect_runtime::keyup_follows_keydown`）。
    pub shadow_key_down_disposition: Vec<(awase::types::ScanCode, bool)>,
    /// ADR-294 決定6(U4(a)): 回復キーを続けて押したかの追跡。
    pub recovery_repeat: crate::state::recovery_key::RecoveryRepeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PostBypassArm {
    /// ログ・診断専用。判定には使わない。
    pub armed_focus_epoch: u64,
}

impl GateStore {
    pub(crate) fn new() -> Self {
        Self {
            last_hook_activity_ms: 0,
            last_imm_vs_shm_log_ms: 0,
            post_bypass: ScopedOneShot::new(),
            sync_key_gate: SyncKeyGate::new(),
            half_width_alnum: crate::state::half_width_alnum::HalfWidthAlnumState::default(),
            idle_conv_check_in_flight_since_ms: None,
            shadow_key_down_disposition: Vec::new(),
            recovery_repeat: crate::state::recovery_key::RecoveryRepeat::default(),
        }
    }
}

impl Default for GateStore {
    fn default() -> Self {
        Self::new()
    }
}

// ────────────────────────────────────────────────────────────────────────────
// KeymapStore
// ────────────────────────────────────────────────────────────────────────────

/// アクティブなキーマップルールを保持する sub-struct。
///
/// `PlatformState` の Facade から内部委譲される。親を参照しない。
#[derive(Debug, Default)]
pub(crate) struct KeymapStore {
    /// 現在のフォーカスアプリに適用されるキーマップルール
    pub active_keymaps: crate::keymap::KeymapTable,
    /// `[[keymap]]` の KeyUp 回収・自動リピート抑制用 latch（ADR-114 決定4）
    pub keymap_latch: crate::state::keymap_latch::KeymapLatch,
}

// ────────────────────────────────────────────────────────────────────────────
// PlatformState
// ────────────────────────────────────────────────────────────────────────────

/// Platform 層の全状態を集約する Facade 構造体。
///
/// 各ドメインの状態は sub-struct（`FocusStore` / `GateStore` / `KeymapStore`）に委譲する。
/// `ImeStateHub` は IME 観測・判断を担う凝集ユニットとして引き続き `ime` フィールドで保持する。
///
/// シングルスレッド（メインスレッド＋フックコールバック）からのみアクセスされる。
/// `APP: SingleThreadCell<Runtime>` 経由で保持される。
#[derive(Debug)]
pub struct PlatformState {
    /// IME 観測・判断・belief 書き戻しを担う凝集ユニット（ImeStore 相当）。
    pub(crate) ime: ImeStateHub,
    /// フォーカスメタデータ（AppKind / FocusKind / タイムスタンプ / デバウンス設定）。
    pub(crate) focus: FocusStore,
    /// フックゲート・バイパス関連状態（アクティビティタイムスタンプ / post-bypass / sync_key_gate）。
    pub(crate) gate: GateStore,
    /// キーマップルール（フォーカスアプリ別アクティブルール）。
    pub(crate) keymap: KeymapStore,
}

/// `[effective-open-flip]` の行に添える診断(ADR-282 B0)。値の判断には使わない。
///
/// BUG-223 の区間 2・3・5 は、行が途中で切れていて `IntentStore` の上書きか `desired_open` への後退かを後から
/// 区別できなかった(ADR-282 §1.1)。flip の時点で効いている `IntentStore` の行(記録時刻・対象・経過)、
/// `desired_open`、直前の明示操作(`last_intent`)・打鍵時予測(`key_effect`)の種類と経過を残す。
/// 状態だけで、キーの内容(VK・文字)は含まない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlipDiag {
    focus: Option<HwndId>,
    intent_store: Option<FlipIntentStoreRow>,
    desired_open: bool,
    last_intent: Option<(bool, UserIntentSource, u64)>,
    key_effect_open: Option<(bool, u64)>,
    since_last_mode_key_ms: Option<u64>,
}

/// flip の時点で対象の窓に効いている `IntentStore` の行(上書きしたかどうかは `intent_store_override` が示す)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlipIntentStoreRow {
    target: HwndId,
    open: bool,
    source: UserIntentSource,
    recorded_at_ms: u64,
    age_ms: u64,
}

impl FlipDiag {
    fn capture(
        model: &ImeModel,
        intent: Option<crate::state::intent_store::RecordedTargetIntent>,
        now_ms: TickMs,
    ) -> Self {
        let now = now_ms.0;
        Self {
            focus: model.current_focus(),
            intent_store: intent.map(|i| FlipIntentStoreRow {
                target: i.target,
                open: i.open,
                source: i.source,
                recorded_at_ms: i.recorded_at_ms.0,
                age_ms: now.saturating_sub(i.recorded_at_ms.0),
            }),
            desired_open: model.desired_open(),
            last_intent: model
                .last_intent
                .as_ref()
                .map(|i| (i.target, i.source, now.saturating_sub(i.at_ms))),
            key_effect_open: model
                .key_effect()
                .and_then(|k| k.open.map(|open| (open, now.saturating_sub(k.at_ms)))),
            since_last_mode_key_ms: model.since_last_mode_key_ms(now),
        }
    }
}

impl std::fmt::Display for FlipDiag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "focus={:?} ", self.focus)?;
        match self.intent_store {
            Some(r) => write!(
                f,
                "intent_store_row=(target={:?} open={} source={:?} recorded_at={} age={}ms) ",
                r.target, r.open, r.source, r.recorded_at_ms, r.age_ms
            )?,
            None => write!(f, "intent_store_row=none ")?,
        }
        write!(f, "desired_open={} ", self.desired_open)?;
        match self.last_intent {
            Some((open, source, age)) => {
                write!(
                    f,
                    "last_intent=(open={open} source={source:?} age={age}ms) "
                )?;
            }
            None => write!(f, "last_intent=none ")?,
        }
        match self.key_effect_open {
            Some((open, age)) => write!(f, "key_effect_open=(open={open} age={age}ms) ")?,
            None => write!(f, "key_effect_open=none ")?,
        }
        match self.since_last_mode_key_ms {
            Some(ms) => write!(f, "since_last_mode_key={ms}ms"),
            None => write!(f, "since_last_mode_key=none"),
        }
    }
}

impl PlatformState {
    /// ADR-294（回復キー）の内側の回復のうち、`PlatformState` が持つ部分（belief・半角英数のトグル・戻り待ち・言語検出の由来）。
    /// IME へは何も送らない。保持（focus_switch_hold 等）・raw-tsf-literal の連続カウント・`user_enabled` は殻
    /// （`runtime/recovery_key.rs`）が解く。
    ///
    /// `belief`: awase が持つ回復キーは `Some(RecoveryBeliefWrite)`（[`ImeStateHub::apply_recovery_belief`]）。物理のひらがなキーは
    /// `None`: belief は打鍵の予測（`KeyEffectPredicted`、Z は `scope_event_of_prediction`）だけで入れ、開の明示意図を書かない
    /// （書くと `UserImeSetIntent` が予測〈`key_effect`〉を消して BUG-233 の保持と予測の柵が外れ、`last_intent` が drift
    /// correction の授権になって awase が開を書く。PR #965 レビュー 1・2）。
    pub(crate) fn apply_recovery_inner(
        &mut self,
        tick_ms: TickMs,
        belief: Option<crate::state::recovery_key::RecoveryBeliefWrite>,
    ) -> crate::state::half_width_alnum::RecoveryClear {
        let cleared = self.gate.half_width_alnum.clear_for_recovery();
        if let Some(write) = belief {
            self.ime.apply_recovery_belief(tick_ms, write);
        }
        cleared
    }
}

#[cfg(test)]
impl PlatformState {
    /// 時計を注入して初期化するテスト用の構築口（`new()` は実時計 `hook::current_tick_ms` を読む）。
    pub(crate) fn for_test(clock: super::hub_clock::HubClock) -> Self {
        Self {
            ime: ImeStateHub::with_clock(clock, quanta::Clock::new()),
            focus: FocusStore::new(),
            gate: GateStore::new(),
            keymap: KeymapStore::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// drift の追跡をバックデートする量(ms)。旧 `DRIFT_CORRECTION_THRESHOLD_MS + 50`。閾値は撤去済みで(ECRS DD4-01)、
    /// 「十分続いた」と言える任意の長さ(`DRIFT_CORRECTION_OBS_MAX_AGE_MS` 未満)であればよい。
    const DRIFT_BACKDATE_MS: u64 = 450;

    /// 仮想時計の基準 tick。実機（`GetTickCount64` = 起動からの経過）は通常 `IntentStore` の
    /// どの TTL よりも十分大きいので、最大の TTL の 2 倍を取って同じ位置関係にする
    /// （導出元は `tuning` の定数で、数値の直書きはしない）。
    const BASE_TICK: u64 = {
        let (on, off) = (
            crate::tuning::EXPLICIT_ON_INTENT_TTL_MS,
            crate::tuning::EXPLICIT_OFF_INTENT_TTL_MS,
        );
        (if on > off { on } else { off }) * 2
    };

    /// テスト共通の `PlatformState`: 仮想時計（進めない限り `BASE_TICK` で止まる）。
    fn ps_for_test() -> PlatformState {
        PlatformState::for_test(crate::state::hub_clock::HubClock::manual(
            BASE_TICK,
            std::time::Instant::now(),
        ))
    }

    /// shadow_model を直接設定するヘルパ:
    /// `set_intent=Some(source)` なら UserImeSetIntent を dispatch し last_intent を設定する。
    /// `set_intent=None` なら desired_open のみ直接書き換え、last_intent は空のままにする
    /// (focus 変更後の carry-over シナリオを模擬)。
    fn ps_with_shadow(
        desired_open: bool,
        set_intent: Option<UserIntentSource>,
        is_japanese: bool,
    ) -> PlatformState {
        let mut ps = ps_for_test();
        ps.ime.belief.set_japanese_ime(is_japanese);
        if let Some(source) = set_intent {
            ps.ime.dispatch_event(
                ImeEvent::UserImeSetIntent {
                    target: desired_open,
                    source,
                },
                TickMs(0),
            );
        } else {
            ps.ime.set_desired_open_for_test(desired_open);
            ps.ime.clear_last_intent_for_test();
        }
        ps
    }

    /// `HubClock` が `Instant` の供給元になっている: 手動時計を進めた量だけ、`dispatch_event` が
    /// 付ける `EventTime::monotonic` が進む（壁時計を読んでいれば実測の数 µs しか進まない）。
    ///
    /// `monotonic` は journal に載らないので、reduce の結果に現れる Event で見る:
    /// `FocusChanged` の reducer は `input_barrier` の `started_at` に `envelope.time.monotonic` を入れる。
    #[test]
    fn manual_hub_clock_drives_event_monotonic() {
        let mut ps = ps_for_test();
        ps.ime.clock = crate::state::hub_clock::HubClock::manual(10_000, std::time::Instant::now());
        let started_at = |ps: &PlatformState| match ps.ime.model().input_barrier {
            Some(InputBarrier::FocusTransition { started_at, .. }) => started_at,
            ref other => panic!("FocusTransition の barrier が立っていない: {other:?}"),
        };
        let tick = ps.ime.clock.now_tick();
        dispatch_focus_changed(&mut ps, HwndId(1), 1, tick);
        let older = started_at(&ps);
        ps.ime.clock.advance_ms(500);
        let tick = ps.ime.clock.now_tick();
        dispatch_focus_changed(&mut ps, HwndId(2), 2, tick);
        let newer = started_at(&ps);
        assert_eq!(newer - older, std::time::Duration::from_millis(500));
    }

    // reset_stale_ime_on_for_imm_broken も同様に desired_open を書き換えない。
    #[test]
    fn imm_broken_reset_does_not_touch_desired_open() {
        let mut ps = ps_with_shadow(false, None, true);
        ps.ime
            .reset_stale_ime_on_for_imm_broken(ImePolicyProfile::Imm32Unavailable, TickMs(0));
        assert!(
            !ps.ime.model().desired_open(),
            "desired_open はユーザーの真の意図のまま変更されない"
        );
        assert!(
            ps.ime.effective_open(),
            "実効値は Low confidence observation 経由で true になる"
        );
    }

    #[test]
    fn new_thread_assumption_makes_effective_open_false_without_changing_desired() {
        let mut ps = ps_with_shadow(true, None, true);

        ps.ime
            .assume_closed_for_new_thread(ImePolicyProfile::Imm32Unavailable, TickMs(100));

        assert!(!ps.ime.effective_open_at(TickMs(100)));
        assert!(
            ps.ime.model().desired_open(),
            "HeuristicDefault OFF は desired_open を書き換えない"
        );
        assert_eq!(
            ps.ime.explicit_intent(),
            None,
            "HeuristicDefault OFF は last_intent を作らない"
        );
    }

    #[test]
    fn new_thread_assumption_yields_to_last_intent() {
        let mut ps = ps_with_shadow(true, Some(UserIntentSource::Command), true);

        ps.ime
            .assume_closed_for_new_thread(ImePolicyProfile::Imm32Unavailable, TickMs(100));

        assert!(ps.ime.effective_open_at(TickMs(100)));
        assert_eq!(ps.ime.explicit_intent(), Some(true));
    }

    #[test]
    fn new_thread_assumption_yields_to_intent_store() {
        let mut ps = ps_for_test();
        ps.ime.belief.set_japanese_ime(true);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        // last_intent と観測を消し、IntentStore だけを優先根拠として残す。
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        assert_eq!(ps.ime.explicit_intent(), None);

        ps.ime
            .assume_closed_for_new_thread(ImePolicyProfile::Imm32Unavailable, TickMs(300));

        assert!(ps.ime.effective_open_at(TickMs(300)));
    }

    #[test]
    fn new_thread_assumption_does_nothing_for_non_japanese_ime() {
        let mut ps = ps_with_shadow(true, None, false);

        ps.ime
            .assume_closed_for_new_thread(ImePolicyProfile::Imm32Unavailable, TickMs(100));

        assert!(ps.ime.effective_open_at(TickMs(100)));
        assert!(ps.ime.model().desired_open());
        assert_eq!(ps.ime.explicit_intent(), None);
        assert!(
            ps.ime
                .shadow_model
                .observations
                .per_source
                .heuristic_default
                .is_none(),
            "日本語 IME でなければ HeuristicDefault を記録しない"
        );
    }

    // ── handle_engine_set_open: settle 中の明示操作は落とさない（ADR-213 P2d-2）──
    //
    // 2026-07-05 に「Alt+Tab 中間窓で Engine の自動遷移が未確定 belief から書く」対策として
    // 入れた focus_transition_was_pending フィルタは、自動遷移（ActivationSync）の撤去（P2c）後は
    // settle 中の明示操作（Ctrl+変換等）を黙って捨てるだけになり、実測（Chrome×GJI・MS-IME が
    // settle 約20ms後の書き込みを受け付ける）で撤去した。settle 中でも belief を書いて適用する。
    #[test]
    fn handle_engine_set_open_applies_even_while_focus_transition_settling() {
        let mut ps = ps_with_shadow(false, Some(UserIntentSource::SyncKey), true);
        // 将来に開始する barrier: settle_until が必ず now より先になり、settling が確実に true。
        let started_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        ps.ime
            .try_set_focus_transition_barrier(HwndId::NULL, started_at);
        assert!(
            ps.ime
                .is_focus_transition_settling(std::time::Instant::now()),
            "前提: settle 中"
        );
        let applied =
            ps.ime
                .handle_engine_set_open(true, false, ApplyGeneration::new(1).unwrap(), TickMs(0));
        assert!(applied, "settle 中の明示操作 SetOpen も適用される");
        assert!(
            ps.ime.model().desired_open(),
            "settle 中でも desired_open を書く（belief と実書き込みの非対称を作らない）"
        );
    }

    // settle 外でも通常通り適用される。
    #[test]
    fn handle_engine_set_open_applies_when_focus_transition_not_pending() {
        let mut ps = ps_with_shadow(false, Some(UserIntentSource::SyncKey), true);
        let applied =
            ps.ime
                .handle_engine_set_open(true, false, ApplyGeneration::new(1).unwrap(), TickMs(0));
        assert!(applied);
        assert!(ps.ime.model().desired_open());
    }

    // ── BUG-34 横展開 D-prep: record_ime_apply_result の UnsafeToToggle 処理 ────
    //
    // 以前は呼び出し元 (`runtime/mod.rs::on_ime_apply_complete`) が
    // `UnsafeToToggle` をここへ到達する前に早期 return しており、generation 付き
    // で立てた pending が一度も解放されず、以後の別 generation の完了が全て
    // stale 判定され続ける固着になっていた（round-2 premortem で発見）。

    /// `UnsafeToToggle` は pending を解放するが、`applied` はミラーリングしない
    /// (実際には何も送っていないため、どちらの状態か分からない)。
    #[test]
    fn unsafe_to_toggle_releases_pending_without_mirroring_applied() {
        let mut ps = ps_for_test();
        ps.ime.dispatch_event(
            ImeEvent::ImeApplyRequested {
                target: true,
                generation: ApplyGeneration::new(5).unwrap(),
                ctrl_held: false,
            },
            TickMs(0),
        );
        assert_eq!(
            ps.ime.model().pending_generation(),
            Some(ApplyGeneration::new(5).unwrap())
        );

        let accepted = ps.ime.record_ime_apply_result_in_scope(
            true,
            awase::platform::ImeOpenOutcome::UnsafeToToggle,
            Some(ApplyGeneration::new(5).unwrap()),
            100,
            test_foreground_scope(),
        );

        assert_eq!(
            accepted,
            ImeApplyAcceptance::NotSent,
            "UnsafeToToggle は composition 更新(on_ime_applied)を誘発しない"
        );
        assert!(
            ps.ime.model().pending_generation().is_none(),
            "UnsafeToToggle でも pending は解放される — 解放しないと以後の別 \
             generation の完了が全て stale 判定され続ける固着になる"
        );
        assert!(
            ps.ime.model().applied.applied_open().is_none(),
            "何を実際に適用したか不明なため applied はミラーリングしない"
        );
    }

    #[test]
    fn not_owned_releases_pending_without_mirroring_applied() {
        let mut ps = ps_for_test();
        ps.ime.dispatch_event(
            ImeEvent::ImeApplyRequested {
                target: true,
                generation: ApplyGeneration::new(5).unwrap(),
                ctrl_held: false,
            },
            TickMs(0),
        );

        let accepted = ps.ime.record_ime_apply_result_in_scope(
            true,
            awase::platform::ImeOpenOutcome::NotOwned,
            Some(ApplyGeneration::new(5).unwrap()),
            100,
            test_foreground_scope(),
        );

        assert_eq!(accepted, ImeApplyAcceptance::NotSent);
        assert!(ps.ime.model().pending_generation().is_none());
        assert!(
            ps.ime.model().applied.applied_open().is_none(),
            "InputRelay では送っていないため applied はミラーリングしない"
        );
    }

    /// generation が一致しない UnsafeToToggle 完了は、他の outcome と同様
    /// stale として無視され pending に触れない。
    #[test]
    fn unsafe_to_toggle_with_stale_generation_does_not_touch_pending() {
        let mut ps = ps_for_test();
        ps.ime.dispatch_event(
            ImeEvent::ImeApplyRequested {
                target: true,
                generation: ApplyGeneration::new(5).unwrap(),
                ctrl_held: false,
            },
            TickMs(0),
        );

        let accepted = ps.ime.record_ime_apply_result_in_scope(
            true,
            awase::platform::ImeOpenOutcome::UnsafeToToggle,
            Some(ApplyGeneration::new(4).unwrap()),
            100,
            test_foreground_scope(),
        );

        assert_eq!(accepted, ImeApplyAcceptance::NotSent);
        assert_eq!(
            ps.ime.model().pending_generation(),
            Some(ApplyGeneration::new(5).unwrap()),
            "generation 不一致の UnsafeToToggle は stale として無視され、現在の \
             pending を消費しない"
        );
    }

    // 既存の CtrlImeChord フィルタが、settle フィルタの有無によらず
    // 引き続き機能することを確認する回帰テスト。
    #[test]
    fn handle_engine_set_open_ctrl_chord_filter_still_works() {
        let mut ps = ps_with_shadow(true, Some(UserIntentSource::SyncKey), true);
        // 1 回目: IME OFF 要求 + Ctrl 押下中 → chord transaction 開始。
        let first =
            ps.ime
                .handle_engine_set_open(false, true, ApplyGeneration::new(1).unwrap(), TickMs(0));
        assert!(first, "chord を開始する最初の要求は適用される");
        assert!(ps.ime.is_ctrl_ime_chord_active());
        // 2 回目: chord transaction 中の二次 IME OFF 要求 → フィルタされる。
        let second =
            ps.ime
                .handle_engine_set_open(false, true, ApplyGeneration::new(2).unwrap(), TickMs(0));
        assert!(
            !second,
            "chord transaction 中の二次 IME OFF 要求はフィルタされる"
        );
    }

    // ── persistent_explicit_off_ms: Command ソースも SyncKey/PhysicalImeKey と
    //    同じく永続タイムスタンプを更新すること（2026-08-04 実機ログ調査）。
    //
    // Ctrl+無変換（デフォルトキーバインド）による明示 IME OFF は
    // `SpecialKeyMatch::ImeOff` → `handle_engine_set_open` → `write_set_open_request`
    // → `UserIntentSource::Command` を経由するが、`dispatch_event` の永続タイムスタンプ
    // 更新が SyncKey/PhysicalImeKey のみを対象にしていたため Command が漏れていた。
    // その結果、明示 OFF の数秒後に UWP 系中間ウィンドウ（Imm32Unavailable、
    // 例: ForegroundStaging）へフォーカスが渡ると `focus_tracking.rs` の
    // `EXPLICIT_OFF_CACHE_SUPPRESS_MS`（10秒）抑制ガードが効かず（`persistent_explicit_off_ms()`
    // が常に 0 のため `last_off_ms > 0` が false）、`reset_stale_ime_on_for_imm_broken`
    // が「明示的意図なし」と誤判定して belief を Low confidence で ON に戻し、
    // Engine が「IME OFF のはずなのに勝手に ON へ戻る」症状を起こしていた
    // （BUG-48 の「未解明: 最初に ctx.ime_on が観測駆動で true に振れる具体的トリガー」
    // に対応する原因の一つ）。BUG-48 修正（PR #44）により Command ソースは
    // `handle_engine_set_open`（`SetOpenOrigin::ExplicitUserAction`）経由でのみ
    // 発行されるようになり、エンジン内部の対称 echo と分離済みなので、
    // SyncKey/PhysicalImeKey と同列に永続タイムスタンプへ含めてよい。
    #[test]
    fn command_source_updates_persistent_explicit_off_ms() {
        let mut ps = ps_for_test();
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: false,
                source: UserIntentSource::Command,
            },
            TickMs(12_345),
        );
        assert_eq!(
            ps.ime.persistent_explicit_off_ms(),
            12_345,
            "Command ソースの明示 OFF も永続タイムスタンプを更新すること"
        );

        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: true,
                source: UserIntentSource::Command,
            },
            TickMs(20_000),
        );
        assert_eq!(
            ps.ime.persistent_explicit_off_ms(),
            0,
            "Command ソースの明示 ON はタイムスタンプをリセットすること"
        );
    }

    // BUG-218: 明示 OFF を押した瞬間の前面プロセスを覚え、明示 ON でリセットすること。
    // TsfNative 窓へ入るときのキャッシュの ON 復元（`focus::tsf_cache_restore`）が、フォーカス検出の遅れの間に
    // 入場先の窓の中で押された OFF を古い ON で上書きしないための弁別子。
    #[test]
    fn explicit_off_records_the_foreground_pid_at_that_moment_and_on_resets_it() {
        use crate::focus::tsf_cache_restore::ExplicitOff;
        let mut ime = ImeStateHub::with_clock(
            crate::state::hub_clock::HubClock::manual(10_000, std::time::Instant::now()),
            quanta::Clock::new(),
        )
        .with_foreground_scope_source(|| crate::state::foreground_scope::ForegroundScope {
            pid: 4321,
            hwnd: 7,
        });
        assert_eq!(ime.persistent_explicit_off(), ExplicitOff::NONE);
        ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: false,
                source: UserIntentSource::Command,
            },
            TickMs(12_345),
        );
        assert_eq!(
            ime.persistent_explicit_off(),
            ExplicitOff {
                at_ms: 12_345,
                pid: 4321
            }
        );
        ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: true,
                source: UserIntentSource::Command,
            },
            TickMs(20_000),
        );
        assert_eq!(ime.persistent_explicit_off(), ExplicitOff::NONE);
    }

    // Ctrl+無変換 のデフォルトキーバインドが実際にたどる呼び出し経路
    // （`handle_engine_set_open` → `write_set_open_request` → `Command`）を
    // 直接エンドツーエンドで確認する回帰テスト。
    #[test]
    fn handle_engine_set_open_updates_persistent_explicit_off_ms() {
        let mut ps = ps_with_shadow(true, Some(UserIntentSource::SyncKey), true);
        let applied = ps.ime.handle_engine_set_open(
            false,
            false,
            ApplyGeneration::new(1).unwrap(),
            TickMs(9_999),
        );
        assert!(applied);
        assert_eq!(
            ps.ime.persistent_explicit_off_ms(),
            9_999,
            "デフォルトキーバインド経由の明示 IME OFF が \
             Imm32Unavailable cache-miss ガードから漏れないこと"
        );
    }

    // ── on_engine_set_open_request（ADR-241 決定2、旧 kp_stage_post_decision の SetOpen の部分）──

    /// 適用された要求は IntentStore に `Command` の明示意図を記録する（授権の根拠になる）。
    #[test]
    fn engine_set_open_request_records_intent_when_applied() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, HwndId(7), 1, BASE_TICK);
        assert!(ps
            .ime
            .on_engine_set_open_request(false, false, TickMs(BASE_TICK)));
        let intent = ps.ime.intent_store.lookup(HwndId(7), TickMs(BASE_TICK));
        let intent = intent.expect("適用された明示 OFF は IntentStore に記録される");
        assert!(!intent.open);
        assert_eq!(intent.source, UserIntentSource::Command);
    }

    /// chord フィルタで落ちた要求（Ctrl を押したままの 2 回目の OFF）は記録しない。
    #[test]
    fn engine_set_open_request_filtered_by_chord_records_nothing() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, HwndId(7), 1, BASE_TICK);
        let generation = ps.ime.allocate_event_generation();
        assert!(ps
            .ime
            .handle_engine_set_open(false, true, generation, TickMs(BASE_TICK)));
        assert!(ps.ime.is_ctrl_ime_chord_active());
        assert!(!ps
            .ime
            .on_engine_set_open_request(false, true, TickMs(BASE_TICK)));
        assert!(ps
            .ime
            .intent_store
            .lookup(HwndId(7), TickMs(BASE_TICK))
            .is_none());
    }

    // ── release_panic_reset_guard_on_positive_evidence（ADR-213 P2d-1）: ──
    // conv 観測由来の engine ON 同期は PanicReset ガードだけを外し、
    // last_intent/desired_open/IntentStore は書かない。

    #[test]
    fn release_panic_guard_never_sets_last_intent_or_desired_open() {
        let mut ps = ps_with_shadow(false, Some(UserIntentSource::PhysicalImeKey), true);
        ps.ime.release_panic_reset_guard_on_positive_evidence();
        assert_eq!(
            ps.ime.model().last_intent.as_ref().map(|i| i.target),
            Some(false),
            "PanicReset ガード解除はユーザーの明示的な OFF 意図 (last_intent) を上書きしない"
        );
        assert!(
            !ps.ime.model().desired_open(),
            "PanicReset ガード解除は desired_open を書き換えない"
        );
        assert!(
            !ps.ime.effective_open(),
            "explicit intent が残っているため effective_open() は false のまま"
        );
    }

    #[test]
    fn release_panic_guard_removes_panic_reset_reason() {
        let mut ps = ps_for_test();
        ps.ime.shadow_model.force_guards.add(ForceGuard {
            reason: ForceOnReason::PanicReset,
            generation: 0,
        });
        ps.ime.release_panic_reset_guard_on_positive_evidence();
        assert_eq!(
            ps.ime.shadow_model.force_guards.active_reason(),
            None,
            "PanicReset ガードが外れる"
        );
    }

    #[test]
    fn release_panic_guard_does_not_record_intent_store_entry() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.release_panic_reset_guard_on_positive_evidence();
        dispatch_conv_open_inference(&mut ps, true, 100);
        assert_eq!(
            ps.ime.effective_open_at(TickMs(100)),
            ps.ime.model().effective_open_at(std::time::Instant::now()),
            "IntentStore に記録しないため、hub 版と生の ImeModel 版の effective_open() は一致し続ける"
        );
    }

    // ── report_conv_open_inference / check_drift_correction (BUG-19 再発対策) ──
    //
    // 2026-07-08 実機再発: ユーザーが IME OFF (last_intent=Some(false)) にした
    // 約1.6秒後、conv ビットが native/katakana を示したことを理由に
    // KatakanaShadowOff が UserImeSetIntent{Command} を偽装して desired_open を
    // true に書き換え、engine が勝手に ON へ戻った。修正後は ObserverReported
    // (ConvOpenInference) として記録するだけにとどめ、既存の drift correction が
    // 正しい方向（desired=false の再送）で解決することを、実時間 sleep を使わず
    // （drift.started_at / 観測の at を直接バックデートして）確認する。

    use super::super::observation_store::ImeDrift;
    use crate::state::conv_classify::ConvSyncReason;

    #[test]
    fn report_conv_open_inference_does_not_touch_desired_open_or_last_intent() {
        let mut ps = ps_with_shadow(false, Some(UserIntentSource::PhysicalImeKey), true);
        ps.ime
            .report_conv_open_inference(true, ConvSyncReason::NativeToggleShadowOff, TickMs(0));
        assert!(
            !ps.ime.model().desired_open(),
            "conv 由来の open 推論は desired_open を書き換えない"
        );
        assert_eq!(
            ps.ime.explicit_intent(),
            Some(false),
            "last_intent (explicit_intent) も変更されない — ObserverReported は意図を偽装しない"
        );
    }

    // BUG-173 追補3（D4）: conv 由来の open 推論は、明示意図（ユーザーの IME OFF）と食い違っても drift correction を
    // 発火させない（旧: BUG-19 再発対策として threshold=0 で即時に false を再送していた）。GJI×TsfNative では IME を
    // 閉じても conv の NATIVE が残り、この推測は `VK_IME_OFF` を何度送っても収束しなかった。
    #[test]
    fn check_drift_correction_ignores_conv_inference_even_when_explicit_off_intent_conflicts() {
        let mut ps = ps_with_shadow(false, Some(UserIntentSource::PhysicalImeKey), true);
        ps.ime
            .report_conv_open_inference(true, ConvSyncReason::NativeToggleShadowOff, TickMs(0));
        let now = std::time::Instant::now();
        assert_eq!(
            ps.ime.check_drift_correction(now),
            None,
            "conv 推論だけを根拠にした drift は、明示意図があっても補正を発火させない"
        );
    }

    // 明示意図が一度も無い（起動直後等）状態では、conv 推論単独で drift correction
    // を発火させない — desired_open のデフォルト値をユーザーの意図なしに actuate
    // してしまうのを防ぐ。
    #[test]
    fn check_drift_correction_ignores_conv_inference_alone_without_explicit_intent() {
        let mut ps = ps_with_shadow(false, None, true);
        ps.ime
            .report_conv_open_inference(true, ConvSyncReason::NativeToggleShadowOff, TickMs(0));
        // 明示意図が無いので `evaluate_drift` は最初の判定（`NotExplicitIntent`）で返る。乖離の追跡が
        // 十分続いた状態を作るため drift.started_at を直接バックデートする。
        ps.ime.shadow_model.observations.drift = Some(ImeDrift {
            started_at: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(DRIFT_BACKDATE_MS))
                .expect("test instant can be backdated"),
        });
        let now = std::time::Instant::now();
        assert_eq!(ps.ime.explicit_intent(), None);
        assert_eq!(
            ps.ime.check_drift_correction(now),
            None,
            "明示意図なしでは ConvOpenInference 単独で補正を発火させない"
        );
    }

    #[test]
    fn check_drift_correction_none_when_conv_inference_matches_desired() {
        let mut ps = ps_with_shadow(true, Some(UserIntentSource::PhysicalImeKey), true);
        ps.ime
            .report_conv_open_inference(true, ConvSyncReason::NativeToggleShadowOff, TickMs(0));
        let now = std::time::Instant::now();
        assert_eq!(
            ps.ime.check_drift_correction(now),
            None,
            "desired と observed が一致していれば補正不要"
        );
    }

    // BUG-110 追補7（issue #189）: `HeuristicDefault`（観測ゼロの安全デフォルト）も
    // （当時の `ConvOpenInference` と全く同じ理由で）、明示意図が無い間は単独で drift
    // correction を発火させない。拡張前は、Word 等で明示 OFF → Chrome へ
    // フォーカス移動 → `reset_stale_ime_on_for_imm_broken` が `HeuristicDefault(true)`
    // を記録、という経路で `check_drift_correction` が
    // `Some(desired:false, observed:true)` を返し、（撤去済みの）`apply_force_on_for_imm_broken`
    // （`effective_open()` 経由で同じ `HeuristicDefault` を信頼して ON を送っていた）と
    // 反対方向に競合し、短時間の ON/OFF 往復を起こしていた。
    #[test]
    fn check_drift_correction_ignores_heuristic_default_alone_without_explicit_intent() {
        let mut ps = ps_for_test();
        ps.ime.belief.set_japanese_ime(true);
        // Word 相当のウィンドウで明示 OFF。
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_sync_key(sync_key_witness(), false, TickMs(100));
        // Chrome 相当の別ウィンドウへフォーカス移動
        // （last_intent クリア、対象 hwnd 向けの IntentStore エントリも無い）。
        // 注（opus-adversarial-consult S3）: `dispatch_focus_changed` ヘルパは
        // `ImePolicyProfile::TsfNative` 固定で、下の
        // `reset_stale_ime_on_for_imm_broken` には別途 `Imm32Unavailable` を
        // 渡している——実際の Chrome 入場（`AppKind: TsfNative` かつ
        // Imm32Unavailable 扱い）を厳密に再現してはいないが、
        // `check_drift_correction` は `app_policy` を読まないため本テストの
        // 検証内容には影響しない。
        let other_hwnd = HwndId(0x5678);
        dispatch_focus_changed(&mut ps, other_hwnd, 2, 200);
        assert!(
            !ps.ime.effective_open_at(TickMs(200)),
            "生の desired_open() フォールバックにより false のまま"
        );

        ps.ime
            .reset_stale_ime_on_for_imm_broken(ImePolicyProfile::Imm32Unavailable, TickMs(300));

        // opus-adversarial-consult S1: `reset_stale_ime_on_for_imm_broken` には
        // 4つの早期 return があり、将来そのいずれかが誤って成立すると
        // `HeuristicDefault` が一切記録されなくなる。その場合
        // `most_recent_trusted()` が `None` を返し、`check_drift_correction` は
        // 新ガード（本テストが検証したい箇所）より手前の別の分岐で `None` に
        // なってしまい、テストは「間違った理由で」緑のままになる。観測が
        // 実際に記録されたことを積極的にアサートしてこれを防ぐ。
        let recorded = ps
            .ime
            .shadow_model
            .observations
            .per_source
            .heuristic_default
            .as_ref()
            .expect("reset_stale_ime_on_for_imm_broken が HeuristicDefault を記録しているはず");
        assert!(
            recorded.open,
            "HeuristicDefault の安全デフォルトは常に true"
        );
        assert!(
            !ps.ime.shadow_model.desired_open(),
            "desired_open は Word での明示 OFF のまま false（observed との食い違いが本題）"
        );

        // 明示意図なしでは `evaluate_drift` は最初の判定（`NotExplicitIntent`）で返る。
        // （ConvOpenInference のテストと同様、乖離の追跡をバックデートして続いた状態を作る。）
        ps.ime.shadow_model.observations.drift = Some(ImeDrift {
            started_at: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(DRIFT_BACKDATE_MS))
                .expect("test instant can be backdated"),
        });
        let now = std::time::Instant::now();
        assert_eq!(ps.ime.explicit_intent(), None);
        assert_eq!(
            ps.ime.check_drift_correction(now),
            None,
            "明示意図なしでは HeuristicDefault 単独で補正を発火させない（issue #189）"
        );
    }

    // ── IntentStore 配線（ADR-087 §5 Phase 1' item8、BUG-51 追補 v3、2026-08-11） ──
    //
    // 実機再発: Ctrl+無変換 で明示 IME OFF を送った直後、同一ウィンドウへの
    // フォーカス再構築（`FocusChanged`、スリープ復帰直後の同一アプリ再フォーカス等）
    // で `last_intent` がクリアされ、直後の `ConvOpenInference`（TsfNative の壊れた
    // conv 観測、BUG-55）1 件だけで `effective_open()` が true に反転し、実 IME は
    // OFF のままなのに `Engine::compute_state` が `ctx.ime_on=true` を受け取って
    // 再活性化する（「IME OFF, Engine ON」）。IntentStore は `HwndId` 単位で
    // `FocusChanged` をまたいで明示意図を保持するため、この反転を防ぐ。
    //
    // v3（pre-mortem #1/#2 反映）: IntentStore への record() は
    // `record_explicit_intent`（本物のユーザー操作と確定できる3箇所のみ）が行う。
    // 生の `dispatch_event(UserImeSetIntent)` だけでは記録されない
    // （conv 由来の内部同期がこの経路を偽装できないようにするため）。

    use super::super::ime_event::ImePolicyProfile;

    const TARGET_HWND: HwndId = HwndId(0x1234);

    fn dispatch_focus_changed(ps: &mut PlatformState, to: HwndId, focus_epoch: u64, tick_ms: u64) {
        ps.ime.dispatch_event(
            ImeEvent::FocusChanged {
                from: None,
                to,
                profile: ImePolicyProfile::TsfNative,
                focus_epoch,
            },
            TickMs(tick_ms),
        );
    }

    /// 壊れた conv 由来 open 推論（`NativeToggleShadowOff`、BUG-55）を 1 件だけ
    /// 流し込む。ADR-089 Phase A 以降、この観測を構築できるのは
    /// `report_conv_open_inference()`（`Observed<evidence::ConvOpenInference>` の
    /// witness 構築子を通す唯一の経路）だけなので、本番と同じ口を使う。
    fn dispatch_conv_open_inference(ps: &mut PlatformState, open: bool, tick_ms: u64) {
        ps.ime.report_conv_open_inference(
            open,
            ConvSyncReason::NativeToggleShadowOff,
            TickMs(tick_ms),
        );
    }

    /// 強い（High）open 観測を1件流し込む（IMM 直接読み取り相当）。テスト専用の再生口
    /// （`AnyObservation::restored_from_journal`）を使う。
    fn write_open_observation_high(ps: &mut PlatformState, open: bool, tick_ms: u64) {
        ps.ime.dispatch_event(
            ImeEvent::ObserverReported(evidence::AnyObservation::restored_from_journal(
                open,
                ObservationSource::ImmGetOpenStatus,
                TARGET_HWND,
                ObservationConfidence::High,
                1,
            )),
            TickMs(tick_ms),
        );
    }

    /// `IntentWitness`（ADR-089 §2.2）を作るための「注入されていない実キー
    /// イベント」。`write_sync_key` / `write_physical_key` は witness 無しには
    /// 呼べないため、テストからもこの経路を通す。
    fn physical_ime_key_event() -> awase::types::RawKeyEvent {
        use awase::types::{
            ImeRelevance, KeyClassification, KeyEventType, ModifierState, ScanCode,
            ShadowImeAction, VkCode,
        };
        awase::types::RawKeyEvent {
            was_down: false,
            press_id: None,
            vk_code: VkCode(0xF2),
            scan_code: ScanCode(0),
            event_type: KeyEventType::KeyDown,
            extra_info: 0,
            timestamp: 0,
            key_classification: KeyClassification::Passthrough,
            physical_pos: None,
            ime_relevance: ImeRelevance {
                may_change_ime: true,
                shadow_action: Some(ShadowImeAction::TurnOff),
                is_sync_key: true,
                sync_direction: Some(ShadowImeAction::TurnOff),
                is_ime_control: false,
                is_ime_mode_key: false,
                layout_japanese: None,
            },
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

    fn sync_key_witness() -> IntentWitness {
        IntentWitness::from_sync_key(&physical_ime_key_event())
            .expect("注入されていない sync キーは必ず witness になる")
    }

    fn physical_key_witness() -> IntentWitness {
        IntentWitness::from_physical(&physical_ime_key_event())
            .expect("注入されていない物理 IME キーは必ず witness になる")
    }

    /// `write_sync_key`/`kp_stage_post_decision` の `ExplicitUserAction` 分岐が
    /// 実機で行う「belief 書き込み + IntentStore 記録」の組を1関数にまとめた
    /// テストダブル。
    ///
    /// **注意（追補4）**: これで記録した `IntentStore` エントリを読むときは、
    /// 必ず `ps.ime.effective_open_at(TickMs(..))` を使い、ここで渡した合成 tick と
    /// 同じ時間軸で評価すること。引数なしの `effective_open()` は
    /// `GetTickCount64()`（実機では数分〜数日）を読むため、合成 tick で記録した
    /// エントリは常に TTL 超過となり、上書きが一度も発火しないまま「テストは
    /// 通っている」状態になる（実際に 2026-08-13 の windows-build 失敗を招いた）。
    /// ADR-282 B0: 窓 A の明示 OFF が `IntentStore` に残ったまま窓 B を経て A へ戻ったとき、
    /// `[effective-open-flip]` に添える診断が、効いている行(対象・向き・記録時刻・経過)・`desired_open`・
    /// 窓切替で捨てられた `last_intent` を区別して出す(実機の再現〈ADR-282 §1.1.1〉の型を後から読めるように)。
    #[test]
    fn flip_diag_reports_the_intent_store_row_that_survives_a_window_round_trip() {
        const OTHER_HWND: HwndId = HwndId(0x5678);
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, BASE_TICK);
        dispatch_and_record_explicit_intent(&mut ps, false, BASE_TICK + 10);
        let at_off = ps.ime.model().last_intent.as_ref().map(|i| i.at_ms);
        dispatch_focus_changed(&mut ps, OTHER_HWND, 2, BASE_TICK + 2_000);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 3, BASE_TICK + 6_000);
        let now = TickMs(BASE_TICK + 6_110);
        let (_, decision) = ps.ime.resolve_effective(now);
        let diag = FlipDiag::capture(ps.ime.model(), decision.intent, now);
        assert_eq!(
            diag.intent_store,
            Some(FlipIntentStoreRow {
                target: TARGET_HWND,
                open: false,
                source: UserIntentSource::Command,
                recorded_at_ms: BASE_TICK + 10,
                age_ms: 6_100,
            }),
            "A の hwnd に残る OFF の行(TTL 30 秒の内側)が、記録時刻と経過つきで出る"
        );
        assert_eq!(diag.focus, Some(TARGET_HWND));
        assert!(!diag.desired_open);
        assert_eq!(
            diag.last_intent, None,
            "窓切替で last_intent は捨てられ、IntentStore の行だけが残る(at_off={at_off:?})"
        );
        let line = diag.to_string();
        assert!(
            line.contains("intent_store_row=(target=") && line.contains("age=6100ms"),
            "{line}"
        );
        assert!(
            line.contains("desired_open=false last_intent=none"),
            "{line}"
        );
    }

    /// ADR-282 B0: `IntentStore` の行も意図も予測も無いときは、それぞれ `none` と出す(行の形が固定であること)。
    #[test]
    fn flip_diag_prints_none_for_absent_rows() {
        let ps = ps_for_test();
        let diag = FlipDiag::capture(ps.ime.model(), None, TickMs(BASE_TICK));
        let line = diag.to_string();
        assert!(line.contains("intent_store_row=none"), "{line}");
        assert!(line.contains("last_intent=none"), "{line}");
        assert!(line.contains("key_effect_open=none"), "{line}");
        assert!(line.ends_with("since_last_mode_key=none"), "{line}");
    }

    fn dispatch_and_record_explicit_intent(ps: &mut PlatformState, target: bool, tick_ms: u64) {
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target,
                source: UserIntentSource::Command,
            },
            TickMs(tick_ms),
        );
        ps.ime
            .record_explicit_intent(target, UserIntentSource::Command, TickMs(tick_ms));
    }

    impl PlatformState {
        /// テスト専用: `align_after_expired_mode_key_pass` の scope 指定版。
        fn align_after_expired_pass_for_test(
            &mut self,
            now_ms: u64,
            scope: crate::state::foreground_scope::ForegroundScope,
        ) -> bool {
            self.ime
                .align_after_expired_mode_key_pass_in_scope(now_ms, TickMs(now_ms), scope)
        }
    }

    fn arm_mode_key_pass_mark_for_test(
        ps: &mut PlatformState,
        scope: crate::state::foreground_scope::ForegroundScope,
        now_ms: u64,
    ) {
        ps.ime.mode_key_pass_mark.arm(scope, now_ms, true);
    }

    fn test_foreground_scope() -> crate::state::foreground_scope::ForegroundScope {
        crate::state::foreground_scope::ForegroundScope {
            pid: 42,
            hwnd: 0x1234,
        }
    }

    // ── ADR-268: 共有メモリの受け入れた読みを belief に使う(`report_mozc_shm`) ──

    fn mozc_shm_state(open: bool) -> crate::state::mozc_shm::ShmState {
        use crate::state::mozc_shm::{CompositionMode, ShmState};
        ShmState {
            version: 2,
            tsf_open: open,
            tsf_mode: Some(CompositionMode::Hiragana),
            effective_open: open,
            effective_mode: Some(CompositionMode::Hiragana),
        }
    }

    /// 明示意図 ON・`applied=Confirmed(開)` の窓を作る。
    fn ps_with_open_intent_and_applied() -> PlatformState {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime
            .record_confirmed_in_scope(true, 90, test_foreground_scope());
        assert_eq!(ps.ime.explicit_intent(), Some(true));
        assert!(ps.ime.effective_open_at(TickMs(110)));
        assert!(ps.ime.model().applied_state().applied_open().is_some());
        ps
    }

    /// 明示意図 OFF(tick指定)・`applied=Confirmed(閉)` の窓を作る(BUG-234の再現用、
    /// `ps_with_open_intent_and_applied`の閉版)。
    fn ps_with_closed_intent_and_applied_at(intent_tick_ms: u64) -> PlatformState {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, intent_tick_ms);
        ps.ime.record_confirmed_in_scope(
            false,
            intent_tick_ms.saturating_sub(10),
            test_foreground_scope(),
        );
        assert_eq!(ps.ime.explicit_intent(), Some(false));
        assert!(!ps.ime.effective_open_at(TickMs(intent_tick_ms + 10)));
        ps
    }

    /// 字形の読み（ADR-273）。`label` を距離 0 で採った `Hit`。
    fn glyph_hit(
        label: crate::state::indicator_glyph::BeliefLabel,
    ) -> crate::state::indicator_glyph::LabelReading {
        use crate::state::indicator_glyph::{LabelHit, LabelReading, SampleOrigin};
        LabelReading::Hit(LabelHit {
            label,
            class: label.class(),
            distance: 0.0,
            ratio: f32::INFINITY,
            origin: SampleOrigin::Common,
        })
    }

    /// 他に観測も意図も無い窓で、柵を通った字形（閉）が belief を決める。字形由来と判定される（R2・R6）。
    #[test]
    fn report_indicator_glyph_decides_a_window_without_other_evidence() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        let r =
            ps.ime
                .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert_eq!(r, GlyphReport::Reported);
        assert!(
            !ps.ime.effective_open_at(TickMs(5000)),
            "字形（閉）に追随する"
        );
        assert!(ps.ime.belief_is_decided_by_glyph(TickMs(5000)));
        // 字形は desired_open を書かない（D1）。
        assert!(ps.ime.model().desired_open(), "desired_open は既定のまま");
    }

    /// 明示意図の直後（柵の中）の字形は記録されない。柵が経った後は記録される（D4）。
    #[test]
    fn report_indicator_glyph_is_fenced_right_after_a_mode_key() {
        use crate::state::indicator_glyph::{BeliefLabel, FenceMiss};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 4000);
        let f = ps.ime.focus_fence();
        let r =
            ps.ime
                .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(4500));
        assert_eq!(r, GlyphReport::Fenced(FenceMiss::TooSoonAfterModeKey));
        assert!(!ps.ime.belief_is_decided_by_glyph(TickMs(4500)));
        let r = ps.ime.report_indicator_glyph(
            glyph_hit(BeliefLabel::Closed),
            f,
            true,
            TickMs(4000 + crate::tuning::GLYPH_KEY_FENCE_MS),
        );
        assert_eq!(r, GlyphReport::Reported);
    }

    /// 取り込みの時点の同一性が今と違う（プロセスの変化・**同じプロセスの中の別の欄への移動**）字形や、前面が追跡と食い違う字形は
    /// 報告されない（Opus E2）。
    #[test]
    fn report_indicator_glyph_is_fenced_when_focus_moved_or_out_of_sync() {
        use crate::state::indicator_glyph::{BeliefLabel, FenceMiss};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        // 同じ epoch（同じプロセス）で hwnd だけが違う基準 = 取り込み後に別の欄へ移った。
        let moved = crate::state::probe_admission::FocusFence {
            hwnd: HwndId(TARGET_HWND.0 + 1),
            ..f
        };
        assert_eq!(
            ps.ime
                .report_indicator_glyph(glyph_hit(BeliefLabel::Kana), moved, true, TickMs(9000)),
            GlyphReport::Fenced(FenceMiss::FocusMoved)
        );
        assert_eq!(
            ps.ime
                .report_indicator_glyph(glyph_hit(BeliefLabel::Kana), f, false, TickMs(9000)),
            GlyphReport::Fenced(FenceMiss::ForegroundOutOfSync)
        );
        assert!(!ps.ime.belief_is_decided_by_glyph(TickMs(9000)));
    }

    /// `TooFar`/`Ambiguous` の `Miss` は、窓の判定を通れば前の読みを取り消す。元の順位（desired_open への fallback）に戻る。
    /// 環境の要因の `Miss`（一様な画像など）は何もしない。窓の判定を通らない `Miss` も取り消さない。
    #[test]
    fn report_indicator_glyph_miss_retracts_only_for_a_changed_glyph() {
        use crate::state::indicator_glyph::{BeliefLabel, FenceMiss, GlyphMiss, LabelReading};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        ps.ime
            .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert!(ps.ime.belief_is_decided_by_glyph(TickMs(5000)));
        // 環境の要因の Miss は読みを残す。
        for miss in [
            GlyphMiss::EmptyGlyph,
            GlyphMiss::EmptyTable,
            GlyphMiss::BadImage,
        ] {
            let r = ps
                .ime
                .report_indicator_glyph(LabelReading::Miss(miss), f, true, TickMs(5500));
            assert_eq!(r, GlyphReport::Ignored, "{miss:?}");
            assert!(ps.ime.belief_is_decided_by_glyph(TickMs(5500)), "{miss:?}");
        }
        // 窓の判定を通らない Miss（前面が追跡と食い違う）は読みを残す。
        let r = ps.ime.report_indicator_glyph(
            LabelReading::Miss(GlyphMiss::Ambiguous),
            f,
            false,
            TickMs(5600),
        );
        assert_eq!(r, GlyphReport::Fenced(FenceMiss::ForegroundOutOfSync));
        assert!(ps.ime.belief_is_decided_by_glyph(TickMs(5600)));
        // 表に無い状態に変わった Miss は取り消す。
        let r = ps.ime.report_indicator_glyph(
            LabelReading::Miss(GlyphMiss::TooFar),
            f,
            true,
            TickMs(6000),
        );
        assert_eq!(r, GlyphReport::Retracted);
        assert!(!ps.ime.belief_is_decided_by_glyph(TickMs(6000)));
        assert!(
            ps.ime.effective_open_at(TickMs(6000)),
            "desired_open に戻る"
        );
    }

    /// mozc-readable の共有メモリの観測がある窓では、字形を報告しない（R1。ブロックの有無の遷移の穴を核の側でも塞ぐ）。
    #[test]
    fn report_indicator_glyph_skips_a_window_with_a_mozc_shm_observation() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let fence = ps.ime.focus_fence();
        ps.ime.dispatch_event(
            ImeEvent::ObserverReported(
                Observed::<evidence::MozcShm>::from_shm(
                    mozc_shm_state(true),
                    true,
                    fence.hwnd,
                    fence.epoch,
                )
                .into(),
            ),
            TickMs(1000),
        );
        let r = ps.ime.report_indicator_glyph(
            glyph_hit(BeliefLabel::Closed),
            fence,
            true,
            TickMs(9000),
        );
        assert_eq!(r, GlyphReport::MozcWindow);
        assert!(!ps.ime.belief_is_decided_by_glyph(TickMs(9000)));
    }

    /// `preview_indicator_glyph` は `report_indicator_glyph` と同じ結果を返し、何も記録しない（設定が observe のときの journal 用）。
    /// 他に根拠が無い窓では字形が belief を決め、今の belief（既定の開）と違う閉なら flip になる（D2 の (a)〜(e)）。
    #[test]
    fn preview_indicator_glyph_matches_the_report_and_records_nothing() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        let p =
            ps.ime
                .preview_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert_eq!(p.report, GlyphReport::Reported);
        assert_eq!(p.decides, Some(true), "字形が決め、今の belief（開）と違う");
        assert!(
            !ps.ime.belief_is_decided_by_glyph(TickMs(5000)),
            "試算は記録しない"
        );
        let r =
            ps.ime
                .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert_eq!(p.report, r);
        assert_eq!(p.report.label(), "reported");
    }

    /// 新鮮な Medium 以上の観測（ObserverPoll）が居る窓では、柵を通る読みでも字形は belief を決めない（`decides` は `None`）。
    #[test]
    fn preview_indicator_glyph_does_not_decide_when_a_fresh_observation_wins() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let fence = ps.ime.focus_fence();
        ps.ime.dispatch_event(
            ImeEvent::ObserverReported(evidence::AnyObservation::restored_from_journal(
                true,
                crate::state::ime_event::ObservationSource::ObserverPoll,
                fence.hwnd,
                crate::state::ime_event::ObservationConfidence::Medium,
                fence.epoch,
            )),
            TickMs(BASE_TICK),
        );
        let p = ps.ime.preview_indicator_glyph(
            glyph_hit(BeliefLabel::Closed),
            fence,
            true,
            TickMs(BASE_TICK),
        );
        assert_eq!(p.report, GlyphReport::Reported);
        assert_eq!(p.decides, None, "新鮮な ObserverPoll が勝つ");
    }

    /// 試算は本物と同じ reduce を通す: モードキーの予測があり、柵を過ぎた字形は予測を照合して消し、字形が belief を決める
    /// （D2 の (e) は条件にならない。Opus RE2）。字形（開）は予測（閉）と違うので flip。
    #[test]
    fn preview_indicator_glyph_reconciles_the_prediction_like_the_real_reduce() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.dispatch_event(
            ImeEvent::KeyEffectPredicted {
                open: Some(false),
                mode: None,
                track: crate::state::key_effect_predictor::KeyTrack::default(),
            },
            TickMs(1000),
        );
        let f = ps.ime.focus_fence();
        let at = TickMs(1000 + crate::tuning::GLYPH_KEY_FENCE_MS);
        let p = ps
            .ime
            .preview_indicator_glyph(glyph_hit(BeliefLabel::Kana), f, true, at);
        assert_eq!(p.report, GlyphReport::Reported);
        assert_eq!(
            p.decides,
            Some(true),
            "柵を過ぎた字形は予測を照合して消し、字形が決める（開 ≠ 予測の閉 = flip）"
        );
    }

    /// `IntentStore` に意図が残っている間は、本物の belief は意図の値のままなので、試算も字形は決めないとする（R6 と同じ）。
    #[test]
    fn preview_indicator_glyph_does_not_decide_while_the_intent_store_overrides() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        // モデルには意図を入れず、IntentStore にだけ記録する（hub の層の上書き）。
        ps.ime
            .record_explicit_intent(true, UserIntentSource::PhysicalImeKey, TickMs(100));
        let f = ps.ime.focus_fence();
        let p =
            ps.ime
                .preview_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert_eq!(p.report, GlyphReport::Reported);
        assert_eq!(p.decides, None, "IntentStore が上書きしている");
    }

    /// 柵（モード系の入力の直後）の中の `Miss`（切り替わる途中の曖昧な画像）は、前の読みを取り消さない。
    #[test]
    fn report_indicator_glyph_miss_is_fenced_right_after_a_mode_key() {
        use crate::state::indicator_glyph::{BeliefLabel, FenceMiss, GlyphMiss, LabelReading};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        ps.ime
            .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(1000));
        assert!(ps.ime.belief_is_decided_by_glyph(TickMs(1000)));
        dispatch_and_record_explicit_intent(&mut ps, true, 4000);
        let r = ps.ime.report_indicator_glyph(
            LabelReading::Miss(GlyphMiss::Ambiguous),
            f,
            true,
            TickMs(4300),
        );
        assert_eq!(r, GlyphReport::Fenced(FenceMiss::TooSoonAfterModeKey));
    }

    /// R6: `IntentStore` が上書きしている間は、字形が `decided_by` でも「字形由来の belief」とは数えない。
    #[test]
    fn belief_is_not_decided_by_glyph_while_the_intent_store_overrides() {
        use crate::state::indicator_glyph::BeliefLabel;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let f = ps.ime.focus_fence();
        ps.ime
            .report_indicator_glyph(glyph_hit(BeliefLabel::Closed), f, true, TickMs(5000));
        assert!(ps.ime.belief_is_decided_by_glyph(TickMs(5000)));
        // 開の明示意図を IntentStore に記録（shadow_model の意図は字形より上位でもある）。
        dispatch_and_record_explicit_intent(&mut ps, true, 5100);
        assert!(!ps.ime.belief_is_decided_by_glyph(TickMs(5200)));
    }

    /// 外から閉じられた（操作より後に共有メモリが閉に変わった）とき、明示意図が残っていても belief が事実に追随し、
    /// 食い違う `applied` が未確認へ降格する（ADR-268 D3・D4。明示意図・`IntentStore` が観測より優先される問題の対策）。
    #[test]
    fn report_mozc_shm_follows_an_external_close_and_demotes_applied() {
        use crate::state::mozc_shm::ShmUse;
        let mut ps = ps_with_open_intent_and_applied();
        // 基準（awase の最後の操作）= 100。update_tick 5000 > 100 → 操作より後に変わった事実。
        let (used, _, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            5000,
            5100,
            100,
            0,
            None,
            None,
            (0, 0),
            TickMs(5100),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: false,
                disagrees: true
            }
        );
        assert_eq!(ps.ime.explicit_intent(), None, "明示意図は外れる");
        assert!(!ps.ime.model().desired_open(), "desired_open は事実に揃う");
        assert!(
            !ps.ime.effective_open_at(TickMs(5100)),
            "belief は閉に追随する"
        );
        assert_eq!(
            ps.ime.model().applied_state().applied_open(),
            None,
            "食い違う applied は未確認へ降格する"
        );
    }

    /// 操作の直後（update_tick が基準以下で、SETTLE 未満）の読みは、IME の処理前かもしれないので、何も変えない。
    #[test]
    fn report_mozc_shm_holds_a_read_right_after_an_operation() {
        use crate::state::mozc_shm::ShmUse;
        let mut ps = ps_with_open_intent_and_applied();
        let (used, _, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            100,
            110,
            100,
            0,
            None,
            None,
            (0, 0),
            TickMs(110),
        );
        assert_eq!(used, ShmUse::Held);
        assert_eq!(ps.ime.explicit_intent(), Some(true));
        assert!(ps.ime.effective_open_at(TickMs(110)));
        assert!(ps.ime.model().applied_state().applied_open().is_some());
    }

    /// `tsf_open != effective_open` の読みは belief に報告しない。
    #[test]
    fn report_mozc_shm_does_not_report_a_split_read() {
        use crate::state::mozc_shm::ShmUse;
        let mut ps = ps_with_open_intent_and_applied();
        let mut split = mozc_shm_state(false);
        split.effective_open = true;
        let (used, _, _, _) =
            ps.ime
                .report_mozc_shm(split, 5000, 5100, 100, 0, None, None, (0, 0), TickMs(5100));
        assert_eq!(used, ShmUse::Split);
        assert_eq!(ps.ime.explicit_intent(), Some(true), "明示意図は残る");
        assert!(
            ps.ime.effective_open_at(TickMs(5100)),
            "belief は変わらない"
        );
        assert_eq!(
            ps.ime.model().applied_state().applied_open(),
            None,
            "割れた読みでは applied を省略の根拠にしない（降格、ADR-268 D4）"
        );
    }

    /// 割れた読みが続いても、`applied` が既に未確認なら降格のイベントを足さない（journal を汚さない）。
    #[test]
    fn report_mozc_shm_split_demotion_is_not_repeated() {
        let mut ps = ps_with_open_intent_and_applied();
        let mut split = mozc_shm_state(false);
        split.effective_open = true;
        let _ = ps
            .ime
            .report_mozc_shm(split, 5000, 5100, 100, 0, None, None, (0, 0), TickMs(5100));
        let first = ps
            .ime
            .journal
            .to_json()
            .expect("journal")
            .matches("AppliedDemoted")
            .count();
        let _ = ps
            .ime
            .report_mozc_shm(split, 5000, 5600, 100, 0, None, None, (0, 0), TickMs(5600));
        let second = ps
            .ime
            .journal
            .to_json()
            .expect("journal")
            .matches("AppliedDemoted")
            .count();
        assert_eq!(first, 1);
        assert_eq!(second, 1, "applied が既に Unknown なら dispatch しない");
    }

    /// 同じ報告が毎 tick 続いても journal には 1 件だけ（TTL を延ばす reduce は毎回行う）。値が変われば書く。
    #[test]
    fn report_mozc_shm_repeated_reports_are_journaled_once() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        let count = |ps: &PlatformState| {
            ps.ime
                .journal
                .to_json()
                .expect("journal")
                .matches("\"MozcShm\"")
                .count()
        };
        let before = count(&ps);
        for i in 0..5u64 {
            let _ = ps.ime.report_mozc_shm(
                mozc_shm_state(true),
                5000,
                5100 + i,
                100,
                0,
                None,
                None,
                (0, 0),
                TickMs(5100 + i),
            );
        }
        assert_eq!(count(&ps) - before, 1, "同じ報告は 1 件だけ journal に書く");
        let _ = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            6000,
            6100,
            100,
            0,
            None,
            None,
            (0, 0),
            TickMs(6100),
        );
        assert_eq!(count(&ps) - before, 2, "値が変われば書く");
    }

    /// 共有メモリが belief・desired と一致するなら、報告するだけで追随しない（明示意図を消さない）。
    #[test]
    fn report_mozc_shm_agreeing_read_keeps_the_explicit_intent() {
        use crate::state::mozc_shm::ShmUse;
        let mut ps = ps_with_open_intent_and_applied();
        let (used, _, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(true),
            5000,
            5100,
            100,
            0,
            None,
            None,
            (0, 0),
            TickMs(5100),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: true,
                disagrees: false
            }
        );
        assert_eq!(ps.ime.explicit_intent(), Some(true));
        assert!(ps.ime.effective_open_at(TickMs(5100)));
    }

    /// 書き込みが IME に届かず共有メモリが変わらなかった場面（N2）: update_tick は操作より前のままだが、操作から SETTLE
    /// 以上経っていれば「書き込みが効かなかった」事実として追随する（belief が開のまま IME は閉で固定されない）。
    #[test]
    fn report_mozc_shm_follows_a_lost_write_after_settle() {
        use crate::state::mozc_shm::ShmUse;
        let mut ps = ps_with_open_intent_and_applied();
        let settle = crate::tuning::KEY_EFFECT_SETTLE_MS;
        let baseline = 1000;
        // update_tick 900 < baseline 1000。now が baseline + settle - 1 の間は Held、settle で追随。
        // ime_actuation_baseline_ms(G3)もbaselineと同じ値を渡し、last_mode_key_tick_ms(=100、
        // ps_with_open_intent_and_appliedが明示意図をtick=100で記録済み)より大きくして、
        // disagree_baseline_msがこのテストの意図どおりbaseline(1000)になるようにする。
        let (held, _, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            900,
            baseline + settle - 1,
            baseline,
            baseline,
            None,
            None,
            (0, 0),
            TickMs(baseline + settle - 1),
        );
        assert_eq!(held, ShmUse::Held);
        assert_eq!(ps.ime.explicit_intent(), Some(true));
        let (used, _, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            900,
            baseline + settle,
            baseline,
            baseline,
            None,
            None,
            (0, 0),
            TickMs(baseline + settle),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: false,
                disagrees: true
            }
        );
        assert_eq!(ps.ime.explicit_intent(), None);
        assert!(!ps.ime.effective_open_at(TickMs(baseline + settle)));
    }

    /// ADR-293(BUG-234)の再現そのもの(Opusレビュー指摘5-a): 明示OFF(tick=200、belief=閉、
    /// applied=Confirmed(閉))の直後、own_send{open:false, tick:200}を送信した体でスタンプし、
    /// Mozcがまだ処理しておらずtsf_openが古い値(true)のままの読みを与える。旧170ms settleは
    /// 過ぎているがcap(`MOZC_OPEN_CLOSE_SETTLE_MS`=2000ms)未満なら、修正前は
    /// `ShmUse::Use{open:true,disagrees:true}`→`follow external change`でbeliefが誤って開に
    /// 反転していた(BUG-234そのもの)。修正後はHeldのままで、belief(閉)は反転しない。
    #[test]
    fn report_mozc_shm_bug234_reproduction_stays_closed_within_the_cap() {
        use crate::state::mozc_shm::{OwnSend, ShmUse};
        const SEND_TICK_MS: u64 = 200;
        let mut ps = ps_with_closed_intent_and_applied_at(SEND_TICK_MS);
        let own_send = OwnSend {
            open: false,
            tick_ms: SEND_TICK_MS,
            tid: 11,
            pid: 22,
            nonce: None,
        };
        // now=400: SEND_TICK_MSから200ms経過(旧170ms settleは過ぎている)。Mozcはまだopen=true
        // のまま(古い値、処理待ち)。
        let (used, clear_own_send, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(true),
            150, // update_tick_ms(送信前からの値、送信後に更新されていない)
            400,
            SEND_TICK_MS,
            SEND_TICK_MS,
            Some(own_send),
            None,
            (11, 22),
            TickMs(400),
        );
        assert_eq!(
            used,
            ShmUse::Held,
            "BUG-234: own_sendのcap内はstaleな食い違いをHeldのままにする(旧170ms settleでは直らない)"
        );
        assert!(
            !clear_own_send,
            "own_sendはまだPendingのまま(次の読みでも同じ保護を受ける)"
        );
        assert_eq!(
            ps.ime.explicit_intent(),
            Some(false),
            "外部変化と誤認していない"
        );
        assert!(
            !ps.ime.effective_open_at(TickMs(400)),
            "belief(閉)は反転していない——修正前はここがtrueに誤って反転していた"
        );
    }

    /// 上と対になるテスト(レビュー指摘5-d-1〜2): capを超過した場合は`ClearNoOverride`で
    /// own_sendを消し、従来の`disagree_baseline_ms`/`KEY_EFFECT_SETTLE_MS`判定にそのまま落ちる
    /// (own_sendが無いのと同じ経路——Mozcが本当にOFFを処理し終えていない事実として追随する、
    /// 「書き込みが失われた」場合と同じ救済)。
    #[test]
    fn report_mozc_shm_bug234_reproduction_follows_after_the_cap_expires() {
        use crate::state::mozc_shm::{OwnSend, ShmUse};
        const SEND_TICK_MS: u64 = 200;
        let cap = crate::tuning::MOZC_OPEN_CLOSE_SETTLE_MS;
        let mut ps = ps_with_closed_intent_and_applied_at(SEND_TICK_MS);
        let own_send = OwnSend {
            open: false,
            tick_ms: SEND_TICK_MS,
            tid: 11,
            pid: 22,
            nonce: None,
        };
        let (used, clear_own_send, unusable, dead_path) = ps.ime.report_mozc_shm(
            mozc_shm_state(true),
            150,
            SEND_TICK_MS + cap,
            SEND_TICK_MS,
            SEND_TICK_MS,
            Some(own_send),
            None,
            (11, 22),
            TickMs(SEND_TICK_MS + cap),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: true,
                disagrees: true
            },
            "capを超えたら従来の170ms判定にそのまま落ち、書き込みが失われた事実として追随する"
        );
        assert!(
            clear_own_send,
            "cap超過はnonce無しでもown_sendを消す(項目4)"
        );
        assert!(
            !unusable,
            "ADR-293 10節step6: nonce無し(direct actuationを使っていない送信)のcap超過は \
             「不使用」にしない(round6 V3と同じ区別——このConsumedUnusableを返すのはnonce有り \
             のときだけ、ClearNoOverrideはunusableに数えない)"
        );
        assert!(!dead_path, "ClearNoOverrideはdead_pathにも数えない");
    }

    /// Opusレビュー`opus-review-step2to6` M5: nonce有りの送信にackが一度もcapまで来なかったら
    /// (項目4の`ConsumedUnusableNoAck`)、`unusable`と`dead_path`の両方が真になる——
    /// 一時的な拒否(`ConsumedUnusable`、`dead_path=false`)とは区別する。呼び出し元は
    /// この区別で、フォーカス変更だけでは復帰させない「経路が死んでいる」マークを使う。
    #[test]
    fn report_mozc_shm_nonce_without_ack_at_cap_expiry_marks_dead_path() {
        use crate::state::mozc_shm::{OwnSend, ShmUse};
        const SEND_TICK_MS: u64 = 200;
        let cap = crate::tuning::MOZC_OPEN_CLOSE_SETTLE_MS;
        let mut ps = ps_with_closed_intent_and_applied_at(SEND_TICK_MS);
        let own_send = OwnSend {
            open: false,
            tick_ms: SEND_TICK_MS,
            tid: 11,
            pid: 22,
            nonce: Some(7),
        };
        let (used, clear_own_send, unusable, dead_path) = ps.ime.report_mozc_shm(
            mozc_shm_state(true),
            150,
            SEND_TICK_MS + cap,
            SEND_TICK_MS,
            SEND_TICK_MS,
            Some(own_send),
            None,
            (11, 22),
            TickMs(SEND_TICK_MS + cap),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: true,
                disagrees: true
            },
            "capを超えたら従来の170ms判定にそのまま落ち、書き込みが失われた事実として追随する"
        );
        assert!(clear_own_send, "cap超過はown_sendを消す(項目4)");
        assert!(
            unusable,
            "nonce有りのままackが一度も来なければ「不使用」を伝え返す(round6 V3)"
        );
        assert!(
            dead_path,
            "ackが一度も来ないcap超過は、フォーカス変更では復帰しない「経路が死んでいる」 \
             マークとして区別する(M5)"
        );
    }

    /// ADR-293 10節step6(拒否時の収束): nonce有りの送信にackが`Rejected`(`applied: false`)
    /// で返ってきたら、`own_send`を消し(`clear_own_send`)、呼び出し元へ「不使用」
    /// (`unusable`)を伝え返す——`evaluate_drift`に回さず、現実に追随する(3節R3)。
    #[test]
    fn report_mozc_shm_ack_rejected_marks_unusable() {
        use crate::state::mozc_shm::{OwnSend, OwnSendAck, ShmUse};
        const SEND_TICK_MS: u64 = 200;
        const NONCE: u32 = 7;
        let mut ps = ps_with_closed_intent_and_applied_at(SEND_TICK_MS);
        let own_send = OwnSend {
            open: false,
            tick_ms: SEND_TICK_MS,
            tid: 11,
            pid: 22,
            nonce: Some(NONCE),
        };
        let ack = OwnSendAck {
            nonce: NONCE,
            applied: false,
            update_tick_ms: SEND_TICK_MS + 10,
        };
        // 170ms(KEY_EFFECT_SETTLE_MS)より十分後——項目1がRejectedと判定したあと、
        // 残る判断は通常の170ms判定にそのまま落ちる(フロアは立てない)ことを確かめるため、
        // 通常判定でも食い違いを受理する時刻を選ぶ(cap内だとdecide_useの通常Heldと混同する)。
        let now_ms = SEND_TICK_MS + 200;
        let (used, clear_own_send, unusable, dead_path) = ps.ime.report_mozc_shm(
            mozc_shm_state(true),
            150,
            now_ms,
            SEND_TICK_MS,
            SEND_TICK_MS,
            Some(own_send),
            Some(ack),
            (11, 22),
            TickMs(now_ms),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: true,
                disagrees: true
            },
            "Rejectedはフロアを立てず現実に追随する(項目1、「失われた書き込みは諦める」方針)"
        );
        assert!(clear_own_send, "Rejectedはown_sendを消す(項目1)");
        assert!(
            unusable,
            "ack Rejectedは「不使用」を呼び出し元へ伝え返す(10節step6、次のフォーカス変更まで \
             MozcDirectを使わせない判断の材料)"
        );
        assert!(
            !dead_path,
            "ack Rejectedは経路が生きている証拠なので、dead_pathには数えない(M5)——フォーカス \
             変更で復帰させてよい"
        );
    }

    /// own_send.openと一致する読み(Mozcが実際にOFFへ切り替わった最初の読み)は項目2で消費され、
    /// disagree_baseline_msがこの読みのupdate_tick_msへ引き上がる(レビュー指摘(disagree_floorの
    /// 検証)。この読み自体はbeliefとも一致するので通常のUse{disagrees:false}になる。
    #[test]
    fn report_mozc_shm_matching_read_after_send_consumes_own_send() {
        use crate::state::mozc_shm::{OwnSend, ShmUse};
        const SEND_TICK_MS: u64 = 200;
        let mut ps = ps_with_closed_intent_and_applied_at(SEND_TICK_MS);
        let own_send = OwnSend {
            open: false,
            tick_ms: SEND_TICK_MS,
            tid: 11,
            pid: 22,
            nonce: None,
        };
        // Mozcが実際にOFFへ切り替わった後の読み(update_tick_ms(300) > send.tick_ms(200))。
        let (used, clear_own_send, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(false),
            300,
            400,
            SEND_TICK_MS,
            SEND_TICK_MS,
            Some(own_send),
            None,
            (11, 22),
            TickMs(400),
        );
        assert_eq!(
            used,
            ShmUse::Use {
                open: false,
                disagrees: false
            }
        );
        assert!(clear_own_send, "own_sendは確認できたので消す(項目2)");
    }

    /// round2レビュー指摘N2の再現防止: drift correction中(belief=effective=開のまま、
    /// desired=閉へ書き換え中)、own_send(desiredと同じ方向=閉)を送った直後、読みはまだ古い
    /// 値(開)のまま——effectiveとは一致するがdesiredとは食い違う。`forced_held`が
    /// effectiveだけを見ていると、この読みはdecide_useの一致の高速路(`open==effective_open`)
    /// を通ってしまい、`disagrees: open!=desired`でdesiredを元の開に戻してしまう
    /// (drift correctionの取り消し、BUG-234と同じ「送信の処理待ちを外部変化と誤認」)。
    /// `forced_held`をdecide_useの`disagrees`と同じ条件(effectiveまたはdesiredと食い違う)に
    /// 揃えたことで、この読みもHeldのままになり、desiredは変わらない。
    #[test]
    fn report_mozc_shm_bug234_n2_drift_correction_pending_is_held_despite_matching_effective() {
        use crate::state::mozc_shm::{OwnSend, ShmUse};
        let mut ps = ps_with_open_intent_and_applied(); // effective=desired=true、明示意図 tick=100
                                                        // round3レビュー指摘R2: drift correctionは明示意図が無い窓で走ることが多い
                                                        // (意図があればeffectiveは意図で決まる)。明示意図を外し、desiredだけを閉へ書き換える
                                                        // (effectiveはまだ開のまま、belief未確定)ことで、docの「drift correction中」という
                                                        // 説明と状態を一致させる。
        ps.ime.clear_last_intent_for_test();
        ps.ime.set_desired_open_for_test(false);
        let own_send = OwnSend {
            open: false, // desiredと同じ方向(閉)をdrift correctionとして送信した
            tick_ms: 300,
            tid: 11,
            pid: 22,
            nonce: None,
        };
        let (used, clear_own_send, _, _) = ps.ime.report_mozc_shm(
            mozc_shm_state(true), // Mozcはまだopen=trueのまま(effectiveと一致、desiredとは不一致)
            250,
            350,
            0,
            0,
            Some(own_send),
            None,
            (11, 22),
            TickMs(350),
        );
        assert_eq!(
            used,
            ShmUse::Held,
            "N2: effectiveと一致する読みでも、desiredと食い違うならHeldを維持する \
             (修正前はdecide_useの一致の高速路を通ってdesiredを元に戻していた)"
        );
        assert!(
            !clear_own_send,
            "own_sendはまだPendingのまま(drift correctionの保護が外れていない)"
        );
        assert!(
            !ps.ime.model().desired_open(),
            "desired(閉)はdrift correctionの意図どおり変わらない"
        );
    }

    fn follow_fence() -> crate::state::probe_admission::AcceptedObservation {
        crate::state::probe_admission::AcceptedObservation::for_sync(
            crate::state::probe_admission::FocusFence {
                epoch: 1,
                hwnd: TARGET_HWND,
            },
        )
    }

    /// ADR-205 D2/D6: IntentStore に ON の意図がある状態で、監視窓の中の 1→0 を観測すると、意図を捨て desired を
    /// 実状態へ揃え、`effective_open()` が false になる。追随時刻も記録する（GJI I/O 推測の柵に使う）。
    #[test]
    fn follow_external_change_closes_belief_even_with_explicit_on_intent() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        assert!(ps.ime.effective_open_at(TickMs(110)), "明示 ON 直後は true");
        // awase 自身の直近の書き込みの記録は ON（追随後の実状態 OFF と食い違う → 未確認へ落ちる、D6）。
        ps.ime
            .record_confirmed_in_scope(true, 90, test_foreground_scope());
        assert!(ps.ime.model().applied_state().applied_open().is_some());
        // arm 前の直近の読み（基準値になる）。窓が無いので追随しない。
        assert_eq!(
            ps.ime.follow_external_change_in_scope(
                Some(true),
                900,
                TickMs(900),
                follow_fence(),
                test_foreground_scope()
            ),
            None
        );
        ps.ime
            .arm_external_change_watch_in_scope(1000, test_foreground_scope());
        assert_eq!(
            ps.ime.follow_external_change_in_scope(
                Some(false),
                1032,
                TickMs(1032),
                follow_fence(),
                test_foreground_scope()
            ),
            Some(false)
        );
        assert!(
            !ps.ime.effective_open_at(TickMs(1040)),
            "IntentStore の ON の意図が残ると belief が ON のまま（ADR-205 R3-1）"
        );
        assert!(ps.ime.explicit_intent().is_none());
        assert_eq!(ps.ime.last_external_change_ms(), 1032);
        assert_eq!(
            ps.ime.model().applied_state().applied_open(),
            None,
            "追随経路だけが食い違う applied を未確認へ落とす（demote_applied=true、GjiDirect の already-matched を防ぐ）"
        );
    }

    /// 監視窓の外（arm していない・窓が切れた後）の読みの変化では追随しない。
    #[test]
    fn follow_external_change_ignores_reads_outside_the_window() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        let _ = ps.ime.follow_external_change_in_scope(
            Some(true),
            900,
            TickMs(900),
            follow_fence(),
            test_foreground_scope(),
        );
        // arm していない
        assert_eq!(
            ps.ime.follow_external_change_in_scope(
                Some(false),
                1032,
                TickMs(1032),
                follow_fence(),
                test_foreground_scope()
            ),
            None
        );
        // 窓が切れた後（arm 前の直近の読みを 1 にしてから arm し、窓内の最初の読みも 1 = 変化なし）
        let _ = ps.ime.follow_external_change_in_scope(
            Some(true),
            1990,
            TickMs(1990),
            follow_fence(),
            test_foreground_scope(),
        );
        ps.ime
            .arm_external_change_watch_in_scope(2000, test_foreground_scope());
        let _ = ps.ime.follow_external_change_in_scope(
            Some(true),
            2010,
            TickMs(2010),
            follow_fence(),
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_external_change_in_scope(
                Some(false),
                2000 + crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS + 1,
                TickMs(2400),
                follow_fence(),
                test_foreground_scope()
            ),
            None
        );
        assert!(ps.ime.effective_open_at(TickMs(2410)), "追随していない");
        assert_eq!(ps.ime.last_external_change_ms(), 0);
    }

    /// 開く方向（0→1）も同じ規則で追随する（適用窓の GJI 限定は呼び出し側の `external_change_watch_applies`）。
    #[test]
    fn follow_external_change_opens_belief_on_zero_to_one() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        let _ = ps.ime.follow_external_change_in_scope(
            Some(false),
            900,
            TickMs(900),
            follow_fence(),
            test_foreground_scope(),
        );
        ps.ime
            .arm_external_change_watch_in_scope(1000, test_foreground_scope());
        assert_eq!(
            ps.ime.follow_external_change_in_scope(
                Some(true),
                1040,
                TickMs(1040),
                follow_fence(),
                test_foreground_scope()
            ),
            Some(true)
        );
        assert!(ps.ime.effective_open_at(TickMs(1050)));
    }

    /// 中核の回帰テスト: 明示 OFF → 同一対象への FocusChanged（last_intent 消失）→
    /// 壊れた ConvOpenInference 観測、という実機再現手順で、生の
    /// `ImeModel::effective_open()` は true に反転してしまうが（退行の証拠として
    /// 明示的にアサートする）、`PlatformState::effective_open()`（IntentStore 込み）
    /// は false を維持することを確認する。
    #[test]
    fn effective_open_survives_focus_change_via_intent_store() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        assert!(
            !ps.ime.effective_open_at(TickMs(100)),
            "明示 OFF 直後は false"
        );

        // 同一対象への FocusChanged（例: スリープ復帰直後の同一アプリ再フォーカス）
        // が last_intent をクリアする。
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        assert!(
            ps.ime.explicit_intent().is_none(),
            "FocusChanged は last_intent を無条件にクリアする"
        );

        // 壊れた conv 観測（NativeToggleShadowOff 由来）が届く。
        dispatch_conv_open_inference(&mut ps, true, 300);

        assert!(
            ps.ime.model().effective_open_at(std::time::Instant::now()),
            "退行の証拠: IntentStore 抜きの生の ImeModel::effective_open() は \
             ConvOpenInference 1 件だけで true に反転する（BUG-63 と同型の機構）"
        );
        assert!(
            !ps.ime.effective_open_at(TickMs(300)),
            "IntentStore 込みの PlatformState::effective_open() は同一対象なら \
             明示 OFF 意図を維持し、Engine の ctx.ime_on が誤って true に反転しない"
        );
    }

    /// 読めないアプリ（観測が来ない）で、起動直後の明示OFF意図が開閉の予測を無視させ続けない
    /// （CI blind: `intent-store` の上書きが約30秒続き、予測でopenにしてもEngineが動かなかった）。
    #[test]
    fn key_effect_open_prediction_replaces_stale_explicit_off_intent() {
        use crate::state::key_effect_predictor::{KeyTrack, PredictedEffect, Prediction, Stage};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        assert!(!ps.ime.effective_open_at(TickMs(110)), "明示OFF直後はfalse");

        let open = Prediction {
            effect: PredictedEffect {
                open: Some(true),
                mode: None,
            },
            track: KeyTrack {
                conv: None,
                stage: Stage::None,
            },
        };
        ps.ime.apply_key_effect_prediction(open, TickMs(120));
        assert!(
            ps.ime.effective_open_at(TickMs(130)),
            "開閉の予測は、同じ対象の古い明示OFF意図（IntentStore）を置き換えてEngineへ効く"
        );
    }

    /// 開閉を変えない予測（変換モードだけ等）は、明示意図を消さない。
    #[test]
    fn key_effect_prediction_without_open_keeps_explicit_intent() {
        use crate::state::key_effect_predictor::{KeyTrack, PredictedEffect, Prediction, Stage};
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        let no_open = Prediction {
            effect: PredictedEffect {
                open: None,
                mode: None,
            },
            track: KeyTrack {
                conv: None,
                stage: Stage::Typing,
            },
        };
        ps.ime.apply_key_effect_prediction(no_open, TickMs(120));
        assert!(
            !ps.ime.effective_open_at(TickMs(130)),
            "開閉を予測しない打鍵では、明示OFF意図は残る"
        );
    }

    #[test]
    fn mode_key_pass_invalidation_without_mark_keeps_intents() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        dispatch_conv_open_inference(&mut ps, true, 120);

        assert!(
            !ps.ime.invalidate_intents_if_mode_key_pass_live_in_scope(
                130,
                TickMs(130),
                test_foreground_scope(),
            ),
            "通過マークがなければ何もしない"
        );
        assert_eq!(ps.ime.explicit_intent(), Some(false));
        assert!(
            !ps.ime.effective_open_at(TickMs(130)),
            "IntentStore の OFF 意図も残る"
        );
    }

    #[test]
    fn mode_key_pass_invalidation_drops_intents_and_follows_observation_within_window() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        dispatch_conv_open_inference(&mut ps, true, 120);
        assert!(
            !ps.ime.effective_open_at(TickMs(120)),
            "破棄前は IntentStore が観測 true より優先される"
        );

        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        assert!(
            ps.ime
                .invalidate_intents_if_mode_key_pass_live_in_scope(140, TickMs(140), scope),
            "live な通過マークは観測成功後に一回だけ消費される"
        );
        assert_eq!(ps.ime.explicit_intent(), None);
        assert!(
            ps.ime.effective_open_at(TickMs(140)),
            "古い意図を捨てた後は観測 true に従う"
        );
        assert!(
            ps.ime
                .invalidate_intents_if_mode_key_pass_live_in_scope(141, TickMs(141), scope),
            "窓の間はマークを消費せず、観測のたびに再読み取りを続ける(最初の観測が古い状態を読んでも取りこぼさない)"
        );
        // 通過より後に記録された意図は、2回目以降の観測で捨てない(意図の破棄は通過ごとに1回)。
        dispatch_and_record_explicit_intent(&mut ps, false, 150);
        assert!(
            ps.ime
                .invalidate_intents_if_mode_key_pass_live_in_scope(160, TickMs(160), scope),
            "まだ有効"
        );
        assert_eq!(
            ps.ime.explicit_intent(),
            Some(false),
            "通過より後に記録された明示意図は残る"
        );
        assert!(
            !ps.ime.invalidate_intents_if_mode_key_pass_live_in_scope(
                125 + crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS,
                TickMs(500),
                scope,
            ),
            "窓が切れたら止まる"
        );
    }

    /// BUG-157 の回帰テスト: 起動直後のVK_IME_OFF（desired=false）の後、ユーザーのひらがなキーで
    /// 実IMEが開いた。通過マークの観測がこれを確認したら、`desired_open`は開へ揃い、drift correction は
    /// ユーザーの操作を閉じ直さない（修正前は desired=false のまま「観測 true ≠ desired false」で発火した）。
    #[test]
    fn mode_key_pass_observation_aligns_desired_so_drift_correction_does_not_revert_user_key() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        // 起動直後の明示OFF（スパイク/ユーザー）。desired=false、意図あり。
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        // ユーザーの物理ひらがな（通過）→ 実IMEが開き、強い観測（High、ImmCross読み取り）が届く。
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        write_open_observation_high(&mut ps, true, 130);
        assert!(ps
            .ime
            .invalidate_intents_if_mode_key_pass_live_in_scope(140, TickMs(140), scope));
        assert!(
            ps.ime.shadow_model.desired_open(),
            "通過したモードキーの結果（開）を desired として採る"
        );
        // 乖離の継続時間が閾値を超えていても（drift.started_at をバックデートして模す）、
        // 観測 == desired なので drift correction は発火しない（揃える前は desired=false ≠ 観測 true で発火した）。
        ps.ime.shadow_model.observations.drift = Some(ImeDrift {
            started_at: std::time::Instant::now()
                .checked_sub(std::time::Duration::from_millis(DRIFT_BACKDATE_MS))
                .expect("test instant can be backdated"),
        });
        let now = std::time::Instant::now();
        assert!(
            ps.ime.check_drift_correction(now).is_none(),
            "揃った後は、観測 == desired なので drift correction は発火しない"
        );
    }

    /// 観測が無い窓（読めない窓）では、通過マークがあっても `desired_open` を書かない。
    #[test]
    fn mode_key_pass_without_observation_keeps_desired() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        assert!(ps
            .ime
            .invalidate_intents_if_mode_key_pass_live_in_scope(140, TickMs(140), scope));
        assert!(
            !ps.ime.shadow_model.desired_open(),
            "観測が無ければ desired は書かない（awaseが最後に書こうとした意図のまま）"
        );
    }

    /// awase が書いた意図（通過マーク無し）が実IMEに届かなかった場合は、従来どおり drift correction が
    /// 訂正する（BUG-157 の修正が、この必要な訂正を止めない）。
    #[test]
    fn drift_correction_still_fires_for_awase_write_without_mode_key_pass() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        write_open_observation_high(&mut ps, false, 130);
        let now = std::time::Instant::now();
        let drift = ps.ime.check_drift_correction(now);
        assert!(
            matches!(drift, Some(DriftCorrection { desired: true, observed: false, .. })),
            "通過マークが無ければ desired（awaseの意図）と観測の乖離は従来どおり補正される: {drift:?}"
        );
    }

    /// `evaluate_drift` が返す理由と根拠を、観測を置いた実際の入力から確かめる（E1。対応表を写さない）。
    #[test]
    fn evaluate_drift_reports_why_it_did_not_fire_from_real_observations() {
        use crate::state::drift_correction::{NoDrift, OmissionBasis};
        let setup = || {
            let mut ps = ps_for_test();
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            dispatch_and_record_explicit_intent(&mut ps, true, 100);
            ps
        };

        // 観測が desired(開)と食い違う: 補正する（Ok）。
        let mut ps = setup();
        write_open_observation_high(&mut ps, false, 130);
        let t0 = std::time::Instant::now();
        let ok = ps.ime.evaluate_drift(t0);
        assert!(
            matches!(
                ok,
                Ok(DriftCorrection {
                    desired: true,
                    observed: false,
                    ..
                })
            ),
            "{ok:?}"
        );

        // 同じ観測が古すぎる: Stale（観測が読み取り元）。`Instant` の減算を避け、先の時刻で評価する。
        let late = t0
            + std::time::Duration::from_millis(
                crate::tuning::DRIFT_CORRECTION_OBS_MAX_AGE_MS + 100,
            );
        let stale = ps.ime.evaluate_drift(late);
        assert_eq!(stale, Err(NoDrift::StaleObservation), "{stale:?}");
        assert_eq!(stale.unwrap_err().basis(), OmissionBasis::Observation);

        // 観測が desired と一致している（乖離の追跡だけが残っている）: ObservationMatchesDesired。
        let mut ps = setup();
        write_open_observation_high(&mut ps, true, 130);
        ps.ime.shadow_model.observations.drift = Some(ImeDrift {
            started_at: std::time::Instant::now(),
        });
        let matched = ps.ime.evaluate_drift(std::time::Instant::now());
        assert_eq!(
            matched,
            Err(NoDrift::ObservationMatchesDesired),
            "{matched:?}"
        );
        assert_eq!(matched.unwrap_err().basis(), OmissionBasis::Observation);
    }

    /// BUG-158: 通過マークの窓が切れても観測が一度も成功しなかったとき（読み取りが失敗し続ける環境）、
    /// 古い明示意図を捨てる（捨てないと `reschedule_ime_refresh` の早期returnでポーリングが止まったままになる）。
    #[test]
    fn mode_key_pass_expiry_drops_intents_when_no_observation_succeeded() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        let window = crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS;
        // 窓の間は捨てない（観測の成功を待つ）。
        assert!(!ps
            .ime
            .drop_intents_for_mode_key_pass_in_scope(140, TickMs(140), scope, true));
        assert_eq!(ps.ime.explicit_intent(), Some(false));
        // 窓が切れたら、観測が成功していなくても捨てる（一度だけ）。
        assert!(ps.ime.drop_intents_for_mode_key_pass_in_scope(
            125 + window,
            TickMs(125 + window),
            scope,
            true
        ));
        assert_eq!(
            ps.ime.explicit_intent(),
            None,
            "意図が残らないのでポーリングが再開する"
        );
        assert!(!ps.ime.drop_intents_for_mode_key_pass_in_scope(
            126 + window,
            TickMs(126 + window),
            scope,
            true
        ));
    }

    /// 観測の成功で既に捨てた通過マークは、窓の終了で再度捨てない（通過より後の明示意図を守る）。
    #[test]
    fn mode_key_pass_expiry_does_nothing_after_successful_invalidation() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        assert!(ps
            .ime
            .invalidate_intents_if_mode_key_pass_live_in_scope(140, TickMs(140), scope));
        dispatch_and_record_explicit_intent(&mut ps, true, 150);
        let window = crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS;
        assert!(!ps.ime.drop_intents_for_mode_key_pass_in_scope(
            125 + window,
            TickMs(125 + window),
            scope,
            true
        ));
        assert_eq!(
            ps.ime.explicit_intent(),
            Some(true),
            "通過より後の意図は残る"
        );
    }

    /// BUG-158追補2: 通過→窓の間の観測は全て時間切れ（観測なし）→窓切れ→最初の成功観測で `desired_open` を揃える。
    /// 揃えた後は通常の drift correction に戻る（2回目は揃えない）。
    #[test]
    fn align_after_expired_pass_aligns_once_on_first_successful_observation() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        let window = crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS;
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        // 窓の間は観測が無い（全て時間切れ）。窓が切れて意図だけ捨てる（BUG-158）。
        assert!(ps.ime.drop_intents_for_mode_key_pass_in_scope(
            125 + window,
            TickMs(125 + window),
            scope,
            true
        ));
        assert!(
            !ps.ime.shadow_model.desired_open(),
            "観測が無いので desired は古いまま"
        );
        // 窓が切れた後の最初の成功観測（実IMEは開）。
        write_open_observation_high(&mut ps, true, 500);
        assert!(ps.align_after_expired_pass_for_test(600, scope));
        assert!(
            ps.ime.shadow_model.desired_open(),
            "最初の成功観測で desired を揃える"
        );
        // 通常の drift correction へ戻る: 2回目は揃えない。
        write_open_observation_high(&mut ps, false, 900);
        assert!(
            !ps.align_after_expired_pass_for_test(1000, scope),
            "通過につき1回だけ"
        );
        assert!(
            ps.ime.shadow_model.desired_open(),
            "2回目の観測では desired を動かさない"
        );
    }

    /// 通過より後に awase 自身が書いた（`record_optimistic`）場合は揃えない（実IMEを信用せず drift correction が訂正する）。
    #[test]
    fn align_after_expired_pass_skips_when_awase_wrote_after_pass() {
        let mut ps = ps_for_test();
        let scope = test_foreground_scope();
        let window = crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS;
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        arm_mode_key_pass_mark_for_test(&mut ps, scope, 125);
        ps.ime.note_awase_write_for_mode_key_pass_in_scope(scope);
        assert!(ps.ime.drop_intents_for_mode_key_pass_in_scope(
            125 + window,
            TickMs(125 + window),
            scope,
            true
        ));
        write_open_observation_high(&mut ps, true, 500);
        assert!(
            !ps.align_after_expired_pass_for_test(600, scope),
            "awase が書いた後は揃えない"
        );
    }

    /// 対象が違えば IntentStore は効かない（ADR-087 INV-24(b) の2段判定、BUG-26 非退行）。
    /// 別ウィンドウへの本物のフォーカス変更では、そのウィンドウ自身の観測に従うべき。
    #[test]
    fn effective_open_intent_store_does_not_leak_to_different_target() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);

        let other_hwnd = HwndId(0x5678);
        dispatch_focus_changed(&mut ps, other_hwnd, 2, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);

        assert!(
            ps.ime.effective_open_at(TickMs(300)),
            "別ウィンドウへの本物のフォーカス変更では、IntentStore は別対象の \
             エントリを漏らさず、その対象の観測（true）に従う"
        );
    }

    /// BUG-148/ADR-186 の回帰テスト: 起動時に既に前面にあるアプリでは、最初のプロセス
    /// 切替（`FocusChanged`）が来なくても `current_focus` が設定され、明示意図が
    /// `IntentStore` に記録される。
    ///
    /// 退行の証拠として「初期フォーカス未設定のままだと `record_explicit_intent` が
    /// 空振りし、壊れた観測1件で effective_open が true に反転する」ことも固定する
    /// （CI の E2E で委譲 SetOpen が全て Unwarranted になった機序）。
    #[test]
    fn initial_focus_hwnd_lets_explicit_intent_be_recorded_before_first_focus_change() {
        // `UserImeSetIntent` はモデルの `last_intent` を書くため、`effective_open` は IntentStore に記録されなくても
        // 直後は明示意図に固定される。IntentStore への記録の有無は、`FocusChanged`（`last_intent` をクリアする）の
        // 後に観測が入ったときの `effective_open` で区別する（`effective_open_survives_focus_change_via_intent_store` と同じ観点）。

        // 初期フォーカス未設定（BUG-148 の状態）: 意図が IntentStore に記録されず、FocusChanged で意図が消えると観測に従う。
        let mut ps = ps_for_test();
        assert_eq!(ps.ime.model().current_focus(), None);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);
        assert!(
            ps.ime.effective_open_at(TickMs(300)),
            "退行の証拠: current_focus=None のときは record_explicit_intent が空振りし、\
             明示 OFF 意図が IntentStore に残らない"
        );

        // 起動時の初期フォーカスを確立した状態: 同じ操作で意図が IntentStore に保持される。
        let mut ps = ps_for_test();
        ps.ime.dispatch_event(
            ImeEvent::InitialFocusScopeEstablished {
                to: TARGET_HWND,
                profile: ImePolicyProfile::TsfNative,
                focus_epoch: 1,
            },
            TickMs(0),
        );
        assert_eq!(ps.ime.model().current_focus(), Some(TARGET_HWND));
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);
        assert!(
            !ps.ime.effective_open_at(TickMs(300)),
            "初期フォーカス確立後は明示 OFF 意図が IntentStore に記録され、\
             open_warrant Step 1 の根拠になる"
        );
    }

    /// OFF 意図の TTL 超過後は IntentStore もフォールバックする（無期限固着はしない）。
    #[test]
    fn effective_open_intent_store_entry_expires_after_ttl() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 0);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 0);
        dispatch_conv_open_inference(&mut ps, true, 0);

        let off_ttl = crate::tuning::EXPLICIT_OFF_INTENT_TTL_MS;
        // まだ TTL 内: IntentStore が効いて false を維持。
        assert!(!ps.ime.effective_open_at(TickMs(off_ttl)));

        // TTL 超過後に再度観測を読む（IntentStore.record は行われていないので
        // エントリ自体は動かない、現在時刻だけ進める）。
        dispatch_conv_open_inference(&mut ps, true, off_ttl + 1);
        assert!(
            ps.ime.effective_open_at(TickMs(off_ttl + 1)),
            "OFF 意図が TTL を超えたら IntentStore は無期限固着せず、\
             観測ベースの effective_open() にフォールバックする"
        );
    }

    /// PanicReset は同一対象の古い IntentStore エントリより優先される
    /// （安全弁が古い明示意図に負けてはならない、時系列比較の余地なく常に最新の決定）。
    #[test]
    fn effective_open_panic_reset_overrides_stale_intent_store_entry() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 0);
        assert!(!ps.ime.effective_open_at(TickMs(0)));

        ps.ime.apply_panic_reset(TickMs(100));

        assert!(
            ps.ime.effective_open_at(TickMs(100)),
            "PanicReset は desired_open=true に戻し、IntentStore の古い OFF \
             エントリを無効化するため、effective_open() は true になる"
        );
    }

    /// 修正1b 回帰: 生の `dispatch_event(UserImeSetIntent)` だけでは IntentStore に
    /// 記録されない（`record_explicit_intent` を経由しない限り）。v1 のままだと
    /// `EngineSync::DirectInput`（ADR-185で撤去済み）（conv 由来、`handle_engine_set_open` 経由で
    /// `UserImeSetIntent{Command}` を dispatch する）が壊れた conv 読み1件を
    /// FocusChanged を生き延びる偽の明示意図として永続化してしまっていた
    /// （pre-mortem #1 角度2）。
    #[test]
    fn dispatch_event_alone_does_not_record_intent_store_entry() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: false,
                source: UserIntentSource::Command,
            },
            TickMs(100),
        );
        assert!(
            !ps.ime.model().desired_open(),
            "belief (desired_open) はこれまでどおり書かれる"
        );

        // 同一対象への FocusChanged が last_intent をクリアする。
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);

        assert!(
            ps.ime.effective_open_at(TickMs(300)),
            "record_explicit_intent を経由しない dispatch_event だけでは \
             IntentStore に何も残らないため、FocusChanged 後は通常どおり \
             観測（conv, true）にフォールバックする"
        );
    }

    /// 修正1b 正常系: `write_sync_key`/`write_physical_key` は実ユーザー操作として
    /// IntentStore に記録し、FocusChanged 後も維持される。
    #[test]
    fn write_sync_key_records_intent_store_entry_surviving_focus_change() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_sync_key(sync_key_witness(), false, TickMs(100));
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);
        assert!(
            !ps.ime.effective_open_at(TickMs(300)),
            "write_sync_key の明示 OFF は IntentStore に記録され、\
             FocusChanged をまたいで維持される"
        );
    }

    #[test]
    fn write_physical_key_records_intent_store_entry_surviving_focus_change() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_physical_key(physical_key_witness(), false, TickMs(100));
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        dispatch_conv_open_inference(&mut ps, true, 300);
        assert!(
            !ps.ime.effective_open_at(TickMs(300)),
            "write_physical_key の明示 OFF は IntentStore に記録され、\
             FocusChanged をまたいで維持される"
        );
    }

    /// 修正2a (i): キャッシュより新しい明示意図は `apply_hwnd_cache_restore` で
    /// 消えない（BUG-57 型: フォーカス滞在 100ms 未満だと退場時の cache 保存が
    /// スキップされ、古いキャッシュが残ったまま復帰することがある）。
    #[test]
    fn apply_hwnd_cache_restore_keeps_intent_newer_than_cache() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_sync_key(sync_key_witness(), false, TickMs(500));
        ps.ime.apply_hwnd_cache_restore(
            Some(crate::focus::hwnd_cache::HwndImeSnapshot {
                ime_on: true,
                input_mode: InputModeState::ObservedRomaji,
                recorded_ms: 100,
                from_explicit_off_intent: false,
                hwnd: 0,
            }),
            TickMs(600),
        );
        assert!(
            !ps.ime.effective_open_at(TickMs(600)),
            "キャッシュ(recorded_ms=100)より新しい明示意図(recorded_at_ms=500)は \
             cache restore で消えず、effective_open() は意図側(false)を返す"
        );
    }

    /// 修正2a (ii): キャッシュの方が新しい（または同時刻）場合は、意図を除去して
    /// キャッシュ復元を優先する（v1 と同じ「最新の決定が勝つ」原則）。
    #[test]
    fn apply_hwnd_cache_restore_discards_intent_older_than_cache() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_sync_key(sync_key_witness(), false, TickMs(100));
        ps.ime.apply_hwnd_cache_restore(
            Some(crate::focus::hwnd_cache::HwndImeSnapshot {
                ime_on: true,
                input_mode: InputModeState::ObservedRomaji,
                recorded_ms: 500,
                from_explicit_off_intent: false,
                hwnd: 0,
            }),
            TickMs(600),
        );
        assert!(
            ps.ime.effective_open_at(TickMs(600)),
            "キャッシュ(recorded_ms=500)より古い意図(recorded_at_ms=100)は \
             cache restore で無効化され、effective_open() はキャッシュ値(true)を返す"
        );
    }

    /// 修正2b: 有効な IntentStore エントリがある間、`reset_stale_ime_on_for_imm_broken`
    /// （BUG-16 系 safety-net）は `HeuristicDefault` を書かずに温存する。
    /// 「観測ゼロの推測が明示意図に勝つ」逆転を避ける（pre-mortem #2）。
    #[test]
    fn reset_stale_ime_on_for_imm_broken_preserves_valid_intent_store_entry() {
        let mut ps = ps_for_test();
        ps.ime.belief.set_japanese_ime(true);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime
            .write_sync_key(sync_key_witness(), false, TickMs(100));
        // 同一対象への FocusChanged が last_intent と observations をクリアする
        // （safety-net の第一ガードが素通りする状態を作る）。
        dispatch_focus_changed(&mut ps, TARGET_HWND, 2, 200);
        assert!(!ps.ime.effective_open_at(TickMs(200)));

        ps.ime
            .reset_stale_ime_on_for_imm_broken(ImePolicyProfile::Imm32Unavailable, TickMs(300));

        assert!(
            !ps.ime.effective_open_at(TickMs(300)),
            "IntentStore に有効な OFF エントリがある間は HeuristicDefault(ON) が \
             書かれず、effective_open() は false のまま"
        );
    }

    // ── ADR-158 TF1: ObservationSource の journal 記録経路 ─────────────────
    //
    // ADR-159段階0の当初計画は「JournalEntryに新しいバリアントを1〜2個追加する」
    // だったが、着手時に確認したところ`ImeEvent::InputModeObserved`が既に
    // `source: ObservationSource`をフィールドとして持ち、`dispatch_event`が
    // 無条件で全ImeEventを`JournalEntry::ImeEvent`として記録している（単一の
    // 合流点、上記`journal.record`呼び出し参照）ため、11バリアントすべてが
    // 新しい機構なしで既にjournal化されていると判明した。このテストはその
    // 事実を固定する回帰テストであり、将来`dispatch_event`の記録経路が
    // 分岐・迂回された場合に検出する。

    /// `InputModeObserved`を`dispatch_event`した場合、`ObservationSource`の値が
    /// 欠落・置換されずにそのままjournalへ記録されることを確認する
    /// （11バリアントのうち代表的な3つで検証、新規JournalEntryバリアントは不要）。
    #[test]
    fn dispatch_event_journals_observation_source_without_new_journal_entry_variant() {
        for source in [
            ObservationSource::Tsf,
            ObservationSource::GjiIoInference,
            ObservationSource::HeuristicDefault,
        ] {
            let mut ps = ps_for_test();
            ps.ime.dispatch_event(
                ImeEvent::InputModeObserved {
                    mode: InputModeState::ObservedKana,
                    source,
                    confidence: ObservationConfidence::Medium,
                },
                TickMs(0),
            );
            let json = ps
                .ime
                .journal
                .to_json()
                .expect("journal to_json should succeed for a single recorded entry");
            assert!(
                json.contains("InputModeObserved"),
                "source={source:?}: journalにInputModeObservedエントリが記録されていない: {json}"
            );
            assert!(
                json.contains(&format!("{source:?}")),
                "source={source:?}: journalにObservationSourceの値が記録されていない: {json}"
            );
        }
    }

    /// W-c: `dispatch_event` が `record_at` の `EventTime`（`seq` と、呼び出し側が渡した `tick_ms`）を
    /// journal の `ImeEvent` にそのまま載せる配線の検査（組み立てた値を記録するだけの
    /// `journal::tests` では配線が見えない）。
    #[test]
    fn dispatch_event_journals_event_time_seq_and_tick_ms() {
        let mut ps = ps_for_test();
        // event_log だけを先に 3 つ進める（journal には載らない）。`ImeEventLog` と
        // `UnifiedJournal` の seq はどちらも 0 始まりなので、揃ったままだと
        // 「journal 自身の seq を event_seq に載せる」取り違えを検出できない。
        let now = ps.ime.clock.now_instant();
        for _ in 0..3 {
            ps.ime
                .event_log
                .record_at(&ImeEvent::PanicReset { target: true }, TickMs(1), now);
        }
        let seq0 = ps.ime.event_log.next_seq();
        assert_eq!(seq0, 3);
        ps.ime
            .dispatch_event(ImeEvent::PanicReset { target: true }, TickMs(111));
        ps.ime
            .dispatch_event(ImeEvent::PanicReset { target: false }, TickMs(222));

        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&ps.ime.journal.to_json().unwrap()).unwrap();
        let ime_events: Vec<&serde_json::Value> = rows
            .iter()
            .map(|r| &r["entry"])
            .filter(|e| e["type"].as_str() == Some("ImeEvent"))
            .collect();
        assert_eq!(
            ime_events.len(),
            2,
            "ImeEvent の記録が 2 件でない: {rows:?}"
        );
        assert_eq!(ime_events[0]["event_seq"].as_u64(), Some(seq0));
        assert_eq!(ime_events[0]["tick_ms"].as_u64(), Some(111));
        assert_eq!(ime_events[1]["event_seq"].as_u64(), Some(seq0 + 1));
        assert_eq!(ime_events[1]["tick_ms"].as_u64(), Some(222));
        // dispatch 1 回につき record_at がちょうど 1 回（配線ではなく採番回数の確認）。
        assert_eq!(ps.ime.event_log.next_seq(), seq0 + 2);
    }

    // ── ADR-188: 直接観測の窓（基準値なし）──

    fn direct_follow(
        open: Option<bool>,
        eisu: Option<bool>,
    ) -> crate::state::external_change_watch::DirectFollow {
        crate::state::external_change_watch::DirectFollow { open, eisu }
    }

    /// R1: 明示 ON の意図が残ったまま、直接観測の窓の中で閉じた実状態を読むと、意図を捨てて belief が閉になる
    /// （意図は観測より優先されるので、`ObserverPoll` だけでは Engine が OFF にならない）。窓は閉じず、後から実状態が
    /// 開に戻ればそれにも追随する（基準値が無いので古い基準値による取りこぼし・逆追随が起きない）。
    #[test]
    fn follow_direct_read_closes_belief_with_explicit_intent_and_keeps_window() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime
            .record_confirmed_in_scope(true, 90, test_foreground_scope());
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                1032,
                TickMs(1032),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            Some(direct_follow(Some(false), None))
        );
        assert!(!ps.ime.effective_open_at(TickMs(1040)));
        assert!(ps.ime.explicit_intent().is_none());
        assert_eq!(ps.ime.last_external_change_ms(), 1032);
        // 窓は閉じない。同じ読みの繰り返しでは何も起きない。
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                1090,
                TickMs(1090),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            None
        );
        // 後から実状態が開に戻れば、それにも追随する。
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(25),
                1150,
                TickMs(1150),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            Some(direct_follow(Some(true), None))
        );
        assert!(ps.ime.effective_open_at(TickMs(1160)));
    }

    /// R2: 英数かどうかは NATIVE ビットだけで決める。ROMAN ビットが無い `conv=9`(実測でローマ字入力のまま 300ms 続いた値)
    /// では英数にしない。`conv=16`(NATIVE なし)で英数へ、`conv=25` でかな(ローマ字想定)へ戻る。
    #[test]
    fn follow_direct_read_decides_eisu_by_native_bit_only() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        let read = |ps: &mut PlatformState, conv: u32, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(conv),
                t,
                TickMs(t),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope(),
            )
        };
        assert_eq!(
            read(&mut ps, 9, 1032),
            None,
            "ROMAN なしの conv=9 は英数ではない"
        );
        assert_ne!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        assert_eq!(
            read(&mut ps, 16, 1100),
            Some(direct_follow(None, Some(true)))
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        assert_eq!(
            read(&mut ps, 25, 1160),
            Some(direct_follow(None, Some(false)))
        );
        assert!(matches!(
            ps.ime.input_mode(),
            InputModeState::AssumedRomaji { .. }
        ));
    }

    /// issue #948(BUG-240): GJI × 読めない窓(Chrome・Edge)で英数を押した直後の直接観測の英数の読みは、旧の belief だけでなく
    /// 候補 Z(Engine が読む)の入力モードも英数にする。IMM 系の写像(読めない窓では捨てる)を通すと Z はかなのまま残り、
    /// `asdf` が「うしてけ」になった。開閉の軸は Z へ写さない(ADR-282 §4.4 の信頼表)。
    #[test]
    fn follow_direct_read_moves_scope_belief_mode_in_unreadable_window() {
        use crate::state::scope_belief::{kana_on, WindowFacts};
        const UNREADABLE: WindowFacts = WindowFacts {
            imm_trusted: false,
            inherit_open_on_entry: false,
            new_thread: false,
            on_lean: true,
        };
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.scope_shadow_focus(7, UNREADABLE, TickMs(0));
        ps.ime.scope_shadow_end_focus(TickMs(0));
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        let z = ps.ime.scope_shadow_view();
        assert!(kana_on(z.open, z.input_mode), "前提: Z は開・かな");
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        let read = |ps: &mut PlatformState, open: bool, conv: u32, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(open),
                Some(conv),
                t,
                TickMs(t),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope(),
            )
        };
        assert_eq!(
            read(&mut ps, true, 16, 1025),
            Some(direct_follow(None, Some(true)))
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        let z = ps.ime.scope_shadow_view();
        assert_eq!(
            z.input_mode,
            InputModeState::ObservedEisu,
            "Z も英数に追随する(Engine が親指シフトを止める)"
        );
        assert!(!kana_on(z.open, z.input_mode));
        assert_eq!(
            read(&mut ps, true, 25, 1100),
            Some(direct_follow(None, Some(false)))
        );
        let z = ps.ime.scope_shadow_view();
        assert!(
            kana_on(z.open, z.input_mode),
            "かなへ戻った読みにも追随する"
        );
    }

    /// ADR-244 D4: MS-IME 本体は英数の軸（と「閉→開」の開閉）だけを採る。閉の読み（「開いているのに 0」の型を含む）では belief の開閉を
    /// 動かさず、トグル中（`ObservedEisu`）の NATIVE の読みでは英数を外す（BUG-186）。
    #[test]
    fn follow_direct_read_for_ms_ime_native_follows_only_the_eisu_axis() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        let read = |ps: &mut PlatformState, open: bool, conv: u32, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(open),
                Some(conv),
                t,
                TickMs(t),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope(),
            )
        };
        // 半角英数を読んだら英数を採る(軸の絞り込みは英数を妨げない)。
        assert_eq!(
            read(&mut ps, true, 16, 1032),
            Some(direct_follow(None, Some(true)))
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        // 閉の読みでは開閉の軸を採らない（belief は開のまま）。
        assert_eq!(read(&mut ps, false, 0, 1100), None);
        assert!(ps.ime.effective_open_at(TickMs(1110)));
        // かなへ戻った(NATIVE)読みで英数を外す。
        assert_eq!(
            read(&mut ps, true, 25, 1160),
            Some(direct_follow(None, Some(false)))
        );
        assert!(matches!(
            ps.ime.input_mode(),
            InputModeState::AssumedRomaji { .. }
        ));
    }

    /// BUG-241（issue #949）: 半角英数トグル中に、ADR-244 D3 の直接観測（MS-IME 本体・読めない窓）でかなへ追随したら、
    /// Engine が読む候補Z（`general.belief_v2`）もかなへ戻ること。
    ///
    /// 修正前は失敗する: 追随が書く `InputModeObserved{ConvBitsInference}` は IMM 系の源で、候補Z は読めない窓
    /// （`imm_trusted=false`）ではそれを捨てる（`scope_belief.rs::evolve` の `imm_family && !facts.imm_trusted`）。直接観測の
    /// 追随は `direct_mode_key_watch_kind_for` が Imm32Unavailable の窓だけに限るので、この棄却は毎回起きる。旧 belief は
    /// かなへ戻るのに Z は `eisu`（`z-explicit`）のまま残り、Engine が `Inactive(NotRomajiInput)` で固まった
    /// （Outlook `_WwG`）。issue #948（GJI × Chrome、英数の読みを Z が捨てる）と同じ棄却条件。
    /// ADR-294: 回復キーの内側の回復は、この窓に残る閉の明示意図（IntentStore、`effective_open()` で優先される）を消し、
    /// 旧の belief を開・かなにする（消さないと TTL の間 IntentStore の閉が勝って Engine が戻らない）。開の明示意図は残す。
    #[test]
    fn adr294_recovery_belief_drops_a_closed_intent_store_row_and_keeps_an_open_one() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, BASE_TICK);
        dispatch_and_record_explicit_intent(&mut ps, false, BASE_TICK + 10);
        assert!(!ps.ime.effective_open(), "前提: 閉の明示意図");
        ps.ime.apply_recovery_belief(
            TickMs(BASE_TICK + 20),
            crate::state::recovery_key::RecoveryBeliefWrite {
                open: true,
                overwrite_mode: true,
                ime_write: true,
            },
        );
        assert!(ps.ime.effective_open());
        assert!(ps.ime.input_mode().is_romaji_capable());
        assert!(ps
            .ime
            .intent_store
            .lookup(TARGET_HWND, TickMs(BASE_TICK + 20))
            .is_none());

        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, BASE_TICK);
        dispatch_and_record_explicit_intent(&mut ps, true, BASE_TICK + 10);
        ps.ime.apply_recovery_belief(
            TickMs(BASE_TICK + 20),
            crate::state::recovery_key::RecoveryBeliefWrite {
                open: true,
                overwrite_mode: true,
                ime_write: true,
            },
        );
        assert!(
            ps.ime
                .intent_store
                .lookup(TARGET_HWND, TickMs(BASE_TICK + 20))
                .is_some_and(|r| r.open),
            "開の明示意図は授権に効くので残す"
        );
    }

    /// ADR-294 決定9(PR #969 のレビュー 推奨2): 閉じる方向の回復キー(Ctrl+無変換)は、この窓の IntentStore に残る開の明示意図
    /// (chord フィルタで Engine の閉が IntentStore に記録されなかった場合など)を消し、`effective_open()` を偽にする(IntentStore の
    /// 行は `effective_open()` で優先されるので、残すと閉の明示操作が効かない)。閉の明示意図は残す。
    #[test]
    fn adr294_close_recovery_drops_an_open_intent_store_row() {
        let close = crate::state::recovery_key::RecoveryBeliefWrite {
            open: false,
            overwrite_mode: false,
            ime_write: true,
        };
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, BASE_TICK);
        dispatch_and_record_explicit_intent(&mut ps, true, BASE_TICK + 10);
        assert!(ps.ime.effective_open(), "前提: 開の明示意図");
        ps.ime.apply_recovery_belief(TickMs(BASE_TICK + 20), close);
        assert!(
            !ps.ime.effective_open(),
            "開の IntentStore の行を消し、閉の明示操作が効く"
        );
        assert!(ps
            .ime
            .intent_store
            .lookup(TARGET_HWND, TickMs(BASE_TICK + 20))
            .is_none());

        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, BASE_TICK);
        dispatch_and_record_explicit_intent(&mut ps, false, BASE_TICK + 10);
        ps.ime.apply_recovery_belief(TickMs(BASE_TICK + 20), close);
        assert!(!ps.ime.effective_open());
        assert!(
            ps.ime
                .intent_store
                .lookup(TARGET_HWND, TickMs(BASE_TICK + 20))
                .is_some_and(|r| !r.open),
            "閉の明示意図は残す"
        );
    }

    #[test]
    fn bug241_direct_follow_to_kana_reaches_engine_belief_z_in_unreadable_window() {
        use crate::state::ime_event::{InputModeApplyResult, InputModeApplyStrategy};
        use crate::state::ime_kind::ImeKindId;
        use crate::state::scope_belief::{mode_class_of, ModeClass, WindowFacts};
        let mut ps = ps_for_test();
        ps.ime.set_engine_belief_z(true);
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        // Outlook の `_WwG`（学習で Imm32Unavailable へ降格済み）: IMM 系の観測を反証に使えない窓。
        ps.ime.scope_shadow_focus(
            TARGET_HWND.0 as u64,
            WindowFacts {
                imm_trusted: false,
                inherit_open_on_entry: false,
                new_thread: false,
                on_lean: true,
            },
            TickMs(0),
        );
        ps.ime.scope_shadow_end_focus(TickMs(0));
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        // 左 Shift 単独タップ → 半角英数トグル ON（`kp_shift_conv_guard_key_up` と同じ事象）。
        ps.ime.dispatch_event(
            ImeEvent::InputModeApplied {
                mode: InputModeState::ObservedEisu,
                strategy: InputModeApplyStrategy::UserHalfWidthAlnumToggle,
                result: InputModeApplyResult::Applied,
            },
            TickMs(200),
        );
        assert_eq!(
            ps.ime.engine_belief().input_mode,
            InputModeState::ObservedEisu,
            "前提: トグル ON で Z が英数になる"
        );
        // 無変換の通過で直接観測の窓を開き、窓の中で NATIVE（conv=25）を読む。
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(25),
                1108,
                TickMs(1108),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope(),
            ),
            Some(direct_follow(None, Some(false)))
        );
        assert!(
            ps.ime.input_mode().is_romaji_capable(),
            "旧 belief はかなへ追随する"
        );
        let z = ps.ime.engine_belief();
        assert!(z.open, "開閉は変えない");
        assert_eq!(
            mode_class_of(z.input_mode),
            Some(ModeClass::Kana),
            "BUG-241: Z もかな（romaji-capable）へ戻ること。英数のままだと Engine が非活性で固まる: {:?}",
            z.input_mode
        );
    }

    /// ADR-244 D4 の方向限定の緩和: MS-IME 本体でも「閉→開」は開閉の軸を採る。Custom 表に予測の無いコードを持つと、
    /// 直接入力 → 変換/無変換で IME は開くのに Engine が OFF のまま残った（run 38059015712、`sc-b254-custom-unpred-*`）。
    /// 明示 OFF の意図が残っていても、ADR-205/188 と同じ 3 副作用（ObserverPoll → 意図の削除 → desired の揃え）で開へ追随する。
    /// 「開→閉」は従来どおり採らない（「開いているのに 0」の誤読の向き、ADR-205）。
    #[test]
    fn follow_direct_read_for_ms_ime_native_follows_closed_to_open_only() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        assert!(!ps.ime.effective_open_at(TickMs(200)));
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        let read = |ps: &mut PlatformState, open: bool, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(open),
                Some(25),
                t,
                TickMs(t),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope(),
            )
        };
        // 閉→開: 開閉の軸を採る。
        assert_eq!(
            read(&mut ps, true, 1032),
            Some(direct_follow(Some(true), None))
        );
        assert!(ps.ime.effective_open_at(TickMs(1040)));
        assert!(
            ps.ime.explicit_intent().is_none(),
            "明示 OFF の意図は捨てる"
        );
        assert_eq!(ps.ime.last_external_change_ms(), 1032);
        // 開→閉: 採らない（belief は開のまま）。
        assert_eq!(read(&mut ps, false, 1100), None);
        assert!(ps.ime.effective_open_at(TickMs(1110)));
    }

    /// R3 × 閉→開（MS-IME 本体）: awase 自身が窓の arm 以後に IME へ書いた（例: 閉じる書き込み）後は、MS-IME が処理する前の
    /// 「開」の読みで belief を開へ逆戻ししない。新しい物理キー（再 arm）の後の読みは採る。
    #[test]
    fn follow_direct_read_for_ms_ime_native_closed_to_open_ignores_reads_after_awase_wrote() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime.note_explicit_ime_action(TickMs(1010));
        let read = |ps: &mut PlatformState, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(25),
                t,
                TickMs(t),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope(),
            )
        };
        assert_eq!(read(&mut ps, 1032), None);
        assert!(!ps.ime.effective_open_at(TickMs(1040)));
        assert!(ps.ime.explicit_intent().is_some(), "意図は残る");
        ps.ime.arm_direct_external_change_watch_in_scope(
            1200,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(read(&mut ps, 1232), Some(direct_follow(Some(true), None)));
        assert!(ps.ime.effective_open_at(TickMs(1240)));
    }

    /// R3: awase 自身が窓の最後の arm 以後に IME へ書いたら、GJI の処理前の読みで belief を逆戻ししない。
    #[test]
    fn follow_direct_read_ignores_reads_after_awase_wrote() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime.note_explicit_ime_action(TickMs(1010));
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                1032,
                TickMs(1032),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            None
        );
        assert!(ps.ime.explicit_intent().is_some(), "意図は残る");
        // 新しい物理キー(再 arm)の後の読みは採る。
        ps.ime.arm_direct_external_change_watch_in_scope(
            1200,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                1232,
                TickMs(1232),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            Some(direct_follow(Some(false), None))
        );
    }

    /// ADR-244 D6(R3): MS-IME 本体でも、トグル開始など awase 自身が窓の arm 以後に IME へ書いたら、その後の NATIVE の読み
    /// (処理前の古い状態でありうる)では英数を外さない。新しい物理キー(再 arm)の後の読みは採る。
    #[test]
    fn follow_direct_read_for_ms_ime_native_ignores_reads_after_awase_wrote() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        // トグル開始の前: belief を英数にする(窓の読みが英数)。
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                1010,
                TickMs(1010),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope()
            ),
            Some(direct_follow(None, Some(true)))
        );
        // awase がトグル開始で IME へ書いた(`note_explicit_ime_action`)。以後の NATIVE の読みは採らない。
        ps.ime.note_explicit_ime_action(TickMs(1020));
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(25),
                1032,
                TickMs(1032),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope()
            ),
            None
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        // 新しい物理キー(再 arm)の後の NATIVE の読みは採る。
        ps.ime.arm_direct_external_change_watch_in_scope(
            1200,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(25),
                1232,
                TickMs(1232),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope()
            ),
            Some(direct_follow(None, Some(false)))
        );
    }

    // ── ADR-256（BUG-199）: 窓の arm より前の、まだ届いていない awase 自身の書き込み ──

    /// ADR-256 のテスト用: GJI の窓で、開閉 `open`・conv 25 の読みを時刻 `t` に照合する。
    fn read_gji_direct(
        ps: &mut PlatformState,
        open: Option<bool>,
        t: u64,
    ) -> Option<crate::state::external_change_watch::DirectFollow> {
        ps.ime.follow_direct_read_in_scope(
            open,
            Some(25),
            t,
            TickMs(t),
            follow_fence(),
            crate::state::ime_kind::ImeKindId::Gji,
            test_foreground_scope(),
        )
    }

    /// BUG-199 の再現: 物理 Ctrl+無変換で awase が OFF を SendInput で書き（`Applied`、arm の 90ms 前）、役割の無いキーで窓が開く。
    /// GJI の処理が窓より遅いと窓内は処理前の「開」を読み続けるが、意図（OFF）を捨てず belief は閉のまま。閉を読んだら保持が解け、
    /// その後の外部の変化（開）には追随する。
    #[test]
    fn follow_direct_read_holds_stale_reads_until_the_awase_write_is_confirmed() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 900);
        ps.ime.record_ime_apply_result_in_scope(
            false,
            awase::platform::ImeOpenOutcome::Applied,
            None,
            910,
            test_foreground_scope(),
        );
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Admitted,
            test_foreground_scope(),
        );
        for t in [1032, 1090, 1150, 1274] {
            assert_eq!(read_gji_direct(&mut ps, Some(true), t), None, "t={t}");
            assert!(!ps.ime.effective_open_at(TickMs(t + 1)), "t={t}");
            assert_eq!(ps.ime.explicit_intent(), Some(false), "意図は残る t={t}");
        }
        assert_eq!(read_gji_direct(&mut ps, None, 1280), None);
        // awase の書き込みが届いた（閉を読んだ）。belief と同じなので追随するものは無いが、保持は解ける。
        assert_eq!(read_gji_direct(&mut ps, Some(false), 1285), None);
        // 以後は従来どおり、窓内の外部の変化へ追随する。
        assert_eq!(
            read_gji_direct(&mut ps, Some(true), 1295),
            Some(direct_follow(Some(true), None))
        );
        assert!(ps.ime.effective_open_at(TickMs(1296)));
    }

    /// 所有者決定（役割のないキーに限定）: 窓を開いたキーが IME の役割を持ちうる（`KeyHasFunction`・`Unknown`・`Modified`）なら、
    /// arm の直前の awase の書き込みを引き継がず、最初の食い違う読み（利用者がそのキーで開いた）に追随する（逆向きの筋書き）。
    #[test]
    fn follow_direct_read_does_not_hold_when_the_arming_key_may_change_the_ime() {
        use crate::state::external_change_watch::HoldAdmission;
        for hold in [
            HoldAdmission::KeyHasFunction,
            HoldAdmission::Unknown,
            HoldAdmission::Modified,
        ] {
            let mut ps = ps_for_test();
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            dispatch_and_record_explicit_intent(&mut ps, false, 900);
            ps.ime.record_ime_apply_result_in_scope(
                false,
                awase::platform::ImeOpenOutcome::Applied,
                None,
                910,
                test_foreground_scope(),
            );
            ps.ime
                .arm_direct_external_change_watch_in_scope(1000, hold, test_foreground_scope());
            assert_eq!(
                read_gji_direct(&mut ps, Some(true), 1032),
                Some(direct_follow(Some(true), None)),
                "{hold:?}"
            );
        }
    }

    /// 対照: awase の書き込みが無ければ（従来どおり）最初の食い違う読みで追随する。
    #[test]
    fn follow_direct_read_without_awase_write_follows_the_first_read() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 900);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            read_gji_direct(&mut ps, Some(true), 1032),
            Some(direct_follow(Some(true), None))
        );
        assert!(ps.ime.explicit_intent().is_none());
    }

    /// 引き継がないもの: ImmCross の書き込み（`AppliedWithoutSendInput`、同期的に IMM の状態を変える）、書き込みから窓の長さ以上
    /// たった書き込み、arm の前に同じ値を読んで確かめた書き込み。いずれも最初の食い違う読みで追随する。
    #[test]
    fn follow_direct_read_does_not_hold_for_sync_stale_or_confirmed_writes() {
        let window = crate::tuning::MODE_KEY_PASS_MARK_WINDOW_MS;
        for (outcome, write_at, confirm_before_arm) in [
            (
                awase::platform::ImeOpenOutcome::AppliedWithoutSendInput,
                910,
                false,
            ),
            (
                awase::platform::ImeOpenOutcome::Applied,
                1000 - window,
                false,
            ),
            (awase::platform::ImeOpenOutcome::Applied, 910, true),
        ] {
            let mut ps = ps_for_test();
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            dispatch_and_record_explicit_intent(&mut ps, false, 600);
            ps.ime.record_ime_apply_result_in_scope(
                false,
                outcome,
                None,
                write_at,
                test_foreground_scope(),
            );
            if confirm_before_arm {
                // 窓の外の読み（窓が無いので追随はしない）で書き込みを確かめる。
                assert_eq!(read_gji_direct(&mut ps, Some(false), 940), None);
            }
            ps.ime.arm_direct_external_change_watch_in_scope(
                1000,
                crate::state::external_change_watch::HoldAdmission::Admitted,
                test_foreground_scope(),
            );
            assert_eq!(
                read_gji_direct(&mut ps, Some(true), 1032),
                Some(direct_follow(Some(true), None)),
                "outcome={outcome:?} write_at={write_at} confirm_before_arm={confirm_before_arm}"
            );
        }
    }

    /// レビュー S3: 書き込みの後に同じ前景窓の中でフォーカス hwnd が移ったら、控えを捨てて保持しない（移った先の読みを採る）。
    #[test]
    fn follow_direct_read_drops_the_awase_write_on_focus_hwnd_update() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, false, 900);
        ps.ime.record_ime_apply_result_in_scope(
            false,
            awase::platform::ImeOpenOutcome::Applied,
            None,
            910,
            test_foreground_scope(),
        );
        ps.ime.dispatch_event(
            ImeEvent::FocusHwndUpdated {
                hwnd: HwndId(0x5678),
            },
            TickMs(950),
        );
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Admitted,
            test_foreground_scope(),
        );
        assert_eq!(
            read_gji_direct(&mut ps, Some(true), 1032),
            Some(direct_follow(Some(true), None))
        );
    }

    /// 窓が無い・基準値方式(ADR-205)の窓・スコープ違い・窓切れでは、直接観測の追随をしない。
    #[test]
    fn follow_direct_read_requires_a_live_direct_window_in_scope() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        let follow = |ps: &mut PlatformState, t: u64, scope| {
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                t,
                TickMs(t),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                scope,
            )
        };
        assert_eq!(
            follow(&mut ps, 1032, test_foreground_scope()),
            None,
            "窓なし"
        );
        ps.ime
            .arm_external_change_watch_in_scope(1000, test_foreground_scope());
        assert_eq!(
            follow(&mut ps, 1032, test_foreground_scope()),
            None,
            "基準値方式の窓では直接観測しない"
        );
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        let other = crate::state::foreground_scope::ForegroundScope {
            pid: 43,
            hwnd: 0x9999,
        };
        assert_eq!(follow(&mut ps, 1032, other), None, "スコープ違い");
        assert_eq!(
            follow(&mut ps, 1040, test_foreground_scope()),
            None,
            "スコープ違いで窓は破棄済み"
        );
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        dispatch_and_record_explicit_intent(&mut ps, true, 100);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            follow(&mut ps, 1000 + 301, test_foreground_scope()),
            None,
            "窓切れ"
        );
    }

    /// 打鍵時点の予測がこの打鍵に付いているときは、窓内の（処理前かもしれない）読みで予測を覆さない。
    /// 実測: MS-IME プリセットの 変換(OFF→ON)は IME の処理が窓より遅く、読みが 250ms まで閉のまま。それで追随すると
    /// `[key-effect-miss]` を起こして Engine が OFF のままになり、PASS だったケースが RECOVER になった。
    #[test]
    fn follow_direct_read_defers_to_a_key_effect_prediction_made_after_arm() {
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        // 打鍵(arm)の直後に、開く予測が付く（ADR-260: 軸は `apply_key_effect_prediction` が記録する。開閉の軸）。
        ps.ime
            .apply_key_effect_prediction(predicted(Some(true), None), TickMs(1001));
        assert!(ps.ime.effective_open_at(TickMs(1002)), "予測で belief は開");
        for t in [1032u64, 1094, 1156, 1250] {
            assert_eq!(
                ps.ime.follow_direct_read_in_scope(
                    Some(false),
                    Some(25),
                    t,
                    TickMs(t),
                    follow_fence(),
                    crate::state::ime_kind::ImeKindId::Gji,
                    test_foreground_scope()
                ),
                None,
                "t={t}: 処理前の閉の読みで予測を覆さない"
            );
        }
        assert!(ps.ime.effective_open_at(TickMs(1260)));
        // 予測が無い打鍵(新しい物理キーで再 arm し、予測より後の arm)なら採る。
        ps.ime.arm_direct_external_change_watch_in_scope(
            1400,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(false),
                Some(25),
                1432,
                TickMs(1432),
                follow_fence(),
                crate::state::ime_kind::ImeKindId::Gji,
                test_foreground_scope()
            ),
            Some(direct_follow(Some(false), None))
        );
    }
    /// 今回の打鍵の予測（`apply_key_effect_prediction` へ渡す）。開閉・入力モードの予測と、変わらない追跡。
    fn predicted(
        open: Option<bool>,
        mode: Option<InputModeState>,
    ) -> crate::state::key_effect_predictor::Prediction {
        crate::state::key_effect_predictor::Prediction {
            effect: crate::state::key_effect_predictor::PredictedEffect { open, mode },
            track: crate::state::key_effect_predictor::KeyTrack::default(),
        }
    }

    fn kana() -> InputModeState {
        InputModeState::AssumedRomaji {
            reason: awase::engine::AssumedReason::KeyEffectPrediction,
        }
    }

    /// ADR-260 決定2（B3）: 開閉だけを予測した打鍵（閉→開の英数）の後も、英数の軸の読みは採る（予測を持たない軸）。
    /// 実 Chrome の `tog:open`（belief が OFF、実 IME は開で、英数でトグルして半角英数）の機序。
    #[test]
    fn follow_direct_read_gji_takes_the_axis_the_press_did_not_predict() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime
            .apply_key_effect_prediction(predicted(Some(true), None), TickMs(1001));
        // 開いた belief に、実機は半角英数(conv 0x10)の読み。開閉の軸は予測済みなので捨て、英数の軸は採る。
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                1032,
                TickMs(1032),
                follow_fence(),
                ImeKindId::Gji,
                test_foreground_scope()
            ),
            Some(direct_follow(None, Some(true)))
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
    }

    /// ADR-260 決定2: 入力モードを予測した打鍵では、英数の軸の読みを捨てる（予測を古い読みで覆さない。追記6）。
    #[test]
    fn follow_direct_read_gji_drops_the_axis_the_press_predicted() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime
            .apply_key_effect_prediction(predicted(None, Some(kana())), TickMs(1001));
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                1032,
                TickMs(1032),
                follow_fence(),
                ImeKindId::Gji,
                test_foreground_scope()
            ),
            None,
            "入力モードを予測した打鍵の、処理前かもしれない英数の読みで予測を覆さない"
        );
        assert_ne!(ps.ime.input_mode(), InputModeState::ObservedEisu);
    }

    /// ADR-260 決定2: 軸の判定は今回の打鍵だけ。前の打鍵が予測して照合されないまま持ち越された入力モードの予測
    /// （`key_effect()` が持ち越して時刻を新しい打鍵のものにする）で、今回の打鍵が予測していない軸を**判定では**塞がない。
    /// ただし reduce の fence（`KEY_EFFECT_SETTLE_MS`）は、持ち越しの入力モードの予測が新しい間は観測を拒否する
    /// （Opus レビュー R1）。拒否された軸は「採った」ことにせず（戻り値は `None`・belief は不変）、fence の後の読みで採られる。
    #[test]
    fn follow_direct_read_gji_carried_over_axis_is_adopted_after_the_reduce_fence() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        // 前の打鍵（ひらがななど）が入力モードを予測し、読みが belief と一致したので照合されずに残る。
        ps.ime
            .apply_key_effect_prediction(predicted(None, Some(kana())), TickMs(900));
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        // 今回の打鍵（閉→開の英数）は開閉だけを予測する。reduce は前の入力モードの予測を持ち越し、時刻は今回になる。
        ps.ime
            .apply_key_effect_prediction(predicted(Some(true), None), TickMs(1001));
        let carried = ps.ime.model().key_effect().expect("予測が残っている");
        assert!(
            carried.mode.is_some() && carried.at_ms >= 1000,
            "前提: 持ち越しの入力モードの予測が、今回の時刻で残る: {carried:?}"
        );
        let read = |ps: &mut PlatformState, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                t,
                TickMs(t),
                follow_fence(),
                ImeKindId::Gji,
                test_foreground_scope(),
            )
        };
        // fence の間（1001 + 170ms 未満）: 判定では塞がないが、reduce が拒否する。採ったことにしない。
        assert_eq!(
            read(&mut ps, 1032),
            None,
            "fence の間の読みは採られず、追随したことにもならない"
        );
        assert_ne!(ps.ime.input_mode(), InputModeState::ObservedEisu);
        // fence の後（窓 300ms の中）: 採られる。
        let t = 1001 + crate::tuning::KEY_EFFECT_SETTLE_MS + 1;
        assert!(t < 1000 + 300, "前提: 窓の中");
        assert_eq!(
            read(&mut ps, t),
            Some(direct_follow(None, Some(true))),
            "fence の後の読みで採られる"
        );
        assert_eq!(ps.ime.input_mode(), InputModeState::ObservedEisu);
    }

    /// PR #960 Opus レビュー 3: 旧の reduce が fence で拒否した直接観測の読みは、候補 Z にも渡さない(旧と Z の非対称を作らない。
    /// Z だけがかなへ戻ると、持続トグルの手放し〈`should_abandon_on_observed_follow`〉が動かずトグルが残る)。fence の後の読みは両方が採る。
    #[test]
    fn follow_direct_read_rejected_by_old_reduce_is_not_given_to_scope_belief() {
        use crate::state::ime_kind::ImeKindId;
        use crate::state::scope_belief::WindowFacts;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.scope_shadow_focus(
            7,
            WindowFacts {
                imm_trusted: false,
                inherit_open_on_entry: false,
                new_thread: false,
                on_lean: true,
            },
            TickMs(0),
        );
        ps.ime.scope_shadow_end_focus(TickMs(0));
        ps.ime
            .apply_key_effect_prediction(predicted(None, Some(kana())), TickMs(900));
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime
            .apply_key_effect_prediction(predicted(Some(true), None), TickMs(1001));
        let read = |ps: &mut PlatformState, t: u64| {
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                t,
                TickMs(t),
                follow_fence(),
                ImeKindId::Gji,
                test_foreground_scope(),
            )
        };
        assert_eq!(read(&mut ps, 1032), None, "前提: 旧の reduce が拒否する");
        assert_ne!(
            ps.ime.scope_shadow_view().input_mode,
            InputModeState::ObservedEisu,
            "旧が拒否した読みは Z にも入らない"
        );
        let t = 1001 + crate::tuning::KEY_EFFECT_SETTLE_MS + 1;
        assert_eq!(read(&mut ps, t), Some(direct_follow(None, Some(true))));
        assert_eq!(
            ps.ime.scope_shadow_view().input_mode,
            InputModeState::ObservedEisu,
            "旧が採った読みは Z も採る"
        );
    }

    /// ADR-260 決定2: MS-IME 本体は従来どおり、予測が付いた打鍵の読みを軸を問わず採らない（回帰を測るまで範囲外）。
    #[test]
    fn follow_direct_read_ms_ime_native_still_defers_whole_press_to_the_prediction() {
        use crate::state::ime_kind::ImeKindId;
        let mut ps = ps_for_test();
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        ps.ime.arm_direct_external_change_watch_in_scope(
            1000,
            crate::state::external_change_watch::HoldAdmission::Unknown,
            test_foreground_scope(),
        );
        ps.ime
            .apply_key_effect_prediction(predicted(Some(true), None), TickMs(1001));
        assert_eq!(
            ps.ime.follow_direct_read_in_scope(
                Some(true),
                Some(16),
                1032,
                TickMs(1032),
                follow_fence(),
                ImeKindId::MsIme,
                test_foreground_scope()
            ),
            None
        );
    }

    /// ADR-260 決定1: 窓内の読みが効く窓かは、スコープごとに記録し、FocusChanged で失効する。
    /// 別アプリで読めた直後に観測の無い窓へ移っても、前の窓の読みで「効く」と誤判定しない。
    #[test]
    fn conv_read_ok_is_per_scope_and_expires_on_focus_change() {
        use crate::state::foreground_scope::ForegroundScope;
        let mut ps = ps_for_test();
        let a = ForegroundScope { pid: 10, hwnd: 100 };
        let b = ForegroundScope { pid: 20, hwnd: 200 };
        assert!(!ps.ime.conv_read_ok_in_scope(a), "読みの記録が無い");
        ps.ime.note_conv_read_ok_in_scope(a);
        assert!(ps.ime.conv_read_ok_in_scope(a));
        assert!(!ps.ime.conv_read_ok_in_scope(b), "別のスコープには効かない");
        ps.ime.note_conv_read_ok_in_scope(ForegroundScope::INVALID);
        assert!(
            ps.ime.conv_read_ok_in_scope(a),
            "無効なスコープは記録しない"
        );
        dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
        assert!(!ps.ime.conv_read_ok_in_scope(a), "FocusChanged で失効する");
    }

    // ── ADR-295: 入力中・変換中の IMM 系の閉の読みを belief に入れない ──

    mod adr295 {
        use super::*;
        use crate::state::composition_evidence::{CompositionEvidence, OsCompositionFacts};
        use crate::state::key_effect_predictor::{KeyTrack, PredictedEffect, Prediction, Stage};
        use crate::state::scope_belief::WindowFacts;

        const READABLE: WindowFacts = WindowFacts {
            imm_trusted: true,
            inherit_open_on_entry: false,
            new_thread: false,
            on_lean: true,
        };

        fn track(ps: &mut PlatformState, stage: Stage, tick_ms: u64) {
            ps.ime.apply_key_effect_prediction(
                Prediction {
                    effect: PredictedEffect {
                        open: None,
                        mode: None,
                    },
                    track: KeyTrack { conv: None, stage },
                },
                TickMs(tick_ms),
            );
        }

        /// GJI 系と同定した IME(OS 側の入力中の証拠なし)。
        fn gji(_: u64) -> OsCompositionFacts {
            OsCompositionFacts {
                gji_family: true,
                evidence: CompositionEvidence::default(),
                gji_candidate_show_seq: 0,
            }
        }

        /// 読める窓・GJI 系: 開を読んでいる状態(旧・Z とも開)から始める。
        fn setup() -> PlatformState {
            let mut ps = ps_for_test();
            ps.ime.set_composition_source_for_test(gji);
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            ps.ime.scope_shadow_focus(7, READABLE, TickMs(0));
            ps.ime.scope_shadow_end_focus(TickMs(0));
            ps.ime
                .write_observer_poll(true, TickMs(100), follow_fence());
            assert!(ps.ime.effective_open_at(TickMs(110)));
            assert!(ps.ime.scope_shadow_view().open);
            ps
        }

        fn both_open(ps: &PlatformState, t: u64) -> (bool, bool) {
            (
                ps.ime.effective_open_at(TickMs(t)),
                ps.ime.scope_shadow_view().open,
            )
        }

        /// 入力中(追跡の段階 Typing)の ObserverPoll(Medium)の閉は、旧にも Z にも入らない。入力の終了(段階 None)の後の
        /// 新しい閉の読みは今までどおり採る(保留した読みを後で採るのではなく、次の読みで決める)。
        #[test]
        fn closed_poll_while_typing_is_held_and_next_read_after_input_is_taken() {
            let mut ps = setup();
            track(&mut ps, Stage::Typing, 200);
            ps.ime
                .write_observer_poll(false, TickMs(300), follow_fence());
            assert_eq!(both_open(&ps, 310), (true, true), "入力中の閉は保留");
            // 開の読みは入力中でも今までどおり入る。
            ps.ime
                .write_observer_poll(true, TickMs(320), follow_fence());
            assert_eq!(both_open(&ps, 330), (true, true));
            // 入力の終了(Enter で段階 None)。保留した閉は採らない(捨てた)。
            track(&mut ps, Stage::None, 400);
            assert_eq!(
                both_open(&ps, 410),
                (true, true),
                "捨てた読みは後で効かない"
            );
            ps.ime
                .write_observer_poll(false, TickMs(500), follow_fence());
            assert_eq!(both_open(&ps, 510), (false, false), "入力の後の閉は採る");
        }

        /// 入力中でないときの閉は今までどおり採る(旧・Z とも)。
        #[test]
        fn closed_read_without_composition_is_taken_as_before() {
            let mut ps = setup();
            ps.ime
                .write_imm_cross_probe(false, TickMs(300), follow_fence());
            assert_eq!(both_open(&ps, 310), (false, false));
        }

        /// BUG-223(a) 型と journal の監査の型(GJI の入力中、読める窓で ObserverPoll と ImmCrossProbe〈High〉が
        /// 20 秒で 48 回「閉」を読んだ): どれも belief を閉に倒さない。証拠は OS 側(直近の GJI の書き込み)だけ。
        #[test]
        fn forty_eight_closed_reads_in_twenty_seconds_while_gji_composes_are_all_held() {
            let mut ps = setup();
            ps.ime
                .set_composition_source_for_test(|_| OsCompositionFacts {
                    gji_family: true,
                    evidence: CompositionEvidence {
                        gji_recent_write: true,
                        ..CompositionEvidence::default()
                    },
                    gji_candidate_show_seq: 0,
                });
            for i in 0..48u64 {
                let t = 1_000 + i * 20_000 / 48;
                if i % 2 == 0 {
                    ps.ime.write_observer_poll(false, TickMs(t), follow_fence());
                } else {
                    ps.ime
                        .write_imm_cross_probe(false, TickMs(t), follow_fence());
                }
                assert_eq!(both_open(&ps, t + 1), (true, true), "{i} 回目の閉");
            }
            // 入力が終わった(OS 側の証拠が消えた)後の ImmCrossProbe の閉は採る。
            ps.ime.set_composition_source_for_test(gji);
            ps.ime
                .write_imm_cross_probe(false, TickMs(21_500), follow_fence());
            assert_eq!(both_open(&ps, 21_510), (false, false));
        }

        /// 明示操作の閉は入力中でもすぐ効く(観測ではないので保留しない)。
        #[test]
        fn explicit_close_while_composing_takes_effect_immediately() {
            let mut ps = setup();
            ps.ime
                .set_composition_source_for_test(|_| OsCompositionFacts {
                    gji_family: true,
                    evidence: CompositionEvidence {
                        gji_candidate_visible: true,
                        ..CompositionEvidence::default()
                    },
                    // この窓に入った後に SHOW が来た(窓切替のときの通番 0 と違う)。
                    gji_candidate_show_seq: 1,
                });
            dispatch_and_record_explicit_intent(&mut ps, false, 300);
            assert!(!ps.ime.effective_open_at(TickMs(310)));
            assert!(!ps.ime.scope_shadow_view().open);
        }

        /// BUG-219 型: 入力中に「変換」を押した後(段階 ConvHenkan)の直接観測の窓で「閉、conv=0x19」を読んでも、追随しない
        /// (観測の記録・明示意図の削除・`desired_open` の揃えのどれもしない)。入力の終了後の同じ読みには今までどおり追随する。
        #[test]
        fn bug_219_direct_follow_closed_read_while_converting_is_not_followed() {
            let mut ps = ps_for_test();
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            dispatch_and_record_explicit_intent(&mut ps, true, 100);
            track(&mut ps, Stage::ConvHenkan, 500);
            ps.ime.arm_direct_external_change_watch_in_scope(
                1000,
                crate::state::external_change_watch::HoldAdmission::Unknown,
                test_foreground_scope(),
            );
            let read = |ps: &mut PlatformState, t: u64| {
                ps.ime.follow_direct_read_in_scope(
                    Some(false),
                    Some(0x19),
                    t,
                    TickMs(t),
                    follow_fence(),
                    crate::state::ime_kind::ImeKindId::Gji,
                    test_foreground_scope(),
                )
            };
            assert_eq!(read(&mut ps, 1032), None, "入力中の閉には追随しない");
            assert!(ps.ime.effective_open_at(TickMs(1040)));
            assert_eq!(ps.ime.last_external_change_ms(), 0);
            // 入力の終了(確定で段階 None)の後の閉には追随する。
            track(&mut ps, Stage::None, 1100);
            assert_eq!(read(&mut ps, 1150), Some(direct_follow(Some(false), None)));
            assert!(!ps.ime.effective_open_at(TickMs(1160)));
        }

        /// ADR-205 の監視窓: 入力中の閉の読みは基準値・直近の読みを動かさない。入力の終了後の閉の読みを変化として追随する。
        #[test]
        fn external_change_watch_ignores_closed_read_while_composing() {
            let mut ps = ps_for_test();
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            dispatch_and_record_explicit_intent(&mut ps, true, 100);
            let scope = test_foreground_scope();
            ps.ime.follow_external_change_in_scope(
                Some(true),
                900,
                TickMs(900),
                follow_fence(),
                scope,
            );
            ps.ime.arm_external_change_watch_in_scope(1000, scope);
            ps.ime
                .set_composition_source_for_test(|_| OsCompositionFacts {
                    gji_family: true,
                    evidence: CompositionEvidence {
                        gji_candidate_visible: true,
                        ..CompositionEvidence::default()
                    },
                    // この窓に入った後に SHOW が来た(窓切替のときの通番 0 と違う)。
                    gji_candidate_show_seq: 1,
                });
            assert_eq!(
                ps.ime.follow_external_change_in_scope(
                    Some(false),
                    1050,
                    TickMs(1050),
                    follow_fence(),
                    scope
                ),
                None
            );
            assert!(ps.ime.effective_open_at(TickMs(1060)));
            ps.ime.set_composition_source_for_test(gji);
            assert_eq!(
                ps.ime.follow_external_change_in_scope(
                    Some(false),
                    1100,
                    TickMs(1100),
                    follow_fence(),
                    scope
                ),
                Some(false)
            );
            assert!(!ps.ime.effective_open_at(TickMs(1110)));
        }

        /// レビュー要修正1: 読める窓で入力中(Z の段階 Typing)に別の窓へ移り、60 秒後に戻る。Z のスコープの行には Typing が
        /// 残るが、戻ってから打鍵が無いので入力中の証拠にしない(旧の段階は窓切替で None)。ImmCrossProbe・ObserverPoll の閉を採る。
        #[test]
        fn closed_read_after_window_round_trip_is_taken_despite_stale_z_stage() {
            use crate::state::scope_belief::ScopeEvent;
            let mut ps = setup();
            track(&mut ps, Stage::Typing, 200);
            ps.ime.scope_shadow_key(
                Some(ScopeEvent::Track {
                    track: KeyTrack {
                        conv: None,
                        stage: Stage::Typing,
                    },
                }),
                TickMs(200),
            );
            // 窓 B へ移って 60 秒後に A へ戻る(旧は FocusChanged で段階を捨てる、Z は行に残す)。
            dispatch_focus_changed(&mut ps, HwndId(0x5678), 2, 1_000);
            ps.ime.scope_shadow_focus(8, READABLE, TickMs(1_000));
            ps.ime.scope_shadow_end_focus(TickMs(1_000));
            dispatch_focus_changed(&mut ps, TARGET_HWND, 3, 61_000);
            ps.ime.scope_shadow_focus(7, READABLE, TickMs(61_000));
            ps.ime.scope_shadow_end_focus(TickMs(61_000));
            assert_eq!(ps.ime.scope_shadow_view().track.stage, Stage::Typing);
            assert_eq!(ps.ime.model().key_track().stage, Stage::None);
            let fence = crate::state::probe_admission::AcceptedObservation::for_sync(
                crate::state::probe_admission::FocusFence {
                    epoch: 3,
                    hwnd: TARGET_HWND,
                },
            );
            ps.ime.write_observer_poll(true, TickMs(61_100), fence);
            ps.ime.write_imm_cross_probe(false, TickMs(61_200), fence);
            assert_eq!(
                both_open(&ps, 61_210),
                (false, false),
                "戻った窓の本当の閉は採る"
            );
        }

        /// 所有者の判断 U4: MS-IME 本体・その他・同定前(不明)の IME では、入力中でも閉の読みを今までどおりすぐ採る。
        #[test]
        fn closed_read_while_composing_is_taken_when_ime_is_not_gji_family() {
            let mut ps = setup();
            ps.ime
                .set_composition_source_for_test(|_| OsCompositionFacts {
                    gji_family: false,
                    evidence: CompositionEvidence {
                        observed_composing: true,
                        ..CompositionEvidence::default()
                    },
                    gji_candidate_show_seq: 0,
                });
            track(&mut ps, Stage::ConvHenkan, 200);
            ps.ime
                .write_imm_cross_probe(false, TickMs(300), follow_fence());
            assert_eq!(both_open(&ps, 310), (false, false));
        }

        /// 決定1⁗(再レビュー推奨3): 前の窓で出た GJI の候補窓の可視が残ったまま窓を移ると、その可視は証拠にしない
        /// (HIDE を取りこぼしても保留が無期限に続かない)。この窓で SHOW が来たら数える。
        #[test]
        fn candidate_visible_left_over_from_previous_window_does_not_hold() {
            fn stale(_: u64) -> OsCompositionFacts {
                OsCompositionFacts {
                    gji_family: true,
                    evidence: CompositionEvidence {
                        gji_candidate_visible: true,
                        ..CompositionEvidence::default()
                    },
                    gji_candidate_show_seq: 5,
                }
            }
            let mut ps = ps_for_test();
            ps.ime.set_composition_source_for_test(stale);
            dispatch_focus_changed(&mut ps, TARGET_HWND, 1, 0);
            ps.ime
                .write_observer_poll(true, TickMs(100), follow_fence());
            ps.ime
                .write_imm_cross_probe(false, TickMs(200), follow_fence());
            assert!(
                !ps.ime.effective_open_at(TickMs(210)),
                "残った可視では保留しない"
            );
            assert_eq!(ps.ime.closed_reads_held(), 0);
            // この窓で SHOW が来た(通番 5 → 6)なら数える。
            ps.ime
                .set_composition_source_for_test(|_| OsCompositionFacts {
                    gji_family: true,
                    evidence: CompositionEvidence {
                        gji_candidate_visible: true,
                        ..CompositionEvidence::default()
                    },
                    gji_candidate_show_seq: 6,
                });
            ps.ime
                .write_imm_cross_probe(true, TickMs(300), follow_fence());
            ps.ime
                .write_imm_cross_probe(false, TickMs(400), follow_fence());
            assert!(
                ps.ime.effective_open_at(TickMs(410)),
                "この窓の SHOW の後の可視では保留する"
            );
            assert_eq!(ps.ime.closed_reads_held(), 1);
        }

        /// U3: 保留した閉の読みは journal に専用の記録(`ClosedReadHeld`)で残る。belief の `ImeEvent` には書かない。
        #[test]
        fn held_closed_read_is_journaled_with_source_window_ime_evidence_and_conv() {
            let mut ps = setup();
            track(&mut ps, Stage::ConvHenkan, 200);
            let before = ps.ime.journal.to_json().unwrap();
            ps.ime
                .write_imm_cross_probe(false, TickMs(300), follow_fence());
            let rows: Vec<serde_json::Value> =
                serde_json::from_str(&ps.ime.journal.to_json().unwrap()).unwrap();
            let held: Vec<&serde_json::Value> = rows
                .iter()
                .map(|r| &r["entry"])
                .filter(|e| e["type"].as_str() == Some("ClosedReadHeld"))
                .collect();
            assert_eq!(held.len(), 1, "{rows:?}");
            let r = &held[0]["record"];
            assert_eq!(r["via"], "observed");
            assert_eq!(r["source"], "ImmCrossProbe");
            assert_eq!(r["confidence"], "High");
            assert_eq!(r["hwnd"].as_u64(), Some(TARGET_HWND.0 as u64));
            assert_eq!(r["ime"], "gji-family");
            assert_eq!(r["tracked_stage"], "conv-henkan");
            assert_eq!(r["observed_composing"], false);
            assert!(r["conv"].is_null(), "一般の観測の読みは conv を持たない");
            // ImeEvent は増えない(リプレイが本番と同じ belief を作るため)。
            let count_events = |json: &str| {
                serde_json::from_str::<Vec<serde_json::Value>>(json)
                    .unwrap()
                    .iter()
                    .filter(|r| r["entry"]["type"].as_str() == Some("ImeEvent"))
                    .count()
            };
            let after = ps.ime.journal.to_json().unwrap();
            assert_eq!(
                count_events(&before),
                count_events(&after),
                "保留した読みは ImeEvent に書かない"
            );
        }
    }
}

/// ADR-282 V1: 候補 Z の shadow(観測のみ)。旧の belief を変えないことと、食い違いを journal に残すことを固定する。
#[cfg(test)]
mod scope_shadow_tests {
    use super::*;
    use crate::state::scope_belief::WindowFacts;

    const UNREADABLE: WindowFacts = WindowFacts {
        imm_trusted: false,
        inherit_open_on_entry: false,
        new_thread: false,
        on_lean: true,
    };
    const T0: u64 = 1_000_000;

    fn focus(ps: &mut PlatformState, hwnd: usize, epoch: u64, tick: u64, shadow: bool) {
        ps.ime.dispatch_event(
            ImeEvent::FocusChanged {
                from: None,
                to: HwndId(hwnd),
                profile: ImePolicyProfile::TsfNative,
                focus_epoch: epoch,
            },
            TickMs(tick),
        );
        if shadow {
            ps.ime
                .scope_shadow_focus(hwnd as u64, UNREADABLE, TickMs(tick));
            ps.ime.scope_shadow_end_focus(TickMs(tick));
        }
    }

    /// 窓 A で明示 OFF、窓 B(別スコープ)へ移る列(BUG-223 の核の `desired-fallback` の型)を、shadow を配線した hub と
    /// 配線しない hub に同じに流す。旧の belief は両者で同じ(観測のみ)。shadow は B で Z=ON・旧=OFF の食い違いを残す。
    fn run(shadow: bool) -> PlatformState {
        let mut ps = PlatformState::for_test(crate::state::hub_clock::HubClock::manual(
            T0,
            std::time::Instant::now(),
        ));
        focus(&mut ps, 1, 1, T0, shadow);
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: false,
                source: UserIntentSource::PhysicalImeKey,
            },
            TickMs(T0 + 10),
        );
        focus(&mut ps, 2, 2, T0 + 20, shadow);
        ps
    }

    fn belief_v2_rows(ps: &PlatformState) -> Vec<serde_json::Value> {
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&ps.ime.journal.to_json().unwrap()).unwrap();
        rows.into_iter()
            .map(|r| r["entry"].clone())
            .filter(|e| e["type"].as_str() == Some("BeliefV2"))
            .collect()
    }

    #[test]
    fn scope_shadow_does_not_change_old_belief() {
        let (with, without) = (run(true), run(false));
        let now = TickMs(T0 + 20);
        assert_eq!(
            with.ime.effective_open_at(now),
            without.ime.effective_open_at(now)
        );
        assert_eq!(with.ime.input_mode(), without.ime.input_mode());
        assert_eq!(with.ime.desired_open(), without.ime.desired_open());
        assert!(
            belief_v2_rows(&without).is_empty(),
            "窓切替を渡さなければ比較は残らない"
        );
    }

    #[test]
    fn scope_shadow_records_disagreement_on_window_switch() {
        let ps = run(true);
        let rows = belief_v2_rows(&ps);
        let last = rows.last().expect("BeliefV2 の記録がある");
        assert_eq!(last["record"]["trigger"].as_str(), Some("focus"));
        assert_eq!(
            last["record"]["z_open"].as_bool(),
            Some(true),
            "B は独立で、主張なしは ON(O2・O6)"
        );
        assert_eq!(
            last["record"]["old_open"].as_bool(),
            Some(false),
            "旧は A の desired_open=false を持ち越す"
        );
        assert_eq!(last["record"]["open_differs"].as_bool(), Some(true));
        assert!(
            rows.iter()
                .any(|r| r["record"]["trigger"].as_str() == Some("explicit")
                    && r["record"]["z_open"].as_bool() == Some(false)),
            "A の明示 OFF は Z にも入る: {rows:?}"
        );
    }

    /// 窓切替の後処理の途中(`scope_shadow_focus` から `scope_shadow_end_focus` まで)は比べない。
    #[test]
    fn scope_shadow_holds_comparison_until_focus_processing_ends() {
        let mut ps = PlatformState::for_test(crate::state::hub_clock::HubClock::manual(
            T0,
            std::time::Instant::now(),
        ));
        focus(&mut ps, 1, 1, T0, true);
        let n = belief_v2_rows(&ps).len();
        ps.ime.scope_shadow_focus(2, UNREADABLE, TickMs(T0 + 5));
        ps.ime.dispatch_event(
            ImeEvent::UserImeSetIntent {
                target: false,
                source: UserIntentSource::PhysicalImeKey,
            },
            TickMs(T0 + 6),
        );
        assert_eq!(belief_v2_rows(&ps).len(), n, "保持中は記録しない");
        ps.ime.scope_shadow_end_focus(TickMs(T0 + 7));
        assert_eq!(belief_v2_rows(&ps).len(), n + 1);
    }

    /// ADR-291 D1′/BUG-231: `engine_belief_z`(`general.belief_v2`)が有効なとき、
    /// `UserHalfWidthAlnumToggle`は候補Zにも届くが、`UserTurnOnEisuReset`(旧実装が使っていた
    /// strategy)はZに無視される——この非対称こそがBUG-231の根本原因だったことを、
    /// `ir_do_abandon_half_width_alnum_from_mozc_shm`自体を呼ばずに(Runtime不要)Hub直結で
    /// 再現・固定する(Opusレビュー、PR #938 S2)。
    #[test]
    fn engine_belief_z_follows_user_half_width_alnum_toggle_but_ignores_user_turn_on_eisu_reset() {
        use crate::state::ime_event::{InputModeApplyResult, InputModeApplyStrategy};
        use crate::state::scope_belief::{mode_class_of, ModeClass};
        use awase::engine::{AssumedReason, InputModeState};

        fn setup() -> PlatformState {
            let mut ps = PlatformState::for_test(crate::state::hub_clock::HubClock::manual(
                T0,
                std::time::Instant::now(),
            ));
            ps.ime.set_engine_belief_z(true);
            focus(&mut ps, 1, 1, T0, true);
            // トグルON相当: Zを英数(Eisu)にする(BUG-231の前提: 手放し前はZ=Eisu)。
            ps.ime.dispatch_event(
                ImeEvent::InputModeApplied {
                    mode: InputModeState::ObservedEisu,
                    strategy: InputModeApplyStrategy::UserHalfWidthAlnumToggle,
                    result: InputModeApplyResult::Applied,
                },
                TickMs(T0 + 10),
            );
            assert_eq!(
                ps.ime.engine_belief().input_mode,
                InputModeState::ObservedEisu,
                "前提: トグルONでZがEisuになる"
            );
            ps
        }

        // 修正後の経路: UserHalfWidthAlnumToggle は Z にも届く(ADR-291 D1′が実際に直す対象)。
        let mut fixed = setup();
        fixed.ime.dispatch_event(
            ImeEvent::InputModeApplied {
                mode: InputModeState::AssumedRomaji {
                    reason: AssumedReason::UserHalfWidthAlnumToggleOff,
                },
                strategy: InputModeApplyStrategy::UserHalfWidthAlnumToggle,
                result: InputModeApplyResult::Applied,
            },
            TickMs(T0 + 20),
        );
        let z_mode = fixed.ime.engine_belief().input_mode;
        assert!(
            z_mode.is_romaji_capable(),
            "UserHalfWidthAlnumToggle での手放しは Z を romaji-capable へ進める: {z_mode:?}"
        );
        assert_eq!(
            mode_class_of(z_mode),
            Some(ModeClass::Kana),
            "書き込むモードは常に AssumedRomaji(ModeClass::Kana)であり、\
             ObservedKana/KanaInputMethod ではないこと(ADR-290 D1′ F1 回帰の固定、未解決2(iii))"
        );
        assert!(
            fixed.ime.input_mode().is_romaji_capable(),
            "旧ImeModelも romaji-capable へ進む(未解決2(ii))"
        );

        // BUG-231 の再現: 旧実装が使っていた UserTurnOnEisuReset は、旧ImeModelは直すが
        // Z には届かない(scope_event_of の変換表に無いため)。
        let mut reproduced = setup();
        reproduced.ime.dispatch_event(
            ImeEvent::InputModeApplied {
                mode: InputModeState::AssumedRomaji {
                    reason: AssumedReason::UserHalfWidthAlnumToggleOff,
                },
                strategy: InputModeApplyStrategy::UserTurnOnEisuReset,
                result: InputModeApplyResult::Applied,
            },
            TickMs(T0 + 20),
        );
        assert_eq!(
            reproduced.ime.engine_belief().input_mode,
            InputModeState::ObservedEisu,
            "BUG-231の再現: UserTurnOnEisuReset では Z が Eisu のまま取り残される \
             (Engine が読む先が古いまま、Inactive(NotRomajiInput)固着の直接原因)"
        );
        assert!(
            reproduced.ime.input_mode().is_romaji_capable(),
            "旧ImeModelだけは即座に romaji-capable へ補正される(食い違いの直接証拠)"
        );
    }
}
