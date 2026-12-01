// Windows 専用クレート — 非 Windows では純粋モジュールのみコンパイルされる
// unsafe_code の allow はクレート全体ではなく、Win32 FFI を実際に呼ぶ各モジュール
// ファイル側に個別移管した(Task #9)。state/ や tsf/ の FSM 等の純粋ロジック層は
// 引き続き `unsafe_code = "warn"`(ルートCargo.toml)の対象のまま。
#![warn(unused_qualifications)]
// Win32 API の型キャスト (usize → i32 等) は OS の ABI 制約により不可避
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    // hook.rs 内の局所 SingleThreadCell が &self → &mut T を使用（シングルスレッド保証下で安全）
    clippy::mut_from_ref,
    // コールバック型定義が複雑になるのは Win32 API の設計上避けられない
    clippy::type_complexity
)]

//! Windows 固有のプラットフォーム実装クレート。
//!
//! キーボードフック、出力、IME 制御、システムトレイ、フォーカス判定など
//! すべての Win32 API 依存コードを集約する。
//! 非 Windows では `focus/{cache,class_names}`, `scanmap`, `single_thread_cell`, `tuning`,
//! `vk`（`parse_hotkey` のみ windows-gated）などの純粋モジュールのみコンパイルされる。

// ── 純粋モジュール（全プラットフォーム）──────────────────────────────────────────
pub use awase_ime_core::{indicator_evidence, journal, journal_policy, keymap, tuning, vk};
// 不具合報告のペイロードの組み立てなどは OS 非依存の `awase-bug-report` に移した（ADR-274 段階 1）。
// `awase_windows::bug_report` の経路を変えないよう再公開する。
pub use awase_bug_report::bug_report;
// awase.exe のコマンドラインの解釈（純粋。値を持つオプションの区別・トレイの再起動の引数の引き継ぎと引用）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod cli_args;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod clock;
pub mod config_diagnostics;
#[cfg(test)]
mod config_key_resolution_tests;
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod conv_flags;
pub mod focus;
pub mod focus_resync;
pub mod gji_charset_autodetect;
pub mod hook_channel;
pub mod key_effect_io;
#[cfg(test)]
mod key_input_replay_tests;
pub(crate) mod lifetime_counter;
pub mod msime_key_assignment;
// 本番の呼び出し元（`read_legacy_toggle_assignment`/`read_legacy_compat_mode_enabled`）は
// `#[cfg(windows)]` のため、純粋なパース部分は非 Windows では未使用になる（テストは Linux で回す）。
#[cfg_attr(not(windows), allow(dead_code))]
pub mod msime_legacy_keymap;
pub mod probe_rejection_stats;
// Scancode Map（キー入れ替え）の判断・編集モデル・適用は OS 非依存の `awase-scancode` に移した（ADR-274 段階 1）。
// `awase_windows::scancode_*` の経路を変えないよう再公開する。
pub use awase_scancode::{
    scancode_apply, scancode_diagram, scancode_editor, scancode_map, scancode_pairs,
};
// Windows Scancode Map のレジストリ I/O（`scancode_map` の純粋部から分けた殻のファイル。ADR-274）。
#[cfg(windows)]
pub mod scancode_registry;
pub mod scanmap;
pub mod single_thread_cell;
// 起動時の警告の表示文字列（issue #953）。呼び出し元（`app`・`tray`）は `#[cfg(windows)]`。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod startup_warning_text;
pub mod state;
// ADR-294 段階2: トレイの再起動の後始末・宛先の窓が無いときの belief の扱いの判断（純粋）。呼び出し元は `#[cfg(windows)]`。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod tray_recovery;
#[cfg(windows)]
pub mod vk_windows;

