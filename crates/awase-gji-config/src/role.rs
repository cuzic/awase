//! ユーザーの GJI キー設定から、キーの役割（IME ON/OFF トグルか）を逆算する
//! （ADR-199 決定4・決定11・決定13）。
//!
//! 入力は `config1.db` の生の `session_keymap` と `custom_keymap_table`、出力は
//! [`KeyRole`]（役割が無い＝受動は `None`）。学習表による狭め（決定6-2）・明示 config
//! との重なり（決定8）・IME 種別による分岐は呼び出し側の責務。
//!
//! - プリセット（ATOK/MSIME/KOTOERI/MOBILE）は GUI から中身を変えられないので定数表
//!   （[`Preset::toggle_vk_names`]、テストで Mozc の TSV と突き合わせて固定）。
//! - CUSTOM だけを状態表で評価する。状態の継承（Suggestion→Composition、
//!   Prediction→Conversion、ZeroQuerySuggestion→Precomposition）と「同じ状態・同じキーの
//!   行は後勝ち」は Mozc `session/keymap.cc`（`GetCommandSuggestion` 等・
//!   `KeyMap::AddRule`）に揃える。
//! - 判別できない値（`OVERLAY_*`・`CHROMEOS`・未知の値）は受動（決定6-3「不明なときに
//!   能動側へ倒さない」）。

use crate::command::{classify_command, sets_absolute_mode, GjiModeCommand};
use crate::keymap::mozc_key_vk_names;
use crate::tsv::{parse_custom_keymap_table, KeymapRow};
use crate::{
    SESSION_KEYMAP_ATOK, SESSION_KEYMAP_CUSTOM, SESSION_KEYMAP_KOTOERI, SESSION_KEYMAP_MOBILE,
    SESSION_KEYMAP_MSIME, SESSION_KEYMAP_NONE,
    SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF,
};

/// キーの役割（ADR-199 決定2）。役割が無いキー（受動）は `Option::None` で表す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRole {
    /// IME ON/OFF トグル: 閉状態（DirectInput）で押すと開き、全ての開状態で押すと閉じる。
    ImeToggle,
}

/// 役割判定の候補キー（無修飾で評価する、決定4・決定18・決定16）の VK 名:
/// 半角/全角（0xF3/0xF4）・F13〜F24・無変換/変換。これ以外のキーは常に受動。
pub const ROLE_CANDIDATE_VK_NAMES: &[&str] = &[
    "VK_DBE_SBCSCHAR",
    "VK_DBE_DBCSCHAR",
    "VK_F13",
    "VK_F14",
    "VK_F15",
    "VK_F16",
    "VK_F17",
    "VK_F18",
    "VK_F19",
    "VK_F20",
    "VK_F21",
    "VK_F22",
    "VK_F23",
    "VK_F24",
    "VK_NONCONVERT",
    "VK_CONVERT",
];

/// 中身が固定の GJI プリセット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Atok,
    MsIme,
    Kotoeri,
    Mobile,
}

impl Preset {
    /// 候補キーのうち、このプリセットでトグルの役割を持つもの。4種とも半角/全角だけ
    /// （ATOK の変換/無変換は Composition で `Convert`/`ToggleAlphanumericMode` なので
    /// トグルでない、MS-IME/MOBILE の F13 は DirectInput 行しかない）。Mozc の TSV との
    /// 突き合わせはテスト `preset_table_matches_mozc_tsv`。
    const fn toggle_vk_names(self) -> &'static [&'static str] {
        match self {
            Self::Atok | Self::MsIme | Self::Kotoeri | Self::Mobile => {
                &["VK_DBE_SBCSCHAR", "VK_DBE_DBCSCHAR"]
            }
        }
    }
}

impl Preset {
    /// 無変換/変換のうち、このプリセットの `DirectInput` に**無修飾の行**を持つもの（ADR-255 決定2 条件6-ii）。
    /// コマンドの種類（`IMEOn`・`Reconvert` 等）は問わない（行があれば機能あり）。出典は Mozc `b4bbc42f` の
    /// `{ms-ime,atok,kotoeri,mobile}.tsv`。Mozc の更新では自動で追随しないので、手で取り直し、
    /// テスト `preset_direct_input_vk_names_match_mozc_rows` で突き合わせる。
    /// MS-IME/MOBILE は変換が `Reconvert`、ATOK は両方 `IMEOn`、KOTOERI は両方行なし。
    const fn direct_input_vk_names(self) -> &'static [&'static str] {
        match self {
            Self::MsIme | Self::Mobile => &["VK_CONVERT"],
            Self::Atok => &["VK_NONCONVERT", "VK_CONVERT"],
            Self::Kotoeri => &[],
        }
    }
}

/// 直接入力（IME OFF）状態で、このキーに IME の機能があるか（ADR-255 決定2 条件6-ii）。
/// 発動（Space 化）してよいのは `NoFunction` のときだけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDirectInputEffect {
    /// 行がある（`IMEOn` に限らず `Reconvert`・`InsertSpace` 等も含む）、または既知のオーバーレイが書き換える。
    HasFunction,
    /// 表が読めて、このキーの `DirectInput` の無修飾の行もオーバーレイも無い。
    NoFunction,
    /// 判断できない（未知の `session_keymap`・未知のオーバーレイ・候補外のキー）。発動しない。
    Unknown,
}

/// `vk_name`（無変換/変換のみ。他は `Unknown`）が、この GJI 設定の直接入力状態で IME の機能を持つか（ADR-255）。
///
/// - 未知の `session_keymap`（`source()` が `Unknown`）・未知のオーバーレイは `Unknown`（決定6-3、R4-S2）。
/// - 既知のオーバーレイ（`OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF`）は無変換/変換の行を書き換えるので `HasFunction`。
/// - CUSTOM は無修飾のキー名の完全一致の行だけを読む（`Shift Henkan` は数えない。後勝ち）。
///   `Direct` は `DirectInput` の別名。`DirectInput` は継承を持たない。
/// - TIP 未同定・MS-IME 本体・表が読めないときの `Unknown` は、この関数を呼ばない呼び出し側の責務。
#[must_use]
pub fn direct_input_effect(
    session_keymap: Option<i64>,
    custom_keymap_table: Option<&str>,
    overlay_keymaps: &[i64],
    vk_name: &str,
) -> KeyDirectInputEffect {
    if !matches!(vk_name, "VK_CONVERT" | "VK_NONCONVERT") {
        return KeyDirectInputEffect::Unknown;
    }
    if overlay_keymaps
        .iter()
        .any(|&o| o != SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF)
    {
        return KeyDirectInputEffect::Unknown;
    }
    if !overlay_keymaps.is_empty() {
        return KeyDirectInputEffect::HasFunction;
    }
    let has_row = match source(session_keymap, custom_keymap_table) {
        Source::Preset(preset) => preset.direct_input_vk_names().contains(&vk_name),
        Source::Custom(table) => {
            let rows = parse_custom_keymap_table(table);
            KeyStates::of(&rows, vk_name).0[Status::DirectInput.index()].is_some()
        }
        Source::Unknown => return KeyDirectInputEffect::Unknown,
    };
    if has_row {
        KeyDirectInputEffect::HasFunction
    } else {
        KeyDirectInputEffect::NoFunction
    }
}

