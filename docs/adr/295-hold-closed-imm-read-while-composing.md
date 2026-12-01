---
id: ADR-295
title: |-
  入力中・変換中に届いた IMM 系の「閉」の読みは、1 回だけでは belief(旧・候補 Z の両方)を閉に倒さない。捨てて、入力の終了後の読みで決める
summary: |-
  BUG-219(Mozc × Chrome の `[direct-follow]` が入力中に「閉、conv=0x19」と読み約 1 秒 Engine OFF)・BUG-223(a)(GJI の IMM の閉の読みが勝ち
  Engine OFF)と、過去の報告 98 件の journal の監査(2026-12-01、偽の「閉」はすべて GJI の入力中・変換中)から、所有者が決めた。
  入力中かもしれない証拠(ADR-294 と同じ: 観測の composing・旧と Z の追跡の段階・GJI の候補窓・直近の GJI の書き込み)があるとき、
  IMM 系の源(ObserverPoll・ImmCrossProbe・FocusProbe・conv 由来の推測など。信頼度は問わず High も含む)の「閉」を belief に入れない。
  保留した読みは後で採らずに捨て、入力の終了後の次の読みで決める(新しいタイミング定数なし)。明示操作の閉は今までどおりすぐ効く。
  閉の保留に限り、追跡の段階 `Indeterminate`(BS の後、観測に委ねる段階)は証拠に数えない(決定1′、所有者の指示との差)。
  代償: 予測しなかった打鍵で入力中に IME が本当に閉じると、段階が None に戻るまで追随しない(擬似 IME の全列挙で MS-IME 系 22 種 60 件)。
status: |-
  起草・実装(2026-12-01、PR を参照)。実機は未確認。決定1′・未決 U1〜U5 は所有者の確認待ち。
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

# ADR-295: 入力中・変換中の IMM 系の「閉」の読みを、1 回だけでは belief に入れない

## 1. 背景

- **実機の事故**
  - [BUG-219](../known-bugs/BUG-219.md): Mozc Readable × Chrome で、`[direct-follow]`(ADR-188/244 の直接観測の窓)が入力中に
    「閉、conv=0x19」と読み、`ObserverPoll(false)` が `DeriveMedium` の単独で勝って約 1.15 秒 Engine OFF、W・`1` が素通りした。
    共有メモリ(`MozcShm`)は ON を報告していた。Mozc 系は PR #840 で直接観測の対象から外したが、GJI・MS-IME は残っている。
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

### 決定1: 「入力中」の判定は ADR-294 と同じ証拠

