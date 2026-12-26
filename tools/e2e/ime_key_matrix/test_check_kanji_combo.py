"""check_kanji_combo.judge の自己検査(issue #986)。`python3 test_check_kanji_combo.py`"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_kanji_combo import judge  # noqa: E402


def aw(decision="Consume", off=0, on=0, pro=0):
    return {"decision": decision, "engine_off": off, "engine_on": on, "promoted": pro, "hook": []}


def row(b, a):
    return {"vk": "F3", "press": 0, "before": b, "after": a}


assert judge("consumed-off", row(1, 0), aw(off=1))[0] is True
assert judge("consumed-off", row(1, 0), aw())[0] is False
assert judge("consumed-off", row(1, 0), aw("PassThrough", off=1))[0] is False
assert judge("consumed-off", row(1, 0), aw(off=1, pro=1))[0] is False
assert judge("consumed-off", row(1, 1), aw(off=1))[0] is False
assert judge("consumed-off", row(0, 0), aw(off=1))[0] is None
assert judge("consumed-on", row(0, 1), aw(on=1))[0] is True
assert judge("consumed-on", row(0, 0), aw(on=1))[0] is False
assert judge("passthrough", row(1, 0), aw("PassThrough"))[0] is True
assert judge("passthrough", row(1, 1), aw("PassThrough"))[0] is True
assert judge("passthrough", row(1, 0), aw())[0] is False
assert judge("passthrough", row(1, 0), aw("PassThrough", off=1))[0] is False
assert judge("consumed-on", {"vk": "F3", "press": 0}, aw())[0] is None
print("ok")
