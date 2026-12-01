---
id: ADR-294
title: |-
  回復キーの約束: 冪等なキー(エンジン ON キー・Ctrl+変換 等・トレイの「状態をリセット」・物理のひらがなキー)を押せば、モードずれから必ず回復する。内側の回復(belief・持ち越し状態・user_enabled)はいつでも、IME への書き込みは入力中でないときだけ
summary: |-
  所有者の目標(2026-12-01): 「モードずれがたとえ起きても、冪等なキー(ひらがな、Ctrl+変換など)を押せば必ず回復するようにしたい。
  ただ、変換中・入力中に変な動作になるのは避けたい」。報告 01M69DKE(英数の belief のままエンジン ON キーを 2 回押しても何も変わらない)、
  01M5ZZY7(リセットで戻るときと戻らないとき)、01M48BAF(表に行の無いひらがなキー)、#949 型(Z が z-explicit の英数のまま)が対象。
  回復を「内側の回復」(IME に何も送らない。belief を旧・候補 Z とも明示操作として開・かな、半角英数のトグル・戻り待ち・言語検出の由来・
  各種の保持・raw-tsf-literal の連続カウントの解除、user_enabled を ON)と「IME への書き込み」(開・ひらがな。入力中かもしれない証拠が
  1 つでもあれば行わない)に分ける。物理のひらがなキーは IME に素通しし、表に行が無くても開・ひらがなとみなして内側の回復だけを行う。
