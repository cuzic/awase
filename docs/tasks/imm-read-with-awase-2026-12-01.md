# awase を動かしたままの、入力中・変換中の IMM の開閉の読み(2026-12-01)

[docs/tasks/imm-read-composition-2026-12-01.md](imm-read-composition-2026-12-01.md)(awase なし、偽の閉 0 件)の続き。
実機の偽の「閉」は awase が動いているときにしか出ておらず、値は `conv=0x19` だった。そこで次の 3 点を CI で測った。
(1) awase を動かし、打鍵は NICOLA の単打(awase がローマ字にして注入する経路)にする。(2) 変換モードを 0x9 と 0x19 の両方にする。
(3) awase 自身の IMM の読みを awase.log から取り出し、時刻で突き合わせる。

## 結論(確認済み)

- **awase ありでも偽の「閉」は 0 件**。31 構成、入力中の操作 2,692 回(有効)。外部の読み手の読みは prod+raw で 490,316 回
  (うち操作後 0〜300ms が 99,976 回)、自プロセスの HIMC の読みも 0 件。awase 自身の入力中の読み 2,276 回(awase.log の
  `IME snapshot`・`[skip-typing-read]`)も 0 件。入力中の操作の窓で、観測が belief を閉へ倒した `[effective-open-flip] → false` も 0 件。
- **実機の事故の条件をそのまま作っても出ない**。GJI × 実 Chrome × conv=0x19 で、変換が親指でない配置にした(`imma-th-*`)。
  入力中に変換を押すと、awase は `[mode-key-follow] mode key PassThrough(vk=0x1C)` から **21〜30ms 後**に IMM を読み、
  その後も約 60ms ごとに読んだ。値は全部 `ime_on=Some(true) conv=0x19` だった(GJI MS-IME プリセット 50 回/構成、ATOK プリセット・
  conv 0x9 も同じ)。
- 対照(入力していない状態の開閉キー、300ms 以降)でも、偽の開・偽の閉は 0 件。
  - GJI ATOK プリセットでは、ひらがなキー(F2)を押すとかなと半角英数(conv=`0x10`、NATIVE なし)が交互になる。半角英数の間は
    IMM の読みが「開」になる(英数で開、約 2,500 回/構成)。これは既知の限界で、BUG-219 の副次と同じく IMM の開閉では
    かなと半角英数を区別できない。偽の開としては数えていない。
- **偽の閉が出ないので、awase の動作を 1 つずつ外す切り分け(問い 2)はしていない**(下の「切り分けの手段」に、設定で外せるかだけを書いた)。

## conv=0x19 の出どころ(確認済み)

- **awase 自身が ROMAN ビットを書く**。IMM で読める窓(EDIT)では、awase が `[imm-romaji] conv 0x00000009 → 0x00000019`
  (`ime.rs`、ROMAN 補完)を書く。そのため awase ありの edit の構成は、何もしなくても全部 `0x19` になる。
  実機の GJI の `conv=0x19` もこれで説明できる(推測。Chrome で 0x19 だった理由は未確認)。
- 実 Chrome では、awase も F2 も ROMAN を立てない(GJI MS-IME プリセット・Mozc で 0x9 のまま)。
- 別プロセスから `WM_IME_CONTROL(IMC_SETCONVERSIONMODE, 0x19)` を送れば 0x19 になり、変換・確定をまたいで保たれた
  (`--immcomp-conv=0x19`。実 Chrome でも効く)。

## 表(偽の閉は全セル 0)

run: 配線 46576360208 / 主 46577238640 / CUSTOM キー表 46579743007 / 変換を親指から外す 46582145239。
ブランチ `ci/imm-read-with-awase` の先端は `fc5bac3c5d3d`。
列の意味:
- awase の読み: 入力中の操作の窓に入った awase.log の読みの件数。
- conv: 外部の読みの変換モード。

