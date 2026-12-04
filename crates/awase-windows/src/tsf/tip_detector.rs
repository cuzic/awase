#![allow(unsafe_code)]
// Win32 API 呼び出しに unsafe が必須(lib.rsのクレート全体allowから個別移管、Task #9)
//! TSF TIP (Text Input Processor) の種別検出。
//!
//! `ITfInputProcessorProfileMgr::GetActiveProfile` により現在アクティブな TIP の CLSID を取得し、
//! GJI / MS-IME を識別する。GJI の CLSID はバージョンや環境で変わりうるため、
//! 起動時に `EnumProfiles` + display name マッチングで動的に発見してプロセス内キャッシュに格納する。
//! ファイルキャッシュは使用しない（再起動時は毎回動的発見する）。
//!
//! ## スレッドモデル
//!
//! このモジュールの全関数は COM STA 初期化済みのスレッドから呼ぶこと。COM インターフェース
//! （`ITfInputProcessorProfileMgr` 等）は STA アパートメントに束縛されるため、生成スレッド以外で
//! 使ってはいけない。`pub(super)` な関数群は awase.exe の `gji-io-monitor` スレッドから呼ばれる。
//! [`query_tip_identity_on_current_sta`] だけは `pub` で、`awase-keymap-learn-win`
//! （学習プロセス、`RealImeDriver::new`が確立するTSFスレッド）からも呼ばれる
//! （ADR196-T2「1e前半」、opus-adversarial-consult 2026-09-23 A-5）——COM初期化・
//! `ITfThreadMgr::Activate`済みのスレッドから呼ぶのは呼び出し側の責任とし、この関数自体は
//! 一切のCOM初期化/終了を行わない。

use std::sync::OnceLock;
use std::sync::RwLock;

use windows::core::{Interface as _, GUID};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, ITfInputProcessorProfiles,
    GUID_TFCAT_TIP_KEYBOARD, TF_INPUTPROCESSORPROFILE, TF_PROFILETYPE_INPUTPROCESSOR,
};

use super::observer::{ActiveImeKind, TSF_OBS};

/// このセッションで発見した GJI の TIP CLSID キャッシュ（プロセス内のみ）。
///
/// `discover_and_cache_gji_clsid` により一度だけセットされる。
/// `None` = GJI 未インストールまたは `EnumProfiles` で発見できなかった。
static GJI_CLSID: OnceLock<GUID> = OnceLock::new();
/// GJI 系（Google 日本語入力・Mozc とそのフォーク）の TIP の CLSID 全部（`ActiveImeKind` の判定用）。
/// `GJI_CLSID`（Google 版のみ、`TipIdentity::Gji` 用）とは別に持つ。
static GJI_FAMILY_CLSIDS: OnceLock<Vec<GUID>> = OnceLock::new();
static PROFILE_DESCRIPTIONS: RwLock<Vec<ProfileDescription>> = RwLock::new(Vec::new());

#[derive(Debug, Clone)]
struct ProfileDescription {
    clsid: GUID,
    langid: u16,
    profile_guid: GUID,
    description: String,
}

// ── COM オブジェクト生成 ──────────────────────────────────────────────────

/// `monitor_loop` 先頭で呼ぶ: COM プロファイルオブジェクトを生成する。
///
/// 失敗しても `None` を返すだけで `monitor_loop` の既存 GJI モニタリングは継続する。
pub(super) fn create_profile_ctx(
) -> Option<(ITfInputProcessorProfileMgr, ITfInputProcessorProfiles)> {
    unsafe {
        let mgr: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| {
                    tracing::warn!("[tip-detect] CoCreateInstance(ProfileMgr) failed: {e}");
                })
                .ok()?;
        let profiles: ITfInputProcessorProfiles = mgr
            .cast()
            .map_err(|e| tracing::warn!("[tip-detect] cast(ITfInputProcessorProfiles) failed: {e}"))
            .ok()?;
        Some((mgr, profiles))
    }
}

// ── 起動時 GJI CLSID 発見 ──────────────────────────────────────────────────

