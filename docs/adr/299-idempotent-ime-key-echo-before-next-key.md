---
id: ADR-299
title: |-
  明示の押下で閉じるキー(VK_IME_OFF)を送った後、次の打鍵を処理する直前に同じキーをもう一度送る(べき等な再送。BUG-249 の「キーが約 0.7 秒 IME に届かない」への対処。第 1 段は閉じる向き・GjiDirect・TsfNative 以外の窓だけ)
summary: |-
  BUG-249: Ctrl+無変換で awase が送った VK_IME_OFF が、前後に awase が送ったキーごと約 0.7〜0.9 秒 IME に届かず、IME が開いた
  まま次の文字がひらがなで入る(mozc-direct 入りの実験ビルドで 8 時間に 128 回中 5 回、続く 24 時間に 108 回中 1 回、herdr・chrome。利用者の報告では GJI
  でも起きる)。原因は未特定(アプリのスレッド・TSF・awase の送り方のどれか)。
  VK_IME_OFF は向きを指定するキー(べき等)なので、明示の押下で送った後、次の打鍵を処理する直前に 1 回だけもう一度送る。
  どの回も利用者が次に打った文字は IME に届いていたので、その直前が再送の時機になる。共有メモリの無い GJI でも効き、確認を
  要らない。round1(T1〜T17)で第 1 段を閉じる向きだけにし、round2(U1〜U13)で再送を `ActuationOrder` として同期の
  合流点 `apply_sync` に通す形にした。round3(V1〜V14)で、判定の位置を `kp_run_inner` の shadow の段の直前へ移し(役割と
  ctx がそろう)、出力が空ならその場で、空でなければ executor のキューの末尾に積んで送る形にした(保持はしない)。再送の
  view は `applied` を見ない `None`、授権は押下の授権(`issue_echo`)。予約の取り消しは単調な数 `probe_actuation_fence`・
  belief の向き・チェーンで判定し、時機の打鍵が絶対の明示の押下なら再送しない。
  develop で再現するまで保留する。
status: |-
  提案・保留(2026-12-26)。develop(`3e9ce3be` 以後は mozc-direct 入り)で BUG-249 が再現するまで実装しない。round4 の
  レビューも再現の後。所有者が方針(べき等なキーを念のためもう一度送る。送る時機は次の打鍵の直前)は承認済み。round3 反映済み。
related_adr:
  - "ADR-298"
  - "ADR-293"
  - "ADR-294"
  - "ADR-292"
  - "ADR-245"
  - "ADR-241"
  - "ADR-212"
  - "ADR-208"
  - "ADR-119"
  - "ADR-089"
---

# ADR-299: 明示の押下で閉じるキーを送った後、次の打鍵の直前にもう一度送る

## 背景

コードの所在の行番号は、断りが無ければ round3 のレビューの時点の origin/develop `7bc23205` のもの(今の develop ではずれている。
関数名・型名は今の develop にもある)。

[BUG-249](../known-bugs/BUG-249.md) の記録(dragonflyg4、Mozc Readable v6 の共有メモリを正解にした ADR-298 の記録係、
2026-12-11 07:00〜15:00 JST)。**動いていた awase は develop ではなく、mozc-direct 入りの実験ビルド**(`b79f9b41`、
`exp/mozc-direct-actuation-step2` 系。閉じるときに mozc-direct を先に試し、失敗すると GjiDirect の VK_IME_OFF に回る)。
**develop も `3e9ce3be`(2026-12-16、ADR-293 10 節 step4・5)以後は mozc-direct を同期のチェーンに持つ**(`decide_chain` が
`mozc_direct_ready` のとき `CHAIN_MOZC_DIRECT_THEN_GJI` を返す)。実験ビルドとの違いは確かめていない。develop で同じ取りこぼしが
起きるかは未確認。

| 事実 | 数字 |
| --- | --- |
| IME が開の状態で注入した VK_IME_OFF(GjiDirect) | 128 回。123 回は 2〜37 ms で Mozc がキーを受け取り閉じた |
| 閉じなかった回 | 5 回(herdr-app 4、chrome 1)。当初は手で数えて 4 回とした(1 回見落とし) |
| 閉じなかった回に、VK_IME_OFF の後 300 ms で Mozc が受け取ったキー | 0 個(成功した回は 2〜5 個) |
| 届かなかったキー | awase が送った VK_IME_OFF、Ctrl の復元(+6 ms)、物理の Ctrl↑ を awase が送り直したもの(+67 ms) |
| 次に届いたキー | 利用者が 400〜880 ms 後に打った文字(どの回も届いた。落ちたキーが遅れて届いた形跡は無い) |
| 別のプロセスからの注入での再現(無操作 0.3〜30 秒の後) | Edge 26/26、herdr 24/24 が届いて閉じた(再現 0/50) |
| 閉じた後に物理のひらがなキーで開け直した回 | 46 回、閉じてから 0.4〜1.4 秒後 |
| 送る前から閉だった回に送った VK_IME_OFF | 12 回。Mozc は通しただけで、状態は変わらなかった(アプリへは届いている) |
| 続く 24 時間(2026-12-12〜13、同じビルド・同じプロセス) | 108 回中 1 回。その 1 回の間、アプリのスレッドは `WM_NULL` に 0.06〜7.8 ms で応答していた(スレッドは止まっていない)。446 ms 遅れた別の回は、キーが遅れて届いて閉じた |

