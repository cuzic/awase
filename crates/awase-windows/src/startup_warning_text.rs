//! 起動時の警告（`app::StartupDiagnostics` の warnings）を利用者に見せる文字列の組み立て（issue #953）。
//!
//! これまでトレイ通知は「N件の警告があります」と件数だけを出し、中身は awase.log の
//! `startup warning(s):` の行にしか無かった。ここでは
//! - バルーン通知の本文（警告そのもの。`NOTIFYICONDATAW::szInfo` の 256 要素〈NUL 込み〉に収める）
//! - トレイメニューの項目名
//! - 一覧ダイアログの本文
//!
//! を OS 非依存の純粋関数として組み立てる。Win32 の呼び出し（`Shell_NotifyIconW`・`MessageBoxW`）は
//! `tray.rs`/`app/mod.rs` に残す。

use std::fmt::Write as _;

/// `NOTIFYICONDATAW::szInfo` は `[u16; 256]`。終端の NUL を除いた本文の上限（UTF-16 単位）。
pub(crate) const BALLOON_TEXT_MAX_UTF16: usize = 255;

/// トレイメニューの項目名の本体。バルーンの案内文と揃える。
const MENU_ITEM_NAME: &str = "起動時の警告を見る";

/// バルーンに出す警告の最大件数（残りは「ほか N 件」）。
const BALLOON_MAX_ITEMS: usize = 3;

