//! 統合イベントジャーナル: エンジン + IME 両イベントを時系列で記録するリングバッファ。
//!
//! ダンプトリガー（Alt+変換→Alt+無変換 を 2 回連続）で
//! `%TEMP%/awase_journal_<tick_ms>.json` に書き出す。
//!
//! タイムスタンプは `quanta::Clock` 由来（注入可能、テスト時はモック化可能）。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

pub use crate::journal_policy::LaneKind;

pub const DEFAULT_CAPACITY: usize = 2048;
pub const STATE_LANE_CAPACITY: usize = LaneKind::State.capacity();
pub const TIMING_LANE_CAPACITY: usize = LaneKind::Timing.capacity();
pub const ACTUATION_LANE_CAPACITY: usize = LaneKind::Actuation.capacity();
pub const KEY_INPUT_LANE_CAPACITY: usize = LaneKind::KeyInput.capacity();

const TRIGGER_WINDOW: Duration = Duration::from_secs(3);

// ── DumpError ─────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum DumpError {
    #[error("シリアライズ失敗: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("ファイル書き込み失敗 {path}: {source}")]
    Write {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
}

// ── JournalEntry ─────────────────────────────────────────────────────────────

/// キーイベントの軽量サマリ（serde 対応）
#[derive(Debug, Serialize)]
pub struct KeyEventSummary {
    pub vk_code: u16,
    pub scan_code: u32,
    pub is_down: bool,
    pub injected: bool,
    pub timestamp_us: u64,
    pub key_class: &'static str,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// `ctrl` が他アプリの注入 Ctrl の期限内記録(ADR-249)で立った値か。物理 Ctrl が無いのに `ctrl=true` の行を誤読しないための印。
    pub foreign_ctrl: bool,
    /// Alt なりすまし由来で vk を書き換えたイベントか(`RawKeyEvent::impersonated`、ADR-255)。遅いルールの判断の読み取り用。
    pub impersonated: bool,
}

impl KeyEventSummary {
    #[must_use]
    pub fn from_raw(event: &awase::types::RawKeyEvent) -> Self {
        use awase::types::KeyEventType;
        Self {
            vk_code: event.vk_code.0,
            scan_code: event.scan_code.0,
            is_down: matches!(event.event_type, KeyEventType::KeyDown),
            injected: event.injected,
            timestamp_us: event.timestamp,
            key_class: variant_name(event.key_classification),
            alt: event.modifier_snapshot.alt,
            ctrl: event.modifier_snapshot.ctrl,
            shift: event.modifier_snapshot.shift,
            foreign_ctrl: event.foreign_ctrl,
            impersonated: event.impersonated,
        }
    }
}

/// drift correction が Blind GiveUp に到達した瞬間の診断情報。
#[derive(Debug, Clone, Serialize)]
pub struct DriftGiveUpDiagnosticRecord {
    pub desired_open: bool,
    pub observed_open: bool,
    pub drift_duration_ms: u64,
    pub observation_source: Option<crate::state::ime_event::ObservationSource>,
    pub observation_confidence: Option<crate::state::ime_event::ObservationConfidence>,
    pub sent_vk: Vec<ImeVkDiagnostic>,
    pub intent_source: Option<crate::state::ime_event::UserIntentSource>,
    pub layout_name: String,
    pub half_width_alnum_toggle_active: bool,
}

/// 遅いルール(`[[keymaps]] ime = "off"`、ADR-255)の判断の記録。ルールに当たった打鍵(`find_late_match` が `Some`)だけ残す
/// (当たらない打鍵は毎回記録しない)。手書きの `[late-keymap]` debug ログ 2 行の置き換え(1:1、debug のまま)。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct LateKeymapRecord {
    pub vk_code: u16,
    /// 発動した(`true`)か、見送った(`false`)か。
    pub fired: bool,
    /// 発動したとき、`to` のキーの数。
    pub send_keys: Option<usize>,
    /// 見送ったとき、その理由(`LateKeymapSkip::label`)。
    pub skip_reason: Option<&'static str>,
}

/// 窓切替直後・長い無操作のあとのエピソード 1 件の影の判定の結果（ADR-263 PR 2a。挙動を変えない観測）。
///
/// **キー位置（どのキーを打ったか）の列は含まない**。打鍵ごとの対数尤度比の増分の列と、親指との重なりが出たかだけ。
/// 「エピソードの後で重なりが出た = 日本語だった」を正解のラベルにして、閾値を中身なしで再校正する。
#[derive(Debug, Clone, Serialize)]
pub struct LangDetectRecord {
    /// 契機（`window-switch` / `idle`）
    pub trigger: &'static str,
    /// 判定（`japanese` / `not-japanese` / `undecided`）
    pub verdict: &'static str,
    /// 日本語と判定した根拠（`thumb-overlap` / `likelihood`）。日本語でなければ `None`
    pub evidence: Option<&'static str>,
    /// エピソードを閉じた理由（`decided` / `max-keys` / `timeout` / `window-changed` / `excluded-key` / `non-material-key`）
    pub stop: &'static str,
    /// 数えた文字キーの Down の数
    pub presses: u32,
    /// 最終の対数尤度比（nats）
    pub llr: f32,
    /// 打鍵ごとの対数尤度比の増分（nats）
    pub llr_trace: Vec<f32>,
    /// 開始時の無操作の長さ（ミリ秒）
    pub idle_ms: u64,
    /// エピソードの長さ（ミリ秒）
    pub duration_ms: u64,
    /// 窓の IME プロファイル（`standard` / `imm32-unavailable` / `tsf-native` / `input-relay`）。
    /// 実測学習で降格された窓と静的リスト由来の窓は、ここでは区別しない（プロセス名・クラス名と cache.toml で後から引く）
    pub profile: &'static str,
    /// 判定時点の belief（IME が開いているか。書き込みの**前**の値）。不明なら `None`
    pub belief_open: Option<bool>,
    /// 判定に応じた動作（`none` / `hiragana-sent`〔日本語→ひらがなキー〕/ `ime-off-sent`〔英数→IME OFF〕/
    /// `observe-only`〔保持しなかったエピソードの日本語判定〕/ `skipped-belief-off` / `skipped-observed-window` /
    /// `skipped-focus-lag` / `skipped-explicit-off` / `skipped-explicit-on` / `skipped-modifier-held` /
    /// `skipped-send-failed` / `half-width-alnum-entered` / `half-width-alnum-rebuilt-from-return`〔戻り待ちのある窓で入り直さず立て直した。BUG-220〕 / `skipped-toggle-unavailable`）。`observe` では日本語と判定したエピソードが `observe-only`、それ以外は `none`
    pub action: &'static str,
    /// 保持中に前面窓が変わって捨てた打鍵の数
    pub discarded: u32,
    /// 同じ窓の直前のエピソードの判定（`japanese` / `not-japanese` / `undecided`。ADR-280 C1 を測る観測）。直前が無い・
    /// 記憶から落ちた（窓ごとの記憶は直近 8 窓まで）・起動後の最初のエピソードなら `None`
    pub prev_verdict: Option<&'static str>,
    /// 直前のエピソードが閉じてから、このエピソードが**始まる**までの経過（ミリ秒。`prev_verdict` が `None` なら `None`）
    pub prev_elapsed_ms: Option<u64>,
    /// 判定時点の belief（`belief_open`）が、どの経路で決まったかの分類名（ADR-280 D4 の内訳。書き込みの**前**の値。
    /// `intent-store` / `force-guard` / `explicit-intent` / `key-effect` / `derive-high` / `derive-medium` / `indicator-glyph` /
    /// `most-recent-trusted` / `desired-fallback`）
    pub belief_basis: &'static str,
    /// 『日本語でない』の確定に使ったモデル（`lr` = 追加式ロジスティック回帰 / `kana-ngram` = 仮名 n-gram の尤度比）
    pub decider: &'static str,
    /// 追加式ロジスティック回帰（`tools/lang-detect-model/`）の累積 log-odds（日本語が正）。常に記録する（`decider` が `lr` なら
    /// 『日本語でない』の確定にも使う）。表が無い・打鍵が 1 つも数えられなかったら `None`（直列化しない）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_llr: Option<f32>,
    /// 追加式ロジスティック回帰の打鍵ごとの増分（log-odds）。キー位置は含まない。空なら直列化しない
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lr_trace: Vec<f32>,
    /// 追加式ロジスティック回帰の累積が -4.0（`ime_on_eisu` の既定の閾値）以下になった最初の打鍵の番号（1 始まり）。無ければ `None`。
    /// 実際の確定は `decider` と設定の閾値で決まる（この列は閾値を固定した比較用）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lr_not_japanese_at: Option<u32>,
}

/// 入力インジケーターの字形の取り込み 1 回の結果(ADR-261 段階 1。挙動を変えない観測。**belief には入れない**)。
///
/// 前面窓が変わってから一定時間後に、インジケーターの矩形を取り込んで前処理まで進めた結果だけを残す。**元の画素・字形の
/// 画像は記録しない**(大きさ・前景の点数・所要だけ。決定 7)。読める窓での直接の読みとの一致率は、見本の表ができる
/// 次の段階で突き合わせる。
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndicatorGlyphRecord {
    /// 結果(`captured` = 前処理まで通った / `miss`)
    pub verdict: &'static str,
    /// `miss` の理由(`no-indicator` / `ambiguous-indicator` / `bad-rect` / `capture-failed` / `empty-glyph`)
    pub miss_reason: Option<&'static str>,
    /// 取り込んだ矩形の大きさ(物理ピクセル。DPI に比例する)。取り込めなかったときは 0
    pub width: u32,
    pub height: u32,
    /// 前処理後(高さ 96)の前景の点数。前処理まで進まなかったときは 0
    pub dots: u32,
    /// 取り込み〜前処理の所要(ミリ秒)
    pub read_ms: u32,
    /// 前面窓の変化から取り込むまで待った時間(ミリ秒。字形は実状態に 0.2〜0.7 秒遅れて追随する)
    pub delay_ms: u32,
    /// 依頼した時点の窓の IME プロファイル(`standard` / `imm32-unavailable` / `tsf-native` / `input-relay`)
    pub profile: &'static str,
    /// 依頼した時点の belief(IME が開いているか)。不明なら `None`
    pub belief_open: Option<bool>,
    /// 見本の表に照合して採ったラベル(`closed` / `kana` / `eisu`)。照合が `Miss` のとき・取り込めなかったときは `None`
    pub reading: Option<&'static str>,
    /// 最近傍の見本のクラス(`hiragana` / `full-katakana` / …。ラベルより細かい診断用)と、その見本の出所(`common` / `same-env`)
    pub reading_class: Option<&'static str>,
    pub reading_origin: Option<&'static str>,
    /// 照合が `Miss` の理由(`empty-table` / `too-far` / `ambiguous`)
    pub match_miss: Option<&'static str>,
    /// 最近傍の距離と、次点との距離比(どちらも 100 倍の整数。距離比は 9999 で頭打ち)
    pub distance_x100: Option<u32>,
    pub ratio_x100: Option<u32>,
    /// その時点の belief の粗いラベル(`closed` / `kana` / `eisu`)。確認された状態でなければ `None`
    pub belief_label: Option<&'static str>,
    /// `reading` と `belief_label` が一致したか(どちらかが無ければ `None`)。読める窓(`standard`)では直接の読みとの一致、
    /// 観測の無い窓(`imm32-unavailable`)では belief とのずれ(意味が違うので件数は別に数える)
    pub agree: Option<bool>,
    /// 開閉の軸だけの一致（`reading` が `closed` ⇔ belief が閉）。belief の入力モードが不明（`belief_label` が `None`）でも出る。
    /// 読める窓では直接の読みとの一致、観測の無い窓・TSF ネイティブの窓では belief とのずれ（意味が違うので件数は別に数える）
    pub agree_open: Option<bool>,
    /// この取り込みを見本として表に足したか(読める窓で、ラベルが同じ・字形が落ち着いているときだけ)
    pub collected: bool,
    /// 照合した表(矩形の大きさ別)の見本の数
    pub table_size: u32,
    /// この窓が字形を belief に使う対象になる段階（`unobserved` / `all` / `none`。ADR-273 D3・Q2。記録だけで belief には入れない）。
    /// 設定が `observe` のままでも出る（段階 2 の前提の件数を数えるため）。取り込めなかったときは `None`
    pub would_scope: Option<&'static str>,
    /// 対象の窓だったとして、柵を通って報告されたか（`reported` / `miss-changed` / `ignored` / `mozc-window` / `fenced:<理由>`）。
    /// `miss-changed` は「字形が表に無い状態に変わった（取り消しの条件を満たした）」の意味で、observe の段階では枠が空なので実際に
    /// 取り消したかは問わない。記録だけで belief には入れない。対象外の窓・照合できなかったときは `None`
    pub would_report: Option<&'static str>,
    /// 柵を通った読みを今記録したら、belief を**字形が決めるか**（明示意図・予測・新鮮な Medium 以上などが勝てば偽）。
    /// D2 の (a)〜(e) の件数（段階 2 の前提）。`would_report` が `reported` のときだけ出る
    pub would_decide: Option<bool>,
    /// `would_decide` が真のとき、字形の値が今の belief と**違うか**（belief を変える件数）
    pub would_flip: Option<bool>,
    /// ADR-283 G2(観測のみ): 今この読みを候補 Z([`crate::state::scope_belief::ScopeBelief`])へ入れたら、Z が
    /// 試算に使ったか（対象の窓・D4〔テキストの欄〕・柵を通ったか。`scope_shadow_glyph_preview` が `Some` を返したか）。
    /// 記録だけで、本番の Z（`belief_v2` の入力源）には一切書かない
    pub would_decide_z: Option<bool>,
    /// `would_decide_z` が真のとき、今の Z の値と**違うか**（Z を変えうる件数）
    pub would_flip_z: Option<bool>,
}

/// ADR-265 段階 1: mozc-readable の共有メモリ（48 バイト、version 2）の読み（挙動を変えない観測。**belief には入れない**）。
///
/// フォーカスが変わった tick と、前回の記録から結論が変わった tick にだけ残す。読んだ時点の belief（`belief_open`・
/// `belief_mode`）を添えるのは、読める窓での一致率と、観測の無い窓でのずれを、実ジャーナルで後から突き合わせるため。
/// ウィンドウのクラス名・プロセス名・タイトルは含めない（`FocusTransition` と時刻で突き合わせられる）。
#[derive(Debug, Clone, Serialize)]
pub struct MozcShmRecord {
    /// きっかけ（`focus` / `change`）
    pub trigger: &'static str,
    /// 読んだ経路（`local` / `app-container`）
    pub route: &'static str,
    /// 結論（`accepted` / `rejected` / `failed`）
    pub verdict: &'static str,
    /// `rejected` の理由（`bad-magic` / `version-too-old` / `torn` / `unpublished` / `pid-mismatch` / `inactive`）、
    /// または `failed` の理由（`not-found` / `denied` / `retries-exhausted` / 経路を始められなかった段）
    pub reason: Option<&'static str>,
    /// `denied` のときの NTSTATUS
    pub nt_status: Option<u32>,
    /// `accepted` のときのブロックの `version`
    pub version: Option<u32>,
    /// `accepted` のときの TSF から見える IME の開閉
    pub tsf_open: Option<bool>,
    /// `accepted` のときの TSF から見える入力モード（範囲外の値なら `None`）
    pub tsf_mode: Option<&'static str>,
    /// `accepted` のときの Mozc のセッションから見た IME の開閉
    pub effective_open: Option<bool>,
    /// `accepted` のときの Mozc のセッションから見た入力モード（範囲外の値なら `None`）
    pub effective_mode: Option<&'static str>,
    /// 読み取りの所要（マイクロ秒）
    pub read_us: u32,
    /// 読んだ時点の窓の IME プロファイル（`standard` / `imm32-unavailable` / `tsf-native` / `input-relay`）
    pub profile: &'static str,
    /// 読んだ時点の belief（IME が開いているか）
    pub belief_open: Option<bool>,
    /// 読んだ時点の belief（入力モード。`Debug` 表記）
    pub belief_mode: Option<String>,
    /// 読んだスレッドの ID（フォーカスを持つ窓のスレッド。窓の出どころ〈hwndFocus / hwndActive〉までは区別できない）
    pub thread_id: u32,
    /// 読んだプロセスの ID（ブロックの `process_id` の照合に使った値）
    pub process_id: u32,
}

