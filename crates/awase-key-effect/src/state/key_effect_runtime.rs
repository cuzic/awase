//! ADR-195 段階4: 予測器（`key_effect_predictor.rs`）の実行時読込。
//!
//! `awase-keymap-learn::persist`（段階3の永続化フォーマット）が書き出した学習済み表を、
//! コンパイル時埋め込みの同梱表（`key_effect_table.rs`）の代わりに使う。読み込んだ表は
//! `KeyEffectPredicted`（belief更新）に使う。actuationの判定には原則使わない（ユーザー明示config・
//! 漢字0x19の固定Toggleは不変）。**唯一の例外**: 採用学習表が候補キー（半角/全角。ADR-199 T4の配線範囲）を
//! 開閉トグルでないと示すとき（ADR-195追記・ADR-199決定6-2、[`RuntimeTableCache::toggle_contradiction`]）だけ、
//! 役割由来の`shadow_action=Toggle`を外す（狭める方向だけ。[`key_shadow_action`]）。
//! 本モジュールは`Cell`の一覧と、その前計算フラグを用意するだけで、actuationのどの合流点も呼ばない。
//!
//! 安全側に倒す2つの経路（本タスクB-1 Blockerの核心）:
//! 1. **破損ファイルへの縮退**: サイズ上限超過・パース失敗・スキーマ版不一致は、
//!    無条件で同梱表へフォールバック（`RuntimeTableCache::get`が`None`を返す）。
//! 2. **縮退率チェック**: 変換対象になりえたセル（VK・変換モードが表現可能なセルの
//!    検索キー数。閉状態のセルは変換モード違いを1つの枠に畳む）のうち、実際に使える
//!    セル（予測ありで、畳んでも矛盾しないもの）の割合が[`MIN_COVERAGE_RATIO`]未満なら不採用。
//!
//! 同梱表とのセル突き合わせ（旧・不一致率5%判定）は行わない（ADR-196決定1e:
//! 内蔵表を審査官にしない。突き合わせ・再測定は学習プロセスの仕事）。
//!
//! # 表現の粒度の制約（既知の限界、フォローアップが必要）
//!
//! `awase-keymap-learn::model::Status.composing`は`bool`（入力中か否か）だが、
//! `key_effect_predictor::Stage`は`Typing`/`ConvSpace`/`ConvHenkan`/`ConvMuhenkan`の
//! 4種の入力中サブ状態を区別する（ADR195-T5がMealy機械で置き換える対象そのもの、
//! 隠れ状態）。本モジュールは`composing == true`を一律`Stage::Typing`に写像する
//! （表に無い場合に「入力中」の行で代用する、既存の`predict_in_table`のフォールバック
//! 規則と同じ精度への意図的な劣化——新しい未検証の推測ではない）。これにより
//! `ConvSpace`/`ConvHenkan`/`ConvMuhenkan`固有のセルは学習表からは再現できず、
//! 常に同梱表側の値に頼る（学習表側にそのセルが無いのと同義）。段階5（Mealy機械最小化）
//! が隠れ状態を含む表現へ永続化スキーマを拡張すれば解消する見込み（[`awase_keymap_learn::persist::CURRENT_SCHEMA_VERSION`]の
//! 版上げが必要）。

use awase_keymap_learn::model::{Disposition, Outcome};
use awase_keymap_learn::persist::{Fingerprint, PersistedCell, PersistedTable};
use awase_keymap_learn::staleness::{self, FingerprintProbe, Staleness};
use awase_keymap_learn::store::ImeKey;

use super::key_effect_predictor::{
    bundled_table, cell as make_cell, Cell, Conv, Disp, KeymapPreset, Stage, TableKey,
};
use super::key_effect_table::{toggle_contradiction, ToggleContradiction, NARROWABLE_KEYS};

/// 読み込むファイルの上限サイズ。壊れた/異常に巨大なファイルを丸ごとメモリに載せない
/// （B-1 Blockerの「ファイルサイズに上限を設ける」）。
pub const MAX_TABLE_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// 変換できた（＝実際に使える）セルの割合がこれ未満なら不採用（縮退率チェックの裏返し。
/// ADR本文の「縮退率20%」＝カバレッジ80%を暫定既定値とする）。分母は
/// [`coverage_slot_count`]（畳んだ後に変換対象になりえた検索キー数）。
pub const MIN_COVERAGE_RATIO: f64 = 0.80;

/// `key_effect_io::load_runtime_table`が採用しなかった理由（ログ・診断用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RejectReason {
    /// ファイルが存在しない（未学習、正常系）。
    NotFound,
    /// ファイルは存在するが読み取りに失敗した（権限・排他ロック等、異常系）。
    Io,
    TooLarge,
    Parse,
    SchemaVersionMismatch,
    /// `(status, key)`の重複エントリがある（[`persist::LoadError::DuplicateCell`]）。
    DuplicateCell,
    /// どの IME で学習した表か分からない（[`LoadError::UnidentifiedIme`]、ADR-296）。再学習が要る。
    ///
    /// [`LoadError::UnidentifiedIme`]: awase_keymap_learn::persist::LoadError::UnidentifiedIme
    UnidentifiedIme,
    /// 変換できたセルの割合が[`MIN_COVERAGE_RATIO`]未満。
    CoverageTooLow {
        coverage: f64,
    },
    /// 書き手（学習プロセス）の採否判定（[`awase_keymap_learn::judgement::TableJudgement`]）が
    /// `Accepted`でない（`Rejected`・`NeedsConfirmation`のいずれか）、または判定フィールド
    /// 自体が無い（`judgement: None`、1e前半以前に書かれたv2ファイル）（ADR196-T2決定1e、
    /// opus-adversarial-consult 2026-09-23 C-3: 判定を書いても読み手が読まなければ、
    /// 書いたのに効かない状態になる）。
    NotAccepted {
        judgement: Option<awase_keymap_learn::judgement::TableJudgement>,
    },
    /// 学習時点のキーマップ指紋が現在のキーマップと一致しない/確認できない（[`staleness::check`]が
    /// `Fresh`以外）。判定は書き手の採否判定のやり直しではなく、「表が測った構成と今の構成が
    /// 同じか」の照合（ADR-196決定1eの「判定をやり直さない」は正答率等の採否判定を指す）。
    Stale(Staleness),
}

impl std::fmt::Display for RejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "ファイル未学習（存在しない）"),
            Self::Io => write!(f, "読み取り失敗"),
            Self::TooLarge => write!(f, "ファイルサイズが上限({MAX_TABLE_FILE_BYTES}バイト)超過"),
            Self::Parse => write!(f, "パース失敗"),
            Self::SchemaVersionMismatch => write!(f, "スキーマ版不一致"),
            Self::DuplicateCell => write!(f, "(status, key)の重複エントリ"),
            Self::UnidentifiedIme => {
                write!(f, "どのIMEで学習した表か分からない（学習し直しが必要）")
            }
            Self::CoverageTooLow { coverage } => {
                write!(f, "変換できたセルの割合が低すぎる(coverage={coverage:.2})")
            }
            Self::NotAccepted { judgement } => {
                write!(
                    f,
                    "書き手の採否判定がAcceptedでない(judgement={judgement:?})"
                )
            }
            Self::Stale(staleness) => write!(
                f,
                "学習時のキーマップ構成と現在の構成が一致しない(staleness={staleness:?})"
            ),
        }
    }
}

/// `PersistedCell`一覧を`key_effect_predictor::Cell`一覧へ変換する。表現できないセル
/// （VKが表に無い・変換モードが表現不能・`prediction: None`＝未測定または非決定と判定済み）は
/// 結果に含めない（「予測なし」に読み替える、B-1 Blockerの縮退経路）。
///
/// 閉セルは`conv: None`（ワイルドカード）へ変換されるため、閉状態の変換モードだけが違う
/// 複数セル（例: mode 0x09 と 0x00）が同じ検索キー`(stage, key)`に潰れる。潰れた先を
/// 反復順（`HashMap`由来の書き出し順）で先勝ちにすると採用セルが実行ごとに変わる（B-2）ため、
/// [`merge_closed_cells`]で入力順に依存しない形へ畳む。
pub fn convert_cells(cells: &[PersistedCell]) -> Vec<Cell> {
    let mut out: Vec<Cell> = Vec::new();
    // 検索キーごとの閉セル群（キー出現順は結果の並びにだけ影響し、内容には影響しない）。
    let mut closed_groups: Vec<Vec<Cell>> = Vec::new();
    for c in cells.iter().filter_map(convert_cell) {
        if c.open() {
            out.push(c);
        } else if let Some(g) = closed_groups
            .iter_mut()
            .find(|g| g[0].stage() == c.stage() && g[0].key() == c.key())
        {
            g.push(c);
        } else {
            closed_groups.push(vec![c]);
        }
    }
    out.extend(closed_groups.iter().filter_map(|g| merge_closed_cells(g)));
    out
}

/// 学習表の生セル1件が、予測（[`convert_cells`]）に**採用されていれば**使われるか（ADR-259 決定2。不具合報告の印）。
///
/// 実際に使われているかは、表の採否（`in_use`・`use_learned_keymap_table`）で決まる。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellUse {
    /// 予測に使われる。
    Used,
    /// 予測が無い（`prediction: None`、非決定と判定済み・未測定）。
    NoPrediction,
    /// キーが予測の表に無い（`TableKey::from_vk`。学習キーのうち 0x41〈`A`〉など）。`!k`。
    NoKey,
    /// 開状態で変換モードが`Conv`に表せず捨てられた。`!m`。
    ModeUnrepresentable,
    /// 閉状態の同じ`(stage, key)`のセルどうしで`after_open`か`disp`が食い違い、グループごと捨てられた。`!c`。
    ClosedGroupDropped,
    /// 閉グループの押下後の変換モードだけが食い違い、予測には使われるが追跡が捨てられる。`~`。
    ClosedGroupTrackingDropped,
}

/// 生セルごとの [`CellUse`]（入力と同じ順、同じ長さ）。判定は`convert_cells`と同じ
/// `lookup_slot`・`convert_cell`・`merge_closed_cells`を通す（写し直すと予測側が変わったときにずれる）。
/// 優先は `NoKey` > `ModeUnrepresentable`（`lookup_slot`はキーの判定を先に行う）。
#[must_use]
pub fn classify_cell_use(cells: &[PersistedCell]) -> Vec<CellUse> {
    let mut out = vec![CellUse::Used; cells.len()];
    // 閉セルのグループ: (stage, key, 生セルの添字)。
    let mut groups: Vec<(Stage, TableKey, Vec<usize>)> = Vec::new();
    for (i, pc) in cells.iter().enumerate() {
        if TableKey::from_vk(pc.key.0).is_none() {
            out[i] = CellUse::NoKey;
            continue;
        }
        if lookup_slot(pc).is_none() {
            out[i] = CellUse::ModeUnrepresentable;
            continue;
        }
        let Some(cell) = convert_cell(pc) else {
            out[i] = CellUse::NoPrediction;
            continue;
        };
        if cell.open() {
            continue;
        }
        if let Some(g) = groups
            .iter_mut()
            .find(|g| g.0 == cell.stage() && g.1 == cell.key())
        {
            g.2.push(i);
        } else {
            groups.push((cell.stage(), cell.key(), vec![i]));
        }
    }
    for (_, _, idx) in &groups {
        let group: Vec<Cell> = idx
            .iter()
            .filter_map(|&i| convert_cell(&cells[i]))
            .collect();
        let mark = match merge_closed_cells(&group) {
            None => Some(CellUse::ClosedGroupDropped),
            Some(_)
                if group
                    .iter()
                    .any(|c| c.after_conv() != group[0].after_conv()) =>
            {
                Some(CellUse::ClosedGroupTrackingDropped)
            }
            Some(_) => None,
        };
        if let Some(mark) = mark {
            for &i in idx {
                out[i] = mark;
            }
        }
    }
    out
}

