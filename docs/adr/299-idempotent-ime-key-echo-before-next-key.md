---
id: ADR-299
title: |-
  明示の押下で閉じるキー(VK_IME_OFF)を送った後、次の打鍵を処理する直前に同じキーをもう一度送る(べき等な再送。BUG-249 の「キーが約 0.7 秒 IME に届かない」への対処。第 1 段は閉じる向き・GjiDirect・TsfNative 以外の窓だけ)
summary: |-
  BUG-249: Ctrl+無変換で awase が送った VK_IME_OFF が、前後に awase が送ったキーごと約 0.7〜0.9 秒 IME に届かず、IME が開いた
  まま次の文字がひらがなで入る(mozc-direct 入りの実験ビルドで 8 時間に 128 回中 4 回、herdr・chrome。利用者の報告では GJI
  でも起きる)。原因は未特定(アプリのスレッド・TSF・awase の送り方のどれか)。
  VK_IME_OFF は向きを指定するキー(べき等)なので、明示の押下で送った後、次の打鍵を処理する直前に 1 回だけもう一度送る。
  4 回とも利用者が次に打った文字は IME に届いていたので、その直前が再送の時機になる。共有メモリの無い GJI でも効き、確認を
  要らない。round1(T1〜T17)で、時機を保持の後の配送の 1 か所にし、第 1 段を閉じる向きだけにした。round2(U1〜U13)で、
  再送を `ActuationOrder` として同期の合流点 `apply_sync` に通し(生の書き込み口を増やさない)、executor のキューが空のときだけ
  その場で送り、空でなければ打鍵を保持してから送る形にした(打鍵の処理の中にキューを通らない同期の送信があるため)。予約の
  取り消しは単調な数 `probe_actuation_fence` と belief の向きで判定し、時機の打鍵が絶対キーの明示の押下なら再送しない。
status: |-
  提案(2026-12-13、round2 反映済み・round3 のレビュー前)。所有者が方針(べき等なキーを念のためもう一度送る。送る時機は
  次の打鍵の直前)を承認。実装前。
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

[BUG-249](../known-bugs/BUG-249.md) の記録(dragonflyg4、Mozc Readable v6 の共有メモリを正解にした ADR-298 の記録係、
2026-12-11 07:00〜15:00 JST)。**動いていた awase は develop ではなく、mozc-direct 入りの実験ビルド**(`ci/directact-real`
系。閉じるときに mozc-direct を先に試し、失敗すると GjiDirect の VK_IME_OFF に回る)。develop で同じ取りこぼしが起きるかは
未確認。

| 事実 | 数字 |
| --- | --- |
| IME が開の状態での Ctrl+無変換 | 128 回。124 回は 2〜25 ms で Mozc がキーを受け取り閉じた |
| 閉じなかった回 | 4 回(herdr-app 3、chrome 1)。herdr の 3 回は mozc-direct の失敗の後の GjiDirect |
| 閉じなかった回に、VK_IME_OFF の後 300 ms で Mozc が受け取ったキー | 0 個(成功した回は 2〜5 個) |
| 届かなかったキー | awase が送った VK_IME_OFF、Ctrl の復元(+6 ms)、物理の Ctrl↑ を awase が送り直したもの(+67 ms) |
| 次に届いたキー | 利用者が 730〜880 ms 後に打った文字(4 回とも届いた。落ちたキーが遅れて届いた形跡は無い) |
| 別のプロセスからの注入での再現(無操作 0.3〜30 秒の後) | Edge 26/26、herdr 24/24 が届いて閉じた(再現 0/50) |
| 閉じた後に物理のひらがなキーで開け直した回 | 46 回、閉じてから 0.4〜1.4 秒後 |
| 送る前から閉だった回に送った VK_IME_OFF | 12 回。Mozc は通しただけで、状態は変わらなかった(アプリへは届いている) |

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

#### 判定の位置

