# ime-signal-lab(ADR-298 段階 1)

Mozc Readable の共有メモリ(version 6 以上。mozc-readable `feat/shm-open-close-counts`)を正解として、外の手がかり(候補窓の SHOW/HIDE・前景・フォーカス)と
IME のキー・修飾キーを同じ時計(QueryPerformanceCounter)で記録し、手がかりごとの当たり外れを数える。awase とは別のプロセスで動き、awase の本番は変えない。
配布物には入れない(実機には手で置く)。結果は [docs/ime-signals.md](../../docs/ime-signals.md) に書く。

## 使い方(Windows 実機)

```powershell
py -3 -I recorder.py --out $env:USERPROFILE\ime-lab\lab-$(Get-Date -Format yyyyMMdd-HHmmss).jsonl   # Ctrl+C で止める
py -3 -I recorder.py --out ... --no-ping      # WM_NULL を送らない(ping が結果を変えるかの対照。交互に取る)
```

awase を起動した**後に**記録係を起動する(下の「制約」)。

解析は Linux でもできる:

```sh
python3 -I analyze.py lab-20261208-120000.jsonl            # S1〜S3・S5 の表(S2 の窓は既定 300ms)
python3 -I analyze.py lab-20261208-120000.jsonl --json     # 全件
python3 -I recorder.py --selftest && python3 -I analyze.py --selftest
```

## 記録するもの・しないもの

- 記録する: 共有メモリの全項目(変化したときだけ)、候補窓(`MozcCandidateWindow`・`GoogleJapaneseInputCandidateWindow`)の SHOW/HIDE、前景とフォーカスの変化
  (窓のクラス名・スレッド ID・プロセス名)、IME のキー(`VK_IME_ON/OFF`・漢字・`VK_DBE_*`)と修飾キー(Ctrl・Shift・Alt)の Down/Up と注入の印、
  開閉のキーの後のフォーカスの窓の `WM_NULL` の応答時間(schema 2、`ping` の行)。
- 変換・無変換は **Ctrl を押しているときか注入のときだけ**記録する。awase ではこの 2 つが NICOLA の親指キーで、打鍵ごとに残すと、`key_seq` の時刻と
  重ねて文字の候補が絞れるため。
- 記録しない: 窓のタイトル、文字のキー、Ctrl なしの物理の親指キー。ただし `key_seq` の変化の時刻(打鍵の間隔)とプロセス名は残る。記録を外へ出すとき
  (issue・PR)は、プロセス名を伏せ、打鍵の時刻を間引く。

## 制約

- 読むのはキーボードフォーカスを持つ窓のスレッドの共有メモリ(`GetGUIThreadInfo` の `hwndFocus`)。AppContainer の窓(UWP など)は読めない
  (`NtOpenSection` の経路は未実装。Edge・Chrome の TSF はブラウザー本体のプロセスにあるので読める)。
- pulse の鳴らない項目(`key_seq`・数)は `--period-ms`(既定 10ms)ごとの読みで拾うので、時刻は最大で 1 周期ずれる。開閉の変化の時刻は共有メモリの
  `open_change_qpc`(TIP 側の時刻)を使う。
- **フックの順序**: 物理キーが見えるのは、記録係のフックを awase より後に入れたときだけ(後に入れた低レベルフックが先に呼ばれる)。awase を
  再起動すると awase が先になり、物理キーは消費されて記録から消える。記録からは検出できないので、awase を再起動したら記録係も起動し直す。
- **ping は測る対象を変えうる**: アプリのスレッドに送るメッセージが増える。BUG-249 の結論に使うときは `--no-ping` の記録と比べる。
- 読み・ping・書き込みのスレッドが例外で止まると、`error` の行を出して記録全体が止まる(`analyze.py` は末尾に `!!` で出す)。
