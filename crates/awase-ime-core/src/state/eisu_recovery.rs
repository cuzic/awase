//! stale `ObservedEisu` belief からの回復判定を集約する純粋関数群。
//!
//! ## 背景: ObservedEisu 循環デッドロック（2026-07-06 MS Edge で実発生）
//!
//! engine の activation 条件は `ime_on && input_mode.is_romaji_capable()` であり、
//! `ObservedEisu` は `NotRomajiInput` として activation を塞ぐ。一方
//! `transition_activation` は `NotRomajiInput` の場合 `SetOpen(true)` を抑制するため、
//! Decision 経由の救済 (`PostSetOpenEisuReset`) は原理的に発火できない。さらに
//! Imm32Unavailable（Chrome/Edge 等ブラックリスト）アプリでは IMM query がスキップされ
//! idle-conv-check も TsfNative 限定のため、**stale な ObservedEisu を訂正する観測経路が
//! 存在せず、engine が永久に inactive のまま**になる。
//!
//! この状態から抜けるには「IME を ON にする経路」ごとに ObservedEisu 救済を対で
//! 配線する必要がある。判定ロジックをこのモジュールの純粋関数に集約し、経路ごとの
//! 実装ドリフトを防ぐ。
//!
//! ## user IME-ON 経路 × ObservedEisu 救済の対応表
//!
//! | IME-ON 経路 | 救済 (strategy / source) | 判定関数 |
//! |---|---|---|
//! | Decision 経由 `SetOpen(true)`（`kp_stage_post_decision`） | `InputModeApplyStrategy::PostSetOpenEisuReset` | [`eisu_reset_on_ime_on`] |
//! | 無変換/変換の開閉の役割（bare `keys.ime_*`＝ADR-192決定3b、IME 設定由来のトグル＝ADR-199決定16／ADR-206。エンジン活性側は KeyUp で、非活性側は Down のエンジン特殊キー照合で`SetOpen(true)`） | `InputModeApplyStrategy::PostSetOpenEisuReset` | [`eisu_reset_on_ime_on`] |
//! | owned キーの shadow-toggle（belief 書き込みなし、TurnOn while open） | `InputModeApplyStrategy::UserTurnOnEisuReset` | [`eisu_reset_on_turn_on_while_open`] |
//! | owned キーの Phase 3 delegate（`SetOpen(true)`、OFF→ON） | `InputModeApplyStrategy::PostSetOpenEisuReset` | [`eisu_reset_on_ime_on`] |
//! | 非owned キーの物理 IME キー / SyncKey shadow toggle | `InputModeApplyStrategy::UserImeOnEisuReset` / `InputModeApplyStrategy::UserTurnOnEisuReset` | [`eisu_reset_on_ime_on`] / [`eisu_reset_on_turn_on_while_open`] |
//! | 回復キー（エンジン ON キー・`keys.ime_on` の修飾付きコンボ・トレイの「状態をリセット」・物理のひらがなキー、ADR-294。`ImeStateHub::apply_recovery_belief` の `write_set_open_request`） | `InputModeApplyStrategy::RecoveryKey`（同関数で常に。GJI の英数の保持〈`gji_retains_tracked_eisu`〉も上書きする: 回復キーは入力中でなければ IME へひらがなを書く） | `recovery_key::RECOVERED_MODE` |
//! | refresh force-ON（撤去済みの `apply_force_on_for_imm_broken`） | `InputModeApplyStrategy::ImmBrokenCorrection`（ObservedEisu は eisu guard で意図的に対象外 — 受動的経路がユーザーの英数選択を踏み潰さないため） | `correction_for_imm_broken` |
//! | Blacklist typing 中の GJI I/O 観測（`ir_stage_observe`） | `ObservationSource::GjiIoInference`（こちらは真正の外部観測なので `InputModeObserved`） | [`gji_io_eisu_correction`] |
//!
//! この表と実装の対称性は `tests/architecture_guard.rs` の
//! `user_ime_on_paths_are_paired_with_eisu_reset` が監視する。
//! **新しい user IME-ON 経路を追加する場合は、[`eisu_reset_on_ime_on`] による救済を
//! 対で配線し、上記の表と guard テストの期待値を更新すること。**
//!
//! **ADR-141（無変換/変換の shadow-toggle 経路合流、C2対策）**: 無変換/変換
//! （`VK_CONVERT`/`VK_NONCONVERT`）は Hiragana/Katakana と同じ
//! `kp_stage_shadow_ime_toggle` を経由するようになり、上記「owned キーの
//! shadow-toggle」「owned キーの Phase 3 delegate」「非owned キーの物理
//! IME キー」の3行にそのまま該当するようになった（既存の typed writer
//! 呼び出し箇所自体は増えておらず、`eisu_reset_on_ime_on`/
//! `eisu_reset_on_turn_on_while_open` の呼び出し件数も不変）。新しい行を
//! 追加する必要はなく、対象VKが増えたことをここに明記するのみ。
//!
//! ## hwnd キャッシュ復元は対応表の対象外（別ガード）
//!
//! `apply_hwnd_cache_restore`（`state/platform_state.rs`）が復元する
//! `HwndImeSnapshot::input_mode` は「ユーザーが今 IME を ON にした」観測ではなく、
//! 最大 `HWND_CACHE_MAX_AGE_MS`（1 時間）前のスナップショットに過ぎない。他の
//! `InputModeApplied` 経路と異なり confidence を持たず reduce() が無条件に上書きする
//! ため、キャッシュされた `ObservedEisu` をそのまま復元すると、実際にはとうに解消
//! している可能性が高い stale な eisu 固着を engine activation ごと再現してしまう
//! （2026-07-09 MS Edge で実発生: Uwp⇔TsfNative フォーカス往復のたびに 131 秒前の
//! `ObservedEisu` キャッシュが復元され、eisu guard に阻まれて engine が inactive の
//! まま固着し続けた）。[`cache_restore_eisu_guard`] がこの経路専用の防御。
//!
//! ## eisu guard との関係
//!
//! `correction_for_imm_broken` の eisu guard は「ユーザーが意図的に英数モードを選んだ
//! 状態を、awase の**受動的な** force-ON（周期 refresh・フォーカス変更）が踏み潰さない」
//! ための保護。ここの救済は「ユーザーが**たった今**明示的に IME を ON にした」瞬間のみ
//! 発火するため、保護対象と衝突しない（IME-ON 直後の GJI/MS-IME はひらがなモードで
//! 再開するため、過去の英数観測は必ず stale）。
//!
//! ## `InputModeApplyStrategy::UserHalfWidthAlnumToggle` は対応表の対象外
//!
//! 左Shift単独タップによる「IME-ON 半角英数」持続トグル（`kp_stage_shift_conv_guard`）は
//! `ObservedEisu` へ意図的に belief を誘導する経路だが、`SetOpen` を一切発行しない
//! （IME の open/close 状態を変えない、Engine を `NotRomajiInput` で素通りさせるだけ）。
//! 上記の対応表は「IME を OFF→ON にする経路」に対する stale `ObservedEisu` 救済の
//! 対称性を扱うものであり、本トグルは open/close 遷移を伴わないため対象外。
//! トグルOFF自体（`ObservedEisu → AssumedRomaji`）は救済ではなく awase 自身の
//! 能動的な意図的遷移であり、`tests/architecture_guard.rs` の
//! `user_ime_on_paths_are_paired_with_eisu_reset` の監視対象にも含めない。

