//! idle-conv-check の conv ビット解釈を集約する純粋関数。
//!
//! `kp_stage_idle_conv_check` は IMM32 の変換モード (NATIVE/KATAKANA/ROMAN/FULLSHAPE)
//! を読み、belief の `input_mode` 更新と NICOLA engine の ON/OFF 同期を決めていた。
//! 従来この判断は手続きの中にインライン展開され、`handle_engine_set_open` が 5 箇所に
//! 散っていたため、ビット組合せの見落としバグ（ROMAN 見落とし `fc18cc7`、KATAKANA 喪失
//! `109b4c9`、HanKata→ZenKata 誤ダウングレード `1544d3f`、HanAlpha→Hiragana で Engine
//! OFF のまま `ea3da7f`）が繰り返し発生していた。
//!
//! この関数は分岐を 1 箇所に集約し、Win32 API・時刻取得・`with_app` 呼び出しを一切
//! 行わない純粋関数として全数テスト可能にする。時間依存のガード
//! (`should_run_idle_conv_check`) は呼び出し元で評価済みとする。

use awase::engine::{ConvMode, InputModeState};

/// engine ON 同期の理由。ログとテストの両方で「どの規則が発火したか」を固定する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ConvSyncReason {
    /// belief が romaji 不可→可 に回復 かつ shadow=ON → engine 再起動。
    RomajiRecovered,
    /// ひらがな/カタカナ (NATIVE) への切替を観測し shadow=OFF → engine ON 同期。
    ///
    /// 2026-08-17、ADR-094 で charset 軸（ひらがな/カタカナの区別）の追跡を
    /// 撤去したのに伴い、かつて別 variant だった `KatakanaShadowOff` はこちらへ
    /// 統合した。
    NativeToggleShadowOff,
}

/// engine 同期アクション。従来 5 箇所に散っていた `handle_engine_set_open` 呼び出しを
/// 統一表現し、呼び出し元が 1 経路で dispatch できるようにする。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EngineSync {
    /// engine への働きかけなし。
    None,
    /// engine を ON にする（`should_release_panic_guard` が true になる唯一の variant）。`RomajiRecovered`
    /// のみがこの経路を使う: `effective_open` が既に true の状態での belief 再同期で
    /// あり、shadow=OFF から新たに ON 意図を作り出すものではない。かつてはユーザー
    /// 意図経路 (`UserImeSetIntent{Command}`) の再利用を許容していたが、発火条件が
    /// `effective_open == true` を要求する以上 `desired_open := effective_open` の
    /// 循環 echo にあたるため、BUG-51 追補 v3 で last_intent/desired_open を書かない
    /// 経路（旧 `EngineActivationSync`。ADR-213 P2c で `handle_conv_engine_on_sync` へ整理、P2d-1 で
    /// 副作用を PanicReset ガード解除だけに縮小）へ移した
    /// （IntentStore への偽 intent 永続化の防止も兼ねる）。
    SetOpen(ConvSyncReason),
    // ADR-185: かつてここに`DirectInput`（`ObservedEisu`観測 → open軸へ`false`を書き、IME OFFを実送信）が
    // あった。半角英数はIME ONのままなので、open軸の書き込み・actuationは撤去した。`ObservedEisu`は
    // `input_mode`のbelief更新（`ConvTransition::input_mode_update`）だけで扱い、`engine`は`None`になる。
    // （GJIの`DirectInput`＝「IMEが本当にOFF」との命名衝突も解消。）
    /// conv ビットが shadow=OFF 中に NATIVE への切替を示した (`NativeToggleShadowOff`)。
    ///
    /// かつては `SetOpen` として `handle_engine_set_open(true)` を直接呼び、
    /// `UserImeSetIntent{Command}` を偽装して `desired_open` を書き換えていた。
    /// これによりユーザーが明示的に IME OFF にした直後でも、engine が conv の
    /// 一発誤読（GJI 候補ポップアップへのフォーカス flicker 等）を理由に勝手に
    /// ON へ戻る再発バグを起こした（2026-07-08, BUG-19 再発）。
    ///
    /// この variant は engine を actuate せず、呼び出し元が
    /// `PlatformState::report_conv_open_inference()` 経由で `ObserverReported`
    /// として記録するだけにとどめる。`desired_open` は変更されないため、実際に
    /// 補正が必要かどうかの判断は既存の drift correction 経路
    /// (`check_drift_correction` / `ir_apply_drift_correction`、BUG-20 で OFF 方向も
    /// 修正済み) に委ねられる。
    ReportOpenInference(ConvSyncReason),
}

/// conv 観測由来の engine 同期が「陽性の証拠」として PanicReset ガードを解除してよいか。
///
/// `SetOpen`（`effective_open == true` かつ romaji 回復を conv で観測）だけが true。
/// ガードが立っている間は `effective_open()` が常に true を返すため、この観測だけでは
/// 本物の ON か stale かを区別できないが、conv が romaji 可能へ回復したこと自体は
/// panic reset 後の stale poll ではない陽性証拠として扱う（旧 `on_set_open_requested`
/// 内の `force_guards.clear()` が担っていた解除の、PanicReset 限定の置き換え。ADR-213 P2d-1）。
#[must_use]
pub const fn should_release_panic_guard(engine_sync: EngineSync) -> bool {
    matches!(engine_sync, EngineSync::SetOpen(_))
}