`runtime/message_handlers.rs::deliver_key_event` の中で、**`hold_on_delivery`(focus_switch_hold・resume_hold・
key_effect_open_hold)の直後、`[[keymap]]` のラッチ・`Nested` の素通し・NonText の素通し・`[[keymap]]`
(`consume_keymap_match`)・`[[post_bypass]]` の早期 return より前**(U9)。判定は打鍵の処理の前に 1 回だけ行い、その時点で
生きている予約だけを見る。同じ打鍵の処理の中で立った予約は、この打鍵の判定には現れない(位置で決まる。規則は要らない)。
保持からの再生(`INPUT_DEFER.replay_later`)も `deliver_key_event` を通るので、同じ判定を通る。`kp_run_inner` の中の保持
(`resume_hold_on_key`・`key_effect_open_hold_on_key`・`kp_stage_half_width_return`、`key_pipeline.rs:101-118`)は判定の
位置より後にあり、再送の後に打鍵を保持する。順序は崩れない。

#### 送り方(U1・U2)

打鍵の処理の中には、executor のキューを通らずに**同期で送る口**がある。打鍵の効果がすべてキューを通る、という round1 の
前提は誤りだった:

| 同期の送信 | 場所 |
| --- | --- |
| shadow toggle の書き込み | `key_pipeline.rs:1540`(`ImeController::apply`) |
| `[[keymap]]` の送信 | `message_handlers.rs:326`(`send_keymap_target`) |
| かなへの復元 | `kp_restore_kana_from_half_width`(`ime.rs:1676`) |
| shift-conv-guard の `VK_DBE_HIRAGANA` | `key_pipeline.rs:3179` |
| composition の取り消し | `cancel_composition` |

そこで、再送は**判定の位置で、打鍵の処理より前に、同期で**送る。上の同期の送信はすべて打鍵の処理の中で起きるので、
再送より後になる。ただし、executor のキュー(または guard slot)に**先行の出力が残っている**ときにその場で送ると、
それらを追い越す。手順:

1. executor のキューと guard slot が空なら、その場で再送し、続けて打鍵を通常どおり処理する。
2. 空でなければ、打鍵を保持し(既存の保持と同じ `INPUT_DEFER.replay_later` の 1 か所)、予約を「発行済み」にする。
   キューが空になったら(`handle_wm_drain_output_queue` の末尾)、決定4 の条件を確かめ直してから再送し、保持した打鍵を
   再生する。確かめ直して外れていれば、再送せずに再生だけする(ログを出す)。保持の上限・期限・フォーカス変化・panic・
   設定の再読み込みでの解放は、既存の保持と同じ窓口で扱う(fix-requires-evidence.md の defer/replay の行に足す)。

再送の書き込みは、**`ActuationOrder` を発行して同期の合流点 `state/sync_actuation.rs::apply_sync` を通す**(U2 の (a))。
- `press=None`(押下の書き込みではない。`PressLedger` は使わない。決定6)。授権は、予約の元の押下が記録した明示の意図
  (`WarrantBasis::ExplicitUserIntent`、IntentStore の行)。行が既に無い(上書き・期限切れ)なら、再送せずに予約を消す。授権を order にどう渡すか(warrant の配線)は、まだコードで確かめていない。実装の前に確かめ、合わなければこの節を直す。
- order の由来(`ActuationOrder::origin()` の `EventOrigin`、`state/actuation_chain.rs:391`)に再送の区別を足し、journal・
  `ActuationDecisionRecord` に残す。
- チェーンは **GjiDirect だけ**に絞る(他の機構へフォールスルーしない)。
- `apply_sync` の gate(InputRelay の `NotOwned`)・warrant・journal の記録がそのまま揃う。生の書き込み口(`apply_mechanism`
  の呼び出し元)は増えない(`architecture_guard.rs:3168-3190`・ADR-089 §2.3 の固定を守る)。
- `apply_sync` の呼び出し元は 1 つ増える。`sync_confluence_entries_are_pinned_for_adr241` と
  `lints/actuation_call_guard` の `RESTRICTED_CALLS` の許可リストを更新し、「再送の起案は 1 か所」を固定する。
- 送れたら、`tsf/ime_mode_fsm.rs::on_set_open_applied(false)` 相当の**送信時刻の記録だけ**を行う(U11。Chrome で再送が
  起こす FocusChange を、送信の後 100 ms の区別に入れるため)。belief・`applied` には触れない(押下の書き込みで既に閉)。
  composition の cold 化(`platform.rs:1106-1115` の `ColdReason::SetOpenFalse`)は、押下の書き込みで既に行っているので
  繰り返さない。
