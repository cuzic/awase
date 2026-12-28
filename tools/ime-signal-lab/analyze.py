"""ADR-298 段階 1 の突き合わせ: recorder.py の JSONL から、手がかりごとの当たり外れを数える。

    python3 -I analyze.py lab-20261208.jsonl [--window-ms 300] [--json]
    python3 -I analyze.py --selftest

- S1 候補窓の SHOW: SHOW のうち、組成の開始(`composition_start_count` の増加)と近いもの・組成の途中のもの・組成が無いもの。
- S2 閉のキー: 注入の `VK_IME_OFF` の Down ごとに、送った時点の組成の段階・候補の種類と、その後の共有メモリの読みを
  ADR-298 の S2 の表で分ける(version 6 の経路別の数を使う。version 5 以下では `no_v6`)。閉までの時間(経路の QPC から)も出す。
  - 見る窓は `--window-ms`(既定 300ms。BUG-249 の失敗の定義と同じ)と、次の IME のキーの Down の手前の、早い方まで。
    利用者が閉じた後にひらがなキーで開け直した回を「閉じない」に数えないため(窓の最後の読みだけを見ると、同じ経路 server の
    閉と開で、閉が消える)。
  - 窓の読みを時刻順に見て、どこかで `tsf_open=0` を読めたら閉じたとする。読みが 1 つも無い(何も変わらない)なら `not_delivered`。
  - 送る前から閉なら `already_closed`、直前の読みが `shm_missing`(Mozc の無い窓)なら `no_snapshot`。
  - 前の注入の `VK_IME_OFF` の窓の中で来たもの(drift correction などの再送)は `resend` の印を付けて集計から外す(ADR-298 決定 8:
    最初の閉のキーの結果だけで数える)。物理の `VK_IME_OFF` は数だけ出す。
- S3 閉の後の遅れた SHOW: S2 で閉じた後 1500ms の間に、IME が閉のまま(`tsf_open=0`)で来た候補窓の SHOW。
- S5 ping(schema 2): `WM_NULL` の応答時間の分布と、S2 の各件に近い起点の最大の応答時間。

出力には打鍵の文字を含めない(記録にも無い)。プロセス名は集計の内訳にだけ出す。
"""

from __future__ import annotations

import argparse
import bisect
import collections
import json
import sys

OPEN_CAUSES = ("server", "compartment", "focus", "initialize", "tip_ui", "reconversion")
VK_IME_OFF = 0x1A
CTRL_VKS = {0x11, 0xA2, 0xA3}
IME_VKS = {0x15, 0x16, 0x19, 0x1A, 0x1C, 0x1D, 0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6}  # recorder.py と同じ
S3_WINDOW_MS = 1500.0
PING_NEAR_MS = 50.0