awase は物理キーもすべて hook で消費し、engine スレッドが SendInput で送り直す(`hook.rs:2051-2055`、
`executor.rs::enqueue_reinject`)。ADR-298 の記録係の低レベルフックは awase より後に入れたので、物理キーと、awase が
送り直したキーの両方を見ている。失敗の回は、awase が送ったキーが、送られた後に IME に届いていない。原因が awase の
engine スレッド・送り方にあるのか、アプリのスレッド・TSF にあるのかは、記録係の schema 2(`WM_NULL` の応答時間)と
awase.log の突き合わせで調べ続ける。この ADR は原因を待たずに症状を防ぐ。

## 決定

### 決定1: 予約を立てる

明示の押下(`PressId` を持つ書き込み)の**最終の向きが閉**で、その押下の送信が **GjiDirect の `SendVk(VK_IME_OFF)` で
`ImeOpenOutcome::Applied`** になったとき、「再送の予約」を 1 件立てる。

- 予約を立てる場所は、押下 ID を知っている同期の 2 か所(U4):
  - `state/sync_actuation.rs::dispatch_set_open` の同期チェーンの完了(Engine の `SetOpen`)。
  - `runtime/key_pipeline.rs::kp_shadow_actuate` の同期経路(`ImeController::apply` を直接呼ぶ。`key_pipeline.rs:1528-1552`)。
- Applied になった機構は、完了の outcome ではなく `ActuationDecisionRecord.attempts` の最後の Applied から取る
  (`SetOpenDispatch::SyncChain` も outcome も機構を運ばないため)。
- **非同期の完了(`runtime/open_chain.rs` の `fallback_write` の GjiDirect)は第 1 段の対象外**。完了
  (`post_async_ime_apply_complete`)が押下 ID と機構を運ばないため。
- 予約の中身: 向き(閉)、押下 ID、送り先の `(tid, pid)` と focus 世代(送信の前に捕獲する。`imm_cross_write` と同じ。
  `mozc_target` が `None` でも前面窓のスレッドで立てる。`mozc_target` は Mozc 系の共有メモリの宛先で、GJI では `None` に
  なりうるため)、送った時刻、**立てた時点の `probe_actuation_fence::current()`**(決定4、U3)、送信の前に読んだ送り先の
  Mozc の `key_seq`(読めるときだけ。決定4、U7)。
- 予約は常に 1 件。新しい予約は古い予約を置き換える。
- **予約の置き場所と、事実を集める殻**(V9): 予約は純粋な状態 `state/ime_key_echo.rs::ImeKeyEchoState` として
  `ImeStateHub` に持つ(executor が持つのは `ImeStateHub` だけ、`platform_state.rs:1991-1994`)。核の `dispatch_set_open`
  は OS を読まない(`sync_actuation.rs:19-22`)ので、送り先の `(tid, pid)`・focus 世代・送信の前の Mozc の `key_seq` は、
  殻が送信の前に読んで渡す:
  - Engine の `SetOpen`: `executor.rs::dispatch_ime_set_open` が `dispatch_set_open` を呼ぶ前に読み、`SetOpenRequest`
    (`sync_actuation.rs:272`)に載せる。読むのは閉じる向きで、`mozc_target` があるときだけ(共有メモリの読みは閉じる押下
    1 回につき 1 回)。
  - shadow の同期経路: `kp_shadow_actuate` が `ImeController::apply` を呼ぶ前に読む。
- drift correction(押下に由来しない書き込み)では立てない。

第 1 段で対象にしないもの:
- **開く向き**(T7)。観測された失敗が 0 件。Chrome の FocusChange の区別(`tsf/ime_mode_fsm.rs`)・composition の cold 化
  (`platform.rs` の `SetOpen(true)`)・probe の退避(`deferred_gate_plan.rs`)を通らない VK_IME_ON の送信は、ADR-212 P4 と
  BUG-70 で撤去した送信の再導入になる。第 2 段で、Chrome・WezTerm・VS Code × GJI のソークでリテラル化(BUG-002 型)が
  増えないことを確かめてから足す。
