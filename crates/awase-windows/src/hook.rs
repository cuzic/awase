#![allow(unsafe_code)] // Win32 API 呼び出しに unsafe が必須(lib.rsのクレート全体allowから個別移管、Task #9)
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT,
    WM_SYSKEYDOWN,
};

use crate::output::INJECTED_MARKER;

/// Alt 物理押下中または WM_SYSKEYDOWN コンテキスト（メニューモード）を示すフラグ
const LLKHF_ALTDOWN: u32 = 0x20;
/// SendInput / keybd_event 等で注入されたイベントを示すフラグ
const LLKHF_INJECTED: u32 = 0x10;
/// 拡張キー（Right Ctrl/Right Alt・矢印キー等）を示すフラグ。
///
/// `KBDLLHOOKSTRUCT.vkCode` は環境によって Ctrl/Alt を左右区別済みの
/// VK_LMENU/VK_RMENU (0xA4/0xA5) ではなく汎用の VK_MENU (0x12) で届けることがある
/// （`vk.rs` の `classify_modifier`/`is_ctrl_variant` が汎用形・左右specific形の
/// 両方を防御的にマッチしているのはこのため）。汎用形で届いた場合、この拡張キー
/// フラグで Left/Right を判別する（Right Alt/Right Ctrl は拡張キー、Left 側は非拡張）。
const LLKHF_EXTENDED: u32 = 0x01;
const HOOK_IME_MODE_DIAGNOSTIC_CAP: usize = 64;

/// フックスレッド⇔メインスレッド間の双方向共有state 20件を1つに集約した
/// singleton（ADR-164 フェーズ4）。全て hook スレッドが読み書きするホットパスの
/// 一部であり、Mutex は`ime_mode_diagnostics`（IME モードキー診断リング）を
/// 除いて禁止——`WH_KEYBOARD_LL` は `LowLevelHooksTimeout`（既定5000ms）内に
/// 返らないと Windows がフックをサイレントに外すため、他のブロッキング処理
/// （`run_with_timeout`の300ms・トレイの150ms `get_gui_thread_info_with_timeout`等）
/// でメインスレッドがロックを取っている間 hook スレッドが待たされる設計は
/// 許されない（詳細は ADR-164 フェーズ4「訂正3」参照）。
///
/// `ime_mode_diagnostics` は例外として `Mutex` のまま同居する: 保持区間が
/// O(1)のdeque操作（`pop_front`/`push_back`、または`drain_hook_ime_mode_diagnostics`
/// の上限64件`Vec`への`drain(..).collect()`）のみで、ブロッキング処理を含まない
/// ため`LowLevelHooksTimeout`に対して実害が無い（同居の安全性根拠、ADR-164
/// フェーズ4「訂正3」round3 M2参照）。この不変条件が崩れる変更（ロック下で
/// ブロッキング処理や非有界な処理を挟む）は禁止。
///
/// **フィールドごとの`Ordering`は移行前と完全に同一**（1対1対応、変更禁止）。
/// 実測: `Relaxed` 49・`Release` 9・`Acquire` 7・`SeqCst` 1（`hook_tid_init_slot`の
/// リセット時のみ）。`focus_app_disabled`は書き`Release`・
/// ホットパス読み`Relaxed`という意図的な非対称を持つ（ADR-164フェーズ4参照）。
struct HookState {
    /// IME モードキー（`VK_KANA`/`VK_IME_ON`/`VK_JUNJA`/`VK_KANJI`/`VK_IME_OFF`/
    /// `VK_DBE_*`）の KeyDown/KeyUp 診断リング（直近`HOOK_IME_MODE_DIAGNOSTIC_CAP`件、
    /// 上限有界）。唯一 Mutex のまま残すフィールド（上記 struct doc 参照）。
    ime_mode_diagnostics: Mutex<VecDeque<crate::journal::HookImeModeDiagnosticRecord>>,
    /// 直近の IME モードキー到達時刻（`current_tick_ms` 値）。0 = 未到達。
    /// 連続する IME モードキー到達の間隔をログするための診断専用。
    last_ime_mode_hook_ms: AtomicU64,
    /// RUNTIME 借用なしで `classify_key` を呼ぶために親指 VK を AtomicU32 に
    /// キャッシュする。上位 16bit = left_thumb_vk、下位 16bit = right_thumb_vk。
    cached_thumb_vks: AtomicU32,
    /// フックコールバックの最終活動タイムスタンプ（ウォッチドッグ用）。
    /// 自己注入キー含む全コールバックで更新する。エンジンスレッドの
    /// watchdog がここを読む。
    hook_alive_tick_ms: AtomicU64,
    /// フックが最後に受けた**物理キーのキーダウン**（注入ではない）の時刻（`GetTickCount64`）。0 = まだ無い。
    /// `hook_alive_tick_ms` は自己注入キーやカナリアでも進むので、「物理キーが届いているか」を見るには別に要る
    /// （Raw Input 経由の観測 `observer::raw_key_input` との突き合わせ用。診断専用、issue #165）。
    hook_physical_key_tick_ms: AtomicU64,
    /// 最後に ImmCross で IME へ書き込みを**発行**した時刻（`GetTickCount64`）。0 = 未発行（ADR-268 D3）。
    /// ImmCross の書き込みはフックを通らない（`hook_alive_tick_ms` に入らない）ので、共有メモリの読みが
    /// 「awase の操作より後の事実か」を判定する基準（`max(hook_alive_tick_ms, この値)`）に別に足す。
    imm_cross_write_tick_ms: AtomicU64,
    /// awase 自身が`SendInput`でIMEの開閉/モードを動かすキー（`ime::send_ime_mode_key`・
    /// `ime::send_ime_mode_key_with_shift_release_prefix`）を実際に注入した時刻（`GetTickCount64`）。
    /// 0 = 未発行。`hook_alive_tick_ms`は自己注入キーも含めて進むローリング値だが、ADR-292 D1b/G3の
    /// 「belief食い違い時のsettle起点」は、全キーではなく「IMEの開閉/モードを動かす目的の送信」だけに
    /// 限定する必要がある（BUG-233: KeyEffectPredictionだけで開を信じた直後、未確認の打鍵/Backspace自体が
    /// settleの基準点を押し出し訂正が遅れる悪循環を避けるため）。
    ime_actuation_send_tick_ms: AtomicU64,
    /// ADR-293(BUG-234): awase自身が実際に送信できた、開閉方向を持つ最新の送信(単一スロット、
    /// `OwnSend`、5-2節)。`own_send_present`が真のときだけ有効。開閉方向を持つ送信が実際に
    /// 送信できたときだけ記録する(`note_own_send`。モード切替のみの送信では記録しない、round6 V2)。
    own_send_present: AtomicBool,
    own_send_open: AtomicBool,
    own_send_tick_ms: AtomicU64,
    own_send_tid: AtomicU32,
    own_send_pid: AtomicU32,
    /// `0` = nonce無し(`None`。direct postの送信経路が無い本PRでは常に0)。
    own_send_nonce: AtomicU32,
    /// ADR-293 10節step5: 次に発行するdirect actuationのnonce(0を跳ばす単調増加カウンタ、
    /// `next_direct_actuation_nonce`)。
    direct_actuation_nonce_counter: AtomicU32,
    /// Opusレビュー`opus-review-step2to6` round2 R2-3: 最後に発行したdirect actuation
    /// のnonce(`own_send`と違い、`classify_own_request`に消費されても消えない)。
    /// `0` = まだ1件も発行していない。forkからのackがこの値と一致したら「経路は生きている」
    /// 証拠として、プロセス全体の回路遮断(`WindowsPlatform::mozc_direct_circuit_broken`)を
    /// 解除する判定に使う(`mozc_shm_shadow.rs`)。
    last_issued_direct_actuation_nonce: AtomicU32,
    /// Opusレビュー`opus-review-step2to6` round2 R2-9(L3): `last_issued_direct_actuation_nonce`
    /// を発行した時点の`current_tick_ms()`。`own_send`は`classify_own_request`に消費されると
    /// 消えるため、ackが次tick以降に届いたときには送信時刻が分からず拒否率ログの
    /// `latency_ms`がほぼ`None`になっていた——`own_send`と独立にこの送信時刻を保持することで、
    /// ackのnonceが`last_issued_direct_actuation_nonce`と一致する限りlatencyを計算できる。
    last_issued_direct_actuation_nonce_tick_ms: AtomicU64,
    /// `install_hook` がフックスレッドからの TID 通知を待つスロット。
    /// 0 = 待機中、`u32::MAX` = `SetWindowsHookExW` 失敗、それ以外 = フックスレッド TID。
    hook_tid_init_slot: AtomicU32,
    /// VK ごとの物理押下状態。non-self-injected な KeyDown/KeyUp で更新する。
    ///
    /// 用途: `send_vk_pair` が合成 `LSHIFT↑` を送ったあと、OS state を物理状態に
    /// 再同期するために物理 Shift が押下中か判定する。`GetAsyncKeyState` は
    /// SendInput の影響も受けるため、物理状態の判定には使えない。
    physical_key_state: [AtomicBool; 256],
    /// VK ごとの物理 KeyDown 時刻（`current_tick_ms` 値）。0 = 押下されていない。
    ///
    /// 用途: 「Shift をどれくらい長く押しているか」で再注入の要否を判断する。
    /// 短押し（例: 200ms 未満）では Ctrl+I 直後の無変換 で IME OFF 誤発火を
    /// 避けるため修飾解放を生かし、長押しでのみ OS state を物理状態に再同期する。
    physical_key_down_at_ms: [AtomicU64; 256],
    /// 物理キー（`vk::physical_identity_slot`＝scan+拡張ビット）ごとの、KeyDown で
    /// `physical_key_state` を立てた VK（0 = 記録なし、BUG-181）。`VK_DBE_HIRAGANA` は
    /// Down=0xF2・Up=0xF0 で届くため、Up で Down 側 VK の枠を落とすのに使う。
    physical_down_vk_by_identity: [AtomicU16; 512],
    /// Alt なりすまし適用後の左親指キー押下時刻（µs）。0 = 押下されていない。
    left_thumb_down_at_us: AtomicU64,
    /// Alt なりすまし適用後の右親指キー押下時刻（µs）。0 = 押下されていない。
    right_thumb_down_at_us: AtomicU64,
    /// 左親指キーのラッチ識別子（BUG-132、`vk::thumb_latch_identity`＝scan_code+
    /// 拡張ビット）。0 = 非ラッチ。ラッチ判定の唯一の真実で、`left_thumb_down_at_us`
    /// は時刻記録専用（判定に使わない）。`VK_DBE_*` を親指キーに割り当てた構成では、Windows が
    /// KeyDown/KeyUp で異なる vk を合成する非対称性（BUG-131 と同型）のため、
    /// KeyUp 側の解除判定を vk 一致ではなく scan_code 一致で行う
    /// （scan_code は Down/Up で一致することが実機確認済み、BUG-131 参照）。
    left_thumb_down_scan: AtomicU32,
    /// 右親指キー版（左版と対称、BUG-132）。
    right_thumb_down_scan: AtomicU32,
    /// 直近の物理 Ctrl 押下後に他の VK の KeyDown を 1 つでも観測したか。
    ///
    /// 用途: `Ctrl↓ → I↓ I↑ → 無変換↓` のような「Ctrl が既に他キーで consume
    /// された」パターンを検知し、無変換↓ で Ctrl+無変換 IME OFF を即発火せず
    /// 50ms 救済窓を設けるため。「Ctrl↓ → 直後に 無変換↓」の意図的チョードでは
    /// false のままなので、即時 IME OFF できる。Ctrl↓/Ctrl↑ で false にリセットされる。
    ctrl_consumed_since_down: AtomicBool,
    /// 他アプリが注入した Ctrl↓ の時刻(ADR-249、BUG-197)。**注入された打鍵の `modifier_snapshot` にだけ**
    /// 期限内の ctrl として足す。`read_os_modifiers`・`HeldModifiers`・`ctrl_consumed_since_down` は読まない。
    foreign_ctrl: crate::state::foreign_modifier::ForeignCtrlLatch,
    /// キーボードモデル（JIS/US）のキャッシュ。RUNTIME 借用なしで `classify_key`
    /// から参照するため `cached_thumb_vks` と同じ理由でキャッシュする。
    /// false = Jis（既定）、true = Us。
    cached_keyboard_model_is_us: AtomicBool,
    /// 左 Alt なりすまし ON/OFF のキャッシュ。`resolve_thumb_key` が
    /// `left_thumb_key` の値（`"Left Alt"` か否か）から導出した結果を保持する。
    /// 左右は独立（片方だけの構成もあり得るため）。
    cached_left_alt_impersonation_enabled: AtomicBool,
    /// 右 Alt なりすまし ON/OFF のキャッシュ。`right_thumb_key`版（上記参照）。
    cached_right_alt_impersonation_enabled: AtomicBool,
    /// エンジンの実効有効状態（`UiEffect::EngineStateChanged` の `enabled` と
    /// 同じ値）のキャッシュ。Alt なりすましの発動条件に使う（`hook_callback` 参照）。
    cached_engine_enabled: AtomicBool,
    /// `config.app_overrides.disable_apps` にマッチするアプリへ現在フォーカス
    /// 中かのキャッシュ。メインスレッドのフォーカス追跡
    /// （`runtime/focus_tracking.rs`）が `set_focus_app_disabled()` で書き込み、
    /// フックスレッドが `hook_callback` 冒頭で読む（`cached_engine_enabled` と
    /// 同型の受け渡しパターン）。
    ///
    /// マッチしている間、`hook_callback` は生のキーイベントを一切消費せず
    /// `CallNextHookEx` でそのまま OS に通す（awase を丸ごとバイパスする）。
    focus_app_disabled: AtomicBool,
    /// `GeneralConfig::swallow_alt_kana_input_method_switch` のキャッシュ
    /// （BUG-62 追補5）。既定値は `true`（安全側）で、config 読み込み前に発火
    /// しても常に swallow する。
    cached_swallow_alt_kana_mode_switch: AtomicBool,
    /// 直近の左 Alt「新規押下」時点で「なりすまし発動中」だったか。
    ///
    /// 新規押下（離された状態からの KeyDown）時点の判定を、以降の auto-repeat
    /// KeyDown・KeyUp まで保持するために使う。押しっぱなし中に
    /// `left_thumb_key`/`right_thumb_key` の設定変更やエンジン ON/OFF 切替が
    /// 起きても、同一の押下セッション内では判定がズレて Alt が stuck modifier
    /// になる事故を防ぐ。
    alt_l_impersonating: AtomicBool,
    /// 直近の右 Alt「新規押下」時点で「なりすまし発動中」だったか（左版と対称）。
    alt_r_impersonating: AtomicBool,
    /// 左 Alt が直前のイベント時点で物理的に押下中だったか。KeyDown が
    /// 「新規押下」か「auto-repeat」かを区別するために使う。
    alt_l_was_down: AtomicBool,
    /// 右 Alt が直前のイベント時点で物理的に押下中だったか（左版と対称）。
    alt_r_was_down: AtomicBool,
}

