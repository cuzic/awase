# ime-signal-lab(ADR-298 段階 1)

Mozc Readable の共有メモリ(version 6 以上。mozc-readable `feat/shm-open-close-counts`)を正解として、外の手がかり(候補窓の SHOW/HIDE・前景・フォーカス)と
IME のキー・修飾キーを同じ時計(QueryPerformanceCounter)で記録し、手がかりごとの当たり外れを数える。awase とは別のプロセスで動き、awase の本番は変えない。
配布物には入れない(実機には手で置く)。結果は [docs/ime-signals.md](../../docs/ime-signals.md) に書く。

## 使い方(Windows 実機)

```powershell
py -3 -I recorder.py --out $env:USERPROFILE\ime-lab\lab-$(Get-Date -Format yyyyMMdd-HHmmss).jsonl   # Ctrl+C で止める
```

解析は Linux でもできる:

```sh
python3 -I analyze.py lab-20261208-120000.jsonl            # S1〜S3 の表
python3 -I analyze.py lab-20261208-120000.jsonl --json     # 全件
python3 -I recorder.py --selftest && python3 -I analyze.py --selftest
```

## 記録するもの・しないもの

- 記録する: 共有メモリの全項目(変化したときだけ)、候補窓(`MozcCandidateWindow`・`GoogleJapaneseInputCandidateWindow`)の SHOW/HIDE、前景とフォーカスの変化
  (窓のクラス名・スレッド ID・プロセス名)、IME のキー(`VK_IME_ON/OFF`・漢字・変換・無変換・`VK_DBE_*`)と修飾キー(Ctrl・Shift・Alt)の Down/Up と注入の印。
- 記録しない: 窓のタイトル、文字のキー。ただし `key_seq` の変化の時刻(打鍵の間隔)とプロセス名は残る。記録を外へ出すとき(issue・PR)は、プロセス名を伏せ、
  打鍵の時刻を間引く。

## 制約

- 読むのはキーボードフォーカスを持つ窓のスレッドの共有メモリ(`GetGUIThreadInfo` の `hwndFocus`)。AppContainer の窓(UWP など)は読めない
  (`NtOpenSection` の経路は未実装。Edge・Chrome の TSF はブラウザー本体のプロセスにあるので読める)。
- pulse の鳴らない項目(`key_seq`・数)は `--period-ms`(既定 10ms)ごとの読みで拾うので、時刻は最大で 1 周期ずれる。開閉の変化の時刻は共有メモリの
  `open_change_qpc`(TIP 側の時刻)を使う。