/// 同じ`(stage, key)`の閉セル群を1セルへ畳む。開閉（`after_open`）と行方（`disp`）が全セルで
/// 一致するときだけ採用し、押下後の変換モードだけが食い違うなら`after_conv: None`
/// （「押下後の変換が不明」＝追跡を捨てる、既存の意味）にする。`after_open`/`disp`が食い違う
/// なら閉状態の隠れたモードに依存して予測できないので、セルごと落とす（「予測なし」）。
fn merge_closed_cells(group: &[Cell]) -> Option<Cell> {
    let first = group.first()?;
    if group
        .iter()
        .any(|c| c.after_open() != first.after_open() || c.disp() != first.disp())
    {
        return None;
    }
    let after_conv = if group.iter().all(|c| c.after_conv() == first.after_conv()) {
        first.after_conv()
    } else {
        None
    };
    Some(make_cell(
        false,
        None,
        first.stage(),
        first.key(),
        first.after_open(),
        after_conv,
        first.disp(),
    ))
}

/// セルの検索キー`(open, conv, stage, key)`。VKまたは（開状態の）変換モードが表に表現できない
/// セルは`None`（そのセルは、予測の有無にかかわらず変換対象になりえない）。
fn lookup_slot(pc: &PersistedCell) -> Option<(bool, Option<Conv>, Stage, TableKey)> {
    let key = TableKey::from_vk(pc.key.0)?;
    // 開状態のセルだけ変換モードを持つ（閉セルは`conv: None`がワイルドカード、Cellの既存の約束）。
    // 開状態で変換モードが表現できないときはセルごと除外する（`open`かつ変換不能は無効な組み合わせ）。
    let conv = if pc.status.open {
        Some(Conv::from_raw(u32::from(pc.status.mode))?)
    } else {
        None
    };
    let stage = if pc.status.composing {
        Stage::Typing
    } else {
        Stage::None
    };
    Some((pc.status.open, conv, stage, key))
}

fn convert_cell(pc: &PersistedCell) -> Option<Cell> {
    let (open, conv, stage, key) = lookup_slot(pc)?;
    let outcome: Outcome = pc.prediction?;
    let after_open = outcome.status.open;
    let after_conv = if after_open {
        // 変換不能なモードへ遷移した場合は「押下後の変換が不明」として追跡を捨てる
        // （既存の`predict_in_table`が`after_conv: None`を「開く/閉じる遷移で不明」として扱うのと同じ扱い）。
        Conv::from_raw(u32::from(outcome.status.mode))
    } else {
        None
    };
    let disp = match outcome.disp {
        Disposition::None => Disp::None,
        Disposition::Kept => Disp::Kept,
        Disposition::Discarded => Disp::Discarded,
        Disposition::Committed => Disp::Committed,
    };
    Some(make_cell(
        open, conv, stage, key, after_open, after_conv, disp,
    ))
}

/// 縮退率チェックの分母: 畳んだ後に変換対象になりえたセル数（検索キーの異なり数）。
///
/// 生セル数を分母にすると、閉状態の変換モード違いのセル（[`merge_closed_cells`]で1枠に畳まれる）や、
/// 変換モードを`Conv`で表せない開状態のセル（MS-IME本体など、そもそも表に入らない）まで
/// 「変換できなかった」と数えてしまい、学習が成功していてもカバレッジが基準を下回る
/// （実機CI実測: GJI+ATOK 0.782、MS-IME本体 0.52〜0.53。いずれも`mismatch`は0.000）。
/// 分母に数えないのは変換モード側の表現限界だけ。次は枠に数え、縮退の証拠としてカバレッジを下げる:
/// - 予測なし（`prediction: None`＝非決定と判定済み・未測定）のセル（学習側が決められなかった）。
/// - 表に無いVKのセル（生の表が想定外のキーを含む＝破損・別物の疑い。セルごとに1枠）。
pub fn coverage_slot_count(raw: &[PersistedCell]) -> usize {
    let mut slots: Vec<(Stage, TableKey)> = Vec::new();
    let mut open_slots: Vec<(Conv, Stage, TableKey)> = Vec::new();
    let unknown_vk = raw
        .iter()
        .filter(|pc| TableKey::from_vk(pc.key.0).is_none())
        .count();
    for (open, conv, stage, key) in raw.iter().filter_map(lookup_slot) {
        match (open, conv) {
            (true, Some(conv)) => {
                if !open_slots.contains(&(conv, stage, key)) {
                    open_slots.push((conv, stage, key));
                }
            }
            _ => {
                // 閉状態は変換モード違いを1枠に畳む（`convert_cells`の畳み込みと同じ単位）。
                if !slots.contains(&(stage, key)) {
                    slots.push((stage, key));
                }
            }
        }
    }
    slots.len() + open_slots.len() + unknown_vk
}

/// 変換できたセルの割合（B-1 Blockerの縮退率チェック）。分母は[`coverage_slot_count`]。
#[must_use]
pub fn coverage_ratio(raw: &[PersistedCell], converted_len: usize) -> f64 {
    let slots = coverage_slot_count(raw);
    if slots == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let ratio = converted_len as f64 / slots as f64;
    ratio
}

/// `(status, key)`ペアで不一致セルを識別する（[`awase_keymap_learn::model::Status`]/
/// [`awase_keymap_learn::model::KeyId`]をそのまま使い、`PersistedCell`と同じ識別方式にする）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MismatchedCell {
    pub status: awase_keymap_learn::model::Status,
    pub key: awase_keymap_learn::model::KeyId,
}

/// 学習表と同梱表の第一段階の突き合わせ結果（[ADR-196](../../../docs/adr/196-keymap-learn-truth-priority.md)決定1b項目7〜9）。
///
/// 再測定（実際にIMEを再度叩いて元の学習値が再現するか確認する）は含まない
/// ——ここでの`mismatched`は「再測定が必要な候補」であり、呼び出し側（学習プロセス）が
/// 再測定した結果を[`awase_keymap_learn::judgement::CellReconciliation`]で確定させる。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundledDiff {
    /// 両方の表にあり、結果も一致したセル数。
    pub matched: u32,
    /// 両方の表にあるが結果が食い違うセル（再測定対象、順序は学習表側の入力順）。
    pub mismatched: Vec<MismatchedCell>,
    /// 学習表・同梱表の片方にしか無いセル数（突き合わせの分母に含めない）。
    pub only_in_one_table: u32,
}

/// 学習表を同梱表と突き合わせる（[ADR-196](../../../docs/adr/196-keymap-learn-truth-priority.md)決定1e第1項:「学習プロセスが内蔵表を参照できるようにする」の実装本体）。
///
/// `preset`は[`super::key_effect_predictor::KeyEffectKeymap::is_unmodified_bundled_config`]相当の判定
/// （呼び出し側の[`awase_gji_config::known_keymap`]等）で「既知構成である」と確認できた場合のみ
/// 渡すこと——カスタム構成では突き合わせに意味が無い（`mismatch_ratio`と同じ前提）。
///
/// 変換できない学習セル（`convert_cell`が`None`を返すもの: VK非対応・変換モード非表現・
/// `prediction: None`）は、同梱表側から見て「学習表に無い」＝`only_in_one_table`に数える
/// （このセルは学習表からは何も主張していないので、突き合わせの母数からは除きつつ、
/// 「表にのみ存在」の記録には残す）。
#[must_use]
pub fn diff_against_bundled(persisted: &[PersistedCell], preset: KeymapPreset) -> BundledDiff {
    diff_against_bundled_cells(persisted, bundled_table(preset))
}

/// 診断用: `pc`と同じ`(open, conv, stage, key)`の同梱表セルの結果を文字列にする
/// （不一致セルで、同梱表側が何と言っているかをログに残すため。突き合わせ判定には使わない）。
/// 変換できないセル・同梱表に無いセルは`None`。
#[must_use]
pub fn describe_bundled_cell(pc: &PersistedCell, preset: KeymapPreset) -> Option<String> {
    let converted = convert_cell(pc)?;
    let b = bundled_table(preset).iter().find(|b| {
        b.matches_lookup_key(
            converted.open(),
            converted.conv(),
            converted.stage(),
            converted.key(),
        )
    })?;
    Some(format!(
        "after_open={:?} after_conv={:?} disp={:?}",
        b.after_open(),
        b.after_conv(),
        b.disp()
    ))
}

/// 押下後の変換モードが**矛盾**するか。同梱表側の`None`は「不明（追跡を捨てた）」であって
/// 「変換モードが変わらない」等の主張ではないため、同梱表が`None`なら矛盾とみなさない
/// （実測: GJI+ATOKで閉→開のセルは、同梱表が`after_conv: None`、学習側が実測モード`Some(x)`を
/// 持ち、旧・単純な`==`比較だと10セルが偽の不一致になった）。
///
/// 逆向き（学習側が`None`で同梱表が`Some`）は矛盾として数え続ける: 学習表が同梱表より
/// 情報を落としている（変換モードの追跡が途切れる）ことを、採否ゲートが検出できなくなるため
/// （code-review 2026-09-24 指摘）。
fn after_conv_conflicts(learned: Option<Conv>, bundled: Option<Conv>) -> bool {
    match (learned, bundled) {
        (_, None) => false,
        (Some(l), Some(b)) => l != b,
        (None, Some(_)) => true,
    }
}

/// [`diff_against_bundled`]の本体。テストで同梱表全体ではなく小さな合成`Cell`列を渡せるように
/// 分離している（`mismatch_ratio`と同じ理由）。
fn diff_against_bundled_cells(persisted: &[PersistedCell], bundled: &[Cell]) -> BundledDiff {
    let mut matched_bundled = vec![false; bundled.len()];
    let mut diff = BundledDiff::default();

    for pc in persisted {
        let Some(converted) = convert_cell(pc) else {
            diff.only_in_one_table += 1;
            continue;
        };
        let found = bundled.iter().enumerate().find(|(_, b)| {
            b.matches_lookup_key(
                converted.open(),
                converted.conv(),
                converted.stage(),
                converted.key(),
            )
        });
        match found {
            Some((idx, b)) => {
                matched_bundled[idx] = true;
                if converted.after_open() == b.after_open()
                    && !after_conv_conflicts(converted.after_conv(), b.after_conv())
                    && converted.disp() == b.disp()
                {
                    diff.matched += 1;
                } else {
                    diff.mismatched.push(MismatchedCell {
                        status: pc.status,
                        key: pc.key,
                    });
                }
            }
            None => diff.only_in_one_table += 1,
        }
    }
    diff.only_in_one_table +=
        u32::try_from(matched_bundled.iter().filter(|m| !**m).count()).unwrap_or(u32::MAX);

    diff
}

/// `key_effect_io::load_runtime_table`のfsを伴わない部分（テスト・CI検証双方から呼べるように分離）。
///
/// # Errors
/// 採用できない理由を[`RejectReason`]で返す。
pub fn validate_and_convert(
    table: &PersistedTable,
    current_fingerprint: FingerprintProbe,
) -> Result<Vec<Cell>, RejectReason> {
    if table.judgement != Some(awase_keymap_learn::judgement::TableJudgement::Accepted) {
        return Err(RejectReason::NotAccepted {
            judgement: table.judgement,
        });
    }
    // 学習時点のキーマップ指紋と現在の指紋を照合する（ADR-195段階8）。指紋を持たない表
    // （指紋配線前に書かれたもの）は`check`が`Fresh`にする＝従来どおり保護しない。
    let staleness = staleness::check(table, current_fingerprint);
    if staleness.is_stale() {
        return Err(RejectReason::Stale(staleness));
    }
    let converted = convert_cells(&table.cells);
    let coverage = coverage_ratio(&table.cells, converted.len());
    if coverage < MIN_COVERAGE_RATIO {
        return Err(RejectReason::CoverageTooLow { coverage });
    }
    Ok(converted)
}

/// 今のキーマップを当てている IME の学習結果の鍵（ADR-296）。
///
/// `mozc_active` は Mozc 系（Google 版以外の GJI 系）がアクティブか。キーマップは GJI の表の引き方を共有するが、
/// 別の IME なので GJI の学習結果は使わない（`None`）。
#[must_use]
pub const fn learned_table_owner(preset: KeymapPreset, mozc_active: bool) -> Option<ImeKey> {
    match preset {
        KeymapPreset::MsImeNative => Some(ImeKey::MsIme),
        KeymapPreset::Atok | KeymapPreset::MsIme | KeymapPreset::Custom => {
            if mozc_active {
                None
            } else {
                Some(ImeKey::Gji)
            }
        }
    }
}