use awase::engine::{AssumedReason, InputModeState};

/// ユーザー起点で IME が ON になった直後の stale `ObservedEisu` 救済判定。
///
/// `ime_turned_on` が真（呼び出し元の経路で IME が実際に ON へ遷移した）かつ
/// belief が `ObservedEisu` の場合のみ、`AssumedRomaji` への訂正値を返す。
/// ただし `mode_retained`（[`gji_retains_tracked_eisu`]）が真のときは返さない
/// （GJI は閉→開でモードを保持するため、追跡した英数は stale ではなく実状態）。
/// 訂正は `InputModeApplied`（awase 自身の能動的訂正）として dispatch すること。
/// 実際の入力モードは後続の観測（idle-conv-check / GJI 観測等）が再確認・再訂正する。
///
/// # 引数
/// - `ime_turned_on`: 経路固有の「IME が ON に遷移した」条件。
///   - Decision 経由: `applied && new_ime_on`
///   - shadow toggle: `!was_open && now_open`
/// - `mode`: 現在の `input_mode` belief。
/// - `mode_retained`: 閉→開で実 IME が変換モードを保持していると分かっているか。
///   Decision 経由の経路（`kp_stage_post_decision`）も GJI の英数保持を渡す（`gji_retains_tracked_eisu`、ADR-206 決定5。
///   無変換/変換の単独タップも Decision 経由で開くため）。
#[must_use]
pub fn eisu_reset_on_ime_on(
    ime_turned_on: bool,
    mode: InputModeState,
    mode_retained: bool,
) -> Option<InputModeState> {
    (ime_turned_on && !mode_retained && mode == InputModeState::ObservedEisu).then_some(
        InputModeState::AssumedRomaji {
            reason: AssumedReason::AppKindExcluded,
        },
    )
}

