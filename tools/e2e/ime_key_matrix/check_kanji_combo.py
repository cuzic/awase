#!/usr/bin/env python3
"""`Ctrl+漢字` / `Shift+漢字` のエンジン OFF コンボを、JIS の半角/全角(0xF3/0xF4)で押したときの判定(issue #986)。

スパイクの `--chord=<修飾>,F3 --chord-prep=16 --inject-driver`(ドライバ経由で物理と同じ経路)で、IME を開いてから
修飾+半角/全角を押す。0xF3/0xF4 の KEY 行(実IME: A の open)と awase のフルデバッグログで見る:
  --expect=consumed     コンボに一致する。押下から 1.5 秒のあいだに `Engine user_enabled OFF (key combo` が出て、
                        実 IME は開いたまま(キーは IME に届かない)、shadow toggle が belief を反転させない
                        (`[shadow-toggle]` の `IntentPromoted` が出ない)。
  --expect=passthrough  コンボに一致しない(対照)。エンジンは OFF にならず、実 IME は閉じる(修飾付きの半角/全角が IME に届く)。
どちらも、窓の中で awase のフックが見た IME モードキーの vk(`[hook] IME-mode vk=…`)を表示する(実機の事実の記録)。
使い方: check_kanji_combo.py --expect=consumed|passthrough <スパイクのlog> <awaseのフルデバッグlog>
終了コード: 0=OK / 1=NG / 3=INVALID
"""
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_consistency import to_ms  # noqa: E402

WINDOW_MS = 1500


def parse_rows(path):
    rows, cur, invalid = [], None, 0
    for line in open(path, encoding="utf-8").read().splitlines():
        m = re.match(r"\[[\d:.]+Z\] KEY \[[^\]]*\] .*vk=0x(F3|F4) .*press=([\d:.]+Z)", line)
        if m:
            cur = {"vk": m.group(1), "press": to_ms(m.group(2))}
            rows.append(cur)
            continue
        if re.match(r"\[[\d:.]+Z\] KEY ", line):
            cur = None
            continue
        if cur is None:
            continue
        m = re.match(r"\s+前\s*: A\(open=(\d) ", line)
        if m:
            cur["before"] = int(m.group(1))
        m = re.match(r"\s+\+1500ms: A\(open=(\d) ", line)
        if m:
            cur["after"] = int(m.group(1))
        if "[AUTO] フォーカス復帰" in line:
            invalid += 1
    return rows, invalid


def awase_window(path, press):
    """押下の前後の窓にある、エンジン OFF・shadow の昇格・フックが見た IME モードキーの行。"""
    out = {"engine_off": 0, "promoted": 0, "hook": []}
    for line in open(path, encoding="utf-8", errors="replace").read().splitlines():
        m = re.match(r"\d{4}-\d\d-\d\dT([\d:.]+)Z\s+\w+\s+(.*)", line)
        if not m:
            continue
        t = to_ms(m.group(1))
        if not (press - 300 <= t <= press + WINDOW_MS):
            continue
        body = m.group(2)
        if "Engine user_enabled OFF (key combo" in body:
            out["engine_off"] += 1
        if "[shadow-toggle]" in body and "IntentPromoted" in body:
            out["promoted"] += 1
        h = re.search(r"\[hook\] IME-mode vk=0x([0-9A-F]+) (\w+) .*injected=(\w+)", body)
        if h:
            out["hook"].append(f"vk=0x{h.group(1)} {h.group(2)} injected={h.group(3)}")
    return out


def judge(expect, row, aw):
    """(ok, 理由)。純粋関数(テストは test_check_kanji_combo.py)。"""
    if "before" not in row or "after" not in row:
        return None, "KEY 行の open が読めない"
    if row["before"] != 1:
        return None, f"前提の IME が開いていない(前 open={row['before']})"
    if expect == "consumed":
        if aw["engine_off"] == 0:
            return False, "エンジンが OFF にならなかった(コンボに一致しない)"
        if row["after"] != 1:
            return False, "実 IME が閉じた(キーが IME に届いた)"
        if aw["promoted"]:
            return False, "shadow toggle が belief を反転させた(IntentPromoted)"
        return True, "エンジン OFF・実 IME は開いたまま・belief は動かない"
    if aw["engine_off"]:
        return False, "対照なのにエンジンが OFF になった"
    if row["after"] != 0:
        return False, "対照なのに実 IME が閉じなかった"
    return True, "エンジンはそのまま・実 IME は閉じた"


def main(argv):
    expect = next((a.split("=", 1)[1] for a in argv if a.startswith("--expect=")), None)
    paths = [a for a in argv if not a.startswith("--")]
    if expect not in ("consumed", "passthrough") or len(paths) != 2:
        print(__doc__)
        return 3
    rows, invalid = parse_rows(paths[0])
    if not rows or invalid:
        print(f"INVALID: 0xF3/0xF4 の KEY 行={len(rows)} フォーカス復帰={invalid}")
        return 3
    rc = 0
    for i, row in enumerate(rows):
        aw = awase_window(paths[1], row["press"])
        ok, why = judge(expect, row, aw)
        print(f"KANJI_COMBO row={i} vk=0x{row['vk']} 前={row.get('before')} +1500={row.get('after')} "
              f"engine_off={aw['engine_off']} promoted={aw['promoted']} hook={aw['hook']} -> "
              f"{'INVALID' if ok is None else 'PASS' if ok else 'FAIL'}: {why}")
        if ok is None:
            rc = max(rc, 3) if rc != 1 else 1
        elif not ok:
            rc = 1
    print("RESULT", {0: "PASS", 1: "FAIL", 3: "INVALID"}[rc])
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
