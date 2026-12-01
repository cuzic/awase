---
id: ADR-295
title: |-
  入力中・変換中に届いた IMM 系の「閉」の読みは、GJI 系の IME では belief(旧・候補 Z の両方)を閉に倒さない。捨てて、入力の終了後の読みで決める
summary: |-
  BUG-219(Mozc × Chrome の `[direct-follow]` が入力中に「閉、conv=0x19」と読み約 1 秒 Engine OFF)・BUG-223(a)(GJI の IMM の閉の読みが勝ち
  Engine OFF)と、過去の報告 98 件の journal の監査(2026-12-01、偽の「閉」はすべて GJI の入力中・変換中)から、所有者が決めた。
  使用中の IME が GJI 系(Google 版・Mozc 系)と同定されていて、入力中かもしれない証拠(ADR-294 と同じ証拠から、段階 `Indeterminate`
  と観測の composing を除き、Z の段階は今のフォーカスへ移ってから打鍵で書かれたものだけ)があるとき、IMM 系の源(ObserverPoll・
  ImmCrossProbe・FocusProbe・conv 由来の推測など。信頼度は問わず High も含む)の「閉」を belief に入れない。入力中とみなす間は回数の
  上限なく保留する(U1)。保留した読みは後で採らずに捨て、入力の終了後の次の読みで決める(新しいタイミング定数なし)。保留した読みは
  journal に専用の記録(`ClosedReadHeld`、reduce しない)で残す(U3)。MS-IME 本体・その他・不明の IME は今までどおり(U4)。
  明示操作の閉は今までどおりすぐ効く。