/// 日本語 TIP を列挙して GJI の CLSID をプロセス内キャッシュに格納する（冪等）。
///
/// display name に "Google" を含む TIP を GJI として識別する。CLSID はバージョンや
/// インストール環境によって変わりうるためハードコードしない。
/// 既にキャッシュ済みの場合は即返却する。
pub(super) fn discover_and_cache_gji_clsid(
    mgr: &ITfInputProcessorProfileMgr,
    profiles: &ITfInputProcessorProfiles,
) {
    if GJI_CLSID.get().is_some() && GJI_FAMILY_CLSIDS.get().is_some() {
        return;
    }
    let family = find_gji_family_clsids(mgr, profiles);
    tracing::info!(
        "[tip-detect] GJI family CLSIDs: {}",
        family.iter().map(fmt_guid).collect::<Vec<_>>().join(", ")
    );
    let _ = GJI_FAMILY_CLSIDS.set(family);
    match find_gji_clsid(mgr, profiles) {
        Some(clsid) => {
            let _ = GJI_CLSID.set(clsid);
            tracing::info!("[tip-detect] GJI CLSID discovered: {}", fmt_guid(&clsid));
        }
        None => {
            tracing::info!("[tip-detect] GJI not found in EnumProfiles(JA)");
        }
    }
}

/// 日本語 TIP のうち、表示名が GJI 系（[`is_gji_family_description`]）のものの CLSID を全部集める。
fn find_gji_family_clsids(
    mgr: &ITfInputProcessorProfileMgr,
    profiles: &ITfInputProcessorProfiles,
) -> Vec<GUID> {
    let mut found = Vec::new();
    unsafe {
        let Ok(enumerator) = mgr.EnumProfiles(0x0411 /* Japanese */) else {
            return found;
        };
        loop {
            let mut prof = TF_INPUTPROCESSORPROFILE::default();
            let mut fetched: u32 = 0;
            let res = enumerator.Next(std::slice::from_mut(&mut prof), &raw mut fetched);
            if res.is_err() || fetched == 0 {
                break;
            }
            if prof.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR {
                continue;
            }
            if let Ok(bstr) = profiles.GetLanguageProfileDescription(
                &raw const prof.clsid,
                prof.langid,
                &raw const prof.guidProfile,
            ) {
                if crate::state::ime_kind::is_gji_family_description(&bstr.to_string())
                    && !found.contains(&prof.clsid)
                {
                    found.push(prof.clsid);
                }
            }
        }
    }
    found
}

fn find_gji_clsid(
    mgr: &ITfInputProcessorProfileMgr,
    profiles: &ITfInputProcessorProfiles,
) -> Option<GUID> {
    unsafe {
        let enumerator = mgr
            .EnumProfiles(0x0411 /* Japanese */)
            .map_err(|e| tracing::warn!("[tip-detect] EnumProfiles(JA) failed: {e}"))
            .ok()?;
        loop {
            let mut prof = TF_INPUTPROCESSORPROFILE::default();
            let mut fetched: u32 = 0;
            let res = enumerator.Next(std::slice::from_mut(&mut prof), &raw mut fetched);
            if res.is_err() || fetched == 0 {
                break;
            }
            if prof.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR {
                continue;
            }
            if let Ok(bstr) = profiles.GetLanguageProfileDescription(
                &raw const prof.clsid,
                prof.langid,
                &raw const prof.guidProfile,
            ) {
                if bstr.to_string().contains("Google") {
                    return Some(prof.clsid);
                }
            }
        }
        None
    }
}

/// `EnumProfiles(JA)` から、日本語(0x0411)で有効な TIP を集める(BUG-179: HKL がアクティブのとき用)。
fn enabled_ja_tips(mgr: &ITfInputProcessorProfileMgr) -> Vec<crate::state::ime_kind::EnabledJaTip> {
    let mut out = Vec::new();
    unsafe {
        let Ok(enumerator) = mgr.EnumProfiles(0x0411) else {
            return out;
        };
        loop {
            let mut prof = TF_INPUTPROCESSORPROFILE::default();
            let mut fetched: u32 = 0;
            let res = enumerator.Next(std::slice::from_mut(&mut prof), &raw mut fetched);
            if res.is_err() || fetched == 0 {
                break;
            }
            // TF_IPP_FLAG_ENABLED = 0x2(0x1 は ACTIVE。CI ログでは本体 TIP が flags=0x2)。langid 0 の言語中立 TIP(タッチ入力・音声認識)は除く。
            if prof.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR
                && prof.langid == 0x0411
                && prof.dwFlags & 0x2 != 0
            {
                out.push(crate::state::ime_kind::EnabledJaTip {
                    clsid: prof.clsid.to_u128(),
                });
            }
        }
    }
    out
}

// ── アクティブ IME 種別クエリ ──────────────────────────────────────────────