/// 学習表由来で`shadow_action=Toggle`を外す（受動に狭める）か（ADR-195追記・ADR-199決定6-2/6-4）の、
/// 分岐部分の純関数。
///
/// `use_learned_keymap_table`（opt-out）と表の前計算結果（[`RuntimeTableCache::toggle_contradiction`]）の
/// 両方が真のときだけ外す。学習表が無い・棄却・未採用・opt-out は常に`false`（呼び出し側の役割を維持）。
/// IME種別による限定はしない: 学習表があるのは GJI と MS-IME 本体だけで、どちらも狭めは同様に適用する
/// （決定6-4。呼び出し側は`table_ime_kind()`が`None`の窓を先に除く）。
#[must_use]
pub const fn hz_omit_verdict(use_learned: bool, table_flag: bool) -> bool {
    hz_omit_may_apply(use_learned) && table_flag
}

/// [`hz_omit_verdict`]の前段（表を読む前に分かる条件）。偽なら表の同期読込を省ける。
#[must_use]
pub const fn hz_omit_may_apply(use_learned: bool) -> bool {
    use_learned
}

/// 無変換/変換の KeyDown で Engine に渡す単独タップの open 軸操作を決める純関数（ADR-199 決定16）:
/// `config由来.or(役割由来)`。`Runtime::enrich_thumb_key_role`の合成をホストテストできるよう切り出した。
///
/// 役割を引くのは、config 由来が無く（config が勝つ、決定8・Q2）・IME を同定でき（`table_ime_kind`）・修飾なし・
/// 非 injected のときだけ（injected は BUG-14 の原則でユーザー意図にしない。`role`は遅延評価で、引かない条件では
/// キーマップの取得も走らない）。引かないときは config 由来（無ければ`None`＝受動）に**戻す**ので、古い役割が残らない。
#[must_use]
pub fn thumb_forced_action(
    configured: Option<awase::types::ShadowImeAction>,
    ime_identified: bool,
    modified: bool,
    injected: bool,
    role: impl FnOnce() -> Option<awase::types::ShadowImeAction>,
) -> Option<awase::types::ShadowImeAction> {
    if configured.is_some() || !ime_identified || modified || injected {
        configured
    } else {
        role()
    }
}

/// 候補キー（無修飾の打鍵）に付ける役割由来の`shadow_action`（ADR-199 決定4・6・8）を決める純関数。
///
/// `Runtime::derive_key_shadow_action`が取得した値だけを受け取り、規則の組み合わせをここに閉じる。
/// GJI・MS-IME本体のどちらも、呼び出し元が対応する役割判定（`KeyEffectKeymap::gji_key_role`／
/// `msime_native_key_role`）を`keymap_role`に詰めて渡すだけで、この関数自体はIME種別を見ない
/// （ADR-199 T17 opusレビュー: 合流点を1つに保ち新しい判定点を作らないため、`msime_fixed_toggle`
/// という別引数は廃止した）。
///
/// - `explicit_overlap`: config.toml の無修飾 `ime_on`/`ime_off`/`ime_toggle` と重なる。真なら役割を付けない
///   （config が勝つ。重ねると Engine の照合と役割の両方が開閉を書き打ち消し合う、決定8・Q2）。
/// - `keymap_role`: `gji_key_role`／`msime_native_key_role`が返した役割。外側の`None`は「キーマップが
///   読めない・パースできない」（不明＝受動、決定6-3）。内側の`None`は「キーマップは読めたがこのキー・
///   この構成では役割が無い」（GJIのCUSTOMで別機能、MS-IME本体の互換モードでの半角/全角、決定17など）。
/// - 採用中の学習表がそのキーをトグルと矛盾すると示すとき（`learned_contradiction`、`use_learned`が真のときだけ有効）は
///   受動に狭める（決定6-2。狭める方向だけ）。
#[must_use]
pub fn key_shadow_action(
    explicit_overlap: bool,
    keymap_role: Option<Option<awase_gji_config::role::KeyRole>>,
    use_learned: bool,
    learned_contradiction: bool,
) -> Option<awase::types::ShadowImeAction> {
    if explicit_overlap {
        return None;
    }
    let role = keymap_role.flatten()?;
    if hz_omit_verdict(use_learned, learned_contradiction) {
        return None;
    }
    match role {
        awase_gji_config::role::KeyRole::ImeToggle => Some(awase::types::ShadowImeAction::Toggle),
    }
}

/// 候補キーの「この打鍵の最終的な`shadow_action`」のラッチ（`(scan_code, 判定)`）を進める純関数
/// （ADR-195追記の半角/全角ラッチを、ADR-199決定18(i)で候補キー全体の打鍵ごとのラッチに一般化した。
/// 値の意味はキーの種類で変えない: 判定は常に「付ける`shadow_action`（付けないなら`None`）」）。
///
/// - `reuse`（KeyUp、またはオートリピートの`was_down`なKeyDown）で、ラッチの scan_code（非0）が一致すれば
///   ラッチの判定を使う（`fresh`は呼ばない）。
/// - それ以外は`fresh`で判定を求める。非injectedのKeyDown（`fresh_down`）はその結果でラッチを**上書き**する。
///   KeyUp では消さない（ドレイン経路・救済窓の再入で同じ打鍵が2回 enrich されても Down→Up→Down→Up で
///   同じ結果になる）。
/// - 識別は vk でなく scan_code（`VK_DBE_*`はDown/Upでvkが変わりうる、BUG-131/132）。拡張ビットは照合しない:
///   半角/全角（0xF3/0xF4）・F13〜F24には、Left/Right Alt のような raw scan 同一で拡張ビットだけが違う双子キーが無い。
/// - `fresh`は表の同期読込（`RuntimeTableCache::get`）を含みうるので、`enrich_key_role`内で同期I/Oが走りうる
///   （スタンプ変化時のみ）。
///
/// 戻り値は`(判定, 新しいラッチ)`。
#[must_use]
pub fn latch_step<T: Copy>(
    latch: Option<(awase::types::ScanCode, T)>,
    reuse: bool,
    fresh_down: bool,
    scan: awase::types::ScanCode,
    fresh: impl FnOnce() -> T,
) -> (T, Option<(awase::types::ScanCode, T)>) {
    if reuse {
        if let Some((s, verdict)) = latch {
            if scan.0 != 0 && s == scan {
                return (verdict, latch);
            }
        }
    }
    let verdict = fresh();
    (
        verdict,
        if fresh_down {
            Some((scan, verdict))
        } else {
            latch
        },
    )
}

/// 候補キーの打鍵を、役割を引かずに受動（`shadow_action=None`）と決める条件（ADR-199 決定18）。
/// `Runtime::enrich_key_role`の`fresh`判定の前段で、ホストテストできるよう純関数にした。
///
/// - 修飾付き: IME 側で別意味を持ちうる（決定5）。
/// - F13〜F24（`is_fkey`）: injected（他プロセスの SendInput・awase 自身の専用 Fn キー、BUG-14）、
///   Up・リピートでラッチが一致しなかったとき（`reuse`。判定し直さず Allow 側、決定18(i)）、
///   同期キー（`keys.ime_detect`。`sync_direction`が付くと`shadow_toggled`は同期キー由来でも立つので、役割を付けると
///   書かなかった打鍵まで Suppress してしまう。決定9・Opus レビュー PR #328）。
#[must_use]
pub const fn passive_without_lookup(
    is_fkey: bool,
    modified: bool,
    injected: bool,
    reuse: bool,
    has_sync_direction: bool,
) -> bool {
    modified || (is_fkey && (injected || reuse || has_sync_direction))
}

/// 0x19（`VK_KANJI`）の打鍵で、`shadow_action` をどう決めるか（ADR-202 決定2・決定3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KanjiRolePlan {
    /// 静的 `Toggle`（hook が付けた値）のまま。GJI 以外（MS-IME 本体・ATOK 本体・未検出）は現行維持（決定2）。
    KeepStatic,
    /// 役割を付けず受動（`None`）。Ctrl・Shift・Win 付きは IME 側で別意味を持ちうる（決定3）。
    Passive,
    /// `Hankaku/Zenkaku` 行から役割を求める（GJI、決定1）。
    Derive,
}

/// 0x19 の `shadow_action` の決め方（ホストテスト用の純関数）。0x19 は物理的に Alt 付きで届くので、
/// Alt だけの修飾は受動にしない。
#[must_use]
pub const fn kanji_role_plan(is_gji: bool, ctrl: bool, shift: bool, win: bool) -> KanjiRolePlan {
    if !is_gji {
        KanjiRolePlan::KeepStatic
    } else if ctrl || shift || win {
        KanjiRolePlan::Passive
    } else {
        KanjiRolePlan::Derive
    }
}

/// 0x19 を受動（`shadow_action=None`、物理は素通し）にするか（ADR-208 L2 M-1、所有者決定）。
///
/// IME が TIP で未同定
/// （`table_ime_kind()==None`: 英語 IME・IME 無しの窓・起動直後）かつ `is_japanese_ime` が偽なら、0x19 は IME の開閉キーではなく
/// （US 配列の Alt+` 等）、静的 Toggle のままだと昇格しないのに Suppress して IME にも awase にも届かない二重の空振りになる。
/// `is_japanese_ime` が真（ATOK 等の未同定の日本語 IME）・同定済みは従来どおり（静的 Toggle／GJI は役割）。
#[must_use]
pub const fn kanji_passive_when_unidentified(ime_identified: bool, is_japanese_ime: bool) -> bool {
    !ime_identified && !is_japanese_ime
}

/// F13〜F24 のラッチを、`kp_stage_shadow_ime_toggle` の結果で確定する純関数（ADR-199 決定18(i)）。
///
/// - 最初の Down（非injected・`!was_down`、`fresh_first_down`）: `(scan, 実際に書いたか→Some(Toggle)/None)` で上書き。
/// - 非injectedの Up（`fresh_up`）でラッチの scan が一致したら**ラッチを捨てる**: 残すと、次の同じキーの Down が
///   `kp_run_inner` を通らない（`deliver_key_event` の早期 return 等）とき、Up だけが前回の `Some` で Suppress され
///   Down=Allow・Up=Suppress の非対称になる（Opus レビュー PR #328）。保留（旧 `try_hold_key`、2026-10-22 撤去）からの再入では
///   settle に届く前に return するので、Up の判定が2回目で変わることはない。
#[must_use]
pub fn settle_fkey_latch(
    latch: Option<(
        awase::types::ScanCode,
        Option<awase::types::ShadowImeAction>,
    )>,
    fresh_first_down: bool,
    fresh_up: bool,
    scan: awase::types::ScanCode,
    wrote: bool,
) -> Option<(
    awase::types::ScanCode,
    Option<awase::types::ShadowImeAction>,
)> {
    if fresh_first_down {
        return Some((scan, wrote.then_some(awase::types::ShadowImeAction::Toggle)));
    }
    if fresh_up && latch.is_some_and(|(s, _)| s == scan) {
        return None;
    }
    latch
}

/// [`keyup_follows_keydown`] の入力（BUG-173追補）。
#[derive(Debug, Clone, Copy)]
pub struct KeyUpLatchInput {
    pub scan: awase::types::ScanCode,
    pub is_down: bool,
    pub is_up: bool,
    /// OS auto-repeat（`RawKeyEvent::was_down`）。最初の KeyDown だけがラッチを更新する。
    pub was_down: bool,
    /// `shadow_action` を持つ IME 系キーの打鍵か（Down を記録する対象か）。
    pub relevant: bool,
    /// 別の所有者が Down/Up を揃えているキー（無変換/変換・role F13〜F24）や注入イベント。ラッチに触れない。
    pub excluded: bool,
}

