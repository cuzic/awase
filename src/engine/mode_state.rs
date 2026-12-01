//! 入力方式の確度付き状態モデル: `InputModeState` / `AssumedReason`。

/// 入力方式の確度付き状態。
///
/// `bool` では「観測値」と「IMM broken アプリ向け仮定値」を区別できず、
/// Chrome 等で stale な false に上書きされる問題があるため確度を保持する。
#[derive(
    strum::IntoStaticStr, Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub enum InputModeState {
    /// IMM クエリ等でローマ字入力と確認できた
    ObservedRomaji,
    /// IMM クエリ等でかな入力と確認できた（ひらがな・JISかな。英数とは区別する）
    ObservedKana,
    /// IMM クエリ等で英数モードと確認できた（半角英数・全角英数）
    ObservedEisu,
    /// 観測不能だが状況証拠から romaji と仮定（Chrome/UWP/Electron 等）
    AssumedRomaji { reason: AssumedReason },
    /// 不明（起動直後、フォーカス確定前等）
    Unknown,
}

/// `AssumedRomaji` の根拠
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AssumedReason {
    /// IMM ブリッジが broken と既知のクラス名（Chrome_WidgetWin_1 等）
    ImmBridgeBroken,
    /// フォーカス変更直後で観測確定前
    FocusTransition,
    /// AppKind が TsfNative/UWP で IMM クエリをスキップしている
    AppKindExcluded,
    /// 強制 ON ガード中（連続検出失敗による）
    ForceOnGuardActive,
    /// 左Shift単独タップによる「IME-ON 半角英数」トグルOFF直後の仮定値（後続の観測が再確認・
    /// 再訂正する）。経路は3つ: awase自身がVK_DBE_HIRAGANA注入+conv復元writeでかな入力へ戻した
    /// 直後（`kp_restore_kana_from_half_width`）、フォーカス変更でOSへは送らずトグルを下ろす直後
    /// （`ir_notify_focus_changed`のfocus-suspend）、mozc-shmの観測でMozc自身がかなへ追随済みと
    /// 確認した直後（`ir_do_abandon_half_width_alnum_from_mozc_shm`、ADR-291 D1′・BUG-231、
    /// OSへの書き込みは伴わない）。
    UserHalfWidthAlnumToggleOff,
    /// 物理モードキーの打鍵時点で、キーマップの表から予測した入力モード（ADR-191 決定3）。
    /// 観測ではない。settle 後の観測が確認・訂正する（読めないアプリでは予測が残る）。
    KeyEffectPrediction,
    /// awase の起動直後の既定値（`ImeModel::new()`）。まだ一度も観測していない。
    /// 閉の間は入力モードを観測しない（BUG-57 / ADR-239）ので、IME が閉で始まると開くまでこの値が残る
    /// （BUG-204 / ADR-266: 以前は `ObservedRomaji`＝「観測済み」と名乗っていた。挙動は同じ。
    /// `is_romaji_capable` は `ObservedRomaji` と `AssumedRomaji` を区別しない）。
    Startup,
    /// 回復キー（エンジン ON キー・`keys.ime_on` の修飾付きコンボ・トレイの「状態をリセット」、ADR-294）を押した後の
    /// 開・かな。観測ではない。後の観測が確認・訂正する（読めない窓では次の明示操作まで残る）。
    RecoveryKey,
}

impl InputModeState {
    /// ローマ字入力と判断できるかどうか。
    /// `ObservedRomaji` と `AssumedRomaji` を true とみなす。
    #[must_use]
    pub const fn is_romaji_capable(self) -> bool {
        matches!(self, Self::ObservedRomaji | Self::AssumedRomaji { .. })
    }
}