/// ADR-279 案 P の段階 P0(観測だけ): 明示 OFF の意図が残っている間の IMM の読みの、開の連続の節目
/// (`state::drift_follow_would`)。**挙動を変えない**(IME へは書かず、belief・Engine・意図も変えない)。
///
/// 連続の始まり(`start`)、`follow_after_ms`(`DRIFT_CORRECTION_BLIND_REARM_COOLDOWN_MS`=3000ms)に初めて達したとき
/// (`class=open-native` なら「追随すべきだった」= `would-follow`、`open-alnum` なら `alnum-open`)、連続の終わり(`end`)
/// にだけ残す(読みごとには残さない)。打鍵の内容・窓のクラス名・タイトルは含めない。
#[derive(Debug, Clone, Serialize)]
pub struct DriftFollowWouldRecord {
    /// 節目(`start` / `would-follow` / `alnum-open` / `end`)
    pub event: &'static str,
    /// 連続の種類(`open-native` / `open-alnum`)
    pub class: &'static str,
    /// 連続の長さ(最初から最後の柵の後の読みまで、ms)
    pub elapsed_ms: u64,
    /// `end` のとき、`follow_after_ms` に達していたか
    pub crossed: Option<bool>,
    /// `end` のとき、終わった理由(`EndReason::label`)
    pub end_reason: Option<&'static str>,
    /// 読んだ conv(`end` で読みが連続の終わりの理由のとき、その読みの conv)
    pub conv: Option<u32>,
    /// 窓の IME 種別(`gji` / `ms-ime`)
    pub ime: &'static str,
    /// 窓の IME プロファイル(`imm32-unavailable` など)
    pub profile: &'static str,
}

/// ADR-295: 入力中・変換中なので belief(旧・候補 Z)に入れずに捨てた IMM 系の「閉」の読み(1 件ごと)。
///
/// 読みの源・窓・IME・入力中と判断した証拠(どれが立ったか)・conv を残す(所有者の判断 U3)。偽の閉の出どころ(BUG-219・BUG-223)を
/// 実ジャーナルで後から確かめるため。打鍵の内容・窓のタイトルは含めない。
#[derive(Debug, Clone, Serialize)]
pub struct ClosedReadHeldRecord {
    /// 経路(`observed` = 観測の書き込み口 / `direct-follow` = ADR-188/244 の直接観測の窓 / `external-change` = ADR-205 の監視窓)
    pub via: &'static str,
    /// 読みの源(`ObservationSource` の `Debug` 表記)
    pub source: String,
    /// 読みの信頼度(`Low` / `Medium` / `High`。監視窓・直接観測の窓は書き込む予定だった `ObserverPoll` の `Medium`)
    pub confidence: String,
    /// 窓のハンドル(観測が持つ hwnd、無ければ今のフォーカス。どちらも無ければ `None`)
    pub hwnd: Option<u64>,
    /// 窓のクラス名(取れたときだけ)
    pub class: Option<String>,
    /// 窓のスレッドの ID(取れたときだけ)
    pub thread_id: Option<u32>,
    /// IME(保留するのは GJI 系だけなので常に `gji-family`。Google 版と Mozc 系は区別しない)
    pub ime: &'static str,
    /// 証拠: 観測の composing
    pub observed_composing: bool,
    /// 証拠: 旧の belief の追跡の段階(`none` / `typing` / `conv-*` / `indeterminate`)
    pub tracked_stage: &'static str,
    /// 証拠: 候補 Z の追跡の段階
    pub z_tracked_stage: &'static str,
    /// 証拠: GJI の候補窓の可視
    pub gji_candidate_visible: bool,
    /// 証拠: 直近の GJI の書き込み
    pub gji_recent_write: bool,
    /// この読み自身の conv(直接観測の窓の読みだけが持つ。ほかは `None`。直前に観測した conv は ADR-239 の固定で読まない)
    pub conv: Option<u32>,
}

/// ADR-282 V1(shadow、観測のみ): 旧の belief(`effective_open`・`input_mode`)と、並走させた候補 Z(`state::scope_belief`)の
/// 読み出しの比較。**挙動を変えない**(Z は Engine・IME への書き込み・意図に何も入れない)。
///
/// 窓切替(`trigger=focus`)では毎回、それ以外は「開閉」「開かつかな(Engine の活性に効く、O1)」の旧・Z の組が変わったときだけ
/// 残す。打鍵の内容・窓のクラス名・タイトルは含めない。
#[derive(Debug, Clone, Serialize)]
pub struct BeliefV2Record {
    /// 記録の契機(`focus` / `explicit` / `observed` / `key` / `other`)
    pub trigger: &'static str,
    /// 旧の開閉(`effective_open`)
    pub old_open: bool,
    /// 旧の開閉の根拠(`effective_open_basis` と同じ分類)
    pub old_basis: &'static str,
    /// 旧の入力モード(`kana` / `eisu` / `kana-input` / `unknown`)
    pub old_mode: &'static str,
    /// Z の開閉
    pub z_open: bool,
    /// Z の開閉の根拠(`z-explicit` / `z-observed-*` / `z-inherited` / `z-measured-prior` / `z-default`)
    pub z_basis: &'static str,
    /// Z の入力モード
    pub z_mode: &'static str,
    /// 開閉が食い違っているか
    pub open_differs: bool,
    /// 「開かつかな」(Engine の活性の入力、O1)が食い違っているか
    pub kana_on_differs: bool,
    /// Z に渡した窓の事実: IMM 系の観測を反証に使える窓か
    pub imm_trusted: bool,
    /// Z に渡した窓の事実: 入場時に開を引き継ぐ窓か(O5)
    pub inherit_open_on_entry: bool,
    /// Z に渡した窓の事実: awase の起動後に作られたスレッドに初めて入ったか(O9)
    pub new_thread: bool,
}

/// shadow IME トグル(`runtime/key_pipeline.rs::kp_stage_shadow_ime_toggle` ほか)の判断の段(ADR-250 段階 4-1)。
///
/// 手書きの `[shadow-toggle]` ログ 11 行を置き換える(1:1)。`emit_tracing` は段ごとに**元の手書き行と同じレベル**
/// (下の [`Self::is_info`])と target(`awase_windows::runtime::key_pipeline`)で出す。
/// `capture 失敗`(async ブロックの中、`with_app` の外で journal に触れない)の 1 行は手書きのまま残す。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ShadowToggleStep {
    /// 注入された IME キーはユーザー意図に昇格させない(BUG-14)。info。
    InjectedNotPromoted,
    /// Engine が同じ打鍵の `SetOpen` を出すので shadow は昇格も書き込みもしない(ADR-208 D1)。info。
    EngineOwnsOpenKey,
    /// intent を昇格した。info。
    IntentPromoted,
    /// belief が既に向きと一致していて apply-ime を見送る。debug。
    NoOp,
    /// TurnOn(IME 既に open)+ 半角英数トグル ON 中 → トグル OFF 処理へ委譲。info。
    TurnOnDelegatedToToggleOff,
    /// TurnOn(IME 既に open)+ ObservedEisu → AssumedRomaji にリセット。info。
    TurnOnEisuReset,
    /// IME ON + 半角英数トグル ON 中 → トグル OFF 処理へ委譲。info。
    ImeOnDelegatedToToggleOff,
    /// IME ON + ObservedEisu → AssumedRomaji にリセット(engine 即活性化)。info。
    ImeOnEisuReset,
    /// no-op だが物理キーは Suppress される窓 → 書く(ADR-208 D4)。info。
    NoOpWriteInSuppressWindow,
    /// 同じ押下で既に書いた/Engine が優先 → 書かない。debug。
    ClaimDeclined,
    /// 明示 apply を dispatch した。debug。
    ExplicitApplyDispatched,
}

impl ShadowToggleStep {
    /// 置き換えた手書き行のレベルが info か(`false` なら debug)。
    #[must_use]
    pub const fn is_info(self) -> bool {
        match self {
            Self::InjectedNotPromoted
            | Self::EngineOwnsOpenKey
            | Self::IntentPromoted
            | Self::TurnOnDelegatedToToggleOff
            | Self::TurnOnEisuReset
            | Self::ImeOnDelegatedToToggleOff
            | Self::ImeOnEisuReset
            | Self::NoOpWriteInSuppressWindow => true,
            Self::NoOp | Self::ClaimDeclined | Self::ExplicitApplyDispatched => false,
        }
    }

    /// journal・ログ用の名前。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::InjectedNotPromoted => "InjectedNotPromoted",
            Self::EngineOwnsOpenKey => "EngineOwnsOpenKey",
            Self::IntentPromoted => "IntentPromoted",
            Self::NoOp => "NoOp",
            Self::TurnOnDelegatedToToggleOff => "TurnOnDelegatedToToggleOff",
            Self::TurnOnEisuReset => "TurnOnEisuReset",
            Self::ImeOnDelegatedToToggleOff => "ImeOnDelegatedToToggleOff",
            Self::ImeOnEisuReset => "ImeOnEisuReset",
            Self::NoOpWriteInSuppressWindow => "NoOpWriteInSuppressWindow",
            Self::ClaimDeclined => "ClaimDeclined",
            Self::ExplicitApplyDispatched => "ExplicitApplyDispatched",
        }
    }
}

/// [`ShadowToggleStep`] の判断時点の事実(診断用。入力文字は含まない)。段ごとに使うフィールドだけ `Some` にする。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ShadowToggleRecord {
    pub step: ShadowToggleStep,
    pub vk_code: Option<u16>,
    pub scan_code: Option<u32>,
    /// `ShadowImeAction`(`TurnOn`/`TurnOff`/`Toggle`)。
    pub action: Option<&'static str>,
    /// `ShadowIntentKind`(`SyncKey`/`PhysicalImeKey`)。
    pub kind: Option<&'static str>,
    pub injected: Option<bool>,
    pub current_open: Option<bool>,
    pub new_open: Option<bool>,
    /// 押下台帳の判定(`PressClaim::label`)。
    pub claim: Option<&'static str>,
    pub imm_first: Option<bool>,
    /// `[gji-io]` との突き合わせ用のベースライン(診断専用、判定には使わない)。
    pub gji_write_ops: Option<u64>,
    pub gji_other_ops: Option<u64>,
    pub gji_other_bytes: Option<u64>,
}

impl ShadowToggleRecord {
    /// 段だけ決めた空の記録。使うフィールドを構造体更新構文で足す。
    #[must_use]
    pub const fn new(step: ShadowToggleStep) -> Self {
        Self {
            step,
            vk_code: None,
            scan_code: None,
            action: None,
            kind: None,
            injected: None,
            current_open: None,
            new_open: None,
            claim: None,
            imm_first: None,
            gji_write_ops: None,
            gji_other_ops: None,
            gji_other_bytes: None,
        }
    }
}

/// drift correction の計画(`DriftPlan`)が**変わった**ときの記録(ADR-250 段階 1、診断用)。
///
/// 前の tick と (計画の種類, 理由, 根拠, フォーカスの世代) が同じ連続は記録せず、次の edge の
/// `prev_*` に件数と継続時間だけを載せる(`DriftEdgeTracker`)。再生の入力にはしない(ADR-250 決定 4)。
#[derive(Debug, Clone, Serialize)]
pub struct DriftPlanRecord {
    /// `Idle` / `DeferToSettle` / `Act`。
    pub plan: &'static str,
    /// 理由名(`NoDrift` の各 variant・`SendImmCross`・`GiveUpStillParked` など)。
    pub reason: &'static str,
    /// 省略の根拠(`OmissionBasis`)。実際に送る `Send` は `None`。
    pub basis: Option<&'static str>,
    pub focus_gen: u32,
    pub desired_open: Option<bool>,
    pub observed_open: Option<bool>,
    pub prev_reason: Option<&'static str>,
    pub prev_ticks: Option<u32>,
    pub prev_duration_ms: Option<u64>,
}

impl From<crate::state::drift_plan::DriftEdge> for DriftPlanRecord {
    fn from(e: crate::state::drift_plan::DriftEdge) -> Self {
        Self {
            plan: e.plan,
            reason: e.reason,
            basis: e
                .basis
                .map(crate::state::drift_correction::OmissionBasis::label),
            focus_gen: e.focus_gen,
            desired_open: e.desired_observed.map(|(d, _)| d),
            observed_open: e.desired_observed.map(|(_, o)| o),
            prev_reason: e.prev.map(|p| p.reason),
            prev_ticks: e.prev.map(|p| p.ticks),
            prev_duration_ms: e.prev.map(|p| p.duration_ms),
        }
    }
}

/// awase が IME 制御目的で送った VK の診断用サマリ。
#[derive(Debug, Clone, Serialize)]
pub struct ImeVkDiagnostic {
    pub vk_code: u16,
    pub kind: &'static str,
    pub source: &'static str,
}

/// low-level hook の `[hook] IME-mode` ログと同じ情報。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct HookImeModeDiagnosticRecord {
    pub vk_code: u16,
    pub is_down: bool,
    pub self_injected: bool,
    pub injected: bool,
    pub scan: u32,
    pub since_prev_ime_mode_ms: Option<u64>,
}

/// `Decision` の種別サマリ
#[derive(strum::IntoStaticStr, Debug, Serialize)]
#[serde(tag = "kind")]
pub enum DecisionKind {
    PassThrough,
    PassThroughWith { effect_count: usize },
    Consume { effect_count: usize },
}

impl DecisionKind {
    #[must_use]
    pub fn from_decision(decision: &awase::engine::Decision) -> Self {
        use awase::engine::Decision;
        match decision {
            Decision::PassThrough => Self::PassThrough,
            Decision::PassThroughWith { effects } => Self::PassThroughWith {
                effect_count: effects.len(),
            },
            Decision::Consume { effects } => Self::Consume {
                effect_count: effects.len(),
            },
        }
    }
}