impl HookState {
    const fn new() -> Self {
        Self {
            ime_mode_diagnostics: Mutex::new(VecDeque::new()),
            last_ime_mode_hook_ms: AtomicU64::new(0),
            cached_thumb_vks: AtomicU32::new(0),
            hook_alive_tick_ms: AtomicU64::new(0),
            hook_physical_key_tick_ms: AtomicU64::new(0),
            imm_cross_write_tick_ms: AtomicU64::new(0),
            ime_actuation_send_tick_ms: AtomicU64::new(0),
            own_send_present: AtomicBool::new(false),
            own_send_open: AtomicBool::new(false),
            own_send_tick_ms: AtomicU64::new(0),
            own_send_tid: AtomicU32::new(0),
            own_send_pid: AtomicU32::new(0),
            own_send_nonce: AtomicU32::new(0),
            direct_actuation_nonce_counter: AtomicU32::new(0),
            last_issued_direct_actuation_nonce: AtomicU32::new(0),
            last_issued_direct_actuation_nonce_tick_ms: AtomicU64::new(0),
            hook_tid_init_slot: AtomicU32::new(0),
            physical_key_state: [const { AtomicBool::new(false) }; 256],
            physical_key_down_at_ms: [const { AtomicU64::new(0) }; 256],
            physical_down_vk_by_identity: [const { AtomicU16::new(0) }; 512],
            left_thumb_down_at_us: AtomicU64::new(0),
            right_thumb_down_at_us: AtomicU64::new(0),
            left_thumb_down_scan: AtomicU32::new(0),
            right_thumb_down_scan: AtomicU32::new(0),
            ctrl_consumed_since_down: AtomicBool::new(false),
            foreign_ctrl: crate::state::foreign_modifier::ForeignCtrlLatch::new(),
            cached_keyboard_model_is_us: AtomicBool::new(false),
            cached_left_alt_impersonation_enabled: AtomicBool::new(false),
            cached_right_alt_impersonation_enabled: AtomicBool::new(false),
            cached_engine_enabled: AtomicBool::new(false),
            focus_app_disabled: AtomicBool::new(false),
            cached_swallow_alt_kana_mode_switch: AtomicBool::new(true),
            alt_l_impersonating: AtomicBool::new(false),
            alt_r_impersonating: AtomicBool::new(false),
            alt_l_was_down: AtomicBool::new(false),
            alt_r_was_down: AtomicBool::new(false),
        }
    }
}

static HOOK_STATE: HookState = HookState::new();
use crate::scanmap::scan_to_pos;
use crate::HookConfig;
use awase::scanmap::PhysicalPos;
use awase::types::{
    ImeRelevance, KeyClassification, KeyEventType, RawKeyEvent, ScanCode, ShadowImeAction,
    Timestamp, VkCode,
};

/// Windows VK + ScanCode からキー分類と物理位置を生成する
#[must_use]
pub fn classify_key(
    vk: VkCode,
    scan: ScanCode,
    config: &HookConfig,
) -> (KeyClassification, Option<PhysicalPos>) {
    use crate::vk::VkCodeExt;

    let left_thumb = config.left_thumb_vk;
    let right_thumb = config.right_thumb_vk;

    if vk == left_thumb {
        (KeyClassification::LeftThumb, None)
    } else if vk == right_thumb {
        (KeyClassification::RightThumb, None)
    } else if vk.is_passthrough() {
        (KeyClassification::Passthrough, None)
    } else if let Some(pos) = scan_to_pos(config.keyboard_model, scan) {
        (KeyClassification::Char, Some(pos))
    } else {
        (KeyClassification::Passthrough, None)
    }
}

// decide_alt_impersonation / resolve_thumb_key / classify_alt_side は
// state::alt_impersonation へ移設した（ADR-082 決定1実施記録の次の一歩、BUG-41）。
// 判定ロジック本体はそちらを参照。resolve_thumb_key は既存呼び出し元
// （app/bootstrap.rs 等の `hook::resolve_thumb_key`）を変更せずに済むよう
// ここで再エクスポートする。
pub use crate::state::alt_impersonation::resolve_thumb_key;
use crate::state::alt_impersonation::{classify_alt_side, decide_alt_impersonation};

/// Left/Right Alt キーのなりすまし処理（グローバル状態の読み書きを伴う副作用あり）。
/// 判定ロジック本体は `decide_alt_impersonation`（純粋関数）に委譲する。
///
/// `vk` が Left/Right Alt でない場合、または対応する設定が OFF の場合は
/// `vk` をそのまま返す。`extended` は `classify_alt_side` 参照。
#[must_use]
fn apply_alt_impersonation(
    vk: VkCode,
    is_keydown: bool,
    extended: bool,
    config: HookConfig,
) -> VkCode {
    let (is_left_alt, is_right_alt) = classify_alt_side(vk, extended);
    if config.left_alt_impersonates_thumb_key && is_left_alt {
        let engine_enabled = HOOK_STATE.cached_engine_enabled.load(Ordering::Relaxed);
        let was_down = HOOK_STATE.alt_l_was_down.load(Ordering::Relaxed);
        let was_impersonating = HOOK_STATE.alt_l_impersonating.load(Ordering::Relaxed);
        let (new_vk, impersonating) = decide_alt_impersonation(
            vk,
            config.left_thumb_vk,
            is_keydown,
            was_down,
            was_impersonating,
            engine_enabled,
        );
        HOOK_STATE
            .alt_l_impersonating
            .store(impersonating, Ordering::Relaxed);
        HOOK_STATE
            .alt_l_was_down
            .store(is_keydown, Ordering::Relaxed);
        new_vk
    } else if config.right_alt_impersonates_thumb_key && is_right_alt {
        let engine_enabled = HOOK_STATE.cached_engine_enabled.load(Ordering::Relaxed);
        let was_down = HOOK_STATE.alt_r_was_down.load(Ordering::Relaxed);
        let was_impersonating = HOOK_STATE.alt_r_impersonating.load(Ordering::Relaxed);
        let (new_vk, impersonating) = decide_alt_impersonation(
            vk,
            config.right_thumb_vk,
            is_keydown,
            was_down,
            was_impersonating,
            engine_enabled,
        );
        HOOK_STATE
            .alt_r_impersonating
            .store(impersonating, Ordering::Relaxed);
        HOOK_STATE
            .alt_r_was_down
            .store(is_keydown, Ordering::Relaxed);
        new_vk
    } else {
        vk
    }
}

/// Windows VK コードから IME 関連の事前分類情報を生成する
#[must_use]
pub fn classify_ime_relevance(vk: VkCode) -> ImeRelevance {
    use crate::vk::{self, VkCodeExt};

    let ime_key = vk.ime_kind();
    let shadow_action = ime_key.and_then(|k| k.shadow_effect()).map(|e| match e {
        vk::ShadowImeEffect::TurnOn => ShadowImeAction::TurnOn,
        vk::ShadowImeEffect::TurnOff => ShadowImeAction::TurnOff,
        vk::ShadowImeEffect::Toggle => ShadowImeAction::Toggle,
    });

    // Note: is_sync_key and sync_direction are set later by the runtime
    // when it has access to the config. This function only classifies
    // hardware-level IME properties.
    ImeRelevance {
        may_change_ime: ime_key.is_some() || vk.may_change_ime(),
        shadow_action,
        is_sync_key: false,   // set by runtime with config
        sync_direction: None, // set by runtime with config
        is_ime_control: vk.is_ime_control(),
        is_ime_mode_key: vk.is_ime_mode_key_for_ime(),
        // ADR-223: 取り込み口(handle_hook_key_event)が設定する。分類の時点では常に None。
        layout_japanese: None,
        // ADR-153 決定1: `kp_stage_shadow_ime_toggle`（ケース2/3）が
        // 実際に明示config actuationを発行した打鍵についてのみ後から立てる
        // マーカー。分類の時点では常にfalse。
        // ADR-154: kp_stage_shadow_ime_toggleが実際にbeliefをOFF→ONへ動かした
        // 打鍵についてのみ後から立てるマーカー。分類の時点では常にfalse。
    }
}

/// フックコールバックの活動タイムスタンプを現在時刻で更新する
pub(crate) fn tick_hook_alive() {
    HOOK_STATE
        .hook_alive_tick_ms
        .store(current_tick_ms(), Ordering::Relaxed);
}

/// フックが最後に受けた物理キーのキーダウンの時刻（ms、`GetTickCount64`）。0 = まだ無い。診断専用。
#[must_use]
pub fn hook_physical_key_tick_ms() -> u64 {
    HOOK_STATE.hook_physical_key_tick_ms.load(Ordering::Relaxed)
}

/// フックコールバックの最終活動タイムスタンプ（ms）を返す
pub fn hook_alive_tick_ms() -> u64 {
    HOOK_STATE.hook_alive_tick_ms.load(Ordering::Relaxed)
}

/// ImmCross で IME へ書き込みを発行した時刻を記録する（`runtime/open_chain.rs::imm_cross_write` の発行時、ADR-268 D3）。
pub(crate) fn note_imm_cross_write() {
    HOOK_STATE
        .imm_cross_write_tick_ms
        .store(current_tick_ms(), Ordering::Relaxed);
}

/// 共有メモリの読みが「awase の最後の操作より後の事実か」を判定する基準の時刻（ms、`GetTickCount64`）。
/// `max(hook_alive_tick_ms, 最後の ImmCross の書き込みの発行時刻)`。全キー（自分の SendInput と KeyUp を含む）と
/// ImmCross の書き込みの、どちらか新しい方（ADR-268 D3 の R3'）。
#[must_use]
pub fn last_operation_tick_ms() -> u64 {
    hook_alive_tick_ms().max(imm_cross_write_tick_ms())
}

/// 最後に ImmCross で IME へ書き込みを発行した時刻（ms、`GetTickCount64`）。0 = 未発行。
#[must_use]
pub fn imm_cross_write_tick_ms() -> u64 {
    HOOK_STATE.imm_cross_write_tick_ms.load(Ordering::Relaxed)
}

/// awase自身が`SendInput`でIMEの開閉/モードキーを実際に注入した時刻を記録する
/// (`ime::send_ime_mode_key`・`ime::send_ime_mode_key_with_shift_release_prefix`の送信直後、ADR-292 D1b/G3)。
pub(crate) fn note_ime_actuation_send() {
    HOOK_STATE
        .ime_actuation_send_tick_ms
        .store(current_tick_ms(), Ordering::Relaxed);
}

/// 最後にIMEの開閉/モードキーを実際に注入した時刻（ms、`GetTickCount64`）。0 = 未発行(ADR-292 D1b/G3)。
#[must_use]
pub fn ime_actuation_send_tick_ms() -> u64 {
    HOOK_STATE
        .ime_actuation_send_tick_ms
        .load(Ordering::Relaxed)
}

/// ADR-293(BUG-234): 開閉方向を持つ送信が実際に送信できたときに呼ぶ(5-2節の送信元3箇所、
/// `apply_mechanism`のSendVk arm×2・`imm_cross_write`・`set_ime_open`の完了ブロック)。
/// `(tid, pid)`は`apply_mechanism`等へviewで届く「Mozcのターゲット」、または発行前に同じ式で
/// 捕獲した値(OSから自前取得しない、round6 V4-2)。新しい開閉方向の送信は、方向を問わず常に
/// このスロットを上書きする(単一スロット)。
pub(crate) fn note_own_send(open: bool, tid: u32, pid: u32, nonce: Option<u32>) {
    let tick_ms = current_tick_ms();
    HOOK_STATE.own_send_open.store(open, Ordering::Relaxed);
    HOOK_STATE
        .own_send_tick_ms
        .store(tick_ms, Ordering::Relaxed);
    HOOK_STATE.own_send_tid.store(tid, Ordering::Relaxed);
    HOOK_STATE.own_send_pid.store(pid, Ordering::Relaxed);
    HOOK_STATE
        .own_send_nonce
        .store(nonce.unwrap_or(0), Ordering::Relaxed);
    HOOK_STATE.own_send_present.store(true, Ordering::Release);
}

/// 記録されている`OwnSend`(無ければ`None`)。`mozc_shm_shadow.rs`が`report_mozc_shm`へ渡す。
#[must_use]
pub fn own_send() -> Option<crate::state::mozc_shm::OwnSend> {
    if !HOOK_STATE.own_send_present.load(Ordering::Acquire) {
        return None;
    }
    let nonce = HOOK_STATE.own_send_nonce.load(Ordering::Relaxed);
    Some(crate::state::mozc_shm::OwnSend {
        open: HOOK_STATE.own_send_open.load(Ordering::Relaxed),
        tick_ms: HOOK_STATE.own_send_tick_ms.load(Ordering::Relaxed),
        tid: HOOK_STATE.own_send_tid.load(Ordering::Relaxed),
        pid: HOOK_STATE.own_send_pid.load(Ordering::Relaxed),
        nonce: if nonce == 0 { None } else { Some(nonce) },
    })
}

/// `report_mozc_shm`の`classify_own_request`が消すべきと判定したときに呼ぶ
/// (`platform_state.rs`は`#[cfg(windows)]`のここを直接呼べないため、呼び出し元
/// `mozc_shm_shadow.rs`経由で伝え返される)。
pub(crate) fn clear_own_send() {
    HOOK_STATE.own_send_present.store(false, Ordering::Relaxed);
}

