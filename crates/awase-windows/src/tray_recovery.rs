//! ADR-294 段階2: トレイの「再起動」「管理者として再起動」の後始末と、トレイの「状態をリセット」の書き込みの範囲の判断
//! (純粋。殻は `tray.rs`・`app/bootstrap.rs`・`runtime/message_handlers.rs`・`runtime/recovery_key.rs`)。
//!
//! - 古いプロセス: 新しいプロセスの起動に成功した後、終了の直前に押しっぱなしの修飾キーを離す(殻)。新しいプロセスへは
//!   元の起動の引数(前の再起動の組を除く)の末尾に `--restarted-from-tray <HWND> <PID>` を足して渡す([`restart_args`])。
//!   HWND はメニューを開く前に控えた窓(`tray::menu_target_hwnd`)、PID はその窓のプロセス。無ければ `0 0`。
//! - 新しいプロセス: 引数があるときだけ([`parse_startup_recovery`])、メッセージループが動き出した後に単一の入口
//!   `Runtime::reset_all_for_recovery` を呼ぶ。普通の起動(ログイン時の自動起動など、引数なし)では IME の状態を変えない。
//!   渡された窓がもう無い・別のプロセスの窓になっていれば(UAC で数分待つことがある)宛先なし([`restart_recovery_target`])。
//! - トレイの「状態をリセット」(再起動の後も同じ): 宛先の窓が無い・今のスコープの窓と違うときは belief を書かない
//!   ([`TrayResetScope`]。ADR-294 決定8)。

use crate::cli_args::{
    strip_restart_group, windows_command_line, RESTARTED_FROM_TRAY_FLAG, RESTARTED_FROM_TRAY_VALUES,
};

/// 古いプロセスが控えた窓。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RestartTarget {
    /// 窓のハンドル(同じセッションの中ならプロセスをまたいでも有効)。
    pub hwnd: isize,
    /// その窓のプロセス ID(`GetWindowThreadProcessId`)。窓のハンドルの使い回しを見分ける。
    pub pid: u32,
}

/// 新しいプロセスへ渡す引数(`Command::args` 用)。`prev` は今のプロセスの引数(実行ファイルを除く)で、前の再起動の組を除いて
/// 引き継ぐ。今回の組は末尾に置く。`target` はメニューを開く前に控えた窓(無ければ `None` で `0 0`)。
#[must_use]
pub(crate) fn restart_args(prev: &[String], target: Option<RestartTarget>) -> Vec<String> {
    let (hwnd, pid) = target.map_or((0, 0), |t| (t.hwnd, t.pid));
    let mut args = strip_restart_group(prev);
    args.push(RESTARTED_FROM_TRAY_FLAG.to_owned());
    args.push(hwnd.to_string());
    args.push(pid.to_string());
    debug_assert_eq!(RESTARTED_FROM_TRAY_VALUES, 2);
    args
}

/// `ShellExecuteW` の `lpParameters` 用の 1 本の文字列([`restart_args`] を Windows の引用規則で引用してつなぐ)。
#[must_use]
pub(crate) fn restart_parameters(prev: &[String], target: Option<RestartTarget>) -> String {
    windows_command_line(&restart_args(prev, target))
}

/// 起動時に、トレイの再起動の後始末をするか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupRecovery {
    /// 普通の起動(引数なし)。IME の状態を変えない。
    None,
    /// トレイから再起動された。`target` は古いプロセスが控えた窓(`None` は窓なし・値が読めない)。
    ResetAfterTrayRestart { target: Option<RestartTarget> },
}