/// `runtime::transport::PhysicalKeyDisposition`（`pub(crate)`）の journal 記録用
/// サマリ。`DecisionKind` と同じブリッジパターン: `JournalEntry` は `pub` だが
/// 元の型は crate 内部専用のため、公開できる形に変換して持つ。
///
/// `decision`（`DecisionKind`、engine の意味論的判断）とは独立した配送判断。
/// BUG-90（PowerToys Mouse Without Borders 使用中に「英数」キーが効かない
/// 不具合）の調査で、`decision` だけでは `VK_DBE_ALPHANUMERIC` 等の DBE
/// モードキーが `PhysicalKeyDisposition::plan` によって Suppress されたか
/// （ImmCross プロファイルの無条件 Suppress、または GJI/MS-IME 稼働時の
/// `is_dbe_mode_key_down` 条件による Suppress）が journal から見えないこと
/// が判明したため追加した。
#[derive(strum::IntoStaticStr, Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind")]
pub enum PhysicalDispositionSummary {
    /// 元の物理キーイベントをそのまま OS に通した
    Allow,
    /// 元の物理キーイベントを消費した（OS に届けない）。
    /// `reason`: "imm-cross" / "imm32-off"
    /// （`PhysicalKeyDisposition::suppress_reason` 参照）。
    Suppress { reason: &'static str },
}

impl PhysicalDispositionSummary {
    /// `PhysicalKeyDisposition::suppress_reason` の戻り値をそのまま受け取る。
    /// `Some(reason)` なら `Suppress`、`None` なら `Allow`（disposition と reason は
    /// 定義上 1:1 に決まるため、disposition 自体を別引数で渡す必要はない）。
    ///
    /// 呼び出し元（`runtime/`）は `#[cfg(windows)]` のため、非 Windows では未使用になる。
    #[cfg_attr(not(windows), allow(dead_code))]
    #[must_use]
    pub fn new(reason: Option<&'static str>) -> Self {
        reason.map_or(Self::Allow, |reason| Self::Suppress { reason })
    }
}

/// `Output::flush_raw_tsf_literal_recovery` の結果サマリ（ADR-123）。
///
/// `DecisionKind`/`PhysicalDispositionSummary` と同じく、`output` モジュール
/// 内部の型（`output::RawRecoveryOutcome`、architecture guard
/// `output_and_tsf_production_code_do_not_reference_journal_directly` により
/// `output`/`tsf` 側からこの型を直接参照できないため）を journal 向けに
/// 変換して持つブリッジ型。`DecisionKind::from_decision`/
/// `PhysicalDispositionSummary::new` と異なりこちら向けの `from_*` は無く、
/// 変換は唯一の呼び出し元（`platform.rs::flush_raw_tsf_literal_recovery`）
/// のインライン `match` で行う——値をそのまま運ぶだけで判断ロジックを
/// 含まないため、`output` 側に変換関数を置く必要がない。
#[derive(strum::IntoStaticStr, Debug, Clone, Copy, Serialize)]
#[serde(tag = "kind")]
pub enum DeferredRecoveryOutcomeSummary {
    /// 段の開始時と flush 時で宛先（前景窓。取れなければ focus 世代）が変わっていたため、
    /// backspace/romaji/`pending_deferred` を丸ごと破棄した（ADR-246）。
    ///
    /// `backs`/`romaji_present` は破棄した `RAW_TSF_LITERAL` の中身、
    /// `deferred_vk_count` は破棄した `pending_deferred` の VK 数。
    /// `deferred_vk_count` だけでは「`pending_deferred` が元々空だった」と
    /// 「そもそも何も破棄しなかった」が journal 上で区別できないため、
    /// 3つとも独立に保持する（ADR-123 `/code-review` 指摘）。
    DiscardedStale {
        backs: usize,
        romaji_present: bool,
        deferred_vk_count: usize,
        /// 観測専用(ADR-246 Q3): literal 検出時と flush 時で前景スレッドの `hwndFocus` が変わったか。
        /// どちらかが取れなければ `None`。判断には使わない。
        focus_hwnd_changed: Option<bool>,
    },
    /// 無関係な別の give-up 由来の GJI reinit retry が polling 中だったため、
    /// `pending_deferred` の flush を見送った（次の flush 機会に委ねる）。
    SkippedWhilePolling,
    /// `pending_deferred` を実際に flush した（0 件なら「取り残しなし」）。
    Flushed {
        vk_count: usize,
        /// 観測専用(ADR-246 Q3): 予約ありの flush で、literal 検出時から前景スレッドの `hwndFocus` が変わったか。
        /// 予約が無い回・どちらかが取れない回は `None`。`Some(true)` は回収を送った上での変化（同じ前景窓内の移動の候補）。
        focus_hwnd_changed: Option<bool>,
    },
}

/// `send_input_safe` が送った 1 キーボードイベントの記録（不具合報告用、journal の
/// `SentInput` へ変換される）。`INPUT` の生値のうち、送信内容の再構成に要るものだけを持つ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentKeyEvent {
    /// `wVk`。Unicode 送信（`KEYEVENTF_UNICODE`）では 0。
    pub vk: u16,
    /// `wScan`。Unicode 送信では UTF-16 code unit そのもの。
    pub scan: u16,
    pub up: bool,
    pub unicode: bool,
    /// `dwExtraInfo`（自己注入マーカー。どの送信経路かの識別に使う）。
    pub marker: usize,
}

/// [`JournalEntry::SentInput`] の 1 イベント。[`SentKeyEvent`] の書き出し用の形で、
/// 1 報告に数千件載るため、既定値のフィールドは出さずに JSON を小さく保つ。
#[derive(Debug, Serialize)]
pub struct SentKeyEventSummary {
    /// `wVk`。Unicode 送信では 0。
    pub vk: u16,
    /// `wScan`（Unicode 送信では UTF-16 code unit）。
    pub scan: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub up: bool,
    /// Unicode 送信（`KEYEVENTF_UNICODE`）。`ch` はその code unit が単独の文字なら入る。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unicode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ch: Option<char>,
    /// `dwExtraInfo`（自己注入マーカー）。
    pub marker: usize,
}

impl From<SentKeyEvent> for SentKeyEventSummary {
    fn from(e: SentKeyEvent) -> Self {
        Self {
            vk: e.vk,
            scan: e.scan,
            up: e.up,
            unicode: e.unicode,
            ch: if e.unicode {
                char::from_u32(u32::from(e.scan))
            } else {
                None
            },
            marker: e.marker,
        }
    }
}

/// ジャーナルに記録するイベントの種別
#[derive(Debug, Serialize)]
#[serde(tag = "type")]
pub enum JournalEntry {
    /// エンジンのキー入力処理（on_input）
    ///
    /// `repeat_count`/`last_timestamp_us`/`last_elapsed_ms`（ADR-169）:
    /// OS auto-repeat による同一キーの連続 `KeyInput` は
    /// `UnifiedJournal::record_key_input` が1エントリへ畳み込む。
    /// `repeat_count == 1` は畳み込みなし（通常の単発イベント）。
    /// `last_timestamp_us`/`last_elapsed_ms` は畳み込んだ最後のイベントの
    /// 生時刻（`event.timestamp_us`/envelope の `elapsed_ms` と同じ系）。
    /// 畳み込みが起きても `JournalEnvelope.seq`/`elapsed_ms` は初回のまま
    /// 変更しない（seq 昇順の時刻単調性を壊さないため）。
    KeyInput {
        event: KeyEventSummary,
        state_before: String,
        state_after: String,
        decision: DecisionKind,
        physical: PhysicalDispositionSummary,
        repeat_count: u32,
        last_timestamp_us: u64,
        last_elapsed_ms: u64,
    },
    /// エンジンのタイマー処理（on_timeout）
    TimerFired {
        timer_id: usize,
        state_before: String,
        state_after: String,
    },
    /// IME 状態変更イベント（dispatch_event 経由の全 ImeEvent）。
    ///
    /// ADR-082「決定 1」: 旧 `ImeEvent { description: String }`（`format!("{event:?}")`
    /// の自由文字列）を廃止し、実 `state::ime_event::ImeEvent` をそのまま記録する。
    /// これにより journal が「読める」だけでなく「型として取り出せる」形式になる
    /// （`source`/`target`/`confidence` 等を文字列パースなしで参照できる）。
    ///
    /// `event_seq`/`tick_ms`（W-c）: `ImeEventLog` が採番した `EventTime` の
    /// `seq`（reducer の順序判断に使う番号）と `tick_ms`（`GetTickCount64` 由来）。
    /// `JournalEnvelope.seq`/`elapsed_ms` は journal 側の連番・経過時間で、reducer の入力
    /// （`ImeEventEnvelope.time`）とは別系統なので、イベントが既に持っている時刻を
    /// そのまま記録する。これは journal から `ImeModel` を再現するための**第一歩**であり、
    /// これだけでは再現に足りない。残るもの: `Instant`（`monotonic`）はシリアライズできず
    /// 記録しない／`ImeEvent` は `Serialize` のみで `Deserialize` が無い／リングから
    /// 捨てられた古い分の初期状態のスナップショットが無い／`reduce` を通らない
    /// 書き込み（belief への直接書き込み等）は記録されない。
    ImeEvent {
        event: crate::state::ime_event::ImeEvent,
        event_seq: u64,
        tick_ms: u64,
    },
    /// `classify_conv_transition` への呼び出し（引数+戻り値を構造化して記録）。
    ///
    /// リプレイ回帰テスト（`tests/journal_replay.rs`）の主要な入力源。実機で
    /// ダンプしたジャーナルからこのエントリを取り出し、`tests/journals/conv_classify/` の
    /// フィクスチャ形式（`ConvClassifyFixture`、`state/conv_classify.rs` 参照）に
    /// 転記することで、実際に観測された入力の組合せを恒久的な回帰テストに
    /// 変換できる。
    ConvClassifyCall {
        conv: u32,
        current: awase::engine::InputModeState,
        is_cold: bool,
        effective_open: bool,
        conv_mode_changed: bool,
        is_roman_reliable: bool,
        result: crate::state::conv_classify::ConvTransition,
    },
    /// IME actuation 試行（awase 自身の能動的訂正、drift correction 等）1回分の
    /// 構造化記録（ADR-082 Phase 0.5）。
    ///
    /// `ImeEvent { description: String }` の自由文字列と違い、出所（`origin.source`、
    /// actuation は常に `EventSource::SelfActuated`）・世代（`origin.epoch`）・目標値
    /// （`target`）・feedback 方針（`policy`）・累積試行回数（`attempts`）・判定
    /// （`action`）を型として保持する。これにより「誰が・どの世代の要求として・何回目に
    /// 送ったか」を後から型で取り出せる（BUG-43 の無限再送が試行回数で有界化されている
    /// ことの検証など）。
    ///
    /// ペイロード `ActuationRecord`（`state/ime_actuation.rs`）は `state` 層に定義があり、
    /// 本モジュールに依存せず Linux のリプレイテストからも同じ型で
    /// 構築・検証できる。リプレイは `tests/drift_correction_replay.rs` が
    /// `DriftCorrectionFixture` 経由で行う。`ActuationRecord` は書き出し用に `Serialize`
    /// のみ（`origin` が `&'static str` を含み `Deserialize` 不可のため、fixture 側は
    /// `epoch` のみ保存し `strategy` を `policy` から再構築する）。
    ImeActuation {
        record: crate::state::ime_actuation::ActuationRecord,
    },
    /// ADR-163 Part D: actuation合流点の決定点レコード。
    ///
    /// 既存のActuation laneへ相乗りし、bug reportが既に添付しているjournal JSONから
    /// 実機コーパスを抽出できるようにする。本variantの本番配線は163-T1b以降で行う。
    ActuationDecision {
        record: crate::state::actuation_decision_record::ActuationDecisionRecord,
    },
    /// awase 自身が `SendInput` で送ったキーボードイベント（`win32::send_input_safe` 1 回ぶん）。
    ///
    /// `KeyInput` は物理入力だけ（自己注入はフックで素通しされ記録されない）で、awase が
    /// 実際に何を送ったか（romaji の VK 列・Unicode 文字・`SendInput` の受理件数）は
    /// 従来 journal に無く、「入力と違う文字が出た」報告で原因を切り分けられなかった
    /// （LINE で「いまは」→「いいい」、report 01M43NK5P13Q7EQP7CS0N3X4ED）。
    /// `issue_us` は発行時刻（`KeyInput.timestamp_us` と同じ系）で、journal へ移す時刻とは別。
    /// 入力文字が分かる内容なので、ダンプ時は `LiteralDetect` と同じく直近 10 分に絞る。
    SentInput {
        issue_us: u64,
        accepted: u32,
        events: Vec<SentKeyEventSummary>,
    },
    /// ADR-132 Phase 1: Blind GiveUp 到達時に、次段の設計判断に必要な観測・
    /// 送信・意図・環境情報だけを構造化して残す。
    DriftGiveUpDiagnostic { record: DriftGiveUpDiagnosticRecord },
    /// ADR-250 段階 1: drift correction の計画(送る・見送る・打ち切る・収束・保留)が変わったとき、
    /// 理由と根拠(`OmissionBasis`)つきで残す診断用の記録。入力文字は含まない。
    DriftPlanDecided { record: DriftPlanRecord },
    /// ADR-250 段階 4-1: shadow IME トグルの判断の段(手書きの `[shadow-toggle]` ログ 11 行の置き換え)。
    ShadowToggle { record: ShadowToggleRecord },
    /// ADR-255 段階 3b: 遅いルール(`ime = "off"`)の判断(発動・見送りと理由)。手書きの `[late-keymap]` ログの置き換え。
    LateKeymap { record: LateKeymapRecord },
    /// ADR-263 PR 2a: 窓切替直後・長い無操作のあとのエピソードの影の判定（挙動を変えない観測）。
    LangDetect { record: LangDetectRecord },
    /// ADR-261 段階 1: 入力インジケーターの字形の取り込み(挙動を変えない観測。belief には入れない)。
    IndicatorGlyph { record: IndicatorGlyphRecord },
    /// ADR-265 段階 1: mozc-readable の共有メモリの読み(挙動を変えない観測。belief には入れない)。
    MozcShm { record: MozcShmRecord },
    /// ADR-279 案 P の段階 P0: 明示 OFF の意図の間の IMM の読みの開の連続の節目(挙動を変えない観測)。
    DriftFollowWould { record: DriftFollowWouldRecord },
    /// ADR-295: 入力中なので belief に入れずに捨てた IMM 系の「閉」の読み。
    ClosedReadHeld { record: ClosedReadHeldRecord },
    /// ADR-282 V1: 旧の belief と候補 Z の比較(shadow、観測のみ)
    BeliefV2 { record: BeliefV2Record },
    /// ADR-132 Phase 1: hook の IME-mode 診断ログを journal にも残す。
    HookImeModeDiagnostic { record: HookImeModeDiagnosticRecord },
    /// ADR-132 Phase 1: GiveUp 通知区間がフォーカス変更で終わったことを記録する。
    DriftGiveUpIntervalEnded {
        reason: &'static str,
        elapsed_ms: u64,
    },
    /// ADR-227(BUG-074): `RawTsfLiteralRecovery` の give-up を契機にした外部クローズの読み直しの判断。
    /// `outcome` は `armed`(監視窓を開いて読み直す)/ `not_applicable` / `stale_focus` / `no_explicit_intent`。
    /// `baseline` は arm した時点の基準値(直近の読み)。追随が起きなかった理由の切り分け用。
    GiveUpFollow {
        cold_seq: u64,
        outcome: &'static str,
        baseline: Option<bool>,
    },
    /// ADR-258 段階0(観測だけ): 一連の literal 疑いの**1回目**で、「ここで追随を arm していたら何が起きたか」を残す
    /// (arm はしない・belief は動かさない)。`outcome` は `first_literal_*`(`GiveUpFollowDecision::first_literal_outcome`)。
    /// `last_read` は literal の**前**の直近の読み(時刻なし。古いことがある)、`read_after` は literal の直後に1回だけ取った
    /// prefetch と同じ読み(`read_ime_state_full_async`、journal にだけ書く)、`read_after_ms` は literal の判定からその読みの完了までの ms。
    /// 本当に閉じている場面(BUG-200)と、開いている cold-start の場面は、`read_after` が `Some(false)` か `Some(true)` かで区別できる
    /// (偽陽性 = 開いているのに `Some(false)`)。`consecutive_before` は `consecutive_count` の数え残り(集計側で分ける)。
    FirstLiteralObserve {
        cold_seq: u64,
        outcome: &'static str,
        consecutive_before: u32,
        last_read: Option<bool>,
        read_after: Option<bool>,
        read_after_ms: Option<u64>,
    },
    /// IME open/close 適用の完了（ADR-086 §4 INV-18、Phase 3 item 2）。
    ///
    /// `record_ime_apply_result` は `generation.is_some()` のときだけ
    /// `ImeEvent::from_apply_outcome`（`ImeEvent` 経由で `JournalEntry::ImeEvent` に
    /// 記録される）を dispatch する。force 系の適用（force-ON・bootstrap・drift
    /// correction）は generation を持たずこの経路を通らないため、`reason` を
    /// 一意に journal へ残す唯一の場所として `Runtime::on_ime_apply_complete` に
    /// 本エントリを追加した。
    ImeOpenApplied {
        open: bool,
        outcome: awase::platform::ImeOpenOutcome,
        reason: crate::state::ime_event::OpenApplyReason,
    },
    /// 明示キー押下の書き込みの予約（`ImeStateHub::claim_press_write`、ADR-208 決定2 D1）。
    ///
    /// `verdict` は `PressClaim::label`（`fresh`/`duplicate`/`conflict_engine_wins`/`conflict_kept`）。同じ押下（`press`）の
    /// 別経路が衝突した・二重送信を省いたことを、押下 ID つきで後から突合できる。押下 ID の無い order（`unpressed`）は記録しない。
    PressWriteClaim {
        press: u64,
        open: bool,
        source: &'static str,
        verdict: &'static str,
    },
    /// `ImeEvent::FocusChanged` と同じタイミングで、reducer に渡さない診断専用の
    /// アプリ名付きフォーカス遷移を記録する。
    FocusTransition {
        changed: crate::focus::FocusChangedAxes,
        from: Option<FocusEndpoint>,
        to: FocusEndpoint,
        dwell_ms: u64,
        profile: String,
    },
    /// GJI FSM の入力イベント/タイムアウト前後の状態。
    GjiFsmTransition {
        trigger: String,
        state_before: String,
        state_after: String,
    },
    /// TSF/GJI probe の開始。
    TsfProbeStarted {
        source: String,
        cold_seq: u64,
        /// `GjiAction::StartProbe` 経由で開始した場合の `ProbeId`（`Some`）。
        ///
        /// ADR-123 round 2（architect レビュー）指摘: `GjiAction::StartProbe`
        /// 起点のこのエントリは、かつて `probe_id` の値をそのまま `cold_seq`
        /// フィールドへ格納していた（`cold_seq` と `probe_id` は別の採番空間
        /// のため、これはログを読み違えさせる実バグだった）。`cold_seq` は
        /// 常に `CompositionState::cold_start_count()` 由来の値に統一し、
        /// `probe_id` を別フィールドとして独立させた。
        probe_id: Option<u64>,
        gji_state: String,
        consecutive_at_start: u32,
        /// この probe を開始する直前の `pending_deferred`（probe 実行中に届いた
        /// 別モーラの VK 退避キュー、`TsfWarmupCoordinator` 所有）の長さ。
        ///
        /// ADR-123: 非ゼロなら、この新しい probe が `pending_deferred` を
        /// まだ flush されていない状態で追い越して開始したことを意味する
        /// （issue #148「たとえば」→「ばたと」の根本原因）。
        pending_deferred_len: usize,
    },
    /// TSF/GJI probe の完了・中断・学習完了。
    TsfProbeCompleted {
        outcome: String,
        cold_seq: Option<u64>,
        /// `GjiAction::StartProbe`/`CancelProbe` 経由で完了した場合の
        /// `ProbeId`（`Some`）。
        ///
        /// ADR-123 `/code-review` 指摘: `TsfProbeStarted` の `cold_seq` を
        /// `probe_id` から本物の `cold_seq` へ切り替えたにもかかわらず、
        /// `GjiAction` 経由の `TsfProbeCompleted`（`UnicodeImmediate`/
        /// `Canceled`）側は `probe_id` を `cold_seq` に入れたままだったため、
        /// Start/Complete のペアが `cold_seq` では突合できなくなっていた
        /// （Started 側は本物の cold_seq、Completed 側は probe_id で
        /// 別の採番空間）。この2経路は `cold_seq: None, probe_id: Some(..)`
        /// とし、`probe_id` を突合キーとして明示する。`step_probe`
        /// （`advance_tsf_probe`）駆動の completion（`Done`/`LearnedTsf` 等）
        /// はこれまで通り `cold_seq: Some(..), probe_id: None`。
        probe_id: Option<u64>,
        elapsed_ms: u64,
        tick_count: u32,
        gji_state: String,
    },
    /// literal-detect（raw TSF literal 判定）1 回分の結果。
    LiteralDetect {
        record: crate::tsf::literal_facts::LiteralDetectRecord,
        suppressed_confirms: u16,
        since_vk_sent_ms: u64,
    },
    /// `pending_deferred`（probe 実行中に届いた別モーラの VK 退避キュー）の
    /// flush/discard 結果（ADR-123）。
    ///
    /// `RawTsfLiteralRecovery` の give-up 直後（`trigger="raw_recovery"`、
    /// `platform.rs::flush_raw_tsf_literal_recovery`）と、ADR-128 の
    /// drain-before-send 実 flush（`trigger="drain_before_send"`、
    /// `output/vk_send.rs::drain_pending_deferred_before_send_if_queue_only`）から
    /// 記録する。従来は `tracing::debug!`/`tracing::warn!` の自由文字列でしか残らず、journal
    /// （構造化・容量優先度あり）には現れなかった（issue #148 の調査で
    /// `app_log_excerpt` を直接読まないと確認できず、journal の
    /// `DumpTruncated` で欠落しうる弱点だった）。
    ///
    /// GJI reinit retry 完了後の flush/discard を記録する
    /// `JournalEntry::GjiReinitRetryCompleted` は、生成元（ADR-212 P3・P5 の reinit 撤去、`0a7f9067` で
    /// `complete_gji_reinit_retry` が消えた）が無くなったため削除した。
    DeferredRecoveryFlush {
        trigger: &'static str,
        outcome: DeferredRecoveryOutcomeSummary,
    },
    /// `elapsed_ms` / OS tick / hook timestamp の対応を取るためのアンカー。
    ClockAnchor { tick_ms: u64, hook_us: u64 },
    /// ダンプトリガー発動
    ///
    /// `evicted_*`（ADR-169決定1-b）: 各レーンのリングバッファが容量超過で
    /// 完全に失った（`pop_front()`/満杯+古い遅延envelope破棄）累計件数。
    /// **このエントリはダンプのたびに必ず1件生成される**ため、evicted の出力先とする。
    ///
    /// `oldest_elapsed_ms_*`（ADR-222）: ダンプ時点で各レーンの ring に残っている
    /// 最古の entry の `elapsed_ms`（空のレーンは `None`）。**ring 内の値で、報告に載った
    /// 範囲ではない**（打鍵と `LiteralDetect` は、ダンプ時にさらに直近 10 分へ絞られる）。不具合報告は ring の
    /// 中身を全部出す（バイト配分で絞らない）ので、調査する側が「各レーンが
    /// 何分前まで残っているか」を `DumpTriggered` の `elapsed_ms` との差で読める。
    DumpTriggered {
        evicted_state: usize,
        evicted_timing: usize,
        evicted_actuation: usize,
        evicted_key_input: usize,
        oldest_elapsed_ms_state: Option<u64>,
        oldest_elapsed_ms_timing: Option<u64>,
        oldest_elapsed_ms_actuation: Option<u64>,
        oldest_elapsed_ms_key_input: Option<u64>,
    },
}