def load(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


class Recording:
    def __init__(self, recs):
        self.recs = sorted(recs, key=lambda r: r["qpc"])
        hdr = next((r for r in self.recs if r.get("kind") == "header"), None)
        self.freq = hdr["qpc_freq"] if hdr else 10_000_000
        self.shm = [r for r in self.recs if r.get("kind") == "shm"]
        self.shm_qpc = [r["qpc"] for r in self.shm]
        # 直前の読みを探すときは shm_missing も並べる(Mozc の無い窓へ移った後に、古い別のスレッドの読みを使わない)。
        self.snaps = [r for r in self.recs if r.get("kind") in ("shm", "shm_missing")]
        self.snap_qpc = [r["qpc"] for r in self.snaps]
        self.wins = [r for r in self.recs if r.get("kind") == "win"]
        self.keys = [r for r in self.recs if r.get("kind") == "key"]
        self.key_qpc = [r["qpc"] for r in self.keys]
        self.pings = [r for r in self.recs if r.get("kind") == "ping"]
        self.errors = [r for r in self.recs if r.get("kind") == "error"]

    def ms(self, dq):
        return dq * 1000.0 / self.freq

    def shm_before(self, q):
        """q より前の最後の読み(`shm_missing` なら None)。"""
        i = bisect.bisect_left(self.snap_qpc, q)
        if i == 0 or self.snaps[i - 1].get("kind") != "shm":
            return None
        return self.snaps[i - 1]

    def shm_between(self, q0, q1, tid):
        i = bisect.bisect_right(self.shm_qpc, q0)
        out = []
        while i < len(self.shm) and self.shm_qpc[i] <= q1:
            if self.shm[i]["tid"] == tid:
                out.append(self.shm[i])
            i += 1
        return out

    def next_ime_key_down(self, q):
        """q より後の最初の IME のキーの Down の qpc(無ければ None)。"""
        i = bisect.bisect_right(self.key_qpc, q)
        while i < len(self.keys):
            k = self.keys[i]
            if not k["up"] and k["vk"] in IME_VKS:
                return k["qpc"]
            i += 1
        return None

    def ctrl_down_at(self, q):
        down = set()
        for k in self.keys:
            if k["qpc"] >= q:
                break
            if k["vk"] in CTRL_VKS:
                if k["up"]:
                    down.discard(k["vk"])
                else:
                    down.add(k["vk"])
        return bool(down)


def d32(a, b):
    """b - a を u32 のラップ込みで。"""
    return (b - a) & 0xFFFFFFFF


def classify_off(before, after_list):
    """S2: VK_IME_OFF の前の読みと、その後の読みの列から分類する(ADR-298 の S2 の表)。"""
    if before is None:
        return "no_snapshot", {}
    if before["tsf_open"] == 0:
        return "already_closed", {}
    if not after_list:
        # 読みは変化したときだけ出る。窓の間に何も変わらず開のまま = key_seq も進んでいない。
        return "not_delivered", {"dkey": 0}
    # 窓の中で一度でも閉を読めたら、その読みで判定する(その後の開け直しで閉が消えないように)。
    last = next((r for r in after_list if r["tsf_open"] == 0), after_list[-1])
    if "open_change_count" not in before or "open_change_count" not in last:
        return "no_v6", {}
    dcount = {c: d32(before["open_change_count"][c], last["open_change_count"][c]) for c in OPEN_CAUSES}
    dkey = d32(before["key_seq"], last["key_seq"])
    deaten = d32(before["key_eaten_count"], last["key_eaten_count"])
    dpassed = d32(before["key_passed_count"], last["key_passed_count"])
    dfail = d32(before["set_open_fail_count"], last["set_open_fail_count"])
    dterm = d32(before["submit_terminated_count"], last["submit_terminated_count"])
    detail = {"dcount": {c: v for c, v in dcount.items() if v}, "dkey": dkey, "deaten": deaten,
              "dpassed": dpassed, "dfail": dfail, "dterm": dterm, "open_before": before["tsf_open"],
              "open_after": last["tsf_open"]}
    # 経路ごとの最後の変化を時刻順に並べ、閉→開の並びを見る。
    changes = sorted((last["open_change_qpc"][c], c, last["open_change_last_open"][c])
                     for c in OPEN_CAUSES if dcount[c])
    detail["order"] = [(c, "open" if o else "close") for _, c, o in changes]
    closed_by = [c for _, c, o in changes if not o]
    if last["tsf_open"] == 0:
        if dcount["server"] and "server" in closed_by:
            return "closed_by_mozc", detail
        if dcount["compartment"] and "compartment" in closed_by and dkey == 0:
            return "closed_by_compartment_without_key", detail
        if closed_by:
            return f"closed_by_{closed_by[0]}", detail
        return "closed_unknown_path", detail
    # 開のまま(または開き直された)。
    if closed_by:
        if dfail and "server" in closed_by:
            return "write_failed_then_reopened", detail
        reopen = [c for _, c, o in changes if o]
        return f"closed_then_reopened_by_{reopen[-1] if reopen else 'unknown'}", detail
    if dterm:
        return "app_terminated_composition", detail
    if dkey == 0:
        return "not_delivered", detail
    if deaten:
        return "eaten_not_closed", detail
    if dpassed:
        return "passed_not_closed", detail
    return "open_unexplained", detail


def ping_near(rec: Recording, q):
    """q の近く(PING_NEAR_MS 以内)を起点にした ping の行(まとめられた起点も含む)。"""
    near = int(PING_NEAR_MS * rec.freq / 1000)
    for p in rec.pings:
        qs = [p["trigger_qpc"]] + [t[0] for t in p.get("merged_triggers", [])]
        if any(abs(x - q) <= near for x in qs):
            return p
    return None


def analyze(rec: Recording, window_ms=300.0):
    win_q = int(window_ms * rec.freq / 1000)
    report = {}

    # ---- S2
    s2 = []
    offs = [k for k in rec.keys if k["vk"] == VK_IME_OFF and not k["up"]]
    report["physical_off"] = sum(1 for k in offs if not k["injected"])
    last_counted = None
    for k in (k for k in offs if k["injected"]):
        q = k["qpc"]
        resend = last_counted is not None and q - last_counted <= win_q
        if not resend:
            last_counted = q
        before = rec.shm_before(q)
        tid = before["tid"] if before else None
        nxt = rec.next_ime_key_down(q)
        end = q + win_q if nxt is None else min(q + win_q, nxt - 1)
        after = rec.shm_between(q, end, tid) if tid is not None else []
        cls, detail = classify_off(before, after)
        latency = None
        closed_read = next((r for r in after if r["tsf_open"] == 0), None)
        if before is not None and closed_read is not None and "open_change_qpc" in closed_read:
            closes = [closed_read["open_change_qpc"][c] for c in OPEN_CAUSES
                      if detail.get("dcount", {}).get(c) and not closed_read["open_change_last_open"][c]]
            if closes:
                latency = round(rec.ms(min(closes) - q), 1)
        p = ping_near(rec, q)
        s2.append({
            "qpc": q, "utc": k["utc"], "injected": k["injected"], "ctrl_down": rec.ctrl_down_at(q),
            "resend": resend, "window_cut_by_key": nxt is not None and nxt - 1 < q + win_q,
            "proc": before.get("proc") if before else None,
            "phase": before.get("phase") if before else None,
            "candidate_category": before.get("candidate_category") if before else None,
            "class": cls, "close_latency_ms": latency,
            "ping_max_ms": max((x[1] for x in p["pings"]), default=None) if p else None, **detail,
        })
    report["s2"] = s2
    report["s2_summary"] = collections.Counter(
        (e["proc"], e["phase"], e["candidate_category"], e["class"]) for e in s2 if not e["resend"])

    # ---- S1
    shows = [w for w in rec.wins if w.get("event") == "show"]
    s1 = collections.Counter()
    near_q = int(50 * rec.freq / 1000)
    for w in shows:
        b = rec.shm_before(w["qpc"] + near_q)
        a = rec.shm_before(w["qpc"] - near_q)
        if b is None:
            s1["no_snapshot"] += 1
        elif a is not None and a["tid"] == b["tid"] and d32(a["composition_start_count"], b["composition_start_count"]):
            s1["near_composition_start"] += 1
        elif b.get("phase"):
            s1["within_composition"] += 1
        else:
            s1["no_composition"] += 1
    report["s1"] = s1

    # ---- S3
    s3 = []
    s3_q = int(S3_WINDOW_MS * rec.freq / 1000)
    for e in s2:
        if not e["class"].startswith("closed_by"):
            continue
        q0 = e["qpc"]
        for w in shows:
            if w["qpc"] <= q0 or w["qpc"] > q0 + s3_q:
                continue
            s = rec.shm_before(w["qpc"])
            if s is not None and s["tsf_open"] == 0:
                s3.append({"off_utc": e["utc"], "show_after_ms": round(rec.ms(w["qpc"] - q0), 1), "cls": w["cls"]})
    report["s3"] = s3

    # ---- S5 ping
    samples = [x for p in rec.pings for x in p["pings"]]
    report["s5"] = {"records": len(rec.pings), "samples": len(samples),
                    "timeouts": sum(1 for x in samples if not x[2]),
                    "over_100ms": sum(1 for x in samples if x[1] > 100),
                    "max_ms": max((x[1] for x in samples), default=None)}
    report["errors"] = rec.errors
    return report


def print_report(report):
    print("== S2 VK_IME_OFF の行方(プロセス, phase, 候補の種類, 分類): 件数")
    for (proc, phase, cat, cls), n in sorted(report["s2_summary"].items(), key=lambda x: -x[1]):
        print(f"  {n:4d}  {proc}  phase={phase} cat={cat}  {cls}")
    lat = sorted(e["close_latency_ms"] for e in report["s2"] if e["close_latency_ms"] is not None)
    if lat:
        print(f"  閉までの時間(ms): n={len(lat)} min={lat[0]} median={lat[len(lat) // 2]} max={lat[-1]}")
    first = [e for e in report["s2"] if not e["resend"]]
    ctrl = sum(1 for e in first if e["ctrl_down"])
    print(f"  Ctrl が押されたままの VK_IME_OFF: {ctrl} / {len(first)}"
          f"(再送 {len(report['s2']) - len(first)} 件と物理の VK_IME_OFF {report['physical_off']} 件は除く)")
    for e in first:
        if e["class"] == "not_delivered":
            print(f"  not_delivered: {e['utc']}  {e['proc']}  ping の最大 {e['ping_max_ms']} ms")
    print("== S1 候補窓の SHOW")
    for k, n in report["s1"].most_common():
        print(f"  {n:4d}  {k}")
    print(f"== S3 閉が効いた後の SHOW(IME が閉のまま): {len(report['s3'])} 件")
    for e in report["s3"][:20]:
        print(f"  {e}")
    s5 = report["s5"]
    print(f"== S5 WM_NULL: 行 {s5['records']}、測定 {s5['samples']}、無応答 {s5['timeouts']}、100ms 超 {s5['over_100ms']}、"
          f"最大 {s5['max_ms']} ms")
    for e in report["errors"]:
        print(f"!! 記録係が止まった: {e.get('utc')} {e.get('where')} {e.get('error')}")


# ---- 自己テスト --------------------------------------------------------------------------------------------------


def _shm(q, tid=100, open_=1, key_seq=10, eaten=5, passed=5, counts=None, qpcs=None, last_open=None, fail=0, term=0,
         phase=1, csc=1, cat=1):
    counts = counts or dict.fromkeys(OPEN_CAUSES, 0)
    return {"kind": "shm", "qpc": q, "utc": "t", "tid": tid, "pid": 1, "proc": "app.exe", "version": 6,
            "tsf_open": open_, "key_seq": key_seq, "key_eaten_count": eaten, "key_passed_count": passed,
            "phase": phase, "candidate_category": cat, "composition_start_count": csc,
            "submit_terminated_count": term, "set_open_fail_count": fail,
            "open_change_count": counts, "open_change_qpc": qpcs or dict.fromkeys(OPEN_CAUSES, 0),
            "open_change_last_open": last_open or dict.fromkeys(OPEN_CAUSES, True)}


def selftest():
    base = dict.fromkeys(OPEN_CAUSES, 0)
    hdr = {"kind": "header", "qpc": 0, "utc": "t", "qpc_freq": 1000}  # 1 qpc = 1 ms
    key = {"kind": "key", "qpc": 1000, "utc": "t", "vk": VK_IME_OFF, "up": False, "injected": True}
    before = _shm(900)
    # 1. Mozc が閉じた
    after = _shm(1050, open_=0, key_seq=11, eaten=6, counts={**base, "server": 1},
                 qpcs={**base, "server": 1030}, last_open={**dict.fromkeys(OPEN_CAUSES, True), "server": False})
    r = analyze(Recording([hdr, before, key, after]))
    assert r["s2"][0]["class"] == "closed_by_mozc", r["s2"][0]
    assert r["s2"][0]["close_latency_ms"] == 30.0
    # 2. 閉じてからフォーカスで開き直された
    after = _shm(1050, open_=1, key_seq=11, eaten=6, counts={**base, "server": 1, "focus": 1},
                 qpcs={**base, "server": 1020, "focus": 1040},
                 last_open={**dict.fromkeys(OPEN_CAUSES, True), "server": False})
    assert analyze(Recording([hdr, before, key, after]))["s2"][0]["class"] == "closed_then_reopened_by_focus"
    # 3. 書き込みの失敗
    after = _shm(1050, open_=1, key_seq=11, eaten=6, fail=1, counts={**base, "server": 1, "focus": 1},
                 qpcs={**base, "server": 1020, "focus": 1040},
                 last_open={**dict.fromkeys(OPEN_CAUSES, True), "server": False})
    assert analyze(Recording([hdr, before, key, after]))["s2"][0]["class"] == "write_failed_then_reopened"
    # 4. 届いていない
    after = _shm(1050, open_=1, phase=1)
    assert analyze(Recording([hdr, before, key, after]))["s2"][0]["class"] == "not_delivered"
    # 5. 食べたが閉じない(Ctrl が押されたまま)
    ctrl = {"kind": "key", "qpc": 990, "utc": "t", "vk": 0xA2, "up": False, "injected": False}
    after = _shm(1050, open_=1, key_seq=11, eaten=6)
    e = analyze(Recording([hdr, before, ctrl, key, after]))["s2"][0]
    assert e["class"] == "eaten_not_closed" and e["ctrl_down"] is True
    # 6. アプリが組成を打ち切った
    after = _shm(1050, open_=1, key_seq=11, eaten=6, term=1)
    assert analyze(Recording([hdr, before, key, after]))["s2"][0]["class"] == "app_terminated_composition"
    # 7. OS が compartment を直接書いた(キーは TIP に届かない)
    after = _shm(1050, open_=0, counts={**base, "compartment": 1}, qpcs={**base, "compartment": 1010},
                 last_open={**dict.fromkeys(OPEN_CAUSES, True), "compartment": False})
    assert analyze(Recording([hdr, before, key, after]))["s2"][0]["class"] == "closed_by_compartment_without_key"
    # 8. S1・S3: 組成の開始の SHOW と、閉が効いた後の SHOW
    show1 = {"kind": "win", "qpc": 905, "utc": "t", "event": "show", "cls": "MozcCandidateWindow"}
    s_comp = _shm(850, csc=0, phase=0)
    s_after_start = _shm(920, csc=1, phase=1)
    after = _shm(1050, open_=0, key_seq=11, eaten=6, counts={**base, "server": 1},
                 qpcs={**base, "server": 1030}, last_open={**dict.fromkeys(OPEN_CAUSES, True), "server": False})
    late = {"kind": "win", "qpc": 1100, "utc": "t", "event": "show", "cls": "MozcCandidateWindow"}
    r = analyze(Recording([hdr, s_comp, show1, s_after_start, key, after, late]))
    assert r["s1"]["near_composition_start"] == 1, r["s1"]
    assert len(r["s3"]) == 1 and r["s3"][0]["show_after_ms"] == 100.0
    # 9. 閉じた後、ひらがなキーで開け直した(同じ経路 server の閉と開)。開け直しで閉が消えない(R1)
    closed = _shm(1030, open_=0, key_seq=11, eaten=6, counts={**base, "server": 1}, qpcs={**base, "server": 1025},
                  last_open={**dict.fromkeys(OPEN_CAUSES, True), "server": False})
    hira = {"kind": "key", "qpc": 1200, "utc": "t", "vk": 0xF2, "up": False, "injected": False}
    reopened = _shm(1210, open_=1, key_seq=12, eaten=7, counts={**base, "server": 2}, qpcs={**base, "server": 1205})
    r = analyze(Recording([hdr, before, key, closed, hira, reopened]))
    assert r["s2"][0]["class"] == "closed_by_mozc" and r["s2"][0]["close_latency_ms"] == 25.0, r["s2"][0]
    r = analyze(Recording([hdr, before, key, closed, hira, reopened]), window_ms=1500)
    assert r["s2"][0]["class"] == "closed_by_mozc" and r["s2"][0]["window_cut_by_key"], r["s2"][0]
    # 10. BUG-249 の取りこぼし: 何も届かず、800ms 後に打った文字は食べられる。300ms の窓では not_delivered(R2)
    typed = _shm(1800, open_=1, key_seq=11, eaten=6)
    e = analyze(Recording([hdr, before, key, typed]))["s2"][0]
    assert e["class"] == "not_delivered", e
    # 11. 送る前から閉(R3)
    e = analyze(Recording([hdr, _shm(900, open_=0), key, _shm(1050, open_=0, key_seq=11, passed=6)]))["s2"][0]
    assert e["class"] == "already_closed", e
    # 12. 直前が shm_missing(Mozc の無い窓へ移った)なら古い読みを使わない(R4)
    missing = {"kind": "shm_missing", "qpc": 950, "utc": "t", "tid": 200}
    assert analyze(Recording([hdr, before, missing, key]))["s2"][0]["class"] == "no_snapshot"
    # 13. 窓の中の 2 回目の注入の VK_IME_OFF は再送として集計から外す。物理の VK_IME_OFF は数だけ(R5)
    key2 = {**key, "qpc": 1100}
    phys = {**key, "qpc": 5000, "injected": False}
    r = analyze(Recording([hdr, before, key, key2, phys, after]))
    assert [e["resend"] for e in r["s2"]] == [False, True] and r["physical_off"] == 1
    assert sum(r["s2_summary"].values()) == 1
    # 14. ping の行(recorder.py の make_ping_record の形)を S2 の件と S5 に結び付ける
    ping = {"kind": "ping", "qpc": 2600, "utc": "t", "trigger_vk": VK_IME_OFF, "trigger_qpc": 1001,
            "merged_triggers": [], "pings": [[0.0, 1.0, True], [50.0, 446.0, True]]}
    r = analyze(Recording([hdr, before, key, typed, ping]))
    assert r["s2"][0]["ping_max_ms"] == 446.0 and r["s5"]["over_100ms"] == 1 and r["s5"]["timeouts"] == 0
    print("analyze selftest: ok")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("jsonl", nargs="?")
    ap.add_argument("--window-ms", type=float, default=300.0)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    if not a.jsonl:
        ap.error("jsonl が要る")
    report = analyze(Recording(load(a.jsonl)), a.window_ms)
    if a.json:
        report["s2_summary"] = [list(k) + [n] for k, n in report["s2_summary"].items()]
        json.dump(report, sys.stdout, ensure_ascii=False, indent=1, default=str)
    else:
        print_report(report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