/// GJI が閉→開で変換モードを保持しており、awase もその英数を追跡できているか
/// （BUG-159 / `docs/adr/191-gji-state-scope-spec.md` §3）。
///
/// [`eisu_reset_on_ime_on`] は「IME ON でひらがなに戻る」と仮定して `ObservedEisu` を
/// `AssumedRomaji` へ直す（Edge のデッドロック対策）。しかし GJI は同じスレッド内で閉じても
/// 変換モードを保持し、開き直すと直前の 0x10（半角英数）のままである（Mozc の
/// `Composer::ResetInputMode` は comeback モードへ戻す、CI 実測でも保持）。ひらがなに直すと
/// awase の Engine だけ ON になり、実 IME は英数のままで NICOLA のかなが出ない。
///
/// - GJI（`ImeKindId::Gji`）で、追跡中の変換モード（`KeyTrack::conv`）が**英数（C10）と既知**のとき
///   だけ保持とみなす。追跡が不明（新しいスレッド・観測で追跡を捨てた直後・未検出）のときは
///   従来どおり既定のひらがなを種にする（Edge のデッドロック対策はここで効き続ける）。
/// - Microsoft IME 本体は閉→開で 0x19（ひらがな）へ戻るので、従来のリセットが正しい。
/// - 追跡が英数以外（C19/C1B）なら `ObservedEisu` と矛盾しているので、リセットしてよい。
///
/// 新しい状態は持たない（`KeyTrack::conv` は予測が既に維持している）。トグルキー
/// （0x19/0xF3/0xF4）は `shadow_action` を持つため予測表が使われず、`KeyTrack::conv` は
/// 閉じる前の値のまま残る（例外: GJI の学習表が半角/全角を開閉トグルでないと示して
/// `shadow_action` を外した構成では予測表が使われる。ADR-195追記）。
#[must_use]
pub const fn gji_retains_tracked_eisu(
    ime: crate::state::ime_kind::ImeKindId,
    tracked_conv: Option<crate::state::key_effect_predictor::Conv>,
) -> bool {
    matches!(ime, crate::state::ime_kind::ImeKindId::Gji)
        && matches!(
            tracked_conv,
            Some(crate::state::key_effect_predictor::Conv::C10)
        )
}

/// フォーカス後の GJI I/O 観測による stale `ObservedEisu` 救済判定。
///
/// Blacklist アプリで GJI がフォーカス後に実際に変換 I/O をしている
/// （= 英数モードではあり得ない）ことが確認できた場合のみ、
/// `AssumedRomaji { ImmBridgeBroken }` への訂正値を返す。
/// これは awase 自身の先読みではなく真正の外部観測なので、呼び出し元は
/// `InputModeObserved { source: GjiIoInference, confidence: Medium }` で dispatch すること。
/// 方向は `ObservedEisu → AssumedRomaji` の一方通行のみ（他モードには触れない）。
///
/// # 引数
/// - `gji_io_after_focus`: フォーカス変更より後の GJI I/O が確認できたか
///   （`observe_gji_after_focus` の observer_poll=true と同じ条件）。
/// - `mode`: 現在の `input_mode` belief。
#[must_use]
pub fn gji_io_eisu_correction(
    gji_io_after_focus: bool,
    mode: InputModeState,
) -> Option<InputModeState> {
    (gji_io_after_focus && mode == InputModeState::ObservedEisu).then_some(
        InputModeState::AssumedRomaji {
            reason: AssumedReason::ImmBridgeBroken,
        },
    )
}