/// ADR-293 10節step5: 次のdirect actuation要求に使うnonceを発行する(0以外のu32、
/// `shared-memory.md` 6-5節のワイヤー定義どおり単調増加。呼ぶたびに違う値)。
///
/// カウンタは固定値からではなく、起動ごとに`current_tick_ms()`から再シードする
/// (Opusレビューround1 M1、round2 R2-1で初期値の食い違いを修正)。
/// `direct_actuation_nonce_counter`の`static`初期値は**0**(`AtomicU32::new(0)`)——
/// 0はワイヤー上も「無効なnonce」なので、このカウンタの「まだシードしていない」を
/// 表す安全な番兵として使える(`fetch_add`は0から始まる限りループ内で0を返さない)。
/// 初期値を1のような非0定数にすると、直後の`compare_exchange(0, …)`が常に失敗して
/// シードが一度も実行されなくなる(round2 R2-1で実際に発生した回帰)——固定値からの
/// 起動のたびに、再起動後の最初のdirect postが、前回プロセスが同じスレッド
/// (=同じmozc-readable forkのTIP)に残した`last_cmd_nonce`(forkはプロセス再起動で
/// 消えない、TIP側の状態)と一致しうる——`classify_own_request`項目1が前回のackを
/// 「今回の送信への確認」と誤認し、BUG-234を別経路で再発させるおそれがある。
/// `current_tick_ms()`はテストでは仮想時計を返すため、シード自体の決定性はテストに
/// 影響しない。
///
/// この関数自体は`last_issued_direct_actuation_nonce`を更新しない(round3 R3-4)——
/// 呼び出し元が実際に`PostMessageW`で送れたかはまだ分からないため。送信に成功した
/// ときだけ[`note_direct_actuation_posted`]を呼ぶこと。
pub(crate) fn next_direct_actuation_nonce() -> u32 {
    // 初回呼び出し(カウンタがまだ未シードの0)だけ、現在時刻由来の値でシードし直す。
    // 失敗(既に他のスレッドがシード済み/既に送信済み)は無視して通常の増分へ進む——
    // 0以外の値を返すという契約には影響しない。
    let seed = (current_tick_ms() as u32) | 1;
    let _ = HOOK_STATE.direct_actuation_nonce_counter.compare_exchange(
        0,
        seed,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
    loop {
        let n = HOOK_STATE
            .direct_actuation_nonce_counter
            .fetch_add(1, Ordering::Relaxed);
        if n != 0 {
            return n;
        }
    }
}

/// Opusレビュー`opus-review-step2to6` round3 R3-4: `next_direct_actuation_nonce()`が
/// 発行したnonceで、実際に`PostMessageW`が`Ok`を返した(= 送信できた)ときだけ呼ぶこと。
/// 「送ったnonce」という`last_issued_direct_actuation_nonce()`の名前の意味を保つため、
/// 発行(nonceを払い出す)と送信成功の記録を分離した——以前は`next_direct_actuation_nonce()`
/// 自身がこれを記録しており、`PostMessageW`が`Err`を返した場合でも「送った」と記録されていた
/// (現状では遮断解除判定〈`clear_mozc_direct_circuit_broken_if_alive`〉はまだ送っていない
/// nonceにackが来ることがないため実害は無かったが、将来の誤用を防ぐため分離する)。
pub(crate) fn note_direct_actuation_posted(nonce: u32) {
    HOOK_STATE
        .last_issued_direct_actuation_nonce
        .store(nonce, Ordering::Relaxed);
    HOOK_STATE
        .last_issued_direct_actuation_nonce_tick_ms
        .store(current_tick_ms(), Ordering::Relaxed);
}

/// Opusレビュー`opus-review-step2to6` round2 R2-3: 最後に`next_direct_actuation_nonce()`が
/// 発行したnonce(`0` = まだ発行していない)。forkから読んだackの`last_cmd_nonce`がこの値と
/// 一致するなら、direct actuationの経路(メッセージ名・ワイヤーフォーマット)が実際に
/// forkまで届いて応答を返したという「生きている証拠」になる——結果(`Applied`/`Rejected`)を
/// 問わない。`own_send`(単一スロット、`classify_own_request`に消費されると消える)とは別に
/// 持つ必要がある: cap超過でプロセス全体の回路遮断(`WindowsPlatform::
/// mozc_direct_circuit_broken`)が立った後、`own_send`はすでに消えているが、それより後に
/// 届いた本物のackをまだ「生きている証拠」として検出できるようにするため。
#[must_use]
pub(crate) fn last_issued_direct_actuation_nonce() -> u32 {
    HOOK_STATE
        .last_issued_direct_actuation_nonce
        .load(Ordering::Relaxed)
}

/// Opusレビュー`opus-review-step2to6` round2 R2-9(L3): `last_issued_direct_actuation_nonce()`
/// を発行した時点の`current_tick_ms()`。呼び出し元は、ackの`last_cmd_nonce`がこの関数と
/// 対になる`last_issued_direct_actuation_nonce()`と一致する場合に限り、この値を送信時刻として
/// latencyを計算してよい(一致しないnonceの送信時刻はこの単一スロットには残っていない)。
#[must_use]
pub(crate) fn last_issued_direct_actuation_nonce_tick_ms() -> u64 {
    HOOK_STATE
        .last_issued_direct_actuation_nonce_tick_ms
        .load(Ordering::Relaxed)
}

fn hook_tid_reset() {
    HOOK_STATE.hook_tid_init_slot.store(0, Ordering::SeqCst);
}
fn hook_tid_set(tid: u32) {
    HOOK_STATE.hook_tid_init_slot.store(tid, Ordering::Release);
}
fn hook_tid_fail() {
    HOOK_STATE
        .hook_tid_init_slot
        .store(u32::MAX, Ordering::Release);
}
fn hook_tid_poll() -> u32 {
    HOOK_STATE.hook_tid_init_slot.load(Ordering::Acquire)
}

/// 物理 VK が押下中かを返す。SendInput では更新されないため信頼できる物理状態。
#[must_use]
pub fn is_physical_key_down(vk: VkCode) -> bool {
    HOOK_STATE
        .physical_key_state
        .get(vk.0 as usize)
        .is_some_and(|s| s.load(Ordering::Relaxed))
}

/// 物理 VK の押下経過時間（ms）。押下されていなければ `None`。
#[must_use]
pub fn physical_key_held_ms(vk: VkCode) -> Option<u64> {
    let down_at = HOOK_STATE
        .physical_key_down_at_ms
        .get(vk.0 as usize)?
        .load(Ordering::Relaxed);
    (down_at != 0).then(|| current_tick_ms().saturating_sub(down_at))
}

/// Win キー（左右どちらか）が「新鮮に」押下中かを返す。
///
/// `is_physical_key_down(VK_LWIN/VK_RWIN)` の単純な OR ではなく、
/// `tuning::WIN_KEY_HELD_STALE_MS` 以上「押されたまま」の値は stale として
/// 無視する（2026-08-06 実機: Win キー押下で検索UIが開いた際に KeyUp が
/// `WH_KEYBOARD_LL` フックチェーンの前段で消費され awase に届かず、
/// `HOOK_STATE.physical_key_state` が恒久的に「押されたまま」スタックし、以後
/// `VK_IME_ON`/`VK_IME_OFF` の実送信が `win_key_held()` により無期限に
/// スキップされ続けた不具合の対策。原因の確度は「推測」— `WH_KEYBOARD_LL`
/// 自体は他キーには正常に応答していたため全面停止ではなく、Win キー固有の
/// 経路でのみ KeyUp が失われたと考えられる）。
///
/// `tsf/send.rs::send_eager_warmup_vk_pair`(ADR-212 P4 で撤去済み) と `ime.rs::send_ime_mode_key`
/// の両方が使う唯一の判定点（旧実装は各所で `is_physical_key_down` の OR を
/// 個別に重複記述していた）。
#[must_use]
pub fn win_key_held() -> bool {
    use crate::state::win_key_guard::is_held_fresh;
    use crate::vk::{VK_LWIN, VK_RWIN};
    is_held_fresh(
        physical_key_held_ms(VK_LWIN),
        crate::tuning::WIN_KEY_HELD_STALE_MS,
    ) || is_held_fresh(
        physical_key_held_ms(VK_RWIN),
        crate::tuning::WIN_KEY_HELD_STALE_MS,
    )
}

/// Alt キー（左右どちらか）が「新鮮に」押下中かを返す（BUG-62）。
///
/// `win_key_held()` と全く同型の対策（`is_held_fresh` を共有し、判定点も
/// 同じ関数として集約）。BUG-48 が Win キーで踏んだ「KeyUp が
/// `WH_KEYBOARD_LL` フックチェーンの前段で消費され awase に届かず
/// `HOOK_STATE.physical_key_state` が恒久的に「押されたまま」スタックする」不具合は、
/// メカニズム自体が Win キー固有ではなく「何らかの OS/シェル側 UI が
/// 一瞬でもキーイベントを横取りする」一般的なリスクである。BUG-62（Alt+かな
/// swallow）実装後、ユーザーから「Alt down はあるが Alt up が（ログにすら）
/// 一切出ない不具合があるのでは」という指摘があり、これは正にログに残らない
/// 種類の不具合（フックの前段で消費されるため）で、報告時点では実機ログでの
/// 直接確認ができない。BUG-48 と同じ防御を先回りで適用する:
/// **これ自体は BUG-62 の Alt 押下判定（かなキー swallow の可否）が、Alt が
/// 本当にスタックした場合に恒久的に true を返し続け、以後の単独「かな」
/// キー（IME ON）まで誤って swallow してしまう二次被害を防ぐ目的もある。**
///
/// `WIN_KEY_HELD_STALE_MS` をそのまま再利用する（新規タイミング定数は実測
/// 無しに追加しない、`.claude/rules/tuning-constants.md`）。この値自体は
/// Win キー固有の実測ではなく「人間のチョード操作は通常数百ms 以内に完了する」
/// という定性的推論に基づく暫定値であり、対象キーを問わず適用可能な性質の
/// ものと判断した。
#[must_use]
pub fn alt_key_held() -> bool {
    use crate::state::win_key_guard::is_held_fresh;
    use crate::vk::{VK_LMENU, VK_MENU, VK_RMENU};
    is_held_fresh(
        physical_key_held_ms(VK_MENU),
        crate::tuning::WIN_KEY_HELD_STALE_MS,
    ) || is_held_fresh(
        physical_key_held_ms(VK_LMENU),
        crate::tuning::WIN_KEY_HELD_STALE_MS,
    ) || is_held_fresh(
        physical_key_held_ms(VK_RMENU),
        crate::tuning::WIN_KEY_HELD_STALE_MS,
    )
}

/// 合成 IME モードキー（`VK_DBE_*`/`VK_KANJI` 等）を注入してよいかの
/// Win/Alt ガード。`false` の場合、呼び出し元は注入をスキップすべき。
///
/// Win: Win 押下中に送ると Win+VK として届き、Win↑ 時にスタートメニューが
/// 開く（`tsf/send.rs::send_eager_warmup_vk_pair`(ADR-212 P4 で撤去済み) と同じ判定点）。
///
/// Alt: Alt 押下中に合成 `VK_DBE_HIRAGANA` 等を送ると MS-IME の
/// 「Alt+かな」ローマ字⇔JISかな直接入力切替ショートカット（BUG-61/62）と
/// 同様に解釈され、実際に JIS かな直接入力へ切り替わることを実機診断で
/// 確認済み（2026-08-17）。この危険はGJI/MS-IMEを問わず同じOSレベルの
/// ショートカット解釈に起因するため、IME種別を問わず適用する
/// （`kp_restore_kana_from_half_width`のMS-IME分岐と
/// `Output::send_gji_half_width_alnum_toggle`のGJI分岐、両方がこの
/// 判定点を共有する）。
#[must_use]
pub fn ime_mode_key_injection_blocked_by_modifier() -> bool {
    win_key_held() || alt_key_held()
}

/// Alt が押下中に、Alt が「何も修飾しなかった」ように見える形でキーを丸ごと
/// swallow するときに呼ぶ（BUG-62 追補2・3）。
///
/// Windows は Alt を単独で離すとシステムメニュー（`SC_KEYMENU`、アクセラレータ
/// 探索モード）を起動する仕様があり、これが起きると以後の入力がメニュー
/// ナビゲーションとして食われる（AutoHotkey の `#MenuMaskKey` と同じ問題設定）。
/// ダミーの Ctrl down+up を自己注入し、OS に「Alt は何かを修飾した」と認識させて
/// `SC_KEYMENU` の発火を防ぐ（AutoHotkey の既定マスクキーと同じ選択: Ctrl は
/// 可視の副作用を持たない）。呼び出し元は対象キーの KeyDown 時点で1回だけ
/// 呼ぶこと（KeyUp 側での重複注入は不要）。dwExtraInfo は `INJECTED_MARKER` —
/// 自己注入として hook 冒頭の `is_self_injected` で弾かれ、エンジンには渡らない。
fn inject_alt_menu_mask() {
    let mask_inputs = [
        crate::tsf::output::make_key_input_ex(crate::vk::VK_CONTROL, false, INJECTED_MARKER),
        crate::tsf::output::make_key_input_ex(crate::vk::VK_CONTROL, true, INJECTED_MARKER),
    ];
    let sent = crate::win32::send_input_safe(&mask_inputs);
    tracing::info!("[hook] inject_alt_menu_mask: ダミー Ctrl down+up 注入 sent={sent}/2");
}

/// `HOOK_STATE.physical_key_state` / `HOOK_STATE.physical_key_down_at_ms` を全 VK ぶん強制的に「離した」状態へ戻す。
///
/// セッションロック中（Secure Desktop 遷移中）は `WH_KEYBOARD_LL` フックにイベントが
/// 一切届かないため、ロックの瞬間に押されていた物理キーの KeyUp が失われ得る。
/// `HOOK_STATE.physical_key_state` は OR 演算で左右を合成する（`observer::focus_observer::read_os_modifiers`）
/// ため、片側が stuck するだけで `mods.shift`/`mods.ctrl` が恒久的に `true` になる
/// （2026-07-09 実機で確認、右 Shift の KeyUp 消失が原因）。
///
/// アンロック時点では OS 側の実際の物理キーはどれも「離されている」と仮定してよい
/// （ロック中ずっと押しっぱなしということはまず無い）ため、全スロットを無条件でクリアする。
///
/// `panic_reset()`（`send_all_modifier_key_ups()` は自己注入 SendInput のため
/// `is_self_injected` フィルタで弾かれ `HOOK_STATE.physical_key_state` を更新できない、ADR-054 由来の
/// 隙間）と `WM_WTSSESSION_CHANGE` の `WTS_SESSION_UNLOCK` から呼ぶ。
pub fn reset_physical_key_state() {
    for slot in &HOOK_STATE.physical_key_state {
        slot.store(false, Ordering::Relaxed);
    }
    for slot in &HOOK_STATE.physical_key_down_at_ms {
        slot.store(0, Ordering::Relaxed);
    }
    for slot in &HOOK_STATE.physical_down_vk_by_identity {
        slot.store(0, Ordering::Relaxed);
    }
    HOOK_STATE.left_thumb_down_at_us.store(0, Ordering::Relaxed);
    HOOK_STATE
        .right_thumb_down_at_us
        .store(0, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE.right_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE
        .alt_l_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE
        .alt_r_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE.alt_l_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE.alt_r_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE.foreign_ctrl.clear();
    tracing::info!("[hook] PHYSICAL_KEY_STATE をリセット（全 VK を解放状態に）");
}

/// `disable_apps` へ出入りする際にフックローカルなラッチを後始末する（BUG-78 対策）。
///
/// `reset_physical_key_state()`（全 256 VK を無条件クリア）とは意図的に別系統にする。
/// フォーカス遷移は高頻度に起きるため、無条件の全クリアを持ち込むと Alt+Tab で
/// 無効アプリへ出入りする瞬間（Alt が物理押下中であることが多い）に
/// `alt_key_held()` を偽らせ、BUG-62 の「Alt+かな で JIS かな直接入力へ不可逆に
/// 切り替わる」保護を無効化中でなくても壊しかねない（設計段階の premortem で
/// 指摘され、この分離に至った）。
///
/// - Enter/Leave 共通: Alt なりすまし・チョード関連の一時ラッチのみを force-false
///   する。`HOOK_STATE.alt_l_was_down`/`alt_r_was_down`・
///   `HOOK_STATE.alt_l_impersonating`/`alt_r_impersonating`・`HOOK_STATE.ctrl_consumed_since_down`・
///   親指キー押下タイムスタンプが対象。**`HOOK_STATE.physical_key_state`（Alt/Win を含む）
///   本体には一切触れない。**
///   無効アプリに入った瞬間に pending だったチョードは呼び出し元
///   （`runtime/focus_tracking.rs`）が engine 側の flush で別途処理する。
/// - Leave のみ追加: `HOOK_STATE.physical_key_state`/`HOOK_STATE.physical_key_down_at_ms` のうち
///   Ctrl/Shift の 6 スロット（`VK_CONTROL`/`VK_LCONTROL`/`VK_RCONTROL`/
///   `VK_SHIFT`/`VK_LSHIFT`/`VK_RSHIFT`）だけを force-false する。無効化対象
///   アプリ（既定で mstsc.exe）滞在中は KeyUp がフックに届かず Ctrl/Shift が
///   スタックする既知問題（`docs/known-bugs.md` BUG-78）への対策。
///   **Alt/Win は対象外**（Alt+Tab の最悪ケースを避けるため）。Ctrl/Shift は
///   Alt+Tab 中に押されていることが稀なうえ、誤ってクリアしても次の物理
///   KeyDown/KeyUp で自己修復する安全側の誤りである（stuck-true は BUG-48 型の
///   恒久障害を生む危険側だが、stuck-false はそうならない）。
pub(crate) fn clear_hook_latches_for_app_disable(
    edge: crate::state::app_suppression::SuppressionEdge,
) {
    use crate::state::app_suppression::SuppressionEdge;
    use crate::vk::{VK_CONTROL, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT, VK_SHIFT};

    if matches!(edge, SuppressionEdge::None) {
        return;
    }

    HOOK_STATE.alt_l_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE.alt_r_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE
        .alt_l_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE
        .alt_r_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE
        .ctrl_consumed_since_down
        .store(false, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_at_us.store(0, Ordering::Relaxed);
    HOOK_STATE
        .right_thumb_down_at_us
        .store(0, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE.right_thumb_down_scan.store(0, Ordering::Relaxed);

    if matches!(edge, SuppressionEdge::Leave) {
        HOOK_STATE.foreign_ctrl.clear();
        for vk in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_SHIFT,
            VK_LSHIFT,
            VK_RSHIFT,
        ] {
            if let Some(slot) = HOOK_STATE.physical_key_state.get(vk.0 as usize) {
                slot.store(false, Ordering::Relaxed);
            }
            if let Some(slot) = HOOK_STATE.physical_key_down_at_ms.get(vk.0 as usize) {
                slot.store(0, Ordering::Relaxed);
            }
        }
        tracing::info!(
            "[app-disable] Leave: Ctrl/Shift の PHYSICAL_KEY_STATE をクリア（BUG-78対策）"
        );
    }
    tracing::info!("[app-disable] {edge:?}: hook latches をクリア");
}

/// issue #165 自己修復（hook watchdog reinstall）専用のラッチ後始末
/// （opus round2 M2）。
///
/// `clear_hook_latches_for_app_disable`の`Leave`分岐と**意図的に同じ内容を
/// 独立に持つ**（呼び出し元の意味的な文脈が異なるため共有しない——上の
/// 関数のdocが言う「フォーカス遷移は高頻度」という前提はこちらには
/// 当てはまらず、逆に「この関数の本体は"BUG-78対策としてCtrl/Shiftのみ
/// 対象にする"という契約を"disable_apps文脈"専用に固定している」ことを
/// `tests/architecture_guard.rs::app_disable_leave_edge_clears_only_ctrl_and_shift_not_alt_or_win`
/// が関数本体を直接スキャンして保証しているため、共有ヘルパーへ抽出すると
/// そのガードテストの意味が失われる）。
///
/// 旧実装は`reset_physical_key_state()`（全256 VKを無条件クリア）を
/// 「`WTS_SESSION_UNLOCK`と同型の前提（ロック中ずっと押しっぱなしということは
/// まず無い）」を根拠に流用していたが、その前提は誤りだった。3秒周期の
/// watchdogでは、Reinstallの大半（M1）が「打鍵→マウスのみ5秒」という
/// **誤検知**であり、そのときフックは正常に全てを見ていたので
/// `PHYSICAL_KEY_STATE`は正しい。それを無条件で false 上書きすると、
/// 「Ctrlを押したままCtrl+クリックで複数選択→5秒超の誤検知Reinstall→
/// 物理的に押されたままのCtrlがstate上はfalseに→Ctrl+Cがローマ字文字として
/// 処理されアプリのショートカットと合成される」という新しい事故を生む。
/// こちらは**カナリアで本物の starvation と確認できたとき**だけ呼ぶ
/// （`runtime/mod.rs::reinstall_keyboard_hook_for_watchdog`参照）。
pub(crate) fn clear_hook_latches_for_watchdog_reinstall() {
    use crate::vk::{VK_CONTROL, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT, VK_SHIFT};

    HOOK_STATE.alt_l_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE.alt_r_was_down.store(false, Ordering::Relaxed);
    HOOK_STATE
        .alt_l_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE
        .alt_r_impersonating
        .store(false, Ordering::Relaxed);
    HOOK_STATE
        .ctrl_consumed_since_down
        .store(false, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_at_us.store(0, Ordering::Relaxed);
    HOOK_STATE
        .right_thumb_down_at_us
        .store(0, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE.right_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE.foreign_ctrl.clear();

    for vk in [
        VK_CONTROL,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_SHIFT,
        VK_LSHIFT,
        VK_RSHIFT,
    ] {
        if let Some(slot) = HOOK_STATE.physical_key_state.get(vk.0 as usize) {
            slot.store(false, Ordering::Relaxed);
        }
        if let Some(slot) = HOOK_STATE.physical_key_down_at_ms.get(vk.0 as usize) {
            slot.store(0, Ordering::Relaxed);
        }
    }
    tracing::info!(
        "[hook-watchdog] 再インストール後: Ctrl/Shift の PHYSICAL_KEY_STATE を\
         クリア（BUG-78型のKeyUp消失スタック対策、issue #165）"
    );
}

/// 直近の物理 Ctrl 押下以降に他の VK KeyDown を観測したか返す。
#[must_use]
pub fn ctrl_consumed_since_down() -> bool {
    HOOK_STATE.ctrl_consumed_since_down.load(Ordering::Relaxed)
}

fn cached_hook_config() -> HookConfig {
    let (left_thumb_vk, right_thumb_vk) = thumb_vk_codes();
    let keyboard_model = if HOOK_STATE
        .cached_keyboard_model_is_us
        .load(Ordering::Acquire)
    {
        awase::scanmap::KeyboardModel::Us
    } else {
        awase::scanmap::KeyboardModel::Jis
    };
    HookConfig {
        left_thumb_vk,
        right_thumb_vk,
        keyboard_model,
        left_alt_impersonates_thumb_key: HOOK_STATE
            .cached_left_alt_impersonation_enabled
            .load(Ordering::Acquire),
        right_alt_impersonates_thumb_key: HOOK_STATE
            .cached_right_alt_impersonation_enabled
            .load(Ordering::Acquire),
    }
}

/// 現在キャッシュされている左右親指キーの VK コードを返す。
///
/// `cached_hook_config()` もこの関数を経由する（`HOOK_STATE.cached_thumb_vks` の
/// bit-unpack ロジックを1箇所に集約——ADR-114 実装レビュー指摘: 独立した
/// 2つの unpack サイトがあると、pack 形式を変える際に片方だけ更新漏れが
/// 起きても検知できない）。
///
/// `[[keymap]]` の禁止 VK チェック（`KeymapTable::new`）が
/// `resolve_thumb_key(...)` の if-let スコープに依存せず親指 vk を取得できる
/// ようにするために ADR-114 T1b/T7 で公開した——`resolve_thumb_key` が失敗した
/// 設定（"Invalid thumb key names" 警告）では新しい親指 vk が確定しないが、
/// この関数は前回成功した値（bootstrap または直近の成功した reload）を
/// 引き続き返すため、reload 経路がブロックされない。
#[must_use]
pub fn thumb_vk_codes() -> (VkCode, VkCode) {
    let packed = HOOK_STATE.cached_thumb_vks.load(Ordering::Acquire);
    (VkCode((packed >> 16) as u16), VkCode(packed as u16))
}

/// 親指キー VK コードを設定する（config 読み込み後に呼ぶ）
pub fn set_thumb_vk_codes(left: VkCode, right: VkCode) {
    HOOK_STATE.cached_thumb_vks.store(
        (u32::from(left.0) << 16) | u32::from(right.0),
        Ordering::Release,
    );
    HOOK_STATE.left_thumb_down_at_us.store(0, Ordering::Relaxed);
    HOOK_STATE
        .right_thumb_down_at_us
        .store(0, Ordering::Relaxed);
    HOOK_STATE.left_thumb_down_scan.store(0, Ordering::Relaxed);
    HOOK_STATE.right_thumb_down_scan.store(0, Ordering::Relaxed);
}

/// 現在押下中の左右親指キーの KeyDown 時刻（µs）を返す。
#[must_use]
pub fn thumb_down_timestamps() -> (Option<Timestamp>, Option<Timestamp>) {
    let to_option = |value| (value != 0).then_some(value);
    (
        to_option(HOOK_STATE.left_thumb_down_at_us.load(Ordering::Relaxed)),
        to_option(HOOK_STATE.right_thumb_down_at_us.load(Ordering::Relaxed)),
    )
}

/// キーボードモデル（JIS/US）を設定する（config 読み込み後に呼ぶ）
pub fn set_keyboard_model(model: awase::scanmap::KeyboardModel) {
    HOOK_STATE.cached_keyboard_model_is_us.store(
        model == awase::scanmap::KeyboardModel::Us,
        Ordering::Release,
    );
}

/// Alt なりすましの ON/OFF を設定する（config 読み込み後に呼ぶ）。左右は独立。
pub fn set_alt_impersonation_enabled(left: bool, right: bool) {
    HOOK_STATE
        .cached_left_alt_impersonation_enabled
        .store(left, Ordering::Release);
    HOOK_STATE
        .cached_right_alt_impersonation_enabled
        .store(right, Ordering::Release);
}

/// エンジンの実効有効状態を設定する（`UiEffect::EngineStateChanged` 処理箇所から呼ぶ）。
/// Alt なりすましの発動条件（エンジン ON 時のみ発動）に使う。
pub fn set_engine_enabled(enabled: bool) {
    HOOK_STATE
        .cached_engine_enabled
        .store(enabled, Ordering::Release);
}

/// 現在フォーカス中のアプリが `disable_apps` にマッチしているかを設定する
/// （`runtime/focus_tracking.rs` のフォーカス変更処理から呼ぶ）。
pub fn set_focus_app_disabled(disabled: bool) {
    HOOK_STATE
        .focus_app_disabled
        .store(disabled, Ordering::Release);
}

/// 現在フォーカス中のアプリで awase が無効化されているか（`disable_apps` にマッチ）。
/// 半角英数トグルの戻り待ちの復元（ADR-245）が、無効化された窓では復元しないために読む。
#[must_use]
pub fn is_focus_app_disabled() -> bool {
    HOOK_STATE.focus_app_disabled.load(Ordering::Acquire)
}

/// `GeneralConfig::swallow_alt_kana_input_method_switch` を設定する（config 読み込み後に呼ぶ）。
pub fn set_swallow_alt_kana_mode_switch(enabled: bool) {
    HOOK_STATE
        .cached_swallow_alt_kana_mode_switch
        .store(enabled, Ordering::Release);
}

/// Alt なりすましが現在発動中か（Left/Right いずれか）。
///
/// `InputContext::modifiers`/`RawKeyEvent::modifier_snapshot` を構築する全ての
/// 箇所（`hook.rs` 自身・`runtime/mod.rs::build_ctx`・
/// `runtime/message_handlers.rs` のタイマーハンドラ）で、この値が `true` の間は
/// `modifiers.alt` を強制的に `false` にすること。
///
/// 背景（2026-07-19 実機で発覚）: `apply_alt_impersonation` で vk を書き換えても、
/// `crate::observer::focus_observer::read_os_modifiers()` は `GetAsyncKeyState` で
/// 「本物の Alt が物理的に押されているか」を vk と無関係に直接読むため、
/// なりすまし中も `modifiers.alt` は true のままになる。core engine の
/// `bypass_reason()` は `ev.key_class`（vk 由来、なりすまし後は正しく LeftThumb 等に
/// 分類される）とは**別に** `self.phys.modifiers.is_os_modifier_held()`
/// （ctrl||alt||win）を見て無条件に bypass するため、vk の書き換えだけでは
/// 常に `BypassReason::OsModifierHeld` でチョード判定に一切入らず素通しされ、
/// 「ローマ字入力のような挙動になる」不具合の直接原因になっていた。
#[must_use]
pub fn is_alt_impersonation_active() -> bool {
    HOOK_STATE.alt_l_impersonating.load(Ordering::Relaxed)
        || HOOK_STATE.alt_r_impersonating.load(Ordering::Relaxed)
}

/// overflow ラッチ中（HOOK_KEYS の resync 待ち）にキーを OS へ渡す/飲み込む
/// かの判定を1箇所に集約する（コードレビュー指摘5）。以前は overflow ラッチの
/// 早期return分岐と `ProduceResult::Overflow` の match アームにほぼ同一の
/// ロジックが重複していた。
///
/// Alt なりすまし発動中は `CallNextHookEx` に本物の `KBDLLHOOKSTRUCT`（本物の
/// Alt）が渡ってしまい、Alt 単独タップとしてシステムメニューが起動しうる
/// ため、この場合のみ飲み込む（`LRESULT(1)`）。それ以外は OS へパススルーする。
///
/// `CallNextHookEx`の第1引数（hHook）はWindows 95以降無視される後方互換
/// パラメータのため`None`を渡す（opus round2 M6、`hook.rs::hook_callback`の
/// 呼び出し元参照）。
fn passthrough_or_swallow_for_impersonation(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if is_alt_impersonation_active() {
        LRESULT(1)
    } else {
        unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
    }
}

/// 現在時刻をミリ秒で返す(実体は [`crate::clock::current_tick_ms`]、ADR-272 段階 A)。
pub use crate::clock::current_tick_ms;

/// OS 全体（他プロセス宛ても含む）で最後にユーザー入力（キー/マウス）があった
/// `GetTickCount()` 時刻（ms）を返す。取得失敗時は `None`。
///
/// issue #165（D&D不可・印刷不能）の「フック落ち」仮説を切り分けるための診断専用
/// 関数（挙動には影響しない、読み取りのみ）。`hook_alive_tick_ms()`（awase 自身の
/// フックコールバックが最後に呼ばれた時刻）と比較することで、「OS には直近入力が
/// 届いているのに awase のフックだけ古いまま」（＝フックにイベントが届いていない
/// 疑い）と「OS 全体が無操作なだけ」（＝単なるアイドル）を区別できる。
/// `TIMER_HOOK_WATCHDOG`（`runtime/message_handlers.rs`）から呼ぶことを想定。
#[must_use]
pub fn os_last_input_tick_ms() -> Option<u64> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).unwrap_or(0),
        dwTime: 0,
    };
    // SAFETY: info はスタック上の有効なバッファで cbSize を正しく設定済み。
    //         GetLastInputInfo はどのスレッドからも呼び出し可能。
    let ok = unsafe { GetLastInputInfo(&raw mut info) };
    ok.as_bool().then_some(u64::from(info.dwTime))
}

/// OS 全体の最終入力からの経過時間（ms）を返す。取得失敗時は `None`。
///
/// `now_tick_ms` は `current_tick_ms()`（`GetTickCount64`、64bit）由来の現在時刻を
/// 呼び出し元から渡す。`os_last_input_tick_ms()` の値は Win32 の
/// `GetLastInputInfo`（`LASTINPUTINFO.dwTime`）が返す `GetTickCount()` 由来の
/// **32bit** 値であるため、64bit の `now_tick_ms` と単純減算すると、稼働約49.7日で
/// `dwTime` が32bit空間で0近辺へ巻き戻った直後に桁あふれで巨大な差分になり、
/// `hook_starved` の判定（`os_idle_ms < 5000`）が以後永久に成立しなくなる
/// （issue #165 自己修復レビュー F6）。両者を32bit空間の `wrapping_sub` で比較する
/// ことで、通常の桁上がり同様に巻き戻りを正しく吸収する（想定する経過時間は
/// 高々数秒のオーダーなので、32bit空間での折り返し境界をまたぐ心配はない）。
///
/// opus round2 m1: 呼び出し元は `now_tick_ms` を `GetLastInputInfo`（この関数内部）
/// より**先に**取得する（`message_handlers.rs`）。その間に新規入力があると
/// `last32` が `now32` よりわずかに（数ms）大きくなり、`wrapping_sub` が
/// 約4.29e9（≒49.7日）という巻き戻り相当の巨大値を返してしまう——本物の
/// 巻き戻りではなく、取得タイミングのズレによる見かけの負数。想定する経過
/// 時間は高々数秒であり、32bit空間の半分（約24.8日）を超える差分が観測される
/// ことはあり得ないため、符号付きとして解釈し負数は0に丸める。
#[must_use]
pub fn os_idle_ms(now_tick_ms: u64) -> Option<u64> {
    let os_last_input = os_last_input_tick_ms()?;
    #[expect(clippy::cast_possible_truncation)] // 下位32bitのみ使う意図的な切り詰め
    let now32 = now_tick_ms as u32;
    // os_last_input は `u64::from(info.dwTime)`（u32 由来）なので u32::MAX を超えない。
    #[expect(clippy::cast_possible_truncation)]
    let last32 = os_last_input as u32;
    #[expect(clippy::cast_possible_wrap)] // 符号付き解釈で「取得順の逆転」を検出するため意図的
    let diff = now32.wrapping_sub(last32) as i32;
    #[expect(clippy::cast_sign_loss)] // 直前で .max(0) 済みのため非負が保証される
    let clamped = diff.max(0) as u32;
    Some(u64::from(clamped))
}

/// フォアグラウンドウィンドウの所有プロセスが昇格（管理者権限）しているかを返す。
///
/// 取得できない場合（`GetForegroundWindow`がNULL、`OpenProcess`/トークン取得失敗等）
/// は `false`（＝昇格していない扱い）を返す——判定できないことを理由に自己修復を
/// 常時スキップしてしまうと watchdog の目的自体が失われるため、安全側ではなく
/// 「わかる範囲でだけガードする」側に倒す。
///
/// issue #165 自己修復レビュー F2: 自分（awase）が非昇格で動作中、フォアグラウンドが
/// 昇格プロセスのときに再インストールしても効果が無い（UIPI）まま同じ判定を
/// 繰り返しうるため、この関数の結果と `!crate::is_elevated()` を組み合わせて
/// 呼び出し元がスキップ判定に使う。
#[must_use]
pub fn foreground_window_is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    // SAFETY: GetForegroundWindow は引数なしで呼べる副作用のない Win32 API。
    //         戻り値が NULL（フォアグラウンドウィンドウ無し）でも安全に扱う。
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return false;
    }
    let pid = crate::focus::classify::get_window_process_id(hwnd);
    if pid == 0 {
        return false;
    }
    // SAFETY: pid は GetWindowThreadProcessId 経由で取得した値。
    //         PROCESS_QUERY_LIMITED_INFORMATION は最小権限（get_process_name と同じ流儀）。
    let Ok(process_handle) =
        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let mut token_handle = HANDLE::default();
    // SAFETY: process_handle は直前の OpenProcess が返した有効なハンドル。
    //         token_handle はスタック上の有効な出力先ポインタ。
    let opened = unsafe { OpenProcessToken(process_handle, TOKEN_QUERY, &raw mut token_handle) };
    // SAFETY: process_handle は1回のみ Close する。
    let _ = unsafe { CloseHandle(process_handle) };
    if let Err(e) = opened {
        // opus round2 M3: 昇格トークンのオブジェクトDACLは既定でAdministrators/SYSTEM
        // にしかアクセスを許さず、medium ILのトークンではAdministrators SIDが
        // deny-onlyになっているため、`OpenProcess`は成功したのに
        // `OpenProcessToken(TOKEN_QUERY)`がACCESS_DENIEDになるケースが広く
        // 報告されている。これは「判定できない」状況ではなく、まさに
        // 「昇格していることの強い証拠」なので、falseではなくtrueを返す
        // （守りたい状況——非昇格awaseが昇格フォアグラウンドを検出する場面
        // ——でこそACCESS_DENIEDになりやすく、これをfalseにすると
        // F2ガードが対象の状況でだけ死にコードになっていた）。
        return e.code() == E_ACCESSDENIED;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned_len: u32 = 0;
    // SAFETY: token_handle は直前の OpenProcessToken が返した有効なハンドル。
    //         elevation はスタック上の有効なバッファで、正しいサイズを渡す。
    let queried = unsafe {
        GetTokenInformation(
            token_handle,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            u32::try_from(size_of::<TOKEN_ELEVATION>()).unwrap_or(0),
            &raw mut returned_len,
        )
    };
    // SAFETY: token_handle は1回のみ Close する。
    let _ = unsafe { CloseHandle(token_handle) };
    queried.is_ok() && elevation.TokenIsElevated != 0
}

/// secure desktop（UAC 昇格プロンプト・ロック画面遷移中等）がアクティブかを返す。
///
/// `OpenInputDesktop` が現在の入力デスクトップを開けない（`Err`を返す）ことを
/// もって secure desktop 中と判定する、広く使われる手法
/// （通常デスクトップ上で動作する非昇格プロセスには secure desktop オブジェクトへの
/// アクセス権が無いため）。
///
/// issue #165 自己修復レビュー F2: secure desktop 中は `WH_KEYBOARD_LL` が
/// そもそもそのデスクトップの入力を観測できない設計上の境界であり、
/// 「フックが握りつぶされている」わけではない。この状態で再インストールしても
/// 意味が無いうえ、ユーザーが機微な操作（UAC 昇格・ロック解除）の最中に不要な
/// フック入れ替えを行う実害の方が大きいためスキップする。
#[must_use]
pub fn is_secure_desktop_active() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS,
    };

    // SAFETY: 引数は全て値渡しの定数/フラグで、ポインタは扱わない。
    unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.map_or(
        true,
        |hdesk| {
            // SAFETY: hdesk は直前の OpenInputDesktop が返した有効なハンドル。
            let _ = unsafe { CloseDesktop(hdesk) };
            false
        },
    )
}

