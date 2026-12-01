//! ADR-295: 入力中・変換中に届いた IMM 系の「閉」の読みを belief(旧・候補 Z の両方)に入れない判断の核(純粋)。入力中とみなす
//! 間は回数の上限なく保留する(所有者の判断 U1。当初の文言「1 回で倒さない」から意図して「入力中は倒さない」を選んだ)。
//!
//! 実機の事故(BUG-219: Mozc × Chrome の `[direct-follow]` が入力中に「閉、conv=0x19」と読み約 1 秒 Engine OFF、
//! BUG-223(a): GJI で IMM の閉の読み〈`DeriveMedium{ObserverPoll}` 1 区間・`DeriveHigh(ImmCrossProbe)` 4 区間〉が勝って Engine OFF)と、
//! 過去の報告 98 件の journal の監査(2026-12-01、偽の「閉」はすべて GJI の入力中・変換中。読める窓でも ImmCrossProbe〈High〉と
//! ObserverPoll が入力中に「閉」を 20 秒で 48 回読んだ)から、所有者が決めた(ADR-295)。CI の測定では偽の閉は 0 件で、原因は未解明。
//!
//! - 「入力中かもしれない」の証拠([`CompositionEvidence`]・[`CompositionEvidence::may_be_composing`])は ADR-294(回復キー、PR #965)が
//!   IME への書き込みを止める判定と同じ(観測の composing・旧と Z の追跡の段階・GJI の候補窓・直近の GJI の書き込みのどれか 1 つ)。
//!   閉の読みの保留([`CompositionEvidence::holds_closed_read`])だけは、追跡の段階 `Indeterminate`(決定1′)と観測の
//!   composing(決定1″)を証拠に数えない。Z の段階は、殻が「今のフォーカスへ移ってから打鍵で書かれたもの」だけを渡す
//!   (`ScopeBelief::focused_stage_since_focus`、決定1‴)。
//!   ADR-294 の `recovery_key.rs` は、この型と `stage_may_be_composing`・`gji_wrote_recently` を再公開して使う(PR #967 で統合)。
//!   書き込みの止めでも、Z の段階と GJI の候補窓の可視は同じ「今のフォーカスへ移った後」の規則で殻が埋める。
//!   **統合するときは 2 つの述語を両方残すこと**: 書き込みの止め(`may_be_composing`、`Indeterminate` を数える)と閉の保留
//!   (`holds_closed_read`、数えない)は倒す向きが逆。
//! - 保留する読み([`holds_closed_read`]): GJI 系(Google 版・Mozc 系)の IME のときの、IMM 系の源([`is_held_imm_source`])の
//!   「閉」だけ。信頼度は問わない(High の `ImmCrossProbe` も含む。ADR-295 決定2)。MS-IME 本体・その他・同定前(不明)の IME、
//!   「開」の読み・共有メモリ(`MozcShm`)・TSF・字形は保留しない(決定2′、所有者の判断 U4)。
//! - 保留した読みは捨てる(後で採らない)。入力の終了後の次の読みで決める(ADR-295 決定3。新しいタイミング定数は足さない)。
//! - 明示操作(開閉キー等)の閉はここを通らない(観測ではないので、今までどおりすぐ効く)。

use crate::state::ime_event::ObservationSource;
use crate::state::key_effect_predictor::Stage;

/// 入力中の段階が「入力中かもしれない」か(`Typing`・変換系・`Indeterminate`)。
#[must_use]
pub const fn stage_may_be_composing(stage: Stage) -> bool {
    !matches!(stage, Stage::None)
}

/// 直近の GJI の書き込みが `window_ms` 以内か(`last_write_ms == 0` は未観測)。
#[must_use]
pub const fn gji_wrote_recently(last_write_ms: u64, now_ms: u64, window_ms: u64) -> bool {
    last_write_ms > 0 && now_ms.saturating_sub(last_write_ms) < window_ms
}

/// 「入力中かもしれない」証拠(ADR-294 決定2・ADR-295 決定1)。1 つでも真なら入力中とみなす。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompositionEvidence {
    /// 観測の composing(`EVENT_OBJECT_IME_SHOW`/`HIDE` の composition window の可視)。
    pub observed_composing: bool,
    /// 旧の belief の追跡の段階。
    pub tracked_stage: Stage,
    /// 候補 Z のスコープの追跡の段階。
    pub z_tracked_stage: Stage,
    /// GJI の候補窓が可視か。GJI 以外の IME では偽を渡す。
    pub gji_candidate_visible: bool,
    /// 直近の GJI の書き込み([`gji_wrote_recently`])。GJI 以外の IME では偽を渡す。
    pub gji_recent_write: bool,
}

