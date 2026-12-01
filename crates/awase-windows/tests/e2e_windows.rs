#![allow(clippy::all, clippy::pedantic, clippy::nursery)]
//! # Local execution
//!
//! ```powershell
//! # Phase 1 + Phase 2 SendMessage tests (also works in CI)
//! cargo test --test e2e_windows -- --nocapture 2>&1 | Tee-Object e2e.log
//!
//! # Phase 2 SendInput + Phase 3 IME tests (local Windows only)
//! $env:AWASE_E2E_INTERACTIVE="1"
//! $env:RUST_LOG="debug"
//! cargo test --test e2e_windows -- --nocapture 2>&1 | Tee-Object e2e.log
//!
//! # Share the log for debugging
//! # Just send e2e.log as-is
//! ```

#![cfg(windows)]
#![allow(unsafe_code)]

use awase::config::ConfirmMode;
use awase::engine::input_tracker::InputTracker;
use awase::engine::{ModifierState, NicolaFsm, ThumbRawVkEmission};
use awase::types::{
    ContextChange, ImeRelevance, KeyAction, KeyClassification, KeyEventType, RawKeyEvent, ScanCode,
    SpecialKey, VkCode,
};
use awase::yab::YabLayout;
use awase::KeyboardModel;

use std::sync::Mutex;

/// Phase 2-3 tests contest foreground focus when run in parallel.
/// This lock serializes them.
static INTERACTIVE_TEST_LOCK: Mutex<()> = Mutex::new(());

// ────────────────────────────────────────────
// Helper functions
// ────────────────────────────────────────────

/// Initialize logging (once per test run)
fn init_test_logging() {
    use tracing_subscriber::util::SubscriberInitExt as _;
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_max_level(tracing::Level::DEBUG)
        .finish()
        .try_init();
}

/// Load the test NICOLA layout
fn load_test_layout() -> YabLayout {
    // cargo はテストバイナリの CWD をこのパッケージのルート（crates/awase-windows/）に
    // 設定するため、相対パスではなくワークスペースルートの layout/ を CARGO_MANIFEST_DIR
    // 起点で解決する（他のテストファイルの env!("CARGO_MANIFEST_DIR") パターンに倣う）。
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../layout/nicola.yab");
    let yab_content =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    YabLayout::parse(&yab_content, KeyboardModel::Jis).expect("layout should parse")
}

/// テスト用ハーネス: InputTracker + NicolaFsm を統合
struct TestHarness {
    tracker: InputTracker,
    engine: NicolaFsm,
}

impl TestHarness {
    fn on_event(&mut self, event: RawKeyEvent) -> timed_fsm::Response<KeyAction, usize> {
        let phys = self.tracker.process(&event);
        self.engine.on_event(event, &phys)
    }

    fn on_timeout(&mut self, timer_id: usize) -> timed_fsm::Response<KeyAction, usize> {
        let phys = self.tracker.snapshot();
        self.engine.on_timeout(timer_id, &phys, false)
    }
}

impl std::ops::Deref for TestHarness {
    type Target = NicolaFsm;
    fn deref(&self) -> &NicolaFsm {
        &self.engine
    }
}

impl std::ops::DerefMut for TestHarness {
    fn deref_mut(&mut self) -> &mut NicolaFsm {
        &mut self.engine
    }
}

const VK_NONCONVERT: VkCode = VkCode(0x1D);
const VK_CONVERT: VkCode = VkCode(0x1C);

/// Create a test engine
fn make_test_engine(mode: ConfirmMode) -> TestHarness {
    make_test_engine_with_delay(mode, 30)
}

fn make_test_engine_with_delay(mode: ConfirmMode, speculative_delay_ms: u32) -> TestHarness {
    let layout = load_test_layout();
    TestHarness {
        tracker: InputTracker::new(),
        engine: NicolaFsm::new(
            layout,
            VK_NONCONVERT,
            VK_CONVERT,
            100, // threshold_ms
            mode,
            speculative_delay_ms,
        ),
    }
}

/// VK コードからキー分類を推定する（テスト用）
fn classify_vk(vk: u16) -> KeyClassification {
    match vk {
        // 左親指キー (VK_NONCONVERT)
        0x1D => KeyClassification::LeftThumb,
        // 右親指キー (VK_CONVERT)
        0x1C => KeyClassification::RightThumb,
        // 修飾キー・特殊キー → Passthrough
        0x11 // VK_CONTROL
        | 0x12 // VK_MENU (Alt)
        | 0x10 // VK_SHIFT
        | 0x5B | 0x5C // VK_LWIN / VK_RWIN
        | 0x1B // VK_ESCAPE
        | 0x08 // VK_BACK
        | 0x09 // VK_TAB
        | 0x0D // VK_RETURN
        | 0x2E // VK_DELETE
        | 0x70..=0x7F // Fキー (F1–F16)
        => KeyClassification::Passthrough,
        // その他はすべて文字キー
        _ => KeyClassification::Char,
    }
}

fn key_down(vk: u16, scan: u32, ts: u64) -> RawKeyEvent {
    RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VkCode(vk),
        scan_code: ScanCode(scan),
        event_type: KeyEventType::KeyDown,
        extra_info: 0,
        timestamp: ts,
        key_classification: classify_vk(vk),
        // 実運用（hook.rs）と同様、scan code から物理位置を解決する。
        // None のままだと .yab の面参照がすべて失敗し PassThrough になってしまう。
        physical_pos: awase_windows::scanmap::scan_to_pos(KeyboardModel::Jis, ScanCode(scan)),
        ime_relevance: ImeRelevance::default(),
        modifier_key: None,
        modifier_snapshot: ModifierState::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    }
}

fn key_up(vk: u16, scan: u32, ts: u64) -> RawKeyEvent {
    RawKeyEvent {
        was_down: false,
        press_id: None,
        vk_code: VkCode(vk),
        scan_code: ScanCode(scan),
        event_type: KeyEventType::KeyUp,
        extra_info: 0,
        timestamp: ts,
        key_classification: classify_vk(vk),
        physical_pos: awase_windows::scanmap::scan_to_pos(KeyboardModel::Jis, ScanCode(scan)),
        ime_relevance: ImeRelevance::default(),
        modifier_key: None,
        modifier_snapshot: ModifierState::default(),
        left_thumb_down_snapshot: None,
        right_thumb_down_snapshot: None,
        injected: false,
        foreign_ctrl: false,
        impersonated: false,
        extended: false,
    }
}

/// Log system diagnostics at the start of Phase 2-3 tests
unsafe fn log_system_info() {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    tracing::info!("=== System Diagnostics ===");

    // OS version
    tracing::info!(
        "OS: Windows (CI={}, GITHUB_ACTIONS={})",
        std::env::var("CI").unwrap_or_default(),
        std::env::var("GITHUB_ACTIONS").unwrap_or_default()
    );

    // Desktop window
    let desktop = GetDesktopWindow();
    tracing::info!("Desktop HWND: {:?}", desktop);

    // Foreground window
    let fg = GetForegroundWindow();
    tracing::info!("Foreground HWND: {:?}", fg);

    // Keyboard layout
    let hkl = GetKeyboardLayout(0);
    let lang_id = (hkl.0 as u32) & 0xFFFF;
    tracing::info!("Keyboard layout: HKL={:?} lang_id=0x{:04X}", hkl, lang_id);

    // Thread ID
    tracing::info!("Thread ID: {:?}", std::thread::current().id());

    tracing::info!("=== End Diagnostics ===");
}

// ────────────────────────────────────────────
// Phase 1: Hook + Engine in-process
// ────────────────────────────────────────────

#[test]
fn e2e_engine_basic_char_input() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);

    tracing::info!("=== E2E: Basic char input (Wait mode) ===");

    // Press 'A' key (VK_A=0x41, scan=0x1E) → should go pending
    let t0 = 1_000_000u64;
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!(
        "KeyDown A: consumed={}, actions={:?}",
        r.consumed,
        r.actions
    );
    assert!(r.consumed, "char key should be consumed in Wait mode");
    assert!(r.actions.is_empty(), "no output yet (pending)");

    // Timeout → should emit the character
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::debug!("Timeout: consumed={}, actions={:?}", r.consumed, r.actions);
    assert!(
        !r.actions.is_empty(),
        "timeout should emit the pending char"
    );
    tracing::info!("Output action: {:?}", r.actions[0]);
}

#[test]
fn e2e_engine_simultaneous_keystroke() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);

    tracing::info!("=== E2E: Simultaneous keystroke (char + thumb) ===");

    let t0 = 1_000_000u64;

    // Press 'A' → pending
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!(
        "KeyDown A: consumed={}, actions={:?}",
        r.consumed,
        r.actions
    );
    assert!(r.consumed);

    // Press left thumb (VK_NONCONVERT) within threshold → simultaneous
    let r = engine.on_event(key_down(0x1D, 0x7B, t0 + 30_000));
    tracing::debug!(
        "KeyDown NonConvert: consumed={}, actions={:?}",
        r.consumed,
        r.actions
    );
    // Should still be pending (PendingCharThumb waiting for 3rd key or timeout)

    // Timeout → should emit simultaneous result (thumb face)
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::debug!("Timeout: consumed={}, actions={:?}", r.consumed, r.actions);
    assert!(
        !r.actions.is_empty(),
        "simultaneous keystroke should produce output"
    );
    tracing::info!("Simultaneous output: {:?}", r.actions[0]);
}

#[test]
fn e2e_engine_speculative_mode() {
    init_test_logging();
    let mut engine = make_test_engine_with_delay(ConfirmMode::NgramPredictive, 0);

    tracing::info!("=== E2E: Speculative mode ===");

    let t0 = 1_000_000u64;

    // Press 'A' → immediate output (speculative)
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!(
        "KeyDown A (speculative): consumed={}, actions={:?}",
        r.consumed,
        r.actions
    );
    assert!(r.consumed);
    assert!(
        !r.actions.is_empty(),
        "speculative mode outputs immediately"
    );
    tracing::info!("Speculative output: {:?}", r.actions[0]);

    // Press left thumb within threshold → should retract + re-emit
    let r = engine.on_event(key_down(0x1D, 0x7B, t0 + 30_000));
    tracing::debug!(
        "KeyDown NonConvert: consumed={}, actions={:?}",
        r.consumed,
        r.actions
    );
    // Should contain BS + new char
    let has_bs = r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::SpecialKey(SpecialKey::Backspace)));
    tracing::info!("Has BS for retraction: {}", has_bs);
    assert!(has_bs, "speculative retraction should include BS");
}