// ── Windows 専用モジュール ───────────────────────────────────────────────────────
#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub(crate) mod conv_mutation;
#[cfg(windows)]
pub mod hook;
#[cfg(windows)]
pub mod ime;
#[cfg(windows)]
pub mod ime_controller;
#[cfg(windows)]
pub mod ime_diagnostic;
#[cfg(windows)]
pub(crate) mod imm;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod input_defer;
#[cfg(windows)]
pub mod journal_dump;
#[cfg(windows)]
pub(crate) mod key_pacer;
// `KeymapTable`/`find_match`/`filter_active` は純粋な値比較のみで Windows API に
// 依存しないため ungated（ADR-114、Linux で `cargo test -p awase-windows --lib`
// から全数テストできるようにする。唯一の呼び出し元 `runtime/message_handlers.rs`
// は `#[cfg(windows)]` のため非 Windows では未使用になる、他の純粋関数モジュール
// と同じ局所抑制パターン）。
#[cfg_attr(not(windows), allow(dead_code))]
#[cfg(windows)]
pub mod observer;
#[cfg(windows)]
pub mod output;
#[cfg(windows)]
pub mod panic_detect;
#[cfg(windows)]
pub mod platform;
#[cfg(windows)]
pub(crate) mod probe_actuation_fence;
#[cfg(windows)]
pub mod runtime;
#[cfg(windows)]
pub(crate) mod send_health;
#[cfg(windows)]
pub mod timer;
#[cfg(windows)]
pub mod tray;
// tsf 自体は ungated（内部の gji_fsm サブモジュールのみ Linux でテスト可能にする
// ため）。gji_fsm 以外の全サブモジュールは tsf/mod.rs 側で個別に #[cfg(windows)]
// している（focus/mod.rs と同じ「ungated な親 mod + サブモジュール個別 gate」
// パターン、ADR-082 決定1実施記録の次の一歩・BUG-33）。
pub mod tsf;
#[cfg(windows)]
pub mod win32;

#[cfg(windows)]
pub(crate) mod app;
#[cfg(windows)]
pub use app::run;

#[cfg(windows)]
pub use runtime::{LayoutEntry, Runtime};
pub use single_thread_cell::SingleThreadCell;

#[cfg(windows)]
use awase::types::RawKeyEvent;

#[cfg(windows)]
pub use crate::state::PlatformState;
pub use crate::state::{HookConfig, ImeBelief};
pub use crate::tuning::IME_DETECT_MISS_THRESHOLD;

pub use crate::tsf::probe_bridge::{OUTPUT_GATE, WM_DRAIN_OUTPUT_QUEUE};

pub use crate::input_defer::{InputDeferQueue, INPUT_DEFER};

// ── クロススレッド共有グローバル状態（ADR-164 フェーズ6）──
//
// Ctrl+C ハンドラ（別スレッド）からアクセスされるため、Atomic 型でなければならない。
// 3フィールドをまとめて1つのロックフリー struct-of-atomics singleton に集約する
// （分類A2、`hook.rs`/`probe_actuation_fence.rs`と同型。Mutexは使わない）。
// フィールドごとの `Ordering` は集約前と完全に同一（`main_thread_id`/`quit_requested`
// は `SeqCst`、`elevated` は `Relaxed`）——この非対称は意図的なため変更しない。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

struct ProcessFlags {
    main_thread_id: AtomicU32,
    quit_requested: AtomicBool,
    elevated: AtomicBool,
}

impl ProcessFlags {
    const fn new() -> Self {
        Self {
            main_thread_id: AtomicU32::new(0),
            quit_requested: AtomicBool::new(false),
            elevated: AtomicBool::new(false),
        }
    }
}

static PROCESS_FLAGS: ProcessFlags = ProcessFlags::new();

pub fn main_thread_id() -> u32 {
    PROCESS_FLAGS.main_thread_id.load(Ordering::SeqCst)
}
#[cfg(windows)]
pub(crate) fn set_main_thread_id(tid: u32) {
    PROCESS_FLAGS.main_thread_id.store(tid, Ordering::SeqCst);
}

pub fn is_quit_requested() -> bool {
    PROCESS_FLAGS.quit_requested.load(Ordering::SeqCst)
}
#[cfg(windows)]
pub(crate) fn request_quit() {
    PROCESS_FLAGS.quit_requested.store(true, Ordering::SeqCst);
}

