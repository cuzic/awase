# 入力中・変換中の IMM の開閉の読み(2026-12-01)

[BUG-219](../known-bugs/BUG-219.md) の追加調査。前回の CI(run 40233934917)は入力していない状態の開閉しか試していなかった。
過去の報告の journal では偽の「閉」が入力中・変換中に集中していた(下の「動機」)ので、IME が実際に開いている
(入力中の文字がある・変換中・候補窓が出ている)ときに IMM の読みが「閉」を返すかを GitHub Actions の Windows ランナーで測った。

## 結論(確認済み)

- **CI では、入力中・変換中・確定直後・Backspace で空にした直後のどの操作でも、偽の「閉」は 0 件。** 24 構成
  (IME 4 × 窓 6)、入力中の操作 2,158 回(有効)、読み prod 196,519 回(うち操作の 0〜300ms が 40,057 回)・raw 196,519 回・
  himc 102,850 回。BUG-219・過去の報告と同じ「変換キーの 25〜45ms 後」の窓(op `b`・`b_fast` の 0〜50ms)も含む。
- **偽の「開」も 0 件。** 対照(入力していない状態の 半角/全角・Ctrl+半角/全角・IME ON・IME OFF を開/閉の両方から、各 10 回)の
  300ms 以降の読み 300,941 回で、正解(最後の k,a で決めた実状態)との食い違いは 0。食い違いはキーを押した直後の 1 サンプル
  (最大 8ms)だけで、15ms 刻みの次の読みでは追随している。
- Ctrl+半角/全角 は CI の 4 IME すべてで 半角/全角 と同じく開閉を反転した(各 10/10)。
- prod の `None` は MS-IME 本体だけ、各構成 2 回: セッションで最初に候補窓(`mscandui40.candidate`)が出た直後(`c1`・`c2` の
  140〜650ms)。「閉」ではなく「読めない」なので belief は動かない(ADR の 3 値の意味どおり)。
- **CI と実機の差(要注意):** CI の GJI・Mozc Readable の変換モードは常に `0x9`(NATIVE|FULLSHAPE、ROMAN なし)、MS-IME 本体は
  `0x19`。BUG-219(Mozc × Chrome)の実機の偽の読みは「閉、conv=0x19」、過去の報告の GJI の偽の閉も `conv=0x19`。つまり
  実機で偽の閉を出した GJI・Mozc は、CI の GJI・Mozc と違う変換モードを報告している。CI の構成は実機の偽の閉を出す状態を
  作れていない可能性が高い(推測。原因は未確認)。

## 表(run 46571847440、ブランチ `ci/imm-read-composition` 先端 `2ede551144a3`)

IME: `gji-msime`=GJI(キー設定 MS-IME プリセット)、`gji-atok`=GJI(ATOK プリセット)、`msime`=MS-IME 本体、`mozc`=Mozc Readable。
窓: `edit`=標準 EDIT、`rich`=RICHEDIT50W、`late`=IME 有効化の 2 秒後に新しく作ったスレッドの EDIT、`chrome`=実 Chrome の
ページ内 textarea、`edge`=実 Edge の同、`electron`=Electron の textarea。
読み方: prod=awase の prefetch と同じ `read_ime_state_full_with_timeout(300ms)`(別プロセス)、raw=門前払いなしの
`WM_IME_CONTROL(IMC_GETOPENSTATUS)`(別プロセス)、himc=自プロセスの窓だけ、別スレッドから `ImmGetContext`→`ImmGetOpenStatus`。
読みの刻みは中央値 16ms・p99 18ms。