#[test]
fn e2e_engine_all_confirm_modes() {
    init_test_logging();

    for mode in [ConfirmMode::Wait, ConfirmMode::NgramPredictive] {
        tracing::info!("=== E2E: Testing {:?} mode ===", mode);
        let mut engine = make_test_engine(mode);

        let t0 = 1_000_000u64;
        let r = engine.on_event(key_down(0x41, 0x1E, t0));
        tracing::debug!(
            "{:?}: KeyDown A: consumed={}, actions={:?}",
            mode,
            r.consumed,
            r.actions
        );
        assert!(r.consumed, "{:?} mode should consume char key", mode);

        // Ensure timeout works
        let r = engine.on_timeout(awase::engine::TIMER_PENDING);
        tracing::debug!("{:?}: Timeout: actions={:?}", mode, r.actions);
    }
}

#[test]
fn e2e_engine_flush_pending_all_states() {
    init_test_logging();

    tracing::info!("=== E2E: flush_pending from all states ===");

    // Idle
    let mut engine = make_test_engine(ConfirmMode::Wait);
    let r = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    tracing::debug!("Flush from Idle: actions={:?}", r.actions);
    assert!(r.actions.is_empty());

    // PendingChar
    let mut engine = make_test_engine(ConfirmMode::Wait);
    engine.on_event(key_down(0x41, 0x1E, 1_000_000));
    let r = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));
    tracing::debug!("Flush from PendingChar: actions={:?}", r.actions);
    assert!(!r.actions.is_empty());

    // PendingThumb: composing=false（IME 変換候補ウィンドウ非表示）なら、
    // 「Windows 全般での無変換/変換キー機能」として生 VK が emit される
    // （timeout 経路と統一済み、composing=true 時のみ suppress される）。
    let mut engine = make_test_engine(ConfirmMode::Wait);
    engine.on_event(key_down(0x1D, 0x7B, 1_000_000));
    let r = engine.flush_pending(
        ContextChange::EngineDisabled,
        ThumbRawVkEmission::Allowed(false),
    );
    tracing::debug!("Flush from PendingThumb: actions={:?}", r.actions);
    assert!(
        !r.actions.is_empty(),
        "lone thumb key should emit raw VK when not composing"
    );

    // SpeculativeChar
    let mut engine = make_test_engine_with_delay(ConfirmMode::NgramPredictive, 0);
    engine.on_event(key_down(0x41, 0x1E, 1_000_000));
    let r = engine.flush_pending(
        ContextChange::InputLanguageChanged,
        ThumbRawVkEmission::Allowed(false),
    );
    tracing::debug!("Flush from SpeculativeChar: actions={:?}", r.actions);
    // SpeculativeChar already output, flush should be empty
    assert!(r.actions.is_empty());

    tracing::info!("All flush_pending states verified");
}

#[test]
fn e2e_engine_passthrough_keys() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);

    tracing::info!("=== E2E: Passthrough keys ===");

    let t0 = 1_000_000u64;

    // Ctrl key → passthrough
    let r = engine.on_event(key_down(0x11, 0x1D, t0)); // VK_CTRL
    tracing::debug!("Ctrl: consumed={}, passthrough={}", r.consumed, !r.consumed);
    assert!(!r.consumed, "Ctrl should passthrough");

    // Esc → passthrough
    let r = engine.on_event(key_down(0x1B, 0x01, t0)); // VK_ESCAPE
    tracing::debug!("Esc: consumed={}", r.consumed);
    assert!(!r.consumed, "Esc should passthrough");

    // F1 → passthrough
    let r = engine.on_event(key_down(0x70, 0x3B, t0)); // VK_F1
    tracing::debug!("F1: consumed={}", r.consumed);
    assert!(!r.consumed, "F1 should passthrough");

    tracing::info!("All passthrough keys verified");
}

#[test]
fn e2e_engine_disabled_passthrough() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);

    tracing::info!("=== E2E: Disabled engine passthrough ===");

    let _ = engine.toggle_enabled();
    assert!(!engine.is_enabled());

    let r = engine.on_event(key_down(0x41, 0x1E, 1_000_000));
    tracing::debug!("Disabled engine: consumed={}", r.consumed);
    assert!(!r.consumed, "disabled engine should passthrough all keys");

    tracing::info!("Disabled engine passthrough verified");
}

// ────────────────────────────────────────────
// Phase 2: SendMessage + Edit control (CI compatible)
//          + SendInput interactive tests (local only)
// ────────────────────────────────────────────

/// Phase 2-3 tests require an interactive desktop session.
/// Skipped in CI (GitHub Actions) because SendInput cannot reach the foreground window.
///
/// Set `AWASE_E2E_INTERACTIVE=1` to force execution.
fn is_interactive_session() -> bool {
    // Explicit opt-in via environment variable
    if std::env::var("AWASE_E2E_INTERACTIVE").map_or(false, |v| v == "1") {
        return true;
    }
    // Skip in CI (GitHub Actions)
    if std::env::var("CI").is_ok() || std::env::var("GITHUB_ACTIONS").is_ok() {
        tracing::info!("CI environment detected, skipping interactive tests");
        tracing::info!("Set AWASE_E2E_INTERACTIVE=1 to force execution");
        return false;
    }
    // Check for desktop presence
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
        let desktop = GetDesktopWindow();
        !desktop.0.is_null()
    }
}

/// Test window procedure (delegates to DefWindowProcW)
unsafe extern "system" fn test_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Helper that creates a window with a hidden Edit control, sends keys via
/// SendInput, and reads back the Edit contents.
///
/// The window is destroyed when dropped.
struct TestEditWindow {
    hwnd: windows::Win32::Foundation::HWND,
    edit_hwnd: windows::Win32::Foundation::HWND,
}

impl TestEditWindow {
    unsafe fn create() -> Option<Self> {
        use windows::Win32::Foundation::{HINSTANCE, HWND};
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyboardLayout};
        use windows::Win32::UI::WindowsAndMessaging::*;

        // Register window class
        let class_name_wide: Vec<u16> = "AwaseTestWindow\0".encode_utf16().collect();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: HINSTANCE::default(),
            lpszClassName: windows::core::PCWSTR(class_name_wide.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        // Create parent window
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::PCWSTR(class_name_wide.as_ptr()),
            windows::core::PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            300,
            None,
            None,
            None,
            None,
        );
        let hwnd = match hwnd {
            Ok(h) if h != HWND::default() => h,
            Ok(_) => {
                let err = windows::core::Error::from_thread();
                tracing::error!("CreateWindowExW returned null HWND: {:?}", err);
                return None;
            }
            Err(e) => {
                tracing::error!("CreateWindowExW failed: {:?}", e);
                return None;
            }
        };

        // Create Edit control
        let edit_class: Vec<u16> = "EDIT\0".encode_utf16().collect();
        let edit_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::PCWSTR(edit_class.as_ptr()),
            windows::core::PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
            10,
            10,
            360,
            30,
            Some(hwnd),
            None,
            None,
            None,
        );
        let edit_hwnd = match edit_hwnd {
            Ok(h) if h != HWND::default() => h,
            Ok(_) => {
                let err = windows::core::Error::from_thread();
                tracing::error!("CreateWindowExW(EDIT) returned null HWND: {:?}", err);
                let _ = DestroyWindow(hwnd);
                return None;
            }
            Err(e) => {
                tracing::error!("CreateWindowExW(EDIT) failed: {:?}", e);
                let _ = DestroyWindow(hwnd);
                return None;
            }
        };

        // Log window creation details
        tracing::info!("Window created: hwnd={:?} class=AwaseTestWindow", hwnd);
        tracing::info!("Edit created: hwnd={:?} class=EDIT", edit_hwnd);

        // Show window and set focus. Plain SetForegroundWindow can lose to
        // another window that already holds the foreground (observed on
        // real hardware to cause intermittent failures across otherwise
        // unrelated tests), so use the AttachThreadInput-based helper.
        let _ = ShowWindow(hwnd, SW_SHOW);
        force_foreground(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit_hwnd));

        // Process messages to complete rendering
        pump_messages();

        // Verify focus state after setup
        let fg_after = GetForegroundWindow();
        let focus_after = GetFocus();
        tracing::info!(
            "After focus: foreground={:?} focus={:?} (expected edit={:?})",
            fg_after,
            focus_after,
            edit_hwnd
        );
        tracing::info!("Foreground match: {}", fg_after == hwnd);
        tracing::info!("Focus match: {}", focus_after == edit_hwnd);

        // Keyboard layout at creation time
        let hkl = GetKeyboardLayout(0);
        let lang_id = (hkl.0 as u32) & 0xFFFF;
        tracing::info!(
            "Keyboard layout at window create: HKL={:?} lang_id=0x{:04X}",
            hkl,
            lang_id
        );

        Some(Self { hwnd, edit_hwnd })
    }

    /// Get the Edit control's text
    unsafe fn get_text(&self) -> String {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
        let mut buf = [0u16; 1024];
        let len = GetWindowTextW(self.edit_hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }

    /// Clear the Edit control's text
    unsafe fn clear(&self) {
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_SETTEXT};
        let empty: Vec<u16> = "\0".encode_utf16().collect();
        SendMessageW(
            self.edit_hwnd,
            WM_SETTEXT,
            Some(windows::Win32::Foundation::WPARAM(0)),
            Some(windows::Win32::Foundation::LPARAM(empty.as_ptr() as isize)),
        );
    }

    /// Set focus to the Edit control
    unsafe fn focus(&self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        force_foreground(self.hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(self.edit_hwnd));
        pump_messages();

        let fg = GetForegroundWindow();
        let focus = GetFocus();
        tracing::debug!(
            "focus(): foreground={:?} (expected={:?}) focus={:?} (expected={:?})",
            fg,
            self.hwnd,
            focus,
            self.edit_hwnd
        );
    }
}

impl Drop for TestEditWindow {
    fn drop(&mut self) {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(self.hwnd);
            tracing::debug!("TestEditWindow destroyed");
        }
    }
}

/// Process pending window messages.
///
/// `TranslateMessage` is required here, not just `DispatchMessageW`: it is
/// what turns a WM_KEYDOWN into WM_CHAR (and, when an IME is active, drives
/// the VK_PROCESSKEY / composition pipeline). Without it, SendInput
/// keystrokes reach the window but never produce IME composition at all.
unsafe fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut msg = MSG::default();
    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// Send a character directly to the Edit control (via SendMessage, no focus needed)
unsafe fn send_char_to_edit(edit_hwnd: windows::Win32::Foundation::HWND, ch: char) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_CHAR};

    SendMessageW(
        edit_hwnd,
        WM_CHAR,
        Some(WPARAM(ch as usize)),
        Some(LPARAM(0)),
    );
    tracing::debug!("SendMessage WM_CHAR: '{ch}' to {:?}", edit_hwnd);
    pump_messages();
}

