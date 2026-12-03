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

/// 複数件のときの 1 件あたりの上限（UTF-16 単位）。トーストで 2 件目以降も見えるように。
const BALLOON_ITEM_MAX_UTF16: usize = 80;

/// 一覧ダイアログに出す最大件数。
const DIALOG_MAX_ITEMS: usize = 20;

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

/// バルーン通知の本文。
///
/// 1 行目に件数、2 行目に一覧の見方（トレイメニュー）を置き、3 行目以降に警告そのものを
/// 先頭 [`BALLOON_MAX_ITEMS`] 件まで出す。全体を [`BALLOON_TEXT_MAX_UTF16`] 以内に収める。
/// 案内を末尾でなく先頭に置くのは、Windows 10/11 ではバルーンがトーストになり本文が数行で
/// 省略されるため（実際の警告は 1 件で ~150 単位あり、末尾の案内が見えなくなる。PR #956 レビュー）。
/// 複数件のときは 1 件を [`BALLOON_ITEM_MAX_UTF16`] に抑え、2 件目以降も見えやすくする。
/// `warnings` が空なら空文字列（呼び出し元は通知を出さない）。
#[must_use]
pub(crate) fn balloon_text(warnings: &[String]) -> String {
    let n = warnings.len();
    if n == 0 {
        return String::new();
    }
    let mut text = if n == 1 {
        "警告があります".to_owned()
    } else {
        format!("{n}件の警告があります")
    };
    let _ = write!(text, "\n一覧: トレイのメニュー「{MENU_ITEM_NAME}」");
    // 「ほか N 件」の行は最悪の場合（1 件しか載らない）の長さで先に確保しておく。
    let rest_reserve = if n > 1 {
        utf16_len(&format!("ほか{}件", n - 1)) + 1
    } else {
        0
    };
    let mut budget = BALLOON_TEXT_MAX_UTF16
        .saturating_sub(utf16_len(&text))
        .saturating_sub(rest_reserve);

    let prefix = if n == 1 { "" } else { "・" };
    let item_cap = if n == 1 {
        usize::MAX
    } else {
        BALLOON_ITEM_MAX_UTF16
    };
    let mut shown = 0;
    for w in warnings.iter().take(BALLOON_MAX_ITEMS) {
        // 改行 1 つと行頭の記号を消費する。
        let avail = budget.saturating_sub(1 + utf16_len(prefix)).min(item_cap);
        // 2 件目以降で、意味が読めないほど短くしか載らないなら載せずに「ほか N 件」へ回す。
        if shown > 0 && avail < 12 && utf16_len(w) > avail {
            break;
        }
        let item = truncate_utf16(w, avail);
        if item.is_empty() {
            break;
        }
        budget = budget.saturating_sub(1 + utf16_len(prefix) + utf16_len(&item));
        let _ = write!(text, "\n{prefix}{item}");
        shown += 1;
    }
    if shown < n {
        let _ = write!(text, "\nほか{}件", n - shown);
    }
    debug_assert!(utf16_len(&text) <= BALLOON_TEXT_MAX_UTF16);
    text
}

/// 件数だけのバルーン通知の本文（`general.startup_warning_notify = "count"`、v2.3.0 までの形に一覧の見方を足したもの）。
/// `count == 0` なら空文字列（呼び出し元は通知を出さない）。
#[must_use]
pub(crate) fn count_balloon_text(count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    format!("{count}件の警告があります\n一覧: トレイのメニュー「{MENU_ITEM_NAME}」")
}

/// 起動時の警告のバルーン通知を出すかの判断（`app::StartupDiagnostics::report` の核）。
///
/// `last_notified` は直近にバルーンで **実際に出した** 警告の一覧。同じ警告が続くときは 2 回目から出さない
/// （ADR-201 決定2）。`Off` は何も出さないので `last_notified` を更新しない — 更新すると、`Off` の間に出た警告を
/// 「通知済み」とみなし、`Full`/`Count` に戻した後の同じ警告が一度も通知されないままになる（PR #970 レビュー）。
/// 警告が無くなったら `last_notified` を空にし、同じ警告が再び出たときに通知する。
/// 戻り値は出すバルーンの本文（出さないなら `None`）。
#[must_use]
pub(crate) fn balloon_to_show(
    last_notified: &mut Vec<String>,
    warnings: &[String],
    notify: awase::config::StartupWarningNotify,
) -> Option<String> {
    use awase::config::StartupWarningNotify;
    if warnings.is_empty() {
        last_notified.clear();
        return None;
    }
    if notify == StartupWarningNotify::Off || last_notified.as_slice() == warnings {
        return None;
    }
    last_notified.clear();
    last_notified.extend_from_slice(warnings);
    Some(match notify {
        StartupWarningNotify::Count => count_balloon_text(warnings.len()),
        StartupWarningNotify::Full | StartupWarningNotify::Off => balloon_text(warnings),
    })
}

