//! 学習結果を IME ごとに持つ保存形式(ADR-296)。
//!
//! `keymap-learn-table.json`・`keymap-learn-last-attempt.json` の中身。1つの IME の表
//! ([`PersistedTable`])を、測った IME の鍵([`ImeKey`])ごとに並べる。ある IME の表を書き換えても、
//! ほかの IME の表には触れない(読めない表・知らない鍵も、そのまま書き戻す)。
//!
//! この形式より前のファイル(表1つだけ、どの IME で測ったかの記録が無い)は[`TableStore::parse`]が
//! `legacy` として受け取る。引き継ぐ条件は[`TableStore::table_for`]を参照。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::judgement::{
    adopt_needs_confirmation, AdoptRejected, NeedsConfirmationReason, TableJudgement,
};
use crate::persist::{from_value, LoadError, PersistedTable};

/// ファイル全体の版。表1つの版([`crate::persist::CURRENT_SCHEMA_VERSION`])とは別に数える。
pub const STORE_VERSION: u32 = 1;

/// 学習結果の持ち主の IME。
///
/// Google 日本語入力と Microsoft IME 本体は CLSID ではなく固定の名前で表す(Google 版の CLSID は
/// 版・環境で変わりうる。Microsoft IME 本体は HKL としてアクティブに見えることがある、BUG-179)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ImeKey {
    /// Google 日本語入力(Google 版のみ。Mozc とそのフォークは`Tip`)。
    Gji,
    /// Microsoft IME 本体。
    MsIme,
    /// それ以外の TSF の TIP(ATOK・Mozc 系など)。CLSID。
    Tip(u128),
    /// IMM32 だけの IME の HKL。
    Hkl(u32),
}

impl ImeKey {
    /// キーマップの指紋([`crate::fingerprint`])を計算できる IME か。
    #[must_use]
    pub const fn has_fingerprint(self) -> bool {
        matches!(self, Self::Gji | Self::MsIme)
    }

    /// [`Display`](std::fmt::Display)の逆。
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gji" => Some(Self::Gji),
            "msime" => Some(Self::MsIme),
            _ => {
                if let Some(hex) = s.strip_prefix("tip:") {
                    u128::from_str_radix(hex, 16).ok().map(Self::Tip)
                } else {
                    let hex = s.strip_prefix("hkl:")?;
                    u32::from_str_radix(hex, 16).ok().map(Self::Hkl)
                }
            }
        }
    }
}

impl std::fmt::Display for ImeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gji => f.write_str("gji"),
            Self::MsIme => f.write_str("msime"),
            Self::Tip(clsid) => write!(f, "tip:{clsid:032x}"),
            Self::Hkl(hkl) => write!(f, "hkl:{hkl:08x}"),
        }
    }
}

/// ファイルの中身。表は`Value`のまま持ち、取り出すときに1つずつ検証する
/// (1つの表が壊れていても、ほかの IME の表は使える・消さない)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableStore {
    store_version: u32,
    tables: BTreeMap<String, Value>,
    /// IME ごとの形式より前の、持ち主の記録が無い表。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy: Option<Value>,
}

impl Default for TableStore {
    fn default() -> Self {
        Self {
            store_version: STORE_VERSION,
            tables: BTreeMap::new(),
            legacy: None,
        }
    }
}

impl TableStore {
    /// 1つの表だけを持つ(退避ファイル用)。
    ///
    /// # Errors
    /// 表を JSON にできないとき。
    pub fn single(ime: ImeKey, table: &PersistedTable) -> serde_json::Result<Self> {
        let mut store = Self::default();
        store.set(ime, table)?;
        Ok(store)
    }