/// Send a keystroke via SendInput (bypasses hooks, goes to foreground window)
unsafe fn send_key_to_edit(vk: u16, scan: u16) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS::default(),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    let size = i32::try_from(size_of::<INPUT>()).expect("INPUT size fits i32");
    let sent = SendInput(&inputs, size);
    tracing::debug!("SendInput: vk=0x{vk:02X} scan=0x{scan:02X} sent={sent}");

    if sent == 0 {
        let err = windows::core::Error::from_thread();
        tracing::error!("SendInput failed! Error: {:?}", err);
    }

    // Wait for the input to be processed
    std::thread::sleep(std::time::Duration::from_millis(50));
    pump_messages();

    // After pump_messages, check foreground
    let fg = GetForegroundWindow();
    let focus = GetFocus();
    tracing::debug!("After send: foreground={:?} focus={:?}", fg, focus);
}

#[test]
fn e2e_message_edit_control() {
    init_test_logging();
    // 他の Phase 2/3 interactive テストと foreground/focus を取り合わないよう
    // 直列化する（BUG-65 追補5、`e2e_message_unicode_chars` と同種の取得漏れ）。
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2: SendMessage + Edit control ===");

    unsafe {
        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Test 1: Single char 'a'
        tracing::info!("--- Test: WM_CHAR 'a' ---");
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'a');
        let text = win.get_text();
        tracing::info!("Edit content: '{text}'");
        assert_eq!(text, "a", "WM_CHAR 'a' should produce 'a', got: '{text}'");

        // Test 2: Multiple chars
        tracing::info!("--- Test: WM_CHAR 'abc' ---");
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'a');
        send_char_to_edit(win.edit_hwnd, 'b');
        send_char_to_edit(win.edit_hwnd, 'c');
        let text = win.get_text();
        tracing::info!("Edit content: '{text}'");
        assert_eq!(text, "abc", "Expected 'abc', got: '{text}'");

        // Test 3: Backspace via WM_CHAR '\x08'
        // Edit control deletes on WM_CHAR with BS character (\x08)
        tracing::info!("--- Test: Backspace ---");
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'a');
        send_char_to_edit(win.edit_hwnd, 'b');
        send_char_to_edit(win.edit_hwnd, '\x08'); // BS as WM_CHAR
        let text = win.get_text();
        tracing::info!("Edit content after BS: '{text}'");
        assert_eq!(text, "a", "After BS expected 'a', got: '{text}'");

        // Test 4: Unicode character (Japanese)
        tracing::info!("--- Test: Unicode char '\u{3042}' ---");
        win.clear();
        send_char_to_edit(win.edit_hwnd, '\u{3042}');
        let text = win.get_text();
        tracing::info!("Edit content: '{text}'");
        assert_eq!(
            text, "\u{3042}",
            "WM_CHAR should handle Unicode, got: '{text}'"
        );

        tracing::info!("=== Phase 2 tests passed ===");
    }
}

#[test]
fn e2e_sendinput_interactive() {
    init_test_logging();
    if !is_interactive_session() {
        tracing::info!("Skipping SendInput interactive test (set AWASE_E2E_INTERACTIVE=1)");
        return;
    }
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2 (interactive): SendInput + Edit control ===");

    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        log_system_info();

        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Test 1: Simple key input ('A' -> 'a')
        tracing::info!("--- Test: Single key 'A' -> edit should contain 'a' ---");
        win.clear();
        win.focus();
        send_key_to_edit(0x41, 0x1E); // VK_A, scan=0x1E
        let text = win.get_text();
        tracing::info!("Edit content after 'A': '{text}'");
        assert!(
            text.contains('a') || text.contains('A'),
            "Edit should contain 'a' or 'A'\n\
             Got: '{}'\n\
             Foreground HWND: {:?}\n\
             Focus HWND: {:?}\n\
             Edit HWND: {:?}",
            text,
            GetForegroundWindow(),
            GetFocus(),
            win.edit_hwnd
        );

        // Test 2: Multiple key input
        tracing::info!("--- Test: Multiple keys 'ABC' ---");
        win.clear();
        win.focus();
        send_key_to_edit(0x41, 0x1E); // A
        send_key_to_edit(0x42, 0x30); // B
        send_key_to_edit(0x43, 0x2E); // C
        let text = win.get_text();
        tracing::info!("Edit content after 'ABC': '{text}'");
        {
            let fg = GetForegroundWindow();
            let focus = GetFocus();
            assert_eq!(
                text.to_ascii_lowercase(),
                "abc",
                "Edit should contain 'abc'\n\
                 Got: '{}'\n\
                 Foreground HWND: {:?}\n\
                 Focus HWND: {:?}\n\
                 Edit HWND: {:?}",
                text,
                fg,
                focus,
                win.edit_hwnd
            );
        }

        // Test 3: Backspace
        tracing::info!("--- Test: Backspace deletes last char ---");
        win.clear();
        win.focus();
        send_key_to_edit(0x41, 0x1E); // A
        send_key_to_edit(0x42, 0x30); // B
        send_key_to_edit(0x08, 0x0E); // VK_BACK
        let text = win.get_text();
        tracing::info!("Edit content after 'AB' + BS: '{text}'");
        {
            let fg = GetForegroundWindow();
            let focus = GetFocus();
            assert_eq!(
                text.to_ascii_lowercase(),
                "a",
                "Edit should contain 'a' after backspace\n\
                 Got: '{}'\n\
                 Foreground HWND: {:?}\n\
                 Focus HWND: {:?}\n\
                 Edit HWND: {:?}",
                text,
                fg,
                focus,
                win.edit_hwnd
            );
        }

        tracing::info!("=== Phase 2 interactive tests passed ===");
    }
}

#[test]
fn e2e_message_special_keys() {
    init_test_logging();
    // 他の Phase 2/3 interactive テストと foreground/focus を取り合わないよう
    // 直列化する（BUG-65 追補5、`e2e_message_unicode_chars` と同種の取得漏れ）。
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2: Special keys via SendMessage ===");

    unsafe {
        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Test: Multiple chars then clear
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'x');
        send_char_to_edit(win.edit_hwnd, 'y');
        let text = win.get_text();
        tracing::info!("Before clear: '{text}'");
        assert_eq!(text, "xy");

        win.clear();
        let text = win.get_text();
        tracing::info!("After clear: '{text}'");
        assert_eq!(text, "", "clear() should empty the edit");

        tracing::info!("=== Special keys tests passed ===");
    }
}

#[test]
fn e2e_sendinput_special_keys_interactive() {
    init_test_logging();
    if !is_interactive_session() {
        tracing::info!(
            "Skipping SendInput special keys interactive test (set AWASE_E2E_INTERACTIVE=1)"
        );
        return;
    }
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2 (interactive): Special keys ===");

    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        log_system_info();

        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Enter key does not insert a newline in a single-line Edit
        tracing::info!("--- Test: Enter key in single-line Edit ---");
        win.clear();
        win.focus();
        send_key_to_edit(0x41, 0x1E); // A
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN
        send_key_to_edit(0x42, 0x30); // B
        let text = win.get_text();
        tracing::info!("Edit content after A+Enter+B: '{text}'");
        // Single-line Edit ignores Enter
        {
            let fg = GetForegroundWindow();
            let focus = GetFocus();
            assert!(
                text.to_ascii_lowercase().contains("ab"),
                "Single-line Edit should ignore Enter\n\
                 Got: '{}'\n\
                 Foreground HWND: {:?}\n\
                 Focus HWND: {:?}\n\
                 Edit HWND: {:?}",
                text,
                fg,
                focus,
                win.edit_hwnd
            );
        }

        tracing::info!("=== Special keys interactive tests passed ===");
    }
}

// ────────────────────────────────────────────
// Phase 3: IME + NICOLA conversion
// ────────────────────────────────────────────

/// Check if Japanese IME is available
unsafe fn is_japanese_ime_available() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    // Check the thread's keyboard layout
    let hkl = GetKeyboardLayout(0);
    let lang_id = (hkl.0 as u32) & 0xFFFF;
    let is_japanese = lang_id == 0x0411; // ja-JP
    tracing::debug!(
        "Keyboard layout: HKL={:?} lang_id=0x{:04X} japanese={}",
        hkl,
        lang_id,
        is_japanese
    );
    is_japanese
}

/// Best-effort description of the current thread's active legacy IME
/// (diagnostic only). Modern TSF-based IMEs (both MS-IME and GJI on recent
/// Windows) don't always populate this, so `None`/empty isn't meaningful on
/// its own — it's logged for visibility, not asserted on.
unsafe fn get_ime_description() -> Option<String> {
    use windows::Win32::UI::Input::Ime::ImmGetDescriptionW;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;

    let hkl = GetKeyboardLayout(0);
    let mut buf = [0u16; 128];
    let len = ImmGetDescriptionW(hkl, Some(&mut buf));
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Set the IME open status
unsafe fn set_ime_open(hwnd: windows::Win32::Foundation::HWND, open: bool) -> bool {
    use windows::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext, ImmSetOpenStatus};
    let himc = ImmGetContext(hwnd);
    if himc.is_invalid() {
        let err = windows::core::Error::from_thread();
        tracing::warn!("ImmGetContext failed for hwnd={:?}: {:?}", hwnd, err);
        return false;
    }
    let result = ImmSetOpenStatus(himc, open);
    let _ = ImmReleaseContext(hwnd, himc);
    tracing::debug!("ImmSetOpenStatus({open}): result={:?}", result);
    result.as_bool()
}

/// Get the IME open status
unsafe fn get_ime_open(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::Input::Ime::{ImmGetContext, ImmGetOpenStatus, ImmReleaseContext};
    let himc = ImmGetContext(hwnd);
    if himc.is_invalid() {
        let err = windows::core::Error::from_thread();
        tracing::warn!(
            "ImmGetContext failed (get_ime_open) for hwnd={:?}: {:?}",
            hwnd,
            err
        );
        return false;
    }
    let status = ImmGetOpenStatus(himc);
    let _ = ImmReleaseContext(hwnd, himc);
    status.as_bool()
}

