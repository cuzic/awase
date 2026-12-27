//! Windows VK コードの分類ユーティリティ
//!
//! Windows 固有の仮想キーコード判定関数群。

use awase::types::{ModifierKey, VkCode};
use std::collections::HashMap;

/// Windows 言語 ID: 日本語 (0x0411)
pub const LANGID_JAPANESE: u32 = 0x0411;
/// Windows 言語 ID: 英語 US (0x0409)
pub const LANGID_ENGLISH_US: u32 = 0x0409;

// ── VK コード定数 ────────────────────────────────────────
//
// 各ファイルに散らばっていた `const VK_FOO: u16 = 0x..` を
// `VkCode` 型として集約。Windows API 境界では `.0` で剥がす。

/// VK 定数と、`from_name` が引く名前表を**1か所**で宣言する。
///
/// 識別子 `VK_KANA` から、定数 `VK_KANA` と正規名 `"KANA"`(`VK_` を除いた形、
/// `canonical_key_text` の出力と同じ規則)を作る。`[...]` は別名(`canonical_key_text`
/// 適用後の形で書く: ASCII は大文字、`VK_` 無し)。定数と `from_name` の表の間で VK 値が
/// ずれることはない(分類関数 `ImeKeyKind::from_vk` などは今も 16 進を持つ)。
/// 同じ名前や同じ VK 値が2か所にあると `key_table_names_are_unique_and_canonical` が落ちる。
/// 同じ VK の2つ目の定数が要るときは、表の外で普通の `pub const` を定義し、名前は別名に書く。
///
/// **値の独立した検査**: Windows ターゲットでは、各定数を `windows` crate の同名の
/// `VIRTUAL_KEY` 定数とコンパイル時に突き合わせる。Microsoft 自身のメタデータが
/// オラクルになるので、表の値の打ち間違い(`VK_LSHIFT`/`VK_RSHIFT` の入れ替えなど)は
/// `cargo check --target x86_64-pc-windows-msvc` で検出される。突き合わせは殻の
/// `vk_windows.rs` にある(このファイルは windows crate に依存しない。ADR-229 段階 B)。
/// 表そのものは [`vk_table!`] で別のマクロへ渡せる。
///
/// 表に載せないキー(`VK_JUNJA` 等、`from_name` が受理していなかったもの)は、下で普通の
/// 定数として定義する。
macro_rules! vk_keys {
    ($( $(#[doc = $doc:expr])* $id:ident = $vk:literal $(, [$($alias:literal),* $(,)?])? ; )*) => {
        $( $(#[doc = $doc])* pub const $id: VkCode = VkCode($vk); )*

        /// `from_name` が引く表。`(識別子, 別名, VK 値)`。
        const KEY_TABLE: &[KeyEntry] = &[
            $( KeyEntry { ident: stringify!($id), aliases: &[$($($alias),*)?], vk: $vk } ),*
        ];

    };
}

struct KeyEntry {
    /// `"VK_KANA"` のような識別子そのもの。正規名は `VK_` を除いたもの。
    ident: &'static str,
    aliases: &'static [&'static str],
    vk: u16,
}

impl KeyEntry {
    /// `canonical_key_text` 適用済みの名前がこの項目を指すか。
    fn matches(&self, canonical: &str) -> bool {
        self.ident.strip_prefix("VK_") == Some(canonical) || self.aliases.contains(&canonical)
    }
}

/// `vk_keys!` の表を、`$cb!{ .. }` へそのまま渡す。窓の外(殻の `vk_windows.rs`)が同じ表を
/// 別の用途(windows crate の定数との突き合わせ)に使えるようにするため、表の本体は 1 か所にだけ置く。
#[macro_export]
macro_rules! vk_table {
    ($cb:ident) => {
        $cb! {
        /// VK_A (0x41) — 'A' キー。
        VK_A = 0x41;
        VK_B = 0x42;
        VK_C = 0x43;
        VK_D = 0x44;
        VK_E = 0x45;
        VK_F = 0x46;
        VK_G = 0x47;
        VK_H = 0x48;
        VK_I = 0x49;
        VK_J = 0x4A;
        VK_K = 0x4B;
        VK_L = 0x4C;
        VK_M = 0x4D;
        VK_N = 0x4E;
        VK_O = 0x4F;
        VK_P = 0x50;
        VK_Q = 0x51;
        VK_R = 0x52;
        VK_S = 0x53;
        VK_T = 0x54;
        VK_U = 0x55;
        VK_V = 0x56;
        VK_W = 0x57;
        VK_X = 0x58;
        VK_Y = 0x59;
        VK_Z = 0x5A;
        VK_0 = 0x30;
        VK_1 = 0x31;
        VK_2 = 0x32;
        VK_3 = 0x33;
        VK_4 = 0x34;
        VK_5 = 0x35;
        VK_6 = 0x36;
        VK_7 = 0x37;
        VK_8 = 0x38;
        VK_9 = 0x39;
        VK_OEM_PLUS = 0xBB;
        VK_OEM_COMMA = 0xBC;
        VK_OEM_MINUS = 0xBD;
        VK_OEM_PERIOD = 0xBE;
        VK_OEM_1 = 0xBA;
        VK_OEM_2 = 0xBF;
        VK_OEM_3 = 0xC0;
        VK_OEM_4 = 0xDB;
        VK_OEM_5 = 0xDC;
        VK_OEM_6 = 0xDD;
        VK_OEM_7 = 0xDE;
        VK_OEM_102 = 0xE2;
        VK_SPACE = 0x20;
        VK_RETURN = 0x0D, ["ENTER"];
        VK_TAB = 0x09;
        VK_BACK = 0x08, ["BACKSPACE"];
        VK_ESCAPE = 0x1B, ["ESC"];
        VK_DELETE = 0x2E;
        VK_CONVERT = 0x1C, ["変換"];
        VK_NONCONVERT = 0x1D, ["MUHENKAN", "無変換"];
        VK_KANA = 0x15, ["かな", "カナ"];
        VK_KANJI = 0x19, ["漢字"];
        VK_IME_ON = 0x16, ["IMEON", "IMEオン"];
        VK_IME_OFF = 0x1A, ["IMEOFF", "IMEオフ"];
        VK_DBE_ALPHANUMERIC = 0xF0;
        VK_DBE_KATAKANA = 0xF1;
        VK_DBE_HIRAGANA = 0xF2;
        VK_DBE_SBCSCHAR = 0xF3, ["OEM_AUTO"];
        VK_DBE_DBCSCHAR = 0xF4, ["OEM_ENLW"];
        /// VK_DBE_ROMAN (0xF5) — ローマ字入力モードへの切替（IME open 状態は変えない）。
        ///
        /// `ImeKeyKind`（IME ON/OFF の shadow 追従用）には**含めない**: このキーは
        /// ROMAN ビット（かな入力方式）のみを制御し、`ShadowImeEffect::TurnOn/TurnOff/Toggle`
        /// のいずれにも該当しない。IME 自体の開閉状態を持つ shadow 追従の対象外。
        VK_DBE_ROMAN = 0xF5;
        /// VK_DBE_NOROMAN (0xF6) — JIS かな直接入力モードへの切替（IME open 状態は変えない）。
        /// `VK_DBE_ROMAN` と同じ理由で `ImeKeyKind` には含めない。
        VK_DBE_NOROMAN = 0xF6;
        VK_SHIFT = 0x10;
        VK_CONTROL = 0x11;
        VK_MENU = 0x12;
        /// VK_CAPITAL (0x14) — CapsLock。JIS キーボードでは Shift+英数 と物理的に
        /// 同一スキャンコード（ADR-111 参照）。`[[keymap]]` の `from`/`to` 禁止対象
        /// （ADR-114 決定5）で名前付き定数として参照するため追加。
        VK_CAPITAL = 0x14;
        VK_LSHIFT = 0xA0;
        VK_RSHIFT = 0xA1;
        VK_LCONTROL = 0xA2;
        VK_RCONTROL = 0xA3;
        VK_LMENU = 0xA4;
        VK_RMENU = 0xA5;
        VK_F1 = 0x70;
        VK_F2 = 0x71;
        VK_F3 = 0x72;
        VK_F4 = 0x73;
        VK_F5 = 0x74;
        VK_F6 = 0x75;
        VK_F7 = 0x76;
        VK_F8 = 0x77;
        VK_F9 = 0x78;
        VK_F10 = 0x79;
        VK_F11 = 0x7A;
        VK_F12 = 0x7B;
        /// F13。役割由来の開閉操作の候補（`is_role_fkey` の先頭、ADR-199 決定18）。
        VK_F13 = 0x7C;
        VK_F14 = 0x7D;
        VK_F15 = 0x7E;
        VK_F16 = 0x7F;
        VK_F17 = 0x80;
        VK_F18 = 0x81;
        VK_F19 = 0x82;
        VK_F20 = 0x83;
        VK_F21 = 0x84;
        VK_F22 = 0x85;
        VK_F23 = 0x86;
        VK_F24 = 0x87;
        VK_LEFT = 0x25;
        VK_UP = 0x26;
        VK_RIGHT = 0x27;
        VK_DOWN = 0x28;
        VK_HOME = 0x24;
        VK_END = 0x23;
        VK_PRIOR = 0x21;
        VK_NEXT = 0x22;
        VK_INSERT = 0x2D;
        VK_SNAPSHOT = 0x2C;
                }
    };
}

vk_table!(vk_keys);

// `from_name` が受理しないキー(表に載せない)。
pub const VK_JUNJA: VkCode = VkCode(0x17);
pub const VK_LWIN: VkCode = VkCode(0x5B);
pub const VK_RWIN: VkCode = VkCode(0x5C);
pub const VK_NONAME: VkCode = VkCode(0xFC);

// 表外の4定数の windows crate との突き合わせは殻の `vk_windows.rs`。

// ── IME キー種別 ──────────────────────────────────────────

/// IME のモード/開閉に関係しうる物理キーの**同定**（このVKは何のキーか）。
///
/// raw な VK コード (0xF2, 0x19 等) の代わりにパターンマッチで使う。variant 名は VK の名前どおりで、
/// **効果（ON にする/OFF にする等）を意味しない**。押したときに何が起きるかは IME 種別・キーマップ・状態で変わる
/// ので、ここでは決め打たず、予測表（`state/key_effect_table.rs`、格子で学習した結果から生成）と観測から引く
/// （ADR-191 決定6）。効果を静的に持つのは [`ImeKeyKind::shadow_effect`]（IME種別に依らず確定しているキーだけ）と
/// 役割由来の`shadow_action`（`Runtime::enrich_key_role`、ADR-199）に限る。
///
/// 旧名（ADR-191 以前）: `KanjiToggle`→`Kanji`、`Alphanumeric`→`DbeAlphanumeric`、`Katakana`→`DbeKatakana`、
/// `Activate`→`DbeHiragana`、`Deactivate`→`DbeSbcsChar`、`ActivatePair`→`DbeDbcsChar`。
/// 旧名は効果を名前に埋め込んでいた（例: 0xF3 を「IME OFF にするキー」と呼ぶ）が、実IMEでは 0xF3/0xF4 は
/// どちらも開閉トグルである（ADR-186/190）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeKeyKind {
    /// VK_KANA (0x15)。日本語キーボードの「かな」キー。
    Kana,
    /// VK_IME_ON (0x16)
    ImeOn,
    /// VK_JUNJA (0x17)
    Junja,
    /// VK_KANJI (0x19)。「漢字」キー（0xF3/0xF4 の「半角/全角」とは別のVK）。
    Kanji,
    /// VK_IME_OFF (0x1A)
    ImeOff,
    /// VK_DBE_ALPHANUMERIC / VK_OEM_ATTN (0xF0)。「英数」キー。
    DbeAlphanumeric,
    /// VK_DBE_KATAKANA (0xF1)。「カタカナ」キー。
    DbeKatakana,
    /// VK_DBE_HIRAGANA (0xF2)。「ひらがな」キー。
    DbeHiragana,
    /// VK_DBE_SBCSCHAR / VK_OEM_AUTO (0xF3)。「半角/全角」キーの一方（OSが押すたびに 0xF3/0xF4 を交互に見せる）。
    DbeSbcsChar,
    /// VK_DBE_DBCSCHAR / VK_OEM_ENLW (0xF4)。「半角/全角」キーのもう一方。
    DbeDbcsChar,
}

/// `ImeKeyKind` が IME 状態に与える効果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowImeEffect {
    TurnOn,
    TurnOff,
    /// 押すたびに開閉が反転する（beliefから目標を決めて冪等な VK_IME_ON/OFF で書く）。
    Toggle,
}

impl ImeKeyKind {
    /// VK コードから `ImeKeyKind` への変換。該当しなければ `None`。
    #[must_use]
    pub const fn from_vk(vk: VkCode) -> Option<Self> {
        match vk.0 {
            0x15 => Some(Self::Kana),
            0x16 => Some(Self::ImeOn),
            0x17 => Some(Self::Junja),
            0x19 => Some(Self::Kanji),
            0x1A => Some(Self::ImeOff),
            0xF0 => Some(Self::DbeAlphanumeric),
            0xF1 => Some(Self::DbeKatakana),
            0xF2 => Some(Self::DbeHiragana),
            0xF3 => Some(Self::DbeSbcsChar),
            0xF4 => Some(Self::DbeDbcsChar),
            _ => None,
        }
    }

    /// このキーが shadow IME 状態に与える効果（IME種別に依らず静的に確定しているものだけ）。
    ///
    /// ADR-191: 開閉だけに作用し、どのIMEでも結果が同じキーだけを静的に扱う。
    /// - `VK_IME_ON`/`VK_IME_OFF`: Windows標準で冪等。
    /// - `VK_KANJI`(0x19): どのIMEでも開閉トグル（ADR-189。`keys.ime_toggle`の既定は2026-09-29に空へ変更、ADR-199決定15）。ただし GJI のときは
    ///   `Runtime::enrich_key_role` が `Hankaku/Zenkaku` 行の役割で上書きする（ADR-202。GJI 以外はこの静的値のまま）。
    ///
    /// ひらがな・カタカナ・英数・`VK_KANA`など、入力モードも動かしうる/IMEの種類・キーマップ・
    /// 状態で変わるキーは静的に決め打ちしない（`None`）。生のままIMEへ通し、結果を観測して追随する。
    /// 半角/全角(0xF3/0xF4)はIME設定ごとの役割判定が要るため`Runtime::enrich_key_role`で扱う（ADR-199）。
    #[must_use]
    pub const fn shadow_effect(&self) -> Option<ShadowImeEffect> {
        match self {
            Self::ImeOn => Some(ShadowImeEffect::TurnOn),
            Self::ImeOff => Some(ShadowImeEffect::TurnOff),
            Self::Kanji => Some(ShadowImeEffect::Toggle),
            Self::Kana
            | Self::Junja
            | Self::DbeAlphanumeric
            | Self::DbeKatakana
            | Self::DbeHiragana
            | Self::DbeSbcsChar
            | Self::DbeDbcsChar => None,
        }
    }
}

/// 役割判定の候補キー（ADR-199 決定4）の VK の一覧。集合の定義は
/// `awase_gji_config::role::ROLE_CANDIDATE_VK_NAMES` の1箇所だけで、ここでは VK に解決するだけ
/// （定義を2箇所にしない）。
#[must_use]
pub fn role_candidates() -> Vec<VkCode> {
    awase_gji_config::role::ROLE_CANDIDATE_VK_NAMES
        .iter()
        .filter_map(|name| VkCode::from_name(name))
        .collect()
}

/// 役割判定の候補キー（ADR-199 決定4）か。毎回 [`role_candidates`] を引く素朴版（テスト・純粋な呼び出し用）。
/// 全打鍵で通る本番の入口は、解決結果を 1 度だけ作る殻の `vk_windows::is_role_candidate_cached`
/// （`static` を核に置かないため。ADR-229 段階 B）。
#[must_use]
pub fn is_role_candidate(vk: VkCode) -> bool {
    role_candidates().contains(&vk)
}

/// 役割判定の候補のうち F13〜F24（0x7C〜0x87、ADR-199 決定18）か。半角/全角（0xF3/0xF4）と違い、
/// 受信そのものが IME の証拠にならず（`is_japanese_ime` を上げない）、自動リピートがあり、書かなかった打鍵は
/// Suppress してはならない——そのため配送・ラッチ・昇格の各所で半角/全角と別扱いにする。
#[must_use]
pub const fn is_role_fkey(vk: VkCode) -> bool {
    matches!(vk.0, 0x7C..=0x87)
}

/// VK コードが IME 状態を変更する可能性があるかどうかを判定する。
#[must_use]
pub const fn may_change_ime(vk_code: VkCode) -> bool {
    if is_ime_control(vk_code) {
        return true;
    }
    matches!(vk_code.0, 0xF0..=0xF6)
}

/// OS/IME 側がモード切替として解釈しうる物理キーか
/// （＝この打鍵の直後は conv の読み取りが信用できないか）。
///
/// `may_change_ime`（awase が IME refresh をスケジュールすべきか）とも
/// `vk_may_mutate_conv`（IMM32 の conv ワードを変えるか、`VK_NONCONVERT`は
/// 「composition キャンセルキーでありモード選択キーではない」として意図的に
/// 除外）とも判定軸が異なる。GJI 既定キーマップでは 無変換=直接入力/
/// 変換=ひらがな であり、`VK_NONCONVERT`(0x1D) は上記2つのどちらにも
/// 含まれないため、この軸が無いと素の 無変換 の直後に idle-conv-check の
/// cross-process 読み取りが走り、GJI の TSF composition がまだ遷移中の値を
/// 拾ってしまう（実機A/Bで確定済みの「@」の独立した十分条件、
/// docs/known-bugs.md BUG-113参照）。
///
/// **`may_change_ime`/`vk_may_mutate_conv` を widen して代用してはならない**——
/// 前者を広げると `schedule_ime_refresh(20)` の頻度が上がり衝突機会が増え、
/// 後者を広げると `conv_mutation_seq` 照合とADR-140の判定がずれる。
#[must_use]
pub const fn is_ime_mode_key_for_ime(vk_code: VkCode) -> bool {
    if may_change_ime(vk_code) {
        return true; // 0x15-0x1A（VK_KANA/IME_ON/JUNJA/KANJI/IME_OFF）+ 0xF0-0xF6
    }
    matches!(vk_code.0, 0x1C | 0x1D) // VK_CONVERT / VK_NONCONVERT
}

/// 通した生キーを再注入（`RawKeyEvent::reinject`）するときの`wScan`。
///
/// IMEモードキー（`is_ime_mode_key_for_ime`: 全角/半角・英数・かな・カタカナ・変換・無変換など）は元の
/// スキャンコードを保つ。**`wScan=0`で再注入すると、実機のGJI（MS-IMEプリセット）で、awase無しなら
/// IMEを開くひらがな（0xF2）が開かなくなった**（BUG-154、ADR-191 実機検証: awase経由の閉→開が0/6、
/// スキャンコードを保つと4/4）。それ以外の通常キーは従来どおり0のままにする。
/// 拡張キー（矢印・Del など）はここを通らず、`reinject_key_spec` が元のscanと`KEYEVENTF_EXTENDEDKEY`で送る
/// （BUG-238。以前は「EXTENDEDKEY 無しで scan を付けるとテンキーに化ける」ので0にしていたが、scan=0・印無しの
/// VK_UP も scan と拡張ビットで判別するアプリ〈Tera Term〉ではテンキー8と区別できなかった）。
/// なお判定は**拡張フラグではなくVKの集合**（`is_ime_mode_key_for_ime`）で行う。IMEモードキー
/// （0x15-0x1A・0x1C・0x1D・0xF0-0xF6）はJIS配列で拡張キーにならないので、VK集合で代用できている。
#[must_use]
pub const fn reinject_scan_code(vk_code: VkCode, scan_code: u32) -> u16 {
    if is_ime_mode_key_for_ime(vk_code) {
        scan_code as u16
    } else {
        0
    }
}

/// `KEYEVENTF_KEYUP`（`KEYBDINPUT::dwFlags`）。
pub const REINJECT_FLAG_KEYUP: u32 = 0x0002;
/// `KEYEVENTF_UNICODE`（`KEYBDINPUT::dwFlags`）。
pub const REINJECT_FLAG_UNICODE: u32 = 0x0004;
/// `KEYEVENTF_EXTENDEDKEY`（`KEYBDINPUT::dwFlags`）。
pub const REINJECT_FLAG_EXTENDEDKEY: u32 = 0x0001;
/// `VK_PACKET`。他アプリの `KEYEVENTF_UNICODE` 注入は、フックでは`vkCode=0xE7`・`scanCode`=文字（UTF-16 の1単位）で届く。
const VK_PACKET_CODE: u16 = 0xE7;

/// 通した生キーを再注入するときの`KEYBDINPUT`の `(wVk, wScan, dwFlags)`（ADR-253、BUG-198）。
///
/// `VK_PACKET`は文字が`wScan`に載るので、`wVk=0`・`wScan`=文字・`KEYEVENTF_UNICODE`で送り直す。
/// 通常キーのように`wScan=0`・UNICODE無しで送ると文字が失われる（保留→再注入された注入文が丸ごと消えた）。
/// サロゲートペアは2つの`VK_PACKET`で届くので、1イベントずつ同じ規則で送れば並びが保たれる。
///
/// 拡張キー（フックの`LLKHF_EXTENDED`、`extended`）は、元の`wScan`と`KEYEVENTF_EXTENDEDKEY`で送り直す（BUG-238、issue #943）。
/// 印を落とした`wScan=0`の矢印は、scan と拡張ビットでキーを判別するアプリ（Tera Term・keycode.exe）でテンキー
/// （↑→「8」）と区別できなかった。IMEモードキーは`extended`に関わらず従来どおり（scan を保ち、印は付けない。BUG-154）。
/// それ以外は従来どおり（`wVk`=元のVK、`wScan`=`reinject_scan_code`）。
#[must_use]
pub const fn reinject_key_spec(
    vk_code: VkCode,
    scan_code: u32,
    extended: bool,
    is_keyup: bool,
) -> (u16, u16, u32) {
    let up = if is_keyup { REINJECT_FLAG_KEYUP } else { 0 };
    if vk_code.0 == VK_PACKET_CODE {
        (0, scan_code as u16, REINJECT_FLAG_UNICODE | up)
    } else if extended && !is_ime_mode_key_for_ime(vk_code) {
        // 下位 8 ビットだけを送る。キーボードが挟む偽の Shift は scan に 0x200（SCANCODE_SIMULATED）が
        // 立って届く（例: 0x22A）ので、上位ビットを wScan に持ち込まない。`RawKeyEvent::scan_code` 自体は変えない
        // （偽の Shift の判定が 0x200 を読む）。
        (
            vk_code.0,
            (scan_code & 0xFF) as u16,
            REINJECT_FLAG_EXTENDEDKEY | up,
        )
    } else {
        (vk_code.0, reinject_scan_code(vk_code, scan_code), up)
    }
}

/// 生キーを通した直後に実IMEを読み直して追随する（ADR-187のfollow）対象のIMEモードキーか。
///
/// ADR-191: IMEモードキー（`is_ime_mode_key_for_ime`）のうち、awase自身が意図を持って書く
/// （Windows標準で冪等な）`VK_IME_ON`(0x16)/`VK_IME_OFF`(0x1A)を除く全て。無変換・変換・かな・カタカナ・
/// 英数・半角/全角・漢字などは、静的に意味を決めずIMEへ通し、結果を観測して追随する。
/// （旧`is_convert_or_nonconvert`は、awaseが方向を決めて書くキーの明示意図まで捨てないよう
/// 無変換/変換に限っていた。そのキー群は静的な`shadow_action`の撤去で、`shadow_action`を持たない
/// キーだけがここに来る。呼び出し側は`shadow_action.is_none()`も併せて確認する。）
///
/// ADR-247: F13〜F24（0x7C〜0x87）も対象。IME の役割を持たない F キーも含むので、呼び出し側
/// （`kp_stage_mode_key_follow`）は OS の自動リピート（`was_down`）を除外する。
#[must_use]
pub const fn is_followed_mode_key(vk_code: VkCode) -> bool {
    (is_ime_mode_key_for_ime(vk_code) && !matches!(vk_code.0, 0x16 | 0x1A)) || is_role_fkey(vk_code)
}

/// この VK が IME conv-mode ワード（NATIVE/KATAKANA/FULLSHAPE/ROMAN、
/// `imm.rs::IME_CMODE_*`）を変えうるかどうかを判定する（BUG-34 横展開
/// Step0-a、`conv_mutation::bump()` の唯一のゲート）。
///
/// **`may_change_ime`/`is_ime_control` とは判定軸が異なる**: あちらは
/// 「IME の開閉を含む何らかの状態」を変えうるかを問うのに対し、これは
/// 「conv ワードそのもの」を変えうるかだけを問う。
///
/// - `true`（conv-mutating）: `VK_KANA`（0x15）・`VK_CONVERT`（0x1C）・
///   `VK_DBE_ALPHANUMERIC`〜`VK_DBE_NOROMAN`（0xF0-0xF6、英数/カタカナ/
///   ひらがな/半角/全角/ローマ字/かな直接の各モード切替）。
/// - `false`（open-only、無害）: `VK_IME_ON`（0x16）・`VK_IME_OFF`（0x1A）・
///   `VK_KANJI`（0x19）——これらは IME の開閉のみを切り替え、conv ワードには
///   触れない。`VK_NONCONVERT`（0x1D）も対象外——composition のキャンセル
///   キーであり mode 選択キーではない。
///
/// `send_ime_mode_key`（`ime.rs`）は VK_IME_ON/OFF 以外の VK も送りうる（`VK_DBE_*` 等）ため、
/// 同じ関数呼び出しが open-only にも conv-mutating にもなりうる。呼び出し元（call site）単位では
/// 区別できず、**実際に送信する VK の値**で判定する必要がある——`win32::send_input_safe`
/// がこの関数を唯一のゲートとして経由する設計はこのため。
#[must_use]
#[cfg_attr(not(windows), allow(dead_code))]
pub const fn vk_may_mutate_conv(vk_code: VkCode) -> bool {
    matches!(
        vk_code.0,
        0x15 // VK_KANA
        | 0x1C // VK_CONVERT
        | 0xF0..=0xF6 // VK_DBE_ALPHANUMERIC..=VK_DBE_NOROMAN
    )
}

/// この VK は通常の物理キーボードには存在しない、IME 専用の合成 VK コード
/// （`VK_DBE_ALPHANUMERIC`/`KATAKANA`/`HIRAGANA`/`SBCSCHAR`/`DBCSCHAR`、
/// 0xF0-0xF4）か（ADR-093）。
///
/// awase のフックにこの VK の `WM_KEYDOWN` が届くこと自体、何らかの IME が
/// このキーを処理・報告しているという事実であり、`is_japanese_ime()` の
/// 即時 `true` 更新トリガーとして使える（`false` へのダウングレードには
/// 使わないこと——このキーが「来ない」ことは「日本語 IME でない」ことの
/// 証拠にはならない）。
///
/// `may_change_ime` とは異なり `VK_DBE_ROMAN`/`NOROMAN`（0xF5/0xF6）は
/// **含めない**——このペアは ROMAN ビット（かな入力方式）のみを制御し
/// IME の開閉状態を変えないため（`ImeKeyKind` から除外されている理由と同じ）。
/// `VK_KANA`/`VK_IME_ON`/`VK_JUNJA`/`VK_KANJI`/`VK_IME_OFF`（0x15-0x1A）も
/// 含めない——これらは通常の物理/仮想キーであり、IME 専用の合成コードでは
/// ないため「受信自体が IME 存在の証拠」という性質を持たない。
#[must_use]
pub const fn is_synthetic_dbe_ime_hotkey(vk_code: VkCode) -> bool {
    matches!(
        ImeKeyKind::from_vk(vk_code),
        Some(
            ImeKeyKind::DbeAlphanumeric
                | ImeKeyKind::DbeKatakana
                | ImeKeyKind::DbeHiragana
                | ImeKeyKind::DbeSbcsChar
                | ImeKeyKind::DbeDbcsChar
        )
    )
}

/// `is_japanese_ime()` の即時 `true` 更新トリガーを発火すべきか（ADR-093、
/// `runtime/key_pipeline.rs::kp_stage_shadow_ime_toggle` から呼ぶ）。
///
/// `is_synthetic_dbe_ime_hotkey` に加えて **`injected` を除外する**
/// （Opus コードレビュー指摘）: `is_japanese_ime()` は force-ON actuation
/// ゲート `is_eligible_for_ime_force_on()` を含む複数箇所が読むグローバルな
/// belief であり、外部プロセスの `SendInput`（BUG-14 の実例では MS-IME/CTF
/// 自身）を信頼してこれを actuation の根拠に昇格させると、BUG-14
/// （注入イベントをユーザー意図に過剰昇格させた失敗）の別ルートでの
/// 再発になりうるため、物理キー入力のみを対象にする。
#[must_use]
pub const fn should_upgrade_is_japanese_ime(injected: bool, vk_code: VkCode) -> bool {
    !injected && is_synthetic_dbe_ime_hotkey(vk_code)
}

/// `VK_IME_ON`/`VK_IME_OFF`（0x16/0x1A）か。どの IME でも開閉だけに作用し冪等な、静的に確定しているキー。
///
/// `kp_stage_shadow_ime_toggle` はこのキーの静的 `shadow_action` を `is_japanese_ime()` に関係なく採用する
/// （ADR-207）。`is_japanese_ime()` は awase のワーカースレッドの HKL 由来で偽になりうる
/// （既定入力言語が en-US で ja-JP + MS-IME を追加した環境など）うえ、ADR-093 の救済
/// （`should_upgrade_is_japanese_ime`）はこの2キーを対象外にしているため、
/// `keys.ime_detect` の既定（`IMEオン`/`IMEオフ`）を空にしても従来どおり追随させるための条件。
/// 0x19（トグル）・役割由来の F13〜F24・0xF3/0xF4 は含めない。
#[must_use]
pub const fn is_static_idempotent_open_key(vk_code: VkCode) -> bool {
    matches!(vk_code.0, 0x16 | 0x1A)
}

/// 親指キー押下ラッチの識別子（BUG-132）。
///
/// `kb.scanCode` に `LLKHF_EXTENDED` を畳み込む。Left Alt / Right Alt のように raw scan が同一で拡張ビットだけが
/// 異なる別キーを区別するため（scan だけだと片方の KeyUp が他方のラッチを
/// 解除してしまう）。0 は「非ラッチ」の番兵（このリポジトリの `VkCode(0)` 番兵と
/// 同じ規約）で、識別子が 0 になる（scan=0・非拡張）キーは武装しない。
#[must_use]
pub const fn thumb_latch_identity(
    scan: awase::types::ScanCode,
    extended: bool,
) -> awase::types::ScanCode {
    awase::types::ScanCode(scan.0 | if extended { 0x100 } else { 0 })
}

/// 親指キー押下ラッチ（`hook.rs::HookState::left_thumb_down_scan`/
/// `right_thumb_down_scan`）をこの KeyUp で解除してよいか判定する純粋関数
/// （BUG-132）。
///
/// `VK_DBE_*`（`VK_DBE_HIRAGANA`等）を親指キーに割り当てた構成では、
/// Windows が KeyDown と KeyUp で異なる vk を合成する非対称性がある
/// （BUG-131 と同型）。このため解除は vk 一致ではなく、KeyDown 時に記録した
/// 識別子（`thumb_latch_identity`）との一致で判定する。`armed_identity` が
/// 0 なら非ラッチで常に false。呼び出し側は物理（非注入）イベントに限って
/// 呼ぶこと（`hook_callback` の `!is_injected` ブロック内）。
#[must_use]
pub const fn should_release_thumb_latch(
    armed_identity: awase::types::ScanCode,
    keyup_identity: awase::types::ScanCode,
) -> bool {
    armed_identity.0 != 0 && armed_identity.0 == keyup_identity.0
}

/// 物理キー押下の VK 記録（`hook.rs::HookState::physical_down_vk_by_identity`）の
/// 添字。`thumb_latch_identity`（scan + 拡張ビット）を 0..512 に写す。scan=0 や
/// 範囲外は記録しない（`None`、従来どおり VK 単位の判定だけになる）。
#[must_use]
pub const fn physical_identity_slot(scan: awase::types::ScanCode, extended: bool) -> Option<usize> {
    if scan.0 == 0 || scan.0 > 0xFF {
        return None;
    }
    Some(thumb_latch_identity(scan, extended).0 as usize)
}

/// KeyUp で、同じ物理キーの KeyDown 時に記録した VK の「押下中」枠を落とすべきか
/// 判定する純粋関数。
///
/// `VK_DBE_HIRAGANA` の物理キーは Down=0xF2・Up=0xF0 で届く（BUG-131）ため、
/// VK 単位の `physical_key_state` だと 0xF2 の枠が Up で落ちず、2 回目以降の Down が
/// `was_down=true`（自動リピート扱い）になり押下 ID が付かない。`recorded` は Down で
/// 記録した VK（0 = 記録なし）。記録があり Up の VK と異なるときだけ、その VK を返す。
#[must_use]
pub const fn stale_down_vk_on_up(recorded: VkCode, up_vk: VkCode) -> Option<VkCode> {
    if recorded.0 != 0 && recorded.0 != up_vk.0 {
        Some(recorded)
    } else {
        None
    }
}

/// 変換対象外のキー（修飾キー、ファンクションキー等）を判定する
#[must_use]
pub const fn is_passthrough(vk_code: VkCode) -> bool {
    matches!(
        vk_code.0,
        0x10 | 0x11 | 0x12 |
        0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5 |
        0x5B | 0x5C |
        0x14 |
        0x1B |
        0x70..=0x87 |
        0x21..=0x28 |
        0x2D | 0x2E |
        0x90 | 0x91 |
        0x2C | 0x13 |
        0x09 |
        0x60..=0x6F |
        0xAD..=0xB7 |
        0xA6..=0xAC |
        0x5D |
        0x5E | 0x5F |
        // VK_PACKET: 他アプリの KEYEVENTF_UNICODE 注入。scanCode は物理位置でなく文字なので、
        // 位置表で引くと ASCII 文字(U+0020〜0035 等)が NICOLA の Char になる(ADR-253)。
        0xE7
    )
}

/// IME 制御キーかどうかを判定する。
#[must_use]
pub const fn is_ime_control(vk_code: VkCode) -> bool {
    matches!(vk_code.0, 0x15 | 0x16 | 0x17 | 0x19 | 0x1A | 0xE5)
}

/// ADR-192の状態依存判定対象のうち、実キーボードに存在してユーザーが押せるIMEモードキーか。
/// `VK_IME_ON`/`VK_IME_OFF`は合成送出用で物理キーではないため含めない。
#[must_use]
pub const fn is_physical_ime_mode_key(vk_code: VkCode) -> bool {
    matches!(vk_code.0, 0x19 | 0x1C | 0x1D | 0xF3 | 0xF4)
}

/// IME コンテキストキーかどうかを判定する。
#[must_use]
pub const fn is_ime_context(vk_code: VkCode) -> bool {
    matches!(
        vk_code.0,
        0x15 | 0x16 | 0x17 | 0x19 | 0x1A | 0x1C | 0x1D | 0xE5
    )
}

/// VK コードから修飾キー種別を返す（汎用 + 左右別）。
///
/// VK_SHIFT / VK_LSHIFT / VK_RSHIFT 等の左右別バリアントを全て吸収する。
#[must_use]
pub const fn classify_modifier(vk: VkCode) -> Option<ModifierKey> {
    match vk.0 {
        0x10 | 0xA0 | 0xA1 => Some(ModifierKey::Shift),
        0x11 | 0xA2 | 0xA3 => Some(ModifierKey::Ctrl),
        0x12 | 0xA4 | 0xA5 => Some(ModifierKey::Alt),
        0x5B | 0x5C => Some(ModifierKey::Meta),
        _ => None,
    }
}

/// Shift 以外の修飾キー（Ctrl/Alt/Win）かどうかを判定する。
///
/// これらのキーは NICOLA 処理に関与しないため、Engine をバイパスして
/// 常に OS に直接渡す。KeyDown/KeyUp ペアの保証により Ctrl スタックを防止する。
#[must_use]
pub const fn is_non_shift_modifier(vk: VkCode) -> bool {
    matches!(
        vk.0,
        0x11 | 0xA2 | 0xA3  // VK_CONTROL, VK_LCONTROL, VK_RCONTROL
        | 0x12 | 0xA4 | 0xA5  // VK_MENU, VK_LMENU, VK_RMENU
        | 0x5B | 0x5C // VK_LWIN, VK_RWIN
    )
}

/// Ctrl 系のいずれか（VK_CONTROL / VK_LCONTROL / VK_RCONTROL）かどうかを判定する。
#[must_use]
pub const fn is_ctrl_variant(vk: VkCode) -> bool {
    matches!(vk.0, 0x11 | 0xA2 | 0xA3)
}

/// composition を確定／キャンセルするキー（Space / Enter / Escape）かどうかを判定する。
///
/// これらの KeyDown は IME composition を消費し終わらせるため、TSF
/// warm/cold 状態管理上の特別扱いが必要（mark_cold + eager warmup）。
#[must_use]
pub const fn is_composition_confirm_key(vk: VkCode) -> bool {
    matches!(vk.0, 0x20 | 0x0D | 0x1B) // VK_SPACE, VK_RETURN, VK_ESCAPE
}

/// 修飾キー（Ctrl/Alt）が押されていない単独文字キーかどうかを判定する。
#[must_use]
pub fn is_modifier_free_char(vk_code: VkCode, os_modifier_held: bool) -> bool {
    !is_ime_control(vk_code)
        && !is_passthrough(vk_code)
        && vk_code != VkCode(0x1C)
        && vk_code != VkCode(0x1D)
        && vk_code != VkCode(0x08)
        && !os_modifier_held
}

/// Windows VK 分類メソッドを `VkCode` にメソッドとして追加する拡張トレイト。
#[expect(clippy::wrong_self_convention)]
pub trait VkCodeExt {
    fn is_passthrough(self) -> bool;
    fn is_ime_control(self) -> bool;
    fn is_ime_context(self) -> bool;
    fn is_non_shift_modifier(self) -> bool;
    fn is_ctrl_variant(self) -> bool;
    fn is_composition_confirm_key(self) -> bool;
    fn is_modifier_free_char(self, os_modifier_held: bool) -> bool;
    fn may_change_ime(self) -> bool;
    fn is_ime_mode_key_for_ime(self) -> bool;
    fn classify_modifier(self) -> Option<ModifierKey>;
    fn ime_kind(self) -> Option<ImeKeyKind>;
    fn to_pos(self) -> Option<awase::scanmap::PhysicalPos>;
    /// キー名（"VK_A" 等）から VkCode を解決する。
    fn from_name(name: &str) -> Option<Self>
    where
        Self: Sized;
}

impl VkCodeExt for VkCode {
    fn is_passthrough(self) -> bool {
        is_passthrough(self)
    }
    fn is_ime_control(self) -> bool {
        is_ime_control(self)
    }
    fn is_ime_context(self) -> bool {
        is_ime_context(self)
    }
    fn is_non_shift_modifier(self) -> bool {
        is_non_shift_modifier(self)
    }
    fn is_ctrl_variant(self) -> bool {
        is_ctrl_variant(self)
    }
    fn is_composition_confirm_key(self) -> bool {
        is_composition_confirm_key(self)
    }
    fn is_modifier_free_char(self, held: bool) -> bool {
        is_modifier_free_char(self, held)
    }
    fn may_change_ime(self) -> bool {
        may_change_ime(self)
    }
    fn is_ime_mode_key_for_ime(self) -> bool {
        is_ime_mode_key_for_ime(self)
    }
    fn classify_modifier(self) -> Option<ModifierKey> {
        classify_modifier(self)
    }
    fn ime_kind(self) -> Option<ImeKeyKind> {
        ImeKeyKind::from_vk(self)
    }
    fn to_pos(self) -> Option<awase::scanmap::PhysicalPos> {
        vk_to_pos(self)
    }
    fn from_name(name: &str) -> Option<Self> {
        // 最初に `canonical_key_text`（空白除去 → ASCII 大文字化 → 先頭 `VK_` 除去）を通し、
        // 正規化した名前で引く。表のキーは正規化した形で書く（`VK_A` → `"A"`、
        // `ImeOn` → `"IMEON"`、`IMEオン` → `"IMEオン"`、`VK_OEM_1` → `"OEM_1"`）。
        // コアの検証（`awase::key_text::key_identity`）と規則が同じになる（ADR-201 決定1）。
        // `"Left Alt"`/`"Right Alt"` は VK 名ではないのでここには入れない
        // （`resolve_thumb_key` が目印として先に処理する）。
        let canonical = awase::key_text::canonical_key_text(name);
        KEY_TABLE
            .iter()
            .find(|e| e.matches(&canonical))
            .map(|e| Self(e.vk))
    }
}

// ── キー名解決（config パース用）──

/// 組み合わせ文字列(`"Ctrl+Shift+F12"`)を修飾キーと主キーの文字列に分解した結果。
/// [`interpret_combo`] の戻り値。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComboText<'a> {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// 主キー(最後のトークン、前後の空白除去済み)。名前の解決はしない。
    pub main: &'a str,
    /// 修飾キーの位置に `Ctrl`/`Control`/`Shift`/`Alt` 以外のトークンがあった。
    pub has_unknown_modifier: bool,
}