/// `HKCU\Control Panel\Desktop\LowLevelHooksTimeout` の実値（ms）を読む。
/// 未設定/読み取り失敗時は `None`（＝ Windows 既定の 5000ms とみなしてよい）。
///
/// 診断専用（issue #165）。値はプロセス起動後にユーザーが変更しても本関数の
/// 戻り値には反映されない（プロセス生存期間中1回だけ読み、`OnceLock` でキャッシュ
/// する）——低レベルフックのタイムアウト設定はセッション途中で変えるものではなく、
/// 頻繁な再読み込みに見合うコストではないため。
#[must_use]
pub fn low_level_hooks_timeout_ms() -> Option<u32> {
    static CACHE: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let mut buf = [0u16; 32];
        let mut size = u32::try_from(size_of_val(&buf)).unwrap_or(0);
        // SAFETY: HKEY_CURRENT_USER は擬似ハンドル。サブキー・値名は NUL 終端済み
        //         UTF-16 リテラル。buf/size は呼び出し中有効なスタック上のバッファ。
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                windows::core::w!("Control Panel\\Desktop"),
                windows::core::w!("LowLevelHooksTimeout"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut size),
            )
        };
        if result.is_err() {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().parse().ok()
    })
}

std::thread_local! {
    /// このフックスレッドがインストールした自分自身の `HHOOK`。
    ///
    /// opus round2 M6: 旧実装は全フックスレッド共有のグローバル `static
    /// HOOK_HANDLE` を使っていた。issue #165 自己修復（`reinstall_keyboard_hook_for_watchdog`）
    /// で旧フックの `HookGuard::drop`（→ `join()`）が詰まっている間に新しい
    /// フックを先に install すると、共有グローバルは新フックのハンドルに
    /// 上書きされる。その後ようやく旧スレッドの `join()` が完了して旧スレッド
    /// 自身の cleanup コード（下記 `install_hook` 末尾）が走ると、
    /// 「グローバルの現在値」＝新フックのハンドルを誤って `UnhookWindowsHookEx`
    /// してしまい、生きているはずの新フックを外してしまう。各フックスレッドが
    /// 自分の `HHOOK` だけを thread-local に持つことで、この取り違えが
    /// 構造的に起こらなくなる。
    ///
    /// `hook_callback`（`CallNextHookEx`の第1引数）はこの値を読まない——
    /// `hHook` はWindows 95以降 OS 側で無視される後方互換パラメータであり、
    /// `None` を渡してよい（下記 `hook_callback` 参照）。
    static OWN_HOOK_HANDLE: std::cell::Cell<HHOOK> =
        const { std::cell::Cell::new(HHOOK(std::ptr::null_mut())) };

    /// このフックスレッドに`install_hook()`が割り当てた世代番号（M2参照）。
    /// 既定値の`Generation::INITIAL`（内部値0）はどの`install_hook()`呼び出しも
    /// 割り当てない値（[`HOOK_GEN`]は1から払い出しが始まる）なので、スレッド
    /// 開始直後・世代未設定の状態で誤って「現行世代」と一致してしまうことは
    /// ない。
    static MY_HOOK_GEN: std::cell::Cell<crate::state::event_origin::Generation> =
        const { std::cell::Cell::new(crate::state::event_origin::Generation::INITIAL) };
}