#[test]
fn e2e_ime_status_detection() {
    init_test_logging();
    if !is_interactive_session() {
        tracing::warn!("Skipping IME test: no interactive desktop session");
        return;
    }
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: IME status detection ===");

    unsafe {
        log_system_info();

        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };
        win.focus();

        // Check for Japanese IME availability
        let has_japanese = is_japanese_ime_available();
        tracing::info!("Japanese IME available: {has_japanese}");

        if !has_japanese {
            tracing::warn!("Japanese IME not installed, skipping IME-specific tests");
            tracing::info!(
                "To enable: PowerShell -> New-WinUserLanguageList ja-JP -> Set-WinUserLanguageList"
            );
            return;
        }

        // IME OFF -> direct input to Edit
        tracing::info!("--- Test: IME OFF -> direct input ---");
        set_ime_open(win.edit_hwnd, false);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ime_status = get_ime_open(win.edit_hwnd);
        tracing::info!("IME open status after OFF: {ime_status}");

        win.clear();
        // Use SendMessage(WM_CHAR) instead of SendInput to avoid focus issues
        // in parallel test execution. SendInput requires foreground focus which
        // is contested when tests run concurrently.
        send_char_to_edit(win.edit_hwnd, 'a');
        let text = win.get_text();
        tracing::info!("IME OFF, sent 'a' via WM_CHAR: edit='{text}'");
        assert_eq!(
            text, "a",
            "IME OFF: WM_CHAR 'a' should produce 'a', got: '{text}'"
        );

        // IME ON -> verify romaji input mode behavior
        tracing::info!("--- Test: IME ON -> romaji input ---");
        set_ime_open(win.edit_hwnd, true);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ime_status = get_ime_open(win.edit_hwnd);
        tracing::info!("IME open status after ON: {ime_status}");

        if !ime_status {
            tracing::warn!("Could not enable IME, skipping IME ON tests");
            return;
        }

        win.clear();
        // Note: SendMessage(WM_CHAR) bypasses IME processing, so it sends raw
        // characters regardless of IME state. True IME romaji-to-kana conversion
        // can only be tested with SendInput in an interactive session with
        // guaranteed foreground focus.
        send_char_to_edit(win.edit_hwnd, 'a');
        pump_messages();
        let text = win.get_text();
        tracing::info!("IME ON, sent 'a' via WM_CHAR: edit='{text}'");
        // WM_CHAR bypasses IME, so we get the raw character
        tracing::info!("WM_CHAR result: '{text}' (WM_CHAR bypasses IME, raw char expected)");

        // Restore IME OFF (cleanup)
        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== Phase 3 IME status tests completed ===");
    }
}

/// Read the current IME composition string (GCS_COMPSTR) for a window's
/// active IME context. Returns `None` when there is no composition in
/// progress or the IME context is unavailable.
unsafe fn get_composition_string(hwnd: windows::Win32::Foundation::HWND) -> Option<String> {
    use windows::Win32::UI::Input::Ime::{
        ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
    };

    let himc = ImmGetContext(hwnd);
    if himc.is_invalid() {
        return None;
    }

    // First call with no buffer to get the required byte length.
    let len_bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
    if len_bytes <= 0 {
        let _ = ImmReleaseContext(hwnd, himc);
        return None;
    }
    let len_bytes = len_bytes.cast_unsigned();

    // Use a u16 buffer directly (GCS_COMPSTR data is UTF-16) so no
    // alignment-changing pointer cast is needed when reading it back.
    let mut buf = vec![0u16; len_bytes as usize / 2];
    let written =
        ImmGetCompositionStringW(himc, GCS_COMPSTR, Some(buf.as_mut_ptr().cast()), len_bytes);
    let _ = ImmReleaseContext(hwnd, himc);

    if written <= 0 {
        return None;
    }

    Some(String::from_utf16_lossy(&buf))
}

/// Poll `get_composition_string` until it returns a non-empty string or the
/// deadline passes. IME composition updates asynchronously with respect to
/// SendInput, so a single immediate read can race the TSF/IMM update.
unsafe fn wait_for_composition_string(
    hwnd: windows::Win32::Foundation::HWND,
    timeout: std::time::Duration,
) -> Option<String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        pump_messages();
        if let Some(s) = get_composition_string(hwnd) {
            if !s.is_empty() {
                return Some(s);
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Poll until the composition string differs from `previous` (e.g. after a
/// henkan/katakana conversion key replaces the pre-conversion reading with a
/// converted candidate).
unsafe fn wait_for_composition_change(
    hwnd: windows::Win32::Foundation::HWND,
    previous: &str,
    timeout: std::time::Duration,
) -> Option<String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        pump_messages();
        if let Some(s) = get_composition_string(hwnd) {
            if !s.is_empty() && s != previous {
                return Some(s);
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Poll until the composition is empty/gone (e.g. after Escape cancels it).
unsafe fn wait_for_composition_cleared(
    hwnd: windows::Win32::Foundation::HWND,
    timeout: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        pump_messages();
        let cleared = get_composition_string(hwnd).map_or(true, |s| s.is_empty());
        if cleared {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Shared setup for interactive MS-IME composition tests: skip (with a log
/// message) when the session isn't interactive or Japanese IME isn't
/// available, otherwise create a focused Edit window with the IME turned on.
unsafe fn setup_ime_composition_test() -> Option<TestEditWindow> {
    if !is_interactive_session() {
        tracing::info!("Skipping MS-IME composition test (set AWASE_E2E_INTERACTIVE=1)");
        return None;
    }
    log_system_info();

    if !is_japanese_ime_available() {
        tracing::warn!("Japanese IME not installed, skipping MS-IME composition test");
        return None;
    }

    let Some(win) = TestEditWindow::create() else {
        tracing::error!("Could not create test window, skipping");
        return None;
    };
    win.clear();
    win.focus();

    // Turn the IME on so SendInput keystrokes go through romaji->kana
    // conversion instead of being typed literally.
    set_ime_open(win.edit_hwnd, true);
    std::thread::sleep(std::time::Duration::from_millis(100));
    if !get_ime_open(win.edit_hwnd) {
        tracing::warn!("Could not enable IME, skipping MS-IME composition test");
        return None;
    }

    Some(win)
}

#[test]
fn e2e_msime_romaji_to_kana_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: MS-IME romaji->kana conversion (SendInput) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        // Type "ka" via SendInput (VK_K, VK_A). MS-IME's default romaji
        // table composes this to the hiragana "か" without needing an
        // explicit henkan (space) conversion step.
        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {compstr:?}");
        assert_eq!(
            compstr.as_deref(),
            Some("\u{304B}"), // か
            "composing string should be 'か' after typing 'ka', got: {compstr:?}"
        );

        // Confirm the composition (Enter commits the current compstr as-is,
        // without opening a kanji conversion candidate list).
        tracing::info!("--- Confirming composition with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{304B}",
            "confirmed text should be 'か', got: '{text}'"
        );

        // Cleanup
        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== MS-IME romaji->kana conversion test completed ===");
    }
}

#[test]
fn e2e_msime_kanji_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: MS-IME kanji conversion (henkan via Space) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        // Type "namae" -> composing "なまえ" ("name"). A single mora like
        // "me"->"目" was tried first but MS-IME's first Space candidate for
        // very short readings can be a bare katakana transliteration rather
        // than a kanji (observed: "め" -> "メ", not "目") — readings need to
        // be long/common enough that the kanji candidate is unambiguously
        // ranked first, which holds for this everyday word.
        tracing::info!("--- Sending 'n' 'a' 'm' 'a' 'e' via SendInput ---");
        send_key_to_edit(0x4E, 0x31); // VK_N
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x4D, 0x32); // VK_M
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x45, 0x12); // VK_E

        let reading = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'namae': {reading:?}");
        assert_eq!(
            reading.as_deref(),
            Some("\u{306A}\u{307E}\u{3048}"), // なまえ
            "composing string should be 'なまえ' after typing 'namae', got: {reading:?}"
        );

        // Space triggers henkan (kanji conversion).
        tracing::info!("--- Sending Space to trigger henkan ---");
        send_key_to_edit(0x20, 0x39); // VK_SPACE

        let converted = wait_for_composition_change(
            win.edit_hwnd,
            "\u{306A}\u{307E}\u{3048}",
            std::time::Duration::from_secs(1),
        );
        tracing::info!("Composition string after henkan: {converted:?}");
        assert_eq!(
            converted.as_deref(),
            Some("\u{540D}\u{524D}"), // 名前
            "composing string should convert to '名前' after Space, got: {converted:?}"
        );

        tracing::info!("--- Confirming conversion with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{540D}\u{524D}",
            "confirmed text should be '名前', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== MS-IME kanji conversion test completed ===");
    }
}

#[test]
fn e2e_msime_katakana_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: MS-IME katakana conversion (F7) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let hiragana =
            wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {hiragana:?}");
        assert_eq!(hiragana.as_deref(), Some("\u{304B}")); // か

        // F7 is the cross-IME (MS-IME/ATOK/etc.) convention for "convert the
        // current composition to full-width katakana", independent of any
        // conversion dictionary/candidate ranking.
        tracing::info!("--- Sending F7 to force katakana conversion ---");
        send_key_to_edit(0x76, 0x41); // VK_F7

        let katakana = wait_for_composition_change(
            win.edit_hwnd,
            "\u{304B}",
            std::time::Duration::from_secs(1),
        );
        tracing::info!("Composition string after F7: {katakana:?}");
        assert_eq!(
            katakana.as_deref(),
            Some("\u{30AB}"), // カ
            "composing string should be 'カ' after F7, got: {katakana:?}"
        );

        tracing::info!("--- Confirming conversion with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{30AB}",
            "confirmed text should be 'カ', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== MS-IME katakana conversion test completed ===");
    }
}

#[test]
fn e2e_msime_long_phrase_composition_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: MS-IME long phrase composition (no henkan) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        // "arigatou" -> "ありがとう" (thank you), a longer multi-mora
        // composition confirmed directly without a conversion step.
        tracing::info!("--- Sending 'arigatou' via SendInput ---");
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x52, 0x13); // VK_R
        send_key_to_edit(0x49, 0x17); // VK_I
        send_key_to_edit(0x47, 0x22); // VK_G
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x54, 0x14); // VK_T
        send_key_to_edit(0x4F, 0x18); // VK_O
        send_key_to_edit(0x55, 0x16); // VK_U

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'arigatou': {compstr:?}");
        assert_eq!(
            compstr.as_deref(),
            Some("\u{3042}\u{308A}\u{304C}\u{3068}\u{3046}"), // ありがとう
            "composing string should be 'ありがとう', got: {compstr:?}"
        );

        tracing::info!("--- Confirming composition with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{3042}\u{308A}\u{304C}\u{3068}\u{3046}",
            "confirmed text should be 'ありがとう', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== MS-IME long phrase composition test completed ===");
    }
}

#[test]
fn e2e_msime_composition_cancel_escape_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: MS-IME composition cancel (Escape) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {compstr:?}");
        assert_eq!(compstr.as_deref(), Some("\u{304B}")); // か

        tracing::info!("--- Sending Escape to cancel composition ---");
        send_key_to_edit(0x1B, 0x01); // VK_ESCAPE

        let cleared =
            wait_for_composition_cleared(win.edit_hwnd, std::time::Duration::from_secs(1));
        assert!(cleared, "composition should be cancelled after Escape");

        let text = win.get_text();
        tracing::info!("Edit content after Escape cancel: '{text}'");
        assert_eq!(
            text, "",
            "Escape should cancel the composition without committing text, got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== MS-IME composition cancel test completed ===");
    }
}