    /// 現行形式・旧形式(表1つ)のどちらも読む。表の中身の検証は取り出すときに行う。
    ///
    /// # Errors
    /// JSON として読めない、または新しい版の awase が書いたファイルのとき。
    pub fn parse(s: &str) -> Result<Self, LoadError> {
        let value: Value = serde_json::from_str(s).map_err(LoadError::Parse)?;
        let Some(found) = value.get("store_version").and_then(Value::as_u64) else {
            return Ok(Self {
                legacy: Some(value),
                ..Self::default()
            });
        };
        if found != u64::from(STORE_VERSION) {
            return Err(LoadError::SchemaVersionMismatch {
                found: u32::try_from(found).unwrap_or(u32::MAX),
                expected: STORE_VERSION,
            });
        }
        serde_json::from_value(value).map_err(LoadError::Parse)
    }

    /// # Errors
    /// JSON にできないとき。
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// `ime`の表。無ければ`Ok(None)`。ほかの IME の表は返さない。
    ///
    /// 旧形式の表は、`ime`自身の表が無く、`ime`がキーマップの指紋を計算でき、表も指紋を持つときだけ返す。
    /// 指紋は IME の種別も区別するので、呼び出し側の[`crate::staleness::check`]が今の指紋と一致すると
    /// 確かめれば、その IME で測った表と分かる。指紋の無い旧形式の表は、どの IME で測ったか確かめられない。
    ///
    /// # Errors
    /// 表が壊れている・版が違う・重複セルがある、または旧形式の表の持ち主が分からないとき。
    pub fn table_for(&self, ime: ImeKey) -> Result<Option<PersistedTable>, LoadError> {
        if let Some(value) = self.tables.get(&ime.to_string()) {
            return from_value(value.clone()).map(Some);
        }
        let Some(value) = &self.legacy else {
            return Ok(None);
        };
        let table = from_value(value.clone())?;
        if table.fingerprint.is_none() {
            return Err(LoadError::UnidentifiedIme);
        }
        Ok(ime.has_fingerprint().then_some(table))
    }

    /// 持ち主を問わず最初の表(退避ファイルと、使用中の IME が分からないときの診断・表示用。予測には使わない)。
    ///
    /// # Errors
    /// 表が壊れている・版が違う・重複セルがあるとき。
    pub fn first(&self) -> Result<Option<(Option<ImeKey>, PersistedTable)>, LoadError> {
        if let Some((key, value)) = self.tables.iter().next() {
            return from_value(value.clone()).map(|t| Some((ImeKey::parse(key), t)));
        }
        let Some(value) = &self.legacy else {
            return Ok(None);
        };
        from_value(value.clone()).map(|t| Some((None, t)))
    }