/// 直近の`install_hook()`呼び出しが払い出した世代番号（opus round1 M2）。
///
/// `HookGuard::drop`の`join()`は`HOOK_JOIN_TIMEOUT_MS`で有界化されている
/// （タイムアウト時はリークし、[`HOOK_JOIN_LEAKED_THREADS`]が満杯なら
/// join を一切待たずdetachされる）ため、旧フックスレッドが
/// `tracing`の同期I/O等で詰まっている間に新フックのinstallが先に完了する
/// 経路が実在する。その窓では新旧2つの`WH_KEYBOARD_LL`スレッドが同時に
/// 生存し、どちらも`hook_callback`から共有状態（`tick_hook_alive()`・
/// `HOOK_STATE`の各フィールド・`hook_channel::HOOK_KEYS.produce()`＝
/// 単一producer前提のSPSCリング）へ書き込みうる——データ競合。
/// `install_hook()`の呼び出しごとにこの値をインクリメントし、各フック
/// スレッドは自分が受け取った世代（[`MY_HOOK_GEN`]）と比較する
/// （[`is_zombie_hook_thread`]）。一致しない（＝自分より新しいinstallが
/// 既に行われた）場合は`hook_callback`が共有状態に一切触れず
/// `CallNextHookEx`だけ行う「ゾンビ」状態になる——実際に`UnhookWindowsHookEx`
/// されるまでの短い間、フックチェーンには残り続けるが実害は無い。
///
/// PR #349コードレビュー指摘（reuse）: 「単調増加する世代カウンタでstaleな
/// 応答を弾く」という仕組み自体は`CompositionState`/`cold_seq`/`Actuation.attempts`
/// が個別に再実装してきた経緯があり、`state::event_origin::Generation`
/// （ADR-082）がその統合型として既に存在する。生の`AtomicU32`ではなく
/// `Generation`（`AtomicU64`に払い出し値を格納し、比較・取り出しは
/// `Generation`のAPIを介する）を使うことで、この再実装の4例目になることを
/// 避ける。
///
/// opus round2 M2' / PR #349コードレビュー指摘: 判定は[`is_zombie_hook_thread`]
/// を`hook_callback`の複数箇所——(1)冒頭（これから始まるコールバック全体を
/// 早期に弾く）、(2)IME モードキー診断の記録直前、(3)物理キー状態
/// （`physical_key_state`/`physical_key_down_at_ms`）の書き込み直前、(4)
/// 親指ラッチ/Ctrl消費追跡の書き込み直前、(5)`hook_channel::HOOK_KEYS.produce()`
/// の直前——**それぞれ**で呼ぶ。`tracing`の同期I/Oはこの関数の随所
/// （IME診断ログ・VK_KANA/VK_DBE_ROMAN分岐・Alt なりすまし診断）に散在して
/// おり、どこで詰まって世代が進んでも、次に共有状態へ書き込む直前に必ず
/// 再判定することで、(1)だけでは防げない「詰まってから復帰した後の
/// 書き込み」を漏れなく弾く。
static HOOK_GEN: AtomicU64 = AtomicU64::new(0);

/// 現在のフックスレッドが世代不一致（ゾンビ）かどうかを判定する
/// （[`HOOK_GEN`]のdoc参照）。`hook_callback`内の複数箇所から呼ぶための
/// 共通ヘルパー（PR #349コードレビュー指摘、比較ロジックの重複排除）。
#[inline]
fn is_zombie_hook_thread() -> bool {
    MY_HOOK_GEN.get()
        != crate::state::event_origin::Generation::new(HOOK_GEN.load(Ordering::Acquire))
}

/// コールバックの戻り値
#[derive(Debug)]
pub enum CallbackResult {
    /// 元キーを握りつぶす（LRESULT(1)）
    Consumed,
    /// 元キーをそのまま通す
    PassThrough,
}

/// フック解除を保証する RAII ガード
///
/// ドロップ時にフックスレッドへ WM_QUIT を送信し、
/// スレッド終了（および UnhookWindowsHookEx）を待機する。
pub struct HookGuard {
    hook_thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for HookGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookGuard")
            .field("hook_thread_id", &self.hook_thread_id)
            .finish_non_exhaustive()
    }
}

/// `HookGuard::drop`の`join()`待機上限（issue #165自己修復、opus round2 M6
/// fast-follow）。
///
/// フックスレッドは通常 `WM_QUIT` 受信直後（`GetMessageW`が即座に抜ける）に
/// `UnhookWindowsHookEx`して終了するだけで、ミリ秒未満〜数msで完了する見込みだが、
/// `tracing`の同期ファイルI/O（`app/logging.rs`、`Mutex`+`BufWriter`）がAVスキャン・
/// OneDrive同期等でディスク停止に巻き込まれると、コールバック自体がそこで
/// ブロックされうる（M6の実際の詰まり経路）。`WM_TIMER`ハンドラ（issue #165
/// 自己修復の再インストール経路）の中で`join()`するため、無制限待機だと本体の
/// メッセージループ（IME・タイマー・トレイ全て）ごとハングする。
/// `win32_async::run_with_timeout_in`（IMM32/MSAA/UIA等が使う`run_with_timeout`と
/// 同じ有界化パターンだが、専用プールを使う版）で待機を有界化し、超過時は
/// ワーカースレッド（`join()`の呼び出し元）ごと[`HOOK_JOIN_LEAKED_THREADS`]
/// （このモジュール専用の孤児リスト）へリークする。
///
/// opus round2レビュー（PR #349）指摘: 当初はIMM32/MSAA/UIAと共有の既定プール
/// （8枠）を使っていたが、hook_starvedが繰り返し発生する環境（自己修復自体が
/// join timeoutを繰り返す）で共有枠を消費すると、無関係なフォーカス分類の
/// ブロッキング呼び出しまで巻き添えで「タイムアウト」扱いになりうる
/// クロスサブシステム結合になっていた。専用プールに分離し、この結合を断つ。
///
/// フックスレッド自体はその後も生存し続け、`OWN_HOOK_HANDLE`がthread-local化
/// （M6）されているため、いずれ終了して自分のハンドルをUnhookしても新しい
/// フックには一切影響しない。生存中も`HOOK_GEN`/`MY_HOOK_GEN`（opus round1 M2、
/// round2 M2'で`HOOK_KEYS.produce()`直前にも拡張）により`hook_callback`の
/// 各共有状態書き込み箇所が世代不一致を検出すると素通りするだけになるため、
/// 新フックとの二重書き込みは起きない。
const HOOK_JOIN_TIMEOUT_MS: u64 = 500;

