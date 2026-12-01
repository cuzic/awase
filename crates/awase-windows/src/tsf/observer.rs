//! observation 層 — TSF/GJI 観測値の集約データ構造と名前付きアクセサ API。
//!
//! ## アクセス制御
//!
//! [`TSF_OBS`] は `pub(in crate::tsf)` のためこのモジュール外から直接アクセス不可（コンパイルエラー）。
//! `tsf/` 外のコードは [`tsf_obs()`] 経由でのみ読み取れる。
//!
//! 判断層（`ime_controller` 等）は [`ObservedState::from_snapshot()`] 経由のスナップショットを使うこと。
//! 直接 [`tsf_obs()`] を呼んではいけない（tick 境界外での非一貫観測の防止）。
//!
//! ## 書き込み元
//!
//! - [`gji_monitor`] バックグラウンドスレッド → `TSF_OBS.gji_last_io_ms`, `TSF_OBS.gji_monitor_ok`
//! - [`win_event_obs`] `observation_event_proc` → `TSF_OBS.gji_candidate_visible`,
//!   `TSF_OBS.gji_candidate_show`, `TSF_OBS.ime_composition_active`
//!
//! [`ObservedState::from_snapshot()`]: crate::state::ime_decision_view::ObservedState::from_snapshot
//! [`gji_monitor`]: super::gji_monitor
//! [`win_event_obs`]: super::win_event_obs

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::RwLock;

use crate::state::event_origin::Generation;

// ── ChangeCounter ──────────────────────────────────────────────────────────

/// 単調増加シーケンスカウンタ。変化検出パターンをカプセル化する。
///
/// 書き込み元は `notify()` で +1 し、読み取り元は `baseline()` → `has_changed()` のペアで変化を検出する。
#[derive(Debug)]
pub(in crate::tsf) struct ChangeCounter(AtomicU32);