/// 現在アクティブな TIP の CLSID から、`ActiveImeKind`（互換の2値）と `TipIdentity`（GJI/Microsoft IME本体/
/// それ以外を区別する3値）の両方を返す。
///
/// **`TSF_OBS` には書き込まない**（`ime_product_name` を除く、診断専用で即時反映してよい）。両方の値は
/// 呼び出し元（`gji_monitor::monitor_loop`）が**同じデバウンスの単位**で確定させてから書き込むこと
/// （レビュー round3 NR1: `TipIdentity` をデバウンスせず即時に書いていたため、`ActiveImeKind` のデバウンス
/// 〈`ImeKindDebounce`〉が2値〈GJI/MicrosoftIme〉でしか動かず、ATOK と Microsoft IME 本体はどちらも
/// `MicrosoftIme` になるこの軸だけ単発フリップに無防備だった）。
///
/// - プロセス内キャッシュ済み GJI CLSID と一致 → `(GoogleJapaneseInput, Gji)`
/// - GJI 系（Mozc とそのフォーク）の CLSID と一致 → `(GoogleJapaneseInput, Other)`（`TipIdentity::Gji` は
///   Google 版のみ。`config1.db` を読む相手を広げないため）
/// - それ以外の TIP または IMM32 HKL → `(MicrosoftIme, MsImeNative | Other)`
/// - 取得失敗 → `None`（呼び出し元はフォールバック値を使う）
pub(super) fn query_active_kind(
    mgr: &ITfInputProcessorProfileMgr,
) -> Option<(ActiveImeKind, crate::state::ime_kind::TipIdentity)> {
    use crate::state::ime_kind::TipIdentity;
    unsafe {
        let mut prof = TF_INPUTPROCESSORPROFILE::default();
        mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &raw mut prof)
            .map_err(|e| tracing::debug!("[tip-detect] GetActiveProfile failed: {e}"))
            .ok()?;

        if prof.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR {
            // IMM32 ベースの HKL → MS-IME 系とみなす（種別は互換のため MicrosoftIme のまま。
            // ただし Microsoft IME 本体とは同定しない）
            TSF_OBS.set_ime_product_name(None);
            let identity =
                crate::state::ime_kind::identify_hkl_by_enabled_tips(&enabled_ja_tips(mgr));
            return Some((ActiveImeKind::MicrosoftIme, identity));
        }

        TSF_OBS.set_ime_product_name(cached_profile_description(&prof));

        let identity = crate::state::ime_kind::identify_tip(
            Some(prof.clsid.to_u128()),
            GJI_CLSID.get().map(GUID::to_u128),
        );
        let in_family = GJI_FAMILY_CLSIDS
            .get()
            .is_some_and(|set| set.contains(&prof.clsid));
        if identity == TipIdentity::Gji || in_family {
            return Some((ActiveImeKind::GoogleJapaneseInput, identity));
        }
        Some((ActiveImeKind::MicrosoftIme, identity))
    }
}

/// [`query_active_kind_on_fresh_thread`] の時間切れで残る孤児スレッドの枠（このモジュール専用）。共有の既定プール
/// （フォーカス分類の IMM32/MSAA/UIA が使う 8 枠）と分ける: TSF が詰まって枠を使い切ると、無関係なフォーカス分類まで
/// 巻き添えでタイムアウト扱いになる（`hook.rs` の `HOOK_JOIN_LEAKED_THREADS` と同じ理由）。
static TIP_QUERY_LEAKED_THREADS: crate::win32::LeakedThreadPool =
    crate::win32::LeakedThreadPool::new(2);

/// 新しいスレッドで取れない問い合わせがこの回数続いたとき、一度だけ warn を出す。
const FRESH_QUERY_WARN_AFTER: u32 = 5;
static FRESH_QUERY_CONSECUTIVE_FAILURES: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