/// KeyUp の物理配送を、対応する最初の KeyDown の配送に揃える（BUG-173追補）。
///
/// Opus レビュー C1〜C3/C7 反映。`plan()` は非 ImmCross の IME 系キーの KeyUp を KeyDown の結果と無関係に
/// 常に Suppress するため、Down=Allow・Up=Suppress の非対称（BUG-131/132 型）があった。
///
/// - ラッチは **scan_code** で引く（BUG-131: KeyUp の vk は KeyDown と一致するとは限らない。0xF3/0xF4 の
///   ペア表現等。`key_role_latch` / `kana_mode_restore_key_down` と同じ規約）。
/// - Down の結果は Allow/Suppress **両方**記録し、KeyUp は常にそれに従う（Down=Suppress → Up=Allow の
///   非対称も防ぐ）。対応する Down が無い KeyUp（awase 起動前の押下等）は `planned_suppress` のまま。
/// - `relevant` でない最初の Down は記録しないが、同じ scan の古いエントリは消す。KeyUp は `relevant` に関係なくエントリを消費する。
/// - `excluded` は一切触れない。
///
/// 戻り値は最終的に Suppress するか。
#[must_use]
pub fn keyup_follows_keydown(
    latch: &mut Vec<(awase::types::ScanCode, bool)>,
    input: KeyUpLatchInput,
    planned_suppress: bool,
) -> bool {
    if input.excluded {
        return planned_suppress;
    }
    if input.is_down {
        // 最初の Down は relevant かどうかに関係なく同じ scan の古いエントリを消す（修飾付きの Down などで
        // `shadow_action` が付かない場合に、古い Suppress が後続の Up を握りつぶして Down だけが届いた
        // 押しっぱなしにならないように、Opus round2 R2-3）。記録するのは relevant のときだけ。
        if !input.was_down {
            latch.retain(|(s, _)| *s != input.scan);
            if input.relevant {
                latch.push((input.scan, planned_suppress));
            }
        }
        return planned_suppress;
    }
    if input.is_up {
        if let Some(pos) = latch.iter().position(|(s, _)| *s == input.scan) {
            return latch.swap_remove(pos).1;
        }
    }
    planned_suppress
}

/// [`RuntimeTableCache::get`]の検証キー: `(preset, check_against_bundled, 現在のキーマップ指紋, 学習結果の持ち主の IME)`。
pub type ValidationKey = (KeymapPreset, bool, Fingerprint, Option<ImeKey>);

/// `config1.db`スタンプ（[`super::key_effect_predictor::KeymapCache`]）と同じ方式のfsキャッシュ。
/// `RECHECK_MS`ごとにファイルの版（更新時刻+長さ）だけを問い合わせ、変わったときだけ読み直す。
/// 判定は純関数で、fs/時計は呼び出し側が渡す（テスト容易性のため`KeymapCache`と同じ形にする）。
///
/// ファイル自身のスタンプに加えて`(KeymapPreset, check_against_bundled, キーマップ指紋)`も版の一部として
/// 比較する——学習済み表ファイル自体は変わっていなくても、GJIのプリセット切替
/// （`session_keymap`）やカスタム構成の有無が変わると、以前キャッシュしたセルは
/// 新しい構成に対して未検証のまま（かつVK/モードの意味が構成ごとに違いうる）になる。
/// 採否判定に効くのは指紋（`staleness::check`）だけだが、`preset`/`check_against_bundled`は
/// 不具合報告の同梱表突き合わせ診断（[`Self::last_validation_key`]）が「予測時に実際に使った値」
/// を報告するために、変化のたびに読み直して最新に保つ。
#[derive(Debug, Default)]
pub struct RuntimeTableCache {
    checked_at_ms: Option<u64>,
    stamp: Option<((u64, u64), ValidationKey)>,
    cells: Option<Vec<Cell>>,
    /// `cells`から読込時に前計算した、[`NARROWABLE_KEYS`]ごとの「トグルと矛盾する」判定
    /// （[`toggle_contradiction`]、ADR-199決定6-2）。`cells`と同じ場所で更新するので別々に古くならない。
    contradictions: [Option<ToggleContradiction>; NARROWABLE_KEYS.len()],
}

impl RuntimeTableCache {
    /// 採用中の学習表が`key`を開閉トグルと矛盾すると示しているか（読込時に前計算）。
    /// `key`が[`NARROWABLE_KEYS`]に無い・学習表が無い・棄却・未採用なら`None`。
    /// **`use_learned_keymap_table`は見ない**ので、呼び出し側が`get`を呼んだ直後にだけ使うこと。
    #[must_use]
    pub fn toggle_contradiction(&self, key: TableKey) -> Option<ToggleContradiction> {
        let i = NARROWABLE_KEYS.iter().position(|k| *k == key)?;
        self.contradictions[i]
    }