/// 組み合わせ文字列の**修飾キー解釈の唯一の入口**(ADR-201 決定1)。
///
/// 区切りは `awase::key_text::split_combo`(コアの検証と共通)。修飾キー名は
/// `from_name` と同じく ASCII の大文字小文字を区別しない。`parse_key_combo`・
/// `parse_hotkey`・設定 GUI の `parse_combo_str` がすべてこれを使う(片方の読み手だけが
/// 寛容だと、手書きの `"ctrl+J"` が実行時には効くのに GUI で開いて保存すると Ctrl が落ちる)。
#[must_use]
pub fn interpret_combo(s: &str) -> ComboText<'_> {
    let (mods, main) = awase::key_text::split_combo(s);
    let mut out = ComboText {
        ctrl: false,
        shift: false,
        alt: false,
        main,
        has_unknown_modifier: false,
    };
    for m in mods {
        match m.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => out.ctrl = true,
            "SHIFT" => out.shift = true,
            "ALT" => out.alt = true,
            _ => out.has_unknown_modifier = true,
        }
    }
    out
}

/// キーコンボ文字列をパースする
#[must_use]
pub fn parse_key_combo(s: &str) -> Option<awase::config::ParsedKeyCombo> {
    let c = interpret_combo(s);
    if c.has_unknown_modifier {
        return None;
    }
    let vk = VkCode::from_name(c.main)?;

    Some(awase::config::ParsedKeyCombo {
        ctrl: c.ctrl,
        shift: c.shift,
        alt: c.alt,
        vk,
    })
}