/// F13〜F24 のキーが、この GJI 設定のどこか（どの状態・修飾の有無を問わず）に IME の機能を持つか（ADR-256、BUG-199）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FKeyFunction {
    /// 行がある（プリセットの MS-IME/MOBILE の F13、CUSTOM の表にそのキーを含む行）。IME の状態を変えうる。
    HasFunction,
    /// 表が読めて、このキーの行がどこにも無い。GJI はこのキーで IME の状態を変えない。
    NoFunction,
    /// 判断できない（F13〜F24 以外・未知の `session_keymap`・overlay あり）。
    Unknown,
}

/// `vk_name`（`VK_F13`〜`VK_F24`。他は `Unknown`）が、この GJI 設定のどこかで IME の機能を持つか（ADR-256）。
///
/// - プリセット: Mozc `b4bbc42f` の TSV では F13〜F24 の行は MS-IME/MOBILE の `DirectInput F13 IMEOn` だけ
///   （テスト `preset_fkey_function_matches_mozc_tsv`）。
/// - CUSTOM: 状態・コマンドを問わず、キー表記の最後の語（修飾を除いたメインキー）がそのキーの行が 1 つでもあれば `HasFunction`
///   （`Shift F18` も数える。修飾付きで押したかは呼び出し側が別に見る）。
/// - overlay があるときは書き換える行を数えないので `Unknown`（決定6-3 と同じく判断できない側へ倒す）。
#[must_use]
pub fn fkey_function(
    session_keymap: Option<i64>,
    custom_keymap_table: Option<&str>,
    overlay_keymaps: &[i64],
    vk_name: &str,
) -> FKeyFunction {
    let Some(key) = vk_name.strip_prefix("VK_") else {
        return FKeyFunction::Unknown;
    };
    let is_f13_to_f24 = key
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (13..=24).contains(&n));
    if !is_f13_to_f24 || !overlay_keymaps.is_empty() {
        return FKeyFunction::Unknown;
    }
    let has_row = match source(session_keymap, custom_keymap_table) {
        Source::Preset(Preset::MsIme | Preset::Mobile) => key == "F13",
        Source::Preset(Preset::Atok | Preset::Kotoeri) => false,
        Source::Custom(table) => parse_custom_keymap_table(table)
            .iter()
            .any(|row| row.key.split_whitespace().next_back() == Some(key)),
        Source::Unknown => return FKeyFunction::Unknown,
    };
    if has_row {
        FKeyFunction::HasFunction
    } else {
        FKeyFunction::NoFunction
    }
}

/// 役割を何から決めるか（決定4 の判別）。
enum Source<'a> {
    Preset(Preset),
    Custom(&'a str),
    Unknown,
}

/// 生の `session_keymap` から判別する。`preset` の流用は不可（ATOK/MSIME 以外を1つに
/// まとめるので、KOTOERI/MOBILE で使われていない古い `custom_keymap_table` を評価してしまう）。
const fn source(session_keymap: Option<i64>, custom_keymap_table: Option<&str>) -> Source<'_> {
    match (session_keymap, custom_keymap_table) {
        (Some(SESSION_KEYMAP_CUSTOM), Some(table)) if !table.is_empty() => Source::Custom(table),
        // フィールド無し・NONE・表が空または無い CUSTOM は、Mozc が既定（Windows では
        // MSIME）の TSV を読む（`keymap.cc` `ApplyPrimarySessionKeymap`）。
        (None | Some(SESSION_KEYMAP_NONE | SESSION_KEYMAP_CUSTOM | SESSION_KEYMAP_MSIME), _) => {
            Source::Preset(Preset::MsIme)
        }
        (Some(SESSION_KEYMAP_ATOK), _) => Source::Preset(Preset::Atok),
        (Some(SESSION_KEYMAP_KOTOERI), _) => Source::Preset(Preset::Kotoeri),
        (Some(SESSION_KEYMAP_MOBILE), _) => Source::Preset(Preset::Mobile),
        (Some(_), _) => Source::Unknown,
    }
}

/// ADR-211: 閉状態から IME を開く受動のキーのうち、awase の予測の表に無いもの（VK 名）。
///
/// この GJI 設定で、**閉状態（DirectInput）から IME を開くが、トグルの役割ではない**（開状態の行が無い・受動）キーのうち、
/// awase の打鍵時予測の表（`key_effect_table`、13キー）に**無い**もの（VK 名）。Mozc の `ms-ime.tsv`/`mobile.tsv` の F13 だけ
/// （`b4bbc42f` の DirectInput の全行で確認。ATOK・KOTOERI には無い。テスト `passive_open_keys_outside_table_match_mozc_direct_input_rows`）。
/// プリセットの判別は [`source`] と同じ（不在・NONE・表が空または無い CUSTOM は MS-IME 相当）。CUSTOM で表が空でないときは評価しない（空を返す）。
#[must_use]
pub const fn passive_open_vk_names_outside_table(
    session_keymap: Option<i64>,
    custom_keymap_table: Option<&str>,
) -> &'static [&'static str] {
    match source(session_keymap, custom_keymap_table) {
        Source::Preset(Preset::MsIme | Preset::Mobile) => &["VK_F13"],
        _ => &[],
    }
}

/// `vk_name`（無修飾の打鍵）が、この GJI 設定で持つ役割（ADR-199 決定4）。
/// 候補外のキー（[`ROLE_CANDIDATE_VK_NAMES`] に無い）は常に `None`。
///
/// `overlay_keymaps`（`config1.db` field 68）は Mozc が主キーマップの後に後勝ちで重ねる
/// （`ApplyOverlaySessionKeymap`）。役割は重ねた後の実効で決まるが、ここでは評価せず受動に
/// 倒す（決定6-3）: `OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF` は変換/無変換の行を書き換える
/// ので変換/無変換を受動に、未知の overlay は書き換える行が分からないので全キーを受動にする。
#[must_use]
pub fn key_role(
    session_keymap: Option<i64>,
    custom_keymap_table: Option<&str>,
    overlay_keymaps: &[i64],
    vk_name: &str,
) -> Option<KeyRole> {
    if !ROLE_CANDIDATE_VK_NAMES.contains(&vk_name) {
        return None;
    }
    let overlay_touches_key = overlay_keymaps.iter().any(|&overlay| {
        overlay != SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF
            || matches!(vk_name, "VK_CONVERT" | "VK_NONCONVERT")
    });
    if overlay_touches_key {
        return None;
    }
    let toggle = match source(session_keymap, custom_keymap_table) {
        Source::Preset(preset) => preset.toggle_vk_names().contains(&vk_name),
        Source::Custom(table) => custom_table_has_toggle(table, vk_name),
        Source::Unknown => false,
    };
    toggle.then_some(KeyRole::ImeToggle)
}

/// CUSTOM の表で `vk_name` がトグルか。awase の書き込み手段（`VK_IME_ON`/`VK_IME_OFF`、
/// Mozc の `ON`/`OFF` 行）が効くことも要求する（決定4）: 欠けた表でトグルと判定すると、
/// Suppress したうえで送る冪等キーを GJI が無視し、誰も開閉しない。
fn custom_table_has_toggle(table: &str, vk_name: &str) -> bool {
    let rows = parse_custom_keymap_table(table);
    let key = KeyStates::of(&rows, vk_name);
    let on = KeyStates::of(&rows, "VK_IME_ON");
    let off = KeyStates::of(&rows, "VK_IME_OFF");
    key.opens_when_closed()
        && key.closes_in_all_open_states()
        && on.opens_when_closed()
        && off.closes_in_all_open_states()
}

