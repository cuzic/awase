//! `--mode=immcomp`(BUG-219 の追加調査、ci/imm-read-composition 専用): IME が実際に開いている
//! (入力中の文字がある・変換中・候補窓が出ている)ときに、IMM の開閉の読みが「閉」を返すかを測る。awase は起動しない。
//!
//! 読み手は 2 つ。
//!  - 別プロセスの読み手(`--immcomp-reader=<path>`、awase と同じ「入力先と別プロセスから前面を読む」条件)。
//!    `--immcomp-every=MS`(既定 15ms)ごとに 1 行 `<ms> <prod> <raw> <prod_conv> <raw_conv> <cand>` を書く。
//!    prod = awase の prefetch と同じ `read_ime_state_full_with_timeout(300ms)`、raw = 門前払いなしの
//!    `WM_IME_CONTROL(IMC_GETOPENSTATUS / IMC_GETCONVERSIONMODE)`。cand = 見えている候補窓らしい窓のクラス名(無ければ `-`)。
//!  - 自プロセスの入力欄(edit/multi/rich/tsf)のときだけ、同じプロセスの別スレッドから `ImmGetContext(child)` →
//!    `ImmGetOpenStatus` / `ImmGetConversionStatus` / `ImmGetCompositionStringW(GCS_COMPSTR)` の長さ(himc)。
//!
//! 操作(正解は操作の列で決まる。入力中の文字がある間は「開」):
//!  1. 低速の列: k,a,s,i を打つ(op `a`)→ 1300ms → 変換(VK_CONVERT、op `b`)→ Space(`c1`)→ Space(`c2`)→ 変換(`c3`)→
//!     Enter(`d`、5 秒読む)→ 本文に確定文字が出たか(ASCII でない文字があり `kasi` が無い)で試行の有効性を決める。
//!  2. 高速の列: k,a,s,i → 100ms 後に変換(`b_fast`、実利用の「打ってすぐ変換」)→ Enter で確定し同様に有効性を決める。
//!  3. Backspace の列: k,a,s,i → BS,BS で空にする(`e`)→ k,a,Enter で「か」が出るか(開のまま)。
//!  4. 対照(入力していない状態): 開/閉にそろえ → 半角/全角・Ctrl+半角/全角・IME ON・IME OFF のどれかを押す(`ctl_*`)→
//!     1300ms 読む → k,a,Enter で実状態(か=開、ka=閉)を決める。
//!
//! 記録は `immcomp` 行(op ごと、`ext`=[[dt,prod,raw,prod_conv,raw_conv,cand],…]、`own`=[[dt,open,conv,complen],…]、
//! dt は操作のキーを押した時刻からの ms)。集計は tools/e2e/ime_key_matrix/check_immcomp.py。

use std::io::{BufRead as _, Seek as _, Write as _};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmGetConversionStatus, ImmGetDefaultIMEWnd,
    ImmGetOpenStatus, ImmReleaseContext, GCS_COMPSTR, IME_CONVERSION_MODE, IME_SENTENCE_MODE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    IsWindowVisible, SendMessageTimeoutW, GUITHREADINFO, SEND_MESSAGE_TIMEOUT_FLAGS,
};

use crate::{
    arg_value, clear_text, focus_ok, has_flag, hwnd_of, press, read_text_maybe_settled, rec,
    refocus, send_key, sleep_ms, target, turn_ime_on, CHILD,
};

const VK_IME_OFF: u32 = 0x1A;
const KEY_K: (u32, u16) = (0x4B, 0x25);
const KEY_A: (u32, u16) = (0x41, 0x1E);
const KEY_S: (u32, u16) = (0x53, 0x1F);
const KEY_I: (u32, u16) = (0x49, 0x17);
const KEY_RETURN: (u32, u16) = (0x0D, 0x1C);
const KEY_SPACE: (u32, u16) = (0x20, 0x39);
const KEY_BACK: (u32, u16) = (0x08, 0x0E);
const KEY_ESC: (u32, u16) = (0x1B, 0x01);
const KEY_CONVERT: (u32, u16) = (0x1C, 0x79);
const KEY_HZ: (u32, u16) = (0x19, 0x29);
const KEY_LCTRL: (u32, u16) = (0xA2, 0x1D);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