/// `Ctrl+漢字`・`Shift+漢字` のコンボを、JIS キーボードの「半角/全角」キーにも一致させる（issue #986）。
///
/// 物理の 0x19（`VK_KANJI`）は JIS 配列では Alt+半角/全角 として届く。Ctrl・Shift を付けた半角/全角は、
/// IME が動いていると 0xF3/0xF4（押すたびに交互）で届くので、`Ctrl+VK_KANJI` は照合（VK の完全一致）に
/// 一度も一致しなかった。Ctrl か Shift を付け、Alt を付けない `VK_KANJI` のコンボには、同じ修飾の
/// 0xF3・0xF4 の組を足す。修飾なしと Alt 付きは物理のとおり一致するので足さない（修飾なしの半角/全角は
/// IME の開閉キーで、shadow toggle が追う。ADR-199 決定15）。
#[must_use]
pub fn with_hankaku_zenkaku_aliases(
    combo: awase::config::ParsedKeyCombo,
) -> Vec<awase::config::ParsedKeyCombo> {
    if combo.vk != VK_KANJI || combo.alt || !(combo.ctrl || combo.shift) {
        return vec![combo];
    }
    vec![
        combo,
        awase::config::ParsedKeyCombo {
            vk: VK_DBE_SBCSCHAR,
            ..combo
        },
        awase::config::ParsedKeyCombo {
            vk: VK_DBE_DBCSCHAR,
            ..combo
        },
    ]
}

