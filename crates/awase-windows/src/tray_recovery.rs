//! ADR-294 段階2: トレイの「再起動」「管理者として再起動」の後始末と、トレイの「状態をリセット」の書き込みの範囲の判断
//! (純粋。殻は `tray.rs`・`app/bootstrap.rs`・`runtime/message_handlers.rs`・`runtime/recovery_key.rs`)。
//!
//! - 古いプロセス: 新しいプロセスの起動に成功した後、終了の直前に押しっぱなしの修飾キーを離す(殻)。新しいプロセスへは
//!   元の起動の引数(前の再起動の組・`--exit-after` を除く)の末尾に `--restarted-from-tray <HWND> <PID>` を足して渡す([`restart_args`])。
//!   HWND はメニューを開く前に控えた窓(`tray::menu_target_hwnd`)、PID はその窓のプロセス。無ければ `0 0`。
//! - 新しいプロセス: 引数があるときだけ([`parse_startup_recovery`])、メッセージループが動き出した後に単一の入口
//!   `Runtime::reset_all_for_recovery` を呼ぶ。普通の起動(ログイン時の自動起動など、引数なし)では IME の状態を変えない。
//!   渡された窓がもう無い・別のプロセスの窓になっていれば(UAC で数分待つことがある)宛先なし([`restart_recovery_target`])。
//! - トレイの「状態をリセット」(再起動の後も同じ): belief の明示操作と読めない窓の Engine の `SetOpen` は、書き込み先が
//!   その時点のスコープ・前面なので、控えた窓を前面に戻し、スコープがその窓になってから出す([`plan_tray_write`]・
//!   [`PendingTrayWrite`])。前面に戻せない・期限なら書かない(ADR-294 決定8)。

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

/// 新しいプロセスへ渡す引数(`Command::args` 用)。`prev` は今のプロセスの引数(実行ファイルを除く)で、前の再起動の組・`--exit-after` を除いて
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

/// スコープ(belief の行)の窓。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeRoot {
    /// awase 以外の窓のトップレベル(`GetAncestor(GA_ROOT)`。`0` は不明)。
    Window(usize),
    /// awase 自身のプロセスの窓(トレイの窓など)。トレイのメニューの後は、前面・スコープが数秒間ここに残る(実機の awase.log、
    /// PR #968 の再レビュー)。
    Awase,
}

impl ScopeRoot {
    /// スコープの窓の根とプロセスから決める(`self_pid` は awase 自身のプロセス ID)。
    #[must_use]
    pub(crate) const fn of(root: usize, pid: u32, self_pid: u32) -> Self {
        if pid != 0 && pid == self_pid {
            Self::Awase
        } else {
            Self::Window(root)
        }
    }
}

/// トレイの「状態をリセット」(再起動の後も同じ)の、belief の明示操作と読めない窓の Engine の `SetOpen` の出し方(ADR-294 決定8、
/// 所有者の決定 2026-12-01)。どちらも書き込み先は「その時点のスコープ・前面」なので、スコープが控えた窓になってから出す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayWritePlan {
    /// 控えた窓が無い(根が取れない = 窓が消えた、を含む)。書かない(バルーンで押し直しを促す)。
    Nothing,
    /// 今のスコープが既に控えた窓。すぐ書く。
    WriteNow,
    /// 控えた窓を前面に戻し(`SetForegroundWindow`)、スコープがその窓になってから書く([`PendingTrayWrite`])。
    BringToFront,
}

/// 控えた窓のトップレベルと今のスコープから [`TrayWritePlan`] を決める。
#[must_use]
pub(crate) const fn plan_tray_write(
    target_root: Option<usize>,
    current: ScopeRoot,
) -> TrayWritePlan {
    match (target_root, current) {
        (None | Some(0), _) => TrayWritePlan::Nothing,
        (Some(t), ScopeRoot::Window(r)) if t == r => TrayWritePlan::WriteNow,
        (Some(_), _) => TrayWritePlan::BringToFront,
    }
}

/// 前面に戻した後の待ち(状態機械の入力)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingEvent {
    /// `SetForegroundWindow` が断られた。
    ForegroundRefused,
    /// IME の refresh が終わった(フォーカスの追跡がスコープを確立した後)。その時点のスコープ。
    RefreshSettled(ScopeRoot),
    /// 待ちの期限(`TIMER_TRAY_RESET_FOREGROUND`)。
    Deadline,
}

/// 前面に戻した後の待ちの次の手。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingStep {
    /// まだ待つ(スコープが awase 自身の窓・別の窓のまま)。
    Wait,
    /// スコープが控えた窓になった。belief と(読めない窓では)`SetOpen` を出す。
    Write,
    /// 前面に戻せなかった・期限。書かない(読めない窓では「前面に無いため IME は開いていない」のバルーン)。
    GiveUp,
}

