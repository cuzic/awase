//! awase.exe のコマンドラインの解釈(純粋)。殻は `app::cli_arg_config_path`・`app/bootstrap.rs::run_all`・`tray.rs` の再起動。
//!
//! - 値を持つオプションと持たないオプションを区別する([`option_value_count`])。以前の `cli_arg_config_path` は `--` で始まる
//!   引数の次を必ず値として読み飛ばしたので、`awase --debug config.toml` で設定ファイルのパスが失われた(PR #968 のレビュー)。
//! - トレイの再起動で元の起動の引数を引き継ぐ(ADR-294 段階2、所有者の決定): 前の再起動の組([`RESTARTED_FROM_TRAY_FLAG`])は
//!   と `--exit-after` は除き([`strip_restart_group`])、今回の組を末尾に足す。`ShellExecuteW` の `lpParameters` は 1 本の文字列なので、Windows の
//!   コマンドラインの引用規則(`CommandLineToArgvW`・MSVC の CRT)で引用する([`windows_command_line`])。

/// 「トレイから再起動された」ことを示す引数。必ず 2 つの値(控えた窓のハンドル・その窓のプロセス ID、どちらも 10 進。無ければ
/// `0 0`)を続ける。
pub(crate) const RESTARTED_FROM_TRAY_FLAG: &str = "--restarted-from-tray";
/// [`RESTARTED_FROM_TRAY_FLAG`] に続く値の数。
pub(crate) const RESTARTED_FROM_TRAY_VALUES: usize = 2;

/// オプションが続けて取る値の数。知らないオプション・値を持たないオプション(`--debug`)は 0。
#[must_use]
pub(crate) fn option_value_count(flag: &str) -> usize {
    match flag {
        "--exit-after" => 1,
        RESTARTED_FROM_TRAY_FLAG => RESTARTED_FROM_TRAY_VALUES,
        _ => 0,
    }
}

/// `--` で始まる引数 `args[i]` が取る値の数(`args` の残りに実際にある分だけ)。再起動の組の値は整数のものだけを値とみなす
/// (値が欠けた組の次の設定ファイルのパスを食わない)。
fn values_after(args: &[String], i: usize) -> usize {
    let flag = args[i].as_str();
    let want = option_value_count(flag);
    let rest = &args[i + 1..];
    if flag == RESTARTED_FROM_TRAY_FLAG {
        rest.iter()
            .take(want)
            .take_while(|v| v.parse::<i64>().is_ok())
            .count()
    } else {
        want.min(rest.len())
    }
}

/// 実行ファイルを除いた引数から、設定ファイルのパス(`--` で始まらない最初の引数で、オプションの値ではないもの)を返す。
#[must_use]
pub(crate) fn config_path_arg(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += 1 + values_after(args, i);
            continue;
        }
        return Some(args[i].as_str());
    }
    None
}

/// トレイの再起動で引き継がないオプション。前の再起動の組と、デバッグ用の自動終了(`--exit-after`。再起動のたびに効くのは
/// 意図に反する。PR #968 のレビュー)。
const NOT_INHERITED: [&str; 2] = [RESTARTED_FROM_TRAY_FLAG, "--exit-after"];

