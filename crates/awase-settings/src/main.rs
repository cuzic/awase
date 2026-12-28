#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

use eframe::egui;

use awase::kana_table::KanaTable;
use awase::scanmap::PhysicalPos;
use awase::types::{SpecialKey, VkCode};
use awase::yab::{FullwidthStrExt as _, YabFace, YabLayout, YabValue};
use awase_windows::scancode_apply::ApplyRequest;
use awase_windows::scancode_diagram::{
    DiagramContext, EditUnit, PositionState, diagram_rows, displayed_function, drop_function,
    drop_hint, function_at_units, locked_note, position_state, refusal_text, release_position,
    release_unit, unit_len_at, unlisted_units,
};
use awase_windows::scancode_editor::{
    EditorState, QUICK_PAIRS, Unavailable, caps_filter_notice, caps_filter_present,
    confirmation_lines, key_label, registry_state, status_line, swap_error_text, worker_exit_text,
};
use awase_windows::scancode_pairs::{Cycle, Detected, Entry, Pair, detect_swap_pairs};
use awase_windows::vk::VkCodeExt as _;

mod bug_report;
#[cfg(test)]
mod key_acceptance_tests;
mod keymap_learn_launcher;
mod keymap_learn_status;
mod scancode_map_admin;
mod startup_failure;
mod update_check;

/// 設定リロード用カスタムメッセージ。`awase_windows::WM_RELOAD_CONFIG`と
/// 同じ値を使う。
#[cfg(target_os = "windows")]
use awase_windows::WM_RELOAD_CONFIG;

/// awase のホームページ URL（`crates/awase-windows/src/tray.rs` の
/// `HOMEPAGE_URL` と同じ値。crate を跨ぐため定数を共有できず文字列直書き）。
const HOMEPAGE_URL: &str = "https://awase.cc";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Basic,
    Keys,
    /// 「キーの入れ替え」(Scancode Map、ADR-230/248)。旧来は「ショートカット」タブに間借りしていた。
    KeySwap,
    Keymap,
    DisableApps,
    Calibration,
    Layout,
    Advanced,
}

/// 配列編集タブの6面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Face {
    Normal,
    LeftThumb,
    RightThumb,
    Shift,
    LeftThumbShift,
    RightThumbShift,
}

const FACES: [(Face, &str); 6] = [
    (Face::Normal, "通常面"),
    (Face::LeftThumb, "左親指シフト"),
    (Face::RightThumb, "右親指シフト"),
    (Face::Shift, "小指シフト"),
    (Face::LeftThumbShift, "小指左親指シフト"),
    (Face::RightThumbShift, "小指右親指シフト"),
];

/// 配列編集タブのセル編集時の種別。
///
/// かつて awase-yab-editor という独立バイナリだったものを awase-settings に
/// 統合した（コードの再利用に価値はあるが、別バイナリに分ける価値は無いという
/// 判断。CI/配布物/インストーラで2バイナリを同期し続けるコストの方が大きかった）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    /// ローマ字（複数文字、かな変換される）または記号・数字の打鍵（単発、
    /// IME がキーストロークとして処理する）。入力に応じて `apply_layout_edit` が
    /// `YabValue::Romaji` / `YabValue::KeySequence` のどちらを作るか自動判定する。
    /// JIS キーボード上に存在する文字（`char::is_ascii_graphic`）のみ許可する。
    Keystroke,
    Literal,
    Special,
    /// 仮想キーコード直接指定（やまぶきR互換の `V`+16進数）。
    /// `layout_edit_value` に16進文字列（`V`無し、例 `"1D"`）を保持する。
    Vk,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutDiscardAction {
    OpenPending,
    OpenTextBox,
    Reload,
}

/// 打鍵欄の入力を検証する。JIS キーボード上のキーとして表現できない文字が
/// あれば、その文字を返す。
fn find_invalid_keystroke_char(input: &str) -> Option<char> {
    input.chars().find(|c| !c.is_ascii_graphic())
}

/// 打鍵欄の入力を正規化する。前後の空白を取り除き、全角英数記号
/// （IME 入力の癖で全角のまま打たれがち）を半角へ自動変換してから
/// 小文字化する。入力側が半角/全角を意識しなくて済むようにするため。
fn normalize_keystroke_input(input: &str) -> String {
    input.trim().to_halfwidth_str().to_lowercase()
}

const SPECIAL_KEYS: [(SpecialKey, &str); 14] = [
    (SpecialKey::Backspace, "Backspace"),
    (SpecialKey::Escape, "Escape"),
    (SpecialKey::Enter, "Enter"),
    (SpecialKey::Space, "Space"),
    (SpecialKey::Delete, "Delete"),
    (SpecialKey::Insert, "Insert"),
    (SpecialKey::Up, "Up"),
    (SpecialKey::Down, "Down"),
    (SpecialKey::Left, "Left"),
    (SpecialKey::Right, "Right"),
    (SpecialKey::Home, "Home"),
    (SpecialKey::End, "End"),
    (SpecialKey::PageUp, "PageUp"),
    (SpecialKey::PageDown, "PageDown"),
];

/// 配列編集タブのコピー履歴に保持する最大件数。
const CLIPBOARD_HISTORY_LEN: usize = 4;

/// キー入力キャプチャの対象。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    /// 既存ルールの from 全体（修飾+主キー）
    ExistingFrom(usize),
    /// 既存ルールの to の1ステップ（ルール index, ステップ index）。
    /// キャプチャした結果はこのステップを**置換**する（新規ルール側と対称、
    /// コードレビュー指摘 M4）。新しいステップを増やすのは「＋」ボタン
    /// （`rule.to.push(String::new())`）であり、キャプチャの役割ではない
    /// （M3）。
    ExistingTo(usize, usize),
    /// 新規ルールの from 全体
    NewFrom,
    /// 新規ルールの to 主キー
    NewTo,
}

/// ログ初期化。
///
/// `#![windows_subsystem = "windows"]` によりコンソールが無いため、awase.exe
/// （`crates/awase-windows/src/app/bootstrap.rs::init_logging`）と同じ方式で
/// ログを初期化する: 通常起動は実行ファイル隣の `awase-settings.log` に出力し、
/// `--debug` フラグ指定時のみ親プロセスのコンソールへ stderr 出力する。
///
/// これが無いと GUI サブシステムでは panic してもコンソールに何も残らず
/// 「無言のまま強制終了」になる（2026-07-11 プレビュータブ egui::Grid panic の
/// 調査で発覚。当時 env_logger 自体が初期化されておらず tracing::warn! も no-op
/// だった）。
///
/// ADR-139 決定2（BufWriter・ローテーション・flush方針）は awase.exe の
/// `awase.log` のみを対象としており、`awase-settings.log` はスコープ外
/// （747MB 肥大化の実測は awase.exe 側のものであり、設定画面はログ量が
/// 桁違いに少ない）。ここでは `log`→`tracing` の移行（決定1）のみ行い、
/// ファイルへは `BufWriter` を挟まず直接書き込む（＝1行ごとに実質 flush 済み）。
fn init_logging(debug_console: bool) {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let log_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("awase-settings.log")))
        .unwrap_or_else(|| std::path::PathBuf::from("awase-settings.log"));

    if debug_console {
        attach_parent_console();
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("debug"));
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .finish()
            .init();
        tracing::info!("--debug: ログをコンソール(stderr)に出力, レベル=debug");
        return;
    }

    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path);

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if let Ok(file) = log_file {
        let handle = std::sync::Arc::new(std::sync::Mutex::new(file));
        let _ = SETTINGS_LOG_FILE.set(std::sync::Arc::clone(&handle));
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(move || SettingsLogWriter(std::sync::Arc::clone(&handle)))
            // ファイル出力にANSIエスケープシーケンスを混入させない
            // （env_loggerのWriteStyle::Autoは非端末出力で自動的に無効化していたが、
            // tracing-subscriberは既定でansi featureが有効なため明示指定が必要。
            // 不具合報告に添付されるawase-settings.logが読めなくなるのを防ぐ）。
            .with_ansi(false)
            .finish()
            .init();
    } else {
        // ファイルが開けない場合は stderr フォールバック
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .finish()
            .init();
    }
    tracing::info!("awase-settings starting... (log → {})", log_path.display());
}

/// `init_logging` がファイルを開けた場合にのみ設置される書き込みハンドル。
/// `log_checkpoint` からの明示 flush（後述）専用。
static SETTINGS_LOG_FILE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<std::fs::File>>> =
    std::sync::OnceLock::new();

struct SettingsLogWriter(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for SettingsLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_or(Ok(buf.len()), |mut f| std::io::Write::write(&mut *f, buf))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .map_or(Ok(()), |mut f| std::io::Write::flush(&mut *f))
    }
}

/// ログを記録した直後に即 `flush` するチェックポイント。
///
/// `std::fs::File` への書き込みは（`BufWriter` を挟んでいないため）実質的に
/// 毎行 syscall されているが、明示 flush の意図（実機で「配列編集タブ関連の
/// ログが一切出ない」と報告された際の切り分け用）を保つためそのまま残す。
/// 呼び出し内では他の `tracing::*!` マクロを呼ばない（`SETTINGS_LOG_FILE` の
/// `Mutex` 再入を避けるため、ADR-139 決定2 の flush 実装規約に合わせる）。
fn log_checkpoint(msg: &str) {
    tracing::info!("[layout-tab] checkpoint: {msg}");
    if let Some(handle) = SETTINGS_LOG_FILE.get()
        && let Ok(mut f) = handle.lock()
    {
        let _ = std::io::Write::flush(&mut *f);
    }
}

#[cfg(target_os = "windows")]
fn attach_parent_console() {
    use windows::Win32::System::Console::AttachConsole;
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    // SAFETY: AttachConsole is a standard Win32 API; ATTACH_PARENT_PROCESS is the documented sentinel value.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console() {}

/// `awase_windows::autostart` は `#[cfg(windows)]` 専用モジュール（HKCU Run
/// キー操作は Windows でしか意味を持たない）。このブリッジで参照を1箇所に
/// 集約し、非Windowsホストでのビルド確認（`cargo check -p awase-settings`、
/// 開発者のLinux環境やCI）を通す。
///
/// Blocker（Opus敵対的レビュー指摘、2026-09-07）: 以前は `main.rs` の複数箇所
/// から `awase_windows::autostart::*` を無条件に呼んでおり、非Windowsホスト
/// ビルドが `E0433 cannot find autostart in awase_windows` で失敗していた。
/// CIにはこの経路（windowsターゲット指定無しでの `-p awase-settings` ビルド）
/// が無く検出できなかったため、`.github/workflows/ci.yml` にも
/// `cargo check -p awase-settings`（ホストターゲット）を追加している。
#[cfg(target_os = "windows")]
mod autostart_bridge {
    pub fn is_registered() -> bool {
        awase_windows::autostart::is_registered()
    }

    pub fn register_path(exe: &std::path::Path) -> bool {
        awase_windows::autostart::register_path(exe)
    }

    pub fn unregister() -> bool {
        awase_windows::autostart::unregister()
    }
}

#[cfg(not(target_os = "windows"))]
mod autostart_bridge {
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Windows の Run キーを模倣する、プロセス内だけの状態。実際のレジストリ
    /// は存在しないため永続化はしない。
    ///
    /// このPR以前は、設定画面のチェックボックスは Win32 API を一切呼ばず
    /// `config.toml` の値を直接書き換えるだけだったため、非Windowsホスト
    /// （Linuxでの設定GUI開発）でもチェックボックスが「動いているように」
    /// 見えた。常に `false`/失敗を返す素朴なスタブにすると、この開発体験を
    /// 壊してチェックボックスが恒久的に操作不能になる（/code-review指摘、
    /// 2026-09-07）。実体を持たない無害なフラグで模倣し、その体験を保つ。
    static SIMULATED_REGISTERED: AtomicBool = AtomicBool::new(false);

    pub fn is_registered() -> bool {
        SIMULATED_REGISTERED.load(Ordering::Relaxed)
    }

    pub fn register_path(_exe: &std::path::Path) -> bool {
        SIMULATED_REGISTERED.store(true, Ordering::Relaxed);
        true
    }

    pub fn unregister() -> bool {
        SIMULATED_REGISTERED.store(false, Ordering::Relaxed);
        true
    }
}

/// panic 時にファイル:行番号とメッセージをログに記録する。
///
/// デフォルトの panic handler は stderr に書くだけなので、コンソールが無い
/// GUI サブシステムでは `awase-settings.log` に残らない。
fn install_panic_logging_hook() {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(
            || "unknown location".to_owned(),
            |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
        );
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("(non-string payload)");
        tracing::error!("[PANIC] {msg} @ {location}");
        prev_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let debug_console = args.iter().any(|a| a == "--debug");
    init_logging(debug_console);
    install_panic_logging_hook();

    if args.iter().any(|a| a == "--bug-report") {
        return bug_report::run(&parse_bug_report_args(&args));
    }

    if args.iter().any(|a| a == "--check-update") {
        update_check::run();
        std::process::exit(0);
    }

    let adr192_warning_context = has_adr192_warning_context(&args);

    // ADR-230 決定5: ペア集合の適用の昇格側エントリポイント（`--bug-report` と同型のヘッドレス分岐。GUI は起動せず、
    // レジストリ操作のみ行って終了コードで結果を返す）。
    if args.iter().any(|a| a == "--scancode-pairs") {
        let Some(spec) = arg_value(&args, "--scancode-pairs") else {
            tracing::error!("[scancode-pairs] --scancode-pairs に値がありません");
            std::process::exit(awase_windows::scancode_apply::WorkerExit::BadArguments.code());
        };
        std::process::exit(scancode_map_admin::run_elevated_pairs_worker(spec));
    }

    let viewport = egui::ViewportBuilder::default()
        // 幅 760: サイドパネル(100) + 配列編集タブの最も幅を要する行（JIS 最上段
        // 13キー、ボタン min_size 40px + item_spacing 8px ≈ 616px）+ 余白/
        // スクロールバー分。580 だと draw_layout_keyboard_grid()
        // (crates/awase-settings/src/main.rs) のボタン幅が「⌫BS」等4文字
        // ラベルの視認性のため 34px→40px に広がった後もここが追随しておらず、
        // デフォルトサイズで開くと配列編集タブのキーボード図が右へはみ出す
        // ユーザー報告があった（2026-09-03。ウィンドウを広げれば表示は正常に
        // 戻る＝致命的ではないが既定値の追随漏れ）。
        .with_inner_size(window_size_from_env().unwrap_or([760.0, 650.0]))
        // ウィンドウを小さくしても全項目にスクロール + 下部固定ボタンで届くため、
        // 低解像度・高 DPI ディスプレイでも操作不能にならない下限だけ設ける。
        .with_min_inner_size([420.0, 320.0])
        .with_title("awase 設定");
    startup_failure::run_with_fallback("awase-settings", viewport, move |cc| {
        Box::new(SettingsApp::new(cc, adr192_warning_context)) as Box<dyn eframe::App>
    })
}

/// 診断用: 環境変数 `AWASE_SETTINGS_INITIAL_TAB`（`key-swap`・`keymap` 等）で最初に開くタブを指定する。CI がタブを開いた状態の
/// スクリーンショットを撮るためのもので、利用者向けの機能ではない（未設定・未知の値は「全般設定」）。
fn initial_tab_from_env() -> Tab {
    match std::env::var("AWASE_SETTINGS_INITIAL_TAB").as_deref() {
        Ok("keys") => Tab::Keys,
        Ok("key-swap") => Tab::KeySwap,
        Ok("keymap") => Tab::Keymap,
        _ => Tab::Basic,
    }
}

/// 診断用: 環境変数 `AWASE_SETTINGS_WINDOW_SIZE`（`560x700` の形）で初期のウィンドウサイズを指定する（CI のスクリーンショット用）。
fn window_size_from_env() -> Option<[f32; 2]> {
    let value = std::env::var("AWASE_SETTINGS_WINDOW_SIZE").ok()?;
    let (w, h) = value.split_once('x')?;
    Some([w.trim().parse().ok()?, h.trim().parse().ok()?])
}

fn parse_bug_report_args(args: &[String]) -> bug_report::BugReportArgs {
    let journal_path = arg_value(args, "--journal").map(PathBuf::from);
    let diagnostics_path = arg_value(args, "--diagnostics").map(PathBuf::from);
    let app_log_path = arg_value(args, "--applog").map(PathBuf::from);
    let ime_kind = arg_value(args, "--ime-kind")
        .and_then(|s| s.parse().ok())
        .unwrap_or(awase_windows::bug_report::BugReportImeKind::Unknown);
    bug_report::BugReportArgs {
        journal_path,
        ime_kind,
        diagnostics_path,
        app_log_path,
    }
}

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

fn has_adr192_warning_context(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--adr192-mode-key-warning")
}

/// 現在の実行ファイル（`awase-settings.exe`）と同じフォルダにある `name`
/// を探す。`app::launch_settings_with_args`（awase.exe から awase-settings.exe
/// を探す逆方向の実装）と同じ「実行ファイルの隣を探す」パターン。
fn resolve_sibling_exe(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let path = dir.join(name);
    path.exists().then_some(path)
}

/// 各 bool は無関係な由来（keymap キャプチャの修飾キー3つ、配列編集タブの
/// dirty フラグ1つ、ADR-099 決定4の確認モーダル開閉フラグ1つ）を持つ独立
/// したフラグであり、bitflags 化や enum への統合は可読性を下げるだけ
/// なので許容する。
#[expect(clippy::struct_excessive_bools)]
struct SettingsApp {
    config: awase::config::AppConfig,
    /// ADR-201 決定3 の `base`: GUI が読み込んだときの生の `AppConfig`（`validate()` で
    /// 正規化する前）。保存は `to_save`（`self.config`）が `base` と違う項目だけを、
    /// 保存直前のディスクの文書へ書く（三者比較）。更新は読み込み・キャンセルでの読み直しと、
    /// 保存の成功（`poll_pending_save` が `Saved` を受けたとき、保存した値の複製）だけ。
    /// 保存失敗では更新しない（次の保存で差分が書かれなくなるため）。
    base: awase::config::AppConfig,
    config_path: std::path::PathBuf,
    /// 直近の `AppConfig::load` 結果の分類（ADR-099 決定4）。`Dangerous` の
    /// 間は `apply()` が無条件保存せず、確認・バックアップを必須にする。
    config_load_state: awase::config::ConfigLoadState,
    /// `config_load_state` が `Dangerous` のときに `apply()` が表示する
    /// 確認モーダルを開いているか。
    show_dangerous_save_confirm: bool,
    status: String,
    active_tab: Tab,
    available_layouts: Vec<String>,
    // Key list add-buffers (engine/IME control: modifiers + main key)
    new_engine_on: NewComboBuf,
    new_engine_off: NewComboBuf,
    new_ime_on: NewComboBuf,
    new_ime_off: NewComboBuf,
    new_ime_toggle: NewComboBuf,
    // Keymap rule add-buffers
    new_keymap_app: String,
    new_keymap_from_ctrl: bool,
    new_keymap_from_shift: bool,
    // Alt は GUI から選べない（ADR-114 決定5 — バックエンドが 'from' の Alt
    // 修飾を禁止・skip するため）。
    new_keymap_from_main: String,
    new_keymap_to_main: String,
    /// 新規ルールの「IME の状態」が「OFF のとき」か（ADR-255。`ime = "off"` の遅いルール）。
    new_keymap_ime_off: bool,
    // Keymap capture mode (None = not capturing)
    capturing: Option<CaptureTarget>,
    // disable_apps add-buffer（プロセス名のみ、class 不要）
    new_disable_app: String,
    // ── 配列編集タブの状態（旧 awase-yab-editor バイナリを統合） ──
    layout: YabLayout,
    layout_file_path: Option<PathBuf>,
    layout_file_path_buf: String,
    layout_current_face: Face,
    layout_selected_pos: Option<PhysicalPos>,
    /// 「コピー」で選択中セルの生の値を先頭に積む履歴（最大
    /// `CLIPBOARD_HISTORY_LEN` 件、面をまたいでも保持する）。履歴の項目を
    /// クリックすると選択中セルへそのまま貼り付ける。テキスト欄を経由しない
    /// ため、ローマ字の かな 解決結果なども含めて正確に複製できる。
    layout_clipboard_history: Vec<YabValue>,
    layout_edit_kind: ValueKind,
    layout_edit_value: String,
    layout_edit_special_idx: usize,
    layout_edit_origin: Option<(String, ValueKind)>,
    layout_edit_origin_is_sequence: bool,
    layout_edit_last_seen: Option<(String, ValueKind)>,
    ime_composing: bool,
    ime_event_this_frame: bool,
    kana_table: KanaTable,
    layout_modified: bool,
    layout_status: String,
    /// 「配列編集」タブを一度でも開いたか（開いたときに一度だけ .yab を
    /// 読み込む。起動時の同期読み込みを避けるため）。
    layout_loaded: bool,
    /// 現在の `layout_file_path` から `layout` を正常に読み込めているか。
    layout_loaded_ok: bool,
    /// `layout` を最後に正常読み込みした時点のキーボード配列。
    layout_loaded_model: Option<awase::scanmap::KeyboardModel>,
    /// rfd の非同期ファイルダイアログから戻ってきたパス（開く）
    layout_pending_open: Option<PathBuf>,
    /// rfd の非同期ファイルダイアログから戻ってきたパス（名前を付けて保存）
    layout_pending_save_as: Option<PathBuf>,
    pending_layout_discard: Option<LayoutDiscardAction>,
    show_cancel_layout_confirm: bool,
    pending_status_notes: Vec<String>,
    config_loaded_model: awase::scanmap::KeyboardModel,
    /// コードレビュー指摘: `AppConfig::save()`（ADR-099 決定3、fsync+
    /// rename・失敗時50ms×最大4回リトライ）を `update()` から同期呼び出し
    /// すると、rename が失敗するケース（AV/OneDrive 等のロック）で最大
    /// 200ms 設定ウィンドウが再描画不能になる。バックアップ＋保存を
    /// バックグラウンドスレッドで実行し、この `Receiver` を毎フレーム
    /// ノンブロッキングでポーリングする。
    pending_save: Option<std::sync::mpsc::Receiver<PendingSaveResult>>,
    /// 「キーの入れ替え」（ADR-230）の Scancode Map の読み取り結果と編集状態。`None` はまだ一度も読んでいないことを
    /// 示す（タブを開いた時と操作直後にのみ読み直す、毎フレーム `RegGetValueW` しない）。
    scancode_map_view: Option<ScancodeMapView>,
    /// 直近の適用操作の結果メッセージ（GUI表示用）。
    scancode_map_last_message: Option<String>,
    /// 適用の前に出す確認ダイアログの内容（注意が要る組・他ツールのエントリが消える等）。
    scancode_apply_confirm: Option<ScancodeApplyConfirm>,
    /// 適用に成功して再起動待ち（「今すぐ再起動」ボタンを出す）。
    scancode_restart_pending: bool,
    /// 「今すぐ再起動」の確認ダイアログを出している。
    scancode_restart_confirm: bool,
    /// 未適用の入れ替えの変更があるままウィンドウを閉じようとした（破棄確認を出している）。
    scancode_close_confirm: bool,
    /// 起動時設定診断（ADR-116）: `config.validate()` 警告 + `layouts_dir`
    /// 内の全 `.yab` の読込失敗/`yab::lint()` 警告。`recompute_diagnostics()`
    /// で計算し、`config_path_panel` に表示する。空なら表示しない。
    startup_diagnostics: Vec<String>,
    /// 自動起動チェックボックスの表示に使う、レジストリ実体
    /// （`autostart_bridge::is_registered()`）のキャッシュ。`tab_basic` の
    /// 再描画ごとに `RegGetValueW` を呼ぶのを避けるため、`new()` と
    /// `recompute_diagnostics()`（`apply_autostart_toggle` 末尾からも呼ばれる）
    /// でのみ更新する（Opus敵対的レビュー指摘、2026-09-07）。
    auto_start_registered: bool,
    /// awaseの状態依存キー警告から起動されたことを示すargv由来のコンテキスト。
    adr192_warning_context: bool,
    adr192_replacement_undo: Option<Adr192ReplacementSnapshot>,
    adr192_replacement_preview: Option<String>,
    /// ADR-195段階6: 学習プロセス(`awase-keymap-learn-win`)を子プロセスとして
    /// 起動中のとき、その標準出力から`drain_learning_output`が送ってくる
    /// 行を毎フレームノンブロッキングで受け取るチャネル。
    keymap_learn_rx:
        Option<std::sync::mpsc::Receiver<Result<keymap_learn_launcher::LearnLine, String>>>,
    /// 直近に受信した進捗（UI表示用、進捗行が来るたびに更新）。
    keymap_learn_progress: Option<keymap_learn_launcher::LearnProgress>,
    /// 学習が成功で終わった(進捗を100%・残り0秒で表示する)。進捗の割合は完了前は99%で
    /// 止めるため、結果行を受けてから切り替える。
    keymap_learn_finished: bool,
    /// 学習プロセスの最終結果、または起動失敗のエラーメッセージ
    /// （どちらもここに文字列化して保持、`keymap_learn_rx`が`None`になった後も残す）。
    keymap_learn_status: Option<String>,
    /// 起動中の学習子プロセスのハンドル（`kill()`/`wait()`用）。
    /// 標準出力を読む別スレッドと共有するため`Arc<Mutex<_>>`で持つ
    /// （読み取りループ自体は`ChildStdout`を直接読むのでロックを取らず進む、
    /// `kill()`/`wait()`のときだけ短時間ロックする）。UIの「キャンセル」ボタンと
    /// `on_exit`（ウィンドウを閉じたとき）の両方から`kill()`できるようにするための保持。
    keymap_learn_child: Option<std::sync::Arc<std::sync::Mutex<std::process::Child>>>,
    /// 学習プロセスの標準エラーを読み切るスレッドのハンドル。`result
    /// status=failure`受信時、書き込み失敗理由(`print_result_line`のErr分岐が
    /// 標準エラーへ書く1行)をUIに出すために`join()`する
    /// (code-review指摘: 従来は標準エラーを`Stdio::null()`で捨てていたため、
    /// 失敗理由がユーザーにもバグ報告にも一切残らなかった)。
    keymap_learn_stderr_handle: Option<std::thread::JoinHandle<Option<String>>>,
    /// 実行中(または直近)の子プロセスの起動モード(結果行の解釈に使う)。
    keymap_learn_mode: keymap_learn_launcher::LearnMode,
    /// ADR196-T4: 「使用中の予測表」状態表示用の現在の表状態(パネル表示時に再計算)。
    keymap_table_state: Option<keymap_learn_status::TableState>,
    /// 現在のIME本体版(フィンガープリント)。UIスレッドを塞がないよう別スレッドで取得する。
    keymap_env_probe: keymap_learn_status::EnvProbe,
}

/// `keymap-learn-table.json`(config.tomlの隣。config.tomlの解決は`awase.exe`と同じ
/// [`find_config_path`]、コマンドライン引数を優先)を読み、状態表示用の
/// [`keymap_learn_status::TableState`]を作る。ファイルが無い・壊れている・4MB超過の場合は
/// 表なし(内蔵表)として扱う(読み手`key_effect_io`と同じ棄却)。`ime`(設定画面自身の IME)の
/// 学習結果だけを見る(ADR-296)。IME を調べられないときだけ、最初の表を表示する。
fn load_keymap_table_state(
    current_env: awase_keymap_learn::revalidation::EnvVersionProbe,
    custom_keymap_without_prediction: bool,
    use_learned_keymap_table: bool,
    current_fingerprint: Option<awase_keymap_learn::staleness::FingerprintProbe>,
    ime: Option<awase_keymap_learn::store::ImeKey>,
) -> keymap_learn_status::TableState {
    let config_path = find_config_path();
    let path = config_path
        .parent()
        .map(|dir| dir.join("keymap-learn-table.json"));
    let mut unidentified_ime = false;
    let (table, file_date) = path
        .and_then(|path| {
            use awase_windows::key_effect_io::{read_first_table, read_table_for};
            use awase_windows::state::key_effect_runtime::RejectReason;
            let read = match (ime, current_fingerprint) {
                (Some(ime), _) => read_table_for(&path, ime),
                (None, None) => read_first_table(&path),
                // IME は調べたが、どれか決まらない。ほかの IME の結果を見せない。
                (None, Some(_)) => Err(RejectReason::NotFound),
            };
            unidentified_ime = read == Err(RejectReason::UnidentifiedIme);
            let table = read.ok()?;
            let date = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| {
                    keymap_learn_status::format_ymd(
                        d.as_secs(),
                        keymap_learn_status::local_utc_offset_secs(),
                    )
                });
            Some((table, date))
        })
        .unzip();
    let runtime_rejection = table
        .as_ref()
        .and_then(|t| keymap_learn_status::runtime_rejection_of(t, current_fingerprint));
    keymap_learn_status::TableState::from_inputs(&keymap_learn_status::StatusInputs {
        table: table.as_ref(),
        unidentified_ime,
        current_env,
        file_date: file_date.flatten(),
        custom_keymap_without_prediction,
        use_learned_keymap_table,
        runtime_rejection,
    })
}

#[derive(Clone)]
struct Adr192ReplacementSnapshot {
    ime_on: Vec<String>,
    ime_off: Vec<String>,
}

fn apply_adr192_recommended_replacement(
    config: &mut awase::config::AppConfig,
) -> Adr192ReplacementSnapshot {
    let snapshot = Adr192ReplacementSnapshot {
        ime_on: config.keys.ime_on.clone(),
        ime_off: config.keys.ime_off.clone(),
    };
    // ADR-206: 単独タップの開閉は「開閉の役割（bare `keys.ime_*`）があれば生キーを抑止して awase が絶対指定で書く」に
    // 一本化した（旧 `*_solo_tap_ime_action` は SF-09 で撤去）。親指キーでも `always_suppress` は書かず、bare のコンボを書く。
    // 親指キーのときは既存のリスト（既定の `Ctrl+無変換` 等）を消さないよう追記する。親指でない無変換/変換は
    // 従来どおり置き換える（同時打鍵に使わないので `Ctrl` 付き等の他の割り当てより単独が確実、ADR-192）。
    let henkan_is_thumb = is_henkan_thumb_key(&config.general.left_thumb_key)
        || is_henkan_thumb_key(&config.general.right_thumb_key);
    let muhenkan_is_thumb = is_muhenkan_thumb_key(&config.general.left_thumb_key)
        || is_muhenkan_thumb_key(&config.general.right_thumb_key);
    if henkan_is_thumb {
        push_unique(&mut config.keys.ime_on, "変換");
    } else {
        config.keys.ime_on = vec!["変換".to_owned()];
    }
    if muhenkan_is_thumb {
        push_unique(&mut config.keys.ime_off, "無変換");
    } else {
        config.keys.ime_off = vec!["無変換".to_owned()];
    }
    snapshot
}

fn push_unique(list: &mut Vec<String>, key: &str) {
    if !list.iter().any(|k| k == key) {
        list.push(key.to_owned());
    }
}

fn undo_adr192_recommended_replacement(
    config: &mut awase::config::AppConfig,
    snapshot: Adr192ReplacementSnapshot,
) {
    config.keys.ime_on = snapshot.ime_on;
    config.keys.ime_off = snapshot.ime_off;
}

/// バックグラウンドスレッドで実行する保存処理の結果。
enum PendingSaveResult {
    /// 保存前バックアップ（`config.toml.bak`）の作成に失敗し、安全のため
    /// 保存そのものを中止した。
    BackupFailed(String),
    /// `AppConfig::save()` が失敗した。
    SaveFailed(String),
    /// 保存に成功した。`warnings` は `validate()` が返した警告文。
    /// `keyboard_model` は保存時点のスナップショット——保存は非同期で
    /// 完了までの間にユーザーが`self.config`をさらに編集しうるため、
    /// `poll_pending_save`側で「今の`self.config`」を読むと実際に保存された
    /// 値とずれる（`config_loaded_model`の更新元として誤る、code-review指摘）。
    Saved {
        warnings: Vec<String>,
        keyboard_model: awase::scanmap::KeyboardModel,
        /// 保存した `to_save` の複製。成功後の `base` にする（ADR-201 決定3）。
        saved: Box<awase::config::AppConfig>,
    },
}

impl SettingsApp {
    fn new(cc: &eframe::CreationContext<'_>, adr192_warning_context: bool) -> Self {
        setup_fonts(&cc.egui_ctx);
        // CLI引数でconfigパスが明示されている場合は自己修復しない（ADR-178 決定2）。
        if cli_arg_config_path().is_none() {
            ensure_default_config_exists();
        }
        let config_path = find_config_path();
        let (config, config_load_state) = match awase::config::AppConfig::load(&config_path) {
            Ok(cfg) => (cfg, awase::config::ConfigLoadState::Loaded),
            Err(e) => {
                let state = awase::config::classify_load_error(&e);
                tracing::warn!("Config load failed: {e} (classified as {state:?}), using defaults");
                (default_config(), state)
            }
        };
        // config_load_state == Loadedのときのみ発火する（round v14 B2対応）:
        // 読み込みに失敗しdefault_config()にフォールバックした場合、
        // GeneralConfig::default()のlayouts_dirは"config"（出荷値"layout"とは
        // 別物、src/config.rs参照）であり、これを書き込み先に使うと
        // %LOCALAPPDATA%\awase\config\に同梱6ファイルを誤生成してしまう。
        if cli_arg_config_path().is_none()
            && config_load_state == awase::config::ConfigLoadState::Loaded
        {
            ensure_default_layouts_exist(&config.general.layouts_dir);
        }
        let available_layouts = scan_layout_names(&config.general.layouts_dir);
        let config_loaded_model = config.general.keyboard_model;
        let base = config.clone();

        let mut app = Self {
            config,
            base,
            config_path,
            config_load_state,
            show_dangerous_save_confirm: false,
            status: String::new(),
            active_tab: initial_tab_from_env(),
            available_layouts,
            new_engine_on: NewComboBuf::default(),
            new_engine_off: NewComboBuf::default(),
            new_ime_on: NewComboBuf::default(),
            new_ime_off: NewComboBuf::default(),
            new_ime_toggle: NewComboBuf::default(),
            new_keymap_app: String::new(),
            new_keymap_from_ctrl: false,
            new_keymap_from_shift: false,
            new_keymap_from_main: String::new(),
            new_keymap_to_main: String::new(),
            new_keymap_ime_off: false,
            capturing: None,
            new_disable_app: String::new(),
            // 配列編集タブの状態は「配列編集」タブを開くまで読み込まない
            // （ensure_layout_loaded 参照）。起動時に毎回 .yab を同期的に
            // 読み込むと、ウィンドウ生成〜最初の描画までの間が延び、実機で
            // 「黒い画面が出てから編集画面が出る」形で体感された。
            layout: empty_yab_layout(),
            layout_file_path: None,
            layout_file_path_buf: String::new(),
            layout_current_face: Face::Normal,
            layout_selected_pos: None,
            layout_clipboard_history: Vec::new(),
            layout_edit_kind: ValueKind::None,
            layout_edit_value: String::new(),
            layout_edit_special_idx: 0,
            layout_edit_origin: None,
            layout_edit_origin_is_sequence: false,
            layout_edit_last_seen: None,
            ime_composing: false,
            ime_event_this_frame: false,
            kana_table: KanaTable::build(),
            layout_modified: false,
            layout_status: String::new(),
            layout_loaded: false,
            layout_loaded_ok: false,
            layout_loaded_model: None,
            layout_pending_open: None,
            layout_pending_save_as: None,
            pending_layout_discard: None,
            show_cancel_layout_confirm: false,
            pending_status_notes: Vec::new(),
            config_loaded_model,
            pending_save: None,
            scancode_map_view: None,
            scancode_map_last_message: None,
            scancode_apply_confirm: None,
            scancode_restart_pending: false,
            scancode_restart_confirm: false,
            scancode_close_confirm: false,
            startup_diagnostics: Vec::new(),
            // recompute_diagnostics() が直後に実体で上書きする。
            auto_start_registered: false,
            adr192_warning_context,
            adr192_replacement_undo: None,
            adr192_replacement_preview: None,
            keymap_learn_rx: None,
            keymap_learn_progress: None,
            keymap_learn_finished: false,
            keymap_learn_status: None,
            keymap_learn_child: None,
            keymap_learn_stderr_handle: None,
            keymap_learn_mode: keymap_learn_launcher::LearnMode::Learn,
            keymap_table_state: None,
            keymap_env_probe: keymap_learn_status::EnvProbe::new(std::time::SystemTime::now()),
        };
        app.recompute_diagnostics();
        app
    }

    /// `apply()` の実処理。`config_load_state` が `Dangerous`（読み込み失敗で
    /// 初期値を表示中）のときは呼び出し元（`apply()`）で確認を挟んでから
    /// これを呼ぶこと（ADR-099 決定4）。
    /// 保存前バックアップ＋`AppConfig::save()`（ADR-099 決定3、fsync+
    /// rename・失敗時最大200msリトライ）をバックグラウンドスレッドへ
    /// 委譲して起動する。呼び出し元スレッド（egui の UI スレッド）は
    /// 一切ブロックしない。完了は `poll_pending_save()` が毎フレーム
    /// ノンブロッキングで確認する。
    ///
    /// コードレビュー指摘: 以前はこの関数自体が `AppConfig::save()` を
    /// 同期呼び出ししており、rename が失敗するケース（AV/OneDrive 等の
    /// ロック）で設定ウィンドウ全体が最大200ms再描画不能になっていた。
    /// `crates/awase-windows/src/tray.rs::save_auto_start_config`
    /// （こちらはエンジンスレッド上で動くため ADR-099 round2 SF-1 で
    /// 別途トレードオフとして許容済み）とは異なり、こちらは最も高頻度に
    /// 呼ばれる呼び出し元（「適用」ボタン）であり、非同期化の効果が大きい。
    ///
    /// ADR-126でガード(A)/(B)を分離した結果、意図的に閾値を超えている
    /// （2つの独立した目的のガードを1つの条件式へ混ぜたことがround4/5の
    /// バグの原因だったため、無理に関数分割で短縮しない）。
    #[expect(clippy::too_many_lines)]
    fn apply_confirmed(&mut self) {
        if self.pending_save.is_some() {
            // 前回の保存がまだ完了していなければ多重に起動しない。
            // コードレビュー指摘: ボタン自体は無効化していないため、
            // 連打すると何も起きていないように見えてしまう。ステータスで
            // 「保存中」を明示し、無反応に見えないようにする。
            self.status = "保存中です。少々お待ちください…".to_string();
            return;
        }

        // code-review指摘: 前回呼び出しがガード等で早期returnした場合に
        // 積んだままの警告が次回に紛れ込まないよう、関数冒頭で必ずクリアする
        // （以前はガード(A)より後にあり、ガード(A)がreturnする経路では
        // クリアされないままになっていた）。
        self.pending_status_notes.clear();

        // 2026-09-05 の stale read-modify-write（GUIに編集ウィジェットが無い
        // `keys.ime_detect` 等を、古い読み込み時の値で上書きして外部エディタでの編集が
        // 消える）への対策は、以前はここでディスクから画面に無い項目を読み直していた。
        // ADR-201 決定3 の三者比較（`self.base` から変えた項目だけを保存直前のディスクへ
        // 書く）で構造的に不要になったので削除した（回帰テストは `awase::config_save`）。

        // /code-review指摘（PR #127、2回目）: self.configはこの直後に
        // AppConfig::from(validated)で上書きされるため、事前の
        // `self.config.clone()`はvalidate()に渡した瞬間に捨てられる
        // 無駄なdeep clone（keymaps/app_overridesのVecまで含む）だった。
        // mem::takeで元の値をmoveし、cloneを避ける。
        // ADR-207: 撤去済みキーの通知は、この保存（`save_edit`/`save`）でファイルから消えるので、
        // 保存直後の警告には出さない（出すと「削除してください」が、消したのと同じ保存で表示される）。
        let removed_notices = self.config.removed_notices().to_vec();
        let (validated, mut warnings) = std::mem::take(&mut self.config).validate();
        warnings.retain(|w| !removed_notices.contains(w));
        if !warnings.is_empty() {
            self.status = format!("警告: {}", warnings.join("; "));
        }
        // /code-review指摘: 以前はvalidate()の戻り値（confirm_mode="speculative"
        // → two_phase正規化等を含む）を警告文の生成にしか使わず、保存対象は
        // 未検証のself.configのcloneだった。設定画面がconfirm_modeを一切
        // 表示しなくなった今、この正規化はユーザーが手で直す手段が無いため、
        // 保存されずに警告だけが「適用」を押すたび永遠に再表示され続けていた。
        // validated側をself.configにも反映し、保存対象にする。
        self.config = awase::config::AppConfig::from(validated);

        if self.layout_modified
            && let Some(loaded_model) = self.layout_loaded_model
            && loaded_model != self.config.general.keyboard_model
        {
            self.status = "配列編集に未保存の変更がありますが、読み込み時と異なるキーボード配列に変更されているため保存できません。キーボード配列を元に戻して適用するか、配列編集タブで変更を破棄してキーボード配列に合った配列を開き直してください。（この変更は下部のバナーが示す未保存の配列編集と同じものです）".to_string();
            // /code-review指摘: この時点で`self.config`は既に検証済みの新しい
            // 値に上書き済み（540行目）——中止するのはディスクへの書き込みで
            // あって`self.config`のロールバックではない。診断リストを
            // 再計算しないと、変更後の`self.config`と食い違う古い診断が
            // 画面上部に残り続ける。
            self.recompute_diagnostics();
            return;
        }

        let default_layout_path = resolve_layouts_dir(&self.config.general.layouts_dir)
            .join(&self.config.general.default_layout);
        if default_layout_path.exists()
            && let Err(e) =
                load_yab_layout(&default_layout_path, self.config.general.keyboard_model)
        {
            if self.config_loaded_model != self.config.general.keyboard_model {
                self.status = format!(
                    "現在の既定の配列ファイル（{}）が、これから適用するキーボード配列で読み込めないため保存できません。default_layoutをそのキーボード配列に合ったファイルに変更するか、キーボード配列を元に戻してください（{e}）。",
                    self.config.general.default_layout
                );
                // /code-review指摘: 上のガード(A)と同様、`self.config`は
                // 既に新しい値なので中止前に診断を再計算する。
                self.recompute_diagnostics();
                return;
            }
            self.pending_status_notes.push(format!(
                "既定の配列ファイル{}を読み込めません（{e}）。awaseエンジンはこの配列を読み込めない状態です",
                self.config.general.default_layout
            ));
        }

        // 配列編集タブの未保存編集を`.yab`へ書き込めない場合でも、それだけを
        // 理由に他タブの設定変更まで保存不能にしない（premortem R5-1と同じ
        // 原則——配列編集タブに閉じた問題が、無関係な設定の保存を巻き込んでは
        // ならない）。`.yab`書き込みだけをスキップし、警告を添えて
        // config.toml側の保存は続行する。実際のディスクI/Oエラー
        // （`layout_write_to_path`の`Err`）はこれとは別に、部分適用を避ける
        // ため引き続き適用全体を中止する。
        let mut saved_layout_name = None;
        if self.layout_modified {
            if !self.layout_loaded_ok {
                self.pending_status_notes.push(
                    "配列ファイルを読み込めていないため配列の変更は保存されていません".to_string(),
                );
            } else if let Some(path) = self.layout_file_path.clone() {
                if path != default_layout_path {
                    self.pending_status_notes.push(
                        "この配列ファイルは現在の配列フォルダ／既定の配列と異なるため、awaseエンジンには反映されません"
                            .to_string(),
                    );
                }
                if let Err(e) = self.layout_write_to_path(&path, true, false) {
                    self.status = e;
                    // /code-review指摘: 上の2ガードと同様、中止前に
                    // `self.config`変更後の診断を再計算する。
                    self.recompute_diagnostics();
                    return;
                }
                saved_layout_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string());
            } else {
                self.pending_status_notes.push(
                    "配列ファイルの保存先が未設定のため配列の変更は保存されていません".to_string(),
                );
            }
        }
        // /code-review指摘（PR #133）: self.config はここで既に正規化済みの
        // 新しい値に置き換わっている。診断リストの再計算をバックグラウンド
        // 保存の結果（Saved分岐）だけに任せると、保存が BackupFailed/
        // SaveFailed で失敗した場合に self.config は変わっているのに
        // 診断リストだけ古いままになる。保存の成否によらず、config が
        // 変わった時点で再計算する。
        self.recompute_diagnostics();
        let clone = self.config.clone();
        let base = self.base.clone();

        let config_path = self.config_path.clone();
        let is_dangerous = matches!(
            self.config_load_state,
            awase::config::ConfigLoadState::Dangerous(_)
        );

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // 保存前バックアップ: config_load_state が Dangerous のとき、既存
            // ファイルを一度だけ config.toml.bak へ退避する（round1 指摘 M4:
            // 無条件だと2回目の適用で「壊れた元ファイルのバックアップ」自体を
            // 上書きしてしまう）。
            //
            // コードレビュー指摘 C2: バックアップに失敗しても以前は
            // `tracing::warn!` するだけで保存を続行しており、Dangerous を招いた
            // 原因（PermissionDenied・共有違反など）はバックアップの
            // 読み取り＝コピーも失敗させやすいため、最もバックアップが必要な
            // 場面でこそ原本が無防備に上書きされ得た。バックアップ対象の
            // 既存ファイルがあるのにコピーに失敗した場合は、保存そのものを
            // 中止しユーザーに見える形でエラーを出す。
            if is_dangerous {
                let bak_path = config_path.with_extension("toml.bak");
                if config_path.exists() && !bak_path.exists() {
                    if let Err(e) = std::fs::copy(&config_path, &bak_path) {
                        let _ = tx.send(PendingSaveResult::BackupFailed(format!(
                            "既存の {} をバックアップできませんでした（{e}）。\
                             安全のため保存を中止しました。",
                            config_path.display()
                        )));
                        return;
                    }
                    tracing::info!("Backed up unreadable config to {}", bak_path.display());
                }
            }

            // Dangerous（読み込みに失敗して既定値を表示中）は `base` が意味を持たないので、
            // 今と同じ全体の書き出し（上でバックアップ済み）。それ以外は差分だけ書く。
            let result = if is_dangerous {
                clone.save(&config_path)
            } else {
                awase::config_save::save_edit(&clone, &base, &config_path)
            };
            match result {
                Ok(()) => {
                    let _ = tx.send(PendingSaveResult::Saved {
                        warnings,
                        keyboard_model: clone.general.keyboard_model,
                        saved: Box::new(clone),
                    });
                }
                Err(e) => {
                    let _ = tx.send(PendingSaveResult::SaveFailed(e.to_string()));
                }
            }
        });
        if let Some(name) = saved_layout_name {
            self.pending_status_notes
                .insert(0, format!("配列 {name} を含む"));
        }
        self.pending_save = Some(rx);
    }

    /// `apply_confirmed()` がバックグラウンドスレッドへ委譲した保存処理の
    /// 完了を毎フレームノンブロッキングで確認し、完了していれば
    /// `status`/`config_load_state` を更新する。
    fn poll_pending_save(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending_save else {
            return;
        };
        match rx.try_recv() {
            Ok(PendingSaveResult::Saved {
                warnings,
                keyboard_model,
                saved,
            }) => {
                // ADR-201 決定3: 成功で `base` を保存した値にする（保存後にディスクを読み直さない）。
                self.base = *saved;
                let mut parts = vec!["設定を保存しました".to_string()];
                parts.append(&mut self.pending_status_notes);
                if !warnings.is_empty() {
                    parts.push(format!("警告: {}", warnings.join("; ")));
                }
                self.status = if parts.len() == 1 {
                    parts.remove(0)
                } else {
                    let head = parts.remove(0);
                    format!("{head}（{}）", parts.join(" / "))
                };
                self.config_load_state = awase::config::ConfigLoadState::Loaded;
                // code-review指摘: `self.config.general.keyboard_model`は
                // 非同期保存の完了を待つ間にユーザーがさらに編集していると
                // 「実際に保存された値」とずれる。送信元でスナップショットした
                // `keyboard_model`を使う。
                self.config_loaded_model = keyboard_model;
                // apply_confirmed() は保存開始前にも recompute_diagnostics()
                // を呼ぶが、その時点で config_load_state がまだ Dangerous
                // だった場合はガードに掛かり何もしない。Dangerous から
                // 復帰する保存が成功したこの分岐でも改めて呼び直す必要がある。
                self.recompute_diagnostics();
                send_reload_config_message();
                self.pending_save = None;
            }
            Ok(PendingSaveResult::BackupFailed(msg)) => {
                self.status = format!("保存失敗: {msg}");
                self.pending_status_notes.clear();
                self.pending_save = None;
            }
            Ok(PendingSaveResult::SaveFailed(e)) => {
                self.status = format!("保存失敗: {e}");
                self.pending_status_notes.clear();
                self.pending_save = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // まだ完了していない。ポーリングを継続するため再描画を要求する。
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending_save = None;
            }
        }
    }

    /// ADR-195段階6: 学習プロセス(`awase-keymap-learn-win.exe`)を子プロセスとして
    /// 起動する。対象プロセスの一時停止・keepalive等は不要
    /// (`is_keymap_learn_process_name`によるawase.exe側の恒久バイパス、ADR195-T1)。
    fn start_keymap_learning(&mut self) {
        self.start_keymap_process(keymap_learn_launcher::LearnMode::Learn);
    }

    /// ADR196-T4: `mode`で`awase-keymap-learn-win`を起動する(学習・採用・軽量再検証で共通)。
    fn start_keymap_process(&mut self, mode: keymap_learn_launcher::LearnMode) {
        // code-review指摘: 呼び出し元(「学習を開始」ボタン)はkeymap_learn_rx.is_some()の
        // 間ボタンを無効化しているが、それだけに頼ると、万一二重に呼ばれた場合に前の
        // Arc<Mutex<Child>>と読み取りスレッドを黙って上書きし、古い子プロセスをkillする
        // 手段(keymap_learn_child)を失ったまま野良稼働させてしまう(実キー注入を行う
        // プロセスが2つ同時に動く事故になりうる)。関数自身でも二重起動を防ぐ。
        if self.keymap_learn_rx.is_some() {
            return;
        }
        let exe_path = awase::paths::resolve_relative_to_exe("awase-keymap-learn-win.exe");
        // 見つからないときにOSのエラー文だけを出すと原因が分かりにくい（PATH検索へのフォールバックも
        // 避けるため、起動の前に存在を確かめる）。
        if !exe_path.exists() {
            self.keymap_learn_status = Some(format!(
                "学習プロセス（awase-keymap-learn-win.exe）が見つかりません（{}）。\
                 awase.exe と同じフォルダに置かれているか確認してください",
                exe_path.display()
            ));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let mut child = match keymap_learn_launcher::spawn_learning_process(&exe_path, mode) {
            Ok(child) => child,
            Err(e) => {
                self.keymap_learn_status = Some(format!(
                    "{} を起動できませんでした（{e}）",
                    exe_path.display()
                ));
                return;
            }
        };
        let stdout = match keymap_learn_launcher::take_learning_stdout(&mut child) {
            Ok(stdout) => stdout,
            Err(e) => {
                // code-review指摘: ここで単にreturnすると、既に起動済み(実キー注入を
                // 行いうる)のchildがどこにも保持されないままDropされる。std::process::
                // ChildのDropはプロセスをkillしない(ハンドルを閉じるだけ)ため、標準出力
                // 取得に失敗しただけの子プロセスが野良のまま動き続けてしまう。
                let _ = child.kill();
                self.keymap_learn_status = Some(format!(
                    "学習プロセスの標準出力を取得できませんでした（{e}）"
                ));
                return;
            }
        };
        // code-review指摘: 標準エラーの取得失敗は致命的ではない(失敗理由の表示が
        // 簡素になるだけ)ので、学習プロセス自体の起動は止めない。
        self.keymap_learn_stderr_handle = keymap_learn_launcher::take_learning_stderr(&mut child)
            .ok()
            .map(|stderr| {
                std::thread::spawn(move || {
                    keymap_learn_launcher::drain_learning_stderr_lines_logged(
                        stderr,
                        keymap_learn_launcher::learning_log_path(mode).as_deref(),
                    )
                })
            });
        // Arc<Mutex<Child>>で共有し、UIの「キャンセル」ボタン・on_exit・読み取りスレッドの
        // いずれからも同じChildをkill()/wait()できるようにする(標準出力は上で取り出し済みなので
        // 読み取りループ自体はこのロックを取らない)。
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        self.keymap_learn_child = Some(std::sync::Arc::clone(&child));
        std::thread::spawn(move || {
            let result = keymap_learn_launcher::drain_learning_output(stdout, |line| {
                let _ = tx.send(Ok(line));
            });
            if let Err(e) = result {
                let _ = tx.send(Err(format!("学習プロセスの出力読み取りに失敗（{e}）")));
            }
            // code-review指摘: lock()が毒(他スレッドがロック保持中にpanic)を返すと
            // 単に諦めてはいけない。ここは資源の後始末(reap)専用で、内部不変条件の
            // 破損を気にする場面ではないため、毒付きでもガードを回収して続行する。
            // ロックを握ったままwait()すると、子が生きている間UIのkill_keymap_learn_child()が
            // lock()で固まる。短いtry_wait()ポーリングでロックを都度手放す。
            loop {
                let exited = {
                    let mut guard = match child.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    !matches!(guard.try_wait(), Ok(None))
                };
                if exited {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        self.keymap_learn_rx = Some(rx);
        self.keymap_learn_mode = mode;
        self.keymap_learn_progress = None;
        self.keymap_learn_finished = false;
        self.keymap_learn_status = Some("起動中…".to_string());
    }

    /// 表ファイルが変わりうる終了(結果行・異常終了・エラー)後の共通処理。状態表示を
    /// 破棄し、IME本体版も取り直させる(学習中にIMEが更新された場合に備える)。
    fn invalidate_keymap_table_state(&mut self) {
        self.keymap_table_state = None;
        self.keymap_env_probe.request_reprobe();
    }

    /// 子プロセスが結果行を返して終わったときの後始末。
    fn finish_keymap_process(&mut self) {
        self.keymap_learn_rx = None;
        self.keymap_learn_child = None;
        self.invalidate_keymap_table_state();
    }

    /// 較正パネル表示時に呼ぶ。現在のIME本体版の取得(ブロックしうるWin32呼び出し)を
    /// 別スレッドで走らせ、結果が届くまでは(古い版で誤った状態を出さないよう)状態表示を
    /// 更新しない。
    fn refresh_keymap_table_state(&mut self, ctx: &egui::Context) {
        if self.keymap_env_probe.needs_start() {
            #[cfg(windows)]
            {
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ctx.clone();
                let start = self.keymap_env_probe.process_start;
                std::thread::spawn(move || {
                    let (ime, fingerprint) = awase_keymap_learn_win::probe_current_ime()
                        .map_or((None, None), |(ime, fp)| (ime, Some(fp)));
                    let _ = tx.send(keymap_learn_status::EnvSnapshot {
                        version: awase_keymap_learn_win::probe_gji_env_version(start),
                        custom_keymap_without_prediction:
                            awase_keymap_learn_win::probe_custom_keymap_without_prediction(),
                        fingerprint,
                        ime,
                    });
                    ctx.request_repaint();
                });
                self.keymap_env_probe.attach(rx);
            }
            #[cfg(not(windows))]
            {
                let _ = ctx;
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = tx.send(keymap_learn_status::EnvSnapshot::UNKNOWN);
                self.keymap_env_probe.attach(rx);
            }
        }
        if self.keymap_env_probe.poll() {
            self.keymap_table_state = None;
        }
        if self.keymap_table_state.is_none() && !self.keymap_env_probe.is_pending() {
            self.keymap_table_state = Some(load_keymap_table_state(
                self.keymap_env_probe.current(),
                self.keymap_env_probe.custom_keymap_without_prediction(),
                self.config.general.use_learned_keymap_table,
                self.keymap_env_probe.fingerprint(),
                self.keymap_env_probe.ime(),
            ));
        }
    }

    /// 実行中の学習プロセスを強制終了する（UIの「キャンセル」ボタン、および
    /// `on_exit`〈ウィンドウを閉じたとき〉から呼ぶ）。実キー注入を行う子プロセスを
    /// 止める手段がUIに無いと、ウィンドウを閉じても・ハングしても
    /// タスクマネージャ頼みになってしまうため。
    fn cancel_keymap_learning(&mut self) {
        self.kill_keymap_learn_child();
        self.keymap_learn_rx = None;
        self.invalidate_keymap_table_state();
        self.keymap_learn_status = Some("キャンセルしました。".to_string());
    }

    /// `keymap_learn_child`が保持している子プロセスを(生きていれば)強制終了して
    /// 手放す。`cancel_keymap_learning`(ユーザー操作)だけでなく、`poll_keymap_learn`の
    /// 異常系(標準出力読み取りエラー・resultを送らず切断)からも呼ぶ——標準出力の
    /// 読み取りスレッドは`drain_learning_output`が`Err`を返しても直後に`child.wait()`
    /// するだけでkillはしない。実キー注入を行いうる子プロセスがハングしている場合、
    /// killせずに`keymap_learn_child`を手放すと、UIから二度とkillする手段が無い
    /// まま野良で動き続ける(code-review指摘)。
    fn kill_keymap_learn_child(&mut self) {
        if let Some(child) = self.keymap_learn_child.take() {
            // code-review指摘: lock()が毒を返しても`if let Ok(...)`で黙って諦めると、
            // 実キー注入を行いうる子プロセスをkillせずに手放してしまい、UIには
            // 「キャンセルしました」等の成功メッセージだけが残って二度とkillする
            // 手段が無くなる。killは内部不変条件に依存しない操作なので、毒付きでも
            // ガードを回収してkillを試みる。
            let mut guard = match child.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = guard.kill();
        }
    }

    /// `start_keymap_learning()` が起動した学習プロセスの標準出力を毎フレーム
    /// ノンブロッキングで確認する。`poll_pending_save`と同じパターン
    /// (受信できるだけ受信してから、空なら`request_repaint`で再描画を予約)。
    fn poll_keymap_learn(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.keymap_learn_rx else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(Ok(line)) if !self.keymap_learn_mode.accepts(&line) => {}
                Ok(Ok(keymap_learn_launcher::LearnLine::Progress(p))) => {
                    self.keymap_learn_progress = Some(p);
                    self.keymap_learn_status = Some("測定中…".to_string());
                }
                Ok(Ok(keymap_learn_launcher::LearnLine::Result(outcome))) => {
                    self.keymap_learn_finished = matches!(
                        outcome,
                        keymap_learn_launcher::LearnOutcome::Success
                            | keymap_learn_launcher::LearnOutcome::SuccessWithWarnings
                    );
                    self.keymap_learn_status = Some(match outcome {
                        keymap_learn_launcher::LearnOutcome::Success => {
                            "完了しました。".to_string()
                        }
                        keymap_learn_launcher::LearnOutcome::SuccessWithWarnings => {
                            "完了しましたが、一部観測に警告がありました。".to_string()
                        }
                        keymap_learn_launcher::LearnOutcome::Failure => {
                            // code-review指摘: 標準出力の`result status=failure`行には
                            // 理由が含まれない(`awase-keymap-learn-win`は理由文を標準
                            // エラーへ書く)。`result`行送信の時点で子プロセスの終了・
                            // 標準エラーのEOFは目前のはずなので、joinはここで短時間しか
                            // ブロックしない。
                            let reason = self
                                .keymap_learn_stderr_handle
                                .take()
                                .and_then(|h| h.join().ok())
                                .flatten();
                            match reason {
                                Some(reason) => format!("学習に失敗しました: {reason}"),
                                None => "学習に失敗しました。".to_string(),
                            }
                        }
                    });
                    self.finish_keymap_process();
                    break;
                }
                Ok(Ok(keymap_learn_launcher::LearnLine::Adopt(ok))) => {
                    self.keymap_learn_status = Some(if ok {
                        "学習結果を使う設定にしました。".to_string()
                    } else {
                        "学習結果の採用に失敗しました。".to_string()
                    });
                    self.finish_keymap_process();
                    break;
                }
                Ok(Ok(keymap_learn_launcher::LearnLine::Revalidate(outcome))) => {
                    use keymap_learn_launcher::RevalidateOutcome as R;
                    self.keymap_learn_status = Some(
                        match outcome {
                            R::Passed => "再検証に合格しました。学習表をそのまま使います。",
                            R::Invalidated => {
                                "再検証で精度が足りず、学習表を無効にしました。学習をやり直してください。"
                            }
                            R::Failure => "再検証を完了できませんでした。",
                        }
                        .to_string(),
                    );
                    self.finish_keymap_process();
                    break;
                }
                Ok(Err(e)) => {
                    self.keymap_learn_status = Some(e);
                    self.keymap_learn_rx = None;
                    self.kill_keymap_learn_child();
                    self.invalidate_keymap_table_state();
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint();
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // 進捗を何行か報告した後でクラッシュした場合でも(「起動中…」からは
                    // 既に進んでいても)、resultを送らずに終了したことを必ず伝える。
                    // ここを「起動中…」のときだけに限定すると、進捗報告後にクラッシュした
                    // ケースでステータスが「測定中…」のまま固まって見えてしまう。
                    self.keymap_learn_status =
                        Some("学習プロセスが結果を送らずに終了しました。".to_string());
                    self.keymap_learn_rx = None;
                    self.kill_keymap_learn_child();
                    self.invalidate_keymap_table_state();
                    break;
                }
            }
        }
    }

    /// 「適用」ボタンのハンドラ。`config_load_state` が `Dangerous`
    /// （読み込み失敗により現在初期値を表示中）なら、無条件保存の代わりに
    /// 確認モーダルを開く（`show_dangerous_save_confirm`、実処理は
    /// `apply_confirmed()`）。それ以外は通常通り即保存する。
    fn apply(&mut self) {
        // /code-review指摘: グローバルCtrl+Sハンドラや「適用」ボタンの
        // 有効/無効化には確認モーダル表示中の抑止を入れたが、`apply()`
        // 自体には無かった。3択キャンセル確認・配列破棄確認が開いている間に
        // 何らかの経路で`apply()`が呼ばれると、その確認が尋ねている変更を
        // そのまま保存してしまう（確認モーダルを実質無視できる）。呼び出し元
        // ごとに同じ条件を重複させるのではなく、ここで一元的に拒否する。
        if self.show_cancel_layout_confirm || self.pending_layout_discard.is_some() {
            self.status = "他の確認が表示されています。先にそちらへ答えてください。".to_string();
            return;
        }
        if matches!(
            self.config_load_state,
            awase::config::ConfigLoadState::Dangerous(_)
        ) {
            self.show_dangerous_save_confirm = true;
        } else {
            self.apply_confirmed();
        }
    }

    fn cancel(&mut self) {
        if self.pending_save.is_some() {
            self.status = "保存中です。少々お待ちください…".to_string();
            return;
        }
        // /code-review指摘: 配列破棄確認モーダル（`pending_layout_discard`、
        // ツールバー「開く」「再読み込み」「パス欄Enter」経由）が既に表示中に
        // ここへ到達すると、この直後の`layout_modified`分岐で
        // `show_cancel_layout_confirm`まで立ってしまい、非ブロッキングな
        // `egui::Window`が2つ同時に描画される（round2 R2-8と同型）。
        if self.pending_layout_discard.is_some() {
            self.status = "他の確認が表示されています。先にそちらへ答えてください。".to_string();
            return;
        }
        // コードレビュー指摘: 確認モーダル（`show_dangerous_save_confirm_modal`）は
        // `egui::Modal` のような背景ブロッキングを持たないため、モーダル表示中でも
        // 下部パネルの「キャンセル」ボタンが押せてしまう。ここで cancel() が
        // 呼ばれた場合はモーダルの前提（Dangerous 状態）が解消されるため、
        // 開いたままのモーダルが状態と矛盾しないよう必ず閉じる。
        self.show_dangerous_save_confirm = false;
        if self.layout_modified {
            self.show_cancel_layout_confirm = true;
            return;
        }
        self.cancel_config_only();
    }

    fn cancel_config_only(&mut self) {
        match awase::config::AppConfig::load(&self.config_path) {
            Ok(cfg) => {
                self.available_layouts = scan_layout_names(&cfg.general.layouts_dir);
                self.config_loaded_model = cfg.general.keyboard_model;
                self.base = cfg.clone();
                self.config = cfg;
                self.config_load_state = awase::config::ConfigLoadState::Loaded;
                self.status = "変更を破棄しました".to_string();
            }
            Err(e) => {
                self.config_load_state = awase::config::classify_load_error(&e);
                self.status = format!("読み込み失敗: {e}");
            }
        }
        self.recompute_diagnostics();
    }

    fn cancel_config_and_layout(&mut self) {
        self.cancel_config_only();
        let Some(path) = self.layout_file_path.clone() else {
            // /code-review指摘: `layout_file_path`が`None`のまま
            // `layout_modified`が真になることは通常の操作では起きない
            // （`layout_modified`を立てる経路はすべて`layout_selected_pos`を
            // 前提とし、それには`ensure_layout_loaded`——F8によりパスを
            // 必ず確定させる——を経由する必要があるため）。ただし万一
            // 到達した場合、`cancel_config_only()`が直前に上書きした
            // 「変更を破棄しました」は配列側が実際には破棄されていないのに
            // 成功したと誤解させる。`layout_modified`は真のまま残すのが
            // 正確なので、ここでは状態を変えず、誤解を招くメッセージだけ
            // 訂正する。
            self.status =
                "設定は破棄しましたが、配列編集の保存先が未設定のため配列側は元に戻せませんでした"
                    .to_string();
            return;
        };
        match load_yab_layout(&path, self.config.general.keyboard_model) {
            Ok((ly, lint_warnings)) => {
                self.layout = ly;
                self.layout_modified = false;
                self.layout_loaded_ok = true;
                self.layout_loaded_model = Some(self.config.general.keyboard_model);
                self.clear_layout_edit_selection();
                self.status = append_lint_warnings(
                    "設定と配列編集を破棄しました".to_string(),
                    &lint_warnings,
                );
            }
            Err(e) => {
                self.layout_loaded_ok = false;
                self.layout_loaded_model = None;
                self.clear_layout_edit_selection();
                self.status = format!("読み込み失敗: {e}");
            }
        }
    }

    /// 起動時設定診断（ADR-116）を再計算する。`config.validate()` の警告と、
    /// `layouts_dir` 内の全 `.yab` の読込失敗/`yab::lint()` 警告を集める。
    ///
    /// `config_load_state` が `Dangerous`（`config.toml` の読込自体に失敗し
    /// `default_config()` を表示中）のときは何もしない——その既定設定を
    /// 診断しても無意味な結果が、本当に重要な「読込失敗」という赤字警告
    /// （`config_path_panel`）の隣に並ぶだけになる。
    ///
    /// `config.validate()` は `self.config.clone()` に対して呼び、
    /// `self.config` 自体は変更しない（`apply_confirmed` の `mem::take` +
    /// 書き戻しパターンはここでは使わない）。書き戻すと `validate_layouts`
    /// の正規化（`..` を含むパスを `"layout"` に書き換える）が確定して
    /// しまい、ユーザーがまだ「適用」を押していないのに画面表示上の
    /// `layouts_dir` が黙って変わる（`recompute_diagnostics` は保存や
    /// キャンセルとは無関係な複数箇所から呼ばれるため、この副作用は
    /// 許容できない）。
    fn recompute_diagnostics(&mut self) {
        if matches!(
            self.config_load_state,
            awase::config::ConfigLoadState::Dangerous(_)
        ) {
            self.startup_diagnostics.clear();
            return;
        }

        let layouts_dir = resolve_layouts_dir(&self.config.general.layouts_dir);
        let mut diagnostics = scan_yab_files_for_diagnostics(&layouts_dir);

        // ここは apply_confirmed の mem::take + 書き戻しパターンを**あえて
        // 使わない**（Opus敵対的レビュー指摘、r3→r4）。書き戻すと
        // `validate_layouts` の正規化（".." 含みパスを "layout" へ書き換え）
        // が `self.config` に確定してしまい、ユーザーがまだ「適用」を押して
        // いないのに画面表示上の `layouts_dir` が黙って変わる（例:
        // 設定画面を開いただけで "../foo" が "layout" に見える）。
        // `apply_confirmed` は正規化を保存対象にする必要があるため書き戻しが
        // 正しいが、ここは警告文を覗くだけなので clone で十分——
        // `AppConfig` は小さく、この関数はユーザー操作のたび（毎フレームでは
        // ない）にしか呼ばれない。
        let (_, warnings) = self.config.clone().validate();
        diagnostics.extend(warnings);

        // Defender の Behavior:Win32/Persistence.A!.ml 誤検知対策
        // （2026-09-07）で awase.exe 側のバックグラウンド自己修復を廃止した
        // ため、config.toml とレジストリ実体がズレていても awase.exe は
        // ログにしか記録しない。ユーザーへの可視化はここ（設定画面を開いた
        // ときの診断）で行う方針。
        //
        // 「自動起動」チェックボックス自体は config.toml ではなく
        // `autostart_bridge::is_registered()`（レジストリ実体）を真実源として
        // 表示する（Opus敵対的レビュー指摘 Major 6、2026-09-07: 以前は
        // config.toml を真実源にしていたため、レジストリ側の操作が失敗した
        // 場合にチェックボックス表示が実状態と食い違ったまま固まる経路が
        // あった）。ここでの診断はそれとは別に、config.toml に記録された
        // 「最後にユーザーが選んだ意図」と実体がズレていること自体を知らせる
        // （MSIの再インストールでRunキーが復活する等、外部要因でズレうる）。
        let auto_start_configured = self.config.general.auto_start == "enabled";
        self.auto_start_registered = autostart_bridge::is_registered();
        let auto_start_registered = self.auto_start_registered;
        if auto_start_configured && !auto_start_registered {
            diagnostics.push(
                "config.toml では自動起動が有効になっていますが、Windowsの自動起動登録が\
                 見つかりません。上の「自動起動」チェックボックスをクリックして登録してください。"
                    .to_string(),
            );
        } else if !auto_start_configured && auto_start_registered {
            diagnostics.push(
                "config.toml では自動起動が無効になっていますが、Windowsには自動起動登録が\
                 残っています（再インストール等が原因の可能性があります）。解除したい場合は\
                 上の「自動起動」チェックボックスをクリックして解除してください。このまま\
                 有効な状態として維持したい場合は、一度オフにしてから再度オンにすると\
                 config.tomlの記録もWindowsの実体と一致します。"
                    .to_string(),
            );
        }

        self.startup_diagnostics = diagnostics;
    }

    /// 現在編集している config.toml の実パスを常時表示する上部パネル。
    ///
    /// awase.exe と awase-settings.exe はそれぞれ独立に config.toml のパスを
    /// 解決する（find_config_path()、コマンドライン引数 → 実行ファイル隣 →
    /// ワークスペースルート、の優先順位で決まる）ため、起動方法や配置次第では
    /// 2つの実行ファイルが異なる config.toml を読み書きしてしまい得る
    /// （設定画面で保存しても awase.exe に反映されない、という実機バグとして
    /// 2026-07-19 に確認済み）。この表示により、少なくとも「今どのファイルを
    /// 編集しているか」を一目で確認・比較できるようにする。
    ///
    /// あわせて `config_load_state` が `Dangerous`（読み込み失敗）の間は、
    /// 現在表示中の内容が実ファイルではなく初期値であることを常時警告する
    /// （ADR-099 決定4、`update()` の行数を抑えるため別関数に分離）。
    fn config_path_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("config_path_panel").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("設定ファイル:");
                let display_path = self
                    .config_path
                    .canonicalize()
                    .unwrap_or_else(|_| self.config_path.clone());
                ui.monospace(display_path.display().to_string())
                    .on_hover_text(
                        "awase.exe が実際に読み込む config.toml と同じパスか確認してください。\n\
                         起動方法（コマンドライン引数の有無・カレントディレクトリ）によっては\n\
                         別のファイルを指している場合があります。",
                    );
                if ui.small_button("フォルダを開く").clicked()
                    && let Some(dir) = display_path.parent()
                {
                    let _ = std::process::Command::new("explorer")
                        .arg("/select,")
                        .arg(&display_path)
                        .spawn()
                        .or_else(|_| std::process::Command::new("explorer").arg(dir).spawn());
                }
                // バージョン表示要望（2026-07-29）: これまでインストール済みファイル名
                // でしかバージョンを確認できなかったため、常時見える位置に出す。
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.hyperlink_to("ホームページ", HOMEPAGE_URL);
                    ui.label(format!("awase v{}", env!("CARGO_PKG_VERSION")));
                });
            });
            if let awase::config::ConfigLoadState::Dangerous(reason) = &self.config_load_state {
                ui.add_space(4.0);
                let bak_path = self.config_path.with_extension("toml.bak");
                let bak_note = if bak_path.exists() {
                    format!("（バックアップ: {}）", bak_path.display())
                } else {
                    String::new()
                };
                ui.colored_label(
                    egui::Color32::from_rgb(200, 60, 60),
                    format!(
                        "⚠ 設定ファイルの読み込みに失敗したため、現在表示中の内容は初期値です。\
                         このまま「適用」すると既存の設定を失う可能性があります{bak_note}。\
                         （原因: {reason}）"
                    ),
                );
            }
            if !self.startup_diagnostics.is_empty() {
                ui.add_space(4.0);
                // Defender誤検知対策で「設定画面を開いたときの警告だけで
                // 十分」という方針にした以上、折りたたまれたまま気づかれ
                // ないのでは意味が無い（Opus敵対的レビュー指摘 Minor 9、
                // 2026-09-07）。診断が1件でもあれば既定で開く。
                egui::CollapsingHeader::new(format!(
                    "⚠ 設定の診断結果（{}件）",
                    self.startup_diagnostics.len()
                ))
                .default_open(true)
                .show(ui, |ui| {
                    // /code-review指摘: 警告件数が多いと TopBottomPanel が
                    // 際限なく伸びて中央の設定UIを押し出しかねないため、
                    // 高さを固定してスクロール可能にする。
                    egui::ScrollArea::vertical()
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for msg in &self.startup_diagnostics {
                                ui.label(msg);
                            }
                        });
                });
            }
            ui.add_space(4.0);
        });
    }

    /// `config_load_state` が `Dangerous` の状態で「適用」を押したときの
    /// 確認モーダル（ADR-099 決定4）。既存コードの `rfd::AsyncFileDialog` は
    /// UI スレッドから直接ネイティブダイアログを呼ばず `thread::spawn` +
    /// `pollster::block_on` で迂回する設計になっているため、その方針に
    /// 合わせてネイティブダイアログ（`rfd::MessageDialog`）は使わず、
    /// egui 内製の `egui::Window`（最前面固定でモーダル相当）で実装する。
    fn show_dangerous_save_confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.show_dangerous_save_confirm {
            return;
        }
        let mut open = true;
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new("確認")
            .id(egui::Id::new("dangerous_save_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(
                    "設定ファイルの読み込みに失敗したため、現在表示中の内容は初期値です。\n\
                     このまま保存すると既存の設定を失う可能性があります。続行しますか？",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("続行").clicked() {
                        confirmed = true;
                    }
                    if ui.button("キャンセル").clicked() {
                        cancelled = true;
                    }
                });
            });
        if confirmed {
            self.show_dangerous_save_confirm = false;
            self.apply_confirmed();
        } else if cancelled || !open {
            self.show_dangerous_save_confirm = false;
        }
    }

    fn show_cancel_layout_confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.show_cancel_layout_confirm {
            return;
        }
        let mut open = true;
        let mut config_only = false;
        let mut both = false;
        let mut cancel = false;
        egui::Window::new("確認")
            .id(egui::Id::new("cancel_layout_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("配列編集に未保存の変更があります。キャンセルする範囲を選んでください。");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("設定だけ元に戻す").clicked() {
                        config_only = true;
                    }
                    if ui.button("両方元に戻す").clicked() {
                        both = true;
                    }
                    if ui.button("やめる").clicked() {
                        cancel = true;
                    }
                });
            });
        if config_only {
            self.show_cancel_layout_confirm = false;
            self.cancel_config_only();
        } else if both {
            self.show_cancel_layout_confirm = false;
            self.cancel_config_and_layout();
        } else if cancel || !open {
            self.show_cancel_layout_confirm = false;
        }
    }

    fn show_layout_discard_confirm_modal(&mut self, ctx: &egui::Context) {
        if self.pending_layout_discard.is_none() {
            return;
        }
        let mut open = true;
        let mut discard = false;
        let mut cancel = false;
        egui::Window::new("確認")
            .id(egui::Id::new("layout_discard_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("未保存の配列編集を破棄して続行しますか？");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("破棄して続行").clicked() {
                        discard = true;
                    }
                    if ui.button("やめる").clicked() {
                        cancel = true;
                    }
                });
            });
        if discard {
            // `layout_modified`をここで無条件にfalseへ落とさない。`OpenPending`は
            // 非同期のファイル選択ダイアログを開くだけで、実際の読み込みは
            // `drain_layout_pending_async`経由で後から行われる——ダイアログを
            // キャンセルすると何も置き換わらないまま`layout_modified`だけが
            // 偽になり、未保存の編集が「保存済み」であるかのように扱われてしまう
            // （下部の未保存インジケータが消え、「適用」が`.yab`を書かなくなる）。
            // `layout_modified = false`は各読み込み関数
            // （`layout_load_from_path`/`layout_reload_unchecked`）の成功時にのみ
            // 行われるため、ここでは何もせず実処理へ委ねる。
            self.run_pending_layout_discard_action();
        } else if cancel || !open {
            self.pending_layout_discard = None;
        }
    }

    // ── 配列編集タブ（旧 awase-yab-editor）──

    const fn layout_face_mut(&mut self, face: Face) -> &mut YabFace {
        match face {
            Face::Normal => &mut self.layout.normal,
            Face::LeftThumb => &mut self.layout.left_thumb,
            Face::RightThumb => &mut self.layout.right_thumb,
            Face::Shift => &mut self.layout.shift,
            Face::LeftThumbShift => &mut self.layout.left_thumb_shift,
            Face::RightThumbShift => &mut self.layout.right_thumb_shift,
        }
    }

    const fn layout_face(&self, face: Face) -> &YabFace {
        match face {
            Face::Normal => &self.layout.normal,
            Face::LeftThumb => &self.layout.left_thumb,
            Face::RightThumb => &self.layout.right_thumb,
            Face::Shift => &self.layout.shift,
            Face::LeftThumbShift => &self.layout.left_thumb_shift,
            Face::RightThumbShift => &self.layout.right_thumb_shift,
        }
    }

    fn clear_layout_edit_selection(&mut self) {
        self.layout_selected_pos = None;
        self.layout_edit_value.clear();
        self.layout_edit_origin = None;
        self.layout_edit_origin_is_sequence = false;
        self.layout_edit_last_seen = None;
        self.ime_composing = false;
    }

    fn select_layout_cell(&mut self, pos: PhysicalPos) {
        self.layout_selected_pos = Some(pos);
        self.layout_status.clear();
        let value = self
            .layout_face(self.layout_current_face)
            .get(&pos)
            .cloned();
        let origin_is_sequence = matches!(
            value,
            Some(
                YabValue::CtrlChord { .. }
                    | YabValue::InlineSequence { .. }
                    | YabValue::MacroRef(_)
            )
        );
        match value {
            Some(YabValue::Romaji { romaji, .. }) => {
                self.layout_edit_kind = ValueKind::Keystroke;
                self.layout_edit_value = romaji;
            }
            Some(YabValue::Literal(s)) => {
                self.layout_edit_kind = ValueKind::Literal;
                self.layout_edit_value = s;
            }
            Some(YabValue::KeySequence(s)) => {
                self.layout_edit_kind = ValueKind::Keystroke;
                self.layout_edit_value = s;
            }
            Some(YabValue::Special(sk)) => {
                self.layout_edit_kind = ValueKind::Special;
                self.layout_edit_special_idx =
                    SPECIAL_KEYS.iter().position(|(k, _)| *k == sk).unwrap_or(0);
                self.layout_edit_value.clear();
            }
            Some(YabValue::Vk(vk)) => {
                self.layout_edit_kind = ValueKind::Vk;
                self.layout_edit_value = format!("{:X}", vk.0);
            }
            // ADR-115: 打鍵列(CtrlChord/InlineSequence/MacroRef)のGUI編集は
            // 非対象。生テキストをLiteralとして表示するに留める——保存すると
            // 打鍵列としての意味を失う既知の限界（決定9(a)）。Sequenceは
            // resolve_keystroke_syntax後のプレビュー専用コピーにしか
            // 現れないためNone扱いでよい。
            Some(
                v @ (YabValue::CtrlChord { .. }
                | YabValue::InlineSequence { .. }
                | YabValue::MacroRef(_)),
            ) => {
                self.layout_edit_kind = ValueKind::Literal;
                self.layout_edit_value = v.serialize();
            }
            Some(YabValue::Sequence(_) | YabValue::None) | None => {
                self.layout_edit_kind = ValueKind::None;
                self.layout_edit_value.clear();
            }
        }
        self.layout_edit_origin = Some((self.layout_edit_value.clone(), self.layout_edit_kind));
        self.layout_edit_origin_is_sequence = origin_is_sequence;
        self.layout_edit_last_seen = None;
        self.ime_composing = false;
    }

    fn update_ime_state(&mut self, ctx: &egui::Context) {
        self.ime_event_this_frame = false;
        ctx.input(|i| {
            for event in &i.events {
                match event {
                    egui::Event::Ime(egui::ImeEvent::Enabled | egui::ImeEvent::Preedit(_)) => {
                        self.ime_composing = true;
                        self.ime_event_this_frame = true;
                    }
                    egui::Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::Disabled) => {
                        self.ime_composing = false;
                        self.ime_event_this_frame = true;
                    }
                    _ => {}
                }
            }
        });
        if self.layout_selected_pos.is_none() {
            self.ime_composing = false;
        }
    }

    fn build_layout_edit_value(&self, allow_empty_as_none: bool) -> Result<YabValue, String> {
        match self.layout_edit_kind {
            ValueKind::Keystroke => {
                let input = normalize_keystroke_input(&self.layout_edit_value);
                if input.is_empty() {
                    if allow_empty_as_none {
                        Ok(YabValue::None)
                    } else {
                        Err("空にすると値が消えます。「なし」を選んでください".to_string())
                    }
                } else if let Some(bad) = find_invalid_keystroke_char(&input) {
                    Err(format!(
                        "「{bad}」は JIS キーボード上のキーとして入力できません"
                    ))
                } else if input.chars().all(|c| c.is_ascii_alphabetic()) {
                    let kana = self.kana_table.kana_for_romaji(&input);
                    Ok(YabValue::Romaji {
                        romaji: input,
                        kana,
                    })
                } else {
                    Ok(YabValue::KeySequence(input))
                }
            }
            ValueKind::Literal => {
                let s = self.layout_edit_value.clone();
                if s.is_empty() {
                    if allow_empty_as_none {
                        Ok(YabValue::None)
                    } else {
                        Err("空にすると値が消えます。「なし」を選んでください".to_string())
                    }
                } else {
                    Ok(YabValue::Literal(s))
                }
            }
            ValueKind::Special => Ok(YabValue::Special(
                SPECIAL_KEYS[self.layout_edit_special_idx].0,
            )),
            ValueKind::Vk => {
                let hex = self.layout_edit_value.trim().trim_start_matches('V');
                if hex.is_empty() {
                    if allow_empty_as_none {
                        Ok(YabValue::None)
                    } else {
                        Err("空にすると値が消えます。「なし」を選んでください".to_string())
                    }
                } else if let Ok(code) = u16::from_str_radix(hex, 16) {
                    Ok(YabValue::Vk(VkCode(code)))
                } else {
                    Err(format!("「{hex}」は16進数として解釈できません"))
                }
            }
            ValueKind::None => Ok(YabValue::None),
        }
    }

    fn commit_pending_layout_edit(&mut self, ctx: &egui::Context) {
        let Some(pos) = self.layout_selected_pos else {
            return;
        };
        if self.layout_edit_origin_is_sequence {
            return;
        }
        if matches!(self.layout_edit_kind, ValueKind::None | ValueKind::Special) {
            return;
        }
        if self.ime_composing || self.ime_event_this_frame {
            ctx.request_repaint();
            return;
        }

        let raw = (self.layout_edit_value.clone(), self.layout_edit_kind);
        if self.layout_edit_origin.as_ref() == Some(&raw) {
            if self.layout_edit_last_seen.as_ref() != Some(&raw) {
                self.layout_status.clear();
                self.layout_edit_last_seen = Some(raw);
            }
            return;
        }
        if self.layout_edit_last_seen.as_ref() == Some(&raw) {
            return;
        }
        self.layout_edit_last_seen = Some(raw.clone());

        match self.build_layout_edit_value(false) {
            Ok(value) => {
                if self.layout_face(self.layout_current_face).get(&pos) != Some(&value) {
                    self.layout_face_mut(self.layout_current_face)
                        .insert(pos, value);
                    self.layout_modified = true;
                }
                self.layout_edit_origin = Some(raw);
                self.layout_status.clear();
            }
            Err(msg) => {
                self.layout_status = msg;
            }
        }
    }

    /// 「キーの入れ替え」タブを開くとき、現在のレジストリの値で表示し直す。未適用の編集があるときは、その編集を残す。
    fn refresh_scancode_view_on_open(&mut self) {
        let dirty = matches!(
            &self.scancode_map_view,
            Some(ScancodeMapView::Loaded(loaded)) if loaded.editor.is_dirty() || loaded.editor.has_incomplete()
        );
        if !dirty {
            self.scancode_map_view = None;
        }
    }

    fn clear_ime_on_tab_change(&mut self, new_tab: Tab) {
        if self.active_tab != new_tab {
            self.ime_composing = false;
        }
    }

    /// 選択中セルの生の値を履歴の先頭に積む。同じ値が履歴に既にあれば
    /// 重複させず先頭へ移動する。`CLIPBOARD_HISTORY_LEN` 件を超えた古い
    /// 項目は捨てる。
    fn copy_layout_cell(&mut self) {
        let Some(pos) = self.layout_selected_pos else {
            return;
        };
        let value = self
            .layout_face(self.layout_current_face)
            .get(&pos)
            .cloned()
            .unwrap_or(YabValue::None);
        self.layout_status = format!("履歴にコピーしました: {}", cell_tooltip(Some(&value), pos));
        self.layout_clipboard_history.retain(|v| v != &value);
        self.layout_clipboard_history.insert(0, value);
        self.layout_clipboard_history
            .truncate(CLIPBOARD_HISTORY_LEN);
    }

    /// 履歴の項目を選択中セルへそのまま書き込む（面をまたいでも可）。
    /// テキスト欄（打鍵/リテラル入力）を経由しないため、ローマ字の かな
    /// 解決結果を含めてコピー元と完全に同じ値になる。
    fn paste_layout_cell(&mut self, value: YabValue) {
        let Some(pos) = self.layout_selected_pos else {
            return;
        };
        let message = format!("貼り付けました: {}", cell_tooltip(Some(&value), pos));
        self.layout_face_mut(self.layout_current_face)
            .insert(pos, value);
        self.layout_modified = true;
        // 編集パネルの表示も貼り付け後の値に合わせて更新する。
        // code-review指摘: `select_layout_cell`は冒頭で`layout_status`を
        // クリアする（round2 A4）ため、ステータス設定はこの呼び出しの
        // **後**に行う——先に設定すると即座に消えて表示されない。
        self.select_layout_cell(pos);
        self.layout_status = message;
    }

    /// 「特殊キー」ComboBoxの選択が実際に変わっていれば直接コミットする
    /// （`commit_pending_layout_edit()`を経由しない独立経路、round3 R3-2）。
    /// UI描画から切り出してあるのは、egui ComboBoxのポインタ操作を
    /// シミュレートしなくても`previous_idx`との比較・コミット・
    /// `select_layout_cell`によるバッファ再同期（round4 R4-3）を
    /// ユニットテストできるようにするため。
    fn commit_special_key_if_changed(&mut self, pos: PhysicalPos, previous_idx: usize) {
        if self.layout_edit_special_idx == previous_idx {
            return;
        }
        let special_key = SPECIAL_KEYS[self.layout_edit_special_idx].0;
        self.layout_face_mut(self.layout_current_face)
            .insert(pos, YabValue::Special(special_key));
        self.layout_modified = true;
        self.select_layout_cell(pos);
    }

    // code-review指摘: ADR-126のD1で旧「適用」ボタンを撤去して以降、本番の
    // コミット経路は`commit_pending_layout_edit()`のみで、この関数は
    // 既存テスト（`build_layout_edit_value`の共有パース・バリデーション
    // ロジックの検証）専用として残している。`#[allow(dead_code)]`のまま
    // 本番`impl`に残すと、将来「適用ボタンを復活させよう」と誤って再配線
    // した場合に`layout_edit_origin_is_sequence`/`ime_composing`のガードを
    // 一切通らずコミットしてしまう——`#[cfg(test)]`で物理的にビルドから
    // 除外し、その事故を構造的に防ぐ。
    #[cfg(test)]
    fn apply_layout_edit(&mut self) {
        let Some(pos) = self.layout_selected_pos else {
            return;
        };
        let value = match self.build_layout_edit_value(true) {
            Ok(value) => value,
            Err(msg) => {
                self.layout_status = msg;
                return;
            }
        };
        self.layout_face_mut(self.layout_current_face)
            .insert(pos, value);
        self.layout_modified = true;
        self.layout_status = "変更あり".to_string();
        self.select_layout_cell(pos);
    }

    fn layout_write_to_path(
        &mut self,
        path: &Path,
        update_current_path: bool,
        recompute_diagnostics: bool,
    ) -> Result<(), String> {
        let text = self.layout.serialize(self.config.general.keyboard_model);
        match std::fs::write(path, &text) {
            Ok(()) => {
                if update_current_path {
                    self.layout_file_path = Some(path.to_path_buf());
                    self.layout_file_path_buf = path.display().to_string();
                    self.layout_modified = false;
                }
                // 書き込み成功後にのみ lint する（失敗時に計算を無駄にしない）。
                let lint_warnings = awase::yab::lint(&text);
                self.layout_status = append_lint_warnings(
                    format!("{} に保存しました", path.display()),
                    &lint_warnings,
                );
                // ADR-116: 配列編集タブでの保存直後に上部パネルの診断リストが
                // 古いまま（クォート崩れを直したのに警告が残る等）にならない
                // よう再計算する。
                if recompute_diagnostics {
                    self.recompute_diagnostics();
                }
                Ok(())
            }
            Err(e) => {
                let msg = format!("保存失敗: {e}");
                self.layout_status.clone_from(&msg);
                Err(msg)
            }
        }
    }

    fn layout_do_open_dialog(&mut self) {
        if !self.confirm_layout_discard_or_defer(LayoutDiscardAction::OpenPending) {
            return;
        }
        self.layout_open_dialog_unchecked();
    }

    fn layout_open_dialog_unchecked(&mut self) {
        let task = rfd::AsyncFileDialog::new()
            .set_title("配列ファイルを開く")
            .add_filter("YAB 配列ファイル", &["yab"])
            .add_filter("すべてのファイル", &["*"])
            .pick_file();
        let result = std::thread::spawn(move || {
            let handle = pollster::block_on(task);
            handle.map(|h| PathBuf::from(h.path()))
        });
        if let Ok(maybe_path) = result.join() {
            self.layout_pending_open = maybe_path;
        }
    }

    fn layout_do_save_as_dialog(&mut self) {
        let task = rfd::AsyncFileDialog::new()
            .set_title("別ファイルへ書き出す")
            .add_filter("YAB 配列ファイル", &["yab"])
            .add_filter("すべてのファイル", &["*"])
            .save_file();
        let result = std::thread::spawn(move || {
            let handle = pollster::block_on(task);
            handle.map(|h| PathBuf::from(h.path()))
        });
        if let Ok(Some(path)) = result.join() {
            self.layout_pending_save_as = Some(path);
        }
    }

    fn layout_load_from_path(&mut self, path: &Path) {
        match load_yab_layout(path, self.config.general.keyboard_model) {
            Ok((ly, lint_warnings)) => {
                self.layout_file_path_buf = path.display().to_string();
                self.layout_file_path = Some(path.to_path_buf());
                self.layout = ly;
                self.layout_modified = false;
                self.layout_loaded_ok = true;
                self.layout_loaded_model = Some(self.config.general.keyboard_model);
                self.clear_layout_edit_selection();
                self.layout_status = append_lint_warnings(
                    format!("{} を読み込みました", path.display()),
                    &lint_warnings,
                );
            }
            Err(e) => {
                // round5 code-review指摘: 失敗時も無条件に`layout_file_path`を
                // 新パスへ差し替えると、直前まで有効だった配列ファイルへの
                // 参照が失われる（以後`F5`再読み込みも壊れたパスを見続け、
                // キャンセルの「両方元に戻す」の復元先も無くなる）。
                // `layout_file_path`が未設定（起動直後の初回読み込み等）の
                // 場合のみ、round1 F8の判断どおり試行したパスを既定値として
                // 割り当てる——「保存先が未設定」という状態そのものは
                // 失敗時にも作らないが、既に有効なパスを壊れたパスで
                // 上書きすることはしない。
                if let Some(existing) = &self.layout_file_path {
                    // code-review指摘: パス欄が失敗した新パスの表示のまま
                    // 残ると、実際に有効なファイル（`layout_file_path`）と
                    // テキスト欄の表示が食い違い、次のF5/Enterがどちらを
                    // 指しているか分からなくなる。有効な既存パスへ戻す。
                    self.layout_file_path_buf = existing.display().to_string();
                } else {
                    self.layout_file_path_buf = path.display().to_string();
                    self.layout_file_path = Some(path.to_path_buf());
                }
                self.layout_loaded_ok = false;
                self.layout_loaded_model = None;
                self.clear_layout_edit_selection();
                self.layout_status = format!("読み込み失敗: {e}");
            }
        }
    }

    fn layout_do_open_from_text_box(&mut self) {
        if !self.confirm_layout_discard_or_defer(LayoutDiscardAction::OpenTextBox) {
            return;
        }
        self.layout_open_from_text_box_unchecked();
    }

    fn layout_do_reload(&mut self) {
        if !self.confirm_layout_discard_or_defer(LayoutDiscardAction::Reload) {
            return;
        }
        self.layout_reload_unchecked();
    }

    fn layout_open_from_text_box_unchecked(&mut self) {
        let path = PathBuf::from(&self.layout_file_path_buf);
        self.layout_load_from_path(&path);
    }

    fn layout_reload_unchecked(&mut self) {
        let Some(path) = self.layout_file_path.clone() else {
            self.layout_status = "ファイルパスが未設定です".to_string();
            return;
        };
        match load_yab_layout(&path, self.config.general.keyboard_model) {
            Ok((ly, lint_warnings)) => {
                self.layout = ly;
                self.layout_modified = false;
                self.layout_loaded_ok = true;
                self.layout_loaded_model = Some(self.config.general.keyboard_model);
                self.clear_layout_edit_selection();
                self.layout_status = append_lint_warnings(
                    format!("{} を再読み込みしました", path.display()),
                    &lint_warnings,
                );
            }
            Err(e) => {
                self.layout_loaded_ok = false;
                self.layout_loaded_model = None;
                self.clear_layout_edit_selection();
                self.layout_status = format!("再読み込み失敗: {e}");
            }
        }
    }

    fn confirm_layout_discard_or_defer(&mut self, action: LayoutDiscardAction) -> bool {
        if self.show_cancel_layout_confirm {
            // /code-review指摘: この関数は「開く」「再読み込み」「パス欄Enter」
            // （ツールバー）とCtrl+O/F5（`handle_layout_shortcuts`、こちらは
            // 呼び出し前に別途ガード済み）の両方から呼ばれる。下部「キャンセル」
            // が開いた3択確認モーダル(`show_cancel_layout_confirm`)が表示中に
            // ここへ到達すると、ここで`pending_layout_discard`まで立ってしまい
            // 非ブロッキングな`egui::Window`が2つ同時に描画される
            // （round2 R2-8と同型）。個々の呼び出し元にガードを重複させるのではなく、
            // ここで一元的に拒否する。
            self.layout_status =
                "他の確認が表示されています。先にそちらへ答えてください。".to_string();
            return false;
        }
        if self.layout_modified {
            self.pending_layout_discard = Some(action);
            self.layout_status =
                "未保存の配列編集があります。破棄するか確認してください。".to_string();
            false
        } else {
            true
        }
    }

    fn run_pending_layout_discard_action(&mut self) {
        let Some(action) = self.pending_layout_discard.take() else {
            return;
        };
        match action {
            LayoutDiscardAction::OpenPending => self.layout_open_dialog_unchecked(),
            LayoutDiscardAction::OpenTextBox => self.layout_open_from_text_box_unchecked(),
            LayoutDiscardAction::Reload => self.layout_reload_unchecked(),
        }
    }

    /// 「配列編集」タブを開いたときに一度だけ設定中のレイアウトファイルを
    /// 読み込む。`SettingsApp::new` で毎回同期読み込みすると、アプリ起動〜
    /// 最初の描画までの間が延びるため遅延させている。
    fn ensure_layout_loaded(&mut self) {
        if self.layout_loaded {
            return;
        }
        self.layout_loaded = true;
        log_checkpoint("ensure_layout_loaded 開始");
        let start = std::time::Instant::now();
        let path = resolve_layouts_dir(&self.config.general.layouts_dir)
            .join(&self.config.general.default_layout);
        log_checkpoint(&format!(
            "resolve_layouts_dir 完了: {}ms (path={})",
            start.elapsed().as_millis(),
            path.display()
        ));
        self.layout_load_from_path(&path);
        log_checkpoint(&format!(
            "layout_load_from_path 完了: 合計 {}ms",
            start.elapsed().as_millis()
        ));
    }

    fn drain_layout_pending_async(&mut self) {
        if let Some(path) = self.layout_pending_open.take() {
            self.layout_load_from_path(&path);
        }
        if let Some(path) = self.layout_pending_save_as.take() {
            let _ = self.layout_write_to_path(&path, false, true);
        }
    }

    /// 配列編集タブ表示中のみキーボードショートカットを解釈する
    /// （他タブでの入力中に Ctrl+S 等を奪わないため）。
    fn handle_layout_shortcuts(&mut self, ctx: &egui::Context) {
        if self.active_tab != Tab::Layout {
            return;
        }
        // code-review指摘（round2 R2-8と同型の退行）: グローバルCtrl+Sには
        // 確認モーダル表示中の抑止を追加したが、ここ（Ctrl+O/F5）が
        // 無条件のままだと、3択キャンセルモーダル等を開いた状態でF5を押すと
        // `confirm_layout_discard_or_defer`経由で破棄確認モーダルが追加で
        // 開き、非ブロッキングな`egui::Window`同士が同一フレームに共存する。
        if self.show_dangerous_save_confirm
            || self.show_cancel_layout_confirm
            || self.pending_layout_discard.is_some()
        {
            return;
        }
        if ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::O)) {
            self.layout_do_open_dialog();
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::S)) {
            self.layout_do_save_as_dialog();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.layout_do_reload();
        }
    }

    /// キャプチャモード中に押されたキーを処理する。
    fn process_keymap_capture(&mut self, ctx: &egui::Context) {
        let Some(target) = self.capturing else { return };
        let captured: Option<CapturedKey> = ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    // 修飾キーなしの Esc はキャンセル扱い（Ctrl+Esc 等は通常のキーとして捕捉）
                    if *key == egui::Key::Escape && modifiers.is_none() {
                        return Some(CapturedKey::Cancel);
                    }
                    if let Some(internal) = egui_key_to_internal(*key) {
                        return Some(CapturedKey::Key {
                            internal: internal.to_string(),
                            ctrl: modifiers.ctrl,
                            shift: modifiers.shift,
                            alt: modifiers.alt,
                        });
                    }
                }
            }
            None
        });

        let Some(captured) = captured else { return };
        match captured {
            CapturedKey::Cancel => {
                self.capturing = None;
            }
            CapturedKey::Key {
                internal,
                ctrl,
                shift,
                alt,
            } => {
                // Alt はキャプチャで押されていても [[keymap]] の from には反映しない
                // （ADR-114 決定5 — バックエンドが 'from' の Alt 修飾を禁止・skip する
                // ため、GUI 側でも作れないようにして対称性を保つ）。
                let _ = alt;
                let (left_thumb_vk, right_thumb_vk) = keymap_thumb_vks(&self.config.general);
                // 禁止キーをキャプチャした場合は self.status に理由を出す
                // （以前は無言で捨てられ、ユーザーは拒否されたのか取りこぼした
                // のか区別できなかった、コードレビュー指摘 m7）。
                let reject = |internal: &str, is_to_side: bool, status: &mut String| -> bool {
                    if let Some(reason) =
                        keymap_forbidden_reason(internal, left_thumb_vk, right_thumb_vk, is_to_side)
                    {
                        let side = if is_to_side { "to" } else { "from" };
                        *status = format!(
                            "「{}」は {side} に指定できません: {reason}",
                            key_display_name(internal)
                        );
                        true
                    } else {
                        false
                    }
                };
                match target {
                    CaptureTarget::ExistingFrom(i) => {
                        let late = self
                            .config
                            .keymaps
                            .get(i)
                            .is_some_and(|r| r.ime.as_deref() == Some(KEYMAP_IME_OFF));
                        if late {
                            if is_late_from_combo(&format_combo(ctrl, shift, false, &internal)) {
                                if let Some(rule) = self.config.keymaps.get_mut(i) {
                                    rule.from = late_from_canonical(&internal);
                                }
                            } else {
                                self.status = LATE_FROM_REJECT.to_owned();
                            }
                        } else if !reject(&internal, false, &mut self.status)
                            && let Some(rule) = self.config.keymaps.get_mut(i)
                        {
                            rule.from = format_combo(ctrl, shift, false, &internal);
                        }
                    }
                    CaptureTarget::ExistingTo(i, step_i) => {
                        // step_i が既に削除されていた場合（キャプチャ待機中に
                        // 「x」でステップを消された等）は get_mut が None を返し
                        // 何もしない。
                        if !reject(&internal, true, &mut self.status)
                            && let Some(rule) = self.config.keymaps.get_mut(i)
                            && let Some(step) = rule.to.get_mut(step_i)
                        {
                            *step = internal;
                        }
                    }
                    CaptureTarget::NewFrom if self.new_keymap_ime_off => {
                        if is_late_from_combo(&format_combo(ctrl, shift, false, &internal)) {
                            self.new_keymap_from_main = late_from_canonical(&internal);
                        } else {
                            self.status = LATE_FROM_REJECT.to_owned();
                        }
                    }
                    CaptureTarget::NewFrom => {
                        if !reject(&internal, false, &mut self.status) {
                            self.new_keymap_from_ctrl = ctrl;
                            self.new_keymap_from_shift = shift;
                            self.new_keymap_from_main = internal;
                        }
                    }
                    CaptureTarget::NewTo => {
                        if !reject(&internal, true, &mut self.status) {
                            self.new_keymap_to_main = internal;
                        }
                    }
                }
                self.capturing = None;
            }
        }
    }
}

/// `process_keymap_capture` の内部結果型。
enum CapturedKey {
    Cancel,
    Key {
        internal: String,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
}

// ── Tab methods ──

impl SettingsApp {
    fn adr192_replacement_controls_visible(&self) -> bool {
        self.adr192_warning_context || self.adr192_replacement_undo.is_some()
    }

    /// 自動起動チェックボックスがクリックされた直後（＝ボタン起点）に、
    /// HKCU Run キーへの実際の登録/解除を即座に行い、成功した場合のみ
    /// `config.toml` の `auto_start` を更新する。
    ///
    /// Windows Defender の Behavior:Win32/Persistence.A!.ml 誤検知対策
    /// （2026-09-07、ユーザーとの相談で方針決定）: Run キーへの書き込みは
    /// ユーザーのクリックに対する直接の同期的な応答としてのみ発生させ、
    /// バックグラウンドでの無操作な自己修復（awase.exe起動時の再書き込み）
    /// は行わない（`app::bootstrap::handle_auto_start` 参照）。設定画面側の
    /// このチェックボックスも同じ方針に合わせ、トグル時にその場で
    /// register/unregister を呼ぶ（config.toml の値だけを変えて次回
    /// awase.exe 起動時に反映されるのを待つ、という間接的な経路にしない）。
    ///
    /// `awase-settings.exe` は `awase.exe` とは別プロセスのため
    /// `std::env::current_exe()` は自分自身のパスしか返さない。登録対象は
    /// 同じフォルダにある `awase.exe`（`app::launch_settings_with_args` が
    /// 逆方向で使っているのと同じ「実行ファイルの隣を探す」パターン）を
    /// 明示的に解決して渡す。
    fn apply_autostart_toggle(&mut self, enable: bool) {
        if enable {
            let Some(awase_exe) = resolve_sibling_exe("awase.exe") else {
                self.status =
                    "自動起動を有効にできませんでした: 同じフォルダに awase.exe が見つかりません。"
                        .to_string();
                return;
            };
            if !autostart_bridge::register_path(&awase_exe) {
                self.status =
                    "自動起動を有効にできませんでした（レジストリへの書き込みに失敗しました）。"
                        .to_string();
                return;
            }
        } else if !autostart_bridge::unregister() {
            self.status = "自動起動を無効にできませんでした。".to_string();
            return;
        }

        let value = if enable { "enabled" } else { "disabled" };
        match self.save_auto_start_config(value) {
            Some(warnings) if warnings.is_empty() => {
                self.config.general.auto_start = value.to_string();
                self.base.general.auto_start = value.to_string();
                self.status = if enable {
                    "自動起動を有効にしました。".to_string()
                } else {
                    "自動起動を無効にしました。".to_string()
                };
            }
            Some(warnings) => {
                self.config.general.auto_start = value.to_string();
                self.base.general.auto_start = value.to_string();
                self.status = format!(
                    "自動起動の設定は反映しましたが、config.toml の他の項目に警告があります: {}",
                    warnings.join("; ")
                );
            }
            None => {
                // レジストリ側は既に更新済みだが config.toml への反映に失敗した。
                // チェックボックス表示自体は config.toml ではなくレジストリ実体
                // （`is_registered()`）を真実源にしているため in-memory の値を
                // 更新してもズレの可視化には影響しない。むしろここで更新して
                // おかないと、後で無関係な項目を編集して「適用」（全体保存）を
                // 押した際に古い値が書き戻され、この保存失敗が固定化してしまう
                // （/code-review指摘、2026-09-07）。`base` は更新しない（ディスクに書けて
                // いないので、次の保存で `auto_start` が差分として書かれる）。
                self.config.general.auto_start = value.to_string();
                self.status =
                    "自動起動レジストリは更新しましたが、config.toml への保存に失敗しました。"
                        .to_string();
            }
        }
        self.recompute_diagnostics();
    }

    /// 実処理は [`awase::config::AppConfig::save_auto_start`]（`tray.rs`
    /// と共通化、Opus敵対的レビュー指摘 Minor 11、2026-09-07）。
    fn save_auto_start_config(&self, value: &str) -> Option<Vec<String>> {
        awase::config::AppConfig::save_auto_start(&self.config_path, value)
    }

    #[expect(clippy::too_many_lines)]
    fn tab_basic(&mut self, ui: &mut egui::Ui) {
        ui.heading("全般設定");
        ui.add_space(4.0);

        let threshold_hover = "同時打鍵と判定する時間の幅です。この値を大きくするほど判定が甘く\n(親指シフトが入りやすく)なりますが、遅延が増えます。\n100ms が NICOLA 規格の標準値です。";
        ui.horizontal(|ui| {
            ui.label("同時打鍵閾値:").on_hover_text(threshold_hover);
            ui.add(
                egui::Slider::new(&mut self.config.general.simultaneous_threshold_ms, 10..=500)
                    .suffix(" ms"),
            )
            .on_hover_text(threshold_hover);
        });
        ui.label("出力方式: アプリごとに最適な注入方式を自動選択します（設定不要）")
            .on_hover_text(
                "フォアグラウンドのアプリ種別を判別し、VK送信・TSF送信等の\n最適な文字注入方式を自動的に切り替えます。手動設定は不要です。",
            );
        // config.toml ではなくレジストリ実体を真実源として表示する
        // （Opus敵対的レビュー指摘 Major 6、`recompute_diagnostics` の
        // コメント参照）。再描画のたびに `RegGetValueW` を呼ばないよう
        // `self.auto_start_registered`（`recompute_diagnostics`/
        // `apply_autostart_toggle` が更新）をキャッシュとして使う
        // （Opus敵対的レビュー指摘、2026-09-07）。
        let mut auto_start_checked = self.auto_start_registered;
        if ui
            .checkbox(&mut auto_start_checked, "自動起動")
            .on_hover_text(
                "ONにすると: Windows ログオン時に自動的に awase を起動します。\n\
                 チェックした時点ですぐにレジストリへ登録/解除します\n\
                 （バックグラウンドでの自動修復は行いません — 反映されない場合は\n\
                 このチェックボックスを再度クリックしてください）。",
            )
            .changed()
        {
            self.apply_autostart_toggle(auto_start_checked);
        }
        ui.checkbox(&mut self.config.general.update_check, "更新を確認")
            .on_hover_text(
                "ONにすると: トレイを右クリックした際に awase.cc のサーバーへ最新バージョンを\n\
                 問い合わせ、新しい版があればメニューに表示します。バージョン・OS・端末固有の情報は\n\
                 送信しません（接続元IPアドレスはCloudflareの標準アクセスログに記録されます）。\n\
                 OFFにすると一切通信しません。"
            );
        {
            use awase::config::StartupWarningNotify;
            choice_combo(
                ui,
                "startup_warning_notify",
                "起動時の警告の通知（既定: 内容を通知）:",
                "起動時や設定の再読み込み時に、設定ファイル・配列ファイルの問題などの警告があったときの知らせ方です。\n\
                 内容を通知（既定）: トレイのバルーン通知に警告の内容（先頭の数件）を出します。\n\
                 件数だけ通知: 「N件の警告があります」とだけ出します（v2.3.0 までの形）。\n\
                 通知しない: 通知は出しません。\n\
                 どれを選んでも、警告はトレイメニューの「起動時の警告を見る」とログで確認できます。\n\
                 同じ警告が続くときは 2 回目からは通知しません（「通知しない」の間に出た警告は通知済みにしないので、戻した後の起動や再読み込みで通知します）。",
                &mut self.config.general.startup_warning_notify,
                &[
                    (StartupWarningNotify::Full, "内容を通知"),
                    (StartupWarningNotify::Count, "件数だけ通知"),
                    (StartupWarningNotify::Off, "通知しない"),
                ],
            );
        }
        let keyboard_model_hover = "物理キーボードの配列です。\n\
                 JIS: 無変換/変換キーが物理的に存在する日本語キーボード。\n\
                 US: ANSI 104キー配列。無変換/変換キーが無いため、\n\
                 親指キーとホットキーを別途 US 向けに変更する必要があります。\n\
                 切り替えると: 親指キー・ホットキーの既定値が自動的にJIS/US向けへ\n\
                 入れ替わります（下の説明参照）。";
        ui.horizontal(|ui| {
            ui.label("キーボード配列:")
                .on_hover_text(keyboard_model_hover);
            let prev_keyboard_model = self.config.general.keyboard_model;
            egui::ComboBox::from_id_salt("keyboard_model")
                .selected_text(keyboard_model_label(self.config.general.keyboard_model))
                .show_ui(ui, |ui| {
                    use awase::scanmap::KeyboardModel;
                    ui.selectable_value(
                        &mut self.config.general.keyboard_model,
                        KeyboardModel::Jis,
                        "JIS (日本語109キー)",
                    );
                    ui.selectable_value(
                        &mut self.config.general.keyboard_model,
                        KeyboardModel::Us,
                        "US (ANSI 104キー)",
                    );
                })
                .response
                .on_hover_text(keyboard_model_hover);
            // US → JIS への切替時、Space/Left Alt/Right Alt・独自ホットキー等
            // US 向けに変更していた設定が JIS では意味が変わる/使えないまま残る
            // （Space は単独タップの意味が変わり、Alt はなりすまし設定自体が
            // 無意味になる）のを防ぐため、親指キーとホットキー一式を
            // KeysConfig::default()/GeneralConfig::default() と同じ JIS 既定値へ
            // 強制的に戻す。ユーザーが手動で戻す手間を省く。
            //
            // `engine_off_solo_repeat` も既定値（VK_INSERT）へ強制的に揃える。
            // 既定値自体は JIS/US どちらの物理キーボードにも存在し配列非依存だが、
            // 「触らない」実装では config.toml に旧デフォルトの VK_NONCONVERT を
            // 明示保存済みの既存ユーザーが US へ切り替えたときにその値が残ってしまい、
            // US には無変換キーが無いためこの緊急停止機能が無反応のまま気付かれない
            // 回帰があった（2026-08-25 レビューで発見）。他のキー設定と同様、配列
            // 切替のたびに既定値へ揃えることでこの穴を塞ぐ。
            if prev_keyboard_model != awase::scanmap::KeyboardModel::Jis
                && self.config.general.keyboard_model == awase::scanmap::KeyboardModel::Jis
            {
                self.config.general.left_thumb_key = "無変換".to_string();
                self.config.general.right_thumb_key = "変換".to_string();
                self.config.keys.engine_on = vec!["Ctrl+Shift+変換".to_string()];
                self.config.keys.engine_off = vec!["Ctrl+Shift+無変換".to_string()];
                self.config.keys.ime_on = vec!["Ctrl+変換".to_string()];
                self.config.keys.ime_off = vec!["Ctrl+無変換".to_string()];
                // 既定は空（ADR-199 決定15）。ime_on/ime_off の既定は従来どおり。
                self.config.keys.ime_toggle = awase::config::KeysConfig::default().ime_toggle;
                self.config.keys.engine_off_solo_repeat = Some("VK_INSERT".to_string());
            }
            // JIS → US への切替時、エンジンON/OFF・IME ON/OFF の既定値
            // （Ctrl+Shift+変換 等）は US に無変換/変換キーが物理的に存在しないため
            // 動作しない。動かない既定値を黙って残すより、未設定にして
            // 「キー設定」タブで明示的に選んでもらう方が誠実（他アプリのショートカット
            // と衝突しない US 向け「正解」の組み合わせを勝手に決め打ちできないため）。
            //
            // `engine_off_solo_repeat` だけは他と違い None にせず VK_INSERT へ
            // 揃える: 既定値の VK_INSERT は US キーボードにも物理的に存在し
            // そのまま動作するため、他のフィールドのように「動かない既定値」では
            // ない。無変換/変換を明示指定していた既存ユーザーの値をここで
            // VK_INSERT へ上書きするのは意図的（US では無変換/変換は動かないため、
            // 黙って残すより動く既定値へ揃える方が誠実）。
            if prev_keyboard_model != awase::scanmap::KeyboardModel::Us
                && self.config.general.keyboard_model == awase::scanmap::KeyboardModel::Us
            {
                self.config.keys.engine_on.clear();
                self.config.keys.engine_off.clear();
                self.config.keys.ime_on.clear();
                self.config.keys.ime_off.clear();
                self.config.keys.ime_toggle.clear();
                self.config.keys.engine_off_solo_repeat = Some("VK_INSERT".to_string());
            }
        });
        if self.config.general.keyboard_model == awase::scanmap::KeyboardModel::Us {
            ui.label(
                "  US 配列では既定の親指キー(無変換/変換)とホットキーが使えません。\n\
                 下の「レイアウト」で nicola_us.yab を選び、キー設定タブで\n\
                 親指キーを変更してください（Ctrl/Win は OS 予約修飾キーのため\n\
                 使用不可・同時打鍵検出自体が機能しません。プログラマブルキーボードで\n\
                 F13-F20 等へ物理リマップするか、Space を検討してください。\n\
                 キー設定タブの候補にある「Left Alt」「Right Alt」を選ぶと、\n\
                 親指シフト入力中のみ Alt キーを親指キーとして使えます）。\n\
                 \n\
                 親指シフト入力／ローマ字入力（上級者向け設定タブ）・IME ON/OFF（キー設定タブ）の\n\
                 ホットキーも未設定になっています（無変換/変換前提の既定値は US では\n\
                 動かないため）。動作する物理キーの組み合わせを設定してください。\n\
                 単独5連打で無効化（既定 Insert キー）は無変換/変換に依存しないため\n\
                 US でもそのまま動作します。",
            );
        }
        let layout_hover = "使用する配列定義ファイルを選びます。\n選ぶと: 「配列」タブの内容がこのファイルに切り替わります。\nlayout フォルダ内の .yab ファイルが表示されます。";
        ui.horizontal(|ui| {
            ui.label("レイアウト:").on_hover_text(layout_hover);
            let current = self
                .config
                .general
                .default_layout
                .trim_end_matches(".yab")
                .to_string();
            egui::ComboBox::from_id_salt("layout")
                .selected_text(&current)
                .show_ui(ui, |ui| {
                    for name in &self.available_layouts {
                        if ui.selectable_label(current == *name, name).clicked() {
                            self.config.general.default_layout = format!("{name}.yab");
                        }
                    }
                })
                .response
                .on_hover_text(layout_hover);
            if ui
                .button("再スキャン")
                .on_hover_text(
                    "押すと: layout フォルダを再読み込みし、上の選択肢一覧を更新します。",
                )
                .clicked()
            {
                self.available_layouts = scan_layout_names(&self.config.general.layouts_dir);
                self.recompute_diagnostics();
            }
        });
    }

    #[expect(clippy::too_many_lines)]
    fn tab_keys(&mut self, ui: &mut egui::Ui) {
        ui.heading("キー設定");
        ui.add_space(4.0);

        // Thumb keys
        ui.label("親指キー");
        let left_thumb_hover = "左の親指シフトキーに使うキーです。通常は「無変換」キーを使います。\n\
                 「Left Alt」を選ぶと、物理 Left Alt キーを親指シフト入力中に限り\n\
                 左親指キーとして使います（ローマ字入力中は通常の Alt として機能し、\n\
                 Alt+Tab 等を損ないません。PowerToys 等の OS レベルキーリマップと\n\
                 同様の効果を awase 単体で実現する機能です）。";
        ui.horizontal(|ui| {
            ui.label("  左親指:").on_hover_text(left_thumb_hover);
            thumb_key_combo(
                ui,
                "left_thumb_key",
                &mut self.config.general.left_thumb_key,
                left_thumb_hover,
            );
        });
        let right_thumb_hover = "右の親指シフトキーに使うキーです。通常は「変換」キーを使います。\n\
                 「Right Alt」を選ぶと、物理 Right Alt キーを親指シフト入力中に限り\n\
                 右親指キーとして使います（詳細は左親指のヒントを参照）。";
        ui.horizontal(|ui| {
            ui.label("  右親指:").on_hover_text(right_thumb_hover);
            thumb_key_combo(
                ui,
                "right_thumb_key",
                &mut self.config.general.right_thumb_key,
                right_thumb_hover,
            );
        });
        if awase_windows::state::alt_impersonation::is_thumb_key_vk(
            &self.config.general.left_thumb_key,
            &self.config.general.right_thumb_key,
            awase_windows::vk::VK_SPACE,
        ) {
            ui.indent("space_thumb_options", |ui| {
                ui.checkbox(
                    &mut self.config.general.space_thumb_ignore_composing_guard,
                    "変換候補ウィンドウ表示中でも Space を送出する",
                )
                .on_hover_text(
                    "OFF にすると、無変換/変換キーと同様に変換候補ウィンドウ表示中は\n\
                     Space 単独タップを抑制します（IME の変換候補送り機能が使えなくなります）。\n\
                     通常は ON のままにしてください。",
                );
                ui.checkbox(
                    &mut self.config.general.space_thumb_shift_literal,
                    "Shift+Space は常に半角スペースとして送出する",
                )
                .on_hover_text(
                    "ON の場合、Shift を押しながら Space 親指キーを押すと、\n\
                     同時打鍵判定を待たず即座に半角スペースを入力します。",
                );
            });
        }
        if awase_windows::state::alt_impersonation::is_thumb_key_vk(
            &self.config.general.left_thumb_key,
            &self.config.general.right_thumb_key,
            awase_windows::vk::VK_RETURN,
        ) {
            ui.indent("enter_thumb_options", |ui| {
                ui.checkbox(
                    &mut self.config.general.enter_thumb_ignore_composing_guard,
                    "変換候補ウィンドウ表示中でも Enter を送出する",
                )
                .on_hover_text(
                    "OFF にすると、無変換/変換キーと同様に変換候補ウィンドウ表示中は\n\
                     Enter 単独タップを抑制します（IME の変換確定機能が使えなくなります）。\n\
                     通常は ON のままにしてください。",
                );
                ui.checkbox(
                    &mut self.config.general.enter_thumb_shift_literal,
                    "Shift+Enter は常にソフト改行として送出する",
                )
                .on_hover_text(
                    "ON の場合、Shift を押しながら Enter 親指キーを押すと、\n\
                     同時打鍵判定を待たず即座に Shift+Enter を入力します。",
                );
            });
        }
        let muhenkan_is_thumb = is_muhenkan_thumb_key(&self.config.general.left_thumb_key)
            || is_muhenkan_thumb_key(&self.config.general.right_thumb_key);
        let henkan_is_thumb = is_henkan_thumb_key(&self.config.general.left_thumb_key)
            || is_henkan_thumb_key(&self.config.general.right_thumb_key);
        let muhenkan_role = self.config.keys.has_bare_role_key("NONCONVERT");
        let henkan_role = self.config.keys.has_bare_role_key("CONVERT");
        let any_passthrough = (muhenkan_is_thumb
            && !self.config.general.muhenkan_solo_tap_always_suppress)
            || (henkan_is_thumb && !self.config.general.henkan_solo_tap_always_suppress);
        if muhenkan_is_thumb {
            ui.indent("muhenkan_thumb_options", |ui| {
                solo_tap_suppress_combo(
                    ui,
                    "無変換",
                    muhenkan_role,
                    "MS-IME は無変換キー単独打鍵に既定で「かな切替」（IME オン相当）を\n\
                     割り当てているため、送出すると awase の管理外で IME モードが\n\
                     切り替わることがあります（2026-08-07 実機で確認）。",
                    &mut self.config.general.muhenkan_solo_tap_always_suppress,
                    &mut self.config.general.muhenkan_solo_tap_ignore_composing_guard,
                );
            });
        }
        // 2026-08-17 ユーザー判断: GJI 専用Fnキー変換（ADR-091 §D3.2）の
        // 手動設定 UI（専用Fnキードロップダウン・config1.dbへの書き込み
        // ボタン）は設定画面から撤去した。2026-09-02、実験的機能のまま
        // 撤去し忘れて出荷されていたGJI検出時のconfig1.db自動判定・
        // 起動時ポップアップ同意フロー（`gji_charset_autodetect.rs`の
        // 専用Fnキー部分・`gji_charset_popup.rs`/`gji_charset_write.rs`）も
        // 全撤去した（実機でGJIのキー設定が実際にはカスタムなのに
        // 「カスタム以外」と誤診断されるなど、ユーザーの混乱を招いていた）。
        // `muhenkan_solo_tap_dedicated_fn_key`（config.toml による手動設定）
        // の内部配線は残っており、上級者は引き続き手動で有効化できるが、
        // 現状これを設定画面から有効化する経路は無い。無変換キー単独タップ
        // のすぐ下に変換キー単独タップが並ぶよう、この節を撤去した分だけ
        // 表示順も詰まる。
        if henkan_is_thumb {
            ui.indent("henkan_thumb_options", |ui| {
                solo_tap_suppress_combo(
                    ui,
                    "変換",
                    henkan_role,
                    "MS-IME は変換キー単独打鍵に既定で「再変換」を割り当てており、\n\
                     設定次第では IME オン相当の割当ても可能なため、送出すると\n\
                     awase の管理外で IME モードが切り替わることがあります。",
                    &mut self.config.general.henkan_solo_tap_always_suppress,
                    &mut self.config.general.henkan_solo_tap_ignore_composing_guard,
                );
            });
        }
        if any_passthrough {
            ime_key_settings_hint(ui);
        }
        ui.add_space(8.0);

        // 2026-08-15 ユーザー判断: 「awase → IME ON/OFFキー」は単に
        // 「IME ON/OFFキー」へ改称。「IME → awase ON/OFFキー」（旧
        // `tab_ime_detect`）は既に GUI から撤去済みで対比する相手が無くなった
        // ため「awase → 」を残す意味が無い。「親指シフト入力／ローマ字入力」
        // （旧称「親指シフト ON/OFF」→「awase 有効/無効」）は2026-09-02に
        // 「上級者向け設定」タブへ移動済みのため、このタブでは本項目のみを扱う。
        ui.label("IME ON/OFFキー");
        ui.group(|ui| {
            ui.label("状態依存のIMEモードキー（ADR-192）");
            ui.checkbox(
                &mut self.config.general.warn_state_dependent_mode_keys,
                "状態依存のキーを検出したときに警告する",
            );
            if self.adr192_replacement_controls_visible() {
                ui.label(
                    "警告された変換/無変換キーを、変換=IME ON・無変換=IME OFFの冪等な設定へ置き換えられます。親指キーの場合は、単独で押したときに生キーを送らず、awaseが直接IMEを開閉します。",
                );
                if ui.button("変更内容をプレビュー").clicked() {
                    self.adr192_replacement_preview = Some(
                        "[keys] ime_on に「変換」、ime_off に「無変換」を追加します（親指キーは既存の設定を残して追記、それ以外は置き換え）。"
                            .to_owned(),
                    );
                }
                if let Some(preview) = &self.adr192_replacement_preview {
                    ui.monospace(preview);
                    if ui.button("この置き換えを適用").clicked() {
                        self.adr192_replacement_undo = Some(apply_adr192_recommended_replacement(
                            &mut self.config,
                        ));
                        "冪等なIME ON/OFF設定へ置き換えました。「適用」でconfig.tomlへ保存してください。"
                            .clone_into(&mut self.status);
                    }
                }
                if self.adr192_replacement_undo.is_some()
                    && ui.button("置き換えを元に戻す").clicked()
                    && let Some(snapshot) = self.adr192_replacement_undo.take()
                {
                    undo_adr192_recommended_replacement(&mut self.config, snapshot);
                    "ADR-192の置き換えを元に戻しました。".clone_into(&mut self.status);
                }
            } else {
                ui.label(
                    "現在のIME設定を判定していません。awaseが状態依存キーを検出した際の警告から開くと、診断結果に基づいてここから操作できます。",
                );
            }
        });
        combo_key_list_ui(
            ui,
            "IME を強制的に ON にそろえるキー（モードずれ補正用）",
            "ime_on",
            &mut self.config.keys.ime_on,
            &mut self.new_ime_on,
            "IME を ON にそろえるキーの組み合わせです（モードずれの補正用）。\n押すたびに IME を ON の状態にそろえます。通常の IME 切替は IME 側のキー設定で行ってください。",
            &mut self.status,
        );
        combo_key_list_ui(
            ui,
            "IME を強制的に OFF にそろえるキー（モードずれ補正用）",
            "ime_off",
            &mut self.config.keys.ime_off,
            &mut self.new_ime_off,
            "IME を OFF にそろえるキーの組み合わせです（モードずれの補正用）。\n押すたびに IME を OFF の状態にそろえます。通常の IME 切替は IME 側のキー設定で行ってください。",
            &mut self.status,
        );
        {
            use awase::config::{CapsLockReset, RecoveryWhileComposing};
            choice_combo(
                ui,
                "recovery_while_composing",
                "入力中に ON にそろえるキーを押したとき（既定: 2 回目で書き込む）:",
                "未確定の文字があるかもしれないときに、「IME を強制的に ON にそろえるキー」（既定 Ctrl+変換）や\n\
                 上級者向け設定の「親指シフト入力にする」キー（既定 Ctrl+Shift+変換）を押したときの動作です。\n\
                 どれを選んでも、awase の内部の状態（親指シフトの ON・半角英数トグルの解除など）は 1 回目でそろえます。\n\
                 2 回目で書き込む（既定）: 1 回目は IME に書き込まず、続けてもう 1 回押すと IME を ON・ひらがなにします。\n\
                 打ちかけの文字を誤って確定・消去しないための動作です。\n\
                 1 回目で書き込む: 1 回で IME を ON・ひらがなにします。未確定の文字が確定されたり消えたりすることがあります。\n\
                 書き込まない: 入力中は何回押しても IME には書き込みません。確定してから押し直してください。\n\
                 「OFF にそろえるキー」とトレイの「状態をリセット」は、この設定によらず 1 回で書き込みます。",
                &mut self.config.general.recovery_while_composing,
                &[
                    (RecoveryWhileComposing::SecondPress, "2 回目で書き込む"),
                    (RecoveryWhileComposing::FirstPress, "1 回目で書き込む"),
                    (RecoveryWhileComposing::Never, "書き込まない"),
                ],
            );
            choice_combo(
                ui,
                "caps_lock_reset",
                "Caps Lock を OFF にする場面（既定: そろえるキーと状態をリセット）:",
                "awase が Caps Lock を自動で OFF にする場面です（Caps Lock が ON のままだと英字が大文字で入力されます）。\n\
                 そろえるキーと状態をリセット（既定）: 「IME を強制的に ON にそろえるキー」（既定 Ctrl+変換）・\n\
                 「親指シフト入力にする」キー（既定 Ctrl+Shift+変換）で IME をひらがなにそろえるときと、\n\
                 トレイの「状態をリセット」「再起動」の後始末で OFF にします。\n\
                 そろえるキーだけ: そろえるキーで IME をひらがなにそろえるときだけ OFF にします。\n\
                 トレイの「状態をリセット」「再起動」では Caps Lock を変えません。\n\
                 状態をリセットだけ: トレイの「状態をリセット」「再起動」のときだけ OFF にします。\n\
                 触れない: awase は Caps Lock を自動では変えません。Caps Lock を自分で管理したい場合に選びます。\n\
                 入力中で IME への書き込みを見送ったときは、どれを選んでも Caps Lock は変えません。\n\
                 トレイメニューの「Caps Lock」項目は、この設定によらず使えます。",
                &mut self.config.general.caps_lock_reset,
                &[
                    (
                        CapsLockReset::RecoveryKeysAndTray,
                        "そろえるキーと状態をリセット",
                    ),
                    (CapsLockReset::RecoveryKeysOnly, "そろえるキーだけ"),
                    (CapsLockReset::TrayOnly, "状態をリセットだけ"),
                    (CapsLockReset::Never, "触れない"),
                ],
            );
        }
        combo_key_list_ui(
            ui,
            "IME ON/OFF トグル",
            "ime_toggle",
            &mut self.config.keys.ime_toggle,
            &mut self.new_ime_toggle,
            "IME の ON/OFF をトグルするキーの組み合わせです。\n現在の状態に応じて ON⇔OFF が切り替わります。\n既定は空（IME 側の設定に従います）。",
            &mut self.status,
        );
    }

    #[expect(clippy::too_many_lines)]
    fn tab_keymap(&mut self, ui: &mut egui::Ui) {
        ui.heading("ショートカット再割当");
        ui.label(
            "アプリ別にキー入力を別キーへ置き換えます。\n\
             例: Ctrl+I を F7 に再割当（vim 系で Tab と区別したい場合等）。\n\
             ※ 記号キーの表示は JIS 配列基準です（US 配列では別の文字に対応）。\n\
             ※ to 側で修飾キー付きの送信は現状未対応です。\n\
             ※ ⌨ ボタンを押した後にキーを押すと自動で設定されます（Esc で取消）。\n\
             ※ キャプチャは JIS 配列前提。`:` `@` `^` `_` や IME キーはドロップダウンから設定してください。",
        );
        ui.add_space(8.0);

        // ADR-255: IME が OFF のときだけ、無変換/変換を Space にする入口。
        ui.horizontal_wrapped(|ui| {
            let present = [("VK_NONCONVERT"), ("VK_CONVERT")].iter().all(|from| {
                self.config
                    .keymaps
                    .iter()
                    .any(|r| r.ime.as_deref() == Some(KEYMAP_IME_OFF) && r.from == *from && r.to == ["VK_SPACE"])
            });
            if ui
                .add_enabled(!present, egui::Button::new("無変換・変換を IME OFF のとき Space にする"))
                .on_hover_text(
                    "押すと: IME が OFF のとき、無変換と変換の単独押しを Space（空白）にするルールを2つ追加します。\n\
                     IME が ON のときは、これまでどおり親指シフトとして働きます。",
                )
                .clicked()
            {
                for from in ["VK_NONCONVERT", "VK_CONVERT"] {
                    if !self.config.keymaps.iter().any(|r| {
                        r.ime.as_deref() == Some(KEYMAP_IME_OFF) && r.from == from && r.to == ["VK_SPACE"]
                    }) {
                        self.config.keymaps.push(awase::config::KeymapRule {
                            app: None,
                            from: from.to_owned(),
                            to: vec!["VK_SPACE".to_owned()],
                            ime: Some(KEYMAP_IME_OFF.to_owned()),
                        });
                    }
                }
            }
        });
        ui.collapsing("「IME の状態: OFF のとき」のルールの注意", |ui| {
            ui.label(
                "・押し続けても繰り返しません（1回押すと1回だけ送ります）。\n\
                 ・「半角英数」（IME は開いたまま英数モード）の状態では動きません。\n\
                 ・IME は ON なのに awase が OFF と思っているときは、無変換が Space（IME によっては変換や全角スペース）になることがあります。\n\
                 ・IME 側の割り当てが読めないとき（Microsoft IME 本体のキー設定など）は、何もしません。\n\
                 ・Google 日本語入力の「キー設定」に、直接入力の無変換/変換の行（空白入力など）があると、そのキーでは動きません。",
            );
        });
        ui.add_space(4.0);

        // local copy of capturing to avoid borrow-conflict with self.config.keymaps below
        let mut capturing = self.capturing;
        let (left_thumb_vk, right_thumb_vk) = keymap_thumb_vks(&self.config.general);

        // Existing rules table
        ui.label("登録済みルール");
        if self.config.keymaps.is_empty() {
            ui.label("  （ルールはまだ登録されていません）");
        } else {
            let mut rm = None;
            for (i, rule) in self.config.keymaps.iter_mut().enumerate() {
                // horizontal_wrapped: ウィンドウ幅が狭いときは行内で折り返す（リフロー）。
                // 収まる幅では従来どおり1行表示。
                ui.horizontal_wrapped(|ui| {
                    // App field
                    let mut app_buf = rule.app.clone().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut app_buf)
                                .desired_width(120.0)
                                .hint_text("全アプリ"),
                        )
                        .on_hover_text("対象プロセス名（例: vim.exe）。空欄で全アプリ対象。")
                        .changed()
                    {
                        rule.app = if app_buf.is_empty() {
                            None
                        } else {
                            Some(app_buf)
                        };
                    }

                    // IME の状態（ADR-255）: 「いつでも」か「OFF のとき」（`ime = "off"` の遅いルール）。
                    let late = rule.ime.as_deref() == Some(KEYMAP_IME_OFF);
                    let mut ime_off = late;
                    if ime_condition_combo(ui, &format!("ime_cond_{i}"), &mut ime_off) {
                        rule.ime = ime_off.then(|| KEYMAP_IME_OFF.to_owned());
                        if ime_off && !is_late_from_combo(&rule.from) {
                            // 遅いルールの from は無修飾の無変換/変換に限る（ADR-255 決定1）。
                            rule.from = "VK_NONCONVERT".to_owned();
                        }
                    }
                    let late = rule.ime.as_deref() == Some(KEYMAP_IME_OFF);
                    if !late
                        && let Some(reason) = keymap_forbidden_reason(
                            &parse_combo_str(&rule.from).3,
                            left_thumb_vk,
                            right_thumb_vk,
                            false,
                        )
                    {
                        // 「OFF のとき」から「いつでも」に戻したときなど、from が使えないキーのままのルール。
                        ui.colored_label(egui::Color32::from_rgb(200, 120, 0), "⚠from が使えません")
                            .on_hover_text(format!(
                                "{reason}\nこのまま保存すると、このルールは無効になります。"
                            ));
                    }
                    // 狭い幅で from のドロップダウンが右端に切れるのを避けるため、アプリ・IME の状態と
                    // from → to の間で行を分ける（ComboBox は内部で横並びの入れ子を作り、折り返せない）。
                    ui.end_row();

                    // from: modifiers + main key + capture button
                    // Alt 修飾は GUI から選べない（ADR-114 決定5 — バックエンドが
                    // 'from' の Alt 修飾を禁止・skip するため、対称性を保つ）。
                    // 既存 config.toml に Alt 付きルールが手書きされていた場合、
                    // その alt 値はここでは変更されず素通しされる（バックエンドが
                    // 別途警告して skip する）。
                    let (mut ctrl, mut shift, alt, mut main) = parse_combo_str(&rule.from);
                    let mut changed = false;
                    if late {
                        // 遅いルールは無修飾の無変換/変換だけ（修飾キーのチェックは出さない）。
                        if main_key_combo(
                            ui,
                            &format!("from_main_{i}"),
                            &mut main,
                            "IME が OFF のとき、この親指キーを単独で押すと to のキーを送ります。",
                            late_from_key_options(),
                        ) {
                            changed = true;
                            ctrl = false;
                            shift = false;
                        }
                    } else {
                        changed |= ui.checkbox(&mut ctrl, "Ctrl").changed();
                        changed |= ui.checkbox(&mut shift, "Shift").changed();
                        if main_key_combo(
                            ui,
                            &format!("from_main_{i}"),
                            &mut main,
                            "変換元のキーです。左の Ctrl/Shift/Alt と組み合わせて判定します。",
                            keymap_from_key_options(left_thumb_vk, right_thumb_vk),
                        ) {
                            changed = true;
                        }
                    }
                    let from_target = CaptureTarget::ExistingFrom(i);
                    capture_button(ui, &mut capturing, from_target);
                    if changed {
                        rule.from = format_combo(ctrl, shift, alt, &main);
                    }

                    ui.label("→");

                    // to: 各ステップに main key ドロップダウン + ⌨（このステップを
                    // 置換）+ x（このステップを削除）を並べる。「＋」でステップを
                    // 末尾に追加する——新規ルール側と対称な「＋＝追加／x＝削除／
                    // ⌨＝置換」という直交した操作にする（コードレビュー指摘 M3/M4）。
                    let mut rm_to = None;
                    if rule.to.is_empty() {
                        ui.label("（消費のみ）");
                    }
                    for (step_i, to_main) in rule.to.iter_mut().enumerate() {
                        main_key_combo_to(
                            ui,
                            &format!("to_main_{i}_{step_i}"),
                            to_main,
                            "再注入するキー列の1ステップです。各ステップは修飾子なしの Down+Up として送信されます。",
                            left_thumb_vk,
                            right_thumb_vk,
                        );
                        if to_main.is_empty() {
                            // 「＋」で追加した直後、まだ何も選んでいないステップ。
                            // 未選択のまま気付かず保存すると、バックエンドの
                            // KeymapTable::new がこのルール全体を無言で
                            // skip する（'to' パース失敗 → continue 'rules）
                            // ため、GUI 側でも見える形で警告する
                            // （code-review指摘）。
                            ui.colored_label(
                                egui::Color32::from_rgb(200, 120, 0),
                                "⚠未選択",
                            )
                            .on_hover_text(
                                "このステップが未選択のまま保存すると、\
                                 ルール全体が無効になります（バックエンドが\
                                 警告ログを出して丸ごとスキップします）。",
                            );
                        }
                        capture_button(ui, &mut capturing, CaptureTarget::ExistingTo(i, step_i));
                        if ui
                            .small_button("x")
                            .on_hover_text("押すと: この送信ステップを削除します。")
                            .clicked()
                        {
                            rm_to = Some(step_i);
                        }
                    }
                    if let Some(step_i) = rm_to {
                        rule.to.remove(step_i);
                        capturing = adjust_capturing_after_to_step_removed(capturing, i, step_i);
                    }
                    if ui
                        .small_button("+")
                        .on_hover_text(
                            "押すと: 送信ステップを末尾に1つ追加します（追加後、\
                             ドロップダウンまたは⌨で内容を選びます）。",
                        )
                        .clicked()
                    {
                        rule.to.push(String::new());
                    }

                    if ui
                        .small_button("x")
                        .on_hover_text("押すと: このルールを削除します。")
                        .clicked()
                    {
                        rm = Some(i);
                    }
                });
            }
            if let Some(i) = rm {
                self.config.keymaps.remove(i);
                capturing = adjust_capturing_after_rule_removed(capturing, i);
            }
        }
        ui.add_space(12.0);

        // New rule form
        ui.label("新規追加");
        egui::Grid::new("keymap_new_grid")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("  アプリ:")
                    .on_hover_text("対象プロセス名（例: vim.exe）。空欄で全アプリ対象。");
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_keymap_app)
                        .desired_width(180.0)
                        .hint_text("vim.exe など（空欄=全アプリ）"),
                )
                .on_hover_text("対象プロセス名（例: vim.exe）。空欄で全アプリ対象。");
                ui.end_row();

                ui.label("  IME の状態:").on_hover_text(IME_CONDITION_HOVER);
                if ime_condition_combo(ui, "new_ime_cond", &mut self.new_keymap_ime_off)
                    && self.new_keymap_ime_off
                {
                    // 遅いルールの from は無修飾の無変換/変換に限る。
                    self.new_keymap_from_ctrl = false;
                    self.new_keymap_from_shift = false;
                    if !is_late_from_combo(&self.new_keymap_from_main) {
                        self.new_keymap_from_main.clear();
                    }
                }
                ui.end_row();

                let from_hover =
                    "変換元のキーです。左の Ctrl/Shift と組み合わせて判定します（Alt 修飾は使用できません）。";
                ui.label("  from:").on_hover_text(from_hover);
                ui.horizontal_wrapped(|ui| {
                    if self.new_keymap_ime_off {
                        main_key_combo(
                            ui,
                            "new_from_main",
                            &mut self.new_keymap_from_main,
                            "IME が OFF のとき単独で押すキー（無変換/変換）です。",
                            late_from_key_options(),
                        );
                    } else {
                        ui.checkbox(&mut self.new_keymap_from_ctrl, "Ctrl");
                        ui.checkbox(&mut self.new_keymap_from_shift, "Shift");
                        main_key_combo(
                            ui,
                            "new_from_main",
                            &mut self.new_keymap_from_main,
                            from_hover,
                            keymap_from_key_options(left_thumb_vk, right_thumb_vk),
                        );
                    }
                    capture_button(ui, &mut capturing, CaptureTarget::NewFrom);
                })
                .response
                .on_hover_text(from_hover);
                ui.end_row();

                let to_hover =
                    "再注入するキー。「（消費のみ）」を選ぶとキーを消費するだけになります。";
                ui.label("  to:").on_hover_text(to_hover);
                ui.horizontal_wrapped(|ui| {
                    main_key_combo_to_optional(
                        ui,
                        "new_to_main",
                        &mut self.new_keymap_to_main,
                        to_hover,
                        left_thumb_vk,
                        right_thumb_vk,
                    );
                    capture_button(ui, &mut capturing, CaptureTarget::NewTo);
                })
                .response
                .on_hover_text(to_hover);
                ui.end_row();
            });
        self.capturing = capturing;
        if ui
            .button("+追加")
            .on_hover_text("押すと: 上で組み立てたルールを一覧に追加します。")
            .clicked()
        {
            if self.new_keymap_from_main.is_empty() {
                // 以前は無言で何も起きなかった（ベストプラクティスレビュー
                // 指摘）。「＋追加」を押したのに何も起きないと、ボタンが
                // 壊れていると誤解される。
                self.status = "from のキーが未選択のため追加できません。".to_string();
            } else {
                let from = format_combo(
                    self.new_keymap_from_ctrl,
                    self.new_keymap_from_shift,
                    false, // Alt は使用できない（ADR-114 決定5）
                    &self.new_keymap_from_main,
                );
                self.config.keymaps.push(awase::config::KeymapRule {
                    app: if self.new_keymap_app.is_empty() {
                        None
                    } else {
                        Some(self.new_keymap_app.clone())
                    },
                    from,
                    to: if self.new_keymap_to_main.is_empty() {
                        Vec::new()
                    } else {
                        vec![self.new_keymap_to_main.clone()]
                    },
                    ime: self.new_keymap_ime_off.then(|| KEYMAP_IME_OFF.to_owned()),
                });
                self.new_keymap_ime_off = false;
                self.new_keymap_app.clear();
                self.new_keymap_from_ctrl = false;
                self.new_keymap_from_shift = false;
                self.new_keymap_from_main.clear();
                self.new_keymap_to_main.clear();
            }
        }
    }

    /// 「キーの入れ替え」タブ（ADR-248。「ショートカット」タブから独立させた）。
    fn tab_key_swap(&mut self, ui: &mut egui::Ui) {
        self.scancode_map_section(ui);
    }

    /// 「キーの入れ替え」セクション（ADR-230）。Scancode Map（レジストリ、全ユーザー共通）のペア編集。
    ///
    /// ADR-127 の例外: このセクションの適用は画面共通の「適用」とは別の操作で、レジストリにだけ書く。
    fn scancode_map_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("キーの入れ替え");
        ui.label("選んだキーの位置を入れ替えます。変更は再起動後に有効になります。管理者権限の確認が1回表示されます。");
        ui.collapsing("困ったとき", |ui| {
            ui.label(
                "入れ替えを元に戻すには、下の「すべて解除」→「入れ替えを適用」→ 再起動の順に行います。マウスだけで操作できます。",
            );
        });
        ui.collapsing("くわしい注意", |ui| {
            ui.label(
                "・Windows の Scancode Map（レジストリ）に書き込みます。サインアウトでは反映されません。\n\
                 ・高速スタートアップが有効だと、シャットダウンしても反映されないことがあります（「再起動」を使ってください）。\n\
                 ・この設定はこのPCの全ユーザーに影響します。リモートデスクトップ接続のセッション内では動作しません。",
            );
        });
        ui.add_space(4.0);

        if self.scancode_map_view.is_none() {
            self.scancode_map_view = Some(load_scancode_view(self.ime_role_thumb_scancodes()));
        }
        let jis = matches!(
            self.config.general.keyboard_model,
            awase::scanmap::KeyboardModel::Jis
        );
        let modal_open = self.scancode_apply_confirm.is_some()
            || self.scancode_restart_confirm
            || self.scancode_close_confirm;
        let restart_pending = self.scancode_restart_pending;
        let mut action = ScancodeAction::None;
        match self.scancode_map_view.as_mut() {
            Some(ScancodeMapView::Corrupt) => {
                ui.colored_label(
                    egui::Color32::RED,
                    "レジストリの Scancode Map の形式が壊れているため、変更できません。\n\
                     手動で削除するか、他のツールで直してください。",
                );
                if ui.button("読み直す").clicked() {
                    action = ScancodeAction::Reload;
                }
            }
            Some(ScancodeMapView::ReadError(e)) => {
                ui.colored_label(egui::Color32::RED, format!("読み取りエラー: {e}"));
                if ui.button("読み直す").clicked() {
                    action = ScancodeAction::Reload;
                }
            }
            Some(ScancodeMapView::Loaded(loaded)) => {
                // 確認ダイアログは非モーダルなので、開いている間は編集を止める（開いた後の編集が黙って捨てられるのを防ぐ）。
                ui.add_enabled_ui(!modal_open, |ui| {
                    // 枠で区切り、画面共通の「適用」とは別の操作だと分かるようにする（ADR-248 決定2）。
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.weak(
                            "この枠の中は、設定ファイルとは別に、すぐ書き込みます（画面下の「適用」とは別の操作です）。",
                        );
                        action = scancode_editor_ui(ui, loaded, jis, restart_pending);
                    });
                });
            }
            None => {}
        }
        match action {
            ScancodeAction::None => {}
            ScancodeAction::Reload => {
                self.scancode_map_view = Some(load_scancode_view(self.ime_role_thumb_scancodes()));
                self.scancode_map_last_message = None;
            }
            ScancodeAction::Apply => self.request_scancode_apply(),
        }

        if let Some(msg) = &self.scancode_map_last_message {
            ui.label(msg);
        }
        if self.scancode_restart_pending {
            // 「再起動待ち」の文面は状態行（scancode_editor_ui の先頭）に出す。ここは再起動ボタンだけ。
            if ui.button("今すぐ再起動…").clicked() {
                self.scancode_restart_confirm = true;
            }
        }
    }

    /// IME の ON/OFF キー（`keys.ime_on`/`ime_off`/`ime_toggle` に修飾キーなしで書いたキー）も兼ねている親指キーのスキャンコード。
    /// これらを含む入れ替えは、IME の切り替えが働かなくなるので設定させない（ADR-248）。
    fn ime_role_thumb_scancodes(&self) -> Vec<u16> {
        use awase_windows::state::alt_impersonation::resolve_thumb_key;
        use awase_windows::vk::{VK_CONVERT, VK_NONCONVERT};
        [
            &self.config.general.left_thumb_key,
            &self.config.general.right_thumb_key,
        ]
        .into_iter()
        .filter(|name| {
            resolve_thumb_key(name).is_some_and(|(vk, _)| {
                let canonical = if vk == VK_NONCONVERT {
                    "NONCONVERT"
                } else if vk == VK_CONVERT {
                    "CONVERT"
                } else {
                    return false;
                };
                self.config.keys.has_bare_role_key(canonical)
            })
        })
        .flat_map(|name| thumb_key_scancodes(name))
        .collect()
    }

    /// 設定の親指キーに当たるスキャンコード（確認ダイアログの注意書き用）。
    fn thumb_scancodes(&self) -> Vec<u16> {
        [
            &self.config.general.left_thumb_key,
            &self.config.general.right_thumb_key,
        ]
        .into_iter()
        .flat_map(|name| thumb_key_scancodes(name))
        .collect()
    }

    /// 適用ボタン。検査して、確認が要るなら確認ダイアログを出し、要らなければそのまま昇格して適用する。
    fn request_scancode_apply(&mut self) {
        let thumbs = self.thumb_scancodes();
        let prepared = match &self.scancode_map_view {
            Some(ScancodeMapView::Loaded(loaded)) => {
                let preview = loaded.editor.preview(&loaded.entries, &thumbs);
                match &preview.plan {
                    // 二重になる設定は適用させない（図・ボタンでも作れないが、念のため適用の段で止める）。
                    _ if loaded.editor.caps_filter_conflict() => {
                        Err(Unavailable::CapsFilterDriver.text().to_string())
                    }
                    _ if loaded.editor.ime_role_conflict() => {
                        Err(Unavailable::ThumbImeRole.text().to_string())
                    }
                    Err(e) => Err(swap_error_text(*e)),
                    Ok(plan) => Ok((
                        ApplyRequest {
                            pairs: loaded.editor.pairs(),
                            cycles: loaded.editor.cycles().to_vec(),
                            caps_extra_ctrl: loaded.editor.caps_extra(),
                            expected: loaded.entries.clone(),
                            allow_displace: !plan.displaced.is_empty(),
                        },
                        preview
                            .needs_confirmation()
                            .then(|| confirmation_lines(&preview)),
                    )),
                }
            }
            _ => return,
        };
        match prepared {
            Err(message) => self.scancode_map_last_message = Some(message),
            Ok((request, Some(lines))) => {
                self.scancode_apply_confirm = Some(ScancodeApplyConfirm { lines, request });
            }
            Ok((request, None)) => self.run_scancode_apply(&request),
        }
    }

    /// 自己昇格フロー（`scancode_map_admin::request_elevated_pairs_change`）を起動して完了を待ち、結果を表示し、
    /// レジストリを読み直す（ADR-230 決定5。失敗・巻き戻しの後も今の値を読み直して表示する）。
    fn run_scancode_apply(&mut self, request: &ApplyRequest) {
        use awase_windows::scancode_apply::WorkerExit;
        use scancode_map_admin::ElevationOutcome;
        let outcome = scancode_map_admin::request_elevated_pairs_change(request);
        let success = matches!(outcome, ElevationOutcome::Success);
        // 昇格側が動いていない・書き込み前に止まった結果は、レジストリが変わっていないので編集内容を保持する
        // （読み直すと、UAC を誤って閉じただけで編集が消える）。それ以外は書き込まれた可能性があるので読み直す。
        let registry_untouched = matches!(
            outcome,
            ElevationOutcome::Cancelled
                | ElevationOutcome::LaunchError(_)
                | ElevationOutcome::Rejected(
                    WorkerExit::Invalid
                        | WorkerExit::DisplaceNotApproved
                        | WorkerExit::BadArguments
                )
        );
        // 書き込みのあと元へ戻せず、起動時と違う値が残っているかもしれない。再起動すると効くので、再起動の案内を出す。
        let may_have_changed_registry = matches!(
            outcome,
            ElevationOutcome::Rejected(WorkerExit::RollbackFailed)
        );
        self.scancode_map_last_message = Some(match outcome {
            ElevationOutcome::Success => {
                // 再起動が必要な旨は状態行と「今すぐ再起動…」で示す（ここで繰り返さない）。
                "適用しました。".to_string()
            }
            ElevationOutcome::Failed => "処理に失敗しました。".to_string(),
            ElevationOutcome::Rejected(exit) => worker_exit_text(exit).to_string(),
            ElevationOutcome::Cancelled => {
                "キャンセルされました（管理者権限が必要です）。".to_string()
            }
            ElevationOutcome::LaunchError(e) => format!("起動できませんでした: {e}"),
        });
        if success || may_have_changed_registry {
            self.scancode_restart_pending = true;
        }
        // 操作直後にのみ再読み込みする（毎フレーム読まない）。
        if !registry_untouched {
            self.scancode_map_view = Some(load_scancode_view(self.ime_role_thumb_scancodes()));
        }
    }

    /// 適用前の確認ダイアログ（注意が要る組・他ツールのエントリが消える・隠れたエントリが効き出しうる）。
    fn show_scancode_apply_confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.scancode_apply_confirm else {
            return;
        };
        let mut open = true;
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new("入れ替えの確認")
            .id(egui::Id::new("scancode_apply_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                for line in &confirm.lines {
                    ui.label(format!("・{line}"));
                }
                ui.add_space(8.0);
                ui.label("このまま適用しますか？（管理者権限の確認が表示されます）");
                ui.horizontal(|ui| {
                    if ui.button("適用する").clicked() {
                        confirmed = true;
                    }
                    if ui.button("キャンセル").clicked() {
                        cancelled = true;
                    }
                });
            });
        if confirmed {
            if let Some(confirm) = self.scancode_apply_confirm.take() {
                self.run_scancode_apply(&confirm.request);
            }
        } else if cancelled || !open {
            self.scancode_apply_confirm = None;
        }
    }

    /// 「今すぐ再起動」の確認ダイアログ。
    fn show_scancode_restart_confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.scancode_restart_confirm {
            return;
        }
        let mut open = true;
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new("再起動の確認")
            .id(egui::Id::new("scancode_restart_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(
                    "5秒後にこのPCを再起動します。保存していない作業は失われます。\n\
                     再起動しますか？",
                );
                ui.horizontal(|ui| {
                    if ui.button("再起動する").clicked() {
                        confirmed = true;
                    }
                    if ui.button("キャンセル").clicked() {
                        cancelled = true;
                    }
                });
            });
        if confirmed {
            self.scancode_restart_confirm = false;
            if let Err(e) = scancode_map_admin::request_restart() {
                self.scancode_map_last_message = Some(e);
            }
        } else if cancelled || !open {
            self.scancode_restart_confirm = false;
        }
    }

    /// 未適用の入れ替えの変更があるのにウィンドウを閉じようとしたときの破棄確認（ADR-127 追記）。
    fn show_scancode_close_confirm_modal(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.scancode_has_unapplied_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.scancode_close_confirm = true;
        }
        if !self.scancode_close_confirm {
            return;
        }
        let mut open = true;
        let mut discard = false;
        let mut back = false;
        egui::Window::new("未適用の変更")
            .id(egui::Id::new("scancode_close_confirm"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(
                    "「キーの入れ替え」に、まだ適用していない変更があります。\n\
                     破棄して閉じますか？",
                );
                ui.horizontal(|ui| {
                    if ui.button("破棄して閉じる").clicked() {
                        discard = true;
                    }
                    if ui.button("戻る").clicked() {
                        back = true;
                    }
                });
            });
        if discard {
            self.scancode_close_confirm = false;
            // 破棄を選んだので、編集状態を捨ててから閉じ直す。
            self.scancode_map_view = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if back || !open {
            self.scancode_close_confirm = false;
        }
    }

    /// 入れ替えの編集に、まだ適用していない変更がある。
    fn scancode_has_unapplied_changes(&self) -> bool {
        matches!(
            &self.scancode_map_view,
            Some(ScancodeMapView::Loaded(loaded))
                if loaded.editor.is_dirty() || loaded.editor.has_incomplete()
        )
    }

    /// 「アプリ無効化」タブ（`disable_apps`）。プロセス名のみで完結する単純な
    /// 設定のため常時表示する（2026-08-26、BUG-90: PowerToys Mouse Without Borders
    /// 使用中に物理「英数」キーが効かない不具合の回避策としてユーザーが自分で
    /// `disable_apps` に中継ウィンドウのプロセス名を追加できるようにする）。
    /// アプリ別上書き（force_text/force_bypass、`post_bypass`）の
    /// 設定画面は ADR-217 で撤去した（config.toml の直接編集では引き続き有効）。
    fn tab_disable_apps(&mut self, ui: &mut egui::Ui) {
        ui.heading("アプリを無効化");
        ui.label(
            "指定したアプリにフォーカスがある間、awase を丸ごと無効化します（force_bypass より強く、\n\
             フックレベルで生キーがそのままアプリへ届きます。DirectInput 等を使うゲームにも通用します）。\n\
             プロセス名のみで指定し、クラス名は不要です。大文字小文字・.exe の有無は区別しません。\n\
             無効化中は IME 制御（自動的な ON/OFF 切り替えなど）も完全に停止します。",
        );
        ui.add_space(4.0);
        process_list_ui(
            ui,
            "disable_apps",
            "awase を無効化するアプリ (disable_apps)",
            "フォーカス中このプロセスでは、awase のキー変換・IME 制御を一切行いません。\n既定でリモートデスクトップ接続（mstsc.exe）が登録されています\n（接続元での Ctrl キー押しっぱなし不具合対策）。",
            &mut self.config.app_overrides.disable_apps,
            &mut self.new_disable_app,
            &mut self.status,
        );
    }

    /// 「IMEキー学習」タブ。ADR-176の手動較正（1キーずつの測定、結果はIME判定に
    /// 適用されないため）は撤去し、ADR-195の学習ウィザードだけをタブの最上段に置く。
    fn tab_calibration(&mut self, ui: &mut egui::Ui) {
        ui.heading("IMEキー学習");
        ui.checkbox(
            &mut self.config.general.use_learned_keymap_table,
            "学習結果を使う（既定: ON）",
        )
        .on_hover_text(
            "「このキーを押すと IME がどうなるか」の予測に、ここで学習した結果を使うかどうかです。\n\
             ON（既定）: 学習結果があり検証を通っていれば、それを内蔵の表より優先して使います。\n\
             学習結果がまだ無いときは、ON でも内蔵の表を使います。\n\
             OFF: 学習結果があっても使わず、常に内蔵の表（IME の設定ファイル・レジストリからの判断を含む）を使います。\n\
             学習結果が実際の IME の動きと合わないと感じたときの切り分けに使えます。学習結果のファイルは消しません。",
        );
        ui.add_space(8.0);
        self.keymap_learn_wizard_ui(ui);
    }

    /// ADR-195段階6: `awase-keymap-learn-win`(独立学習プロセス、ADR195-T1)を子プロセスとして
    /// 起動し、全キー×全状態を自動巡回測定するウィザード導線。
    fn keymap_learn_wizard_ui(&mut self, ui: &mut egui::Ui) {
        self.refresh_keymap_table_state(&ui.ctx().clone());
        {
            ui.label(
                "全ての対応キー×状態を自動で巡回測定します。\n\
                 測定中は学習ウィンドウを前面に保ち、キーボードに触れないでください\n\
                 （他の窓へ切り替えたり物理キーを押すと、測定は失敗として中止されます）。",
            );
            ui.add_space(4.0);
            ui.label(keymap_learn_status::LEARNING_RECOMMENDATION);
            ui.add_space(8.0);

            let running = self.keymap_learn_rx.is_some();
            let table_state = self.keymap_table_state.clone();
            if let Some(state) = &table_state {
                ui.label(state.status_line(None));
                ui.horizontal(|ui| {
                    if state.can_adopt()
                        && ui
                            .add_enabled(!running, egui::Button::new("学習結果を使う"))
                            .clicked()
                    {
                        self.start_keymap_process(
                            keymap_learn_launcher::LearnMode::AdoptPendingJudgement,
                        );
                    }
                    if state.can_revalidate()
                        && ui
                            .add_enabled(!running, egui::Button::new("軽量再検証を実行"))
                            .clicked()
                    {
                        self.start_keymap_process(keymap_learn_launcher::LearnMode::Revalidate);
                    }
                });
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!running, egui::Button::new("学習を開始"))
                    .clicked()
                {
                    self.start_keymap_learning();
                }
                // 実キー注入を行う子プロセスなので、閉じる/ハングしたときにタスクマネージャ
                // 頼みにならないよう、UIから止める手段を必ず用意する。
                if ui
                    .add_enabled(running, egui::Button::new("キャンセル"))
                    .clicked()
                {
                    self.cancel_keymap_learning();
                }
            });

            if let Some(p) = self.keymap_learn_progress {
                ui.add_space(4.0);
                let finished = self.keymap_learn_finished;
                let fraction = if finished { 1.0 } else { p.fraction() };
                ui.add(egui::ProgressBar::new(fraction).text(format!("{:.0}%", fraction * 100.0)));
                if finished {
                    ui.label("残り約0秒");
                } else if let Some(eta_ms) = p.eta_ms {
                    // 切り捨てて表示する(1秒未満は「0秒」。四捨五入だと、終わる直前に「1秒」が残って見える)。
                    ui.label(format!("残り約{:.0}秒", (eta_ms / 1000.0).floor().max(0.0)));
                } else {
                    // 巡回の間は、状態が次々に見つかり終わりが分からないため、残り時間を出さない。
                    ui.label("残り時間を見積もり中…");
                }
            }

            if let Some(status) = &self.keymap_learn_status {
                ui.add_space(4.0);
                ui.label(status);
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn tab_layout(&mut self, ui: &mut egui::Ui) {
        // 実機で「編集タブを開くと黒い画面になり、[layout-tab] ログが一切
        // 出ない」と報告された。ログが出ないのは、途中でハング/クラッシュして
        // バッファが flush される前に消えている可能性があるため、各チェック
        // ポイントで即 flush するログに切り替える（log_checkpoint 参照）。
        let first_open = !self.layout_loaded;
        let frame_start = std::time::Instant::now();

        if first_open {
            log_checkpoint("tab_layout 開始（ensure_layout_loaded 呼び出し前）");
        }
        self.ensure_layout_loaded();
        self.drain_layout_pending_async();
        if first_open {
            log_checkpoint("ensure_layout_loaded 完了、ウィジェット構築開始");
        }

        ui.heading("配列編集");
        ui.add_space(4.0);

        // ツールバー
        ui.horizontal(|ui| {
            if ui
                .button("開く")
                .on_hover_text(
                    "押すと: ファイル選択ダイアログを開いて別の .yab ファイルを読み込みます。",
                )
                .clicked()
            {
                self.layout_do_open_dialog();
            }
            if ui
                .button("別名で書き出す")
                .on_hover_text("押すと: 現在編集中の内容を別ファイルへ書き出します。開いているファイルは変わりません。")
                .clicked()
            {
                self.layout_do_save_as_dialog();
            }
            if ui
                .button("再読み込み")
                .on_hover_text(
                    "押すと: ディスク上のファイルを読み直します（未保存の編集は失われます）。",
                )
                .clicked()
            {
                self.layout_do_reload();
            }
        });
        ui.horizontal(|ui| {
            ui.label("パス:").on_hover_text(
                "開いている .yab ファイルのパスです。書き換えて Enter を押すと\nそのパスのファイルを開きます。",
            );
            let resp = ui
                .add(
                    egui::TextEdit::singleline(&mut self.layout_file_path_buf)
                        .desired_width(300.0),
                )
                .on_hover_text("Enter を押すと: このパスのファイルを開きます。");
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.layout_do_open_from_text_box();
            }
        });
        ui.horizontal(|ui| {
            let fname = self
                .layout_file_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or("-", |n| n.to_str().unwrap_or("-"));
            ui.label(fname);
            ui.separator();
            ui.label(if self.layout_modified {
                egui::RichText::new("変更あり").color(egui::Color32::from_rgb(200, 80, 0))
            } else {
                egui::RichText::new("保存済み").color(egui::Color32::from_rgb(0, 140, 0))
            });
            ui.separator();
            ui.label(keyboard_model_label(self.config.general.keyboard_model))
                .on_hover_text(
                    "配列のキーボード配列（JIS/US）は「全般設定」タブの設定に従います。",
                );
            if !self.layout_status.is_empty() {
                ui.separator();
                ui.label(&self.layout_status);
            }
        });
        ui.add_space(8.0);

        // 面タブ
        //
        // LeftThumbShift/RightThumbShift（小指左親指シフト/小指右親指シフト、
        // ADR-097）はUIタブから一時的に隠す。実機確認で、この面に何も
        // 割り当てていない状態だと親指+小指+文字キーの同時打鍵でアルファベットが
        // そのまま出力されてしまうことが分かり、既定でリリースできる完成度に
        // 達していないと判断した。Face enum・YabLayout フィールド・.yab の
        // パース/シリアライズ・エンジンの面解決ロジックは維持する
        // （.yab を直接編集すればこれまで通り機能する。UI から選べなくする
        // だけ）。ADR-097 の既定配列（やまぶきR互換の割り当て）が確定したら
        // このフィルタを外す。
        ui.horizontal(|ui| {
            for (face, label) in FACES
                .iter()
                .filter(|(f, _)| !matches!(f, Face::LeftThumbShift | Face::RightThumbShift))
            {
                let is_active = self.layout_current_face == *face;
                let btn_text = if is_active {
                    egui::RichText::new(*label).strong()
                } else {
                    egui::RichText::new(*label)
                };
                if ui
                    .selectable_label(is_active, btn_text)
                    .on_hover_text("クリックすると: このシフト面のキー配列に切り替えて表示します。")
                    .clicked()
                {
                    self.layout_current_face = *face;
                    self.clear_layout_edit_selection();
                }
            }
        });
        ui.separator();

        // 凡例
        ui.horizontal(|ui| {
            ui.label("凡例:");
            color_legend(ui, egui::Color32::from_rgb(255, 255, 255), "打鍵(ローマ字)");
            color_legend(ui, egui::Color32::from_rgb(210, 230, 255), "リテラル");
            color_legend(ui, egui::Color32::from_rgb(210, 255, 220), "特殊キー");
            color_legend(
                ui,
                egui::Color32::from_rgb(200, 235, 255),
                "打鍵(記号/数字)",
            );
            color_legend(ui, egui::Color32::from_rgb(220, 220, 220), "なし");
        });
        ui.add_space(8.0);

        if first_open {
            log_checkpoint("ツールバー/タブ/凡例 描画完了、グリッド描画開始");
        }
        // ScrollArea::vertical()（縦のみ）ではなく ::both() を使う。理由:
        // 縦専用スクロール領域は横方向を単に available 幅へ clip するだけで
        // 自前の横スクロールバーを持たず、しかも egui 0.31.1 の ScrollArea は
        // 常に content_max_size を自身の可視サイズに収める（scroll_area.rs の
        // `if true {}` 分岐、`content_max_size[d] = f32::INFINITY` はデッド
        // コード）ため、外側の egui::ScrollArea::both()（tab_layout の呼び出し元、
        // Main content の横スクロール = 最終フォールバック、7207413c 参照）も
        // キーボード図の実際の幅を検知できず、横スクロールバーが出ないまま
        // 右端が切れていた（ウィンドウを既定幅より手動で縮めると発生。#156
        // code review 1周目の指摘）。
        //
        // かといって ScrollArea を丸ごと外すと、ツールバー/保存・開くボタン/
        // 面タブ/凡例（このスコープの外、上で描画済み）まで grid+編集パネルと
        // 一緒に縦スクロールしてしまい、編集パネルが伸びた状態で下へスクロール
        // すると保存ボタンや面タブが画面外に流れて操作しづらくなる（#156
        // code review 2周目の指摘）。そこでこの内側スコープだけ独立した
        // スクロール領域として残しつつ、::both() にして自前の横スクロール
        // バーを持たせることで、上のツールバー類は固定したまま
        // grid+編集パネル側の横オーバーフローにも到達できるようにする。
        egui::ScrollArea::both().show(ui, |ui| {
            self.draw_layout_keyboard_grid(ui);
            if first_open {
                log_checkpoint("グリッド描画完了、編集パネル描画開始");
            }
            ui.add_space(8.0);
            ui.separator();
            self.draw_layout_edit_panel(ui);
        });

        if first_open {
            log_checkpoint(&format!(
                "初回描画完了（読み込み+全ウィジェット構築）: 合計 {}ms",
                frame_start.elapsed().as_millis()
            ));
        }
    }

    fn draw_layout_keyboard_grid(&mut self, ui: &mut egui::Ui) {
        let row_sizes = self.config.general.keyboard_model.row_sizes();
        let mut clicked_pos = None;

        // Row indents to simulate staggered keyboard layout
        let indents: [f32; 4] = [0.0, 14.0, 28.0, 42.0];

        for (row, &cols) in row_sizes.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(indents[row]);
                for col in 0..cols {
                    #[expect(clippy::cast_possible_truncation)]
                    let pos = PhysicalPos::new(row as u8, col as u8);
                    let value = self.layout_face(self.layout_current_face).get(&pos);
                    let is_selected = self.layout_selected_pos == Some(pos);

                    let display = cell_display(value);
                    let bg_color = cell_color(value);
                    let stroke = if is_selected {
                        egui::Stroke::new(2.5_f32, egui::Color32::from_rgb(30, 100, 220))
                    } else {
                        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(160, 160, 160))
                    };

                    let tip = cell_tooltip(value, pos);
                    let btn =
                        egui::Button::new(egui::RichText::new(display).monospace().size(14.0))
                            .fill(bg_color)
                            .stroke(stroke)
                            .min_size(egui::vec2(40.0, 34.0));

                    if ui.add(btn).on_hover_text(tip).clicked() {
                        clicked_pos = Some(pos);
                    }
                }
            });
        }

        if let Some(pos) = clicked_pos {
            self.select_layout_cell(pos);
        }
    }

    #[expect(clippy::too_many_lines)]
    fn draw_layout_edit_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("編集パネル");
        let Some(pos) = self.layout_selected_pos else {
            ui.label(
                egui::RichText::new("キーボードグリッドのセルをクリックして選択してください")
                    .italics()
                    .color(egui::Color32::GRAY),
            );
            return;
        };

        // Position display
        let pos_label = format!(
            "位置: 行 {} 列 {}  (row={}, col={})",
            pos.row + 1,
            pos.col + 1,
            pos.row,
            pos.col
        );
        ui.label(egui::RichText::new(pos_label).strong());
        ui.add_space(4.0);

        // コピー履歴: 「コピー」を押すたびに選択中セルの値が履歴の先頭に
        // 積まれる。履歴の項目をクリックすると選択中セルへ直接貼り付ける。
        ui.horizontal(|ui| {
            if ui
                .button("コピー")
                .on_hover_text("選択中のセルの値を履歴に追加します。")
                .clicked()
            {
                self.copy_layout_cell();
            }
            ui.label("履歴（クリックで貼り付け）:");
            if self.layout_clipboard_history.is_empty() {
                ui.label(
                    egui::RichText::new("(空)")
                        .small()
                        .color(egui::Color32::GRAY),
                );
            }
        });
        if !self.layout_clipboard_history.is_empty() {
            // 狭いウィンドウ幅でもボタン列が画面外に切れないよう折り返す
            // （他タブと同様のリフロー対応）。
            ui.horizontal_wrapped(|ui| {
                for value in self.layout_clipboard_history.clone() {
                    let label = cell_display(Some(&value));
                    let tip = value_description(Some(&value));
                    if ui.button(label).on_hover_text(tip).clicked() {
                        self.paste_layout_cell(value);
                    }
                }
            });
        }
        ui.add_space(4.0);

        // Type selector (radio buttons)
        ui.add_enabled_ui(!self.layout_edit_origin_is_sequence, |ui| {
            ui.horizontal(|ui| {
                ui.label("種別:");
                ui.radio_value(&mut self.layout_edit_kind, ValueKind::Keystroke, "打鍵")
                    .on_hover_text(
                        "ローマ字（複数文字、例: 「si」「tsu」）またはキーボード上の\n\
                     記号・数字（例: 「!」「1」）を、実際のキー押下として送信し、\n\
                     IME に処理させます。\n\
                     \n\
                     アルファベットのみならローマ字入力として（かな変換テーブルを\n\
                     引いてかな文字を出力）、それ以外（記号・数字）はキーシーケンス\n\
                     として扱われ、結果は今の IME の変換モードに依存します。\n\
                     \n\
                     JIS キーボード上に存在する文字（半角の英数字・記号）のみ\n\
                     入力できます。全角で入力しても自動で半角に変換されるので、\n\
                     半角/全角を意識する必要はありません。",
                    );
                ui.radio_value(&mut self.layout_edit_kind, ValueKind::Literal, "リテラル")
                    .on_hover_text(
                        "指定した文字列を Unicode 文字としてそのまま直接送信します\n\
                     （IME を一切経由しません）。IME や変換モードに関係なく必ず\n\
                     その文字が出ます。「ー」「…」のような固定記号に向いています。",
                    );
                ui.radio_value(&mut self.layout_edit_kind, ValueKind::Special, "特殊キー")
                    .on_hover_text(
                        "Backspace / Escape / Enter / Space / Delete / Insert / \n\
                     矢印 / Home / End / PageUp / PageDown を送信します。",
                    );
                ui.radio_value(&mut self.layout_edit_kind, ValueKind::Vk, "VKコード")
                    .on_hover_text(
                        "仮想キーコードを16進数で直接指定します（やまぶきR互換の\n\
                     「V」+16進数指定）。特殊キーに無いキーを送りたい場合に使います。",
                    );
                ui.radio_value(&mut self.layout_edit_kind, ValueKind::None, "なし")
                    .on_hover_text("このキーへの割り当てを解除します（パススルー）。");
            });
        });
        if self.layout_edit_origin_is_sequence {
            ui.label(
                egui::RichText::new(
                    "このセルは打鍵列構文を含むため、GUIでは編集できません。.yabを直接編集してください。",
                )
                .small()
                .color(egui::Color32::GRAY),
            );
        }
        ui.add_space(4.0);

        // Value input
        // round4 architect W3/premortem R4-2: ADR-115打鍵列セルは種別ラジオ
        // （上記）だけでなく値ウィジェットもここで無効化する。
        // `layout_edit_origin_is_sequence`ガード（commit_pending_layout_edit
        // ステップ2）が既にコミットを構造的に阻止しているため、これはUI上の
        // 二重の防御（「操作しても何も起きない」編集可能に見えるUIを残さない）。
        ui.add_enabled_ui(!self.layout_edit_origin_is_sequence, |ui| {
        match self.layout_edit_kind {
            ValueKind::Keystroke => {
                ui.horizontal(|ui| {
                    ui.label("打鍵:").on_hover_text(
                        "ローマ字（例: ka, si, tsu）または半角記号/数字（例: !, 1）を入力します。",
                    );
                    let resp = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.layout_edit_value)
                                .desired_width(120.0)
                                .hint_text("例: ka, si, tsu, !, 1"),
                        )
                        .on_hover_text(
                            "ローマ字（例: ka, si, tsu）または半角記号/数字（例: !, 1）を入力します。",
                        );
                    if resp.changed() && !self.ime_composing && !self.ime_event_this_frame {
                        self.layout_edit_value = normalize_keystroke_input(&self.layout_edit_value);
                    }
                });
                let trimmed = self.layout_edit_value.trim();
                if let Some(bad) = find_invalid_keystroke_char(trimmed) {
                    ui.colored_label(
                        egui::Color32::RED,
                        format!("「{bad}」は JIS キーボード上のキーとして入力できません"),
                    );
                } else if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
                    let preview: String = self
                        .kana_table
                        .kana_for_romaji(trimmed)
                        .map_or_else(|| "（未対応）".to_string(), |c| c.to_string());
                    ui.horizontal(|ui| {
                        ui.label("かな変換:");
                        ui.label(
                            egui::RichText::new(&preview)
                                .size(22.0)
                                .strong()
                                .color(egui::Color32::from_rgb(0, 80, 160)),
                        );
                    });
                } else if !trimmed.is_empty() {
                    ui.label(
                        egui::RichText::new("※ 記号/数字のキーシーケンスとして IME に処理させます")
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                }
            }
            ValueKind::Literal => {
                ui.horizontal(|ui| {
                    ui.label("文字:")
                        .on_hover_text("このキーを押したときに直接送信する文字列です。");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.layout_edit_value)
                            .desired_width(120.0)
                            .hint_text("例: ー、…"),
                    )
                    .on_hover_text("このキーを押したときに直接送信する文字列です。");
                });
                ui.label(
                    egui::RichText::new("※ Unicode 文字をそのまま送信します")
                        .small()
                        .color(egui::Color32::GRAY),
                );
            }
            ValueKind::Special => {
                let special_hover = "このキーを押したときに送信する特殊キーを選びます。";
                let previous_idx = self.layout_edit_special_idx;
                ui.horizontal(|ui| {
                    ui.label("特殊キー:").on_hover_text(special_hover);
                    let response = egui::ComboBox::from_id_salt("special_key")
                        .selected_text(SPECIAL_KEYS[self.layout_edit_special_idx].1)
                        .show_ui(ui, |ui| {
                            for (i, (_, name)) in SPECIAL_KEYS.iter().enumerate() {
                                ui.selectable_value(&mut self.layout_edit_special_idx, i, *name);
                            }
                        })
                        .response;
                    response.on_hover_text(special_hover);
                });
                // `ComboBox::show_ui`（`show_index`とは異なる素の版）は内側の
                // `selectable_value`のクリックを`Response::changed()`へ伝播しない
                // （egui-0.31.1のcombo_box_dyn実装を確認済み）。ここで`changed()`
                // を条件にすると特殊キーが恒久的にコミットされないため、選択前後の
                // インデックス比較で明示的に変更を検知する（判定・コミット自体は
                // `commit_special_key_if_changed`に切り出し、egui/ComboBoxの
                // ポインタ操作をシミュレートしなくてもユニットテストできるように
                // している）。
                self.commit_special_key_if_changed(pos, previous_idx);
            }
            ValueKind::Vk => {
                ui.horizontal(|ui| {
                    ui.label("VKコード (16進):")
                        .on_hover_text("送信する仮想キーコードを16進数で指定します（例: 1D）。");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.layout_edit_value)
                            .desired_width(80.0)
                            .hint_text("例: 1D"),
                    )
                    .on_hover_text("送信する仮想キーコードを16進数で指定します（例: 1D）。");
                });
                if !self.layout_edit_value.trim().is_empty()
                    && u16::from_str_radix(
                        self.layout_edit_value.trim().trim_start_matches('V'),
                        16,
                    )
                    .is_err()
                {
                    ui.colored_label(egui::Color32::RED, "16進数として解釈できません");
                }
            }
            ValueKind::None => {
                ui.label(
                    egui::RichText::new("このキーへの割り当てを解除します")
                        .color(egui::Color32::GRAY),
                );
                if self.layout_face(self.layout_current_face).get(&pos) != Some(&YabValue::None)
                    && ui.button("このキーの割り当てを解除").clicked()
                {
                    self.layout_face_mut(self.layout_current_face)
                        .insert(pos, YabValue::None);
                    self.layout_modified = true;
                    self.select_layout_cell(pos);
                }
            }
        }
        });
    }

    #[expect(clippy::too_many_lines)]
    fn tab_advanced(&mut self, ui: &mut egui::Ui) {
        ui.heading("上級者向け設定");
        ui.add_space(4.0);

        // Engine on/off
        // 2026-09-02 ユーザー判断: 旧称「エンジン ON/OFF」→「親指シフト
        // ON/OFF」は、隣接する「IME ON/OFF」（Windows側のIME状態）と紛らわしい
        // という指摘を受け「awase 有効/無効」へ改称。かつ日常的に触る設定
        // ではないため「キー設定」タブから本タブへ移動した。
        // 2026-09-03 ユーザー判断: 「awase 有効/無効」もエンジンという実装用語が
        // 残り分かりにくいという指摘を受け、状態そのものを名付ける「親指シフト
        // 入力／ローマ字入力」へ改称。ON/OFF表記をやめたことで「IME ON/OFF」との
        // 混同も避けられる。
        let awase_enable_hover = "ローマ字入力にすると、キー入力の変換（親指シフト同時打鍵判定・\n\
             ローマ字→かな変換）を一切行わず、すべてのキーをそのまま素通しします。\n\
             Windows 側の IME の ON/OFF 状態には影響しません（別項目の「IME ON/OFF」参照）。";
        ui.label("親指シフト入力／ローマ字入力")
            .on_hover_text(awase_enable_hover);
        combo_key_list_ui(
            ui,
            "親指シフト入力にする",
            "eng_on",
            &mut self.config.keys.engine_on,
            &mut self.new_engine_on,
            "親指シフト入力に切り替えるキーの組み合わせです。\n複数登録できます。",
            &mut self.status,
        );
        combo_key_list_ui(
            ui,
            "ローマ字入力にする",
            "eng_off",
            &mut self.config.keys.engine_off,
            &mut self.new_engine_off,
            "ローマ字入力に切り替えるキーの組み合わせです。\n複数登録できます。",
            &mut self.status,
        );
        let solo_repeat_hover = "指定キーを単独で素早く5回連続押下するとローマ字入力に切り替えます。\nCtrl スタック等で通常のキー操作が効かなくなった際の緊急脱出用です。";
        ui.horizontal(|ui| {
            ui.label("  単独5連打でローマ字入力にする:")
                .on_hover_text(solo_repeat_hover);
            solo_repeat_combo(
                ui,
                &mut self.config.keys.engine_off_solo_repeat,
                solo_repeat_hover,
            );
        });
        ui.add_space(8.0);

        // Toggle hotkey
        ui.label("親指シフト入力／ローマ字入力 切替")
            .on_hover_text(awase_enable_hover);
        let engine_toggle_hover =
            "親指シフト入力とローマ字入力をトグルするホットキーです。\nシステム全体で有効です。";
        ui.horizontal(|ui| {
            ui.label("  切替:").on_hover_text(engine_toggle_hover);
            hotkey_combo_ui(
                ui,
                "engine_toggle_hotkey",
                &mut self.config.general.engine_toggle_hotkey,
                engine_toggle_hover,
            );
        });
        ui.add_space(8.0);

        // confirm_mode / speculative_delay_ms は設定画面から完全に非表示にした
        // （2026-08-30、ユーザー判断: 「wait 単一表示というか設定UIから見えなく
        // したらいい」）。`config.toml` に `confirm_mode = "ngram_predictive"` と
        // 手書きすれば使える純粋な toml 裏設定（v2 で選択肢は wait / ngram_predictive
        // の2択。旧値 speculative / two_phase / adaptive_timing は wait として読む）。

        let slider_with_tip = |ui: &mut egui::Ui,
                               label: &str,
                               tip: &str,
                               suffix: &str,
                               val: &mut u32,
                               range: std::ops::RangeInclusive<u32>| {
            ui.horizontal(|ui| {
                ui.label(label).on_hover_text(tip);
                ui.add(egui::Slider::new(val, range).suffix(suffix))
                    .on_hover_text(tip);
            });
        };
        slider_with_tip(
            ui,
            "3キー分岐マージン:",
            "char1→親指→char2 と3キーが来た場合の仲裁マージンです。\n\
             2つの間隔の差がこの割合を超えるとタイミングだけで決定し、\n\
             それ以外は n-gram で判定します（下の n-gram 設定を参照）。",
            " %",
            &mut self.config.general.timing_margin_percent,
            0..=100,
        );
        slider_with_tip(
            ui,
            "重なり不足マージン:",
            "文字キー+親指キーの物理的な重なり時間がこの割合未満だと\n\
             「重なり不足」とみなし、n-gram でタイブレークします\n\
             （n-gram が無効なら単独打鍵扱いになります）。",
            " %",
            &mut self.config.general.min_overlap_margin_percent,
            0..=100,
        );
        ui.add_space(8.0);

        ui.checkbox(
            &mut self.config.general.swallow_alt_kana_input_method_switch,
            "Alt+かな による IME 入力方式切替（ローマ字⇔JIS かな）を無効化する",
        )
        .on_hover_text(
            "ON(既定)の場合、物理 Alt を押しながら「かな」キーを押しても、\n\
             MS-IME の「ローマ字入力 ⇔ JIS かな直接入力」切替ショートカットが\n\
             発動しないようにブロックします。\n\
             JIS かな直接入力に切り替わると、awase が送出するローマ字綴りの\n\
             キー列が誤読され、一度切り替わると awase 側からは元に戻せません\n\
             （Windows にこの入力方式を外部から切り替える公式 API が無いため）。\n\
             JIS かな直接入力を意図的に使いたい場合（= awase をローマ字入力に\n\
             して使う場合など）のみ OFF にしてください。",
        );
        ui.add_space(4.0);
        half_width_alnum_toggle_combo(ui, &mut self.config.general.half_width_alnum_toggle);
        ui.add_space(4.0);
        keystroke_sequence_checkbox(ui, &mut self.config.general.keystroke_sequence);
        ui.add_space(8.0);
        // n-gram はタイブレーク（3キー分岐・重なり不足判定・2キーしきい値の
        // 動的調整）に confirm_mode を問わず常に使われる（ngram_file が
        // ロードできていれば）。かつては「confirm_mode が n-gram 予測の
        // ときだけ使う」という誤った前提でグレーアウトしていたが、
        // 実際にはタイブレーク経路は wait を含む全モードで有効なため
        // 2026-08-30 に外した。
        let ngram_file_hover = "n-gram 統計データファイルのパスです。\n.csv.gz または .toml 形式に対応しています。\n同時打鍵のタイブレーク（3キー分岐・重なり不足判定）に\nconfirm_mode を問わず常に使われます。";
        ui.horizontal(|ui| {
            ui.label("n-gram ファイル:").on_hover_text(ngram_file_hover);
            let mut buf = self.config.general.ngram_file.clone().unwrap_or_default();
            if ui
                .text_edit_singleline(&mut buf)
                .on_hover_text(ngram_file_hover)
                .changed()
            {
                self.config.general.ngram_file = if buf.is_empty() { None } else { Some(buf) };
            }
        });
        slider_with_tip(
            ui,
            "n-gram 調整幅:",
            "n-gram による同時打鍵しきい値調整の幅です。\n大きいほど予測の影響が強くなります。",
            " ms",
            &mut self.config.general.ngram_adjustment_range_ms,
            0..=100,
        );
        slider_with_tip(
            ui,
            "n-gram 最小閾値:",
            "n-gram で調整される同時打鍵しきい値の下限です。\nこれより短い閾値にはなりません。",
            " ms",
            &mut self.config.general.ngram_min_threshold_ms,
            10..=200,
        );
        slider_with_tip(
            ui,
            "n-gram 最大閾値:",
            "n-gram で調整される同時打鍵しきい値の上限です。\nこれより長い閾値にはなりません。",
            " ms",
            &mut self.config.general.ngram_max_threshold_ms,
            50..=500,
        );
        ui.add_space(8.0);
        slider_with_tip(
            ui,
            "フォーカスデバウンス:",
            "フォーカス切り替え時のデバウンス時間です。\nAlt+Tab などでフォーカスが連続変更される際の誤検知を防ぎます。",
            " ms",
            &mut self.config.general.focus_debounce_ms,
            0..=200,
        );
        slider_with_tip(
            ui,
            "IME ポーリング間隔:",
            "IME 状態のポーリング間隔です。\nマウスで言語バーを操作した場合などの検出用です。\n小さいほどレスポンスが良くなりますが、CPU 負荷が増えます。",
            " ms",
            &mut self.config.general.ime_poll_interval_ms,
            100..=5000,
        );
        ui.horizontal(|ui| {
            let layouts_dir_hover = "配列定義ファイル (.yab) を格納するフォルダです。";
            ui.label("レイアウトディレクトリ:")
                .on_hover_text(layouts_dir_hover);
            ui.text_edit_singleline(&mut self.config.general.layouts_dir)
                .on_hover_text(layouts_dir_hover);
        });
        ui.add_space(12.0);
        ui.separator();
        auto_detect_section(ui, &mut self.config.auto_detect);
        ui.add_space(12.0);
        ui.separator();
        indicator_evidence_section(ui, &mut self.config.indicator_evidence);
    }
}

// ── 入力インジケーターを読む補助（ADR-271、上級者向け）──

/// 段階の画面での名前と説明（ADR-271 D6）。画面に出すのは `ui_max_level()` 以下の段階だけ。
fn evidence_level_text(
    source: awase_windows::indicator_evidence::EvidenceSource,
    level: awase::config::EvidenceLevel,
) -> (&'static str, &'static str) {
    use awase::config::EvidenceLevel;
    use awase_windows::indicator_evidence::EvidenceSource;
    match (source, level) {
        (_, EvidenceLevel::Off) => ("使わない", "内容を読みません。"),
        (EvidenceSource::Glyph, EvidenceLevel::Observe) => (
            "記録だけする",
            "前面のウィンドウが変わったときに、タスクバーの入力インジケーターの小さな範囲を画面から取り込み、\n取り込めたか・失敗の理由だけを記録します。画像は保存も送信もしません。動作は変わりません。\nウイルス対策ソフトが画面の取り込みを検出する場合があります。不具合報告に件数が含まれます。",
        ),
        (_, EvidenceLevel::Unobserved) => (
            "読めないウィンドウでだけ使う",
            "IME の状態が読めないウィンドウでだけ、読んだ結果を awase の判断に使います。",
        ),
        (_, EvidenceLevel::All) => (
            "すべてのウィンドウで使う",
            "読めるウィンドウでも、読んだ結果を awase の判断に使います。利用者の責任で選びます。",
        ),
    }
}

/// 画面で選べる段階（`Off` から `ui_max_level()` まで）。
fn evidence_levels_shown(
    source: awase_windows::indicator_evidence::EvidenceSource,
) -> Vec<awase::config::EvidenceLevel> {
    use awase::config::EvidenceLevel::{All, Observe, Off, Unobserved};
    [Off, Observe, Unobserved, All]
        .into_iter()
        .filter(|l| *l <= source.ui_max_level())
        .collect()
}

/// 証拠源 1 つ分の行。`ui_max_level()` を超える設定値は書き換えず（保存は丸めない。ADR-271 D3）、注記だけ出す。
fn evidence_row(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    source: awase_windows::indicator_evidence::EvidenceSource,
    value: &mut awase::config::EvidenceLevel,
) {
    let effective = source.effective(*value);
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.label(label);
        egui::ComboBox::from_id_salt(id)
            .selected_text(evidence_level_text(source, effective).0)
            .width(240.0)
            .show_ui(ui, |ui| {
                for level in evidence_levels_shown(source) {
                    let (name, hover) = evidence_level_text(source, level);
                    if ui
                        .selectable_label(effective == level, name)
                        .on_hover_text(hover)
                        .clicked()
                    {
                        chosen = Some(level);
                    }
                }
            });
    });
    ui.label(evidence_level_text(source, effective).1);
    if effective != *value {
        ui.colored_label(
            egui::Color32::from_rgb(200, 120, 0),
            format!(
                "設定値: {:?}(この版では「{}」として動作します。保存しない限り書き換えません)",
                value,
                evidence_level_text(source, effective).0
            ),
        );
    }
    if let Some(level) = chosen {
        *value = level;
    }
}

/// 「入力インジケーターを読む補助」（ADR-271）。上級者向けタブの末尾に置く。
fn indicator_evidence_section(ui: &mut egui::Ui, cfg: &mut awase::config::IndicatorEvidenceConfig) {
    use awase_windows::indicator_evidence::EvidenceSource;
    ui.heading("入力インジケーターを読む補助（上級者向け）");
    ui.add_space(4.0);
    ui.label(
        "IME の状態が読めないウィンドウで、タスクバーの入力インジケーターから現在の状態を知る補助です。\n\
         画面の一部（字形）を読みます。ウイルス対策ソフトによっては\n\
         不審な動作として検出することがあるため、既定は「使わない」です。IME へは何も書き込みません。\n\
         反映は awase の再起動後です。",
    );
    // 字形はコードが入るまで選べない（`ui_max_level()` が `Off` の間は行ごと出さない）。
    if EvidenceSource::Glyph.ui_max_level() >= awase::config::EvidenceLevel::Observe {
        ui.add_space(4.0);
        evidence_row(
            ui,
            "indicator_evidence_glyph",
            "字形:",
            EvidenceSource::Glyph,
            &mut cfg.glyph,
        );
        // ADR-283 §10: 字形を「使わない」のときは意味を持たないので出さない。
        if EvidenceSource::Glyph.effective(cfg.glyph) >= awase::config::EvidenceLevel::Observe {
            ui.add_space(4.0);
            ui.checkbox(
                &mut cfg.glyph_push_trigger,
                "欄の移動・モード系の打鍵・途切れでも再読みする（push 通知。既定は使わない）",
            )
            .on_hover_text(
                "前面窓を切り替えたとき以外にも、タスクバーのインジケーターの見た目が変わったら\n\
                 すぐ再読みします（ADR-283 §10）。MS-IME 本体での動作は未確認です。",
            );
        }
    }
}

// ── 打鍵列からの入力言語の推定（ADR-263、上級者向け）──

/// `[auto_detect]` の動作の選択肢（設定画面の 1 つのプルダウン）。内部の設定は `mode` と `scope` の 2 つの軸だが、
/// 画面では意味のある組み合わせに集約する（軸を並べると分かりにくい。所有者判断 2026-10-17）。
/// これに当たらない組み合わせ（config.toml に手書きした `ime_on` + `all` など）は「カスタム」と表示する。
const AUTO_DETECT_PRESETS: [(
    awase::config::AutoDetectMode,
    awase::config::AutoDetectScope,
    &str,
    &str,
); 5] = [
    (
        awase::config::AutoDetectMode::Off,
        awase::config::AutoDetectScope::Unobserved,
        "無効",
        "何もしません。",
    ),
    (
        awase::config::AutoDetectMode::Observe,
        awase::config::AutoDetectScope::Unobserved,
        "記録のみ（既定）",
        "打鍵は今までどおりで、判定の結果をジャーナル（不具合報告に載る診断記録）に残すだけです。\n\
         キー入力の挙動は変わりません。",
    ),
    (
        awase::config::AutoDetectMode::ImeOn,
        awase::config::AutoDetectScope::Unobserved,
        "IME の状態が読めないウィンドウで、日本語ならひらがなにする",
        "ウィンドウ内の IME 状態が読めないと学習されたウィンドウだけが対象です。\n\
         Alt+Tab 直後や長い無操作のあとの最初の数打鍵を最大 2.5 秒だけ保持し、親指シフトで打っていると\n\
         判定できたときだけ、ひらがなキーを 1 回送ってから保持した打鍵を流します。\n\
         英数と判定した・決まらなかった場合は、保持した打鍵をそのまま流すだけです。\n\
         awase が IME ON とみなしているときだけ動きます。保持中にウィンドウが変わると、保持した打鍵は捨てられます。",
    ),
    (
        awase::config::AutoDetectMode::ImeOn,
        awase::config::AutoDetectScope::All,
        "すべてのウィンドウで、日本語ならひらがなにする",
        "上の動作を、IME の状態が読めるウィンドウ（Chrome など）にも広げます。読めるウィンドウでは awase の想定が\n\
         実際の状態に追随するため、判定の書き込みの結果が次の観測で揃うまで食い違うことがあります。\n\
         TSF ネイティブのウィンドウ（Windows Terminal など）も含みます。入力中継ツールのウィンドウだけは対象外です。\n\
         英数と判定した場合は、保持した打鍵をそのまま流すだけで、半角英数にはしません。",
    ),
    (
        awase::config::AutoDetectMode::ImeOnEisu,
        awase::config::AutoDetectScope::All,
        "すべてのウィンドウで、日本語ならひらがな・英数なら半角英数にする",
        "上の動作に加えて、打鍵列が英数（英語・コード・他言語）と判定できたときは、左Shift単独タップと同じ半角英数\n\
         （IME は ON のまま）に入り、保持した打鍵をそのまま流します。半角英数のトグルが有効な設定のときだけ働きます。\n\
         日本語を英数と誤判定しても、Shift のタップなどで戻れます。\n\
         誤判定の率は、詳細の「半角英数にする確信度」で決まります。\n\
         TSF ネイティブのウィンドウ（Windows Terminal など）も含みます。入力中継ツールのウィンドウだけは対象外です。",
    ),
];

/// 現在の設定が当たる選択肢の番号（当たらなければ `None` = カスタム）。
fn auto_detect_preset_index(cfg: &awase::config::AutoDetectConfig) -> Option<usize> {
    AUTO_DETECT_PRESETS
        .iter()
        .position(|(mode, scope, _, _)| *mode == cfg.mode && *scope == cfg.scope)
}

/// 選択肢を設定に反映する（`mode` と `scope` だけを書き換える。数値・アプリの指定は触らない）。
fn apply_auto_detect_preset(cfg: &mut awase::config::AutoDetectConfig, index: usize) {
    if let Some((mode, scope, _, _)) = AUTO_DETECT_PRESETS.get(index) {
        cfg.mode = *mode;
        cfg.scope = *scope;
    }
}

/// プロセス名の一覧を、設定画面の 1 行の入力欄に出す文字列にする（カンマ区切り）。
fn apps_to_text(apps: &[String]) -> String {
    apps.join(", ")
}

/// 入力欄の文字列をプロセス名の一覧に直す（カンマ・空白・改行区切り、空は捨てる）。
fn text_to_apps(text: &str) -> Vec<String> {
    text.split(|c: char| c == ',' || c == '、' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// 「打鍵列からの入力言語の推定」（ADR-263）の設定。上級者向けタブの末尾に置く。
/// 画面に常に出すのは動作の選択肢（5 択）だけで、数値とアプリの指定は折りたたみの「詳細」に入れる。
fn auto_detect_section(ui: &mut egui::Ui, cfg: &mut awase::config::AutoDetectConfig) {
    ui.heading("打鍵列からの入力言語の推定");
    ui.add_space(4.0);
    ui.label(
        "ウィンドウを切り替えた直後や、しばらく操作がなかったあとの最初の数打鍵から、\n\
         親指シフトで打っているかどうかを判定します。IME の状態が読めないウィンドウで、\n\
         awase の想定と実際の IME の状態がずれて、最初の文字が化けるのを防ぐための機能です。",
    );
    ui.add_space(4.0);

    let current = auto_detect_preset_index(cfg);
    let selected_text = current.map_or_else(
        || format!("カスタム（{:?} / {:?}）", cfg.mode, cfg.scope),
        |i| AUTO_DETECT_PRESETS[i].2.to_string(),
    );
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.label("動作:");
        let combo = egui::ComboBox::from_id_salt("auto_detect_preset")
            .selected_text(selected_text)
            .width(420.0)
            .show_ui(ui, |ui| {
                for (i, (_, _, label, hover)) in AUTO_DETECT_PRESETS.iter().enumerate() {
                    if ui
                        .selectable_label(current == Some(i), *label)
                        .on_hover_text(*hover)
                        .clicked()
                    {
                        chosen = Some(i);
                    }
                }
            });
        if let Some(i) = current {
            combo.response.on_hover_text(AUTO_DETECT_PRESETS[i].3);
        }
    });
    if let Some(i) = chosen {
        apply_auto_detect_preset(cfg, i);
    }
    if matches!(
        cfg.mode,
        awase::config::AutoDetectMode::ImeOn | awase::config::AutoDetectMode::ImeOnEisu
    ) {
        ui.colored_label(
            egui::Color32::from_rgb(200, 120, 0),
            "実機での確認が済んでいない機能です。不具合があれば「記録のみ」に戻してください。",
        );
    }
    ui.add_space(4.0);

    let enabled = cfg.mode != awase::config::AutoDetectMode::Off;
    ui.add_enabled_ui(enabled, |ui| {
        egui::CollapsingHeader::new("詳細（数値・対象のアプリ）")
            .id_salt("auto_detect_details")
            .default_open(false)
            .show(ui, |ui| auto_detect_details(ui, cfg));
    });
}

/// 0.1 刻みに丸める（`DragValue` の操作で `4.1000000000000005` のような値が保存されないように）。
fn round_tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// 「詳細」の中身: 数値の設定と、対象にする/外すアプリ。
fn auto_detect_details(ui: &mut egui::Ui, cfg: &mut awase::config::AutoDetectConfig) {
    ui.horizontal(|ui| {
        let hover = "ウィンドウを切り替えたときのほか、この時間以上キー入力がなかったあとの最初の打鍵でも判定を始めます。";
        ui.label("無操作とみなす時間:").on_hover_text(hover);
        ui.add(
            egui::DragValue::new(&mut cfg.idle_ms)
                .range(500..=60_000)
                .speed(100.0)
                .suffix(" ms"),
        )
        .on_hover_text(hover);
    });
    ui.horizontal(|ui| {
        let hover = "判定のために打鍵を保持する最大の時間です。これを過ぎると、判定が出ていなくても\n\
                     保持した打鍵をそのまま流します。";
        ui.label("保持する最大の時間:").on_hover_text(hover);
        ui.add(
            egui::DragValue::new(&mut cfg.max_ms)
                .range(500..=10_000)
                .speed(50.0)
                .suffix(" ms"),
        )
        .on_hover_text(hover);
    });
    ui.horizontal(|ui| {
        let hover =
            "判定に使う打鍵の最大数です。これを超えても決まらなければ、判定せずそのまま流します。";
        ui.label("判定に使う最大の打鍵数:").on_hover_text(hover);
        ui.add(egui::DragValue::new(&mut cfg.max_keys).range(3..=15))
            .on_hover_text(hover);
    });
    ui.horizontal(|ui| {
        let hover = "日本語と確定する確信度（対数尤度比）です。大きいほど慎重になり、日本語の取り逃しが増えます。\n\
                     親指と文字キーが重なって押された場合は、この値に関係なく日本語と判定します。";
        ui.label("日本語と確定する確信度:").on_hover_text(hover);
        ui.add(
            egui::DragValue::new(&mut cfg.ja_threshold)
                .range(0.0..=20.0)
                .speed(0.1)
                .fixed_decimals(1),
        )
        .on_hover_text(hover);
        cfg.ja_threshold = round_tenth(cfg.ja_threshold);
    });
    ui.horizontal(|ui| {
        let hover = "日本語でないと判断して、保持した打鍵を早く流す確信度です。小さいほど早く流れますが、\n\
                     親指がまだ出ていない日本語の取り逃しが増えます。";
        ui.label("日本語でないと判断する確信度:")
            .on_hover_text(hover);
        ui.add(
            egui::DragValue::new(&mut cfg.en_threshold)
                .range(0.0..=20.0)
                .speed(0.1)
                .fixed_decimals(1),
        )
        .on_hover_text(hover);
        cfg.en_threshold = round_tenth(cfg.en_threshold);
    });
    ui.add_enabled_ui(
        cfg.mode == awase::config::AutoDetectMode::ImeOnEisu,
        |ui| {
            ui.horizontal(|ui| {
                let hover = "「英数なら半角英数にする」動作で、半角英数に入るために必要な「日本語でない」確信度です。\n\
                             大きいほど、日本語を英数と誤判定して半角英数に入る率が下がります\n\
                             （日本語の文の評価では、9.5 で約 3.5%、11.5 で約 1.6%、13 で約 0.7%、16 で約 0.2%）が、\n\
                             判定が遅くなり、打鍵の保持が長くなります（平均 3〜4.5 打鍵）。\n\
                             判定の仕組みを変えたため（ADR-280）、以前の版の値とは尺度が違います。";
                ui.label("半角英数にする確信度:").on_hover_text(hover);
                ui.add(
                    egui::DragValue::new(&mut cfg.eisu_threshold)
                        .range(0.0..=30.0)
                        .speed(0.1)
                        .fixed_decimals(1),
                )
                .on_hover_text(hover);
                cfg.eisu_threshold = round_tenth(cfg.eisu_threshold);
            });
        },
    );
    let apps_hover = "プロセス名（例: taro36.exe）をカンマか空白で区切って入力します。大文字小文字と .exe の有無は区別しません。\n\
                      打鍵を保持する動作（「記録のみ」以外）のときだけ効きます。";
    apps_text_edit(
        ui,
        "auto_detect_include_apps",
        "対象にするアプリ（空欄=すべて）:",
        apps_hover,
        &mut cfg.include_apps,
    );
    apps_text_edit(
        ui,
        "auto_detect_exclude_apps",
        "対象外にするアプリ:",
        apps_hover,
        &mut cfg.exclude_apps,
    );
}

/// プロセス名の一覧の入力欄。編集中の文字列は egui の一時領域に持ち、区切り（カンマ・空白）を打てるようにする
/// （毎フレーム一覧から作り直すと、区切りを打った直後に消えて 2 つ目を入力できない）。フォーカスが外れたら
/// 一時領域を捨て、次のフレームで一覧から正規化した文字列を出し直す。
fn apps_text_edit(
    ui: &mut egui::Ui,
    id_source: &str,
    label: &str,
    hover: &str,
    apps: &mut Vec<String>,
) {
    let id = ui.make_persistent_id(id_source);
    ui.horizontal(|ui| {
        ui.label(label).on_hover_text(hover);
        let mut text = ui
            .data_mut(|d| d.get_temp::<String>(id))
            .unwrap_or_else(|| apps_to_text(apps));
        let response = ui.text_edit_singleline(&mut text).on_hover_text(hover);
        if response.changed() {
            *apps = text_to_apps(&text);
        }
        if response.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, text));
        }
    });
}

// ── eframe::App ──

impl eframe::App for SettingsApp {
    // ADR-126で確認モーダルの排他制御を追加した分だけ意図的に閾値を超えている
    // （フレーム冒頭の処理順序が本ADRの核心のため、無理に関数分割しない）。
    #[expect(clippy::too_many_lines)]
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // ADR-126 D6: ウィンドウを閉じる操作には config/layout どちらの
        // 未保存確認も入れない。キャンセルボタンの復元操作だけを確認対象にする。
        // 例外: 「キーの入れ替え」（ADR-230）の未適用の変更だけは、閉じるときに破棄確認を出す
        // （`show_scancode_close_confirm_modal`、ADR-127 追記）。「破棄して閉じる」を選ぶと config 側の
        // 未保存の編集も確認なしで失われる（D6 どおり）。
        self.update_ime_state(ctx);
        self.poll_pending_save(ctx);
        self.poll_keymap_learn(ctx);
        // 別ウィンドウでIMEのキーマップ設定を変えて戻ってきたとき、学習表の状態表示
        // （版・指紋に依存する）が古いままにならないよう取り直させる。
        let window_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if self.keymap_env_probe.observe_window_focus(window_focused) {
            self.keymap_table_state = None;
        }
        self.commit_pending_layout_edit(ctx);
        // code-review指摘: キー捕捉モードだけでなく、確認モーダル表示中
        // （Dangerous確認・キャンセル3択・配列破棄確認）にもグローバル
        // Ctrl+Sを発火させない。モーダルの背後で予期せず`apply()`が
        // 走ってしまうことを防ぐ。
        if self.capturing.is_none()
            && !self.show_dangerous_save_confirm
            && !self.show_cancel_layout_confirm
            && self.pending_layout_discard.is_none()
            && ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::S))
        {
            self.apply();
        }
        self.handle_layout_shortcuts(ctx);

        // 複数ディスプレイ対応: DPI スケールの異なるモニタへ移動すると、
        // WM_DPICHANGED 後のウィンドウサイズが移動先モニタに収まらず
        // 下部が画面外に出て操作不能になることがある。現在のモニタサイズを
        // 超えていたら収まるサイズへ自動クランプする（収まった後は発火しない）。
        let clamp = ctx.input(|i| {
            let vp = i.viewport();
            match (vp.monitor_size, vp.inner_rect) {
                (Some(monitor), Some(inner)) if monitor.x > 0.0 && monitor.y > 0.0 => {
                    let max = monitor * 0.95; // タイトルバー・タスクバー分の余白
                    let size = inner.size();
                    (size.x > max.x || size.y > max.y).then(|| size.min(max))
                }
                _ => None,
            }
        });
        if let Some(new_size) = clamp {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(new_size));
        }

        // Keymap capture: drain key events while capturing
        if self.capturing.is_some() {
            self.process_keymap_capture(ctx);
            ctx.request_repaint();
        }

        self.config_path_panel(ctx);
        self.show_dangerous_save_confirm_modal(ctx);
        self.show_scancode_apply_confirm_modal(ctx);
        self.show_scancode_restart_confirm_modal(ctx);
        self.show_scancode_close_confirm_modal(ctx);
        self.show_cancel_layout_confirm_modal(ctx);
        self.show_layout_discard_confirm_modal(ctx);

        // Side panel for tab selection
        egui::SidePanel::left("tab_panel")
            .resizable(false)
            .default_width(100.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                // アプリ別上書き（force_text/force_bypass、
                // `post_bypass`）の画面は ADR-217 で撤去した（config.toml の直接編集に
                // 委ねる）。disable_apps だけはプロセス名のみで完結する単純な設定のため、
                // 2026-08-26（BUG-90）に「アプリ無効化」タブとして切り出して表示している。
                //
                // 「配列編集」(Layout) は 2026-07-06 に「配列プレビューの実装が
                // まだ固まっていない」として一旦非表示にしていたが、layouts_dir の
                // パス解決バグ修正を経て再表示した。その後、独立バイナリだった
                // awase-yab-editor を統合し、プレビューではなく実際に編集できる
                // タブにした（バイナリを分ける価値は無いという判断）。
                // タブ順序は使用頻度順（2026-08-26 見直し）: 全般設定・キー設定・
                // 配列編集・上級者向け設定を先に置き、日常的に触らない「アプリ無効化」
                // 「ショートカット」を末尾にまとめる。
                for (tab, label) in [
                    (Tab::Basic, "全般設定"),
                    (Tab::Keys, "キー設定"),
                    (Tab::Layout, "配列編集"),
                    (Tab::Advanced, "上級者向け設定"),
                    (Tab::DisableApps, "アプリ無効化"),
                    (Tab::Keymap, "ショートカット"),
                    (Tab::KeySwap, "キーの入れ替え"),
                    (Tab::Calibration, "IMEキー学習"),
                ] {
                    if ui.selectable_label(self.active_tab == tab, label).clicked() {
                        if tab == Tab::KeySwap && self.active_tab != Tab::KeySwap {
                            // 開くたびに現在のレジストリの値を読み直す（未適用の編集があるときは捨てない）。
                            self.refresh_scancode_view_on_open();
                        }
                        self.clear_ime_on_tab_change(tab);
                        self.active_tab = tab;
                    }
                }
            });

        // 適用/キャンセルは常時表示の下部パネルに置く。
        // スクロール領域の下に直置きすると、ウィンドウが縦に伸び切った状態や
        // 画面外にはみ出した状態でボタンに到達できなくなるため
        // （複数ディスプレイの DPI 遷移で実発生）。
        egui::TopBottomPanel::bottom("action_panel").show(ctx, |ui| {
            ui.add_space(6.0);
            if self.layout_modified {
                ui.label(
                    egui::RichText::new("配列編集に未保存の変更があります")
                        .color(egui::Color32::from_rgb(200, 80, 0)),
                );
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                let save_in_progress = self.pending_save.is_some();
                // /code-review指摘: グローバルCtrl+S（`update()`冒頭）には
                // 確認モーダル表示中の抑止を入れたが、この「適用」ボタン自体は
                // `save_in_progress`しか見ていなかった。3択キャンセル確認や
                // 配列破棄確認が開いている間にクリックすると、その確認が
                // 尋ねている変更をそのまま`apply_confirmed()`で保存してしまう
                // （確認モーダルを実質無視できてしまう）。同じ条件で無効化する。
                let confirm_modal_open = self.show_dangerous_save_confirm
                    || self.show_cancel_layout_confirm
                    || self.pending_layout_discard.is_some();
                if ui
                    .add_enabled(
                        !save_in_progress && !confirm_modal_open,
                        egui::Button::new("適用"),
                    )
                    .on_hover_text("押すと: 変更を保存して awase に再読み込みを通知します（配列編集の変更も保存されます）。")
                    .clicked()
                {
                    self.apply();
                }
                if ui
                    .add_enabled(!save_in_progress, egui::Button::new("キャンセル"))
                    .clicked()
                {
                    self.cancel();
                }
            });
            // ステータス（バリデーション警告等）はボタン行とは別の行に出す。
            // ボタンと同じ ui.horizontal() 内に置くと、長い警告文が折り返さず
            // 右側に切れて見えなくなるため（複数警告を "; " 連結すると
            // 数百文字になり得る）。折り返しを明示指定し、ウィンドウ幅いっぱいまで
            // 使って複数行に自然に折り返させる。
            if !self.status.is_empty() {
                ui.add_space(4.0);
                ui.add(egui::Label::new(&self.status).wrap());
            }
            ui.add_space(6.0);
        });

        // Main content（残り領域全体を縦横スクロール可能に）。
        // 横スクロールも有効にすることで、ウィンドウ幅が狭くても keymap 行や
        // プレビューのキーボード図の右端に到達できる（どんなサイズでも全項目操作可能）。
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::both()
                .auto_shrink([false; 2])
                .show(ui, |ui| match self.active_tab {
                    Tab::Basic => self.tab_basic(ui),
                    Tab::Keys => self.tab_keys(ui),
                    Tab::KeySwap => self.tab_key_swap(ui),
                    Tab::Keymap => self.tab_keymap(ui),
                    Tab::DisableApps => self.tab_disable_apps(ui),
                    Tab::Calibration => self.tab_calibration(ui),
                    Tab::Layout => self.tab_layout(ui),
                    Tab::Advanced => self.tab_advanced(ui),
                });
        });
    }

    /// ウィンドウを閉じるとき、学習ウィザード(ADR-195段階6)の子プロセスが実行中なら
    /// 強制終了する。実キー注入を行う子プロセスがウィンドウを閉じた後もタスク
    /// マネージャ頼みで動き続けることを防ぐ。
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.keymap_learn_child.is_some() {
            self.cancel_keymap_learning();
        }
    }
}

// ── Reusable UI helpers ──

/// `disable_apps`（プロセス名のみでアプリ全体を無効化するリスト）編集 UI。
///
/// プロセス名のみの入力欄（クラス名は不要）。
fn process_list_ui(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    tooltip: &str,
    entries: &mut Vec<String>,
    buf: &mut String,
    status: &mut String,
) {
    ui.label(label).on_hover_text(tooltip);
    let mut rm = None;
    for (i, e) in entries.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("    {e}"));
            if ui
                .small_button("x")
                .on_hover_text("押すと: この行を削除します。")
                .clicked()
            {
                rm = Some(i);
            }
        })
        .response
        .on_hover_text(tooltip);
    }
    if let Some(i) = rm {
        entries.remove(i);
    }
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(buf)
                .desired_width(200.0)
                .hint_text("プロセス名 (例: mstsc.exe)")
                .id(egui::Id::new(format!("{id}_proc"))),
        )
        .on_hover_text(
            "対象プロセスの実行ファイル名です。大文字小文字は区別せず、.exe の有無どちらでも一致します。",
        );
        if ui
            .button("+追加")
            .on_hover_text("押すと: 入力したプロセス名を一覧に追加します。")
            .clicked()
        {
            if buf.is_empty() {
                *status = "プロセス名を入力してください。".to_string();
            } else {
                entries.push(std::mem::take(buf));
            }
        }
    });
    ui.add_space(8.0);
}

/// `engine_off_solo_repeat`（単独5連打でエンジン OFF にするキー）の選択 UI。
///
/// `SOLO_REPEAT_EXTRA_OPTIONS`（Insert 等、親指キーではない候補）を
/// `THUMB_KEY_OPTIONS`（親指キーとして設定した VK と同じものを使う場合）の
/// 前に並べる——既定値は Insert のため一覧の先頭に来た方が見つけやすい。
fn solo_repeat_combo(ui: &mut egui::Ui, current: &mut Option<String>, tooltip: &str) {
    let all_options = SOLO_REPEAT_EXTRA_OPTIONS
        .iter()
        .chain(THUMB_KEY_OPTIONS.iter());
    let display = current.as_deref().map_or_else(
        || "（無効）".to_string(),
        |v| {
            SOLO_REPEAT_EXTRA_OPTIONS
                .iter()
                .chain(THUMB_KEY_OPTIONS.iter())
                .find(|(_, internal)| *internal == v)
                .map_or_else(|| v.to_string(), |(d, _)| (*d).to_string())
        },
    );
    egui::ComboBox::from_id_salt("engine_off_solo_repeat")
        .selected_text(display)
        .width(110.0)
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "（無効）").clicked() {
                *current = None;
            }
            for (label, internal) in all_options {
                if ui
                    .selectable_label(current.as_deref() == Some(*internal), *label)
                    .clicked()
                {
                    *current = Some((*internal).to_string());
                }
            }
        })
        .response
        .on_hover_text(tooltip);
}

/// 無変換/変換キー単独タップの抑制方針。実体は `*_solo_tap_always_suppress`/
/// `*_solo_tap_ignore_composing_guard` の2boolだが、GUI上は「無効にする」/
/// 「IME に任せる」の2択コンボボックスとして見せる。当初は変換候補ウィンドウ
/// 表示中かどうかで挙動を変える中間状態も設けていたが、その判定（composing、
/// UIA/MSAAのフォーカス監視に依存）自体がこのリポジトリでは何度も裏切ってきた
/// 実績があり（例: BUG-11 の UIA キャッシュ汚染）、信頼できない判定を条件にした
/// 中間状態を持たせても挙動が読めないだけと判断し2026-08-15に2択へ簡略化した
/// （ユーザー判断）。config.tomlのスキーマ・エンジン側（`nicola_fsm.rs`等）は
/// 従来通り2bool独立のまま変更しない——「常に送出する」選択時は
/// `ignore_composing_guard`を`true`に固定することで、常にcomposing判定を
/// 無視した一貫した挙動にする。
///
/// 文言は2026-10-04に「IME 側のキー設定で割り当てた機能を使うかどうか」が伝わる形へ改めた
/// （旧ラベルは「常に無視する」/「常に送出する」で、何のために選ぶのかが読み取れず、
/// `keys.ime_on` に無変換を入れたうえでパススルーにする誤用を招いていた）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SoloTapSuppressMode {
    AlwaysSuppress,
    PassThrough,
}

impl SoloTapSuppressMode {
    const ALL: [Self; 2] = [Self::AlwaysSuppress, Self::PassThrough];

    fn from_bools(always_suppress: bool) -> Self {
        if always_suppress {
            Self::AlwaysSuppress
        } else {
            Self::PassThrough
        }
    }

    fn apply(self, always_suppress: &mut bool, ignore_composing_guard: &mut bool) {
        match self {
            Self::AlwaysSuppress => *always_suppress = true,
            Self::PassThrough => {
                *always_suppress = false;
                *ignore_composing_guard = true;
            }
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::AlwaysSuppress => "無効にする（既定）",
            Self::PassThrough => "IME に任せる（パススルー）",
        }
    }

    fn hover_text(self, key_label: &str, default_hijack_risk: &str) -> String {
        match self {
            Self::AlwaysSuppress => format!(
                "NICOLA 入力中（IME ON）は、{key_label}キーを単独で押しても何も起きません。\n\
                 awase が単独タップを飲み込み、IME にも送りません。\n\
                 {default_hijack_risk}\n\
                 親指キーとして他のキーと同時に押したときの動作は、この設定の影響を受けません。\n\
                 IME のキー設定で{key_label}キーに割り当てた機能を使いたい場合は\n\
                 「IME に任せる」にしてください。"
            ),
            Self::PassThrough => format!(
                "NICOLA 入力中も、{key_label}キーの単独タップを IME へ送ります。\n\
                 IME のキー設定で{key_label}キーに割り当てた機能\n\
                 （IME のオン/オフ、再変換など）を使えます。\n\
                 変換候補ウィンドウの表示有無では挙動を変えません。\n\
                 {default_hijack_risk}"
            ),
        }
    }
}

/// 「左Shift単独タップで半角英数トグルを有効にする」チェックボックス。
/// `Off`/`All`の二択として操作する（`MsImeOnly`はGUIからは選べない中間値、
/// チェックボックスに触れなければ既存の`MsImeOnly`設定は変更されない）。
/// 「二値enumをチェックボックス1個で切り替える」という、この画面に複数ある
/// 定型パターンの共通実装。`on_value`/`off_value` のどちらでもない中間値
/// （例: `HalfWidthAlnumTogglePolicy::MsImeOnly`）を持つ enum でも、チェック
/// 済み判定は `*policy == on_value` のみで行うため、中間値は「未チェック」
/// 側に表示されるだけで壊れない（ユーザーがチェックボックスを操作しない限り
/// 値は変わらない）。
fn enum_toggle_checkbox<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    policy: &mut T,
    on_value: T,
    off_value: T,
    label: &str,
    hover_text: &str,
) {
    let mut enabled = *policy == on_value;
    if ui
        .checkbox(&mut enabled, label)
        .on_hover_text(hover_text)
        .changed()
    {
        *policy = if enabled { on_value } else { off_value };
    }
}

fn half_width_alnum_toggle_combo(
    ui: &mut egui::Ui,
    policy: &mut awase::config::HalfWidthAlnumTogglePolicy,
) {
    use awase::config::HalfWidthAlnumTogglePolicy;
    choice_combo(
        ui,
        "half_width_alnum_toggle",
        "左Shift単独タップで半角英数（既定: 両方の IME で使う）:",
        "左Shiftキーを他のキーを介さずに単独でタップすると、IME を ON にしたまま半角英数入力に\n\
         切り替わる機能です（もう一度タップ、または右Shiftタップで解除）。\n\
         両方の IME で使う（既定）: Microsoft IME と Google 日本語入力（Mozc を含む）の両方で使います。\n\
         Microsoft IME だけ: Microsoft IME のときだけ使います（v2.1.0 までの既定）。\n\
         Google 日本語入力では左Shiftの単独タップは何もしません。\n\
         使わない: この機能全体を止めます。左Shiftの単独タップは何もしません。",
        policy,
        &[
            (HalfWidthAlnumTogglePolicy::All, "両方の IME で使う"),
            (HalfWidthAlnumTogglePolicy::MsImeOnly, "Microsoft IME だけ"),
            (HalfWidthAlnumTogglePolicy::Off, "使わない"),
        ],
    );
}

/// 少数の選択肢から 1 つを選ぶプルダウン（3〜4 択の設定用）。`label` には既定値を書き、`hover` には選択肢ごとの動作を書く。
/// `choices` に無い値（config.toml に手で書いた値など）は、選び直すまでそのまま残す。
fn choice_combo<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    hover: &str,
    value: &mut T,
    choices: &[(T, &str)],
) {
    ui.horizontal(|ui| {
        ui.label(label).on_hover_text(hover);
        let selected = choices
            .iter()
            .find(|(v, _)| v == value)
            .map_or("（その他）", |(_, name)| *name);
        egui::ComboBox::from_id_salt(id)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (v, name) in choices {
                    ui.selectable_value(value, *v, *name).on_hover_text(hover);
                }
            })
            .response
            .on_hover_text(hover);
    });
}

/// 打鍵列機能（`.yab` の `CtrlChord`/`InlineSequence`/`MacroRef`、ADR-115）の
/// 有効化チェックボックス。既定 On（2026-09-13〜、ADR-115 決定8追補）。
/// `CV`+16進数2桁・セル内 `+` 区切り・`@`+マクロ名はいずれも偶然一致するには
/// 十分特殊な文字列であり、`layout/nicola_kakutei.yab`（句読点で確定）を含め
/// 素の目的で使われるのが通常のため常時有効にした。OFFはあくまで、この解釈
/// 自体を望まないユーザー向けの明示的オプトアウト。
fn keystroke_sequence_checkbox(
    ui: &mut egui::Ui,
    policy: &mut awase::config::KeystrokeSequencePolicy,
) {
    enum_toggle_checkbox(
        ui,
        policy,
        awase::config::KeystrokeSequencePolicy::On,
        awase::config::KeystrokeSequencePolicy::Off,
        "打鍵列機能を有効にする",
        "ON(既定)の場合: .yab の1セルに複数のキー操作を割り当てる打鍵列構文\n\
         （Ctrl+キー送信・セル内 `+` 区切りの複数アクション・`@`マクロ参照）\n\
         が有効です。例: 「レイアウト」で `nicola_kakutei.yab` を選ぶと、\n\
         句読点「。」「、」を入力した直後に Ctrl+M（IME の全確定ショート\n\
         カット）を送ります（やまぶき／DvorakJ の「句読点で確定」相当）。\n\
         確定に使う Ctrl+M は使用する IME（Google 日本語入力/MS-IME）側で\n\
         「全確定」に割り当てられている必要があります。他のアプリで\n\
         Ctrl+M が別機能に割り当てられている場合は競合します。\n\
         OFFにすると: この構文（`CV`+16進数2桁・セル内 `+`・`@`マクロ）を\n\
         解釈せず、セルの生テキストをそのままリテラル文字列として扱う\n\
         （打鍵列機能導入前の挙動）に戻します。この構文の解釈自体を\n\
         望まない場合のみ OFF にしてください。",
    );
}

/// 無変換/変換キー単独タップの抑制方針コンボボックス。`key_label`は
/// 表示用（例:「無変換」「変換」）、`default_hijack_risk`はそのキーの
/// 単独タップを素通しした際にMS-IME既定割当てへ横取りされるリスクの説明
/// （既存の各チェックボックスの`on_hover_text`から引き継いだ、キーごとに
/// 異なる根拠）。
fn solo_tap_suppress_combo(
    ui: &mut egui::Ui,
    key_label: &str,
    role_overrides: bool,
    default_hijack_risk: &str,
    always_suppress: &mut bool,
    ignore_composing_guard: &mut bool,
) {
    let mut mode = SoloTapSuppressMode::from_bools(*always_suppress);
    ui.horizontal(|ui| {
        ui.label(format!("{key_label}キー単独タップ:"));
        egui::ComboBox::from_id_salt(format!("{key_label}_solo_tap_suppress"))
            .selected_text(mode.label())
            .width(300.0)
            .show_ui(ui, |ui| {
                for option in SoloTapSuppressMode::ALL {
                    if ui
                        .selectable_label(mode == option, option.label())
                        .on_hover_text(option.hover_text(key_label, default_hijack_risk))
                        .clicked()
                    {
                        mode = option;
                    }
                }
            })
            .response
            .on_hover_text(mode.hover_text(key_label, default_hijack_risk));
    });
    if role_overrides && mode == SoloTapSuppressMode::PassThrough {
        ui.colored_label(
            egui::Color32::from_rgb(200, 120, 0),
            format!(
                "{key_label}は keys.ime_on/ime_off/ime_toggle にも設定されています。この場合、単独タップは\n\
                 「IME の状態をそろえる」動作になり、上の設定（IME に任せる）は効きません。\n\
                 IME 側で割り当てた機能を使うには、{key_label}を keys.ime_* から外してください。"
            ),
        );
    }
    mode.apply(always_suppress, ignore_composing_guard);
}

/// 「IME に任せる」を選んだ人向けに、IME 側のキー設定の場所を案内する。
///
/// IME ごとに設定の呼び方と場所が違う（Microsoft IME は「キーとタッチのカスタマイズ」、
/// Google 日本語入力は「プロパティ」の「キー設定」）。設定画面を開く操作は OS・IME のバージョンに
/// 依存しやすいので、Microsoft IME は設定ページ（`ms-settings:regionlanguage-jpnime`）を、
/// Google 日本語入力は `GoogleIMEJaTool.exe --mode=config_dialog`（プロパティ）を開くだけに
/// とどめ、画面内の遷移は自動化しない。開けない場合の逃げ道として、タスクトレイの IME アイコンから
/// 開く手順を常に案内文として出す（ボタンが見つからない・起動に失敗しても手順が残る）。
fn ime_key_settings_hint(ui: &mut egui::Ui) {
    ui.indent("ime_key_settings_hint", |ui| {
        ui.label(
            "「IME に任せる」では、IME のキー設定で無変換/変換に割り当てた機能\n\
             （IME のオン/オフ、再変換など）が使えます。割り当ては IME 側で行います。\n\
             ・Microsoft IME: 「キーとタッチのカスタマイズ」\n\
             ・Google 日本語入力: プロパティの「キー設定」（「コマンド」に機能を割り当てます）",
        );
        #[cfg(windows)]
        {
            ui.horizontal(|ui| {
                if ui.button("Microsoft IME の設定を開く").clicked() {
                    open_msime_settings();
                }
                if let Some(tool) = find_gji_tool()
                    && ui.button("Google 日本語入力のプロパティを開く").clicked()
                {
                    open_gji_properties(&tool);
                }
            });
        }
        ui.label(
            "ボタンで開けない場合: タスクトレイの IME アイコン（「あ」/「A」）を右クリックして\n\
             「プロパティ」（Google 日本語入力）を選ぶか、設定アプリの「時刻と言語」→「言語と地域」→\n\
             「日本語」→「言語のオプション」（Microsoft IME）から開いてください。",
        );
    });
}

/// Microsoft IME の設定ページを開く。`explorer.exe` に `ms-settings:` を渡す（コンソール窓が出ず、
/// `unsafe` も要らない）。失敗しても何も起きないだけなので結果は見ない（案内文が逃げ道になる）。
#[cfg(windows)]
fn open_msime_settings() {
    let _ = std::process::Command::new("explorer.exe")
        .arg("ms-settings:regionlanguage-jpnime")
        .spawn();
}

/// Google 日本語入力の設定ツール（`GoogleIMEJaTool.exe`）の場所。標準のインストール先
/// （32bit 版の Program Files。実機 3.34.6260.0 で確認）と、念のため 64bit 側を探す。見つからなければ
/// `None`（ボタンを出さず、案内文だけにする）。
#[cfg(windows)]
fn find_gji_tool() -> Option<std::path::PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|base| {
            std::path::PathBuf::from(base)
                .join("Google")
                .join("Google Japanese Input")
                .join("GoogleIMEJaTool.exe")
        })
        .find(|path| path.is_file())
}

/// Google 日本語入力のプロパティ画面を開く（`--mode=config_dialog`、実機で「Google 日本語入力 プロパティ」
/// ウィンドウが開くことを確認済み）。キー設定タブを直接開く引数は見つかっていないので、タブの選択は利用者が行う。
/// 失敗しても何も起きないだけなので結果は見ない（案内文が逃げ道になる）。
#[cfg(windows)]
fn open_gji_properties(tool: &std::path::Path) {
    let _ = std::process::Command::new(tool)
        .arg("--mode=config_dialog")
        .spawn();
}

/// `combo_key_list_ui` の「新規追加」行が保持する一時入力状態。
#[derive(Default)]
struct NewComboBuf {
    ctrl: bool,
    shift: bool,
    alt: bool,
    main: String,
}

/// エンジン制御・IME制御キー用のキーリスト UI。
///
/// 自由記述テキストの代わりに、Ctrl/Shift/Alt の修飾チェックボックスと
/// `THUMB_KEY_OPTIONS`（変換/無変換/かな/F13-F20 等の安全な候補のみ）から選ぶ
/// メインキーのドロップダウンで組み立てる。既存エントリもその場で編集できる。
/// `parse_combo_str`/`format_combo`（keymap タブと共通）で文字列化するため、
/// バックエンドのパース（`vk::parse_key_combo`）・config 形式は変更不要。
fn combo_key_list_ui(
    ui: &mut egui::Ui,
    label: &str,
    id: &str,
    keys: &mut Vec<String>,
    new_entry: &mut NewComboBuf,
    tooltip: &str,
    status: &mut String,
) {
    ui.label(format!("  {label}:")).on_hover_text(tooltip);
    let mut rm = None;
    for (i, key) in keys.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let (mut ctrl, mut shift, mut alt, mut main) = parse_combo_str(key);
            let mut changed = false;
            changed |= ui.checkbox(&mut ctrl, "Ctrl").changed();
            changed |= ui.checkbox(&mut shift, "Shift").changed();
            changed |= ui.checkbox(&mut alt, "Alt").changed();
            if engine_key_combo(ui, &format!("{id}_{i}"), &mut main, tooltip) {
                changed = true;
            }
            if changed {
                *key = format_combo(ctrl, shift, alt, &main);
            }
            if ui
                .small_button("x")
                .on_hover_text("押すと: この組み合わせを削除します。")
                .clicked()
            {
                rm = Some(i);
            }
        })
        .response
        .on_hover_text(tooltip);
    }
    if let Some(i) = rm {
        keys.remove(i);
    }
    ui.horizontal(|ui| {
        ui.checkbox(&mut new_entry.ctrl, "Ctrl");
        ui.checkbox(&mut new_entry.shift, "Shift");
        ui.checkbox(&mut new_entry.alt, "Alt");
        engine_key_combo(ui, &format!("{id}_new"), &mut new_entry.main, tooltip);
        if ui
            .button("+追加")
            .on_hover_text("押すと: 上で組み立てたキーの組み合わせを一覧に追加します。")
            .clicked()
        {
            if new_entry.main.is_empty() {
                *status = "キーが未選択のため追加できません。".to_string();
            } else {
                keys.push(format_combo(
                    new_entry.ctrl,
                    new_entry.shift,
                    new_entry.alt,
                    &new_entry.main,
                ));
                *new_entry = NewComboBuf::default();
            }
        }
    });
}

/// エンジン制御・IME制御用の main key ドロップダウン（`THUMB_KEY_OPTIONS` +
/// `IME_MODE_KEY_OPTIONS`。Alt impersonation 候補は含めない。必須選択・空欄なし）。
/// 変更時は true を返す。
fn engine_key_combo(ui: &mut egui::Ui, id: &str, current: &mut String, tooltip: &str) -> bool {
    let options = THUMB_KEY_OPTIONS.iter().chain(IME_MODE_KEY_OPTIONS);
    let display = options
        .clone()
        .find(|(_, internal)| *internal == current.as_str())
        .map_or(current.as_str(), |(d, _)| *d)
        .to_string();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "（未選択）"
        } else {
            &display
        })
        .width(110.0)
        .show_ui(ui, |ui| {
            for (label, internal) in options {
                if ui.selectable_label(current == internal, *label).clicked() {
                    *current = (*internal).to_string();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(tooltip);
    changed
}

/// 親指キー選択用候補一覧（表示名, config 内部表記）。
///
/// F13-F20: 物理キーとしては存在しない拡張ファンクションキー。プログラマブル
/// キーボード（QMK/ZMK 等）で親指位置のキーに割り当てて使う想定。US 配列で
/// 無変換/変換キーが無い場合の代替はこちらの範囲を推奨する。
///
/// F21-F24 は意図的に含めていない。awase 内部（ADR-091 の GJI 専用Fnキー
/// 自動検出等）で使う予約範囲のため、ユーザー側の親指キー/ホットキー選択に
/// 割り当てさせない（2026-08-15 ユーザー判断）。
/// 意図的に含めていないもの: VK_LCONTROL/VK_RCONTROL（Ctrl）・VK_LWIN/VK_RWIN（Win）。
/// これらは `ModifierState::is_os_modifier_held` の対象で、`bypass_reason` が
/// そのキーの KeyDown を即座に `OsModifierHeld` として素通しするため、親指キーに
/// 割り当てても `PendingThumb` に一切入らず同時打鍵検出そのものが機能しない
/// （`engine/tests.rs` の
/// `test_ctrl_alt_win_thumb_key_never_enters_pending_due_to_os_modifier_bypass` で
/// 確認済み。手動 remap の思いつきではなく実測済みの制約）。手動で config.toml に
/// 書けばパースは通るが動作しないため、GUI の候補としては提示しない。
/// Alt (VK_LMENU/VK_RMENU) は本来同じ制約を受けるが、`ALT_IMPERSONATION_OPTIONS`
/// （左親指/右親指の候補にのみ追加で表示、`thumb_key_combo` 参照）経由でなら
/// エンジン ON 時限定のなりすまし機構（`hook.rs::resolve_thumb_key`）が
/// この制約を回避するため使用可能。単独5連打エンジンOFF（`solo_repeat_combo`）
/// 等、`THUMB_KEY_OPTIONS` を共有する他の用途には Alt を出さないよう分離してある。
const THUMB_KEY_OPTIONS: &[(&str, &str)] = &[
    ("Space", "VK_SPACE"),
    ("Enter", "VK_RETURN"),
    ("変換", "VK_CONVERT"),
    ("無変換", "VK_NONCONVERT"),
    ("かな", "VK_KANA"),
    ("カタカナ", "VK_DBE_KATAKANA"),
    ("ひらがな", "VK_DBE_HIRAGANA"),
    ("F13", "VK_F13"),
    ("F14", "VK_F14"),
    ("F15", "VK_F15"),
    ("F16", "VK_F16"),
    ("F17", "VK_F17"),
    ("F18", "VK_F18"),
    ("F19", "VK_F19"),
    ("F20", "VK_F20"),
];

/// `left_thumb_key`/`right_thumb_key` が無変換キーを指しているか。
///
/// `THUMB_KEY_OPTIONS` のドロップダウンで選択すると内部表記 `"VK_NONCONVERT"`
/// が書き込まれるが、`config.rs` のデフォルト値は漢字表記 `"無変換"` のまま
/// （表記が統一されていない）。無変換キー単独タップ設定の表示条件が漢字表記
/// だけを見ていたため、ドロップダウンで選び直すと表示が消える不具合があった
/// （GitHub issue #99、report `01M10SA5K7J4HZ3C5R1BF6K2QK`）。
///
/// 独自の別名リストを持たず、実際のキー入力解決に使われる
/// `VkCodeExt::from_name`（`vk.rs`、`"VK_MUHENKAN"`/`"Nonconvert"` 等の
/// 別名も含む）に解決させて比較する。文字列比較の一覧を二重管理すると、
/// vk.rs 側に別名が追加されたときに表示条件だけ追従し忘れて同じ不具合が
/// 再発するため（/code-review 指摘）。
fn is_muhenkan_thumb_key(key: &str) -> bool {
    VkCode::from_name(key) == Some(awase_windows::vk::VK_NONCONVERT)
}

/// `left_thumb_key`/`right_thumb_key` が変換キーを指しているか。
/// [`is_muhenkan_thumb_key`] の変換キー版。
fn is_henkan_thumb_key(key: &str) -> bool {
    VkCode::from_name(key) == Some(awase_windows::vk::VK_CONVERT)
}

/// 設定の親指キー名に当たる物理キーのスキャンコード（「キーの入れ替え」の注意書き用）。
///
/// 実際に親指キーを決める規則（`alt_impersonation::resolve_thumb_key`。大文字小文字・前後の空白を区別しない）をそのまま使う。
/// Alt なりすまし（`Left Alt`/`Right Alt`）のときは、物理 Alt のほかに、なりすまし先の VK（無変換/変換）の物理キーも
/// 親指として効きうる（未確認）ので、安全側で両方を返す。
fn thumb_key_scancodes(key: &str) -> Vec<u16> {
    use awase_windows::scancode_pairs::{
        SCANCODE_HENKAN, SCANCODE_KANA, SCANCODE_LEFT_ALT, SCANCODE_MUHENKAN, SCANCODE_RIGHT_ALT,
        SCANCODE_SPACE,
    };
    use awase_windows::state::alt_impersonation::resolve_thumb_key;
    use awase_windows::vk::{
        VK_CONVERT, VK_DBE_HIRAGANA, VK_DBE_KATAKANA, VK_KANA, VK_NONCONVERT, VK_SPACE,
    };
    let Some((vk, impersonate)) = resolve_thumb_key(key) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if impersonate {
        // なりすましの VK は、左 Alt が無変換・右 Alt が変換に固定されている。
        out.push(if vk == VK_NONCONVERT {
            SCANCODE_LEFT_ALT
        } else {
            SCANCODE_RIGHT_ALT
        });
    }
    if vk == VK_NONCONVERT {
        out.push(SCANCODE_MUHENKAN);
    } else if vk == VK_CONVERT {
        out.push(SCANCODE_HENKAN);
    } else if vk == VK_SPACE {
        out.push(SCANCODE_SPACE);
    } else if [VK_KANA, VK_DBE_HIRAGANA, VK_DBE_KATAKANA].contains(&vk) {
        // JIS ではかなキー（かな/ひらがな/カタカナ）は物理的に同じ位置。
        out.push(SCANCODE_KANA);
    }
    out
}

/// 「キーの入れ替え」セクションの読み取り結果と編集状態。
enum ScancodeMapView {
    /// 読めた。
    Loaded(Box<ScancodeMapLoaded>),
    /// 値の形式が壊れている（変更しない）。
    Corrupt,
    /// 読み取りに失敗した。
    ReadError(String),
}

struct ScancodeMapLoaded {
    /// 生の値を順に読んだ列（比較交換の期待値。並べ替えない）。
    entries: Vec<Entry>,
    /// `entries` の分類（他ツールのエントリの一覧表示用）。
    detected: Detected,
    editor: EditorState,
    /// クリックで選んでいる位置（クリック2回の入れ替えの1回目、ADR-248 決定5）。
    selected: Option<u16>,
    /// 図の操作を断った理由（次の操作まで残す）。
    diagram_message: Option<String>,
    /// Caps を Ctrl にするキーボードフィルタドライバ（Ctrl2cap 等）の注意。読み込み時に決める。
    filter_notice: Option<String>,
}

/// 適用前の確認ダイアログの内容。
struct ScancodeApplyConfirm {
    lines: Vec<String>,
    request: ApplyRequest,
}

/// セクションの描画結果（描画後に `&mut self` の処理を呼ぶため）。
enum ScancodeAction {
    None,
    Reload,
    Apply,
}

fn load_scancode_view(ime_role_thumbs: Vec<u16>) -> ScancodeMapView {
    match scancode_map_admin::read_raw_entries() {
        scancode_map_admin::ScancodeMapRead::Loaded(entries) => {
            let detected = detect_swap_pairs(&entries);
            let mut editor = EditorState::from_detected(&detected);
            let filters = scancode_map_admin::read_keyboard_filters();
            editor.set_caps_filter(caps_filter_present(&filters));
            editor.set_ime_role_thumbs(ime_role_thumbs);
            ScancodeMapView::Loaded(Box::new(ScancodeMapLoaded {
                entries,
                detected,
                editor,
                selected: None,
                diagram_message: None,
                filter_notice: caps_filter_notice(&filters),
            }))
        }
        scancode_map_admin::ScancodeMapRead::Corrupt => ScancodeMapView::Corrupt,
        scancode_map_admin::ScancodeMapRead::Error(e) => ScancodeMapView::ReadError(e),
    }
}

/// ペア編集の描画（ADR-230 段階4）。状態は `loaded.editor` が持ち、ここは描画と入力の反映だけ。
fn scancode_editor_ui(
    ui: &mut egui::Ui,
    loaded: &mut ScancodeMapLoaded,
    jis: bool,
    restart_pending: bool,
) -> ScancodeAction {
    let mut action = ScancodeAction::None;

    // 状態行（ADR-248 決定1）: レジストリと起動時の値の関係（軸 A）と、未適用の編集（軸 B）。
    let status = status_line(
        registry_state(&loaded.detected),
        restart_pending,
        loaded.editor.is_dirty(),
        loaded.editor.has_incomplete(),
    );
    ui.strong(&status.registry);
    if let Some(edit) = &status.edit {
        ui.colored_label(egui::Color32::from_rgb(200, 120, 0), edit);
    }
    if let Some(notice) = &loaded.filter_notice {
        ui.colored_label(egui::Color32::from_rgb(200, 120, 0), notice);
    }
    ui.add_space(4.0);

    if !loaded.detected.unclaimed.is_empty() {
        ui.label("他のツールが設定している項目（awase は変更しません）:");
        for &((from, to), _) in &loaded.detected.unclaimed {
            ui.label(format!("　{} → {}", key_label(from), key_label(to)));
        }
        ui.add_space(4.0);
    }
    for d in loaded.detected.pairs.iter().filter(|d| d.warning) {
        let (a, b) = d.pair.keys();
        ui.colored_label(
            egui::Color32::from_rgb(200, 120, 0),
            format!(
                "「{} ⇄ {}」は他のツールの設定と重なっています。「戻す」で解除すると、重なっていた設定が効き出す可能性があります。",
                key_label(a),
                key_label(b)
            ),
        );
    }

    ui.strong("キーの位置を入れ替える");
    ui.label(
        "入れ替えたいキーの機能をドラッグして、入れ替え先のキーに落とします（または、2つのキーを順にクリックします）。\n\
         上の段が「キーの位置（物理キー）」、ボタンが「その位置で出る機能」です。",
    );
    scancode_diagram_ui(ui, loaded, jis);
    let editor = &mut loaded.editor;
    ui.horizontal_wrapped(|ui| {
        ui.label("よくある入れ替え:");
        for quick in &QUICK_PAIRS {
            let available = editor.quick_available(quick, jis);
            if ui
                .add_enabled(available, egui::Button::new(quick.label))
                .clicked()
            {
                editor.add_quick(quick, jis);
            }
        }
    });
    // 無効のボタンには、理由をすぐ下に出す（ADR-248 決定4）。
    for quick in &QUICK_PAIRS {
        if let Some(reason) = editor.quick_unavailable(quick, jis) {
            ui.weak(format!(
                "「{}」は使えません: {}",
                quick.label,
                reason.text()
            ));
        }
    }

    ui.add_space(8.0);
    ui.strong("Caps を Ctrl としても使う");
    ui.label(
        "「英数 / Caps」キーを Ctrl としても使えるようにします（元の左 Ctrl も残ります。英数キー自体は使えなくなります）。\n\
         上の「キーの位置を入れ替える」とは別の設定です。",
    );

    let mut caps = editor.caps_extra();
    // オンにすると書き込みの検査で断られる（他ツールの設定と組み合わさって読み替わる、他ツールの to と衝突する、など）ときは、
    // 適用の段ではなくここで理由を出す。
    let caps_refusal = editor.caps_extra_refusal(&loaded.entries);
    let caps_enabled = caps || (editor.caps_extra_available() && caps_refusal.is_none());
    ui.add_enabled(
        caps_enabled,
        egui::Checkbox::new(&mut caps, "英数 / Caps を Ctrl としても使う"),
    );
    if caps != editor.caps_extra() {
        editor.set_caps_extra(caps);
    }
    if !caps_enabled {
        if let Some(reason) = editor.caps_extra_unavailable() {
            ui.weak(reason.text());
        } else if let Some(refusal) = caps_refusal {
            ui.weak(swap_error_text(refusal));
        }
    }

    ui.add_space(8.0);
    // 適用すると変わる位置を、常に文字でも出す（図の色だけに頼らない。確認ダイアログが出ない入れ替えでも内容が分かる）。
    let changes = editor.changes();
    if !changes.is_empty() || editor.caps_extra_changed() {
        ui.label("適用すると変わる位置:");
        for (pos, before, after) in changes {
            ui.weak(format!(
                "　「{}」の位置: 「{}」 → 「{}」",
                key_label(pos),
                key_label(before),
                key_label(after)
            ));
        }
        if editor.caps_extra_changed() {
            ui.weak(if editor.caps_extra() {
                "　「英数 / Caps」: Ctrl としても使う（オンにする）"
            } else {
                "　「英数 / Caps」: Ctrl としても使う（オフにする）"
            });
        }
    }
    let dirty = editor.is_dirty();
    let incomplete = editor.has_incomplete();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                dirty && !incomplete,
                egui::Button::new("入れ替えを適用（要再起動）"),
            )
            .clicked()
        {
            action = ScancodeAction::Apply;
        }
        if ui
            .add_enabled(dirty || incomplete, egui::Button::new("編集を元に戻す"))
            .on_hover_text("まだ適用していない編集を捨てて、いまのレジストリの状態に戻します。")
            .clicked()
        {
            editor.reset();
            loaded.selected = None;
            loaded.diagram_message = None;
        }
        if ui
            .button("すべて解除")
            .on_hover_text(
                "すべての入れ替えと「Caps を Ctrl としても使う」を外します（他のツールが書いた入れ替えの形の設定も外れます）。\n\
                 「入れ替えを適用」を押すまで書き込まれません。",
            )
            .clicked()
        {
            editor.release_all();
            loaded.selected = None;
            loaded.diagram_message = None;
        }
        if ui
            .button("レジストリを読み直す")
            .on_hover_text("レジストリを読み直します（編集中の内容は捨てられます）。")
            .clicked()
        {
            action = ScancodeAction::Reload;
        }
    });
    action
}

/// キーボード図の描画と操作の反映（ADR-248 決定5）。状態の判断は `awase_windows::scancode_diagram` の純粋関数が持ち、
/// ここは描画と入力（ドラッグ&ドロップ・クリック2回・「戻す」）の反映だけ。
fn scancode_diagram_ui(ui: &mut egui::Ui, loaded: &mut ScancodeMapLoaded, jis: bool) {
    let pairs = loaded.editor.pairs();
    let cycles = loaded.editor.cycles().to_vec();
    let caps_extra = loaded.editor.caps_extra();
    let ctx = DiagramContext {
        pairs: &pairs,
        cycles: &cycles,
        detected: &loaded.detected,
        caps_extra,
        jis,
        caps_filter: loaded.editor.caps_filter(),
        ime_role_thumbs: loaded.editor.ime_role_thumbs(),
    };
    let entries = &loaded.entries;
    let mut new_units: Option<(Vec<Pair>, Vec<Cycle>)> = None;
    let mut message: Option<String> = None;
    let mut hint: Option<String> = None;
    let mut selected = loaded.selected;
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        selected = None;
    }
    // キーボード図は物理配置を保つために折り返さず、幅が足りないときは図だけ横にスクロールする。外側の ScrollArea::both() は
    // 内容の実際の幅を検知できず右端が切れる（キーボード図 `draw_layout_keyboard_grid` と同じ理由。egui 0.31.1 の ScrollArea は
    // content_max_size を可視サイズに収める）ので、この図専用のスクロール領域を持たせる。
    egui::ScrollArea::horizontal()
        .id_salt("scancode_diagram_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // 横スクロール領域の内側は幅が見かけの幅に押し込まれるので、キー名やボタンの文字を折り返させない
            // （折り返すと、右端のキーの文字が縦に割れて行が縦に伸びる。CI のスクリーンショットで確認）。
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for row in diagram_rows(&pairs, &cycles, jis) {
                ui.horizontal(|ui| {
                    for pos in row {
                        let function = displayed_function(&pairs, &cycles, caps_extra, pos);
                        let changed = function != pos;
                        let state = position_state(&ctx, pos);
                        let editable = matches!(state, PositionState::Editable);
                        ui.vertical(|ui| {
                            ui.weak(key_label(pos));
                            let text = if changed {
                                format!("→ {}", key_label(function))
                            } else {
                                key_label(pos)
                            };
                            let mut button = egui::Button::new(text)
                                .min_size(egui::vec2(72.0, 28.0))
                                .sense(egui::Sense::click_and_drag())
                                .selected(selected == Some(pos));
                            if changed {
                                button = button.stroke(egui::Stroke::new(
                                    2.0,
                                    egui::Color32::from_rgb(200, 120, 0),
                                ));
                            }
                            let resp = ui.add_enabled(editable, button);
                            if editable {
                                resp.dnd_set_drag_payload(function);
                                if let Some(payload) = resp.dnd_hover_payload::<u16>() {
                                    let result = drop_function(&ctx, entries, *payload, pos);
                                    hint = Some(drop_hint(&result, pos, key_label));
                                }
                                if let Some(payload) = resp.dnd_release_payload::<u16>() {
                                    match drop_function(&ctx, entries, *payload, pos) {
                                        Ok(effect) => {
                                            new_units = Some((effect.pairs, effect.cycles))
                                        }
                                        Err(refusal) => message = Some(refusal_text(refusal)),
                                    }
                                    selected = None;
                                } else if resp.clicked() {
                                    match selected {
                                        None => selected = Some(pos),
                                        Some(s) if s == pos => selected = None,
                                        Some(s) => {
                                            let from = function_at_units(&pairs, &cycles, s);
                                            match drop_function(&ctx, entries, from, pos) {
                                                Ok(effect) => {
                                                    new_units = Some((effect.pairs, effect.cycles));
                                                }
                                                Err(refusal) => {
                                                    message = Some(refusal_text(refusal))
                                                }
                                            }
                                            selected = None;
                                        }
                                    }
                                }
                            } else if let PositionState::Locked { reason, .. } = state {
                                resp.on_disabled_hover_text(reason.text());
                                ui.weak(locked_note(reason, pos));
                            }
                            let releasable = changed
                                && matches!(
                                    state,
                                    PositionState::Editable
                                        | PositionState::Locked {
                                            releasable: true,
                                            ..
                                        }
                                );
                            if releasable {
                                // 位置の属する入れ替えを丸ごと解く。3つ以上の循環では、触っていない位置も戻るので、ボタンに書く。
                                let len = unit_len_at(&pairs, &cycles, pos);
                                let button = if len >= 3 {
                                    ui.small_button(format!("解除({len}個)")).on_hover_text(format!(
                                        "この入れ替え（{len}個のキー）を丸ごと元に戻します。1つの位置だけ戻すには、その位置の機能を自分の位置へドラッグしてください。"
                                    ))
                                } else {
                                    ui.small_button("戻す")
                                };
                                if button.clicked() {
                                    new_units = Some(release_position(&pairs, &cycles, pos));
                                    selected = None;
                                }
                            }
                        });
                    }
                });
            }
        });
    // 図に描けない（許可リスト外のキーを含む）入れ替えは、一覧で解除する。
    for unit in unlisted_units(&pairs, &cycles) {
        let label = match &unit {
            EditUnit::Pair(pair) => {
                let (a, b) = pair.keys();
                format!("{} ⇄ {}", key_label(a), key_label(b))
            }
            EditUnit::Cycle(cycle) => {
                let names: Vec<String> = cycle.keys().iter().map(|&k| key_label(k)).collect();
                format!("{} → {}", names.join(" → "), names[0])
            }
        };
        ui.horizontal(|ui| {
            ui.label(label);
            if ui.small_button("解除").clicked() {
                new_units = Some(release_unit(&pairs, &cycles, &unit));
            }
        });
    }
    if let Some(s) = selected {
        ui.label(format!(
            "「{}」を選んでいます。入れ替え先のキーをクリックしてください（Esc で取り消し）。",
            key_label(function_at_units(&pairs, &cycles, s))
        ));
    }
    if let Some(h) = &hint {
        ui.weak(h);
    }
    if let Some(m) = &loaded.diagram_message {
        ui.colored_label(egui::Color32::from_rgb(200, 120, 0), m);
    }
    loaded.selected = selected;
    if let Some((p, c)) = new_units {
        loaded.editor.set_units(&p, &c);
        loaded.diagram_message = None;
    } else if message.is_some() {
        loaded.diagram_message = message;
    }
}

/// 左親指/右親指キーの候補にのみ追加する、Alt なりすまし用エントリ。
///
/// 内部表記 `"Left Alt"`/`"Right Alt"` は VK 名ではなく、`hook.rs::resolve_thumb_key`
/// が特別に解釈する指示文字列。物理 Left/Right Alt キーをエンジン ON 時に限り
/// 親指キー（無変換/変換相当）として扱う（`config.rs` の `GeneralConfig::keyboard_model`
/// doc・`THUMB_KEY_OPTIONS` doc 参照）。`solo_repeat_combo` 等、`THUMB_KEY_OPTIONS` を
/// 共有する他の用途には出さないため、意図的に別の定数に分離してある。
const ALT_IMPERSONATION_OPTIONS: &[(&str, &str)] =
    &[("Left Alt", "Left Alt"), ("Right Alt", "Right Alt")];

/// `solo_repeat_combo`（単独5連打エンジンOFF）にのみ追加する、親指キーでは
/// ない候補。`engine_off_solo_repeat` は `NicolaFsm::handle_bypass` が
/// `KeyClass::Passthrough` 経路で独立にカウントするため、`left_thumb_key`/
/// `right_thumb_key` と無関係な VK でも動作する（`config.rs` の
/// `KeysConfig::engine_off_solo_repeat` doc 参照）。既定値の Insert は
/// JIS/US どちらの物理キーボードにも存在し、通常のタイピングで連打される
/// ことがなく、他の既定キー割当てとも重複しないため選んだ
/// （2026-08-25、無変換キーが `left_thumb_key` と `keys.ime_on`/`ime_off` に
/// 二重に割り当てられていると Phase 1 ホットキー層が先に消費してこの機能が
/// 無反応になる実例が確認されたため、既定値を無変換から変更した）。
const SOLO_REPEAT_EXTRA_OPTIONS: &[(&str, &str)] = &[("Insert", "VK_INSERT")];

/// エンジン制御・IME制御・IME検出用のドロップダウンにのみ追加する、IME モード
/// 切替キー。`VK_DBE_ALPHANUMERIC`（英数）は `VkCode::from_name`（vk.rs）で
/// 解決可能で `config.toml` に手書きすれば従来から機能していたが、
/// `THUMB_KEY_OPTIONS` に候補が無く GUI 上選べなかった
/// （2026-08-03 ユーザー報告「エンジンOFFの条件で英数キーが選択出来ない」）。
/// `VK_KANJI`（漢字）は「IME ON/OFF トグル」（`keys.ime_toggle`）で選べるようにするため
/// 追加（2026-08-16 ユーザー要望。既定値は 2026-09-29 に空へ変更済みで、候補としては残す）。
///
/// `THUMB_KEY_OPTIONS` には**混ぜない**: `thumb_key_combo`/`solo_repeat_combo`
/// （親指キー・単独連打候補）は同時打鍵の相手や単独タップ判定に使われるため、
/// IME モード専用キーをそこに混入させると意図しない組み合わせが選択可能に
/// なってしまう。`ALT_IMPERSONATION_OPTIONS` と同じ
/// 「用途ごとに候補リストを分離する」既存パターンに倣う。
const IME_MODE_KEY_OPTIONS: &[(&str, &str)] =
    &[("英数", "VK_DBE_ALPHANUMERIC"), (KANJI_LABEL, "VK_KANJI")];

/// 「漢字」（`VK_KANJI`）の表示名（issue #986）。JIS キーボードには「漢字」だけの刻印は無く、0x19 は
/// Alt+半角/全角 として届く。Ctrl・Shift 付きのコンボは半角/全角（0xF3/0xF4）にも一致する
/// （`vk::with_hankaku_zenkaku_aliases`）ので、半角/全角キーのことだと分かる名前にする。
const KANJI_LABEL: &str = "漢字(半角/全角)";

#[cfg(test)]
mod ime_mode_key_options_tests {
    use super::{IME_MODE_KEY_OPTIONS, THUMB_KEY_OPTIONS};

    /// 「英数」がエンジン制御/IME検出のドロップダウン候補に出るようにする
    /// （2026-08-03 ユーザー報告の回帰防止）。
    #[test]
    fn ime_mode_key_options_contains_eisu() {
        assert!(
            IME_MODE_KEY_OPTIONS
                .iter()
                .any(|(label, internal)| *label == "英数" && *internal == "VK_DBE_ALPHANUMERIC")
        );
    }

    /// 「漢字」が IME ON/OFF トグル欄のドロップダウン候補に出るようにする
    /// （既存 config.toml の明示値 `VK_KANJI` が選択可能である必要がある）。
    #[test]
    fn ime_mode_key_options_contains_kanji() {
        assert!(
            IME_MODE_KEY_OPTIONS
                .iter()
                .any(|(label, internal)| *label == super::KANJI_LABEL && *internal == "VK_KANJI")
        );
    }

    /// IME モード専用キーは親指キー候補（`THUMB_KEY_OPTIONS`）には混ぜない
    /// （`IME_MODE_KEY_OPTIONS` の doc コメント参照）。
    #[test]
    fn ime_mode_key_options_do_not_leak_into_thumb_key_options() {
        for (_, internal) in IME_MODE_KEY_OPTIONS {
            assert!(
                !THUMB_KEY_OPTIONS.iter().any(|(_, t)| t == internal),
                "{internal} が THUMB_KEY_OPTIONS に漏れている"
            );
        }
    }
}

/// 物理キーが存在しない IME 仮想キーが「from」（物理キー押下のキャプチャ対象）
/// 候補に紛れていないことを保証する回帰テスト（2026-09-03 ユーザー指摘）。
#[cfg(test)]
mod keymap_from_key_options_tests {
    use super::{keymap_from_key_options, keymap_to_key_options};
    use awase_windows::vk::{VK_CONVERT, VK_NONCONVERT, VK_SPACE};

    /// `forbidden_target_vk_reason(..., is_to_side=false)` が禁止するキーは
    /// keymap from 候補から除外されていること。
    #[test]
    fn forbidden_keys_are_excluded_from_from_options() {
        let from_internals: Vec<&str> = keymap_from_key_options(VK_NONCONVERT, VK_CONVERT)
            .map(|(_, i)| *i)
            .collect();
        for forbidden in ["変換", "無変換", "かな", "漢字", "VK_IME_ON", "VK_IME_OFF"] {
            assert!(
                !from_internals.contains(&forbidden),
                "{forbidden} が keymap_from_key_options（from 候補）に漏れている"
            );
        }
    }

    /// ADR-130 の OR 判定は to 側限定。親指キーを Space 等へ変えたユーザーでは、
    /// `変換` は from 候補として使えるが to 候補からは除外される。
    #[test]
    fn conv_mutating_keys_are_to_side_only_exclusions() {
        let from_internals: Vec<&str> = keymap_from_key_options(VK_NONCONVERT, VK_SPACE)
            .map(|(_, i)| *i)
            .collect();
        let to_internals: Vec<&str> = keymap_to_key_options(VK_NONCONVERT, VK_SPACE)
            .map(|(_, i)| *i)
            .collect();

        assert!(from_internals.contains(&"変換"));
        assert!(!to_internals.contains(&"変換"));
    }
}

/// `keymap_forbidden_reason`（キャプチャ拒否時に `self.status` へ表示する
/// 理由文字列の算出、コードレビュー指摘 m7）の回帰テスト。
#[cfg(test)]
mod keymap_forbidden_reason_tests {
    use super::keymap_forbidden_reason;
    use awase_windows::vk::{VK_CONVERT, VK_NONCONVERT, VK_SPACE};

    #[test]
    fn returns_reason_for_forbidden_to_side_vk() {
        assert!(
            keymap_forbidden_reason("VK_KANJI", VK_NONCONVERT, VK_CONVERT, true).is_some(),
            "IME 制御系 VK は to 側で禁止理由を返すべき"
        );
    }

    #[test]
    fn returns_none_for_allowed_vk() {
        assert_eq!(
            keymap_forbidden_reason("VK_F7", VK_NONCONVERT, VK_CONVERT, true),
            None,
            "通常キーは禁止理由が無いはず"
        );
    }

    #[test]
    fn or_judgment_is_to_side_only() {
        // 親指キーを Space に変えているので VK_CONVERT は親指キー由来では
        // 禁止されない。to 側だけ ADR-130 の OR 判定で禁止される。
        assert_eq!(
            keymap_forbidden_reason("VK_CONVERT", VK_NONCONVERT, VK_SPACE, false),
            None
        );
        assert!(keymap_forbidden_reason("VK_CONVERT", VK_NONCONVERT, VK_SPACE, true).is_some());
    }

    #[test]
    fn unresolvable_name_is_not_treated_as_forbidden() {
        // `keymap_internal_allowed` と同じ意味論: 名前解決できない文字列は
        // 「禁止」ではなく「対象外」として扱う（バックエンドの
        // 'to' パース失敗パスが別途処理する）。
        assert_eq!(
            keymap_forbidden_reason("not-a-real-vk-name", VK_NONCONVERT, VK_CONVERT, true),
            None
        );
    }
}

/// `adjust_capturing_after_to_step_removed`/`adjust_capturing_after_rule_removed`
/// の回帰テスト（ベストプラクティスレビュー指摘: キャプチャ待機中に別の
/// ステップ／ルールを削除すると、位置ベースの `CaptureTarget` がズレて
/// 意図しない対象を上書きしうる問題）。
#[cfg(test)]
mod capturing_index_adjustment_tests {
    use super::{
        CaptureTarget, adjust_capturing_after_rule_removed, adjust_capturing_after_to_step_removed,
    };

    #[test]
    fn to_step_removal_cancels_capture_on_the_removed_step_itself() {
        // rule 0 の step 1 をキャプチャ待機中に、まさにその step 1 が削除された。
        let capturing = Some(CaptureTarget::ExistingTo(0, 1));
        assert_eq!(
            adjust_capturing_after_to_step_removed(capturing, 0, 1),
            None,
            "削除対象そのものを待っていたキャプチャは取消すべき"
        );
    }

    #[test]
    fn to_step_removal_shifts_capture_on_a_later_step() {
        // to = [A, B, C]。step 1(B)をキャプチャ待機中に step 0(A)が削除される
        // と to = [B, C] になり、B は新しい index 0 に移る。
        let capturing = Some(CaptureTarget::ExistingTo(0, 1));
        assert_eq!(
            adjust_capturing_after_to_step_removed(capturing, 0, 0),
            Some(CaptureTarget::ExistingTo(0, 0)),
            "後続ステップを待っていたキャプチャはインデックスを1つ詰めるべき \
             （そうしないと次に押したキーが別のステップを上書きする）"
        );
    }

    #[test]
    fn to_step_removal_leaves_capture_on_an_earlier_step_untouched() {
        let capturing = Some(CaptureTarget::ExistingTo(0, 0));
        assert_eq!(
            adjust_capturing_after_to_step_removed(capturing, 0, 2),
            capturing,
            "削除されたステップより前を待っているキャプチャは変更しない"
        );
    }

    #[test]
    fn to_step_removal_in_a_different_rule_is_untouched() {
        let capturing = Some(CaptureTarget::ExistingTo(1, 0));
        assert_eq!(
            adjust_capturing_after_to_step_removed(capturing, 0, 0),
            capturing,
            "別のルールのステップ削除は無関係なキャプチャに影響しない"
        );
    }

    #[test]
    fn rule_removal_cancels_capture_on_the_removed_rule() {
        assert_eq!(
            adjust_capturing_after_rule_removed(Some(CaptureTarget::ExistingFrom(2)), 2),
            None
        );
        assert_eq!(
            adjust_capturing_after_rule_removed(Some(CaptureTarget::ExistingTo(2, 3)), 2),
            None
        );
    }

    #[test]
    fn rule_removal_shifts_capture_on_a_later_rule() {
        assert_eq!(
            adjust_capturing_after_rule_removed(Some(CaptureTarget::ExistingFrom(3)), 1),
            Some(CaptureTarget::ExistingFrom(2))
        );
        assert_eq!(
            adjust_capturing_after_rule_removed(Some(CaptureTarget::ExistingTo(3, 5)), 1),
            Some(CaptureTarget::ExistingTo(2, 5)),
            "ルール index だけ詰め、ステップ index はそのまま保つべき"
        );
    }

    #[test]
    fn rule_removal_leaves_capture_on_an_earlier_rule_untouched() {
        let capturing = Some(CaptureTarget::ExistingFrom(0));
        assert_eq!(adjust_capturing_after_rule_removed(capturing, 2), capturing);
    }

    #[test]
    fn removal_with_no_pending_capture_is_a_no_op() {
        assert_eq!(adjust_capturing_after_to_step_removed(None, 0, 0), None);
        assert_eq!(adjust_capturing_after_rule_removed(None, 0), None);
    }
}

#[cfg(test)]
mod thumb_key_display_condition_tests {
    use super::{is_henkan_thumb_key, is_muhenkan_thumb_key, thumb_key_scancodes};

    /// `config.rs` の初期デフォルト値（漢字表記）でも、`THUMB_KEY_OPTIONS`
    /// ドロップダウン選択後の内部表記でも、無変換キー単独タップ設定の
    /// 表示条件が一致すること（GitHub issue #99、report
    /// `01M10SA5K7J4HZ3C5R1BF6K2QK` の回帰防止）。
    #[test]
    fn is_muhenkan_thumb_key_matches_both_representations() {
        assert!(is_muhenkan_thumb_key("無変換"));
        assert!(is_muhenkan_thumb_key("VK_NONCONVERT"));
        assert!(!is_muhenkan_thumb_key("変換"));
        assert!(!is_muhenkan_thumb_key("VK_CONVERT"));
    }

    /// 「キーの入れ替え」の注意書き用: 親指キー名（表記ゆれを含む）から物理キーのスキャンコードへ（ADR-230 決定2）。
    #[test]
    fn thumb_key_scancodes_cover_the_notations_the_gui_and_config_can_store() {
        use awase_windows::scancode_pairs::{
            SCANCODE_HENKAN, SCANCODE_KANA, SCANCODE_LEFT_ALT, SCANCODE_MUHENKAN,
            SCANCODE_RIGHT_ALT, SCANCODE_SPACE,
        };
        for (name, expected) in [
            ("無変換", vec![SCANCODE_MUHENKAN]),
            ("VK_NONCONVERT", vec![SCANCODE_MUHENKAN]),
            ("変換", vec![SCANCODE_HENKAN]),
            ("VK_CONVERT", vec![SCANCODE_HENKAN]),
            ("Space", vec![SCANCODE_SPACE]),
            ("VK_SPACE", vec![SCANCODE_SPACE]),
            ("vk_space", vec![SCANCODE_SPACE]),
            ("かな", vec![SCANCODE_KANA]),
            ("VK_KANA", vec![SCANCODE_KANA]),
            ("VK_DBE_HIRAGANA", vec![SCANCODE_KANA]),
            ("VK_DBE_KATAKANA", vec![SCANCODE_KANA]),
            // Alt なりすまし: 物理 Alt と、なりすまし先（左=無変換・右=変換）の物理キーの両方。
            ("Left Alt", vec![SCANCODE_LEFT_ALT, SCANCODE_MUHENKAN]),
            ("Right Alt", vec![SCANCODE_RIGHT_ALT, SCANCODE_HENKAN]),
            // config.toml の手書き（大文字小文字・前後の空白を区別しない、ADR-201 決定1）。
            ("left alt", vec![SCANCODE_LEFT_ALT, SCANCODE_MUHENKAN]),
            (" Left Alt ", vec![SCANCODE_LEFT_ALT, SCANCODE_MUHENKAN]),
            ("RIGHT ALT", vec![SCANCODE_RIGHT_ALT, SCANCODE_HENKAN]),
        ] {
            assert_eq!(thumb_key_scancodes(name), expected, "{name}");
        }
        assert!(thumb_key_scancodes("VK_A").is_empty());
        assert!(thumb_key_scancodes("").is_empty());
    }

    /// 変換キー版。上記と対称。
    #[test]
    fn is_henkan_thumb_key_matches_both_representations() {
        assert!(is_henkan_thumb_key("変換"));
        assert!(is_henkan_thumb_key("VK_CONVERT"));
        assert!(!is_henkan_thumb_key("無変換"));
        assert!(!is_henkan_thumb_key("VK_NONCONVERT"));
    }
}

/// keymap タブで使用する主キー一覧（表示名, parse_key_combo に渡す内部表記）。
///
/// 記号キーの表示ラベルは JIS 配列基準（VK_OEM_PLUS=「;」, VK_OEM_3=「@」 等）。
/// US 配列では同じ VK が別の文字に対応するため、ツールチップで補足する。
const KEYMAP_MAIN_KEYS: &[(&str, &str)] = &[
    // アルファベット
    ("A", "VK_A"),
    ("B", "VK_B"),
    ("C", "VK_C"),
    ("D", "VK_D"),
    ("E", "VK_E"),
    ("F", "VK_F"),
    ("G", "VK_G"),
    ("H", "VK_H"),
    ("I", "VK_I"),
    ("J", "VK_J"),
    ("K", "VK_K"),
    ("L", "VK_L"),
    ("M", "VK_M"),
    ("N", "VK_N"),
    ("O", "VK_O"),
    ("P", "VK_P"),
    ("Q", "VK_Q"),
    ("R", "VK_R"),
    ("S", "VK_S"),
    ("T", "VK_T"),
    ("U", "VK_U"),
    ("V", "VK_V"),
    ("W", "VK_W"),
    ("X", "VK_X"),
    ("Y", "VK_Y"),
    ("Z", "VK_Z"),
    // 数字
    ("0", "VK_0"),
    ("1", "VK_1"),
    ("2", "VK_2"),
    ("3", "VK_3"),
    ("4", "VK_4"),
    ("5", "VK_5"),
    ("6", "VK_6"),
    ("7", "VK_7"),
    ("8", "VK_8"),
    ("9", "VK_9"),
    // 記号キー（JIS 配列）
    (";", "VK_OEM_PLUS"),
    (":", "VK_OEM_1"),
    (",", "VK_OEM_COMMA"),
    ("-", "VK_OEM_MINUS"),
    (".", "VK_OEM_PERIOD"),
    ("/", "VK_OEM_2"),
    ("@", "VK_OEM_3"),
    ("[", "VK_OEM_4"),
    ("¥", "VK_OEM_5"),
    ("]", "VK_OEM_6"),
    ("^", "VK_OEM_7"),
    ("_", "VK_OEM_102"),
    // ファンクションキー
    ("F1", "VK_F1"),
    ("F2", "VK_F2"),
    ("F3", "VK_F3"),
    ("F4", "VK_F4"),
    ("F5", "VK_F5"),
    ("F6", "VK_F6"),
    ("F7", "VK_F7"),
    ("F8", "VK_F8"),
    ("F9", "VK_F9"),
    ("F10", "VK_F10"),
    ("F11", "VK_F11"),
    ("F12", "VK_F12"),
    // F13-F20: 物理キーとしては存在しない拡張ファンクションキー
    // （`THUMB_KEY_OPTIONS` の doc コメント参照）。プログラマブルキーボードで
    // 割り当てて使う想定。egui のキーイベントには対応する `Key` 変種が無く
    // ショートカット再割当タブの⌨キャプチャでは検出できないため、この
    // ドロップダウンが唯一の設定手段（2026-08-15 ユーザー要望）。
    // F21-F24 は意図的に含めていない。awase 内部（ADR-091 の GJI 専用Fnキー
    // 自動検出等）の予約範囲のため（2026-08-15 ユーザー判断、
    // `THUMB_KEY_OPTIONS` doc 参照）。
    ("F13", "VK_F13"),
    ("F14", "VK_F14"),
    ("F15", "VK_F15"),
    ("F16", "VK_F16"),
    ("F17", "VK_F17"),
    ("F18", "VK_F18"),
    ("F19", "VK_F19"),
    ("F20", "VK_F20"),
    // 制御キー
    ("Space", "VK_SPACE"),
    ("Enter", "VK_RETURN"),
    ("Tab", "VK_TAB"),
    ("Esc", "VK_ESCAPE"),
    ("Backspace", "VK_BACK"),
    ("Delete", "VK_DELETE"),
    ("Insert", "VK_INSERT"),
    ("←", "VK_LEFT"),
    ("↑", "VK_UP"),
    ("→", "VK_RIGHT"),
    ("↓", "VK_DOWN"),
    ("Home", "VK_HOME"),
    ("End", "VK_END"),
    ("PgUp", "VK_PRIOR"),
    ("PgDn", "VK_NEXT"),
    ("PrintScreen", "VK_SNAPSHOT"),
    // IME 関連
    ("変換", "変換"),
    ("無変換", "無変換"),
    ("かな", "かな"),
    ("漢字", "漢字"),
    ("IMEオン", "VK_IME_ON"),
    ("IMEオフ", "VK_IME_OFF"),
    ("英数", "VK_DBE_ALPHANUMERIC"),
    ("カタカナ", "VK_DBE_KATAKANA"),
    ("ひらがな", "VK_DBE_HIRAGANA"),
    ("半角", "VK_DBE_SBCSCHAR"),
    ("全角", "VK_DBE_DBCSCHAR"),
];

/// `KEYMAP_MAIN_KEYS` から、対応する物理キーが存在しない IME 仮想キー
/// （`ImeKeyKind::ImeOn`/`ImeOff`/`DbeAlphanumeric`/`DbeKatakana`/`DbeHiragana`/
/// `DbeSbcsChar`/`DbeDbcsChar`）だけを除いた候補一覧。
///
/// `かな`(`ImeKeyKind::Kana`)・`漢字`(`ImeKeyKind::Kanji`) は実在する
/// 物理キーなので除外しない——`ImeKeyKind::from_vk(vk).is_some()` 全体を
/// 除外条件にすると、この2つも誤って弾いてしまう（コードレビュー指摘）。
///
/// `[[keymap]]` の `from`/`to` 専用の `keymap_from_key_options`/
/// `keymap_to_key_options` とは別物: あちらは親指キー重複・IME
/// conv-mutating（ADR-130）といった `[[keymap]]` 固有の禁止理由まで含む
/// SSOT（`forbidden_target_vk_reason`）を通すが、post_bypass prefix キーや
/// `engine_toggle_hotkey` は `[[keymap]]` ルールではないため、それらの
/// keymap 固有の禁止理由は適用対象外（ADR-130 決定6 の SSOT 化は
/// 「keymap の from/to 候補」のみが対象、コードレビュー指摘 M2）。
fn physical_key_options() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    KEYMAP_MAIN_KEYS.iter().filter(|(_, internal)| {
        VkCode::from_name(internal).is_some_and(|vk| {
            !matches!(
                awase_windows::vk::ImeKeyKind::from_vk(vk),
                Some(
                    awase_windows::vk::ImeKeyKind::ImeOn
                        | awase_windows::vk::ImeKeyKind::ImeOff
                        | awase_windows::vk::ImeKeyKind::DbeAlphanumeric
                        | awase_windows::vk::ImeKeyKind::DbeKatakana
                        | awase_windows::vk::ImeKeyKind::DbeHiragana
                        | awase_windows::vk::ImeKeyKind::DbeSbcsChar
                        | awase_windows::vk::ImeKeyKind::DbeDbcsChar
                )
            )
        })
    })
}

/// `[[keymap]]` の `ime` の値（ADR-255）。IME OFF のときだけ当たる「遅いルール」。
const KEYMAP_IME_OFF: &str = "off";

const IME_CONDITION_HOVER: &str = "いつでも: IME の状態を問わず、親指シフトより先に照合します（従来の動き）。\n\
     OFF のとき: IME が OFF（親指シフトが働かない状態）のときだけ、無変換/変換の単独押しに当たります。";

const LATE_FROM_REJECT: &str =
    "「IME が OFF のとき」のルールの from は、修飾キーなしの無変換/変換だけです。";

/// 遅いルールの from に選べるキー（無修飾の無変換/変換だけ。ADR-255 決定1）。
const LATE_FROM_KEYS: &[(&str, &str)] = &[("無変換", "VK_NONCONVERT"), ("変換", "VK_CONVERT")];

fn late_from_key_options() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    LATE_FROM_KEYS.iter()
}

/// `from` が遅いルールとして使える（修飾なしの無変換/変換）か。
fn is_late_from_combo(from: &str) -> bool {
    let (ctrl, shift, alt, main) = parse_combo_str(from);
    !ctrl
        && !shift
        && !alt
        && matches!(
            VkCode::from_name(&main),
            Some(vk) if vk == awase_windows::vk::VK_NONCONVERT || vk == awase_windows::vk::VK_CONVERT
        )
}

/// キャプチャで得た無変換/変換の内部表記（`"無変換"` 等）を、遅いルールの候補の表記（`VK_NONCONVERT`/`VK_CONVERT`）にそろえる。
fn late_from_canonical(internal: &str) -> String {
    match VkCode::from_name(internal) {
        Some(vk) if vk == awase_windows::vk::VK_NONCONVERT => "VK_NONCONVERT".to_owned(),
        Some(vk) if vk == awase_windows::vk::VK_CONVERT => "VK_CONVERT".to_owned(),
        _ => internal.to_owned(),
    }
}

/// 「IME の状態」のドロップダウン。`ime_off` が変わったら true。
fn ime_condition_combo(ui: &mut egui::Ui, id: &str, ime_off: &mut bool) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if *ime_off {
            "OFF のとき"
        } else {
            "いつでも"
        })
        .width(90.0)
        .show_ui(ui, |ui| {
            if ui.selectable_label(!*ime_off, "いつでも").clicked() && *ime_off {
                *ime_off = false;
                changed = true;
            }
            if ui.selectable_label(*ime_off, "OFF のとき").clicked() && !*ime_off {
                *ime_off = true;
                changed = true;
            }
        })
        .response
        .on_hover_text(IME_CONDITION_HOVER);
    changed
}

/// `KEYMAP_MAIN_KEYS` から、keymap の from 側で禁止される VK を除いた候補一覧。
fn keymap_from_key_options(
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    keymap_key_options(left_thumb_vk, right_thumb_vk, false)
}

/// `KEYMAP_MAIN_KEYS` から、keymap の to 側で禁止される VK を除いた候補一覧。
fn keymap_to_key_options(
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    keymap_key_options(left_thumb_vk, right_thumb_vk, true)
}

fn keymap_key_options(
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
    is_to_side: bool,
) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    KEYMAP_MAIN_KEYS.iter().filter(move |(_, internal)| {
        keymap_internal_allowed(internal, left_thumb_vk, right_thumb_vk, is_to_side)
    })
}

fn keymap_internal_allowed(
    internal: &str,
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
    is_to_side: bool,
) -> bool {
    keymap_forbidden_reason(internal, left_thumb_vk, right_thumb_vk, is_to_side).is_none()
}

/// `internal` が禁止されているなら理由文字列を返す（`keymap_internal_allowed`
/// の理由付き版）。キャプチャ拒否時に `self.status` へ表示するために使う
/// （コードレビュー指摘 m7）。`VkCode::from_name` が解決できない文字列は
/// 禁止扱いにしない（`forbidden_target_vk_reason` の対象外＝許可、という
/// 既存の `keymap_internal_allowed` の意味論を保つ）。
fn keymap_forbidden_reason(
    internal: &str,
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
    is_to_side: bool,
) -> Option<&'static str> {
    VkCode::from_name(internal).and_then(|vk| {
        awase_windows::keymap::forbidden_target_vk_reason(
            vk,
            left_thumb_vk,
            right_thumb_vk,
            is_to_side,
        )
    })
}

/// `rule.to` からステップ `removed_step_i` を削除した後、待機中の `⌨`
/// キャプチャの対象インデックスを追随させる。
///
/// キャプチャは `CaptureTarget::ExistingTo(rule_i, step_i)` という**位置**
/// でステップを指すため、キャプチャ待機中に別のステップが削除されると
/// `step_i` がズレて意図しないステップを上書きしうる（ベストプラクティス
/// レビュー指摘）。削除されたステップ自身を待っていたキャプチャは取消し、
/// それより後ろのステップを待っていたキャプチャはインデックスを1つ詰める。
/// 別のルール・より前のステップを対象にしたキャプチャは変更しない。
#[must_use]
fn adjust_capturing_after_to_step_removed(
    capturing: Option<CaptureTarget>,
    rule_i: usize,
    removed_step_i: usize,
) -> Option<CaptureTarget> {
    match capturing {
        Some(CaptureTarget::ExistingTo(ci, cstep)) if ci == rule_i => {
            match cstep.cmp(&removed_step_i) {
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(CaptureTarget::ExistingTo(ci, cstep - 1)),
                std::cmp::Ordering::Less => capturing,
            }
        }
        other => other,
    }
}

/// `self.config.keymaps` からルール `removed_i` を削除した後、待機中の `⌨`
/// キャプチャの対象インデックスを追随させる
/// （`adjust_capturing_after_to_step_removed` のルール単位版）。
#[must_use]
fn adjust_capturing_after_rule_removed(
    capturing: Option<CaptureTarget>,
    removed_i: usize,
) -> Option<CaptureTarget> {
    match capturing {
        Some(CaptureTarget::ExistingFrom(ci)) if ci == removed_i => None,
        Some(CaptureTarget::ExistingFrom(ci)) if ci > removed_i => {
            Some(CaptureTarget::ExistingFrom(ci - 1))
        }
        Some(CaptureTarget::ExistingTo(ci, _)) if ci == removed_i => None,
        Some(CaptureTarget::ExistingTo(ci, cstep)) if ci > removed_i => {
            Some(CaptureTarget::ExistingTo(ci - 1, cstep))
        }
        other => other,
    }
}

fn keymap_thumb_vks(config: &awase::config::GeneralConfig) -> (VkCode, VkCode) {
    let left = awase_windows::state::alt_impersonation::resolve_thumb_key(&config.left_thumb_key)
        .map_or(awase_windows::vk::VK_NONCONVERT, |(vk, _)| vk);
    let right = awase_windows::state::alt_impersonation::resolve_thumb_key(&config.right_thumb_key)
        .map_or(awase_windows::vk::VK_CONVERT, |(vk, _)| vk);
    (left, right)
}

const fn keyboard_model_label(model: awase::scanmap::KeyboardModel) -> &'static str {
    use awase::scanmap::KeyboardModel;
    match model {
        KeyboardModel::Jis => "JIS (日本語109キー)",
        KeyboardModel::Us => "US (ANSI 104キー)",
    }
}

/// 内部表記（"VK_I", "変換" 等）を表示名（"I", "変換"）に変換する。
fn key_display_name(internal: &str) -> &str {
    KEYMAP_MAIN_KEYS
        .iter()
        .find(|(_, v)| *v == internal)
        .or_else(|| LATE_FROM_KEYS.iter().find(|(_, v)| *v == internal))
        .map_or(internal, |(d, _)| *d)
}

/// keymap rule の `from` 文字列を (Ctrl, Shift, Alt, main_internal) に分解する。
/// パース失敗時は (false, false, false, "") を返す。
fn parse_combo_str(s: &str) -> (bool, bool, bool, String) {
    // 修飾キーの解釈は読み手（`parse_key_combo`/`parse_hotkey`）と同じ関数を使う
    // （ADR-201 決定1）。未知の修飾キーは今までどおり黙って捨てて主キーだけ残す。
    let c = awase_windows::vk::interpret_combo(s);
    (c.ctrl, c.shift, c.alt, c.main.to_string())
}

/// 修飾キーと main key から keymap rule 用文字列を組み立てる。
fn format_combo(ctrl: bool, shift: bool, alt: bool, main: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if shift {
        parts.push("Shift");
    }
    if alt {
        parts.push("Alt");
    }
    parts.push(main);
    parts.join("+")
}

/// 親指キー選択ドロップダウン。変更時は true を返す。
fn thumb_key_combo(ui: &mut egui::Ui, id: &str, current: &mut String, tooltip: &str) -> bool {
    let options = THUMB_KEY_OPTIONS.iter().chain(ALT_IMPERSONATION_OPTIONS);
    let display = options
        .clone()
        .find(|(_, v)| *v == current.as_str())
        .map_or(current.as_str(), |(d, _)| *d)
        .to_string();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "（未選択）"
        } else {
            &display
        })
        .width(110.0)
        .show_ui(ui, |ui| {
            for (label, internal) in options {
                if ui
                    .selectable_label(current.as_str() == *internal, *label)
                    .clicked()
                {
                    *current = (*internal).to_string();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(tooltip);
    changed
}

/// main key ドロップダウン（必須選択版）。
///
/// 呼び出し元はいずれも物理キー押下のキャプチャ対象（keymap の from・
/// post_bypass prefix キー・グローバルトグルホットキー）だが、候補一覧は
/// 呼び出し元ごとに異なる（コードレビュー指摘 M2）: keymap の from は
/// `keymap_from_key_options`（`[[keymap]]` 固有の禁止理由まで含む SSOT）、
/// それ以外（post_bypass・トグルホットキー）は `physical_key_options`
/// （物理キーが存在しない IME 仮想キーのみを除外）を渡す。変更時は true を
/// 返す。
fn main_key_combo(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut String,
    tooltip: &str,
    options: impl Iterator<Item = &'static (&'static str, &'static str)>,
) -> bool {
    let display = key_display_name(current).to_string();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "（未選択）"
        } else {
            &display
        })
        .width(110.0)
        .show_ui(ui, |ui| {
            for (label, internal) in options {
                if ui.selectable_label(current == internal, *label).clicked() {
                    *current = (*internal).to_string();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(tooltip);
    changed
}

/// グローバルトグルホットキー（`GeneralConfig::engine_toggle_hotkey`、単一値）用の
/// Ctrl/Shift/Alt チェックボックス + メインキードロップダウン。
///
/// `vk::parse_hotkey` は `vk::parse_key_combo` と同じ修飾キー解析を使うため、
/// `parse_combo_str`/`format_combo`（keymap タブと共通）でそのまま組み立てられる。
/// メインキー候補は IME 系ではなく英数字/F1-F12/OEM記号中心の `KEYMAP_MAIN_KEYS`
/// （デフォルト値 `"Ctrl+Shift+F12"` と同系統）を使う。メインキー未選択の状態は
/// ホットキー無効（`None`）として扱う。
fn hotkey_combo_ui(ui: &mut egui::Ui, id: &str, current: &mut Option<String>, tooltip: &str) {
    let (mut ctrl, mut shift, mut alt, mut main) =
        parse_combo_str(current.as_deref().unwrap_or(""));
    let mut changed = false;
    changed |= ui.checkbox(&mut ctrl, "Ctrl").changed();
    changed |= ui.checkbox(&mut shift, "Shift").changed();
    changed |= ui.checkbox(&mut alt, "Alt").changed();
    if main_key_combo(ui, id, &mut main, tooltip, physical_key_options()) {
        changed = true;
    }
    if ui
        .small_button("解除")
        .on_hover_text("押すと: このホットキーの設定を解除します（未設定に戻します）。")
        .clicked()
    {
        *current = None;
        return;
    }
    if changed {
        *current = if main.is_empty() {
            None
        } else {
            Some(format_combo(ctrl, shift, alt, &main))
        };
    }
}

/// キー入力キャプチャボタン。クリックでこの target をキャプチャ対象に設定し、
/// 既にこの target がキャプチャ中なら「待機中」ラベルを表示する。
fn capture_button(ui: &mut egui::Ui, capturing: &mut Option<CaptureTarget>, target: CaptureTarget) {
    let is_active = *capturing == Some(target);
    let label = if is_active { "⌨ 待機…" } else { "⌨" };
    if ui
        .selectable_label(is_active, label)
        .on_hover_text("クリック後にキーを押すと自動入力されます (Esc で取消)")
        .clicked()
    {
        *capturing = if is_active { None } else { Some(target) };
    }
}

/// egui のキー名を内部 VK 名に変換する。マップ対象外は None。
///
/// OEM 記号は JIS 配列前提でマッピング:
/// `;` (Semicolon) → VK_OEM_PLUS、`¥` (Backslash) → VK_OEM_5 など。
/// US 配列では VK 対応が異なるため、捕捉結果が期待と違う場合は
/// ドロップダウンから直接選択すること。
///
/// PrintScreen と IME 系キー（変換/無変換/漢字/かな/英数 等）は
/// egui に対応する Key 変種が無いため、引き続きドロップダウン専用。
fn egui_key_to_internal(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    Some(match key {
        Key::A => "VK_A",
        Key::B => "VK_B",
        Key::C => "VK_C",
        Key::D => "VK_D",
        Key::E => "VK_E",
        Key::F => "VK_F",
        Key::G => "VK_G",
        Key::H => "VK_H",
        Key::I => "VK_I",
        Key::J => "VK_J",
        Key::K => "VK_K",
        Key::L => "VK_L",
        Key::M => "VK_M",
        Key::N => "VK_N",
        Key::O => "VK_O",
        Key::P => "VK_P",
        Key::Q => "VK_Q",
        Key::R => "VK_R",
        Key::S => "VK_S",
        Key::T => "VK_T",
        Key::U => "VK_U",
        Key::V => "VK_V",
        Key::W => "VK_W",
        Key::X => "VK_X",
        Key::Y => "VK_Y",
        Key::Z => "VK_Z",
        Key::Num0 => "VK_0",
        Key::Num1 => "VK_1",
        Key::Num2 => "VK_2",
        Key::Num3 => "VK_3",
        Key::Num4 => "VK_4",
        Key::Num5 => "VK_5",
        Key::Num6 => "VK_6",
        Key::Num7 => "VK_7",
        Key::Num8 => "VK_8",
        Key::Num9 => "VK_9",
        Key::F1 => "VK_F1",
        Key::F2 => "VK_F2",
        Key::F3 => "VK_F3",
        Key::F4 => "VK_F4",
        Key::F5 => "VK_F5",
        Key::F6 => "VK_F6",
        Key::F7 => "VK_F7",
        Key::F8 => "VK_F8",
        Key::F9 => "VK_F9",
        Key::F10 => "VK_F10",
        Key::F11 => "VK_F11",
        Key::F12 => "VK_F12",
        Key::Space => "VK_SPACE",
        Key::Enter => "VK_RETURN",
        Key::Tab => "VK_TAB",
        // Escape はキャンセル扱いのため、修飾キー付きの場合のみ捕捉される
        Key::Escape => "VK_ESCAPE",
        Key::Backspace => "VK_BACK",
        Key::Delete => "VK_DELETE",
        Key::Insert => "VK_INSERT",
        Key::ArrowLeft => "VK_LEFT",
        Key::ArrowUp => "VK_UP",
        Key::ArrowRight => "VK_RIGHT",
        Key::ArrowDown => "VK_DOWN",
        Key::Home => "VK_HOME",
        Key::End => "VK_END",
        Key::PageUp => "VK_PRIOR",
        Key::PageDown => "VK_NEXT",
        // OEM 記号キー（JIS 配列前提）
        Key::Comma => "VK_OEM_COMMA",
        Key::Period => "VK_OEM_PERIOD",
        Key::Slash => "VK_OEM_2",
        Key::Minus => "VK_OEM_MINUS",
        Key::Semicolon => "VK_OEM_PLUS",
        Key::OpenBracket => "VK_OEM_4",
        Key::CloseBracket => "VK_OEM_6",
        Key::Backslash => "VK_OEM_5",
        _ => return None,
    })
}

/// main key ドロップダウン（keymap の to＝再注入先専用、必須選択版）。
///
/// 物理キー押下のキャプチャ対象ではないが、ADR-130 の OR 判定
/// （`ImeKeyKind::from_vk(vk).is_some() || vk_may_mutate_conv(vk)`）により
/// `keymap_to_key_options`（`is_to_side=true`）で絞り込む——IME 制御系 VK は
/// この経路でも禁止対象（`forbidden_target_vk_reason` 参照）。「消費のみ」
/// 選択肢はここには無い（それは `main_key_combo_to_optional`）。変更時は
/// true を返す。
fn main_key_combo_to(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut String,
    tooltip: &str,
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
) -> bool {
    let display = key_display_name(current).to_string();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "（未選択）"
        } else {
            &display
        })
        .width(110.0)
        .show_ui(ui, |ui| {
            for (label, internal) in keymap_to_key_options(left_thumb_vk, right_thumb_vk) {
                if ui.selectable_label(current == internal, *label).clicked() {
                    *current = (*internal).to_string();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(tooltip);
    changed
}

fn main_key_combo_to_optional(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut String,
    tooltip: &str,
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
) -> bool {
    let display = key_display_name(current).to_string();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "（消費のみ）"
        } else {
            &display
        })
        .width(110.0)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(current.is_empty(), "（消費のみ）")
                .clicked()
                && !current.is_empty()
            {
                current.clear();
                changed = true;
            }
            for (label, internal) in keymap_to_key_options(left_thumb_vk, right_thumb_vk) {
                if ui.selectable_label(current == internal, *label).clicked() {
                    *current = (*internal).to_string();
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(tooltip);
    changed
}

// ── 配列編集タブ ヘルパー（旧 awase-yab-editor）──

fn color_legend(ui: &mut egui::Ui, color: egui::Color32, label: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, egui::Color32::GRAY),
        egui::StrokeKind::Middle,
    );
    ui.label(label);
}

fn cell_display(value: Option<&YabValue>) -> String {
    match value {
        Some(YabValue::Romaji { kana: Some(ch), .. }) => ch.to_string(),
        Some(YabValue::Romaji { romaji, .. }) if romaji.len() <= 3 => romaji.clone(),
        Some(YabValue::Romaji { romaji, .. }) => format!("{}.", &romaji[..2]),
        Some(YabValue::Literal(s) | YabValue::KeySequence(s)) if s.chars().count() <= 2 => {
            s.clone()
        }
        Some(YabValue::Literal(s) | YabValue::KeySequence(s)) => {
            s.chars().take(2).collect::<String>() + "."
        }
        // ⌫ (U+232B) 単体はフォントによっては潰れて視認しづらいため、
        // 左矢印 + "BS" で「後ろを消す」方向を明示する（ESC/DEL とテキスト量を揃えた）。
        Some(YabValue::Special(SpecialKey::Backspace)) => "\u{2190}BS".to_string(), // ←BS
        Some(YabValue::Special(SpecialKey::Enter)) => "\u{23ce}".to_string(),       // ⏎
        Some(YabValue::Special(SpecialKey::Escape)) => "ESC".to_string(),
        Some(YabValue::Special(SpecialKey::Space)) => "\u{2423}".to_string(), // ␣
        Some(YabValue::Special(SpecialKey::Delete)) => "DEL".to_string(),
        Some(YabValue::Special(SpecialKey::Insert)) => "INS".to_string(),
        Some(YabValue::Special(SpecialKey::Up)) => "\u{2191}".to_string(), // ↑
        Some(YabValue::Special(SpecialKey::Down)) => "\u{2193}".to_string(), // ↓
        Some(YabValue::Special(SpecialKey::Left)) => "\u{2190}".to_string(), // ←
        Some(YabValue::Special(SpecialKey::Right)) => "\u{2192}".to_string(), // →
        Some(YabValue::Special(SpecialKey::Home)) => "HOME".to_string(),
        Some(YabValue::Special(SpecialKey::End)) => "END".to_string(),
        Some(YabValue::Special(SpecialKey::PageUp)) => "PgUp".to_string(),
        Some(YabValue::Special(SpecialKey::PageDown)) => "PgDn".to_string(),
        Some(YabValue::Vk(vk)) => format!("V{:X}", vk.0),
        // ADR-115決定9(a): CtrlChordはVK、MacroRef/InlineSequenceはrawを
        // そのまま表示する。Sequenceは(resolve_keystroke_syntax後の
        // プレビュー専用コピーにしか現れないため)Noneと同じ表示にする。
        Some(YabValue::CtrlChord { vk, .. }) => format!("Ctrl+{:X}", vk.0),
        Some(YabValue::MacroRef(name)) => format!("@{name}"),
        Some(YabValue::InlineSequence { raw, .. }) => raw.clone(),
        Some(YabValue::Sequence(_) | YabValue::None) | None => "\u{2014}".to_string(), // —
    }
}

const fn cell_color(value: Option<&YabValue>) -> egui::Color32 {
    match value {
        Some(YabValue::Romaji { .. }) => egui::Color32::from_rgb(255, 255, 255),
        Some(YabValue::Literal(_)) => egui::Color32::from_rgb(210, 230, 255),
        Some(YabValue::Special(_)) => egui::Color32::from_rgb(210, 255, 220),
        Some(YabValue::KeySequence(_)) => egui::Color32::from_rgb(200, 235, 255),
        Some(YabValue::Vk(_)) => egui::Color32::from_rgb(255, 225, 200),
        // ADR-115: 打鍵列系は薄紫で統一し、既存カラーパレットと区別する。
        Some(
            YabValue::CtrlChord { .. } | YabValue::InlineSequence { .. } | YabValue::MacroRef(_),
        ) => egui::Color32::from_rgb(230, 210, 255),
        Some(YabValue::Sequence(_) | YabValue::None) | None => {
            egui::Color32::from_rgb(220, 220, 220)
        }
    }
}

/// セルの位置に依存しない、値そのものの説明文字列。
fn value_description(value: Option<&YabValue>) -> String {
    match value {
        Some(YabValue::Romaji { romaji, kana }) => {
            let kana_str = kana.map_or_else(
                || "なし".to_string(),
                |c| {
                    let mut s = String::new();
                    s.push(c);
                    s
                },
            );
            format!("ローマ字: {romaji}  かな: {kana_str}")
        }
        Some(YabValue::Literal(s)) => format!("リテラル: {s}"),
        Some(YabValue::KeySequence(s)) => format!("キーシーケンス: {s}"),
        Some(YabValue::Special(sk)) => format!("特殊キー: {sk:?}"),
        Some(YabValue::Vk(vk)) => format!("仮想キーコード: 0x{:X}", vk.0),
        Some(YabValue::CtrlChord { vk, .. }) => format!("Ctrl+VK: 0x{:X}", vk.0),
        Some(YabValue::InlineSequence { raw, .. }) => format!("打鍵列: {raw}"),
        Some(YabValue::MacroRef(name)) => format!("打鍵列マクロ参照: @{name}"),
        Some(YabValue::Sequence(_) | YabValue::None) | None => "割り当てなし".to_string(),
    }
}

fn cell_tooltip(value: Option<&YabValue>, pos: PhysicalPos) -> String {
    format!("({}, {})  {}", pos.row, pos.col, value_description(value))
}

/// `.yab` ファイルを読み込みパースする。パースには影響しない軽量チェック
/// （`awase::yab::lint`）の結果も併せて返す——タイプミス（例: クォートの
/// 片方だけ書き忘れ）はパース自体には失敗せず無警告でリテラルとして
/// 受理されてしまうため（report `01M13EACMQ7D2VETW75N0BTZ9C`）、読み込み時に
/// ステータス表示で気づけるようにする。
fn load_yab_layout(
    path: &Path,
    model: awase::scanmap::KeyboardModel,
) -> Result<(YabLayout, Vec<String>), String> {
    let content = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // NOTE: ここは意図的に `resolve_keystroke_syntax` を通さない。この関数が返す
    // `YabLayout` は GUI 編集の作業コピーであると同時に `layout_write_to_path` が
    // そのまま `serialize()` して .yab へ書き戻す対象そのもの。一度 resolve すると
    // `CtrlChord`/`InlineSequence`/`MacroRef` が `Literal`/`Sequence` に置き換わり、
    // 元のセル生テキストが失われた状態で保存されてしまう（`Sequence` は
    // `serialize()` が `無` を返す設計のため、キルスイッチ on で保存すると打鍵列
    // セルが丸ごと消える。off でも `raw` の一部だけが残る形で壊れる）。実装直後の
    // Opus実装後レビューでこの resolve 呼び出しを一度追加したところ、まさにこの
    // 破壊的な保存回帰が3系統のレビュー観点から独立に指摘されたため差し戻した
    // （経緯は `docs/known-bugs.md` FEATURE-115 参照）。GUI プレビューがキルスイッチ
    // off 時の実際の送信内容と食い違う点（新構文セルがそのまま表示される）は
    // 非破壊的な既知の制約として残す。
    let layout = YabLayout::parse(&content, model)
        .map(YabLayout::resolve_kana)
        .map_err(|e| format!("パース失敗: {e}"))?;
    // パース成功後にのみ lint する（失敗時に計算を無駄にしない）。
    let lint_warnings = awase::yab::lint(&content);
    Ok((layout, lint_warnings))
}

/// `load_yab_layout` の警告を読み込み/保存メッセージに付記する。
fn append_lint_warnings(status: String, lint_warnings: &[String]) -> String {
    if lint_warnings.is_empty() {
        status
    } else {
        format!("{status}（警告: {}）", lint_warnings.join("; "))
    }
}

fn empty_yab_layout() -> YabLayout {
    YabLayout {
        name: "untitled".to_string(),
        normal: YabFace::new(),
        left_thumb: YabFace::new(),
        right_thumb: YabFace::new(),
        shift: YabFace::new(),
        left_thumb_shift: YabFace::new(),
        right_thumb_shift: YabFace::new(),
    }
}

// ── Utility functions ──

/// config.toml のパスを解決する。
///
/// `crates/awase-windows/src/app/mod.rs::find_config_path()` と**同じ優先順位**
/// （コマンドライン引数 → `resolve_relative_to_exe`）で解決すること。ここが
/// ズレていると、`awase.exe` を明示パス引数付きショートカット等で起動している
/// 場合に、awase-settings.exe が別の（自動解決された）config.toml を編集して
/// しまい、「設定画面で保存しても awase.exe に反映されない」という実機バグの
/// 原因になる（2026-07-19 に実際に発生し確認済み）。
fn find_config_path() -> std::path::PathBuf {
    cli_arg_config_path().unwrap_or_else(|| awase::paths::resolve_relative_to_exe("config.toml"))
}

/// CLI引数でconfigパスが明示されていればそれを返す（`--flag`/`--flag value`
/// 形式はスキップ）。`ensure_default_config_exists`を呼んでよいかどうかの
/// 判定（ADR-178 決定2、CLI指定時は自己修復しない）に`find_config_path`とは
/// 独立して使う——`find_config_path`自体は`update_check.rs`やテストコード
/// からも呼ばれるため、そちらに自己修復を仕込むと意図しない箇所で発火する。
fn cli_arg_config_path() -> Option<std::path::PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg.starts_with("--") {
            let _ = args.next(); // value をスキップ
            continue;
        }
        return Some(std::path::PathBuf::from(arg));
    }
    None
}

/// 開発ビルドかどうかを判定する（ADR-178 決定2）。実体は
/// `awase::paths::is_dev_build()`（`resolve_relative_to_exe`のワークスペース
/// ルート解決と同じ判定基準を共有する、ADR-178 v14 opusレビューM6対応
/// ——旧実装は`crates/awase-windows/src/app/mod.rs::is_dev_build`との2クレート
/// 重複だった）。
fn is_dev_build() -> bool {
    awase::paths::is_dev_build()
}

/// `config.toml`が実行ファイルの隣に無ければ、埋め込み既定値から生成する
/// （ADR-178 決定2）。
/// `current_exe()`の親ディレクトリ。開発ビルドではないことを呼び出し元が
/// 保証していること（`is_dev_build()`）。
fn exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
}

fn ensure_default_config_exists() {
    if is_dev_build() {
        return;
    }
    let Some(exe_dir) = exe_dir() else {
        return;
    };
    let config_path = exe_dir.join("config.toml");
    if let Err(e) = awase::config::ensure_config_exists(&config_path) {
        tracing::warn!("Failed to create default config.toml: {e}");
    }
}

/// `layouts_dir` を解決する。実行ファイル隣・`cargo run` 時のワークスペース
/// ルートのどちらでも動くよう、`awase::paths` の共通ロジックに委ねる（かつては
/// ここに exe 隣のみを見る独自ロジックがあり、`target` 配下から起動した際に
/// ワークスペースルート直下の `layout/` を見つけられなかった）。
fn resolve_layouts_dir(layouts_dir: &str) -> std::path::PathBuf {
    awase::paths::resolve_relative_to_exe(layouts_dir)
}

/// `layouts_dir_raw`（`config.general.layouts_dir`の生文字列）に有効な
/// `.yab`が1本も無ければ、同梱6ファイルを埋め込み既定値から生成する
/// （ADR-178 決定2）。生成先は`exe_dir.join(layouts_dir_raw)`に固定し、
/// `resolve_layouts_dir()`（＝`resolve_relative_to_exe`）の結果を使わない
/// ——exe隣に存在しない場合はCWD相対の裸パスへフォールバックするため、
/// 生成前に呼ぶと生成先がCWD相対になってしまう（`crates/awase-windows/src/app/mod.rs::ensure_default_layouts_exist`
/// で2026-09-17の実機検証により確認した実害と同型）。呼び出し元はこの
/// 関数の**後**で`resolve_layouts_dir`を呼んで読み取り先を解決すること。
fn ensure_default_layouts_exist(layouts_dir_raw: &str) {
    if is_dev_build() {
        return;
    }
    let Some(exe_dir) = exe_dir() else {
        return;
    };
    let target_dir = exe_dir.join(layouts_dir_raw);
    if let Err(e) = awase::config::ensure_layouts_exist(&target_dir) {
        tracing::warn!("Failed to create default layout files: {e}");
    }
    // BUG-236: 過去の同梱配列(無シフト右下が '／')は、出力が変わらないよう '・' に揃える。
    for (path, result) in awase::config::migrate_bundled_layouts_bug236(&target_dir) {
        match result {
            Ok(()) => tracing::info!(
                "[layout] BUG-236: 過去の同梱配列の無シフト右下を '・' に書き換えた: {}",
                path.display()
            ),
            Err(e) => tracing::warn!(
                "[layout] BUG-236: 過去の同梱配列の書き換えに失敗: {}: {e}",
                path.display()
            ),
        }
    }
}

/// `dir` 内の全 `.yab` を読込失敗（UTF-8デコード失敗含む）と
/// `yab::lint()` 警告について診断する（ADR-116 決定3）。
///
/// `awase-windows` 側の `LayoutEntry::scan_all` と同じ「read + lint のみ、
/// `YabLayout::parse` は呼ばない」原則を踏む。パースまで行うと、同梱の
/// JIS用レイアウトが `keyboard_model = "us"` 環境で列数上限超過により
/// 恒久的に警告される（US配列ユーザーには対処しようがない誤警告になる）。
/// `scan_layout_names`（ファイル名一覧のみ返す既存関数）を拡張せず専用の
/// 小さいループにしているのは、共有を狙って抽象化すると
/// `LayoutEntry::scan_all` とほぼ同じロジックの再発明になるため
/// （ADR-116 r1のレビューで指摘された過剰設計と同型）。
fn scan_yab_files_for_diagnostics(dir: &std::path::Path) -> Vec<String> {
    let mut diagnostics = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            // /code-review指摘: 以前は無言で空リストを返していた。
            // `layouts_dir` の打ち間違いは最も起きやすい設定ミスの1つで、
            // awase.exe 側（LayoutEntry::scan_all）は同じ状況で
            // 「レイアウトディレクトリが見つかりません」と警告している
            // （bootstrap.rs:710-716）のに、直しに行く設定画面だけが沈黙する
            // のはADR-116の出発点だったBUG-104と同型の無言フォールバック。
            diagnostics.push(format!(
                "レイアウトディレクトリが見つかりません: {}: {e}",
                dir.display()
            ));
            return diagnostics;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "yab") {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                // 1セルごとに1件積むと、崩れたファイル1つで診断リストが
                // 数十行に膨れ上がる（1ファイルにつき1件へ集約、
                // scan_all 側の同種修正と対称）。
                let lint_warnings = awase::yab::lint(&content);
                if !lint_warnings.is_empty() {
                    diagnostics.push(format!("{}: {}", path.display(), lint_warnings.join(" / ")));
                }
            }
            Err(e) => {
                diagnostics.push(format!("レイアウト読込失敗: {}: {e}", path.display()));
            }
        }
    }
    // /code-review指摘: read_dir の返す順はファイルシステム依存で
    // 実行のたび変わりうる。scan_layout_names（同じ layouts_dir を走査する
    // 既存関数）も名前でソートしているため、これに揃える。
    diagnostics.sort();
    diagnostics
}

#[cfg(test)]
mod scan_yab_files_for_diagnostics_tests {
    use super::scan_yab_files_for_diagnostics;

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "awase_test_scan_yab_diag_{label}_{}_{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_directory_reports_a_warning_not_silence() {
        // /code-review指摘: 以前は read_dir 失敗時に無言で空 Vec を返しており、
        // layouts_dir の打ち間違いという最も起きやすい設定ミスに対して
        // 設定画面だけが沈黙していた。
        let dir = std::env::temp_dir().join("awase_test_scan_yab_diag_does_not_exist_ever");
        let _ = std::fs::remove_dir_all(&dir);
        let diagnostics = scan_yab_files_for_diagnostics(&dir);
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("レイアウトディレクトリが見つかりません"));
    }

    #[test]
    fn empty_directory_reports_nothing() {
        let dir = unique_temp_dir("empty");
        assert!(scan_yab_files_for_diagnostics(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_file_reports_one_warning() {
        // 非UTF-8バイト列 = read_to_string が失敗するケース（BUG-104の
        // トリガーそのもの）。
        let dir = unique_temp_dir("unreadable");
        std::fs::write(dir.join("broken.yab"), [0xFF, 0xFE, 0x00, 0x81]).unwrap();
        let diagnostics = scan_yab_files_for_diagnostics(&dir);
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].contains("レイアウト読込失敗"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quote_corrupted_cells_collapse_into_one_entry_per_file() {
        // BUG-95のクォート崩れ再現。複数セルが崩れていても診断リストの
        // 1エントリに集約されること（/code-review指摘: 1セルごとに1件だと
        // 崩れたファイル1つで診断リストが数十行に膨れ上がる）。
        let dir = unique_temp_dir("lint");
        std::fs::write(
            dir.join("broken.yab"),
            "[ローマ字シフト無し]\n'あ,'い,ｕ,ｅ,ｏ\n",
        )
        .unwrap();
        let diagnostics = scan_yab_files_for_diagnostics(&dir);
        assert_eq!(
            diagnostics.len(),
            1,
            "expected one aggregated entry: {diagnostics:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_file_reports_nothing() {
        let dir = unique_temp_dir("clean");
        std::fs::write(
            dir.join("ok.yab"),
            "[ローマ字シフト無し]\nｋａ,ｔａ,ｋｏ,ｓａ,ｒａ\n",
        )
        .unwrap();
        assert!(scan_yab_files_for_diagnostics(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_yab_files_are_ignored() {
        let dir = unique_temp_dir("ignore");
        std::fs::write(dir.join("readme.txt"), "not a layout").unwrap();
        assert!(scan_yab_files_for_diagnostics(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn scan_layout_names(layouts_dir: &str) -> Vec<String> {
    let dir = resolve_layouts_dir(layouts_dir);
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(stem) = path
                .extension()
                .filter(|ext| *ext == "yab")
                .and_then(|_| path.file_stem())
            {
                names.push(stem.to_string_lossy().to_string());
            }
        }
    }
    names.sort();
    names
}

fn default_config() -> awase::config::AppConfig {
    toml::from_str("[general]").unwrap()
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in &[
        "C:\\Windows\\Fonts\\meiryo.ttc",
        "C:\\Windows\\Fonts\\msgothic.ttc",
        "C:\\Windows\\Fonts\\YuGothR.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    ] {
        if let Ok(font_data) = std::fs::read(path) {
            fonts.font_data.insert(
                "japanese".into(),
                egui::FontData::from_owned(font_data).into(),
            );
            fonts
                .families
                .get_mut(&egui::FontFamily::Proportional)
                .unwrap()
                .insert(0, "japanese".into());
            fonts
                .families
                .get_mut(&egui::FontFamily::Monospace)
                .unwrap()
                .insert(0, "japanese".into());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn send_reload_config_message() {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
        use windows::core::w;
        unsafe {
            // クラス名は crates/awase-windows/src/tray.rs の
            // `WINDOW_CLASS_NAME` = "awase_tray_window" と必ず一致させること。
            // 以前ここは "awase_msg_window" という存在しないクラス名を探しており、
            // FindWindowW が常に失敗 → 適用ボタンを押しても awase.exe に一切
            // 通知が届かない（無言で失敗する）というバグがあった
            // （2026-07-19 実機で確認・修正）。awase-settings は awase-windows を
            // 依存に持たないため定数を共有できず、文字列直書きで揃えている。
            let hwnd = FindWindowW(w!("awase_tray_window"), None);
            if let Ok(hwnd) = hwnd {
                let msg = windows::Win32::Foundation::WPARAM(0);
                let lparam = windows::Win32::Foundation::LPARAM(0);
                let _ = PostMessageW(hwnd, WM_RELOAD_CONFIG, msg, lparam);
            } else {
                tracing::warn!(
                    "設定リロード通知の送信先ウィンドウ (awase_tray_window) が見つかりません。\
                     awase.exe が起動していないか、権限レベルが異なる可能性があります。"
                );
            }
        }
    }
}

#[cfg(test)]
mod layout_tab_repro {
    use super::{
        AUTO_DETECT_PRESETS, CLIPBOARD_HISTORY_LEN, Face, KanaTable, LayoutDiscardAction,
        NewComboBuf, PhysicalPos, SPECIAL_KEYS, SettingsApp, Tab, ValueKind, YabValue,
        apply_adr192_recommended_replacement, apply_auto_detect_preset, apps_to_text,
        auto_detect_details, auto_detect_preset_index, auto_detect_section, empty_yab_layout,
        evidence_levels_shown, find_config_path, has_adr192_warning_context,
        indicator_evidence_section, load_yab_layout, resolve_layouts_dir, text_to_apps,
        undo_adr192_recommended_replacement,
    };

    fn test_settings_app(config: awase::config::AppConfig) -> SettingsApp {
        let layout_path =
            resolve_layouts_dir(&config.general.layouts_dir).join(&config.general.default_layout);
        let (layout, layout_loaded_ok) =
            load_yab_layout(&layout_path, config.general.keyboard_model).map_or_else(
                |_| (empty_yab_layout(), false),
                |(ly, _lint_warnings)| (ly, true),
            );
        let config_loaded_model = config.general.keyboard_model;
        SettingsApp {
            base: config.clone(),
            config,
            config_path: std::path::PathBuf::from("config.toml"),
            config_load_state: awase::config::ConfigLoadState::Loaded,
            show_dangerous_save_confirm: false,
            status: String::new(),
            active_tab: Tab::Layout,
            available_layouts: Vec::new(),
            new_engine_on: NewComboBuf::default(),
            new_engine_off: NewComboBuf::default(),
            new_ime_on: NewComboBuf::default(),
            new_ime_off: NewComboBuf::default(),
            new_ime_toggle: NewComboBuf::default(),
            new_keymap_app: String::new(),
            new_keymap_from_ctrl: false,
            new_keymap_from_shift: false,
            new_keymap_from_main: String::new(),
            new_keymap_to_main: String::new(),
            new_keymap_ime_off: false,
            capturing: None,
            new_disable_app: String::new(),
            layout_file_path_buf: layout_path.display().to_string(),
            layout_file_path: Some(layout_path),
            layout,
            layout_current_face: Face::Normal,
            layout_selected_pos: None,
            layout_clipboard_history: Vec::new(),
            layout_edit_kind: ValueKind::None,
            layout_edit_value: String::new(),
            layout_edit_special_idx: 0,
            layout_edit_origin: None,
            layout_edit_origin_is_sequence: false,
            layout_edit_last_seen: None,
            ime_composing: false,
            ime_event_this_frame: false,
            kana_table: KanaTable::build(),
            layout_modified: false,
            layout_status: String::new(),
            layout_loaded: true,
            layout_loaded_ok,
            layout_loaded_model: layout_loaded_ok.then_some(config_loaded_model),
            layout_pending_open: None,
            layout_pending_save_as: None,
            pending_layout_discard: None,
            show_cancel_layout_confirm: false,
            pending_status_notes: Vec::new(),
            config_loaded_model,
            pending_save: None,
            scancode_map_view: None,
            scancode_map_last_message: None,
            scancode_apply_confirm: None,
            scancode_restart_pending: false,
            scancode_restart_confirm: false,
            scancode_close_confirm: false,
            startup_diagnostics: Vec::new(),
            auto_start_registered: false,
            adr192_warning_context: false,
            adr192_replacement_undo: None,
            adr192_replacement_preview: None,
            keymap_learn_rx: None,
            keymap_learn_progress: None,
            keymap_learn_finished: false,
            keymap_learn_status: None,
            keymap_learn_child: None,
            keymap_learn_stderr_handle: None,
            keymap_learn_mode: crate::keymap_learn_launcher::LearnMode::Learn,
            keymap_table_state: None,
            keymap_env_probe: crate::keymap_learn_status::EnvProbe::new(
                std::time::SystemTime::now(),
            ),
        }
    }

    /// `SettingsApp::tab_layout` を丸ごと（ツールバー行のボタン・凡例・グリッド・
    /// セル選択後の編集パネル込みで）GPU/ウィンドウ無しで実行し、実機で
    /// 「プレビュー押したら無言のまま強制終了」した現象と同じコードパスを再現
    /// する（egui::Grid の panic 修正が有効であることの回帰テスト）。
    #[test]
    fn full_tab_layout_render_with_real_config_does_not_panic() {
        let config_path = find_config_path();
        let config = awase::config::AppConfig::load(&config_path).unwrap_or_else(|e| {
            panic!(
                "テスト前提: {} の読み込みに失敗した: {e}",
                config_path.display()
            )
        });
        assert_eq!(
            config.general.layouts_dir, "layout",
            "テストがリポジトリ実物の config.toml を読めていない可能性"
        );

        let mut app = test_settings_app(config);
        assert!(
            app.layout_file_path.is_some(),
            "実際の layout/nicola.yab のロードに失敗した"
        );

        let ctx = eframe::egui::Context::default();
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_layout(ui);
            });
        });

        // セルを選択した状態（編集パネル描画）も再現する。
        app.select_layout_cell(PhysicalPos::new(0, 0));
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_layout(ui);
            });
        });
    }

    /// `tab_keys`（無変換/変換の条件付き indent ブロックと「awase → IME
    /// ON/OFFキー」を含む、折りたたみ「上級者向け設定」小見出しは2026-08-15に
    /// 撤去済み——2026-08-26に`Tab::Advanced`タブへ付けた同名ラベルとは無関係の、
    /// `tab_keys`内の別機能）
    /// がパニックしないことを固定する
    /// （`full_tab_layout_render_with_real_config_does_not_panic` と同じ
    /// パターン）。無変換/変換を親指キーへ割り当て、`tab_keys` 内の条件付き
    /// indent ブロック（無変換/変換オプション）も一通り描画させる。
    #[test]
    fn full_tab_keys_render_does_not_panic() {
        let config_path = find_config_path();
        let mut config = awase::config::AppConfig::load(&config_path).unwrap_or_else(|e| {
            panic!(
                "テスト前提: {} の読み込みに失敗した: {e}",
                config_path.display()
            )
        });
        config.general.left_thumb_key = "無変換".to_string();
        config.general.right_thumb_key = "変換".to_string();

        let mut app = test_settings_app(config);

        let ctx = eframe::egui::Context::default();
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_keys(ui);
            });
        });
    }

    #[test]
    fn adr192_warning_flag_and_undo_control_replacement_ui_visibility() {
        let args = vec![
            "awase-settings".to_owned(),
            "--adr192-mode-key-warning".to_owned(),
        ];
        assert!(has_adr192_warning_context(&args));
        assert!(!has_adr192_warning_context(&["awase-settings".to_owned()]));

        let mut app = test_settings_app(awase::config::AppConfig::default());
        assert!(!app.adr192_replacement_controls_visible());
        app.adr192_warning_context = true;
        assert!(app.adr192_replacement_controls_visible());
        app.adr192_warning_context = false;
        app.adr192_replacement_undo = Some(apply_adr192_recommended_replacement(&mut app.config));
        assert!(app.adr192_replacement_controls_visible());
    }

    #[test]
    fn adr192_replacement_ui_renders_with_and_without_warning_context() {
        let mut app = test_settings_app(awase::config::AppConfig::default());
        let ctx = eframe::egui::Context::default();
        for warning_context in [false, true] {
            app.adr192_warning_context = warning_context;
            let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| {
                    app.tab_keys(ui);
                });
            });
        }
    }

    #[test]
    fn apps_text_round_trips_and_accepts_mixed_separators() {
        assert_eq!(apps_to_text(&[]), "");
        assert_eq!(
            apps_to_text(&["taro.exe".to_string(), "chrome.exe".to_string()]),
            "taro.exe, chrome.exe"
        );
        assert_eq!(
            text_to_apps("taro.exe, chrome.exe  wezterm.exe、 code.exe\n"),
            vec!["taro.exe", "chrome.exe", "wezterm.exe", "code.exe"]
        );
        assert!(text_to_apps("  ,  ").is_empty());
    }

    #[test]
    fn auto_detect_presets_are_unique_and_round_trip() {
        use awase::config::AutoDetectConfig;
        // 選択肢は (mode, scope) が重ならず、選ぶと設定がその選択肢に当たる（カスタムにならない）。
        for (i, (mode, scope, _, _)) in AUTO_DETECT_PRESETS.iter().enumerate() {
            assert_eq!(
                AUTO_DETECT_PRESETS
                    .iter()
                    .filter(|(m, s, _, _)| m == mode && s == scope)
                    .count(),
                1,
                "{mode:?}/{scope:?} は選択肢に 1 回だけ出す"
            );
            let mut cfg = AutoDetectConfig::default();
            apply_auto_detect_preset(&mut cfg, i);
            assert_eq!(auto_detect_preset_index(&cfg), Some(i));
        }
        assert!(
            AUTO_DETECT_PRESETS.len() <= 5,
            "選択肢は 5 つまで（所有者判断）"
        );
    }

    #[test]
    fn auto_detect_default_is_the_observe_preset() {
        let cfg = awase::config::AutoDetectConfig::default();
        let i = auto_detect_preset_index(&cfg).expect("既定は選択肢のどれかに当たる");
        assert_eq!(
            AUTO_DETECT_PRESETS[i].0,
            awase::config::AutoDetectMode::Observe
        );
    }

    #[test]
    fn auto_detect_combination_outside_the_presets_is_custom_and_selecting_keeps_numbers() {
        use awase::config::{AutoDetectMode, AutoDetectScope};
        // config.toml に手書きした ime_on_eisu + unobserved（画面の選択肢から外した組み合わせ）は選択肢に無い = カスタム。
        let mut cfg = awase::config::AutoDetectConfig {
            mode: AutoDetectMode::ImeOnEisu,
            scope: AutoDetectScope::Unobserved,
            idle_ms: 9000,
            ..awase::config::AutoDetectConfig::default()
        };
        assert_eq!(auto_detect_preset_index(&cfg), None);
        // 選択肢を選んでも、数値・アプリの指定は変えない（mode と scope だけを書き換える）。
        apply_auto_detect_preset(&mut cfg, 1);
        assert_eq!(cfg.mode, AutoDetectMode::Observe);
        assert_eq!(cfg.idle_ms, 9000);
    }

    #[test]
    fn auto_detect_section_renders_in_every_mode_and_scope_without_panicking() {
        use awase::config::{AutoDetectMode, AutoDetectScope};
        for mode in [
            AutoDetectMode::Off,
            AutoDetectMode::Observe,
            AutoDetectMode::ImeOn,
            AutoDetectMode::ImeOnEisu,
        ] {
            for scope in [AutoDetectScope::Unobserved, AutoDetectScope::All] {
                let mut cfg = awase::config::AutoDetectConfig {
                    mode,
                    scope,
                    include_apps: vec!["taro.exe".to_string()],
                    ..awase::config::AutoDetectConfig::default()
                };
                let ctx = eframe::egui::Context::default();
                let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
                    eframe::egui::CentralPanel::default().show(ctx, |ui| {
                        auto_detect_section(ui, &mut cfg);
                        // 折りたたみの中身は既定で閉じているので、直接も描画して確かめる。
                        auto_detect_details(ui, &mut cfg);
                    });
                });
            }
        }
    }

    #[test]
    fn indicator_evidence_section_hides_levels_above_the_ui_max_and_keeps_the_saved_value() {
        use awase::config::{EvidenceLevel, IndicatorEvidenceConfig};
        use awase_windows::indicator_evidence::EvidenceSource;
        // 字形は off/observe の 2 段階だけ見せる（belief への配線は別 ADR。ADR-273）。
        assert_eq!(
            evidence_levels_shown(EvidenceSource::Glyph),
            vec![EvidenceLevel::Off, EvidenceLevel::Observe]
        );
        // 上限を超える設定値（all）は、描画しても書き換えない。
        let mut cfg = IndicatorEvidenceConfig {
            glyph: EvidenceLevel::All,
            ..IndicatorEvidenceConfig::default()
        };
        let ctx = eframe::egui::Context::default();
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                indicator_evidence_section(ui, &mut cfg);
            });
        });
        assert_eq!(cfg.glyph, EvidenceLevel::All);
    }

    /// `tab_basic`/`tab_keymap`/`tab_disable_apps`/
    /// `tab_advanced` がパニックしないことを固定する（2026-08-15、ホバー
    /// ヒント拡充で全タブに手を入れたため追加。`tab_disable_apps` は
    /// 2026-08-26 BUG-90 で追加。
    /// `full_tab_layout_render_with_real_config_does_not_panic` と同じ
    /// パターン）。`tab_keymap`は既存ルールが無いと空一覧の分岐しか通らない
    /// ため、ダミーの `KeymapRule` を1件足して非空分岐（`main_key_combo`/
    /// `main_key_combo_to` を含む行）も描画させる。
    #[test]
    fn remaining_tabs_render_does_not_panic() {
        let config_path = find_config_path();
        let mut config = awase::config::AppConfig::load(&config_path).unwrap_or_else(|e| {
            panic!(
                "テスト前提: {} の読み込みに失敗した: {e}",
                config_path.display()
            )
        });
        config.keymaps.push(awase::config::KeymapRule {
            app: Some("vim.exe".to_string()),
            from: "Ctrl+I".to_string(),
            // 2ステップにして、ADR-130 の複数ステップ to UI（各ステップの
            // ドロップダウン・⌨・x、末尾の「＋」）が実際にレンダリングされる
            // ことをこのスモークテストで確認する（ベストプラクティス
            // レビュー指摘: 単一ステップだけでは "+" ボタンの経路が未検証）。
            to: vec!["VK_F7".to_string(), "VK_F8".to_string()],
            ime: None,
        });
        config.post_bypass.push(awase::config::PostBypassRule {
            key: "Ctrl+B".to_string(),
            process: String::new(),
            class: String::new(),
        });

        let mut app = test_settings_app(config);

        let ctx = eframe::egui::Context::default();
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_basic(ui);
            });
        });
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_keymap(ui);
            });
        });
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_disable_apps(ui);
            });
        });
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| {
                app.tab_advanced(ui);
            });
        });
    }

    #[test]
    fn apply_layout_edit_rejects_non_jis_keystroke() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);
        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "あ".to_string();
        app.apply_layout_edit();
        assert!(
            !app.layout_modified,
            "JIS キーボードに存在しない文字が適用されてしまった"
        );
    }

    #[test]
    fn apply_layout_edit_classifies_alphabetic_as_romaji_and_symbol_as_key_sequence() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "ka".to_string();
        app.apply_layout_edit();
        assert!(matches!(
            app.layout_face(Face::Normal).get(&PhysicalPos::new(0, 0)),
            Some(YabValue::Romaji { .. })
        ));

        app.layout_selected_pos = Some(PhysicalPos::new(0, 1));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "!".to_string();
        app.apply_layout_edit();
        assert!(matches!(
            app.layout_face(Face::Normal).get(&PhysicalPos::new(0, 1)),
            Some(YabValue::KeySequence(_))
        ));
    }

    #[test]
    fn apply_layout_edit_normalizes_fullwidth_keystroke_input() {
        // IME で入力すると全角のまま打ちがちなので、入力側が半角/全角を
        // 意識しなくていいように自動変換されることを確認する。
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        // 全角ローマ字 "ｋａ" → 半角化されて "ka" → Romaji として分類される。
        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "\u{FF4B}\u{FF41}".to_string();
        app.apply_layout_edit();
        assert!(matches!(
            app.layout_face(Face::Normal).get(&PhysicalPos::new(0, 0)),
            Some(YabValue::Romaji { romaji, .. }) if romaji == "ka"
        ));

        // 全角記号 "！" → 半角化されて "!" → KeySequence として分類され、
        // JIS キーボード外の文字として拒否されない。
        app.layout_selected_pos = Some(PhysicalPos::new(0, 1));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "\u{FF01}".to_string();
        app.apply_layout_edit();
        assert!(matches!(
            app.layout_face(Face::Normal).get(&PhysicalPos::new(0, 1)),
            Some(YabValue::KeySequence(s)) if s == "!"
        ));
    }

    /// セルを編集 → 実際に `layout_write_to_path` で .yab ファイルへ保存 →
    /// 別途パースし直して値が正しく往復することを確認する。`apply_layout_edit`
    /// が正しく分類していても、`YabLayout::serialize` / `YabValue::parse` 側の
    /// 実装と噛み合っていなければファイルには正しく書き出せないため、
    /// メモリ上の分類テストとは別に実ファイル I/O を通す。
    #[test]
    fn edited_cells_round_trip_through_actual_yab_file() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        let edits = [
            (PhysicalPos::new(0, 0), ValueKind::Keystroke, "ka"),
            // 全角のまま入力しても正規化されて保存されることも兼ねて確認する。
            (PhysicalPos::new(0, 1), ValueKind::Keystroke, "\u{FF01}"), // ！→ !
            (PhysicalPos::new(0, 2), ValueKind::Literal, "\u{30fc}"),   // ー
            (PhysicalPos::new(0, 3), ValueKind::Special, ""),
        ];
        for (pos, kind, value) in edits {
            app.layout_selected_pos = Some(pos);
            app.layout_edit_kind = kind;
            app.layout_edit_value = value.to_string();
            if kind == ValueKind::Special {
                app.layout_edit_special_idx = 0; // Backspace
            }
            app.apply_layout_edit();
        }

        let tmp_dir = std::env::temp_dir();
        let path = tmp_dir.join(format!(
            "awase_settings_roundtrip_test_{}.yab",
            std::process::id()
        ));
        app.layout_write_to_path(&path, true, true).unwrap();
        assert!(!app.layout_modified, "保存後も変更ありのままになっている");

        let content = std::fs::read_to_string(&path).expect("保存したファイルを読み戻せない");
        let _ = std::fs::remove_file(&path);
        let reparsed = awase::yab::YabLayout::parse(&content, app.config.general.keyboard_model)
            .expect("保存した .yab の再パースに失敗した")
            .resolve_kana();

        assert!(
            matches!(
                reparsed.normal.get(&PhysicalPos::new(0, 0)),
                Some(YabValue::Romaji { romaji, .. }) if romaji == "ka"
            ),
            "ローマ字が正しく往復しなかった: {:?}",
            reparsed.normal.get(&PhysicalPos::new(0, 0))
        );
        assert!(
            matches!(
                reparsed.normal.get(&PhysicalPos::new(0, 1)),
                Some(YabValue::KeySequence(s)) if s == "!"
            ),
            "全角記号が正規化された上でキーシーケンスとして往復しなかった: {:?}",
            reparsed.normal.get(&PhysicalPos::new(0, 1))
        );
        assert!(
            matches!(
                reparsed.normal.get(&PhysicalPos::new(0, 2)),
                Some(YabValue::Literal(s)) if s == "\u{30fc}"
            ),
            "リテラルが正しく往復しなかった: {:?}",
            reparsed.normal.get(&PhysicalPos::new(0, 2))
        );
        assert!(
            matches!(
                reparsed.normal.get(&PhysicalPos::new(0, 3)),
                Some(YabValue::Special(awase::types::SpecialKey::Backspace))
            ),
            "特殊キーが正しく往復しなかった: {:?}",
            reparsed.normal.get(&PhysicalPos::new(0, 3))
        );
    }

    #[test]
    fn copy_then_paste_duplicates_cell_exactly_including_kana() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        // コピー元セルにローマ字を設定する（かな解決も含めて複製できるかを見る）。
        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "ka".to_string();
        app.apply_layout_edit();
        let original = app
            .layout_face(Face::Normal)
            .get(&PhysicalPos::new(0, 0))
            .cloned();

        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.copy_layout_cell();
        assert_eq!(app.layout_clipboard_history.first().cloned(), original);

        // 貼り付けは面をまたいでも動く。
        app.layout_current_face = Face::LeftThumb;
        app.layout_selected_pos = Some(PhysicalPos::new(1, 2));
        let clipped = app.layout_clipboard_history[0].clone();
        app.paste_layout_cell(clipped);

        let pasted = app
            .layout_face(Face::LeftThumb)
            .get(&PhysicalPos::new(1, 2))
            .cloned();
        assert_eq!(
            original, pasted,
            "貼り付け後の値がコピー元と完全に一致しない（かな解決結果含む）"
        );
        assert!(app.layout_modified);

        // 編集パネルの表示も貼り付け後の値に更新されている。
        assert_eq!(app.layout_edit_kind, ValueKind::Keystroke);
        assert_eq!(app.layout_edit_value, "ka");
    }

    #[test]
    fn copy_history_holds_multiple_independent_entries_most_recent_first() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        // CLIPBOARD_HISTORY_LEN 件、別々の値をコピーする。
        for i in 0..CLIPBOARD_HISTORY_LEN {
            #[expect(clippy::cast_possible_truncation)]
            let pos = PhysicalPos::new(0, i as u8);
            app.layout_selected_pos = Some(pos);
            app.layout_edit_kind = ValueKind::Special;
            // Special キーの種類を毎回変えて区別できるようにする。
            app.layout_edit_special_idx = i % SPECIAL_KEYS.len();
            app.apply_layout_edit();
            app.copy_layout_cell();
        }

        // 履歴は最大件数ぶん、最後にコピーしたものが先頭に来る（全件の並びを検証）。
        assert_eq!(app.layout_clipboard_history.len(), CLIPBOARD_HISTORY_LEN);
        for (history_idx, entry) in app.layout_clipboard_history.iter().enumerate() {
            // i=CLIPBOARD_HISTORY_LEN-1 が最後にコピーされたので history[0] に来る
            // → history_idx と i は逆順で対応する。
            let expected_i = CLIPBOARD_HISTORY_LEN - 1 - history_idx;
            let expected = SPECIAL_KEYS[expected_i % SPECIAL_KEYS.len()].0;
            assert!(
                matches!(entry, YabValue::Special(sk) if *sk == expected),
                "history[{history_idx}] が想定と異なる: {entry:?}"
            );
        }

        // 履歴の2番目の項目を貼り付けると、その値だけが使われる。
        let second = app.layout_clipboard_history[1].clone();
        app.layout_selected_pos = Some(PhysicalPos::new(3, 0));
        app.paste_layout_cell(second.clone());
        assert_eq!(
            app.layout_face(Face::Normal)
                .get(&PhysicalPos::new(3, 0))
                .cloned(),
            Some(second)
        );
    }

    #[test]
    fn copying_same_value_again_moves_it_to_front_without_duplicating() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Special;
        app.layout_edit_special_idx = 0; // Backspace
        app.apply_layout_edit();
        app.copy_layout_cell();

        app.layout_selected_pos = Some(PhysicalPos::new(0, 1));
        app.layout_edit_kind = ValueKind::Special;
        app.layout_edit_special_idx = 1; // Escape
        app.apply_layout_edit();
        app.copy_layout_cell();

        // Backspace を再度コピーすると、重複せず先頭に移動するだけ。
        app.layout_selected_pos = Some(PhysicalPos::new(0, 0));
        app.copy_layout_cell();

        assert_eq!(app.layout_clipboard_history.len(), 2);
        assert!(matches!(
            &app.layout_clipboard_history[0],
            YabValue::Special(awase::types::SpecialKey::Backspace)
        ));
        // Escape は追い出されず2番目に残っている。
        assert!(matches!(
            &app.layout_clipboard_history[1],
            YabValue::Special(awase::types::SpecialKey::Escape)
        ));
    }

    #[test]
    fn copying_beyond_history_capacity_drops_the_oldest_entry() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);

        // CLIPBOARD_HISTORY_LEN を超える数、別々の値をコピーする
        // （SPECIAL_KEYS は5種類あり CLIPBOARD_HISTORY_LEN(4) より多いので
        // すべて別の値になる）。
        let extra = 2;
        for i in 0..(CLIPBOARD_HISTORY_LEN + extra) {
            #[expect(clippy::cast_possible_truncation)]
            let pos = PhysicalPos::new(0, i as u8);
            app.layout_selected_pos = Some(pos);
            app.layout_edit_kind = ValueKind::Special;
            app.layout_edit_special_idx = i % SPECIAL_KEYS.len();
            app.apply_layout_edit();
            app.copy_layout_cell();
        }

        assert_eq!(app.layout_clipboard_history.len(), CLIPBOARD_HISTORY_LEN);
        // 最古（i=0, i=1）は追い出され、最新 CLIPBOARD_HISTORY_LEN 件だけが残る。
        let oldest_surviving_i = extra; // i=0..extra は捨てられた
        for (history_idx, entry) in app.layout_clipboard_history.iter().enumerate() {
            let expected_i = CLIPBOARD_HISTORY_LEN + extra - 1 - history_idx;
            assert!(
                expected_i >= oldest_surviving_i,
                "捨てられたはずの古い項目が残っている: history[{history_idx}]"
            );
            let expected = SPECIAL_KEYS[expected_i % SPECIAL_KEYS.len()].0;
            assert!(
                matches!(entry, YabValue::Special(sk) if *sk == expected),
                "history[{history_idx}] が想定と異なる: {entry:?}"
            );
        }
    }

    #[test]
    fn copy_and_paste_are_noop_without_a_selected_cell() {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);
        // YabLayout は PartialEq を実装していないため、シリアライズした
        // テキストの一致で「変更されていない」ことを確認する。
        let model = app.config.general.keyboard_model;
        let serialized_before = app.layout.serialize(model);

        app.layout_selected_pos = None;
        app.copy_layout_cell();
        assert!(
            app.layout_clipboard_history.is_empty(),
            "選択セルが無いのに履歴へコピーされてしまった"
        );

        app.paste_layout_cell(YabValue::Literal("x".to_string()));
        assert_eq!(
            app.layout.serialize(model),
            serialized_before,
            "選択セルが無いのにレイアウトが変更されてしまった"
        );
        assert!(
            !app.layout_modified,
            "選択セルが無いのに modified フラグが立ってしまった"
        );
    }

    fn temp_layout_app() -> (SettingsApp, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "awase_test_settings_layout_{}_{}",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let layout_path = dir.join("test.yab");
        let layout_text = empty_yab_layout().serialize(awase::scanmap::KeyboardModel::Jis);
        std::fs::write(&layout_path, layout_text).unwrap();

        let mut config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        config.general.layouts_dir = dir.display().to_string();
        config.general.default_layout = "test.yab".to_string();
        config.general.keyboard_model = awase::scanmap::KeyboardModel::Jis;

        let mut app = test_settings_app(config);
        let config_path = dir.join("config.toml");
        app.config_path = config_path.clone();
        app.layout_load_from_path(&layout_path);
        (app, dir, config_path)
    }

    fn is_empty_cell(value: Option<&YabValue>) -> bool {
        matches!(value, None | Some(YabValue::None))
    }

    #[test]
    fn commit_pending_layout_edit_commits_text_and_kind_changes() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let ctx = eframe::egui::Context::default();
        let pos = PhysicalPos::new(0, 0);

        app.select_layout_cell(pos);
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "ka".to_string();
        app.commit_pending_layout_edit(&ctx);
        assert!(matches!(
            app.layout_face(Face::Normal).get(&pos),
            Some(YabValue::Romaji { romaji, .. }) if romaji == "ka"
        ));

        app.layout_edit_kind = ValueKind::Literal;
        app.commit_pending_layout_edit(&ctx);
        assert!(matches!(
            app.layout_face(Face::Normal).get(&pos),
            Some(YabValue::Literal(s)) if s == "ka"
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_pending_layout_edit_skips_sequence_cells_even_if_kind_changes() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let ctx = eframe::egui::Context::default();
        let pos = PhysicalPos::new(0, 0);
        let original = YabValue::MacroRef("macro1".to_string());
        app.layout_face_mut(Face::Normal)
            .insert(pos, original.clone());

        app.select_layout_cell(pos);
        app.layout_edit_kind = ValueKind::Keystroke;
        app.commit_pending_layout_edit(&ctx);

        assert_eq!(app.layout_face(Face::Normal).get(&pos), Some(&original));
        assert!(!app.layout_modified);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_pending_layout_edit_skips_none_special_and_ime_frames() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let ctx = eframe::egui::Context::default();
        let pos = PhysicalPos::new(0, 0);
        app.select_layout_cell(pos);

        app.layout_edit_kind = ValueKind::Special;
        app.layout_edit_special_idx = 1;
        app.commit_pending_layout_edit(&ctx);
        assert!(is_empty_cell(app.layout_face(Face::Normal).get(&pos)));

        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "ka".to_string();
        app.ime_composing = true;
        app.commit_pending_layout_edit(&ctx);
        assert!(is_empty_cell(app.layout_face(Face::Normal).get(&pos)));

        app.ime_composing = false;
        app.ime_event_this_frame = true;
        app.commit_pending_layout_edit(&ctx);
        assert!(is_empty_cell(app.layout_face(Face::Normal).get(&pos)));

        app.ime_event_this_frame = false;
        app.commit_pending_layout_edit(&ctx);
        assert!(matches!(
            app.layout_face(Face::Normal).get(&pos),
            Some(YabValue::Romaji { romaji, .. }) if romaji == "ka"
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    // 上のテストは「commit_pending_layout_editがSpecialをコミットしない」
    // ことしか見ておらず、`ValueKind::Special`が実際にコミットされる唯一の
    // 経路（ComboBoxの`response.changed()`——egui-0.31.1のcombo_box_dynは
    // これを伝播しないため実質デッドコードだった）を一度も通していなかった。
    // これがcode-reviewで見つかったBlocker（特殊キーがGUIから設定不能）を
    // 素通りさせた直接の原因のため、独立コミット経路
    // `commit_special_key_if_changed`を専用にテストする。
    #[test]
    fn selecting_a_different_special_key_commits_and_resyncs_buffer() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let pos = PhysicalPos::new(0, 0);
        app.select_layout_cell(pos);
        app.layout_edit_kind = ValueKind::Special;
        let previous_idx = app.layout_edit_special_idx;
        let new_idx = (previous_idx + 1) % SPECIAL_KEYS.len();

        app.layout_edit_special_idx = new_idx;
        app.commit_special_key_if_changed(pos, previous_idx);

        let expected = SPECIAL_KEYS[new_idx].0;
        assert_eq!(
            app.layout_face(Face::Normal).get(&pos),
            Some(&YabValue::Special(expected))
        );
        assert!(app.layout_modified);
        // round4 R4-3: 直接コミット後もバッファ（種別・インデックス）は
        // `select_layout_cell`により新しいモデル値と再同期されている
        // ——編集パネルの表示とモデルが恒久的に食い違わない。
        assert_eq!(app.layout_edit_kind, ValueKind::Special);
        assert_eq!(app.layout_edit_special_idx, new_idx);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn selecting_the_same_special_key_index_does_not_commit() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let pos = PhysicalPos::new(0, 0);
        app.select_layout_cell(pos);
        app.layout_edit_kind = ValueKind::Special;
        let previous_idx = app.layout_edit_special_idx;

        // ラジオを「特殊キー」へ切り替えただけ（ComboBoxは未操作、
        // インデックスは前回のセルから引き継いだ値のまま）では、
        // round3 R3-2が防ごうとした「未操作のインデックスが無言で
        // コミットされる」事故を起こしてはならない。
        app.commit_special_key_if_changed(pos, previous_idx);

        assert!(is_empty_cell(app.layout_face(Face::Normal).get(&pos)));
        assert!(!app.layout_modified);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commit_pending_layout_edit_does_not_repeat_same_error_every_frame() {
        let (mut app, dir, _config_path) = temp_layout_app();
        let ctx = eframe::egui::Context::default();
        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Keystroke;
        app.layout_edit_value = "あ".to_string();

        app.commit_pending_layout_edit(&ctx);
        assert!(app.layout_status.contains("JIS キーボード"));
        app.layout_status = "別のステータス".to_string();
        app.commit_pending_layout_edit(&ctx);
        assert_eq!(app.layout_status, "別のステータス");

        app.layout_edit_value = String::new();
        app.layout_edit_origin = Some((String::new(), ValueKind::Keystroke));
        app.commit_pending_layout_edit(&ctx);
        assert!(app.layout_status.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_confirmed_writes_modified_layout_and_skips_unmodified_layout() {
        let (mut app, dir, config_path) = temp_layout_app();
        let layout_path = app.layout_file_path.clone().unwrap();
        let before = std::fs::read_to_string(&layout_path).unwrap();
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        assert_eq!(std::fs::read_to_string(&layout_path).unwrap(), before);

        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Literal;
        app.layout_edit_value = "x".to_string();
        app.commit_pending_layout_edit(&eframe::egui::Context::default());
        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        let after = std::fs::read_to_string(&layout_path).unwrap();
        assert_ne!(after, before);
        assert!(!app.layout_modified);
        assert!(app.status.contains("配列 test.yab を含む"));
        let _ = std::fs::remove_file(config_path);
        let _ = std::fs::remove_dir_all(dir);
    }

    // R5-1と同じ原則: 配列編集タブに閉じた問題（読み込み未了）は`.yab`書き込み
    // だけをスキップし、無関係な設定変更(config.toml保存)まで巻き込んで
    // 適用不能にしてはならない。
    #[test]
    fn apply_confirmed_skips_layout_write_but_still_saves_config_when_loaded_state_is_bad() {
        let (mut app, dir, config_path) = temp_layout_app();
        let layout_path = app.layout_file_path.clone().unwrap();
        let before = std::fs::read_to_string(&layout_path).unwrap();
        app.layout_modified = true;
        app.layout_loaded_ok = false;

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        assert_eq!(std::fs::read_to_string(&layout_path).unwrap(), before);
        assert!(config_path.exists());
        assert!(
            app.status
                .contains("読み込めていないため配列の変更は保存されていません")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_confirmed_guard_a_blocks_modified_layout_model_mismatch() {
        let (mut app, dir, config_path) = temp_layout_app();
        app.layout_modified = true;
        app.layout_loaded_ok = true;
        app.layout_loaded_model = Some(awase::scanmap::KeyboardModel::Jis);
        app.config.general.keyboard_model = awase::scanmap::KeyboardModel::Us;

        app.apply_confirmed();

        assert!(app.pending_save.is_none());
        assert!(app.status.contains("読み込み時と異なるキーボード配列"));
        assert!(!config_path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_confirmed_guard_b_allows_matching_default_layout_with_or_without_editor_state() {
        let (mut app, dir, config_path) = temp_layout_app();
        let us_path = dir.join("us.yab");
        std::fs::write(
            &us_path,
            empty_yab_layout().serialize(awase::scanmap::KeyboardModel::Us),
        )
        .unwrap();
        app.layout_loaded_model = Some(awase::scanmap::KeyboardModel::Jis);
        app.layout_modified = false;
        app.config.general.keyboard_model = awase::scanmap::KeyboardModel::Us;
        app.config.general.default_layout = "us.yab".to_string();

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        assert!(config_path.exists());
        assert!(app.status.contains("設定を保存しました"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_confirmed_guard_b_warns_but_saves_when_model_is_unchanged() {
        let (mut app, dir, config_path) = temp_layout_app();
        let broken_path = dir.join("broken.yab");
        std::fs::write(
            &broken_path,
            "[ローマ字シフト無し]\n\
             無,無,無,無,無,無,無,無,無,無,無,無,無,無\n\
             無,無,無,無,無,無,無,無,無,無,無,無\n\
             無,無,無,無,無,無,無,無,無,無,無,無\n\
             無,無,無,無,無,無,無,無,無,無,無\n",
        )
        .unwrap();
        app.config.general.default_layout = "broken.yab".to_string();
        app.config_loaded_model = app.config.general.keyboard_model;

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        assert!(config_path.exists());
        assert!(app.status.contains("読み込めません"));
        assert!(app.status.contains("設定を保存しました"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_confirmed_guard_b_skips_missing_default_layout() {
        let (mut app, dir, config_path) = temp_layout_app();
        app.config.general.default_layout = "missing.yab".to_string();

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        assert!(config_path.exists());
        assert!(app.status.contains("設定を保存しました"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancel_with_modified_layout_opens_three_way_confirm_and_both_reload_resyncs() {
        let (mut app, dir, config_path) = temp_layout_app();
        std::fs::write(&config_path, "[general]\n").unwrap();
        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Literal;
        app.layout_edit_value = "x".to_string();
        app.commit_pending_layout_edit(&eframe::egui::Context::default());

        app.cancel();
        assert!(app.show_cancel_layout_confirm);
        assert!(app.layout_modified);

        app.cancel_config_and_layout();
        assert!(!app.layout_modified);
        assert!(app.layout_selected_pos.is_none());
        assert!(app.layout_edit_origin.is_none());
        assert!(is_empty_cell(
            app.layout_face(Face::Normal).get(&PhysicalPos::new(0, 0))
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    // /code-review指摘（round2 R2-8と同型）: 3択キャンセル確認モーダルが
    // 開いている間に、配列破棄確認（「開く」「再読み込み」「パス欄Enter」
    // 経由）を新たに開こうとすると、2つの非ブロッキング`egui::Window`が
    // 同時に描画されてしまう。`confirm_layout_discard_or_defer`側で
    // 一元的に拒否することを検証する。
    #[test]
    fn discard_confirm_is_refused_while_cancel_confirm_is_open() {
        let (mut app, dir, _config_path) = temp_layout_app();
        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Literal;
        app.layout_edit_value = "x".to_string();
        app.commit_pending_layout_edit(&eframe::egui::Context::default());

        app.cancel();
        assert!(app.show_cancel_layout_confirm);

        let allowed = app.confirm_layout_discard_or_defer(LayoutDiscardAction::Reload);
        assert!(!allowed);
        assert!(
            app.pending_layout_discard.is_none(),
            "3択確認が開いている間は配列破棄確認を新たに開いてはならない"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    // /code-review指摘: 3択キャンセル確認モーダルが開いている間に「適用」が
    // 実行されると、確認が尋ねている変更（未保存の配列編集）をそのまま
    // 保存してしまい、確認モーダル自体を無意味にする。`apply()`が
    // それを拒否することを検証する。
    #[test]
    fn apply_is_refused_while_cancel_confirm_is_open() {
        let (mut app, dir, config_path) = temp_layout_app();
        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Literal;
        app.layout_edit_value = "x".to_string();
        app.commit_pending_layout_edit(&eframe::egui::Context::default());
        let before = std::fs::read_to_string(app.layout_file_path.clone().unwrap()).unwrap();

        app.cancel();
        assert!(app.show_cancel_layout_confirm);

        app.apply();

        assert!(app.pending_save.is_none(), "確認表示中は保存を開始しない");
        assert!(app.layout_modified, "未保存の編集はそのまま残る");
        assert_eq!(
            std::fs::read_to_string(app.layout_file_path.clone().unwrap()).unwrap(),
            before
        );
        let _ = std::fs::remove_file(&config_path);
        let _ = std::fs::remove_dir_all(dir);
    }

    // 逆方向: 配列破棄確認が開いている間に下部「キャンセル」を押しても、
    // 3択確認モーダルを重ねて開いてはならない。
    #[test]
    fn cancel_is_refused_while_discard_confirm_is_open() {
        let (mut app, dir, _config_path) = temp_layout_app();
        app.select_layout_cell(PhysicalPos::new(0, 0));
        app.layout_edit_kind = ValueKind::Literal;
        app.layout_edit_value = "x".to_string();
        app.commit_pending_layout_edit(&eframe::egui::Context::default());

        let allowed = app.confirm_layout_discard_or_defer(LayoutDiscardAction::Reload);
        assert!(!allowed);
        assert!(app.pending_layout_discard.is_some());

        app.cancel();
        assert!(
            !app.show_cancel_layout_confirm,
            "配列破棄確認が開いている間は3択確認を新たに開いてはならない"
        );
        assert!(app.pending_layout_discard.is_some(), "既存の確認は残る");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ── ADR-099 決定4b/4c: config_load_state の遷移・保存前バックアップ ──
    // GUI 起動なしのロジック単体テスト。apply()/apply_confirmed() は
    // send_reload_config_message() を呼ぶが、#[cfg(target_os = "windows")]
    // ガード済みで Linux では no-op のため直接呼んでよい。

    use awase::config::ConfigLoadState;

    /// round2 指摘 P3: `{:p}` によるスタックアドレス由来の一時パスは
    /// `--test-threads=1` 実行時に全テストが同一パスを共有しうる。
    /// テストごとに一意になるよう、プロセス内で単調増加するカウンタを
    /// 使う。
    fn unique_test_id() -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        COUNTER.fetch_add(1, Ordering::Relaxed)
    }

    fn dangerous_app() -> (SettingsApp, std::path::PathBuf) {
        let config: awase::config::AppConfig = toml::from_str("[general]").unwrap();
        let mut app = test_settings_app(config);
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_dangerous_save_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        app.config_path = config_path.clone();
        app.config_load_state = ConfigLoadState::Dangerous("broken toml".to_string());
        (app, config_path)
    }

    /// `apply_confirmed()` はバックグラウンドスレッドへ保存処理を委譲する
    /// ため（コードレビュー指摘: UI スレッドを最大200msブロックしていた
    /// 同期呼び出しを解消）、テストからは完了をポーリングして待つ。
    fn wait_for_pending_save(app: &mut SettingsApp) {
        let ctx = eframe::egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.pending_save.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "pending_save did not complete within 5s"
            );
            app.poll_pending_save(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// `apply()` は `Dangerous` の間、無条件保存せず確認モーダルを開くだけで
    /// ファイルへは書き込まない（round1 M4: 静かなデフォルト永続化を防ぐ）。
    #[test]
    fn apply_does_not_save_immediately_when_dangerous() {
        let (mut app, config_path) = dangerous_app();
        let _ = std::fs::remove_file(&config_path);

        app.apply();

        assert!(
            !config_path.exists(),
            "Dangerous 状態での apply() は確認前に保存してはならない"
        );
        assert!(app.show_dangerous_save_confirm);
        assert_eq!(
            app.config_load_state,
            ConfigLoadState::Dangerous("broken toml".to_string())
        );
    }

    /// 確認後（`apply_confirmed()`）に保存すると `config_load_state` が
    /// `Loaded` へ遷移する（round1 M4: フラグの寿命）。
    #[test]
    fn apply_confirmed_transitions_to_loaded_after_successful_save() {
        let (mut app, config_path) = dangerous_app();
        let _ = std::fs::remove_file(&config_path);

        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        let _ = std::fs::remove_file(&config_path);
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);

        assert_eq!(app.config_load_state, ConfigLoadState::Loaded);
    }

    /// Dangerous 状態での保存前に、既存ファイルが一度だけ `.bak` へ退避される
    /// こと。2回目の Dangerous な保存では既存の `.bak` を上書きしない
    /// （round1 M4 / round2 SF-3: 壊れた元ファイルのバックアップを保護する）。
    #[test]
    fn apply_confirmed_backs_up_existing_file_only_once() {
        let (mut app, config_path) = dangerous_app();
        std::fs::write(&config_path, "original broken content").unwrap();
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);

        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        let bak_after_first = std::fs::read_to_string(&bak_path).unwrap();
        assert_eq!(bak_after_first, "original broken content");

        // 2回目: config_load_state を再び Dangerous にして保存しても、
        // 既に存在する .bak は上書きされない。
        app.config_load_state = ConfigLoadState::Dangerous("still broken".to_string());
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        let bak_after_second = std::fs::read_to_string(&bak_path).unwrap();

        let _ = std::fs::remove_file(&config_path);
        let _ = std::fs::remove_file(&bak_path);

        assert_eq!(
            bak_after_second, "original broken content",
            ".bak は最初の異常発生時点のものを保持し続けるべき"
        );
    }

    /// 旧 confirm_mode（廃止済み）が config.toml に残っていても、読込時に
    /// `wait` として扱われ、警告が出て、保存後のファイルに旧値が残らないこと。
    #[test]
    fn apply_confirmed_legacy_confirm_mode_loads_as_wait_with_warning() {
        let config = awase::config::AppConfig::from_toml_str(
            "[general]\nconfirm_mode = \"two_phase\"\nspeculative_delay_ms = 30\n",
        )
        .unwrap();
        assert_eq!(
            config.general.confirm_mode,
            awase::config::ConfirmMode::Wait
        );
        let mut app = test_settings_app(config);
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_legacy_confirm_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        app.config_path = config_path.clone();
        std::fs::write(
            &config_path,
            "[general]\nconfirm_mode = \"two_phase\"\nspeculative_delay_ms = 30\n",
        )
        .unwrap();

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        let _ = std::fs::remove_file(&config_path);
        assert_eq!(
            app.config.general.confirm_mode,
            awase::config::ConfirmMode::Wait
        );
    }

    /// コードレビュー指摘 C2 の回帰テスト: バックアップへのコピーが失敗した
    /// 場合、保存を中止し元ファイルを上書きしない（安全側に倒す）。
    /// `config_path` を読み取り不可（`chmod 0o000`）にすることで
    /// `fs::copy` の読み取り側を確実に失敗させる。これは実際に C2 が
    /// 問題にした状況（`Dangerous` を招いた `PermissionDenied` が、
    /// バックアップ用の読み取りも同様に失敗させる）そのものの再現でも
    /// ある。root 実行では `chmod 0o000` でも読めてしまうため unix限定
    /// テストとし、root では意味を持たない前提を明示する。
    #[cfg(unix)]
    #[test]
    fn apply_confirmed_aborts_save_when_backup_fails() {
        use std::os::unix::fs::PermissionsExt;

        let (mut app, config_path) = dangerous_app();
        std::fs::write(&config_path, "original broken content").unwrap();
        std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);

        app.apply_confirmed();
        // バックグラウンドスレッドが 0o000 のまま `fs::copy` を試みて
        // 失敗することを確認したいので、権限を戻すのは完了待ちの後にする。
        wait_for_pending_save(&mut app);

        // 検証のため読み取り権限を戻してから内容を確認する。
        std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let content_after = std::fs::read_to_string(&config_path).unwrap();
        let bak_exists = bak_path.exists();

        let _ = std::fs::remove_file(&config_path);
        let _ = std::fs::remove_file(&bak_path);

        assert_eq!(
            content_after, "original broken content",
            "バックアップに失敗した場合、元ファイルを上書きしてはならない"
        );
        assert!(
            !bak_exists,
            "失敗したバックアップが中途半端に残ってはならない"
        );
        assert!(app.status.contains("保存失敗"));
        assert_eq!(
            app.config_load_state,
            ConfigLoadState::Dangerous("broken toml".to_string()),
            "バックアップ失敗時は Dangerous のまま維持されるべき"
        );
    }

    /// round2 指摘 P4 の回帰テスト: `Loaded`/`NotFound` のときは `.bak` を
    /// 作らない（バックアップは `Dangerous` 限定）。
    #[test]
    fn apply_does_not_create_backup_when_not_dangerous() {
        let (mut app, config_path) = dangerous_app();
        std::fs::write(&config_path, "some content").unwrap();
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);
        app.config_load_state = ConfigLoadState::Loaded;

        app.apply();
        wait_for_pending_save(&mut app);

        let bak_exists = bak_path.exists();
        let _ = std::fs::remove_file(&config_path);
        let _ = std::fs::remove_file(&bak_path);

        assert!(
            !bak_exists,
            "Loaded 状態での保存で .bak が作られてはならない"
        );
    }

    /// `Loaded` 状態（通常の保存）では、確認モーダルを経由せず保存を開始する
    /// （実際の書き込みはバックグラウンドスレッドで非同期に完了する）。
    #[test]
    fn apply_saves_immediately_when_not_dangerous() {
        let (mut app, config_path) = dangerous_app();
        let _ = std::fs::remove_file(&config_path);
        app.config_load_state = ConfigLoadState::Loaded;

        app.apply();
        wait_for_pending_save(&mut app);

        assert!(
            config_path.exists(),
            "Loaded 状態では保存が完了しているべき"
        );
        assert!(!app.show_dangerous_save_confirm);
        let _ = std::fs::remove_file(&config_path);
    }

    /// BUG-115追記（2026-09-05ユーザー報告）の回帰テスト: `keys.ime_detect`
    /// はGUIに編集ウィジェットが無いため、設定画面を開いたまま外部エディタ
    /// で`config.toml`の`[keys.ime_detect]`を書き換えても、`self.config`
    /// （起動時に読み込んだ古いスナップショット）が「適用」のたびに
    /// ファイルへ上書き保存され、外部編集が消えて見えていた
    /// （stale read-modify-write）。`apply_confirmed()`が保存直前に
    /// ディスク上の最新`ime_detect`を拾い直すことを確認する。
    #[test]
    fn apply_confirmed_preserves_externally_edited_ime_detect() {
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_ime_detect_preserve_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        // GUI起動時点の状態を模す: ime_detect.on = ["VK_F16"]。
        std::fs::write(
            &config_path,
            "[general]\n[keys.ime_detect]\non = [\"VK_F16\"]\n",
        )
        .unwrap();
        let config = awase::config::AppConfig::load(&config_path).unwrap();
        assert_eq!(config.keys.ime_detect.on, vec!["VK_F16".to_string()]);
        let mut app = test_settings_app(config);
        app.config_path = config_path.clone();
        app.config_load_state = ConfigLoadState::Loaded;

        // 設定画面を開いたまま、外部エディタでime_detectだけを書き換えた体。
        std::fs::write(
            &config_path,
            "[general]\n[keys.ime_detect]\non = [\"VK_F17\"]\n",
        )
        .unwrap();

        // GUIには他に変更が無い状態で「適用」を押す。
        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        let saved = awase::config::AppConfig::load(&config_path).unwrap();
        let _ = std::fs::remove_file(&config_path);
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);

        assert_eq!(
            saved.keys.ime_detect.on,
            vec!["VK_F17".to_string()],
            "外部エディタでの編集(VK_F17)が、GUI起動時の古いスナップショット\
             (VK_F16)で上書きされてはならない"
        );
    }

    /// /code-review指摘（PR #168）の回帰テスト: `keys.ime_detect`と同じく
    /// GUIに編集ウィジェットが無い他のフィールド（
    /// `app_overrides.input_relay_apps`/`keystroke_macro`）も、外部エディタでの手動編集が「適用」で
    /// 上書きされてはならない（上記`apply_confirmed_preserves_externally_edited_ime_detect`
    /// と同型、対象フィールドを拡張した回帰）。
    #[test]
    fn apply_confirmed_preserves_externally_edited_gui_less_fields() {
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_gui_less_fields_preserve_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::write(
            &config_path,
            "[general]\n\
             [keys.ime_detect]\n\
             [app_overrides]\n\
             input_relay_apps = [\"old.exe\"]\n\
             [[keystroke_macro]]\n\
             name = \"old\"\n\
             steps = []\n",
        )
        .unwrap();
        let config = awase::config::AppConfig::load(&config_path).unwrap();
        let mut app = test_settings_app(config);
        app.config_path = config_path.clone();
        app.config_load_state = ConfigLoadState::Loaded;

        // 設定画面を開いたまま、外部エディタでGUIウィジェットの無い
        // フィールドだけを書き換えた体。
        std::fs::write(
            &config_path,
            "[general]\n\
             [keys.ime_detect]\n\
             [app_overrides]\n\
             input_relay_apps = [\"new.exe\"]\n\
             [[keystroke_macro]]\n\
             name = \"new\"\n\
             steps = []\n",
        )
        .unwrap();

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        let saved = awase::config::AppConfig::load(&config_path).unwrap();
        let _ = std::fs::remove_file(&config_path);
        let bak_path = config_path.with_extension("toml.bak");
        let _ = std::fs::remove_file(&bak_path);

        assert_eq!(
            saved.app_overrides.input_relay_apps,
            vec!["new.exe".to_string()]
        );
        assert_eq!(saved.keystroke_macro.len(), 1);
        assert_eq!(saved.keystroke_macro[0].name, "new");
    }

    /// ADR-207: 撤去した `keys.engine_on_ime_key` が config.toml に残っていても、GUI の保存で
    /// 行が消え、保存直後の警告に「削除してください」が出ない。
    #[test]
    fn apply_confirmed_removes_retired_engine_ime_keys_without_warning() {
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_retired_engine_ime_keys_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::write(
            &config_path,
            "[general]\n[keys]\nengine_on_ime_key = \"VK_DBE_DBCSCHAR\"\n",
        )
        .unwrap();
        let config = awase::config::AppConfig::load(&config_path).unwrap();
        assert_eq!(config.removed_notices().len(), 1);
        let mut app = test_settings_app(config);
        app.config_path = config_path.clone();
        app.config_load_state = ConfigLoadState::Loaded;

        app.apply_confirmed();
        wait_for_pending_save(&mut app);

        let text = std::fs::read_to_string(&config_path).unwrap();
        let _ = std::fs::remove_file(&config_path);
        let _ = std::fs::remove_file(config_path.with_extension("toml.bak"));
        assert!(!text.contains("engine_on_ime_key"), "{text}");
        assert!(!app.status.contains("撤去"), "{}", app.status);
    }

    fn loaded_app_with_file(text: &str) -> (SettingsApp, std::path::PathBuf) {
        let config_path = std::env::temp_dir().join(format!(
            "awase_test_base_{}_{}.toml",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::write(&config_path, text).unwrap();
        let config = awase::config::AppConfig::load(&config_path).unwrap();
        let mut app = test_settings_app(config);
        app.config_path = config_path.clone();
        app.config_load_state = ConfigLoadState::Loaded;
        (app, config_path)
    }

    /// ADR-201 決定3 (7): 保存の成功で `base` は保存した値（`to_save` の複製）になる。
    #[test]
    fn base_becomes_saved_value_on_success() {
        let (mut app, path) = loaded_app_with_file("# keep\n[general]\n");
        app.config.general.simultaneous_threshold_ms = 90;
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        assert_eq!(app.base.general.simultaneous_threshold_ms, 90);
        assert!(std::fs::read_to_string(&path).unwrap().contains("# keep"));
        let _ = std::fs::remove_file(&path);
    }

    /// ADR-201 決定3 (7): 保存の失敗では `base` を更新しない（次の保存で差分が残る）。
    #[test]
    fn base_is_not_updated_on_failed_save() {
        let (mut app, path) = loaded_app_with_file("[general]\n");
        let before = app.base.general.simultaneous_threshold_ms;
        let dir = std::env::temp_dir().join(format!(
            "awase_test_base_fail_{}_{}",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        app.config_path = dir.clone();
        app.config.general.simultaneous_threshold_ms = 90;
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        assert!(app.status.contains("保存失敗"), "{}", app.status);
        assert_eq!(app.base.general.simultaneous_threshold_ms, before);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&path);
    }

    /// ADR-201 決定3 (7): 保存中に GUI で行った編集が、成功後の `base` 更新で失われない
    /// （`base` は保存した値であり `self.config` ではない。差分は次の保存で書かれる）。
    #[test]
    fn edit_made_during_save_survives_base_update() {
        let (mut app, path) = loaded_app_with_file("[general]\n");
        app.config.general.simultaneous_threshold_ms = 90;
        app.apply_confirmed();
        app.config.general.simultaneous_threshold_ms = 95; // 保存中の編集
        wait_for_pending_save(&mut app);
        assert_eq!(app.base.general.simultaneous_threshold_ms, 90);
        assert_eq!(app.config.general.simultaneous_threshold_ms, 95);
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        let saved = awase::config::AppConfig::load(&path).unwrap();
        assert_eq!(saved.general.simultaneous_threshold_ms, 95);
        let _ = std::fs::remove_file(&path);
    }

    /// ADR-201 決定3 (6): `Dangerous`（型が合わないが TOML としては正しいファイル）は、
    /// `toml_edit` で読めても全体の書き出し（バックアップ後）になる。未知キーは残らない。
    #[test]
    fn dangerous_state_writes_whole_file_after_backup() {
        let (mut app, path) = dangerous_app();
        std::fs::write(
            &path,
            "[general]\nsimultaneous_threshold_ms = \"abc\"\nunknown_key = 1\n",
        )
        .unwrap();
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        let text = std::fs::read_to_string(&path).unwrap();
        let bak = path.with_extension("toml.bak");
        assert!(!text.contains("unknown_key"), "全体書き出しのはず: {text}");
        assert!(bak.exists(), "バックアップを取る");
        assert!(awase::config::AppConfig::load(&path).is_ok());
        assert_eq!(app.config_load_state, ConfigLoadState::Loaded);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&bak);
    }

    /// ADR-201 決定3 (6): 保存直前に外部の書きかけ（TOML として壊れている）なら保存を中止し、
    /// ファイルを上書きしない。`base` も更新しない。
    #[test]
    fn broken_file_at_save_time_aborts_without_overwrite() {
        let (mut app, path) = loaded_app_with_file("[general]\n");
        std::fs::write(&path, "[general\nhalf written").unwrap();
        app.config.general.simultaneous_threshold_ms = 90;
        app.apply_confirmed();
        wait_for_pending_save(&mut app);
        assert!(app.status.contains("保存失敗"), "{}", app.status);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[general\nhalf written"
        );
        assert_ne!(app.base.general.simultaneous_threshold_ms, 90);
        let _ = std::fs::remove_file(&path);
    }

    /// コードレビュー指摘の回帰テスト: `apply_confirmed()` は保存の完了を
    /// 待たずに即座に返る（UI スレッドをブロックしない）。宛先を既存
    /// ディレクトリにして `rename` を確実に失敗させ、内部の50ms×最大4回
    /// リトライ（最大200ms）が `apply_confirmed()` の呼び出し自体を
    /// ブロックしていないことを、呼び出しの所要時間で確認する。
    #[test]
    fn apply_confirmed_returns_without_blocking_on_slow_save() {
        let (mut app, _config_path) = dangerous_app();
        app.config_load_state = ConfigLoadState::Loaded;
        // 宛先をディレクトリにして rename を確実に失敗させ、内部リトライ
        // ループ（最大200ms）を必ず踏ませる。
        let dir_as_dest = std::env::temp_dir().join(format!(
            "awase_test_apply_confirmed_nonblocking_{}_{}",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::create_dir(&dir_as_dest).unwrap();
        app.config_path = dir_as_dest.clone();

        let start = std::time::Instant::now();
        app.apply_confirmed();
        let elapsed = start.elapsed();

        wait_for_pending_save(&mut app);
        let _ = std::fs::remove_dir_all(&dir_as_dest);

        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "apply_confirmed() should return immediately (spawn only), took {elapsed:?}"
        );
        assert!(
            app.status.contains("保存失敗"),
            "the background save must still surface its failure once polled: {}",
            app.status
        );
    }

    /// コードレビュー指摘の回帰テスト: 保存が進行中（`pending_save` が
    /// `Some`）の間に `apply_confirmed()` を再度呼んでも、ボタン自体は
    /// 無効化していないため連打しうる。多重起動はしない（既存仕様）が、
    /// 単に無言で無視するのではなく「保存中」であることをステータスで
    /// 示すべき（コードレビュー指摘: 以前は無反応に見えるだけだった）。
    #[test]
    fn apply_confirmed_shows_status_when_save_already_in_progress() {
        let (mut app, _config_path) = dangerous_app();
        app.config_load_state = ConfigLoadState::Loaded;
        // 宛先をディレクトリにして保存を必ず失敗させ、内部リトライ
        // ループ（最大200ms）の間 `pending_save` が `Some` であり続ける
        // ことを保証する（通常の保存はごく短時間で完了しうるため、
        // 2回目の apply_confirmed() 呼び出しが確実に「進行中」の状態を
        // 観測できるよう、意図的に遅延させる）。
        let dir_as_dest = std::env::temp_dir().join(format!(
            "awase_test_apply_confirmed_double_click_{}_{}",
            std::process::id(),
            unique_test_id()
        ));
        std::fs::create_dir(&dir_as_dest).unwrap();
        app.config_path = dir_as_dest.clone();

        app.apply_confirmed();
        assert!(
            app.pending_save.is_some(),
            "save should still be in flight immediately after apply_confirmed()"
        );

        app.apply_confirmed();
        // `poll_pending_save()` を呼ぶ前（＝1回目の保存の完了通知で上書き
        // される前）に、2回目のクリックが残したステータスを確認する。
        assert!(
            app.status.contains("保存中"),
            "re-clicking while a save is in flight should say so, not silently no-op: {}",
            app.status
        );

        wait_for_pending_save(&mut app);
        let _ = std::fs::remove_dir_all(&dir_as_dest);
    }

    /// `cancel()` で再読み込みに成功したら `config_load_state` が `Loaded`
    /// へ戻る（round2 SF-4）。
    #[test]
    fn cancel_transitions_to_loaded_after_successful_reload() {
        let (mut app, config_path) = dangerous_app();
        std::fs::write(&config_path, "[general]\n").unwrap();

        app.cancel();
        let _ = std::fs::remove_file(&config_path);

        assert_eq!(app.config_load_state, ConfigLoadState::Loaded);
    }

    /// コードレビュー指摘: 確認モーダル表示中でも背景の「キャンセル」ボタンは
    /// 操作可能（モーダルは `egui::Modal` のようなブロッキングオーバーレイを
    /// 持たない）。この経路で `cancel()` が呼ばれた場合、`config_load_state`
    /// が正常化したのに `show_dangerous_save_confirm` だけが残留し、
    /// 解消済みの状態に対して古い警告モーダルが表示され続けてはならない。
    #[test]
    fn cancel_closes_dangerous_save_confirm_modal() {
        let (mut app, config_path) = dangerous_app();
        std::fs::write(&config_path, "[general]\n").unwrap();
        app.show_dangerous_save_confirm = true;

        app.cancel();
        let _ = std::fs::remove_file(&config_path);

        assert!(
            !app.show_dangerous_save_confirm,
            "cancel() はモーダルの前提(Dangerous)を解消するので、開いたままの確認モーダルも閉じるべき"
        );
    }

    #[test]
    fn adr192_replacement_appends_bare_combos_when_key_is_a_thumb_key() {
        // AppConfig::default()の親指キーは無変換/変換(標準NICOLA配置)。ADR-206以降は
        // `always_suppress`を書かず、bareの`keys.ime_on`/`ime_off`へ
        // 既存の要素（既定のCtrl+無変換等）を消さずに追記する。
        let mut config = awase::config::AppConfig::default();
        let original_ime_on = config.keys.ime_on.clone();
        let original_ime_off = config.keys.ime_off.clone();
        let original_muhenkan_suppress = config.general.muhenkan_solo_tap_always_suppress;
        let _snapshot = apply_adr192_recommended_replacement(&mut config);
        for original in &original_ime_on {
            assert!(config.keys.ime_on.contains(original), "既存の要素は残る");
        }
        for original in &original_ime_off {
            assert!(config.keys.ime_off.contains(original), "既存の要素は残る");
        }
        assert!(config.keys.ime_on.iter().any(|k| k == "変換"));
        assert!(config.keys.ime_off.iter().any(|k| k == "無変換"));
        assert_eq!(
            config.general.muhenkan_solo_tap_always_suppress, original_muhenkan_suppress,
            "always_suppressは書き換えない"
        );
        // 2回適用しても重複しない。
        let _ = apply_adr192_recommended_replacement(&mut config);
        assert_eq!(
            config.keys.ime_on.iter().filter(|k| *k == "変換").count(),
            1
        );
    }

    #[test]
    fn adr192_replacement_replaces_lists_when_key_is_not_a_thumb_key() {
        // 無変換/変換を親指シフトに使っていない構成(USキーボード等)では従来どおりリストを置き換える。
        let mut config = awase::config::AppConfig::default();
        config.general.left_thumb_key = "Space".to_owned();
        config.general.right_thumb_key = "Space".to_owned();
        let _snapshot = apply_adr192_recommended_replacement(&mut config);
        assert_eq!(config.keys.ime_on, ["変換"]);
        assert_eq!(config.keys.ime_off, ["無変換"]);
    }

    #[test]
    fn adr192_replacement_can_be_undone_exactly() {
        let mut config = awase::config::AppConfig::default();
        config.keys.ime_on = vec!["Ctrl+変換".into()];
        config.keys.ime_off = vec!["Ctrl+無変換".into()];
        config.general.muhenkan_solo_tap_always_suppress = false;
        let before = toml::to_string(&config).unwrap();
        let snapshot = apply_adr192_recommended_replacement(&mut config);
        undo_adr192_recommended_replacement(&mut config, snapshot);
        assert_eq!(toml::to_string(&config).unwrap(), before);
    }
}

#[cfg(test)]
mod late_keymap_ui_tests {
    use super::{LATE_FROM_KEYS, is_late_from_combo, late_from_canonical};

    #[test]
    fn late_from_accepts_only_bare_muhenkan_and_henkan() {
        for ok in ["VK_NONCONVERT", "VK_CONVERT", "無変換", "変換"] {
            assert!(is_late_from_combo(ok), "{ok}");
        }
        for ng in [
            "Ctrl+VK_NONCONVERT",
            "Shift+変換",
            "Alt+無変換",
            "VK_SPACE",
            "VK_A",
            "",
        ] {
            assert!(!is_late_from_combo(ng), "{ng:?}");
        }
    }

    #[test]
    fn late_from_canonical_uses_the_option_spelling() {
        assert_eq!(late_from_canonical("無変換"), "VK_NONCONVERT");
        assert_eq!(late_from_canonical("変換"), "VK_CONVERT");
        assert_eq!(late_from_canonical("VK_NONCONVERT"), "VK_NONCONVERT");
        assert_eq!(late_from_canonical("VK_A"), "VK_A");
    }

    #[test]
    fn late_from_options_are_all_valid_late_froms() {
        for (_, internal) in LATE_FROM_KEYS {
            assert!(is_late_from_combo(internal), "{internal}");
        }
    }
}