// /code-review指摘（PR #201、ADR-163 Part D）: 当初「`ActuationDecision`
// （`ActuationDecisionRecord`、`size_of <= 176`）が`JournalEntry`の最大
// variantを更新し、Rustがenumサイズを最大variantに合わせる結果、全4 lane
// （`ActuationDecision`を一切積まないState/Timing/KeyInputも含む）で
// `VecDeque<JournalEnvelope>`の事前確保メモリが増える」という懸念が
// 指摘された。**実測の結果、この懸念は成立しない**——`JournalEntry`の
// サイズは本PR適用前後で264バイトのまま変化していない（develop時点の
// `size_of::<JournalEntry>()`も264、`ActuationDecisionRecord`の176バイトは
// 既存の最大variantを更新しない）。以下は将来variantを追加して264バイトを
// 超えた場合に気付くための回帰ガード（実測値をそのまま固定、
// [tuning-constants](../../.claude/rules/tuning-constants.md)の精神）。
const _: () = assert!(size_of::<JournalEntry>() == 264);

// ── JournalEnvelope ───────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct JournalEnvelope {
    pub seq: u64,
    /// ジャーナル作成からの経過ミリ秒（quanta::Clock 由来）
    pub elapsed_ms: u64,
    pub entry: JournalEntry,
}

#[derive(Debug, Serialize)]
pub struct FocusEndpoint {
    pub hwnd: crate::state::ime_event::HwndId,
    pub pid: u32,
    pub process_name: String,
    pub class_name: String,
    pub app_kind: String,
    pub focus_kind: String,
}

/// レーン別の ring 内最古 `elapsed_ms`（ADR-222）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OldestElapsedByLane {
    pub state: Option<u64>,
    pub timing: Option<u64>,
    pub actuation: Option<u64>,
    pub key_input: Option<u64>,
}

/// レーン別 eviction カウンタ（ADR-169決定1-b）。
///
/// `[(LaneKind, usize); 4]` ではなく named struct にする——配列だと
/// 消費側（`evicted[0].1` 等）が `LaneKind` タグを見ずに位置だけで
/// 読むため、将来配列の並び順を変えるとコンパイルエラー無しに
/// 値が別レーンに誤対応する（opus-adversarial-consult コードレビュー指摘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvictedByLane {
    pub state: usize,
    pub timing: usize,
    pub actuation: usize,
    pub key_input: usize,
}

// ── UnifiedJournal ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct LaneCapacities {
    state: usize,
    timing: usize,
    actuation: usize,
    key_input: usize,
}

impl LaneCapacities {
    const DEFAULT: Self = Self {
        state: STATE_LANE_CAPACITY,
        timing: TIMING_LANE_CAPACITY,
        actuation: ACTUATION_LANE_CAPACITY,
        key_input: KEY_INPUT_LANE_CAPACITY,
    };

    const fn uniform(capacity: usize) -> Self {
        Self {
            state: capacity,
            timing: capacity,
            actuation: capacity,
            key_input: capacity,
        }
    }
}

#[derive(Debug)]
struct JournalLane {
    buffer: VecDeque<JournalEnvelope>,
    capacity: usize,
    /// このレーンから容量超過で完全に失われたエントリ数（ADR-169決定1-b）。
    /// `DumpTruncated.dropped_key_input`（byte予算段の間引き）とは別軸で、
    /// リングバッファ自体からの退避を数える。
    ///
    /// **2つの異なる原因を1つの数値に合算している点に注意**（`/code-review`
    /// round3指摘）: (a) レーンが満杯で最古のエントリを `pop_front()` で
    /// 追い出す本来の意味の「容量超過による退避」、(b) レーンが満杯かつ
    /// 到着した（`absorb()` 経由の遅延）envelope の `seq` がレーン内の
    /// 最古より古い（順序が乱れて遅着した）ため一度もバッファに入らず
    /// 破棄されるケース。どちらも「本来記録されるべきだったエントリが
    /// 失われた」点は同じだが、後者は容量不足ではなく defer 経路の
    /// 順序/遅延の問題であり、`evicted_key_input` が高止まりしていても
    /// 原因は「容量を増やせば直る」とは限らない。原因を区別したい場合は
    /// `push()` の該当2箇所を参照すること。
    evicted: usize,
}

impl JournalLane {
    fn new(capacity: usize) -> Self {
        Self {
            // ADR-222: 打鍵レーンは 8,192 件で、常用時に全量を事前確保すると約 2.3MB を
            // 打鍵が無い時間帯も占有する。伸長は償却コストで足りるので事前確保は控えめにする。
            buffer: VecDeque::with_capacity(capacity.min(512)),
            capacity,
            evicted: 0,
        }
    }

    fn push(&mut self, envelope: JournalEnvelope) {
        if self.capacity == 0 {
            // 容量0のレーンへの記録も「本来記録されるべきだったが失われた」
            // という点で他の2つの喪失経路と同じであり、evicted_by_lane()の
            // 網羅性（ADR-169決定1-b）を保つため計上する（`/code-review
            // opus` round3指摘。本番の各レーン容量は`LaneKind::capacity()`
            // 由来の非ゼロ定数のみで、現状到達しない経路だが、将来
            // capacity:0のレーンが構成された場合に無音の過小計上を防ぐ）。
            self.evicted += 1;
            return;
        }
        if self.buffer.len() == self.capacity {
            if self
                .buffer
                .front()
                .is_some_and(|front| envelope.seq < front.seq)
            {
                self.evicted += 1;
                return;
            }
            self.buffer.pop_front();
            self.evicted += 1;
        }
        let pos = self
            .buffer
            .iter()
            .rposition(|entry| entry.seq < envelope.seq)
            .map_or(0, |index| index + 1);
        self.buffer.insert(pos, envelope);
    }
}

#[derive(Debug)]
struct JournalLanes {
    state: JournalLane,
    timing: JournalLane,
    actuation: JournalLane,
    key_input: JournalLane,
}

impl JournalLanes {
    fn new(capacities: LaneCapacities) -> Self {
        Self {
            state: JournalLane::new(capacities.state),
            timing: JournalLane::new(capacities.timing),
            actuation: JournalLane::new(capacities.actuation),
            key_input: JournalLane::new(capacities.key_input),
        }
    }
}

/// [`JournalEntry::contains_typed_text`] が true の型の、JSON の `"type"` の値(serde の tag)。
///
/// 不具合報告のプレビュー(`awase-settings`)の「入力した文字が分かる行をすべて削除」は、行の JSON から
/// この名前を読んで消す(文字列の部分一致ではなく、`entry.type` の値の一致)。`contains_typed_text` の
/// `true` の arm と同じ集合であることは、このファイルの単体テスト(`typed_text_type_names_match_...`)が
/// ソースを読んで固定する(片方だけ足すと落ちる)。
pub const TYPED_TEXT_TYPE_NAMES: [&str; 3] = ["KeyInput", "SentInput", "LiteralDetect"];

impl JournalEntry {
    /// 利用者が入力した文字(の手がかり)を含む型か(ADR-250 決定 7)。不具合報告のプレビューの
    /// 「入力した文字が分かる行をすべて削除」の対象を型の属性で決めるための入口。網羅的な `match` なので、
    /// variant を足すとここで必ず入力内容を含むかを決めることになる。
    ///
    /// 設定画面の一括削除は [`TYPED_TEXT_TYPE_NAMES`] でこの集合を消す(ADR-250 決定 7。ADR-222 では
    /// `SentInput`・`LiteralDetect` は削除対象外だったが、10 分窓を外すと一括削除が唯一の手段になるので、
    /// 所有者が 3 種すべてを対象にすると決めた〈2026-10-10〉)。
    #[must_use]
    pub const fn contains_typed_text(&self) -> bool {
        match self {
            Self::KeyInput { .. } | Self::SentInput { .. } | Self::LiteralDetect { .. } => true,
            Self::TimerFired { .. }
            | Self::ImeEvent { .. }
            | Self::FocusTransition { .. }
            | Self::ClockAnchor { .. }
            | Self::DumpTriggered { .. }
            | Self::ImeOpenApplied { .. }
            | Self::GjiFsmTransition { .. }
            | Self::HookImeModeDiagnostic { .. }
            | Self::TsfProbeStarted { .. }
            | Self::TsfProbeCompleted { .. }
            | Self::DeferredRecoveryFlush { .. }
            | Self::ImeActuation { .. }
            | Self::ActuationDecision { .. }
            | Self::PressWriteClaim { .. }
            | Self::DriftGiveUpDiagnostic { .. }
            | Self::DriftPlanDecided { .. }
            | Self::ShadowToggle { .. }
            | Self::LateKeymap { .. }
            | Self::LangDetect { .. }
            | Self::IndicatorGlyph { .. }
            | Self::MozcShm { .. }
            | Self::DriftFollowWould { .. }
            | Self::ClosedReadHeld { .. }
            | Self::BeliefV2 { .. }
            | Self::DriftGiveUpIntervalEnded { .. }
            | Self::GiveUpFollow { .. }
            | Self::FirstLiteralObserve { .. }
            | Self::ConvClassifyCall { .. } => false,
        }
    }