/// idle-conv-check の判断結果。input_mode belief の更新と engine 同期を分離して表す。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConvTransition {
    /// belief.input_mode の更新 (`None` = 変更なし / ダウングレード抑制)。
    /// `Some` の場合、呼び出し元が `InputModeObserved` を dispatch する。
    pub input_mode_update: Option<InputModeState>,
    /// engine ON/OFF 同期アクション。
    pub engine: EngineSync,
}

/// 現在確定している `ConvMode`・belief・engine 状態から idle-conv-check の同期判断を導く。
///
/// I/O・時刻取得・`with_app` 呼び出しを一切行わない純粋関数。
///
/// # 引数
/// - `cm`: 現在確定している `ConvMode`。呼び出し元は `ConvModeMgr::get()`
///   （= `ConvModeMgr::observe()` 済みの値）を渡すこと。`ImmGetConversionStatus`
///   の生値を直接 `ConvMode::from_u32` してここに渡してはならない — `ConvModeMgr` は
///   非カタカナ→カタカナ遷移を2回連続観測するまで確定させないデバウンスを持つ（BUG-19）。
///   この関数が生値を直接受け取ると、`ConvModeMgr` 側（warmup のキー選択）だけが保護され、
///   ここ（belief 更新・engine 同期）は一発誤読に無防備なままになってしまう。
/// - `current`: 現在の `input_mode` belief。
/// - `is_cold`: `output_in_flight_ms() == u64::MAX`（ROMAN ビット未確定期間）。
/// - `effective_open`: 現在の engine open 状態 (`effective_open()`)。
/// - `conv_mode_changed`: `ConvModeMgr::observe()` が変化を検出したか。
/// - `is_roman_reliable`: ROMAN ビット (0x10) が信頼できるか。TsfNative の idle 経路では
///   常に `false`。
#[must_use]
pub fn classify_conv_transition(
    cm: ConvMode,
    current: InputModeState,
    is_cold: bool,
    effective_open: bool,
    conv_mode_changed: bool,
    is_roman_reliable: bool,
) -> ConvTransition {
    let input_mode_update = cm.classify_idle(is_cold, current, is_roman_reliable);
    // NATIVE=0 ⟺ 英数モード (is_eisu)。charset 軸（ひらがな/カタカナの区別）は
    // 2026-08-17 ADR-094 で追跡を撤去したため、NATIVE の有無だけで判断する。
    let has_native = !cm.is_eisu();
    let was_romaji_capable = current.is_romaji_capable();

    // belief 変化なし (None) の場合:
    // - NATIVE(ひらがな/カタカナ)+shadow=OFF なら conv 不変・変化を問わず engine ON
    //   同期を試みる（BUG-26: かつて conv 不変の場合はカタカナのみを回復対象とし、
    //   非カタカナ NATIVE を無条件で無視していた。FocusChanged 直後の最初の
    //   idle-conv-check が「既に NATIVE」を steady-state として読む場合
    //   （ConvModeMgr が focus 変更前から同じ値を保持しており conv_mode_changed が
    //   一度も true にならない）、この経路だけが唯一の回復手段なのに永久に
    //   EngineSync::None を返し続け、shadow=OFF が実際の Hiragana conv と乖離した
    //   まま engine が romaji パススルーに固定される（2026-07-17, Windows Terminal /
    //   Windows.UI.Input.InputSite.WindowClass で実機再現、docs/known-bugs.md
    //   BUG-26 参照）。
    // - AssumedRomaji は常に classify_idle=None を返すため、この分岐が None
    //   ケースでの唯一の回復経路になる。
    //
    // belief を更新する (Some) 場合は、更新後の new_mode を見て engine を同期する。
    // 従来コードは複数の if を順に評価していたが、発火するアクションは互いに排他
    // （対象 open が衝突しない）なので単一アクションに集約できる。ObservedEisu
    // (NATIVE=0) は NativeToggle 系と、`!effective_open` を要求する分岐は
    // `effective_open` を要求する romaji 回復分岐と排他になる。
    let engine = input_mode_update.map_or(
        if has_native && !effective_open {
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        } else {
            EngineSync::None
        },
        |new_mode| {
            // ObservedEisu（NATIVE=0）は`is_romaji_capable()`が偽で`has_native`も偽なので、下のどの分岐
            // にも当たらず`EngineSync::None`になる（ADR-185: open軸は書かない）。
            if !was_romaji_capable && new_mode.is_romaji_capable() && effective_open {
                EngineSync::SetOpen(ConvSyncReason::RomajiRecovered)
            } else if conv_mode_changed && has_native && !effective_open {
                EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
            } else {
                EngineSync::None
            }
        },
    );

    ConvTransition {
        input_mode_update,
        engine,
    }
}

// ── ジャーナル・リプレイ回帰基盤（P1）───────────────────────────────────────────