status: |-
  実装(2026-12-01、PR #967)。所有者の判断 U1〜U5 を反映。実機は未確認。
related_adr:
  - "ADR-282"
  - "ADR-294"
  - "ADR-233"
  - "ADR-188"
  - "ADR-244"
  - "ADR-205"
  - "ADR-268"
  - "ADR-277"
---

# ADR-295: 入力中・変換中の IMM 系の「閉」の読みを、GJI 系の IME では belief に入れない

## 1. 背景

- **実機の事故**
  - [BUG-219](../known-bugs/BUG-219.md): Mozc Readable × Chrome で、`[direct-follow]`(ADR-188/244 の直接観測の窓)が入力中に
    「閉、conv=0x19」と読み、`ObserverPoll(false)` が `DeriveMedium` の単独で勝って約 1.15 秒 Engine OFF、W・`1` が素通りした。
    共有メモリ(`MozcShm`)は ON を報告していた。Mozc 系は PR #840 で直接観測の対象から外したが、GJI は残っている。
  - [BUG-223](../known-bugs/BUG-223.md)(a): GJI で、IMM 系の単独の閉の読みが勝った区間が 5 つ(`DeriveMedium{ObserverPoll}` 1、
    `DeriveHigh(ImmCrossProbe)` 4)。候補 Z(ADR-282)は読めない窓(tsf-native・imm32-unavailable)の IMM 系を捨てるが、
    読める窓では Medium 1 つでも明示操作を覆す(§4.4 の表)。
- **過去の報告 98 件の journal の監査(2026-12-01、team-lead)**: 偽の「閉」はすべて GJI の入力中・変換中だった。
  - 直接読みの閉 7 件のうち 3 件が偽で、3 件とも入力中に「変換」を押した 25〜45ms 後の読み(conv=0x19)。
  - 読める窓(chrome.exe 内の Edit)でも、GJI の入力中に ObserverPoll と ImmCrossProbe(High)が「閉」を読み続けた(20 秒で 48 回)。
  - 読めない窓の「開」の読みには反例 0 件。
- **CI の測定**([imm-read-composition](../tasks/imm-read-composition-2026-12-01.md)・[imm-read-with-awase](../tasks/imm-read-with-awase-2026-12-01.md)、
  BUG-219 の追記、ADR-282 §4.4 の注記): awase の有無にかかわらず偽の閉は 0 件。実機の条件(conv=0x19 の GJI・Mozc 等)は
  再現できておらず、原因は未解明。
- **現状の設計**: 旧の belief は `resolve_open_at` で High が無ければ Medium の単独(`DeriveMedium`)を採る。候補 Z は読める窓で
  観測 1 つが主張を覆す。どちらも「入力中の閉の読み」を特別扱いしていない。

## 2. 決定

### 決定1: 「入力中」の判定は ADR-294 と同じ証拠から作る

`crates/awase-ime-core/src/state/composition_evidence.rs::CompositionEvidence` は ADR-294(PR #965、回復キー)と同じ 5 つの証拠
(観測の composing・旧の belief の追跡の段階・候補 Z の追跡の段階・GJI の候補窓の可視・直近の GJI の書き込み〈既存の
`GJI_CONFIRM_WINDOW_MS`=500ms を流用〉)を持つ。ADR-294 の書き込みの止めはこのどれか 1 つ(`may_be_composing`)。閉の保留は
次の 3 つを除いた残りのどれか 1 つ(`holds_closed_read`)。

- **決定1′(所有者の判断 U2): 追跡の段階 `Indeterminate` を数えない。** `Indeterminate`(入力中の BS の後、未確定文字が残ったか
  空になったか分からない。BUG-211)は、次の変換・無変換・英数などを予測せず**観測に委ねる**段階で、ここで閉の読みを止めると
  その段階を解く手段が無くなる。含めた実装では、擬似 IME の閉ループの性質テスト
  (`closed_loop_scenarios.rs::random_key_walks_keep_predictions_consistent_with_truth`)が 360 本中 8 本で落ちた(BS の後の 漢字 キー等で
  本当に閉じた IME を開のまま追い続けた)。除くと 0 本。書き込みの止めは「分からなければ書かない」、閉の保留は「分からなければ
  観測を採る」と倒す向きが逆なので、**#965 と統合するときも 2 つの述語を両方残す**(コードのコメントにも書いた)。
- **決定1″(Opus レビュー要修正2): 観測の composing を数えない。** `ime_composition_active` は TSF の観測の全体で 1 つのフラグで、
  フォーカスの変化で戻らない。`HIDE` を取りこぼすと真のまま残り、保留が無期限に続く。実機の awase.log 97 件では `composing=true` が
  0 件(`IME_SHOW` も 0 件)で、保留の証拠としての益が確認できないので、フォーカスで戻す配線を足すより使わない方を選んだ。
  ADR-294 の書き込みの止めでは今までどおり数える(真のまま残っても書かない側に倒れるだけ)。
- **決定1‴(Opus レビュー要修正1): Z の段階は、今のフォーカスへ移ってから打鍵で書かれたものだけ数える。** Z はスコープの行に
  段階を持ち、窓切替で捨てない(ADR-282 §4.5、`key_track_is_kept_per_scope...` が固定)。そのまま数えると、入力中に別の窓へ移って
  戻った窓の本当の閉を全部保留し、所有者が挙げた抜ける手段(窓の切り替え)が効かなくなる。`ScopeBelief::focused_stage_since_focus`
  は、フォーカスを受けてから `Track`・追跡つきの明示操作が来るまで `Stage::None` を返す(定数は要らない。予測の入力の
  `view().track` は変えない)。旧の段階は `FocusChanged` で捨てるので、そのまま数える。
- **決定1⁗(再レビュー推奨3): GJI の候補窓の可視は、今のフォーカスへ移ってから SHOW が来たときだけ数える。** `gji_candidate_visible`
  も TSF の観測の全体で 1 つのフラグで、HIDE でしか戻らない(実機のログに可視が 715〜1479 秒続いた例が 3 件)。ハブが `FocusChanged` の
  ときに候補窓の SHOW の通番(`gji_candidate_show`)を控え、今の通番がそれと違うときだけ可視を証拠に数える
  (`composition_evidence::candidate_shown_since_focus`、定数は要らない。決定1‴ と同じ形)。直近の GJI の書き込みは 500ms の窓で
  時間で切れるので、そのまま数える。

### 決定2: 対象は IMM 系の「閉」の読み。信頼度は問わず High も含む

`composition_evidence::is_held_imm_source`: `FocusProbe`・`ObserverPoll`・`Gji`・`ImmGetOpenStatus`・`ConvBitsInference`・
`GjiIoInference`・`ConvOpenInference`・`ImmCrossProbe`(ADR-282 の `is_imm_family` から読みでない `HwndCache`・`HeuristicDefault` を除いたもの)。
`MozcShm`(共有メモリ)・`Tsf`・`TaskbarGlyph` は IMM 系ではないので対象外。「開」の読みは保留しない(読めない窓の開には反例 0 件)。

**High(ImmCrossProbe)を含める理由:** BUG-223(a) の 5 区間のうち 4 区間が `DeriveHigh(ImmCrossProbe)` で、監査でも読める窓で
ImmCrossProbe(High)が入力中に閉を読み続けた例がある。信頼度は「どの窓・どの API で読んだか」の区別で、入力中の偽の閉という
失敗の型に対しては High も Medium も同じだけ外れた。Medium 以下だけにすると、BUG-223(a) の大半と監査の型が残る。

### 決定2′(所有者の判断 U4): 保留するのは GJI 系の IME だけ

保留するのは、使用中の IME が GJI 系(Google 日本語入力・Mozc 系。`ActiveImeKind::GoogleJapaneseInput` = `ImeKindId::Gji`、TIP の表示名が
`is_gji_family_description`)と同定されているときだけ。MS-IME 本体・その他の IME は今までどおり閉の読みをすぐ採る。
**同定前・不明は保留しない(今までどおり)**: GJI 未検出(起動直後・TIP の切り替え直後を含む)は `MicrosoftIme` になるので、そのまま
「GJI 系でない」に入る。直接観測の窓は、呼び出し側が渡す IME の同定(`kind`)に従う。監査の偽の閉はすべて GJI で、MS-IME 本体の
入力中の偽の閉は測っていない(CI では 0 件)。

判別の限界: (1) IME の種別は TIP の検出の周期で更新されるので、GJI から MS-IME に切り替えた直後の最大およそ 4 秒は GJI 系とみなす
(`ActiveImeKind::mode_key_modifiers` の doc が「TIP の切り替え直後の約 2〜4 秒」と書く遅れ。未測定)。(2) 窓ごとに IME を変える設定は
反映しない(種別は前面の 1 つだけを見る)。

### 決定3: 保留した読みは捨てる(後で採らない)。入力の終了後の次の読みで決める

保留した閉の読みは観測として記録しない(旧の観測プールにも Z にも入れない、drift correction の根拠にもならない)。入力が終わった後
(段階が None に戻り、OS 側の証拠も無いとき)に届く次の読みが閉なら、今までどおり採る。ポーリングは打鍵が止まれば
(`TYPING_IDLE_MS` の後)再開し、ImmCrossProbe・FocusProbe も打鍵・窓切替で走るので、新しい読みを待つ仕組みを足す必要は無い。
**新しいタイミング定数は足さない**(tuning-constants.md)。

**入力中とみなす間は回数の上限なく保留する(所有者の判断 U1)。** 所有者の当初の文言は「1 回で倒さない」だったが、監査の
20 秒 48 回の型(偽の閉が続けて来る)を通さないために、意図して「入力中は倒さない」を選んだ。代償は 3 章。

経路ごとの扱い(`crates/awase-windows/src/state/platform_state.rs`)と、belief_v2(候補 Z が Engine の入力、既定)のもとで効く先:

| 経路 | 扱い | 効く先 |
|---|---|---|
| 一般の観測(`dispatch_event_with_scope` の入口。`write_observer_poll`・`write_imm_cross_probe`・`write_focus_probe`・`apply_ime_update`・`report_conv_open_inference` が通る) | `ObserverReported` の閉を捨てる | 旧と Z の両方。**Engine に効くのは、読める窓でのこの経路だけ**(Z は読めない窓の IMM 系の開閉を元々捨てる) |
| ADR-188/244 の直接観測の窓(`follow_direct_read_in_scope`、BUG-219 の経路) | 開閉の軸だけ外す。観測の記録・明示意図の削除(`intent_store.remove`)・`desired_open` の揃え(`pass_through_observed`)もしない。入力モードの軸は今までどおり | 旧の belief(drift・授権)だけ。窓は読めない窓なので Z には元々入らない |
| ADR-205 の監視窓(`follow_external_change_in_scope`) | 閉の読みを窓に照合しない(基準値・直近の読みを動かさない)。入力の終了後の閉の読みを、窓の中なら変化として追随する | 旧の belief だけ(同上) |

### 決定4: 明示操作の閉は今までどおりすぐ効く

開閉キー等の明示操作(`UserImeSetIntent`・表のキーの予測)は観測ではないので、このゲートを通らない。

### 決定5: 置き場所と記録(所有者の判断 U3)

判断の核は OS 非依存の `awase-ime-core::state::composition_evidence`(`holds_closed_read`、Linux の単体テストで表を固定)と
`scope_belief::ScopeBelief::focused_stage_since_focus`。殻は `ImeStateHub::holds_closed_read_while_composing`(事実を集めて核を呼び、
ログ `[hold-closed-composing]` と journal に残すだけ)と、OS 側の事実の読み口(`tsf/observer.rs::composition_facts_now`、
`focus/classify.rs::window_identity`。`shell.rs` がハブへ渡す。単体テストでは全部偽 = IME 不明、閉ループのハーネスは格子の IME を渡す)。

保留した読みは journal に専用の記録 `JournalEntry::ClosedReadHeld`(Timing の枠、notable ではない)で 1 件ずつ残す: 経路・読みの源・
信頼度・窓(hwnd、クラス名とスレッドの ID は取れたとき)・IME(`gji-family`)・入力中と判断した証拠(旧と Z の段階・GJI の候補窓・
直近の GJI の書き込み・観測の composing〈数えないが記録する〉)・conv(直接観測の窓の読みだけが持つ。一般の観測の書き込み口は conv を
運ばず、直前に観測した conv〈`prev_conversion_mode`〉は ADR-239 の固定で分類・殻から読まないので、`None`)。
**`ImeEvent` ではないので reduce されない**(ジャーナルリプレイは本番と同じ belief を作り、「保留で belief が開のまま残った」を
この記録で説明できる)。

## 3. 代償と既知の限界

- **入力中に本当に IME が閉じた場合の追随が、入力の終わりまで遅れる**(所有者が受け入れた代償、U1)。その間 Engine は ON のまま
  NICOLA を送るので、閉じた IME にローマ字が入りうる。マウスでの確定・Tab・送信ボタンの後や、同じ窓の中で IME が閉じたとき
  (パスワード欄など)は、段階が入力中のまま残り、本当の閉を見失う。抜ける手段:
  - Enter・Esc(段階が None に戻る)。明示操作(開閉キー等)。
  - 窓の切り替え: 戻るのは**追跡の段階**(旧は `FocusChanged` で捨て、Z は決定1‴ で数えない)と、**候補窓の可視**(決定1⁗ で、
    その窓で SHOW が来るまで数えない)。直近の GJI の書き込みは窓の切り替えでは戻らず、500ms で切れる。
  - 回復キー(ADR-294): `plan_recovery` は「入力中とみなされている間」は IME に書かず、書いたときだけ旧と Z の段階を消す
    (所有者の決定)。書き込みの止め(`may_be_composing`)の Z の段階と候補窓の可視も、この ADR と同じ「今のフォーカスへ移った後」の
    規則にそろえた(PR #967 で統合)ので、**窓を移った後なら回復キーの 1 回目で書いて抜ける**。同じ窓の中の循環(この窓で打鍵した
    段階が残っている)では、1 回目は書かず、**続けて 2 回押すと書いて抜ける**(ADR-294 U4(a))。書き込みの止めは `Indeterminate`
    も数える(閉の保留とは逆向き)。
    **所有者の決定(2026-12-01): この代償を受け入れる(「必ず回復」を優先する)。** 未確定の文字を残したまま別の窓へ移って戻った直後に
    回復キーを押すと、入力中なのに IME へ書きうる(未確定の文字が乱れるおそれ)。未確定の文字が窓の切り替えを越えて残るかは IME 次第で、
    実機では未確認。戻ったときの候補窓の SHOW の通番が `FocusChanged` の処理より先に進むと、変換中でも候補窓を数えない穴がある
    (推測、未確認。閉の保留でも同じく、その窓の候補窓の可視を証拠にしない側に外れる)。
- **循環**: 追跡の段階は belief が開である前提で進む。予測しなかった打鍵で IME が閉じると、閉に気付く手段は保留した読みしか無い。
  擬似 IME の全列挙(`pseudo_ime_exhaustive.rs`)の数は PR #967 の本文に書く。仕分けのラベル「入力中とみなして閉の読みを保留した」は、
  ハブが直前の打鍵からその打鍵までに実際に保留したとき(`ImeStateHub::closed_reads_held` の増加)だけ付く。
- **ADR-205 の監視窓は補わない(所有者の判断 U5)**: 入力が窓(300ms)より長く続くと、その窓での閉の追随は失われる(次の読みの
  経路に委ねる)。監視窓は読めない窓で旧の belief にしか効かず、Engine(Z)には影響しない。
- 同じ窓の中で候補窓の HIDE を取りこぼすと、その窓にいる間は可視が残り保留が続きうる(決定1⁗ は窓切替をまたぐ残りだけを断つ)。
- GJI の直近の書き込みは、GJI が開いて打鍵を処理している間ずっと真になる(500ms の窓)。打鍵の間の閉の読みは全部保留される。

## 4. テスト

- 核(`composition_evidence.rs`、Linux): 証拠 1 つで入力中、`Indeterminate`・観測の composing は閉の保留に数えない(書き込みの止めには
  数える)、保留する源の表、GJI 系 × 閉 × IMM 系 × 入力中の全組み合わせの表、BUG-219 型(`ConvHenkan` の `ObserverPoll` 閉)・BUG-223(a) 型
  (GJI の書き込み中の `ObserverPoll`・`ImmCrossProbe` 閉)、MS-IME 本体・不明では保留しない。`scope_belief.rs`: 窓の往復の後は Z の行の
  古い段階を入力中の証拠にしない。
- 殻(`platform_state.rs::tests::adr295`、Linux): 入力中の `ObserverPoll` の閉を旧・Z とも保留し、入力の終了後の閉は採る(捨てた読みは
  後で効かない)/入力中でない閉は今までどおり/GJI の入力中に 20 秒で 48 回の閉(ObserverPoll と ImmCrossProbe の交互)を全部保留/
  入力中の明示の閉はすぐ効く/BUG-219 型の直接観測の窓(`ConvHenkan`、conv=0x19)で追随しない・入力の終了後は追随する/
  ADR-205 の監視窓で入力中の閉を照合しない/窓の往復の後の閉は採る(要修正1)/MS-IME 本体・不明の IME では保留しない(U4)/
  前の窓から残った候補窓の可視では保留しない・この窓の SHOW の後は保留する(決定1⁗)/保留した読みが `ClosedReadHeld` で journal に残り `ImeEvent` は増えない(U3)。
- 閉ループ: `random_key_walks_keep_predictions_consistent_with_truth` は 0/360。全列挙の golden を更新(数は PR 本文)。

## 5. 未確認

- 実機(GJI × Chrome・読める Edit 等)で偽の閉による Engine OFF が無くなるか、本当の閉の追随がどれだけ遅れるか。
- CI の e2e(PR の run で確かめる)。dylint はこの環境に無く未実行。

## 6. 所有者の判断(2026-12-01)

- U1: 入力中は何回でも保留する(上限なし)。3 章の代償を受け入れる。
- U2: 決定1′ を認める。
- U3: journal に専用の記録で残す(決定5)。
- U4: GJI 系に絞る。不明なら保留しない(決定2′)。
- U5: ADR-205 の監視窓は補わない(3 章の既知の限界)。