fn tri(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "1",
        Some(false) => "0",
        None => "n",
    }
}

fn hex(v: Option<u32>) -> String {
    v.map_or_else(|| "n".to_owned(), |c| format!("{c:#x}"))
}

/// 素の読み: 前面スレッドの hwndFocus の既定 IME 窓へ `WM_IME_CONTROL`。(open, conv)。
fn raw_read() -> (Option<bool>, Option<u32>) {
    const WM_IME_CONTROL: u32 = 0x0283;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    // SAFETY: 前面窓の既定 IME 窓へ短いタイムアウト付きで同期送信するだけ(読み取り専用)。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return (None, None);
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut info = GUITHREADINFO {
            cbSize: u32::try_from(size_of::<GUITHREADINFO>()).unwrap_or(0),
            ..Default::default()
        };
        let target: HWND =
            if GetGUIThreadInfo(tid, &raw mut info).is_ok() && !info.hwndFocus.0.is_null() {
                info.hwndFocus
            } else {
                fg
            };
        let ime_wnd = ImmGetDefaultIMEWnd(target);
        if ime_wnd.0.is_null() {
            return (None, None);
        }
        let send = |cmd: usize| -> Option<isize> {
            let mut res = 0usize;
            let r = SendMessageTimeoutW(
                ime_wnd,
                WM_IME_CONTROL,
                WPARAM(cmd),
                LPARAM(0),
                SEND_MESSAGE_TIMEOUT_FLAGS(SMTO_ABORTIFHUNG),
                300,
                Some(&raw mut res),
            );
            (r.0 != 0).then_some(res as isize)
        };
        (
            send(0x0005).map(|v| v != 0),
            send(0x0001).and_then(|v| u32::try_from(v).ok()),
        )
    }
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: クラス名の読み取りのみ。
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)])
}

unsafe extern "system" fn cand_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    // SAFETY: `lp` は `visible_candidate` が渡す、呼び出し中だけ生きている `String` へのポインタ。
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let c = class_name(hwnd);
            let l = c.to_ascii_lowercase();
            if l.contains("cand") {
                let out = &mut *(lp.0 as *mut String);
                *out = c;
                return false.into();
            }
        }
        true.into()
    }
}

/// 見えている候補窓らしい最上位窓(クラス名に `cand` を含む)のクラス名。無ければ `-`。
fn visible_candidate() -> String {
    let mut out = String::new();
    // SAFETY: `out` は EnumWindows の同期呼び出しの間だけ参照される。
    unsafe {
        let _ = EnumWindows(Some(cand_cb), LPARAM(&raw mut out as isize));
    }
    if out.is_empty() {
        "-".into()
    } else {
        out.replace(' ', "_")
    }
}

/// 別プロセスの読み手。親が kill する。
pub(crate) fn reader_main(path: &str) {
    let every: u64 = arg_value("--immcomp-every=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    loop {
        // SAFETY: awase の prefetch と同じ読み取り専用の IMM 呼び出し。
        let s = unsafe {
            awase_windows::ime::read_ime_state_full_with_timeout(Duration::from_millis(300))
        };
        let (raw_open, raw_conv) = raw_read();
        let cand = visible_candidate();
        let _ = writeln!(
            f,
            "{} {} {} {} {} {}",
            now_ms(),
            tri(s.ime_on),
            tri(raw_open),
            hex(s.conversion_mode),
            hex(raw_conv),
            cand
        );
        let _ = f.flush();
        sleep_ms(every);
    }
}

fn spawn_reader(path: &str, every_ms: u64) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    let _ = std::fs::remove_file(path);
    Command::new(exe)
        .arg(format!("--immcomp-reader={path}"))
        .arg(format!("--immcomp-every={every_ms}"))
        .spawn()
        .ok()
}

/// 別プロセスの読み手の記録を、前回の続きから読む。
struct ExtLog {
    path: String,
    pos: u64,
    rows: Vec<(u64, String)>,
}

