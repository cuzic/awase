---
id: ADR-294
title: |-
  回復キーの約束: 冪等なキー(エンジン ON キー・Ctrl+変換 等・トレイの「状態をリセット」・物理のひらがなキー)を押せば、モードずれから必ず回復する。内側の回復(belief・持ち越し状態・user_enabled)はいつでも、IME への書き込みは入力中でないとき(または続けて 2 回目)だけ
summary: |-
  所有者の目標(2026-12-01): 「モードずれがたとえ起きても、冪等なキー(ひらがな、Ctrl+変換など)を押せば必ず回復するようにしたい。
  ただ、変換中・入力中に変な動作になるのは避けたい」。報告 01M69DKE(英数の belief のままエンジン ON キーを 2 回押しても何も変わらない)、
  01M5ZZY7(リセットで戻るときと戻らないとき)、01M48BAF(表に行の無いひらがなキー)、#949 型(Z が z-explicit の英数のまま)が対象。
  回復を「内側の回復」(IME に何も送らない。belief を旧・候補 Z とも開・かな、半角英数のトグル・戻り待ち・言語検出の由来・
  保持・raw-tsf-literal の連続カウントの解除、awase が持つキーでは user_enabled を ON)と「IME への書き込み」(開・ひらがな。入力中かもしれない
  証拠が 1 つでもあれば行わない。ただし続けて 2 回目は書く。書いたら追跡の段階を消す)に分ける。トレイの「状態をリセット」は最後の手段で、
  入力中でも未確定の文字を取り消して書き、panic_reset の後始末を全部行う(belief・SetOpen は控えた窓を前面に戻してから書く。控えた窓が
  無い・前面に戻せないときは書かず、窓を選び直して押し直せば必ず戻る。トレイの再起動も同じ後始末をする)。物理のひらがなキーは IME に素通しし、表に行が無くても開・ひらがなの
  予測として belief に入れ、内側の回復だけを行う(user_enabled は戻さない)。
  追補(決定9): Ctrl+無変換(`keys.ime_off` の修飾付きコンボ)を閉じる方向の回復キーにする。旧・Z とも明示操作の閉、段階・持ち越し状態の解除、
  入力中でも 1 回で IME へ「閉じる」を書き、TSF ネイティブの窓でも省略しない。user_enabled は変えない。