/// 前面に戻した後、スコープが控えた窓になるのを待つ書き込み。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingTrayWrite {
    /// 控えた窓のトップレベル。
    pub target_root: usize,
    /// 書く belief(開・かなの明示操作)。
    pub write: crate::state::recovery_key::RecoveryBeliefWrite,
    /// 控えた窓が読める窓か(読めない窓では Engine の `SetOpen` を出す。読める窓は IMM で控えた窓へ書き終えている)。
    pub readable: bool,
}

impl PendingTrayWrite {
    /// 待ちの状態機械の 1 歩。
    #[must_use]
    pub(crate) const fn step(&self, event: PendingEvent) -> PendingStep {
        match event {
            PendingEvent::RefreshSettled(ScopeRoot::Window(r)) if r == self.target_root => {
                PendingStep::Write
            }
            PendingEvent::RefreshSettled(_) => PendingStep::Wait,
            PendingEvent::ForegroundRefused | PendingEvent::Deadline => PendingStep::GiveUp,
        }
    }

    /// 書くときに Engine の `SetOpen(true)` を積むか(読めない窓だけ。届く先は前面 = 控えた窓になっている)。
    #[must_use]
    pub(crate) const fn queues_engine_set_open(&self) -> bool {
        !self.readable
    }

    /// 諦めたときに「前面に無いため IME は開いていない」のバルーンを出すか(読めない窓だけ。読める窓は IMM で控えた窓の IME を
    /// 書き終えていて、belief は戻った窓の観測が直す)。
    #[must_use]
    pub(crate) const fn balloon_on_give_up(&self) -> bool {
        !self.readable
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

    /// 書き込みの出し方の表: (控えた窓のトップレベル, 今のスコープ) → 計画。
    #[test]
    fn plan_tray_write_table() {
        use ScopeRoot::{Awase, Window};
        use TrayWritePlan::{BringToFront, Nothing, WriteNow};
        let table = [
            (None, Window(100), Nothing),           // 控えた窓が無い
            (None, Awase, Nothing),                 // 控えた窓が無い(スコープはトレイ)
            (Some(0), Window(0), Nothing),          // 根が取れない(窓が消えた)
            (Some(100), Window(100), WriteNow), // 今のスコープが既に控えた窓(再起動の後の普通の形)
            (Some(100), Awase, BringToFront),   // メニューの後はスコープがトレイの窓のまま
            (Some(100), Window(200), BringToFront), // 別の窓がスコープ
            (Some(100), Window(0), BringToFront), // スコープが分からない
        ];
        for (target_root, current, want) in table {
            assert_eq!(
                plan_tray_write(target_root, current),
                want,
                "{target_root:?} {current:?}"
            );
        }
    }

    /// 前面に戻した後の待ちの表: (読める窓か, 事象) → (次の手, SetOpen を積むか, 諦めのバルーンか)。
    #[test]
    fn pending_tray_write_state_machine() {
        use PendingEvent::{Deadline, ForegroundRefused, RefreshSettled};
        use PendingStep::{GiveUp, Wait, Write};
        use ScopeRoot::{Awase, Window};
        let write = crate::state::recovery_key::RecoveryBeliefWrite {
            open: true,
            overwrite_mode: true,
            ime_write: true,
        };
        for readable in [false, true] {
            let p = PendingTrayWrite {
                target_root: 100,
                write,
                readable,
            };
            let table = [
                (RefreshSettled(Awase), Wait),        // まだトレイの窓(前面に戻る途中)
                (RefreshSettled(Window(200)), Wait), // 別の窓(期限まで待つ。控えた窓になったときだけ書く)
                (RefreshSettled(Window(0)), Wait),   // スコープが分からない
                (RefreshSettled(Window(100)), Write), // 控えた窓がスコープになった
                (ForegroundRefused, GiveUp),         // 前面に戻せなかった
                (Deadline, GiveUp),                  // 期限
            ];
            for (event, want) in table {
                assert_eq!(p.step(event), want, "readable={readable} {event:?}");
            }
            assert_eq!(p.queues_engine_set_open(), !readable);
            assert_eq!(p.balloon_on_give_up(), !readable);
        }
    }

    #[test]
    fn scope_root_marks_awase_own_windows() {
        assert_eq!(ScopeRoot::of(100, 7, 7), ScopeRoot::Awase);
        assert_eq!(ScopeRoot::of(100, 8, 7), ScopeRoot::Window(100));
        assert_eq!(
            ScopeRoot::of(0, 0, 7),
            ScopeRoot::Window(0),
            "pid 0(未取得)は awase とみなさない"
        );
    }
}