impl ExtLog {
    fn pull(&mut self) {
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return;
        };
        if f.seek(std::io::SeekFrom::Start(self.pos)).is_err() {
            return;
        }
        let mut rd = std::io::BufReader::new(f);
        let mut line = String::new();
        loop {
            line.clear();
            match rd.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if !line.ends_with('\n') {
                        // 書きかけの行は次回に回す。
                        break;
                    }
                    self.pos += n as u64;
                    let t = line.trim_end();
                    if let Some((ms, rest)) = t.split_once(' ') {
                        if let Ok(ms) = ms.parse::<u64>() {
                            self.rows.push((ms, rest.to_owned()));
                        }
                    }
                }
            }
        }
    }

    /// `[t0+from, t0+to]` の行を `[dt, prod, raw, prod_conv, raw_conv, cand]` の列にし、それより古い行は捨てる。
    fn window(&mut self, t0: u64, from: i64, to: i64) -> serde_json::Value {
        self.pull();
        let lo = i64::try_from(t0).unwrap_or(0) + from;
        let hi = i64::try_from(t0).unwrap_or(0) + to;
        let mut out = Vec::new();
        for (ms, rest) in &self.rows {
            let ms = i64::try_from(*ms).unwrap_or(0);
            if ms < lo || ms > hi {
                continue;
            }
            let f: Vec<&str> = rest.split(' ').collect();
            if f.len() < 5 {
                continue;
            }
            out.push(json!([
                ms - i64::try_from(t0).unwrap_or(0),
                f[0],
                f[1],
                f[2],
                f[3],
                f.get(4).copied().unwrap_or("-")
            ]));
        }
        self.rows
            .retain(|(ms, _)| i64::try_from(*ms).unwrap_or(0) >= hi - 2000);
        serde_json::Value::Array(out)
    }
}

// ---- 自プロセスの入力欄の HIMC を別スレッドから読む(edit/multi/rich/tsf のみ) ----

static OWN_ROWS: Mutex<Vec<(u64, i8, i64, i64)>> = Mutex::new(Vec::new());
static OWN_STOP: AtomicBool = AtomicBool::new(false);

fn own_sampler(every: u64) {
    std::thread::spawn(move || {
        while !OWN_STOP.load(Ordering::SeqCst) {
            let child = hwnd_of(&CHILD);
            // SAFETY: 自プロセスの入力欄の HWND に対する読み取り専用の IMM 呼び出し。取得した HIMC は解放する。
            let row = unsafe {
                let himc = ImmGetContext(child);
                if himc.is_invalid() {
                    (now_ms(), -1i8, -1i64, -1i64)
                } else {
                    let open = i8::from(ImmGetOpenStatus(himc).as_bool());
                    let mut conv = IME_CONVERSION_MODE(0);
                    let mut sent = IME_SENTENCE_MODE(0);
                    let c =
                        if ImmGetConversionStatus(himc, Some(&raw mut conv), Some(&raw mut sent))
                            .as_bool()
                        {
                            i64::from(conv.0)
                        } else {
                            -1
                        };
                    let len = i64::from(ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0));
                    let _ = ImmReleaseContext(child, himc);
                    (now_ms(), open, c, len)
                }
            };
            if let Ok(mut v) = OWN_ROWS.lock() {
                v.push(row);
            }
            sleep_ms(every);
        }
    });
}

fn own_window(t0: u64, from: i64, to: i64) -> serde_json::Value {
    let lo = i64::try_from(t0).unwrap_or(0) + from;
    let hi = i64::try_from(t0).unwrap_or(0) + to;
    let Ok(mut v) = OWN_ROWS.lock() else {
        return json!([]);
    };
    let out: Vec<serde_json::Value> = v
        .iter()
        .filter(|r| {
            let ms = i64::try_from(r.0).unwrap_or(0);
            ms >= lo && ms <= hi
        })
        .map(|r| {
            json!([
                i64::try_from(r.0).unwrap_or(0) - i64::try_from(t0).unwrap_or(0),
                r.1,
                r.2,
                r.3
            ])
        })
        .collect();
    v.retain(|r| i64::try_from(r.0).unwrap_or(0) >= hi - 2000);
    serde_json::Value::Array(out)
}

// ---- シナリオ ----