- **`is_effectively_tsf_native` の窓**(U5)。ADR-208 は TsfNative × GJI で `applied` の未知化を段階制御している
  (`ime_actuation_decision.rs:211-213`、L3' の実機 A/B〈WT × GJI × PSReadLine で押下ごとの「@」の率、n≥30〉待ち)。
  単発の VK_IME_OFF は BUG-124 の「@」と同型の送信になる。入れるときは ADR-208 L3' と同じ A/B(develop と再送版、各 n≥30)
  をマージ条件にする。
- **InputRelay(ADR-119)の窓**。awase が IME の操作を持たない。決定2 の再送は `apply_sync` の gate で `NotOwned` になるが、
  予約もそもそも立てない。
- MsImeDirect の VK_IME_OFF(T17)。べき等とコードには書かれている(`ime_controller.rs:161-163`)が、ADR-208 の例外 4(a)
  (MS-IME × Chrome)との関係を整理してから。
- ImmCross(IMM の書き込み。キーではないので BUG-249 の取りこぼしと同じ形で落ちるかが分からない)。
- トグルのキー(漢字・半角/全角)。2 回送ると元に戻る。

### 決定2: 再送の時機と送り方

#### 判定の位置(V5・V11)

`runtime/key_pipeline.rs::kp_run_inner` の中、**`engine_owns_open_key` を評価し直した直後、`kp_stage_shadow_ime_toggle`
の直前**(`key_pipeline.rs:124-125`)。判定は打鍵ごとに 1 回で、その時点で生きている予約だけを見る。

- この位置では、打鍵の役割(`enrich_key_role`、`:66`。ラッチを進めるのでここより前では呼べない)・ctx(ctx を変えうる段
  `lang_check_apply`・`kp_stage_half_width_return`・`kp_stage_idle_conv_check` の後)・`engine_owns_open_key` がそろう。
  役割での判定(下の「予約を捨てる打鍵」)はここでしかできない。
- `deliver_key_event` の早期 return(`[[keymap]]` のラッチと `consume_keymap_match`・`Nested`・NonText・`[[post_bypass]]`、
  `message_handlers.rs:184-227`)と、`kp_run_inner` の中の保持(`resume_hold_on_key`・`key_effect_open_hold_on_key`・
  `kp_stage_half_width_return`)で終わる打鍵は、判定を通らない。予約は残る(下の「予約を残す打鍵」)。round2 で未決だった
  「keymap の照合を判定の前に行う」は要らなくなる。保持から再生された打鍵は、再生のときに判定を通る。
- この位置より前の同期の送信は、`kp_stage_half_width_return` の復元(窓に戻った直後。予約はフォーカスの変化で既に捨てている)
  と、Phase A の ime-off-rescue の発火(Effect をキューに積むだけ)だけ。
- 同じ打鍵の処理の中で立った予約は、この打鍵の判定には現れない(位置で決まる)。

#### 送り方(V3・V4、保持はしない)

round2 の「キューが空でなければ打鍵を保持する」形はやめる(V3。解放の窓口が成り立たず、後続の打鍵が保持を追い越す)。
新しい保持は足さない。

1. **出力が空**なら、判定の位置でその場で(同期に)再送し、続けて打鍵を通常どおり処理する。「空」は次のすべて(V4):
   `!executor.has_pending()`(キューと guard slot、`executor.rs:269`)、`!platform.has_pending_tsf_work()`
   (`platform.rs:369`、probe・recovery の進行中)、`pending_deferred_len() == 0`(`output/mod.rs:1076`、退避中の VK)、
   `OUTPUT_GATE` が無効。純粋な関数 `is_output_quiescent` で固定する。
2. **空でなければ**、再送を executor のキューの**末尾に Effect として積む**(executor のキューの要素は根の `awase` の `Effect` なので、核に `ImeEffect` の variant を足すか、殻の
   キューを別に持つかは実装で決める。layer-boundaries.md を確かめる。未決)。時機の打鍵の出力は
   その後に積まれるので、再送が先に出る。実行の時点(`drain_deferred`、`handle_wm_execute_effects`・`TIMER_OUTPUT_GUARD`)
   で決定4 を確かめ直し、外れていれば送らずに予約を消す(ログを出す)。
   - このとき、**時機の打鍵がトグルの IME キーなら、積まずに予約を捨てる**。トグルのキーは打鍵の処理の中で同期に書く
     (shadow toggle、`key_pipeline.rs:1540`)ので、キューの再送がその後に閉じて意図と逆になる(U1 の逆転)。
   - 他の同期の送信と重ならないこと: `[[keymap]]` の送信は判定を通らない。かなへの復元は判定の位置より前。
     `cancel_composition` は閉の窓では composition が無い。shift-conv-guard の `VK_DBE_HIRAGANA`(`key_pipeline.rs:3179`)
     は Shift+変換の打鍵で、belief が閉の窓では出ない見込み。実装で表に入れて確かめる。

#### 再送の書き込み(V1・V2・V7・V8・V10)

再送は `ActuationOrder` を発行して、殻の `ImeController::apply` から同期の合流点 `state/sync_actuation.rs::apply_sync`
を通す。生の書き込み口(`apply_mechanism` の呼び出し元)は増えない(`architecture_guard.rs:3168-3190`・ADR-089 §2.3)。
`apply_sync(` の呼び出し元の数も変わらない(`ImeController::apply` の中で呼ぶ)。

- **view は `build_ime_control_view(None)`**(V1)。drift correction(`ime_refresh.rs:1420`)と同じ。押下の書き込みで
  `applied` は閉なので、`applied` をそのまま渡すと GjiDirect は already-matched(`ime_actuation_decision.rs:248-254`・
  `379-388`)で何も送らない。outcome が `AlreadyMatched` だったら「送っていない」としてログに区別して出す。
- **授権は押下の授権**(V2)。専用のコンストラクタ `ActuationOrder::issue_echo` を足し、`issue_press_warrant`
  (`open_warrant.rs:150`、`WarrantBasis::ExplicitPress`)で授権する。`issue` の `issue_open_warrant` は、
  `is_japanese_ime` が偽・`current_focus` が `None`・開の観測が残っている、のどれかで棄却する(ADR-208 の S-2・S-4)。
  取りこぼしの直後は、ちょうどそういう状態になりうる。Step 0(安全弁)は押下と同じく先に効かせる。`press` は `None` の
  ままで、`PressLedger` は使わない(決定6)。`issue_echo` を呼ぶ場所は 1 か所(判定と Effect の実行が共有する関数)に固定する。
- **由来は `EventSource::SelfActuated { strategy: "ime_key_echo" }`**(V10)。`EventOrigin` に新しい variant は足さない。
- **再送のチェーンは GjiDirect だけにする**(V8 を round3 の後に訂正、PR #984 レビュー W1)。round3 では「予約が立つときの
  チェーンは既に GjiDirect だけ」としたが、`3e9ce3be` 以後の develop では Mozc Readable × Imm32Unavailable の窓のチェーンが
  `[MozcDirect, GjiDirect]` になる。そのまま `apply_sync` を通すと MozcDirect を先に試し、VK_IME_OFF を送らない。予約が立つのは
  MozcDirect が失敗して GjiDirect が Applied になった後か、MozcDirect がチェーンに無いときなので、再送で MozcDirect を試し直す
  理由は無い。そこで再送の `DecisionInputs` は `mozc_direct_ready = false` で組む(`decide_chain` は `CHAIN_GJI_ONLY` を返す)。
  `apply_sync` に引数は足さない。この組み方で足りるかは round4 で確かめる(未決)。
  送る時点で `decide_chain`(`mozc_direct_ready = false` で組んだもの)が `[GjiDirect]` でなければ、予約を捨てる(決定4)。
- **完了の扱い**(V7): journal に `ActuationDecision`(`caller = ime_key_echo`)を書く。`on_ime_apply_complete` は
  呼ばない(`applied`・belief を書かない。押下の書き込みで既に閉)。guard で固定する。
- **`apply_mechanism` の中の副作用**(V7)。どれも受け入れる:
  - `note_own_send`(`ime_controller.rs:122-126`): ADR-293 の自分の送信の保留が、再送から最大 2000 ms 延びる。向きは
    閉で押下と同じなので、保留の意味は変わらない(決定5)。
  - `note_ime_actuation_send`(`ime.rs:172`): ADR-292 D1b/G3 の settle の起点が再送の時刻になる。settle の間の判断が
    最大 1 回ぶん遅れる。
  - `reset_candidate_was_seen`(`ime_controller.rs:128-147`): ADR-171 の desync の証拠(候補が見えた)を消費する。
    その証拠は「IME が実は開」を示すので、閉を送った後に消費するのは押下の書き込みと同じ扱い。
- 送れたら、`tsf/ime_mode_fsm.rs::on_set_open_applied(false)` 相当の**送信時刻の記録だけ**を行う(U11)。composition の
  cold 化は押下の書き込みで済んでいるので繰り返さない。
- 再送したら予約を消す(1 回だけ)。送れなかった(`UnsafeToToggle` など)ときも消し、ログを残す。

#### 時機にする打鍵

- 物理の、リピートでない KeyDown のうち、**IME の役割の無いキー**(文字・記号・Enter など)。
- **トグルの役割の IME キー**(半角/全角・漢字・Alt+` など)。再送で閉じた後にトグルが届くので、意図どおりに開く(T2)。
  ただし出力が空でないときは、上のとおり予約を捨てる。
- **開閉の役割の無い親指キー**(V6)。閉の窓では Engine が非活性なので、親指シフトにはならず、生の無変換・変換として素通しになる。
- Shift だけを押したままの打鍵。

#### 時機にせず、予約を捨てる打鍵(U10・V6)

- **時機の打鍵自身が、絶対の開閉・モードを書く明示の押下**。判定の位置でそろう役割で決める: `key_shadow_action` が絶対の
  開閉・モードを返すキー(ひらがな・英数など)、`engine_owns_open_key` が真でコンボが絶対の `matches_ime_*` に当たるキー
  (Ctrl+変換など)、**開閉の役割を持つ親指キー**(Engine 非活性のとき、Down の時点で `thumb_open_role_action` が絶対の
  `SetOpen` を出す。`engine.rs:995-1018`、ADR-206)。押下の書き込みが IME の向きを決めるので、再送は要らない。

#### 時機にせず、予約を残す打鍵

- 判定の位置に来ない打鍵(`[[keymap]]`・`[[post_bypass]]`・`Nested`・NonText・保持された打鍵)。
- 修飾キー(Ctrl・Shift・Alt・Win)そのものの Down。明示の押下の後始末(Ctrl↑ の送り直しなど)がすぐ来るため。
- Ctrl・Alt・Win のどれかを押したままの打鍵(T11)。Win を押している間は `send_ime_mode_key` が送れない
  (`ime.rs:141-146`)。Alt は解放せずに送られる(`ime.rs:149-151`)。ショートカットは composition に入らない。
- 外部のプロセスが注入した打鍵(T17)。第 1 段は物理の打鍵だけ。

### 決定3: 予約の有効期限

予約は送ってから `tuning::IME_KEY_ECHO_WINDOW_MS` まで生かす。`#[measured(...)]` が必須なので、実装より先に測る
(下の「測ること」)。BUG-249 の失敗の回で利用者が次の文字を打ったのは 400〜880 ms 後なので、それより長くする。
上限は、ADR-293 の自分の送信の保留 `tuning::MOZC_OPEN_CLOSE_SETTLE_MS`(`tuning.rs:121`、2000 ms)以下にする(決定5)。
閉じる押下から 2000 ms より後に最初の打鍵をする回は守られない。その割合を測り、範囲外として記録する(U12)。

### 決定4: 予約を取り消すとき

判定の時点(決定2 の位置)と、キューに積んだ場合の実行の時点(`drain_deferred`)の**両方で**確かめる(U8)。どれかに当たれば、
再送せずに予約を消し、ログを出す。

- **awase 自身が、予約を立てた後に別の開閉の送信をした**(T6・U3)。予約が持つ `probe_actuation_fence` の値と今の値を
  比べ、違えば捨てる。この数は `send_input_safe` と `imm::send_ime_control` の物理の境界で、IME の actuation の印のある
  送信ごとに 1 進む単調な数で(`probe_actuation_fence.rs:156`)、`GetTickCount64` の打刻(分解能 約 15.6 ms)と違って
  同じ目盛りの中の送信も区別できる。再送自身は、送る直前に値を確かめ、送った後の値で予約を消す。
  進む範囲(V12): `send_input_safe` の `IME_KANJI_MARKER` の入力と `TSF_MARKER` の VK_IME_ON/OFF(`win32.rs:222-239,
  366-372`)、`IMC_GET*` 以外の `WM_IME_CONTROL`(`imm.rs:233-236`)。ローマ字の出力・reinject・F2 の warmup では進まない。
  `IME_KANJI_MARKER` は開閉のほか VK_DBE_* のモードキー(かなへの復元・半角英数のトグル・回復キー)でも付くので、それらの
  送信の後も捨てる(安全側)。予約に入れる値は、押下の送信が終わった後(`apply_sync` から戻った後)に読む。
  既知の穴: shift-conv-guard の `VK_DBE_HIRAGANA`(`TSF_MARKER`、`key_pipeline.rs:3179`)はこの数を進めない。実装で
  数える側に足すか、穴として残すかを決める。
- **belief の向きが予約と違う**(U6)。`effective_open`(または `desired_open`)が開なら捨てる。送信を伴わずに belief が
  開へ動く経路(mozc-shm の追随〈cap を過ぎた後、`mozc_target=None`、物理のモードキーの予測で supersede された場合〉、
  `ir_follow_direct_mode_key_read`、`KeyEffectPredicted`)の後に閉を再送すると、IME は閉・belief と Engine は開という
  逆向きの食い違いを awase が作るため。後の 2 つは共有メモリの無い GJI でも働く。
- **同じ押下が逆向きに変わった**(U4)。`PressLedger` の同じ押下の記録が `ConflictEngineWins` で開に上書きされたら、
  Engine の書き込みの成否によらず捨てる。
- 新しい明示の押下(押下 ID が違う)。その押下の決定1 で予約が置き換わるか、開く向きなら消える。
- 前面窓・フォーカスのスレッドが送り先と違う。同じスレッドの中でのフォーカスの移動(focus 世代の変化)も含む(T13)。
- 期限切れ。
- **送る時点のチェーンが GjiDirect だけでない**(V8・W1)。`mozc_direct_ready = false` で組んだ inputs の `decide_chain` が
  `[GjiDirect]` でない(ImmCross が使えるようになった・プロファイルが変わった)なら捨てる。MozcDirect の有無では捨てない。
- `WM_PANIC_RESET`・設定の再読み込み・トレイの「状態をリセット」・トレイの再起動。
- **送り先の Mozc の共有メモリで、届いて閉じたと確かめられた**(U7)。予約が持つ `key_seq`(送信の前に読んだもの)より
  進み、**かつ同じ読みで `tsf_open` が閉**。`key_seq` だけでは、VK_IME_OFF だけが落ちて前後の Ctrl が届いた場合を区別
  できない。`key_seq` は develop の `CompositionFields::key_seq`(`crates/awase-ime-core/src/state/mozc_shm.rs:158`)を
  `observer/mozc_shm.rs:200` の `ComposeBlock` で既に読んでいるので、それを使う(U13)。共有メモリの無い IME(GJI など)
  では、この取り消しは起きず、決定2 のとおり再送する。

**IME のキーの押下では、一律には取り消さない**(round1 の T2)。トグルのキーは時機にし、絶対キーの明示の押下は予約を
捨てる(決定2、U10)。

### 決定5: 外の変化への追随は、新しく保留しない

BUG-249 では、閉じなかった後、awase は mozc-shm の読み(開)に `report_mozc_shm` の `follow external change` で追随し、
Engine を有効にし直した(1〜2 秒後。実験ビルド)。develop では、自分の送信と食い違う読みは ADR-293 の保留で
`MOZC_OPEN_CLOSE_SETTLE_MS`(2000 ms)まで `Pending` になる(`crates/awase-ime-core/src/state/mozc_shm.rs` の
`classify_own_request`、531-578 行)。決定3 で予約の期限をこの値以下にするので、予約の間に mozc-shm の読みで逆向きへ追随する
ことは develop では起きない見込み。そこで第 1 段では新しい保留を足さない(T9)。

- 再送は自分の送信として打刻するので、保留はさらに最大 2000 ms 延びる。
- 共有メモリの無い GJI では、mozc-shm の保留・追随は起きない。それ以外の経路の追随(`ir_follow_direct_mode_key_read`・
  `KeyEffectPredicted`)で belief が開へ動いたら、決定4 の「belief の向き」で予約を捨てる(U6)。追随そのものは止めない。
- develop のビルドで、予約の間に mozc-shm の追随が起きないことを確かめる(測ること)。起きるなら、殻で追随を飛ばすのでは
  なく、純粋な核(`classify_own_request`/`report_mozc_shm`)に「再送の予約が生きている(向き)」を事実として渡す形で足す
  (ime-belief-architecture.md)。

### 決定6: ADR-208 の改訂

ADR-208 の「1 押下につき書き込みは 1 回」「同じ押下内の再試行はしない」(`208-*.md:51`)に例外を足す(T5): **GjiDirect の
VK_IME_OFF(絶対キー)に限り、明示の押下の書き込みが Applied になった後、別の打鍵の処理の直前に 1 回だけ再送する。
再送は `press=None` の order で、`PressLedger` の予約は取らない。**

- 時機の打鍵自身が絶対キーの明示の押下なら、再送せずに予約を捨てる(決定2、U10)。このため、1 打鍵の処理で「再送」と
  「押下の書き込み」が両方出るのは、時機の打鍵が**トグルのキー**の明示の押下で、出力が空のとき(その場で再送する)だけ。
  出力が空でなければ予約を捨てる(決定2)。このとき再送(閉)→ トグル
  (belief 閉からの開)の順で、結果は利用者の意図(開)と一致し、トグルの 2 回以内の収束(INV-L2)は再送が無いときと同じ。
- 全列挙テスト(`state/explicit_press.rs`)のオラクルは押下 1 つの `Delivery` を見るので、再送を含まない。INV-L1(1 押下の
  配送は物理か awase の書き込みのちょうど一方)と INV-L2(絶対キーは 1 回で収束)は、再送が無くても成り立つ形のまま残る。
  再送が加わったときの「時機のトグルの押下で、再送 → トグルの順になる」は、`state/ime_key_echo.rs` の表で別に固定する。
- 実装の PR で ADR-208 の本文にこの例外を追記する。

### 決定7: ログ

再送・取り消し・キューへの積み込みのたびに `[ime-echo]` の行を出す: 向き、押下 ID、送ってからの経過 ms、時機のキーの種類(トグルの IME
キーか、親指キーか、文字か)、その場で送ったかキューに積んだか、outcome(`AlreadyMatched` は「送っていない」と区別する、V1)、取り消しの理由、
`probe_actuation_fence` の値。ADR-298 の記録係と
突き合わせ、再送が実際に閉じた回と、再送の後 2 秒以内に利用者が逆向きに直した回(誤った再送の疑い)を数える。

## 却下した案

- **一定時間後(数十〜数百 ms 後)に再送する。** 失敗の回は、awase が送り直した Ctrl↑(+67 ms)も届いていない。届かない
  状態は少なくとも 67 ms 続き、終わりは分からない。利用者の次の打鍵はどの回も届いているので、その直前の方が確実。
- **長く待ってから(1 秒後など)再送する。** 利用者は 0.7〜0.9 秒後に次の文字を打っていて、その文字はひらがなで入る。
- **共有メモリで届いたかを確かめ、届いていなければ再送する。** Mozc Readable でしか効かない。所有者は GJI でも直すことを
  求めている。決定4 の取り消しとしてだけ使う。
- **届くまで後続の打鍵を保持する(ADR-292 のような保持)。** 確かめる手段が GJI に無い。
- **IME のキーで予約を一律に取り消す(初版の決定4)。** T2 のとおり、トグルのキーで意図と逆になる。
- **再送を executor の FIFO に積む Effect にする(round1 の決定2)。** 打鍵の処理の中にキューを通らない同期の送信があり、
  ひらがな・半角/全角で開け直したとき、同期の VK_IME_ON の後にキューの再送が閉じる(U1)。
- **再送を `apply_mechanism` で直接送る(round1 の決定2)。** 生の書き込み口が 3 本目になり、`falls_through` 規則も
  `Actuation` のアフィン性(INV-41)も通らない(U2、ADR-089 §2.3)。
- **取り消しを `note_ime_actuation_send` などの時刻の打刻で判定する(round1 の決定4)。** 受け身の時刻の値で、分解能が
  約 15.6 ms。予約を立てた送信と、同じ目盛りの中の別の送信を区別できない(U3)。
- **出力が空でなければ打鍵を保持し、空になってから再送・再生する(round2 の決定2 の手順 2)。** 解放の窓口
  (`handle_wm_drain_output_queue`)は executor のキューではなく `INPUT_DEFER` を流す。`replay_later` は積んだ直後に再生を
  予約するので、保持中に届いた後続の打鍵が追い越す。第 4 の保持の状態機械と解放の全窓口が要る(V3)。キューの末尾に
  積む形で順序は足りる。
- **再送の判定を `deliver_key_event` の先頭(`hold_on_delivery` の直後)で行う(round2)。** その位置では役割も ctx も
  まだ決まらない(V5)。
- **再送を `issue`(押下でない授権)で起案し、`applied` のままの view で送る(round2)。** already-matched で送られず(V1)、
  取りこぼしの直後に授権が棄却されうる(V2)。
- **herdr(GPUI)側を直す。** 原因が herdr にあると分かれば別に直す。chrome でも 1 回起きているので、それだけでは足りない。

## 測ること

実装の前:
- develop のビルドで同じ取りこぼしが起きるか(T4)。ADR-298 の記録係で記録する(所有者の都合に合わせる)。
- `IME_KEY_ECHO_WINDOW_MS`: 明示の閉じる押下から、次の時機になる打鍵までの時間の分布。ADR-298 の記録係に、文字のキーの
  **時刻だけ**(キーは記録しない)を足して測る。開け直し(ひらがなキー以外の手段を含む)までの時間の分布と、2000 ms より
  後に最初の打鍵をする回の割合(決定3、U12)も出す。tuning-constants.md のとおり、実測と導出をコミット本文に書く。
- べき等の確認(T14): 閉の IME に VK_IME_OFF を送ったとき、IME の状態も、アプリが受け取るものも変わらないこと。GJI と
  Mozc Readable で、herdr・Edge・chrome・VS Code・Windows Terminal・メモ帳、Windows Terminal の中の vim・tmux
  (win32-input-mode)。Ctrl・Shift を押したまま時機を迎えた場合(`send_ime_mode_key` が解放と復元を前後に付ける)も。
- 判定の位置で出力が空でない割合(決定2 の `is_output_quiescent` の定義で。手順 2 がどれだけ起きるか)。
- ime-off-rescue(`key_pipeline.rs:209-221`)を経て遅れて発火した閉じる押下の割合(V13)。この押下は、次の Ctrl↑ 以外の
  打鍵の Phase A で発火し、その打鍵が文字なら同じ処理の中で届くので、再送の時機が来ない。第 1 段の範囲外とする。

実装の後:
- ADR-298 の記録係で、Ctrl+無変換の後に閉じなかった回が、再送で閉じたかを数える(決定7 のログと突き合わせる)。
- 誤った再送の疑い(決定7)が 0 件であること。
- Chrome・Edge で、再送が起こす FocusChange が focus の処理(PR #809 の窓切替の保持など)を動かさないこと(U11)。

## 実装の範囲とテスト

再発ファミリー(fix-requires-evidence.md)の「IME actuation 合流点」「defer/replay キューの解放条件」(executor のキューに
積む)「キー選択」に触れる。

- 予約・時機・取り消しの判断は純粋な状態機械にする(`state/ime_key_echo.rs`、Linux で単体テスト)。表で固定する(V14):
  - 時機にする打鍵(役割の無いキー・トグルの IME キー・開閉の役割の無い親指キー・Shift だけ)、予約を捨てる打鍵(絶対の
    開閉・モードの明示の押下、開閉の役割を持つ親指キー、出力が空でないときのトグルの IME キー)、予約を残す打鍵(判定の
    位置に来ない打鍵、修飾キー、Ctrl・Alt・Win を押したまま、外部の注入)。
  - 取り消し(`probe_actuation_fence` の変化、belief の向き、`ConflictEngineWins`、新しい押下、窓・focus 世代、期限、
    チェーン、リセット、Mozc の `key_seq` と `tsf_open`)。判定の時点と実行の時点の両方。
  - 「空」の定義 `is_output_quiescent`(4 条件)と、送り方(その場で/キューの末尾)。
  - 時機のトグルの押下で、再送 → トグルの順になること(決定6)。
  - 出力が空でないときにキューの末尾に積んだ再送が、同じ打鍵の出力の Effect より先に実行されること(PR #984 レビュー W7)。
  - 再送の inputs が `mozc_direct_ready = false` で組まれ、`decide_chain` が `[GjiDirect]` になること(W1)。
- V1: `applied = Confirmed(false)` の状態で、再送の view(`None`)が `decide_attempt` で `SendVk(VK_IME_OFF)` を返すこと。
- V2: `open_warrant.rs` の表に再送の授権の行(`is_japanese_ime = false`・`current_focus = None`・開の観測あり)を足す。
- `tests/architecture_guard.rs`:
  - `ActuationOrder::issue_echo` を呼ぶ場所が 1 か所であること。
  - `ImeController::apply` の呼び出し元を固定する(今はどの guard も固定していない、V8)。
  - 再送の経路が `on_ime_apply_complete` を呼ばないこと(V7)。
  - 生の書き込み口(`apply_mechanism`)と `apply_sync(` の件数が変わらないこと。
- 再送の order は、fix-requires-evidence.md の「IME actuation 合流点」の ADR-208 L1 の 3 点(`claim_press_write`・
  `with_press`・`explicit_press_applied_pair`)を配線しない、押下に由来しない起案(`press=None`)。授権だけ押下の授権を
  使う。`press_id_is_claimed_and_carried_at_every_order_issuing_entry` の例外として明記し、同じ表の行に追記する。
- 可能なら、BUG-249 の失敗の回を journal の再生のテストにする。

## 未決

- develop で取りこぼしが再現しなかった場合の扱い(U12)。実験ビルドの mozc-direct 側の問題として BUG-249 を閉じるか、
  原因が mozc-direct と無関係と分かるまで記録を続けるか。
- 開く向き(第 2 段)、TsfNative の窓、非同期の完了、MsImeDirect の扱い。
- shift-conv-guard の `VK_DBE_HIRAGANA` を `probe_actuation_fence` で数えるか(決定4 の既知の穴)。
- 再送のチェーンを `mozc_direct_ready = false` の inputs で GjiDirect に限る形で足りるか(W1。journal の
  `gate_inputs.mozc_direct_ready` に偽が残るので、再生で区別できるか)。
- キューに積む再送の要素の型(根の `awase` の `ImeEffect` に variant を足すか、殻にキューを持つか)。
- ime-off-rescue で遅れて発火した閉じる押下(V13、第 1 段の範囲外)。