/// 新しい STA スレッドでアクティブな TIP を問い合わせる（BUG-207、ADR-269 D1a）。
///
/// `gji-io-monitor` スレッドで起動時に作った `ITfInputProcessorProfileMgr` の `GetActiveProfile` は、起動後に
/// セッション内で入力方式を切り替えても（CI: `ActivateProfile` の `TF_IPPMF_FORSESSION`）古い値を返し続けた
/// （起動時 Google 版 GJI、7 秒後に Mozc へ切り替えても 15 秒以上 `(Gji)` のまま、run 39181228739）。短命の新しい
/// スレッドで問い合わせると、その時点の値を返した（run 39182258683）。**原因は未確定**: メッセージループが無いこと
/// が効くのかは未検証で、新しいスレッドにもループは無い。Win+Space（BUG-195 では CI で効かなかった）と同じ効果か、
/// 「アプリごとに入力方式を切り替える」が ON のときに前面アプリの TIP と一致するかも未確認。
///
/// 返り値が `None` のとき（時間切れ・スレッドの失敗・`GetActiveProfile` の失敗）は「観測なし」。呼び出し元は
/// その tick を飛ばすこと（古い値へ戻さない）。`run_with_timeout`（300ms）で隔離する: 詰まっても `monitor_loop`
/// の I/O の標本化を止めない。所要時間は debug ログに出す（スレッドの生成と COM の初期化の所要は未測定）。
pub(super) fn query_active_kind_on_fresh_thread(
) -> Option<(ActiveImeKind, crate::state::ime_kind::TipIdentity)> {
    let started = std::time::Instant::now();
    let result = win32_async::run_with_timeout_in(
        &TIP_QUERY_LEAKED_THREADS,
        std::time::Duration::from_millis(300),
        || {
            // SAFETY: 新しいスレッドの先頭で一度だけ初期化し、成功したときだけ COM オブジェクトを手放した後に対で終了する。
            let init = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                )
            };
            let result = create_profile_ctx().and_then(|(mgr, _profiles)| query_active_kind(&mgr));
            if init.is_ok() {
                // SAFETY: 上の `CoInitializeEx` が成功したときだけ対にする。`result` は COM オブジェクトを持たない値。
                unsafe { windows::Win32::System::Com::CoUninitialize() };
            }
            result
        },
    )
    .flatten();
    // 連続して取れない環境（COM が使えない等）では、種別が起動時の値のまま固定される。気づけるよう一度だけ warn を出す。
    if result.is_some() {
        FRESH_QUERY_CONSECUTIVE_FAILURES.store(0, std::sync::atomic::Ordering::Relaxed);
    } else if FRESH_QUERY_CONSECUTIVE_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1
        == FRESH_QUERY_WARN_AFTER
    {
        tracing::warn!(
            "[tip-detect] fresh-thread query failed {FRESH_QUERY_WARN_AFTER} times in a row: the IME kind stays at its last value"
        );
    }
    tracing::debug!(
        "[tip-detect] fresh-thread query: {}ms ({})",
        started.elapsed().as_millis(),
        if result.is_some() {
            "ok"
        } else {
            "no observation"
        }
    );
    result
}

/// 現在のSTAスレッドでアクティブな`TipIdentity`を一発で問い合わせる（ADR196-T2「1e前半」）。
///
/// [`query_active_kind`]と違い、`TSF_OBS`（awase.exeプロセスの観測ストア）へは一切書き込まない
/// ——呼び出し元が別プロセス（学習プロセス）の場合、awase.exeの文脈でしか意味の無いグローバルを
/// 初期化・更新してしまうため（opus-adversarial-consult 2026-09-23 A-5）。GJIのCLSID発見
/// （[`find_gji_clsid`]）も、`awase.exe`側の`GJI_CLSID`キャッシュ（[`discover_and_cache_gji_clsid`]）を
/// 経由せず、呼ぶたびに`EnumProfiles`をやり直す——呼び出し元は短命な学習プロセスで、1セッション
/// あたり高々数回しか呼ばないため、キャッシュを共有する意味が無い。
///
/// COM初期化（`CoInitializeEx`）は呼び出し側の責任。この関数自体は一切のCOM初期化/終了を行わない
/// （関数内で対にすると、呼び出し元のアパートメントの寿命を乱すため）。
///
/// 取得できなければ`None`（COMオブジェクト生成失敗・`GetActiveProfile`失敗のいずれか。
/// 呼び出し元はエラーの詳細を区別する必要が無い——安全側に倒して「同定できなかった」として扱う）。
#[must_use]
pub fn query_tip_identity_on_current_sta() -> Option<crate::state::ime_kind::TipIdentity> {
    query_active_ime_on_current_sta().map(|(identity, _)| identity)
}