/// 一覧ダイアログの本文。警告が無ければその旨を返す。[`DIALOG_MAX_ITEMS`] 件を超える分は
/// 「ほか M 件」とし awase.log を案内する（MessageBox が画面より縦に伸びないように）。
#[must_use]
pub(crate) fn dialog_text(warnings: &[String]) -> String {
    if warnings.is_empty() {
        return "起動時（または設定の再読み込み時）の警告はありません。".to_owned();
    }
    let mut text = format!(
        "起動時（または直近の設定の再読み込み時）に {} 件の警告がありました。\n\n",
        warnings.len()
    );
    for (i, w) in warnings.iter().take(DIALOG_MAX_ITEMS).enumerate() {
        let _ = write!(text, "{}. {w}\n\n", i + 1);
    }
    if warnings.len() > DIALOG_MAX_ITEMS {
        let _ = write!(
            text,
            "ほか {} 件（awase.log を参照）\n\n",
            warnings.len() - DIALOG_MAX_ITEMS
        );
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
    fn count_balloon_shows_only_the_count_and_where_to_look() {
        assert_eq!(count_balloon_text(0), "");
        let text = count_balloon_text(3);
        assert!(text.starts_with("3件の警告があります"));
        assert!(text.contains(MENU_ITEM_NAME));
        assert!(utf16_len(&text) <= BALLOON_TEXT_MAX_UTF16);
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
        assert!(text.starts_with("5件の警告があります\n"), "{text}");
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
            // 2・3 件は 1 件 80 単位に抑えれば全件載る。4 件目以降は「ほか」に回る。
            assert_eq!(
                text.contains("ほか"),
                n > BALLOON_MAX_ITEMS,
                "n={n}: {text}"
            );
        }
    }

    /// トーストは本文を数行で省略するので、一覧の見方は末尾でなく 2 行目に置く（PR #956 レビュー指摘2）。
    #[test]
    fn guidance_is_on_second_line_even_with_long_warning() {
        let long = "あ".repeat(150);
        for n in [1, 2, 5] {
            let text = balloon_text(&vec![long.clone(); n]);
            let second = text.lines().nth(1).unwrap_or_default();
            assert!(second.contains("起動時の警告を見る"), "n={n}: {text}");
        }
    }

    #[test]
    fn multiple_warnings_are_capped_per_item() {
        let long = "あ".repeat(150);
        let text = balloon_text(&[long.clone(), long]);
        for line in text.lines().skip(2) {
            assert!(
                line.encode_utf16().count() <= BALLOON_ITEM_MAX_UTF16 + 1,
                "{line}"
            );
        }
        assert_eq!(text.lines().count(), 4, "{text}");
    }

    #[test]
    fn dialog_caps_items_and_points_to_log() {
        let ws: Vec<String> = (1..=25).map(|i| format!("警告{i}")).collect();
        let text = dialog_text(&ws);
        assert!(text.contains("25 件の警告"), "{text}");
        assert!(text.contains("20. 警告20"), "{text}");
        assert!(!text.contains("警告21"), "{text}");
        assert!(text.contains("ほか 5 件（awase.log を参照）"), "{text}");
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

    #[test]
    fn balloon_to_show_skips_repeats_and_off_does_not_mark_as_notified() {
        use awase::config::StartupWarningNotify::{Count, Full, Off};
        let w = vec!["警告A".to_string()];
        let mut last = Vec::new();
        // 既定（Full）: 1 回目は出す、同じ警告の 2 回目は出さない（従来どおり）。
        assert_eq!(balloon_to_show(&mut last, &w, Full), Some(balloon_text(&w)));
        assert_eq!(balloon_to_show(&mut last, &w, Full), None);
        // 警告が無くなれば記録を消し、同じ警告が再び出たら通知する。
        assert_eq!(balloon_to_show(&mut last, &[], Full), None);
        assert!(last.is_empty());
        assert_eq!(
            balloon_to_show(&mut last, &w, Count),
            Some(count_balloon_text(1))
        );

        // Off の間に出た警告は通知済みにしない: Full に戻したら同じ警告でも出す。
        let mut last = Vec::new();
        assert_eq!(balloon_to_show(&mut last, &w, Off), None);
        assert!(last.is_empty());
        assert_eq!(balloon_to_show(&mut last, &w, Full), Some(balloon_text(&w)));
        // 通知済みの警告は Off にしても記録が残り、Full に戻しても繰り返さない。
        assert_eq!(balloon_to_show(&mut last, &w, Off), None);
        assert_eq!(balloon_to_show(&mut last, &w, Full), None);
    }
}