    const fn lane_kind(&self) -> LaneKind {
        match self {
            Self::ImeEvent { .. }
            | Self::ImeOpenApplied { .. }
            | Self::FocusTransition { .. }
            | Self::ClockAnchor { .. }
            | Self::DumpTriggered { .. } => LaneKind::State,
            Self::GjiFsmTransition { .. }
            | Self::HookImeModeDiagnostic { .. }
            | Self::LangDetect { .. }
            | Self::IndicatorGlyph { .. }
            | Self::MozcShm { .. }
            | Self::DriftFollowWould { .. }
            | Self::ClosedReadHeld { .. }
            | Self::BeliefV2 { .. }
            | Self::TsfProbeStarted { .. }
            | Self::TsfProbeCompleted { .. }
            | Self::LiteralDetect { .. }
            | Self::FirstLiteralObserve { .. }
            | Self::DeferredRecoveryFlush { .. } => LaneKind::Timing,
            Self::ImeActuation { .. }
            | Self::SentInput { .. }
            | Self::ActuationDecision { .. }
            | Self::PressWriteClaim { .. }
            | Self::DriftGiveUpDiagnostic { .. }
            | Self::DriftPlanDecided { .. }
            | Self::ShadowToggle { .. }
            | Self::LateKeymap { .. }
            | Self::DriftGiveUpIntervalEnded { .. }
            | Self::GiveUpFollow { .. }
            | Self::ConvClassifyCall { .. }
            | Self::TimerFired { .. } => LaneKind::Actuation,
            Self::KeyInput { .. } => LaneKind::KeyInput,
        }
    }
}

// ── journal → tracing 一方向 fan-out（ADR-139 決定4、Option C） ──────────────
//
// journal を SSOT（決定論的リプレイの正）のまま変えず、`UnifiedJournal::absorb`
// （journal への2系統の入口が最終的に合流する唯一の地点）から、構造化 tracing
// イベントとして journal の内容をそのまま流す。既定レベルは `debug!` に統一する
// （`ImeEvent`/`KeyInput` 等は tick・打鍵ごとに無条件で journal へ落ちるため、
// 一部だけ `info!` に格上げすると既定フィルタ `"info"` の下で awase.log が
// 常時肥大化し、決定2〈ログ肥大防止〉と矛盾する）。
//
// 判別子文字列（`?`/`%` の代わり）は、各 enum に `strum::IntoStaticStr` を derive して
// `variant_name` 経由で取る（以前は journal.rs 内の手書き `match` 対応表だった。
// variant 追加時の更新漏れを derive が型で防ぐ）。`strum` は OS 非依存で、core crate
// の型に derive を足しても ADR-019 の制約（windows-rs / cfg(target_os) / VK 数値の
// 持ち込み禁止）には触れない。値は journal の JSON シリアライズ（serde、variant 名
// そのまま）と表記を揃える。
//
// 深くネストした構造体（`ActuationRecord`/`AnyObservation`/
// `DriftGiveUpDiagnosticRecord` 等）は、当面トップレベルの主要フィールド、
// または粗い判別子のみを記録する（完全な再帰的展開は将来のフォローアップ、
// 決定4 必須条件6）。`match` の網羅性（`_ =>` を書かない）だけは全箇所で守る
// ——将来 variant が増えたときにコンパイルエラーで検知させるための唯一の
// 安全装置。

/// ADR-169: `journal_policy` は `DecisionKind`（本モジュールの型）を直接参照
/// しない設計のため、比較用の局所的な形（`KeyInputDecisionShape`）へここで変換する。
fn decision_kind_shape(d: &DecisionKind) -> crate::journal_policy::KeyInputDecisionShape {
    use crate::journal_policy::KeyInputDecisionShape as Shape;
    match *d {
        DecisionKind::PassThrough => Shape::PassThrough,
        DecisionKind::PassThroughWith { effect_count } => Shape::PassThroughWith { effect_count },
        DecisionKind::Consume { effect_count } => Shape::Consume { effect_count },
    }
}

fn physical_disposition_shape(
    p: &PhysicalDispositionSummary,
) -> crate::journal_policy::KeyInputPhysicalShape {
    use crate::journal_policy::KeyInputPhysicalShape as Shape;
    match *p {
        PhysicalDispositionSummary::Allow => Shape::Allow,
        PhysicalDispositionSummary::Suppress { reason } => Shape::Suppress { reason },
    }
}

/// `record_key_input` の畳み込み判定用に、`JournalEntry::KeyInput` から
/// 識別情報を取り出す。呼び出し契約上、`entry` は必ず `KeyInput` variant。
fn key_input_identity(entry: &JournalEntry) -> crate::journal_policy::KeyInputIdentity<'_> {
    let JournalEntry::KeyInput {
        event,
        state_before,
        state_after,
        decision,
        physical,
        ..
    } = entry
    else {
        unreachable!("key_input_identity は KeyInput variant にのみ呼ばれる")
    };
    crate::journal_policy::KeyInputIdentity {
        vk_code: event.vk_code,
        scan_code: event.scan_code,
        is_down: event.is_down,
        injected: event.injected,
        key_class: event.key_class,
        alt: event.alt,
        ctrl: event.ctrl,
        shift: event.shift,
        state_before,
        state_after,
        decision: decision_kind_shape(decision),
        physical: physical_disposition_shape(physical),
    }
}

/// tracing 用の判別子文字列（variant 名）。`strum::IntoStaticStr` の derive が生成する
/// `From<T>`/`From<&T>` 経由で取るため、variant 追加時の対応表の更新漏れが起きない。
/// 値は journal の JSON シリアライズ（serde、variant 名そのまま）と表記が揃う。
fn variant_name<T: Into<&'static str>>(value: T) -> &'static str {
    value.into()
}

/// `Option<MechanismCommand>` の判別子名（`None` は文字列 `"None"`）。
fn mechanism_command_str(
    command: Option<crate::state::ime_actuation_decision::MechanismCommand>,
) -> &'static str {
    command.map_or("None", variant_name)
}

impl JournalEntry {
    /// journal エントリを構造化 tracing イベントとして吐く。呼ぶのは
    /// [`JournalEnvelope::emit_tracing`] の内側だけ（`UnifiedJournal::absorb` 経由）。
    ///
    /// **`_ =>` ワイルドカードを書かない**こと。`architecture_guard.rs` の
    /// `journal_emit_tracing_has_no_debug_display_sigils_or_wildcards` が
    /// `?`/`%` シギルと併せてこれを機械的に禁止する。
    ///
    /// 19 variant を1関数で網羅する構造上、`cognitive_complexity` は必然的に
    /// 高くなる（実測 21/15、Windows実機CIで検出）。`hook_callback` 等
    /// 既存の大規模dispatch関数と同型の許容パターン（本ファイルの他、
    /// `output/mod.rs`・`runtime/key_pipeline.rs`等13箇所に既存）。
    /// variantごとに小関数へ分割すると、match の網羅性チェック
    /// （将来variant追加時のコンパイルエラー検知、この機構の唯一の安全装置）
    /// が複数関数に分散し、かえって見通しが悪くなる。
    #[allow(clippy::cognitive_complexity)]
    fn emit_tracing(&self, seq: u64, elapsed_ms: u64) {
        match self {
            Self::KeyInput {
                event,
                state_before,
                state_after,
                decision,
                physical,
                repeat_count,
                last_timestamp_us,
                last_elapsed_ms,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    vk_code = event.vk_code,
                    is_down = event.is_down,
                    injected = event.injected,
                    key_class = event.key_class,
                    state_before = state_before.as_str(),
                    state_after = state_after.as_str(),
                    decision = variant_name(decision),
                    physical = variant_name(physical),
                    repeat_count,
                    last_timestamp_us,
                    last_elapsed_ms,
                    "key input"
                );
            }
            Self::TimerFired {
                timer_id,
                state_before,
                state_after,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    timer_id,
                    state_before = state_before.as_str(),
                    state_after = state_after.as_str(),
                    "timer fired"
                );
            }
            Self::ImeEvent {
                event,
                event_seq,
                tick_ms,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    event_seq,
                    tick_ms,
                    event_kind = variant_name(event),
                    "ime event"
                );
            }
            Self::ConvClassifyCall {
                conv,
                current: _,
                is_cold,
                effective_open,
                conv_mode_changed,
                is_roman_reliable,
                result: _,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    conv,
                    is_cold,
                    effective_open,
                    conv_mode_changed,
                    is_roman_reliable,
                    "conv classify call"
                );
            }
            Self::ImeActuation { record } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    target_open = record.target,
                    attempts = record.attempts,
                    policy = variant_name(record.policy),
                    action = variant_name(record.action),
                    "ime actuation"
                );
            }
            Self::SentInput {
                issue_us,
                accepted,
                events,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    issue_us,
                    accepted,
                    event_count = events.len(),
                    "sent input"
                );
            }
            Self::ActuationDecision { record } => {
                let attempt_limit = record.attempts_len.min(record.attempts.len());
                let first_attempt = record.attempts[..attempt_limit]
                    .iter()
                    .find_map(|attempt| *attempt);
                let first_inputs = first_attempt.map(|attempt| attempt.inputs);
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    site = variant_name(record.site),
                    caller = record.caller.map_or("None", variant_name),
                    open = record.order.open,
                    chain_len = record.chain_len,
                    attempts_len = record.attempts_len,
                    gate_profile = variant_name(record.gate_inputs.profile),
                    gate_kind = variant_name(record.gate_inputs.kind),
                    gate_shadow_known = record.gate_inputs.shadow_on.is_some(),
                    gate_shadow_on = record.gate_inputs.shadow_on.unwrap_or(false),
                    gate_input_mode = variant_name(record.gate_inputs.belief_input_mode),
                    first_attempt_present = first_attempt.is_some(),
                    first_mechanism = first_attempt
                        .map_or("None", |attempt| variant_name(attempt.mechanism)),
                    first_command = first_attempt
                        .map_or("None", |attempt| mechanism_command_str(attempt.command)),
                    first_outcome = first_attempt
                        .map_or("None", |attempt| variant_name(attempt.outcome)),
                    first_with_app_available = first_attempt
                        .is_some_and(|attempt| attempt.with_app_available),
                    first_profile = first_inputs
                        .map_or("None", |inputs| variant_name(inputs.profile)),
                    first_kind = first_inputs.map_or("None", |inputs| variant_name(inputs.kind)),
                    first_input_mode = first_inputs
                        .map_or("None", |inputs| variant_name(inputs.belief_input_mode)),
                    "actuation decision"
                );
            }
            Self::DriftGiveUpDiagnostic { record } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    desired_open = record.desired_open,
                    observed_open = record.observed_open,
                    drift_duration_ms = record.drift_duration_ms,
                    layout_name = record.layout_name.as_str(),
                    half_width_alnum_toggle_active = record.half_width_alnum_toggle_active,
                    "drift give-up diagnostic"
                );
            }
            Self::ShadowToggle { record } => {
                // 置き換えた手書き行と同じレベル・同じ target(ADR-250 決定 5)。level と target は
                // 呼び出し点で定数でなければならないので、段のレベルごとにマクロを分ける。
                if record.step.is_info() {
                    tracing::info!(
                        target: "awase_windows::runtime::key_pipeline",
                        seq,
                        elapsed_ms,
                        step = record.step.label(),
                        vk_code = record.vk_code,
                        scan_code = record.scan_code,
                        action = record.action,
                        kind = record.kind,
                        injected = record.injected,
                        current_open = record.current_open,
                        new_open = record.new_open,
                        claim = record.claim,
                        imm_first = record.imm_first,
                        gji_write_ops = record.gji_write_ops,
                        gji_other_ops = record.gji_other_ops,
                        gji_other_bytes = record.gji_other_bytes,
                        "[shadow-toggle]"
                    );
                } else {
                    tracing::debug!(
                        target: "awase_windows::runtime::key_pipeline",
                        seq,
                        elapsed_ms,
                        step = record.step.label(),
                        vk_code = record.vk_code,
                        scan_code = record.scan_code,
                        action = record.action,
                        kind = record.kind,
                        injected = record.injected,
                        current_open = record.current_open,
                        new_open = record.new_open,
                        claim = record.claim,
                        imm_first = record.imm_first,
                        gji_write_ops = record.gji_write_ops,
                        gji_other_ops = record.gji_other_ops,
                        gji_other_bytes = record.gji_other_bytes,
                        "[shadow-toggle]"
                    );
                }
            }
            Self::DriftPlanDecided { record } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    plan = record.plan,
                    reason = record.reason,
                    basis = record.basis,
                    focus_gen = record.focus_gen,
                    desired_open = record.desired_open,
                    observed_open = record.observed_open,
                    prev_reason = record.prev_reason,
                    prev_ticks = record.prev_ticks,
                    prev_duration_ms = record.prev_duration_ms,
                    "drift plan decided"
                );
            }
            Self::LateKeymap { record } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    vk_code = record.vk_code,
                    fired = record.fired,
                    send_keys = record.send_keys,
                    skip_reason = record.skip_reason,
                    "[late-keymap]"
                );
            }
            Self::LangDetect { record } => {
                // debug（既定の app log には出さない。journal 本体には全項目が残る。ADR-250 決定 5）。
                // 打鍵ごとの尤度比の増分の列は journal にだけ残し、ここでは件数だけ出す。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    trigger = record.trigger,
                    verdict = record.verdict,
                    evidence = record.evidence,
                    stop = record.stop,
                    presses = record.presses,
                    llr = record.llr,
                    llr_steps = record.llr_trace.len(),
                    idle_ms = record.idle_ms,
                    duration_ms = record.duration_ms,
                    profile = record.profile,
                    belief_open = record.belief_open,
                    action = record.action,
                    discarded = record.discarded,
                    prev_verdict = record.prev_verdict,
                    prev_elapsed_ms = record.prev_elapsed_ms,
                    belief_basis = record.belief_basis,
                    decider = record.decider,
                    lr_llr = record.lr_llr,
                    lr_not_japanese_at = record.lr_not_japanese_at,
                    "[lang-detect]"
                );
            }
            Self::IndicatorGlyph { record } => {
                // debug（既定の app log には出さない。journal 本体には全項目が残る。ADR-250 決定 5）。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    verdict = record.verdict,
                    miss_reason = record.miss_reason,
                    width = record.width,
                    height = record.height,
                    dots = record.dots,
                    read_ms = record.read_ms,
                    delay_ms = record.delay_ms,
                    profile = record.profile,
                    belief_open = record.belief_open,
                    reading = record.reading,
                    reading_class = record.reading_class,
                    reading_origin = record.reading_origin,
                    match_miss = record.match_miss,
                    distance_x100 = record.distance_x100,
                    ratio_x100 = record.ratio_x100,
                    belief_label = record.belief_label,
                    agree = record.agree,
                    agree_open = record.agree_open,
                    collected = record.collected,
                    table_size = record.table_size,
                    would_scope = record.would_scope,
                    would_report = record.would_report,
                    would_decide = record.would_decide,
                    would_flip = record.would_flip,
                    would_decide_z = record.would_decide_z,
                    would_flip_z = record.would_flip_z,
                    "[indicator-glyph]"
                );
            }
            Self::MozcShm { record } => {
                // debug（既定の app log には出さない。journal 本体には全項目が残る。ADR-250 決定 5）。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    trigger = record.trigger,
                    route = record.route,
                    verdict = record.verdict,
                    reason = record.reason,
                    nt_status = record.nt_status,
                    version = record.version,
                    tsf_open = record.tsf_open,
                    tsf_mode = record.tsf_mode,
                    effective_open = record.effective_open,
                    effective_mode = record.effective_mode,
                    read_us = record.read_us,
                    profile = record.profile,
                    belief_open = record.belief_open,
                    belief_mode = record.belief_mode.as_deref(),
                    thread_id = record.thread_id,
                    process_id = record.process_id,
                    "[mozc-shm]"
                );
            }
            Self::ClosedReadHeld { record } => {
                // debug（既定の app log には出さない。殻が `[hold-closed-composing]` として info でも出す）。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    via = record.via,
                    source = record.source.as_str(),
                    confidence = record.confidence.as_str(),
                    hwnd = record.hwnd,
                    class = record.class.as_deref(),
                    thread_id = record.thread_id,
                    ime = record.ime,
                    observed_composing = record.observed_composing,
                    tracked_stage = record.tracked_stage,
                    z_tracked_stage = record.z_tracked_stage,
                    gji_candidate_visible = record.gji_candidate_visible,
                    gji_recent_write = record.gji_recent_write,
                    conv = record.conv,
                    "[closed-read-held]"
                );
            }
            Self::DriftFollowWould { record } => {
                // debug（既定の app log には出さない。節目は殻が `[drift-follow-would]` として info でも出す）。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    event = record.event,
                    class = record.class,
                    run_elapsed_ms = record.elapsed_ms,
                    crossed = record.crossed,
                    end_reason = record.end_reason,
                    conv = record.conv,
                    ime = record.ime,
                    profile = record.profile,
                    "[drift-follow-would]"
                );
            }
            Self::BeliefV2 { record } => {
                // debug(既定の app log には出さない。食い違いの始まりと終わりは殻が `[belief-v2]` として info でも出す)。
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    trigger = record.trigger,
                    old_open = record.old_open,
                    old_basis = record.old_basis,
                    old_mode = record.old_mode,
                    z_open = record.z_open,
                    z_basis = record.z_basis,
                    z_mode = record.z_mode,
                    open_differs = record.open_differs,
                    kana_on_differs = record.kana_on_differs,
                    imm_trusted = record.imm_trusted,
                    inherit_open_on_entry = record.inherit_open_on_entry,
                    new_thread = record.new_thread,
                    "[belief-v2]"
                );
            }
            Self::HookImeModeDiagnostic { record } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    vk_code = record.vk_code,
                    is_down = record.is_down,
                    self_injected = record.self_injected,
                    injected = record.injected,
                    scan = record.scan,
                    "hook ime-mode diagnostic"
                );
            }
            Self::DriftGiveUpIntervalEnded {
                reason,
                elapsed_ms: interval_elapsed_ms,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    reason = *reason,
                    interval_elapsed_ms,
                    "drift give-up interval ended"
                );
            }
            Self::GiveUpFollow {
                cold_seq,
                outcome,
                baseline,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    cold_seq,
                    outcome = *outcome,
                    baseline,
                    "give-up follow"
                );
            }
            Self::FirstLiteralObserve {
                cold_seq,
                outcome,
                consecutive_before,
                last_read,
                read_after,
                read_after_ms,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    cold_seq,
                    outcome = *outcome,
                    consecutive_before,
                    last_read,
                    read_after,
                    read_after_ms,
                    "first-literal observe (ADR-258 stage 0)"
                );
            }
            Self::ImeOpenApplied {
                open,
                outcome,
                reason,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    open,
                    outcome = variant_name(*outcome),
                    reason = variant_name(*reason),
                    "ime open applied"
                );
            }
            Self::PressWriteClaim {
                press,
                open,
                source,
                verdict,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    press,
                    open,
                    source,
                    verdict,
                    "press write claim"
                );
            }
            Self::FocusTransition {
                changed,
                from: _,
                to: _,
                dwell_ms,
                profile,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    changed_process = changed.process,
                    changed_window = changed.window,
                    changed_app_kind = changed.app_kind,
                    changed_focus_kind = changed.focus_kind,
                    dwell_ms,
                    profile = profile.as_str(),
                    "focus transition"
                );
            }
            Self::GjiFsmTransition {
                trigger,
                state_before,
                state_after,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    trigger = trigger.as_str(),
                    state_before = state_before.as_str(),
                    state_after = state_after.as_str(),
                    "gji fsm transition"
                );
            }
            Self::TsfProbeStarted {
                source,
                cold_seq,
                probe_id,
                gji_state,
                consecutive_at_start,
                pending_deferred_len,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    source = source.as_str(),
                    cold_seq,
                    probe_id = probe_id.unwrap_or(u64::MAX),
                    probe_id_present = probe_id.is_some(),
                    gji_state = gji_state.as_str(),
                    consecutive_at_start,
                    pending_deferred_len,
                    "tsf probe started"
                );
            }
            Self::TsfProbeCompleted {
                outcome,
                cold_seq,
                probe_id,
                elapsed_ms: duration_ms,
                tick_count,
                gji_state,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    outcome = outcome.as_str(),
                    cold_seq = cold_seq.unwrap_or(u64::MAX),
                    cold_seq_present = cold_seq.is_some(),
                    probe_id = probe_id.unwrap_or(u64::MAX),
                    probe_id_present = probe_id.is_some(),
                    duration_ms,
                    tick_count,
                    gji_state = gji_state.as_str(),
                    "tsf probe completed"
                );
            }
            Self::LiteralDetect {
                record,
                suppressed_confirms,
                since_vk_sent_ms,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    verdict = variant_name(record.facts.verdict),
                    consecutive_before = record.consecutive_before,
                    gave_up = record.gave_up,
                    backs = record.backs,
                    suppressed_confirms,
                    since_vk_sent_ms,
                    "literal detect"
                );
            }
            Self::DeferredRecoveryFlush { trigger, outcome } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    trigger = *trigger,
                    outcome = variant_name(outcome),
                    "deferred recovery flush"
                );
            }
            Self::ClockAnchor { tick_ms, hook_us } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    tick_ms,
                    hook_us,
                    "clock anchor"
                );
            }
            Self::DumpTriggered {
                evicted_state,
                evicted_timing,
                evicted_actuation,
                evicted_key_input,
                oldest_elapsed_ms_state,
                oldest_elapsed_ms_timing,
                oldest_elapsed_ms_actuation,
                oldest_elapsed_ms_key_input,
            } => {
                tracing::debug!(
                    target: "awase::journal",
                    seq,
                    elapsed_ms,
                    evicted_state,
                    evicted_timing,
                    evicted_actuation,
                    evicted_key_input,
                    oldest_elapsed_ms_state,
                    oldest_elapsed_ms_timing,
                    oldest_elapsed_ms_actuation,
                    oldest_elapsed_ms_key_input,
                    "dump triggered"
                );
            }
        }
    }
}