pub fn is_elevated() -> bool {
    PROCESS_FLAGS.elevated.load(Ordering::Relaxed)
}
#[cfg(windows)]
pub(crate) fn set_elevated(v: bool) {
    PROCESS_FLAGS.elevated.store(v, Ordering::Relaxed);
}

/// raw TSF literal 検出後の回収ペイロード。
///
/// バックスペース数とローマ字再送文字列を一括管理する。
/// WM_DRAIN_OUTPUT_QUEUE ハンドラが `flush_raw_tsf_literal_recovery()` で消費する。
#[cfg(windows)]
#[derive(Debug)]
pub struct RawTsfLiteralPending {
    /// 送信すべきバックスペースの数
    pub(crate) backs: std::sync::atomic::AtomicUsize,
    /// 再送すべきローマ字文字列（空文字列 = 再送なし）
    pub(crate) romaji: std::sync::Mutex<String>,
    /// `true` の場合、backspace 送信前に `VK_ESCAPE` を送って現在の composition を
    /// （何文字分かに関わらず）確実に破棄してからバックスペースする。
    /// partial literal（candidate 表示中に一部だけ literal 化）の回収専用。
    pub(crate) escape_composition: AtomicBool,
}

#[cfg(windows)]
impl RawTsfLiteralPending {
    const fn new() -> Self {
        Self {
            backs: std::sync::atomic::AtomicUsize::new(0),
            romaji: std::sync::Mutex::new(String::new()),
            escape_composition: AtomicBool::new(false),
        }
    }
}

#[cfg(windows)]
pub static RAW_TSF_LITERAL: RawTsfLiteralPending = RawTsfLiteralPending::new();

/// RUNTIME グローバル — シングルスレッド専用
#[cfg(windows)]
pub static RUNTIME: SingleThreadCell<Runtime> = SingleThreadCell::new();

/// `RUNTIME` グローバルへの集約アクセスポイント。
///
/// `RefCell` の実行時借用チェックにより再入を安全に検出する。
/// 再入を検出した場合は `tracing::warn!` を出力して `None` を返す（UB なし）。
#[cfg(windows)]
#[must_use = "再入時は None を返す。消えてはいけないメッセージには with_app_or_repost を、\
意図的に捨てる場合は `let _ = with_app(...)` を使うこと"]
pub fn with_app<R>(f: impl FnOnce(&mut Runtime) -> R) -> Option<R> {
    RUNTIME.try_borrow_mut().map_or_else(
        || {
            tracing::warn!(
                "with_app re-entry detected — returning None (caller should re-post if needed)"
            );
            None
        },
        |mut guard| guard.as_mut().map(f),
    )
}

/// `RUNTIME` グローバルへの読み取り専用アクセスファサード。
#[cfg(windows)]
pub fn with_app_ref<R>(f: impl FnOnce(&Runtime) -> R) -> Option<R> {
    RUNTIME.with(f)
}

/// `with_app` を呼び、再入で `None` が返った場合は `msg` を自スレッドのキューに再 post する。
#[cfg(windows)]
pub fn with_app_or_repost(msg: u32, f: impl FnOnce(&mut Runtime)) {
    if with_app(f).is_none() {
        win32::post_to_main_thread(msg);
    }
}

/// `with_app_or_repost` の wparam / lparam 付きバリアント。
#[cfg(windows)]
pub fn with_app_or_repost_with(
    msg: u32,
    wparam: usize,
    lparam: isize,
    f: impl FnOnce(&mut Runtime),
) {
    if with_app(f).is_none() {
        win32::post_to_main_thread_with(msg, wparam, lparam);
    }
}

// ── タイマー ID 定数（純粋 usize、全プラットフォーム）─────────────────────────────