| 構成 | 入力中の試行(有効/全) | 入力中の読み prod(うち 0〜300ms) | raw | himc | 偽の閉 | prod の None | 対照の 300ms 以降の読み: 偽の開/偽の閉 | 対照の最後の食い違い |
|---|---|---|---|---|---|---|---|---|
| gji-atok-chrome | 90/90 | 8203(1676) | 8203 | — | 0 | 0 | 0/0 (n=9924) | 2ms |
| gji-atok-edge | 90/90 | 8092(1640) | 8092 | — | 0 | 0 | 0/0 (n=9806) | 4ms |
| gji-atok-edit | 90/90 | 8218(1681) | 8218 | 8621 | 0 | 0 | 0/0 (n=15194) | 2ms |
| gji-atok-electron | 90/90 | 8317(1698) | 8317 | — | 0 | 0 | 0/0 (n=10102) | 0ms |
| gji-atok-late | 90/90 | 8446(1715) | 8446 | 8605 | 0 | 0 | 0/0 (n=15463) | 0ms |
| gji-atok-rich | 90/90 | 8230(1681) | 8230 | 8553 | 0 | 0 | 0/0 (n=15156) | 1ms |
| gji-msime-chrome | 90/90 | 8222(1686) | 8222 | — | 0 | 0 | 0/0 (n=9976) | 1ms |
| gji-msime-edge | 90/90 | 8174(1673) | 8174 | — | 0 | 0 | 0/0 (n=9910) | 4ms |
| gji-msime-edit | 90/90 | 8207(1678) | 8207 | 8529 | 0 | 0 | 0/0 (n=15144) | 0ms |
| gji-msime-electron | 90/90 | 8192(1671) | 8192 | — | 0 | 0 | 0/0 (n=9926) | 3ms |
| gji-msime-late | 90/90 | 8207(1683) | 8207 | 8516 | 0 | 0 | 0/0 (n=15100) | 3ms |
| gji-msime-rich | 90/90 | 8177(1671) | 8177 | 8579 | 0 | 0 | 0/0 (n=15090) | 4ms |
| mozc-chrome | 90/90 | 8130(1655) | 8130 | — | 0 | 0 | 0/0 (n=9866) | 4ms |
| mozc-edge | 90/90 | 8198(1682) | 8198 | — | 0 | 0 | 0/0 (n=9936) | 0ms |
| mozc-edit | 90/90 | 8211(1677) | 8211 | 8631 | 0 | 0 | 0/0 (n=15180) | 3ms |
| mozc-electron | 88/90 | 7912(1606) | 7912 | — | 0 | 0 | 0/0 (n=9768) | 3ms |
| mozc-late | 90/90 | 8219(1679) | 8219 | 8523 | 0 | 0 | 0/0 (n=15149) | 1ms |
| mozc-rich | 90/90 | 8205(1679) | 8205 | 8630 | 0 | 0 | 0/0 (n=15153) | 3ms |
| msime-chrome | 90/90 | 8215(1680) | 8215 | — | 0 | 2 | 0/0 (n=9960) | 1ms |
| msime-edge | 90/90 | 8030(1617) | 8030 | — | 0 | 2 | 0/0 (n=9798) | 3ms |
| msime-edit | 90/90 | 8456(1715) | 8456 | 8607 | 0 | 2 | 0/0 (n=15494) | 0ms |
| msime-electron | 90/90 | 8042(1626) | 8042 | — | 0 | 2 | 0/0 (n=9786) | 8ms |
| msime-late | 90/90 | 8038(1623) | 8038 | 8534 | 0 | 2 | 0/0 (n=14945) | 1ms |
| msime-rich | 90/90 | 8178(1665) | 8178 | 8522 | 0 | 2 | 0/0 (n=15115) | 0ms |

- 「入力中の試行」は 10 周 × 9 操作。有効性は操作の列で決める: 確定した本文に漢字・かながあり `kasi`/`ka` が無い(a〜d)、
  空にした後の k,a,Enter で「か」が出る(e)。mozc-electron の 2 件は高速の列の本文が空(読み戻しの失敗、Electron の dump)で除外。
- 入力中だったことの裏付け: 自プロセスの窓では `GCS_COMPSTR` の長さが a・b・c1・c2・b_fast の全読みの間 0 より大(例 gji-atok-edit
  で a 850 回)。候補窓(GJI `GoogleJapaneseInputCandidateWindow`、Mozc `MozcCandidateWindow`、MS-IME `mscandui40.candidate`)
  は a(GJI・Mozc はサジェスト)と c1〜c3 の間に見えていた(各構成 約 2,100 回)。
- 対照の正解: 全構成で 半角/全角・Ctrl+半角/全角 は開閉を反転、IME ON は開、IME OFF は閉(各 10/10)。
- 配線の確認(GJI MS-IME プリセット × Chrome のみ): run 46569611028(同じ結果、偽の閉 0・偽の開 0)。

## 操作と読みの時刻

1 周 = (1) 低速の列: k,a,s,i(op `a`、最後のキーから 1300ms 読む)→ 変換 VK_CONVERT(`b`、1300ms)→ Space(`c1`)→ Space(`c2`)→
変換(`c3`、各 700ms)→ Enter(`d`、5000ms)。(2) 高速の列: k,a,s,i → 100ms 後に変換(`b_fast`、1300ms)→ Enter(`d_fast`、900ms)。
(3) k,a,s,i → BS,BS で空にする(`e`、1300ms)。(4) 対照 4 キー × 開/閉 から(`ctl_*`、1300ms)。読みは操作のキーを押した時刻の
40ms 前から。awase は起動しない(`--no-awase`)。コードは `crates/awase-windows/examples/typing_stress/immcomp.rs`・
`tools/e2e/ime_key_matrix/check_immcomp.py`(ci ブランチだけにある)。

## 測れなかったこと