impl CompositionEvidence {
    /// 入力中かもしれないか。
    #[must_use]
    pub const fn may_be_composing(&self) -> bool {
        self.observed_composing
            || stage_may_be_composing(self.tracked_stage)
            || stage_may_be_composing(self.z_tracked_stage)
            || self.gji_candidate_visible
            || self.gji_recent_write
    }
}

/// 入力中に「閉」を保留する IMM 系の読みの源か(ADR-295 決定2)。
///
/// IMM の開閉・conv のビット・GJI の I/O からの推測(`scope_belief::is_imm_family` の源)のうち、IME を実際に読んだ(または
/// 読みから推した)もの。`HwndCache`(キャッシュの復元)・`HeuristicDefault`(既定の推測)は読みではないので含めない。
/// `MozcShm`(共有メモリ)・`Tsf`・`TaskbarGlyph` は IMM 系ではないので含めない。
#[must_use]
pub const fn is_held_imm_source(source: ObservationSource) -> bool {
    matches!(
        source,
        ObservationSource::FocusProbe
            | ObservationSource::ObserverPoll
            | ObservationSource::Gji
            | ObservationSource::ImmGetOpenStatus
            | ObservationSource::ConvBitsInference
            | ObservationSource::GjiIoInference
            | ObservationSource::ConvOpenInference
            | ObservationSource::ImmCrossProbe
    )
}

/// 閉の読みを保留する側の「入力中」の段階(ADR-295 決定1′)。[`stage_may_be_composing`] から `Indeterminate` を除く。
///
/// `Indeterminate`(入力中の BS の後、未確定文字が残ったか空になったか分からない。BUG-211)は、次の変換・無変換・英数などを
/// 予測せず**観測に委ねる**段階で、ここで閉の読みを止めると段階を解く手段が無くなる(擬似 IME の閉ループの性質テスト
/// `random_key_walks_keep_predictions_consistent_with_truth` で 360 本中 8 本が、BS の後の 漢字 キーで実際に閉じた IME を
/// 開のまま追い続けた)。ADR-294 の書き込みの止めは「分からなければ書かない」側に倒すので `Indeterminate` を含めるが、
/// ここは「分からなければ観測を採る」側に倒す。
#[must_use]
pub const fn stage_holds_closed_read(stage: Stage) -> bool {
    !matches!(stage, Stage::None | Stage::Indeterminate)
}

impl CompositionEvidence {
    /// 閉の読みを保留するほど入力中らしいか(ADR-295 決定1′・1″)。[`Self::may_be_composing`] と同じ証拠から 2 つを除く:
    /// 追跡の段階 `Indeterminate`([`stage_holds_closed_read`])と、観測の composing(`observed_composing`)。
    ///
    /// 観測の composing は TSF の観測の全体で 1 つのフラグ(`ime_composition_active`)で、フォーカスの変化で戻らない。`HIDE` を
    /// 取りこぼすと真のまま残り、保留が無期限に続く。実機の awase.log 97 件では `composing=true` が 0 件(`IME_SHOW` も 0 件)で、
    /// 保留の証拠としての益が確認できないので数えない(Opus レビュー要修正2)。
    ///
    /// **ADR-294 との統合時の注意:** 書き込みの止め([`Self::may_be_composing`]、分からなければ書かない)と閉の保留(これ、
    /// 分からなければ観測を採る)は倒す向きが逆なので、述語を 1 つにまとめず両方残すこと。
    #[must_use]
    pub const fn holds_closed_read(&self) -> bool {
        stage_holds_closed_read(self.tracked_stage)
            || stage_holds_closed_read(self.z_tracked_stage)
            || self.gji_candidate_visible
            || self.gji_recent_write
    }
}

/// 閉の読みの保留の判断に OS 側から渡す事実(ADR-295)。追跡の段階(旧・Z)はハブが `evidence` に埋める。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OsCompositionFacts {
    /// 使用中の IME が GJI 系(Google 日本語入力・Mozc 系。`ImeKindId::Gji`)と同定されているか。
    /// 同定前・不明・MS-IME 本体・その他の IME は偽(保留しない、決定2′)。
    pub gji_family: bool,
    /// 入力中かもしれない証拠のうち OS 側のもの(観測の composing・GJI の候補窓・直近の GJI の書き込み)。
    pub evidence: CompositionEvidence,
    /// GJI の候補窓の SHOW の通番(`gji_candidate_show` の現在値)。ハブが窓切替のときに控え、その後に SHOW が来たときだけ
    /// 候補窓の可視を閉の保留の証拠に数える([`candidate_shown_since_focus`]、決定1⁗)。
    pub gji_candidate_show_seq: u32,
}