impl JournalEnvelope {
    /// [`JournalEntry::emit_tracing`] に委譲する。呼ぶのは
    /// `UnifiedJournal::absorb` の内側だけ（1箇所）。
    fn emit_tracing(&self) {
        self.entry.emit_tracing(self.seq, self.elapsed_ms);
    }
}

/// 統合イベントジャーナル。
///
/// タイムスタンプは注入された `quanta::Clock` で自己採取するため、
/// 呼び出し側は時刻を渡す必要がない。テスト時は `new_with_clock` でモック化可能。
pub struct UnifiedJournal {
    clock: quanta::Clock,
    start: quanta::Instant,
    lanes: JournalLanes,
    next_seq: Arc<AtomicU64>,
}

#[derive(Debug, Clone)]
pub struct JournalStamper {
    clock: quanta::Clock,
    start: quanta::Instant,
    next_seq: Arc<AtomicU64>,
}

impl JournalStamper {
    /// `(seq, elapsed_ms)` だけを先に採番する。`stamp` と同じ採番を、entry の中身が決まる
    /// 前（`SendInput` の発行時）に行うためのもの。後で `JournalEnvelope` を同じ値で組み立てる。
    ///
    /// drain 時に採番すると、遅れて送ったキーが次の打鍵の `KeyInput` の後ろに並んだり、
    /// ダンプの 10 分窓が送信時刻でなく drain 時刻で判定されたりする（ADR-096 B-4 が
    /// 是正した「保留キューが drain 時刻で採番される」問題の再発）ため。
    #[must_use]
    pub fn reserve(&self) -> (u64, u64) {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let elapsed_ms = (self.clock.now() - self.start).as_millis() as u64;
        (seq, elapsed_ms)
    }

    #[must_use]
    pub fn stamp(&self, entry: JournalEntry) -> JournalEnvelope {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let elapsed_ms = (self.clock.now() - self.start).as_millis() as u64;
        JournalEnvelope {
            seq,
            elapsed_ms,
            entry,
        }
    }
}