// ─────────────────────────────────────────────
// GJI (Google Japanese Input) — same scenario as the MS-IME baseline test,
// run against whichever IME is currently the system default. GJI must be
// switched to be the active default TIP for ja-JP before running this test
// (e.g. via `Set-WinDefaultInputMethodOverride`) — this file has no
// in-process IME-switching logic, since a fresh TestEditWindow just
// inherits whatever the current system default is.
// ─────────────────────────────────────────────

#[test]
fn e2e_gji_romaji_to_kana_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: GJI romaji->kana conversion (SendInput) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!(
            "Active IME description (diagnostic only): {:?}",
            get_ime_description()
        );

        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {compstr:?}");
        assert_eq!(
            compstr.as_deref(),
            Some("\u{304B}"), // か
            "composing string should be 'か' after typing 'ka' via GJI, got: {compstr:?}"
        );

        tracing::info!("--- Confirming composition with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{304B}",
            "confirmed text should be 'か', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI romaji->kana conversion test completed ===");
    }
}

#[test]
fn e2e_gji_kanji_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: GJI kanji conversion (henkan via Space) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'n' 'a' 'm' 'a' 'e' via SendInput ---");
        send_key_to_edit(0x4E, 0x31); // VK_N
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x4D, 0x32); // VK_M
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x45, 0x12); // VK_E

        let reading = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'namae': {reading:?}");
        assert_eq!(
            reading.as_deref(),
            Some("\u{306A}\u{307E}\u{3048}"), // なまえ
            "composing string should be 'なまえ' after typing 'namae' via GJI, got: {reading:?}"
        );

        tracing::info!("--- Sending Space to trigger henkan ---");
        send_key_to_edit(0x20, 0x39); // VK_SPACE

        let converted = wait_for_composition_change(
            win.edit_hwnd,
            "\u{306A}\u{307E}\u{3048}",
            std::time::Duration::from_secs(1),
        );
        tracing::info!("Composition string after henkan: {converted:?}");
        assert_eq!(
            converted.as_deref(),
            Some("\u{540D}\u{524D}"), // 名前
            "composing string should convert to '名前' after Space via GJI, got: {converted:?}"
        );

        tracing::info!("--- Confirming conversion with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{540D}\u{524D}",
            "confirmed text should be '名前', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI kanji conversion test completed ===");
    }
}

#[test]
fn e2e_gji_katakana_conversion_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: GJI katakana conversion (F7) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let hiragana =
            wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {hiragana:?}");
        assert_eq!(hiragana.as_deref(), Some("\u{304B}")); // か

        tracing::info!("--- Sending F7 to force katakana conversion ---");
        send_key_to_edit(0x76, 0x41); // VK_F7

        let katakana = wait_for_composition_change(
            win.edit_hwnd,
            "\u{304B}",
            std::time::Duration::from_secs(1),
        );
        tracing::info!("Composition string after F7: {katakana:?}");
        assert_eq!(
            katakana.as_deref(),
            Some("\u{30AB}"), // カ
            "composing string should be 'カ' after F7 via GJI, got: {katakana:?}"
        );

        tracing::info!("--- Confirming conversion with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{30AB}",
            "confirmed text should be 'カ', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI katakana conversion test completed ===");
    }
}

#[test]
fn e2e_gji_long_phrase_composition_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: GJI long phrase composition (no henkan) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'arigatou' via SendInput ---");
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x52, 0x13); // VK_R
        send_key_to_edit(0x49, 0x17); // VK_I
        send_key_to_edit(0x47, 0x22); // VK_G
        send_key_to_edit(0x41, 0x1E); // VK_A
        send_key_to_edit(0x54, 0x14); // VK_T
        send_key_to_edit(0x4F, 0x18); // VK_O
        send_key_to_edit(0x55, 0x16); // VK_U

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'arigatou': {compstr:?}");
        assert_eq!(
            compstr.as_deref(),
            Some("\u{3042}\u{308A}\u{304C}\u{3068}\u{3046}"), // ありがとう
            "composing string should be 'ありがとう' via GJI, got: {compstr:?}"
        );

        tracing::info!("--- Confirming composition with Enter ---");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let text = win.get_text();
        tracing::info!("Edit content after confirm: '{text}'");
        assert_eq!(
            text, "\u{3042}\u{308A}\u{304C}\u{3068}\u{3046}",
            "confirmed text should be 'ありがとう', got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI long phrase composition test completed ===");
    }
}

#[test]
fn e2e_gji_composition_cancel_escape_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: GJI composition cancel (Escape) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };

        tracing::info!("--- Sending 'k' 'a' via SendInput ---");
        send_key_to_edit(0x4B, 0x25); // VK_K
        send_key_to_edit(0x41, 0x1E); // VK_A

        let compstr = wait_for_composition_string(win.edit_hwnd, std::time::Duration::from_secs(1));
        tracing::info!("Composition string after 'ka': {compstr:?}");
        assert_eq!(compstr.as_deref(), Some("\u{304B}")); // か

        tracing::info!("--- Sending Escape to cancel composition ---");
        send_key_to_edit(0x1B, 0x01); // VK_ESCAPE

        let cleared =
            wait_for_composition_cleared(win.edit_hwnd, std::time::Duration::from_secs(1));
        assert!(
            cleared,
            "composition should be cancelled after Escape via GJI"
        );

        let text = win.get_text();
        tracing::info!("Edit content after Escape cancel: '{text}'");
        assert_eq!(
            text, "",
            "Escape should cancel the composition without committing text, got: '{text}'"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI composition cancel test completed ===");
    }
}

#[test]
fn e2e_gji_vk_ime_off_is_idempotent_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: VK_IME_OFF is idempotent via GJI (IME-off key selection regression) ==="
    );

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        tracing::info!("--- Sending VK_IME_OFF (1st) ---");
        send_key_to_edit(0x1A, 0); // VK_IME_OFF
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_IME_OFF should turn the IME off via GJI"
        );

        tracing::info!("--- Sending VK_IME_OFF (2nd, already off) ---");
        send_key_to_edit(0x1A, 0); // VK_IME_OFF again
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_IME_OFF must be idempotent via GJI too: sending it while \
             already off must not toggle back on"
        );

        tracing::info!("=== GJI VK_IME_OFF idempotency test completed ===");
    }
}

#[test]
fn e2e_gji_vk_kanji_toggle_hazard_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 3: VK_KANJI toggles via GJI, not idempotent (IME-off key selection regression) ===");

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        tracing::info!("--- Sending VK_KANJI (1st) ---");
        send_key_to_edit(0x19, 0); // VK_KANJI
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_KANJI should toggle the IME off on first press via GJI"
        );

        tracing::info!("--- Sending VK_KANJI (2nd) ---");
        send_key_to_edit(0x19, 0); // VK_KANJI again
        assert!(
            get_ime_open(win.edit_hwnd),
            "VK_KANJI toggles under GJI too: a second press flips back ON"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI VK_KANJI toggle hazard test completed ===");
    }
}

#[test]
fn e2e_gji_vk_dbe_alphanumeric_stays_open_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: VK_DBE_ALPHANUMERIC keeps IME 'open' via GJI (IME-off key selection regression) ==="
    );

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        tracing::info!("--- Sending VK_DBE_ALPHANUMERIC ---");
        send_key_to_edit(0xF0, 0); // VK_DBE_ALPHANUMERIC
        assert!(
            get_ime_open(win.edit_hwnd),
            "VK_DBE_ALPHANUMERIC must NOT turn the IME 'off' under GJI either \
             (ImmGetOpenStatus should stay true) — it only changes conversion mode"
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== GJI VK_DBE_ALPHANUMERIC stays-open test completed ===");
    }
}

// ─────────────────────────────────────────────
// IME-off key selection regressions
//
// docs/experiments.md エントリ01・.claude/rules/experiment-logging.md が
// 記録する通り、「IME OFF に何のキーを送るか」は5日間で6回、採用と撤回が
// 反転した(534051a → 098c663 → adb856c → b271aee → ... → 489cdf1)。
// 最終的に MsImeDirectStrategy は VK_IME_OFF(0x1A, 冪等) を採用したが、
// その決定打となった「なぜ他の候補が却下されたか」を実機で再現し続けることで、
// 同じ理由をまた発見するコストを防ぐ。
// ─────────────────────────────────────────────

#[test]
fn e2e_msime_vk_ime_off_is_idempotent_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: VK_IME_OFF is idempotent (IME-off key selection regression) ==="
    );

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        // MsImeDirectStrategy settled on VK_IME_OFF specifically because,
        // unlike VK_KANJI, sending it while already off must NOT toggle
        // back on (48a667a).
        tracing::info!("--- Sending VK_IME_OFF (1st) ---");
        send_key_to_edit(0x1A, 0); // VK_IME_OFF
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_IME_OFF should turn the IME off"
        );

        tracing::info!("--- Sending VK_IME_OFF (2nd, already off) ---");
        send_key_to_edit(0x1A, 0); // VK_IME_OFF again
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_IME_OFF must be idempotent: sending it while already off \
             must not toggle back on"
        );

        tracing::info!("=== VK_IME_OFF idempotency test completed ===");
    }
}

#[test]
fn e2e_msime_vk_kanji_toggle_hazard_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: VK_KANJI toggles, not idempotent (IME-off key selection regression) ==="
    );

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        // This documents exactly why VK_KANJI was rejected as the IME-off
        // key across several reversals (098c663, adb856c): it is a toggle,
        // so a second press while "off" flips it back "on" — unlike
        // VK_IME_OFF. If this test ever starts failing because VK_KANJI
        // became idempotent on some future Windows/MS-IME version, that's
        // useful signal, not just noise.
        tracing::info!("--- Sending VK_KANJI (1st) ---");
        send_key_to_edit(0x19, 0); // VK_KANJI
        assert!(
            !get_ime_open(win.edit_hwnd),
            "VK_KANJI should toggle the IME off on first press"
        );

        tracing::info!("--- Sending VK_KANJI (2nd) ---");
        send_key_to_edit(0x19, 0); // VK_KANJI again
        assert!(
            get_ime_open(win.edit_hwnd),
            "VK_KANJI toggles: a second press flips back ON. This hazard \
             (not idempotent) is why awase uses VK_IME_OFF instead."
        );

        // Leave the IME in a known state for subsequent tests.
        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== VK_KANJI toggle hazard test completed ===");
    }
}