struct Ctx {
    ext: ExtLog,
    own: bool,
    settle: bool,
    child: HWND,
    /// 入力中の文字を作る打鍵(awase なし: k,a,s,i の生キー / awase あり: NICOLA の単打の「か」「し」)。
    kasi: Vec<(u32, u16)>,
    /// 実状態の確認に打つ「か」(awase なし: k,a / awase あり: NICOLA の単打の「か」)。
    ka: Vec<(u32, u16)>,
    /// 打ってすぐ変換の間隔(awase ありでは同時打鍵の閾値 100ms を超えるように 150ms)。
    fast_gap: u64,
    /// `--immcomp-conv=`: 試行の前に変換モードをそろえる(`0x..`=WM_IME_CONTROL の IMC_SETCONVERSIONMODE、`f2`=ひらがなキー)。
    conv: Option<String>,
}

const IMC_SETCONVERSIONMODE: usize = 0x0002;

/// 前面スレッドの hwndFocus の既定 IME 窓へ `IMC_SETCONVERSIONMODE` を送る(別プロセスでも届く)。送れたか。
fn write_conv(v: u32) -> bool {
    const WM_IME_CONTROL: u32 = 0x0283;
    // SAFETY: 前面窓の既定 IME 窓へ短いタイムアウト付きで同期送信するだけ。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        let mut info = GUITHREADINFO {
            cbSize: u32::try_from(size_of::<GUITHREADINFO>()).unwrap_or(0),
            ..Default::default()
        };
        let target: HWND =
            if GetGUIThreadInfo(tid, &raw mut info).is_ok() && !info.hwndFocus.0.is_null() {
                info.hwndFocus
            } else {
                fg
            };
        let ime_wnd = ImmGetDefaultIMEWnd(target);
        if ime_wnd.0.is_null() {
            return false;
        }
        let mut res = 0usize;
        SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_SETCONVERSIONMODE),
            LPARAM(v as isize),
            SEND_MESSAGE_TIMEOUT_FLAGS(0x0002),
            300,
            Some(&raw mut res),
        )
        .0 != 0
    }
}

impl Ctx {
    /// op を 1 件記録する(t0 からの読みを `[from, to]` で切り出す)。
    fn emit(&mut self, n: usize, seq: &str, op: &str, t0: u64, to: i64, extra: &serde_json::Value) {
        let ext = self.ext.window(t0, -40, to);
        let own = if self.own {
            own_window(t0, -40, to)
        } else {
            json!([])
        };
        let mut v = json!({"type":"immcomp","n":n,"seq":seq,"op":op,"t0":t0,"ext":ext,"own":own});
        if let (Some(m), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            for (k, x) in e {
                m.insert(k.clone(), x.clone());
            }
        }
        rec(&v);
    }

    fn text(&self) -> String {
        read_text_maybe_settled(self.child, self.settle)
    }

    /// 打鍵の列を 80ms 間隔で打ち、最後のキーを押した時刻を返す。
    fn type_seq(&self, keys: &[(u32, u16)]) -> u64 {
        let mut t = 0;
        for k in keys {
            t = tap(*k, 30);
            sleep_ms(50);
        }
        t
    }

    fn type_kasi(&self) -> u64 {
        self.type_seq(&self.kasi)
    }

    fn type_ka(&self) {
        let _ = self.type_seq(&self.ka);
    }

    /// `--immcomp-conv` があれば変換モードをそろえ、そろえた後の読みを記録する。
    fn align_conv(&self, n: usize, at: &str) {
        let Some(c) = self.conv.as_deref() else {
            return;
        };
        let sent = if c == "f2" {
            press(0xF2, 0x70, 50);
            sleep_ms(600);
            true
        } else {
            let v = u32::from_str_radix(c.trim_start_matches("0x"), 16).unwrap_or(0x19);
            let ok = write_conv(v);
            sleep_ms(300);
            ok
        };
        let (o, cv) = raw_read();
        rec(
            &json!({"type":"immcomp_conv","n":n,"at":at,"how":c,"sent":sent,"read_open":o,"read_conv":hex(cv)}),
        );
    }
}

