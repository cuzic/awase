"""check_kanji_combo.judge の自己検査(issue #986)。`python3 test_check_kanji_combo.py`"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_kanji_combo import judge  # noqa: E402

aw = lambda off=0, pro=0: {"engine_off": off, "promoted": pro, "hook": []}  # noqa: E731
row = lambda b, a: {"vk": "F3", "press": 0, "before": b, "after": a}  # noqa: E731

assert judge("consumed", row(1, 1), aw(off=1))[0] is True
assert judge("consumed", row(1, 1), aw())[0] is False
assert judge("consumed", row(1, 0), aw(off=1))[0] is False
assert judge("consumed", row(1, 1), aw(off=1, pro=1))[0] is False
assert judge("passthrough", row(1, 0), aw())[0] is True
assert judge("passthrough", row(1, 1), aw())[0] is False
assert judge("passthrough", row(1, 0), aw(off=1))[0] is False
assert judge("consumed", row(0, 0), aw(off=1))[0] is None
assert judge("consumed", {"vk": "F3", "press": 0}, aw())[0] is None
print("ok")