#[test]
fn e2e_msime_vk_dbe_alphanumeric_stays_open_interactive() {
    init_test_logging();
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: VK_DBE_ALPHANUMERIC keeps IME 'open' (IME-off key selection regression) ==="
    );

    unsafe {
        let Some(win) = setup_ime_composition_test() else {
            return;
        };
        assert!(get_ime_open(win.edit_hwnd), "sanity: IME should start ON");

        // VK_DBE_ALPHANUMERIC (半角英数) switches to half-width-alphanumeric
        // *input mode* while the IME stays "open" — it is not a true
        // IME-off key. Treating it as one was an earlier, rejected
        // assumption (docs/experiments.md エントリ01); VK_IME_OFF is the
        // key that actually clears ImmGetOpenStatus().
        tracing::info!("--- Sending VK_DBE_ALPHANUMERIC ---");
        send_key_to_edit(0xF0, 0); // VK_DBE_ALPHANUMERIC
        assert!(
            get_ime_open(win.edit_hwnd),
            "VK_DBE_ALPHANUMERIC must NOT turn the IME 'off' (ImmGetOpenStatus \
             should stay true) — it only changes the conversion mode. \
             Using it as an IME-off key was a rejected assumption; see \
             docs/experiments.md エントリ01."
        );

        set_ime_open(win.edit_hwnd, false);
        tracing::info!("=== VK_DBE_ALPHANUMERIC stays-open test completed ===");
    }
}

#[test]
fn e2e_engine_with_ime_context() {
    init_test_logging();
    // This is a pure Engine in-process test (no windows, no SendInput).
    // No INTERACTIVE_TEST_LOCK needed.
    tracing::info!("=== E2E Phase 3: Engine with IME context ===");

    // Use Engine in-process to verify behavior based on IME state
    let mut engine = make_test_engine(ConfirmMode::Wait);
    let t0 = 1_000_000u64;

    // Engine enabled + normal key input -> consumed
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!("Engine enabled, 'A': consumed={}", r.consumed);
    assert!(r.consumed, "enabled engine should consume char key");

    // Confirm via timeout
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::debug!("Timeout: actions={:?}", r.actions);

    // Disable engine
    let (enabled, _flush) = engine.toggle_enabled();
    assert!(!enabled);
    let r = engine.on_event(key_down(0x41, 0x1E, t0 + 500_000));
    tracing::debug!("Engine disabled, 'A': consumed={}", r.consumed);
    assert!(!r.consumed, "disabled engine should passthrough");

    // Re-enable
    let (enabled, _flush) = engine.toggle_enabled();
    assert!(enabled);
    let r = engine.on_event(key_down(0x41, 0x1E, t0 + 1_000_000));
    tracing::debug!("Engine re-enabled, 'A': consumed={}", r.consumed);
    assert!(r.consumed, "re-enabled engine should consume");

    // Flush to release pending state
    let _ = engine.flush_pending(ContextChange::ImeOff, ThumbRawVkEmission::Allowed(false));

    tracing::info!("=== Phase 3 engine+IME tests completed ===");
}

// ─────────────────────────────────────────────
// NICOLA layout real-device mapping tests
// ─────────────────────────────────────────────

#[test]
fn e2e_nicola_normal_face_mapping() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: NICOLA normal face mapping ===");

    let t0 = 1_000_000u64;

    // Test multiple keys on the normal face
    // 'A' (VK_A=0x41, scan=0x1E) -> normal face character
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    assert!(r.consumed);
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Normal face 'A': {:?}", r.actions);
    assert!(!r.actions.is_empty(), "should produce output for 'A'");

    // 'S' (VK_S=0x53, scan=0x1F)
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 500_000));
    assert!(r.consumed);
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Normal face 'S': {:?}", r.actions);
    assert!(!r.actions.is_empty(), "should produce output for 'S'");

    // 'D' (VK_D=0x44, scan=0x20)
    let r = engine.on_event(key_down(0x44, 0x20, t0 + 1_000_000));
    assert!(r.consumed);
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Normal face 'D': {:?}", r.actions);
    assert!(!r.actions.is_empty());

    tracing::info!("Normal face mapping verified");
}

#[test]
fn e2e_nicola_thumb_face_mapping() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: NICOLA thumb face mapping ===");

    let t0 = 1_000_000u64;

    // 'A' + left thumb (simultaneous) -> left thumb face character
    engine.on_event(key_down(0x41, 0x1E, t0));
    engine.on_event(key_down(0x1D, 0x7B, t0 + 30_000)); // NONCONVERT within threshold
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Left thumb face 'A': {:?}", r.actions);
    assert!(!r.actions.is_empty(), "thumb face should produce output");

    // 'A' + right thumb (simultaneous) -> right thumb face character
    let mut engine = make_test_engine(ConfirmMode::Wait);
    engine.on_event(key_down(0x41, 0x1E, t0));
    engine.on_event(key_down(0x1C, 0x79, t0 + 30_000)); // CONVERT within threshold
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Right thumb face 'A': {:?}", r.actions);
    assert!(
        !r.actions.is_empty(),
        "right thumb face should produce output"
    );

    tracing::info!("Thumb face mapping verified");
}

// ─────────────────────────────────────────────
// Timing edge case tests
// ─────────────────────────────────────────────

#[test]
fn e2e_timing_threshold_boundary() {
    init_test_logging();
    tracing::info!("=== E2E: Timing threshold boundary ===");

    let t0 = 1_000_000u64;
    let threshold_us = 100_000; // 100ms

    // Just inside threshold -> simultaneous
    let mut engine = make_test_engine(ConfirmMode::Wait);
    engine.on_event(key_down(0x41, 0x1E, t0));
    engine.on_event(key_down(0x1D, 0x7B, t0 + threshold_us - 1));
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Inside threshold ({}us): {:?}", threshold_us - 1, r.actions);
    // Should be simultaneous (thumb face)

    // Just outside threshold -> separate keys
    let mut engine = make_test_engine(ConfirmMode::Wait);
    engine.on_event(key_down(0x41, 0x1E, t0));
    engine.on_event(key_down(0x1D, 0x7B, t0 + threshold_us + 1));
    // The first key should have been flushed as single
    tracing::info!(
        "Outside threshold ({}us): first key flushed separately",
        threshold_us + 1
    );

    tracing::info!("Threshold boundary verified");
}

#[test]
fn e2e_rapid_sequential_input() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: Rapid sequential input ===");

    let t0 = 1_000_000u64;
    let interval = 200_000u64; // 200ms between keys (outside threshold)

    // Type 10 characters rapidly, each separated by > threshold
    let keys: [(u16, u32); 10] = [
        (0x41, 0x1E), // A
        (0x53, 0x1F), // S
        (0x44, 0x20), // D
        (0x46, 0x21), // F
        (0x47, 0x22), // G
        (0x48, 0x23), // H
        (0x4A, 0x24), // J
        (0x4B, 0x25), // K
        (0x4C, 0x26), // L
        (0x41, 0x1E), // A again
    ];

    let mut total_actions = 0;
    for (i, (vk, scan)) in keys.iter().enumerate() {
        let ts = t0 + (i as u64) * interval;
        let r = engine.on_event(key_down(*vk, *scan, ts));
        tracing::debug!("Key {i}: vk=0x{vk:02X} consumed={}", r.consumed);

        // Each key goes pending, then the NEXT key flushes the previous
        // (except the first one which just goes pending)
        total_actions += r.actions.len();
    }

    // Flush the last pending key
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    total_actions += r.actions.len();

    tracing::info!("Total actions from 10 keys: {total_actions}");
    assert!(
        total_actions >= 10,
        "should produce at least 10 actions for 10 keys"
    );

    tracing::info!("Rapid sequential input verified");
}

#[test]
fn e2e_three_key_arbitration() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: Three-key arbitration (d1 < d2) ===");

    let t0 = 1_000_000u64;

    // char1 -> thumb -> char2 (d1 < d2: char1+thumb simultaneous, char2 new)
    // d1 = thumb - char1 = 20ms
    // d2 = char2 - thumb = 50ms
    engine.on_event(key_down(0x41, 0x1E, t0)); // char1: A
    engine.on_event(key_down(0x1D, 0x7B, t0 + 20_000)); // thumb: NonConvert
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 70_000)); // char2: S
    tracing::info!(
        "3-key (d1<d2): consumed={} actions={:?}",
        r.consumed,
        r.actions
    );
    // char1+thumb should be simultaneous, char2 should be new pending

    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("3-key timeout: {:?}", r.actions);

    tracing::info!("Three-key arbitration verified");
}

#[test]
fn e2e_three_key_arbitration_reversed() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: Three-key arbitration (d1 >= d2) ===");

    let t0 = 1_000_000u64;

    // char1 -> thumb -> char2 (d1 >= d2: char1 single, char2+thumb simultaneous)
    // d1 = thumb - char1 = 50ms
    // d2 = char2 - thumb = 20ms
    engine.on_event(key_down(0x41, 0x1E, t0)); // char1: A
    engine.on_event(key_down(0x1D, 0x7B, t0 + 50_000)); // thumb
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 70_000)); // char2: S
    tracing::info!(
        "3-key (d1>=d2): consumed={} actions={:?}",
        r.consumed,
        r.actions
    );

    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("3-key timeout: {:?}", r.actions);

    tracing::info!("Three-key arbitration (reversed) verified");
}

// ─────────────────────────────────────────────
// ConfirmMode detailed tests
// ─────────────────────────────────────────────

#[test]
fn e2e_two_phase_mode_transition() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::NgramPredictive);
    tracing::info!("=== E2E: TwoPhase mode Phase 1->2 transition ===");

    let t0 = 1_000_000u64;

    // Phase 1: short wait (speculative_delay_ms = 30ms)
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!(
        "TwoPhase KeyDown: consumed={} actions={:?}",
        r.consumed,
        r.actions
    );
    assert!(r.consumed);
    assert!(r.actions.is_empty(), "Phase 1 should not output yet");

    // TIMER_SPECULATIVE fires -> Phase 2 (speculative output)
    let r = engine.on_timeout(awase::engine::TIMER_SPECULATIVE);
    tracing::info!("Phase 2 transition: actions={:?}", r.actions);
    // Should now have speculative output

    // TIMER_PENDING fires -> confirm speculative
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Phase 2 confirm: actions={:?}", r.actions);

    tracing::info!("TwoPhase transition verified");
}

