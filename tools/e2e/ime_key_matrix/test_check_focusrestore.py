#!/usr/bin/env python3
"""check_focusrestore.py の verdict の単体テスト(2026-12-15 に足した control・bimeoff の判定)。合成の試行で直接呼ぶ。
実行: python3 -m unittest discover -s tools/e2e/ime_key_matrix -p 'test_*.py'
"""
import unittest

import check_focusrestore as cf

VK_W = 0x57


def trial(text, control=False):
    return {"n": 0, "control": control, "away_ok": True, "back_ok": True, "utc_away": "", "utc_back": "", "utc_end": "",
            "typed": {"text": text, "expect": "か", "vk": VK_W}, "typed2": {"text": text}}


def stage(name, a_conv, b_conv=0x19):
    return {"n": 0, "stage": name, "A": {"imm_conv": a_conv}, "B": {"imc_conv": b_conv}}


class Control(unittest.TestCase):
    def test_toggle_kept_passes(self):
        self.assertEqual(cf.verdict({}, trial("w", control=True), [stage("typed", 0x10)], []), [])

    def test_toggle_lost_fails(self):
        why = cf.verdict({}, trial("か", control=True), [stage("typed", 0x19)], [])
        self.assertEqual(len(why), 2)


class Bimeoff(unittest.TestCase):
    def test_b_conv_change_is_not_a_failure(self):
        st = [stage("pre", 0x10, 0x19), stage("away", 0x10, 0x00), stage("typed", 0x19)]
        self.assertEqual(cf.verdict({"scenario": "bimeoff"}, trial("か"), st, []), [])

    def test_resume_still_judged(self):
        st = [stage("typed", 0x10)]
        self.assertTrue(cf.verdict({"scenario": "bimeoff"}, trial("w"), st, []))


if __name__ == "__main__":
    unittest.main()