/// Windows VK コードから物理キー位置（JIS キーボード）へのマッピング。
///
/// NICOLA 配列で使用する文字キー（数字行・Q行・A行・Z行）のみを対象とする。
/// 親指キー（変換・無変換・スペース等）は含まない。
///
/// 実装は `awase-vkmap` crate に切り出し済み（2026-08-24、design doc §7.1）。
/// `awaza`（別リポジトリのTSF実装）が `awase-windows` 一式の重い依存を
/// 引き込まずにこの表だけを再利用できるようにするため。ここでは
/// `VkCode::to_pos` から使うために取り込むだけで、re-exportはしない。
use awase_vkmap::vk_to_pos;

// ── 文字→VK 変換テーブル（output/resolve.rs から移動）───────────────────────

/// ASCII 文字を対応する VK コードに変換する。
///
/// 英数字に加え、`build_symbol_to_vk` の「半角 ASCII 記号」節にある記号を
/// すべて含む（2026-08-05 ユーザー報告: Shift 付き記号 `！` の cold-start
/// 半角化修正で拡張。`docs/known-bugs.md` BUG-47 参照）。
///
/// 呼び出し元は `output/`（windows-gated）のみのため、非 Windows では未使用になる。
#[cfg_attr(not(windows), allow(dead_code))]
#[must_use]
pub const fn ascii_to_vk(ch: char) -> Option<(VkCode, bool)> {
    match ch {
        'a'..='z' => Some((VkCode(0x41 + (ch as u16 - 'a' as u16)), false)),
        'A'..='Z' => Some((VkCode(0x41 + (ch as u16 - 'A' as u16)), true)),
        '0'..='9' => Some((VkCode(0x30 + (ch as u16 - '0' as u16)), false)),
        '-' => Some((VkCode(0xBD), false)),
        '.' => Some((VkCode(0xBE), false)),
        ',' => Some((VkCode(0xBC), false)),
        '/' => Some((VkCode(0xBF), false)),
        '[' => Some((VkCode(0xDB), false)),
        ']' => Some((VkCode(0xDD), false)),
        ';' => Some((VkCode(0xBB), false)),
        ':' => Some((VkCode(0xBA), false)),
        '@' => Some((VkCode(0xC0), false)),
        '^' => Some((VkCode(0xDE), false)),
        '\\' => Some((VkCode(0xE2), false)),
        '!' => Some((VkCode(0x31), true)),
        '"' => Some((VkCode(0x32), true)),
        '#' => Some((VkCode(0x33), true)),
        '$' => Some((VkCode(0x34), true)),
        '%' => Some((VkCode(0x35), true)),
        '&' => Some((VkCode(0x36), true)),
        '\'' => Some((VkCode(0x37), true)),
        '(' => Some((VkCode(0x38), true)),
        ')' => Some((VkCode(0x39), true)),
        '?' => Some((VkCode(0xBF), true)),
        '=' => Some((VkCode(0xBD), true)),
        '+' => Some((VkCode(0xBB), true)),
        '*' => Some((VkCode(0xBA), true)),
        '<' => Some((VkCode(0xBC), true)),
        '>' => Some((VkCode(0xBE), true)),
        '_' => Some((VkCode(0xE2), true)),
        '{' => Some((VkCode(0xDB), true)),
        '}' => Some((VkCode(0xDD), true)),
        '|' => Some((VkCode(0xDC), true)),
        '~' => Some((VkCode(0xDE), true)),
        '`' => Some((VkCode(0xC0), true)),
        _ => None,
    }
}

/// `ascii_to_vk` の逆写像。`(vk, needs_shift)` が単一 ASCII キーストロークで
/// 表現できる場合のみ `Some` を返す。
///
/// 不変条件: `vk_pair_to_ascii(v, s) == Some(c)` ⇒ `ascii_to_vk(c) == Some((v, s))`
/// （`vk_pair_to_ascii_roundtrips_with_ascii_to_vk` テストで固定）。
///
/// `symbol_to_vk`（`build_symbol_to_vk`）が生成する記号 VK は、Shift 付き記号
/// （`？`/`！`/`～` 等）も含めすべてこの関数でカバーする（2026-08-05 修正、
/// `docs/known-bugs.md` BUG-47 参照。修正前は Shift 付きが `needs_shift` の
/// 一律ガードで弾かれ、対応する半角 ASCII 記号が無い扱いになっていた）。
/// 英大文字（`A`..`Z`, Shift 付き）は `ascii_to_vk` 側には存在するが、
/// `build_symbol_to_vk` に該当エントリが無く本バグの対象外のためこの関数では
/// 未対応のまま（`vk` は `(0x41..=0x5A, false)` の非 Shift 判定のみ持つ）。
///
/// 呼び出し元は `output/`（windows-gated）のみのため、非 Windows では未使用になる。
#[cfg_attr(not(windows), allow(dead_code))]
#[must_use]
pub const fn vk_pair_to_ascii(vk: VkCode, needs_shift: bool) -> Option<char> {
    match (vk.0, needs_shift) {
        (0x41..=0x5A, false) => Some((b'a' + (vk.0 - 0x41) as u8) as char),
        (0x30..=0x39, false) => Some((b'0' + (vk.0 - 0x30) as u8) as char),
        (0xBD, false) => Some('-'),
        (0xBE, false) => Some('.'),
        (0xBC, false) => Some(','),
        (0xBF, false) => Some('/'),
        (0xDB, false) => Some('['),
        (0xDD, false) => Some(']'),
        (0xBB, false) => Some(';'),
        (0xBA, false) => Some(':'),
        (0xC0, false) => Some('@'),
        (0xDE, false) => Some('^'),
        (0xE2, false) => Some('\\'),
        (0x31, true) => Some('!'),
        (0x32, true) => Some('"'),
        (0x33, true) => Some('#'),
        (0x34, true) => Some('$'),
        (0x35, true) => Some('%'),
        (0x36, true) => Some('&'),
        (0x37, true) => Some('\''),
        (0x38, true) => Some('('),
        (0x39, true) => Some(')'),
        (0xBF, true) => Some('?'),
        (0xBD, true) => Some('='),
        (0xBB, true) => Some('+'),
        (0xBA, true) => Some('*'),
        (0xBC, true) => Some('<'),
        (0xBE, true) => Some('>'),
        (0xE2, true) => Some('_'),
        (0xDB, true) => Some('{'),
        (0xDD, true) => Some('}'),
        (0xDC, true) => Some('|'),
        (0xDE, true) => Some('~'),
        (0xC0, true) => Some('`'),
        _ => None,
    }
}