    /// 直近の`get`で学習済み表が採用されている（＝予測に使われている）か。
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.cells.is_some()
    }

    /// 直近の読込で使った`(preset, check_against_bundled)`（不具合報告の診断用で、採否判定には
    /// 使わない。学習表ファイルが無い/読めなかった場合は`None`）。
    #[must_use]
    pub fn last_validation_key(&self) -> Option<(KeymapPreset, bool)> {
        self.stamp.map(|(_, (preset, check, _, _))| (preset, check))
    }

    /// 直近の読込で使った、学習結果の持ち主の IME（不具合報告の診断用）。
    #[must_use]
    pub fn last_owner(&self) -> Option<ImeKey> {
        self.stamp.and_then(|(_, (_, _, _, owner))| owner)
    }

    pub const RECHECK_MS: u64 = super::key_effect_predictor::KeymapCache::RECHECK_MS;

    /// キャッシュした学習済み表を返す（採用できなかった/未学習なら`None`＝呼び出し側は同梱表を使う）。
    ///
    /// `validation_key`は[`ValidationKey`]——呼び出し側が`load`に渡すのと同じ値を渡すこと。持ち主の IME を
    /// 含めるのは、Mozc と GJI の切り替えでは指紋もファイルも同じままだから（ADR-296）。指紋を含めるのは、GJIのカスタムキーマップ/overlayや
    /// MS-IME本体の再割り当てが変わっても`preset`・ファイルスタンプが同じままだと、読み直し
    /// すら起きず`staleness::check`が二度と呼ばれないため（版の一部として比較され、変わればファイルスタンプが同じでも読み直す）。
    pub fn get(
        &mut self,
        now_ms: u64,
        validation_key: ValidationKey,
        stamp: impl FnOnce() -> Option<(u64, u64)>,
        load: impl FnOnce() -> Option<Vec<Cell>>,
    ) -> Option<&[Cell]> {
        let first = self.checked_at_ms.is_none();
        let due = self
            .checked_at_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= Self::RECHECK_MS);
        // code-review指摘: validation_key(preset/指紋)の変化は、
        // RECHECK_MS(fsアクセスの間引き)とは独立に毎回チェックする。プリセット切替は
        // フォーカス移動というユーザー操作でRECHECK_MSの窓の途中でも起こりうり、
        // dueがfalseのまま素通りすると古いプリセット向けに検証済みのセルを
        // 新しいプリセットの予測にそのまま使い続けてしまう(セルの意味がプリセットごとに
        // 違いうるため、これは黙って誤った予測を返す事故になる)。
        let validation_key_changed =
            !first && self.stamp.is_some_and(|(_, key)| key != validation_key);
        if due || validation_key_changed {
            self.checked_at_ms = Some(now_ms);
            let now_stamp = stamp().map(|file| (file, validation_key));
            if first || now_stamp != self.stamp {
                self.stamp = now_stamp;
                self.cells = load();
                self.contradictions = NARROWABLE_KEYS.map(|key| {
                    self.cells
                        .as_deref()
                        .and_then(|c| toggle_contradiction(c, key))
                });
                // 食い違いの記録（決定6-2）。読込（再計算）時に1回だけ。実際に受動へ狭めるのは
                // 呼び出し側（enrich）で、そのキーが役割を持つときだけ。
                for (key, found) in NARROWABLE_KEYS.iter().zip(self.contradictions) {
                    if let Some(found) = found {
                        tracing::warn!(
                            "[learned-narrow] 採用中の学習表が{key:?}を開閉トグルでないと示す（{}）。役割を持つ場合は受動へ狭める",
                            found.label()
                        );
                    }
                }
            }
        }
        self.cells.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GJI: Option<ImeKey> = Some(ImeKey::Gji);

    /// Mozc 系がアクティブな間は、キーマップの引き方が同じでも GJI の学習結果を使わない（ADR-296）。
    #[test]
    fn learned_table_owner_never_lends_another_imes_result() {
        for preset in [
            KeymapPreset::Atok,
            KeymapPreset::MsIme,
            KeymapPreset::Custom,
        ] {
            assert_eq!(learned_table_owner(preset, false), GJI);
            assert_eq!(learned_table_owner(preset, true), None);
        }
        for mozc in [false, true] {
            assert_eq!(
                learned_table_owner(KeymapPreset::MsImeNative, mozc),
                Some(ImeKey::MsIme)
            );
        }
    }

    /// 指紋・ファイルが同じまま持ち主の IME だけ変わっても（GJI→Mozc）、すぐ読み直す。
    #[test]
    fn runtime_table_cache_reloads_when_only_the_owner_changes() {
        let fp = Fingerprint(1, 1);
        let mut cache = RuntimeTableCache::default();
        let mut get = |now: u64, owner: Option<ImeKey>| {
            cache
                .get(
                    now,
                    (KeymapPreset::Custom, false, fp, owner),
                    || Some((1, 10)),
                    || owner.map(|_| Vec::new()),
                )
                .is_some()
        };
        assert!(get(0, GJI));
        assert!(!get(1, None));
        assert!(get(2, GJI));
    }
    use awase_keymap_learn::persist::{self, LoadError};

    /// 指紋を持たない表（旧形式）向けの「現在の指紋」: 比較対象が無いので照合しない。
    const NS: FingerprintProbe = FingerprintProbe::NotSupported;
    const FP: Fingerprint = Fingerprint(1, 2);
    use super::super::key_effect_predictor::KeyEffectKeymap;
    use awase_keymap_learn::judgement::TableJudgement;
    use awase_keymap_learn::model::{KeyId, Status};

    fn pcell(
        open: bool,
        mode: u8,
        composing: bool,
        key: u16,
        pred: Option<(bool, u8)>,
    ) -> PersistedCell {
        PersistedCell {
            status: Status {
                open,
                mode,
                composing,
            },
            key: KeyId(key),
            prediction: pred.map(|(o, m)| Outcome {
                status: Status {
                    open: o,
                    mode: m,
                    composing: false,
                },
                disp: Disposition::Kept,
            }),
        }
    }

    /// ADR-259 決定2: 印の集合 = `convert_cells` に採用されなかったセルの集合（判定を写し直していないこと）。
    #[test]
    fn classify_cell_use_matches_what_convert_cells_adopts() {
        let cells = vec![
            // 開・かな→かな（使われる）。
            pcell(true, 0x09, false, 0xF2, Some((true, 0x09))),
            // 予測なし。
            pcell(true, 0x09, false, 0xF2, None),
            // キーが表に無い（0x41）。予測なしでも !k が優先。
            pcell(true, 0x09, false, 0x41, Some((true, 0x09))),
            pcell(true, 0x09, false, 0x41, None),
            // 開状態で mode が表せない（0x01）。
            pcell(true, 0x01, false, 0xF2, Some((true, 0x09))),
            // 閉状態の mode は見ない（mode=0x08 でも使われる）。
            pcell(false, 0x08, false, 0xF0, Some((true, 0x09))),
            // 押下後の mode が表せない開セルは使われる（after_conv=None）。
            pcell(true, 0x09, false, 0x1D, Some((true, 0x01))),
        ];
        let marks = classify_cell_use(&cells);
        assert_eq!(
            marks,
            vec![
                CellUse::Used,
                CellUse::NoPrediction,
                CellUse::NoKey,
                CellUse::NoKey,
                CellUse::ModeUnrepresentable,
                CellUse::Used,
                CellUse::Used,
            ]
        );
        let used: Vec<PersistedCell> = cells
            .iter()
            .zip(&marks)
            .filter(|(_, m)| matches!(m, CellUse::Used | CellUse::ClosedGroupTrackingDropped))
            .map(|(c, _)| *c)
            .collect();
        assert_eq!(convert_cells(&used).len(), convert_cells(&cells).len());
    }

    /// 閉状態の英数: 同じ(stage,key)の閉セルで after_open が食い違うとグループごと !c、after_conv だけ食い違うと ~。
    #[test]
    fn classify_cell_use_marks_closed_groups_as_a_whole() {
        // 閉・mode 0x00 の英数は開く、閉・mode 0x09 の英数は開かない: after_open が食い違う → グループごと捨てる。
        let dropped = vec![
            pcell(false, 0x00, false, 0xF0, Some((true, 0x09))),
            pcell(false, 0x09, false, 0xF0, Some((false, 0x09))),
        ];
        assert_eq!(
            classify_cell_use(&dropped),
            vec![CellUse::ClosedGroupDropped; 2]
        );
        assert!(convert_cells(&dropped).is_empty());
        // 開くのは同じで、押下後の mode だけ違う: 予測には使われるが追跡が捨てられる。
        let tracking = vec![
            pcell(false, 0x00, false, 0xF0, Some((true, 0x09))),
            pcell(false, 0x09, false, 0xF0, Some((true, 0x00))),
        ];
        assert_eq!(
            classify_cell_use(&tracking),
            vec![CellUse::ClosedGroupTrackingDropped; 2]
        );
        assert_eq!(convert_cells(&tracking).len(), 1);
        // 別の stage の閉セルは別グループ。
        let separate = vec![
            pcell(false, 0x00, false, 0xF0, Some((true, 0x09))),
            pcell(false, 0x00, true, 0xF0, Some((false, 0x09))),
        ];
        assert_eq!(classify_cell_use(&separate), vec![CellUse::Used; 2]);
    }

    #[test]
    fn converts_a_simple_open_to_close_cell() {
        // ひらがな(0xF2)開→英数(0x00)相当、閉じないケース: open=true mode=0x09(ひらがな) -> after open=true mode=0x00(英数)。
        let pc = pcell(true, 0x09, false, 0xF2, Some((true, 0x00)));
        let c = convert_cell(&pc).expect("変換できるはず");
        assert!(c.open());
        assert_eq!(c.conv(), Some(Conv::C19));
        assert_eq!(c.stage(), Stage::None);
        assert_eq!(c.key(), TableKey::Hiragana);
        assert!(c.after_open());
        assert_eq!(c.after_conv(), Some(Conv::C10));
    }

    #[test]
    fn skips_cells_with_no_prediction() {
        let pc = pcell(true, 0x09, false, 0xF2, None);
        assert!(
            convert_cell(&pc).is_none(),
            "未測定/非決定は予測なしに読み替える"
        );
    }

    #[test]
    fn skips_cells_with_unrepresentable_vk_or_mode() {
        // 表に無いVK(適当な値0x99)。
        let unknown_vk = pcell(true, 0x09, false, 0x99, Some((true, 0x00)));
        assert!(convert_cell(&unknown_vk).is_none());
        // 表現できない変換モード(0x03=半角カタカナ、到達不能)。
        let unknown_mode = pcell(true, 0x03, false, 0xF2, Some((true, 0x00)));
        assert!(convert_cell(&unknown_mode).is_none());
    }

    #[test]
    fn composing_true_maps_to_typing_stage() {
        let pc = pcell(true, 0x09, true, 0x0D, Some((true, 0x09)));
        let c = convert_cell(&pc).expect("変換できるはず");
        assert_eq!(
            c.stage(),
            Stage::Typing,
            "入力中サブ状態は一律Typingへ縮退する"
        );
    }

    #[test]
    fn coverage_too_low_is_rejected() {
        // 10セット中2セットだけ予測あり(20%) < MIN_COVERAGE_RATIO(80%)。
        let mut cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))];
        cells.push(pcell(true, 0x00, false, 0xF2, Some((true, 0x09))));
        for _ in 0..8 {
            cells.push(pcell(true, 0x09, false, 0x99, None)); // 表に無いVK: 常に変換不能
        }
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        let err = validate_and_convert(&table, NS).unwrap_err();
        assert!(matches!(err, RejectReason::CoverageTooLow { .. }));
    }

    #[test]
    fn high_coverage_without_bundled_check_is_accepted() {
        let cells: Vec<_> = (0..10)
            .map(|_| pcell(true, 0x09, false, 0xF2, Some((true, 0x00))))
            .collect();
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        let out = validate_and_convert(&table, NS).unwrap();
        assert_eq!(out.len(), 10);
    }

    /// ADR-196決定1e: 内蔵表を審査官にしない。学習表が同梱表と食い違っていても（学習の目的そのもの）、
    /// 採否判定・指紋・カバレッジを通っていれば採用する。
    #[test]
    fn table_disagreeing_with_bundled_is_adopted() {
        // 同梱ATOK表では、ひらがな(0xF2)を開いた状態で押した結果は「閉じない」実測。
        // ここではわざと「閉じる」という学習結果を大量に混ぜても、突き合わせで棄却しない。
        let cells: Vec<_> = (0..20)
            .map(|_| pcell(true, 0x09, false, 0xF2, Some((false, 0x09))))
            .collect();
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        assert!(validate_and_convert(&table, NS).is_ok());
    }

    /// 閉状態の変換モード違いのセルは`convert_cells`で1枠に畳まれる。分母を生セル数にすると、
    /// 畳んだだけで（学習は全セル成功でも）カバレッジが下がる（実機CI: GJI+ATOK 0.782）。
    #[test]
    fn closed_cells_folded_by_mode_do_not_lower_coverage() {
        // 閉状態でモード違い(0x00/0x09/0x11)の同キー3セル→1枠（結果は一致するので採用される）。
        let mk = |mode: u8| {
            let mut pc = pcell(false, mode, false, 0xF2, Some((true, 0x09)));
            pc.prediction.as_mut().unwrap().disp = Disposition::None;
            pc
        };
        let mut cells = vec![mk(0x00), mk(0x09), mk(0x11)];
        // 開状態の別キーセル。
        cells.push(pcell(true, 0x09, false, 0x0D, Some((true, 0x09))));
        assert_eq!(coverage_slot_count(&cells), 2);
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        assert_eq!(validate_and_convert(&table, NS).unwrap().len(), 2);
    }

    /// 開状態で変換モードを`Conv`で表せないセル（MS-IME本体など）は、そもそも変換対象になりえない
    /// ので分母に数えない（実機CI: MS-IME本体 生143セル→畳んだ後74〜76、0.52〜0.53だった）。
    #[test]
    fn unrepresentable_open_mode_cells_are_not_counted_in_the_denominator() {
        let mut cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))];
        // 表現できない変換モード(0x03=半角カタカナ)の開状態セルを大量に混ぜる。
        for key in [0xF2, 0x0D, 0x1B, 0x20] {
            cells.push(pcell(true, 0x03, false, key, Some((true, 0x00))));
        }
        assert_eq!(coverage_slot_count(&cells), 1);
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        assert!(validate_and_convert(&table, NS).is_ok());
    }

    /// 予測なし（非決定・未測定）のセルは枠に数える。縮退した表（予測なしだらけ）は引き続き棄却される。
    #[test]
    fn cells_without_prediction_still_count_against_coverage() {
        let mut cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))];
        for key in [0x0D, 0x1B, 0x08, 0x20] {
            cells.push(pcell(true, 0x09, false, key, None));
        }
        assert_eq!(coverage_slot_count(&cells), 5);
        let table = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        assert!(matches!(
            validate_and_convert(&table, NS).unwrap_err(),
            RejectReason::CoverageTooLow { .. }
        ));
    }

    /// C-3回帰テスト(opus-adversarial-consult 2026-09-23): 書き手の採否判定が
    /// `Accepted`でなければ、カバレッジ・同梱表突き合わせがどちらも問題無くても
    /// 不採用にする。`judgement: None`（1e前半以前に書かれたv2ファイル、または
    /// 判定フィールド自体が無い）も同様に不採用へ倒す（判定不明を安全側=不採用に
    /// 倒す、C-5と同じ向き）。
    #[test]
    fn judgement_not_accepted_is_rejected_regardless_of_coverage_or_mismatch() {
        let cells: Vec<_> = (0..10)
            .map(|_| pcell(true, 0x09, false, 0xF2, Some((true, 0x00))))
            .collect();

        let no_judgement = PersistedTable::new(cells.clone());
        assert_eq!(
            validate_and_convert(&no_judgement, NS).unwrap_err(),
            RejectReason::NotAccepted { judgement: None }
        );

        let rejected = PersistedTable::new(cells.clone()).with_judgement(TableJudgement::Rejected(
            awase_keymap_learn::judgement::RejectedReason::LowAccuracy,
        ));
        assert!(matches!(
            validate_and_convert(&rejected, NS).unwrap_err(),
            RejectReason::NotAccepted {
                judgement: Some(TableJudgement::Rejected(_))
            }
        ));

        let needs_confirmation =
            PersistedTable::new(cells).with_judgement(TableJudgement::NeedsConfirmation(
                awase_keymap_learn::judgement::NeedsConfirmationReason::UnverifiedMsImeNative,
            ));
        assert!(matches!(
            validate_and_convert(&needs_confirmation, NS).unwrap_err(),
            RejectReason::NotAccepted {
                judgement: Some(TableJudgement::NeedsConfirmation(_))
            }
        ));
    }

    /// `diff_against_bundled_cells`用の1セルだけの合成同梱表。ひらがな(0xF2)開で押すと
    /// 閉じない(`after_open: true`)という、上の`mismatch_against_bundled_is_rejected_when_checked`
    /// と同じ実測ベースの値を使う。
    fn one_cell_bundled_table() -> Vec<Cell> {
        vec![make_cell(
            true,
            Some(Conv::C19),
            Stage::None,
            TableKey::Hiragana,
            true,
            Some(Conv::C10),
            Disp::Kept,
        )]
    }

    /// 閉→開のセル(同梱表は`after_conv: None`＝不明)。学習側は実測モード(`Some`)を持つが、
    /// 「不明」との違いは矛盾ではない(実機CI実測、run 35933929391の偽不一致10セルの型)。
    fn none_after_conv_bundled_table() -> Vec<Cell> {
        vec![make_cell(
            false,
            None,
            Stage::None,
            TableKey::Hiragana,
            true,
            None,
            Disp::None,
        )]
    }

    /// B-2: 閉状態の変換モードだけが違う複数セルは、入力順に依存しない1セルへ畳まれる。
    #[test]
    fn closed_cells_differing_only_by_hidden_mode_collapse_order_independently() {
        let mk = |mode: u8, after_mode: u8| {
            let mut pc = pcell(false, mode, false, 0xF2, Some((true, after_mode)));
            pc.prediction.as_mut().unwrap().disp = Disposition::None;
            pc
        };
        let a = mk(0x00, 0x00);
        let b = mk(0x09, 0x09);
        let fwd = convert_cells(&[a.clone(), b.clone()]);
        let rev = convert_cells(&[b, a]);
        assert_eq!(fwd, rev);
        assert_eq!(fwd.len(), 1);
        assert!(fwd[0].after_open());
        assert_eq!(
            fwd[0].after_conv(),
            None,
            "保持モードが割れるので追跡を捨てる"
        );
    }

    /// B-2: 閉状態のモードで開閉結果そのものが割れるセルは予測なしにする（順序非依存）。
    #[test]
    fn closed_cells_disagreeing_on_after_open_are_dropped() {
        let a = pcell(false, 0x00, false, 0xF2, Some((true, 0x09)));
        let b = pcell(false, 0x09, false, 0xF2, Some((false, 0x00)));
        assert!(convert_cells(&[a.clone(), b.clone()]).is_empty());
        assert!(convert_cells(&[b, a]).is_empty());
    }

    #[test]
    fn diff_against_bundled_treats_unknown_bundled_after_conv_as_no_claim() {
        let mut cells = vec![pcell(false, 0x00, false, 0xF2, Some((true, 0x09)))];
        cells[0].prediction.as_mut().unwrap().disp = Disposition::None;
        let diff = diff_against_bundled_cells(&cells, &none_after_conv_bundled_table());
        assert_eq!(diff.matched, 1, "{diff:?}");
        assert!(diff.mismatched.is_empty());
    }

    #[test]
    fn diff_against_bundled_still_flags_after_open_difference_when_after_conv_unknown() {
        let mut cells = vec![pcell(false, 0x00, false, 0xF2, Some((false, 0x00)))];
        cells[0].prediction.as_mut().unwrap().disp = Disposition::None;
        let diff = diff_against_bundled_cells(&cells, &none_after_conv_bundled_table());
        assert_eq!(diff.mismatched.len(), 1);
    }

    /// 逆向き: 学習側が`after_conv: None`(追跡を捨てた)で同梱表が`Some`なら、学習表の方が
    /// 情報を落としているので不一致に数える(採否ゲートが弱くならない)。
    #[test]
    fn learned_unknown_after_conv_against_known_bundled_is_still_a_mismatch() {
        // 学習側: 開→開でモード0x01(raw & 0x0B==0x01でConv表現不能→after_conv None)。同梱表: Some(C10)。
        let cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x01)))];
        let learned = convert_cells(&cells);
        assert_eq!(learned.len(), 1, "変換できるセルであること");
        assert_eq!(learned[0].after_conv(), None);
        let diff = diff_against_bundled_cells(&cells, &one_cell_bundled_table());
        assert_eq!(diff.mismatched.len(), 1);
    }

    #[test]
    fn diff_against_bundled_flags_conflicting_known_after_conv() {
        // 同梱表 after_conv=Some(C10)、学習側は別モード(0x09→C19)へ遷移: 本物の矛盾。
        let cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x09)))];
        let diff = diff_against_bundled_cells(&cells, &one_cell_bundled_table());
        assert_eq!(diff.mismatched.len(), 1);
    }

    #[test]
    fn diff_against_bundled_counts_matching_cell_as_matched() {
        let cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))];
        let diff = diff_against_bundled_cells(&cells, &one_cell_bundled_table());
        assert_eq!(diff.matched, 1);
        assert!(diff.mismatched.is_empty());
        assert_eq!(diff.only_in_one_table, 0);
    }

    #[test]
    fn diff_against_bundled_reports_mismatched_cell_identity() {
        // 上記`mismatch_against_bundled_is_rejected_when_checked`と同じ「わざと閉じる」誤り。
        let cells = vec![pcell(true, 0x09, false, 0xF2, Some((false, 0x09)))];
        let diff = diff_against_bundled_cells(&cells, &one_cell_bundled_table());
        assert_eq!(diff.matched, 0);
        assert_eq!(
            diff.mismatched,
            vec![MismatchedCell {
                status: Status {
                    open: true,
                    mode: 0x09,
                    composing: false,
                },
                key: KeyId(0xF2),
            }]
        );
        assert_eq!(diff.only_in_one_table, 0);
    }

    #[test]
    fn diff_against_bundled_counts_unconvertible_cell_as_only_in_one_table() {
        // 表に無いVK(0x99)は変換できない=「学習表にのみ存在」扱い(突き合わせの分母外)。
        // 同梱表側の1セルも学習表からは一致しないので、あわせて2件になる。
        let cells = vec![pcell(true, 0x09, false, 0x99, Some((true, 0x00)))];
        let diff = diff_against_bundled_cells(&cells, &one_cell_bundled_table());
        assert_eq!(diff.matched, 0);
        assert!(diff.mismatched.is_empty());
        assert_eq!(diff.only_in_one_table, 2);
    }

    #[test]
    fn diff_against_bundled_counts_uncovered_bundled_cells_as_only_in_one_table() {
        // 学習表が空なら、同梱表の全セルが「同梱表にのみ存在」になる。
        let diff = diff_against_bundled_cells(&[], &one_cell_bundled_table());
        assert_eq!(diff.matched, 0);
        assert!(diff.mismatched.is_empty());
        assert_eq!(diff.only_in_one_table, 1);
    }

    #[test]
    fn diff_against_bundled_uses_the_real_bundled_table_for_the_given_preset() {
        // 実際の同梱ATOK表全体を使う統合テスト。細かい一致・不一致の判定は上の合成表テストで
        // 検証済みなので、ここでは実表への配線(件数の集計が壊れていないこと)だけ確認する。
        let cells = vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))];
        let diff = diff_against_bundled(&cells, KeymapPreset::Atok);
        assert_eq!(
            u64::from(diff.matched) + diff.mismatched.len() as u64,
            1,
            "唯一の学習セルは、一致か不一致のいずれかとして数えられるはず"
        );
        assert!(
            diff.only_in_one_table > 0,
            "同梱ATOK表は1セルよりずっと多いはず"
        );
    }

    #[test]
    fn schema_version_mismatch_is_rejected() {
        let mut table =
            PersistedTable::new(vec![pcell(true, 0x09, false, 0xF2, Some((true, 0x00)))]);
        table.schema_version = persist::CURRENT_SCHEMA_VERSION + 1;
        let json = table.to_json().unwrap();
        let err = persist::from_json(&json).unwrap_err();
        assert!(matches!(err, LoadError::SchemaVersionMismatch { .. }));
    }

    #[test]
    fn runtime_table_cache_loads_once_and_rechecks_by_stamp() {
        use std::cell::Cell as StdCell;
        let loads = StdCell::new(0u32);
        let mut cache = RuntimeTableCache::default();
        let load = || {
            loads.set(loads.get() + 1);
            Some(vec![])
        };
        let key = (KeymapPreset::Atok, true, FP, GJI);
        assert!(cache.get(0, key, || Some((1, 10)), load).is_some());
        assert_eq!(loads.get(), 1);
        // 間隔内はfsを読まない。
        assert!(cache.get(500, key, || Some((1, 10)), load).is_some());
        assert_eq!(loads.get(), 1);
        // 間隔を過ぎても版が同じなら読み直さない。
        assert!(cache
            .get(RuntimeTableCache::RECHECK_MS, key, || Some((1, 10)), load)
            .is_some());
        assert_eq!(loads.get(), 1);
        // 版が変わったら読み直す。
        assert!(cache
            .get(
                RuntimeTableCache::RECHECK_MS * 2,
                key,
                || Some((2, 10)),
                load
            )
            .is_some());
        assert_eq!(loads.get(), 2);
    }

    #[test]
    fn runtime_table_cache_reloads_when_preset_changes_even_if_file_stamp_is_unchanged() {
        // GJIのプリセット切替(session_keymap変更)は学習済み表ファイル自体を書き換えない。
        // ファイルスタンプだけで版を比較すると、切り替え後もATOK向けに検証済みだった
        // 古いセルを黙って使い続けてしまう(旧プリセットの構成に対してのみ妥当な
        // 縮退率/突き合わせ判定を経たセルを、新プリセットへそのまま流用する事故)。
        use std::cell::Cell as StdCell;
        let loads = StdCell::new(0u32);
        let mut cache = RuntimeTableCache::default();
        let load = || {
            loads.set(loads.get() + 1);
            Some(vec![])
        };
        assert!(cache
            .get(
                0,
                (KeymapPreset::Atok, true, FP, GJI),
                || Some((1, 10)),
                load
            )
            .is_some());
        assert_eq!(loads.get(), 1);
        // ファイルスタンプは同じ(1, 10)のまま、プリセットだけがMsImeへ変わった。
        assert!(cache
            .get(
                RuntimeTableCache::RECHECK_MS,
                (KeymapPreset::MsIme, true, FP, GJI),
                || Some((1, 10)),
                load
            )
            .is_some());
        assert_eq!(loads.get(), 2, "プリセット変更で読み直すべき");
        // check_against_bundledだけが変わった場合も読み直す(カスタム構成の有無で検証内容が違う)。
        assert!(cache
            .get(
                RuntimeTableCache::RECHECK_MS * 2,
                (KeymapPreset::MsIme, false, FP, GJI),
                || Some((1, 10)),
                load
            )
            .is_some());
        assert_eq!(loads.get(), 3, "check_against_bundled変更でも読み直すべき");
    }

    #[test]
    fn runtime_table_cache_reloads_on_preset_change_even_within_the_recheck_window() {
        // code-review指摘: 前のテストはいずれもnow_msをRECHECK_MSの倍数にしており、
        // 「dueがtrueの場合にvalidation_keyの変化を検出できるか」しか確認していなかった。
        // フォーカス移動によるプリセット切替はRECHECK_MSの間引き窓の途中でも起こりうるため、
        // dueがfalseのままでも(fsを問い合わせ直さずとも)古いプリセット向けのセルを
        // 新しいプリセットへ流用してはいけない。
        use std::cell::Cell as StdCell;
        let loads = StdCell::new(0u32);
        let mut cache = RuntimeTableCache::default();
        let load = || {
            loads.set(loads.get() + 1);
            Some(vec![])
        };
        assert!(cache
            .get(
                0,
                (KeymapPreset::Atok, true, FP, GJI),
                || Some((1, 10)),
                load
            )
            .is_some());
        assert_eq!(loads.get(), 1);
        // RECHECK_MSの窓の途中(now_msを1msしか進めない、due=false)でプリセットが変わった。
        assert!(cache
            .get(
                1,
                (KeymapPreset::MsIme, true, FP, GJI),
                || Some((1, 10)),
                load
            )
            .is_some());
        assert_eq!(
            loads.get(),
            2,
            "RECHECK_MSの窓の途中でもプリセット変更は読み直すべき"
        );
    }

    // ---- 陳腐化検出(学習表の指紋照合、ADR-195段階8の実行時配線) ----

    fn accepted_table_with(fingerprint: Option<Fingerprint>) -> PersistedTable {
        let cells: Vec<_> = (0..10)
            .map(|_| pcell(true, 0x09, false, 0xF2, Some((true, 0x00))))
            .collect();
        let mut t = PersistedTable::new(cells).with_judgement(TableJudgement::Accepted);
        t.fingerprint = fingerprint;
        t
    }

    fn gji_fp(session: i64, custom: Option<&str>, overlay: &[i64]) -> Fingerprint {
        awase_keymap_learn::fingerprint::gji_keymap_fingerprint(Some(session), custom, overlay)
    }

    fn adopt(table: &PersistedTable, current: FingerprintProbe) -> Result<Vec<Cell>, RejectReason> {
        validate_and_convert(table, current)
    }

    /// (a) 指紋が違う表は棄却される。一致すれば採用される。
    #[test]
    fn table_with_different_fingerprint_is_rejected_as_stale() {
        let table = accepted_table_with(Some(gji_fp(1, None, &[])));
        let err = adopt(&table, FingerprintProbe::Computed(gji_fp(2, None, &[]))).unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintMismatch));
        assert!(adopt(&table, FingerprintProbe::Computed(gji_fp(1, None, &[]))).is_ok());
    }

    /// (b) シナリオ2: GJIの指紋の表を、Microsoft IME本体の指紋(`MsImeNative`)の下で読むと棄却。
    #[test]
    fn gji_table_is_rejected_under_ms_ime_native_fingerprint() {
        let table = accepted_table_with(Some(gji_fp(1, None, &[])));
        let native = KeyEffectKeymap::for_msime_native(false, None, None, None);
        let err = validate_and_convert(&table, FingerprintProbe::Computed(native.fingerprint()))
            .unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintMismatch));
    }

    /// (c) 指紋を持つ表 + 現在が指紋方式なし(NotSupported) → 棄却。
    #[test]
    fn stored_fingerprint_against_not_supported_is_rejected() {
        let table = accepted_table_with(Some(gji_fp(1, None, &[])));
        let err = adopt(&table, FingerprintProbe::NotSupported).unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintNotSupported));
    }

    /// 現在の指紋を計算できなかった(Unavailable)なら、指紋を持つ表は安全側で棄却。
    #[test]
    fn stored_fingerprint_against_unavailable_is_rejected() {
        let table = accepted_table_with(Some(gji_fp(1, None, &[])));
        let err = adopt(&table, FingerprintProbe::Unavailable).unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintUnavailable));
    }

    /// 指紋を持たない表は、指紋の照合では棄却されない。ほかの IME で測った旧形式の表をここへ渡さないのは
    /// `TableStore::table_for` の役目（ADR-296）。
    #[test]
    fn table_without_fingerprint_is_not_checked_against_the_keymap() {
        let table = accepted_table_with(None);
        assert!(adopt(&table, FingerprintProbe::Computed(gji_fp(1, None, &[]))).is_ok());
        assert!(adopt(&table, FingerprintProbe::NotSupported).is_ok());
    }

    /// (d) overlayの中身だけが違う(どちらも`has_overlay=true`)GJI構成を、`KeyEffectKeymap`経由の
    /// 指紋で区別して棄却する。真偽値から作る旧案では見逃していたケース。
    #[test]
    fn overlay_content_change_is_detected_through_the_keymap_fingerprint() {
        let learned_under = KeyEffectKeymap::from_config(Some(1), None, &[100]).unwrap();
        let now = KeyEffectKeymap::from_config(Some(1), None, &[101]).unwrap();
        assert_eq!(
            learned_under.is_unmodified_bundled_config(),
            now.is_unmodified_bundled_config()
        );
        let table = accepted_table_with(Some(learned_under.fingerprint()));
        let err = adopt(&table, FingerprintProbe::Computed(now.fingerprint())).unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintMismatch));
    }

    /// (e) MS-IME本体の再割り当て値が「0以外→別の0以外」に変わったケース
    /// (`henkan_reassigned`はどちらもtrueで、旧案の真偽値では区別できない)。
    #[test]
    fn msime_native_reassignment_value_change_is_detected_through_the_keymap_fingerprint() {
        let learned_under = KeyEffectKeymap::for_msime_native(true, Some(1), Some(1), None);
        let now = KeyEffectKeymap::for_msime_native(true, Some(1), Some(2), None);
        let table = accepted_table_with(Some(learned_under.fingerprint()));
        let err = adopt(&table, FingerprintProbe::Computed(now.fingerprint())).unwrap_err();
        assert_eq!(err, RejectReason::Stale(Staleness::FingerprintMismatch));
        assert!(adopt(
            &table,
            FingerprintProbe::Computed(learned_under.fingerprint())
        )
        .is_ok());
    }

    /// キーマップ指紋は`KeyEffectKeymap`構築時に生の入力から作られ、同じ入力なら同じ値。
    #[test]
    fn keymap_fingerprint_is_deterministic_and_input_sensitive() {
        let a = KeyEffectKeymap::from_config(Some(1), Some("t".into()), &[1]).unwrap();
        let b = KeyEffectKeymap::from_config(Some(1), Some("t".into()), &[1]).unwrap();
        let c = KeyEffectKeymap::from_config(Some(1), Some("u".into()), &[1]).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    /// (i) シナリオ1: presetもファイルスタンプも同じまま指紋だけ変わったら、読み直して棄却する
    /// (`RECHECK_MS`の窓の途中でも)。キャッシュキーに指紋が無いと`staleness::check`は二度と呼ばれない。
    #[test]
    fn runtime_table_cache_reloads_and_rejects_when_only_the_fingerprint_changes() {
        let table = accepted_table_with(Some(gji_fp(1, Some("A"), &[])));
        let fp_a = gji_fp(1, Some("A"), &[]);
        let fp_b = gji_fp(1, Some("B"), &[]);
        let mut cache = RuntimeTableCache::default();
        let load_for = |fp: Fingerprint| {
            let table = table.clone();
            move || validate_and_convert(&table, FingerprintProbe::Computed(fp)).ok()
        };
        assert!(cache
            .get(
                0,
                (KeymapPreset::Custom, false, fp_a, GJI),
                || Some((1, 10)),
                load_for(fp_a)
            )
            .is_some());
        // 同じpreset・同じファイルスタンプ・窓の途中。指紋だけが変わった。
        assert!(cache
            .get(
                1,
                (KeymapPreset::Custom, false, fp_b, GJI),
                || Some((1, 10)),
                load_for(fp_b)
            )
            .is_none());
        assert!(!cache.is_active());
        // 元の構成へ戻せば再び採用される。
        assert!(cache
            .get(
                2,
                (KeymapPreset::Custom, false, fp_a, GJI),
                || Some((1, 10)),
                load_for(fp_a)
            )
            .is_some());
    }

    #[test]
    fn runtime_table_cache_falls_back_to_none_when_load_rejects() {
        let mut cache = RuntimeTableCache::default();
        assert!(cache
            .get(
                0,
                (KeymapPreset::Atok, true, FP, GJI),
                || Some((1, 10)),
                || None
            )
            .is_none());
    }

    /// B-1 Blockerの安全性の核（本来はCI実機blind格子`ci/e2e-ime.yml`で検証すべき項目の、
    /// ユニットテストでの代替——実機検証は本タスクの残課題として別途フォローアップが必要、
    /// [`docs/tasks/adr195-t4-runtime-loading.md`]参照）: **合成の`custom_keymap_table`**
    /// （同梱3種のいずれとも一致しないカスタムキーマップ）から作った学習表を
    /// `predict_in_table`に通したとき、(1) 学習表に無いセルは`None`（予測なし、observation
    /// 側に委ねる安全側）を返すこと、(2) 学習表にあるセルは学習した通りの結果を返すこと、
    /// の両方を固定する。「間違った予測を返す」ことだけが実害（読めない窓でのblind誤り）になる
    /// ため、「予測なし」に倒れる経路が壊れていないことが安全性の core。
    #[test]
    fn custom_table_predictions_are_faithful_or_absent_never_silently_wrong() {
        use super::super::key_effect_predictor::{KeyTrack, PredictInput};
        use awase::engine::InputModeState;

        // カスタムキーマップ学習: ひらがな(0xF2)を押すと開閉トグルする、という(同梱3種のいずれとも
        // 違う)独自の挙動を1セルだけ学習した表。
        let learned = vec![pcell(false, 0x00, false, 0xF2, Some((true, 0x09)))]; // 閉→開
        let table = PersistedTable::new(learned).with_judgement(TableJudgement::Accepted);
        let cells = validate_and_convert(&table, NS)
            .expect("カスタム構成は突き合わせをしないので採用される");

        let closed = PredictInput {
            open: false,
            mode: InputModeState::ObservedRomaji,
            conv_raw: None,
            composing: false,
            track: KeyTrack::default(),
            unreadable: false,
            passive_rule_eligible: false,
            observable_toggle_guard: false,
        };
        // (2) 学習した通りの結果。
        let p = super::super::key_effect_predictor::predict_in_table(&cells, 0xF2, &closed)
            .expect("学習したセルは予測する");
        assert_eq!(p.effect.open, Some(true));

        // (1) 学習していないキー(Enter)は「予測なし」——間違った値を捏造しない。
        assert!(
            super::super::key_effect_predictor::predict_in_table(&cells, 0x0D, &closed).is_none()
        );
    }

    /// ADR-195追記: 読込時に「半角/全角が開閉トグルでない」判定を前計算し、`cells`と同時に更新・失効する。
    #[test]
    fn hankaku_zenkaku_non_toggle_is_precomputed_with_cells() {
        use super::super::key_effect_predictor::{cell, Disp};
        let k = TableKey::HankakuZenkaku;
        // IMEOn割当: 閉→開、開→開（C19/C10）。
        let non_toggle = vec![
            cell(false, None, Stage::None, k, true, None, Disp::None),
            cell(
                true,
                Some(Conv::C19),
                Stage::None,
                k,
                true,
                Some(Conv::C19),
                Disp::None,
            ),
            cell(
                true,
                Some(Conv::C10),
                Stage::None,
                k,
                true,
                Some(Conv::C10),
                Disp::None,
            ),
        ];
        let key = (KeymapPreset::Custom, false, FP, GJI);
        let mut cache = RuntimeTableCache::default();
        assert_eq!(cache.toggle_contradiction(k), None);
        cache.get(0, key, || Some((1, 1)), || Some(non_toggle));
        assert_eq!(
            cache.toggle_contradiction(k),
            Some(ToggleContradiction::IdleOpenStaysOpen)
        );
        // 対象キー以外・対象外のキーは常に`None`。
        assert_eq!(cache.toggle_contradiction(TableKey::Henkan), None);
        assert_eq!(cache.toggle_contradiction(TableKey::Space), None);
        // 学習表が消えたら（棄却・ファイル削除）判定も戻る。
        cache.get(RuntimeTableCache::RECHECK_MS, key, || Some((2, 1)), || None);
        assert_eq!(cache.toggle_contradiction(k), None);
    }

    /// ADR-281 (f): 半角/全角(0xF3/0xF4)は、開閉を動かす仕組みが 1 打鍵に 1 つだけ(二重にならない)。
    ///
    /// 素の打鍵は役割がトグルなら shadow toggle(能動)が付き、予測の段には来ない。
    /// Ctrl 付きは役割を引かない(受動)ので shadow が付かず、予測の段へ来る。
    #[test]
    fn adr281_ctrl_hankaku_zenkaku_is_predicted_not_shadow_toggled() {
        use super::super::key_effect_predictor::{plan_key_effect_track, KeyTrackFacts};
        use awase::types::ShadowImeAction;
        use awase_gji_config::role::KeyRole;
        for vk in [0xF3_u16, 0xF4] {
            let facts = |has_shadow_action: bool, ctrl: bool| KeyTrackFacts {
                vk,
                is_physical_key_down: true,
                is_modifier_key: false,
                ctrl,
                alt: false,
                shift: false,
                win: false,
                was_down: false,
                consumed: false,
                has_shadow_action,
                has_sync_direction: false,
                mode_key_modifiers:
                    super::super::key_effect_predictor::ModeKeyModifiers::DroppedByGjiMozc,
            };
            // 素の打鍵: 役割がトグルなら shadow toggle(能動)。予測の段には来ない。
            let plain = key_shadow_action(false, Some(Some(KeyRole::ImeToggle)), false, false);
            assert_eq!(plain, Some(ShadowImeAction::Toggle), "0x{vk:02X}");
            assert_eq!(
                plan_key_effect_track(&facts(plain.is_some(), false)),
                None,
                "0x{vk:02X}: shadow toggle に任せる"
            );
            // Ctrl 付き: 修飾付きは役割を引かず受動(半角/全角は F13〜F24 ではない)。shadow が付かず、予測の段へ来る。
            assert!(passive_without_lookup(false, true, false, false, false));
            let ctrl: Option<ShadowImeAction> = None;
            assert_eq!(
                plan_key_effect_track(&facts(ctrl.is_some(), true)),
                Some(false),
                "0x{vk:02X}: 予測の段で追跡する"
            );
        }
    }

    /// ADR-281 (g): Ctrl を先に離しても、半角/全角の Up は Down の判定を引き継ぐ。
    ///
    /// Ctrl 付きの Down は受動(None)。その後の Up(修飾なし)は判定し直さずラッチの None を使う
    /// (Up だけ Toggle と判定されて Down=Allow・Up=Suppress の非対称にならない、BUG-131/132)。
    #[test]
    fn adr281_ctrl_released_before_up_keeps_the_down_verdict() {
        use awase::types::{ScanCode, ShadowImeAction};
        let scan = ScanCode(0x29);
        let modified_down = passive_without_lookup(false, true, false, false, false);
        let (v, latch) = latch_step::<Option<ShadowImeAction>>(None, false, true, scan, || {
            if modified_down {
                None
            } else {
                Some(ShadowImeAction::Toggle)
            }
        });
        assert_eq!(v, None, "Ctrl 付きの Down は受動");
        // Ctrl を離した後の Up。素の打鍵として判定し直せば Toggle になる所で、ラッチの None を使う。
        let (v, _) = latch_step(latch, true, false, scan, || panic!("fresh must not run"));
        assert_eq!(v, None, "Up は Down の判定を引き継ぐ");
    }

    /// ADR-195追記: KeyDownで確定した判定がKeyUpへ持ち越され、途中で表が変わっても揃う。
    #[test]
    fn latch_carries_down_verdict_to_up() {
        use awase::types::ScanCode;
        let scan = ScanCode(0x29);
        let (v, latch) = latch_step(None, false, true, scan, || false);
        assert!(!v);
        let (v, latch2) = latch_step(latch, true, false, scan, || panic!("fresh must not run"));
        assert!(!v);
        assert_eq!(latch2, latch, "Upでラッチを消さない");
        let (v, latch3) = latch_step(latch2, false, true, scan, || false);
        assert!(!v);
        let (v, _) = latch_step(latch3, true, false, scan, || true);
        assert!(!v);
    }

    /// ADR-199 決定6・8: 役割由来の`shadow_action`の規則の組み合わせ（ホストテスト）。
    /// `keymap_role`はGJI/MS-IME本体どちらの呼び出し元でも同じ形（`gji_key_role`／
    /// `msime_native_key_role`が返す値）で渡されるので、この関数自体はIME種別を見ない
    /// （ADR-199 T17 opusレビュー、`msime_fixed_toggle`引数は廃止）。
    #[test]
    fn key_shadow_action_combines_rules() {
        use awase::types::ShadowImeAction::Toggle;
        use awase_gji_config::role::KeyRole::ImeToggle;
        // 役割があればトグル。
        assert_eq!(
            key_shadow_action(false, Some(Some(ImeToggle)), true, false),
            Some(Toggle)
        );
        // 役割が無い（GJIのCUSTOMで別機能、MS-IME本体の互換モード等）は受動。
        assert_eq!(key_shadow_action(false, Some(None), true, false), None);
        // キーマップが読めない（不明）も受動。
        assert_eq!(key_shadow_action(false, None, true, false), None);
        // 明示 config と重なれば付けない。
        assert_eq!(
            key_shadow_action(true, Some(Some(ImeToggle)), true, false),
            None
        );
        // 学習表の矛盾で狭める。ただし opt-out（use_learned=false）のときは狭めない。
        assert_eq!(
            key_shadow_action(false, Some(Some(ImeToggle)), true, true),
            None
        );
        assert_eq!(
            key_shadow_action(false, Some(Some(ImeToggle)), false, true),
            Some(Toggle)
        );
        // 狭めは能動側へ広げない: 役割が無いキーは矛盾フラグに関係なく受動のまま。
        assert_eq!(key_shadow_action(false, Some(None), true, true), None);
    }

    /// 無変換/変換の合成（ADR-199 決定16、PR #331 Opus レビュー）: config が勝ち、引かない条件では config 由来へ戻る。
    #[test]
    fn thumb_forced_action_composes_config_then_role() {
        use awase::types::ShadowImeAction::{Toggle, TurnOff};
        let role = || Some(Toggle);
        let never =
            || -> Option<awase::types::ShadowImeAction> { panic!("role must not be evaluated") };
        // config があれば役割は引かない（キーマップも取得しない）。
        assert_eq!(
            thumb_forced_action(Some(TurnOff), true, false, false, never),
            Some(TurnOff)
        );
        // 役割を引く唯一の条件: config なし・IME 同定済み・修飾なし・非 injected。
        assert_eq!(
            thumb_forced_action(None, true, false, false, role),
            Some(Toggle)
        );
        assert_eq!(thumb_forced_action(None, true, false, false, || None), None);
        // IME 未同定・修飾付き・injected は役割を引かず、config 由来（無ければ None）に戻す。
        assert_eq!(thumb_forced_action(None, false, false, false, never), None);
        assert_eq!(thumb_forced_action(None, true, true, false, never), None);
        assert_eq!(thumb_forced_action(None, true, false, true, never), None);
    }

    // MS-IME 本体の無変換/変換（値2のみトグル）・半角/全角トグル判定は`msime_native_key_role`側のテスト
    // （`state/key_effect_predictor.rs`）に移した。この関数（`key_shadow_action`）はIME種別を
    // 見ないため（上のコメント参照）、ここに同種のテストを重複させない。

    /// ADR-202 決定2・決定3: GJI 以外は静的 Toggle のまま、GJI は Alt だけなら役割を引き、Ctrl・Shift・Win 付きは受動。
    #[test]
    fn kanji_role_plan_rules() {
        use KanjiRolePlan::{Derive, KeepStatic, Passive};
        // GJI 以外は修飾に関わらず現行維持。
        for (c, s, w) in [
            (false, false, false),
            (true, false, false),
            (false, true, true),
        ] {
            assert_eq!(kanji_role_plan(false, c, s, w), KeepStatic);
        }
        // GJI: 修飾なし（Alt は引数に無い＝Alt だけの打鍵）は役割を引く。
        assert_eq!(kanji_role_plan(true, false, false, false), Derive);
        // GJI: Ctrl・Shift・Win のどれかが付くと受動。
        assert_eq!(kanji_role_plan(true, true, false, false), Passive);
        assert_eq!(kanji_role_plan(true, false, true, false), Passive);
        assert_eq!(kanji_role_plan(true, false, false, true), Passive);
    }

    /// ADR-208 L2 M-1: 未同定かつ `is_japanese_ime` 偽のときだけ 0x19 は受動。
    #[test]
    fn kanji_passive_only_when_unidentified_and_not_japanese() {
        assert!(kanji_passive_when_unidentified(false, false));
        assert!(!kanji_passive_when_unidentified(false, true));
        assert!(!kanji_passive_when_unidentified(true, false));
        assert!(!kanji_passive_when_unidentified(true, true));
    }

    /// 役割を引かずに受動と決める条件（ADR-199 決定18、PR #328 Opus レビュー: 同期キーに F キーを書いた場合）。
    #[test]
    fn passive_without_lookup_rules() {
        // 修飾付きは、キーの種類に依らず受動。
        assert!(passive_without_lookup(false, true, false, false, false));
        assert!(passive_without_lookup(true, true, false, false, false));
        // 半角/全角は injected・reuse・同期キーでも従来どおり役割を引く（reuse はラッチが先に効く）。
        assert!(!passive_without_lookup(false, false, true, true, true));
        // F キーは injected・reuse（ラッチ不一致）・同期キーのいずれでも受動。それ以外は役割を引く。
        for (injected, reuse, sync) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(passive_without_lookup(true, false, injected, reuse, sync));
        }
        assert!(!passive_without_lookup(true, false, false, false, false));
    }

    /// F13〜F24 のラッチ確定: 最初の Down は「書いたか」で上書き、一致する Up で捨てる（古い `Some` を残さない）。
    #[test]
    fn settle_fkey_latch_overwrites_on_first_down_and_clears_on_matching_up() {
        use awase::types::{ScanCode, ShadowImeAction::Toggle};
        let f13 = ScanCode(0x64);
        let other = ScanCode(0x29);
        // 書いた/書かなかった。
        assert_eq!(
            settle_fkey_latch(None, true, false, f13, true),
            Some((f13, Some(Toggle)))
        );
        assert_eq!(
            settle_fkey_latch(Some((f13, Some(Toggle))), true, false, f13, false),
            Some((f13, None))
        );
        // 一致する Up でラッチを捨てる。別 scan の Up・リピート・injected（どちらも false）は触らない。
        let held = Some((f13, Some(Toggle)));
        assert_eq!(settle_fkey_latch(held, false, true, f13, false), None);
        assert_eq!(settle_fkey_latch(held, false, true, other, false), held);
        assert_eq!(settle_fkey_latch(held, false, false, f13, false), held);
        // 捨てたあとは、同じキーの Up が孤立しても（次の Down が kp を通らなくても）`Some` を再利用しない。
        assert_eq!(settle_fkey_latch(None, false, true, f13, false), None);
    }

    /// ラッチの値は「この打鍵の最終的な`shadow_action`」（ADR-199 決定18(i)）。`None`（付けない）も判定として
    /// KeyUp まで持ち越し、Down=Allow・Up=Suppress の非対称を作らない。
    #[test]
    fn latch_carries_none_verdict_to_up() {
        use awase::types::{ScanCode, ShadowImeAction};
        let scan = ScanCode(0x29);
        let (v, latch) = latch_step::<Option<ShadowImeAction>>(None, false, true, scan, || None);
        assert_eq!(v, None);
        // Up は（修飾が外れて）fresh なら Toggle になる状況でも、ラッチの `None` を使う。
        let (v, _) = latch_step(latch, true, false, scan, || Some(ShadowImeAction::Toggle));
        assert_eq!(v, None);
    }

    /// オートリピート（`was_down`のKeyDown。reuse=true）はラッチを再利用し、freshを呼ばない。
    #[test]
    fn latch_reused_on_autorepeat_down() {
        use awase::types::ScanCode;
        let latch = Some((ScanCode(0x29), true));
        let (v, l) = latch_step(latch, true, true, ScanCode(0x29), || panic!("no fresh"));
        assert!(v);
        assert_eq!(l, latch);
    }

    /// scan違い/scan 0/ラッチ無しのreuseはその場で判定する。injectedのDownはラッチを更新しない。
    #[test]
    fn latch_ignores_other_scan_and_injected() {
        use awase::types::ScanCode;
        let latch = Some((ScanCode(0x29), false));
        let (v, l) = latch_step(latch, true, false, ScanCode(0x1E), || true);
        assert!(v);
        assert_eq!(l, latch);
        let (v, _) = latch_step(Some((ScanCode(0), false)), true, false, ScanCode(0), || {
            true
        });
        assert!(v);
        let (v, _) = latch_step(None, true, false, ScanCode(0x29), || true);
        assert!(v);
        let (v, l) = latch_step(latch, false, false, ScanCode(0x29), || true);
        assert!(v);
        assert_eq!(l, latch);
    }

    /// 分岐: 学習表使用・表フラグ真の2つが揃うときだけ外す（opt-out・学習表なしは外さない）。
    #[test]
    fn hz_omit_verdict_truth_table() {
        for use_learned in [false, true] {
            for flag in [false, true] {
                assert_eq!(hz_omit_verdict(use_learned, flag), use_learned && flag);
            }
        }
        assert!(hz_omit_may_apply(true));
        assert!(!hz_omit_may_apply(false));
    }
}