/// [`HOOK_JOIN_TIMEOUT_MS`]超過時の孤児スレッドプール（このモジュール専用、
/// IMM32/MSAA/UIA用の既定共有プールとは分離。上記doc参照）。
static HOOK_JOIN_LEAKED_THREADS: crate::win32::LeakedThreadPool =
    crate::win32::LeakedThreadPool::new(4);

impl Drop for HookGuard {
    fn drop(&mut self) {
        // フックスレッドに WM_QUIT を送り、GetMessageW ループを終了させる。
        // フックスレッド側で UnhookWindowsHookEx を実行してから終了する。
        // SAFETY: hook_thread_id はフックスレッドの有効な TID。
        let posted =
            unsafe { PostThreadMessageW(self.hook_thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Err(e) = posted {
            // opus round2 M6: 戻り値を無視すると、キュー満杯等でWM_QUITが
            // 届かず届かないまま無制限joinしてしまう経路があった。失敗時は
            // join を試みずリークする（旧スレッドはいずれタイムアウトで
            // Windowsに外されるか、次のメッセージで自然終了する）。
            tracing::error!(
                "HookGuard::drop: WM_QUIT送信(PostThreadMessageW)失敗 ({e})、\
                 joinをスキップしてリークします"
            );
            self.thread = None;
            return;
        }
        if let Some(thread) = self.thread.take() {
            let joined = crate::win32::run_with_timeout_in(
                &HOOK_JOIN_LEAKED_THREADS,
                std::time::Duration::from_millis(HOOK_JOIN_TIMEOUT_MS),
                move || {
                    let _ = thread.join();
                },
            );
            if joined.is_none() {
                tracing::error!(
                    "HookGuard::drop: フックスレッドの終了待ちが{HOOK_JOIN_TIMEOUT_MS}msを\
                     超過、リークして続行します（旧フックスレッドは生存中、次回GCで回収）"
                );
                return;
            }
        }
        tracing::info!("Keyboard hook uninstalled");
    }
}

/// フックを専用スレッドに登録する。
///
/// スポーンした "awase-hook" スレッドが `SetWindowsHookExW` を完了するまで
/// スピン待機してから返る。返された `HookGuard` を保持している間フックが有効。
/// ドロップ時にフックスレッドを終了させる。
///
/// # Errors
/// スレッドのスポーン失敗、または `SetWindowsHookExW` が失敗した場合。
pub fn install_hook() -> windows::core::Result<HookGuard> {
    // 多重呼び出し対策: スロットをリセット
    hook_tid_reset();
    // opus round1 M2: 世代番号を先に払い出す。以降、これより古い世代の
    // フックスレッド（旧HookGuard::dropのjoinがタイムアウトしてまだ生存中
    // でも）は`hook_callback`内で共有状態に一切触れなくなる
    // （`is_zombie_hook_thread`の呼び出し箇所参照）。
    let my_gen = crate::state::event_origin::Generation::new(
        HOOK_GEN.fetch_add(1, Ordering::AcqRel).wrapping_add(1),
    );

    let thread = std::thread::Builder::new()
        .name("awase-hook".into())
        .spawn(move || {
            let hook_result =
                unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_callback), None, 0) };
            match hook_result {
                Ok(hook) => {
                    OWN_HOOK_HANDLE.set(hook);
                    MY_HOOK_GEN.set(my_gen);
                    let tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
                    hook_tid_set(tid);

                    // 軽量メッセージポンプ（WH_KEYBOARD_LL フック用）
                    let mut msg = MSG::default();
                    loop {
                        // SAFETY: msg は有効なスタック上の MSG。
                        let ret = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
                        if ret.0 <= 0 {
                            break;
                        }
                        // SAFETY: msg は GetMessageW が充填した有効な値。
                        unsafe {
                            DispatchMessageW(&raw const msg);
                        }
                    }

                    // ループ終了（WM_QUIT 受信）: フックを解除
                    // opus round2 M6: 自分がinstallした自分自身のハンドル
                    // （thread-local）だけをUnhookする。共有グローバルの
                    // 「現在値」を読むと、既に次のフックが再インストール
                    // 済みの場合にそちらを誤って外してしまう。
                    let h = OWN_HOOK_HANDLE.get();
                    if !h.0.is_null() {
                        // SAFETY: h は自スレッドが SetWindowsHookExW で取得した
                        //         有効なハンドルで、まだ Unhook していない。
                        let _ = unsafe { UnhookWindowsHookEx(h) };
                        OWN_HOOK_HANDLE.set(HHOOK(std::ptr::null_mut()));
                    }
                    tracing::info!("Keyboard hook thread exiting cleanly");
                }
                Err(e) => {
                    tracing::error!("SetWindowsHookExW failed in hook thread: {e}");
                    // u32::MAX でエラーを通知
                    hook_tid_fail();
                }
            }
        })
        .map_err(|e| {
            tracing::error!("Failed to spawn awase-hook thread: {e}");
            windows::core::Error::from_thread()
        })?;

    // フックスレッドが SetWindowsHookExW を完了するまでスピン待機
    let hook_tid = loop {
        let t = hook_tid_poll();
        if t != 0 {
            break t;
        }
        std::hint::spin_loop();
    };

    if hook_tid == u32::MAX {
        // SetWindowsHookExW がフックスレッド内で失敗
        let _ = thread.join();
        return Err(windows::core::Error::from_thread());
    }

    tracing::info!("Keyboard hook installed in dedicated thread (tid={hook_tid})");
    Ok(HookGuard {
        hook_thread_id: hook_tid,
        thread: Some(thread),
    })
}

#[expect(clippy::too_many_arguments)]
fn build_raw_key_event(
    vk: VkCode,
    scan: ScanCode,
    is_keydown: bool,
    extra_info: usize,
    key_classification: KeyClassification,
    physical_pos: Option<PhysicalPos>,
    modifier_snapshot: awase::engine::ModifierState,
    left_thumb_down_snapshot: Option<Timestamp>,
    right_thumb_down_snapshot: Option<Timestamp>,
    injected: bool,
    was_down: bool,
    press_id: Option<awase::types::PressId>,
    timestamp: Timestamp,
    foreign_ctrl: bool,
    impersonated: bool,
    extended: bool,
) -> RawKeyEvent {
    use crate::vk::VkCodeExt;
    RawKeyEvent {
        vk_code: vk,
        scan_code: scan,
        event_type: if is_keydown {
            KeyEventType::KeyDown
        } else {
            KeyEventType::KeyUp
        },
        extra_info,
        timestamp,
        key_classification,
        physical_pos,
        ime_relevance: classify_ime_relevance(vk),
        modifier_key: vk.classify_modifier(),
        modifier_snapshot,
        left_thumb_down_snapshot,
        right_thumb_down_snapshot,
        injected,
        was_down,
        press_id,
        foreign_ctrl,
        impersonated,
        extended,
    }
}

/// 次の `PressId` を採番する（ADR-208 決定2 D1）。フックスレッドだけが呼ぶ単調増加のカウンタ。
static NEXT_PRESS_ID: AtomicU64 = AtomicU64::new(1);

/// 物理キーを伴わないユーザー操作（トレイ・`general.engine_toggle_hotkey`）の `SetOpen` に載せる `PressId` を採番する
/// （ECRS DD5-03）。キーの押下と同じカウンタなので、`PressLedger` の「1 押下 1 書き込み」と、
/// `explicit_press_applied_pair` による `applied` の未知化（押下に由来する ON を「すでに一致」で省かない）が、
/// そのまま効く。メインスレッドから呼んでよい（カウンタは `AtomicU64`）。
pub(crate) fn allocate_command_press_id() -> awase::types::PressId {
    awase::types::PressId::new(NEXT_PRESS_ID.fetch_add(1, Ordering::Relaxed))
}

/// 非注入の非リピート KeyDown（`awase::types::is_press_start`）にだけ `PressId` を振る。
/// KeyUp・自動リピート・注入イベントは `None`（リピートは従来の `applied` 省略に任せる）。
fn assign_press_id(
    is_keydown: bool,
    injected: bool,
    was_down: bool,
) -> Option<awase::types::PressId> {
    awase::types::is_press_start(is_keydown, injected, was_down)
        .then(|| awase::types::PressId::new(NEXT_PRESS_ID.fetch_add(1, Ordering::Relaxed)))
}

/// テストドライバ（`examples/ime_key_matrix_spike.rs`、`examples/chrome_probe.rs`）が注入するキーの `dwExtraInfo`。
/// ドライバ側はこの定数を参照する（二重定義しない）。
pub const TEST_INJECTION_MARKER: usize = 0x5350_494B;

/// issue #165 自己修復のカナリア（`send_hook_watchdog_canary`）専用マーカー。
/// `INJECTED_MARKER`/`TSF_MARKER`/`IME_KANJI_MARKER`とは別系統: あちらは
/// `is_self_injected`経由で最終的に`CallNextHookEx`でOSへ通すが、カナリアは
/// `hook_callback`冒頭（`tick_hook_alive()`直後）で`LRESULT(1)`により即座に
/// 握りつぶし、OS・エンジンのどちらにも一切渡さない（opus round2レビュー
/// B1(i)推奨）。
const HOOK_WATCHDOG_CANARY_MARKER: usize = 0x4B45_5943;

/// hook watchdog（issue #165 自己修復、opus round2 B1(i)対応）用のカナリア
/// キーを送る。
///
/// 「OS全体では直近入力があるのにawaseのフックだけ古いまま」
/// （`stale_ms>5000 && os_idle_ms<5000`）を検知した tick で、実際に再インストール
/// する前にこの無害な自己注入キーを送り、`state::hook_watchdog::CANARY_CONFIRM_MS`
/// 後に`hook::hook_alive_tick_ms()`が送信時刻より進んだかを確認する
/// （`runtime/mod.rs::confirm_hook_watchdog_canary`）。進んでいれば「マウス操作
/// だけでキー入力が無かった」false positiveと判断でき、進んでいなければ他
/// プロセスのフックが`CallNextHookEx`を呼ばずカナリアごと握りつぶしている
/// ＝本物の hook_starved と確定できる。
///
/// Ctrl down+up を使う（`inject_alt_menu_mask`と同じ、可視の副作用が無いことが
/// 既に実証済みの選択）。**フックが1つも存在しない場合**（`install_hook()`失敗中、
/// opus round2 M5）は、このキーを握りつぶすものが無いため素通りしフォアグラウンド
/// へ届きうる——Ctrlはほぼ全てのアプリで既定の可視効果を持たないため実害は
/// 無視できると判断した。
pub(crate) fn send_hook_watchdog_canary() {
    let canary_inputs = [
        crate::tsf::output::make_key_input_ex(
            crate::vk::VK_CONTROL,
            false,
            HOOK_WATCHDOG_CANARY_MARKER,
        ),
        crate::tsf::output::make_key_input_ex(
            crate::vk::VK_CONTROL,
            true,
            HOOK_WATCHDOG_CANARY_MARKER,
        ),
    ];
    let sent = crate::win32::send_input_safe(&canary_inputs);
    tracing::debug!("[hook-watchdog] カナリア Ctrl down+up 注入 sent={sent}/2");
}

/// `AWASE_TEST_INJECTION=1` が設定されているとき、かつ目印が一致するときだけ true。
/// 環境変数はプロセス生存期間中1回だけ読む。
///
/// **デバッグビルドでのみ有効**。リリースビルドでは常に false（環境変数が設定されても
/// `LLKHF_INJECTED` の判定を迂回しない）。実機E2Eは `cargo build`（デバッグ）の awase を使う。
#[cfg(debug_assertions)]
fn is_test_injection(extra_info: usize) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    extra_info == TEST_INJECTION_MARKER
        && *ENABLED
            .get_or_init(|| std::env::var_os("AWASE_TEST_INJECTION").is_some_and(|v| v == "1"))
}

#[cfg(not(debug_assertions))]
const fn is_test_injection(_extra_info: usize) -> bool {
    false
}

/// 自己注入キーかどうかを判定する（無限ループ防止）。
const fn is_self_injected(extra_info: usize) -> bool {
    extra_info == INJECTED_MARKER
        || extra_info == crate::tsf::output::TSF_MARKER
        || extra_info == crate::tsf::output::IME_KANJI_MARKER
}

fn push_hook_ime_mode_diagnostic(record: crate::journal::HookImeModeDiagnosticRecord) {
    let Ok(mut queue) = HOOK_STATE.ime_mode_diagnostics.lock() else {
        return;
    };
    if queue.len() >= HOOK_IME_MODE_DIAGNOSTIC_CAP {
        queue.pop_front();
    }
    queue.push_back(record);
}

pub(crate) fn drain_hook_ime_mode_diagnostics() -> Vec<crate::journal::HookImeModeDiagnosticRecord>
{
    let Ok(mut queue) = HOOK_STATE.ime_mode_diagnostics.lock() else {
        return Vec::new();
    };
    queue.drain(..).collect()
}