status: |-
  段階1 実装(PR #965、2026-12-01。所有者の決定 U1〜U4 と Opus レビューを反映): 判断の核 `crates/awase-ime-core/src/state/recovery_key.rs`、
  内側の回復、ひらがなキー、awase のキーの入力中の書き込み止め・続けて 2 回目の書き込み・ひらがなの書き込みの一般化、回復キーの開の
  TsfNative での already-matched の解禁、書き込み時の段階の消去(決定7)、トレイを最後の手段にする(決定8、panic_reset と後始末を共有)、
  Linux の性質テスト・回帰テスト。実機・CI の e2e は未確認。
  段階2 の一部(PR #968): トレイの再起動の後始末(元の引数の引き継ぎ・Caps Lock の解除の共有を含む)、トレイのリセットの書き込みの
  範囲(控えた窓を前面に戻し、スコープがその窓になってから belief と Engine の SetOpen を出す)。
  追補(決定9、閉じる方向の回復キー Ctrl+無変換): 実装(PR #969、2026-12-01)。実機・e2e は未確認。
  段階2(未着手): 閉の IME へのひらがなの書き込みの順序(と閉の GJI の英数の保持の上書き)、トレイで IMM が効かない窓をひらがなに戻す仕組み、e2e の構成。
related_adr:
  - "ADR-282"
  - "ADR-291"
  - "ADR-245"
  - "ADR-244"
  - "ADR-206"
  - "ADR-208"
  - "ADR-119"
  - "ADR-241"
  - "ADR-263"
  - "ADR-292"
  - "ADR-055"
---

# ADR-294: 回復キーの約束

## 背景

所有者の目標(原文の趣旨): 「モードずれがたとえ起きても、冪等なキー(ひらがな、Ctrl+変換など)を押せば必ず回復するようにしたい。
ただ、変換中・入力中に変な動作になるのは避けたい」。

### 現状(origin/develop `55b312ed` のコードで確認)

| 回復の手段 | 今の動き | 足りないもの |
|---|---|---|
| エンジン ON キー(`keys.engine_on`、既定 Ctrl+Shift+変換) | `engine.rs::force_enable_and_activate`。active になれなければ `apply_engine_on_with_ime_recovery` が `SetOpen{true}` を出す。**エンジンが enabled かつ active のときは照合しない**(`match_event` の `!engine_enabled \|\| !engine_active`)。`user_enabled` が既に真のときは決定が素通しで、コンボがアプリにも届いた | 入力モードの belief を直さない。英数(`ObservedEisu`)の belief では `Inactive(NotRomajiInput)` のまま(01M69DKE)。 |
| `keys.ime_on` のコンボ(既定 Ctrl+変換) | `SpecialKeyMatch::ImeOn` → `build_ime_set_open_decision(ctx, true)`。`kp_stage_post_decision` で旧の belief の `ObservedEisu` を `AssumedRomaji` に戻す(`PostSetOpenEisuReset`。GJI が英数を保持すると分かれば戻さない)。**既定の Ctrl+変換 と VK・修飾が一致したときだけ**(`is_default_ime_on_combo`。設定の値を見ない)IMC の読み書きでひらがな+Caps OFF | `PostSetOpenEisuReset` は候補 Z に写らない(`scope_event_of` の `_ => None`)。IMC の書き込みは IMM が効かない窓で効かない。`user_enabled` を変えない。 |
| トレイの「状態をリセット」 | `set_ime_mode_for_target`(IMM に開+NATIVE\|FULLSHAPE)と `Runtime::force_engine_on` | IMM が効かない窓で効かない。belief(旧・Z とも)の入力モードを直さない。半角英数のトグル・戻り待ちを解かない(01M5ZZY7)。 |
| 物理のひらがなキー(VK_DBE_HIRAGANA) | IME へ素通しし、予測表から効果を推定(ADR-191)。BUG-222 の `kp_exit_lang_detect_toggle_on_hiragana` は言語検出のトグルだけを手放す | 表に行が無い・IME が同定できない(ATOK 等)と推定が付かず回復しない(01M48BAF。PR #961 はカスタム表に行がある場合だけ直した)。BUG-222 の補正(`UserTurnOnEisuReset`)は Z に写らない(BUG-231 に既出)。 |

team-lead の指示書の主張との違い(コードで確かめた点):

- `keys.ime_on` のコンボは「`SetOpen` だけで入力モードは直らない」とあったが、旧の belief の英数は `PostSetOpenEisuReset` で直り、既定の Ctrl+変換 に限り IMC でひらがなも書いていた。直らないのは候補 Z(Engine が読む belief、`belief_v2` 既定 ON)と、IMM が効かない窓の実 IME。
- 「`applied` の already-matched 省略で送信自体が省かれる」は、押下 ID の付いた打鍵(ADR-208 D1)では `applied` が未知化されるので IMM の効く窓では起きない。**実質 TSF ネイティブの窓(Windows Terminal 等)だけ**、`ENGINE_PRESS_UNKNOWNS_APPLIED_IN_TSF_NATIVE = false`(ADR-208 L3' の実機 A/B 待ち)で省かれていた。自動リピートの Down は押下 ID が無いので省かれる。
- エンジン ON キーは、エンジンが enabled かつ active のときはそもそも照合されず素通しだった。

## 決定

### 決定1: 回復の約束

回復キーを押したら、次がそろう。

- (a) 実際の IME が開・ひらがな(入力中でないとき。awase が持つキーは awase が書く。ひらがなキーは IME 自身が処理する)。
- (b) 旧の belief(`ImeModel`)と候補 Z(`belief_v2`、`scope_belief.rs`)の両方が開・かな。awase が持つキーは明示操作として、ひらがなキーは打鍵の予測として入れる(決定3)。例外は決定4′(閉の GJI が英数を保持する組)。
- (c) 追跡の段階が消える(IME へ書き込んだとき、決定7)。半角英数のトグル・戻り待ち(ADR-245)・言語検出の由来(ADR-263)・raw-tsf-literal の連続カウントが解ける。保持(focus_switch_hold・key_effect_open_hold・resume_hold)も解いて保持中の打鍵を再生するが、**キーで回復したときは、そのキー自身が保持に入るので、実際に解けるのは事実上トレイの「状態をリセット」だけ**(キーの回復では保持の解除は no-op の保険)。トレイの「状態をリセット」は、さらに panic_reset の後始末を全部行う(決定8)。
- (d) **awase が持つ回復キー**(エンジン ON キー・修飾付きの `keys.ime_on`・トレイの「状態をリセット」)では `user_enabled` が ON。**物理のひらがなキーは `user_enabled` を戻さない**(所有者の決定 U2: 利用者が意図して awase を無効にしている状態を尊重する)。

### 決定2: 回復を 2 つに分ける

- **内側の回復**(belief・持ち越し状態・`user_enabled`): IME に何も送らない。いつでも行う(入力中も)。
- **IME への書き込み**(開・ひらがな): 入力中・変換中は行わない。入力中の文字があるなら IME は開で、ほぼ必ずかなのモード(GJI の半角英数は組成しない)なので書き込みは要らない。入力中でないときは、開は Engine の `SetOpen`(押下 ID 付き、既存の合流点 `dispatch_set_open`)、ひらがなは窓の種類に合った経路で書く(決定2b)。
- **「入力中かもしれない」証拠が 1 つでもあれば入力中とみなす**(書かない側に倒す): 観測の composing(`ime_composition_active_now`)・旧と Z の追跡の段階(`Typing`・変換系・`Indeterminate`)・GJI の候補窓の可視・直近の GJI の書き込み(既存の `GJI_CONFIRM_WINDOW_MS` = 500ms の窓を流用。新しい定数は足さない)。核は `recovery_key::CompositionEvidence::may_be_composing`。ただし続けて 2 回目は書く(決定6)。
  - **Z の段階と GJI の候補窓の可視は「今のフォーカスへ移った後」のものだけ数える**(2026-12-01、PR #967 で ADR-295 決定1‴・1⁗ と統合)。
    Z はスコープの行に段階を持ち窓切替で捨てない(ADR-282 §4.5)ので、戻った窓に残った古い段階は、戻ってから打鍵が来るまで数えない
    (`ScopeBelief::focused_stage_since_focus`)。候補窓の可視は全体で 1 つのフラグで HIDE でしか戻らないので、`FocusChanged` の後に
    SHOW が来たときだけ数える(`composition_evidence::candidate_shown_since_focus`)。どちらも定数は要らない。これで、窓を移った後の
    回復キーは 1 回で書ける(回帰テスト `recovery_key_tests.rs::stale_z_stage_after_window_round_trip_does_not_block_the_first_recovery_write`)。
    旧の段階は `FocusChanged` で消えるのでそのまま数える。証拠の収集は ADR-295 の閉の保留と同じ `ImeStateHub::composition_evidence_at`。
  - 型 `CompositionEvidence` は ADR-295 と共有する(`composition_evidence.rs`)。述語は 2 つ残す: 書き込みの止め(`may_be_composing`、
    `Indeterminate`・観測の composing も数える)と ADR-295 の閉の保留(`holds_closed_read`、数えない)。倒す向きが逆なので 1 つにしない。
  - **所有者の決定(2026-12-01): この代償を受け入れる(「必ず回復」を優先する)。** 窓を移った後は回復キーを 1 回押せば書く。
    その代わり、未確定の文字を残したまま別の窓へ移って戻った直後に回復キーを押すと、入力中なのに IME へ書きうる(未確定の文字が
    乱れるおそれ)。未確定の文字が窓の切り替えを越えて残るかは IME 次第で、実機では未確認。また、戻ったときの候補窓の SHOW の通番が
    `FocusChanged` の処理より先に進むと、変換中でも候補窓を証拠に数えない穴がある(推測、未確認)。
- **回復キーの開は、実質 TSF ネイティブの窓でも `applied` の already-matched の省略をしない**(所有者の決定 U1)。殻が回復キーの押下 ID を控え(`ImeStateHub::mark_recovery_press`)、`dispatch_set_open` がその押下の開(`open == true`)だけ `applied` を未知にする(`recovery_key::press_unknowns_applied`)。回復キー以外の押下・閉の向きは ADR-208 L3' の実機 A/B(WT × GJI × PSReadLine の「@」、BUG-124 型)を待つまま。**「@」の害が回復キーの開で出るかは未確認。所有者が容認**(L3' の A/B は OFF キーの単発 `VK_IME_OFF` を対象にしていた)。所有者の判断(2026-12-01): 回復キーの開を TSF ネイティブの窓で省略しないことで、Windows Terminal × GJI で「@」が出るおそれがある(ADR-208 L3' の件、実機の A/B は未実施)が、この退行を容認する。

**決定2b: ひらがなの書き込みの経路**(`recovery_key::plan_mode_write`)。

- IMC の読み書き(NATIVE\|FULLSHAPE\|ROMAN を立て KATAKANA を落とす、Caps Lock OFF): 既存の `kp_reset_to_hiragana_romaji_capsoff` をそのまま使う。以前は既定の Ctrl+変換 の一致だけで呼んでいたのを、回復キー全体(カスタマイズしたコンボを含む)へ広げた。**副作用: 回復キーを押すたびに Caps Lock が OFF になる**(既定の Ctrl+変換 で以前からあった動き。エンジン ON キーにも広がった)。
- IME 自身のひらがなキー(scan 付き VK_DBE_HIRAGANA、`send_ime_mode_key_with_shift_release_prefix`、押下中の Ctrl・Shift を解いて戻す): IMM が効かない窓で効く経路。**回復の前に belief が開で**(閉の IME にひらがなキーを送るとかなロックの同族のハザード、BUG-15 追補7。`kp_restore_kana_from_half_width` と同じ条件)、Win・Alt が押されておらず、そのキーがかなへ SET すると分かるときだけ。GJI は `hiragana_key_is_set == Some(true)`(ATOK 型のトグル・カスタムで行が無いときは送らない)。MS-IME は本体と同定できたら送る(**MS-IME 本体のキーマップ〈`key_effect_keymap_native`〉で F2 の効果は確かめていない**。既定の割り当てと `kp_restore_kana_from_half_width` の前例に依る)。

### 決定3: 物理のひらがなキー

- キー自体は今までどおり IME に素通しし、awase から余分なキー・書き込みを足さない(`plan_recovery` の `ime_write` は常に偽、決定6 の対象外)。
- **belief は打鍵の予測だけで入れる**(`apply_key_effect_prediction`、Z は `scope_event_of_prediction` の明示操作)。開の明示意図(`UserImeSetIntent`)は書かない(PR #965 の Opus レビュー 1・2): 書くと reduce が予測(`key_effect`)を消し、BUG-233 の保持(ADR-292 P、`key_effect_open_hold`)が次の打鍵で外れ、`KEY_EFFECT_SETTLE_MS` の柵も消える。さらに `last_intent = Some(true)` が drift correction の根拠になり、ひらがなキーが IME を開かない構成(GJI のカスタムに行が無い・ATOK 等)の読める窓で、閉の観測に対して awase が `SetOpen(true)` を書く(「awase から余分なキーを足さない」に反する)。
- 予測表に行が無い(予測なし・効果なし・IME が GJI でも同定済みの MS-IME 本体でもない・キーマップが読めない)ときも、**開・ひらがなとみなして**(所有者の決定)表の行と同じ形の予測(`recovery_key::assumed_hiragana_prediction`)を入れ、開の予測と同じ後処理(GjiFsm の開き直し・key_effect_open_hold の武装・Engine の再評価)を通してから、内側の回復(持ち越し状態の解除。belief は書かない)を行う。
- 表に行があり、それが開・かなを示すなら表の予測のまま内側の回復も行う。開・かな以外(ATOK 型のトグルで英数へ等)を示すなら表に従い、回復しない(`hiragana_key_recovery`)。**入力モードの値を持たず開閉だけを示す行も「開・かな以外」として表に従い、回復しない**(F2 で入力モードが分からない行)。
- 自動リピートは無視する。修飾の扱いは予測と同じ(ADR-281。GJI/Mozc 系の Ctrl・Shift・Alt 付きと MS-IME 本体の Ctrl 付きは素のキーとみなす)。
- 入力中でも内側の回復は行う(IME へ何も足さない)。
- この打鍵自身の予測が直前に武装した key_effect_open_hold(BUG-233 の保護)は解かない(持ち越しではない。古い保持があれば、この打鍵自身がその保持に入っている)。
- **推測が外れたとき**: 読める窓では後の観測(idle-conv-check・mozc-shm・直接観測)が直す。読めない窓では次の明示操作まで残る(Engine は NICOLA のかなを送り、IME が英数ならリテラルになる)。
- 取り下げた `024ca336`(素通しのモードキー全般でトグルを手放す、`6b1e91b8` で revert)との違い: 対象はひらがなキーだけで、表が開・かな以外を示すときは手放さない(`ro` が出た GJI の MS-IME プリセットの無変換は対象外)。

### 決定4: awase が持つ回復キー

- 対象: エンジン ON キー、`keys.ime_on` の**修飾(Ctrl・Shift・Alt)付き**のコンボ、トレイの「状態をリセット」。どれも内側の回復を必ず行い、入力中でなければ(または続けて 2 回目なら)IME への書き込み(開+ひらがな)も行う。トレイの「状態をリセット」は入力中でも書く(決定8)。
- `keys.ime_toggle` は冪等でないので対象外。
- `keys.ime_on` を修飾なしの物理キー単独(変換など)に割り当てた場合は**回復キーにしない**(所有者の決定 U3、現状どおり): 親指キーの単独タップは日常の打鍵で頻繁に起き、エンジン活性中は FSM の KeyUp で解決する(ADR-192 決定3b・ADR-206)。ADR-206 決定5 は単独タップの開で GJI が閉→開で保持した英数を守る(`gji_retains_tracked_eisu`、BUG-159)。
- エンジン ON キーは、エンジンが enabled かつ active のときも照合する(belief と実 IME がずれて active に見える場合に回復する)。ただしエンジン活性中の修飾なし親指キーは従来どおり照合しない(同時打鍵へ渡す)、同じコンボが `keys.engine_off` にもあるなら enabled かつ active では従来どおり EngineOff を優先する。**エンジン ON キーの決定は常に消費**にする(`keys.ime_on` のコンボと揃える。以前は `user_enabled` が既に真だと素通しでアプリにも届いた)。
- `keys.ime_on` の修飾付きコンボは `user_enabled` も ON にする(決定1(d))。
- `force_enable_and_activate`(エンジン ON キー・`ForceEngineOn`)と修飾付きの `keys.ime_on` は、遷移の有無に関わらず `SetOpen{true}` を必ず 1 つ含める。入力中は殻が取り除く(`Decision::remove_ime_set_open`)。
- **自動リピートの Down は消費だけ**(PR #965 レビュー 3): 開の指令も `user_enabled` の変更も作らない。殻の入力中の止め(`recovery_key_of` はリピートで `None`)を素通りして IME へ書かないため。回復は最初の Down が行う。
- 新しい actuation の order の起案入口は足さない(開は Engine の `SetOpen` を既存の `kp_stage_post_decision` → executor → `dispatch_set_open` で送る。fix-requires-evidence の「IME actuation 合流点」の 3 点は既存の入口が満たす)。

### 決定4′: 閉の GJI が英数を保持する組では入力モードを上書きしない(段階2 まで)

GJI は閉→開で変換モードを保持する(BUG-159)。回復の前に belief が閉で、awase が英数を追跡している GJI(`gji_retains_tracked_eisu`)では、開けても英数のままで、閉の IME へはひらがなキーを送らない(決定2b)。ここで belief をかなへ上書きすると NICOLA のかながリテラルで出る(develop では英数のまま正しく動いていた場面の退行、PR #965 レビュー 5)。U3 の理由(BUG-159)は修飾付きのコンボにもかかるので、段階2(開の後にひらがなを書く順序づけ)までは**この組だけ**開は書くが入力モードは上書きしない(`recovery_key::overwrites_input_mode`)。

### 決定5: テストで固定する

- 性質テスト(proptest、`crates/awase-windows/src/state/recovery_key_tests.rs::one_recovery_key_press_recovers`): 到達しうる状態の組(旧 belief の明示の開閉・Z の明示の英数・旧の入力モードの観測・入力中の段階・半角英数のトグル〈手動/言語検出〉・戻り待ち・`user_enabled`・入力中の証拠・続けて 2 回目か・閉の GJI の英数の保持)× 4 つのトリガーで、1 回押すと (b)(c)(d) と Engine の活性がそろい、入力中かもしれない 1 回目なら IME への書き込みの指令(`SetOpen`)が出ず、続けて 2 回目は出て、ひらがなキーは常に出ないこと。殻と同じ順で Linux の部分(核・`apply_recovery_inner`・Engine)を呼ぶ。
- 回帰テスト(同じファイル): `report_01m69dke_engine_on_key_with_eisu_belief_recovers`・`issue_949_z_explicit_eisu_recovers_with_ime_on_combo`・`report_01m48baf_hiragana_key_without_table_row_recovers`・`report_01m5zzy7_tray_reset_during_toggle_recovers`、`second_consecutive_recovery_key_writes_while_composing`(決定6)、`hiragana_key_recovery_keeps_prediction_and_writes_no_intent`(レビュー 1・2、U2)、`closed_gji_with_tracked_eisu_keeps_mode_on_ime_on_combo`(決定4′)。
- 核の単体テスト(`recovery_key.rs`)、Engine の単体テスト(`src/engine/tests.rs` の「ADR-294: 回復キー」、自動リピート〈レビュー 3〉を含む)、`HalfWidthAlnumState::clear_for_recovery`、`platform_state.rs::adr294_recovery_belief_drops_a_closed_intent_store_row_and_keeps_an_open_one`、`sync_actuation.rs::dispatch_writes_recovery_open_even_when_applied_matches_in_tsf_native`(U1)。
- 配線の走査(`tests/architecture_guard.rs::adr294_recovery_repeat_is_cut_on_every_path`): `deliver_key_event` の 5 つの早期 return の `note_key_outside_engine`、`ir_notify_focus_changed` の `reset_on_focus_change`、`kp_run_inner` の窓つきの `note_key_down`、トレイの `note_tray_reset`。
- 決定表の golden(`tests/golden/actuation_decision_table.txt`)は `AssumedReason::RecoveryKey` の分だけ行が増えた(入力空間 528 → 576。決定は既存の `AssumedRomaji` の行と同じ)。
- e2e(`tools/e2e/ime_key_matrix/`・`e2e-ime.yml`)の「ずれを起こしてから回復キー → NICOLA の文字が出る」は段階2(下記)。

### 決定6: 続けて 2 回押したら入力中でも書く(所有者の決定 U4(a))

入力中の段階の追跡(`Typing`・`Indeterminate`)が古いまま残ると、何度押しても IME へ書けない(PR #965 レビュー 6)。awase が持つ回復キーを**続けて 2 回押したら、2 回目は入力中とみなされていても IME へ書く**(開+ひらがな)。

- 「続けて」は、間に他のキーの押下が無く、**直前の回復キーと同じ窓で押した**こと(`recovery_key::RecoveryRepeat`・`RepeatWindow`)。窓は回復キーを押した時点の前面の窓(`ForegroundScope::hwnd`)で比べる。**時間の上限は設けない**: 実測が無く、既存の tuning 定数に「回復キーの 2 回の間隔」の意味を持つものが無いため(`.claude/rules/tuning-constants.md`)。
- 自動リピートは 2 回目に数えない。修飾キー単独の押下(Ctrl・Shift の押し直し)は他のキーに数えない(コンボを 2 回押すときに押し直すため)。
- 回復キーの種類が違っても(1 回目エンジン ON キー、2 回目 Ctrl+変換)同じ窓なら続けて押したとみなす。
- トレイの「状態をリセット」の計画は「続けて」を使わない(1 回で必ず書く、決定8)。追跡には記録する: **トレイはトレイ同士で、同じ対象の窓(メニューを開く前のフォーカスの窓、`tray::menu_target_hwnd`)のときだけ続きとみなす**。キーの窓(前面の窓)とトレイの窓(フォーカスの子窓)は取り方が違うので、キー↔トレイは続きにしない(PR #965 の 3 回目のレビュー)。
- 物理のひらがなキーは awase から IME へ書かないので対象外(押すと他のキーとして続きを切る)。
- **窓の切り替えで続きを切る**: 回復キーを押した窓が直前と違えば切る(同じプロセスの別の窓・タブ〈Chrome の別の窓、Office の別の文書、Windows Terminal のタブ等〉でも切れる。PR #965 の 3 回目のレビュー)。加えて `ir_notify_focus_changed`(**別のプロセスへの切り替えでだけ呼ばれる**: `ir_stage_focus` の `focus_changed` は `process_changed`)でも `RecoveryRepeat::reset_on_focus_change` で切る(保険)。
- エンジンの打鍵処理(`kp_run_inner`)より前に返るキーの押下(NonText の窓・`[[keymap]]` に一致したキー・`[[post_bypass]]` のキー・入れ子の再注入、`message_handlers.rs::deliver_key_event`)も、他のキーとして続きを切る(`RecoveryRepeat::note_other_key_down`。自動リピート・修飾キー単独は数えない)。

### 決定7: IME へ書き込んだら、旧・Z の両方の追跡の段階を消す(所有者の決定)

回復キーで IME へ書き込んだとき(入力中でない 1 回目・続けて 2 回目・トレイ)は、旧の belief(`ImeModel::key_track`)と候補 Z の
スコープの行の両方の追跡の段階(`KeyTrack::stage`: `Typing`・変換系・`Indeterminate`)を `None` に消す。段階は belief が開である
前提で進むので、実際には入力が終わっていても(マウスでの確定・Tab 等)入力中のまま残ることがある。残ると、回復キーの 1 回目が
書かない、ADR-295(PR #967。入力中は IMM 系の閉の読みを保留する)が閉の読みを保留し続ける、の 2 つが起きる。

- 消し方は belief の規律に従い、既存の `UserImeSetIntent{Command}` の reduce を使う(旧の reduce は `key_track.stage = None`、
  Z の写像は `track.stage = None`)。回復で IME へ書くときは開の明示意図を必ず書く(`recovery_key::writes_open_intent`)。
- 入力中とみなして書かなかった 1 回目では消さない(旧・Z とも既に開で入力中の段階を追跡していれば、開の明示意図を書かない)。
- 物理のひらがなキーは書き込まないので対象外(段階は既存の予測の規則のまま)。
- **ADR-295 はこの性質(回復キーで IME へ書けば段階が消える)に頼る**。

### 決定8: トレイの「状態をリセット」は最後の手段(所有者の決定)

所有者の要求: 「タスクトレイから状態をリセットしたら、どんな状態からでも必ずモード固着から脱却する」。
今の約束: 控えた窓があり、前面に戻せれば 1 回で戻る(控えた窓を前面に戻してから belief・`SetOpen` を書く、下記)。控えた窓が無い・
前面に戻せない(期限を含む)ときは belief を書かず、バルーンで「入力していたウィンドウをクリックしてから押し直す」よう伝える
(**窓を選び直して押し直せば必ず戻る**)。

- **入力中の判定で書き込みを止めない**: 常に IME へ書き込み、旧・Z の段階を消す(決定7)。続けて押したかの数(決定6)は使わない
  (1 回で書く)。本当に入力中かもしれない(決定2 の証拠)ときは、**未確定の文字を取り消してから**リセットする
  (`cancel_ime_composition`、panic_reset と同じ。打ちかけの文字は消えてよい、と所有者が決めた)。`recovery_key::plan_recovery` の
  `cancel_composition`。
- **宛先はメニューを開く前に控えた窓**(`tray::menu_target_hwnd`。`recovery_key::reset_target` の `ResetTarget::Window`):
  トレイの操作中の前面はトレイ自身かメニューの一時ウィンドウなので、前面を宛先にする panic_reset の書き込み
  (`cancel_ime_composition` の `GetGUIThreadInfo(0)`、`set_ime_open_cross_process_async`)は使わない(PR #965 の 4 回目のレビュー。
  `MENU_TARGET_HWND` の doc の 2026-07-24 の実機の事故と同じ)。読める窓か読めない窓かも、今のフォーカスではなく控えた窓の種類で
  決める(`FocusTracker::profile_for_hwnd`: 静的な分類 + 実測学習の降格)。
- **控えた窓が無いとき**(メニューを開く前の `get_gui_thread_info_with_timeout(150ms)` がフォーカスの窓を返さなかった、`tray.rs`):
  他のトレイのコマンドのように前面(`GetForegroundWindow`)で代えると、それはトレイ自身なので書き込みがトレイへ行く。状態をリセット
  では代えず(`ResetTarget::Nothing`)、内側の回復と後始末(修飾キー等)だけを行い、IME へは何も書かない(Engine の `SetOpen` も積まない)。
  利用者にはバルーンで「対象のウィンドウが分からなかったため IME の状態は変えていない。入力していたウィンドウをクリックしてから
  トレイの「状態をリセット」を」と伝える(PR #965 の 5 回目のレビュー)。
- **控えた窓を前面に戻してから書く**(所有者の決定 2026-12-01、PR #968 の 3 回目のレビュー。ADR-294 段階2 の項目を前倒し。
  トレイのリセットと再起動の両方。`tray_recovery::plan_tray_write`・`PendingTrayWrite`、殻 `runtime/recovery_key.rs`):
  1. まず同期の後始末(Caps Lock・修飾キー・ラッチ・柵・控えた窓への IMM の書き込み)と、内側の回復のうちスコープに依らない部分
     (保持の解除・`user_enabled`〈`EnableForRecovery` は IME へ書かない〉)を行う。belief はここでは書かない。
  2. 今のスコープ(belief の行。`CurrentFocus` の根とプロセス、`ScopeRoot`)が既に控えた窓(トップレベル `GetAncestor(GA_ROOT)` が
     同じ)なら、すぐ書く(`WriteNow`)。そうでなければ `SetForegroundWindow(控えた窓の根)` で前面に戻す(`BringToFront`。トレイの
     メニューの後は awase が前面のプロセスなので許される)。
  3. 待ちは refresh の完了(`run_ime_refresh`・`run_ime_refresh_with_prefetched` の後、フォーカスの追跡がスコープを確立した後)を
     契機にし、スコープが控えた窓になったら書く(`PendingStep::Write`)。awase 自身の窓・別の窓のままなら待つ。
  4. 書くのは `tray_reset_write` の 1 か所だけ: belief の明示操作(旧・Z とも開・かな、段階を消す、決定7)と、読めない窓での Engine の
     `SetOpen(true)`(届く先の前面が控えた窓になっている)。
  5. `SetForegroundWindow` が断られた・期限のときは諦める(`GiveUp`): belief と `SetOpen` は書かない。読めない窓では「対象の
     ウィンドウが前面に無いため IME は開いていない。入力していたウィンドウをクリックしてから押し直す」のバルーンを出す。読める窓は
     IMM で控えた窓の IME を書き終えているので出さない(belief は戻った窓の観測が直す)。
  - **期限**: 一発タイマー `TIMER_TRAY_RESET_FOREGROUND`、期間は既存の `tuning::FOCUS_SWITCH_HOLD_MAX_MS`(250ms)を流用する
    (新しい定数・実測は足さない。tuning-constants.md)。理由: この定数の実測(`bcb9e2dd`)は「フォーカス変更の検知から refresh が
    新しい窓を反映するまで」(P99 109ms・最大 228ms)で、待っているものと同じ区間。`SetForegroundWindow` からフォーカス変更の検知
    までの分は含まないので、これを超える窓では諦めてバルーンになる(押し直しで戻る)。
  - **再起動の後の新しいプロセス**も同じ手順を使う(今のスコープが起動時の実際の前面で、控えた窓なら `WriteNow`)。新しいプロセスは
    前面のプロセスが起動したプロセスなので `SetForegroundWindow` が許されうるが、断られたら諦めてバルーン(実機は未確認)。
  - 理由(3 回目のレビュー): belief の書き込み先は WM_COMMAND を処理する時点のスコープ(`apply_recovery_belief` →
    `shadow_model.current_focus()`)、`SetOpen` の届く先は前面(`force_engine_on` → executor → `current_app_profile()`)。実機の
    awase.log では、メニューを開いて約 0.3 秒後にスコープが awase 自身のトレイの窓へ移り(`FocusChange [...] awase_tray_window`。
    トレイの窓は `SetForegroundWindow` され、`win_event_proc` は `#32768` しか除外せず、`classify_focus_probe` も awase 自身の
    プロセスを除外しない)、メニューで選んだ後も数秒間、前面がトレイの窓のまま(`focused_hwnd=… class="awase_tray_window"`)。
    比べる相手だけを右クリックの時点のスコープにした 2 回目の修正では、belief はトレイの窓の行に入り(元の窓へ戻ると HwndCache が
    古い値を戻す)、読めない窓では `SetOpen` がトレイへ行って IME が開かないまま、正直なバルーンも出なかった。
- 書き込みは、読める窓では控えた窓へ閉→開(`set_ime_open_for_target`)とひらがな(`set_ime_mode_for_target`)を直列(同期の
  `SendMessageTimeout`)で書く(前面に戻す前)。読めない窓では、前面に戻した後に Engine の `SetOpen(true)` を executor へ積む(BUG-182
  の経路、押下 ID 付きで回復キーの開として控える = U1 で already-matched を省略しない)。
- **未確定の文字の取り消しは、トレイからは控えた窓に効かない**: `ImmNotifyIME(CPS_CANCEL)` は他のプロセスの HIMC に効かず、
  `WM_IME_CONTROL` に取り消しの命令は無い(既存のクロスプロセスの手段が無い)。読める窓では上の閉→開で、未確定の文字の扱い
  (確定・破棄)を IME に任せる(どちらになるかは IME による、未確認)。確実な取り消しは段階2。
- **panic_reset の後始末を全部含める**: 保留のフラッシュ(`invalidate_engine_context`)、`send_all_modifier_key_ups`・
  `hook::reset_physical_key_state`、`keymap_latch.release_all`、`clear_input_barrier`・`sync_key_gate.clear`、最後の
  `refresh_ime_state_cache`。panic_reset と共通の `Runtime::reset_input_state_head`(前半)・`reset_input_state_tail`(後半)に
  切り出した(panic_reset の呼び出し元・挙動は変えない。未確定の文字の取り消しは panic_reset では常に行う)。
- **belief は ADR-294 の回復で書く**(旧・Z とも明示操作の開・かな、段階を消す)。panic_reset の `apply_panic_reset`(belief を開に戻し
  `applied` を未知にする・PanicReset の force guard)は使わない(二重に書かない): 回復の開は押下 ID 付きで U1 の未知化を受けるので
  `applied` を落とす必要が無く、force guard の 1 サイクルの保護も回復の明示操作の柵(`note_explicit_ime_action`)が代わる。
  最後の手段なので閉の GJI の英数の保持(決定4′)も上書きする。
- **BUG-106(IME がかな入力モード)の検出**: 既存の `[kana-lock]` の検出(`kp_stage_kana_lock_warn` のヒステリシスが警告中)か、OS の
  かな入力ロック(`GetKeyState(VK_KANA)`、`tsf::read_os_kana_lock`)が ON なら、リセットの後に既存の
  `tray::show_kana_lock_help_dialog`(別スレッドのダイアログ)を自動で出す(`recovery_key::kana_input_detected`)。

### 決定9: Ctrl+無変換(`keys.ime_off` の修飾付きコンボ)は閉じる方向の回復キー(所有者の決定 U5、2026-12-01)

所有者の言葉: 「Ctrl+変換は IME ON の既定キー、Ctrl+無変換は IME OFF の既定キーで、両方とも冪等なキー」。以前の Ctrl+無変換 は
`SpecialKeyMatch::ImeOff` → `build_ime_set_open_decision(ctx, false)` で `SetOpen(false)` を出すだけで、(1) TSF ネイティブの窓では
`applied` が閉と一致すると送信を省略しうる(awase が閉と思い込み実 IME が開いているずれが残る。U1 の解禁は開く方向だけだった)、
(2) 追跡の段階・半角英数のトグル・保持を解かない、の 2 つの穴があった。

- **対象**: `keys.ime_off` のうち**修飾(Ctrl・Shift・Alt)付き**のコンボとして設定したもの(既定 Ctrl+無変換、`RecoveryTrigger::ImeOffCombo`・
  `RecoveryKey::ImeOffCombo`)。設定の値で照合する(`Engine::is_modified_ime_off_combo`。開閉の役割由来の一致〈Shift だけを押した親指キーを
  bare とみなす `thumb_open_role_action`〉は含めない)。修飾なしの単独キー(無変換単独など)は ImeOnCombo と同じ理由(ADR-206・BUG-159、U3)で対象外。
- **押したら**: 旧の belief と候補 Z の両方を、明示操作(`UserImeSetIntent{Command}`、`write_set_open_request(false)`)として閉にする。
  reduce が旧・Z の追跡の段階を `None` に消す(決定7 と同じ仕組み。`recovery_key::recovery_writes_intent` は閉じる方向で常に真)。
  この窓に残る開の明示意図(IntentStore)は消す。入力モードは書かない。半角英数のトグル・戻り待ち・言語検出の由来・保持・raw-tsf-literal の
  連続カウントを解く(`recovery_inner`)。**`user_enabled` は変えない**(ON にも OFF にもしない)。ひらがなの書き込み(`recovery_mode_write`)はしない。
- **入力中でも 1 回で IME へ「閉じる」を書く**(`plan_recovery` の `ime_write` が常に真、`cancel_composition` は偽)。ImeOnCombo の入力中の
  書き込みの止め・続けて 2 回目の規則(決定6、U4(a))は掛けない。閉じたときの未確定の文字の扱い(確定・破棄)は IME に任せる。
- **TSF ネイティブの窓でも「閉じる」を省略しない**(U1 の解禁を閉じる方向へ広げる): 殻は押下 ID を書く向きとともに控え
  (`ImeStateHub::mark_recovery_press(press, open)`)、`dispatch_set_open` はその押下のその向きだけ `applied` を未知にする
  (`take_recovery_press`)。WT × GJI で「@」が出るおそれは閉じる方向でも未確認で、所有者が容認する(開く方向と同じ)。
- Engine の修飾付きの `keys.ime_off` の決定は、既存の経路で `SetOpen{false}` を必ず含む(閉の仮の文脈では状態が `NotRomajiInput` に
  ならないので、`ime_set_open_effects` は遷移の有無に関わらず出す。開く方向の保険のようなコードは足していない)。押下 ID が載る。
- **自動リピートの Down は消費だけ**(物理のひらがなキーと同様、`SetOpen` を足さない)。
- **続けて押したかの追跡(決定6)には数えない**: 閉じる方向は常に書くので不要。他のキーとして続きを切る(`RecoveryTrigger::counts_for_repeat`)。
- 新しい actuation の order の起案入口は足さない(閉は Engine の `SetOpen{false}` を既存の `kp_stage_post_decision` → executor →
  `dispatch_set_open` で押下 ID 付きで送る)。
- ADR-295(入力中の閉の保留)は IMM 系の観測の閉だけが対象で、明示操作の閉は今までどおりすぐ効く(この追補でも変えない)。
- **Ctrl+変換(ImeOnCombo)は変えない**: 閉じていた GJI が英数を覚えていた場合は、開くだけで英数のまま(決定4′)。所有者が確認した
  (2026-12-01: 「Ctrl+変換は開くだけ、英数は英数のまま」)。
- テスト: 性質テスト `recovery_key_tests.rs::one_recovery_key_press_recovers` に `ImeOffCombo` を加えた(押した後は旧・Z とも閉、段階 None、
  持ち越し状態の解除、`user_enabled` は変わらず、入力中でも書き込みの指令〈`SetOpen{false}`〉あり)。回帰テスト
  `ime_off_combo_writes_once_even_while_composing`・`ime_off_combo_clears_toggle_and_stage_and_keeps_user_enabled`・
  `bare_ime_off_and_auto_repeat_are_not_close_recovery_keys`・`ime_off_combo_cuts_the_consecutive_chain`・
  `platform_state.rs::adr294_close_recovery_drops_an_open_intent_store_row`(窓に残った開の明示意図〈IntentStore〉を消し `effective_open()` が偽になる)、
  `sync_actuation.rs::dispatch_writes_recovery_close_even_when_applied_matches_in_tsf_native`(awase が閉と思い込み実 IME が開いている
  TSF ネイティブの窓で applied=閉 のとき、閉が省略されずに送られる)、Engine の `modified_ime_off_combo_is_a_close_recovery_key_and_keeps_user_enabled`・
  `ime_off_combo_emits_set_open_false_even_when_belief_is_closed`(振る舞いの固定)、核の `close_recovery_always_writes_the_intent`・
  `ime_off_combo_closes_and_does_not_count_for_repeat`。
- 既知の限界: 回復の押下を控える欄(`ImeStateHub::recovery_press`)は 1 つだけ。控えた押下の `SetOpen` が `dispatch_set_open` に届く前に
  別の回復キーを押すと前の控えが上書きされ、前の押下の書き込みは TsfNative で従来どおり already-matched の省略を受けうる(PR #969 のレビュー)。
- 未確認(実機): WT × GJI × PSReadLine で閉じる方向の省略しない書き込みが「@」を出すか。入力中に閉じたとき、GJI・MS-IME が未確定の文字を
  確定するか破棄するか。

## 実装(段階1)

- 核(awase-ime-core、純粋): `state/recovery_key.rs`(`RecoveryTrigger`・`CompositionEvidence`・`plan_recovery`・`RecoveryRepeat`・`press_unknowns_applied`・`overwrites_input_mode`・`hiragana_key_recovery`・`assumed_hiragana_prediction`・`plan_mode_write`・`RECOVERED_MODE`)。
- belief: `InputModeApplyStrategy::RecoveryKey` と `AssumedReason::RecoveryKey` を足した。旧の reduce は入力モードを書き、追跡の変換モードをひらがな(C19)へ揃える(段階は変えない)。Z は `scope_event_of` で入力モードの明示操作(追跡の変換モードも C19)として受ける(BUG-231 の「Z に届かない」穴を作らない)。開は `write_set_open_request`(`UserImeSetIntent{Command}`、IntentStore には記録しない)。ただし旧・Z とも既に開で入力中の段階を追跡しているときは書かない(`UserImeSetIntent` は段階を消す)。この窓に残る閉の明示意図(IntentStore)は消す。`ImeStateHub::apply_recovery_belief`(awase が持つキーだけ)。
- 持ち越し状態: `HalfWidthAlnumState::clear_for_recovery`、`PlatformState::apply_recovery_inner`(ひらがなキーは belief を書かない)。殻 `runtime/recovery_key.rs::recovery_inner` が保持(`ReleaseReason::RecoveryKey` を足した)と raw-tsf-literal の連続カウント、`user_enabled`(`EngineCommand::EnableForRecovery`: `SetOpen` を出さない)を解く。
- Engine(ルート `awase`): `Engine::recovery_key_of`(`on_input` の前に照合)、`RecoveryKey`、`Decision::remove_ime_set_open`、`EngineCommand::EnableForRecovery`、上記の照合・`SetOpen`・消費・自動リピートの変更。
- 殻: `key_pipeline.rs::kp_run_inner`(`RecoveryRepeat::note_key_down` → `kp_recovery_key_gate`〈入力中なら `SetOpen` を取り除く、書くなら押下 ID を控える〉→ `kp_stage_post_decision` → `kp_recovery_key_after_decision`)、ひらがなキーは `kp_stage_key_effect_track`/`kp_predict_key_effect`(表に行が無ければ `ImeStateHub::assumed_hiragana_prediction_events` を表の予測の代わりに同じ後処理へ通す)、トレイは `message_handlers.rs` の `TrayCommand::ResetState`(単一の入口 `Runtime::reset_all_for_recovery` → `recovery_tray_plan` → `recovery_from_tray`。決定8)。トレイはメニューの操作中に前面の窓が定まらないので、ひらがなキー・捕獲した窓への IMC の書き込みは使わない(対象の窓へ IMM で書く既存の書き込みだけ)。
- `kp_stage_post_decision` の「既定の Ctrl+変換 の一致だけで IMC リセット」は撤去し、回復キーの書き込み(`recovery_mode_write`)へ移した。

## 既知の限界(段階1)

- **入力中の判定の取りこぼし**(PR #965 レビュー 7): belief が閉で実 IME が開・入力中のとき、Engine は非活性で打鍵の追跡(段階)が進まないので、追跡の段階は入力中を示さない。観測の composing(composition window の可視)・GJI の候補窓・直近の GJI の書き込みが拾えなければ入力中と判定されず、IME へ書く(開の書き込みは開の IME には冪等だが、IMC のひらがなの書き込み・ひらがなキーは入力中の文字に効きうる。ひらがなキーは回復の前に belief が開のときだけなので、この場面では送らない)。
- **ひらがなキーの送信が開の書き込みより先に出る**(PR #965 レビュー 8): `recovery_mode_write` は打鍵の処理の中で同期にひらがなキーを送り、Engine の `SetOpen` は後で executor が送る。条件の「回復の前に belief が開」は belief なので、belief が開・実 IME が閉のずれでは、閉の IME にひらがなキーが先に届きうる(BUG-15 追補7 の同族のハザード)。順序づけは段階2。
- 閉の GJI が英数を保持する組では入力モードを戻さない(決定4′)。この組の実 IME をかなにするのは段階2。
- 回復キーの「続けて」(決定6)は、マウスのクリックでは切れない(awase はマウスを見ていない)。前面の窓(トップレベル)が同じなら、
  同じ窓の中のタブ(Chrome・Windows Terminal)・子窓・欄の間をマウスで移っても続きのまま(窓の比較は前面の窓の hwnd で、タブ・子窓は
  見ない)。

- **トレイのリセットでも、読めない窓(Chrome・Windows Terminal など IMM が効かない窓)では入力モードが戻らないことがある**:
  開は Engine の `SetOpen` で書けるが、ひらがなへの書き込み(OFF→ON→ひらがな・IMM の書き込み)は IMM 経由なので効かない。
- **BUG-106 の検出の取りこぼし**: GJI のかな入力化など、ヒステリシスの警告も OS のかな入力ロックも立たない形では案内を出さない。
- **トレイのメニューを開くと、スコープが awase 自身のトレイの窓へ移る**(既存の挙動、PR #968 の再レビューで実機のログから判明):
  トレイのリセットは控えた窓を前面に戻してから書くので影響を受けないが、他のトレイのコマンドの後にスコープがトレイの窓に残ることは
  直していない(段階2)。
- **トレイのリセットで前面に戻せないとき**(`SetForegroundWindow` が断られた・期限 250ms を超えた): 読めない窓では IME の開を控えた
  窓へ届ける手段が無く、書かずにバルーンで押し直しを促す。

## 実装(段階2 の一部: トレイの再起動の後始末、PR #968)

所有者の決定(2026-12-01): トレイの「再起動」「管理者として再起動」でも、トレイの「状態をリセット」と同じ後始末をする。元の起動の
引数(設定ファイルのパス・`--debug` 等)を引き継ぐ。

- 判断の核(純粋、Linux で単体テスト): `crates/awase-windows/src/tray_recovery.rs`(`restart_args`・`restart_parameters`・
  `parse_startup_recovery`・`restart_recovery_target`・`ScopeRoot`・`plan_tray_write`・`PendingTrayWrite`)、`crates/awase-windows/src/cli_args.rs`(値を持つオプションの
  区別 `option_value_count`・`config_path_arg`・`strip_restart_group`・Windows の引用 `quote_windows_arg`・`windows_command_line`)。
- **古いプロセス**(`tray::restart_self`・`restart_as_admin`): 元の起動の引数(前の再起動の組と `--exit-after` を除く)の末尾に
  `--restarted-from-tray <HWND> <PID>` を足して渡す。HWND はメニューを開く前に控えた窓(`tray::menu_target_hwnd()`)、PID はその窓の
  プロセス(`GetWindowThreadProcessId`)、無ければ `0 0`(値は必ず付ける)。「管理者として再起動」は `ShellExecuteW` の `lpParameters`
  に Windows の引用規則で引用した 1 本の文字列を渡し、作業ディレクトリ(`lpDirectory`)も今のものを渡す(昇格したプロセスの既定は
  System32 になりうるので、相対パスの設定ファイルのため)。**起動に成功した後・終了の直前**に `send_all_modifier_key_ups()` で押し
  っぱなしの修飾キーを離す(SendInput は同期)。UAC のキャンセル(`ShellExecuteW` が 32 以下)では古いプロセスが続くので離さない。
  awase 内部の状態は終了で消えるので扱わない。IME の書き込みは非同期なので古いプロセスでは行わない。
- **新しいプロセス**(`app/bootstrap.rs::run_all`): 引数があるときだけ、フックを入れた後・`run_message_loop` の前に
  `WM_TRAY_RESTART_RECOVERY`(wparam = PID、lparam = 控えた窓)を投函し(失敗はログ)、ループが
  `message_handlers::handle_wm_tray_restart_recovery` で単一の入口 `Runtime::reset_all_for_recovery` を呼ぶ(Caps Lock の解除・
  IME を開・かな・エンジンを ON)。普通の起動(ログイン時の自動起動など、引数なし)では IME の状態を変えない。
- **宛先の窓**: 古いプロセスが控えた窓。起動の時点の前面では代えない(トレイのメニューの後の前面はトレイ自身か、古いプロセスの終了で
  OS が選んだ窓)。`IsWindow` が偽・その窓のプロセスが渡された PID と違う(UAC で数分待つ間に窓が閉じ、ハンドルが使い回されうる)・
  `0` なら宛先なし = 決定8 の「控えた窓が無いとき」。新しいプロセスのスコープ(起動時の前面)と控えた窓が違えば、決定8 と同じく
  控えた窓を前面に戻してから書く(断られたらバルーン)。
- **Caps Lock の解除**は `reset_all_for_recovery` の中で 2 つの入口が共有する(以前は `handle_wm_command` の分岐の中にあり、
  再起動の経路では解除されなかった。PR #968 のレビュー)。
- **`cli_arg_config_path` の不具合**(PR #968 のレビュー): 以前は `--` で始まる引数の次を必ず値として読み飛ばしたので、
  `awase --debug config.toml` で設定ファイルのパスが失われた。値を持つオプション(`--exit-after` 1・`--restarted-from-tray` 2)と
  持たないオプション(`--debug`・未知)を区別する。デバッグ用の `--exit-after` は再起動で引き継がない(再起動のたびに効くのは
  意図に反する)。
- 配線は `tests/architecture_guard.rs::adr294_tray_restart_hands_off_reset_to_the_new_process`・
  `adr294_tray_reset_writes_belief_only_after_the_target_is_in_front` が固定する(belief と `SetOpen` は `tray_reset_write` の
  1 か所だけで、そこへ来るのは今のスコープが控えた窓のときか、待ちの状態機械の `Write` だけ)。
- 未確認(実機): 新しいプロセスで控えた窓の IME が開・かなになるか。lpParameters の引数が UAC を経て届くか。「管理者として再起動」
  (`runas`)で `lpDirectory` が効き、相対パスの設定ファイルが読めるか。管理者になった新しいプロセスから通常権限の控えた窓へ IMM の
  書き込みが届くか(高→低の向き)。トレイのリセットで控えた窓が前面に戻り、250ms 以内にスコープがその窓になるか(ログの
  `[recovery-key] tray-reset: 宛先=… 今のスコープ=… → BringToFront` の後の `スコープが控えた窓になった` / `前面に戻せなかった`)。
  再起動の後の新しいプロセスで `SetForegroundWindow` が許されるか。

## 段階2(残りの作業)

- 閉だった IME へのひらがなの書き込み: 開の書き込みの完了の後にひらがなキーを送る順序づけ(既知の限界の 2 つ目も同時に直る)を、CI で閉の状態のひらがなキーの効果を測ってから入れる。入ったら決定4′ を外す。
- トレイの「状態をリセット」で、控えた窓の未確定の文字を確実に取り消す手段(今は閉→開で IME に任せる)。
- トレイのメニューの間にスコープが awase 自身のトレイの窓へ移ること(`win_event_proc`・`classify_focus_probe` が awase 自身の窓を
  除外しない)を直す(トレイのリセットは前面に戻してから書くので影響を受けない。他のコマンドの後の残り)。
- トレイの「状態をリセット」で、IMM が効かない窓(Chrome・Windows Terminal 等)をひらがなに戻す仕組み: 前面に戻す部分は PR #968 で
  入った。前面に戻した後に窓に合った経路(IME 自身のキー等)でひらがなを書き、読める窓では効いたかを確かめる(別の PR)。
- e2e: `tools/e2e/ime_key_matrix/` に「半角英数(または英数の belief)にずらしてから回復キー → NICOLA の文字が出る」を `expect='observe'`(`until=` 付き)で足す(エンジン ON キー・Ctrl+変換・ひらがなキー × GJI・MS-IME × 読める窓・実 Chrome)。今回は足していない(擬似窓の上でずれを作る手順と、awase の本体の入りの組み立てが段階1の範囲を超えるため)。
- 回復キーの開の TsfNative での解禁(U1)で「@」の害が出るかの実機確認(WT × GJI × PSReadLine。所有者は退行を容認済み)。

## 所有者の決定(旧「未決」)

- **U1**(2026-12-01): 回復キーの「開」の方向だけ、TSF ネイティブの窓でも already-matched の省略をしない(先に解禁)。それ以外の打鍵は ADR-208 L3' の A/B を待つ。「@」の害が回復キーで出るかは未確認。所有者が容認(Windows Terminal × GJI で「@」が出るおそれ〈ADR-208 L3'、実機の A/B は未実施〉の退行を容認する)。→ 決定2。
- **U2**(2026-12-01): 物理のひらがなキーでは `user_enabled` を ON に戻さない。`user_enabled` を ON にするのは awase が持つ回復キーだけ。→ 決定1(d)・決定3。
- **U3**(2026-12-01): 修飾なしの `keys.ime_on` は回復キーにしない(現状どおり)。→ 決定4。
- **U5**(2026-12-01): Ctrl+無変換(`keys.ime_off` の修飾付きコンボ)を閉じる方向の回復キーにする。入力中でも 1 回で書く、TSF ネイティブでも
  省略しない(「@」のおそれは容認)、`user_enabled` は変えない、修飾なしは対象外。Ctrl+変換は開くだけで英数は英数のまま(決定4′)。→ 決定9。
- **U4**(2026-12-01): (a) 続けて 2 回押したら入力中でも書く。他の選択肢は (b) 段階の古さ(最後の打鍵からの経過)で入力中の判定から外す、(c) 現状のまま、だった。→ 決定6。

## 未決(決定9 の実装で生じた点)

- 閉じる方向の回復キーを、続けて押したかの追跡(決定6)で「他のキー」として扱い、続きを切るようにした(Ctrl+変換 → Ctrl+無変換 → Ctrl+変換 の
  3 回目は 1 回目)。閉じた後は段階が消え実 IME も閉じるので、3 回目は入力中とみなされにくく実害は小さいと見たが、所有者の確認を待つ。
- 開閉の役割由来の一致(エンジン非活性で Shift だけを押した親指キー。`is_bare_thumb` は Shift を修飾に数えない)は、開く方向では
  従来どおり `ImeOnCombo` に数えられる(`has_combo_modifier` が Shift を見る。コードを読んだ推測で、テストでは確かめていない)。閉じる方向は設定の値で照合するので数えない。開く方向もそろえるかは未決(この PR では変えない)。

## 関連

- [ADR-282](282-per-scope-latched-ime-belief-zero-base.md) §4.4(明示操作は常に覆す、O3)、[ADR-291](291-mozc-shm-push-notify-and-engine-recheck.md) D1′(Z に届かない手放し)、[ADR-245](245-half-width-alnum-restore-on-return.md)(戻り待ち)、[ADR-244](244-bug186-msime-chrome-persistent-toggle-follow.md)、[ADR-206](206-thumb-solo-tap-follows-role-suppress-and-inject.md)、[ADR-208](208-absolute-ime-keys-must-not-be-elided-on-stale-applied-in-blind-windows.md)(押下 ID)、[ADR-119](119-injected-and-relay-key-consumption-invariant.md)/[ADR-241](241-keystroke-to-actuation-replay.md)(合流点)、[ADR-292](292-key-effect-prediction-vs-observation-priority.md)(BUG-233 の保持)。
- [BUG-222](../known-bugs/BUG-222.md)、[BUG-231](../known-bugs/BUG-231.md)。
