#![allow(unsafe_code)] // Win32 API 呼び出しに unsafe が必須(lib.rsのクレート全体allowから個別移管、Task #9)
mod bootstrap;
mod logging;
pub(crate) use bootstrap::log_path as bug_report_log_path;
pub(crate) use bootstrap::{
    apply_thumb_engine_config, detect_conflicting_software, detect_relay_or_remap_software,
    is_relay_or_remap_software_process, list_all_running_process_names,
};
pub(crate) use logging::flush_log_writer;

use std::path::PathBuf;

use anyhow::{Context, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG, WM_APP, WM_COMMAND, WM_HOTKEY, WM_INPUT,
    WM_INPUTLANGCHANGE, WM_POWERBROADCAST, WM_TIMER,
};

use awase::config::{AppConfig, ImeDetectConfig, ParsedKeyCombo, ValidatedConfig};
use awase::engine::SpecialKeyCombos;
use awase::ngram::NgramModel;
use awase::types::VkCode;

use crate::ime;
use crate::runtime::message_handlers;
use crate::vk::VkCodeExt;
use crate::{
    with_app, with_app_or_repost, with_app_or_repost_with, WM_ASYNC_IME_APPLY_COMPLETE,
    WM_DRAIN_OUTPUT_QUEUE, WM_DUMP_JOURNAL, WM_DUPLICATE_INSTANCE, WM_ENGINE_QUIT_REQUEST,
    WM_EXECUTE_EFFECTS, WM_HOOK_IME_MODE_DIAGNOSTIC, WM_IME_KIND_CHANGED,
    WM_INDICATOR_GLYPH_PUSH_NOTIFY, WM_INDICATOR_GLYPH_READ, WM_KANA_LOCK_WARNING_CHANGED,
    WM_KEY_FROM_HOOK, WM_PANIC_RESET, WM_RELOAD_CONFIG, WM_RESUME_HOLD_DONE,
    WM_TRAY_RESTART_RECOVERY,
};

// ── 定数 ──

/// 有効/無効切り替えホットキー ID
const HOTKEY_ID_TOGGLE: i32 = 1;

/// ジャーナルダンプトリガートラッカー（メインスレッド専用）
static DUMP_TRIGGER: crate::SingleThreadCell<crate::journal::DumpTriggerTracker> =
    crate::SingleThreadCell::new();

/// `RegisterWindowMessageW(TaskbarCreated)` で得た動的メッセージ ID。
///
/// 起動時に一度だけ `set_taskbar_created_msg` で設定する。`dispatch_engine_message`
/// が唯一の消費者であり、`run_message_loop` からの通常呼び出しと `engine_wnd_proc`
/// 経由のネストしたモーダルポンプ呼び出しの両方から同じ判定を通す（ADR-105が
/// 保証する「ネストポンプ中も配送される」の恩恵を Explorer 再起動時のトレイアイコン
/// 復元にも及ぼすため。Opus敵対的レビュー指摘、2026-08-26。旧実装は
/// `run_message_loop` 本体だけの手書き特別扱いで、ネストしたモーダルポンプ中の
/// `TaskbarCreated` を取りこぼしていた）。
static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn set_taskbar_created_msg(msg: u32) {
    TASKBAR_CREATED_MSG.store(msg, std::sync::atomic::Ordering::Relaxed);
}

/// 手動フォーカスオーバーライドホットキー ID (Ctrl+Shift+F11)
const HOTKEY_ID_FOCUS_OVERRIDE: i32 = 2;

/// `WM_WTSSESSION_CHANGE` — セッションの状態変更通知メッセージ
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;

/// 現在のセッションのみ通知を受け取る
const NOTIFY_FOR_THIS_SESSION: u32 = 0;

#[link(name = "wtsapi32")]
unsafe extern "system" {
    fn WTSRegisterSessionNotification(hwnd: HWND, flags: u32) -> windows::core::BOOL;
    fn WTSUnRegisterSessionNotification(hwnd: HWND) -> windows::core::BOOL;
}

// ── 共有型 ──

/// 起動時の警告を集約して報告する診断コレクター
struct StartupDiagnostics {
    /// 「設定した機能が働かない」類の警告。ログとトレイ通知に出る。
    warnings: Vec<String>,
    /// 情報（未知のキー・撤去済みキー・互換表記・「以前は無視されていた設定が有効になった」）。
    /// ログだけに出し、トレイには出さない（ADR-201 決定2）。
    notes: Vec<String>,
}

/// 直近の `report` の警告の一覧（トレイメニューの「起動時の警告を見る」が使う。通知の設定によらず更新する）。
static LAST_BALLOON_WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 直近にバルーンで実際に出した警告の一覧。`reload_config` のたびに同じバルーンを
/// 繰り返さないために使う（前回と同じ内容なら出さない。ADR-201 決定2）。判断は
/// `startup_warning_text::balloon_to_show`（`Off` の間は更新しない）。
static LAST_NOTIFIED_WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