impl std::fmt::Debug for UnifiedJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnifiedJournal")
            .field("state_len", &self.lanes.state.buffer.len())
            .field("timing_len", &self.lanes.timing.buffer.len())
            .field("actuation_len", &self.lanes.actuation.buffer.len())
            .field("key_input_len", &self.lanes.key_input.buffer.len())
            .field("next_seq", &self.next_seq.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl UnifiedJournal {
    /// 時計（`quanta::Clock`）を注入してジャーナルを作成する。実時計 `quanta::Clock::new()` は
    /// 構築側（殻）が渡す（核の journal は実時計を作らない。ADR-229 段階 B）。テストは
    /// `quanta::Clock::mock()` を渡す。
    #[must_use]
    pub fn new_with_clock(capacity: usize, clock: quanta::Clock) -> Self {
        let capacities = if capacity == DEFAULT_CAPACITY {
            LaneCapacities::DEFAULT
        } else {
            LaneCapacities::uniform(capacity)
        };
        Self::new_with_clock_and_capacities(clock, capacities)
    }

    fn new_with_clock_and_capacities(clock: quanta::Clock, capacities: LaneCapacities) -> Self {
        let start = clock.now();
        Self {
            clock,
            start,
            lanes: JournalLanes::new(capacities),
            next_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    #[must_use]
    pub fn stamper(&self) -> JournalStamper {
        JournalStamper {
            clock: self.clock.clone(),
            start: self.start,
            next_seq: Arc::clone(&self.next_seq),
        }
    }

    /// エントリを記録する。タイムスタンプは内部クロックで自己採取。容量超過時はレーン内の最古を破棄。
    pub fn record(&mut self, entry: JournalEntry) -> u64 {
        let envelope = self.stamper().stamp(entry);
        let seq = envelope.seq;
        self.absorb(envelope);
        seq
    }

    /// 発生時に stamp 済みの envelope をレーンへ収める。
    ///
    /// ADR-139 決定4（Option C）: journal → tracing の一方向 fan-out を
    /// ここ（journal への2系統の入口が最終的に合流する唯一の地点）で行う。
    /// レーン容量超過で `JournalLane::push` が黙って捨てるエントリも
    /// tracing 側には出力される（意図的。tracing は人間向けの、独自フィルタを
    /// 持つ可能性のあるチャネル、journal はリプレイ用の有界リングという役割分担）。
    ///
    /// # Panics
    /// `envelope.entry` が `JournalEntry::KeyInput` の場合（ADR-169、
    /// `record_key_input()` を使うこと）。
    pub fn absorb(&mut self, envelope: JournalEnvelope) {
        // ADR-169: `KeyInput` は `record_key_input()` 専用（畳み込みが依存
        // する「`key_input` レーンの `back()` は直前に記録した `KeyInput`
        // である」という不変条件を、`absorb()` 経由の遅延 envelope が
        // 壊しうるため——round1 Major1 参照）。将来 `KeyInput` が
        // `drain_journal_entries()`/deferred キュー経由でこの経路に
        // 紛れ込むと、無関係なエントリへ `repeat_count` が誤って加算される
        // （時系列の捏造）事故を、静かに再発させず早期に検知する
        // （opus-adversarial-consult コードレビュー指摘）。`debug_assert!`
        // だとリリースビルドで無効化され唯一の安全網が消えるため、通常の
        // `assert!` にする（`matches!` 1回だけの軽量チェックであり、
        // absorb() は per-keystroke のような超高頻度経路ではない）。
        assert!(
            !matches!(envelope.entry, JournalEntry::KeyInput { .. }),
            "KeyInput は absorb() ではなく record_key_input() を使うこと(ADR-169)"
        );
        envelope.emit_tracing();
        self.route_to_lane(envelope);
    }

    /// `entry.lane_kind()` に応じた正しいレーンへ push する（tracing 発行は
    /// 呼び出し元の責務、ここでは行わない）。`absorb()` と
    /// `record_key_input()` の契約違反フォールバックの両方から使う共通経路
    /// （opus-adversarial-consult コードレビュー指摘、`key_input` レーンへ
    /// 無条件 push していた旧実装は、非 `KeyInput` エントリが紛れ込んだ
    /// 場合に `key_input_identity()` の `unreachable!()` を次回呼び出しで
    /// 誘発しうる危険なフォールバックだった）。
    fn route_to_lane(&mut self, envelope: JournalEnvelope) {
        match envelope.entry.lane_kind() {
            LaneKind::State => self.lanes.state.push(envelope),
            LaneKind::Timing => self.lanes.timing.push(envelope),
            LaneKind::Actuation => self.lanes.actuation.push(envelope),
            LaneKind::KeyInput => self.lanes.key_input.push(envelope),
        }
    }

    /// `JournalEntry::KeyInput` 専用の記録経路（ADR-169）。
    ///
    /// `record()`/`absorb()` とは意図的に分離する（`docs/adr/169-*.md`
    /// 「畳み込みの実装場所」参照）: `absorb()` は `drain_journal_entries()`
    /// 経由の遅延 envelope（`JournalStamper` で先に採番済み、seq 順に
    /// `rposition` で挿入し直される）も受け取るため、「`key_input` レーンの
    /// `buffer.back()` は直前に記録した `KeyInput` である」という、この
    /// 畳み込みロジックが依存する不変条件が成り立たない。**この不変条件は
    /// `JournalEntry::KeyInput {` の本番構築点が `runtime/key_pipeline.rs`
    /// の1箇所のみであること、かつこのレーンに `absorb()` 経由の遅延
    /// envelope が流れ込まないことに依存する——どちらかが崩れると
    /// `back()` は「直前の KeyInput」でなくなり、無関係なエントリへ
    /// `repeat_count` が誤って加算される（`tests/architecture_guard.rs`
    /// の出現数固定テストで守る）。**
    ///
    /// 呼び出し側は毎回 `record_key_input` を通し、`record()`/`absorb()` を
    /// `KeyInput` に対して直接呼ばないこと。
    ///
    /// `was_down`: `hook.rs::HOOK_STATE.physical_key_state` の `swap` で
    /// 得た、このイベント直前の物理押下状態（`RawKeyEvent::was_down`）。
    /// `entry` は必ず `JournalEntry::KeyInput` variant で渡すこと。
    ///
    /// emit_tracing は畳み込みの有無に関わらず**毎回**呼ぶ（`app_log_excerpt`
    /// 側から auto-repeat の痕跡が消えないようにするため）。畳み込まれた
    /// repeat にも通常どおり `seq` を採番する——`key_input` レーンの journal
    /// 出力に seq の穴が空くのは畳み込みによるものであり drop ではない
    /// （穴の範囲は、その直前の `KeyInput` エントリの `repeat_count` から
    /// 逆算できる）。
    pub fn record_key_input(&mut self, entry: JournalEntry, was_down: bool) -> u64 {
        debug_assert!(
            matches!(entry, JournalEntry::KeyInput { .. }),
            "record_key_input は JournalEntry::KeyInput 専用"
        );
        let envelope = self.stamper().stamp(entry);
        let seq = envelope.seq;
        envelope.emit_tracing();

        let JournalEntry::KeyInput { event, .. } = &envelope.entry else {
            // 契約違反（KeyInput以外）。`key_input` レーンへ無条件 push
            // すると、次回呼び出しの `key_input_identity()`（back() が
            // 常に KeyInput である前提）で `unreachable!()` を誘発する
            // （opus-adversarial-consult コードレビュー指摘）。
            // `lane_kind()` に基づく本来のレーンへ振り分ける
            // （データを失わない、かつ `key_input` レーンの不変条件も
            // 守る）。
            self.route_to_lane(envelope);
            return seq;
        };
        let injected = event.injected;
        let next_identity = key_input_identity(&envelope.entry);
        let prev_identity = self
            .lanes
            .key_input
            .buffer
            .back()
            .map(|prev| key_input_identity(&prev.entry));
        let outcome = crate::journal_policy::coalesce_key_input(
            prev_identity.as_ref(),
            &next_identity,
            was_down,
            injected,
        );

        match outcome {
            crate::journal_policy::CoalesceOutcome::MergeIntoPrevious => {
                // `event`（1437行目で束縛済み）は `envelope.entry` からの
                // 不変借用として引き続き有効——`opus-adversarial-consult`
                // コードレビュー指摘により、ここで再度 `envelope.entry` を
                // match し直す冗長な分解を削除した。
                let event_timestamp_us = event.timestamp_us;
                let next_elapsed_ms = envelope.elapsed_ms;
                if let Some(back) = self.lanes.key_input.buffer.back_mut() {
                    if let JournalEntry::KeyInput {
                        repeat_count,
                        last_timestamp_us,
                        last_elapsed_ms,
                        ..
                    } = &mut back.entry
                    {
                        *repeat_count += 1;
                        *last_timestamp_us = event_timestamp_us;
                        *last_elapsed_ms = next_elapsed_ms;
                    }
                }
            }
            crate::journal_policy::CoalesceOutcome::NewEntry => {
                let mut envelope = envelope;
                let elapsed_ms = envelope.elapsed_ms;
                if let JournalEntry::KeyInput {
                    event,
                    repeat_count,
                    last_timestamp_us,
                    last_elapsed_ms,
                    ..
                } = &mut envelope.entry
                {
                    *repeat_count = 1;
                    *last_timestamp_us = event.timestamp_us;
                    *last_elapsed_ms = elapsed_ms;
                }
                self.lanes.key_input.push(envelope);
            }
        }
        seq
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.lanes.state.buffer.len()
            + self.lanes.timing.buffer.len()
            + self.lanes.actuation.buffer.len()
            + self.lanes.key_input.buffer.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 全エントリを JSON 文字列にシリアライズして返す。
    pub fn to_json(&self) -> Result<String, DumpError> {
        let entries = self.entries_by_seq();
        Ok(serde_json::to_string_pretty(&entries)?)
    }

    /// 各レーンの ring に残っている最古の entry の `elapsed_ms`（ADR-222）。
    /// `DumpTriggered.oldest_elapsed_ms_*` の元。空のレーンは `None`。
    #[must_use]
    pub fn oldest_elapsed_ms_by_lane(&self) -> OldestElapsedByLane {
        let oldest = |lane: &JournalLane| lane.buffer.iter().map(|e| e.elapsed_ms).min();
        OldestElapsedByLane {
            state: oldest(&self.lanes.state),
            timing: oldest(&self.lanes.timing),
            actuation: oldest(&self.lanes.actuation),
            key_input: oldest(&self.lanes.key_input),
        }
    }

    /// 各レーンの `evicted`（リングバッファ容量超過による完全消失件数）の
    /// 現在値を snapshot する（ADR-169決定1-b）。
    #[must_use]
    pub fn evicted_by_lane(&self) -> EvictedByLane {
        EvictedByLane {
            state: self.lanes.state.evicted,
            timing: self.lanes.timing.evicted,
            actuation: self.lanes.actuation.evicted,
            key_input: self.lanes.key_input.evicted,
        }
    }

    /// 不具合報告用の JSON: ring の中身を**全部**、compact JSON にする（ADR-222。
    /// 旧 `dump_to_file_capped` のバイト配分による間引きは廃止した）。件数も返す。
    ///
    /// 入力文字が分かる entry（打鍵 KeyInput と `LiteralDetect`）だけは、直近
    /// `REPORT_KEY_INPUT_WINDOW_MS`（10 分）に絞る
    /// （所有者が許容した範囲。ring は最大頻度で 10 分が溢れない容量なので、通常の
    /// 頻度では何時間ぶんも溜まっている。Opus round2 B-E1）。他のレーンは打鍵の
    /// 内容を含まないので全件出す。ファイルへの書き出しは殻の `journal_dump.rs`
    /// （ADR-229 段階 B で、核の journal からファイル・OS 時計を分けた）。
    ///
    /// # Errors
    /// JSON 化に失敗したとき。
    pub fn report_json(&self) -> Result<(String, usize), DumpError> {
        let now_ms = (self.clock.now() - self.start).as_millis() as u64;
        let entries: Vec<&JournalEnvelope> = self
            .entries_by_seq()
            .into_iter()
            .filter(|envelope| match &envelope.entry {
                JournalEntry::KeyInput {
                    last_elapsed_ms, ..
                } => crate::journal_policy::key_input_in_report_window(
                    envelope.elapsed_ms,
                    *last_elapsed_ms,
                    now_ms,
                    crate::journal_policy::REPORT_KEY_INPUT_WINDOW_MS,
                ),
                // `SentInput` は送ったキーそのもの（入力文字が分かる）なので同じ窓に絞る。
                // `LiteralDetect` の `romaji` は送信予定だった romaji そのもので、`trace` には vk 列が
                // 入る（入力文字が分かる）。KeyInput と同じ窓にしないと、所有者が許容した直近 10 分より
                // 前の入力文字が断片的に送られる（Opus round3 M-E5）。
                JournalEntry::LiteralDetect { .. } | JournalEntry::SentInput { .. } => {
                    crate::journal_policy::key_input_in_report_window(
                        envelope.elapsed_ms,
                        0,
                        now_ms,
                        crate::journal_policy::REPORT_KEY_INPUT_WINDOW_MS,
                    )
                }
                _ => true,
            })
            .collect();
        let json = serde_json::to_string(&entries)?;
        Ok((json, entries.len()))
    }

    fn entries_by_seq(&self) -> Vec<&JournalEnvelope> {
        let mut entries: Vec<&JournalEnvelope> = self
            .lanes
            .state
            .buffer
            .iter()
            .chain(self.lanes.timing.buffer.iter())
            .chain(self.lanes.actuation.buffer.iter())
            .chain(self.lanes.key_input.buffer.iter())
            .collect();
        entries.sort_by_key(|entry| entry.seq);
        entries
    }
}

// ── DumpTriggerTracker ────────────────────────────────────────────────────────

/// Alt+変換 → Alt+無変換 を 2 回連続で検出するトラッカー。
///
/// タイムアウト判定は注入された `quanta::Clock` で行う。
/// テスト時は `with_clock` でモック化可能。
///
/// ステップ: 0=idle → 1=Alt+変換① → 2=Alt+無変換① → 3=Alt+変換② → 0(+dump発動)
pub struct DumpTriggerTracker {
    clock: quanta::Clock,
    step: u8,
    last_instant: Option<quanta::Instant>,
}

impl std::fmt::Debug for DumpTriggerTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DumpTriggerTracker")
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl DumpTriggerTracker {
    /// 時計（`quanta::Clock`）を注入してトラッカーを作成する（実時計は構築側が渡す）。
    #[must_use]
    pub const fn with_clock(clock: quanta::Clock) -> Self {
        Self {
            clock,
            step: 0,
            last_instant: None,
        }
    }

    /// キーダウンを記録し、パターン完成なら `true` を返す。
    ///
    /// `vk`: VkCode の raw 値, `alt`: Alt 修飾キー状態
    pub fn push(&mut self, vk: u16, alt: bool) -> bool {
        const VK_CONVERT: u16 = crate::vk::VK_CONVERT.0;
        const VK_NONCONVERT: u16 = crate::vk::VK_NONCONVERT.0;

        let now = self.clock.now();

        if let Some(last) = self.last_instant {
            if (now - last) > TRIGGER_WINDOW {
                self.step = 0;
            }
        }

        if !alt {
            self.step = 0;
            return false;
        }

        self.step = match (self.step, vk) {
            (0, VK_CONVERT) => 1,
            (1, VK_NONCONVERT) => 2,
            (2, VK_CONVERT) => 3,
            (3, VK_NONCONVERT) => {
                self.step = 0;
                self.last_instant = Some(now);
                return true;
            }
            _ => 0,
        };
        self.last_instant = Some(now);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    // ── DumpTriggerTracker ────────────────────────────────────────────────

    fn mock_tracker() -> (DumpTriggerTracker, Arc<quanta::Mock>) {
        let (clock, mock) = quanta::Clock::mock();
        (DumpTriggerTracker::with_clock(clock), mock)
    }

    #[test]
    fn dump_trigger_fires_on_complete_sequence() {
        let (mut t, mock) = mock_tracker();
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true)); // Alt+変換①
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true)); // Alt+無変換①
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true)); // Alt+変換②
        mock.increment(Duration::from_millis(100));
        assert!(t.push(0x1D, true)); // Alt+無変換② → 発動
    }

    #[test]
    fn dump_trigger_requires_alt() {
        let (mut t, mock) = mock_tracker();
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, false)); // 変換 (Alt なし) → リセット
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true)); // step がリセット済みなので完成しない
    }

    #[test]
    fn dump_trigger_resets_on_timeout() {
        let (mut t, mock) = mock_tracker();
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true));
        // TRIGGER_WINDOW を超える
        mock.increment(TRIGGER_WINDOW + Duration::from_millis(1));
        assert!(!t.push(0x1C, true)); // タイムアウトでリセット後の Alt+変換①
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true)); // Alt+無変換①のみ（4ステップ未満）
    }

    #[test]
    fn dump_trigger_resets_on_wrong_key() {
        let (mut t, mock) = mock_tracker();
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true)); // 変換→変換 は不正 → リセット
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1C, true));
        mock.increment(Duration::from_millis(100));
        assert!(!t.push(0x1D, true)); // step がリセット済みなので完成しない
    }

    // ── UnifiedJournal ────────────────────────────────────────────────────

    fn mock_journal() -> (UnifiedJournal, Arc<quanta::Mock>) {
        let (clock, mock) = quanta::Clock::mock();
        (UnifiedJournal::new_with_clock(10, clock), mock)
    }

    fn make_state_entry() -> JournalEntry {
        JournalEntry::ImeEvent {
            event: crate::state::ime_event::ImeEvent::PanicReset { target: true },
            event_seq: 7,
            tick_ms: 1234,
        }
    }

    fn make_timing_entry() -> JournalEntry {
        JournalEntry::GjiFsmTransition {
            trigger: "test".to_owned(),
            state_before: "before".to_owned(),
            state_after: "after".to_owned(),
        }
    }

    fn make_key_input_entry() -> JournalEntry {
        JournalEntry::KeyInput {
            event: KeyEventSummary {
                vk_code: 65,
                scan_code: 30,
                is_down: true,
                injected: true,
                timestamp_us: 123,
                key_class: "Char",
                alt: false,
                ctrl: false,
                shift: false,
                foreign_ctrl: false,
                impersonated: false,
            },
            state_before: "engine-before".to_owned(),
            state_after: "engine-after".to_owned(),
            decision: DecisionKind::PassThrough,
            physical: PhysicalDispositionSummary::Allow,
            repeat_count: 1,
            last_timestamp_us: 123,
            last_elapsed_ms: 0,
        }
    }

    /// `make_key_input_entry()` は `injected: true` 固定なので、
    /// `record_key_input` の畳み込みテスト用に非 injected 版を作る。
    fn make_non_injected_key_input_entry() -> JournalEntry {
        let JournalEntry::KeyInput { mut event, .. } = make_key_input_entry() else {
            unreachable!()
        };
        event.injected = false;
        JournalEntry::KeyInput {
            event,
            state_before: "engine-before".to_owned(),
            state_after: "engine-after".to_owned(),
            decision: DecisionKind::PassThrough,
            physical: PhysicalDispositionSummary::Allow,
            repeat_count: 1,
            last_timestamp_us: 123,
            last_elapsed_ms: 0,
        }
    }

    #[test]
    fn record_key_input_merges_repeated_keydown_when_was_down_and_not_injected() {
        let (mut j, _mock) = mock_journal();
        j.record_key_input(make_non_injected_key_input_entry(), false);
        j.record_key_input(make_non_injected_key_input_entry(), true);
        assert_eq!(
            j.len(),
            1,
            "同一payloadのKeyDown repeatは1エントリへ畳み込まれるはず"
        );
        let entries = j.entries_by_seq();
        let JournalEntry::KeyInput { repeat_count, .. } = &entries[0].entry else {
            panic!("KeyInput以外が記録された");
        };
        assert_eq!(*repeat_count, 2);
    }

    #[test]
    fn record_key_input_does_not_merge_when_was_down_is_false() {
        let (mut j, _mock) = mock_journal();
        j.record_key_input(make_non_injected_key_input_entry(), false);
        j.record_key_input(make_non_injected_key_input_entry(), false);
        assert_eq!(
            j.len(),
            2,
            "was_down=falseなら間にkey-upを挟んだ別打鍵として扱い畳み込まない"
        );
    }

    #[test]
    fn record_key_input_does_not_merge_keyup_even_if_was_down() {
        let (mut j, _mock) = mock_journal();
        j.record_key_input(make_non_injected_key_input_entry(), false);
        let JournalEntry::KeyInput { mut event, .. } = make_non_injected_key_input_entry() else {
            unreachable!()
        };
        event.is_down = false;
        let keyup = JournalEntry::KeyInput {
            event,
            state_before: "engine-before".to_owned(),
            state_after: "engine-after".to_owned(),
            decision: DecisionKind::PassThrough,
            physical: PhysicalDispositionSummary::Allow,
            repeat_count: 1,
            last_timestamp_us: 123,
            last_elapsed_ms: 0,
        };
        j.record_key_input(keyup, true);
        assert_eq!(
            j.len(),
            2,
            "通常のKeyDown→KeyUpタップは畳み込まれてはならない(2026-09-13回帰)"
        );
    }

    #[test]
    #[should_panic(expected = "record_key_input は JournalEntry::KeyInput 専用")]
    fn record_key_input_panics_in_debug_on_contract_violation() {
        let (mut j, _mock) = mock_journal();
        j.record_key_input(make_state_entry(), false);
    }

    #[test]
    fn journal_record_increments_seq() {
        let (mut j, _mock) = mock_journal();
        let s0 = j.record(make_state_entry());
        let s1 = j.record(make_timing_entry());
        assert_eq!(s0, 0);
        assert_eq!(s1, 1);
    }

    #[test]
    fn journal_elapsed_ms_advances_with_clock() {
        let (mut j, mock) = mock_journal();
        j.record(make_state_entry());
        mock.increment(Duration::from_millis(42));
        j.record(make_state_entry());
        let elapsed: Vec<u64> = j.lanes.state.buffer.iter().map(|e| e.elapsed_ms).collect();
        assert_eq!(elapsed[0], 0);
        assert_eq!(elapsed[1], 42);
    }

    #[test]
    fn journal_lane_capacity_drops_oldest_per_lane() {
        let (clock, _mock) = quanta::Clock::mock();
        let mut j = UnifiedJournal::new_with_clock_and_capacities(
            clock,
            LaneCapacities {
                state: 2,
                timing: 2,
                actuation: 2,
                key_input: 2,
            },
        );
        for _ in 0..3 {
            j.record(make_state_entry());
        }
        for _ in 0..3 {
            // ADR-169: KeyInput は record_key_input() 専用（record() は
            // absorb() 経由で assert! に抵触する）。
            j.record_key_input(make_key_input_entry(), false);
        }
        assert_eq!(j.len(), 4);
        let state_seqs: Vec<u64> = j.lanes.state.buffer.iter().map(|e| e.seq).collect();
        let key_seqs: Vec<u64> = j.lanes.key_input.buffer.iter().map(|e| e.seq).collect();
        assert_eq!(state_seqs, vec![1, 2]);
        assert_eq!(key_seqs, vec![4, 5]);
    }

    #[test]
    fn journal_to_json_merges_lanes_by_seq() {
        let (mut j, _mock) = mock_journal();
        j.record(make_state_entry());
        // ADR-169: KeyInput は record_key_input() 専用。
        j.record_key_input(make_key_input_entry(), false);
        j.record(make_timing_entry());
        let json = j.to_json().unwrap();
        let values: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
        let seqs: Vec<u64> = values.iter().map(|v| v["seq"].as_u64().unwrap()).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
    }

    #[test]
    fn journal_to_json_produces_array() {
        let (mut j, _mock) = mock_journal();
        j.record(make_state_entry());
        let json = j.to_json().unwrap();
        assert!(json.starts_with('['));
        assert!(json.contains("ImeEvent"));
        assert!(json.contains("elapsed_ms"));
    }

    #[test]
    fn ime_event_entry_records_event_time_and_seq() {
        let (mut j, _mock) = mock_journal();
        j.record(make_state_entry());
        let values: Vec<serde_json::Value> = serde_json::from_str(&j.to_json().unwrap()).unwrap();
        let entry = &values[0]["entry"];
        assert_eq!(entry["type"].as_str(), Some("ImeEvent"));
        assert_eq!(entry["event_seq"].as_u64(), Some(7));
        assert_eq!(entry["tick_ms"].as_u64(), Some(1234));
        // journal 自身の seq/elapsed_ms とは別に載る
        assert_eq!(values[0]["seq"].as_u64(), Some(0));
    }

    #[test]
    fn report_lane_capacities_keep_ten_minutes_of_key_input() {
        // ADR-222: 打鍵は実測の最大頻度（1 分 475 件）で 10 分ぶん（約 4,750 件）が
        // ring から溢れないこと。この下限を割る変更は、不具合報告から打鍵が
        // 欠ける（report 01M42BME26GDQ3CJ4F5DMGT0MP: 165 秒・73 件）再発になる。
        assert!(KEY_INPUT_LANE_CAPACITY >= 475 * 10);
    }

    #[test]
    fn to_json_emits_every_entry_without_byte_budget() {
        // `mock_journal` は容量 10 の小さな ring。容量内（10 件）なら、バイト配分による
        // 間引きも合成ヘッダ（旧 DumpTruncated）も無く、全件がそのまま出る。
        let (mut j, _mock) = mock_journal();
        for _ in 0..10 {
            j.record(make_state_entry());
        }
        let json = j.to_json().unwrap();
        let values: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
        assert_eq!(values.len(), 10);
        assert!(values.iter().all(|v| v["entry"]["type"] != "DumpTruncated"));
    }

    #[test]
    fn oldest_elapsed_ms_by_lane_reports_each_lane_separately() {
        let (mut j, mock) = mock_journal();
        let empty = j.oldest_elapsed_ms_by_lane();
        assert_eq!(empty.state, None);
        assert_eq!(empty.key_input, None);
        j.record(make_state_entry());
        mock.increment(Duration::from_millis(5));
        j.record(make_state_entry());
        let oldest = j.oldest_elapsed_ms_by_lane();
        assert_eq!(oldest.state, Some(0));
        assert_eq!(oldest.key_input, None);
    }

    #[test]
    fn absorb_orders_delayed_envelopes_by_original_seq() {
        let (clock, _mock) = quanta::Clock::mock();
        let mut j = UnifiedJournal::new_with_clock_and_capacities(
            clock,
            LaneCapacities {
                state: 4,
                timing: 4,
                actuation: 4,
                key_input: 4,
            },
        );
        j.absorb(JournalEnvelope {
            seq: 2,
            elapsed_ms: 20,
            entry: make_state_entry(),
        });
        j.absorb(JournalEnvelope {
            seq: 1,
            elapsed_ms: 10,
            entry: make_state_entry(),
        });
        let seqs: Vec<u64> = j.lanes.state.buffer.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2]);
    }

    #[test]
    fn absorb_drops_delayed_envelope_that_is_older_than_full_lane() {
        let (clock, _mock) = quanta::Clock::mock();
        let mut j = UnifiedJournal::new_with_clock_and_capacities(
            clock,
            LaneCapacities {
                state: 2,
                timing: 2,
                actuation: 2,
                key_input: 2,
            },
        );
        j.absorb(JournalEnvelope {
            seq: 10,
            elapsed_ms: 10,
            entry: make_state_entry(),
        });
        j.absorb(JournalEnvelope {
            seq: 11,
            elapsed_ms: 11,
            entry: make_state_entry(),
        });
        j.absorb(JournalEnvelope {
            seq: 9,
            elapsed_ms: 9,
            entry: make_state_entry(),
        });
        let seqs: Vec<u64> = j.lanes.state.buffer.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![10, 11]);
    }

    #[test]
    fn ime_actuation_entry_serializes_structured_origin() {
        use crate::state::event_origin::Generation;
        use crate::state::ime_actuation::{ActuationRecord, FeedbackPolicy};

        let policy = FeedbackPolicy::Blind { max_attempts: 5 };
        let (mut j, _mock) = mock_journal();
        // attempts=2 < max_attempts=5 なので action は Send に導出される。
        j.record(JournalEntry::ImeActuation {
            record: ActuationRecord::new(policy.origin(Generation::new(2)), false, policy, 2),
        });
        let json = j.to_json().unwrap();
        // 自由文字列ではなく構造化された出所・世代・判定が型として書き出される。
        assert!(json.contains("ImeActuation"));
        assert!(json.contains("SelfActuated"));
        assert!(json.contains("drift_correction_blind"));
        assert!(json.contains("\"action\": \"Send\""));
    }

    #[test]
    fn sent_input_entry_serializes_romaji_vks_and_unicode_chars() {
        let ev = |vk, scan, up, unicode| SentKeyEvent {
            vk,
            scan,
            up,
            unicode,
            marker: 0x5350_494B,
        };
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::SentInput {
            issue_us: 123,
            accepted: 3,
            events: vec![
                // romaji の VK 送信（'I' の down/up）と、Unicode 送信（'い'）。
                ev(0x49, 0x17, false, false),
                ev(0x49, 0x17, true, false),
                ev(0, 0x3044, false, true),
            ]
            .into_iter()
            .map(Into::into)
            .collect(),
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("SentInput"));
        assert!(json.contains("\"accepted\": 3"));
        // Unicode 送信は文字そのものが読める（「いいい」のような出力の突き合わせ用）。
        assert!(json.contains("\"ch\": \"い\""));
        // 既定値（up=false/unicode=false/ch=None）は出さず JSON を小さく保つ。
        let down = SentKeyEventSummary::from(ev(0x49, 0x17, false, false));
        let down_json = serde_json::to_string(&down).unwrap();
        assert!(!down_json.contains("up") && !down_json.contains("unicode"));
        assert!(!down_json.contains("ch"));
    }

    #[test]
    fn sent_input_lives_in_actuation_lane() {
        let entry = JournalEntry::SentInput {
            issue_us: 0,
            accepted: 0,
            events: Vec::new(),
        };
        assert_eq!(entry.lane_kind(), LaneKind::Actuation);
    }

    #[test]
    fn sent_input_reserved_at_send_time_keeps_causal_order_when_absorbed_late() {
        let (mut j, _mock) = mock_journal();
        let stamper = j.stamper();
        // 送信時に採番し、その後に別の entry が記録され、最後に（遅れて）SentInput が取り込まれる。
        let (seq, elapsed_ms) = stamper.reserve();
        let later_seq = j.record(make_state_entry());
        assert!(later_seq > seq, "reserve は stamp と同じ連番を共有する");
        j.absorb(JournalEnvelope {
            seq,
            elapsed_ms,
            entry: JournalEntry::SentInput {
                issue_us: 1,
                accepted: 1,
                events: Vec::new(),
            },
        });
        let order: Vec<u64> = j.entries_by_seq().iter().map(|e| e.seq).collect();
        assert_eq!(order, vec![seq, later_seq]);
        assert!(matches!(
            j.entries_by_seq()[0].entry,
            JournalEntry::SentInput { .. }
        ));
    }
    #[test]
    fn drift_plan_decided_serializes_reason_and_basis_and_holds_no_typed_text() {
        let record = DriftPlanRecord {
            plan: "Idle",
            reason: "StaleObservation",
            basis: Some("Observation"),
            focus_gen: 3,
            desired_open: None,
            observed_open: None,
            prev_reason: Some("NotDrifting"),
            prev_ticks: Some(5),
            prev_duration_ms: Some(2000),
        };
        let entry = JournalEntry::DriftPlanDecided { record };
        assert!(!entry.contains_typed_text());
        let (mut j, _mock) = mock_journal();
        j.record(entry);
        let json = j.to_json().unwrap();
        assert!(json.contains("DriftPlanDecided"));
        assert!(json.contains("StaleObservation"));
        assert!(json.contains("\"basis\": \"Observation\""));
        assert!(json.contains("\"prev_ticks\": 5"));
    }

    #[test]
    fn typed_text_types_are_key_input_sent_input_and_literal_detect_only() {
        // ADR-222 の約束: 入力内容を含む型の一覧を型で固定する(決定 7)。
        let key = JournalEntry::GiveUpFollow {
            cold_seq: 0,
            outcome: "armed",
            baseline: None,
        };
        assert!(!key.contains_typed_text());
        let sent = JournalEntry::SentInput {
            issue_us: 0,
            accepted: 0,
            events: vec![],
        };
        assert!(sent.contains_typed_text());
    }
    #[test]
    fn typed_text_type_names_match_the_true_arm_of_contains_typed_text() {
        // `contains_typed_text` の `=> true` の arm に並ぶ variant 名を、ソースから読んで定数と比べる。
        let src = include_str!("journal.rs");
        let start = src.find("pub const fn contains_typed_text").unwrap();
        let body = &src[start..];
        let true_arm = &body[..body.find("=> true").unwrap()];
        let mut names: Vec<&str> = true_arm
            .split("Self::")
            .skip(1)
            .map(|rest| rest.split(|c: char| !c.is_alphanumeric()).next().unwrap())
            .collect();
        names.sort_unstable();
        let mut expected = TYPED_TEXT_TYPE_NAMES.to_vec();
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    #[test]
    fn typed_text_type_name_is_the_serde_tag_of_the_entries() {
        let tag = |e: &JournalEntry| {
            serde_json::to_value(e).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let key = make_key_input_entry();
        let sent = JournalEntry::SentInput {
            issue_us: 0,
            accepted: 0,
            events: vec![],
        };
        for e in [&key, &sent] {
            assert!(e.contains_typed_text());
            assert!(TYPED_TEXT_TYPE_NAMES.contains(&tag(e).as_str()));
        }
        let timing = make_timing_entry();
        assert!(!timing.contains_typed_text());
        assert!(!TYPED_TEXT_TYPE_NAMES.contains(&tag(&timing).as_str()));
    }
    #[test]
    fn shadow_toggle_steps_keep_the_levels_of_the_handwritten_lines() {
        // 置き換えた手書き `[shadow-toggle]` 行のレベル(ADR-250 段階 4-1): info 8 件・debug 3 件。
        use ShadowToggleStep::*;
        let info = [
            InjectedNotPromoted,
            EngineOwnsOpenKey,
            IntentPromoted,
            TurnOnDelegatedToToggleOff,
            TurnOnEisuReset,
            ImeOnDelegatedToToggleOff,
            ImeOnEisuReset,
            NoOpWriteInSuppressWindow,
        ];
        let debug = [NoOp, ClaimDeclined, ExplicitApplyDispatched];
        assert!(info.iter().all(|s| s.is_info()));
        assert!(debug.iter().all(|s| !s.is_info()));
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::ShadowToggle {
            record: ShadowToggleRecord {
                vk_code: Some(0x19),
                ..ShadowToggleRecord::new(IntentPromoted)
            },
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("ShadowToggle"));
        assert!(json.contains("IntentPromoted"));
    }

    #[test]
    fn late_keymap_record_is_serialized_with_its_reason() {
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::LateKeymap {
            record: LateKeymapRecord {
                vk_code: 0x1D,
                fired: false,
                send_keys: None,
                skip_reason: Some(
                    crate::state::late_keymap_plan::LateKeymapSkip::Composing.label(),
                ),
            },
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("LateKeymap"));
        assert!(json.contains("Composing"));
    }
    #[test]
    fn mozc_shm_record_is_serialized_with_state_and_belief_but_without_window_identity() {
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::MozcShm {
            record: MozcShmRecord {
                trigger: "focus",
                route: "app-container",
                verdict: "accepted",
                reason: None,
                nt_status: None,
                version: Some(2),
                tsf_open: Some(true),
                tsf_mode: Some("full-katakana"),
                effective_open: Some(true),
                effective_mode: Some("hiragana"),
                read_us: 87,
                profile: "tsf-native",
                belief_open: Some(false),
                belief_mode: Some("Hiragana".to_string()),
                thread_id: 1908,
                process_id: 8284,
            },
        });
        j.record(JournalEntry::MozcShm {
            record: MozcShmRecord {
                trigger: "change",
                route: "app-container",
                verdict: "failed",
                reason: Some("denied"),
                nt_status: Some(0xC000_0022),
                version: None,
                tsf_open: None,
                tsf_mode: None,
                effective_open: None,
                effective_mode: None,
                read_us: 12,
                profile: "standard",
                belief_open: None,
                belief_mode: None,
                thread_id: 4,
                process_id: 5,
            },
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("MozcShm"));
        assert!(json.contains("full-katakana"));
        assert!(json.contains("denied"));
        // ウィンドウのクラス名・プロセス名・タイトルは記録しない（FocusTransition と時刻で突き合わせる）
        assert!(!json.contains("class_name"));
        assert!(!json.contains("process_name"));
        assert!(!json.contains("title"));
    }
    #[test]
    fn indicator_glyph_record_is_serialized_without_pixels() {
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::IndicatorGlyph {
            record: IndicatorGlyphRecord {
                verdict: "captured",
                miss_reason: None,
                width: 32,
                height: 24,
                dots: 1234,
                read_ms: 57,
                delay_ms: 900,
                profile: "imm32-unavailable",
                belief_open: Some(true),
                ..Default::default()
            },
        });
        j.record(JournalEntry::IndicatorGlyph {
            record: IndicatorGlyphRecord {
                verdict: "miss",
                miss_reason: Some("no-indicator"),
                width: 0,
                height: 0,
                dots: 0,
                read_ms: 3,
                delay_ms: 2500,
                profile: "standard",
                belief_open: None,
                ..Default::default()
            },
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("IndicatorGlyph"));
        assert!(json.contains("no-indicator"));
        assert!(json.contains("imm32-unavailable"));
        // 画素・画像は記録しない（大きさ・点数・所要だけ）。
        assert!(!json.contains("pixels"));
        assert!(!json.contains("image"));
    }

    #[test]
    fn lang_detect_record_is_serialized_without_key_positions() {
        let (mut j, _mock) = mock_journal();
        j.record(JournalEntry::LangDetect {
            record: LangDetectRecord {
                trigger: "window-switch",
                verdict: "japanese",
                evidence: Some("thumb-overlap"),
                stop: "decided",
                presses: 2,
                llr: -1.5,
                llr_trace: vec![-0.5, -1.0],
                idle_ms: 4000,
                duration_ms: 120,
                profile: "imm32-unavailable",
                belief_open: Some(true),
                action: "hiragana-sent",
                discarded: 0,
                prev_verdict: Some("not-japanese"),
                prev_elapsed_ms: Some(1500),
                belief_basis: "derive-high",
                decider: "lr",
                lr_llr: Some(-2.1),
                lr_trace: vec![-0.3, 1.7, -3.5],
                lr_not_japanese_at: None,
            },
        });
        let json = j.to_json().unwrap();
        assert!(json.contains("LangDetect"));
        assert!(json.contains("lr_llr"));
        assert!(json.contains("decider"));
        assert!(json.contains("lr_trace"));
        // None は直列化しない（既存の journal の形を変えない）
        assert!(!json.contains("lr_not_japanese_at"));
        // 追加項目（ADR-280）。キー位置・文字は含めず、分類名と数値だけ。
        assert!(json.contains("prev_verdict"));
        assert!(json.contains("prev_elapsed_ms"));
        assert!(json.contains("derive-high"));
        assert!(json.contains("thumb-overlap"));
        assert!(json.contains("llr_trace"));
        assert!(json.contains("hiragana-sent"));
    }
}