| 構成 | awase | IME | 窓 | conv | 有効/全 | 外部 prod+raw(0〜300ms) | awase の読み | 偽の閉 |
|---|---|---|---|---|---|---|---|---|
| imma-gji-msime-chrome-c9 / c19 / f2 | あり | GJI MS-IME | Chrome | 0x9 / 0x19 / 0x9 | 90/90 ×3 | 約 16,400(約 3,350)×3 | 0 | 0 |
| imma-gji-msime-edit-c9 / c19 / f2 | あり | GJI MS-IME | EDIT | 0x19(awase が書く) | 90/90 ×3 | 同 | 0 / 0 / 256 | 0 |
| imma-gji-msime-late-c19 | あり | GJI MS-IME | 後から作ったスレッドの EDIT | 0x19 | 90/90 | 16,434(3,368) | 0 | 0 |
| imma-gji-atok-chrome-c9 / c19 / f2 | あり | GJI ATOK | Chrome | 0x9 / 0x19 / 0x19・0x10 | 90/90, 90/90, 45/90 | 同 | 0 | 0 |
| imma-gji-atok-edit-c9 / c19 / f2 | あり | GJI ATOK | EDIT | 0x19 / 0x19 / 0x19・0x10 | 90/90, 90/90, 45/90 | 同 | 0 / 0 / 122 | 0 |
| imma-mozc-chrome-c9 / c19 / f2 | あり | Mozc | Chrome | 0x9 / 0x19 / 0x9 | 90/90 ×3 | 同 | 0 | 0 |
| imma-mozc-edit-c9 / c19 / f2 | あり | Mozc | EDIT | 0x19 | 90/90 ×3 | 同 | 0 / 0 / 249 | 0 |
| imma-msime-chrome-c19 / edit-c19 | あり | MS-IME 本体 | Chrome / EDIT | 0x19 | 90/90 ×2 | 同 | 90 / 276 | 0 |
| imma-cu-gji-chrome/edit-c9/c19 | あり | GJI CUSTOM(直接入力で 変換=IME ON) | Chrome / EDIT | 0x9・0x19 | 90/90 ×4 | 同 | 0 | 0 |
| **imma-th-gji-msime-chrome-c9 / c19** | あり(右親指=Space) | GJI MS-IME | Chrome | 0x9 / 0x19 | 90/90 ×2 | 同 | 180 ×2(変換の 21〜30ms 後を含む) | 0 |
| imma-th-gji-msime-edit-c9 / c19 | あり(同) | GJI MS-IME | EDIT | 0x19 | 90/90 ×2 | 同 | 368 / 363 | 0 |
| imma-th-gji-atok-chrome-c19 | あり(同) | GJI ATOK | Chrome | 0x19 | 82/90 | 14,638(2,978) | 162 | 0 |
| imma-th-mozc-chrome-c19 | あり(同) | Mozc | Chrome | 0x19 | 90/90 | 16,702(3,396) | 30 | 0 |
| immn-gji-msime-chrome/edit-c19/f2 | なし | GJI MS-IME | Chrome / EDIT | 0x19 / 0x9 | 90/90 ×4 | 約 16,500(約 3,370)×4 | — | 0 |

- 「有効」は確定した本文が全部かな・漢字だった試行。
  - ATOK の f2 の 45/90 は、F2 で半角英数になった回(本文が英字)。
  - `imma-th-gji-atok-chrome-c19` の 8 件は、「かし」の変換候補で確定した「°F」(華氏)が ASCII を含んだための除外。実際は開。
- 操作は前回と同じ。a=打鍵で入力中、b=変換、c1〜c3=候補の巡回、d=確定の 0〜5 秒、b_fast=打ってすぐ変換、e=Backspace で空。
  awase ありでは「打ってすぐ変換」の間隔を 150ms にした(同時打鍵の閾値 100ms を超えるため)。
- 既定の配列(nicola_keytop.yab)では変換が右親指で、Engine が Consume する(物理キーは OS へ Allow)。そのため awase の
  モードキー追随(`kp_stage_mode_key_follow`)は変換では働かず、awase は入力中にほとんど IMM を読まない。
  `TYPING_IDLE_MS`=500ms 以内は定期の読みを止めるので、`imma-*-c9/c19` の Chrome では 0 件。`imma-cu-*`・`imma-th-*` の Chrome の構成では、`[direct-follow]` の追随は
  Ctrl+半角/全角 の後だけ起きた(各 20 回、全部正しい値)。

## 切り分けの手段(偽の閉が出なかったので未実施。設定で外せるか)