fn tap(k: (u32, u16), hold: u64) -> u64 {
    let t = now_ms();
    press(k.0, k.1, hold);
    t
}

fn ensure_focus() -> bool {
    if !focus_ok() {
        refocus();
    }
    focus_ok()
}

/// 確定した本文が「開で入力した」ことを示すか(空でなく、空白以外がすべて ASCII でない)。
fn committed_kana(text: &str) -> bool {
    let t: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    !t.is_empty() && t.iter().all(|c| !c.is_ascii())
}

fn comp_round(c: &mut Ctx, n: usize) {
    // ---- 1. 低速の列 ----
    turn_ime_on(0);
    c.align_conv(n, "comp");
    clear_text(c.child);
    sleep_ms(800);
    let ta = c.type_kasi();
    sleep_ms(1300);
    let tb = tap(KEY_CONVERT, 40);
    sleep_ms(1300);
    let tc1 = tap(KEY_SPACE, 40);
    sleep_ms(700);
    let tc2 = tap(KEY_SPACE, 40);
    sleep_ms(700);
    let tc3 = tap(KEY_CONVERT, 40);
    sleep_ms(700);
    let td = tap(KEY_RETURN, 40);
    sleep_ms(5000);
    let text = c.text();
    let valid = committed_kana(&text);
    let ex = json!({"valid":valid,"text":text});
    c.emit(n, "slow", "a", ta, 1300, &ex);
    c.emit(n, "slow", "b", tb, 1300, &ex);
    c.emit(n, "slow", "c1", tc1, 700, &ex);
    c.emit(n, "slow", "c2", tc2, 700, &ex);
    c.emit(n, "slow", "c3", tc3, 700, &ex);
    c.emit(n, "slow", "d", td, 5000, &ex);

    // ---- 2. 高速の列(打ってすぐ変換) ----
    if !ensure_focus() {
        rec(&json!({"type":"immcomp_skip","n":n,"seq":"fast","reason":"focus"}));
    } else {
        clear_text(c.child);
        sleep_ms(800);
        let _ = c.type_kasi();
        sleep_ms(c.fast_gap);
        let tbf = tap(KEY_CONVERT, 40);
        sleep_ms(1300);
        let tdf = tap(KEY_RETURN, 40);
        sleep_ms(900);
        let text = c.text();
        let ex = json!({"valid":committed_kana(&text),"text":text});
        c.emit(n, "fast", "b_fast", tbf, 1300, &ex);
        c.emit(n, "fast", "d_fast", tdf, 900, &ex);
    }

    // ---- 3. Backspace で空にする ----
    if !ensure_focus() {
        rec(&json!({"type":"immcomp_skip","n":n,"seq":"bs","reason":"focus"}));
    } else {
        clear_text(c.child);
        sleep_ms(800);
        let _ = c.type_kasi();
        sleep_ms(600);
        let _ = tap(KEY_BACK, 30);
        sleep_ms(80);
        let te = tap(KEY_BACK, 30);
        sleep_ms(1300);
        c.type_ka();
        sleep_ms(700);
        let _ = tap(KEY_RETURN, 50);
        sleep_ms(700);
        let text = c.text();
        // 空にした後も開のままなら「か」が出る(ローマ字が残らない)。
        let valid = text.contains('か') && committed_kana(&text);
        let ex = json!({"valid":valid,"text":text});
        c.emit(n, "bs", "e", te, 1300, &ex);
    }
    // 念のため未確定を捨てる。
    let _ = tap(KEY_ESC, 30);
    sleep_ms(200);
}

fn ctl_press(name: &str) -> u64 {
    match name {
        "hz" => tap(KEY_HZ, 50),
        "ctrl_hz" => {
            send_key(KEY_LCTRL.0, KEY_LCTRL.1, true);
            sleep_ms(30);
            let t = tap(KEY_HZ, 50);
            sleep_ms(30);
            send_key(KEY_LCTRL.0, KEY_LCTRL.1, false);
            t
        }
        "ime_on" => tap((0x16, 0x70), 50),
        _ => tap((VK_IME_OFF, 0x70), 50),
    }
}

