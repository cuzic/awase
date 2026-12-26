"""ADR-298 段階 1 の記録係: Mozc Readable の共有メモリ(正解)と、外の手がかり(候補窓の SHOW/HIDE・前景・フォーカス)と、
IME のキー・修飾キーを、同じ時計(QueryPerformanceCounter)で 1 行 1 件の JSON に記録する。

awase とは別のプロセスで動かす(awase の本番は変えない)。窓のタイトルと文字のキーは記録しない。無変換・変換は NICOLA の
親指キーなので、Ctrl を押しているときか注入のときだけ記録する(`key_should_record`)。

    py -3 -I recorder.py --out C:\\path\\to\\lab-YYYYMMDD.jsonl         # Ctrl+C で止める
    py -3 -I recorder.py --out ... --no-ping                             # WM_NULL を送らない(ping が結果を変えるかの対照)
    py -3 -I recorder.py --selftest                                      # 解析の部品の自己テスト(Linux でも動く)

フックの中ではファイルに書かない(行を書き込み用のスレッドのキューに入れるだけ)。LowLevelHooksTimeout を超えると Windows は
フックを黙って外すため。読み・ping・書き込みのスレッドが例外で止まったら `error` の行を出して記録全体を止める(黙って止まると、
共有メモリが変わらない記録が「キーが届かなかった」と区別できなくなる)。

出力の種類(`kind`):
- `header`: 開始時の QueryPerformanceFrequency・UTC・引数(`ping`=WM_NULL を送るか、`thumb_keys`=親指キーの記録の条件)
- `error`: スレッドが例外で止まった(`where`・`error`)。この行の後に `footer` が出て記録は終わる
- `shm`: フォーカスのスレッドの共有メモリが変わった(全項目。version 6 なら開閉の変化の経路別の数も)
- `shm_missing`: フォーカスのスレッドに共有メモリが無い(スレッドが変わったときだけ 1 回)
- `win`: 候補窓の SHOW/HIDE(`event`=show/hide、`cls`)、前景(`foreground`)、フォーカス(`focus`)
- `key`: IME のキーと修飾キーの Down/Up(`vk`・`up`・`injected`・`extended`、`time`=KBDLLHOOKSTRUCT.time。フックの
  呼ばれた遅れや外れを後から見るため)
- `ping`(schema 2): 開閉のキー(`PING_VKS`)の Down のたびに、ping のスレッドがその起点をキューから取り出したときに
  フォーカスを持つ窓へ 1.5 秒間 50ms ごとに `WM_NULL` を `SendMessageTimeout` で送った応答時間
  (`pings`=[[測り始めからの ms, 応答の ms, 成否], ...])と、取り出したときの `GUITHREADINFO.flags`(メニュー・移動/サイズ変更の
  モーダルループ中か)。前の測定の間に来た起点は `merged_triggers`=[[qpc, vk], ...] にまとめる。キーが IME に届かない間、
  アプリのスレッドが止まっていたのかを見る(ADR-298、BUG-249)。

時刻: `qpc`(QueryPerformanceCounter、共有メモリの `open_change_qpc` と同じ時計)と `utc`(GetSystemTimePreciseAsFileTime を ISO 8601 に)。
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import struct
import sys
import threading
import time

# ---- 共有メモリの配置(mozc-readable `readable/docs/shared-memory.md`) ----------------------------------------------

FMT_V5 = "<10IQ16I2I4Q2I"  # 先頭 160 バイト(version 2〜5 の全項目)
NAMES_V5 = (
    "magic version seq effective_open effective_mode tsf_open tsf_mode thread_id process_id active update_tick_ms "
    "phase candidate_category preedit_utf16_len preedit_cursor key_seq scope_forced_mode server_ready "
    "composition_key_seq composition_start_count submit_end_edit_count submit_terminated_count revert_count "
    "submit_other_count edit_session_fail_count diag_flags update_context_id prefer_kana_input "
    "use_romaji_key_to_toggle_input_style key_sink_focus_tick_ms key_sink_blur_tick_ms thread_focus_tick_ms "
    "first_key_tick_ms key_eaten_count key_passed_count"
).split()
FMT_V6 = "<6Q12I4I"  # 160〜271
OPEN_CAUSES = ("server", "compartment", "focus", "initialize", "tip_ui", "reconversion")
SIZE_BY_VERSION = {2: 48, 3: 80, 4: 112, 5: 160}
SIZE_V6 = 272
MAGIC = 0x5A52444D
assert struct.calcsize(FMT_V5) == 160 and len(NAMES_V5) == 35
assert struct.calcsize(FMT_V6) == 112

# 記録する VK: IME のキーと修飾キーだけ(文字のキーは記録しない)。
IME_VKS = {0x15, 0x16, 0x19, 0x1A, 0x1C, 0x1D, 0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6}
MODIFIER_VKS = {0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5}
THUMB_VKS = {0x1C, 0x1D}  # 変換・無変換 = NICOLA の親指キー。打鍵ごとに残すと文字の候補が絞れるので、Ctrl 付きか注入だけ
CTRL_VKS = {0x11, 0xA2, 0xA3}
PING_VKS = {0x16, 0x1A, 0xF0, 0xF2, 0xF3, 0xF4}  # VK_IME_ON・VK_IME_OFF・英数・ひらがな・半角/全角
PING_SPAN_MS, PING_STEP_MS, PING_TIMEOUT_MS = 1500, 50, 2000
CANDIDATE_CLASSES = {"MozcCandidateWindow", "GoogleJapaneseInputCandidateWindow"}


def block_size(version: int) -> int:
    """version から map して読む大きさ。2 未満は 0(読まない)。"""
    if version >= 6:
        return SIZE_V6
    return SIZE_BY_VERSION.get(version, 0)


def decode_block(raw: bytes) -> dict | None:
    """共有メモリのバイト列(160 か 272 バイト。小さい版は 160 まで 0 で埋める)を辞書にする。magic が違えば None。"""
    if len(raw) < 160:
        raw = raw + bytes(160 - len(raw))
    values = struct.unpack(FMT_V5, raw[:160])
    d = dict(zip(NAMES_V5, values))
    if d["magic"] != MAGIC:
        return None
    if d["version"] >= 6 and len(raw) >= SIZE_V6:
        v6 = struct.unpack(FMT_V6, raw[160:SIZE_V6])
        d["open_change_qpc"] = dict(zip(OPEN_CAUSES, v6[0:6]))
        d["open_change_count"] = dict(zip(OPEN_CAUSES, v6[6:12]))
        d["open_change_key_seq"] = dict(zip(OPEN_CAUSES, v6[12:18]))
        d["open_change_last_open"] = {c: bool(v6[18] >> i & 1) for i, c in enumerate(OPEN_CAUSES)}
        d["set_open_fail_count"] = v6[19]
        d["set_open_last_hresult"] = v6[20]
    d.pop("magic")
    d.pop("seq")
    return d


def changed(prev: dict | None, cur: dict) -> bool:
    return prev != cur


def key_should_record(vk: int, injected: bool, ctrl_down: bool) -> bool:
    """フックで見たキーを記録するか。文字のキーは記録しない。親指キーは Ctrl を押しているときか注入のときだけ。"""
    if vk in THUMB_VKS:
        return ctrl_down or injected
    return vk in IME_VKS or vk in MODIFIER_VKS


def make_ping_record(trigger: tuple[int, int], merged: list[tuple[int, int]], start_qpc: int, tid: int, pid: int,
                     proc: str, cls: str, gui: tuple[int, bool, bool] | None, pings: list) -> dict:
    """`ping` の行。`gui` は (flags, capture あり, menu owner あり)。GetGUIThreadInfo が失敗したら None。"""
    return {"kind": "ping", "trigger_vk": trigger[1], "trigger_qpc": trigger[0], "start_qpc": start_qpc,
            "tid": tid, "pid": pid, "proc": proc, "cls": cls,
            "gui_flags": gui[0] if gui else None, "has_capture": bool(gui and gui[1]),
            "has_menu_owner": bool(gui and gui[2]),
            "merged": len(merged), "merged_triggers": [[q, vk] for q, vk in merged], "pings": pings}


# ---- Windows 側 --------------------------------------------------------------------------------------------------


def run(args) -> int:  # pragma: no cover - Windows でだけ動く
    import ctypes
    import ctypes.wintypes as wt

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    u32 = ctypes.WinDLL("user32", use_last_error=True)
    winmm = ctypes.WinDLL("winmm")

    k32.OpenFileMappingW.restype = wt.HANDLE
    k32.OpenFileMappingW.argtypes = [wt.DWORD, wt.BOOL, wt.LPCWSTR]
    k32.MapViewOfFile.restype = ctypes.c_void_p
    k32.MapViewOfFile.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, wt.DWORD, ctypes.c_size_t]
    k32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
    k32.CloseHandle.argtypes = [wt.HANDLE]
    k32.VirtualQuery.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
    k32.VirtualQuery.restype = ctypes.c_size_t
    k32.OpenEventW.restype = wt.HANDLE
    k32.OpenEventW.argtypes = [wt.DWORD, wt.BOOL, wt.LPCWSTR]
    k32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
    k32.OpenProcess.restype = wt.HANDLE
    k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    k32.QueryFullProcessImageNameW.argtypes = [wt.HANDLE, wt.DWORD, wt.LPWSTR, ctypes.POINTER(wt.DWORD)]
    k32.GetModuleHandleW.restype = wt.HMODULE
    u32.GetForegroundWindow.restype = wt.HWND
    u32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
    u32.GetWindowThreadProcessId.restype = wt.DWORD
    u32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
    u32.CallNextHookEx.argtypes = [wt.HHOOK, ctypes.c_int, wt.WPARAM, wt.LPARAM]
    u32.CallNextHookEx.restype = ctypes.c_ssize_t
    u32.SetWindowsHookExW.argtypes = [ctypes.c_int, ctypes.c_void_p, wt.HINSTANCE, wt.DWORD]
    u32.SetWindowsHookExW.restype = wt.HHOOK
    u32.SetWinEventHook.restype = wt.HANDLE
    u32.SetWinEventHook.argtypes = [wt.DWORD, wt.DWORD, wt.HMODULE, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.DWORD]
    u32.PeekMessageW.argtypes = [ctypes.POINTER(wt.MSG), wt.HWND, wt.UINT, wt.UINT, wt.UINT]
    u32.MsgWaitForMultipleObjects.argtypes = [wt.DWORD, ctypes.c_void_p, wt.BOOL, wt.DWORD, wt.DWORD]

    class GUITHREADINFO(ctypes.Structure):
        _fields_ = [("cbSize", wt.DWORD), ("flags", wt.DWORD), ("hwndActive", wt.HWND), ("hwndFocus", wt.HWND),
                    ("hwndCapture", wt.HWND), ("hwndMenuOwner", wt.HWND), ("hwndMoveSize", wt.HWND),
                    ("hwndCaret", wt.HWND), ("rcCaret", wt.RECT)]

    class KBDLLHOOKSTRUCT(ctypes.Structure):
        _fields_ = [("vkCode", wt.DWORD), ("scanCode", wt.DWORD), ("flags", wt.DWORD), ("time", wt.DWORD),
                    ("dwExtraInfo", ctypes.c_size_t)]

    class MEMORY_BASIC_INFORMATION(ctypes.Structure):
        _fields_ = [("BaseAddress", ctypes.c_void_p), ("AllocationBase", ctypes.c_void_p),
                    ("AllocationProtect", wt.DWORD), ("PartitionId", wt.WORD), ("RegionSize", ctypes.c_size_t),
                    ("State", wt.DWORD), ("Protect", wt.DWORD), ("Type", wt.DWORD)]

    u32.GetGUIThreadInfo.argtypes = [wt.DWORD, ctypes.POINTER(GUITHREADINFO)]
    u32.SendMessageTimeoutW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM, wt.UINT, wt.UINT,
                                        ctypes.POINTER(ctypes.c_size_t)]
    u32.SendMessageTimeoutW.restype = ctypes.c_ssize_t
    u32.UnhookWinEvent.argtypes = [wt.HANDLE]
    u32.UnhookWindowsHookEx.argtypes = [wt.HHOOK]

    def qpc() -> int:
        v = ctypes.c_longlong()
        k32.QueryPerformanceCounter(ctypes.byref(v))
        return v.value

    def utc_now() -> str:
        ft = wt.FILETIME()
        k32.GetSystemTimePreciseAsFileTime(ctypes.byref(ft))
        ticks = (ft.dwHighDateTime << 32) | ft.dwLowDateTime
        dt = datetime.datetime(1601, 1, 1, tzinfo=datetime.timezone.utc) + datetime.timedelta(microseconds=ticks // 10)
        return dt.isoformat(timespec="microseconds").replace("+00:00", "Z")

    freq = ctypes.c_longlong()
    k32.QueryPerformanceFrequency(ctypes.byref(freq))

    import queue

    out = open(args.out, "a", encoding="utf-8")
    out_q: "queue.Queue[dict]" = queue.Queue()
    stop = threading.Event()
    writer_done = threading.Event()

    def emit(rec: dict) -> None:
        """打刻してキューに入れるだけ(フックの中からも呼ぶ。JSON 化と書き込みは writer で)。"""
        out_q.put({"qpc": qpc(), "utc": utc_now(), **rec})

    def fail(where: str, e: BaseException) -> None:
        print(f"recorder: {where} stopped: {e!r}", file=sys.stderr)
        emit({"kind": "error", "where": where, "error": repr(e)})
        stop.set()

    def writer() -> None:
        try:
            while not (writer_done.is_set() and out_q.empty()):
                try:
                    rec = out_q.get(timeout=0.2)
                except queue.Empty:
                    continue
                out.write(json.dumps(rec, ensure_ascii=False, separators=(",", ":")) + "\n")
                if out_q.empty():
                    out.flush()
        except Exception as e:  # 書けないなら記録は続けられない
            print(f"recorder: writer stopped: {e!r}", file=sys.stderr)
            stop.set()
        finally:
            out.flush()

    proc_names: dict[int, str] = {}  # pid の再利用で古くなるので、前景の変化と shm_missing で捨てる

    def proc_name(pid: int) -> str:
        if pid in proc_names:
            return proc_names[pid]
        name = "?"
        h = k32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if h:
            buf = ctypes.create_unicode_buffer(520)
            n = wt.DWORD(520)
            if k32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(n)):
                name = os.path.basename(buf.value)
            k32.CloseHandle(h)
        proc_names[pid] = name
        return name

    def class_of(hwnd) -> str:
        buf = ctypes.create_unicode_buffer(256)
        u32.GetClassNameW(hwnd, buf, 256)
        return buf.value

    def focus_thread() -> tuple[int, int] | None:
        """キーボードフォーカスを持つ窓のスレッドとプロセス(awase の observer/mozc_shm.rs::focus_thread_and_process と同じ式)。"""
        fg = u32.GetForegroundWindow()
        if not fg:
            return None
        fg_tid = u32.GetWindowThreadProcessId(fg, None)
        info = GUITHREADINFO(cbSize=ctypes.sizeof(GUITHREADINFO))
        hwnd = fg
        if u32.GetGUIThreadInfo(fg_tid, ctypes.byref(info)) and info.hwndFocus:
            hwnd = info.hwndFocus
        pid = wt.DWORD()
        tid = u32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        return (tid, pid.value) if tid else None

    def read_block(tid: int) -> dict | None:
        h = k32.OpenFileMappingW(4, False, f"Local\\mozc-readable-ime-{tid}")  # FILE_MAP_READ
        if not h:
            return None
        try:
            view = k32.MapViewOfFile(h, 4, 0, 0, 0)
            if not view:
                return None
            try:
                mbi = MEMORY_BASIC_INFORMATION()
                k32.VirtualQuery(view, ctypes.byref(mbi), ctypes.sizeof(mbi))
                region = mbi.RegionSize
                for _ in range(50):
                    seq1 = struct.unpack("<I", ctypes.string_at(view + 8, 4))[0]
                    if seq1 % 2:
                        continue
                    version = struct.unpack("<I", ctypes.string_at(view + 4, 4))[0]
                    size = min(block_size(version), region)
                    if size == 0:
                        return None
                    raw = ctypes.string_at(view, size)
                    seq2 = struct.unpack("<I", ctypes.string_at(view + 8, 4))[0]
                    if seq1 == seq2 and seq1 != 0:
                        return decode_block(raw)
                return None
            finally:
                k32.UnmapViewOfFile(view)
        finally:
            k32.CloseHandle(h)

    def poller() -> None:
        try:
            poller_loop()
        except Exception as e:
            fail("poller", e)

    def poller_loop() -> None:
        winmm.timeBeginPeriod(1)
        ev = k32.OpenEventW(0x00100000, False, "Local\\mozc-readable-ime-changed")  # SYNCHRONIZE
        last: dict | None = None
        last_tid = None
        missing_for = None
        period = max(1, args.period_ms)
        try:
            while not stop.is_set():
                if ev:
                    k32.WaitForSingleObject(ev, period)
                else:
                    time.sleep(period / 1000)
                    ev = k32.OpenEventW(0x00100000, False, "Local\\mozc-readable-ime-changed")
                ft = focus_thread()
                if ft is None:
                    continue
                tid, pid = ft
                block = read_block(tid)
                if block is None:
                    if missing_for != tid:
                        missing_for = tid
                        proc_names.pop(pid, None)
                        emit({"kind": "shm_missing", "tid": tid, "pid": pid, "proc": proc_name(pid)})
                    last = None
                    continue
                missing_for = None
                if tid != last_tid or changed(last, block):
                    emit({"kind": "shm", "tid": tid, "pid": pid, "proc": proc_name(pid), **block})
                    last, last_tid = block, tid
        finally:
            winmm.timeEndPeriod(1)

    ping_q: "queue.Queue[tuple[int, int]]" = queue.Queue()

    def pinger() -> None:
        try:
            pinger_loop()
        except Exception as e:
            fail("pinger", e)

    def pinger_loop() -> None:
        """開閉のキーの後、フォーカスの窓のスレッドが WM_NULL に応答するまでの時間を測る(フックを待たせない)。"""
        while not stop.is_set():
            try:
                trigger = ping_q.get(timeout=0.2)
            except queue.Empty:
                continue
            fg = u32.GetForegroundWindow()
            if not fg:
                continue
            fg_tid = u32.GetWindowThreadProcessId(fg, None)
            info = GUITHREADINFO(cbSize=ctypes.sizeof(GUITHREADINFO))
            ok_info = bool(u32.GetGUIThreadInfo(fg_tid, ctypes.byref(info)))
            hwnd = info.hwndFocus if ok_info and info.hwndFocus else fg
            pid = wt.DWORD()
            tid = u32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            pings = []
            start = qpc()
            while not stop.is_set():
                off = (qpc() - start) * 1000 / freq.value
                if off > PING_SPAN_MS:
                    break
                t0 = qpc()
                res = ctypes.c_size_t()
                ok = u32.SendMessageTimeoutW(hwnd, 0, 0, 0, 0x0002, PING_TIMEOUT_MS, ctypes.byref(res))  # WM_NULL, SMTO_ABORTIFHUNG
                lat = (qpc() - t0) * 1000 / freq.value
                pings.append([round(off, 1), round(lat, 2), bool(ok)])
                rest = PING_STEP_MS - lat
                if rest > 0:
                    time.sleep(rest / 1000)
            # 測っている間に来た起点はまとめる(同じ窓の同じ間を測っているので)。
            merged = []
            while True:
                try:
                    merged.append(ping_q.get_nowait())
                except queue.Empty:
                    break
            gui = (info.flags, bool(info.hwndCapture), bool(info.hwndMenuOwner)) if ok_info else None
            emit(make_ping_record(trigger, merged, start, tid, pid.value, proc_name(pid.value), class_of(hwnd), gui,
                                  pings))

    # ---- フック(メインスレッドのメッセージループで受ける) ----
    WINEVENTPROC = ctypes.WINFUNCTYPE(None, wt.HANDLE, wt.DWORD, wt.HWND, wt.LONG, wt.LONG, wt.DWORD, wt.DWORD)
    LLPROC = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, ctypes.c_int, wt.WPARAM, wt.LPARAM)
    EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE, EVENT_OBJECT_FOCUS = 0x0003, 0x8002, 0x8003, 0x8005

    def on_winevent(_hook, event, hwnd, id_object, _id_child, _thread, _time):
        try:
            if not hwnd:
                return
            if event in (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE):
                if id_object != 0:  # OBJID_WINDOW
                    return
                cls = class_of(hwnd)
                if cls in CANDIDATE_CLASSES:
                    emit({"kind": "win", "event": "show" if event == EVENT_OBJECT_SHOW else "hide", "cls": cls,
                          "hwnd": hwnd})
                return
            pid = wt.DWORD()
            tid = u32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if event == EVENT_SYSTEM_FOREGROUND:
                proc_names.pop(pid.value, None)
            emit({"kind": "win", "event": "foreground" if event == EVENT_SYSTEM_FOREGROUND else "focus",
                  "cls": class_of(hwnd), "tid": tid, "pid": pid.value, "proc": proc_name(pid.value)})
        except Exception as e:  # フックの中で例外を外へ出さない
            print(f"recorder: winevent error: {e}", file=sys.stderr)

    ctrl_held: set[int] = set()  # フックの中だけで触る(メインスレッド)

    def on_key(code, wparam, lparam):
        try:
            if code == 0:
                k = ctypes.cast(lparam, ctypes.POINTER(KBDLLHOOKSTRUCT)).contents
                vk = k.vkCode
                up = wparam in (0x0101, 0x0105)  # WM_KEYUP / WM_SYSKEYUP
                injected = bool(k.flags & 0x10)
                if vk in CTRL_VKS:
                    (ctrl_held.discard if up else ctrl_held.add)(vk)
                if key_should_record(vk, injected, bool(ctrl_held)):
                    emit({"kind": "key", "vk": vk, "up": up, "injected": injected,
                          "extended": bool(k.flags & 0x01), "time": k.time})
                    if args.ping and not up and vk in PING_VKS:
                        ping_q.put((qpc(), vk))
        except Exception as e:  # フックの中で例外を外へ出さない(CallNextHookEx は必ず呼ぶ)
            print(f"recorder: key hook error: {e!r}", file=sys.stderr)
        return u32.CallNextHookEx(None, code, wparam, lparam)

    winevent_cb = WINEVENTPROC(on_winevent)
    key_cb = LLPROC(on_key)
    hooks = [
        u32.SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, winevent_cb, 0, 0, 0),
        u32.SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE, None, winevent_cb, 0, 0, 0),
        u32.SetWinEventHook(EVENT_OBJECT_FOCUS, EVENT_OBJECT_FOCUS, None, winevent_cb, 0, 0, 0),
    ]
    kb_hook = u32.SetWindowsHookExW(13, key_cb, k32.GetModuleHandleW(None), 0)  # WH_KEYBOARD_LL

    tw = threading.Thread(target=writer, daemon=True)
    tw.start()
    emit({"kind": "header", "qpc_freq": freq.value, "pid": os.getpid(), "hooks_ok": all(hooks) and bool(kb_hook),
          "period_ms": args.period_ms, "schema": 2, "ping": args.ping, "thumb_keys": "ctrl_or_injected"})
    t = threading.Thread(target=poller, daemon=True)
    t.start()
    tp = threading.Thread(target=pinger, daemon=True)
    if args.ping:
        tp.start()
    print(f"recorder: writing {args.out} (Ctrl+C to stop)", file=sys.stderr)
    msg = wt.MSG()
    end = time.monotonic() + args.duration if args.duration else None
    # GetMessageW で待つと Ctrl+C が効かないので、100ms ごとに戻る待ち方にする。
    try:
        while (end is None or time.monotonic() < end) and not stop.is_set():
            u32.MsgWaitForMultipleObjects(0, None, False, 100, 0x04FF)  # QS_ALLINPUT
            while u32.PeekMessageW(ctypes.byref(msg), None, 0, 0, 1):  # PM_REMOVE
                u32.TranslateMessage(ctypes.byref(msg))
                u32.DispatchMessageW(ctypes.byref(msg))
    except KeyboardInterrupt:
        pass
    stop.set()
    t.join(1)
    if args.ping:
        tp.join(PING_SPAN_MS / 1000 + 2.5)
    for h in hooks:
        if h:
            u32.UnhookWinEvent(h)
    if kb_hook:
        u32.UnhookWindowsHookEx(kb_hook)
    emit({"kind": "footer"})
    writer_done.set()
    tw.join(5)
    out.close()
    return 0


# ---- 自己テスト(Linux でも動く) ------------------------------------------------------------------------------------


def selftest() -> int:
    v5 = list(range(35))
    v5[0] = MAGIC
    v5[1] = 6
    raw5 = struct.pack(FMT_V5, *v5)
    v6 = [11, 0, 0, 0, 0, 0] + [3, 1, 0, 0, 0, 0] + [70, 0, 0, 0, 0, 0] + [0b10, 2, 0x80004005, 0]
    raw6 = struct.pack(FMT_V6, *v6)
    d = decode_block(raw5 + raw6)
    assert d is not None and d["version"] == 6
    assert d["open_change_count"] == {"server": 3, "compartment": 1, "focus": 0, "initialize": 0, "tip_ui": 0,
                                      "reconversion": 0}
    assert d["open_change_last_open"]["compartment"] is True and d["open_change_last_open"]["server"] is False
    assert d["set_open_fail_count"] == 2 and d["set_open_last_hresult"] == 0x80004005
    assert "magic" not in d and "seq" not in d
    v5[1] = 5
    d5 = decode_block(struct.pack(FMT_V5, *v5))
    assert d5 is not None and "open_change_count" not in d5
    d3 = decode_block(struct.pack(FMT_V5, *v5)[:80])
    assert d3 is not None and d3["key_seq"] == v5[15] and d3["key_eaten_count"] == 0
    v5[0] = 0
    assert decode_block(struct.pack(FMT_V5, *v5)) is None
    assert block_size(6) == 272 and block_size(7) == 272 and block_size(5) == 160 and block_size(1) == 0
    # 親指キー(無変換・変換)は Ctrl 付きか注入のときだけ。文字のキーは記録しない。
    assert key_should_record(0x1D, injected=False, ctrl_down=True)
    assert not key_should_record(0x1D, injected=False, ctrl_down=False)
    assert not key_should_record(0x1C, injected=False, ctrl_down=False)
    assert key_should_record(0x1C, injected=True, ctrl_down=False)
    assert key_should_record(0x1A, injected=True, ctrl_down=False) and key_should_record(0xF2, False, False)
    assert key_should_record(0xA2, False, False) and not key_should_record(0x41, False, True)
    # ping の行の形(analyze.py が読む項目)
    p = make_ping_record((100, 0x1A), [(120, 0xF2)], 105, 7, 8, "app.exe", "Cls", (0, False, True),
                         [[0.0, 1.5, True], [50.0, 2000.0, False]])
    assert p["kind"] == "ping" and p["trigger_vk"] == 0x1A and p["trigger_qpc"] == 100 and p["merged"] == 1
    assert p["merged_triggers"] == [[120, 0xF2]] and p["has_menu_owner"] and not p["has_capture"]
    assert make_ping_record((1, 2), [], 1, 0, 0, "?", "", None, [])["gui_flags"] is None
    print("recorder selftest: ok")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default=f"lab-{datetime.datetime.now():%Y%m%d-%H%M%S}.jsonl")
    ap.add_argument("--period-ms", type=int, default=10, help="pulse を待つ上限(この周期でも読む)")
    ap.add_argument("--duration", type=float, default=0, help="秒。0 なら Ctrl+C まで")
    ap.add_argument("--no-ping", dest="ping", action="store_false",
                    help="開閉のキーの後に WM_NULL を送らない(ping が結果を変えるかの対照)")
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()
    if args.selftest:
        return selftest()
    if sys.platform != "win32":
        print("recorder: Windows でだけ動く(--selftest は除く)", file=sys.stderr)
        return 2
    return run(args)


if __name__ == "__main__":
    sys.exit(main())