/// 実機ジャーナル由来（または手作り）の `classify_conv_transition` 呼び出し1件を
/// 表す固定フィクスチャ。`tests/journals/conv_classify/*.json` に配列として保存し、
/// `tests/journal_replay.rs` が読み込んで再実行・照合する。
///
/// `journal.rs::JournalEntry::ConvClassifyCall` が実機ダンプで記録する
/// フィールドと同じ形（conv/current/is_cold/effective_open/conv_mode_changed/
/// is_roman_reliable → result）だが、こちらは往復可能な独立フォーマットとして
/// 定義する（`JournalEntry` 全体は `KeyEventSummary` に `&'static str` を含み
/// 単純には `Deserialize` できないため、リプレイ専用に切り出している）。
///
/// `conv` フィールドは実機で観測された生の `ImmGetConversionStatus` 値。
/// `classify_conv_transition` は `ConvMode` を受け取るため、リプレイ側
/// (`tests/journal_replay.rs`) が `ConvMode::from_u32(fixture.conv)` に変換してから
/// 呼び出す。このフィクスチャ基盤の目的は conv ビット解釈ロジック自体の回帰検出であり
/// （モジュール冒頭のコメント参照）、`ConvModeMgr` のデバウンス（BUG-19）とのやり取り
/// までは対象にしない — デバウンス自体の回帰は `state/conv_mode.rs` 側の単体テストが担う。
///
/// フィクスチャの追加手順は `docs/journal-replay-guide.md` を参照。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConvClassifyFixture {
    /// 何が起きたバグ/シナリオの記録か（人間可読な短い説明）。
    pub name: String,
    /// 参考: 実機で発生した既知のバグの説明・関連コミット等（任意）。
    #[serde(default)]
    pub note: String,
    pub conv: u32,
    pub current: InputModeState,
    pub is_cold: bool,
    pub effective_open: bool,
    pub conv_mode_changed: bool,
    pub is_roman_reliable: bool,
    /// 期待される `ConvTransition`。実機ダンプをそのまま転記した直後はバグを
    /// 含む「実際の」出力になっていることがあるため、修正後は必ず「あるべき」
    /// 出力に手で書き換えてからコミットすること。
    pub expected: ConvTransition,
}

#[cfg(test)]
mod tests {
    use super::*;
    use awase::engine::{AssumedReason, InputModeState};

    // ── conv ビット定数（IMM32 変換モード）─────────────────────────────────────
    const NATIVE: u32 = 0x0001;
    const KATAKANA: u32 = 0x0002;
    const FULLSHAPE: u32 = 0x0008;
    const ROMAN: u32 = 0x0010;

    // 代表的な conv 値
    const CONV_HANALPHA: u32 = 0x0000; // 半角英数 (全ビット 0)
    const CONV_EISU_ROMAN: u32 = ROMAN; // 0x0010: MS-IME 半角英数 (ROMAN 付き) fc18cc7
    const CONV_ZENALPHA: u32 = FULLSHAPE; // 0x0008: 全角英数
    const CONV_HIRAGANA: u32 = NATIVE | FULLSHAPE | ROMAN; // 0x0019: ひらがなローマ字
    const CONV_JISKANA: u32 = NATIVE | FULLSHAPE; // 0x0009: JISかな (ROMAN なし)
    const CONV_ZENKATA: u32 = NATIVE | KATAKANA | FULLSHAPE; // 0x000B: 全角カタカナ
    const CONV_HANKATA: u32 = NATIVE | KATAKANA; // 0x0003: 半角カタカナ 1544d3f

    #[test]
    fn should_release_panic_guard_only_for_set_open() {
        assert!(should_release_panic_guard(EngineSync::SetOpen(
            ConvSyncReason::RomajiRecovered
        )));
        assert!(should_release_panic_guard(EngineSync::SetOpen(
            ConvSyncReason::NativeToggleShadowOff
        )));
        assert!(!should_release_panic_guard(EngineSync::None));
        assert!(!should_release_panic_guard(
            EngineSync::ReportOpenInference(ConvSyncReason::RomajiRecovered)
        ));
        assert!(!should_release_panic_guard(
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        ));
    }

    fn assumed() -> InputModeState {
        InputModeState::AssumedRomaji {
            reason: AssumedReason::ImmBridgeBroken,
        }
    }

    /// idle 経路のデフォルト引数で分類する（is_cold=false, is_roman_reliable=false）。
    /// テストの可読性のため raw conv (`u32`) を受け取り、ここで `ConvMode` に変換する
    /// （本番の呼び出し元は `ConvModeMgr::get()` のデバウンス済み値を渡す。BUG-19 参照）。
    fn classify(
        conv: u32,
        current: InputModeState,
        effective_open: bool,
        conv_mode_changed: bool,
    ) -> ConvTransition {
        classify_conv_transition(
            ConvMode::from_u32(conv),
            current,
            false,
            effective_open,
            conv_mode_changed,
            false,
        )
    }

    // ── 英数モード検出（ObservedEisu → input_modeのみ、engine同期なし。ADR-185）──────────────────────────────