impl ChangeCounter {
    pub(super) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// カウンタをインクリメントし、新しいシーケンス番号を返す。
    pub(super) fn notify(&self) -> u32 {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// 現在値をベースラインとして取得する。変化を検出したい時点の直前に呼ぶ。
    pub(super) fn baseline(&self) -> Baseline {
        Baseline(self.0.load(Ordering::Relaxed))
    }

    /// ベースライン取得後にカウンタが変化したかどうかを返す。
    pub(super) fn has_changed(&self, b: Baseline) -> bool {
        self.0.load(Ordering::Relaxed) != b.0
    }

    /// 現在値をそのまま読み取る。診断ログ用（ADR-117、issue #138 切り分け）。
    ///
    /// `baseline()`/`has_changed()` の変化検出とは別に、「一度でも発火したか」
    /// （0 かどうか）を単独で確認したい呼び出し元向け。
    pub(super) fn value(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

/// [`ChangeCounter`] のベースライン値。
#[derive(Debug, Clone, Copy)]
pub(in crate::tsf) struct Baseline(u32);

// ── TSF 観測値の集約構造体 ──

/// TSF / GJI 観測値をまとめた構造体。
///
/// 書き込み元:
/// - `GjiMonitor` バックグラウンドスレッド → `gji_last_io_ms`, `gji_monitor_ok`
/// - `observation_event_proc` → `gji_candidate_visible`, `gji_candidate_show`,
///   `ime_composition_active`
///
/// 読み取りは judgement 層 (`probe.rs`) と action 層 (`output.rs`) から行う。
#[derive(Debug)]
pub struct TsfObservations {
    /// `GoogleJapaneseInputCandidateWindow` が `EVENT_OBJECT_SHOW` で表示されるたびに +1 されるカウンタ。
    ///
    /// raw TSF literal 検出用: cold start ローマ字送信後にこのカウンタが増えれば
    /// GJI candidate window が開いた（composition 成功）、増えなければ literal ASCII の可能性。
    pub(in crate::tsf) gji_candidate_show: ChangeCounter,

    /// `GoogleJapaneseInputCandidateWindow` が現在表示中かどうかのフラグ。
    ///
    /// `EVENT_OBJECT_SHOW` で `true` に、`EVENT_OBJECT_HIDE` で `false` にセットされる。
    /// raw TSF literal 検出でウィンドウが既に表示中かを判定するために使用する。
    /// ウィンドウが既に表示中の場合は SHOW イベントが来ないため、GJI I/O 変化で composition を検出する。
    pub(super) gji_candidate_visible: AtomicBool,

    // 旧 composition_probe（raw TSF literal 検出の event-driven シグナル）は
    // 2026-07-06 の到達不能パス監査で撤去 — 待ち手だった AtomicWatcher 消費者
    // （raw_tsf_literal_show_or_timeout_async）が実装されないままポーリング方式
    // （LiteralDetector の baseline 読み）に置き換わり、write-only になっていた。
    /// GJI の最終 I/O 変化時刻 (GetTickCount64 ms)。0 = 未観測。
    ///
    /// バックグラウンドモニタースレッドが更新する。
    /// `TsfReadinessJudge` 等が参照する。
    pub(super) gji_last_io_ms: AtomicU64,

    /// GJI モニターが GJI プロセスへ（再）接続した時刻 (GetTickCount64 ms)。0 = 未接続。
    ///
    /// 接続直後の `gji_last_io_ms` は、累積 I/O カウンタの初回読みを「変化」として数えた値（実際の IME 操作の
    /// 証拠ではない）。`gji_io_is_attach_artifact` で区別する（BUG-176）。
    pub(super) gji_attach_ms: AtomicU64,

    /// GJI プロセスの累積 WriteTransferCount（バイト数）。
    ///
    /// バックグラウンドモニタースレッドが 10ms ごとに更新する。
    /// F2（モード切り替え）は WriteTransferCount が増加しない（w_KB=+0.0）のに対し、
    /// 文字変換は +0.2KB 以上増加する。ベースラインとの差分で
    /// 「モード切り替えのみか文字コンポジションが発生したか」を区別できる。
    /// [`LiteralDetector::new_with_pre_send_baseline`]
    /// の composition 確認シグナルとして使用する（BUG-30 で TSF/Chrome 共通化）。
    /// 観測・状態推定用。0 = 未取得。
    pub(super) gji_write_bytes: AtomicU64,

    /// GJI プロセスの最終 WriteTransferCount 変化時刻 (GetTickCount64 ms)。0 = 未観測。
    ///
    /// `gji_last_io_ms`（読み書き問わず）とは独立して、WriteOperationCount が増加した
    /// タイミングのみを記録する。historydb 更新タイミングの観測に使う。
    pub(super) gji_last_write_ms: AtomicU64,

    /// GJI プロセスの累積 `WriteOperationCount`（書き込み"回数"、バイト量ではない）。
    ///
    /// `gji_write_bytes`（バイト量、350B 閾値で cold/warm を区別する既存の確認シグナル）
    /// とは別軸。子音単体（例: "t"）の per-VK confirm は書き込みバイト量が閾値に
    /// 届かないことがある（BUG-27 追補5）が、書き込み"回数"は量に依存しないため、
    /// より粒度の細かい確認シグナルになりうる。BUG-75 の対話設計で見つかった、
    /// `GetProcessIoCounters`（既存の public Win32 API、追加のプローブ機構は不要）が
    /// 計算していたのに使われていなかったフィールド。**診断専用（journal 記録のみ）
    /// であり、判定ロジックには一切使わない**——実機データが集まってから、既存の
    /// write_bytes 閾値の補完材料として採用するかを別途判断する。
    pub(super) gji_write_ops: AtomicU64,

    /// GJI プロセスの累積 `ReadOperationCount`。[`Self::gji_write_ops`] と同じ理由で
    /// 診断専用に記録する（大きな `ReadTransferCount` は cold-start の辞書再読込を
    /// 示唆することが `gji_monitor.rs` の既存ログで分かっている）。
    pub(super) gji_read_ops: AtomicU64,

    /// GJI プロセスの累積 `OtherOperationCount`（パイプ・セクション経由 IPC 等が
    /// 計上される）。[`Self::gji_write_ops`] と同じ理由で診断専用に記録する。
    pub(super) gji_other_ops: AtomicU64,

    /// GJI プロセスの累積 `OtherTransferCount`（バイト数、`gji_other_ops` の量版）。
    ///
    /// `gji_write_bytes` は F2/`VK_IME_ON` 等のモード切替キーでは +0.0KB のまま
    /// 動かないことが実測済み（本ファイル `gji_write_bytes` の doc 参照）。
    /// 2026-09-07、`GetProcessIoCounters` のドキュメントが「Other」を「データ
    /// 転送を伴わない制御系 I/O」と定義していることから、モード切替のような
    /// RPC/パイプ制御呼び出しは Write ではなく Other 側にバイト量が現れるので
    /// はないかという仮説を立て、dragonflyg4 実機（半角/全角キー、awase が
    /// actuate しない委譲シナリオ）で検証した。**結果は否定的**——`gji_write_
    /// bytes` と同じく `gji_other_bytes` も常に +0.0KB のまま動かないことを
    /// 確認済み（`ObservationSource` ではなく `gji_other_ops`〈操作回数〉の
    /// 方が有望というのが実際の結論、`docs/adr/151-*.md` 論点7-1/7-2、
    /// `project_adr151_force_on_rescue_observation_experiment_2026_09_07`
    /// メモリ参照）。この否定的な実測結果自体に診断上の価値があるため
    /// フィールドは撤去せず残す。[`Self::gji_write_ops`] と同じ理由で診断専用
    /// （判定ロジックには使わない）。
    pub(super) gji_other_bytes: AtomicU64,

    /// GJI モニターが利用可能か（プロセス発見・ハンドル取得成功）。
    pub(super) gji_monitor_ok: AtomicBool,

    /// アクティブな TIP が Mozc 系で、GJI の I/O が証拠にならないと**確定している**か（`ConverterTarget::NoEvidence`、
    /// ADR-269 D1）。`gji_monitor_ok` が偽なだけ（本物の GJI で変換プロセスが未起動・再接続待ち）とは区別する
    /// （BUG-208。応答待ちを止めるのは前者のときだけ）。
    pub(super) gji_evidence_absent: AtomicBool,

    /// GJI candidate が SHOW になってから次の `on_ime_applied` 呼び出しまでの間に
    /// 「shadow=OFF なのに候補ウィンドウが表示された（desync）」ことがあったかを記録するラッチ。
    ///
    /// `EVENT_OBJECT_SHOW` で `true` に、`reset_candidate_was_seen()` 呼び出し時に `false` にリセット。
    /// `GjiDirectStrategy`（ADR-171）が shadow=false でも desync を検出して必要な再送を行えるようにする。
    pub(super) candidate_was_seen: AtomicBool,

    /// per-VK confirm（`run_per_vk_confirm`）が最後に全 VK の `CompositionConfirmed` を
    /// 確認できた **`cold_seq`（`CompositionState::cold_start_count`）世代**。未確認なら `0`
    /// （`cold_start_count` は 0 始まりで、確認は必ず何らかの cold-start 後にしか
    /// 起こらないため `0` を「未確認」の番人値として使える）。
    ///
    /// 「確認済みかどうか」は真偽値ではなく **この値が現在の `cold_seq` と一致するか**
    /// で判定する（[`literal_session_confirmed()`] 参照）。一致する間は、同一 cold
    /// 世代内の以降の文字は literal-detect 自体をスキップし即送信する（BUG-24:
    /// 旧 `is_partial_literal()`〈ECRS MB-02 で撤去〉の判定材料である `nc_fired` が `SetOpenTrue`/`FocusChange`/
    /// `NativeF2Consumed` 等の cold 直後は構造的に信頼できず、正しく変換されているのに
    /// 不要な ESC+BS 訂正が発生していた）。
    ///
    /// 世代比較そのものが「新しい cold-start が始まれば自動的に stale になる」ことを
    /// 保証するため、`reset_literal_session_confirmed()`（`gji_on_end_composition` =
    /// 候補ウィンドウ HIDE 時）による明示リセットは「次の1語も律儀に再確認させる」
    /// 保守的な最適化オプトアウトに過ぎず、正しさの唯一の拠り所ではない（BUG-39:
    /// 以前は真偽値のみで管理しており、その唯一のリセット経路が `GjiFsm` が
    /// `OnComposing` を抜けた後の HIDE では発火せず、フォーカス変更・長時間 idle・
    /// アプリ切替をまたいで「確認済み」が持ち越され、新しい cold セッションの literal
    /// 漏れが検出されなくなっていた）。
    /// 生の `u64` 世代値として保持する（`Generation` 自体は atomic 型を持たないため、
    /// 公開 API 境界（`literal_session_confirmed`/`mark_literal_session_confirmed`/
    /// `reset_literal_session_confirmed`）で `Generation::value()`/`Generation::new()`
    /// を介して変換する）。
    pub(super) literal_session_confirmed_gen: AtomicU64,

    /// `EVENT_OBJECT_SHOW` で GJI candidate が表示されたことを `GjiFsm::StartComposition` に橋渡しする pending フラグ。
    ///
    /// `observation_event_proc` が set → `take_pending_start_composition()` で drain → platform が `StartComposition` を dispatch。
    pub(in crate::tsf) pending_start_composition: AtomicBool,

    /// `EVENT_OBJECT_HIDE` で GJI candidate が消えたことを `GjiFsm::EndComposition` に橋渡しする pending フラグ。
    ///
    /// `observation_event_proc` が set → `take_pending_end_composition()` で drain → platform が `EndComposition` を dispatch。
    pub(in crate::tsf) pending_end_composition: AtomicBool,

    /// `EVENT_OBJECT_IME_SHOW`/`EVENT_OBJECT_IME_HIDE` で更新する、IME composition window
    /// （IME固有の合成/候補 UI）が現在表示中かどうかのフラグ。GJI 専用の `gji_candidate_visible`
    /// と異なり、MS-IME を含む任意の IME の composition window を対象にする近似シグナル。
    ///
    /// `NicolaFsm::timeout_pending_thumb`（無変換/変換キー単独タップの生VK送出）が
    /// composition 中に MS-IME の既定機能（かな/カタカナ切替・再変換）を誤発火させるのを
    /// 防ぐために `InputContext::composing` 経由で参照する。
    ///
    /// この WinEvent が実際にどの範囲の composition 状態と相関するか（インライン合成のみの
    /// アプリで発火するか等）は実機検証が必要。
    pub(super) ime_composition_active: AtomicBool,

    /// `EVENT_OBJECT_IME_SHOW`（0x8027）が発火するたびに +1 するカウンタ（実機検証用）。
    ///
    /// Chrome などのアプリで VK_IME_ON 受信後に GJI がひらがなモードへ移行したとき発火するかを確認する。
    /// 検証で発火が確認されれば `ChromeGjiReinitFsm` の IMC ポーリング代替シグナルとして活用できる。
    pub(in crate::tsf) ime_show_seq: ChangeCounter,

    /// `EVENT_OBJECT_IME_CHANGE`（0x8029）が発火するたびに +1 するカウンタ（実機検証用）。
    ///
    /// IME の入力モード切り替え（ひらがな↔英字など）を捕捉するために使用する。
    /// 発火クラス・タイミングの確認が目的。
    pub(in crate::tsf) ime_change_seq: ChangeCounter,

    /// `ITfInputProcessorProfileMgr::GetActiveProfile` の CLSID ベース IME 種別。
    ///
    /// `gji-io-monitor` スレッドが 2 秒ごとに更新する。
    /// 0 = 未取得（起動直後）、1 = GoogleJapaneseInput、2 = MicrosoftIme。
    ///
    /// `active_ime_kind()` はこの値を優先し、0（未取得）の場合のみ `gji_monitor_ok` から派生する。
    pub(super) tsf_active_kind: AtomicU8,

    /// `GetLanguageProfileDescription` で観測済みのアクティブ IME 製品名。
    ///
    /// COM/TSF 呼び出しは `gji-io-monitor` スレッド側に閉じ、BugReport 生成時は
    /// このキャッシュだけを読む。
    pub(super) ime_product_name: RwLock<Option<String>>,
    /// アクティブな TIP が Microsoft IME 本体の CLSID と一致したか（`state::ime_kind::identify_tip`）。
    /// `tsf_active_kind == 2` は「GJI 以外」の意味で、ATOK 等も含むので区別に使えない。
    pub(super) ms_ime_native_identified: AtomicBool,
}

impl Default for TsfObservations {
    fn default() -> Self {
        Self::new()
    }
}

impl TsfObservations {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gji_candidate_show: ChangeCounter::new(),
            gji_candidate_visible: AtomicBool::new(false),
            gji_last_io_ms: AtomicU64::new(0),
            gji_attach_ms: AtomicU64::new(0),
            gji_write_bytes: AtomicU64::new(0),
            gji_last_write_ms: AtomicU64::new(0),
            gji_write_ops: AtomicU64::new(0),
            gji_read_ops: AtomicU64::new(0),
            gji_other_ops: AtomicU64::new(0),
            gji_other_bytes: AtomicU64::new(0),
            gji_monitor_ok: AtomicBool::new(false),
            gji_evidence_absent: AtomicBool::new(false),
            candidate_was_seen: AtomicBool::new(false),
            literal_session_confirmed_gen: AtomicU64::new(0),
            pending_start_composition: AtomicBool::new(false),
            pending_end_composition: AtomicBool::new(false),
            ime_composition_active: AtomicBool::new(false),
            ime_show_seq: ChangeCounter::new(),
            ime_change_seq: ChangeCounter::new(),
            tsf_active_kind: AtomicU8::new(0),
            ime_product_name: RwLock::new(None),
            ms_ime_native_identified: AtomicBool::new(false),
        }
    }

    /// GJI 最終 I/O 変化時刻 (ms) を読み取る（Relaxed）。
    #[must_use]
    pub fn gji_last_io_ms(&self) -> u64 {
        self.gji_last_io_ms.load(Ordering::Relaxed)
    }

    /// GJI モニターの最終接続時刻 (ms)。0 = 未接続。
    #[must_use]
    pub fn gji_attach_ms(&self) -> u64 {
        self.gji_attach_ms.load(Ordering::Relaxed)
    }

    /// 現在（GJI/MS-IME 問わず）IME composition window が可視かどうかを読み取る（Relaxed）。
    ///
    /// `EVENT_OBJECT_IME_SHOW`/`HIDE` により更新される（`win_event_obs.rs`）。
    /// ADR-117（issue #138 切り分け）: MS-IME 環境での信頼性は未検証——PID/フォーカスで
    /// フィルタしておらずフォーカス変更でもリセットされない上、MS-IME の TSF インライン
    /// 未確定文字列は IME ウィンドウを生成しないことが多く、一度も発火せず常時 `false`
    /// の可能性がある。`false` を「composition 無し」の証明として読まないこと
    /// （`ime_show_seq`/`ime_change_seq` と併読し、一度も発火していないのか
    /// 発火後に閉じたのかを区別すること）。
    #[must_use]
    pub fn ime_composition_active(&self) -> bool {
        self.ime_composition_active.load(Ordering::Relaxed)
    }

    /// `EVENT_OBJECT_IME_SHOW` の発火回数（診断ログ用、ADR-117）。
    ///
    /// 0 なら「一度も発火していない」。`ime_composition_active() == false` と
    /// 組み合わせて「発火自体が無い」か「発火後 HIDE で閉じた」かを区別する。
    #[must_use]
    pub fn ime_show_seq(&self) -> u32 {
        self.ime_show_seq.value()
    }

    /// `EVENT_OBJECT_IME_CHANGE` の発火回数（診断ログ用、ADR-117）。
    #[must_use]
    pub fn ime_change_seq(&self) -> u32 {
        self.ime_change_seq.value()
    }

    /// 現在使用中の IME 種別を返す。
    ///
    /// `tsf_active_kind`（CLSID ベース）が取得済みならそれを優先する。
    /// 未取得（0）の場合は `MicrosoftIme` をデフォルトとする。
    /// `VK_DBE_ALPHANUMERIC/HIRAGANA` は GJI でも機能するため未検出時は MsIme 扱いが安全。
    #[must_use]
    pub(crate) fn active_ime_kind(&self) -> ActiveImeKind {
        match self.tsf_active_kind.load(Ordering::Acquire) {
            1 => ActiveImeKind::GoogleJapaneseInput,
            // 2 (MicrosoftIme 明示検出) と 0 (未検出) はどちらも安全デフォルト MicrosoftIme。
            _ => ActiveImeKind::MicrosoftIme,
        }
    }

    /// CLSID ベース IME 種別が一度でも検出済みか。
    ///
    /// `false` の間、[`Self::active_ime_kind`] は安全デフォルト（`MicrosoftIme`）を
    /// 返している。「実際に MS-IME と検出されたか」を区別したい呼び出し元
    /// （MS-IME キー割当てチェック等）はこれを併用すること。
    pub(crate) fn ime_kind_detected(&self) -> bool {
        self.tsf_active_kind.load(Ordering::Acquire) != 0
    }

    /// アクティブな TIP が Microsoft IME 本体と**同定できているか**（CLSID 一致）。
    ///
    /// `ime_kind_detected()`（CLSID 判定が一度でも走ったか）や `active_ime_kind() == MicrosoftIme`
    /// （GJI 以外の全 TIP・IMM32 HKL を含む）と違い、ATOK・Japanist・未知の TIP・IMM32 HKL のみのときは
    /// `false`。打鍵時予測の Microsoft IME 本体の表と、半角/全角の belief トグルの適用可否に使う
    /// （レビュー round2 NB1/NB3）。
    pub(crate) fn ms_ime_native_identified(&self) -> bool {
        self.ms_ime_native_identified.load(Ordering::Acquire)
    }

    /// 打鍵時予測の表・半角/全角の belief トグルを当ててよい IME 種別。GJI と、同定できた Microsoft IME 本体だけ。
    /// GJI 未検出・第三者 IME・IMM32 HKL のみは `None`（安全側: 静的に決めず、生キーを通して観測に追随する）。
    ///
    /// **起動直後の窓（round3 A-NEW-8）**: `tsf_active_kind`の既定（0）と`ms_ime_native_identified=false`の
    /// 間、最初の`query_active_kind`ポーリングが確定するまで`None`を返す。ADR-189の半角/全角belief
    /// トグルはこの間付かず、物理キーがそのままIMEへ通る（ADR-191の方向としては正しいが、ADR-189
    /// 「復元して残す」経路の起動直後だけの挙動変化。CI（`sc-hz`/`sc-*-msime-native`）でカバー済み）。
    #[must_use]
    pub(crate) fn table_ime_kind(&self) -> Option<crate::state::ime_kind::ImeKindId> {
        use crate::state::ime_kind::ImeKindId;
        match self.active_ime_kind() {
            ActiveImeKind::GoogleJapaneseInput => Some(ImeKindId::Gji),
            ActiveImeKind::MicrosoftIme if self.ms_ime_native_identified() => {
                Some(ImeKindId::MsIme)
            }
            ActiveImeKind::MicrosoftIme => None,
        }
    }

    /// 現在確定している `TipIdentity`（`active_ime_kind()`と`ms_ime_native_identified()`から導出）。
    /// `gji_monitor`の`TipIdentityDebounce`が「変化なし」を判定する基準に使う（レビュー round3 NR1）。
    #[must_use]
    pub(super) fn current_tip_identity(&self) -> crate::state::ime_kind::TipIdentity {
        use crate::state::ime_kind::TipIdentity;
        match self.active_ime_kind() {
            ActiveImeKind::GoogleJapaneseInput => TipIdentity::Gji,
            ActiveImeKind::MicrosoftIme if self.ms_ime_native_identified() => {
                TipIdentity::MsImeNative
            }
            ActiveImeKind::MicrosoftIme => TipIdentity::Other,
        }
    }

    /// 値が変化した場合 `true` を返す（`set_tsf_active_kind`と同じ形。デバウンス確定後にログを出すか判定するため）。
    pub(super) fn set_ms_ime_native_identified(&self, identified: bool) -> bool {
        self.ms_ime_native_identified
            .swap(identified, Ordering::Release)
            != identified
    }

    /// CLSID ベース IME 種別を更新する。値が変化した場合 `true` を返す。
    ///
    /// GJI ↔ MS-IME の動的切り替えに対応するため、値は常に上書きされる。
    pub(super) fn set_tsf_active_kind(&self, kind: ActiveImeKind) -> bool {
        let val: u8 = match kind {
            ActiveImeKind::GoogleJapaneseInput => 1,
            ActiveImeKind::MicrosoftIme => 2,
        };
        self.tsf_active_kind.swap(val, Ordering::Release) != val
    }

    pub(super) fn set_ime_product_name(&self, name: Option<String>) {
        let mut guard = self
            .ime_product_name
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = name;
    }
}

/// TSF/GJI 観測値グローバル。
///
/// ## アクセス制御（コンパイルガード）
///
/// `pub(in crate::tsf)` により `tsf/` 外からの直接アクセスはコンパイルエラーになる。
/// `tsf/` 外（`output/`, `runtime/`, etc.）は必ず [`tsf_obs()`] 経由で読み取ること。
///
/// ## 書き込み元
///
/// - `GjiMonitor` バックグラウンドスレッド → `gji_last_io_ms`, `gji_monitor_ok`
/// - `observation_event_proc` → `gji_candidate_visible`, `gji_candidate_show`,
///   `composition_probe`
pub(in crate::tsf) static TSF_OBS: TsfObservations = TsfObservations::new();

/// `TSF_OBS` への並行テストアクセスを直列化する唯一のロック。
///
/// `TSF_OBS` はプロセス全体で共有される単一の`static`であり、`cargo test`は
/// デフォルトで複数スレッド並行実行する。過去は`observer.rs`/`probe.rs`/
/// `warmup/literal_detect_fsm.rs`の各テストモジュールがそれぞれ**別々**の
/// `Mutex`(`TEST_LOCK`/`TEST_LOCK`/`VETO_TEST_LOCK`)でこのstaticを
/// 「保護しているつもり」だったが、異なる`Mutex`インスタンスは互いに排他
/// しないため実質ノーガードだった。2026-07-25、Windows実機での初回
/// `cargo test --lib -p awase-windows`実行でこのレースが顕在化し、
/// `literal_detect_fsm::poll_recovers_like_suspected_literal_when_stale_confirm_detected`
/// が`gji_last_write_ms`を他モジュールのテストに書き換えられて
/// `StaleConfirm`の代わりに`CompositionConfirmed`を観測し失敗した。
#[cfg(test)]
pub(in crate::tsf) static TSF_OBS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `TsfObservations` グローバルへの参照を返す。
///
/// `tsf/` 外から TSF/GJI 観測値を読む唯一の正規ルート。
///
/// ## 呼び出し可能なレイヤー
///
/// - `output/` — action 層: live シーケンスカウンタ読み取り（スナップショット不可のため直読）
/// - `runtime/` — observe/poll 層: IME リフレッシュ中の GJI I/O ガード判定
/// - `state::ime_decision_view` — `ObservedState::from_snapshot()` の実装元
/// - `app::key_pipeline` — フォーカスプローブ結果の構築
///
/// ## 呼び出し禁止レイヤー
///
/// 判断層（`ime_controller` 等）は `ObservedState::from_snapshot()` 経由のスナップショットを使うこと。
/// `tsf_obs()` を直接呼ぶと tick 境界外での非一貫観測が混入する恐れがある。
pub(crate) fn tsf_obs() -> &'static TsfObservations {
    &TSF_OBS
}