/// 1 件を切り詰めるときの末尾。
const ELLIPSIS: char = '…';

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s` を UTF-16 で `max` 単位以内に切り詰める（超えたら末尾を `…` にする）。`max == 0` なら空。
fn truncate_utf16(s: &str, max: usize) -> String {
    if utf16_len(s) <= max {
        return s.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let budget = max - ELLIPSIS.len_utf16();
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + c.len_utf16() > budget {
            break;
        }
        used += c.len_utf16();
        out.push(c);
    }
    out.push(ELLIPSIS);
    out
}

/// トレイメニューの項目名（例「⚠ 起動時の警告を見る（2件）」）。
#[must_use]
pub(crate) fn menu_label(count: usize) -> String {
    format!("⚠ {MENU_ITEM_NAME}（{count}件）")
}

/// バルーン通知の本文。警告そのものを先頭 [`BALLOON_MAX_ITEMS`] 件まで出し、全体を
/// [`BALLOON_TEXT_MAX_UTF16`] 以内に収める。最後の行で一覧の見方（トレイメニュー）を案内する。
/// `warnings` が空なら空文字列（呼び出し元は通知を出さない）。
#[must_use]
pub(crate) fn balloon_text(warnings: &[String]) -> String {
    let n = warnings.len();
    if n == 0 {
        return String::new();
    }
    let header = if n == 1 {
        "警告があります:".to_owned()
    } else {
        format!("{n}件の警告があります:")
    };
    let footer = format!("一覧: トレイのメニュー「{MENU_ITEM_NAME}」");
    // 「ほか N 件」の行は最悪の場合（1 件しか載らない）の長さで先に確保しておく。
    let rest_reserve = if n > 1 {
        utf16_len(&format!("ほか{}件", n - 1)) + 1
    } else {
        0
    };
    // header + "\n" + 本文行 + footer の前の "\n" + footer
    let mut budget = BALLOON_TEXT_MAX_UTF16
        .saturating_sub(utf16_len(&header) + 1)
        .saturating_sub(utf16_len(&footer) + 1)
        .saturating_sub(rest_reserve);

    let mut lines: Vec<String> = Vec::new();
    for (i, w) in warnings.iter().take(BALLOON_MAX_ITEMS).enumerate() {
        // 2 件目以降は改行 1 つ分も消費する。
        let sep = usize::from(i > 0);
        let prefix = if n == 1 { "" } else { "・" };
        let avail = budget.saturating_sub(sep + utf16_len(prefix));
        // 2 件目以降で、意味が読めないほど短くしか載らないなら載せずに「ほか N 件」へ回す。
        if i > 0 && avail < 12 && utf16_len(w) > avail {
            break;
        }
        let item = truncate_utf16(w, avail);
        if item.is_empty() {
            break;
        }
        budget = budget.saturating_sub(sep + utf16_len(prefix) + utf16_len(&item));
        lines.push(format!("{prefix}{item}"));
    }
    let shown = lines.len();
    let mut text = header;
    text.push('\n');
    text.push_str(&lines.join("\n"));
    if shown < n {
        let _ = write!(text, "\nほか{}件", n - shown);
    }
    text.push('\n');
    text.push_str(&footer);
    debug_assert!(utf16_len(&text) <= BALLOON_TEXT_MAX_UTF16);
    text
}

/// 一覧ダイアログの本文。警告が無ければその旨を返す。
#[must_use]
pub(crate) fn dialog_text(warnings: &[String]) -> String {
    if warnings.is_empty() {
        return "起動時（または設定の再読み込み時）の警告はありません。".to_owned();
    }
    let mut text = format!(
        "起動時（または直近の設定の再読み込み時）に {} 件の警告がありました。\n\n",
        warnings.len()
    );
    for (i, w) in warnings.iter().enumerate() {
        let _ = write!(text, "{}. {w}\n\n", i + 1);
    }
    text.push_str(
        "設定（config.toml）を直して再読み込みすると、この一覧も更新されます。\n\
         同じ内容は awase.log の「startup warning(s):」の行にも記録されています。",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_owned()
    }

    #[test]
    fn empty_warnings_give_empty_balloon() {
        assert_eq!(balloon_text(&[]), "");
    }

    #[test]
    fn single_warning_is_shown_in_full() {
        let w = s(
            "keys.ime_detect.on の「変換」は右親指キーと同じなので IME 同期キーとしては無視します",
        );
        let text = balloon_text(std::slice::from_ref(&w));
        assert!(text.contains(&w), "{text}");
        assert!(text.contains("起動時の警告を見る"), "{text}");
        assert!(!text.contains("ほか"), "{text}");
    }

    #[test]
    fn multiple_warnings_show_first_items_and_rest_count() {
        let ws: Vec<String> = (1..=5).map(|i| format!("警告{i}")).collect();
        let text = balloon_text(&ws);
        assert!(text.starts_with("5件の警告があります:"), "{text}");
        for i in 1..=3 {
            assert!(text.contains(&format!("・警告{i}")), "{text}");
        }
        assert!(!text.contains("警告4"), "{text}");
        assert!(text.contains("ほか2件"), "{text}");
    }

    #[test]
    fn balloon_fits_sz_info_even_with_long_warnings() {
        let long = "あ".repeat(400);
        for n in 1..=6 {
            let ws = vec![long.clone(); n];
            let text = balloon_text(&ws);
            assert!(
                text.encode_utf16().count() <= BALLOON_TEXT_MAX_UTF16,
                "n={n} len={}",
                text.encode_utf16().count()
            );
            assert!(text.contains('…'), "n={n}: {text}");
            assert!(text.contains("起動時の警告を見る"), "n={n}: {text}");
            if n > 1 {
                assert!(text.contains("ほか"), "n={n}: {text}");
            }
        }
    }

    #[test]
    fn surrogate_pairs_are_not_split() {
        let ws = vec!["😀".repeat(300)];
        let text = balloon_text(&ws);
        assert!(text.encode_utf16().count() <= BALLOON_TEXT_MAX_UTF16);
        // String であること自体が「サロゲートを割っていない」ことの保証。中身も確認する。
        assert!(text.contains("😀😀"));
    }

    #[test]
    fn truncate_utf16_boundaries() {
        assert_eq!(truncate_utf16("abc", 3), "abc");
        assert_eq!(truncate_utf16("abcd", 3), "ab…");
        assert_eq!(truncate_utf16("abcd", 0), "");
        assert_eq!(truncate_utf16("😀😀", 3), "😀…");
    }

    #[test]
    fn dialog_lists_all_warnings_numbered() {
        let ws = vec![s("一つ目"), s("二つ目")];
        let text = dialog_text(&ws);
        assert!(text.contains("2 件の警告"), "{text}");
        assert!(text.contains("1. 一つ目"), "{text}");
        assert!(text.contains("2. 二つ目"), "{text}");
        assert!(dialog_text(&[]).contains("警告はありません"));
    }

    #[test]
    fn menu_label_has_count() {
        assert_eq!(menu_label(1), "⚠ 起動時の警告を見る（1件）");
    }
}