    #[test]
    fn hanalpha_detected_as_eisu_without_engine_sync() {
        let t = classify(CONV_HANALPHA, assumed(), true, true);
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedEisu));
        assert_eq!(t.engine, EngineSync::None);
    }

    /// fc18cc7 回帰: ROMAN ビット付き半角英数 (conv=0x0010) も英数モードとして扱う。
    #[test]
    fn eisu_with_roman_bit_0x10_is_still_eisu() {
        let t = classify(CONV_EISU_ROMAN, assumed(), true, true);
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedEisu));
        assert_eq!(t.engine, EngineSync::None);
    }

    #[test]
    fn zenalpha_detected_as_eisu_without_engine_sync() {
        let t = classify(CONV_ZENALPHA, assumed(), false, true);
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedEisu));
        // ObservedEisu は NATIVE=0 なので NativeToggle 系とは排他 → engine同期なし（ADR-185）。
        assert_eq!(t.engine, EngineSync::None);
    }

    #[test]
    fn eisu_when_belief_already_eisu_no_input_mode_update_and_no_engine_sync() {
        // classify_idle は既に ObservedEisu の場合 None を返すが、それは belief 変化なし
        // であって engine 同期の必要性とは別。conv 不変なら engine も触らない。
        let t = classify(CONV_HANALPHA, InputModeState::ObservedEisu, false, false);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(t.engine, EngineSync::None);
    }

    // ── NATIVE (旧カタカナ conv 値、ROMAN 無し) ──────────────────────────────────
    //
    // 2026-08-17、ADR-094 で charset 軸（ひらがな/カタカナの区別）の追跡を撤去した
    // のに伴い、CONV_ZENKATA/CONV_HANKATA（KATAKANA ビット付き conv 値）はもはや
    // 「カタカナだから romaji-capable 扱い」という特別扱いを受けず、CONV_JISKANA と
    // 同じ「NATIVE=1・ROMAN=0」として一様に扱われる（`ConvMode::classify_idle` の
    // is_roman_reliable=false 分岐、`.claude/rules/experiment-logging.md` は対象外
    // ——挙動変更であり revert ではないため）。

    /// 1544d3f 由来の conv 値 (HanKata, conv=0x0003) でも、charset 軸撤去後は
    /// NATIVE+ROMAN=0 の一般ケースとして TsfNative 回復 (AssumedRomaji) を経る。
    #[test]
    fn hankata_conv_recovers_to_assumed_romaji() {
        let t = classify(CONV_HANKATA, InputModeState::ObservedKana, false, true);
        assert_eq!(
            t.input_mode_update,
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            })
        );
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    #[test]
    fn zenkata_conv_shadow_off_engine_on() {
        let t = classify(CONV_ZENKATA, InputModeState::ObservedKana, false, true);
        assert_eq!(
            t.input_mode_update,
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            })
        );
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    #[test]
    fn zenkata_conv_shadow_on_no_engine_change() {
        // 既に romaji_capable なら input_mode 変化なし、effective_open=true なら engine も不変。
        let t = classify(CONV_ZENKATA, assumed(), true, true);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(t.engine, EngineSync::None);
    }

    /// 0f75b5b 回帰: NATIVE + shadow=OFF + conv 不変でも engine を復帰させる唯一の経路。
    #[test]
    fn native_shadow_off_conv_unchanged_still_recovers_engine() {
        let t = classify(CONV_ZENKATA, assumed(), false, false);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    // ── ひらがな（NATIVE, ROMAN 有無）──────────────────────────────────────────

    /// ひらがなローマ字 (ROMAN 付き, 0x19) は belief が非 romaji_capable のとき
    /// ObservedRomaji に訂正され、shadow=ON なら engine 再起動 (RomajiRecovered)。
    #[test]
    fn hiragana_roman_recovers_romaji_and_restarts_engine_when_shadow_on() {
        let t = classify(CONV_HIRAGANA, InputModeState::ObservedKana, true, true);
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedRomaji));
        assert_eq!(
            t.engine,
            EngineSync::SetOpen(ConvSyncReason::RomajiRecovered)
        );
    }

    /// 同上だが shadow=OFF: RomajiRecovered は effective_open を要求するため発火せず、
    /// 代わりに NativeToggle (NATIVE+shadow=OFF) で engine ON 同期する。
    #[test]
    fn hiragana_roman_recovers_romaji_and_syncs_engine_on_when_shadow_off() {
        let t = classify(CONV_HIRAGANA, InputModeState::ObservedKana, false, true);
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedRomaji));
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    /// ea3da7f 回帰: HanAlpha→Hiragana(ROMAN なし, JISかな conv) で belief が非
    /// romaji_capable のとき、TsfNative (is_roman_reliable=false) では ObservedKana への
    /// downgrade をせず AssumedRomaji { ImmBridgeBroken } に回復する。
    /// shadow=ON なら engine 再起動 (RomajiRecovered)。
    #[test]
    fn jiskana_recovers_to_assumed_romaji_and_restarts_engine_when_shadow_on() {
        let t = classify(CONV_JISKANA, InputModeState::ObservedKana, true, true);
        assert_eq!(
            t.input_mode_update,
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            })
        );
        assert_eq!(
            t.engine,
            EngineSync::SetOpen(ConvSyncReason::RomajiRecovered)
        );
    }

    #[test]
    fn hiragana_belief_already_romaji_capable_no_change() {
        // AssumedRomaji は romaji_capable → classify_idle=None。
        // effective_open=true なら engine も不変。
        let t = classify(CONV_HIRAGANA, assumed(), true, true);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(t.engine, EngineSync::None);
    }

    #[test]
    fn hiragana_belief_romaji_capable_shadow_off_syncs_engine() {
        // input_mode 変化なし (None) だが conv 変化 + NATIVE + shadow=OFF → engine ON。
        let t = classify(CONV_HIRAGANA, assumed(), false, true);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    /// BUG-26 回帰: 上と同じ conv=0x19 (ひらがなローマ字, 非カタカナ) だが
    /// conv_mode_changed=false（steady-state — FocusChanged 直後の最初の
    /// idle-conv-check で ConvModeMgr が既にこの値を保持しており「変化」を
    /// 検出しない場合に相当）。かつては非カタカナ NATIVE は conv_mode_changed=true
    /// の場合のみ回復対象とされ、この steady-state ケースは無条件で
    /// EngineSync::None を返し続けていた。shadow=OFF が実際の Hiragana conv と
    /// 乖離したまま、engine が romaji パススルーに永久に固定される
    /// （Windows Terminal / InputSite.WindowClass で実機再現、docs/known-bugs.md
    /// BUG-26）。conv_mode_changed の有無に関わらず回復するのが正しい。
    #[test]
    fn hiragana_belief_romaji_capable_shadow_off_steady_state_still_syncs_engine() {
        let t = classify(CONV_HIRAGANA, InputModeState::ObservedRomaji, false, false);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    /// d41ba86 回帰: JISかな (ROMAN なし) でも NATIVE 切替として engine ON 同期する
    /// (is_roman_reliable=false のためひらがなへの downgrade はしない)。
    #[test]
    fn jiskana_native_toggle_shadow_off_syncs_engine() {
        let t = classify(CONV_JISKANA, assumed(), false, true);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(
            t.engine,
            EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
        );
    }

    // ── ダウングレード抑制 (ed862bb) ───────────────────────────────────────────

    /// ed862bb: TsfNative (is_roman_reliable=false) では AssumedRomaji → ObservedKana の
    /// downgrade を抑制する。classify_idle は None を返すため belief は維持される。
    #[test]
    fn tsf_native_suppresses_romaji_to_kana_downgrade() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_JISKANA),
            assumed(),
            false,
            true,
            false,
            false,
        );
        assert_eq!(t.input_mode_update, None);
    }

    /// 逆に is_roman_reliable=true（通常 IMM32）ではひらがな conv で ObservedKana に訂正する。
    #[test]
    fn roman_reliable_downgrades_to_kana() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_JISKANA),
            assumed(),
            false,
            false,
            true,
            true,
        );
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedKana));
    }

    // ── NativeToggleShadowOff の3条件 (`conv_mode_changed && has_native &&
    //    !effective_open`) を個別に検証する ──────────────────────────────────────
    //
    // `roman_reliable_downgrades_to_kana` と同じ belief 更新経路
    // (CONV_JISKANA + assumed() + is_roman_reliable=true → Some(ObservedKana)) を
    // 使うと、has_native は常に true（ObservedEisu 以外の Some を返す時点で
    // classify_idle の構造上 !cm.is_eisu() が保証される）、かつこの新 belief は
    // is_romaji_capable()=false なので、直前の RomajiRecovered 分岐
    // (line154, `!was_romaji_capable && new_mode.is_romaji_capable() && effective_open`)
    // には一切干渉されない。conv_mode_changed / effective_open だけを動かして
    // NativeToggleShadowOff の2つの `&&` をそれぞれ独立に検出できる。

    /// conv_mode_changed=false なら（他の条件が揃っていても）NativeToggleShadowOff は
    /// 発火しないはず。1つ目の `&&`（conv_mode_changed と has_native の間）が `||` に
    /// 壊れると、has_native=true が常に真であるせいで conv_mode_changed の値に関わらず
    /// 発火してしまう。
    #[test]
    fn native_toggle_requires_conv_mode_changed() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_JISKANA),
            assumed(),
            false,
            false, // effective_open=false (NativeToggleShadowOff の条件は満たす)
            false, // conv_mode_changed=false ← ここが false なら発火しないはず
            true,
        );
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedKana));
        assert_eq!(
            t.engine,
            EngineSync::None,
            "conv_mode_changed=false so NativeToggleShadowOff must not fire, got {:?}",
            t.engine
        );
    }

    /// effective_open=true なら（他の条件が揃っていても）NativeToggleShadowOff は
    /// 発火しないはず（既に engine ON なので shadow=OFF 前提の同期は不要）。2つ目の
    /// `&&`（has_native と `!effective_open` の間）が `||` に壊れると、has_native=true が
    /// 常に真であるせいで effective_open の値に関わらず発火してしまう。
    #[test]
    fn native_toggle_requires_shadow_off() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_JISKANA),
            assumed(),
            false,
            true, // effective_open=true ← ここが true なら発火しないはず
            true, // conv_mode_changed=true (NativeToggleShadowOff の条件は満たす)
            true,
        );
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedKana));
        assert_eq!(
            t.engine,
            EngineSync::None,
            "effective_open=true so NativeToggleShadowOff must not fire, got {:?}",
            t.engine
        );
    }

    // ── cold start ─────────────────────────────────────────────────────────────

    /// cold start 中 (is_cold=true) は ROMAN ビットが信頼できないため、ひらがなローマ字
    /// conv でも belief を変更しない（英数モードのみ確実に判定）。
    #[test]
    fn cold_start_hiragana_roman_no_input_mode_change() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_HIRAGANA),
            InputModeState::Unknown,
            true,
            false,
            false,
            false,
        );
        assert_eq!(t.input_mode_update, None);
    }

    #[test]
    fn cold_start_eisu_still_detected() {
        let t = classify_conv_transition(
            ConvMode::from_u32(CONV_HANALPHA),
            InputModeState::Unknown,
            true,
            false,
            true,
            false,
        );
        assert_eq!(t.input_mode_update, Some(InputModeState::ObservedEisu));
        assert_eq!(t.engine, EngineSync::None);
    }

    // ── engine None（何も同期しない）ケース ─────────────────────────────────────

    #[test]
    fn no_conv_change_no_belief_change_is_noop() {
        let t = classify(CONV_HIRAGANA, assumed(), true, false);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(t.engine, EngineSync::None);
    }

    #[test]
    fn native_toggle_but_already_open_no_engine_change() {
        // conv 変化 + NATIVE だが effective_open=true → NativeToggle は !effective_open を要求 → None。
        let t = classify(CONV_JISKANA, assumed(), true, true);
        assert_eq!(t.input_mode_update, None);
        assert_eq!(t.engine, EngineSync::None);
    }

    // ── 全数に近い網羅: 代表 conv × belief × (open, changed) の組合せ ───────────

    /// 主要 conv 値 × 代表 belief で panic せず一貫した結果を返すことを確認する
    /// スモークテスト（enum 化により全組合せが型上網羅されていることの担保）。
    #[test]
    fn smoke_all_major_conv_belief_combinations() {
        let convs = [
            CONV_HANALPHA,
            CONV_EISU_ROMAN,
            CONV_ZENALPHA,
            CONV_HIRAGANA,
            CONV_JISKANA,
            CONV_ZENKATA,
            CONV_HANKATA,
        ];
        let beliefs = [
            InputModeState::ObservedRomaji,
            InputModeState::ObservedKana,
            InputModeState::ObservedEisu,
            assumed(),
            InputModeState::Unknown,
        ];
        for &conv in &convs {
            for &belief in &beliefs {
                for &open in &[false, true] {
                    for &changed in &[false, true] {
                        let t = classify(conv, belief, open, changed);
                        // 英数モードは常に ObservedEisu（belief が既に Eisu の場合を除く）で、
                        // engine同期は行わない（ADR-185: open軸を書かない）という不変条件。
                        if ConvMode::from_u32(conv).is_eisu() {
                            match t.input_mode_update {
                                Some(m) => {
                                    assert_eq!(m, InputModeState::ObservedEisu);
                                    assert_eq!(t.engine, EngineSync::None);
                                }
                                None => {
                                    // belief が既に ObservedEisu のケースのみ。
                                    assert_eq!(belief, InputModeState::ObservedEisu);
                                }
                            }
                        }
                        // SetOpen は RomajiRecovered 専用で、effective_open (engine 既に ON)
                        // の belief 再同期にのみ使う — shadow=OFF から新規に ON 意図を
                        // 作り出す NativeToggleShadowOff はここには来ない
                        // (ReportOpenInference に分離済み、BUG-19 再発対策)。
                        if let EngineSync::SetOpen(reason) = t.engine {
                            assert_eq!(reason, ConvSyncReason::RomajiRecovered);
                            assert!(open);
                        }
                        // ReportOpenInference (NativeToggleShadowOff) は !effective_open で
                        // のみ発火し、desired_open は変更しない (ObserverReported として
                        // 記録するだけ)。
                        if let EngineSync::ReportOpenInference(reason) = t.engine {
                            assert_eq!(reason, ConvSyncReason::NativeToggleShadowOff);
                            assert!(!open);
                        }
                    }
                }
            }
        }
    }

    // ── 全数網羅 + 独立オラクル ──────────────────────────────────────────────
    //
    // このモジュール冒頭のコメントが挙げる通り、`classify_conv_transition` の
    // 前身（インライン展開された分岐）はビット組合せの見落としを 4 回繰り返した
    // (fc18cc7 / 109b4c9 / 1544d3f / ea3da7f)。関数として集約した現在も
    // `smoke_all_major_conv_belief_combinations`（上）は不変条件チェックに
    // とどまり、「本番実装のロジックそのものが仕様と食い違っている」誤りは
    // 検出できない（本番の分岐を書いた本人と同じ思い込みを共有するテストに
    // なりがちなため）。
    //
    // ここでは本番コード（`classify_conv_transition` 本体）を見ずに
    // モジュール冒頭・関数doc・各フィールドdocの文章から独立に書き起こした
    // オラクル関数 `oracle_transition` を用意し、入力空間を（挙動に効かない
    // `AssumedReason` のバリエーションを除き）全数列挙して突き合わせる。
    // `input_mode_update` の計算は `ConvMode::classify_idle` に委譲する
    // （これは別関数であり、このテストの対象は `classify_conv_transition` が
    // その結果を正しく使って `engine` を導出しているかである）。
    //
    // 本番と同じ結論に達する式でも、あえて本番と異なるコード形（if-else連鎖では
    // なく `match`、`is_eisu()` ヘルパーではなく `eisu` フィールドへの直接参照）で
    // 書くことで、「本番の変数導出そのものが持つバグ」をオラクル側が無自覚に
    // 踏襲する事態を避ける。

    /// `has_native` 相当の判定を `ConvMode.eisu` フィールドへの直接参照で
    /// 独立に再導出する（本番の `!cm.is_eisu()` は使わない）。
    fn oracle_engine(
        input_mode_update: Option<InputModeState>,
        was_romaji_capable: bool,
        cm: ConvMode,
        effective_open: bool,
        conv_mode_changed: bool,
    ) -> EngineSync {
        let has_native = !cm.eisu;

        match input_mode_update {
            None => {
                if has_native && !effective_open {
                    EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
                } else {
                    EngineSync::None
                }
            }
            // ADR-185: 半角英数（ObservedEisu）はopen軸を動かさない。
            Some(InputModeState::ObservedEisu) => EngineSync::None,
            Some(new_mode) => {
                // engine 既に open 中に romaji 不可 → 可へ回復。
                let romaji_recovered_while_open =
                    !was_romaji_capable && new_mode.is_romaji_capable() && effective_open;
                // NATIVE への切替を検出 かつ shadow=OFF。
                let native_toggle_shadow_off = conv_mode_changed && has_native && !effective_open;

                if romaji_recovered_while_open {
                    EngineSync::SetOpen(ConvSyncReason::RomajiRecovered)
                } else if native_toggle_shadow_off {
                    EngineSync::ReportOpenInference(ConvSyncReason::NativeToggleShadowOff)
                } else {
                    EngineSync::None
                }
            }
        }
    }

    fn oracle_transition(
        cm: ConvMode,
        current: InputModeState,
        is_cold: bool,
        effective_open: bool,
        conv_mode_changed: bool,
        is_roman_reliable: bool,
    ) -> ConvTransition {
        let input_mode_update = cm.classify_idle(is_cold, current, is_roman_reliable);
        let engine = oracle_engine(
            input_mode_update,
            current.is_romaji_capable(),
            cm,
            effective_open,
            conv_mode_changed,
        );
        ConvTransition {
            input_mode_update,
            engine,
        }
    }

    /// 挙動に効く全次元を全数列挙し、本番実装と独立オラクルを突き合わせる。
    ///
    /// `AssumedReason` の5バリアントは `is_romaji_capable()`/`ObservedEisu` 一致判定
    /// にしか関与せずどれも同じ挙動になるため（本テストは分類ロジックの対象、
    /// `AssumedReason` の由来追跡は対象外）、代表として `ImmBridgeBroken` のみを使う
    /// — `smoke_all_major_conv_belief_combinations` の `beliefs` 配列と同じ判断。
    /// 4 (ConvMode: eisu2 × romaji2) × 5 (belief代表) × 2 (is_cold) ×
    /// 2 (effective_open) × 2 (conv_mode_changed) × 2 (is_roman_reliable) = 320通り。
    #[test]
    fn exhaustive_classify_conv_transition_matches_independent_oracle() {
        let beliefs = [
            InputModeState::ObservedRomaji,
            InputModeState::ObservedKana,
            InputModeState::ObservedEisu,
            assumed(),
            InputModeState::Unknown,
        ];

        let mut mismatches = Vec::new();
        for &eisu in &[false, true] {
            for &romaji in &[false, true] {
                let cm = ConvMode { eisu, romaji };
                for &current in &beliefs {
                    for &is_cold in &[false, true] {
                        for &effective_open in &[false, true] {
                            for &conv_mode_changed in &[false, true] {
                                for &is_roman_reliable in &[false, true] {
                                    let actual = classify_conv_transition(
                                        cm,
                                        current,
                                        is_cold,
                                        effective_open,
                                        conv_mode_changed,
                                        is_roman_reliable,
                                    );
                                    let expected = oracle_transition(
                                        cm,
                                        current,
                                        is_cold,
                                        effective_open,
                                        conv_mode_changed,
                                        is_roman_reliable,
                                    );
                                    if actual != expected {
                                        mismatches.push(format!(
                                            "cm={cm:?} current={current:?} is_cold={is_cold} \
                                             effective_open={effective_open} \
                                             conv_mode_changed={conv_mode_changed} \
                                             is_roman_reliable={is_roman_reliable}: \
                                             actual={actual:?} expected(oracle)={expected:?}"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} 件不一致:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    // ── ADR-158 TI1: proptestスパイク ──────────────────────────────────────
    //
    // ルートawaseクレート(src/engine/proptest_tests.rs)の既存パターンを踏襲し、
    // `classify_conv_transition`（純粋関数、非gatedモジュール）へ適用する。
    // ADR-161 D2の対象範囲見極め(TI2)の前提として、実際に動くスパイクを1つ用意する。
    mod proptest_spike {
        use super::*;
        use awase::engine::AssumedReason;
        use proptest::prelude::*;

        fn arb_assumed_reason() -> impl Strategy<Value = AssumedReason> {
            prop_oneof![
                Just(AssumedReason::ImmBridgeBroken),
                Just(AssumedReason::FocusTransition),
                Just(AssumedReason::AppKindExcluded),
                Just(AssumedReason::ForceOnGuardActive),
                Just(AssumedReason::UserHalfWidthAlnumToggleOff),
                Just(AssumedReason::KeyEffectPrediction),
                Just(AssumedReason::Startup),
                Just(AssumedReason::RecoveryKey),
            ]
        }

        fn arb_input_mode_state() -> impl Strategy<Value = InputModeState> {
            prop_oneof![
                Just(InputModeState::ObservedRomaji),
                Just(InputModeState::ObservedKana),
                Just(InputModeState::ObservedEisu),
                arb_assumed_reason().prop_map(|reason| InputModeState::AssumedRomaji { reason }),
                Just(InputModeState::Unknown),
            ]
        }

        fn arb_conv_mode() -> impl Strategy<Value = ConvMode> {
            (any::<bool>(), any::<bool>()).prop_map(|(eisu, romaji)| ConvMode { eisu, romaji })
        }

        // 2026-09-09（opus code review S4で訂正）: 当初は3つのpropertyを持っていたが、
        // 独立レビューで2件の問題が見つかり修正した。
        //
        // - 削除した「deterministic_for_same_inputs」（同じ入力からは同じ結果、を検証）は
        //   vacuousだった。`classify_conv_transition`はCopy型の引数のみを取り、内部状態も
        //   グローバル状態も一切持たない。このテストを失敗させうるコード変更は存在しない
        //   （失敗させるには関数シグネチャ自体を変えるしかない）。「純粋関数である」という
        //   事実は型シグネチャから自明であり、実行時テストとして固定する価値が無いと判断し
        //   削除した。
        // - 残した「no_self_transition_to_identical_input_mode」のdocは当初
        //   「`conv_mode_changed=false`かつ`cm`が変わらない場合」と書いていたが誤りだった。
        //   実装（`classify_conv_transition`本体、`cm.classify_idle(is_cold, current,
        //   is_roman_reliable)`の呼び出し）を見ると`conv_mode_changed`はこの判定に一切
        //   関与しない。また関数は前回の`cm`を引数に取らないため「`cm`が変わらない」は
        //   そもそも表現不能な条件だった。実際に固定できているのは
        //   「`classify_idle`は`Some(current)`（自己遷移）を返さない」という
        //   `conv_mode_changed`の値に関わらず成立する、より単純な命題——これはこの直下の
        //   直接呼び出しテストとして書き直した（proptestである必要はない、有限4値
        //   （`ConvMode`は2bool）×belief5種×bool3個の組み合わせを全数確認すれば足りる）。
        proptest! {
            /// `classify_conv_transition` は任意の入力に対してpanicしない
            /// （直下の`exhaustive_classify_conv_transition_matches_independent_oracle`が
            /// 同じ320通りの入力空間を全数実行しておりこのpropertyを完全に包含するが、
            /// 将来入力空間が広がった場合の安価な第一防衛線として残す）。
            #[test]
            fn never_panics_on_arbitrary_inputs(
                cm in arb_conv_mode(),
                current in arb_input_mode_state(),
                is_cold in any::<bool>(),
                effective_open in any::<bool>(),
                conv_mode_changed in any::<bool>(),
                is_roman_reliable in any::<bool>(),
            ) {
                let _ = classify_conv_transition(
                    cm,
                    current,
                    is_cold,
                    effective_open,
                    conv_mode_changed,
                    is_roman_reliable,
                );
            }
        }

        /// `classify_idle`は`Some(current)`（同じ値への自己遷移）を返さない——
        /// 遷移が無いなら`None`のはず、という不変条件。`conv_mode_changed`の値には
        /// 依存しない（`classify_conv_transition`本体がこの判定に`conv_mode_changed`を
        /// 使わないため）ことを明示するため、true/false両方で確認する。
        #[test]
        fn no_self_transition_to_identical_input_mode() {
            for &eisu in &[false, true] {
                for &romaji in &[false, true] {
                    let cm = ConvMode { eisu, romaji };
                    for &current in &[
                        InputModeState::ObservedRomaji,
                        InputModeState::ObservedKana,
                        InputModeState::ObservedEisu,
                        InputModeState::Unknown,
                    ] {
                        for &is_cold in &[false, true] {
                            for &effective_open in &[false, true] {
                                for &conv_mode_changed in &[false, true] {
                                    for &is_roman_reliable in &[false, true] {
                                        let result = classify_conv_transition(
                                            cm,
                                            current,
                                            is_cold,
                                            effective_open,
                                            conv_mode_changed,
                                            is_roman_reliable,
                                        );
                                        if let Some(update) = result.input_mode_update {
                                            assert_ne!(
                                                update, current,
                                                "自己遷移が発生: cm={cm:?} current={current:?} \
                                                 is_cold={is_cold} \
                                                 effective_open={effective_open} \
                                                 conv_mode_changed={conv_mode_changed} \
                                                 is_roman_reliable={is_roman_reliable}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