/// 統合 IME リフレッシュタイマー ID
pub const TIMER_IME_REFRESH: usize = 101;
/// フック消失ウォッチドッグタイマー ID
pub const TIMER_HOOK_WATCHDOG: usize = 102;
/// スリープ復帰 / セッションアンロック後の遅延リカバリタイマー ID
pub const TIMER_POWER_RESUME: usize = 103;
/// ReinjectKey の output guard 解除待ちタイマー ID
pub const TIMER_OUTPUT_GUARD: usize = 104;
/// TSF ウォームアッププローブのポーリングタイマー ID
pub const TIMER_TSF_PROBE: usize = 105;
// 106 は旧 `TIMER_TSF_GATE`（TsfGate の PendingWarmup フォールバック。2026-10-22 撤去）。
/// Ctrl+無変換 IME OFF ミスタイプ救済の先読みタイマー ID
pub const TIMER_IME_OFF_RESCUE: usize = 107;
/// GjiFsm の LongIdle タイムアウトタイマー ID
pub const TIMER_GJI_LONG_IDLE: usize = 108;
/// フォーカス復帰後 resync のハード期限タイマー ID（report `01M0VGJ2M5KQHD1D9V7HAMBHNT`）
pub const TIMER_FOCUS_RESYNC: usize = 109;
/// hook watchdog カナリア確認タイマー ID（issue #165 自己修復 round2 B1(i)）。
/// 一発タイマーで、ハンドラ冒頭で自ら `kill` する（`TIMER_POWER_RESUME`と同じ流儀）。
pub const TIMER_HOOK_WATCHDOG_CANARY_CHECK: usize = 110;
/// ADR-263 PR 2b: エピソード先頭の打鍵の保持の期限タイマー ID。一発タイマーで、ハンドラ冒頭で自ら `kill` する。
pub const TIMER_LANG_HOLD: usize = 111;
/// ADR-245 追補 2 R2: 戻った窓の最初の打鍵の保持の期限タイマー ID。一発タイマーで、ハンドラ冒頭で自ら `kill` する。
/// 保持の解放(完了の札・上限・フォーカス変化・panic・設定再読み込み)でも必ず kill される(`runtime/resume_hold.rs`)。
pub const TIMER_RESUME_HOLD: usize = 112;
/// ADR-268 D5: 共有メモリの専用の読みのタイマー ID。
///
/// refresh の tick(`TIMER_IME_REFRESH`)は、明示意図があるとき・効果的に TSF ネイティブなときに止まる(他の stage を
/// 走らせないため)ので、共有メモリの読み・追随だけを切り離して回す。一発タイマーで、ハンドラ冒頭で自ら `kill` し、
/// 共有メモリのブロックがある間だけ読んだ後に張り直す(`runtime/mozc_shm_shadow.rs`)。
pub const TIMER_MOZC_SHM: usize = 113;
/// ADR-279 案 P の段階 P0(観測だけ): 明示 OFF の意図の間の IMM の読みの専用タイマー ID。
///
/// refresh の tick(`TIMER_IME_REFRESH`)は明示意図があると止まる。refresh を再開すると GJI の I/O 推論が drift correction の
/// 根拠になって IME を書き直すので、読みだけを切り離して回す。一発タイマーで、ハンドラ冒頭で自ら `kill` し、対象の窓の間だけ
/// 読む前に張り直す(`runtime/drift_follow_would.rs`)。
pub const TIMER_DRIFT_FOLLOW_WOULD: usize = 114;
/// PR #809 の M1: 窓切替直後の打鍵の保持の期限タイマー ID(`tuning::FOCUS_SWITCH_HOLD_MAX_MS`)。一発タイマーで、ハンドラ冒頭で
/// 自ら `kill` する。保持の解放(refresh の完了・上限・panic・設定再読み込み)でも必ず kill される(`runtime/focus_switch_hold.rs`)。
pub const TIMER_FOCUS_SWITCH_HOLD: usize = 115;
/// ADR-292 P(BUG-233): 打鍵の保持の間に mozc-shm を短い周期で読み直すタイマー ID。
///
/// 周期は `tuning::KEY_EFFECT_OPEN_HOLD_POLL_MS`。一発タイマーで、ハンドラ冒頭で自ら `kill` し、保持を続けるときだけ
/// 張り直す。保持の解放(確定・期限・上限・フォーカス変化・panic・設定再読み込み)でも必ず kill される
/// (`runtime/key_effect_open_hold.rs`)。
pub const TIMER_KEY_EFFECT_OPEN_HOLD: usize = 116;
/// ADR-294 決定8: トレイの「状態をリセット」で控えた窓を前面に戻した後、スコープがその窓になるのを待つ期限のタイマー ID。
///
/// 一発タイマーで、ハンドラ冒頭で自ら `kill` する。期間は既存の `tuning::FOCUS_SWITCH_HOLD_MAX_MS` を流用する(新しい定数は
/// 足さない)。待ちの解放(書く・諦める・次のリセット)でも必ず kill される(`runtime/recovery_key.rs`)。
pub const TIMER_TRAY_RESET_FOREGROUND: usize = 117;