| 動作 | 設定で外せるか |
|---|---|
| (i) awase のフックだけ(Engine OFF、素通し) | `[general] engine_toggle_hotkey`(既定 Ctrl+Shift+F12)で Engine を止められる。ただし読み・書き込みは止まらない |
| (ii) NICOLA の注入 | (i) と同じ。immn-*(awase なし)が対照 |
| (iii) awase の IME への書き込み | 外せない: `[imm-romaji]` の ROMAN 補完、warmup の F2 先行(`[vk-warmup] cold → F2-only先行バッチ`)。外せる: 半角英数トグルは `half_width_alnum_toggle` のみ |
| (iv) awase の IMM の読みの同時実行 | 外せない(ImmCrossProbe・`[direct-follow]` を止める設定は無い)。`ime_poll_interval_ms` で定期の読みの間隔は変えられるが、打鍵中は `TYPING_IDLE_MS` で止まる |

## 測れなかったこと

- 実機の偽の閉の条件のうち CI で作れないもの(どれが効いているかは未確認):
  - 利用者の GJI の版・設定(サジェストの有無など)。
  - Windows のクライアント版(ランナーは Windows Server)。
  - 長い打鍵の途中の 500ms を超える休止に定期の読みが重なること(実機では GJI の入力中に ObserverPoll・ImmCrossProbe が
    20 秒で 48 回「閉」を読んだ。CI の awase は入力中の窓でこの種の読みが少ない。edit の f2・th の構成で最大 368 回/構成)。
- awase の journal は本体の中にあり、バグ報告のときだけ書き出す。そのため CI ではファイルにしていない。awase.log(debug)の
  `awase::journal` の行で代用した。
- Edge・Electron × awase、MS-IME 本体の c9・f2、Mozc の CUSTOM 表、窓切替の過渡、tsf-native の窓。

## ADR-282 §4.4 と awase の読みの設計への示唆

- 次の範囲で偽の閉・偽の開は 0 件だった。awase あり・なし、conv 0x9・0x19、入力中・変換直後(awase 自身の読みを
  21〜30ms 後に含む)。このため、実機の偽の閉は IME・窓・awase の注入と書き込み・conv の組み合わせだけでは説明できない。
  CI に無い条件が要る(推測)。
- **信頼表は変えない**。GJI 系・Mozc 系の tsf-native・imm32-unavailable の行を「反証不可」とする根拠は、実機の 3/7 件の偽の
  閉のまま。CI の 0 件はそれを打ち消さない(CI で出ない=CI の条件では出ない、にすぎない)。
- 「自分の書き込み・注入の直後の読みを捨てる」案を支える証拠は CI には無い。注入・`[imm-romaji]` の書き込み・F2 の
  warmup の直後の読みも全部正しかった。CI のデータからは効く対策より、**入力中(未確定の文字がある間)の Medium 単独の
  「閉」で belief を倒さない**ほうが、実機の事故(入力中に集中)に直接当たる(推測)。awase は入力中かを
  `KeyTrack { stage: Typing }`・GJI FSM の `OnComposing` で知っている。
- 実機で原因を絞るには、読みごとに読んだ窓(`hwndFocus` のクラス・スレッド)を journal に残すとよい。偽の閉が別の窓
  (候補窓・IME の UI 窓・Chrome の別の HWND)を読んだ結果かどうかを確かめられる(推測)。

## 再実行の手順

測定コードは develop に入れていない。ブランチ `ci/imm-read-with-awase`(先端 `fc5bac3c5d3d8a67bc6f3bc0048f5e3764b87140`、
`ci/imm-read-composition` の先端 `2ede551144a3` の上)にある。中身は `examples/typing_stress/immcomp.rs`(awase ありの NICOLA の打鍵・
`--immcomp-conv`)と、`e2e-ime.yml` の `imma-*`・`immn-*`・`imma-wire-*`。ブランチが消えていれば
`git push origin fc5bac3c5d3d:refs/heads/ci/imm-read-with-awase` で戻す。

```sh
gh workflow run e2e-ime.yml --repo cuzic/awase --ref ci/imm-read-with-awase -f only='imma-g*,imma-m*,immn-*'   # 25 構成
gh workflow run e2e-ime.yml --repo cuzic/awase --ref ci/imm-read-with-awase -f only='imma-th-*'               # 変換を親指から外す 6 構成
gh workflow run e2e-ime.yml --repo cuzic/awase --ref ci/imm-read-with-awase -f only='imma-cu-*'               # CUSTOM キー表 4 構成
gh run download <run> --repo cuzic/awase -p 'result-*'   # dist/typing_stress.log(immcomp 行に t0=epoch ms)、dist/awase.log(UTC)
```

ブランチへの push は `imma-wire-*`(4 構成・2 周)だけを回す。同じ ref の run は concurrency で取り消し合うので、
dispatch の前に push の run を止める。