/// コマンドライン(先頭は実行ファイル)から [`StartupRecovery`] を決める。組が複数あれば最後のもの(今回の組は末尾に置く)。
#[must_use]
pub(crate) fn parse_startup_recovery(args: &[String]) -> StartupRecovery {
    let Some(pos) = args
        .iter()
        .skip(1)
        .rposition(|a| a == RESTARTED_FROM_TRAY_FLAG)
        .map(|p| p + 1)
    else {
        return StartupRecovery::None;
    };
    let hwnd = args.get(pos + 1).and_then(|v| v.parse::<isize>().ok());
    let pid = args.get(pos + 2).and_then(|v| v.parse::<u32>().ok());
    let target = match (hwnd, pid) {
        (Some(hwnd), Some(pid)) if hwnd != 0 && pid != 0 => Some(RestartTarget { hwnd, pid }),
        _ => None,
    };
    StartupRecovery::ResetAfterTrayRestart { target }
}

/// 新しいプロセスでのリセットの宛先。`live_pid` は今その窓を持つプロセス(`IsWindow` が偽なら `None`)。窓がまだあり、同じ
/// プロセスの窓のときだけその窓。起動の時点の前面では代えない: トレイのメニューの後の前面はトレイ自身か、古いプロセスの終了で
/// OS が選んだ窓で、ユーザーが使っていた窓とは限らない。
#[must_use]
pub(crate) const fn restart_recovery_target(
    passed: Option<RestartTarget>,
    live_pid: Option<u32>,
) -> Option<isize> {
    match (passed, live_pid) {
        (Some(t), Some(pid)) if pid == t.pid => Some(t.hwnd),
        _ => None,
    }
}

/// トレイの「状態をリセット」の宛先と、今のスコープ(belief の行)の関係(ADR-294 決定8、所有者の決定 2026-12-01)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayResetScope {
    /// 宛先の窓が無い。IME へも belief へも書かない。
    NoTarget,
    /// 宛先の窓と今のスコープの窓が同じトップレベルの窓。belief も書き、読めない窓では Engine の `SetOpen` も積む。
    SameWindow,
    /// 宛先の窓と今のスコープの窓が違う(またはスコープの窓が分からない)。IME へは控えた窓へだけ書き、belief と Engine の
    /// `SetOpen`(読めない窓では前面へ行き、控えた窓ではない窓へ届きうる)は行わない。
    OtherWindow,
}

impl TrayResetScope {
    /// 控えた窓のトップレベル(`GetAncestor(GA_ROOT)`)と今のスコープの窓のトップレベルから決める(`0` は不明)。
    #[must_use]
    pub(crate) const fn classify(target_root: Option<usize>, scope_root: usize) -> Self {
        match target_root {
            None => Self::NoTarget,
            Some(t) if t != 0 && t == scope_root => Self::SameWindow,
            Some(_) => Self::OtherWindow,
        }
    }

    /// belief(旧・Z の開・かなの明示操作、段階の消去)を書くか。
    #[must_use]
    pub(crate) const fn writes_belief(self) -> bool {
        matches!(self, Self::SameWindow)
    }