/// TurnOn 系キー（ひらがな/かな 等）受信時の stale `ObservedEisu` 救済判定。
///
/// [`eisu_reset_on_ime_on`] は OFF→ON 遷移でのみ発火するため、IME が既に open な
/// 状態でユーザーが「ひらがなに戻す」キー（`ShadowImeAction::TurnOn` に分類される
/// VK_DBE_HIRAGANA / VK_KANA 等）を押しても遷移が起きず救済されない。この関数は
/// その OFF→ON 遷移を伴わないケースを別に救済する。
///
/// `ShadowImeAction::Toggle`（VK_KANJI）は ON/OFF どちらへ向かうか一意に決まらない
/// ため対象外。TurnOn 系のみが「ひらがなへ戻す」という意図を一意に持つ。
///
/// # 引数
/// - `action_is_turn_on`: 呼び出し元の経路で `ShadowImeAction::TurnOn` が確定したか。
/// - `mode`: 現在の `input_mode` belief。
#[must_use]
pub fn eisu_reset_on_turn_on_while_open(
    action_is_turn_on: bool,
    mode: InputModeState,
) -> Option<InputModeState> {
    (action_is_turn_on && mode == InputModeState::ObservedEisu).then_some(
        InputModeState::AssumedRomaji {
            reason: AssumedReason::AppKindExcluded,
        },
    )
}