/// WH_KEYBOARD_LL フックコールバック（専用フックスレッド上で動作）
///
/// 全ての物理キーを消費し `PostThreadMessageW` でエンジンスレッドに転送する。
/// 自己注入キー（INJECTED_MARKER 等）は `CallNextHookEx` で OS に通す。
/// RUNTIME には一切触れないため、再入バグが構造的に発生しない。
///
/// # Safety
/// OS から `WH_KEYBOARD_LL` フックコールバックとして呼び出される。
/// フックスレッドの GetMessageW ループ内でのみ呼ばれる。
#[expect(clippy::cognitive_complexity)]
unsafe extern "system" fn hook_callback(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // opus round1 M2 / round2 M2' / PR #349コードレビュー指摘: `HookGuard::drop`の
    // joinがタイムアウトし、旧フックスレッドがまだ生存したまま新フックが
    // installされた「ゾンビ」の場合、自分の世代（`MY_HOOK_GEN`）は既に古い。
    // この間は共有状態に一切触れず、ただ次のフックへ渡すだけにする（`HOOK_GEN`
    // のdoc参照——この関数の他の共有状態書き込み箇所でも同様に再判定する）。
    if is_zombie_hook_thread() {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }

    // ウォッチドッグ用タイムスタンプを更新（自己注入キーも含む全コールバック）
    tick_hook_alive();

    // opus round2 M6: `CallNextHookEx`の第1引数（hHook）はWindows 95以降
    // OS側で無視される後方互換パラメータなので、`None`を渡してよい
    // （厳密な自スレッドのハンドルは`OWN_HOOK_HANDLE`にthread-localで
    // 保持しているが、ここでは不要）。
    if ncode < 0 {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }

    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);

    let mut vk = VkCode(kb.vkCode as u16);
    let scan = ScanCode(kb.scanCode);
    let is_keydown = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let self_injected = is_self_injected(kb.dwExtraInfo);

    // issue #165 自己修復のカナリア（`send_hook_watchdog_canary`）: 自分の
    // フックコールバックが実際に呼ばれるかを確認するためだけの往復信号。
    // `tick_hook_alive()`は関数冒頭で既に実行済みなので、ここでは何も観測・
    // 分類せず即座に握りつぶす（`CallNextHookEx`すら呼ばない——OS/他アプリへ
    // 一切見せない、opus round2 B1(i)）。
    if kb.dwExtraInfo == HOOK_WATCHDOG_CANARY_MARKER {
        return LRESULT(1);
    }

    // テスト専用（実機E2Eの自動化、ADR-186）: 環境変数 `AWASE_TEST_INJECTION=1` のときだけ、
    // テストドライバの目印（`TEST_INJECTION_MARKER`）を付けた注入を物理キーとして扱う。
    // 本番では環境変数が無いため常に従来どおり（`LLKHF_INJECTED` = 注入）。
    let is_injected = (kb.flags.0 & LLKHF_INJECTED) != 0 && !is_test_injection(kb.dwExtraInfo);
    // 診断（Raw Input との突き合わせ用、挙動は変えない）: 注入ではない物理キーのキーダウンの時刻を残す。
    if is_keydown && !is_injected && !self_injected {
        HOOK_STATE
            .hook_physical_key_tick_ms
            .store(current_tick_ms(), Ordering::Relaxed);
    }

    // IME モードキー (VK_KANA/IME_ON/JUNJA/KANJI/IME_OFF/VK_DBE_*) 診断ログ。
    // 「Ctrl+無変換→Ctrl+変換 で IME-OFF Engine-ON になる」報告 (2026-07-06) の切り分け用:
    // 無変換キー (VK_DBE_ALPHANUMERIC=0xF0) の KeyDown が [engine-input] に一度も
    // 現れず KeyUp だけ現れる現象が2回連続で観測された。自己注入として swallow
    // されているのか、そもそもフックに届いていないのかをここで区別する。
    // injected (LLKHF_INJECTED) は BUG-08/BUG-14 の注入元切り分けに必須（BUG-08 発生時は
    // 未記録で特定できなかった）。
    let ime_key_kind = crate::vk::ImeKeyKind::from_vk(vk);
    if ime_key_kind.is_some() {
        let dir = if is_keydown { "down" } else { "up" };
        let now_ms = current_tick_ms();
        let prev_ms = HOOK_STATE
            .last_ime_mode_hook_ms
            .swap(now_ms, Ordering::Relaxed);
        // BUG-113（docs/adr/149-physical-ime-key-activation-defers-forced-set-open.md）
        // の内訳追跡用の恒久診断: 直前に awase 自身が発行した actuation SendInput
        // （`win32::send_input_safe` の `[ime-io] actuation` ログ）から何 us 経過して
        // このフックイベントが届いたかを見える化する。0 は「まだ actuation が
        // 一度も発行されていない」センチネル（`last_actuation_issue_us` の doc
        // 参照）のため `since_actuation_us` は出さない。
        let last_actuation_us = crate::win32::last_actuation_issue_us();
        let since_actuation_us =
            (last_actuation_us != 0).then(|| now_timestamp_us().saturating_sub(last_actuation_us));
        tracing::debug!(
            "[hook] IME-mode vk=0x{:02X} {dir} self_injected={self_injected} injected={is_injected} scan=0x{:X} extra=0x{:X} since_actuation_us={since_actuation_us:?}",
            vk.0, kb.scanCode, kb.dwExtraInfo,
        );
        // PR #349コードレビュー指摘: 直前のログ出力がブロックしうる
        // （`HOOK_GEN`のdoc参照）ため、共有状態（診断キューの`Mutex`）へ
        // 書き込む直前に再判定する。
        if is_zombie_hook_thread() {
            return CallNextHookEx(None, ncode, wparam, lparam);
        }
        push_hook_ime_mode_diagnostic(crate::journal::HookImeModeDiagnosticRecord {
            vk_code: vk.0,
            is_down: is_keydown,
            self_injected,
            injected: is_injected,
            scan: kb.scanCode,
            since_prev_ime_mode_ms: (prev_ms != 0).then_some(now_ms.saturating_sub(prev_ms)),
        });
        crate::win32::post_to_main_thread_quiet(crate::WM_HOOK_IME_MODE_DIAGNOSTIC);
    }

    // 自己注入キー（SendInput with INJECTED_MARKER 等）は OS にそのまま通す
    if self_injected {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }

    // BUG-14 追記 (2026-07-06): ここにあった「foreign-injected IME モードキー全般の
    // swallow」は撤回した。MS-IME × Windows Terminal 実機で、導入直後から一切入力
    // できなくなったため（1 打鍵ごとに foreign-injected VK_KANA down+up ペアが到達
    // = MS-IME 自身の機能的なキー注入で、これを遮断すると IME のモード遷移/かな修飾
    // が壊れる）。foreign-injected IME モードキーは「観測」であって「ユーザー意図」
    // でも「ノイズ」でもない — 遮断ではなく shadow toggle 側で意図として扱わない
    // 方向で対処する（docs/known-bugs.md BUG-14）。VK_KANA のみ従来の BUG-08 swallow
    // を維持する（下のブロック）。
    //
    // HOOK_STATE.physical_key_state はハードウェア由来のイベントのみで更新する。
    // LLKHF_INJECTED 付き（X サーバー・他ツールの synthetic）はスキップし、
    // stuck modifier による汚染を防ぐ。自前の synthetic は上の is_self_injected で既に除外済み。
    // ADR-169: journal の KeyInput auto-repeat 畳み込み判定に使う「このイベント
    // 直前の物理押下状態」。injected イベントはこのビットを更新しない（BUG-90/
    // issue #136 系の foreign-injected 連打を誤って auto-repeat とみなさないよう、
    // 呼び出し側は was_down の値に関わらず injected を常に非畳み込みとして扱う）。
    let mut was_down = false;
    // ADR-249: 記録・期限の比較・`event.timestamp` で同じ時刻を使う(コールバックで1回だけ取る)。
    let callback_ts = now_timestamp();
    // PR #349コードレビュー指摘: 手前のIME診断分岐のログ出力でブロックしうる
    // （未実行の場合でも「このコールバックの直前で詰まった経路があった
    // かもしれない」という前提を各書き込み直前で確認する方が、どの分岐が
    // 詰まりうるかを個別に追跡し続けるより堅牢）ため、`physical_key_state`
    // 書き込み直前でも再判定する。
    if !is_injected && is_zombie_hook_thread() {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }
    if is_injected {
        // ADR-249: 他アプリの注入 Ctrl を別枠に記録する(`physical_key_state` は従来どおり更新しない)。
        // `focus_app_disabled` の早期 return より前。フックコールバック上ではログを出さない。
        if is_keydown {
            HOOK_STATE.foreign_ctrl.on_injected_down(
                vk,
                callback_ts,
                crate::tuning::FOREIGN_CTRL_TTL_MS * 1_000,
            );
        } else {
            HOOK_STATE.foreign_ctrl.on_up(vk);
        }
    }
    if !is_injected {
        if !is_keydown {
            // ADR-249: 同じスロットの物理 Ctrl の Up は、OS の VK ごと1ビットと同じく記録も落とす。
            HOOK_STATE.foreign_ctrl.on_up(vk);
        }
        if let Some(slot) = HOOK_STATE.physical_key_state.get(vk.0 as usize) {
            was_down = slot.swap(is_keydown, Ordering::Relaxed);
        }
        if let Some(slot) = HOOK_STATE.physical_key_down_at_ms.get(vk.0 as usize) {
            // 同一 VK の auto-repeat KeyDown では down_at を上書きしない
            // （長押し判定が常に「直前」へリセットされてしまうため）。
            let new_value = if is_keydown {
                let prev = slot.load(Ordering::Relaxed);
                if prev == 0 {
                    current_tick_ms()
                } else {
                    prev
                }
            } else {
                0
            };
            slot.store(new_value, Ordering::Relaxed);
        }
        // BUG-181: Down/Up で VK が変わる物理キー（`VK_DBE_HIRAGANA` は Down=0xF2・
        // Up=0xF0）では上の VK 単位の枠が Up で落ちず、次の Down が自動リピート扱い
        // （`was_down=true`）になり押下 ID を失う。Down で記録した VK を同じ物理キーの
        // Up で落とす。フックコールバック上ではログを出さない。
        let extended = (kb.flags.0 & LLKHF_EXTENDED) != 0;
        if let Some(i) = crate::vk::physical_identity_slot(scan, extended) {
            if let Some(rec_slot) = HOOK_STATE.physical_down_vk_by_identity.get(i) {
                if is_keydown {
                    if !was_down {
                        rec_slot.store(vk.0, Ordering::Relaxed);
                    }
                } else {
                    let recorded = rec_slot.swap(0, Ordering::Relaxed);
                    if let Some(stale) = crate::vk::stale_down_vk_on_up(VkCode(recorded), vk) {
                        if let Some(s) = HOOK_STATE.physical_key_state.get(stale.0 as usize) {
                            s.store(false, Ordering::Relaxed);
                        }
                        if let Some(s) = HOOK_STATE.physical_key_down_at_ms.get(stale.0 as usize) {
                            s.store(0, Ordering::Relaxed);
                        }
                    }
                }
            }
        }
    }

    // `disable_apps`（既定 mstsc.exe）にマッチするアプリへフォーカス中は、
    // ここで生キーイベントをそのまま OS に通す（awase を丸ごとバイパスする、
    // BUG-78 対策）。`HOOK_STATE.physical_key_state` の更新（上のブロック）より後に置く —
    // 前に置くと無効アプリに入る直前から押していたキーの KeyUp が記録されず、
    // 今回対策したいスタックをこの分岐自体が新規に生んでしまう。
    // VK_KANA/Alt なりすまし等の以降の変換系ロジックより前に置くことで、
    // それらの介入（BUG-08/BUG-61/BUG-62 対策含む）も無効化中は一切効かなくする
    // （ユーザー判断により例外なく無効化する）。
    if HOOK_STATE.focus_app_disabled.load(Ordering::Relaxed) {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }

    // VK_KANA down/up は OS のかなロックをトグルし、GJI/MS-IME がローマ字入力→JISかな
    // 入力に反転して NICOLA の romaji VK 出力が壊滅する（2026-07-06 実機: down→up
    // 135µs〜1ms の合成 VK_KANA ペアが 2 回到達し Windows Terminal が JISかな化。
    // docs/known-bugs.md BUG-08。注入元は BUG-14 調査で LLKHF_INJECTED 付き SendInput
    // と確定、MS-IME/CTF 自身が第一容疑）。
    // - LLKHF_INJECTED 付き（SendInput 由来・awase 自身のマーカーなし）: swallow する。
    // - Alt 押下中の物理押下（BUG-62）: MS-IME の公式ショートカット「Alt+かな
    //   （カタカナ ひらがな ローマ字）キー」は入力方式（ローマ字変換 vs JIS かな
    //   直接入力）そのものを切り替える。BUG-61 の実機調査で、いったん JIS かな側へ
    //   切り替わると `ImmSetConversionStatus`（IMC write）・`VK_DBE_ROMAN` 注入の
    //   どちらでも復旧不能と確定した（Windows にこの入力方式を外部から戻す公式
    //   API が存在しないため）。「通しても後で直せる」という以前の前提が誤りだった
    //   ため、この組み合わせだけは未然に swallow して OS に一切渡さない。
    // - フラグなし・Alt 非押下（物理押下 or ドライバレベル注入）: 従来どおり通すが、
    //   注入元特定のため必ず INFO ログを残す（VK_KANA は稀なキーなのでログコストは
    //   無視できる）。単独の VK_KANA は「IME ON」ショートカットであり、
    //   Alt+VK_KANA（入力方式切替）とは異なる操作のため引き続き通過させる。
    //
    // BUG-62 追補3（2026-08-09、git bisect で特定）: 上記2つの swallow 分岐は
    // いずれも Alt 押下中に発火すると、かな キー自体を OS へ一切渡さないため、
    // OS 視点では「Alt が何も修飾せず単独でタップされた」ことと区別がつかない
    // （Windows は Alt を単独で離すとシステムメニュー `SC_KEYMENU` を起動し、
    // 以後の入力がメニューナビゲーションとして食われる）。foreign-injected 分岐
    // （本ブロックの原型、BUG-08 由来）は Alt の状態を見ずに常時 swallow して
    // いたため、この副作用は BUG-62 で Alt 押下判定を導入するより前から存在した
    // 可能性が高い——ユーザー報告「Alt+かな の後は何も入力できなくなる、以前は
    // 無かった」を `git bisect` で追ったところ、原因はまさにこの分岐を新設した
    // コミット（`b38d67f8`、2026-07-05）に一致した。両分岐に同じマスク対策
    // （`inject_alt_menu_mask`）を適用する。
    if vk == crate::vk::VK_KANA {
        let dir = if is_keydown { "down" } else { "up" };
        let alt_held = alt_key_held();
        if is_injected {
            tracing::info!(
                "[hook] foreign-injected VK_KANA {dir} を swallow\
                 （kana-lock 汚染防止, scan=0x{:X}, extra=0x{:X}, alt_held={alt_held}）",
                kb.scanCode,
                kb.dwExtraInfo,
            );
            if is_keydown && alt_held {
                inject_alt_menu_mask();
            }
            return LRESULT(1);
        }
        if alt_held {
            tracing::info!(
                "[hook] Alt+VK_KANA {dir} を swallow（BUG-62: MS-IME の Alt+かな＝\
                 ローマ字/JISかな入力方式切替ショートカット。BUG-61 で復旧不能と\
                 確定済みのため未然に防ぐ, scan=0x{:X}, extra=0x{:X}）",
                kb.scanCode,
                kb.dwExtraInfo,
            );
            if is_keydown {
                inject_alt_menu_mask();
            }
            return LRESULT(1);
        }
        tracing::info!(
            "[hook] VK_KANA {dir} 到達 (injected=false, scan=0x{:X}, extra=0x{:X}) \
             — かなロックをトグルする可能性 (BUG-08 注入元調査ログ)",
            kb.scanCode,
            kb.dwExtraInfo,
        );
    }

    // BUG-62 追補4（2026-08-09、実機ログで確定）: 追補1〜3 はいずれも VK_KANA
    // (0x15) のみを見ており効果が無かった。実際に物理 Alt+かな を押した際、
    // Windows のキーボードレイアウトドライバは VK_KANA ではなく
    // VK_DBE_ROMAN (0xF5) / VK_DBE_NOROMAN (0xF6) を hook_callback に渡す
    // （ユーザー提供ログで vk=0xF5 up → vk=0xF6 down が Alt 押下中に
    // PassThrough で素通りし、直後に IME の入力方式が実際に切り替わったことを
    // 確認済み）。この2つは BUG-61 の実機調査で「一度切り替わると
    // ImmSetConversionStatus・VK_DBE_ROMAN 注入のどちらでも復旧不能」と
    // 確定済みのキーそのものなので、既定では常に未然に swallow する。
    // VK_KANA 分岐と同じ理由（Alt 押下中に丸ごと swallow すると OS からは
    // 「Alt 単独タップ」に見え SC_KEYMENU が起動しうる）で `inject_alt_menu_mask`
    // を適用する。
    //
    // 追補5（2026-08-09）: JIS かな直接入力を意図的に使いたい（= awase の
    // Engine を OFF にして使う）ユーザー向けに、
    // `GeneralConfig::swallow_alt_kana_input_method_switch` で無効化できる
    // ようにした。既定値は `true`（従来どおり常時 swallow）。
    if (vk == crate::vk::VK_DBE_ROMAN || vk == crate::vk::VK_DBE_NOROMAN)
        && HOOK_STATE
            .cached_swallow_alt_kana_mode_switch
            .load(Ordering::Acquire)
    {
        let dir = if is_keydown { "down" } else { "up" };
        let name = if vk == crate::vk::VK_DBE_ROMAN {
            "VK_DBE_ROMAN"
        } else {
            "VK_DBE_NOROMAN"
        };
        let alt_held = alt_key_held();
        tracing::info!(
            "[hook] {name} {dir} を swallow（BUG-62追補4: Alt+かな の実際のキー\
             コード。BUG-61 で復旧不能と確定済みのため未然に防ぐ, scan=0x{:X}, \
             extra=0x{:X}, alt_held={alt_held}）",
            kb.scanCode,
            kb.dwExtraInfo,
        );
        if is_keydown && alt_held {
            inject_alt_menu_mask();
        }
        return LRESULT(1);
    }

    // HOOK_KEYS の overflow ラッチが立っている間（エンジンスレッドが resync
    // するまで）は、以降の分類・なりすまし処理を一切行わず OS へ直接パス
    // スルーする。バッファ再生とパススルーが1打鍵ごとに交互混在する
    // 順序崩れを防ぐため（指摘2-3）。
    //
    // 上の VK_KANA / VK_DBE_ROMAN / VK_DBE_NOROMAN swallow ガード（BUG-08/61/62
    // 対策、「一度切り替わると復旧不能」と確定済み）より**後**に置く（コード
    // レビュー指摘2）。以前はこのラッチ判定が上記ガードより手前にあったため、
    // overflow ラッチ中はこれらのキーが無条件で OS へ素通りし、ガードが防いで
    // いたはずの復旧不能な破損が起こりえた。overflow は稀にしか起きない上
    // 一時的な状態なので、破損防止ガードを常に優先する。
    if crate::hook_channel::HOOK_KEYS.is_overflow_latched() {
        return passthrough_or_swallow_for_impersonation(ncode, wparam, lparam);
    }

    // CTRL_CONSUMED チェックと classify_key で共用するため先に取得する。
    let config = cached_hook_config();

    // Alt なりすまし: Ctrl 消費追跡・classify_key より前に vk を書き換える。
    // これにより後続の全パイプライン（is_os_modifier_held の bypass 判定含む）が
    // 無変換/変換相当のキーとして扱う。PowerToys 等の OS レベルリマップと同じ効果。
    // vk が Left/Right Alt でない、または両設定とも OFF なら vk はそのまま返る。
    // LLKHF_EXTENDED は vk が汎用 VK_MENU (0x12) で届いた場合の Left/Right 判別に使う
    // （classify_alt_side 参照）。
    let alt_extended = (kb.flags.0 & LLKHF_EXTENDED) != 0;
    if matches!(vk.0, 0x12 | 0xA4 | 0xA5) {
        tracing::debug!(
            "[alt-impersonation] raw vk=0x{:02X} scan=0x{:X} extended={} is_keydown={} \
             left_cfg={} right_cfg={} engine_enabled={}",
            vk.0,
            kb.scanCode,
            alt_extended,
            is_keydown,
            config.left_alt_impersonates_thumb_key,
            config.right_alt_impersonates_thumb_key,
            HOOK_STATE.cached_engine_enabled.load(Ordering::Relaxed),
        );
    }
    let rewritten_vk = apply_alt_impersonation(vk, is_keydown, alt_extended, config);
    // ADR-255: Alt をなりすましで親指キーの vk に書き換えたイベントの印。遅いルール（`ime = "off"`）が、
    // GJI 側で IME が閉じた直後の Alt（`cached_engine_enabled` が古く、なりすましの判断が外れる）を
    // Space にしないために使う。scan code での判定は右 Alt→変換の取りこぼしやリマッパで外れる。
    let impersonated = rewritten_vk != vk;
    if rewritten_vk != vk {
        tracing::debug!(
            "[alt-impersonation] impersonating: vk 0x{:02X} -> 0x{:02X}",
            vk.0,
            rewritten_vk.0
        );
    }
    vk = rewritten_vk;

    // PR #349コードレビュー指摘: ここまでの間（VK_KANA/VK_DBE_ROMAN分岐・
    // Alt なりすまし診断）に複数のログ出力があり、いずれかでブロックしうる。
    // 親指ラッチ（`HOOK_STATE.left/right_thumb_down_*`）を書き込む直前で
    // 再判定する。
    if !is_injected && is_zombie_hook_thread() {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }
    if !is_injected {
        // BUG-132: `VK_DBE_*` を親指キーに割り当てた構成では、Windows が
        // KeyDown と KeyUp で異なる vk を合成する非対称性がある（BUG-131 と
        // 同型、`kb.scanCode` は Down/Up で一致することが実機確認済み）。
        // KeyDown は設定 vk との一致で「これが親指キーの押下か」を判定するが
        // （この向きは非対称の影響を受けない）、KeyUp は vk ではなく
        // scan_code（+拡張ビット）の一致で解除する。
        //
        // 「ラッチ中か・どのキーか」の唯一の真実は `*_thumb_down_scan` の
        // 1 フィールドだけにする（0 = 非ラッチ）。`*_thumb_down_at_us` は
        // 時刻の記録専用で、判定には使わない——2 つの atomic の整合を要求すると、
        // メインスレッドのリセットとフックスレッドの武装が交差したとき
        // 「武装済みだが scan=0」で固着しうるため。
        let identity = crate::vk::thumb_latch_identity(scan, alt_extended);
        // フックコールバック上ではログを出さない（`hook_channel.rs` の不変条件、
        // `architecture_guard::hook_callback_log_call_count_is_pinned`）。
        let mark_down = |at_us: &AtomicU64, down_scan: &AtomicU32| {
            if down_scan.load(Ordering::Relaxed) == 0 && identity.0 != 0 {
                at_us.store(now_timestamp(), Ordering::Relaxed);
                down_scan.store(identity.0, Ordering::Relaxed);
            }
        };
        let clear_if_matching_identity = |at_us: &AtomicU64, down_scan: &AtomicU32| {
            let armed = down_scan.load(Ordering::Relaxed);
            if crate::vk::should_release_thumb_latch(ScanCode(armed), identity) {
                at_us.store(0, Ordering::Relaxed);
                down_scan.store(0, Ordering::Relaxed);
            }
        };
        if is_keydown {
            if vk == config.left_thumb_vk {
                mark_down(
                    &HOOK_STATE.left_thumb_down_at_us,
                    &HOOK_STATE.left_thumb_down_scan,
                );
            }
            if vk == config.right_thumb_vk {
                mark_down(
                    &HOOK_STATE.right_thumb_down_at_us,
                    &HOOK_STATE.right_thumb_down_scan,
                );
            }
        } else {
            clear_if_matching_identity(
                &HOOK_STATE.left_thumb_down_at_us,
                &HOOK_STATE.left_thumb_down_scan,
            );
            clear_if_matching_identity(
                &HOOK_STATE.right_thumb_down_at_us,
                &HOOK_STATE.right_thumb_down_scan,
            );
        }
    }

    // Ctrl consumption tracking
    if crate::vk::is_ctrl_variant(vk) {
        // Ctrl↓/Ctrl↑ どちらでも consumption をリセット（次の Ctrl 押下から再計測）
        HOOK_STATE
            .ctrl_consumed_since_down
            .store(false, Ordering::Relaxed);
    } else if is_keydown {
        let ctrl_held = is_physical_key_down(crate::vk::VK_LCONTROL)
            || is_physical_key_down(crate::vk::VK_RCONTROL);
        if ctrl_held {
            // 親指キー自身は "Ctrl consumed" に含めない。
            // Ctrl+無変換 を直接押したとき(他キーなし) rescue が誤発動しないようにするため。
            if vk != config.left_thumb_vk && vk != config.right_thumb_vk {
                HOOK_STATE
                    .ctrl_consumed_since_down
                    .store(true, Ordering::Relaxed);
            }
        }
    }
    let (key_classification, physical_pos) = classify_key(vk, scan, &config);
    // ADR-129: update_thumb（上記）より後であればよい。capture 時点の値を
    // RawKeyEvent へ埋め込み、drain replay 時のライブ再取得を防ぐ。
    let (left_thumb_down_snapshot, right_thumb_down_snapshot) = thumb_down_timestamps();
    // SAFETY: GetAsyncKeyState はスレッドセーフで任意のスレッドから呼べる。
    let mut modifier_snapshot = crate::observer::focus_observer::read_os_modifiers();
    // ADR-249(BUG-197): 他アプリが注入した Ctrl の期限内記録は、**注入された打鍵の snapshot にだけ**足す。
    // 物理打鍵・`read_os_modifiers`・`HeldModifiers` には影響させない(ADR-054 の stuck を再発させない)。
    let foreign_ctrl = is_injected
        && !modifier_snapshot.ctrl
        && HOOK_STATE
            .foreign_ctrl
            .ctrl_for_injected_key(callback_ts, crate::tuning::FOREIGN_CTRL_TTL_MS * 1_000);
    if foreign_ctrl {
        modifier_snapshot.ctrl = true;
    }
    // Alt 物理押下中またはメニューモード（WM_SYSKEYDOWN コンテキスト）のキーは変換しない
    if kb.flags.0 & LLKHF_ALTDOWN != 0 {
        modifier_snapshot.alt = true;
    }
    // Alt なりすまし中は modifier_snapshot.alt を強制的に false にする
    // （is_alt_impersonation_active の doc 参照。vk 書き換えだけでは不十分だった
    // 実機バグの修正、2026-07-19）。
    if is_alt_impersonation_active() {
        modifier_snapshot.alt = false;
    }
    let event = build_raw_key_event(
        vk,
        scan,
        is_keydown,
        kb.dwExtraInfo,
        key_classification,
        physical_pos,
        modifier_snapshot,
        left_thumb_down_snapshot,
        right_thumb_down_snapshot,
        is_injected,
        was_down,
        assign_press_id(is_keydown, is_injected, was_down),
        callback_ts,
        foreign_ctrl,
        impersonated,
        // BUG-238(issue #943): 再注入で KEYEVENTF_EXTENDEDKEY を付けるため、拡張キーの印を持たせる。
        (kb.flags.0 & LLKHF_EXTENDED) != 0,
    );

    // opus round2 M2': 入口（`hook_callback`冒頭）のガードは、これから
    // 始まるコールバックしか守らない。旧フックスレッドが`tracing`の
    // 同期I/O等でここまでの処理中に詰まり、詰まっている間に世代が進んだ
    // 場合は、この直前まで来ても`produce`する前にもう一度判定する必要が
    // ある——`HOOK_KEYS`は単一producer前提のSPSCリングであり、新旧2つの
    // フックスレッドが同時に`produce`するとデータ競合になる。ここで弾く
    // 場合、既に組み立てた`event`は破棄して通常のパススルーへ委ねる。
    if is_zombie_hook_thread() {
        return CallNextHookEx(None, ncode, wparam, lparam);
    }
    let produce_result = crate::hook_channel::HOOK_KEYS.produce(event);
    crate::hook_channel::request_engine_wake();
    match produce_result {
        // 通常時: 常に消費（engine thread が PassThrough 判定して reinject する）。
        crate::hook_channel::ProduceResult::Accepted => LRESULT(1),
        // overflow時（指摘2-1）: リングに積めなかったキーを黙って消し去るより、
        // OS へそのままパススルーする方が実害が小さい。ただし Alt なりすまし中は
        // 上の overflow ラッチ分岐と同じ理由で飲み込む（dropped 計上のみ）。
        crate::hook_channel::ProduceResult::Overflow => {
            passthrough_or_swallow_for_impersonation(ncode, wparam, lparam)
        }
    }
}