// ── output / observer 層向け名前付き API ──
//
// output/ は tsf_obs() を直接呼ばずこれらの関数を使うこと。
// 各関数の名前が「何を読んでいるか」を呼び出し元で自明にする。

/// GJI プロセスの最終 I/O 変化時刻 (ms) を返す。0 = 未観測。live 読み取り。
pub(crate) fn gji_last_io_ms() -> u64 {
    TSF_OBS.gji_last_io_ms.load(Ordering::Relaxed)
}

/// `last_io_ms` が、モニター接続時の累積カウンタ初回読み（実 I/O ではない）のままか。
/// 接続後に実 I/O があれば `last_io_ms` は `attach_ms` より後になる。純粋関数（BUG-176）。
#[must_use]
pub(crate) const fn gji_io_is_attach_artifact(last_io_ms: u64, attach_ms: u64) -> bool {
    attach_ms > 0 && last_io_ms <= attach_ms
}

/// 現在時刻と最終 GJI I/O 時刻の差（アイドル時間）を ms で返す。
pub(crate) fn gji_idle_ms() -> u64 {
    crate::clock::current_tick_ms().saturating_sub(gji_last_io_ms())
}

/// GJI プロセスの最終 WriteOperationCount 変化時刻 (ms) を返す。0 = 未観測。live 読み取り。
///
/// 読み書き問わず更新される `gji_last_io_ms` と異なり、書き込みのみを追跡する。
/// historydb 更新タイミングの観測ログで使う。
pub(crate) fn gji_last_write_ms() -> u64 {
    TSF_OBS.gji_last_write_ms.load(Ordering::Relaxed)
}

