//! ADR-294 段階2: トレイの「再起動」「管理者として再起動」の後始末と、トレイの「状態をリセット」で宛先の窓が無いときの
//! belief の扱いの判断（純粋。殻は `tray.rs`・`app/bootstrap.rs`・`runtime/message_handlers.rs`・`runtime/recovery_key.rs`）。
//!
//! - 古いプロセス: 新しいプロセスの起動に成功した後、終了の直前に押しっぱなしの修飾キーを離す（殻）。新しいプロセスへは
//!   [`RESTARTED_FROM_TRAY_FLAG`] と、メニューを開く前に控えた窓（`tray::menu_target_hwnd`、無ければ `0`）を渡す
//!   （[`restart_args`]）。窓のハンドルは同じセッションの中ならプロセスをまたいでも有効。
//! - 新しいプロセス: 引数があるときだけ（[`parse_startup_recovery`]）、メッセージループが動き出した後に単一の入口
//!   `Runtime::reset_all_for_recovery` を呼ぶ。普通の起動（ログイン時の自動起動など、引数なし）では IME の状態を変えない。
//!   渡された窓がもう無ければ宛先なし（[`restart_recovery_target`]。ADR-294 決定8 の「窓が無いとき」）。

/// 「トレイから再起動された」ことを示す引数。必ず値（控えた窓のハンドルの 10 進、無ければ `0`）を続ける:
/// `app::cli_arg_config_path` は `--` で始まる引数の次を値として読み飛ばすので、値を省くと設定ファイルのパスを食う。
pub(crate) const RESTARTED_FROM_TRAY_FLAG: &str = "--restarted-from-tray";

/// 新しいプロセスへ渡す引数（`Command::args` 用）。`target` はメニューを開く前に控えた窓（無ければ `None`）。
#[must_use]
pub(crate) fn restart_args(target: Option<isize>) -> [String; 2] {
    [
        RESTARTED_FROM_TRAY_FLAG.to_owned(),
        target.unwrap_or(0).to_string(),
    ]
}

/// `ShellExecuteW` の `lpParameters` 用の 1 本の文字列（[`restart_args`] を空白でつなぐ。どちらも空白・引用符を含まない）。
#[must_use]
pub(crate) fn restart_parameters(target: Option<isize>) -> String {
    restart_args(target).join(" ")
}

/// 起動時に、トレイの再起動の後始末をするか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupRecovery {
    /// 普通の起動（引数なし）。IME の状態を変えない。
    None,
    /// トレイから再起動された。`target` は古いプロセスが控えた窓（`None` は窓なし・値が読めない）。
    ResetAfterTrayRestart { target: Option<isize> },
}

/// コマンドライン（先頭は実行ファイル）から [`StartupRecovery`] を決める。
#[must_use]
pub(crate) fn parse_startup_recovery(args: &[String]) -> StartupRecovery {
    let Some(pos) = args
        .iter()
        .skip(1)
        .position(|a| a == RESTARTED_FROM_TRAY_FLAG)
    else {
        return StartupRecovery::None;
    };
    let target = args
        .get(pos + 2)
        .and_then(|v| v.parse::<isize>().ok())
        .filter(|&h| h != 0);
    StartupRecovery::ResetAfterTrayRestart { target }
}

/// 新しいプロセスでのリセットの宛先。渡された窓がまだある（`IsWindow`）ときだけその窓。起動の時点の前面では代えない:
/// トレイのメニューの後の前面はトレイ自身か、古いプロセスの終了で OS が選んだ窓で、ユーザーが使っていた窓とは限らない。
#[must_use]
pub(crate) const fn restart_recovery_target(
    passed: Option<isize>,
    is_window: bool,
) -> Option<isize> {
    match passed {
        Some(h) if is_window => Some(h),
        _ => None,
    }
}

/// トレイの「状態をリセット」の belief の書き方（ADR-294 決定8 の追補）。宛先の窓が無いときは belief を書かない: IME へ
/// 何も書かないのに belief へ開・かなの明示操作を入れると、後で読める窓で閉と観測したとき drift correction が開を書きうる
/// （「IME へは何も書かない」とずれる）。保持の解除・`user_enabled`・後始末は宛先に関係なく行う（殻）。
#[must_use]
pub(crate) const fn tray_reset_belief_write(
    has_target: bool,
    write: crate::state::recovery_key::RecoveryBeliefWrite,
) -> Option<crate::state::recovery_key::RecoveryBeliefWrite> {
    if has_target {
        Some(write)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::recovery_key::RecoveryBeliefWrite;

    fn argv(rest: &[&str]) -> Vec<String> {
        std::iter::once("awase.exe")
            .chain(rest.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn normal_start_does_not_touch_ime() {
        assert_eq!(parse_startup_recovery(&argv(&[])), StartupRecovery::None);
        assert_eq!(
            parse_startup_recovery(&argv(&["--debug"])),
            StartupRecovery::None
        );
        assert_eq!(
            parse_startup_recovery(&argv(&["C:\\awase\\config.toml"])),
            StartupRecovery::None
        );
    }

    #[test]
    fn restart_args_round_trip_with_window() {
        let mut args = argv(&[]);
        args.extend(restart_args(Some(0x0012_34ab)));
        assert_eq!(
            parse_startup_recovery(&args),
            StartupRecovery::ResetAfterTrayRestart {
                target: Some(0x0012_34ab)
            }
        );
    }

    #[test]
    fn restart_args_round_trip_without_window() {
        let mut args = argv(&[]);
        args.extend(restart_args(None));
        assert_eq!(
            args[2], "0",
            "値は必ず付ける(cli_arg_config_path が次の引数を読み飛ばす)"
        );
        assert_eq!(
            parse_startup_recovery(&args),
            StartupRecovery::ResetAfterTrayRestart { target: None }
        );
    }

    #[test]
    fn shell_execute_parameters_split_back_to_the_same_args() {
        let params = restart_parameters(Some(4242));
        let mut args = argv(&[]);
        args.extend(params.split(' ').map(str::to_owned));
        assert_eq!(
            parse_startup_recovery(&args),
            StartupRecovery::ResetAfterTrayRestart { target: Some(4242) }
        );
    }

    #[test]
    fn unreadable_or_missing_value_is_no_window_but_still_resets() {
        for rest in [
            &[RESTARTED_FROM_TRAY_FLAG][..],
            &[RESTARTED_FROM_TRAY_FLAG, "x"][..],
            &[RESTARTED_FROM_TRAY_FLAG, "0"][..],
        ] {
            assert_eq!(
                parse_startup_recovery(&argv(rest)),
                StartupRecovery::ResetAfterTrayRestart { target: None },
                "{rest:?}"
            );
        }
    }

    #[test]
    fn flag_in_executable_position_is_ignored() {
        let args = vec![RESTARTED_FROM_TRAY_FLAG.to_owned(), "5".to_owned()];
        assert_eq!(parse_startup_recovery(&args), StartupRecovery::None);
    }

    #[test]
    fn recovery_target_needs_a_live_window() {
        assert_eq!(restart_recovery_target(Some(7), true), Some(7));
        assert_eq!(restart_recovery_target(Some(7), false), None);
        assert_eq!(restart_recovery_target(None, true), None);
        assert_eq!(restart_recovery_target(None, false), None);
    }

    #[test]
    fn no_target_means_no_belief_write() {
        let write = RecoveryBeliefWrite {
            overwrite_mode: true,
            ime_write: true,
        };
        assert_eq!(tray_reset_belief_write(true, write), Some(write));
        assert_eq!(tray_reset_belief_write(false, write), None);
    }
}