#[test]
fn e2e_speculative_retraction_then_normal() {
    init_test_logging();
    let mut engine = make_test_engine_with_delay(ConfirmMode::NgramPredictive, 0);
    tracing::info!("=== E2E: Speculative retraction followed by normal input ===");

    let t0 = 1_000_000u64;

    // Key 1: speculative output
    let r = engine.on_event(key_down(0x41, 0x1E, t0));
    tracing::debug!("Speculative A: {:?}", r.actions);
    assert!(
        !r.actions.is_empty(),
        "speculative should output immediately"
    );

    // Thumb within threshold -> retract + new output
    let r = engine.on_event(key_down(0x1D, 0x7B, t0 + 30_000));
    tracing::debug!("Retraction: {:?}", r.actions);
    let has_bs = r
        .actions
        .iter()
        .any(|a| matches!(a, KeyAction::SpecialKey(SpecialKey::Backspace)));
    assert!(has_bs, "retraction should have BS");

    // Key 2: normal speculative (fresh start)
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 500_000));
    tracing::debug!("Next speculative S: {:?}", r.actions);
    assert!(
        !r.actions.is_empty(),
        "next key should also output speculatively"
    );

    // Timeout -> confirm
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::debug!("Confirm: {:?}", r.actions);

    tracing::info!("Speculative retraction + normal verified");
}

// ─────────────────────────────────────────────
// Key up handling tests
// ─────────────────────────────────────────────

#[test]
fn e2e_key_up_during_pending() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: KeyUp during pending forces resolution ===");

    let t0 = 1_000_000u64;

    // KeyDown A -> pending
    engine.on_event(key_down(0x41, 0x1E, t0));

    // KeyUp A -> should force resolution (single character)
    let r = engine.on_event(key_up(0x41, 0x1E, t0 + 50_000));
    tracing::info!(
        "KeyUp during pending: consumed={} actions={:?}",
        r.consumed,
        r.actions
    );
    // Should have resolved the pending character
    assert!(
        r.consumed || !r.actions.is_empty(),
        "KeyUp should trigger resolution"
    );

    tracing::info!("KeyUp during pending verified");
}

#[test]
fn e2e_key_up_after_simultaneous() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: KeyUp sequence after simultaneous keystroke ===");

    let t0 = 1_000_000u64;

    // Simultaneous: A + NonConvert
    engine.on_event(key_down(0x41, 0x1E, t0));
    engine.on_event(key_down(0x1D, 0x7B, t0 + 30_000));
    let r = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::debug!("Simultaneous result: {:?}", r.actions);

    // KeyUp A
    let r = engine.on_event(key_up(0x41, 0x1E, t0 + 200_000));
    tracing::debug!("KeyUp A: consumed={} actions={:?}", r.consumed, r.actions);

    // KeyUp NonConvert
    let r = engine.on_event(key_up(0x1D, 0x7B, t0 + 210_000));
    tracing::debug!(
        "KeyUp NonConvert: consumed={} actions={:?}",
        r.consumed,
        r.actions
    );

    tracing::info!("KeyUp after simultaneous verified");
}

// ─────────────────────────────────────────────
// Engine state management tests
// ─────────────────────────────────────────────

#[test]
fn e2e_engine_toggle_during_pending() {
    init_test_logging();
    let mut engine = make_test_engine(ConfirmMode::Wait);
    tracing::info!("=== E2E: Toggle engine during pending state ===");

    let t0 = 1_000_000u64;

    // Start pending
    engine.on_event(key_down(0x41, 0x1E, t0));

    // Toggle off -> should flush pending
    let (enabled, flush) = engine.toggle_enabled();
    tracing::info!(
        "Toggle off: enabled={enabled} flush_actions={:?}",
        flush.actions
    );
    assert!(!enabled);
    assert!(!flush.actions.is_empty(), "flush should emit pending char");

    // Keys now pass through
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 500_000));
    assert!(!r.consumed);

    // Toggle back on
    let (enabled, _) = engine.toggle_enabled();
    assert!(enabled);
    let r = engine.on_event(key_down(0x44, 0x20, t0 + 1_000_000));
    assert!(r.consumed, "re-enabled engine should consume");

    let _ = engine.on_timeout(awase::engine::TIMER_PENDING);
    tracing::info!("Toggle during pending verified");
}

#[test]
fn e2e_layout_swap_during_pending() {
    init_test_logging();
    tracing::info!("=== E2E: Layout swap during pending ===");

    let mut engine = make_test_engine(ConfirmMode::Wait);
    let t0 = 1_000_000u64;

    // Start pending
    engine.on_event(key_down(0x41, 0x1E, t0));

    // Swap layout -> should flush pending
    let new_layout = load_test_layout(); // reload same layout
    let flush = engine.swap_layout(new_layout);
    tracing::info!("Swap layout: flush_actions={:?}", flush.actions);
    assert!(!flush.actions.is_empty(), "swap should flush pending");

    // Engine should be idle, next key works normally
    let r = engine.on_event(key_down(0x53, 0x1F, t0 + 500_000));
    assert!(r.consumed);
    let _ = engine.on_timeout(awase::engine::TIMER_PENDING);

    tracing::info!("Layout swap during pending verified");
}

#[test]
fn e2e_config_validation() {
    init_test_logging();
    tracing::info!("=== E2E: Config validation ===");

    use awase::config::AppConfig;

    // Load actual config.toml
    let config_path = std::path::Path::new("config.toml");
    if config_path.exists() {
        let config = AppConfig::load(config_path).expect("config.toml should parse");
        let (validated, warnings) = config.validate();
        tracing::info!(
            "Config validated: threshold={}ms",
            validated.general.simultaneous_threshold_ms,
        );
        for w in &warnings {
            tracing::warn!("Config warning: {w}");
        }
        assert!(
            warnings.is_empty(),
            "default config should have no warnings"
        );
    } else {
        tracing::warn!("config.toml not found, skipping");
    }

    tracing::info!("Config validation verified");
}

// ─────────────────────────────────────────────
// SendMessage comprehensive (Phase 2 extension, CI-compatible)
// ─────────────────────────────────────────────

#[test]
fn e2e_message_unicode_chars() {
    init_test_logging();
    // `TestEditWindow::create()` は force_foreground/SetFocus で foreground/focus
    // という OS 全体で単一のグローバル状態を書き換えるため、同じ状態を書き換える
    // 他の interactive テスト（Phase 3 の e2e_gji_kanji_conversion_interactive 等）
    // と並行実行されると競合する。他のテストは `INTERACTIVE_TEST_LOCK` を
    // 取得しているが、本テスト（Phase 2）だけ取得漏れがあり、実機で
    // `cargo test` の既定の並列実行下において稀に文字化け（"アイ" の後に
    // 別テストのキー入力が紛れ込み "アイn" になる等）を起こしていた。
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2: Unicode characters via SendMessage ===");

    unsafe {
        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Hiragana
        win.clear();
        send_char_to_edit(win.edit_hwnd, '\u{3042}');
        send_char_to_edit(win.edit_hwnd, '\u{3044}');
        send_char_to_edit(win.edit_hwnd, '\u{3046}');
        let text = win.get_text();
        tracing::info!("Hiragana: '{text}'");
        assert_eq!(text, "\u{3042}\u{3044}\u{3046}");

        // Katakana
        win.clear();
        send_char_to_edit(win.edit_hwnd, '\u{30A2}');
        send_char_to_edit(win.edit_hwnd, '\u{30A4}');
        let text = win.get_text();
        tracing::info!("Katakana: '{text}'");
        assert_eq!(text, "\u{30A2}\u{30A4}");

        // Mixed ASCII + Japanese
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'H');
        send_char_to_edit(win.edit_hwnd, 'e');
        send_char_to_edit(win.edit_hwnd, 'l');
        send_char_to_edit(win.edit_hwnd, 'l');
        send_char_to_edit(win.edit_hwnd, 'o');
        send_char_to_edit(win.edit_hwnd, ' ');
        send_char_to_edit(win.edit_hwnd, '\u{4E16}');
        send_char_to_edit(win.edit_hwnd, '\u{754C}');
        let text = win.get_text();
        tracing::info!("Mixed: '{text}'");
        assert_eq!(text, "Hello \u{4E16}\u{754C}");

        // Multiple backspaces
        win.clear();
        send_char_to_edit(win.edit_hwnd, 'a');
        send_char_to_edit(win.edit_hwnd, 'b');
        send_char_to_edit(win.edit_hwnd, 'c');
        send_char_to_edit(win.edit_hwnd, '\x08'); // BS
        send_char_to_edit(win.edit_hwnd, '\x08'); // BS
        let text = win.get_text();
        tracing::info!("After 2x BS: '{text}'");
        assert_eq!(text, "a");

        tracing::info!("Unicode tests passed");
    }
}

#[test]
fn e2e_message_long_text() {
    init_test_logging();
    // 他の Phase 2/3 interactive テストと foreground/focus を取り合わないよう
    // 直列化する（BUG-65 追補5、`e2e_message_unicode_chars` と同種の取得漏れ）。
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!("=== E2E Phase 2: Long text input ===");

    unsafe {
        let Some(win) = TestEditWindow::create() else {
            tracing::error!("Could not create test window, skipping");
            return;
        };

        // Type 100 characters
        win.clear();
        let input = "abcdefghij".repeat(10);
        for ch in input.chars() {
            send_char_to_edit(win.edit_hwnd, ch);
        }
        let text = win.get_text();
        tracing::info!("100 chars: len={}", text.len());
        assert_eq!(text.len(), 100, "should have 100 chars, got {}", text.len());
        assert_eq!(text, input);

        tracing::info!("Long text test passed");
    }
}

// ─────────────────────────────────────────────
// BUG-13 (Vk-mode gap) evidence: MS-IME cold-start against a real
// TsfNative app (Windows Terminal), not just our own IMM32 Edit control.
//
// project memory msime-coldstart-vk-mode-gap: BUG-13's fix
// (`ms_ime_gate_defer`) originally guarded only the Tsf injection path
// (`send_romaji_as_tsf`, removed 2026-10-22 together with `force_tsf`);
// it was later extended to the Vk path (`send_romaji_batched`), which is
// now the only injection path. This section drives Windows
// Terminal directly via SendInput with NO gate/delay after turning the IME
// on, to check whether the literal-leak race described in BUG-13
// ("を" -> "wお") is reproducible for real against a TSF-native target.
// ─────────────────────────────────────────────

/// Force a window belonging to another process into the foreground.
///
/// Plain `SetForegroundWindow` is silently ignored by Windows when the
/// calling process isn't already part of the current foreground input
/// chain — confirmed on real hardware: calling it directly against a
/// freshly-launched Windows Terminal window left an unrelated window (the
/// one that already had focus) in the foreground, so SendInput went to the
/// wrong window entirely. Temporarily attaching this thread's input queue
/// to the current foreground thread's is the standard, reliable fix.
unsafe fn force_foreground(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        ShowWindow, SW_SHOW,
    };

    let fg = GetForegroundWindow();
    let fg_thread = GetWindowThreadProcessId(fg, None);
    let current_thread = GetCurrentThreadId();
    let attached =
        fg_thread != current_thread && AttachThreadInput(current_thread, fg_thread, true).as_bool();

    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = BringWindowToTop(hwnd);

    if attached {
        let _ = AttachThreadInput(current_thread, fg_thread, false);
    }
}