/// 今のフォーカスへ移ってから GJI の候補窓の SHOW が来たか(ADR-295 決定1⁗、再レビュー推奨3)。
///
/// 候補窓の可視(`gji_candidate_visible`)は TSF の観測の全体で 1 つのフラグで、HIDE でしか戻らない(実機のログに可視が
/// 715〜1479 秒続いた例が 3 件)。窓切替のときの SHOW の通番(`at_focus`、まだ窓切替を見ていなければ `None` = 0 とみなす)と
/// 今の通番が違うときだけ、可視を「この窓で入力中」の証拠にする。定数は要らない。
#[must_use]
pub const fn candidate_shown_since_focus(seq_now: u32, at_focus: Option<u32>) -> bool {
    let base = match at_focus {
        Some(b) => b,
        None => 0,
    };
    seq_now != base
}

/// この開閉の読みを、入力中なので belief に入れず保留するか(ADR-295 決定1・2・2′)。信頼度は問わない。
///
/// `gji_family`: 使用中の IME が GJI 系と同定されているか。偽(MS-IME 本体・その他・不明)なら保留しない(今までどおり)。
/// 保留した読みは捨てる(呼び出し側は観測として記録しない)。入力の終了後の次の読みで決める(決定3)。
#[must_use]
pub const fn holds_closed_read(
    source: ObservationSource,
    open: bool,
    gji_family: bool,
    evidence: &CompositionEvidence,
) -> bool {
    gji_family && !open && is_held_imm_source(source) && evidence.holds_closed_read()
}