/// [`query_tip_identity_on_current_sta`]に、学習結果の持ち主の鍵（ADR-296）を添えたもの。`TipIdentity::Other` は
/// ATOK・Japanist 等を区別しないので、学習中の IME の切り替えの検出・保存先の決定にはこちらを使う。
/// 鍵が`None`なのは、どの IME か決まらないとき（[`crate::key_effect_io::ime_key`]）。
#[must_use]
pub fn query_active_ime_on_current_sta() -> Option<(
    crate::state::ime_kind::TipIdentity,
    Option<awase_keymap_learn::store::ImeKey>,
)> {
    use crate::state::ime_kind::identify_tip;
    let (mgr, profiles) = create_profile_ctx()?;
    let gji_clsid = find_gji_clsid(&mgr, &profiles);
    unsafe {
        let mut prof = TF_INPUTPROCESSORPROFILE::default();
        mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &raw mut prof)
            .map_err(|e| tracing::debug!("[tip-detect] GetActiveProfile failed: {e}"))
            .ok()?;
        if prof.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR {
            let identity =
                crate::state::ime_kind::identify_hkl_by_enabled_tips(&enabled_ja_tips(&mgr));
            // HKL は 32bit の値が符号拡張されて入る。下位 32bit だけを使う。
            #[expect(clippy::cast_possible_truncation, reason = "HKL の下位 32bit")]
            let hkl = prof.hkl.0 as usize as u32;
            let key = crate::key_effect_io::ime_key(identity, None, hkl);
            return Some((identity, key));
        }
        let clsid = Some(prof.clsid.to_u128());
        let identity = identify_tip(clsid, gji_clsid.map(|g| g.to_u128()));
        let key = crate::key_effect_io::ime_key(identity, clsid, 0);
        Some((identity, key))
    }
}

// ── 診断ダンプ ─────────────────────────────────────────────────────────────

/// 起動時診断: 日本語 TIP を全列挙して CLSID・名称をログ出力する（info レベル）。
///
/// 新しい IME 環境での CLSID 確認に使用する。GJI の CLSID は `discover_and_cache_gji_clsid`
/// が自動識別するが、このダンプで目視確認もできる。
pub(super) fn dump_profiles(
    mgr: &ITfInputProcessorProfileMgr,
    profiles: &ITfInputProcessorProfiles,
) {
    tracing::info!("[tip-detect] ── EnumProfiles(JA) start ──");
    unsafe {
        let Ok(enumerator) = mgr.EnumProfiles(0x0411) else {
            tracing::warn!("[tip-detect] EnumProfiles(JA) failed");
            return;
        };
        loop {
            let mut prof = TF_INPUTPROCESSORPROFILE::default();
            let mut fetched: u32 = 0;
            let res = enumerator.Next(std::slice::from_mut(&mut prof), &raw mut fetched);
            if res.is_err() || fetched == 0 {
                break;
            }
            let kind = if prof.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
                "TIP"
            } else {
                "HKL"
            };
            let desc = profiles
                .GetLanguageProfileDescription(
                    &raw const prof.clsid,
                    prof.langid,
                    &raw const prof.guidProfile,
                )
                .ok()
                .map_or_else(String::new, |b| b.to_string());
            if prof.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
                cache_profile_description(&prof, &desc);
            }
            tracing::info!(
                "[tip-detect] {kind} clsid={clsid} profile={pguid} lang={lang:04x} \
                 flags={flags:#x} desc={desc:?}",
                flags = prof.dwFlags,
                clsid = fmt_guid(&prof.clsid),
                pguid = fmt_guid(&prof.guidProfile),
                lang = prof.langid,
            );
        }
    }
    tracing::info!("[tip-detect] ── EnumProfiles(JA) end ──");
}

// ── ユーティリティ ──────────────────────────────────────────────────────────

fn fmt_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn cache_profile_description(prof: &TF_INPUTPROCESSORPROFILE, description: &str) {
    let mut guard = PROFILE_DESCRIPTIONS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = guard
        .iter_mut()
        .find(|entry| profile_description_matches(entry, prof))
    {
        description.clone_into(&mut existing.description);
        return;
    }
    guard.push(ProfileDescription {
        clsid: prof.clsid,
        langid: prof.langid,
        profile_guid: prof.guidProfile,
        description: description.to_owned(),
    });
}

fn cached_profile_description(prof: &TF_INPUTPROCESSORPROFILE) -> Option<String> {
    PROFILE_DESCRIPTIONS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|entry| profile_description_matches(entry, prof))
        .and_then(|entry| (!entry.description.is_empty()).then(|| entry.description.clone()))
}

fn profile_description_matches(
    entry: &ProfileDescription,
    prof: &TF_INPUTPROCESSORPROFILE,
) -> bool {
    if entry.clsid != prof.clsid {
        return false;
    }
    if entry.langid != prof.langid {
        return false;
    }
    entry.profile_guid == prof.guidProfile
}