// ── Windows メッセージ定数 ──────────────────────────────────────────────────────

/// 設定リロード用カスタムメッセージ
#[cfg(windows)]
pub const WM_RELOAD_CONFIG: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 10;
// WM_APP+11 (旧 WM_PROCESS_DEFERRED) / +12 (旧 WM_FOCUS_KIND_UPDATE、UIA 非同期判定の通知。ECRS F1 で撤去) / +13 / +14 (旧 WM_IME_KEY_DETECTED) は欠番。
// +11/+14 は post 側がモジュール分割リファクタで消えた孤児ハンドラを 2026-07-06 の
// 到達不能パス監査で撤去したもの。再利用より欠番のままが安全。
// WM_APP+28 (旧 WM_INDICATOR_MENU_READ、ADR-264 のメニュー読み取り。2026-10-22 撤去) は欠番。
/// 入力インジケーターの字形の取り込みワーカーの結果（ADR-261 段階 1）。
/// `wParam`/`lParam` は `state::indicator_glyph::ProbeOutcome::pack` の符号化。
#[cfg(windows)]
pub const WM_INDICATOR_GLYPH_READ: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 30;
/// 入力インジケーター要素自身の `Name` プロパティの変化を UIA push で検知した通知（ADR-261 決定5追補3・ADR-283 §10）。
/// 字形を今すぐ再読みしてよい、という契機のトリガーのみ（`wParam`/`lParam` は使わない）。T2〜T4(欄の移動・モード系の
/// 打鍵・途切れ)の個別のプロキシ事象配線の代わりに、この push 通知 1 本を共通トリガーとして使う。
#[cfg(windows)]
pub const WM_INDICATOR_GLYPH_PUSH_NOTIFY: u32 =
    windows::Win32::UI::WindowsAndMessaging::WM_APP + 31;
/// フックコールバックからキューされた Effects の実行要求
#[cfg(windows)]
pub const WM_EXECUTE_EFFECTS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 15;
/// パニックリセット要求
#[cfg(windows)]
pub const WM_PANIC_RESET: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 16;
/// 多重起動検出時の通知
#[cfg(windows)]
pub const WM_DUPLICATE_INSTANCE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 17;
/// フックスレッドからエンジンスレッドへのキーイベント転送メッセージ
#[cfg(windows)]
pub const WM_KEY_FROM_HOOK: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 19;
/// ジャーナルダンプ要求
#[cfg(windows)]
pub const WM_DUMP_JOURNAL: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 20;
/// IME 種別変化通知
#[cfg(windows)]
pub const WM_IME_KIND_CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 21;
/// ImmCross 非同期 IME apply の完了通知。
///
/// spawn_local の future 内で `with_app` を直接握らず、`(open, outcome)` を wparam/lparam に
/// パックしてメインスレッドのメッセージループへ投函する。ループの
/// `handle_wm_async_ime_apply_complete` が sync path の `sync_outcomes` と対称に、
/// generation 照合を含む単一入口 `on_ime_apply_complete` へ合流させる。
#[cfg(windows)]
pub const WM_ASYNC_IME_APPLY_COMPLETE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 22;