/// GJI プロセスの累積 WriteTransferCount（バイト数）を返す。0 = 未観測。live 読み取り。
///
/// F2 などのモード切り替えキーは WriteTransferCount が増加しない（w_KB=+0.0）のに対し、
/// 文字変換は +0.2KB 以上増加する。`LiteralDetector`（`new`/`new_with_pre_send_baseline`）の
/// composition 確認シグナルとして使用する（BUG-30 で TSF/Chrome 共通化）。
pub(crate) fn gji_write_bytes() -> u64 {
    TSF_OBS.gji_write_bytes.load(Ordering::Relaxed)
}

/// GJI プロセスの累積 `WriteOperationCount`（書き込み回数）を返す。0 = 未観測。live 読み取り。
///
/// 診断専用（BUG-75）。[`gji_write_bytes`] と違い量に依存しない書き込み"回数"のシグナル。
pub(crate) fn gji_write_ops() -> u64 {
    TSF_OBS.gji_write_ops.load(Ordering::Relaxed)
}

/// GJI プロセスの累積 `ReadOperationCount` を返す。0 = 未観測。live 読み取り。診断専用（BUG-75）。
pub(crate) fn gji_read_ops() -> u64 {
    TSF_OBS.gji_read_ops.load(Ordering::Relaxed)
}