fn ctl_trial(c: &mut Ctx, n: usize, key: &str, start: &str) {
    if start == "open" {
        turn_ime_on(0);
        c.align_conv(n, "ctl");
    } else {
        press(VK_IME_OFF, 0x70, 50);
        sleep_ms(1500);
    }
    clear_text(c.child);
    sleep_ms(600);
    let t0 = ctl_press(key);
    sleep_ms(1300);
    c.type_ka();
    sleep_ms(700);
    let _ = tap(KEY_RETURN, 50);
    sleep_ms(700);
    let text = c.text();
    // 開: かな(ASCII でない文字)が出る。閉: 生の英字だけが出る(awase ありでは Engine も閉に追随して素通しになる)。
    let t: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    let truth = if text.contains("NOT_FOUND") || t.is_empty() {
        "unknown"
    } else if t.chars().any(|ch| !ch.is_ascii()) {
        "open"
    } else {
        "closed"
    };
    c.emit(
        n,
        "ctl",
        &format!("ctl_{key}_from_{start}"),
        t0,
        1300,
        &json!({"valid":truth != "unknown","truth_after":truth,"text":text}),
    );
}

pub(crate) fn immcomp_scenario(child: HWND, cells: &[Vec<crate::Cell>; 3]) {
    let trials: usize = arg_value("--trials=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let every: u64 = arg_value("--immcomp-every=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    let only_comp = has_flag("--immcomp-only-comp");
    let reader_path = "immcomp_reader.txt";
    let mut reader = spawn_reader(reader_path, every);
    let own = target().owns_himc();
    if own {
        own_sampler(every);
    }
    rec(
        &json!({"type":"immcomp_config","trials":trials,"every":every,"reader":reader.is_some(),"own":own,"only_comp":only_comp}),
    );
    // awase あり(--no-awase なし): 打鍵は NICOLA の単打のセル(awase がローマ字にして注入する経路)。
    let nicola = !has_flag("--no-awase");
    let cell = |r: &[&str]| {
        cells[0]
            .iter()
            .find(|c| r.contains(&c.romaji.as_str()))
            .map(|c| (c.vk, c.scan))
    };
    let (kasi, ka) = if nicola {
        match (cell(&["ka"]), cell(&["si", "shi"])) {
            (Some(k), Some(s)) => (vec![k, s], vec![k]),
            _ => {
                rec(
                    &json!({"type":"abort","reason":"NICOLA の単打の「か」「し」のセルが見つからない"}),
                );
                return;
            }
        }
    } else {
        (vec![KEY_K, KEY_A, KEY_S, KEY_I], vec![KEY_K, KEY_A])
    };
    let fast_gap = arg_value("--immcomp-fast-gap=")
        .and_then(|v| v.parse().ok())
        .unwrap_or(if nicola { 150 } else { 100 });
    let conv = arg_value("--immcomp-conv=");
    rec(
        &json!({"type":"immcomp_keys","nicola":nicola,"kasi":format!("{kasi:x?}"),"ka":format!("{ka:x?}"),"fast_gap":fast_gap,"conv":conv}),
    );
    let mut c = Ctx {
        ext: ExtLog {
            path: reader_path.into(),
            pos: 0,
            rows: Vec::new(),
        },
        own,
        settle: has_flag("--settle-read"),
        child,
        kasi,
        ka,
        fast_gap,
        conv,
    };
    sleep_ms(800);
    for n in 0..trials {
        if !ensure_focus() {
            rec(
                &json!({"type":"abort","reason":format!("immcomp 試行前にフォーカスが外れた n={n}")}),
            );
            break;
        }
        comp_round(&mut c, n);
        if only_comp {
            continue;
        }
        for key in ["hz", "ctrl_hz", "ime_on", "ime_off"] {
            for start in ["open", "closed"] {
                if !ensure_focus() {
                    rec(&json!({"type":"immcomp_skip","n":n,"seq":"ctl","reason":"focus"}));
                    continue;
                }
                ctl_trial(&mut c, n, key, start);
            }
        }
    }
    OWN_STOP.store(true, Ordering::SeqCst);
    if let Some(mut ch) = reader.take() {
        let _ = ch.kill();
    }
}