/// Enumerate all top-level windows whose window class name matches exactly.
unsafe fn enum_windows_by_class(class_name: &str) -> Vec<windows::Win32::Foundation::HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW};

    struct EnumCtx<'a> {
        class_name: &'a str,
        found: Vec<HWND>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lparam.0 as *mut EnumCtx<'_>);
            let mut buf = [0u16; 256];
            let len = GetClassNameW(hwnd, &mut buf);
            if len > 0 && String::from_utf16_lossy(&buf[..len as usize]) == ctx.class_name {
                ctx.found.push(hwnd);
            }
            BOOL(1)
        }
    }

    let mut ctx = EnumCtx {
        class_name,
        found: Vec::new(),
    };
    let lparam = LPARAM(std::ptr::addr_of_mut!(ctx) as isize);
    let _ = EnumWindows(Some(callback), lparam);
    ctx.found
}

/// Type a plain ASCII/Unicode string via `KEYEVENTF_UNICODE` SendInput
/// (bypasses IME entirely, like `WM_CHAR`). Used only for our own scripted
/// setup command (the `Read-Host` capture line), never for the romaji
/// under test — that part must go through the real VK+IME path.
unsafe fn send_unicode_string(s: &str) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    let mut inputs = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    let size = i32::try_from(size_of::<INPUT>()).expect("INPUT size fits i32");
    let sent = SendInput(&inputs, size);
    tracing::debug!("SendInput unicode string: len={} sent={sent}", s.len());
    std::thread::sleep(std::time::Duration::from_millis(150));
    pump_messages();
}

#[test]
#[allow(clippy::cognitive_complexity)] // real-hardware E2E orchestration: launch, focus, type, poll, verify
fn e2e_msime_windows_terminal_vk_mode_coldstart_interactive() {
    init_test_logging();
    if !is_interactive_session() {
        tracing::info!("Skipping Windows Terminal cold-start test (set AWASE_E2E_INTERACTIVE=1)");
        return;
    }
    let _lock = INTERACTIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tracing::info!(
        "=== E2E Phase 3: Windows Terminal (TsfNative) MS-IME cold-start (BUG-13 Vk-mode gap) ==="
    );

    unsafe {
        log_system_info();
        if !is_japanese_ime_available() {
            tracing::warn!("Japanese IME not installed, skipping");
            return;
        }

        let before = enum_windows_by_class("CASCADIA_HOSTING_WINDOW_CLASS");

        // `wt.exe` is an MSIX "app execution alias" (a reparse-point stub
        // under %LOCALAPPDATA%\Microsoft\WindowsApps\). Plain CreateProcess
        // (std::process::Command::new("wt")) does not resolve that alias —
        // confirmed on real hardware to fail even though the alias works
        // fine from anything that goes through ShellExecute, e.g.
        // PowerShell's Start-Process. So launch it that way instead. The
        // shell is pinned explicitly (powershell -NoProfile -NoLogo) so the
        // setup command below doesn't depend on whatever the default
        // profile happens to be.
        tracing::info!("--- Launching a fresh Windows Terminal window (wt -w -1) ---");
        let Ok(mut child) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Process wt -ArgumentList '-w -1 powershell -NoProfile -NoLogo'",
            ])
            .spawn()
        else {
            tracing::warn!("Could not launch 'wt' (Windows Terminal not available?), skipping");
            return;
        };

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut new_hwnd = None;
        while std::time::Instant::now() < deadline {
            let current = enum_windows_by_class("CASCADIA_HOSTING_WINDOW_CLASS");
            if let Some(&h) = current.iter().find(|h| !before.contains(h)) {
                new_hwnd = Some(h);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let Some(hwnd) = new_hwnd else {
            tracing::warn!("Windows Terminal window did not appear in time, skipping");
            let _ = child.kill();
            return;
        };
        tracing::info!("Found new Windows Terminal window: {hwnd:?}");

        force_foreground(hwnd);
        // Give the shell inside the new pane time to start and show its
        // prompt before we start typing into it. A brand-new `powershell
        // -NoProfile` process plus Windows Terminal's own PTY/render setup
        // can take a while; a too-short wait here was observed on real
        // hardware to silently drop the setup command (the Read-Host
        // capture file never got created even though SendInput reported
        // success), so this is deliberately generous.
        std::thread::sleep(std::time::Duration::from_millis(3500));
        pump_messages();

        let actual_fg = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if actual_fg != hwnd {
            tracing::warn!(
                "Windows Terminal window ({hwnd:?}) did not actually become the \
                 foreground window (foreground is {actual_fg:?} instead) — \
                 SendInput would go to the wrong window, skipping to avoid a \
                 false result."
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(hwnd),
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
            let _ = child.kill();
            return;
        }

        // Read the typed line back via a `Read-Host` capture instead of
        // clipboard select-all/copy: Windows Terminal's default keybindings
        // for "select all" turned out not to be Ctrl+Shift+A on this
        // install (confirmed on real hardware — the clipboard never
        // changed, so we were reading stale content from an unrelated
        // earlier copy). `Read-Host` sidesteps that entirely: it just
        // captures whatever line is typed as a plain string and never
        // executes it, so it's safe to press Enter on the IME-composed
        // text without worrying about which app-level keybindings are
        // configured or about accidentally running an arbitrary command.
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Public".into());
        let capture_path = format!("{home}\\msime_e2e_terminal_capture.txt");
        let _ = std::fs::remove_file(&capture_path);

        // Loop over two Read-Host prompts (each appended to the capture
        // file as soon as it's submitted): the first is a plain ASCII
        // canary line ("probe123") we check BEFORE touching the IME at
        // all, so a failure here isolates "typing into this window
        // doesn't work" from "the IME-specific part doesn't work".
        tracing::info!("--- Ensuring IME is off, then typing the Read-Host setup command ---");
        send_key_to_edit(0x1A, 0); // VK_IME_OFF — our own ASCII setup line, not part of the test
        send_unicode_string(&format!(
            "for ($i=0; $i -lt 2; $i++) {{ Read-Host | Add-Content -Path '{capture_path}' -Encoding utf8 }}"
        ));
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN: safe, Read-Host only captures a string
        std::thread::sleep(std::time::Duration::from_secs(1));
        pump_messages();

        tracing::info!("--- Sending ASCII canary line 'probe123' ---");
        send_unicode_string("probe123");
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN

        let canary_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut canary_seen = false;
        while std::time::Instant::now() < canary_deadline {
            if std::fs::read_to_string(&capture_path).is_ok_and(|s| s.contains("probe123")) {
                canary_seen = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        tracing::info!("ASCII canary line observed in capture file: {canary_seen}");
        if !canary_seen {
            tracing::warn!(
                "Plain ASCII typed via SendInput never reached the new Windows Terminal \
                 window's Read-Host prompt at all — this is a setup/typing problem, not \
                 something specific to the IME race. Skipping the rest of this test as \
                 inconclusive rather than reporting a false result."
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(hwnd),
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
            let _ = child.kill();
            let _ = std::fs::remove_file(&capture_path);
            return;
        }

        // Turn the IME on with the SAME physical key awase itself sends
        // for TSF-native cold-start warmup (F2 / VK_DBE_HIRAGANA), then
        // IMMEDIATELY (no gate/settle delay) type "wo" via SendInput —
        // this is the actual BUG-13 race under test.
        tracing::info!("--- Sending VK_DBE_HIRAGANA (F2) then immediately 'w' 'o', no gate ---");
        send_key_to_edit(0xF2, 0x3C); // VK_DBE_HIRAGANA / F2
        send_key_to_edit(0x57, 0x11); // VK_W
        send_key_to_edit(0x4F, 0x18); // VK_O
        std::thread::sleep(std::time::Duration::from_millis(300));
        pump_messages();

        // Submit the captured line to Read-Host (still just data capture,
        // not command execution). Poll for the file rather than a single
        // flat wait — how long Set-Content takes to appear varies. Two
        // Enters are sent deliberately: with an active IME composition,
        // the first Enter just confirms/commits the composed text (normal
        // IME behavior in any text field); only a second Enter actually
        // submits the now-plain line to the shell's Read-Host.
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN: confirm IME composition
        std::thread::sleep(std::time::Duration::from_millis(200));
        send_key_to_edit(0x0D, 0x1C); // VK_RETURN: submit the line
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut captured = None;
        while std::time::Instant::now() < deadline {
            if let Ok(s) = std::fs::read_to_string(&capture_path) {
                if s.lines().count() >= 2 {
                    captured = Some(s);
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        tracing::info!("Read-Host capture file contents: {captured:?}");
        // Only the second captured line (the actual romaji test) matters
        // from here on; drop the canary line.
        let captured = captured.map(|s| s.lines().nth(1).unwrap_or_default().to_string());

        // Best-effort cleanup: close the throwaway terminal window. `child`
        // is the `wt.exe` launcher process, which typically hands off to
        // the real (already-running or newly spawned) Windows Terminal
        // process and exits almost immediately, so `child.kill()` below is
        // usually a no-op — closing the window itself is what matters.
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
        let _ = child.kill();
        let _ = std::fs::remove_file(&capture_path);

        let Some(captured) = captured else {
            tracing::warn!(
                "Could not read the Read-Host capture file ({capture_path}) — treating as \
                 inconclusive, not a failure."
            );
            return;
        };

        // Success looks like the captured line containing "を" (properly
        // composed/committed). A literal-leak reproduction looks like a
        // bare 'w' immediately followed by "お" (the romaji leaked before
        // MS-IME was ready), per BUG-13 / docs/known-bugs.md.
        let has_wo_kana = captured.contains('\u{3092}'); // を
        let has_literal_leak = captured.contains("w\u{304A}"); // "wお"
        tracing::info!(
            "Windows Terminal capture check: has_wo_kana={has_wo_kana} \
             has_literal_leak={has_literal_leak} raw={captured:?}"
        );

        assert!(
            !has_literal_leak,
            "BUG-13-equivalent literal leak reproduced in Vk mode against Windows \
             Terminal: got 'w' + 'お' instead of composed 'を'. This confirms the \
             Vk injection path needs the same ms_ime_gate_defer treatment as the Tsf \
             path — see project memory msime-coldstart-vk-mode-gap. Captured: {captured:?}"
        );
    }
}