/// GJI プロセスの累積 `OtherOperationCount`（パイプ・セクション経由 IPC 等）を返す。
/// 0 = 未観測。live 読み取り。診断専用（BUG-75）。
pub(crate) fn gji_other_ops() -> u64 {
    TSF_OBS.gji_other_ops.load(Ordering::Relaxed)
}

/// GJI プロセスの累積 `OtherTransferCount`（バイト数）を返す。0 = 未観測。live 読み取り。
///
/// 診断専用。`gji_write_bytes` と同じくモード切替キーでは +0.0KB のまま動かない
/// ことが実機確認済み（`gji_other_bytes` フィールドの doc 参照）だが、
/// `gji_write_ops`/`gji_other_ops`（操作回数）と同じ呼び出し元から突き合わせて
/// 参照できるよう、他のアクセサと対称に用意する（/code-review指摘、2026-09-07）。
pub(crate) fn gji_other_bytes() -> u64 {
    TSF_OBS.gji_other_bytes.load(Ordering::Relaxed)
}

/// アクティブな TIP が Mozc 系で、GJI の I/O が証拠にならないと確定しているか（BUG-208、ADR-269 D3）。
/// `gji_is_active_ime()` の否定ではない: 本物の GJI で監視が一時的に未接続のときも `gji_is_active_ime()` は
/// 偽だが、こちらは偽のまま（従来どおり GJI の応答を待つ）。Mozc 系 → GJI に切り替えた直後は、
/// `gji_monitor` が target を確定する（最大 4 秒）まで真のまま残りうる。
pub(crate) fn gji_evidence_absent() -> bool {
    TSF_OBS.gji_evidence_absent.load(Ordering::Acquire)
}

/// GJI プロセスが起動済みかつアクティブ IME として CLSID ベースで選択されているかどうか。
///
/// `gji_monitor_ok`（プロセス稼働）だけでは、GJI Converter が起動中でも
/// MS-IME がアクティブな場合に GJI と誤判定してしまう。
/// `tsf_active_kind == GoogleJapaneseInput`（CLSID 判定）を合わせることで
/// MS-IME 使用中の LiteralDetect 誤発火（BS 連射）を防ぐ。
pub(crate) fn gji_is_active_ime() -> bool {
    TSF_OBS.gji_monitor_ok.load(Ordering::Acquire)
        && TSF_OBS.tsf_active_kind.load(Ordering::Acquire) == 1
}