status: |-
  段階1 実装(PR、2026-12-01): 判断の核 `crates/awase-ime-core/src/state/recovery_key.rs`、内側の回復、ひらがなキー、awase のキーの
  入力中の書き込み止め・ひらがなの書き込みの一般化、Linux の性質テスト・回帰テスト。実機・CI の e2e は未確認。
  段階2(未着手): TSF ネイティブ窓での開の already-matched 省略の扱い(未決 U1)、閉の IME へのひらがなの書き込みの順序、e2e の構成。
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
- 「`applied` の already-matched 省略で送信自体が省かれる」は、押下 ID の付いた打鍵(ADR-208 D1)では `applied` が未知化されるので IMM の効く窓では起きない。**実質 TSF ネイティブの窓(Windows Terminal 等)だけ**、`ENGINE_PRESS_UNKNOWNS_APPLIED_IN_TSF_NATIVE = false`(ADR-208 L3' の実機 A/B 待ち)で今も省かれる。自動リピートの Down は押下 ID が無いので省かれる。
- エンジン ON キーは、エンジンが enabled かつ active のときはそもそも照合されず、アプリへ素通しだった(belief と実 IME がずれて active に見える場合に何もしない)。

## 決定

### 決定1: 回復の約束

回復キーを押したら、次がそろう。

- (a) 実際の IME が開・ひらがな(入力中でないとき。awase が持つキーは awase が書く。ひらがなキーは IME 自身が処理する)。
- (b) 旧の belief(`ImeModel`)と候補 Z(`belief_v2`、`scope_belief.rs`)の両方が、明示操作として開・かな。
- (c) 半角英数のトグル・戻り待ち(ADR-245)・言語検出の由来(ADR-263)・各種の保持(focus_switch_hold・key_effect_open_hold・resume_hold)・raw-tsf-literal の連続カウントが解ける。
- (d) `user_enabled` が ON。

### 決定2: 回復を 2 つに分ける

- **内側の回復**(belief・持ち越し状態・`user_enabled`): IME に何も送らない。いつでも行う(入力中も)。
- **IME への書き込み**(開・ひらがな): 入力中・変換中は行わない。入力中の文字があるなら IME は開で、ほぼ必ずかなのモード(GJI の半角英数は組成しない)なので書き込みは要らない。入力中でないときは、開は Engine の `SetOpen`(押下 ID 付き、既存の合流点 `dispatch_set_open`)、ひらがなは窓の種類に合った経路で書く(決定2b)。
- **「入力中かもしれない」証拠が 1 つでもあれば入力中とみなす**(書かない側に倒す): 観測の composing(`ime_composition_active_now`)・旧と Z の追跡の段階(`Typing`・変換系・`Indeterminate`)・GJI の候補窓の可視・直近の GJI の書き込み(既存の `GJI_CONFIRM_WINDOW_MS` = 500ms の窓を流用。新しい定数は足さない)。核は `recovery_key::CompositionEvidence::may_be_composing`。

**決定2b: ひらがなの書き込みの経路**(`recovery_key::plan_mode_write`)。

- IMC の読み書き(NATIVE\|FULLSHAPE\|ROMAN を立て KATAKANA を落とす、Caps Lock OFF): 既存の `kp_reset_to_hiragana_romaji_capsoff` をそのまま使う。以前は既定の Ctrl+変換 の一致だけで呼んでいたのを、回復キー全体(カスタマイズしたコンボを含む)へ広げた。
- IME 自身のひらがなキー(scan 付き VK_DBE_HIRAGANA、`send_ime_mode_key_with_shift_release_prefix`、押下中の Ctrl・Shift を解いて戻す): IMM が効かない窓で効く経路。**回復の前に belief が開で**(閉の IME にひらがなキーを送るとかなロックの同族のハザード、BUG-15 追補7。`kp_restore_kana_from_half_width` と同じ条件)、Win・Alt が押されておらず、そのキーがかなへ SET すると分かるときだけ(MS-IME 本体と同定、または GJI で `hiragana_key_is_set == Some(true)`。ATOK 型のトグル・カスタムで行が無いときは送らない)。

### 決定3: 物理のひらがなキー

- キー自体は今までどおり IME に素通しし、awase から余分なキー・書き込みを足さない(`plan_recovery` の `ime_write` は常に偽)。
- 予測表に行が無い(予測なし・効果なし・IME が GJI でも同定済みの MS-IME 本体でもない・キーマップが読めない)ときも、**開・ひらがなとみなして内側の回復を行う**(所有者の決定)。表の行と同じ形(`apply_key_effect_prediction` と Z の明示操作、`recovery_key::assumed_hiragana_prediction`)で写し、開の予測と同じ後処理(GjiFsm の開き直し・key_effect_open_hold の武装)をする。
- 表に行があり、それが開・かなを示すなら表の予測のまま内側の回復も行う。開・かな以外(ATOK 型のトグルで英数へ等)を示すなら表に従い、回復しない(`hiragana_key_recovery`)。
- 自動リピートは無視する。修飾の扱いは予測と同じ(ADR-281。GJI/Mozc 系の Ctrl・Shift・Alt 付きと MS-IME 本体の Ctrl 付きは素のキーとみなす)。
- 入力中でも内側の回復は行う(IME へ何も足さない)。
- この打鍵自身の予測が直前に武装した key_effect_open_hold(BUG-233 の保護)は解かない(持ち越しではない。古い保持があれば、この打鍵自身がその保持に入っている)。
- **推測が外れたとき**: 読める窓では後の観測(idle-conv-check・mozc-shm・直接観測)が直す。読めない窓では次の明示操作まで残る(Engine は NICOLA のかなを送り、IME が英数ならリテラルになる)。
- 取り下げた `024ca336`(素通しのモードキー全般でトグルを手放す、`6b1e91b8` で revert)との違い: 対象はひらがなキーだけで、表が開・かな以外を示すときは手放さない(`ro` が出た GJI の MS-IME プリセットの無変換は対象外)。

### 決定4: awase が持つ回復キー

- 対象: エンジン ON キー、`keys.ime_on` の**修飾(Ctrl・Shift・Alt)付き**のコンボ、トレイの「状態をリセット」。どれも内側の回復を必ず行い、入力中でなければ IME への書き込み(開+ひらがな)も行う。
- `keys.ime_toggle` は冪等でないので対象外。
- `keys.ime_on` を修飾なしの物理キー単独(変換など)に割り当てた場合は**回復キーにしない**(既存の役割のまま): 親指キーの単独タップは日常の打鍵で頻繁に起き、エンジン活性中は FSM の KeyUp で解決する(ADR-192 決定3b・ADR-206)。ADR-206 決定5 は単独タップの開で GJI が閉→開で保持した英数を守る(`gji_retains_tracked_eisu`、BUG-159)ので、そこで belief を強制的にかなへ戻すと BUG-159 のリテラルを再び作る。
- エンジン ON キーは、エンジンが enabled かつ active のときも照合する(belief と実 IME がずれて active に見える場合に回復する)。ただしエンジン活性中の修飾なし親指キーは従来どおり照合しない(同時打鍵へ渡す)、同じコンボが `keys.engine_off` にもあるなら enabled かつ active では従来どおり EngineOff を優先する。エンジン ON キーの決定は消費にする(`keys.ime_on` のコンボと揃える。以前は `user_enabled` が既に真だと素通しでアプリにも届いた)。
- `keys.ime_on` の修飾付きコンボは `user_enabled` も ON にする(決定1(d))。
- `force_enable_and_activate`(エンジン ON キー・`ForceEngineOn`)と修飾付きの `keys.ime_on` は、遷移の有無に関わらず `SetOpen{true}` を必ず 1 つ含める。入力中は殻が取り除く(`Decision::remove_ime_set_open`)。
- 新しい actuation の order の起案入口は足さない(開は Engine の `SetOpen` を既存の `kp_stage_post_decision` → executor → `dispatch_set_open` で送る。fix-requires-evidence の「IME actuation 合流点」の 3 点は既存の入口が満たす)。

### 決定5: テストで固定する

- 性質テスト(proptest、`crates/awase-windows/src/state/recovery_key_tests.rs::one_recovery_key_press_recovers`): 到達しうる状態の組(旧 belief の明示の開閉・Z の明示の英数・旧の入力モードの観測・入力中の段階・半角英数のトグル〈手動/言語検出〉・戻り待ち・`user_enabled`・入力中の証拠)× 4 つのトリガーから 1 回押すと (b)(c)(d) と Engine の活性がそろい、入力中かもしれないなら IME への書き込みの指令(`SetOpen`)が出ず、ひらがなキーは常に出ないこと。殻と同じ順で Linux の部分(核・`apply_recovery_inner`・Engine)を呼ぶ。
- 回帰テスト(同じファイル): `report_01m69dke_engine_on_key_with_eisu_belief_recovers`・`issue_949_z_explicit_eisu_recovers_with_ime_on_combo`・`report_01m48baf_hiragana_key_without_table_row_recovers`・`report_01m5zzy7_tray_reset_during_toggle_recovers`。
- 核の単体テスト(`recovery_key.rs`)、Engine の単体テスト(`src/engine/tests.rs` の「ADR-294: 回復キー」)、`HalfWidthAlnumState::clear_for_recovery` の単体テスト、`platform_state.rs::adr294_recovery_belief_drops_a_closed_intent_store_row_and_keeps_an_open_one`(閉の明示意図を消し、開の明示意図は残す)。
- 決定表の golden(`tests/golden/actuation_decision_table.txt`)は `AssumedReason::RecoveryKey` の分だけ行が増えた(入力空間 528 → 576。決定は既存の `AssumedRomaji` の行と同じ)。
- e2e(`tools/e2e/ime_key_matrix/`・`e2e-ime.yml`)の「ずれを起こしてから回復キー → NICOLA の文字が出る」は段階2(下記)。

## 実装(段階1)

- 核(awase-ime-core、純粋): `state/recovery_key.rs`(`RecoveryTrigger`・`CompositionEvidence`・`plan_recovery`・`hiragana_key_recovery`・`assumed_hiragana_prediction`・`plan_mode_write`・`RECOVERED_MODE`)。
- belief: `InputModeApplyStrategy::RecoveryKey` と `AssumedReason::RecoveryKey` を足した。旧の reduce は入力モードを書き、追跡の変換モードをひらがな(C19)へ揃える(段階は変えない)。Z は `scope_event_of` で入力モードの明示操作(追跡の変換モードも C19)として受ける(BUG-231 の「Z に届かない」穴を作らない)。開は `write_set_open_request`(`UserImeSetIntent{Command}`、IntentStore には記録しない)。ただし旧・Z とも既に開で入力中の段階を追跡しているときは書かない(`UserImeSetIntent` は段階を消す)。この窓に残る閉の明示意図(IntentStore)は消す。`ImeStateHub::apply_recovery_belief`。
- 持ち越し状態: `HalfWidthAlnumState::clear_for_recovery`(トグル・言語検出の由来・戻り待ちを OS 書き込みなしで解く)、`PlatformState::apply_recovery_inner`。殻 `runtime/recovery_key.rs::recovery_inner` が保持(`ReleaseReason::RecoveryKey` を足した)と raw-tsf-literal の連続カウント、`user_enabled`(`EngineCommand::EnableForRecovery`: `SetOpen` を出さない)を解く。
- Engine(ルート `awase`): `Engine::recovery_key_of`(`on_input` の前に照合)、`RecoveryKey`、`Decision::remove_ime_set_open`、`EngineCommand::EnableForRecovery`、上記の照合・`SetOpen`・消費の変更。
- 殻: `key_pipeline.rs::kp_run_inner`(`kp_recovery_key_gate` → `kp_stage_post_decision` → `kp_recovery_key_after_decision`)、ひらがなキーは `kp_stage_key_effect_track`/`kp_predict_key_effect`(表に行が無ければ `ImeStateHub::assumed_hiragana_prediction_events` を表の予測の代わりに同じ後処理へ通す)、トレイは `message_handlers.rs` の `TrayCommand::ResetState`(`recovery_tray_plan` → 入力中でなければ IMM の書き込み → `recovery_from_tray`)。トレイはメニューの操作中に前面の窓が定まらないので、ひらがなキー・捕獲した窓への IMC の書き込みは使わない(対象の窓へ IMM で書く既存の書き込みだけ)。
- `kp_stage_post_decision` の「既定の Ctrl+変換 の一致だけで IMC リセット」は撤去し、回復キーの書き込み(`recovery_mode_write`)へ移した。

## 段階2(残りの作業)

- 未決 U1 の決定に従う、TSF ネイティブ窓での開の書き込み(`applied` の already-matched 省略をしない)。
- 回復の前に閉だった IME へのひらがなの書き込み: 今はかなロックのハザードを避けて送らない。GJI は閉→開で英数を保持する(BUG-159)ので、閉の GJI × 読めない窓では開いた後も英数のことがある(belief はかな → リテラル)。開の書き込みの完了の後にひらがなキーを送る順序づけを、CI で閉の状態のひらがなキーの効果を測ってから入れる。
- e2e: `tools/e2e/ime_key_matrix/` に「半角英数(または英数の belief)にずらしてから回復キー → NICOLA の文字が出る」を `expect='observe'`(`until=` 付き)で足す(エンジン ON キー・Ctrl+変換・ひらがなキー × GJI・MS-IME × 読める窓・実 Chrome)。今回は足していない(擬似窓の上でずれを作る手順と、awase の本体の入りの組み立てが段階1の範囲を超えるため)。

## 未決(所有者の判断が要る)

- **U1**: TSF ネイティブ窓(Windows Terminal 等)では、Engine の押下の書き込みも `applied` の already-matched 省略を受ける(`ENGINE_PRESS_UNKNOWNS_APPLIED_IN_TSF_NATIVE = false`、ADR-208 L3' の実機 A/B〈WT × GJI × PSReadLine の「@」、BUG-124 型〉待ち)。決定2の「省略をせずに書く」を回復キーの開(ON の向き)だけ先に解禁するか、L3' の A/B を待つか。段階1は変えていない(この窓では belief が開と言う限り開を書かない)。
- **U2**: 物理のひらがなキーも `user_enabled` を ON にする(決定1(d) どおりに実装した)。利用者が意図して awase を無効にしてローマ字入力で使っているときも、ひらがなキーで awase が有効に戻る。これでよいか。
- **U3**: 修飾なしの `keys.ime_on`(変換単独など)を回復キーにしない(決定4)。単独タップでも回復させたい場合は、ADR-206 決定5(GJI の英数の保持)との衝突をどう解くかの判断が要る。

## 関連

- [ADR-282](282-per-scope-latched-ime-belief-zero-base.md) §4.4(明示操作は常に覆す、O3)、[ADR-291](291-mozc-shm-push-notify-and-engine-recheck.md) D1′(Z に届かない手放し)、[ADR-245](245-half-width-alnum-restore-on-return.md)(戻り待ち)、[ADR-244](244-bug186-msime-chrome-persistent-toggle-follow.md)、[ADR-206](206-thumb-solo-tap-follows-role-suppress-and-inject.md)、[ADR-208](208-absolute-ime-keys-must-not-be-elided-on-stale-applied-in-blind-windows.md)(押下 ID)、[ADR-119](119-injected-and-relay-key-consumption-invariant.md)/[ADR-241](241-keystroke-to-actuation-replay.md)(合流点)。
- [BUG-222](../known-bugs/BUG-222.md)、[BUG-231](../known-bugs/BUG-231.md)。