- **awase が動いている状態**: awase のフック・NICOLA の出力の注入・awase 自身の IME の書き込み(開閉・変換モード)と重なったときの読み。
  実機の偽の閉はすべて awase が動いている環境。今回は IME と窓だけの読み。
- **実機の GJI・Mozc が出す `conv=0x19` の状態**: CI の GJI・Mozc は `0x9` しか出さない(上の「CI と実機の差」)。ROMAN ビットが
  立つ条件(GJI のバージョン・設定・Windows のエディション〈ランナーは Windows Server〉)は未確認。
- Windows Terminal・WezTerm 等の tsf-native 窓(prod は門前払いで `None`。前回 run 40233934917 で確認済み)、WPF、UWP、実 LINE・Teams。
- 窓の切り替えの過渡、Chrome のページ内の要素フォーカス移動。
- GJI のキー設定の CUSTOM・ことえり プリセット(MS-IME・ATOK の 2 プリセットのみ)。

## ADR-282 §4.4 の信頼表への示唆

- 確認済み(CI): 読める窓(EDIT・RichEdit・後から作ったスレッドの EDIT)でも、Chrome・Edge・Electron でも、GJI(両プリセット)・
  MS-IME 本体・Mozc Readable の IMM の開閉の読み(prod・raw・himc のどれでも)は、入力中・変換中・確定直後・空にした直後に
  「閉」を返さず、入力していない状態の開閉キーの後も 15ms 以内に正しい値になる。**IME だけが原因で偽の閉が出るのではない**。
- したがって実機の偽の閉は、(1) awase の動作との重なり、(2) CI と違う IME の状態(`conv=0x19` を出す GJI・Mozc)のどちらか
  (または両方)が条件(推測)。どちらも CI では再現していないので、**GJI 系・Mozc 系の tsf-native・imm32-unavailable 窓の IMM を
  「反証不可」とする今の表(BUG-223(a)・BUG-219 由来)を緩める根拠にはならない**。偽の閉は CI で 0 件でも実機で 3/7 件あった。
- 「読める窓 × GJI 系 = 反証可」の行は、今回の範囲(awase なし)では支持された。ただし過去の報告で読める窓(chrome.exe の Edit・
  Delphi の TEdit)でも GJI の入力中に「閉」が続いた例(20 秒で 48 回)があるので、**入力中(未確定の文字がある間)の
  Medium 単独の「閉」は反証に使わない**という条件付きにするのが安全(推測。実機の証拠は journal だけ)。
- 開の読みは CI でも実機でも反例 0 件。開を Z に入れることは今回の結果と矛盾しない(偽の開 0/300,941)。
- 次に測るなら: 同じ immcomp の列を awase を起動して NICOLA で打つ(awase の書き込みと重ねる)、または実機(conv=0x19 が出る GJI)で
  別プロセスの読み手だけを走らせる。

## 動機(過去の報告 98 件の journal、team-lead の分析。データは再配布しない)

- モードキー直後の直接読み(`[direct-follow]`)の「閉」7 件のうち 3 件が偽。3 件とも GJI で入力中に「変換」を押した 25〜45ms 後、
  値は「閉、conv=0x19」。
- 読める窓(chrome.exe 内の Edit、Delphi の TEdit)でも、GJI の入力中に ObserverPoll・ImmCrossProbe が「閉」を読み続けた(20 秒で 48 回)。
- 「開」の読みには反例 0 件(約 60 件)。Ctrl+半角/全角 をきっかけにした読みは押すたびに切り替わる偶奇で整合した(8 件)。

## 再実行の手順

workflow とスクリプトは develop に入れていない。ブランチ `ci/imm-read-composition`(先端 `2ede551144a321bcd90e00b18c3ca15e2800236b`)に
ある。ブランチが消えていれば、そのコミットから `git push origin 2ede551144a3:refs/heads/ci/imm-read-composition` で戻す。

```sh
gh workflow run e2e-ime.yml --repo cuzic/awase --ref ci/imm-read-composition -f only='immc-*'      # 24 構成、各 約 15 分
gh workflow run e2e-ime.yml --repo cuzic/awase --ref ci/imm-read-composition -f only='immc-gji-msime-chrome'   # 1 構成
gh run download <run> --repo cuzic/awase -p 'result-*'   # result.txt の IMMCOMP 行、immcomp.json、dist/typing_stress.log
```

ブランチへの push は `only='immc-gji-msime-chrome'` だけを回す(`e2e-ime.yml` の `ONLY` の既定)。ローカル実行:
`typing_stress.exe --activate-gji --form=edit --mode=immcomp --no-awase --trials=10 [--msime|--mozc] [--late-thread]`
(`--form=chromepage --chrome-path=...msedge.exe` で Edge)。