    /// 表を持つ IME の鍵(知らない鍵も含む。診断用)。
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }

    /// `ime`の表だけを置き換える。
    ///
    /// 旧形式の表は、もう使われないと分かったときに落とす: 読めない・指紋が無い・いま書く表と同じ指紋・
    /// 指紋を持つ IME の表が両方そろった、のどれか。
    ///
    /// # Errors
    /// 表を JSON にできないとき(`self`は変わらない)。
    pub fn set(&mut self, ime: ImeKey, table: &PersistedTable) -> serde_json::Result<()> {
        let value = serde_json::to_value(table)?;
        self.tables.insert(ime.to_string(), value);
        let both = [ImeKey::Gji, ImeKey::MsIme]
            .iter()
            .all(|k| self.tables.contains_key(&k.to_string()));
        let legacy_fingerprint = self
            .legacy
            .as_ref()
            .and_then(|v| from_value(v.clone()).ok())
            .and_then(|t| t.fingerprint);
        if both || legacy_fingerprint.is_none() || legacy_fingerprint == table.fingerprint {
            self.legacy = None;
        }
        Ok(())
    }

    /// 「学習結果を使う」: 退避された結果(`pending`)を採用済みにして、その IME の表として取り込む。
    /// 失敗したら`self`は変わらない。
    ///
    /// 旧形式の退避ファイルは持ち主の記録が無いので、要確認の理由から決める(Microsoft IME 本体だけが
    /// `UnverifiedMsImeNative`になり、内蔵表との不一致〈`SystematicMismatch`〉で要確認になるのは GJI だけ)。
    ///
    /// # Errors
    /// 表を読めない([`AdoptError::Load`])、採用できない判定([`AdoptError::Rejected`])、JSON にできないとき。
    pub fn adopt(&mut self, pending: &Self) -> Result<(), AdoptError> {
        let (ime, mut table) = pending
            .first()
            .map_err(AdoptError::Load)?
            .ok_or(AdoptError::Rejected(AdoptRejected::NoJudgement))?;
        let reason = table.judgement;
        table.judgement = Some(
            adopt_needs_confirmation(reason, table.fingerprint.is_some())
                .map_err(AdoptError::Rejected)?,
        );
        let ime = ime
            .or(match reason {
                Some(TableJudgement::NeedsConfirmation(
                    NeedsConfirmationReason::UnverifiedMsImeNative,
                )) => Some(ImeKey::MsIme),
                Some(TableJudgement::NeedsConfirmation(
                    NeedsConfirmationReason::SystematicMismatch { .. },
                )) => Some(ImeKey::Gji),
                _ => None,
            })
            .ok_or(AdoptError::Load(LoadError::UnidentifiedIme))?;
        self.set(ime, &table).map_err(AdoptError::Serialize)
    }

    /// 退避された結果が無いときの「学習結果を使う」。採用済みの表があれば何もせず成功(二重クリックの冪等成功)、
    /// 旧形式で本体のファイルに残っている要確認の表は、その場で採用済みにする。
    ///
    /// # Errors
    /// [`Self::adopt`]と同じ。
    pub fn adopt_in_place(&mut self) -> Result<(), AdoptError> {
        let accepted = self.tables.values().any(|v| {
            from_value(v.clone()).is_ok_and(|t| t.judgement == Some(TableJudgement::Accepted))
        });
        if accepted {
            return Ok(());
        }
        let source = self.clone();
        let already = source
            .first()
            .map_err(AdoptError::Load)?
            .is_some_and(|(_, t)| t.judgement == Some(TableJudgement::Accepted));
        if already {
            return Ok(());
        }
        self.adopt(&source)
    }
}