- 再送したら予約を消す(再送は 1 回だけ)。送れなかった(`UnsafeToToggle` など)ときも予約を消し、ログを残す。

#### 時機にする打鍵

- 物理の、リピートでない KeyDown のうち、**IME 以外のキー**と、**トグルの IME キー**(半角/全角・漢字・Alt+` など、
  役割がトグルのもの)。トグルのキーは再送で閉じた後に届くので、意図どおりに開く(T2)。
- 親指キー(無変換・変換)を Engine が親指シフトとして消費する打鍵(Engine 非活性の閉の窓でも、素通しの文字として届く)。
- Shift だけを押したままの打鍵。

#### 時機にせず、予約を捨てる打鍵(U10)

- **時機の打鍵自身が、絶対キーで書く明示の押下**(Engine の `matches_ime_*` に当たるコンボ、`key_shadow_action` が絶対の
  開閉・モードを返すキー。ひらがな・英数・Ctrl+変換など)。押下の書き込みが IME の向きを決めるので、再送は要らない。
  送ると 1 打鍵に逆向きの書き込みが 2 つ重なる(ADR-208 の「1 押下 1 書き込み」に反する)。判定は VK ではなく役割で行う。

#### 時機にせず、予約を残す打鍵

- 修飾キー(Ctrl・Shift・Alt・Win)そのものの Down。明示の押下の後始末(Ctrl↑ の送り直しなど)がすぐ来るため。
- Ctrl・Alt・Win のどれかを押したままの打鍵(T11)。Win を押している間は `send_ime_mode_key` が送れない
  (`ime.rs:141-146`)。Alt は解放せずに送られる(`ime.rs:149-151`)。ショートカットは composition に入らない。
- `[[keymap]]` に一致する打鍵(U1 の (b) の考え。判定の位置は keymap の照合より前なので、照合の結果を先に知る必要がある。
  照合だけを判定の前に行い、一致したら予約を残して通常どおり keymap へ渡す)。
- 外部のプロセスが注入した打鍵(T17)。第 1 段は物理の打鍵だけ。スクリーンキーボード・音声入力は第 2 段で検討する。

### 決定3: 予約の有効期限

予約は送ってから `tuning::IME_KEY_ECHO_WINDOW_MS` まで生かす。`#[measured(...)]` が必須なので、実装より先に測る
(下の「測ること」)。BUG-249 の失敗の回で利用者が次の文字を打ったのは 730〜880 ms 後なので、それより長くする。
上限は、ADR-293 の自分の送信の保留 `tuning::MOZC_OPEN_CLOSE_SETTLE_MS`(`tuning.rs:121`、2000 ms)以下にする(決定5)。
閉じる押下から 2000 ms より後に最初の打鍵をする回は守られない。その割合を測り、範囲外として記録する(U12)。

### 決定4: 予約を取り消すとき

判定の時点(決定2 の位置)と、保持した場合の実行の時点(キューが空になった後)の**両方で**確かめる(U8)。どれかに当たれば、
再送せずに予約を消し、ログを出す。

- **awase 自身が、予約を立てた後に別の開閉の送信をした**(T6・U3)。予約が持つ `probe_actuation_fence` の値と今の値を
  比べ、違えば捨てる。この数は `send_input_safe` と `imm::send_ime_control` の物理の境界で、IME の actuation の印のある
  送信ごとに 1 進む単調な数で(`probe_actuation_fence.rs:156`)、`GetTickCount64` の打刻(分解能 約 15.6 ms)と違って
  同じ目盛りの中の送信も区別できる。再送自身は、送る直前に値を確かめ、送った後の値で予約を消す。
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
  「押下の書き込み」が両方出るのは、時機の打鍵が**トグルのキー**の明示の押下のときだけ。このとき再送(閉)→ トグル
  (belief 閉からの開)の順で、結果は利用者の意図(開)と一致し、トグルの 2 回以内の収束(INV-L2)は再送が無いときと同じ。
- 全列挙テスト(`state/explicit_press.rs`)のオラクルは押下 1 つの `Delivery` を見るので、再送を含まない。INV-L1(1 押下の
  配送は物理か awase の書き込みのちょうど一方)と INV-L2(絶対キーは 1 回で収束)は、再送が無くても成り立つ形のまま残る。
  再送が加わったときの「時機のトグルの押下で、再送 → トグルの順になる」は、`state/ime_key_echo.rs` の表で別に固定する。
- 実装の PR で ADR-208 の本文にこの例外を追記する。

### 決定7: ログ

再送・取り消し・保持のたびに `[ime-echo]` の行を出す: 向き、押下 ID、送ってからの経過 ms、時機のキーの種類(トグルの IME
キーか、親指キーか、文字か)、その場で送ったか保持したか、取り消しの理由、`probe_actuation_fence` の値。ADR-298 の記録係と
突き合わせ、再送が実際に閉じた回と、再送の後 2 秒以内に利用者が逆向きに直した回(誤った再送の疑い)を数える。

## 却下した案

- **一定時間後(数十〜数百 ms 後)に再送する。** 失敗の回は、awase が送り直した Ctrl↑(+67 ms)も届いていない。届かない
  状態は少なくとも 67 ms 続き、終わりは分からない。利用者の次の打鍵は 4 回とも届いているので、その直前の方が確実。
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
- 判定の位置で executor のキューが空でない割合(決定2 の手順 2 がどれだけ起きるか)。

実装の後:
- ADR-298 の記録係で、Ctrl+無変換の後に閉じなかった回が、再送で閉じたかを数える(決定7 のログと突き合わせる)。
- 誤った再送の疑い(決定7)が 0 件であること。
- Chrome・Edge で、再送が起こす FocusChange が focus の処理(PR #809 の窓切替の保持など)を動かさないこと(U11)。

## 実装の範囲とテスト

再発ファミリー(fix-requires-evidence.md)の「IME actuation 合流点」「defer/replay キューの解放条件」「キー選択」に触れる。

- 予約・時機・取り消しの判断は純粋な状態機械にする(`state/ime_key_echo.rs`、Linux で単体テスト)。表で固定する:
  - 時機にする打鍵(IME 以外・トグルの IME キー・親指キー・Shift だけ)、予約を捨てる打鍵(絶対キーの明示の押下)、予約を
    残す打鍵(修飾キー、Ctrl・Alt・Win を押したまま、keymap に一致、外部の注入)。
  - 取り消し(`probe_actuation_fence` の変化、belief の向き、`ConflictEngineWins`、新しい押下、窓・focus 世代、期限、
    リセット、Mozc の `key_seq` と `tsf_open`)。判定の時点と実行の時点の両方。
  - 送り方(キューが空ならその場で、空でなければ保持して発行済み、同じバッチの 2 打目は再送しない)。
  - 時機のトグルの押下で、再送 → トグルの順になること(決定6)。
- 殻は事実の収集と、order の発行・保持だけ。再送の order の起案は `deliver_key_event` の判定の 1 か所と、保持の実行の
  1 か所(同じ関数を呼ぶ)。`tests/architecture_guard.rs` で、`apply_sync` の呼び出し元の固定と、生の書き込み口
  (`apply_mechanism`)が増えていないことを確かめる。
- 再送の order は、fix-requires-evidence.md の「IME actuation 合流点」の ADR-208 L1 の 3 点(`claim_press_write`・
  `with_press`・`explicit_press_applied_pair`)を配線しない、押下に由来しない起案(drift correction と同じ `press=None`)。
  `press_id_is_claimed_and_carried_at_every_order_issuing_entry` の例外として明記する。同じ表の行と、defer/replay の行
  (保持の窓口)に追記する。
- 可能なら、BUG-249 の 4 回を journal の再生のテストにする。

## 未決

- develop で取りこぼしが再現しなかった場合の扱い(U12)。実験ビルドの mozc-direct 側の問題として BUG-249 を閉じるか、
  原因が mozc-direct と無関係と分かるまで記録を続けるか。
- 開く向き(第 2 段)、TsfNative の窓、非同期の完了、MsImeDirect の扱い。
- shift-conv-guard の `VK_DBE_HIRAGANA` を `probe_actuation_fence` で数えるか(決定4 の既知の穴)。
- 決定2 の「keymap に一致する打鍵では予約を残す」ために、照合を判定の前に行う形(照合と消費を分けられるか)。