#[cfg(windows)]
pub(crate) const WM_ENGINE_QUIT_REQUEST: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 25;
/// OS かな入力ロック警告のトレイ表示を更新する契機。
///
/// wparam/lparam に真偽値を積んで運ばない — 投函時点の値を運ぶと、
/// `with_app_or_repost` による再入時の repost で WARN/CLEAR の処理順序が
/// 入れ替わった場合にトレイ表示が実状態と食い違ったまま固着しうる
/// （issue #137 実装レビューで指摘）。dispatch 時に毎回ライブの `warned()` を
/// 読み直す設計にすることで、何度再入・repost されても最終的に正しい値へ
/// 収束する（冪等）。
#[cfg(windows)]
pub const WM_KANA_LOCK_WARNING_CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 26;
/// hook の IME-mode 診断ログを journal へ吸い上げる契機。
#[cfg(windows)]
pub const WM_HOOK_IME_MODE_DIAGNOSTIC: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 27;
/// ADR-245 追補 2 R2: 復元タスクの完了の札(`ResumeDoneToken`)が保持の解放を通知する。wparam = hold_id、lparam = 理由の符号
/// (`ReleaseReason::code`)。`hold_id` が今の保持と一致するときだけ解放する。
#[cfg(windows)]
pub const WM_RESUME_HOLD_DONE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 29;
/// ADR-294 段階2: トレイから再起動された新しいプロセスが、メッセージループが動き出した後に状態をリセットする合図
/// (`bootstrap::run_all` がループの前に 1 回だけ投函する)。wparam = 控えた窓のプロセス ID、lparam = 古いプロセスが控えた窓
/// (`0` は無し)。
#[cfg(windows)]
pub const WM_TRAY_RESTART_RECOVERY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 32;
// ── RawKeyEventExt ───────────────────────────────────────────────────────────────

/// `RawKeyEvent` の SendInput 再注入ヘルパー。
#[cfg(windows)]
pub trait RawKeyEventExt {
    /// キーイベントを SendInput で再注入する（IME OFF 時の遅延キー用）。
    ///
    /// # Safety
    /// Win32 API (`send_input_safe`) を呼び出す。メインスレッドから呼ぶこと。
    #[allow(unsafe_code)]
    unsafe fn reinject(&self);
}

// `vk::reinject_key_spec` が返す dwFlags のビット値（core は `windows` 非依存なので定数を複製している）が
// Win32 の定義とずれていないことをコンパイル時に固定する（ADR-253）。
#[cfg(windows)]
const _: () = {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    };
    assert!(vk::REINJECT_FLAG_EXTENDEDKEY == KEYEVENTF_EXTENDEDKEY.0);
    assert!(vk::REINJECT_FLAG_KEYUP == KEYEVENTF_KEYUP.0);
    assert!(vk::REINJECT_FLAG_UNICODE == KEYEVENTF_UNICODE.0);
};

#[cfg(windows)]
impl RawKeyEventExt for RawKeyEvent {
    #[allow(unsafe_code)]
    unsafe fn reinject(&self) {
        use crate::output::INJECTED_MARKER;
        use awase::types::KeyEventType;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, VIRTUAL_KEY,
        };

        let is_keyup = matches!(self.event_type, KeyEventType::KeyUp);
        // VK_PACKET は文字が wScan に載るので UNICODE で送り直す（ADR-253、BUG-198）。
        // 拡張キー（矢印・Del など）は元の scan と EXTENDEDKEY で送り直す（BUG-238、issue #943）。Alt なりすまし
        // （ADR-255）は vk を親指キーへ書き換えているので、右 Alt の拡張の印をその vk に付けない。
        let extended = self.extended && !self.impersonated;
        let (w_vk, w_scan, flags) =
            vk::reinject_key_spec(self.vk_code, self.scan_code.0, extended, is_keyup);

        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(w_vk),
                    wScan: w_scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: INJECTED_MARKER,
                },
            },
        };
        let _ = win32::send_input_safe(&[input]);
    }
}