/// BugReport 用: 既存の TSF プロファイル列挙で観測済みの IME 製品名を返す。
///
/// ここでは COM/TSF API を呼ばず、`gji-io-monitor` が更新したキャッシュを読むだけ。
pub(crate) fn current_ime_product_name() -> Option<String> {
    TSF_OBS
        .ime_product_name
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// GJI candidate が SHOW になってから次の `reset_candidate_was_seen()` まで `true`。
///
/// `GjiDirectStrategy`（ADR-171）が shadow=false でも desync を検出するために使う。
pub(crate) fn candidate_was_seen() -> bool {
    TSF_OBS.candidate_was_seen.load(Ordering::Relaxed)
}

/// 現時点で GJI candidate window が可視かどうか。診断ログ用 live 読み取り。
pub(crate) fn gji_candidate_visible_now() -> bool {
    TSF_OBS.gji_candidate_visible.load(Ordering::Relaxed)
}

/// 現時点で（GJI/MS-IME 問わず）IME composition window が可視かどうか。
///
/// `InputContext::composing` の供給元。`EVENT_OBJECT_IME_SHOW`/`HIDE` により更新される。
pub(crate) fn ime_composition_active_now() -> bool {
    TSF_OBS.ime_composition_active.load(Ordering::Relaxed)
}

/// ADR-295: 閉の読みの保留に使う OS 側の事実。IME が GJI 系(Google 版・Mozc 系、`ActiveImeKind::GoogleJapaneseInput`)か と、
/// 「入力中かもしれない」証拠のうち OS 側のもの(観測の composing・GJI の候補窓・直近の GJI の書き込み。ADR-294 の回復キーと同じ)。
/// GJI 未検出(起動直後・TIP の切り替え直後の未同定を含む)は `MicrosoftIme` で、GJI 系ではない = 保留しない(決定2′)。
/// GJI の直近の書き込みの窓は既存の `GJI_CONFIRM_WINDOW_MS` を流用する(新しい定数は足さない)。
/// 追跡の段階(旧・Z)はハブ(`ImeStateHub::composition_evidence_at`)が埋める。殻(`state/platform_state/shell.rs`)がハブへ渡す。
pub(crate) fn composition_facts_now(
    now_ms: u64,
) -> crate::state::composition_evidence::OsCompositionFacts {
    let gji = tsf_obs().active_ime_kind() == ActiveImeKind::GoogleJapaneseInput;
    crate::state::composition_evidence::OsCompositionFacts {
        gji_family: gji,
        evidence: crate::state::composition_evidence::CompositionEvidence {
            observed_composing: ime_composition_active_now(),
            gji_candidate_visible: gji && gji_candidate_visible_now(),
            gji_recent_write: gji
                && crate::state::composition_evidence::gji_wrote_recently(
                    gji_last_write_ms(),
                    now_ms,
                    crate::tuning::GJI_CONFIRM_WINDOW_MS,
                ),
            ..Default::default()
        },
        gji_candidate_show_seq: TSF_OBS.gji_candidate_show.value(),
    }
}

/// `apply_ime_open` 後に `candidate_was_seen` フラグをリセットする。
pub(crate) fn reset_candidate_was_seen() {
    TSF_OBS.candidate_was_seen.store(false, Ordering::Relaxed);
}

/// `current_cold_seq` 世代において literal-detect が一度でも確認済みかどうか
/// （BUG-24 追補、BUG-39 で真偽値から世代比較に変更）。
///
/// 記録されている確認済み世代が `0`（未確認）だったり `current_cold_seq` と異なる
/// （＝その後 `FocusChange`/`NativeF2Consumed` 等で新しい cold-start が実際に走り、
/// `cold_seq` が進んでいた）場合は `false` を返す。これにより、フォーカス変更や
/// 長時間 idle をまたいで「前の cold 世代で確認済み」がそのまま信頼され続けることは
/// 構造的に起こらない。
///
/// 決定分岐の呼び出し元（`probe_fsm.rs`。`gji_warmup_coro.rs` は 2026-10-22 に撤去）は
/// `TsfEnvSnapshot::literal_session_confirmed_gen` 経由の比較へ移行済み（belief 監査、
/// `.claude/rules/ime-belief-architecture.md` 参照）。現在の呼び出し元は
/// `tsf/probe.rs::evidence_now` のみで、journal に記録する診断専用の値
/// （`LiteralEvidence::literal_session_confirmed`）を作るために使う。
pub(crate) fn literal_session_confirmed(current_cold_seq: Generation) -> bool {
    let confirmed_gen = TSF_OBS
        .literal_session_confirmed_gen
        .load(Ordering::Relaxed);
    confirmed_gen != 0 && confirmed_gen == current_cold_seq.value()
}

/// `literal_session_confirmed_gen` の生の値を `Option<Generation>` として取り出す。
///
/// [`TsfEnvSnapshot`](crate::tsf::warmup::probe_fsm::TsfEnvSnapshot) へ埋め込むための
/// スナップショット用アクセサ。`0`（未確認の番人値）は `None` として返す。
/// [`literal_session_confirmed()`] のように呼び出し元の `cold_seq` と比較して bool 化
/// する判断はここでは行わない — 呼び出し元ごとに比較対象の `cold_seq` が異なるため、
/// 比較そのものは snapshot を受け取った FSM 側の純粋なコードに委ねる。
pub(crate) fn literal_session_confirmed_gen_snapshot() -> Option<Generation> {
    let confirmed_gen = TSF_OBS
        .literal_session_confirmed_gen
        .load(Ordering::Relaxed);
    (confirmed_gen != 0).then(|| Generation::new(confirmed_gen))
}

/// literal-detect が `cold_seq` 世代で初めて `CompositionConfirmed`（非 partial-literal）を
/// 確認したときに呼ぶ。`cold_seq` が進む（＝新しい cold-start が走る）まで、または
/// `reset_literal_session_confirmed()`（候補ウィンドウ HIDE）が呼ばれるまで、以降の
/// 同世代内の文字の literal-detect をスキップさせる。
///
/// `cold_seq` は呼び出し元（`run_per_vk_confirm`）が確認した VK を
/// 送信した時点の `CompositionState::cold_start_count()` であること（`0` は「未確認」の番人値
/// のため渡さない）。
pub(crate) fn mark_literal_session_confirmed(cold_seq: Generation) {
    debug_assert_ne!(
        cold_seq,
        Generation::INITIAL,
        "cold_seq=0 は「未確認」の番人値のため mark に使ってはならない"
    );
    TSF_OBS
        .literal_session_confirmed_gen
        .store(cold_seq.value(), Ordering::Relaxed);
}

/// 候補ウィンドウ HIDE（`gji_on_end_composition`）で呼ぶ。保守的な最適化オプトアウト
/// （次の1語も律儀に再確認させる）であり、正しさはこれに依存しない — `cold_seq` が
/// 進めば `literal_session_confirmed()` は自動的に `false` を返すため（BUG-39）。
pub(crate) fn reset_literal_session_confirmed() {
    TSF_OBS
        .literal_session_confirmed_gen
        .store(0, Ordering::Relaxed);
}

/// `pending_start_composition` フラグを取り出す（set→false swap）。
///
/// `true` が返った場合、platform は `GjiFsm::StartComposition` を dispatch する。
/// `observation_event_proc` の `EVENT_OBJECT_SHOW` が set し、
/// `advance_tsf_probe` / `send_keys` 後に drain する。
pub(crate) fn take_pending_start_composition() -> bool {
    TSF_OBS
        .pending_start_composition
        .swap(false, Ordering::Relaxed)
}

/// `pending_end_composition` フラグを取り出す（set→false swap）。
///
/// `true` が返った場合、platform は `GjiFsm::EndComposition` を dispatch する。
/// `observation_event_proc` の `EVENT_OBJECT_HIDE` が set し、
/// `advance_tsf_probe` / `send_keys` 後に drain する。
pub(crate) fn take_pending_end_composition() -> bool {
    TSF_OBS
        .pending_end_composition
        .swap(false, Ordering::Relaxed)
}

/// 保留中の `StartComposition`/`EndComposition`（候補窓 SHOW/HIDE の latch）を捨てる。
///
/// IME OFF とフォーカス変更は、それまでの composition セッションの終わりを意味する。latch が
/// drain されないまま残ると、次の send_keys/WM_DRAIN で**前のセッションの SHOW**が新しい状態へ
/// `StartComposition` として配られる（OffCold では `StartComposition while engine off`、
/// cold/warm では存在しない composition で `OnComposing` に入る）。`ImeOff`・`FocusChange` の
/// GjiFsm 通知の直前に呼ぶ。
pub(crate) fn discard_pending_composition_events() -> bool {
    let start = take_pending_start_composition();
    let end = take_pending_end_composition();
    start || end
}

// ── IME 種別 ──

/// フォアグラウンドで使用中の IME の種別。
///
/// `gji_monitor_ok` の状態から派生する（新たなアトミック不要）。
/// GJI が検出されていなければ MS-IME（または互換 IME）とみなす。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ActiveImeKind {
    /// Google 日本語入力が起動・検出済み。
    GoogleJapaneseInput,
    /// GJI 非検出 — MS-IME（または互換 IME）と推定。
    MicrosoftIme,
}