`crates/awase-ime-core/src/state/composition_evidence.rs::CompositionEvidence` の 5 つのどれか 1 つが真なら入力中かもしれない:
観測の composing(`EVENT_OBJECT_IME_SHOW`/`HIDE`)・旧の belief の追跡の段階・候補 Z のスコープの追跡の段階・GJI の候補窓の可視・
直近の GJI の書き込み(既存の `GJI_CONFIRM_WINDOW_MS`=500ms を流用)。ADR-294(PR #965、回復キー)の `recovery_key.rs` に同じ形の
型があり、この PR の時点で #965 は未マージなので、型と `stage_may_be_composing`・`gji_wrote_recently` をこのモジュールに置いた。
後からマージされる側が、もう一方の定義を消してこのモジュールを使う形に寄せる(重複は一時的。OS 側の証拠を集める殻も
`tsf/observer.rs::composition_evidence_now` と #965 の `Runtime::recovery_composition_evidence` で重なる)。

### 決定1′: 閉の保留に限り、追跡の段階 `Indeterminate` を証拠に数えない(所有者の指示との差)

`Indeterminate`(入力中の BS の後、未確定文字が残ったか空になったか分からない。BUG-211)は、次の変換・無変換・英数などを予測せず
**観測に委ねる**段階である。ここで閉の読みを止めると、その段階を解く手段が無くなる。指示どおり `Indeterminate` を含めた実装では、
擬似 IME の閉ループの性質テスト(`closed_loop_scenarios.rs::random_key_walks_keep_predictions_consistent_with_truth`)が 360 本中 8 本で
落ちた(BS の後の 漢字 キー等、予測しない打鍵で実際に閉じた IME を、開のまま追い続けた)。`Indeterminate` を除くと 0 本。

ADR-294 の書き込みの止めは「分からなければ書かない」側に倒すので `Indeterminate` を含める。閉の保留は「分からなければ観測を採る」
側に倒す。BUG-219 型(変換の後 = `ConvHenkan`)と監査の型(入力中・変換中)は `Indeterminate` でなくても入力中と判定するので、
この差で事故の再発は防げる(下のテスト)。OS 側の証拠(composing の観測・GJI の候補窓・直近の GJI の書き込み)は今までどおり数える。
**所有者の確認が要る(U2)。**

### 決定2: 対象は IMM 系の「閉」の読み。信頼度は問わず High も含む

`composition_evidence::is_held_imm_source`: `FocusProbe`・`ObserverPoll`・`Gji`・`ImmGetOpenStatus`・`ConvBitsInference`・
`GjiIoInference`・`ConvOpenInference`・`ImmCrossProbe`(ADR-282 の `is_imm_family` から読みでない `HwndCache`・`HeuristicDefault` を除いたもの)。
`MozcShm`(共有メモリ)・`Tsf`・`TaskbarGlyph` は IMM 系ではないので対象外。「開」の読みは保留しない(読めない窓の開には反例 0 件)。

**High(ImmCrossProbe)を含める理由:** BUG-223(a) の 5 区間のうち 4 区間が `DeriveHigh(ImmCrossProbe)` で、監査でも読める窓で
ImmCrossProbe(High)が入力中に閉を読み続けた例がある。信頼度は「どの窓・どの API で読んだか」の区別で、入力中の偽の閉という
失敗の型に対しては High も Medium も同じだけ外れた。Medium 以下だけにすると、BUG-223(a) の大半と監査の型が残る。

### 決定3: 保留した読みは捨てる(後で採らない)。入力の終了後の次の読みで決める

保留した閉の読みは観測として記録しない(旧の観測プールにも Z にも入れない、drift correction の根拠にもならない)。入力が終わった後
(段階が None に戻り、OS 側の証拠も無いとき)に届く次の読みが閉なら、今までどおり採る。ポーリングは打鍵が止まれば
(`TYPING_IDLE_MS` の後)再開し、ImmCrossProbe・FocusProbe も打鍵・窓切替で走るので、新しい読みを待つ仕組みを足す必要は無い。
**新しいタイミング定数は足さない**(tuning-constants.md)。

経路ごとの扱い(`crates/awase-windows/src/state/platform_state.rs`):
- 一般の観測(`dispatch_event_with_scope` の入口): `ObserverReported` の閉を捨てる。全ての書き込み口(`write_observer_poll`・
  `write_imm_cross_probe`・`write_focus_probe`・`apply_ime_update`・`report_conv_open_inference`)がここを通る。
- ADR-188/244 の直接観測の窓(`follow_direct_read_in_scope`、BUG-219 の経路): 開閉の軸だけを外す。観測の記録に加え、明示意図の
  削除(`intent_store.remove`)と `desired_open` の揃え(`pass_through_observed`)もしない。入力モードの軸は今までどおり。
  窓(300ms)の中の後続の読みは、入力が終わっていれば採る。
- ADR-205 の監視窓(`follow_external_change_in_scope`): 閉の読みを窓に照合しない(基準値・直近の読みを動かさない)。入力の終了後の
  閉の読みを、窓の中なら変化として追随する。

### 決定4: 明示操作の閉は今までどおりすぐ効く

開閉キー等の明示操作(`UserImeSetIntent`・表のキーの予測)は観測ではないので、このゲートを通らない。

### 決定5: 置き場所と記録

判断の核は OS 非依存の `awase-ime-core::state::composition_evidence`(`holds_closed_read`、Linux の単体テストで表を固定)。殻は
`ImeStateHub::holds_closed_read_while_composing`(証拠を集めて核を呼び、ログ `[hold-closed-composing]` を残すだけ)と、OS 側の証拠の読み口
(`tsf/observer.rs::composition_evidence_now`、`shell.rs` がハブへ渡す。テスト・閉ループのハーネスでは全部偽)。
保留した読みは journal の `ImeEvent` に書かない(書くとジャーナルリプレイが本番と違う belief を作る)。記録はログだけ(U3)。

## 3. 代償

- **入力中に本当に IME が閉じた場合の追随が、入力の終わりまで遅れる**(所有者が受け入れた代償)。その間 Engine は ON のまま
  NICOLA を送るので、閉じた IME にローマ字が入りうる。
- **循環**: 追跡の段階は belief が開である前提で進む。予測しなかった打鍵(表に無いキー・予測しない段階のモードキー)や、
  打鍵以外(マウスでの言語バー操作、アプリによる閉)で IME が閉じると、段階は入力中のまま残り、閉に気付く手段は保留した読みしか
  無い。段階が None に戻るのは Enter・Esc・窓切替(旧。Z はスコープの行に段階を残す)・明示操作。擬似 IME の全列挙
  (`pseudo_ime_exhaustive.rs`、golden `pseudo_ime_prediction_mismatches.txt`)では、新しい機序「入力中とみなして閉の読みを保留した」が
  22 種 60 件出た(MS-IME 本体 58 件・GJI の MS-IME プリセット 2 件、composing を観測できる窓とできない窓で同数)。[P] に仕分けた。
  食い違いを最初の 1 件に帰属させる仕分けなので、既存の [C]・[P] の件数が減った分(141→123、105→63)は、この機序に先に
  帰属されたものを含む(改善ではない)。
- ADR-205 の監視窓(300ms)より入力が長く続くと、その窓での閉の追随は失われる(次の読みの経路に委ねる。U5)。
- 候補 Z は窓切替で段階を捨てない(ADR-282 §4.5)。入力中に窓を離れて戻ると、古い段階で保留が続きうる。
- GJI の直近の書き込みは、GJI が開いて打鍵を処理している間ずっと真になる(500ms の窓)。打鍵の間の閉の読みは全部保留される。

## 4. テスト

- 核(`composition_evidence.rs`、Linux): 証拠 1 つで入力中、`Indeterminate` は閉の保留に数えない、保留する源の表、全組み合わせの表、
  BUG-219 型(`ConvHenkan` の `ObserverPoll` 閉)・BUG-223(a) 型(GJI の書き込み中の `ObserverPoll`・`ImmCrossProbe` 閉)。
- 殻(`platform_state.rs::tests::adr295`、Linux): 入力中の `ObserverPoll` の閉を旧・Z とも保留し、入力の終了後の閉は採る(捨てた読みは
  後で効かない)/入力中でない閉は今までどおり/GJI の入力中に 20 秒で 48 回の閉(ObserverPoll と ImmCrossProbe の交互)を全部保留/
  入力中の明示の閉はすぐ効く/BUG-219 型の直接観測の窓(`ConvHenkan`、conv=0x19)で追随しない・入力の終了後は追随する/
  ADR-205 の監視窓で入力中の閉を照合しない。ゲートを外すと 6 本中 4 本が落ちることを確かめた。
- 閉ループ: `random_key_walks_keep_predictions_consistent_with_truth` は 0/360(決定1′ の後)。全列挙の golden を更新(上の代償)。

## 5. 未確認

- 実機(GJI・MS-IME × Chrome・読める Edit 等)で偽の閉による Engine OFF が無くなるか、本当の閉の追随がどれだけ遅れるか。
- CI の e2e(この PR の run で確かめる)。dylint はこの環境に無く未実行。

## 6. 未決(所有者の確認が要ること)

- **U1(循環を断つか)**: 3 章の循環を受け入れるか。断つ案: (a) composing を観測できる窓では、観測が「入力中でない」と言うとき追跡の
  段階を証拠に数えない(観測できない窓は今のまま)。(b) 保留した閉が続く間、段階を `Indeterminate` に落とす(観測に委ねる段階へ)。
  (c) 予測しなかったモードキーの後は段階を証拠に数えない。いずれも新しい定数は要らないが、BUG-219・監査の型を再び通しうるので、
  全列挙と journal の再監査で比べてから決めたい。
- **U2(決定1′)**: 閉の保留だけ `Indeterminate` を数えない差を認めるか。
- **U3(記録)**: 保留した読みを journal に残す専用の記録(`JournalEntry` の新しい種類、リプレイでは reduce しない)を足すか。今はログだけ。
- **U4(IME の範囲)**: 監査の偽の閉はすべて GJI だったが、この ADR は IME を区別せず(MS-IME 本体・ATOK 等も)保留する。GJI 系だけに
  絞るか。絞ると全列挙の 60 件の大半(MS-IME 本体)は消えるが、MS-IME 本体の入力中の偽の閉は測っていない(CI では 0 件)。
- **U5(ADR-205 の監視窓)**: 入力が窓より長く続いたときに失われる閉の追随を、窓の延長などで補うか(延長は実測が要る)。