/// [`TableStore::adopt`]の失敗理由。
#[derive(Debug)]
pub enum AdoptError {
    Load(LoadError),
    Rejected(AdoptRejected),
    Serialize(serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judgement::RejectedReason;
    use crate::model::{KeyId, Status};
    use crate::persist::{Fingerprint, PersistedCell};

    const ATOK: ImeKey = ImeKey::Tip(0x1234);
    const JAPANIST: ImeKey = ImeKey::Tip(0x5678);

    fn table(fingerprint: Option<u64>, judgement: TableJudgement, key: u16) -> PersistedTable {
        let mut t = PersistedTable::new(vec![PersistedCell {
            status: Status {
                open: true,
                mode: 9,
                composing: false,
            },
            key: KeyId(key),
            prediction: None,
        }])
        .with_judgement(judgement);
        t.fingerprint = fingerprint.map(|f| Fingerprint(f, f));
        t
    }

    fn accepted(fingerprint: Option<u64>, key: u16) -> PersistedTable {
        table(fingerprint, TableJudgement::Accepted, key)
    }

    fn unverified(fingerprint: Option<u64>) -> PersistedTable {
        table(
            fingerprint,
            TableJudgement::NeedsConfirmation(NeedsConfirmationReason::UnverifiedMsImeNative),
            1,
        )
    }

    fn reload(store: &TableStore) -> TableStore {
        TableStore::parse(&store.to_json().unwrap()).unwrap()
    }

    #[test]
    fn ime_key_round_trips_through_its_text() {
        for key in [
            ImeKey::Gji,
            ImeKey::MsIme,
            ImeKey::Tip(0x03B5_835F_F03C_411B_9CE2_AA23_E117_1E36),
            ImeKey::Hkl(0xE001_0411),
        ] {
            assert_eq!(ImeKey::parse(&key.to_string()), Some(key));
        }
        for bad in ["", "atok", "tip:", "tip:xyz", "hkl:123456789"] {
            assert_eq!(ImeKey::parse(bad), None, "{bad}");
        }
    }

    /// IME を切り替えても、それぞれの結果が残り、ほかの IME の結果は返らない。
    #[test]
    fn each_ime_keeps_its_own_table() {
        let (gji, msime, atok) = (
            accepted(Some(1), 1),
            accepted(Some(2), 2),
            accepted(None, 3),
        );
        let mut store = TableStore::default();
        store.set(ImeKey::Gji, &gji).unwrap();
        store.set(ImeKey::MsIme, &msime).unwrap();
        store.set(ATOK, &atok).unwrap();
        let mut store = reload(&store);
        assert_eq!(store.table_for(ImeKey::Gji).unwrap(), Some(gji));
        assert_eq!(store.table_for(ATOK).unwrap(), Some(atok.clone()));
        assert_eq!(store.table_for(JAPANIST).unwrap(), None);

        // 学習し直しても、書き換わるのはその IME の表だけ。
        let relearned = accepted(Some(9), 9);
        store.set(ImeKey::Gji, &relearned).unwrap();
        assert_eq!(store.table_for(ImeKey::Gji).unwrap(), Some(relearned));
        assert_eq!(store.table_for(ImeKey::MsIme).unwrap(), Some(msime));
        assert_eq!(store.table_for(ATOK).unwrap(), Some(atok));
    }

    /// 1つの表が壊れていても、ほかの IME の表は読め、書き換えても消えない。
    #[test]
    fn broken_or_unknown_entries_do_not_affect_other_imes() {
        let mut store = TableStore::default();
        store.set(ImeKey::Gji, &accepted(Some(1), 1)).unwrap();
        store.tables.insert("msime".into(), Value::from("broken"));
        store.tables.insert("future:1".into(), Value::from(1));
        let mut store = reload(&store);
        assert!(store.table_for(ImeKey::Gji).unwrap().is_some());
        assert!(matches!(
            store.table_for(ImeKey::MsIme),
            Err(LoadError::Parse(_))
        ));
        store.set(ImeKey::Gji, &accepted(Some(2), 2)).unwrap();
        assert_eq!(
            reload(&store).keys().collect::<Vec<_>>(),
            ["future:1", "gji", "msime"]
        );
    }

    #[test]
    fn legacy_table_with_fingerprint_is_offered_only_to_imes_that_can_verify_it() {
        let old = accepted(Some(1), 1);
        let store = TableStore::parse(&old.to_json().unwrap()).unwrap();
        assert_eq!(store.table_for(ImeKey::Gji).unwrap(), Some(old.clone()));
        assert_eq!(store.table_for(ImeKey::MsIme).unwrap(), Some(old));
        assert_eq!(store.table_for(ATOK).unwrap(), None);
    }

    /// ATOK 等で学習した旧形式の表(指紋なし)は、どの IME でも使わない。
    #[test]
    fn legacy_table_without_fingerprint_is_never_used() {
        let store = TableStore::parse(&accepted(None, 1).to_json().unwrap()).unwrap();
        for ime in [ImeKey::Gji, ImeKey::MsIme, ATOK] {
            assert!(matches!(
                store.table_for(ime),
                Err(LoadError::UnidentifiedIme)
            ));
        }
    }

    #[test]
    fn set_keeps_a_legacy_table_that_another_ime_may_still_claim() {
        let old = accepted(Some(1), 1);
        let parse = |t: &PersistedTable| TableStore::parse(&t.to_json().unwrap()).unwrap();

        // MS-IME を学習しても、GJI のものかもしれない旧形式の表は残る。
        let mut store = parse(&old);
        store.set(ImeKey::MsIme, &accepted(Some(2), 2)).unwrap();
        let mut store = reload(&store);
        assert_eq!(store.table_for(ImeKey::Gji).unwrap(), Some(old.clone()));
        // GJI もそろえば不要。
        store.set(ImeKey::Gji, &accepted(Some(3), 3)).unwrap();
        assert_eq!(store.legacy, None);

        // 同じ指紋の表を書いた = 引き継いだ。
        let mut store = parse(&old);
        store.set(ImeKey::Gji, &accepted(Some(1), 5)).unwrap();
        assert_eq!(store.legacy, None);

        // 指紋の無い表は誰も使えない。
        let mut store = parse(&accepted(None, 1));
        store.set(ATOK, &accepted(None, 2)).unwrap();
        assert_eq!(store.legacy, None);
    }

    #[test]
    fn newer_store_version_is_rejected() {
        let json = r#"{"store_version":2,"tables":{}}"#;
        assert!(matches!(
            TableStore::parse(json),
            Err(LoadError::SchemaVersionMismatch { found: 2, .. })
        ));
        assert!(matches!(
            TableStore::parse("not json"),
            Err(LoadError::Parse(_))
        ));
    }

    #[test]
    fn adopt_moves_the_pending_table_into_its_own_ime_only() {
        let gji = accepted(Some(1), 1);
        let mut store = TableStore::single(ImeKey::Gji, &gji).unwrap();
        let pending = TableStore::single(ImeKey::MsIme, &unverified(Some(2))).unwrap();
        store.adopt(&pending).unwrap();
        assert_eq!(store.table_for(ImeKey::Gji).unwrap(), Some(gji));
        let msime = store.table_for(ImeKey::MsIme).unwrap().unwrap();
        assert_eq!(msime.judgement, Some(TableJudgement::Accepted));
        assert_eq!(msime.fingerprint, Some(Fingerprint(2, 2)));
        // もう一度押しても成功し、何も変わらない。
        let before = store.clone();
        store.adopt_in_place().unwrap();
        assert_eq!(store, before);
    }

    #[test]
    fn adopt_assigns_a_legacy_pending_table_by_its_reason() {
        let parse = |t: &PersistedTable| TableStore::parse(&t.to_json().unwrap()).unwrap();
        let mut store = TableStore::default();
        store.adopt(&parse(&unverified(Some(1)))).unwrap();
        assert_eq!(store.keys().collect::<Vec<_>>(), ["msime"]);
        let mismatch =
            TableJudgement::NeedsConfirmation(NeedsConfirmationReason::SystematicMismatch {
                mismatch_percent: 40,
            });
        store.adopt(&parse(&table(Some(2), mismatch, 1))).unwrap();
        assert_eq!(store.keys().collect::<Vec<_>>(), ["gji", "msime"]);
        // 本体のファイルに残っている旧形式の要確認の表も、その場で採用できる。
        let mut old_main = parse(&unverified(Some(1)));
        old_main.adopt_in_place().unwrap();
        assert_eq!(old_main.keys().collect::<Vec<_>>(), ["msime"]);
    }

    #[test]
    fn refused_adoption_leaves_the_store_untouched() {
        let mut store = TableStore::single(ImeKey::Gji, &accepted(Some(1), 1)).unwrap();
        let before = store.clone();
        let rejected = table(
            Some(1),
            TableJudgement::Rejected(RejectedReason::LowAccuracy),
            1,
        );
        for (pending, expected) in [
            (rejected, AdoptRejected::Rejected),
            (unverified(None), AdoptRejected::NoFingerprint),
        ] {
            let pending = TableStore::single(ImeKey::Gji, &pending).unwrap();
            assert!(matches!(store.adopt(&pending), Err(AdoptError::Rejected(r)) if r == expected));
            assert_eq!(store, before);
        }
        assert!(store.adopt(&TableStore::default()).is_err());
    }
}