impl ActiveImeKind {
    /// この IME が修飾付きのモードキー（0xF0〜0xF4）を素のキーと同じに扱うか（ADR-281）。
    ///
    /// GJI/Mozc 系は 0xF0〜0xF4 の Ctrl・Shift・Alt を捨てる。Microsoft IME 本体は、CLSID で本体と同定できたときだけ
    /// ひらがな（0xF2）の Ctrl が素のキーと同じ（CI 実測）。未検出（`tsf_active_kind=0`）は安全デフォルトの
    /// `MicrosoftIme` で、本体と同定されていないので `Unknown`（起動直後と TIP の切り替え直後の約 2〜4 秒は従来どおり予測しない）。
    #[must_use]
    pub(crate) const fn mode_key_modifiers(
        self,
        ms_ime_native_identified: bool,
    ) -> crate::state::key_effect_predictor::ModeKeyModifiers {
        use crate::state::key_effect_predictor::ModeKeyModifiers;
        match self {
            Self::GoogleJapaneseInput => ModeKeyModifiers::DroppedByGjiMozc,
            Self::MicrosoftIme if ms_ime_native_identified => {
                ModeKeyModifiers::MsImeNativeCtrlOnHiragana
            }
            Self::MicrosoftIme => ModeKeyModifiers::Unknown,
        }
    }
}

/// ADR-089 §2.8: windows-gated な観測型から ungated な `ImeKindId` への唯一の
/// 変換点（`focus/class_names.rs` の `From<AppImeProfile> for ImePolicyProfile`
/// と同じ形）。
impl From<ActiveImeKind> for crate::state::ime_kind::ImeKindId {
    fn from(kind: ActiveImeKind) -> Self {
        match kind {
            ActiveImeKind::GoogleJapaneseInput => Self::Gji,
            ActiveImeKind::MicrosoftIme => Self::MsIme,
        }
    }
}

// ── 下位モジュールへの委譲 ──
//
// GJI I/O モニターと WinEvent 観察フックは専用モジュールに分離している。
// 外部からは引き続き `crate::tsf::observer::*` として参照できるよう re-export する。

#[cfg(windows)]
pub use super::gji_monitor::start_monitor_thread;
#[cfg(windows)]
pub use super::win_event_obs::{install_observation_hooks, WinEventHookGuard};

#[cfg(test)]
mod tests {
    use super::*;

    /// `TSF_OBS` はプロセス全体のグローバル状態のため、テスト間の競合を防ぐロック
    /// (`probe.rs`/`literal_detect_fsm.rs`と共有、詳細は`TSF_OBS_TEST_LOCK`のdoc参照)。
    use super::TSF_OBS_TEST_LOCK as TEST_LOCK;

    /// ADR-281 (i): IME 種別が未検出の間は、修飾付きの 0xF0〜0xF4 を予測しない。
    ///
    /// 未検出（`tsf_active_kind=0`）は `MicrosoftIme` の安全デフォルトで、本体と同定されていないので `Unknown`。
    /// GJI と判定されたときだけ予測し、MS-IME 本体と同定できたときは 0xF2 の Ctrl だけ予測する。
    #[test]
    fn adr281_ime_kind_decides_which_mode_key_modifiers_are_dropped() {
        use crate::state::key_effect_predictor::ModeKeyModifiers as M;
        let obs = TsfObservations::new();
        assert!(!obs.ime_kind_detected(), "初期値は未検出");
        assert_eq!(obs.active_ime_kind(), ActiveImeKind::MicrosoftIme);
        assert_eq!(
            obs.active_ime_kind()
                .mode_key_modifiers(obs.ms_ime_native_identified()),
            M::Unknown
        );
        obs.set_tsf_active_kind(ActiveImeKind::GoogleJapaneseInput);
        assert_eq!(
            obs.active_ime_kind()
                .mode_key_modifiers(obs.ms_ime_native_identified()),
            M::DroppedByGjiMozc
        );
        // GJI から MS-IME 本体へ切り替えたら、本体と同定されるまでは予測しない側へ戻る。
        obs.set_tsf_active_kind(ActiveImeKind::MicrosoftIme);
        assert_eq!(
            obs.active_ime_kind()
                .mode_key_modifiers(obs.ms_ime_native_identified()),
            M::Unknown
        );
        obs.ms_ime_native_identified
            .store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(
            obs.active_ime_kind()
                .mode_key_modifiers(obs.ms_ime_native_identified()),
            M::MsImeNativeCtrlOnHiragana
        );
    }