/// 起動時点からの経過マイクロ秒を返す（`Instant` を内部的に使用）。診断用に公開。
#[must_use]
pub fn now_timestamp_us() -> u64 {
    now_timestamp()
}

/// 起動時点からの経過マイクロ秒を返す（`Instant` を内部的に使用）
fn now_timestamp() -> Timestamp {
    use std::sync::OnceLock;
    use std::time::Instant;
    static BASELINE: OnceLock<Instant> = OnceLock::new();
    let baseline = BASELINE.get_or_init(Instant::now);
    baseline.elapsed().as_micros() as u64
}

// alt_impersonation_tests は state::alt_impersonation::tests へ移設した
// （既存5件 + 新規の網羅テーブルテスト2件、ADR-082 決定1実施記録の次の一歩）。

#[cfg(test)]
mod direct_actuation_nonce_tests {
    use super::*;

    /// round2 R2-1/R2-3: `direct_actuation_nonce_counter`の静的初期値が0でないと、
    /// `compare_exchange(0, seed, …)`が一度も成立せず再シードが死ぬ(round1の
    /// M1修正が実際には実行されない回帰、Opusレビューround2で発見)。`hook.rs`はこの
    /// クレートの唯一の呼び出し元(`ime_controller.rs::apply_mozc_direct`)が本物の
    /// Windows HWNDを要求するため他のテストから`next_direct_actuation_nonce()`を呼ぶ
    /// 経路が無く、このテストが本テストバイナリ内で唯一の呼び出し元になる(`HOOK_STATE`は
    /// プロセス全体で1つの`static`なので、他の呼び出し元が無いことがこのテストの
    /// 決定性の前提)——このため、シード確認と`last_issued_direct_actuation_nonce`の
    /// 確認を同じ呼び出し列の中で**1つのテスト**として順番に行う(2つのテストに分けると、
    /// cargo testのデフォルトの並列実行で同じ`static`カウンタへの呼び出しが競合し、
    /// どちらかが「初回呼び出し」の前提を満たせなくなる)。
    #[test]
    fn next_direct_actuation_nonce_seeds_and_tracks_last_issued() {
        let _clock = crate::clock::freeze();
        crate::clock::advance(123_456);
        let expected_seed = (current_tick_ms() as u32) | 1;
        let first = next_direct_actuation_nonce();
        assert_eq!(
            first, expected_seed,
            "初回呼び出しはcurrent_tick_ms()|1からシードされるはず(静的初期値が\
             0でないとcompare_exchangeが成立せずこのシードが効かない、round2 R2-1)"
        );
        // round3 R3-4: 発行(next_direct_actuation_nonce)はまだlast_issuedを更新しない。
        // 本番の呼び出し元(ime_controller.rs::apply_mozc_direct)がPostMessageWの成功
        // (Ok(()))を確認してから`note_direct_actuation_posted`を呼ぶのをここで模する。
        assert_eq!(
            last_issued_direct_actuation_nonce(),
            0,
            "発行だけではlast_issuedは更新されないはず(R3-4、送信成功の記録と分離した)"
        );
        note_direct_actuation_posted(first);
        assert_eq!(last_issued_direct_actuation_nonce(), first);

        let second = next_direct_actuation_nonce();
        assert_eq!(second, expected_seed + 1, "2回目以降は単調増加するだけ");
        assert_eq!(
            last_issued_direct_actuation_nonce(),
            first,
            "発行しただけの第2回はまだlast_issuedに反映されないはず(R3-4)"
        );
        let tick_at_second = current_tick_ms();
        note_direct_actuation_posted(second);
        assert_eq!(last_issued_direct_actuation_nonce(), second);
        assert_eq!(
            last_issued_direct_actuation_nonce_tick_ms(),
            tick_at_second,
            "round2 R2-9: 送信時刻も発行済みnonceと対で更新されるはず"
        );

        // round2 R2-3: own_sendは`classify_own_request`の消費で消えるが、発行済み
        // nonceの記録は独立したフィールドなので影響を受けないはず(cap超過後の回路遮断を
        // 解除する判定が、消費済みのown_sendに頼らず済むようにするための前提)。
        clear_own_send();
        assert_eq!(
            last_issued_direct_actuation_nonce(),
            second,
            "own_sendを消しても発行済みnonceの記録は残るはず(R2-3の前提)"
        );
    }
}