#[cfg(test)]
mod keyup_latch_tests {
    use super::*;
    use awase::types::ScanCode;

    fn input(scan: u32, down: bool, was_down: bool) -> KeyUpLatchInput {
        KeyUpLatchInput {
            scan: ScanCode(scan),
            is_down: down,
            is_up: !down,
            was_down,
            relevant: true,
            excluded: false,
        }
    }

    #[test]
    fn up_follows_allowed_down() {
        let mut l = Vec::new();
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x70, true, false),
            false
        ));
        // plan() は Up を Suppress と言うが、Down が Allow だったので Allow に揃える
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x70, false, true),
            true
        ));
        assert!(l.is_empty());
    }

    #[test]
    fn up_follows_suppressed_down_even_if_plan_says_allow() {
        let mut l = Vec::new();
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, true, false),
            true
        ));
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, false, true),
            false
        ));
    }

    #[test]
    fn lookup_is_by_scan_not_vk() {
        // 0xF3/0xF4 のペア表現: Down と Up で vk が違っても scan が同じなら揃う（入力に vk は無い）
        let mut l = Vec::new();
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x29, true, false),
            false
        ));
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x29, false, true),
            true
        ));
    }

    #[test]
    fn auto_repeat_does_not_update_latch() {
        let mut l = Vec::new();
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, true, false),
            true
        ));
        // リピート Down は shadow_toggled が立たず Allow と判定されても、記録は最初の Down のまま
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x29, true, true),
            false
        ));
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, false, true),
            false
        ));
    }

    #[test]
    fn up_without_down_uses_plan() {
        let mut l = Vec::new();
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, false, false),
            true
        ));
        assert!(!keyup_follows_keydown(
            &mut l,
            input(0x29, false, false),
            false
        ));
    }

    #[test]
    fn irrelevant_first_down_clears_stale_entry_and_is_not_recorded() {
        // 古い Suppress が残っている状態で、修飾付きなどで relevant でない Down（Allow）が来た場合、
        // 後続の Up が古い Suppress を拾って握りつぶさない（Down だけ届いて押しっぱなしになる経路）。
        let mut l = vec![(ScanCode(0x29), true)];
        let mut d = input(0x29, true, false);
        d.relevant = false;
        assert!(!keyup_follows_keydown(&mut l, d, false));
        assert!(
            l.is_empty(),
            "irrelevant な最初の Down も古いエントリを消す"
        );
        let mut u = input(0x29, false, true);
        u.relevant = false;
        assert!(
            !keyup_follows_keydown(&mut l, u, false),
            "Up は plan() の結果のまま"
        );
    }

    #[test]
    fn up_consumes_stale_entry_even_when_irrelevant() {
        let mut l = vec![(ScanCode(0x29), false)];
        let mut u = input(0x29, false, true);
        u.relevant = false;
        assert!(!keyup_follows_keydown(&mut l, u, true));
        assert!(l.is_empty(), "Up は relevant に関係なくエントリを消費する");
    }

    #[test]
    fn fresh_down_replaces_stale_entry() {
        let mut l = vec![(ScanCode(0x29), false)];
        assert!(keyup_follows_keydown(
            &mut l,
            input(0x29, true, false),
            true
        ));
        assert_eq!(l, vec![(ScanCode(0x29), true)]);
    }

    #[test]
    fn excluded_keys_are_untouched() {
        let mut l = vec![(ScanCode(0x29), false)];
        let mut d = input(0x29, false, true);
        d.excluded = true;
        assert!(keyup_follows_keydown(&mut l, d, true));
        assert_eq!(l.len(), 1);
    }
}