impl StartupDiagnostics {
    const fn new() -> Self {
        Self {
            warnings: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn warn(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        tracing::warn!("startup: {msg}");
        self.warnings.push(msg);
    }

    /// ログだけに出す情報。トレイ通知の件数には数えない。
    fn note(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        tracing::info!("startup note: {msg}");
        self.notes.push(msg);
    }

    /// `AppConfig::validate` が返した警告を流す。`load_notes`（`AppConfig::load_warnings`、
    /// 未知のキー・`[[keymap]]` の合流）に含まれるものは「ログだけ」、それ以外は警告。
    fn warn_config(&mut self, load_notes: &[String], warnings: Vec<String>) {
        for w in warnings {
            if load_notes.contains(&w) {
                self.note(w);
            } else {
                self.warn(w);
            }
        }
    }

    /// `notify`（`config.general.startup_warning_notify`）: `Full` は警告の内容、`Count` は件数だけをバルーンに出す。
    /// `Off` なら警告はログとトレイメニューの「起動時の警告を見る」にだけ残し、バルーン通知は出さない。
    fn report(&self, notify: awase::config::StartupWarningNotify) {
        if !self.notes.is_empty() {
            tracing::info!("{} startup note(s):", self.notes.len());
            for n in &self.notes {
                tracing::info!("  - {n}");
            }
        }
        LAST_BALLOON_WARNINGS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone_from(&self.warnings);
        if !self.warnings.is_empty() {
            tracing::info!("{} startup warning(s):", self.warnings.len());
            for w in &self.warnings {
                tracing::info!("  - {w}");
            }
        }
        // 既定は件数だけでなく警告そのものを出す（issue #953）。全文はトレイメニューの「起動時の警告を見る」。
        let text = crate::startup_warning_text::balloon_to_show(
            &mut LAST_NOTIFIED_WARNINGS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &self.warnings,
            notify,
        );
        let Some(text) = text else {
            if !self.warnings.is_empty() {
                tracing::info!(
                    "トレイ通知は出さない（startup_warning_notify = {notify:?}、または同じ警告を前回すでに通知した。トレイメニューから見られる）"
                );
            }
            return;
        };
        let _ = with_app(|app| {
            app.show_tray_balloon("awase", &text);
        });
    }
}

/// 直近の起動時（または設定の再読み込み時）の警告の一覧。トレイメニューの
/// 「起動時の警告を見る」が使う（issue #953）。`LAST_BALLOON_WARNINGS` は `report` のたびに
/// 今回の警告で置き換わる（警告が無くなれば空になる）ので、これが「いまの警告」になる。
pub(crate) fn startup_warnings() -> Vec<String> {
    LAST_BALLOON_WARNINGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// `RegisterHotKey` の RAII ガード。Drop 時に `UnregisterHotKey` を呼ぶ。
struct HotKeyGuard(i32);

impl Drop for HotKeyGuard {
    fn drop(&mut self) {
        // SAFETY: self.0 is the hotkey ID registered with RegisterHotKey; None hwnd targets this thread.
        unsafe {
            let _ = UnregisterHotKey(None, self.0);
        }
        tracing::info!("Hotkey {} unregistered", self.0);
    }
}

use crate::panic_detect::{RapidPressTracker, RAPID_IME_TIMESTAMPS};

// ── エントリポイント ──

/// アプリケーションを起動する。
///
/// # Errors
/// 初期化に失敗した場合、またはメッセージループが正常に終了しなかった場合はエラーを返す。
pub fn run() -> Result<()> {
    bootstrap::run_all()
}

// ── 共有ヘルパー（bootstrap + reload_config から使用）──

/// 設定ファイルを読み込む
///
/// `find_config_path()`とは違い、これは`awase.exe`の**起動経路専用**
/// （`bootstrap::run_all`から呼ばれる）。自己修復（`ensure_default_config_exists`）
/// はここでのみ発火させる——`find_config_path()`自体は`read_bug_report_attachments`
/// や`tray.rs::save_auto_start_config`からも呼ばれる観測/再読込用の共有
/// ヘルパーであり、そこに副作用を置くと「不具合報告を開く」「自動起動を
/// トグルする」操作がユーザー環境のconfig.tomlを書き換えてしまう
/// （ADR-178 v14 opusレビュー M1対応。特に不具合報告経路は「config.tomlが
/// 存在しなかった」という最重要の事実が、報告を開いた瞬間に生成された
/// 工場出荷値で上書きされ消えてしまう）。
fn load_config() -> Result<AppConfig> {
    // CLI引数でパスが明示されている場合は自己修復しない（ADR-178 決定2）。
    if cli_arg_config_path().is_none() {
        ensure_default_config_exists();
    }
    let config_path = find_config_path()?;
    tracing::info!("Loading config from: {}", config_path.display());
    let config = AppConfig::load(&config_path)?;
    tracing::info!(
        "Default layout: {}, Threshold: {}ms",
        config.general.default_layout,
        config.general.simultaneous_threshold_ms,
    );
    Ok(config)
}

/// CLI引数でconfigパスが明示されていればそれを返す（オプションとその値は
/// スキップ）。`find_config_path()`とは独立して使う——`find_config_path`
/// 自体は複数の呼び出し元から使われる副作用のないヘルパーに保つため
/// （ADR-178 v14 opusレビュー M1対応）。
pub(super) fn cli_arg_config_path() -> Option<PathBuf> {
    // 値を持つオプション（`--exit-after`・`--restarted-from-tray`）と持たないオプション（`--debug`）を区別する
    // （`crate::cli_args::option_value_count`。以前は `--debug config.toml` でパスを読み飛ばした、PR #968 のレビュー）。
    let args: Vec<String> = std::env::args().skip(1).collect();
    crate::cli_args::config_path_arg(&args).map(PathBuf::from)
}

/// 設定ファイルのパスを探索する。**副作用を持たない**（ADR-178 v14 opusレビュー
/// M1対応）——自己修復が必要な起動経路は`load_config()`を使うこと。
pub(crate) fn find_config_path() -> Result<PathBuf> {
    if let Some(path) = cli_arg_config_path() {
        return Ok(path);
    }
    let resolved = resolve_relative("config.toml");
    if resolved.exists() {
        return Ok(resolved);
    }
    anyhow::bail!(
        "Config file not found. Place config.toml next to the executable, \
         or specify path as command line argument."
    )
}

/// 開発ビルドかどうかを判定する（ADR-178 決定2）。開発ビルドでは
/// `ensure_config_exists`/`ensure_layouts_exist`を呼ばない——ワークスペース
/// ルートのリポジトリ追跡対象ファイルをそのまま使うため。実体は
/// `awase::paths::is_dev_build()`（`resolve_relative_to_exe`のワークスペース
/// ルート解決と同じ判定基準を共有する、ADR-178 v14 opusレビューM6対応）。
fn is_dev_build() -> bool {
    awase::paths::is_dev_build()
}

/// `current_exe()`の親ディレクトリ。開発ビルドではないことを呼び出し元が
/// 保証していること（`is_dev_build()`）。
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
}

/// `config.toml`が実行ファイルの隣に無ければ、埋め込み既定値から生成する
/// （ADR-178 決定2）。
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

/// `layouts_dir_raw`（`config.general.layouts_dir`の生文字列）に有効な`.yab`
/// が1本も無ければ、同梱6ファイルを埋め込み既定値から生成する（ADR-178
/// 決定2）。生成先は`exe_dir.join(layouts_dir_raw)`（`layouts_dir_raw`が
/// 絶対パスならそのまま使われる）に固定し、`resolve_relative()`の結果を
/// 使わない——`resolve_relative_to_exe`は「exe隣に存在しなければCWD相対の
/// 裸パスへフォールバックする」ため、生成前に`resolve_relative`を呼ぶと
/// 生成先がCWD相対になってしまう（実機検証2026-09-17で確認した実害:
/// `layout`が丸ごと無い状態で`resolve_relative`経由のパスへ生成しようと
/// すると、`awase.exe`のカレントディレクトリ相対に書き込まれ、
/// `%LOCALAPPDATA%\awase\layout`には何も作られなかった）。呼び出し元は
/// この関数の**後**で`resolve_relative`を呼んで読み取り先を解決すること
/// （生成が成功していれば、exe隣が見つかるようになる）。
pub(super) fn ensure_default_layouts_exist(layouts_dir_raw: &str) {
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

/// 相対パスを実行ファイルのディレクトリ基準で解決する
fn resolve_relative(path: &str) -> PathBuf {
    awase::paths::resolve_relative_to_exe(path)
}

/// 不具合報告用に `config.toml` と現在有効な `.yab` の生テキストを読み込む。
///
/// 両方ともベストエフォート。読めない場合は journal dump と同様に warn ログへ
/// 留め、呼び出し元には非致命的な `None` として返す。
pub(crate) fn read_bug_report_attachments(
    active_layout_name: &str,
) -> (Option<String>, Option<String>) {
    let config_toml = match find_config_path().and_then(|path| {
        std::fs::read_to_string(&path).with_context(|| format!("{} read failed", path.display()))
    }) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!("[bug-report] config.toml read failed: {e}");
            None
        }
    };

    let layout_yab = config_toml.as_deref().and_then(|toml_text| {
        let parsed: AppConfig = match AppConfig::from_toml_str(toml_text) {
            Ok(parsed) => parsed,
            Err(e) => {
                tracing::warn!("[bug-report] config.toml parse failed: {e}");
                return None;
            }
        };
        // 実行時と同じ経路（`reload_config`）で validate() を通す。生の
        // `layouts_dir` をそのまま使うと `..` を含む値の正規化（`validate_layouts`）
        // が反映されず、実際に読まれている .yab と異なる場所を見に行く。
        let (validated, warnings) = parsed.validate();
        for w in &warnings {
            tracing::warn!("[bug-report] config.toml validation warning: {w}");
        }
        let layouts_dir = resolve_relative(&validated.general.layouts_dir);
        let yab_path = layouts_dir.join(format!("{active_layout_name}.yab"));
        match std::fs::read_to_string(&yab_path) {
            Ok(text) => Some(text),
            Err(e) => {
                tracing::warn!("[bug-report] {} read failed: {e}", yab_path.display());
                None
            }
        }
    });

    (config_toml, layout_yab)
}

/// キーコンボ文字列のリストをパースし、失敗時は診断に警告を出す
fn parse_key_combos(
    keys: &[String],
    label: &str,
    diag: &mut StartupDiagnostics,
) -> Vec<ParsedKeyCombo> {
    let parsed: Vec<ParsedKeyCombo> = keys
        .iter()
        .filter_map(|s| {
            crate::vk::parse_key_combo(s).or_else(|| {
                diag.warn(format!("{label} のパースに失敗しました: {s}"));
                None
            })
        })
        // issue #986: Ctrl/Shift+漢字 は JIS の半角/全角（0xF3/0xF4）でも一致させる。
        .flat_map(crate::vk::with_hankaku_zenkaku_aliases)
        .collect();
    if parsed
        .iter()
        .any(crate::config_diagnostics::kanji_combo_unreachable)
    {
        diag.warn(format!(
            "{label} の「漢字」(VK_KANJI)は、修飾なしでは物理キーから届きません(JIS 配列の半角/全角は Alt を押したときだけ漢字として届きます)。半角/全角キーで使うなら Ctrl か Shift を付けてください"
        ));
    }
    tracing::info!("{label}: {keys:?} ({} parsed)", parsed.len());
    parsed
}

/// IME sync キーの初期化（shadow IME 状態追跡用）
///
/// `left_thumb_vk`/`right_thumb_vk`（NICOLA チョード判定が消費する親指キー）と
/// 同じ VK が `keys.ime_detect.{toggle,on,off}` にも登録されている場合は
/// 除外して警告する（BUG-140）。この重複があると、親指キーを単独タップする
/// たびに sync key 側が「IMEがONになった」という信号として誤解釈し、
/// 既にIMEが開いていても `apply_ime_open` を再送し続ける。この再適用が
/// GJI自身のキーバインド（同じキーに割り当てた変換候補機能等）と競合し、
/// 変換キーが効かないように見える・意図しない「あ」が混入する、という
/// 症状の実測済みの原因（`docs/known-bugs/BUG-140.md`）。
fn init_ime_sync_keys(
    ime_detect: &ImeDetectConfig,
    left_thumb_vk: VkCode,
    right_thumb_vk: VkCode,
    diag: &mut StartupDiagnostics,
) -> (Vec<VkCode>, Vec<VkCode>, Vec<VkCode>) {
    let mut parse_vk_list = |keys: &[String], label: &str| -> Vec<VkCode> {
        keys.iter()
            .filter_map(|s| {
                let vk = VkCode::from_name(s).or_else(|| {
                    diag.warn(format!(
                        "keys.ime_detect.{label} のパースに失敗しました: {s}"
                    ));
                    None
                })?;
                if vk == left_thumb_vk || vk == right_thumb_vk {
                    diag.warn(format!(
                        "keys.ime_detect.{label} の \"{s}\" は親指キー\
                         （left_thumb_key/right_thumb_key）と同じキーのため、\
                         IME同期キーとしては無視します。変換/無変換キー等を\
                         GJI自身のキーバインドに割り当てている場合、この重複が\
                         あると単独タップ毎に不要なIME再適用が発生します \
                         (BUG-140)。"
                    ));
                    return None;
                }
                Some(vk)
            })
            .collect()
    };
    let toggle = parse_vk_list(&ime_detect.toggle, "toggle");
    let on = parse_vk_list(&ime_detect.on, "on");
    let off = parse_vk_list(&ime_detect.off, "off");
    tracing::info!(
        "IME detect keys: toggle={:?} on={:?} off={:?}",
        ime_detect.toggle,
        ime_detect.on,
        ime_detect.off,
    );
    (toggle, on, off)
}

/// IME control ON/OFF キーから panic トリガー用の `PanicTriggerCombo` 一覧を構築する
fn build_panic_trigger_combos(
    ime_on: &[ParsedKeyCombo],
    ime_off: &[ParsedKeyCombo],
) -> Vec<crate::panic_detect::PanicTriggerCombo> {
    ime_on
        .iter()
        .map(|k| crate::panic_detect::PanicTriggerCombo {
            vk: k.vk,
            ctrl: k.ctrl,
            shift: k.shift,
            alt: k.alt,
            is_on: true,
        })
        .chain(
            ime_off
                .iter()
                .map(|k| crate::panic_detect::PanicTriggerCombo {
                    vk: k.vk,
                    ctrl: k.ctrl,
                    shift: k.shift,
                    alt: k.alt,
                    is_on: false,
                }),
        )
        .collect()
}

/// 検証済み設定で n-gram モデルのロード（オプション）
fn init_ngram_validated(config: &ValidatedConfig, diag: &mut StartupDiagnostics) {
    let Some(ref ngram_path) = config.general.ngram_file else {
        return;
    };
    let ngram_path = resolve_relative(ngram_path);
    let range_us = u64::from(config.general.ngram_adjustment_range_ms) * 1000;
    let min_us = u64::from(config.general.ngram_min_threshold_ms) * 1000;
    let max_us = u64::from(config.general.ngram_max_threshold_ms) * 1000;
    match NgramModel::from_file(&ngram_path, range_us, min_us, max_us) {
        Ok(model) => {
            tracing::info!("N-gram model loaded from {}", ngram_path.display());
            let _ = with_app(|app| app.set_ngram_model(model));
        }
        Err(e) => diag.warn(format!("n-gramモデル解析失敗: {e}")),
    }
}

/// ADR-263 PR 2a: `[auto_detect]` の影の判定を起動する（`mode = off` や n-gram 表が読めないときは何もしない）。
///
/// 仮名 n-gram の表は `Engine` が持つもの（`init_ngram_validated`）とは別に、生の表を読むためにもう一度ロードする
/// （`NgramModel::frequency_score` は未知の組を最頻と同点で返すので確率に使えない。ADR-263 D3）。
fn init_lang_detect_validated(config: &ValidatedConfig, diag: &mut StartupDiagnostics) {
    use awase::config::AutoDetectMode;
    let cfg = &config.auto_detect;
    let ngram = if cfg.mode == AutoDetectMode::Off {
        None
    } else if let Some(ref path) = config.general.ngram_file {
        let path = resolve_relative(path);
        match NgramModel::from_file(&path, 0, 0, 0) {
            Ok(model) => Some(model),
            Err(e) => {
                diag.warn(format!(
                    "auto_detect: n-gramモデル解析失敗（影の判定は無効）: {e}"
                ));
                None
            }
        }
    } else {
        None
    };
    // 保持と両立しない設定: Space を親指キーにした構成（英文のロールオーバーでも親指と文字の重なりが成立する）と、
    // ADR-255 の遅いルール（`[[keymaps]]` の `ime = "off"`、IME OFF のとき親指キーを Space として打つ）。
    // 表記ゆれ（`"Space"`・`"vk_space"` 等）を取りこぼさないよう、名前の一致ではなく VK を比べる（ADR-201 決定 1）。
    let space_thumb = crate::state::alt_impersonation::is_thumb_key_vk(
        &config.general.left_thumb_key,
        &config.general.right_thumb_key,
        crate::vk::VK_SPACE,
    );
    let late_keymap = config
        .keymaps
        .iter()
        .any(|rule| rule.ime.as_deref() == Some("off"));
    let hold_config_ok = !space_thumb && !late_keymap;
    if matches!(cfg.mode, AutoDetectMode::ImeOn | AutoDetectMode::ImeOnEisu) && !hold_config_ok {
        diag.warn(
            "auto_detect: mode = \"ime_on\"/\"ime_on_eisu\" は、Space を親指キーにした構成と ADR-255 の遅いルール \
             ([[keymaps]] の ime = \"off\") では打鍵を保持しません（判定の記録だけ行います）"
                .to_string(),
        );
    }
    let cfg = cfg.clone();
    let _ = with_app(|app| app.init_lang_detect(&cfg, ngram, hold_config_ok));
}

/// `WM_INPUTLANGCHANGE` 時にキーボードレイアウトを検証する（message_handlers から呼ばれる）
pub(crate) fn check_keyboard_layout_on_change() {
    let (is_japanese, lang_id) = ime::keyboard_layout_info();
    if !is_japanese {
        if lang_id == crate::vk::LANGID_ENGLISH_US {
            tracing::warn!(
                "Input language changed to English keyboard (101/102). \
                 Thumb-shift requires Japanese keyboard layout (106/109). \
                 LANGID=0x{lang_id:04X}",
            );
        } else {
            tracing::warn!(
                "Input language changed to non-Japanese layout (LANGID=0x{lang_id:04X}). \
                 Thumb-shift requires Japanese keyboard layout (106/109).",
            );
        }
        let _ = with_app(|app| {
            app.show_tray_balloon(
                "awase",
                "日本語キーボードレイアウトが検出されません。親指シフトが正常に動作しない可能性があります。",
            );
        });
    }
}

// ── メッセージループ ──

#[expect(clippy::too_many_lines)]
pub(crate) fn dispatch_engine_message(
    hwnd: HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> bool {
    match message {
        WM_TIMER => {
            let msg = MSG {
                hwnd,
                message,
                wParam: wparam,
                lParam: lparam,
                ..Default::default()
            };
            let _ = with_app(|app| unsafe {
                message_handlers::handle_wm_timer(app, wparam.0, &msg);
            });
        }
        WM_EXECUTE_EFFECTS => {
            let _ = with_app(|app| unsafe { message_handlers::handle_wm_execute_effects(app) });
        }
        WM_ASYNC_IME_APPLY_COMPLETE => {
            let (wparam, lparam) = (wparam.0, lparam.0);
            with_app_or_repost_with(WM_ASYNC_IME_APPLY_COMPLETE, wparam, lparam, |app| {
                message_handlers::handle_wm_async_ime_apply_complete(app, wparam, lparam);
            });
        }
        WM_KANA_LOCK_WARNING_CHANGED => {
            with_app_or_repost(WM_KANA_LOCK_WARNING_CHANGED, |app| {
                message_handlers::handle_wm_kana_lock_warning_changed(app);
            });
        }
        WM_HOOK_IME_MODE_DIAGNOSTIC => {
            with_app_or_repost(WM_HOOK_IME_MODE_DIAGNOSTIC, |app| {
                message_handlers::handle_wm_hook_ime_mode_diagnostic(app);
            });
        }
        WM_RESUME_HOLD_DONE => {
            // ADR-245 追補 2 R2: 復元タスクの完了の札の通知。`hold_id` が今の保持と一致するときだけ解放する。
            let (wparam, lparam) = (wparam.0, lparam.0);
            with_app_or_repost_with(WM_RESUME_HOLD_DONE, wparam, lparam, |app| {
                app.resume_hold_on_done(wparam, lparam);
            });
        }
        WM_PANIC_RESET => {
            with_app_or_repost(WM_PANIC_RESET, |app| unsafe {
                message_handlers::handle_wm_panic_reset(app);
            });
        }
        WM_DUPLICATE_INSTANCE => {
            let _ = with_app(|app| unsafe { message_handlers::handle_wm_duplicate_instance(app) });
        }
        WM_IME_KIND_CHANGED => {
            let _ = with_app(|app| unsafe { message_handlers::handle_wm_ime_kind_changed(app) });
        }
        WM_POWERBROADCAST => {
            let _ = with_app(|app| unsafe {
                message_handlers::handle_wm_powerbroadcast(app, wparam.0);
            });
        }
        WM_WTSSESSION_CHANGE => {
            let session_event = wparam.0 as u32;
            let _ = with_app(|app| unsafe {
                message_handlers::handle_wts_session_change(app, session_event);
            });
        }
        WM_INPUTLANGCHANGE => {
            let _ = with_app(|app| unsafe { message_handlers::handle_wm_inputlangchange(app) });
        }
        // 診断（issue #165）: Raw Input で見た物理キーの時刻を残す。観測だけ。後始末の `DefWindowProcW` は中で呼ぶ。
        WM_INPUT => {
            crate::observer::raw_key_input::on_wm_input(hwnd, wparam, lparam);
        }
        // ADR-261 段階 1: 入力インジケーターの字形の取り込みワーカーの結果（記録のみ。挙動を変えない）。
        WM_INDICATOR_GLYPH_READ => {
            let (wparam, lparam) = (wparam.0, lparam.0);
            with_app_or_repost_with(WM_INDICATOR_GLYPH_READ, wparam, lparam, |app| {
                app.indicator_glyph_on_result(wparam, lparam);
            });
        }
        // ADR-283 §10: T2〜T4 共通の push トリガー（インジケーター要素自身の `Name` の変化、記録のみ）。
        WM_INDICATOR_GLYPH_PUSH_NOTIFY => {
            let _ = with_app(crate::runtime::Runtime::indicator_glyph_on_push_notify);
        }
        WM_HOTKEY if wparam.0 == HOTKEY_ID_TOGGLE as usize => {
            let _ = with_app(|app| unsafe { message_handlers::handle_wm_hotkey_toggle(app) });
        }
        WM_HOTKEY if wparam.0 == HOTKEY_ID_FOCUS_OVERRIDE as usize => {
            let _ = with_app(|app| unsafe {
                message_handlers::handle_wm_hotkey_focus_override(app);
            });
        }
        WM_DUMP_JOURNAL => {
            let _ = with_app(message_handlers::handle_wm_dump_journal);
        }
        WM_KEY_FROM_HOOK => {
            crate::hook_channel::WAKE_PENDING.store(false, std::sync::atomic::Ordering::Release);
            let mut events = Vec::new();
            crate::hook_channel::HOOK_KEYS.consume_all(&mut |event| events.push(event));
            // dropped の読み取りと overflow ラッチ（指摘2-3）の解除を単一の
            // アトミック操作で行う（コードレビュー指摘1）。ring を consume し
            // 終えた直後に呼ぶことで、以後のフックコールバックはこの WM 到達
            // まで OS へパススルー固定していた分の resync が保証済みになる。
            let dropped = crate::hook_channel::HOOK_KEYS.take_dropped_and_clear_latch();
            if dropped > 0 {
                crate::runtime::engine_window::mark_needs_engine_resync();
                tracing::warn!("[hook-ring] dropped {dropped} key event(s)");
            }
            for event in events {
                handle_hook_key_event(event);
            }
        }
        WM_APP => unsafe {
            message_handlers::handle_wm_app_tray(hwnd, lparam);
        },
        WM_RELOAD_CONFIG => {
            message_handlers::handle_wm_reload_config();
        }
        // ADR-294 段階2: トレイから再起動された新しいプロセスの、ループの開始後の状態のリセット（起動時に 1 回だけ投函される）。
        WM_TRAY_RESTART_RECOVERY => {
            let (pid, hwnd) = (wparam.0, lparam.0);
            with_app_or_repost_with(WM_TRAY_RESTART_RECOVERY, pid, hwnd, |app| {
                message_handlers::handle_wm_tray_restart_recovery(app, pid as u32, hwnd);
            });
        }
        WM_COMMAND => unsafe {
            message_handlers::handle_wm_command(wparam);
        },
        WM_DRAIN_OUTPUT_QUEUE => unsafe {
            message_handlers::handle_wm_drain_output_queue();
        },
        WM_ENGINE_QUIT_REQUEST => {
            crate::request_quit();
            if !crate::runtime::engine_window::is_in_modal_pump() {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                }
            }
        }
        msg if msg != 0
            && msg == TASKBAR_CREATED_MSG.load(std::sync::atomic::Ordering::Relaxed) =>
        {
            let _ = with_app(|app| unsafe { message_handlers::handle_taskbar_created(app) });
        }
        _ => return false,
    }
    true
}

fn handle_hook_key_event(mut event: awase::types::RawKeyEvent) {
    // ADR-223: 取り込み口で、フォーカス窓のスレッドの入力言語を読み、記録して `event` に載せる(再入時は読まない=不明)。
    let _ = with_app(|app| app.lang_check_on_keydown(&mut event));
    if matches!(event.event_type, awase::types::KeyEventType::KeyDown) {
        let mods = event.modifier_snapshot;
        if let Some(is_on) = crate::panic_detect::get_panic_trigger_direction(
            event.vk_code,
            mods.ctrl,
            mods.shift,
            mods.alt,
        ) {
            crate::panic_detect::record_ime_keydown(is_on, crate::hook::current_tick_ms());
        }
        let fired = DUMP_TRIGGER.try_with_mut(|t| t.push(event.vk_code.0, mods.alt));
        if fired == Some(true) {
            crate::win32::post_to_main_thread(WM_DUMP_JOURNAL);
        }
    }
    // ADR-263: 窓切替直後・長い無操作のあとのエピソード先頭の打鍵の判定。`observe` は記録だけ（常に通す）。
    // `ime_on` は観測の無い窓で打鍵を保持し、日本語入力と判定できたときだけひらがなキーを送ってから流す。
    // パニック復旧キー・ジャーナルのダンプ契機は、保持より前（上の KeyDown 処理）で必ず見る。
    // 既知の限界: RUNTIME が借用中（再入）で `with_app` が `None` のときは判定にも保持にも入らず、後段の `None` 経路で
    // `INPUT_DEFER` に積まれる。保持中にこの再入が起きると、保持列より先に再生される（ネストしたメッセージポンプ中だけ）。
    if matches!(
        with_app(|app| app.lang_detect_on_key(&event)),
        Some(crate::runtime::LangDetectIntake::Consumed)
    ) {
        return;
    }
    // ADR-245 追補 2 R2: 戻った窓の最初の打鍵を保持している間に届いた打鍵は保持に足す(OUTPUT_GATE・FOCUS_RESYNC の
    // 判定より前。`[[keymap]]` 照合・Nested/NonText の即時 reinject などが先に取って順序が入れ替わらない)。
    // `with_app` が `None`(再入)のときは足さず後段へ進む(`deliver_key_event` の先頭でも足す)。
    if with_app(|app| app.resume_hold_on_key(&event)).unwrap_or(false) {
        return;
    }
    let defer_for_resync =
        crate::focus_resync::FOCUS_RESYNC.is_armed() && event.starts_focus_resync();
    if crate::OUTPUT_GATE.is_active() || defer_for_resync {
        if defer_for_resync {
            let generation = crate::focus_resync::FOCUS_RESYNC.consume_and_close();
            let _ = with_app(|app| {
                if app.kp_trigger_focus_resync(&event, generation) {
                    app.schedule_focus_resync_deadline();
                }
            });
        }
        crate::INPUT_DEFER.defer_during_output(event);
        return;
    }

    let has_pending_drain = crate::INPUT_DEFER
        .pending_len_nonblocking()
        .is_none_or(|n| n > 0);
    if has_pending_drain {
        crate::INPUT_DEFER.replay_later(std::iter::once(event));
        return;
    }
    if with_app(|app| message_handlers::handle_wm_key_from_hook(app, event)).is_none() {
        crate::INPUT_DEFER.replay_later(std::iter::once(event));
    }
}

fn run_message_loop() {
    // gji-io-monitor が TID 設定前に発行した初回 WM_IME_KIND_CHANGED は届かない
    // 可能性があるため、ループ開始時点の検出済み IME 種別で一度 pull 同期する
    // （BUG-09 の保険）。未検出（起動直後）なら MicrosoftIme 安全デフォルトになり、
    // 後の CLSID 検出変化が WM_IME_KIND_CHANGED で上書きする。
    // 副作用（戦略切替 + MS-IME 割当てチェック）は通常経路と同じ合流点に集約する。
    let _ = with_app(|app| {
        message_handlers::sync_ime_kind_from_observation(app, "startup pull sync");
    });

    let mut msg = MSG::default();

    loop {
        // SAFETY: msg is a valid MSG on the stack; None HWND retrieves messages for the calling thread.
        let ret = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        // `TaskbarCreated` を含む全ての内部メッセージは `dispatch_engine_message`
        // （唯一の集約テーブル、`TASKBAR_CREATED_MSG` 経由）が処理する。ここで
        // 特別扱いしないことで、ネストしたモーダルポンプ経由の `engine_wnd_proc`
        // からも同じ判定を通す。
        if dispatch_engine_message(msg.hwnd, msg.message, msg.wParam, msg.lParam) {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

// ── アプリケーション機能 ──

/// 設定画面 (awase-settings) を起動する
pub(crate) fn launch_settings() {
    launch_settings_with_args(Vec::<String>::new());
}

pub(crate) fn launch_bug_report(
    journal_path: &std::path::Path,
    ime_kind: crate::bug_report::BugReportImeKind,
    diagnostics_path: Option<&std::path::Path>,
    app_log_path: Option<&std::path::Path>,
) {
    let mut args = vec![
        "--bug-report".to_owned(),
        "--journal".to_owned(),
        journal_path.to_string_lossy().into_owned(),
        "--ime-kind".to_owned(),
        ime_kind.as_str().to_owned(),
    ];
    if let Some(path) = diagnostics_path {
        args.push("--diagnostics".to_owned());
        args.push(path.to_string_lossy().into_owned());
    }
    // BUG-34 横展開: journal（構造化イベント）とは別に、実際の tracing::warn!/info!/
    // debug! 出力（awase.log）の末尾も添付できるようにする。journal には無い
    // send_health/degrade 系の警告ログを拾うため。
    if let Some(path) = app_log_path {
        args.push("--applog".to_owned());
        args.push(path.to_string_lossy().into_owned());
    }
    launch_settings_with_args(args);
}

pub(crate) fn launch_settings_with_args(args: impl IntoIterator<Item = String>) {
    let args: Vec<String> = args.into_iter().collect();
    let names = if cfg!(windows) {
        vec!["awase-settings.exe"]
    } else {
        vec!["awase-settings"]
    };
    let Ok(exe) = std::env::current_exe() else {
        tracing::warn!("awase-settings not found");
        return;
    };
    let Some(dir) = exe.parent() else {
        tracing::warn!("awase-settings not found");
        return;
    };
    for name in &names {
        let path = dir.join(name);
        if path.exists() {
            // stdio null 化の理由は crate::win32::spawn_command_with_null_stdio の
            // doc 参照（BUG-79追補2/BUG-134）。
            if let Err(e) = crate::win32::spawn_command_with_null_stdio(&path)
                .args(&args)
                .spawn()
            {
                tracing::warn!("failed to spawn {name}: {e}");
            }
            return;
        }
    }
    tracing::warn!("awase-settings not found");
}

/// 設定ファイルを再読み込みし、エンジンのパラメータを更新する
pub(crate) fn reload_config() {
    let raw_config = match load_config() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("Failed to reload config: {e}");
            return;
        }
    };

    // ADR-116 決定2: 以前はここで3つの独立した StartupDiagnostics
    // （ngram用・keys用・layout用）を作り、それぞれ report() していたため、
    // 設定リロード1回でトレイバルーンが最大3回出ていた。1つに統合し、
    // report() は関数末尾で1回だけ呼ぶ。あわせて config.validate() の
    // 警告がこれまで tracing::warn! だけでユーザーに一切届いていなかった
    // 非対称（起動時は diag.warn 経由でトレイバルーンに出る）も解消する。
    let mut diag = StartupDiagnostics::new();

    let load_notes = raw_config.load_warnings().to_vec();
    if let Some(n) = crate::config_diagnostics::newly_effective_note(&raw_config) {
        diag.note(n);
    }
    let (config, config_warnings) = raw_config.validate();
    diag.warn_config(&load_notes, config_warnings);

    init_ngram_validated(&config, &mut diag);
    init_lang_detect_validated(&config, &mut diag);

    let engine_on = parse_key_combos(&config.keys.engine_on, "Engine ON keys", &mut diag);
    let engine_off = parse_key_combos(&config.keys.engine_off, "Engine OFF keys", &mut diag);
    let ime_on = parse_key_combos(&config.keys.ime_on, "IME control ON keys", &mut diag);
    let ime_off = parse_key_combos(&config.keys.ime_off, "IME control OFF keys", &mut diag);
    let ime_toggle = parse_key_combos(
        &config.keys.ime_toggle,
        "IME control Toggle keys",
        &mut diag,
    );
    // 親指キーも config reload で変更が反映される
    // （`Runtime::apply_config_update` が `config.general.{left,right}_thumb_key`
    // を再解決して `hook::set_thumb_vk_codes` を呼ぶ、本関数より後の処理）。
    // ここで `hook::thumb_vk_codes()`（前回の起動/reload時点のキャッシュ）を
    // 読むと、このreload内で親指キー自体を変更した場合に古い値のまま
    // BUG-140 の重複判定が行われ、新しい親指キーとの重複を見逃す
    // （code-review指摘、2026-09-13）。`apply_config_update`と同じ解決関数
    // で新しい config から直接導出し、名前解決に失敗した場合のみ
    // （`apply_config_update`側も同条件でこのreloadでは古い値を維持する
    // ため）キャッシュ値にフォールバックする。
    let (left_thumb_vk, right_thumb_vk) = match (
        crate::hook::resolve_thumb_key(&config.general.left_thumb_key),
        crate::hook::resolve_thumb_key(&config.general.right_thumb_key),
    ) {
        (Some((left, _)), Some((right, _))) => (left, right),
        _ => crate::hook::thumb_vk_codes(),
    };
    let (toggle, on, off) = init_ime_sync_keys(
        &config.keys.ime_detect,
        left_thumb_vk,
        right_thumb_vk,
        &mut diag,
    );
    let panic_trigger_combos = build_panic_trigger_combos(&ime_on, &ime_off);
    crate::panic_detect::set_panic_trigger_combos(panic_trigger_combos);

    crate::keymap::warn_on_engine_hotkey_collision(
        &config.keymaps,
        &engine_on,
        &engine_off,
        &ime_on,
        &ime_off,
        &ime_toggle,
        config.general.engine_toggle_hotkey.as_deref(),
        config.general.muhenkan_solo_tap_dedicated_fn_key.as_deref(),
    );
    let special_keys = SpecialKeyCombos {
        engine_on,
        engine_off,
        ime_on,
        ime_off,
        ime_toggle,
    };
    let mut apply_warnings: Vec<String> = Vec::new();
    let _ = with_app(|app| {
        apply_warnings = app.apply_config_update(&config, special_keys, toggle, on, off);
        // ADR-092 決定D Step4b前提条件3: MS-IME レジストリの Ctrl+Space/
        // Shift+Space トグル割当てを設定リロードのたびに再読みする
        // （stale化対策、apply_config_update が space_is_thumb_key を
        // 更新した直後に呼ぶ必要がある）。MS-IME/GJI は排他（決定A-2/A-3）
        // のため、現在確定している IME 種別が MS-IME の場合のみ読み直す
        // （`sync_ime_kind_from_observation` と同じガード）。
        let obs = crate::tsf::observer::tsf_obs();
        if obs.ime_kind_detected()
            && matches!(
                obs.active_ime_kind(),
                crate::tsf::observer::ActiveImeKind::MicrosoftIme
            )
        {
            message_handlers::sync_ime_toggle_auto_detect(app);
        }
        // GJI の config1.db は、打鍵時予測のキャッシュ（`KeymapCache`、版の変化だけで読み直す）が
        // 自分で追随するので、ここで再読みしない（ADR-191で`gji_charset_autodetect`の設定への反映は撤去済み。
        // 旧BUG-115 F4のコメントは実体が無くなっていた、レビュー指摘A-m3）。
    });

    for w in apply_warnings {
        diag.warn(w);
    }

    let layouts_dir = resolve_relative(&config.general.layouts_dir);
    match crate::LayoutEntry::scan_all(
        &layouts_dir,
        &mut diag,
        config.general.keyboard_model,
        &config.keystroke_macro,
        config.general.keystroke_sequence,
    ) {
        Ok(layouts) => {
            let _ = with_app(|app| app.reload_layouts(layouts, &config.general.default_layout));
        }
        Err(e) => tracing::warn!("Failed to rescan layouts on config reload: {e}"),
    }

    diag.report(config.general.startup_warning_notify);
    tracing::info!("Config reloaded successfully");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BUG-140: `right_thumb_key`と同じVKが`keys.ime_detect.on`にも登録されて
    /// いる場合、そのVKをsync keyから除外し警告することを固定する。
    #[test]
    fn init_ime_sync_keys_excludes_vk_shared_with_thumb_keys() {
        let henkan = VkCode::from_name("変換").expect("VK_CONVERT should parse");
        let muhenkan = VkCode::from_name("無変換").expect("VK_NONCONVERT should parse");
        let ime_on = VkCode::from_name("IMEオン").expect("VK_IME_ON should parse");

        let ime_detect = ImeDetectConfig {
            toggle: vec![],
            on: vec!["IMEオン".to_string(), "変換".to_string()],
            off: vec![],
        };
        let mut diag = StartupDiagnostics::new();
        let (_toggle, on, _off) = init_ime_sync_keys(&ime_detect, muhenkan, henkan, &mut diag);

        assert_eq!(
            on,
            vec![ime_on],
            "変換キーはthumb keyと重複するため除外される"
        );
        assert!(
            diag.warnings.iter().any(|w| w.contains("BUG-140")),
            "重複検出時はBUG-140を参照する警告を出す: {:?}",
            diag.warnings
        );
    }

    /// ADR-201 決定2: 未知のキー等(`load_warnings`)はログだけ(`notes`)、それ以外は警告(トレイに出る)。
    #[test]
    fn warn_config_routes_load_warnings_to_notes_only() {
        let mut diag = StartupDiagnostics::new();
        let load = vec!["未知のキー a".to_string()];
        diag.warn_config(
            &load,
            vec!["未知のキー a".to_string(), "解決できない値 b".to_string()],
        );
        assert_eq!(diag.notes, vec!["未知のキー a".to_string()]);
        assert_eq!(diag.warnings, vec!["解決できない値 b".to_string()]);
    }

    /// 重複が無い通常設定では、すべてのキーがそのまま採用され警告も出ない。
    #[test]
    fn init_ime_sync_keys_keeps_non_overlapping_keys() {
        let henkan = VkCode::from_name("変換").expect("VK_CONVERT should parse");
        let muhenkan = VkCode::from_name("無変換").expect("VK_NONCONVERT should parse");
        let ime_on = VkCode::from_name("IMEオン").expect("VK_IME_ON should parse");
        let ime_off = VkCode::from_name("IMEオフ").expect("VK_IME_OFF should parse");

        let ime_detect = ImeDetectConfig {
            toggle: vec![],
            on: vec!["IMEオン".to_string()],
            off: vec!["IMEオフ".to_string()],
        };
        let mut diag = StartupDiagnostics::new();
        let (_toggle, on, off) = init_ime_sync_keys(&ime_detect, muhenkan, henkan, &mut diag);

        assert_eq!(on, vec![ime_on]);
        assert_eq!(off, vec![ime_off]);
        assert!(
            diag.warnings.is_empty(),
            "重複が無ければ警告は出ない: {:?}",
            diag.warnings
        );
    }
}