/// Mozc の入力状態（`custom_keymap_table` の `status` 列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    DirectInput,
    Precomposition,
    Composition,
    Conversion,
    ZeroQuerySuggestion,
    Suggestion,
    Prediction,
}

impl Status {
    /// 開状態（決定11: 全ての開状態で閉じるキーだけがトグル）。
    const OPEN: [Self; 6] = [
        Self::Precomposition,
        Self::Composition,
        Self::Conversion,
        Self::ZeroQuerySuggestion,
        Self::Suggestion,
        Self::Prediction,
    ];

    fn parse(status: &str) -> Option<Self> {
        match status {
            // `Direct` は Mozc `AddCommand` が受け付ける別名。
            "DirectInput" | "Direct" => Some(Self::DirectInput),
            "Precomposition" => Some(Self::Precomposition),
            "Composition" => Some(Self::Composition),
            "Conversion" => Some(Self::Conversion),
            "ZeroQuerySuggestion" => Some(Self::ZeroQuerySuggestion),
            "Suggestion" => Some(Self::Suggestion),
            "Prediction" => Some(Self::Prediction),
            _ => None,
        }
    }

    /// その状態の行が無いときに使われる継承元（Mozc `keymap.cc` `GetCommandSuggestion` 等）。
    const fn inherits_from(self) -> Option<Self> {
        match self {
            Self::Suggestion => Some(Self::Composition),
            Self::Prediction => Some(Self::Conversion),
            Self::ZeroQuerySuggestion => Some(Self::Precomposition),
            _ => None,
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// コマンドの3類（決定4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// 閉状態から開く（DirectInput の `IMEOn`、および `CompositionMode*`/旧名 `InputMode*`）。
    /// 後者は実機の GJI で実際に開くと確認済み（T1(c)、決定13 確定）。
    Open,
    /// 開状態から閉じる（`IMEOff`・`CancelAndIMEOff`）。
    Close,
    /// それ以外（未知のコマンドを含む）。
    Other,
}

impl Effect {
    fn of(status: Status, command: &str) -> Self {
        match (status, classify_command(command)) {
            (Status::DirectInput, GjiModeCommand::ImeOn) => Self::Open,
            (Status::DirectInput, _) if sets_absolute_mode(command) => Self::Open,
            (Status::DirectInput, _) => Self::Other,
            (_, GjiModeCommand::ImeOff) => Self::Close,
            _ => Self::Other,
        }
    }
}

/// 1キー分の状態表（状態ごとの、そのキーの行のコマンドの類。行が無ければ `None`）。
struct KeyStates([Option<Effect>; 7]);

impl KeyStates {
    /// `vk_name` を生むキー名の無修飾の行だけを、表の順に読む（後勝ち）。キー名の別名
    /// （`Hankaku`/`Zenkaku`/`Hankaku/Zenkaku` 等）は Mozc と同じく同じキーになる。
    fn of(rows: &[KeymapRow], vk_name: &str) -> Self {
        let mut states = [None; 7];
        for row in rows {
            if !mozc_key_vk_names(&row.key).contains(&vk_name) {
                continue;
            }
            if let Some(status) = Status::parse(&row.status) {
                states[status.index()] = Some(Effect::of(status, &row.command));
            }
        }
        Self(states)
    }

    /// 継承規則を適用した実効のコマンドの類。
    fn effective(&self, status: Status) -> Option<Effect> {
        self.0[status.index()].or_else(|| {
            status
                .inherits_from()
                .and_then(|parent| self.0[parent.index()])
        })
    }

    fn opens_when_closed(&self) -> bool {
        self.effective(Status::DirectInput) == Some(Effect::Open)
    }

    fn closes_in_all_open_states(&self) -> bool {
        Status::OPEN
            .iter()
            .all(|&status| self.effective(status) == Some(Effect::Close))
    }
}

/// [`custom_key_mode_effect`] が評価する、開閉トグルの役割の候補（[`ROLE_CANDIDATE_VK_NAMES`]）以外のキー:
/// 英数・ひらがな・カタカナ（BUG-244）。CUSTOM では同梱表が無く、学習していなければ打鍵時予測が付かないので、
/// 利用者自身の表の行から効果を読む。開閉トグルの役割（[`key_role`]）の候補には足さない（awase は書かない、受動の予測だけ）。
pub const CUSTOM_MODE_KEY_VK_NAMES: &[&str] =
    &["VK_DBE_ALPHANUMERIC", "VK_DBE_HIRAGANA", "VK_DBE_KATAKANA"];

/// CUSTOM の表の 1 キーの 1 打鍵が、IME の開閉と入力モードに与える効果（ADR-247）。
///
/// 開閉トグルではない（[`KeyRole`] を持たない）が、入力モードを変えるキー（例: F16 を半角英数へ SET）を
/// awase の打鍵時予測へ渡すために使う。`None` のフィールドは「変えない／分からない」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyModeEffect {
    /// `Some(true)`=開く、`Some(false)`=閉じる。
    pub open: Option<bool>,
    /// 絶対設定系のコマンドが SET する入力モード。相対トグル系（`ToggleAlphanumericMode` 等）は `None`。
    pub mode: Option<crate::command::GjiCompositionMode>,
}

/// CUSTOM の表で、`vk_name`（無修飾の打鍵）が `open`／`composing` の状態で与える効果（ADR-247）。
///
/// - 評価するのは CUSTOM かつ表が空でないときだけ（プリセットは学習表・同梱表が担当）。それ以外・候補外のキー・
///   行が無いキーは `None`。候補は [`ROLE_CANDIDATE_VK_NAMES`] と、英数・ひらがな・カタカナの 3 キー
///   （[`CUSTOM_MODE_KEY_VK_NAMES`]、BUG-244）。`overlay_keymaps` があるときは書き換える行が分からないので `None`（決定6-3と同じ）。
/// - 状態は閉=`DirectInput`、開かつ未確定文字列なし=`Precomposition`、開かつ入力中=`Composition`。変換中（`Conversion`）は
///   段階の追跡に依存するので扱わない（呼び出し側が `Conversion` を渡さない）。状態の継承と後勝ちは Mozc に揃える。
/// - `DirectInput` の絶対設定系コマンドは IME を開く（決定13・T1(c) 実機確認済み）。
/// - `IMEOn`/`IMEOff`/絶対設定系以外のコマンド（相対トグル・未知）は `None`（予測しない）。
#[must_use]
pub fn custom_key_mode_effect(
    session_keymap: Option<i64>,
    custom_keymap_table: Option<&str>,
    overlay_keymaps: &[i64],
    vk_name: &str,
    open: bool,
    composing: bool,
) -> Option<KeyModeEffect> {
    if !(ROLE_CANDIDATE_VK_NAMES.contains(&vk_name) || CUSTOM_MODE_KEY_VK_NAMES.contains(&vk_name))
        || !overlay_keymaps.is_empty()
    {
        return None;
    }
    let Source::Custom(table) = source(session_keymap, custom_keymap_table) else {
        return None;
    };
    let status = match (open, composing) {
        (false, _) => Status::DirectInput,
        (true, false) => Status::Precomposition,
        (true, true) => Status::Composition,
    };
    let mut commands: [Option<&str>; 7] = [None; 7];
    let rows = parse_custom_keymap_table(table);
    for row in &rows {
        if !mozc_key_vk_names(&row.key).contains(&vk_name) {
            continue;
        }
        if let Some(st) = Status::parse(&row.status) {
            commands[st.index()] = Some(row.command.as_str());
        }
    }
    let command = commands[status.index()].or_else(|| {
        status
            .inherits_from()
            .and_then(|parent| commands[parent.index()])
    })?;
    command_mode_effect(status, command)
}

fn command_mode_effect(status: Status, command: &str) -> Option<KeyModeEffect> {
    use crate::command::GjiCompositionMode as Mode;
    let absolute = command
        .strip_prefix("CompositionMode")
        .or_else(|| command.strip_prefix("InputMode"))
        .and_then(|name| match name {
            "Hiragana" => Some(Mode::Hiragana),
            "FullKatakana" => Some(Mode::FullKatakana),
            "HalfKatakana" => Some(Mode::HalfKatakana),
            "FullAlphanumeric" => Some(Mode::FullAlphanumeric),
            "HalfAlphanumeric" => Some(Mode::HalfAlphanumeric),
            _ => None,
        });
    if let Some(mode) = absolute {
        // 閉状態の絶対設定は IME を開く。開状態では開閉は変えない。
        return Some(KeyModeEffect {
            open: (status == Status::DirectInput).then_some(true),
            mode: Some(mode),
        });
    }
    match classify_command(command) {
        GjiModeCommand::ImeOn => Some(KeyModeEffect {
            open: Some(true),
            mode: None,
        }),
        GjiModeCommand::ImeOff => Some(KeyModeEffect {
            open: Some(false),
            mode: None,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 書き込み手段（`ON`/`OFF` 行）を揃えた CUSTOM 表の雛形に、キーの行を足す。
    fn custom(rows: &str) -> String {
        format!(
            "status\tkey\tcommand\n\
             DirectInput\tON\tIMEOn\n\
             Precomposition\tOFF\tIMEOff\n\
             Composition\tOFF\tIMEOff\n\
             Conversion\tOFF\tIMEOff\n\
             {rows}"
        )
    }

    /// 開閉トグル形の4行（DirectInput=IMEOn、Precomposition/Composition/Conversion=IMEOff）。
    fn toggle_rows(key: &str) -> String {
        format!(
            "DirectInput\t{key}\tIMEOn\n\
             Precomposition\t{key}\tIMEOff\n\
             Composition\t{key}\tIMEOff\n\
             Conversion\t{key}\tIMEOff\n"
        )
    }

    fn role_in_custom(table: &str, vk_name: &str) -> Option<KeyRole> {
        key_role(Some(SESSION_KEYMAP_CUSTOM), Some(table), &[], vk_name)
    }

    const HZ: [&str; 2] = ["VK_DBE_SBCSCHAR", "VK_DBE_DBCSCHAR"];

    // ---- プリセット定数表と Mozc TSV の突き合わせ ----
    //
    // 以下は google/mozc の `src/data/keymap/{ms-ime,atok,kotoeri,mobile}.tsv`（2026-09-25 に
    // master から取得。keymap ディレクトリの最終変更コミット
    // b4bbc42ff5524ec16a53cb4914166f6aed45056a の内容と一致を確認済み）から、候補キー（Hankaku/Zenkaku・F13〜F24・Henkan・Muhenkan）と
    // `Kanji`・`ON`・`OFF` の行だけを抜き出したもの（該当キーの Suggestion/Prediction/
    // ZeroQuerySuggestion 行は4種とも無い）。TSV 本体は同梱しない（決定4）。

    const MS_IME_TSV: &str = "status\tkey\tcommand
Composition\tHankaku/Zenkaku\tIMEOff
Composition\tHenkan\tConvert
Composition\tKanji\tIMEOff
Composition\tMuhenkan\tSwitchKanaType
Composition\tOFF\tIMEOff
Composition\tON\tIMEOn
Conversion\tHankaku/Zenkaku\tIMEOff
Conversion\tHenkan\tConvertNext
Conversion\tKanji\tIMEOff
Conversion\tMuhenkan\tSwitchKanaType
Conversion\tOFF\tIMEOff
Conversion\tON\tIMEOn
DirectInput\tF13\tIMEOn
DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tHenkan\tReconvert
DirectInput\tKanji\tIMEOn
DirectInput\tON\tIMEOn
Precomposition\tHankaku/Zenkaku\tIMEOff
Precomposition\tHenkan\tReconvert
Precomposition\tKanji\tIMEOff
Precomposition\tMuhenkan\tCompositionModeSwitchKanaType
Precomposition\tOFF\tIMEOff
Precomposition\tON\tIMEOn
";

    const ATOK_TSV: &str = "status\tkey\tcommand
Composition\tHankaku/Zenkaku\tCancelAndIMEOff
Composition\tHenkan\tConvert
Composition\tKanji\tCancelAndIMEOff
Composition\tMuhenkan\tToggleAlphanumericMode
Composition\tOFF\tCancelAndIMEOff
Composition\tON\tIMEOn
Conversion\tHankaku/Zenkaku\tCancelAndIMEOff
Conversion\tHenkan\tConvertNextPage
Conversion\tKanji\tCancelAndIMEOff
Conversion\tOFF\tCancelAndIMEOff
Conversion\tON\tIMEOn
DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tHenkan\tIMEOn
DirectInput\tKanji\tIMEOn
DirectInput\tMuhenkan\tIMEOn
DirectInput\tON\tIMEOn
Precomposition\tHankaku/Zenkaku\tCancelAndIMEOff
Precomposition\tHenkan\tCancelAndIMEOff
Precomposition\tKanji\tCancelAndIMEOff
Precomposition\tMuhenkan\tCancelAndIMEOff
Precomposition\tOFF\tCancelAndIMEOff
Precomposition\tON\tIMEOn
";

    const KOTOERI_TSV: &str = "status\tkey\tcommand
Composition\tHankaku/Zenkaku\tIMEOff
Composition\tKanji\tIMEOff
Composition\tOFF\tIMEOff
Composition\tON\tIMEOn
Conversion\tHankaku/Zenkaku\tIMEOff
Conversion\tKanji\tIMEOff
Conversion\tOFF\tIMEOff
Conversion\tON\tIMEOn
DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tKanji\tIMEOn
DirectInput\tON\tIMEOn
Precomposition\tHankaku/Zenkaku\tIMEOff
Precomposition\tKanji\tIMEOff
Precomposition\tOFF\tIMEOff
Precomposition\tON\tIMEOn
";

    /// `mobile.tsv` の該当行は `ms-ime.tsv` と同一（取得時に diff で確認）。
    const MOBILE_TSV: &str = MS_IME_TSV;

    // ADR-211: 上と同じ Mozc `b4bbc42f` の DirectInput の**全行**（修飾付きの行も含む）。「表の外で開くキーは F13 だけ」の完全性を固定する。
    // TSV は同梱しないので、Mozc の更新でこのテストは落ちない（拾うには手で取り直す）。
    const MS_IME_DIRECT_INPUT: &str = "DirectInput\tEisu\tIMEOn
DirectInput\tF13\tIMEOn
DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tHenkan\tReconvert
DirectInput\tHiragana\tIMEOn
DirectInput\tKanji\tIMEOn
DirectInput\tKatakana\tIMEOn
DirectInput\tON\tIMEOn
";
    const ATOK_DIRECT_INPUT: &str = "DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tHenkan\tIMEOn
DirectInput\tKanji\tIMEOn
DirectInput\tMuhenkan\tIMEOn
DirectInput\tON\tIMEOn
DirectInput\tShift Henkan\tReconvert
";
    const KOTOERI_DIRECT_INPUT: &str = "DirectInput\tCtrl Shift r\tReconvert
DirectInput\tHankaku/Zenkaku\tIMEOn
DirectInput\tKanji\tIMEOn
DirectInput\tON\tIMEOn
";

    /// awase の打鍵時予測の表(`TableKey`)が持つキーの Mozc 名（`key_effect_predictor.rs::TableKey::from_vk` の VK に対応する名前）。
    const TABLE_KEY_MOZC_NAMES: &[&str] = &[
        "Eisu",
        "Hankaku/Zenkaku",
        "Henkan",
        "Hiragana",
        "Kanji",
        "Katakana",
        "Muhenkan",
        "ON",
    ];

    #[test]
    fn passive_open_keys_outside_table_match_mozc_direct_input_rows() {
        // (session_keymap, DirectInput の全行)。MS-IME(2)・MOBILE(4)・不在・NONE・CUSTOM で表なしは MS-IME 相当。
        let cases: [(Option<i64>, Option<&str>, &str); 8] = [
            (Some(2), None, MS_IME_DIRECT_INPUT),
            (Some(4), None, MS_IME_DIRECT_INPUT),
            (None, None, MS_IME_DIRECT_INPUT),
            (Some(-1), None, MS_IME_DIRECT_INPUT),
            (Some(0), None, MS_IME_DIRECT_INPUT),
            (Some(0), Some(""), MS_IME_DIRECT_INPUT),
            (Some(1), None, ATOK_DIRECT_INPUT),
            (Some(3), None, KOTOERI_DIRECT_INPUT),
        ];
        for (session, table, rows) in cases {
            // 無修飾のキー名（空白なし）で、DirectInput が IMEOn の行。表のキーを除く。
            let mut outside: Vec<&str> = rows
                .lines()
                .filter_map(|l| {
                    let mut c = l.split('\t');
                    let (_status, key, cmd) = (c.next()?, c.next()?, c.next()?);
                    (cmd == "IMEOn" && !key.contains(' ') && !TABLE_KEY_MOZC_NAMES.contains(&key))
                        .then_some(key)
                })
                .collect();
            outside.sort_unstable();
            let names = passive_open_vk_names_outside_table(session, table);
            let expected: Vec<&str> = names.iter().map(|n| n.trim_start_matches("VK_")).collect();
            assert_eq!(outside, expected, "session={session:?} table={table:?}");
        }
    }

    #[test]
    fn passive_open_keys_outside_table_are_empty_for_custom_with_table_and_unknown() {
        assert!(
            passive_open_vk_names_outside_table(Some(0), Some("DirectInput\tF13\tIMEOn\n"))
                .is_empty()
        );
        assert!(passive_open_vk_names_outside_table(Some(99), None).is_empty());
    }

    #[test]
    fn preset_table_matches_mozc_tsv() {
        for (preset, tsv) in [
            (Preset::MsIme, MS_IME_TSV),
            (Preset::Atok, ATOK_TSV),
            (Preset::Kotoeri, KOTOERI_TSV),
            (Preset::Mobile, MOBILE_TSV),
        ] {
            for vk_name in ROLE_CANDIDATE_VK_NAMES {
                assert_eq!(
                    custom_table_has_toggle(tsv, vk_name),
                    preset.toggle_vk_names().contains(vk_name),
                    "{preset:?} {vk_name}"
                );
            }
        }
    }

    #[test]
    fn preset_direct_input_vk_names_match_mozc_rows() {
        for (preset, rows) in [
            (Preset::MsIme, MS_IME_DIRECT_INPUT),
            (Preset::Mobile, MS_IME_DIRECT_INPUT),
            (Preset::Atok, ATOK_DIRECT_INPUT),
            (Preset::Kotoeri, KOTOERI_DIRECT_INPUT),
        ] {
            let table = parse_custom_keymap_table(rows);
            for vk_name in ["VK_NONCONVERT", "VK_CONVERT"] {
                assert_eq!(
                    KeyStates::of(&table, vk_name).0[Status::DirectInput.index()].is_some(),
                    preset.direct_input_vk_names().contains(&vk_name),
                    "{preset:?} {vk_name}"
                );
            }
        }
    }

    fn effect(
        session: Option<i64>,
        table: Option<&str>,
        overlays: &[i64],
        vk: &str,
    ) -> KeyDirectInputEffect {
        direct_input_effect(session, table, overlays, vk)
    }

    #[test]
    fn direct_input_effect_follows_the_preset_table_in_adr255() {
        use KeyDirectInputEffect::{HasFunction, NoFunction};
        // (session, 無変換, 変換): 決定2-6 の表。未設定・NONE・空の CUSTOM は MS-IME。
        for (session, muhenkan, henkan) in [
            (Some(SESSION_KEYMAP_MSIME), NoFunction, HasFunction),
            (Some(SESSION_KEYMAP_MOBILE), NoFunction, HasFunction),
            (None, NoFunction, HasFunction),
            (Some(SESSION_KEYMAP_NONE), NoFunction, HasFunction),
            (Some(SESSION_KEYMAP_CUSTOM), NoFunction, HasFunction),
            (Some(SESSION_KEYMAP_ATOK), HasFunction, HasFunction),
            (Some(SESSION_KEYMAP_KOTOERI), NoFunction, NoFunction),
        ] {
            assert_eq!(
                effect(session, None, &[], "VK_NONCONVERT"),
                muhenkan,
                "{session:?}"
            );
            assert_eq!(
                effect(session, None, &[], "VK_CONVERT"),
                henkan,
                "{session:?}"
            );
        }
    }

    #[test]
    fn direct_input_effect_custom_table_rows() {
        use KeyDirectInputEffect::{HasFunction, NoFunction};
        let c = Some(SESSION_KEYMAP_CUSTOM);
        // 行なし=NoFunction。他キーの行は関係ない。
        assert_eq!(
            effect(c, Some("DirectInput\tON\tIMEOn\n"), &[], "VK_NONCONVERT"),
            NoFunction
        );
        // IMEOn・InsertSpace・Reconvert のどれでも行があれば機能あり(R4-M2)。
        for cmd in ["IMEOn", "InsertSpace", "Reconvert"] {
            let t = format!("DirectInput\tMuhenkan\t{cmd}\n");
            assert_eq!(
                effect(c, Some(&t), &[], "VK_NONCONVERT"),
                HasFunction,
                "{cmd}"
            );
        }
        // 別名 Direct。
        assert_eq!(
            effect(c, Some("Direct\tHenkan\tIMEOn\n"), &[], "VK_CONVERT"),
            HasFunction
        );
        // 修飾付きの行だけ=無修飾は NoFunction(R4-S3)。
        assert_eq!(
            effect(
                c,
                Some("DirectInput\tShift Henkan\tIMEOn\n"),
                &[],
                "VK_CONVERT"
            ),
            NoFunction
        );
        // DirectInput 以外の状態の行は数えない。
        assert_eq!(
            effect(
                c,
                Some("Precomposition\tMuhenkan\tIMEOff\n"),
                &[],
                "VK_NONCONVERT"
            ),
            NoFunction
        );
    }

    #[test]
    fn direct_input_effect_overlay_and_unknown_inputs() {
        use KeyDirectInputEffect::{HasFunction, Unknown};
        let known = SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF;
        for vk in ["VK_NONCONVERT", "VK_CONVERT"] {
            assert_eq!(
                effect(Some(SESSION_KEYMAP_KOTOERI), None, &[known], vk),
                HasFunction
            );
            // 未知のオーバーレイは Unknown(既知と並んでいても)。
            assert_eq!(
                effect(Some(SESSION_KEYMAP_KOTOERI), None, &[999], vk),
                Unknown
            );
            assert_eq!(
                effect(Some(SESSION_KEYMAP_KOTOERI), None, &[known, 999], vk),
                Unknown
            );
            // 未知の session_keymap。
            assert_eq!(effect(Some(99), None, &[], vk), Unknown);
        }
        // 候補外のキーは Unknown。
        assert_eq!(
            effect(Some(SESSION_KEYMAP_KOTOERI), None, &[], "VK_F13"),
            Unknown
        );
    }

    #[test]
    fn presets_are_dispatched_by_raw_session_keymap() {
        for session in [
            SESSION_KEYMAP_ATOK,
            SESSION_KEYMAP_MSIME,
            SESSION_KEYMAP_KOTOERI,
            SESSION_KEYMAP_MOBILE,
        ] {
            for vk_name in HZ {
                assert_eq!(
                    key_role(Some(session), None, &[], vk_name),
                    Some(KeyRole::ImeToggle)
                );
            }
            // ATOK の変換/無変換（Composition で Convert/ToggleAlphanumericMode）・
            // MS-IME の F13（DirectInput 行のみ）は受動。
            for vk_name in ["VK_CONVERT", "VK_NONCONVERT", "VK_F13"] {
                assert_eq!(key_role(Some(session), None, &[], vk_name), None);
            }
        }
    }

    #[test]
    fn kotoeri_or_mobile_ignores_a_stale_custom_table() {
        // 半角/全角を別機能にした古い custom 表が残っていても、プリセットの定数表を使う。
        let stale = custom("DirectInput\tHankaku/Zenkaku\tCompositionModeHiragana\n");
        assert_eq!(role_in_custom(&stale, HZ[0]), None);
        for session in [SESSION_KEYMAP_KOTOERI, SESSION_KEYMAP_MOBILE] {
            assert_eq!(
                key_role(Some(session), Some(&stale), &[], HZ[0]),
                Some(KeyRole::ImeToggle)
            );
        }
    }

    #[test]
    fn default_keymap_cases_use_the_msime_table() {
        let empty = "";
        for (session, table) in [
            (None, None),
            (Some(SESSION_KEYMAP_NONE), None),
            (Some(SESSION_KEYMAP_CUSTOM), None),
            (Some(SESSION_KEYMAP_CUSTOM), Some(empty)),
        ] {
            assert_eq!(
                key_role(session, table, &[], HZ[1]),
                Some(KeyRole::ImeToggle),
                "{session:?} {table:?}"
            );
        }
    }

    #[test]
    fn unknown_session_keymap_is_passive() {
        // CHROMEOS(5)・OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF(100)・未知の値。
        for session in [5, 100, 999] {
            assert_eq!(key_role(Some(session), None, &[], HZ[0]), None);
        }
    }

    // ---- CUSTOM の状態表 ----

    #[test]
    fn custom_toggle_on_hankaku_zenkaku_and_its_aliases() {
        let table = custom(&toggle_rows("Hankaku/Zenkaku"));
        for vk_name in HZ {
            assert_eq!(role_in_custom(&table, vk_name), Some(KeyRole::ImeToggle));
        }
        // 別名・大文字小文字の違いも同じキー（Mozc key_parser）。
        let alias = custom(&toggle_rows("zenkaku"));
        assert_eq!(role_in_custom(&alias, HZ[0]), Some(KeyRole::ImeToggle));
    }

    /// 決定13（確定、T15）: DirectInput の `CompositionMode*`・旧名 `InputMode*` は Open に数える（実機確認済み、T1(c)）。
    #[test]
    fn direct_input_mode_command_counts_as_open() {
        for command in [
            "CompositionModeHiragana",
            "InputModeHiragana",
            "CompositionModeFullKatakana",
        ] {
            let table = custom(&format!(
                "DirectInput\tHankaku/Zenkaku\t{command}\n\
                 Precomposition\tHankaku/Zenkaku\tIMEOff\n\
                 Composition\tHankaku/Zenkaku\tIMEOff\n\
                 Conversion\tHankaku/Zenkaku\tIMEOff\n"
            ));
            assert_eq!(
                role_in_custom(&table, HZ[0]),
                Some(KeyRole::ImeToggle),
                "{command}"
            );
        }
    }

    /// Open に数えるのは DirectInput の絶対設定系だけ。他の状態の `CompositionMode*`、相対トグル系、
    /// 閉じる側が揃わない表は、従来どおり受動。
    #[test]
    fn mode_commands_outside_direct_input_or_relative_toggles_stay_passive() {
        // DirectInput が相対トグル（開くとは限らない）。
        let relative = custom(
            "DirectInput\tHankaku/Zenkaku\tToggleAlphanumericMode\n\
             Precomposition\tHankaku/Zenkaku\tIMEOff\n\
             Composition\tHankaku/Zenkaku\tIMEOff\n\
             Conversion\tHankaku/Zenkaku\tIMEOff\n",
        );
        assert_eq!(role_in_custom(&relative, HZ[0]), None);
        // 開状態の側が閉じない（Composition だけモード指定）。
        let not_closing = custom(
            "DirectInput\tHankaku/Zenkaku\tCompositionModeHiragana\n\
             Precomposition\tHankaku/Zenkaku\tIMEOff\n\
             Composition\tHankaku/Zenkaku\tCompositionModeHiragana\n\
             Conversion\tHankaku/Zenkaku\tIMEOff\n",
        );
        assert_eq!(role_in_custom(&not_closing, HZ[0]), None);
    }

    #[test]
    fn suggestion_inherits_composition_but_its_own_row_wins() {
        // Suggestion 行が無い → Composition の IMEOff を継承してトグル（上のテスト）。
        // Suggestion にだけ別コマンド → トグルでない（決定11）。
        let table = custom(&format!(
            "{}Suggestion\tHankaku/Zenkaku\tCommit\n",
            toggle_rows("Hankaku/Zenkaku")
        ));
        assert_eq!(role_in_custom(&table, HZ[0]), None);
        // ZeroQuerySuggestion（Precomposition を継承）・Prediction（Conversion を継承）も同じ。
        for state in ["ZeroQuerySuggestion", "Prediction"] {
            let table = custom(&format!("{}{state}\tF13\tCommit\n", toggle_rows("F13")));
            assert_eq!(role_in_custom(&table, "VK_F13"), None, "{state}");
        }
    }

    #[test]
    fn missing_open_state_row_is_passive() {
        let table = custom(
            "DirectInput\tHankaku/Zenkaku\tIMEOn\n\
             Precomposition\tHankaku/Zenkaku\tIMEOff\n\
             Conversion\tHankaku/Zenkaku\tIMEOff\n",
        );
        assert_eq!(role_in_custom(&table, HZ[0]), None);
    }

    #[test]
    fn later_row_for_the_same_state_wins() {
        let table = custom(&format!(
            "{}DirectInput\tHankaku\tReconvert\n",
            toggle_rows("Hankaku/Zenkaku")
        ));
        assert_eq!(role_in_custom(&table, HZ[0]), None);
        // `Direct` は DirectInput の別名。
        let table = custom(&format!(
            "DirectInput\tF14\tReconvert\n{}",
            toggle_rows("F14").replace("DirectInput", "Direct")
        ));
        assert_eq!(role_in_custom(&table, "VK_F14"), Some(KeyRole::ImeToggle));
    }

    #[test]
    fn custom_without_on_off_rows_is_passive() {
        // awase が送る VK_IME_ON/OFF を GJI が無視する表では、トグル形でも受動（決定4）。
        let bare = format!("status\tkey\tcommand\n{}", toggle_rows("Hankaku/Zenkaku"));
        assert_eq!(role_in_custom(&bare, HZ[0]), None);
        let off_missing_in_conversion = format!(
            "status\tkey\tcommand\nDirectInput\tON\tIMEOn\nPrecomposition\tOFF\tIMEOff\n\
             Composition\tOFF\tIMEOff\n{}",
            toggle_rows("Hankaku/Zenkaku")
        );
        assert_eq!(role_in_custom(&off_missing_in_conversion, HZ[0]), None);
    }

    #[test]
    fn kanji_rows_are_not_mapped_to_any_candidate() {
        // Hankaku/Zenkaku を別機能にし Kanji 行だけトグル形 → 半角/全角は受動。
        let table = custom(&format!(
            "{}DirectInput\tHankaku/Zenkaku\tReconvert\n",
            toggle_rows("Kanji")
        ));
        assert_eq!(role_in_custom(&table, HZ[0]), None);
        assert_eq!(role_in_custom(&table, "VK_KANJI"), None);
    }

    #[test]
    fn modified_rows_are_out_of_scope() {
        let table = custom(&toggle_rows("Ctrl F13"));
        assert_eq!(role_in_custom(&table, "VK_F13"), None);
        let table = custom(&toggle_rows("Shift Hankaku/Zenkaku"));
        assert_eq!(role_in_custom(&table, HZ[0]), None);
    }

    #[test]
    fn non_candidate_keys_are_passive_even_when_toggle_shaped() {
        for (key, vk_name) in [
            ("Eisu", "VK_DBE_ALPHANUMERIC"),
            ("Katakana", "VK_DBE_KATAKANA"),
            ("Hiragana", "VK_DBE_HIRAGANA"),
            ("F1", "VK_F1"),
            ("F12", "VK_F12"),
            ("Kanji", "VK_KANJI"),
        ] {
            let table = custom(&toggle_rows(key));
            assert_eq!(role_in_custom(&table, vk_name), None, "{key}");
        }
    }

    #[test]
    fn f13_to_f24_in_custom() {
        for n in 13..=24 {
            let key = format!("F{n}");
            let table = custom(&toggle_rows(&key));
            assert_eq!(
                role_in_custom(&table, &format!("VK_{key}")),
                Some(KeyRole::ImeToggle)
            );
        }
        // BUG-64 型の残骸（F21=IMEOn だけ・F22=IMEOff だけ、方向固定の別キー）はどちらも受動。
        let leftover = custom(
            "DirectInput\tF21\tIMEOn\nPrecomposition\tF21\tIMEOn\n\
             Precomposition\tF22\tIMEOff\nComposition\tF22\tIMEOff\nConversion\tF22\tIMEOff\n",
        );
        assert_eq!(role_in_custom(&leftover, "VK_F21"), None);
        assert_eq!(role_in_custom(&leftover, "VK_F22"), None);
        // MS-IME プリセットをコピーした表の F13（DirectInput 行のみ）も受動。
        assert_eq!(role_in_custom(MS_IME_TSV, "VK_F13"), None);
    }

    #[test]
    fn henkan_muhenkan_in_custom() {
        let table = custom(&format!(
            "{}{}",
            toggle_rows("Henkan"),
            toggle_rows("Muhenkan")
        ));
        assert_eq!(
            role_in_custom(&table, "VK_CONVERT"),
            Some(KeyRole::ImeToggle)
        );
        assert_eq!(
            role_in_custom(&table, "VK_NONCONVERT"),
            Some(KeyRole::ImeToggle)
        );
        // ATOK プリセットをコピーした表（Composition で Convert）は受動。
        assert_eq!(role_in_custom(ATOK_TSV, "VK_CONVERT"), None);
        assert_eq!(role_in_custom(ATOK_TSV, "VK_NONCONVERT"), None);
        // Precomposition だけ IMEOff（入力中は閉じない）→ 受動（決定11）。
        let precomp_only =
            custom("DirectInput\tMuhenkan\tIMEOn\nPrecomposition\tMuhenkan\tCancelAndIMEOff\n");
        assert_eq!(role_in_custom(&precomp_only, "VK_NONCONVERT"), None);
    }

    #[test]
    fn overlay_makes_affected_keys_passive() {
        // CUSTOM で変換をトグルにしても、overlay 100 が全状態を IMEOn に書き換える
        // （Mozc の実効はトグルでない）ので受動。半角/全角は overlay の対象外でトグルのまま。
        let table = custom(&format!(
            "{}{}",
            toggle_rows("Henkan"),
            toggle_rows("Hankaku/Zenkaku")
        ));
        let overlay = [SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF];
        let custom_session = Some(SESSION_KEYMAP_CUSTOM);
        assert_eq!(
            key_role(custom_session, Some(&table), &[], "VK_CONVERT"),
            Some(KeyRole::ImeToggle)
        );
        for vk_name in ["VK_CONVERT", "VK_NONCONVERT"] {
            assert_eq!(
                key_role(custom_session, Some(&table), &overlay, vk_name),
                None
            );
        }
        assert_eq!(
            key_role(custom_session, Some(&table), &overlay, HZ[0]),
            Some(KeyRole::ImeToggle)
        );
        // 未知の overlay（OVERLAY_FOR_TEST 等）は書き換える行が分からないので全キー受動。
        assert_eq!(key_role(custom_session, Some(&table), &[999], HZ[0]), None);
        assert_eq!(
            key_role(Some(SESSION_KEYMAP_MSIME), None, &[999], HZ[0]),
            None
        );
    }

    // ---- ADR-247: CUSTOM の F キーの効果 ----

    fn effect_in_custom(
        table: &str,
        vk_name: &str,
        open: bool,
        composing: bool,
    ) -> Option<KeyModeEffect> {
        custom_key_mode_effect(
            Some(SESSION_KEYMAP_CUSTOM),
            Some(table),
            &[],
            vk_name,
            open,
            composing,
        )
    }

    #[test]
    fn custom_f_key_sets_half_alphanumeric_when_open() {
        use crate::command::GjiCompositionMode::HalfAlphanumeric;
        let table = custom(
            "Precomposition\tF16\tInputModeHalfAlphanumeric\nComposition\tF16\tCompositionModeHalfAlphanumeric\n",
        );
        let want = Some(KeyModeEffect {
            open: None,
            mode: Some(HalfAlphanumeric),
        });
        assert_eq!(effect_in_custom(&table, "VK_F16", true, false), want);
        assert_eq!(effect_in_custom(&table, "VK_F16", true, true), want);
        // 閉状態の行が無ければ予測しない。
        assert_eq!(effect_in_custom(&table, "VK_F16", false, false), None);
    }

    #[test]
    fn custom_f_key_absolute_mode_in_direct_input_opens() {
        use crate::command::GjiCompositionMode::Hiragana;
        let table = custom("DirectInput\tF17\tInputModeHiragana\n");
        assert_eq!(
            effect_in_custom(&table, "VK_F17", false, false),
            Some(KeyModeEffect {
                open: Some(true),
                mode: Some(Hiragana)
            })
        );
    }

    #[test]
    fn custom_f_key_ime_on_off_and_inheritance() {
        let table = custom("DirectInput\tF18\tIMEOn\nComposition\tF18\tIMEOff\n");
        assert_eq!(
            effect_in_custom(&table, "VK_F18", false, false),
            Some(KeyModeEffect {
                open: Some(true),
                mode: None
            })
        );
        // Precomposition の行が無く、Composition の行は継承されない（継承は Suggestion→Composition 方向だけ）。
        assert_eq!(effect_in_custom(&table, "VK_F18", true, false), None);
        assert_eq!(
            effect_in_custom(&table, "VK_F18", true, true),
            Some(KeyModeEffect {
                open: Some(false),
                mode: None
            })
        );
    }

    #[test]
    fn custom_f_key_effect_ignores_relative_toggles_presets_and_overlays() {
        let table = custom("Precomposition\tF19\tToggleAlphanumericMode\n");
        assert_eq!(effect_in_custom(&table, "VK_F19", true, false), None);
        let table = custom("Precomposition\tF16\tInputModeHalfAlphanumeric\n");
        // プリセット・表なし・オーバーレイあり・候補外のキーは評価しない。
        assert_eq!(
            custom_key_mode_effect(
                Some(SESSION_KEYMAP_ATOK),
                Some(&table),
                &[],
                "VK_F16",
                true,
                false
            ),
            None
        );
        assert_eq!(
            custom_key_mode_effect(
                Some(SESSION_KEYMAP_CUSTOM),
                Some(&table),
                &[999],
                "VK_F16",
                true,
                false
            ),
            None
        );
        assert_eq!(effect_in_custom(&table, "VK_A", true, false), None);
    }

    /// BUG-244: CUSTOM の表のひらがな・英数の行も読む（閉状態のひらがなで開く、開状態の英数で半角英数へ SET）。
    /// 行が無ければ予測しない（未学習でも「ひらがなは開く」と決め打ちしない）。
    #[test]
    fn custom_mode_keys_effect_from_rows() {
        use crate::command::GjiCompositionMode::{HalfAlphanumeric, Hiragana};
        let table = custom(
            "DirectInput\tHiragana\tIMEOn\nPrecomposition\tHiragana\tInputModeHiragana\nPrecomposition\tEisu\tInputModeHalfAlphanumeric\n",
        );
        assert_eq!(
            effect_in_custom(&table, "VK_DBE_HIRAGANA", false, false),
            Some(KeyModeEffect {
                open: Some(true),
                mode: None
            })
        );
        assert_eq!(
            effect_in_custom(&table, "VK_DBE_HIRAGANA", true, false),
            Some(KeyModeEffect {
                open: None,
                mode: Some(Hiragana)
            })
        );
        assert_eq!(
            effect_in_custom(&table, "VK_DBE_ALPHANUMERIC", true, false),
            Some(KeyModeEffect {
                open: None,
                mode: Some(HalfAlphanumeric)
            })
        );
        // 行の無いキー・状態は予測しない。
        assert_eq!(
            effect_in_custom(&table, "VK_DBE_KATAKANA", false, false),
            None
        );
        assert_eq!(
            effect_in_custom(&table, "VK_DBE_ALPHANUMERIC", false, false),
            None
        );
        // 開閉トグルの役割の候補には入らない（受動の予測だけ）。
        assert_eq!(
            key_role(
                Some(SESSION_KEYMAP_CUSTOM),
                Some(&table),
                &[],
                "VK_DBE_HIRAGANA"
            ),
            None
        );
    }

    /// ADR-256: プリセットの F13〜F24 の行の有無を Mozc の TSV（候補キーの行の抜き出し）と突き合わせる。
    #[test]
    fn preset_fkey_function_matches_mozc_tsv() {
        for (session, tsv) in [
            (Some(SESSION_KEYMAP_MSIME), MS_IME_TSV),
            (Some(SESSION_KEYMAP_ATOK), ATOK_TSV),
            (Some(SESSION_KEYMAP_KOTOERI), KOTOERI_TSV),
            (Some(SESSION_KEYMAP_MOBILE), MOBILE_TSV),
            (None, MS_IME_TSV),
        ] {
            for n in 13..=24 {
                let key = format!("F{n}");
                let in_tsv = tsv
                    .lines()
                    .any(|l| l.split('\t').nth(1) == Some(key.as_str()));
                let expected = if in_tsv {
                    FKeyFunction::HasFunction
                } else {
                    FKeyFunction::NoFunction
                };
                assert_eq!(
                    fkey_function(session, None, &[], &format!("VK_{key}")),
                    expected,
                    "{session:?} {key}"
                );
            }
        }
    }

    /// ADR-256: CUSTOM は状態・コマンド・修飾を問わず行があれば機能あり。F13〜F24 以外・overlay・未知の設定は Unknown。
    #[test]
    fn fkey_function_custom_rows_and_unknowns() {
        let table = custom("DirectInput\tF17\tIMEOn\nPrecomposition\tShift F19\tCommit\n");
        let f = |vk: &str| fkey_function(Some(SESSION_KEYMAP_CUSTOM), Some(&table), &[], vk);
        assert_eq!(f("VK_F17"), FKeyFunction::HasFunction);
        assert_eq!(
            f("VK_F19"),
            FKeyFunction::HasFunction,
            "修飾付きの行も数える"
        );
        assert_eq!(f("VK_F18"), FKeyFunction::NoFunction);
        assert_eq!(f("VK_F1"), FKeyFunction::Unknown);
        assert_eq!(f("VK_NONCONVERT"), FKeyFunction::Unknown);
        assert_eq!(f("F18"), FKeyFunction::Unknown);
        assert_eq!(
            fkey_function(
                Some(SESSION_KEYMAP_CUSTOM),
                Some(&table),
                &[SESSION_KEYMAP_OVERLAY_HENKAN_MUHENKAN_TO_IME_ON_OFF],
                "VK_F18"
            ),
            FKeyFunction::Unknown
        );
        assert_eq!(
            fkey_function(Some(99), None, &[], "VK_F18"),
            FKeyFunction::Unknown
        );
    }
}
