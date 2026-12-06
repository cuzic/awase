#!/usr/bin/env python3
"""1 回限りの検証(BUG-247): GJI で、Edge の入力欄で IME OFF が効かない条件を測る。

dragonflyg4 の実機ログ(2026-12-05〜06、GJI)では、Edge で Ctrl+無変換(awase の GjiDirect = VK_IME_OFF)
を押しても IME が閉じないことが 30 回中 13 回あり、GJI の候補窓が出ている間の OFF に集中していた
(候補窓あり 12 回中 9 回失敗。Zed は同じ状態で 4 回中 0 回、Chrome は 19 回中 0 回)。
CI の本物の Edge / Chrome と GJI で、次の 3 つの状態から OFF を送り、IME が閉じたかを数える。

  idle  かなを打って Enter で確定した後(未確定文字なし)
  comp  かなを打った直後(未確定文字あり、サジェストの窓が出ていることがある)
  conv  かなを打って Space を 2 回(変換候補の一覧が出ている)

OFF の送り方(--off):
  awase     awase の既定の ime_off(Ctrl+無変換)を、awase が物理キーとして扱う印付きで送る
  vkimeoff  awase を通さず VK_IME_OFF(0x1A)を直接送る(GJI と窓だけの対照。awase は起動しない)

真値: OFF の 0.8 秒後に、awase を通らない(印なし)の 'x' を 1 つ送り、入力欄で変換が始まったか
(compositionstart)を見る。始まれば IME はまだ開いている(STILL_OPEN)。

サブコマンド:
  drive    ブラウザを起動して試行を回し、events.jsonl を書く(Windows)
  analyze  events.jsonl を状態ごとに数える(Linux でも動く)
"""
import argparse
import collections
import importlib.util
import json
import os
import random
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))

TEST_INJECTION_MARKER = 0x5350494B  # awase hook::TEST_INJECTION_MARKER(AWASE_TEST_INJECTION=1 で物理キーとして扱う)
VK_CONTROL, VK_NONCONVERT, VK_CONVERT = 0x11, 0x1D, 0x1C
VK_IME_ON, VK_IME_OFF = 0x16, 0x1A
VK_RETURN, VK_SPACE, VK_ESCAPE, VK_DELETE = 0x0D, 0x20, 0x1B, 0x2E
VK_A, VK_X = 0x41, 0x58
KANA_KEYS = [0x4B, 0x41, 0x57, 0x41]  # k a w a(awase 経由ではニコラの配列で別のかなになるが、未確定文字ができればよい)

PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>eo:init</title>
<style>html,body{margin:0;height:100%}#t{width:100%;height:100%;font-size:20px;box-sizing:border-box}</style></head>
<body><textarea id="t"></textarea>
<script>
const t=document.getElementById('t');let comps=0,composing=0;
function upd(){document.title='eo:'+composing+':'+comps+':'+t.value.slice(-16);}
t.addEventListener('compositionstart',()=>{comps++;composing=1;upd();});
t.addEventListener('compositionend',()=>{composing=0;upd();});
t.addEventListener('input',upd);t.addEventListener('focus',upd);
t.focus();upd();
</script></body></html>"""


def load_shmci():
    spec = importlib.util.spec_from_file_location("shmci", os.path.join(HERE, "..", "mozc_shm_ci", "shmci.py"))
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


def find_browser(name):
    cands = {
        "edge": [r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                 r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"],
        "chrome": [r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                   r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"],
    }[name]
    for p in cands:
        if os.path.exists(p):
            return p
    raise SystemExit(f"{name} not found")


def parse_title(s):
    """'eo:<composing>:<comps>:<tail>' → (composing, comps, tail)。読めなければ None。"""
    if not s.startswith("eo:"):
        return None
    parts = s.split(":", 3)
    if len(parts) < 4 or not parts[1].isdigit() or not parts[2].isdigit():
        return None
    return int(parts[1]), int(parts[2]), parts[3]


def judge(before, after):
    """OFF 後に 'x' を送る前(before)と後(after)のタイトルから結果を決める。"""
    if before is None or after is None:
        return "unreadable"
    if after[0] == 1 or after[1] > before[1]:
        return "STILL_OPEN"
    if after[2].endswith("x"):
        return "closed"
    return "no_input"


class Driver:
    def __init__(self, w, via_awase):
        self.w = w
        self.via_awase = via_awase
        ct, wt = w.ctypes, w.wt
        w.u32.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ct.c_int]
        w.u32.ClientToScreen.argtypes = [wt.HWND, ct.POINTER(wt.POINT)]
        w.u32.GetClientRect.argtypes = [wt.HWND, ct.POINTER(wt.RECT)]
        w.u32.SetCursorPos.argtypes = [ct.c_int, ct.c_int]
        self.EnumProc = ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

    def title(self, hwnd):
        buf = self.w.ctypes.create_unicode_buffer(512)
        self.w.u32.GetWindowTextW(hwnd, buf, 512)
        return buf.value

    def find_window(self):
        found = []

        def cb(h, _):
            if self.w.u32.IsWindowVisible(h) and self.title(h).startswith("eo:") and \
                    self.w.cls_of(h) == "Chrome_WidgetWin_1":
                found.append(h)
            return True
        self.w.u32.EnumWindows(self.EnumProc(cb), 0)
        return found[0] if found else None

    def click(self, hwnd, fx, fy):
        w, ct, wt = self.w, self.w.ctypes, self.w.wt
        r = wt.RECT()
        w.u32.GetClientRect(hwnd, ct.byref(r))
        pt = wt.POINT(int(r.right * fx), int(r.bottom * fy))
        w.u32.ClientToScreen(hwnd, ct.byref(pt))
        w.u32.SetCursorPos(pt.x, pt.y)
        w.u32.mouse_event(0x0002, 0, 0, 0, 0)
        time.sleep(0.02)
        w.u32.mouse_event(0x0004, 0, 0, 0, 0)

    def key(self, vk, up=False, marked=False):
        w = self.w
        i = w.INPUT(type=1)
        i.ki = w.KEYBDINPUT(vk, 0, 2 if up else 0, 0, TEST_INJECTION_MARKER if marked else 0)
        w.u32.SendInput(1, w.ctypes.byref(i), w.ctypes.sizeof(w.INPUT))

    def tap(self, vk, marked=False, gap=0.04):
        self.key(vk, marked=marked)
        time.sleep(gap)
        self.key(vk, up=True, marked=marked)
        time.sleep(gap)

    def chord_ctrl(self, vk):
        """awase の印付きで Ctrl+vk。Ctrl を 50ms より長く押す([ime-off-rescue] は 50ms 以内の Ctrl 離しで無変換を捨てる)。"""
        self.key(VK_CONTROL, marked=True)
        time.sleep(0.08)
        self.tap(vk, marked=True, gap=0.06)
        time.sleep(0.08)
        self.key(VK_CONTROL, up=True, marked=True)
        time.sleep(0.05)

    def ime_on(self):
        if self.via_awase:
            self.chord_ctrl(VK_CONVERT)
        else:
            self.tap(VK_IME_ON)

    def ime_off(self):
        if self.via_awase:
            self.chord_ctrl(VK_NONCONVERT)
        else:
            self.tap(VK_IME_OFF)

    def type_kana(self):
        for vk in KANA_KEYS:
            self.tap(vk, marked=self.via_awase, gap=0.05)
            time.sleep(0.12)  # 同時打鍵の窓より長く空ける

    def clear(self):
        for _ in range(3):
            self.tap(VK_ESCAPE)
        self.key(VK_CONTROL)
        self.tap(VK_A)
        self.key(VK_CONTROL, up=True)
        self.tap(VK_DELETE)


def cmd_drive(args):
    w = load_shmci().win32()
    d = Driver(w, args.off == "awase")
    rng = random.Random(args.seed)
    os.makedirs(args.work, exist_ok=True)
    page = os.path.join(os.path.abspath(args.work), "page.html")
    with open(page, "w", encoding="utf-8") as f:
        f.write(PAGE)
    profile = os.path.join(os.path.abspath(args.work), "profile")
    br = subprocess.Popen([find_browser(args.browser), f"--user-data-dir={profile}", "--no-first-run",
                           "--no-default-browser-check", "--disable-sync", "--disable-extensions",
                           "--window-position=200,60", "--window-size=700,400",
                           "--app=file:///" + page.replace("\\", "/")])
    hwnd = None
    deadline = time.time() + 90
    while time.time() < deadline and not hwnd:
        w.pump(0.5)
        hwnd = d.find_window()
    if not hwnd:
        print(f"{args.browser} window not found")
        return 2
    tid, pid = w.tid_pid(hwnd)
    print(f"{args.browser} hwnd={hwnd:#x} tid={tid} pid={pid} off={args.off}", flush=True)
    w.pump(3.0)

    plan = [s for s in args.states for _ in range(args.trials)]
    rng.shuffle(plan)
    t_start = time.time()
    with open(args.events, "w", encoding="utf-8") as f:
        for i, state in enumerate(plan):
            rec = {"trial": i, "state": state, "browser": args.browser, "off": args.off}
            w.force_foreground(hwnd)
            d.click(hwnd, 0.5, 0.5)
            w.pump(0.2)
            d.clear()
            w.pump(0.3)
            ok = False
            for attempt in range(3):
                d.ime_on()
                w.pump(0.5)
                d.type_kana()
                w.pump(0.4)
                p = parse_title(d.title(hwnd))
                if p and p[0] == 1:
                    ok = True
                    break
                d.clear()
                w.pump(0.3)
            rec["setup_attempts"] = attempt + 1
            if not ok:
                rec.update(ev="setup_failed", title=d.title(hwnd))
            else:
                if state == "idle":
                    d.tap(VK_RETURN, marked=d.via_awase)
                    w.pump(1.5)
                elif state == "conv":
                    d.tap(VK_SPACE, marked=False)
                    w.pump(0.3)
                    d.tap(VK_SPACE, marked=False)
                    w.pump(0.5)
                else:
                    w.pump(0.3)
                rec["title_before_off"] = d.title(hwnd)
                rec["t_off"] = time.time()
                rec["t_off_rel"] = round(rec["t_off"] - t_start, 3)
                d.ime_off()
                w.pump(args.observe)
                rec["title_after_off"] = d.title(hwnd)
                before = parse_title(rec["title_after_off"])
                d.tap(VK_X)
                w.pump(0.6)
                rec["title_after_x"] = d.title(hwnd)
                rec["result"] = judge(before, parse_title(rec["title_after_x"]))
                rec["ev"] = "trial"
            print(json.dumps(rec, ensure_ascii=False), flush=True)
            f.write(json.dumps(rec, ensure_ascii=False) + "\n")
            f.flush()
            d.clear()
            w.pump(0.3)
    br.terminate()
    return 0


def cmd_analyze(args):
    rows = [json.loads(l) for l in open(args.events, encoding="utf-8") if l.strip()]
    table = collections.defaultdict(collections.Counter)
    for r in rows:
        table[r["state"]][r.get("result", r.get("ev"))] += 1
    print("== per state (result counts)")
    for s in sorted(table):
        print(f"{s}: {dict(table[s])}")
    print("== STILL_OPEN trials")
    for r in rows:
        if r.get("result") == "STILL_OPEN":
            print(json.dumps({k: r.get(k) for k in ("trial", "state", "t_off_rel", "title_before_off",
                                                    "title_after_off", "title_after_x")}, ensure_ascii=False))
    if args.summary_json:
        with open(args.summary_json, "w", encoding="utf-8") as f:
            json.dump({k: dict(v) for k, v in table.items()}, f, indent=1)
    return 0


def cmd_selftest(_args):
    assert parse_title("eo:0:3:abc") == (0, 3, "abc")
    assert parse_title("eo:1:2:a:b") == (1, 2, "a:b")
    assert parse_title("other") is None
    assert judge((0, 3, "かわ"), (1, 4, "かわｘ")) == "STILL_OPEN"
    assert judge((0, 3, "かわ"), (0, 4, "かわｘ")) == "STILL_OPEN"
    assert judge((0, 3, "かわ"), (0, 3, "かわx")) == "closed"
    assert judge((0, 3, "かわ"), (0, 3, "かわ")) == "no_input"
    assert judge(None, (0, 3, "x")) == "unreadable"
    print("selftest ok")
    return 0


def main(argv=None):
    sys.stdout.reconfigure(encoding="utf-8")  # 入力欄のかなをそのまま出す(CI の既定は cp1252)
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    d = sub.add_parser("drive")
    d.add_argument("--browser", choices=["edge", "chrome"], required=True)
    d.add_argument("--off", choices=["awase", "vkimeoff"], required=True)
    d.add_argument("--events", required=True)
    d.add_argument("--work", default="edgeoff-work")
    d.add_argument("--states", type=lambda s: s.split(","), default=["idle", "comp", "conv"])
    d.add_argument("--trials", type=int, default=20, help="状態ごとの試行回数")
    d.add_argument("--observe", type=float, default=0.8, help="OFF から 'x' を送るまでの秒数")
    d.add_argument("--seed", type=int, default=1)
    a = sub.add_parser("analyze")
    a.add_argument("--events", required=True)
    a.add_argument("--summary-json")
    sub.add_parser("selftest")
    args = ap.parse_args(argv)
    return {"drive": cmd_drive, "analyze": cmd_analyze, "selftest": cmd_selftest}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