    /// 読めない窓で Engine の `SetOpen(true)` を積んでよいか(届く先は前面)。
    #[must_use]
    pub(crate) const fn may_queue_engine_set_open(self) -> bool {
        matches!(self, Self::SameWindow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(rest: &[&str]) -> Vec<String> {
        std::iter::once("awase.exe")
            .chain(rest.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    fn with_exe(args: Vec<String>) -> Vec<String> {
        let mut v = vec!["awase.exe".to_owned()];
        v.extend(args);
        v
    }

    const T: RestartTarget = RestartTarget {
        hwnd: 0x0012_34ab,
        pid: 4242,
    };

    #[test]
    fn normal_start_does_not_touch_ime() {
        for rest in [&[][..], &["--debug"][..], &["C:\\awase\\config.toml"][..]] {
            assert_eq!(
                parse_startup_recovery(&argv(rest)),
                StartupRecovery::None,
                "{rest:?}"
            );
        }
    }

    #[test]
    fn restart_args_keep_previous_args_and_put_the_group_last() {
        let prev: Vec<String> = [
            "--debug",
            "C:\\a b\\config.toml",
            RESTARTED_FROM_TRAY_FLAG,
            "1",
            "2",
        ]
        .map(str::to_owned)
        .to_vec();
        let args = restart_args(&prev, Some(T));
        assert_eq!(
            args,
            [
                "--debug",
                "C:\\a b\\config.toml",
                RESTARTED_FROM_TRAY_FLAG,
                "1193131",
                "4242"
            ]
            .map(str::to_owned)
        );
        assert_eq!(
            parse_startup_recovery(&with_exe(args.clone())),
            StartupRecovery::ResetAfterTrayRestart { target: Some(T) }
        );
        // 引き継いだ設定ファイルのパスはそのまま読める。
        assert_eq!(
            crate::cli_args::config_path_arg(&args),
            Some("C:\\a b\\config.toml")
        );
    }

    #[test]
    fn restart_args_without_window_still_carry_two_values() {
        let args = restart_args(&[], None);
        assert_eq!(
            args,
            [RESTARTED_FROM_TRAY_FLAG, "0", "0"].map(str::to_owned)
        );
        assert_eq!(
            parse_startup_recovery(&with_exe(args)),
            StartupRecovery::ResetAfterTrayRestart { target: None }
        );
    }

    #[test]
    fn unreadable_or_missing_values_mean_no_window_but_still_reset() {
        for rest in [
            &[RESTARTED_FROM_TRAY_FLAG][..],
            &[RESTARTED_FROM_TRAY_FLAG, "x", "1"][..],
            &[RESTARTED_FROM_TRAY_FLAG, "5"][..],
            &[RESTARTED_FROM_TRAY_FLAG, "5", "0"][..],
            &[RESTARTED_FROM_TRAY_FLAG, "0", "7"][..],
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
        let args = [RESTARTED_FROM_TRAY_FLAG, "5", "6"].map(str::to_owned);
        assert_eq!(parse_startup_recovery(&args), StartupRecovery::None);
    }

    /// 宛先の窓の表: (渡された窓, 今その窓を持つプロセス) → 宛先。
    #[test]
    fn recovery_target_table() {
        let other = RestartTarget { pid: 1, ..T };
        let table = [
            (Some(T), Some(4242), Some(T.hwnd)), // 窓がまだあり同じプロセス
            (Some(T), Some(1), None),            // ハンドルが別のプロセスの窓に使い回された
            (Some(T), None, None),               // 窓が閉じられた
            (Some(other), Some(4242), None),     // PID が違う
            (None, Some(4242), None),            // 窓が渡されていない
            (None, None, None),
        ];
        for (passed, live, want) in table {
            assert_eq!(
                restart_recovery_target(passed, live),
                want,
                "{passed:?} {live:?}"
            );
        }
    }

    /// 書き込みの範囲の表: (控えた窓のトップレベル, 今のスコープの窓のトップレベル) → (分類, belief, Engine の SetOpen)。
    #[test]
    fn tray_reset_scope_table() {
        use TrayResetScope::{NoTarget, OtherWindow, SameWindow};
        let table = [
            (None, 100, NoTarget, false, false),         // 宛先の窓が無い
            (None, 0, NoTarget, false, false),           // 宛先もスコープも分からない
            (Some(100), 100, SameWindow, true, true), // 同じトップレベルの窓(子窓同士でも根が同じ)
            (Some(100), 200, OtherWindow, false, false), // 再起動の間・メニューの間に窓が替わった
            (Some(100), 0, OtherWindow, false, false), // スコープの窓が分からない
            (Some(0), 0, OtherWindow, false, false),  // 根が取れなかった(窓が消えた)
        ];
        for (target_root, scope_root, want, belief, set_open) in table {
            let got = TrayResetScope::classify(target_root, scope_root);
            assert_eq!(got, want, "{target_root:?} {scope_root}");
            assert_eq!(got.writes_belief(), belief, "{got:?}");
            assert_eq!(got.may_queue_engine_set_open(), set_open, "{got:?}");
        }
    }
}
