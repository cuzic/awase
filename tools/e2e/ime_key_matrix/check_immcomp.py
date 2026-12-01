#!/usr/bin/env python3
"""`typing_stress --mode=immcomp`(BUG-219 の追加調査、ci/imm-read-composition 専用)のログを集計する。

入力中・変換中など「IME が実際に開いている」操作の直後に、IMM の開閉の読みが「閉」を返すかを数える。
読み方: prod(awase の prefetch と同じ読み、別プロセス)/ raw(門前払いなしの WM_IME_CONTROL、別プロセス)/
himc(自プロセスの入力欄だけ。ImmGetContext → ImmGetOpenStatus、同じプロセスの別スレッド)。
経過 ms の区間ごとに on/off/none を数える。正解: 入力中の操作(a,b,c*,b_fast,e,d,d_fast)は「開」。
対照(ctl_*)は最後の k,a で決めた truth_after(300ms 以降の読みと比べる)。有効でない試行(valid=false)は数えない。
判定はしない(観測のみ)。INVALID(終了コード 3)は「実行できなかった」だけ: abort・完走マーカー無し・immcomp 行 0 件。
使い方: check_immcomp.py [--json out.json] <typing_stress.log>
"""
import argparse
import json
import os
import sys
from collections import defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from e2e_common import ts_json_records as parse  # noqa: E402

BUCKETS = [(-40, 0), (0, 50), (50, 100), (100, 200), (200, 300), (300, 1000), (1000, 6000)]
COMP_OPS = {"a", "b", "c1", "c2", "c3", "d", "b_fast", "d_fast", "e"}


def bucket(dt: int) -> str:
    for lo, hi in BUCKETS:
        if lo <= dt < hi:
            return f"{lo}..{hi}"
    return "other"


def conv_native(c: str):
    try:
        return int(c, 16) & 1 == 1
    except (TypeError, ValueError):
        return None


def samples(r: dict):
    """(reader, dt, open: '1'|'0'|'n', conv, cand) の列。"""
    for row in r.get("ext", []):
        dt, p, rw, pc, rc, cand = (row + ["-"] * 6)[:6]
        yield "prod", int(dt), p, pc, cand
        yield "raw", int(dt), rw, rc, cand
    for row in r.get("own", []):
        dt, o, c, ln = row
        yield "himc", int(dt), {1: "1", 0: "0"}.get(o, "n"), (f"{c:#x}" if c >= 0 else "n"), f"complen={ln}"


def analyze(recs: list, done: bool) -> dict:
    rows = [r for r in recs if r.get("type") == "immcomp"]
    cfg = next((r for r in recs if r.get("type") == "config"), {})
    reasons = [r.get("reason", "") for r in recs if r.get("type") == "abort"]
    if not done:
        reasons.append("完走マーカー(=== 完了 ===)が無い")
    if not rows:
        reasons.append("immcomp 行が 0 件")
    # table[op][reader][bucket] = {on,off,none}
    table = defaultdict(lambda: defaultdict(lambda: defaultdict(lambda: {"on": 0, "off": 0, "none": 0})))
    trials = defaultdict(lambda: {"valid": 0, "invalid": 0})
    false_closed, false_open, open_alnum = [], [], []
    cand_seen = defaultdict(int)
    convs_when_off = defaultdict(lambda: defaultdict(int))
    for r in rows:
        op = r.get("op", "?")
        valid = bool(r.get("valid"))
        trials[op]["valid" if valid else "invalid"] += 1
        if not valid:
            continue
        truth = "open" if op in COMP_OPS else r.get("truth_after")
        for reader, dt, o, conv, cand in samples(r):
            if dt < -40:
                continue
            b = bucket(dt)
            k = {"1": "on", "0": "off"}.get(o, "none")
            table[op][reader][b][k] += 1
            if reader != "himc" and cand not in ("-", None) and dt >= 0:
                cand_seen[cand] += 1
            # 判定の対象: 入力中の操作は操作の後(dt>=0)の全部、対照は 300ms 以降(遷移の途中は数えない)。
            judged = dt >= 0 if op in COMP_OPS else dt >= 300
            if not judged:
                continue
            ev = {"op": op, "n": r.get("n"), "reader": reader, "dt": dt, "conv": conv, "cand": cand}
            if truth == "open" and o == "0":
                false_closed.append(ev)
                convs_when_off[reader][conv] += 1
            elif truth == "closed" and o == "1":
                (false_open if conv_native(conv) else open_alnum).append(ev)
    tbl = {op: {rd: dict(bk) for rd, bk in v.items()} for op, v in table.items()}
    return {
        "verdict": "INVALID" if reasons else "OBSERVE",
        "invalid_reasons": reasons,
        "form": cfg.get("form"),
        "ime": cfg.get("ime"),
        "trials": dict(trials),
        "table": tbl,
        "false_closed": false_closed[:400],
        "false_closed_n": len(false_closed),
        "false_open": false_open[:200],
        "false_open_n": len(false_open),
        "open_alnum_n": len(open_alnum),
        "convs_when_false_closed": {k: dict(v) for k, v in convs_when_off.items()},
        "cand_seen": dict(cand_seen),
        "invalid_texts": [(r.get("op"), r.get("text")) for r in rows if not r.get("valid")][:10],
    }


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(add_help=False)
    ap.add_argument("--json", dest="json_path")
    ap.add_argument("log", nargs="*")
    a = ap.parse_args(argv)
    if len(a.log) != 1:
        print(__doc__)
        return 2
    try:
        done = "=== 完了 ===" in open(a.log[0], encoding="utf-8", errors="replace").read()
        recs = parse(a.log[0])
    except OSError:
        done, recs = False, []
    res = analyze(recs, done)
    if a.json_path:
        with open(a.json_path, "w", encoding="utf-8") as f:
            json.dump(res, f, ensure_ascii=False, indent=1)
    for r in res["invalid_reasons"]:
        print(f"invalid: {r}")
    for op, v in sorted(res["table"].items()):
        for rd, bk in sorted(v.items()):
            cells = " ".join(f"{b}:{c['on']}/{c['off']}/{c['none']}" for b, c in bk.items())
            print(f"  {op:22s} {rd:5s} {cells}")
    tr = res["trials"]
    trs = ",".join("%s:%d/%d" % (k, v["valid"], v["valid"] + v["invalid"]) for k, v in sorted(tr.items()))
    print(
        f"IMMCOMP: verdict={res['verdict']} form={res['form']} ime={res['ime']} "
        f"trials={trs} "
        f"false_closed={res['false_closed_n']} false_open={res['false_open_n']} open_alnum={res['open_alnum_n']} "
        f"cand={res['cand_seen']}"
    )
    return 3 if res["verdict"] == "INVALID" else 0


if __name__ == "__main__":
    sys.exit(main())