    /// BUG-176: 接続直後の `gji_last_io_ms`（累積カウンタ初回読み）は実 I/O ではない。接続後の実 I/O は区別できる。
    #[test]
    fn gji_io_attach_artifact_is_distinguished_from_real_io() {
        // 未接続(0)は判定しない。
        assert!(!gji_io_is_attach_artifact(500, 0));
        // 接続時刻以前の値(接続時の初回読み)は実 I/O ではない。
        assert!(gji_io_is_attach_artifact(1000, 1000));
        assert!(gji_io_is_attach_artifact(990, 1000));
        // 接続後に更新された値は実 I/O。
        assert!(!gji_io_is_attach_artifact(1001, 1000));
    }

    /// IME OFF/フォーカス変更で保留の SHOW/HIDE latch が捨てられ、次の drain で前セッションの
    /// `StartComposition` が配られない(ADR-213 P2b の CI で `StartComposition while engine off`)。
    #[test]
    fn discard_pending_composition_events_clears_both_latches() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        TSF_OBS
            .pending_start_composition
            .store(true, Ordering::Relaxed);
        TSF_OBS
            .pending_end_composition
            .store(true, Ordering::Relaxed);
        assert!(discard_pending_composition_events());
        assert!(!take_pending_start_composition());
        assert!(!take_pending_end_composition());
        // 何も保留が無ければ false。
        assert!(!discard_pending_composition_events());
    }

    // ── BUG-39: literal_session_confirmed の世代付け回帰テスト ─────────────

    /// 確認していない状態（`cold_seq=0` 番人値）では、どの世代を問い合わせても
    /// 確認済みにならない。
    #[test]
    fn unconfirmed_state_is_never_confirmed() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_literal_session_confirmed();

        assert!(!literal_session_confirmed(Generation::new(1)));
        assert!(!literal_session_confirmed(Generation::new(301)));
    }

    /// `mark_literal_session_confirmed(cold_seq)` で記録した世代と同じ `cold_seq` を
    /// 問い合わせれば確認済みになる。
    #[test]
    fn same_generation_query_is_confirmed() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_literal_session_confirmed();

        mark_literal_session_confirmed(Generation::new(301));

        assert!(literal_session_confirmed(Generation::new(301)));
    }

    /// BUG-39 の核心: `mark_literal_session_confirmed(Generation::new(301))` 後、
    /// `reset_literal_session_confirmed()`（候補ウィンドウ HIDE、`GjiFsm` の epoch 欠如で
    /// 握り潰されうる）が一切呼ばれなくても、新しい cold-start で `cold_seq` が進めば
    /// （FocusChange・NativeF2Consumed 等を経て実際に新しい probe/warmup が走った結果）
    /// 古い世代の確認は自動的に無効になる。フォーカス変更・長時間 idle・アプリ切替を
    /// またいで「前セッションで確認済み」が持ち越され、新しい cold セッションの literal
    /// 漏れが reactive literal-detect に検出されなくなる実機バグ（Windows Terminal で
    /// "こっか"→"koっか"）の回帰防止。
    #[test]
    fn new_cold_generation_invalidates_prior_confirmation_without_explicit_reset() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_literal_session_confirmed();

        mark_literal_session_confirmed(Generation::new(301));
        assert!(literal_session_confirmed(Generation::new(301)));

        // reset_literal_session_confirmed() を挟まずに次の cold-start が
        // cold_seq=302 として走った場合を模擬する。
        assert!(
            !literal_session_confirmed(Generation::new(302)),
            "古い世代(301)の確認は新しい世代(302)の問い合わせには適用されないべき"
        );
    }

    /// `reset_literal_session_confirmed()`（候補ウィンドウ HIDE）は同一世代内でも
    /// 明示的に「未確認」へ戻す（BUG-24 の「次の1語は再確認」という保守的な挙動を
    /// 引き続き提供する、世代比較はこれを代替するのではなく補完する）。
    #[test]
    fn explicit_reset_invalidates_same_generation_confirmation() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_literal_session_confirmed();

        mark_literal_session_confirmed(Generation::new(301));
        assert!(literal_session_confirmed(Generation::new(301)));

        reset_literal_session_confirmed();

        assert!(!literal_session_confirmed(Generation::new(301)));
    }

    // ── ADR-171: candidate_was_seen の同期消費 ──────────────────────────

    /// ADR-171「BUG-113再導入にならない理由」の前提: `reset_candidate_was_seen()`
    /// は呼び出しと同時に（次の drain/timer 等を待たず）`candidate_was_seen()`
    /// を `false` へ切り替える。`ime_controller.rs::apply_mechanism` の
    /// GjiDirect アームは、override 送信（`send_ime_mode_key`）が成功した
    /// 直後にこの関数を呼ぶことで、同一バッチ内の2つ目の `SetOpen` effect が
    /// 新しく構築する `view` が同じ desync 証拠を再度読んでしまう
    /// （BUG-113型の二重送信を再導入する）ことを防いでいる。
    ///
    /// このテストは `apply_mechanism` 自体（実 Win32 `SendInput` を伴うため
    /// このモジュールの `#[cfg(test)]` からは意図的に呼ばない、
    /// `ime_controller.rs` 側のテストが `shadow_on=None`/`Some(false)` の
    /// 組み合わせで一貫して実送信を避けている設計と同じ理由）ではなく、
    /// その前提となる「消費が同期的であること」自体を固定する
    /// （/code-review指摘: この保証を検証する自動テストが無かった）。
    /// 将来 `reset_candidate_was_seen()` が非同期化・遅延化されると、
    /// この保証が崩れ2つ目のeffectが二重送信しうる——その変化をこのテストが
    /// 検知する。
    #[test]
    fn reset_candidate_was_seen_takes_effect_synchronously() {
        let _g = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // EVENT_OBJECT_SHOW 相当（win_event_obs.rs が実際に立てる値）を模擬する。
        TSF_OBS.candidate_was_seen.store(true, Ordering::Relaxed);
        assert!(candidate_was_seen());

        // apply_mechanism の GjiDirect アームが override 送信成功直後に呼ぶ。
        reset_candidate_was_seen();

        // 呼び出し直後（他のイベント処理を挟まず）に false が読める必要がある
        // ——これが同一バッチ内の2つ目の effect が正しく AlreadyMatched に
        // 落ちるための前提。
        assert!(
            !candidate_was_seen(),
            "reset_candidate_was_seen() は同期的に candidate_was_seen() へ反映されなければ \
             ならない（次の apply の view 構築が古い desync 証拠を再度読んでしまう）"
        );
    }
}
