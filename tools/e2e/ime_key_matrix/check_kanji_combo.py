#!/usr/bin/env python3
"""`Ctrl+漢字` / `Shift+漢字` のエンジン ON/OFF コンボを、JIS の半角/全角(0xF3/0xF4)で押したときの判定(issue #986)。

スパイクの `--chord=<修飾>,F3 --inject-driver`(ドライバ経由で物理と同じ経路)で、修飾+半角/全角を押す。0xF3/0xF4 の
KEY 行(実IME: A の open)と awase のフルデバッグログ(押下の `key input` の decision、エンジンの切り替え、shadow の昇格)で見る。
  --expect=consumed-off  `keys.engine_off`(IME を開いてから押す)。キーは消費され(decision=Consume)、エンジンが OFF になり、
                         awase の書き込みで実 IME も閉じる(エンジン OFF は IME を閉じる)。shadow は belief を反転させない。
  --expect=consumed-on   `keys.engine_on`(IME を閉じてから押す)。キーは消費され、エンジンが ON になり、実 IME が開く。
  --expect=passthrough   コンボに一致しない(対照)。キーは素通し(decision=PassThrough)で、エンジンは切り替わらない。
                         実 IME の開閉は記録だけ(GJI は閉じ、MS-IME 本体は閉じない、run 51937259697)。
どれも、窓の中で awase のフックが見た IME モードキーの vk(`[hook] IME-mode vk=…`)を表示する(実機の事実の記録)。
使い方: check_kanji_combo.py --expect=consumed-off|consumed-on|passthrough <スパイクのlog> <awaseのフルデバッグlog>
終了コード: 0=OK / 1=NG / 3=INVALID
"""
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_consistency import to_ms  # noqa: E402

WINDOW_MS = 1500
EXPECTS = ("consumed-off", "consumed-on", "passthrough")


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
    """押下の前後の窓にある、エンジンの切り替え・押下の decision・shadow の昇格・フックが見た IME モードキーの行。"""
    out = {"engine_off": 0, "engine_on": 0, "promoted": 0, "decision": None, "hook": []}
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
        if "Engine user_enabled ON (key combo" in body:
            out["engine_on"] += 1
        if "[shadow-toggle]" in body and "IntentPromoted" in body and re.search(r"vk_code=24[34]\b", body):
            out["promoted"] += 1
        d = re.search(r'key input .*vk_code=24[34] is_down=true injected=false .*decision="(\w+)"', body)
        if d and out["decision"] is None:
            out["decision"] = d.group(1)
        h = re.search(r"\[hook\] IME-mode vk=0x([0-9A-F]+) (\w+) .*injected=(\w+)", body)
        if h:
            out["hook"].append(f"vk=0x{h.group(1)} {h.group(2)} injected={h.group(3)}")
    return out


def judge(expect, row, aw):
    """(ok, 理由)。ok=None は INVALID。純粋関数(テストは test_check_kanji_combo.py)。"""
    if "before" not in row or "after" not in row or aw["decision"] is None:
        return None, "KEY 行の open か、押下の decision が読めない"
    if expect == "passthrough":
        if aw["decision"] != "PassThrough":
            return False, f"対照なのに decision={aw['decision']}"
        if aw["engine_off"] or aw["engine_on"]:
            return False, "対照なのにエンジンが切り替わった"
        return True, f"素通し・エンジンはそのまま(実 IME {row['before']}→{row['after']})"
    want_before, want_after, key = (1, 0, "engine_off") if expect == "consumed-off" else (0, 1, "engine_on")
    if row["before"] != want_before:
        return None, f"前提の IME の開閉が違う(前 open={row['before']})"
    if aw["decision"] != "Consume":
        return False, f"キーが消費されなかった(decision={aw['decision']})"
    if aw[key] == 0:
        return False, "エンジンが切り替わらなかった"
    if aw["promoted"]:
        return False, "shadow toggle が belief を反転させた(IntentPromoted)"
    if row["after"] != want_after:
        return False, f"実 IME が期待と違う(+1500 open={row['after']}、期待 {want_after})"
    return True, f"消費・{key}・実 IME {row['before']}→{row['after']}"


def main(argv):
    expect = next((a.split("=", 1)[1] for a in argv if a.startswith("--expect=")), None)
    paths = [a for a in argv if not a.startswith("--")]
    if expect not in EXPECTS or len(paths) != 2:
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
              f"decision={aw['decision']} engine_off={aw['engine_off']} engine_on={aw['engine_on']} "
              f"promoted={aw['promoted']} hook={aw['hook']} -> "
              f"{'INVALID' if ok is None else 'PASS' if ok else 'FAIL'}: {why}")
        if ok is False:
            rc = 1
        elif ok is None and rc == 0:
            rc = 3
    print("RESULT", {0: "PASS", 1: "FAIL", 3: "INVALID"}[rc])
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