/// hwnd キャッシュ復元時の stale `ObservedEisu` 救済判定。
///
/// キャッシュされた `input_mode` が `ObservedEisu` の場合のみ `AssumedRomaji` に
/// 訂正する。キャッシュは生の観測ではなく最大 1 時間前のスナップショットのため、
/// 他の `InputModeApplied` 経路と同じ強さで engine activation を塞がせない。
/// `ObservedEisu` 以外はそのままキャッシュ値を信頼する（キャッシュの本来の目的を
/// 損なわないため、訂正は eisu 固着の解除のみに限定する）。
#[must_use]
pub fn cache_restore_eisu_guard(cached_mode: InputModeState) -> InputModeState {
    if cached_mode == InputModeState::ObservedEisu {
        InputModeState::AssumedRomaji {
            reason: AssumedReason::AppKindExcluded,
        }
    } else {
        cached_mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EISU: InputModeState = InputModeState::ObservedEisu;

    #[test]
    fn resets_eisu_when_ime_turned_on() {
        assert_eq!(
            eisu_reset_on_ime_on(true, EISU, false),
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::AppKindExcluded
            })
        );
    }

    #[test]
    fn no_reset_when_ime_not_turned_on() {
        // OFF→OFF / ON→ON / ON→OFF はすべて ime_turned_on=false になる
        assert_eq!(eisu_reset_on_ime_on(false, EISU, false), None);
    }

    #[test]
    fn no_reset_for_romaji_capable_modes() {
        assert_eq!(
            eisu_reset_on_ime_on(true, InputModeState::ObservedRomaji, false),
            None
        );
        assert_eq!(
            eisu_reset_on_ime_on(
                true,
                InputModeState::AssumedRomaji {
                    reason: AssumedReason::ImmBridgeBroken
                },
                false
            ),
            None
        );
    }

    #[test]
    fn no_reset_for_kana_and_unknown() {
        // ObservedKana / Unknown は correction_for_imm_broken (ImmBrokenCorrection) の
        // 担当領域。この関数は ObservedEisu 固着の救済に限定する。
        assert_eq!(
            eisu_reset_on_ime_on(true, InputModeState::ObservedKana, false),
            None
        );
        assert_eq!(
            eisu_reset_on_ime_on(true, InputModeState::Unknown, false),
            None
        );
    }

    // ── BUG-159: GJI は閉→開で追跡した英数を保持する(blind s2 の実バグ) ──

    use crate::state::ime_kind::ImeKindId;
    use crate::state::key_effect_predictor::Conv;

    #[test]
    fn gji_with_tracked_eisu_conv_retains_mode_and_skips_reset() {
        let retained = gji_retains_tracked_eisu(ImeKindId::Gji, Some(Conv::C10));
        assert!(retained);
        assert_eq!(eisu_reset_on_ime_on(true, EISU, retained), None);
    }

    #[test]
    fn gji_with_unknown_tracked_conv_still_resets_so_edge_deadlock_guard_holds() {
        // 追跡が不明(新しいスレッド・観測で追跡を捨てた直後): 既定のひらがなを種にする(従来どおり)。
        let retained = gji_retains_tracked_eisu(ImeKindId::Gji, None);
        assert!(!retained);
        assert_eq!(
            eisu_reset_on_ime_on(true, EISU, retained),
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::AppKindExcluded
            })
        );
    }

    #[test]
    fn gji_with_tracked_native_conv_contradicting_eisu_belief_still_resets() {
        for conv in [Conv::C19, Conv::C1B] {
            assert!(!gji_retains_tracked_eisu(ImeKindId::Gji, Some(conv)));
        }
    }

    #[test]
    fn ms_ime_returns_to_hiragana_on_reopen_so_never_retains() {
        // Microsoft IME 本体は閉→開で 0x19(ひらがな)へ戻る(spec §2.1)。追跡が英数でも従来のリセット。
        for conv in [None, Some(Conv::C10), Some(Conv::C19), Some(Conv::C1B)] {
            assert!(!gji_retains_tracked_eisu(ImeKindId::MsIme, conv));
        }
        assert_eq!(
            eisu_reset_on_ime_on(
                true,
                EISU,
                gji_retains_tracked_eisu(ImeKindId::MsIme, Some(Conv::C10))
            ),
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::AppKindExcluded
            })
        );
    }

    // ── gji_io_eisu_correction ──

    #[test]
    fn gji_io_corrects_eisu_with_imm_bridge_broken_reason() {
        assert_eq!(
            gji_io_eisu_correction(true, EISU),
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            })
        );
    }

    #[test]
    fn gji_io_correction_requires_confirmed_io() {
        assert_eq!(gji_io_eisu_correction(false, EISU), None);
    }

    #[test]
    fn gji_io_correction_is_one_way_eisu_only() {
        // ObservedEisu 以外には触れない（逆方向・他モードの推定はしない）
        assert_eq!(
            gji_io_eisu_correction(true, InputModeState::ObservedRomaji),
            None
        );
        assert_eq!(
            gji_io_eisu_correction(true, InputModeState::ObservedKana),
            None
        );
        assert_eq!(gji_io_eisu_correction(true, InputModeState::Unknown), None);
    }

    // ── eisu_reset_on_turn_on_while_open ──

    #[test]
    fn turn_on_while_open_resets_eisu() {
        assert_eq!(
            eisu_reset_on_turn_on_while_open(true, EISU),
            Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::AppKindExcluded
            })
        );
    }

    #[test]
    fn turn_on_while_open_requires_turn_on_action() {
        // Toggle (VK_KANJI) は ON/OFF どちらへ向かうか一意に決まらないため対象外。
        // 呼び出し元は action_is_turn_on=false として渡す。
        assert_eq!(eisu_reset_on_turn_on_while_open(false, EISU), None);
    }

    #[test]
    fn turn_on_while_open_is_one_way_eisu_only() {
        assert_eq!(
            eisu_reset_on_turn_on_while_open(true, InputModeState::ObservedRomaji),
            None
        );
        assert_eq!(
            eisu_reset_on_turn_on_while_open(true, InputModeState::ObservedKana),
            None
        );
        assert_eq!(
            eisu_reset_on_turn_on_while_open(true, InputModeState::Unknown),
            None
        );
    }

    // ── cache_restore_eisu_guard ──

    #[test]
    fn cache_restore_guard_corrects_stale_eisu() {
        assert_eq!(
            cache_restore_eisu_guard(EISU),
            InputModeState::AssumedRomaji {
                reason: AssumedReason::AppKindExcluded
            }
        );
    }

    #[test]
    fn cache_restore_guard_trusts_non_eisu_modes() {
        assert_eq!(
            cache_restore_eisu_guard(InputModeState::ObservedRomaji),
            InputModeState::ObservedRomaji
        );
        assert_eq!(
            cache_restore_eisu_guard(InputModeState::ObservedKana),
            InputModeState::ObservedKana
        );
        assert_eq!(
            cache_restore_eisu_guard(InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            }),
            InputModeState::AssumedRomaji {
                reason: AssumedReason::ImmBridgeBroken
            }
        );
        assert_eq!(
            cache_restore_eisu_guard(InputModeState::Unknown),
            InputModeState::Unknown
        );
    }
}
