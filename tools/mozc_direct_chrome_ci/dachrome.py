#!/usr/bin/env python3
"""1 回限りの検証(ADR-293 11節1番): 本物の Chrome で、direct actuation の OFF が fork に拒否される
(ack result=SendCommandFailed / NoFocusedContext)条件を探す。

dragonflyg4 の実機ログ(2026-12-01〜12-05)では、Chrome への OFF 651 回中 6 回が拒否され、6 回とも
「Chrome にフォーカスが来てから最初のキー」だった。次の 2 つの型を CI で再現できるかを測る。

  switch  別の窓 → Chrome へ前面を移し、delay ms 待って OFF(条件 A。delay を試行ごとにばらす)
  blur    Chrome の中で入力欄の外をクリックし、wait 秒待ってから入力欄をクリックして直後に OFF(条件 B)

真値: OFF の 2 秒後に、Chrome の UI スレッドの mozc-readable 共有メモリの tsf_open を読む。
awase 側の結果: awase.log の `[mozc-direct] ack nonce=… result=…` を、OFF の時刻から 2 秒の範囲で拾う。

サブコマンド:
  drive    Chrome と比較用の窓を起動して試行を回し、events.jsonl を書く(Windows)
  analyze  awase.log と events.jsonl を突き合わせて条件ごとに数える(Linux でも動く)
"""
import argparse
import collections
import importlib.util
import json
import os
import random
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("shmci", os.path.join(HERE, "..", "mozc_shm_ci", "shmci.py"))
shmci = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(shmci)

TEST_INJECTION_MARKER = 0x5350494B  # awase hook::TEST_INJECTION_MARKER(AWASE_TEST_INJECTION=1 で物理キーとして扱う)
VK_NONCONVERT, VK_CONVERT, VK_HIRAGANA = 0x1D, 0x1C, 0xF2
ACK_RE = re.compile(r"^(\S+)Z\s+INFO\s+\S+\s+\[mozc-direct\] ack nonce=(\d+) result=(\S+) latency_ms=(\S+)")
OTHER_RE = re.compile(r"^(\S+)Z\s+\S+\s+\S+\s+(\[mozc-direct\] .*)$")

PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>dachrome:init</title>
<style>html,body{margin:0;height:100%}#t{position:fixed;left:0;top:0;width:100%;height:55%;font-size:20px;box-sizing:border-box}
#b{position:fixed;left:0;top:55%;width:100%;height:45%;background:#ddd;user-select:none}</style></head>
<body><textarea id="t"></textarea><div id="b">blank</div>
<script>
const t=document.getElementById('t');
function upd(s){document.title='dachrome:'+s+':'+t.value.length;}
t.addEventListener('focus',()=>upd('focus'));t.addEventListener('blur',()=>upd('blur'));
t.addEventListener('input',()=>{if(t.value.length>200)t.value='';upd(document.activeElement===t?'focus':'blur');});
t.focus();upd('focus');
</script></body></html>"""


def parse_t(s):
    return shmci.parse_log_time(s)


# ---------------------------------------------------------------------------------------------
# drive(Windows)
# ---------------------------------------------------------------------------------------------

def find_chrome():
    for p in [r"C:\Program Files\Google\Chrome\Application\chrome.exe",
              r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
              os.path.expandvars(r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe")]:
        if os.path.exists(p):
            return p
    raise SystemExit("chrome.exe not found")


class Ctx:
    def __init__(self, w):
        self.w = w
        u32, ct, wt = w.u32, w.ctypes, w.wt
        u32.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ct.c_int]
        u32.ClientToScreen.argtypes = [wt.HWND, ct.POINTER(wt.POINT)]
        u32.GetClientRect.argtypes = [wt.HWND, ct.POINTER(wt.RECT)]
        u32.SetCursorPos.argtypes = [ct.c_int, ct.c_int]
        self.EnumProc = ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

    def title(self, hwnd):
        buf = self.w.ctypes.create_unicode_buffer(512)
        self.w.u32.GetWindowTextW(hwnd, buf, 512)
        return buf.value

    def find_window(self, prefix):
        found = []

        def cb(h, _):
            if self.w.u32.IsWindowVisible(h) and self.title(h).startswith(prefix) and \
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

    def send_marked(self, vk):
        w = self.w
        for flags in (0, 2):
            i = w.INPUT(type=1)
            i.ki = w.KEYBDINPUT(vk, 0, flags, 0, TEST_INJECTION_MARKER)
            w.u32.SendInput(1, w.ctypes.byref(i), w.ctypes.sizeof(w.INPUT))
            time.sleep(0.03)

    def tsf_open(self, tid):
        a = self.w.read_block(tid)
        return None if a is None else a[5]


def cmd_drive(args):
    w = shmci.win32()
    c = Ctx(w)
    rng = random.Random(args.seed)
    os.makedirs(args.work, exist_ok=True)
    page = os.path.join(os.path.abspath(args.work), "page.html")
    with open(page, "w", encoding="utf-8") as f:
        f.write(PAGE)
    profile = os.path.join(os.path.abspath(args.work), "chrome-profile")
    chrome = subprocess.Popen([find_chrome(), f"--user-data-dir={profile}", "--no-first-run",
                               "--no-default-browser-check", "--disable-sync", "--disable-extensions",
                               "--window-position=560,60", "--window-size=700,520",
                               "--app=file:///" + page.replace("\\", "/")])
    other = shmci.Window(w, "other", "DaOther")
    other.create()

    hwnd = None
    deadline = time.time() + 60
    while time.time() < deadline and not hwnd:
        w.pump(0.5)
        hwnd = c.find_window("dachrome:")
    if not hwnd:
        print("chrome window not found")
        return 2
    tid, pid = w.tid_pid(hwnd)
    print(f"chrome hwnd={hwnd:#x} tid={tid} pid={pid} other tid={other.tid}")

    def ensure_on():
        """Chrome の入力欄にフォーカスを置き、IME を ON にする(目印無しのひらがなキー、awase は素通し)。"""
        for attempt in range(4):
            w.force_foreground(hwnd)
            c.click(hwnd, 0.5, 0.3)
            w.pump(0.3)
            if c.tsf_open(tid) == 1:
                return True
            w.send_vk(VK_HIRAGANA)
            end = time.time() + 3
            while time.time() < end:
                w.pump(0.05)
                if c.tsf_open(tid) == 1:
                    return True
        return False

    plan = []
    if args.mode == "switch":
        for d in args.delays:
            plan += [{"cond": "switch", "delay_ms": d}] * args.trials
    else:
        for s in args.waits:
            plan += [{"cond": "blur", "wait_s": s}] * args.trials
    rng.shuffle(plan)

    with open(args.events, "w", encoding="utf-8") as f:
        for i, p in enumerate(plan):
            rec = dict(p, trial=i)
            if not ensure_on():
                rec.update(ev="setup_failed", title=c.title(hwnd), shm=c.tsf_open(tid))
                print(json.dumps(rec), flush=True)
                f.write(json.dumps(rec) + "\n")
                continue
            w.pump(args.settle)  # awase の belief が ON に追いつくまで(mozc-shm を約 500ms ごとに読む)
            if p["cond"] == "switch":
                other.focus()
                w.pump(args.dwell)
                rec["other_fg"] = w.u32.GetForegroundWindow() == other.hwnd
                ok = w.force_foreground(hwnd)
                t_fg = time.time()
                if p["delay_ms"]:
                    time.sleep(p["delay_ms"] / 1000)
                rec["fg_ok"] = ok
                rec["t_fg"] = t_fg
            else:
                c.click(hwnd, 0.5, 0.8)
                w.pump(0.2)
                rec["title_blur"] = c.title(hwnd)
                w.pump(p["wait_s"])
                c.click(hwnd, 0.5, 0.3)
                time.sleep(args.blur_delay / 1000)
            rec["shm_before"] = c.tsf_open(tid)
            rec["title_before"] = c.title(hwnd)
            rec["t_off"] = time.time()
            c.send_marked(VK_NONCONVERT)
            w.pump(args.observe)
            rec["shm_after"] = c.tsf_open(tid)
            rec["title_after"] = c.title(hwnd)
            rec["ev"] = "trial"
            print(json.dumps(rec), flush=True)
            f.write(json.dumps(rec) + "\n")
            f.flush()
    chrome.terminate()
    return 0


# ---------------------------------------------------------------------------------------------
# analyze(OS 非依存)
# ---------------------------------------------------------------------------------------------

def cmd_analyze(args):
    acks = []
    with open(args.awase_log, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = ACK_RE.match(line)
            if m:
                acks.append((parse_t(m.group(1)), int(m.group(2)), m.group(3), m.group(4)))
    events = [json.loads(l) for l in open(args.events, encoding="utf-8") if l.strip()]
    seen_nonce = set()
    rows = []
    for e in events:
        if e.get("ev") != "trial":
            rows.append(dict(e, result="setup_failed"))
            continue
        t0 = e["t_off"]
        hit = None
        for t, nonce, result, lat in acks:
            if t0 - 0.05 <= t <= t0 + args.window and nonce not in seen_nonce:
                hit = (nonce, result, lat)
                seen_nonce.add(nonce)
                break
        e["result"] = hit[1] if hit else "no_ack"
        e["nonce"] = hit[0] if hit else None
        e["latency"] = hit[2] if hit else None
        e["closed"] = e.get("shm_after") == 0
        rows.append(e)

    def key(e):
        return f"switch delay={e['delay_ms']}ms" if e["cond"] == "switch" else f"blur wait={e['wait_s']}s"

    table = collections.defaultdict(collections.Counter)
    for e in rows:
        table[key(e)][e["result"]] += 1
        if e["result"] != "setup_failed":
            table[key(e)]["closed" if e["closed"] else "STILL_OPEN"] += 1
    print("== per condition")
    for k in sorted(table):
        print(f"{k}: {dict(table[k])}")
    print("== rejected / still-open trials")
    for e in rows:
        if e["result"] not in ("Applied", "setup_failed") or (e["result"] != "setup_failed" and not e["closed"]):
            print(json.dumps({k: e.get(k) for k in ("trial", "cond", "delay_ms", "wait_s", "result", "latency",
                                                    "shm_before", "shm_after", "title_before", "fg_ok")}))
    if args.summary_json:
        with open(args.summary_json, "w", encoding="utf-8") as f:
            json.dump({"table": {k: dict(v) for k, v in table.items()}, "rows": rows}, f, indent=1)
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    d = sub.add_parser("drive")
    d.add_argument("--mode", choices=["switch", "blur"], required=True)
    d.add_argument("--events", required=True)
    d.add_argument("--work", default="dachrome-work")
    d.add_argument("--trials", type=int, default=40, help="条件ごとの試行回数")
    d.add_argument("--delays", type=lambda s: [int(x) for x in s.split(",")], default=[0, 25, 100, 300, 2000])
    d.add_argument("--waits", type=lambda s: [float(x) for x in s.split(",")], default=[3.0])
    d.add_argument("--blur-delay", type=int, default=0, help="blur: 入力欄をクリックしてから OFF までの ms")
    d.add_argument("--dwell", type=float, default=1.0, help="switch: 比較用の窓に置く秒数")
    d.add_argument("--settle", type=float, default=1.2)
    d.add_argument("--observe", type=float, default=2.0)
    d.add_argument("--seed", type=int, default=1)
    a = sub.add_parser("analyze")
    a.add_argument("--awase-log", required=True)
    a.add_argument("--events", required=True)
    a.add_argument("--window", type=float, default=2.0)
    a.add_argument("--summary-json")
    args = ap.parse_args(argv)
    return {"drive": cmd_drive, "analyze": cmd_analyze}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
