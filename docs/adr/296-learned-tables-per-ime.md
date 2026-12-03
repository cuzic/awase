---
id: ADR-296
title: |-
  IME キー学習の結果を IME ごとに保存し、今使っている IME の結果だけを使う
summary: |-
  学習結果のファイルは表を 1 つしか持たず、どの IME で測ったかの記録も無かった。ATOK 等で学習すると GJI・Microsoft IME の結果が消え、
  指紋の無い ATOK の結果が GJI・Microsoft IME の予測に使われえた(BUG-245)。`keymap-learn-table.json` の中を IME ごとに分け、
  使うのは今の IME の結果だけにする。以前の結果は、指紋が今の IME の指紋と一致したときだけ引き継ぐ。
  ATOK 等、キー設定を読めない IME の結果は自動では採用しない。3 段階に分け、この ADR の実装済みの範囲は段階 1。
status: |-
  段階 1 を実装(2026-12-03)。段階 2・3 は未着手。実機は未確認。
related_adr:
  - "ADR-191"
  - "ADR-195"
  - "ADR-196"
  - "ADR-199"
---

# ADR-296: 学習結果を IME ごとに保存する

## 背景

学習結果は、それを測った IME でしか意味を持たない。ところが `keymap-learn-table.json` は表 1 つで、持ち主の記録が無い。

- IME を替えて学習すると、前の IME の結果が上書きされる。
- ATOK 等はキー設定を読めず指紋が無い。指紋の無い表は照合を素通りする(`staleness::check`)ので、GJI・Microsoft IME に戻すと
  ATOK の結果が使われうる([BUG-245](../known-bugs/BUG-245.md))。

## 決定(所有者の判断、2026-12-03)

1. **IME ごとに持つ。** 鍵は `ImeKey`: `gji`・`msime`・`tip:<CLSID>`・`hkl:<HKL>`。GJI と Microsoft IME 本体を固定の名前にするのは、
   GJI の CLSID が版や環境で変わりうることと、本体が HKL として見えることがある(BUG-179)ため。どの IME か決まらないときは学習を始めない。
2. **使うのは今の IME の結果だけ。** 他の IME の結果は流用しない。結果が無ければ、GJI・Microsoft IME 本体は従来どおり内蔵表などで予測する。
   Mozc 系は GJI とキーマップの引き方を共有するが別の IME なので、GJI の結果を使わない。
3. **同じ IME でもキー設定が変われば学習し直す。** GJI・Microsoft IME 本体は指紋で自動検出する(従来どおり)。
4. **キー設定を読めない IME(指紋方式なし)の結果は自動で採用しない。** 自己検証に通っても `NeedsConfirmation(KeymapNotReadable)`。
5. **ファイルは増やさない。** Scoop の persist が名前で残すため、`keymap-learn-table.json` の中を分ける(`store_version` と `tables`)。
   1 つの表が壊れていても他の IME の表は使え、書き換えても消えない。`keymap-learn-last-attempt.json` は直近の 1 回分だけを、
   どの IME のものかを付けて持つ(別の IME を学習すると、前の保留分は残らない)。
6. **以前の結果の引き継ぎ。** 持ち主の記録が無い表は `legacy` として残し、指紋が今の IME の指紋と一致したときだけ使う。
   指紋は IME の種別も区別する。指紋の無い表は使わず、再学習を案内する。
7. **専用の ON/OFF 設定は作らない。** 止めるのは既存の `general.use_learned_keymap_table`。
8. **mozc-readable は学習の対象外。** IME の状態を共有メモリから直接読めるので、学習は要らない。

## 段階

| 段階 | 内容 | 状態 |
|---|---|---|
| 1 | IME ごとの保存・引き継ぎ・取り違え防止 | 実装 |
| 2 | ATOK 等の結果を予測に使う(「学習結果を使う」で採用したときだけ。実機で確かめるまで「実験的」と表示) | 未着手 |
| 3 | 設定画面に IME ごとの一覧と今の IME、ATOK 等でキー設定を変えたときの案内、mozc-readable は学習不要の表示 | 未着手 |

段階 1 だけの間、ATOK・Mozc 系などの結果は保存されても予測に使わない。採用ボタンも出さない。

## 影響

- 以前の版の awase へ戻すと、新しい形式の学習結果は読めず内蔵表になる。その版で学習すると、ファイルは以前の形式で上書きされる。
- Mozc 系(mozc-readable 以外)で学習して使っていた人の結果は、指紋が無いので使われなくなる。GJI で学習した結果も Mozc 系では使われなくなる。
- 学習中の IME の切り替えの検出は、`TipIdentity` ではなく鍵で比べる(ATOK→Japanist のような切り替えも検出する)。

## 実装

- 形式と引き継ぎの規則: `crates/awase-keymap-learn/src/store.rs`(ホストのテストあり)
- 読み手: `key_effect_io::{load_runtime_table, read_table_for}`、`key_effect_runtime::learned_table_owner`(実行時のキャッシュの検証キーにも入れる)
- 書き手: `awase-keymap-learn-win` の `persist_judged_table`・`adopt_pending_judgement_at`・`revalidate_table`
- 持ち主の同定: `tsf::query_active_ime_on_current_sta`、`key_effect_io::ime_key`