/// 記号の VK マッピング（文字 → (VK コード, Shift 必要)）
///
/// JIS キーボード + IME ひらがなモード前提。
/// IME が有効な状態でこれらのキーストロークを送ると、
/// 対応する全角記号が入力される。
///
/// 呼び出し元は `output/`（windows-gated）のみのため、非 Windows では未使用になる。
#[cfg_attr(not(windows), allow(dead_code))]
#[must_use]
pub fn build_symbol_to_vk() -> HashMap<char, (VkCode, bool)> {
    let entries: &[(char, u16, bool)] = &[
        // 句読点・括弧
        ('、', 0xBC, false), // , (VK_OEM_COMMA)
        ('。', 0xBE, false), // . (VK_OEM_PERIOD)
        ('・', 0xBF, false), // / (VK_OEM_2)
        ('「', 0xDB, false), // [ (VK_OEM_4)
        ('」', 0xDD, false), // ] (VK_OEM_6)
        // '［'（全角角括弧）・'￥'（全角円マーク）は意図的に未登録。
        // VK_OEM_4/VK_OEM_6（0xDB/0xDD）をそのまま送るとIMEが「「」/「」」
        // （和字括弧）へ変換してしまい、全角の［／］にはならない（'－'の
        // コメント参照、同じくIME側の変換規則により送信VKと出力文字が
        // 一致しない例外）。symbol_to_vk に無い文字は resolve_char が
        // Unicode 直接注入にフォールバックするため、そちらで正しく
        // ［／］／￥ を出す（layout/nicola_keytop.yab・layout/nicola_f.yab
        // で既にこの経路を使用、2026-08-31 Opusレビューで経路を確認済み）。
        // 長音・記号
        ('ー', 0xBD, false), // - (VK_OEM_MINUS)
        ('～', 0xDE, true),  // Shift+^ (VK_OEM_7, JIS)
        // 全角 ASCII 記号
        ('？', 0xBF, true),  // Shift+/
        ('！', 0x31, true),  // Shift+1
        ('＃', 0x33, true),  // Shift+3
        ('＄', 0x34, true),  // Shift+4
        ('％', 0x35, true),  // Shift+5
        ('＆', 0x36, true),  // Shift+6
        ('（', 0x38, true),  // Shift+8
        ('）', 0x39, true),  // Shift+9
        ('＝', 0xBD, true),  // Shift+- (JIS: =)
        ('＋', 0xBB, true),  // Shift+; (VK_OEM_PLUS, JIS: +)
        ('＊', 0xBA, true),  // Shift+: (VK_OEM_1, JIS: *)
        ('＜', 0xBC, true),  // Shift+,
        ('＞', 0xBE, true),  // Shift+.
        ('＠', 0xC0, false), // @ (VK_OEM_3, JIS)
        ('｛', 0xDB, true),  // Shift+[
        ('｝', 0xDD, true),  // Shift+]
        ('＿', 0xE2, true),  // Shift+＼ (JIS: _)
        ('｜', 0xDC, true),  // Shift+¥ (JIS: |)
        ('"', 0x32, true),   // Shift+2 (JIS: ")
        ('＂', 0x32, true),  // 全角" → Shift+2
        ('；', 0xBB, false), // ; (VK_OEM_PLUS, JIS: ;)
        ('：', 0xBA, false), // : (VK_OEM_1, JIS: :)
        // '－'(全角ハイフンマイナス) は意図的に未登録。VK_OEM_MINUS は IME の
        // ローマ字かな変換で長音「ー」に特別変換されるため、同じキーを送ると
        // 「－」ではなく「ー」が出力される（'ー' エントリ参照）。他の記号と違い
        // 「半角キー→IMEが全角に変換」という一般則が通用しない例外。
        // symbol_to_vk に無い文字は resolve_char が Unicode 直接注入にフォール
        // バックするため、そちらで正しく「－」を出す。
        // '／'(全角スラッシュ) は意図的に未登録(BUG-236)。'・' と同じ VK_OEM_2 に
        // 載せると、どちらを送っても IME の記号の設定(「」・ / 「」／ 等)が出力を
        // 決め、配列で打ち分けられない。'・' を IME の既定の出力(MS-IME・GJI)として
        // VK に残し、'／' は resolve_char の Unicode 直接注入に任せる('［'・'－' と同じ扱い)。
        ('＾', 0xDE, false), // ^ (VK_OEM_7, JIS)
        ('｀', 0xC0, true),  // Shift+@ (JIS: `)
        ('＇', 0x37, true),  // Shift+7 (JIS: ')
        ('＼', 0xE2, false), // ＼ (VK_OEM_102, JIS)
        // 全角数字
        ('０', 0x30, false),
        ('１', 0x31, false),
        ('２', 0x32, false),
        ('３', 0x33, false),
        ('４', 0x34, false),
        ('５', 0x35, false),
        ('６', 0x36, false),
        ('７', 0x37, false),
        ('８', 0x38, false),
        ('９', 0x39, false),
        // 半角数字
        ('0', 0x30, false),
        ('1', 0x31, false),
        ('2', 0x32, false),
        ('3', 0x33, false),
        ('4', 0x34, false),
        ('5', 0x35, false),
        ('6', 0x36, false),
        ('7', 0x37, false),
        ('8', 0x38, false),
        ('9', 0x39, false),
        // 半角 ASCII 記号
        ('!', 0x31, true),  // Shift+1
        ('"', 0x32, true),  // Shift+2 (JIS)
        ('#', 0x33, true),  // Shift+3
        ('$', 0x34, true),  // Shift+4
        ('%', 0x35, true),  // Shift+5
        ('&', 0x36, true),  // Shift+6
        ('\'', 0x37, true), // Shift+7 (JIS)
        ('(', 0x38, true),  // Shift+8
        (')', 0x39, true),  // Shift+9
        ('?', 0xBF, true),  // Shift+/
        ('-', 0xBD, false),
        ('=', 0xBD, true), // Shift+- (JIS)
        ('.', 0xBE, false),
        (',', 0xBC, false),
        ('/', 0xBF, false),
        ('[', 0xDB, false),
        (']', 0xDD, false),
        (';', 0xBB, false),  // JIS: ;
        (':', 0xBA, false),  // JIS: :
        ('+', 0xBB, true),   // Shift+; (JIS)
        ('*', 0xBA, true),   // Shift+: (JIS)
        ('<', 0xBC, true),   // Shift+,
        ('>', 0xBE, true),   // Shift+.
        ('@', 0xC0, false),  // JIS: @
        ('^', 0xDE, false),  // JIS: ^
        ('_', 0xE2, true),   // Shift+＼ (JIS)
        ('{', 0xDB, true),   // Shift+[
        ('}', 0xDD, true),   // Shift+]
        ('|', 0xDC, true),   // Shift+¥ (JIS)
        ('~', 0xDE, true),   // Shift+^ (JIS)
        ('`', 0xC0, true),   // Shift+@ (JIS)
        ('\\', 0xE2, false), // JIS: ＼
    ];
    entries
        .iter()
        .map(|&(ch, vk, shift)| (ch, (VkCode(vk), shift)))
        .collect()
}

#[cfg(test)]
mod tests {