/// 追跡の段階の短い名前(journal 用)。
#[must_use]
pub const fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::None => "none",
        Stage::Typing => "typing",
        Stage::ConvSpace => "conv-space",
        Stage::ConvHenkan => "conv-henkan",
        Stage::ConvMuhenkan => "conv-muhenkan",
        Stage::Indeterminate => "indeterminate",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::scope_belief::is_imm_family;

    const ALL_STAGES: [Stage; 6] = [
        Stage::None,
        Stage::Typing,
        Stage::ConvSpace,
        Stage::ConvHenkan,
        Stage::ConvMuhenkan,
        Stage::Indeterminate,
    ];

    const ALL_SOURCES: [ObservationSource; 13] = [
        ObservationSource::FocusProbe,
        ObservationSource::ObserverPoll,
        ObservationSource::Gji,
        ObservationSource::ImmGetOpenStatus,
        ObservationSource::ConvBitsInference,
        ObservationSource::GjiIoInference,
        ObservationSource::ConvOpenInference,
        ObservationSource::ImmCrossProbe,
        ObservationSource::HwndCache,
        ObservationSource::HeuristicDefault,
        ObservationSource::Tsf,
        ObservationSource::MozcShm,
        ObservationSource::TaskbarGlyph,
    ];

    fn typing() -> CompositionEvidence {
        CompositionEvidence {
            tracked_stage: Stage::Typing,
            ..CompositionEvidence::default()
        }
    }

    /// 証拠が 1 つでもあれば入力中。全部無いときだけ入力中でない(ADR-294 と同じ式)。
    #[test]
    fn any_single_evidence_means_composing() {
        assert!(!CompositionEvidence::default().may_be_composing());
        for stage in ALL_STAGES {
            let want = stage != Stage::None;
            let old = CompositionEvidence {
                tracked_stage: stage,
                ..CompositionEvidence::default()
            };
            let z = CompositionEvidence {
                z_tracked_stage: stage,
                ..CompositionEvidence::default()
            };
            assert_eq!(old.may_be_composing(), want, "旧の段階 {stage:?}");
            assert_eq!(z.may_be_composing(), want, "Z の段階 {stage:?}");
        }
        for e in [
            CompositionEvidence {
                observed_composing: true,
                ..CompositionEvidence::default()
            },
            CompositionEvidence {
                gji_candidate_visible: true,
                ..CompositionEvidence::default()
            },
            CompositionEvidence {
                gji_recent_write: true,
                ..CompositionEvidence::default()
            },
        ] {
            assert!(e.may_be_composing(), "{e:?}");
        }
    }

    /// 閉の読みの保留は、追跡の段階 `Indeterminate` だけを証拠に数えない(決定1′)。他の段階・OS 側の証拠は ADR-294 と同じ。
    #[test]
    fn indeterminate_stage_alone_does_not_hold_closed_read() {
        for stage in ALL_STAGES {
            let want = !matches!(stage, Stage::None | Stage::Indeterminate);
            for e in [
                CompositionEvidence {
                    tracked_stage: stage,
                    ..CompositionEvidence::default()
                },
                CompositionEvidence {
                    z_tracked_stage: stage,
                    ..CompositionEvidence::default()
                },
            ] {
                assert_eq!(e.holds_closed_read(), want, "{e:?}");
                assert!(
                    !holds_closed_read(ObservationSource::ObserverPoll, false, true, &e) || want,
                    "{e:?}"
                );
            }
        }
        let with_os = CompositionEvidence {
            tracked_stage: Stage::Indeterminate,
            gji_candidate_visible: true,
            ..CompositionEvidence::default()
        };
        assert!(with_os.holds_closed_read(), "OS 側の証拠があれば保留する");
        // 観測の composing は閉の保留には数えない(決定1″)。書き込みの止めには数える。
        let composing_only = CompositionEvidence {
            observed_composing: true,
            ..CompositionEvidence::default()
        };
        assert!(!composing_only.holds_closed_read());
        assert!(composing_only.may_be_composing());
    }

    /// 決定1⁗: 窓切替の後に SHOW が来たときだけ候補窓を数える。
    #[test]
    fn candidate_counts_only_when_shown_after_focus() {
        assert!(!candidate_shown_since_focus(0, None));
        assert!(candidate_shown_since_focus(1, None));
        assert!(!candidate_shown_since_focus(7, Some(7)));
        assert!(candidate_shown_since_focus(8, Some(7)));
    }

    #[test]
    fn gji_recent_write_window_is_half_open_and_zero_is_unobserved() {
        assert!(!gji_wrote_recently(0, 100, 500));
        assert!(gji_wrote_recently(1000, 1000, 500));
        assert!(gji_wrote_recently(1000, 1499, 500));
        assert!(!gji_wrote_recently(1000, 1500, 500));
        // 時計の逆行(読みが書き込みより前)は「直近」とみなす。
        assert!(gji_wrote_recently(1000, 900, 500));
    }

    /// 保留する源は IMM 系(`is_imm_family`)から読みでない 2 つ(キャッシュの復元・既定の推測)を除いたもの。
    /// 共有メモリ・TSF・字形は保留しない。
    #[test]
    fn held_sources_are_imm_family_reads_only() {
        for s in ALL_SOURCES {
            let want = is_imm_family(s)
                && !matches!(
                    s,
                    ObservationSource::HwndCache | ObservationSource::HeuristicDefault
                );
            assert_eq!(is_held_imm_source(s), want, "{s:?}");
        }
        assert!(!is_held_imm_source(ObservationSource::MozcShm));
        assert!(is_held_imm_source(ObservationSource::ImmCrossProbe));
    }

    /// 表: GJI 系 × 閉 × IMM 系 × 入力中 だけを保留する。MS-IME 本体・不明の IME、開・IMM 系でない源・入力中でないときは今までどおり。
    #[test]
    fn only_closed_imm_read_while_composing_is_held() {
        for s in ALL_SOURCES {
            for open in [false, true] {
                for e in [CompositionEvidence::default(), typing()] {
                    for gji in [false, true] {
                        let want = gji && !open && is_held_imm_source(s) && e.holds_closed_read();
                        assert_eq!(
                            holds_closed_read(s, open, gji, &e),
                            want,
                            "{s:?} {open} {gji} {e:?}"
                        );
                    }
                }
            }
        }
    }

    /// BUG-219 型: 入力中に「変換」を押した後(段階 ConvHenkan)の direct-follow の閉(`ObserverPoll`、conv=0x19)。
    /// BUG-223(a) 型: GJI の入力中の `ObserverPoll`(Medium)・`ImmCrossProbe`(High)の閉。どちらも保留する。
    #[test]
    fn bug_219_and_bug_223a_shapes_are_held() {
        let converting = CompositionEvidence {
            tracked_stage: Stage::ConvHenkan,
            z_tracked_stage: Stage::ConvHenkan,
            ..CompositionEvidence::default()
        };
        assert!(holds_closed_read(
            ObservationSource::ObserverPoll,
            false,
            true,
            &converting
        ));
        let gji_typing = CompositionEvidence {
            gji_recent_write: true,
            gji_candidate_visible: false,
            ..CompositionEvidence::default()
        };
        assert!(holds_closed_read(
            ObservationSource::ObserverPoll,
            false,
            true,
            &gji_typing
        ));
        assert!(holds_closed_read(
            ObservationSource::ImmCrossProbe,
            false,
            true,
            &gji_typing
        ));
        // MS-IME 本体・不明の IME では保留しない(決定2′)。
        assert!(!holds_closed_read(
            ObservationSource::ImmCrossProbe,
            false,
            false,
            &converting
        ));
        // 共有メモリの閉は保留しない(IMM 系でない)。
        assert!(!holds_closed_read(
            ObservationSource::MozcShm,
            false,
            true,
            &converting
        ));
    }
}