/// 実行ファイルを除いた引数から、引き継がないオプション([`NOT_INHERITED`])とその値を除く。
#[must_use]
pub(crate) fn strip_restart_group(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        if NOT_INHERITED.contains(&args[i].as_str()) {
            i += 1 + values_after(args, i);
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

/// 1 つの引数を Windows のコマンドラインの引用規則(`CommandLineToArgvW`・MSVC の CRT)で引用する。空白・タブ・改行・`"` を
/// 含むか空なら `"` で囲み、`"` の前の `\` の並びは倍にして `\"`、末尾の `\` の並びは倍にする。それ以外の `\` はそのまま。
#[must_use]
pub(crate) fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// 引数の並びを 1 本のコマンドライン(`ShellExecuteW` の `lpParameters`)にする。
#[must_use]
pub(crate) fn windows_command_line(args: &[String]) -> String {
    args.iter()
        .map(|a| quote_windows_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    /// `CommandLineToArgvW`(引数の部分)の規則の参照実装。引用の往復のテストにだけ使う。
    fn split_windows_command_line(line: &str) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        let mut args = Vec::new();
        let mut i = 0;
        loop {
            while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let mut cur = String::new();
            let mut in_quotes = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    let start = i;
                    while i < chars.len() && chars[i] == '\\' {
                        i += 1;
                    }
                    let n = i - start;
                    if i < chars.len() && chars[i] == '"' {
                        cur.extend(std::iter::repeat_n('\\', n / 2));
                        if n % 2 == 1 {
                            cur.push('"');
                            i += 1;
                        }
                    } else {
                        cur.extend(std::iter::repeat_n('\\', n));
                    }
                } else if c == '"' {
                    if in_quotes && chars.get(i + 1) == Some(&'"') {
                        cur.push('"');
                        i += 2;
                    } else {
                        in_quotes = !in_quotes;
                        i += 1;
                    }
                } else if !in_quotes && (c == ' ' || c == '\t') {
                    break;
                } else {
                    cur.push(c);
                    i += 1;
                }
            }
            args.push(cur);
        }
        args
    }

    #[test]
    fn config_path_after_a_flag_without_value_is_kept() {
        // 回帰(PR #968 のレビュー): 以前は `--debug` の次も値として読み飛ばし、設定ファイルのパスが失われた。
        assert_eq!(
            config_path_arg(&v(&["--debug", "config.toml"])),
            Some("config.toml")
        );
        assert_eq!(
            config_path_arg(&v(&["config.toml", "--debug"])),
            Some("config.toml")
        );
    }

    #[test]
    fn config_path_skips_option_values() {
        assert_eq!(
            config_path_arg(&v(&["--exit-after", "30", "my.toml"])),
            Some("my.toml")
        );
        assert_eq!(config_path_arg(&v(&["--exit-after", "30"])), None);
        assert_eq!(
            config_path_arg(&v(&[RESTARTED_FROM_TRAY_FLAG, "123", "456", "my.toml"])),
            Some("my.toml")
        );
        assert_eq!(
            config_path_arg(&v(&["my.toml", RESTARTED_FROM_TRAY_FLAG, "0", "0"])),
            Some("my.toml")
        );
        // 値の欠けた再起動の組は、次の設定ファイルのパスを食わない。
        assert_eq!(
            config_path_arg(&v(&[RESTARTED_FROM_TRAY_FLAG, "my.toml"])),
            Some("my.toml")
        );
        assert_eq!(config_path_arg(&v(&[])), None);
        assert_eq!(config_path_arg(&v(&["--debug"])), None);
    }

    #[test]
    fn value_counts_distinguish_flags() {
        assert_eq!(option_value_count("--debug"), 0);
        assert_eq!(option_value_count("--exit-after"), 1);
        assert_eq!(option_value_count(RESTARTED_FROM_TRAY_FLAG), 2);
        assert_eq!(option_value_count("--unknown"), 0);
    }

    #[test]
    fn strip_restart_group_removes_only_non_inherited_options() {
        assert_eq!(
            strip_restart_group(&v(&[
                "--debug",
                RESTARTED_FROM_TRAY_FLAG,
                "123",
                "456",
                "C:\\a b\\config.toml",
            ])),
            v(&["--debug", "C:\\a b\\config.toml"])
        );
        assert_eq!(
            strip_restart_group(&v(&[
                RESTARTED_FROM_TRAY_FLAG,
                "1",
                "2",
                RESTARTED_FROM_TRAY_FLAG,
                "3",
                "4"
            ])),
            Vec::<String>::new()
        );
        assert_eq!(
            strip_restart_group(&v(&[RESTARTED_FROM_TRAY_FLAG, "my.toml"])),
            v(&["my.toml"])
        );
        assert_eq!(
            strip_restart_group(&v(&["--exit-after", "30", "--debug", "my.toml"])),
            v(&["--debug", "my.toml"]),
            "デバッグ用の自動終了は引き継がない"
        );
        assert_eq!(
            strip_restart_group(&v(&["my.toml", "--exit-after"])),
            v(&["my.toml"])
        );
    }

    #[test]
    fn quoting_follows_windows_rules() {
        assert_eq!(quote_windows_arg("plain"), "plain");
        assert_eq!(quote_windows_arg("C:\\dir\\x.toml"), "C:\\dir\\x.toml");
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("a b"), "\"a b\"");
        assert_eq!(quote_windows_arg("C:\\a b\\"), "\"C:\\a b\\\\\"");
        assert_eq!(quote_windows_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_windows_arg("a\\\"b"), "\"a\\\\\\\"b\"");
    }

    #[test]
    fn quoted_command_line_round_trips() {
        let cases = [
            v(&["--debug", "C:\\Program Files\\awase\\config.toml"]),
            v(&[
                "",
                "a\tb",
                "x\"y",
                "trail\\",
                "trail space\\",
                "\\\\server\\share\\c.toml",
            ]),
            v(&[
                "back\\\\\"slash",
                "ends with quote\"",
                RESTARTED_FROM_TRAY_FLAG,
                "123",
                "456",
            ]),
        ];
        for args in cases {
            let line = windows_command_line(&args);
            assert_eq!(split_windows_command_line(&line), args, "{line}");
        }
    }
}