    #[test]
    fn ctrl_or_shift_kanji_combo_also_matches_hankaku_zenkaku() {
        let c = |ctrl, shift, alt, vk| awase::config::ParsedKeyCombo {
            ctrl,
            shift,
            alt,
            vk,
        };
        // Ctrl / Shift / Ctrl+Shift 付きの漢字は 0xF3・0xF4 にも一致させる。
        for (ctrl, shift) in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                super::with_hankaku_zenkaku_aliases(c(ctrl, shift, false, super::VK_KANJI)),
                vec![
                    c(ctrl, shift, false, super::VK_KANJI),
                    c(ctrl, shift, false, super::VK_DBE_SBCSCHAR),
                    c(ctrl, shift, false, super::VK_DBE_DBCSCHAR),
                ]
            );
        }
        // 修飾なし・Alt 付きの漢字と、漢字以外は変えない。
        for combo in [
            c(false, false, false, super::VK_KANJI),
            c(false, false, true, super::VK_KANJI),
            c(true, false, true, super::VK_KANJI),
            c(true, false, false, super::VK_CONVERT),
        ] {
            assert_eq!(super::with_hankaku_zenkaku_aliases(combo), vec![combo]);
        }
    }

    #[test]
    fn reinject_keeps_scan_code_only_for_ime_mode_keys() {
        // かな(0xF2)・英数(0xF0)・半角/全角(0xF4)・無変換・変換は元のscanを保つ。
        assert_eq!(reinject_scan_code(VkCode(0xF2), 0x70), 0x70);
        assert_eq!(reinject_scan_code(VkCode(0xF0), 0x3A), 0x3A);
        assert_eq!(reinject_scan_code(VkCode(0xF4), 0x29), 0x29);
        assert_eq!(reinject_scan_code(VkCode(0x1D), 0x7B), 0x7B);
        assert_eq!(reinject_scan_code(VkCode(0x1C), 0x79), 0x79);
        // 通常キー・拡張キー（矢印: VK_LEFT=0x25）は従来どおり0。
        assert_eq!(reinject_scan_code(VkCode(0x41), 0x1E), 0);
        assert_eq!(reinject_scan_code(VkCode(0x25), 0x4B), 0);
    }

    #[test]
    fn vk_packet_is_passthrough_so_its_char_scan_is_not_looked_up_as_a_position() {
        assert!(super::is_passthrough(VkCode(0xE7)));
        assert!(!super::is_passthrough(VkCode(0x41)));
    }

    #[test]
    fn reinject_key_spec_sends_vk_packet_as_unicode_and_others_unchanged() {
        // VK_PACKET(0xE7): 文字は wScan、wVk=0、UNICODE(+KEYUP)。「音」=U+97F3。
        assert_eq!(
            reinject_key_spec(VkCode(0xE7), 0x97F3, false, false),
            (0, 0x97F3, 0x0004)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0xE7), 0x97F3, false, true),
            (0, 0x97F3, 0x0006)
        );
        // サロゲートの片方も wScan にそのまま載せる。
        assert_eq!(
            reinject_key_spec(VkCode(0xE7), 0xD83D, false, false),
            (0, 0xD83D, 0x0004)
        );
        // 通常キーは従来どおり（wScan=0・UNICODE無し）。
        assert_eq!(
            reinject_key_spec(VkCode(0x41), 0x1E, false, false),
            (0x41, 0, 0)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x41), 0x1E, false, true),
            (0x41, 0, 0x0002)
        );
        // IMEモードキーは scan を保つ。
        assert_eq!(
            reinject_key_spec(VkCode(0xF2), 0x70, false, true),
            (0xF2, 0x70, 0x0002)
        );
    }

    /// BUG-238（issue #943）: 拡張キーは元の scan と `KEYEVENTF_EXTENDEDKEY`(0x0001) で送り直す。
    /// report 01M8994SDTG1AX2T7QJZKJ1WER の seq 3817/3818 では物理 ↑（vk 0x26・scan 0x48・拡張）が
    /// `vk 0x26, scan 0` で送り直され、Tera Term でテンキー8として届いた。
    #[test]
    fn reinject_key_spec_keeps_extended_key_scan_and_flag() {
        // ↑（VK_UP・scan 0x48・拡張）: scan を保ち EXTENDEDKEY を付ける。
        assert_eq!(
            reinject_key_spec(VkCode(0x26), 0x48, true, false),
            (0x26, 0x48, 0x0001)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x26), 0x48, true, true),
            (0x26, 0x48, 0x0003)
        );
        // ←→↓ と Del（VK_DELETE・scan 0x53・拡張）。
        assert_eq!(
            reinject_key_spec(VkCode(0x25), 0x4B, true, false),
            (0x25, 0x4B, 0x0001)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x27), 0x4D, true, false),
            (0x27, 0x4D, 0x0001)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x28), 0x50, true, false),
            (0x28, 0x50, 0x0001)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x2E), 0x53, true, true),
            (0x2E, 0x53, 0x0003)
        );
        // テンキー8（NumLock ON: VK_NUMPAD8、NumLock OFF: VK_UP。どちらも scan 0x48・非拡張）は従来どおり
        // scan 0・印無し（拡張の印を付けない＝矢印に化けさせない）。
        assert_eq!(
            reinject_key_spec(VkCode(0x68), 0x48, false, false),
            (0x68, 0, 0)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x26), 0x48, false, false),
            (0x26, 0, 0)
        );
        // IME モードキーは拡張の印に関わらず従来どおり（scan を保ち、EXTENDEDKEY は付けない。BUG-154）。
        assert_eq!(
            reinject_key_spec(VkCode(0xF2), 0x70, true, false),
            (0xF2, 0x70, 0)
        );
        assert_eq!(
            reinject_key_spec(VkCode(0x1C), 0x79, true, true),
            (0x1C, 0x79, 0x0002)
        );
        // 拡張の印付きで scan に SCANCODE_SIMULATED(0x200) が立っていても、wScan は下位 8 ビットだけ
        // （報告 01M8MZC363ZJZGM7NANT4704EV の偽の Shift: vk 160・scan 0x22A）。
        assert_eq!(
            reinject_key_spec(VkCode(0xA0), 0x22A, true, false),
            (0xA0, 0x2A, 0x0001)
        );
        // VK_PACKET は拡張の印に関わらず UNICODE（ADR-253）。
        assert_eq!(
            reinject_key_spec(VkCode(0xE7), 0x97F3, true, false),
            (0, 0x97F3, 0x0004)
        );
    }

    use super::{
        ascii_to_vk, build_symbol_to_vk, interpret_combo, is_ime_mode_key_for_ime,
        is_static_idempotent_open_key, is_synthetic_dbe_ime_hotkey, may_change_ime,
        parse_key_combo, physical_identity_slot, reinject_key_spec, reinject_scan_code,
        should_release_thumb_latch, should_upgrade_is_japanese_ime, stale_down_vk_on_up,
        thumb_latch_identity, vk_may_mutate_conv, vk_pair_to_ascii, ImeKeyKind, VkCode, VkCodeExt,
        VK_A, VK_IME_OFF, VK_IME_ON, VK_LEFT, VK_RETURN, VK_SPACE, VK_UP,
    };
    use awase::types::ScanCode;

    /// `vk_pair_to_ascii` は `ascii_to_vk` の厳密な逆写像である
    /// （2026-08-03 ユーザー報告 BUG-47: 句読点「。」「、」・長音「ー」が
    /// 半角化する修正の前提となる不変条件。VK 0x00-0xFF × shift 2値を全網羅）。
    #[test]
    fn vk_pair_to_ascii_roundtrips_with_ascii_to_vk() {
        for raw in 0x00u16..=0xFF {
            for needs_shift in [false, true] {
                let vk = VkCode(raw);
                if let Some(ch) = vk_pair_to_ascii(vk, needs_shift) {
                    assert_eq!(
                        ascii_to_vk(ch),
                        Some((vk, needs_shift)),
                        "vk_pair_to_ascii(0x{raw:02X}, {needs_shift}) = Some({ch:?}) だが \
                         ascii_to_vk({ch:?}) が往復しない"
                    );
                }
            }
        }
    }

    /// 本当に未対応な VK（英大文字の Shift 付き、F1、Backspace）は引き続き None。
    /// 2026-08-05 修正前は shift 付きを一律 None にしていたが、その前提は
    /// もう成り立たない（下記 `vk_pair_to_ascii_covers_shift_symbols` 参照）ため、
    /// 「shift は常に None」ではなく「未対応 VK は None」の形に修正した。
    #[test]
    fn vk_pair_to_ascii_rejects_unmapped_vks() {
        assert_eq!(vk_pair_to_ascii(VkCode(0x41), true), None); // 'A' (Shift+A、対象外)
        assert_eq!(vk_pair_to_ascii(VkCode(0x70), false), None); // VK_F1
        assert_eq!(vk_pair_to_ascii(VkCode(0x70), true), None); // VK_F1 + Shift
        assert_eq!(vk_pair_to_ascii(VkCode(0x08), false), None); // VK_BACK
    }

    /// 今回のユーザー報告3文字（。→VK_OEM_PERIOD、、→VK_OEM_COMMA、ー→VK_OEM_MINUS）
    /// が正しく ASCII へ解決できることを明示的に固定する。
    #[test]
    fn vk_pair_to_ascii_covers_reported_symbols() {
        assert_eq!(vk_pair_to_ascii(VkCode(0xBE), false), Some('.')); // 。
        assert_eq!(vk_pair_to_ascii(VkCode(0xBC), false), Some(',')); // 、
        assert_eq!(vk_pair_to_ascii(VkCode(0xBD), false), Some('-')); // ー
    }

    /// 2026-08-05 ユーザー報告（「！」が半角化する）で追加した Shift 付き記号の
    /// 代表例。`docs/known-bugs.md` BUG-47 の「未対応」節で名指しされていた
    /// `？`/`！`/`～` を明示的に固定する。
    #[test]
    fn vk_pair_to_ascii_covers_shift_symbols() {
        assert_eq!(vk_pair_to_ascii(VkCode(0x31), true), Some('!')); // ！
        assert_eq!(vk_pair_to_ascii(VkCode(0xBF), true), Some('?')); // ？
        assert_eq!(vk_pair_to_ascii(VkCode(0xDE), true), Some('~')); // ～
    }

    /// ドリフト防止: `build_symbol_to_vk` に載っている `(VkCode, needs_shift)` は
    /// すべて `vk_pair_to_ascii` が `Some` を返す（＝cold-start保護つきの romaji
    /// 経路に合流できる）ことを固定する。「記号が cold-start 保護の外に取り残され
    /// ていないか」を直接検証する（値の重複は許容: `！`/`!` 等は同じペアを共有する
    /// ため、キーの文字ではなく値のペアを走査する）。
    #[test]
    fn vk_pair_to_ascii_covers_every_build_symbol_to_vk_pair() {
        for (vk, needs_shift) in build_symbol_to_vk().into_values() {
            assert!(
                vk_pair_to_ascii(vk, needs_shift).is_some(),
                "build_symbol_to_vk に (VK 0x{:02X}, shift={needs_shift}) があるのに \
                 vk_pair_to_ascii が None を返す → cold-start 保護経路に合流できない",
                vk.0
            );
        }
    }

    // ── ADR-093: is_synthetic_dbe_ime_hotkey ──

    /// 対象の5 VK（0xF0-0xF4）は全て true。
    #[test]
    fn is_synthetic_dbe_ime_hotkey_true_for_all_five_synthetic_codes() {
        for raw in 0xF0u16..=0xF4 {
            assert!(
                is_synthetic_dbe_ime_hotkey(VkCode(raw)),
                "0x{raw:02X} は5 VK(ALPHANUMERIC/KATAKANA/HIRAGANA/SBCSCHAR/DBCSCHAR)の \
                 いずれかのはずだが false だった"
            );
        }
    }

    /// `VK_DBE_ROMAN`/`NOROMAN`（0xF5/0xF6）は `may_change_ime` には含まれるが、
    /// IME open 状態を変えないため `is_synthetic_dbe_ime_hotkey` には含めない
    /// （ADR-093、`ImeKeyKind` から除外されている理由と同じ）。
    #[test]
    fn is_synthetic_dbe_ime_hotkey_false_for_roman_noroman() {
        assert!(!is_synthetic_dbe_ime_hotkey(VkCode(0xF5)));
        assert!(!is_synthetic_dbe_ime_hotkey(VkCode(0xF6)));
    }

    /// `VK_KANA`/`VK_IME_ON`/`VK_JUNJA`/`VK_KANJI`/`VK_IME_OFF`（0x15-0x1A）は
    /// `ImeKeyKind` には含まれる（`shadow_effect` を持つ）が、通常の物理/仮想
    /// キーであり IME 専用の合成コードではないため対象外（ADR-093）。
    #[test]
    fn is_synthetic_dbe_ime_hotkey_false_for_non_synthetic_ime_key_kind_variants() {
        for vk in [0x15u16, 0x16, 0x17, 0x19, 0x1A] {
            assert!(
                ImeKeyKind::from_vk(VkCode(vk)).is_some(),
                "0x{vk:02X} は ImeKeyKind に分類されるはず(前提条件)"
            );
            assert!(
                !is_synthetic_dbe_ime_hotkey(VkCode(vk)),
                "0x{vk:02X} は合成コードではないので false のはず"
            );
        }
    }

    /// 通常の文字キー・未分類の VK は false。
    #[test]
    fn is_synthetic_dbe_ime_hotkey_false_for_unrelated_vk() {
        assert!(!is_synthetic_dbe_ime_hotkey(VkCode(0x41))); // 'A'
        assert!(!is_synthetic_dbe_ime_hotkey(VkCode(0xEF))); // 0xF0 の直前
        assert!(!is_synthetic_dbe_ime_hotkey(VkCode(0xFC))); // VK_NONAME
    }

    // ── BUG-34 横展開 Step0-a: vk_may_mutate_conv ──

    /// VK_KANA・VK_CONVERT・VK_DBE_ALPHANUMERIC〜NOROMAN(0xF0-0xF6)は
    /// conv ワードを変えるため true。
    #[test]
    fn vk_may_mutate_conv_true_for_kana_convert_and_all_dbe_mode_keys() {
        assert!(vk_may_mutate_conv(VkCode(0x15)), "VK_KANA");
        assert!(vk_may_mutate_conv(VkCode(0x1C)), "VK_CONVERT");
        for raw in 0xF0u16..=0xF6 {
            assert!(
                vk_may_mutate_conv(VkCode(raw)),
                "0x{raw:02X} は VK_DBE_ALPHANUMERIC..=NOROMAN の範囲のはず"
            );
        }
    }

    /// VK_IME_ON/OFF・VK_KANJI は開閉のみを切り替え conv ワードには触れないため false。
    /// `send_ime_mode_key` がこれらと VK_DBE_* の両方を送る唯一の関数であり、
    /// call site ではなく VK 値で区別する必要があることの根拠となる境界値。
    #[test]
    fn vk_may_mutate_conv_false_for_open_only_keys() {
        assert!(!vk_may_mutate_conv(VkCode(0x16)), "VK_IME_ON");
        assert!(!vk_may_mutate_conv(VkCode(0x1A)), "VK_IME_OFF");
        assert!(!vk_may_mutate_conv(VkCode(0x19)), "VK_KANJI");
    }

    /// VK_NONCONVERT（composition キャンセル、mode 選択キーではない）・
    /// 通常の文字キー・0xF0-0xF6 の範囲外は false。
    #[test]
    fn vk_may_mutate_conv_false_for_nonconvert_and_unrelated_vk() {
        assert!(!vk_may_mutate_conv(VkCode(0x1D)), "VK_NONCONVERT");
        assert!(!vk_may_mutate_conv(VkCode(0x41)), "'A'");
        assert!(!vk_may_mutate_conv(VkCode(0xEF)), "0xF0 の直前");
        assert!(!vk_may_mutate_conv(VkCode(0xF7)), "0xF6 の直後");
    }

    // ── BUG-113残置課題: is_ime_mode_key_for_ime ──

    /// VK_CONVERT/VK_NONCONVERT は may_change_ime にも vk_may_mutate_conv にも
    /// 含まれない第3の軸であることを明文化する（将来のwiden防止）。
    #[test]
    fn is_ime_mode_key_for_ime_covers_convert_and_nonconvert() {
        assert!(is_ime_mode_key_for_ime(VkCode(0x1C)), "VK_CONVERT");
        assert!(is_ime_mode_key_for_ime(VkCode(0x1D)), "VK_NONCONVERT");
        assert!(
            !may_change_ime(VkCode(0x1C)),
            "VK_CONVERTはmay_change_ime対象外のはず"
        );
        assert!(
            !vk_may_mutate_conv(VkCode(0x1D)),
            "VK_NONCONVERTはvk_may_mutate_conv対象外のはず"
        );
    }

    #[test]
    fn is_ime_mode_key_for_ime_is_superset_of_may_change_ime() {
        for raw in [0x15u16, 0x16, 0x17, 0x19, 0x1A] {
            assert!(
                is_ime_mode_key_for_ime(VkCode(raw)),
                "0x{raw:02X} は may_change_ime 対象なので is_ime_mode_key_for_ime も true のはず"
            );
        }
        for raw in 0xF0u16..=0xF6 {
            assert!(
                is_ime_mode_key_for_ime(VkCode(raw)),
                "0x{raw:02X} は VK_DBE_ALPHANUMERIC..=NOROMAN の範囲のはず"
            );
        }
    }

    #[test]
    fn is_ime_mode_key_for_ime_excludes_ordinary_keys() {
        assert!(!is_ime_mode_key_for_ime(VK_A), "'A'");
        assert!(!is_ime_mode_key_for_ime(VK_SPACE));
        assert!(!is_ime_mode_key_for_ime(VK_RETURN));
        assert!(!is_ime_mode_key_for_ime(VkCode(0x1B)), "VK_ESCAPE");
    }

    #[test]
    fn vk_may_mutate_conv_still_excludes_nonconvert_after_new_axis_added() {
        // is_ime_mode_key_for_ime の追加が vk_may_mutate_conv の判定に
        // 逆流していないことの回帰防止（3軸が独立であることの固定）。
        assert!(!vk_may_mutate_conv(VkCode(0x1D)), "VK_NONCONVERT");
    }

    // ── ADR-093: should_upgrade_is_japanese_ime ──

    /// 物理（非注入）の5 VK なら true。
    #[test]
    fn should_upgrade_is_japanese_ime_true_for_physical_synthetic_dbe_hotkey() {
        assert!(should_upgrade_is_japanese_ime(false, VkCode(0xF2))); // HIRAGANA
    }

    /// 注入イベントは、5 VK であっても false
    /// （Opus コードレビュー指摘: is_japanese_ime() は force-ON actuation
    /// ゲート等のグローバルな belief であり、外部注入イベントを信頼して
    /// actuation の根拠に昇格させると BUG-14 と同種の失敗になりうるため）。
    #[test]
    fn should_upgrade_is_japanese_ime_false_for_injected_synthetic_dbe_hotkey() {
        assert!(!should_upgrade_is_japanese_ime(true, VkCode(0xF2))); // HIRAGANA, injected
    }

    /// ADR-247: F13〜F24（0x7C〜0x87）は追随の対象。F12 と、awase 自身が意図を持って書く IME ON（0x16）は除く。
    #[test]
    fn adr247_f13_to_f24_are_followed_mode_keys() {
        for vk in 0x7C..=0x87 {
            assert!(crate::vk::is_followed_mode_key(VkCode(vk)), "0x{vk:02X}");
        }
        assert!(!crate::vk::is_followed_mode_key(VkCode(0x7B))); // F12
        assert!(!crate::vk::is_followed_mode_key(VkCode(0x88)));
        assert!(!crate::vk::is_followed_mode_key(VkCode(0x16))); // awase 自身の IME ON は従来どおり除く
    }

    /// ADR-199 決定18: F13〜F24 は物理キーが実在しうる（プログラマブルキーボード等）ので、受信そのものは
    /// IME の証拠にならず `is_japanese_ime` を上げてはならない（ADR-093 の基準、BUG-14 と同じ理由）。
    #[test]
    fn should_upgrade_is_japanese_ime_false_for_f13_to_f24() {
        for vk in 0x7C..=0x87 {
            assert!(
                !should_upgrade_is_japanese_ime(false, VkCode(vk)),
                "0x{vk:02X}"
            );
        }
    }

    /// ADR-207: 0x16/0x1A だけが真。0x19（トグル）・半角/全角・F13〜F24・通常キーは偽。
    #[test]
    fn is_static_idempotent_open_key_only_ime_on_off() {
        assert!(is_static_idempotent_open_key(VK_IME_ON));
        assert!(is_static_idempotent_open_key(VK_IME_OFF));
        for vk in [
            0x15, 0x17, 0x19, 0x1C, 0x1D, 0xF0, 0xF2, 0xF3, 0xF4, 0x7C, 0x87, 0x41,
        ] {
            assert!(!is_static_idempotent_open_key(VkCode(vk)), "0x{vk:02X}");
        }
    }

    /// 物理イベントでも、5 VK でなければ false。
    #[test]
    fn should_upgrade_is_japanese_ime_false_for_physical_unrelated_vk() {
        assert!(!should_upgrade_is_japanese_ime(false, VkCode(0x41))); // 'A'
    }

    // ── BUG-181: stale_down_vk_on_up / physical_identity_slot ──

    /// hook.rs の物理キー状態（VK 単位の was_down 配列 + identity→Down VK 記録）を
    /// 模した小さな状態機械。`event` は (is_down, vk, scan, extended) で、返り値は
    /// その Down の `was_down`（Up では false）。
    struct PhysSim {
        down: std::collections::HashMap<u16, bool>,
        rec: std::collections::HashMap<usize, u16>,
    }

    impl PhysSim {
        fn new() -> Self {
            Self {
                down: std::collections::HashMap::new(),
                rec: std::collections::HashMap::new(),
            }
        }

        fn event(&mut self, is_down: bool, vk: u16, scan: u32, ext: bool) -> bool {
            let was = self.down.insert(vk, is_down).unwrap_or(false);
            let slot = physical_identity_slot(ScanCode(scan), ext);
            if is_down {
                if !was {
                    if let Some(i) = slot {
                        self.rec.insert(i, vk);
                    }
                }
            } else if let Some(i) = slot {
                let recorded = self.rec.insert(i, 0).unwrap_or(0);
                if let Some(v) = stale_down_vk_on_up(VkCode(recorded), VkCode(vk)) {
                    self.down.insert(v.0, false);
                }
            }
            was
        }
    }

    #[test]
    fn hiragana_second_press_is_fresh_after_asymmetric_up() {
        let mut s = PhysSim::new();
        assert!(!s.event(true, 0xF2, 0x70, false));
        s.event(false, 0xF0, 0x70, false);
        assert!(!s.event(true, 0xF2, 0x70, false));
    }

    #[test]
    fn alternating_hankaku_zenkaku_all_fresh() {
        let mut s = PhysSim::new();
        for i in 0..8 {
            let (d, u) = if i % 2 == 0 {
                (0xF3, 0xF4)
            } else {
                (0xF4, 0xF3)
            };
            assert!(!s.event(true, d, 0x29, false), "press {i}");
            s.event(false, u, 0x29, false);
        }
    }

    #[test]
    fn real_auto_repeat_stays_was_down() {
        let mut s = PhysSim::new();
        assert!(!s.event(true, 0xF2, 0x70, false));
        assert!(s.event(true, 0xF2, 0x70, false));
        assert!(s.event(true, 0xF2, 0x70, false));
    }

    #[test]
    fn same_scan_different_extended_do_not_clear_each_other() {
        let mut s = PhysSim::new();
        // Left Alt (非拡張) と Right Alt (拡張) は scan 0x38 が同一。
        s.event(true, 0xA4, 0x38, false);
        s.event(true, 0xA5, 0x38, true);
        // Right Alt が Up を 0x12 で受けても Left Alt の枠は落とさない。
        s.event(false, 0x12, 0x38, true);
        assert!(s.event(true, 0xA4, 0x38, false), "left alt still down");
    }

    #[test]
    fn scan_zero_is_unchanged() {
        assert_eq!(physical_identity_slot(ScanCode(0), false), None);
        assert_eq!(physical_identity_slot(ScanCode(0), true), None);
        let mut s = PhysSim::new();
        assert!(!s.event(true, 0xF2, 0, false));
        s.event(false, 0xF0, 0, false);
        assert!(s.event(true, 0xF2, 0, false), "従来どおり固着する");
    }

    #[test]
    fn stale_down_vk_on_up_cases() {
        assert_eq!(stale_down_vk_on_up(VkCode(0), VkCode(0xF0)), None);
        assert_eq!(stale_down_vk_on_up(VkCode(0xF0), VkCode(0xF0)), None);
        assert_eq!(
            stale_down_vk_on_up(VkCode(0xF2), VkCode(0xF0)),
            Some(VkCode(0xF2))
        );
    }

    // ── BUG-132: should_release_thumb_latch / thumb_latch_identity ──

    fn ident(scan: u32, extended: bool) -> ScanCode {
        thumb_latch_identity(ScanCode(scan), extended)
    }

    /// 同じ識別子の KeyUp なら解除してよい（vk は引数に無く、DBE キーの
    /// Down/Up vk 非対称に依存しない）。
    #[test]
    fn should_release_thumb_latch_true_when_identity_matches() {
        assert!(should_release_thumb_latch(
            ident(0x70, false),
            ident(0x70, false)
        ));
    }

    /// 別の物理キー（scan 不一致）の KeyUp では解除しない。
    #[test]
    fn should_release_thumb_latch_false_when_scan_differs() {
        assert!(!should_release_thumb_latch(
            ident(0x70, false),
            ident(0x1E, false)
        ));
    }

    /// Left Alt / Right Alt は raw scan(0x38) が同一で拡張ビットだけが違う。
    /// 片方を押したまま他方を離してもラッチを解除しない（レビュー指摘）。
    #[test]
    fn should_release_thumb_latch_false_for_left_right_alt_sharing_scan() {
        let left_alt = ident(0x38, false);
        let right_alt = ident(0x38, true);
        assert_ne!(left_alt, right_alt);
        assert!(!should_release_thumb_latch(left_alt, right_alt));
        assert!(!should_release_thumb_latch(right_alt, left_alt));
        assert!(should_release_thumb_latch(right_alt, right_alt));
    }

    /// 非ラッチ（識別子 0）は、識別子 0 の KeyUp が来ても解除扱いにしない。
    #[test]
    fn should_release_thumb_latch_false_when_not_armed() {
        assert!(!should_release_thumb_latch(ScanCode(0), ident(0x70, false)));
        assert!(!should_release_thumb_latch(ScanCode(0), ScanCode(0)));
    }

    /// 2026-08-09 ユーザー報告: 「－」（全角ハイフンマイナス、`layout/nicola.yab`
    /// の無シフト `-` キー）が VK_OEM_MINUS 送信経路では長音「ー」に化ける。
    /// VK_OEM_MINUS は IME のローマ字かな変換で「ー」に特別変換される専用キー
    /// のため、'ー' と '－' を同じ (VK, shift) に割り当てると区別できない。
    /// `symbol_to_vk` に '－' が登録されていないことを固定し、`resolve_char`
    /// が Unicode 直接注入にフォールバックする経路に合流させる。
    #[test]
    fn build_symbol_to_vk_does_not_collide_fullwidth_hyphen_with_choon() {
        let table = build_symbol_to_vk();
        assert_eq!(
            table.get(&'ー').copied(),
            Some((VkCode(0xBD), false)),
            "長音「ー」は VK_OEM_MINUS 送信のままであるべき"
        );
        assert!(
            !table.contains_key(&'－'),
            "全角ハイフン「－」を VK_OEM_MINUS 経由にすると「ー」と区別できず \
             常に「ー」に化ける（VK_OEM_MINUS は IME 側で長音への特別変換対象）。\
             Unicode 直接注入にフォールバックさせるため未登録のままにする。"
        );
    }

    /// BUG-236: '・' と '／' が同じ VK_OEM_2 に載っていたため、配列で打ち分けても
    /// IME の記号の設定でどちらか一方に揃ってしまった。全角・記号（非 ASCII）の
    /// エントリは、互いに同じ `(VK, shift)` を共有してはならない（共有すると出力を
    /// IME の設定が決め、配列の指定が効かない）。半角 ASCII の節は「このキーを送る」
    /// 意味の表で、全角と同じキーを共有するのが正しいため対象外。
    #[test]
    fn build_symbol_to_vk_non_ascii_entries_do_not_share_a_key() {
        let table = build_symbol_to_vk();
        let mut seen: std::collections::HashMap<(VkCode, bool), char> =
            std::collections::HashMap::new();
        let mut entries: Vec<_> = table.iter().filter(|(c, _)| !c.is_ascii()).collect();
        entries.sort_by_key(|(c, _)| **c);
        for (&ch, &key) in entries {
            if let Some(prev) = seen.insert(key, ch) {
                panic!(
                    "'{prev}' と '{ch}' が同じキー (VK 0x{:02X}, shift={}) に載っている。\
                     IME の設定がどちらを出すかを決め、配列で打ち分けられない（BUG-236）",
                    key.0 .0, key.1
                );
            }
        }
        assert_eq!(
            table.get(&'・').copied(),
            Some((VkCode(0xBF), false)),
            "'・' は VK_OEM_2 送信のまま（IME の既定の出力）"
        );
        assert!(
            !table.contains_key(&'／'),
            "'／' は Unicode 直接注入に任せる（BUG-236）"
        );
    }

    /// `keys.{ime_on,ime_off,ime_toggle}`（awase が能動的にキーを消費し
    /// 冪等な VK_IME_ON/OFF へ変換して送出する、`Engine::apply_special_key_match`
    /// 経由）と `keys.ime_detect.{on,off,toggle}`（awase が素通し前提で
    /// 観測するだけの、`kp_stage_shadow_ime_toggle`/`enrich_ime_relevance`
    /// 経由）の既定値が同一キーコンボを指してはならない。
    ///
    /// 同一コンボが両方の既定に入っていると、1回の物理キー押下で
    /// `kp_stage_shadow_ime_toggle`（`ime_detect`側、belief を反転）→
    /// `Engine::apply_special_key_match`（`keys`側、反転後の belief を読んで
    /// 逆方向へ再反転しキーを consume）という二重処理が発生し、「押しても
    /// IME が動かない」壊れたキーになる（2026-08-16 Opusコードレビュー指摘、
    /// `keys.ime_toggle`の既定値をVK_KANJIにした際に`ime_detect.toggle`の
    /// 既存の既定値「漢字」（同じVkCode）と衝突していた実例）。
    #[test]
    fn keys_defaults_do_not_collide_with_ime_detect_defaults() {
        use super::parse_key_combo;

        let keys = awase::config::KeysConfig::default();
        let active: Vec<&String> = keys
            .ime_on
            .iter()
            .chain(&keys.ime_off)
            .chain(&keys.ime_toggle)
            .collect();
        let passive: Vec<&String> = keys
            .ime_detect
            .on
            .iter()
            .chain(&keys.ime_detect.off)
            .chain(&keys.ime_detect.toggle)
            .collect();

        for a in &active {
            let Some(a_combo) = parse_key_combo(a) else {
                continue;
            };
            for p in &passive {
                let Some(p_combo) = parse_key_combo(p) else {
                    continue;
                };
                assert!(
                    !(a_combo.ctrl == p_combo.ctrl
                        && a_combo.shift == p_combo.shift
                        && a_combo.alt == p_combo.alt
                        && a_combo.vk == p_combo.vk),
                    "keys側の既定コンボ {a:?} と ime_detect側の既定コンボ {p:?} が \
                     同じキーを指している（二重処理で押しても IME が動かない \
                     キーになる）"
                );
            }
        }
    }

    /// ADR-191: 静的に確定しているのは `VK_IME_ON`/`VK_IME_OFF`（冪等）と `VK_KANJI`（トグル、ADR-189）だけ。
    /// 入力モードも動かしうるキー（ひらがな・カタカナ・英数・かな）と半角/全角は静的に決め打ちしない。
    #[test]
    fn shadow_effect_is_static_only_for_ime_on_off_and_kanji_toggle() {
        use super::ShadowImeEffect::{Toggle, TurnOff, TurnOn};
        assert_eq!(ImeKeyKind::ImeOn.shadow_effect(), Some(TurnOn));
        assert_eq!(ImeKeyKind::ImeOff.shadow_effect(), Some(TurnOff));
        assert_eq!(ImeKeyKind::Kanji.shadow_effect(), Some(Toggle));
        for k in [
            ImeKeyKind::Kana,
            ImeKeyKind::Junja,
            ImeKeyKind::DbeAlphanumeric,
            ImeKeyKind::DbeKatakana,
            ImeKeyKind::DbeHiragana,
            ImeKeyKind::DbeSbcsChar,
            ImeKeyKind::DbeDbcsChar,
        ] {
            assert_eq!(k.shadow_effect(), None, "{k:?} は静的に決め打ちしない");
        }
    }

    /// ADR-199 決定4: 候補キーは `ROLE_CANDIDATE_VK_NAMES` から作る（半角/全角・F13〜F24・無変換/変換）。
    /// ひらがな・カタカナ・英数・0x19（決定14の移行まで）は候補に入れない。
    #[test]
    fn role_candidates_come_from_the_shared_name_list() {
        use super::{is_role_candidate, is_role_fkey, VkCodeExt as _};
        for name in awase_gji_config::role::ROLE_CANDIDATE_VK_NAMES {
            let vk = VkCode::from_name(name).expect(name);
            assert!(is_role_candidate(vk), "{name}");
        }
        for vk in [0xF0, 0xF1, 0xF2, 0x19, 0x16, 0x1A, 0x15, 0x20, 0x41] {
            assert!(!is_role_candidate(VkCode(vk)), "0x{vk:02X}");
        }
        // F13〜F24 は候補で、`is_role_fkey` と一致する（0x7B=F12・0x88 は含まない）。
        for vk in 0x7C..=0x87 {
            assert!(
                is_role_candidate(VkCode(vk)) && is_role_fkey(VkCode(vk)),
                "0x{vk:02X}"
            );
        }
        assert!(!is_role_fkey(VkCode(0x7B)) && !is_role_fkey(VkCode(0x88)));
        assert!(!is_role_fkey(VkCode(0xF3)));
    }

    /// BUG-167: 設定 GUI は `Ctrl+Shift+VK_F12`、手書きは `Ctrl+Shift+F12` と書く。
    /// どちらの表記でも同じ VK に解決される(`VK_VK_F12` にならない)。
    #[test]
    fn both_hotkey_spellings_resolve_to_the_same_vk() {
        let a = parse_key_combo("Ctrl+Shift+F12");
        let b = parse_key_combo("Ctrl+Shift+VK_F12");
        assert!(a.is_some());
        assert_eq!(a, b);
        assert!(VkCode::from_name("VK_VK_F12").is_none());
    }

    /// `interpret_combo` の端の場合(ADR-201「実装時に決める細部」)。
    #[test]
    fn interpret_combo_edge_cases() {
        let c = interpret_combo("F12");
        assert_eq!(
            (c.ctrl, c.shift, c.alt, c.main),
            (false, false, false, "F12")
        );
        assert!(!c.has_unknown_modifier);
        let c = interpret_combo(" ctrl + SHIFT + Alt + VK_A ");
        assert_eq!((c.ctrl, c.shift, c.alt, c.main), (true, true, true, "VK_A"));
        let c = interpret_combo("Control+J");
        assert!(c.ctrl && !c.has_unknown_modifier);
        // 端の場合: 主キーが空・`+` だけは解決できない。
        assert!(parse_key_combo("Ctrl+").is_none());
        assert!(parse_key_combo("+").is_none());
        assert!(parse_key_combo("").is_none());
        assert!(parse_key_combo("Bogus+F12").is_none());
        // `+` の文字そのものは `VK_OEM_PLUS` で書く。
        assert!(parse_key_combo("Ctrl+VK_OEM_PLUS").is_some());
    }

    /// ADR-201 決定1: 手書きの表記がすべての入口で効く(今まで無言で無視されていた設定)。
    #[test]
    fn lenient_names_resolve_in_parse_key_combo() {
        let f12 = parse_key_combo("Ctrl+F12").unwrap();
        assert_eq!((f12.ctrl, f12.vk.0), (true, 0x7B));
        assert_eq!(parse_key_combo("ctrl+j").unwrap().vk.0, 0x4A);
        assert_eq!(parse_key_combo("Ctrl+J"), parse_key_combo("Ctrl+VK_J"));
        assert_eq!(VkCode::from_name("F18").unwrap().0, 0x81);
        assert_eq!(VkCode::from_name("F13").unwrap().0, 0x7C);
        assert_eq!(VkCode::from_name(" vk_space ").unwrap(), VK_SPACE);
        for (alias, canonical) in [
            ("Enter", "VK_RETURN"),
            ("Esc", "VK_ESCAPE"),
            ("Escape", "VK_ESCAPE"),
            ("Space", "VK_SPACE"),
            ("Backspace", "VK_BACK"),
            ("Tab", "VK_TAB"),
            ("Delete", "VK_DELETE"),
        ] {
            assert_eq!(
                VkCode::from_name(alias),
                VkCode::from_name(canonical),
                "{alias}"
            );
            assert!(VkCode::from_name(alias).is_some(), "{alias}");
        }
        // `Left Alt`/`Right Alt` は VK 名ではない(`resolve_thumb_key` の目印)。
        assert!(VkCode::from_name("Left Alt").is_none());
        assert!(VkCode::from_name("Right Alt").is_none());
    }

    /// 矢印キー（`VK_LEFT`/`UP`/`RIGHT`/`DOWN`）は表に無かった。`VK_` 付き・無し・大文字小文字を問わず
    /// 解決でき、`parse_key_combo` でも使えること（`[[keymaps]]` の `to`・`from`、ホットキー等）。
    #[test]
    fn from_name_resolves_arrow_keys() {
        for (names, vk) in [
            (["VK_LEFT", "LEFT", "Left", " vk_left "], 0x25),
            (["VK_UP", "UP", "Up", " vk_up "], 0x26),
            (["VK_RIGHT", "RIGHT", "Right", " vk_right "], 0x27),
            (["VK_DOWN", "DOWN", "Down", " vk_down "], 0x28),
        ] {
            for n in names {
                assert_eq!(VkCode::from_name(n).map(|v| v.0), Some(vk), "{n:?}");
            }
        }
        assert_eq!(parse_key_combo("Ctrl+VK_UP").unwrap().vk.0, 0x26);
        assert_eq!(parse_key_combo("Alt+Left").unwrap().vk.0, 0x25);
        // 定数と表が食い違わない。
        assert_eq!(VkCode::from_name("VK_LEFT"), Some(VK_LEFT));
        assert_eq!(VkCode::from_name("VK_UP"), Some(VK_UP));
        // 親指キーの目印 `Left Alt` とは無関係（空白があるので別の名前）。
        assert_eq!(VkCode::from_name("Left Alt"), None);
    }

    /// 表の全ての名前が、`VK_` 付き・小文字・`VK_` 無しのどれでも同じ VK に解決される
    /// (ADR-201 未決事項8。正規化の書き方を誤ると、特定の名前だけ受理されなくなる)。
    /// 期待値は表自身から取るので、検査するのは `canonical_key_text` と `KeyEntry::matches` の
    /// 組み合わせだけ。表の値は `vk_keys!` の windows crate 照合が、名前の削除は
    /// `promised_names_are_still_accepted` が受け持つ(旧 `LEGACY` の撤去、2026-10-02)。
    #[test]
    fn key_table_names_resolve_in_every_spelling() {
        for e in super::KEY_TABLE {
            let bare = e.ident.strip_prefix("VK_").unwrap();
            for name in std::iter::once(bare).chain(e.aliases.iter().copied()) {
                for spelled in [
                    name.to_string(),
                    format!("VK_{name}"),
                    name.to_ascii_lowercase(),
                    format!("vk_{}", name.to_ascii_lowercase()),
                    format!("  {name} "),
                ] {
                    assert_eq!(
                        VkCode::from_name(&spelled),
                        Some(VkCode(e.vk)),
                        "{spelled:?} ({})",
                        e.ident
                    );
                }
            }
        }
    }

    /// 受理を約束した名前(ADR-201 が残す別名を含む)の一覧。16 進を含まない文字列だけの
    /// 凍結リストで、表から行や別名を**消したとき**に落ちる(旧 `LEGACY` が兼ねていた役目。
    /// 値の検査は `vk_keys!` の windows crate 照合が受け持つ)。名前を足したときは
    /// ここに足さなくてよいが、**消す**ときは意図した受理の取り下げか確認すること。
    #[test]
    fn promised_names_are_still_accepted() {
        const NAMES: &str = "\
            A B C D E F G H I J K L M N O P Q R S T U V W X Y Z 0 1 2 3 4 5 6 7 8 9 \
            OEM_PLUS OEM_COMMA OEM_MINUS OEM_PERIOD OEM_1 OEM_2 OEM_3 OEM_4 OEM_5 OEM_6 OEM_7 OEM_102 \
            SPACE RETURN ENTER TAB BACK BACKSPACE ESCAPE ESC DELETE CONVERT 変換 NONCONVERT MUHENKAN 無変換 \
            KANA かな カナ KANJI 漢字 IME_ON IMEON IMEオン IME_OFF IMEOFF IMEオフ \
            DBE_ALPHANUMERIC DBE_KATAKANA DBE_HIRAGANA DBE_SBCSCHAR OEM_AUTO DBE_DBCSCHAR OEM_ENLW \
            DBE_ROMAN DBE_NOROMAN SHIFT CONTROL MENU CAPITAL LSHIFT RSHIFT LCONTROL RCONTROL LMENU RMENU \
            F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 F13 F14 F15 F16 F17 F18 F19 F20 F21 F22 F23 F24 \
            LEFT UP RIGHT DOWN HOME END PRIOR NEXT INSERT SNAPSHOT";
        let names: Vec<&str> = NAMES.split_whitespace().collect();
        assert_eq!(names.len(), 126, "名前の数");
        for name in names {
            assert!(VkCode::from_name(name).is_some(), "{name}");
            assert!(
                VkCode::from_name(&format!("VK_{name}")).is_some(),
                "VK_{name}"
            );
        }
    }

    /// `vk_keys!` の表の整合性。match と違い、重複した名前はコンパイルでは検出されないので
    /// ここで見る。(1) 正規名と別名が表全体で一意、(2) 正規名・別名が `canonical_key_text` の
    /// 出力と同じ形(`"Esc"` や `"VK_ESC"` と書くと永久に一致しない)、(3) VK 値が一意
    /// (別名は同じ項目に書く)。
    #[test]
    fn key_table_names_are_unique_and_canonical() {
        let mut seen = std::collections::HashMap::new();
        let mut vks = std::collections::HashSet::new();
        for e in super::KEY_TABLE {
            let canonical = e.ident.strip_prefix("VK_").expect("識別子は VK_ で始まる");
            assert!(vks.insert(e.vk), "VK 値が重複: {} ({:#04X})", e.ident, e.vk);
            for name in std::iter::once(canonical).chain(e.aliases.iter().copied()) {
                assert_eq!(
                    awase::key_text::canonical_key_text(name),
                    name,
                    "{}: 名前 {name:?} が canonical_key_text の出力と違う",
                    e.ident
                );
                if let Some(prev) = seen.insert(name, e.ident) {
                    panic!("名前 {name:?} が {prev} と {} の両方にある", e.ident);
                }
            }
        }
        // 表が空振りしていないこと(A-Z 26 + 0-9 10 + F1-F24 24 + その他)。
        assert!(super::KEY_TABLE.len() > 100, "{}", super::KEY_TABLE.len());
    }

    /// ADR-201 R3-4(見逃し防止の向き): コアの検証が意味を問うキー(かな、F15〜F24、
    /// 変換、無変換)について、`from_name` がその VK に解決する全ての名前が、コアの
    /// `key_identity`(`canonical_key_text` + 別名の表)で同じ組に入る。`from_name` に別名を
    /// 足したときにコア側の追加漏れを検出する。
    #[test]
    fn core_key_identity_covers_from_name() {
        use awase::key_text::key_identity;
        // (VK, 組の名前, その VK に解決される既知の全名前の候補)
        let groups: &[(u16, &str)] = &[
            (0x15, "KANA"),
            (0x19, "KANJI"),
            (0x1C, "CONVERT"),
            (0x1D, "NONCONVERT"),
            (0x7E, "F15"),
            (0x7F, "F16"),
            (0x80, "F17"),
            (0x81, "F18"),
            (0x82, "F19"),
            (0x83, "F20"),
            (0x84, "F21"),
            (0x85, "F22"),
            (0x86, "F23"),
            (0x87, "F24"),
        ];
        // 表の名前 + 大小文字・`VK_` の違いを足した候補全部を総当たりする。
        let names = LEGACY_AND_NEUTRAL_NAMES;
        for &(vk, group) in groups {
            let mut found = 0;
            for name in names {
                if VkCode::from_name(name) == Some(VkCode(vk)) {
                    found += 1;
                    assert_eq!(key_identity(name), group, "{name} (VK 0x{vk:02X})");
                }
            }
            assert!(found > 0, "{group}: 名前が1つも見つからない");
        }
        // 逆向き(補助): 同じ組になる名前は `from_name` でも同じ VK になる。
        for a in names {
            for b in names {
                if key_identity(a) == key_identity(b) {
                    assert_eq!(VkCode::from_name(a), VkCode::from_name(b), "{a} / {b}");
                }
            }
        }
    }

    /// `core_key_identity_covers_from_name` が総当たりする名前(意味を問うキーの全綴り)。
    const LEGACY_AND_NEUTRAL_NAMES: &[&str] = &[
        "VK_KANA",
        "Kana",
        "かな",
        "カナ",
        "kana",
        "vk_kana",
        "VK_CONVERT",
        "Convert",
        "変換",
        "convert",
        "VK_NONCONVERT",
        "VK_MUHENKAN",
        "Nonconvert",
        "無変換",
        "muhenkan",
        "vk_f15",
        "VK_F15",
        "F15",
        "VK_F16",
        "F16",
        "VK_F17",
        "F17",
        "VK_F18",
        "F18",
        "VK_F19",
        "F19",
        "VK_F20",
        "F20",
        "VK_F21",
        "F21",
        "VK_F22",
        "F22",
        "VK_F23",
        "F23",
        "VK_F24",
        "F24",
        "VK_KANJI",
        "Kanji",
        "漢字",
        "F14",
        "VK_F13",
    ];
}
