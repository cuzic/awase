---
id: ADR-299
title: |-
  明示の押下で閉じるキー(VK_IME_OFF)を送った後、次の打鍵を配送する直前に同じキーをもう一度送る(べき等な再送。BUG-249 の「キーが約 0.7 秒 IME に届かない」への対処。第 1 段は閉じる向き・GjiDirect だけ)
summary: |-
  BUG-249: Ctrl+無変換で awase が送った VK_IME_OFF が、前後に awase が送ったキーごと約 0.7〜0.9 秒 IME に届かず、IME が開いた
  まま次の文字がひらがなで入る(mozc-direct 入りの実験ビルドで 8 時間に 128 回中 4 回、herdr・chrome。利用者の報告では GJI
  でも起きる)。原因は未特定(アプリのスレッド・TSF・awase の送り方のどれか)。
  VK_IME_OFF は向きを指定するキー(べき等)なので、明示の押下で送った後、次の打鍵を配送する直前に 1 回だけもう一度送る。
  4 回とも利用者が次に打った文字は IME に届いていたので、その直前が再送の時機になる。共有メモリの無い GJI でも効き、確認を
  要らない。round1 の指摘(T1〜T17)で、再送は executor の FIFO に積む Effect にし、時機は保持の後の配送の 1 か所で判定し、
  IME のキーも時機に含め(取り消さない)、awase 自身の他の送信で予約を取り消し、第 1 段は閉じる向きだけにした。
status: |-
  提案(2026-12-12、round1 反映済み・round2 のレビュー前)。所有者が方針(べき等なキーを念のためもう一度送る。送る時機は
  次の打鍵の直前)を承認。実装前。
related_adr:
  - "ADR-298"
  - "ADR-293"
  - "ADR-294"
  - "ADR-292"
  - "ADR-245"
  - "ADR-208"
  - "ADR-212"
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

明示の押下(`PressId` を持つ Engine の `SetOpen`、または shadow の書き込み)の**最終の向きが閉**で、その押下の送信が
**GjiDirect の `SendVk(VK_IME_OFF)` で `ImeOpenOutcome::Applied`** になったとき、「再送の予約」を 1 件立てる。

- 予約は押下 ID を知っている層で立てる(T8)。`state/sync_actuation.rs::dispatch_set_open` の同期の完了と、
  `runtime/open_chain.rs` の非同期の完了(押下 ID を運ぶ)。向きは `PressLedger` が決めた最終の向きと一致するときだけ
  (`ConflictEngineWins` で負けた側の送信では立てない)。`apply_mechanism` 自身は押下 ID を持たないので、そこでは立てない。
- 中身: 向き(閉)、押下 ID、送り先の `(tid, pid)` と focus 世代(送信の前に捕獲する。`imm_cross_write` と同じ。
  `mozc_target` が `None` でも前面窓のスレッドで立てる)、送った時刻。
- 予約は常に 1 件。新しい予約は古い予約を置き換える。
- drift correction(押下に由来しない書き込み)では立てない。

第 1 段で対象にしないもの:
- **開く向き**(T7)。観測された失敗が 0 件。Chrome の FocusChange の区別(`tsf/ime_mode_fsm.rs`)・composition の cold 化
  (`platform.rs` の `SetOpen(true)`)・probe の退避(`deferred_gate_plan.rs`)を通らない VK_IME_ON の送信は、ADR-212 P4 と
  BUG-70 で撤去した送信の再導入になる。第 2 段で、Chrome・WezTerm・VS Code × GJI のソークでリテラル化(BUG-002 型)が
  増えないことを確かめてから足す。
- MsImeDirect の VK_IME_OFF(T17)。べき等とコードには書かれている(`ime_controller.rs:161-163`)が、ADR-208 の例外 4(a)
  (MS-IME × Chrome)との関係を整理してから。
- ImmCross(IMM の書き込み。キーではないので BUG-249 の取りこぼしと同じ形で落ちるかが分からない)。
- トグルのキー(漢字・半角/全角)。2 回送ると元に戻る。

### 決定2: 再送の時機と順序

時機の判定は 1 か所に置く(T1・T12): `runtime/message_handlers.rs::deliver_key_event` の中で、**保持の判定
(`hold_on_delivery`: focus_switch_hold・resume_hold・key_effect_open_hold)の後、NonText の素通し・`[[keymap]]`
(`consume_keymap_match`)・`[[post_bypass]]` の早期 return より前**。保持からの再生(`INPUT_DEFER.replay_later`)も
`deliver_key_event` を通るので、同じ判定を通る。保持に入る時点では判定しない。

予約が生きている間に、次の打鍵がここへ来たら、その打鍵の効果(ReinjectKey・Engine の出力)より**前に**、再送の Effect
(新しい `InputEffect` の腕)を executor の FIFO に積む。executor はキューの順に実行するので、park された ReinjectKey
(`guard_held`)や先行の出力を追い越さない。再送の実行は `apply_mechanism(GjiDirect, SendVk(VK_IME_OFF), false, 今の view)`
を呼ぶ(T15)。OwnSend の打刻(`note_own_send`)と `candidate_was_seen` の消費は既存の腕のとおり揃う。再送したら予約を消す
(再送は 1 回だけ)。

時機にする打鍵:
- 物理の、リピートでない KeyDown。**IME のキー(ひらがな・英数・半角/全角・漢字・無変換・変換など)も含む**(T2)。
  再送の後に通すので、利用者が開けるために押したキーは、閉じた後に届いて意図どおりに働く。親指キー(無変換・変換)を
  Engine が親指シフトとして消費する打鍵も含む。
- Shift だけを押したままの打鍵も含む。

時機にせず、予約を残す打鍵:
- 修飾キー(Ctrl・Shift・Alt・Win)そのものの Down。明示の押下の後始末(Ctrl↑ の送り直しなど)がすぐ来るため。
- Ctrl・Alt・Win のどれかを押したままの打鍵(T11)。Win を押している間は `send_ime_mode_key` が送れない
  (`ime.rs:141-146`)。Alt は解放せずに送られる(`ime.rs:149-151`)。ショートカットは composition に入らない。
- 明示の押下を発行した打鍵自身と、同じ打鍵の処理の中で予約が立った場合のその打鍵(T12。ime-off-rescue の Phase A が
  保留した無変換を次の打鍵の処理の中で発火する経路〈`key_pipeline.rs:74-97`〉、親指の単独タップの確定
  〈`resolve_pending_thumb_as_single`〉)。この打鍵の効果は最初の送信より後に積まれるので、順序は既に正しい。
- 外部のプロセスが注入した打鍵(T17)。第 1 段は物理の打鍵だけ。スクリーンキーボード・音声入力は第 2 段で検討する。

再送が送れなかった(`UnsafeToToggle` など)ときは予約を消し、ログを残す。

### 決定3: 予約の有効期限

予約は送ってから `tuning::IME_KEY_ECHO_WINDOW_MS` まで生かす。`#[measured(...)]` が必須なので、実装より先に測る
(下の「測ること」)。BUG-249 の失敗の回で利用者が次の文字を打ったのは 730〜880 ms 後なので、それより長くする。
上限は、ADR-293 の自分の送信の保留 `tuning::MOZC_OPEN_CLOSE_SETTLE_MS`(2000 ms)以下にする(決定5)。

### 決定4: 予約を取り消すとき

再送せずに予約を消す:
- awase 自身が、開閉・入力モードを動かす目的で別のものを送った(T6)。機構を問わない。半角英数トグル(ADR-245、
  `send_ime_mode_key_with_shift_release_prefix`)、drift correction、ImmCross の書き込み、かなへの復元
  (`kp_restore_kana_from_half_width`)、回復キー(ADR-294)。入口は既存の打刻(`hook::note_ime_actuation_send`、
  `note_own_send`、`note_imm_cross_write`)に寄せる。再送自身の打刻は除く。
- 新しい明示の押下(押下 ID が違う)。その押下の決定1 で予約が置き換わるか、開く向きなら消える。
- 前面窓・フォーカスのスレッドが送り先と違う。同じスレッドの中でのフォーカスの移動(focus 世代の変化)も含む(T13)。
- 期限切れ。
- `WM_PANIC_RESET`・設定の再読み込み・トレイの「状態をリセット」・トレイの再起動。
- 送り先のスレッドの Mozc の共有メモリで、送信の後に `key_seq` が進んだ(Mozc がキーを受け取った。T10)。develop の
  `ShmState` は `key_seq` を読んでいないので足す。共有メモリの無い IME(GJI など)では、この取り消しは起きず、決定2 の
  とおり再送する。

**IME のキーの押下では取り消さない**(round1 の T2。初版の決定4 は誤り)。トグルのキーで取り消すと、閉じていない IME を
トグルが閉じ、利用者の意図の逆になる。絶対キーは再送の後に通せば結果が変わらない。

### 決定5: 外の変化への追随は、新しく保留しない

BUG-249 では、閉じなかった後、awase は mozc-shm の読み(開)に `report_mozc_shm` の `follow external change` で追随し、
Engine を有効にし直した(1〜2 秒後。実験ビルド)。develop では、自分の送信と食い違う読みは ADR-293 の保留で
`MOZC_OPEN_CLOSE_SETTLE_MS`(2000 ms)まで `Pending` になる(`mozc_shm.rs:529-575`)。決定3 で予約の期限をこの値以下に
するので、予約の間に逆向きへ追随することは develop では起きない見込み。そこで第 1 段では新しい保留を足さない(T9)。

- 再送は `note_own_send` を打ち直すので、保留はさらに最大 2000 ms 延びる。
- 共有メモリの無い GJI では、この保留も追随も起きない。
- develop のビルドで、予約の間に追随が起きないことを確かめる(測ること)。起きるなら、殻で追随を飛ばすのではなく、
  純粋な核(`classify_own_request`/`report_mozc_shm`)に「再送の予約が生きている(向き)」を事実として渡す形で足す
  (ime-belief-architecture.md)。

### 決定6: ADR-208 の改訂

ADR-208 の「1 押下につき書き込みは 1 回」「同じ押下内の再試行はしない」(`208-*.md:51`)に例外を足す(T5): **GjiDirect の
VK_IME_OFF(絶対キー)に限り、明示の押下の書き込みが Applied になった後、次の打鍵を配送する直前に 1 回だけ再送する。
これは押下の書き込み(`Delivery`)の外の動作で、`PressLedger` の予約は取らない。** 全列挙テスト(`state/explicit_press.rs`)
のオラクルは変えない。再送は押下の決定の後、別の打鍵の時点で起き、INV-L1(1 押下の配送は物理か awase の書き込みの
ちょうど一方)と INV-L2(絶対キーは 1 回で収束)は、再送が無くても成り立つ形のまま残るため。実装の PR で ADR-208 の本文に
この例外を追記する。

### 決定7: ログ

再送・取り消しのたびに `[ime-echo]` の行を出す: 向き、押下 ID、送ってからの経過 ms、時機のキーの種類(IME のキーか、
親指キーか、文字か)、取り消しの理由。ADR-298 の記録係と突き合わせ、再送が実際に閉じた回と、再送の後 2 秒以内に利用者が
逆向きに直した回(誤った再送の疑い)を数える。

## 却下した案

- **一定時間後(数十〜数百 ms 後)に再送する。** 失敗の回は、awase が送り直した Ctrl↑(+67 ms)も届いていない。届かない
  状態は少なくとも 67 ms 続き、終わりは分からない。利用者の次の打鍵は 4 回とも届いているので、その直前の方が確実。
- **長く待ってから(1 秒後など)再送する。** 利用者は 0.7〜0.9 秒後に次の文字を打っていて、その文字はひらがなで入る。
- **共有メモリで届いたかを確かめ、届いていなければ再送する。** Mozc Readable でしか効かない。所有者は GJI でも直すことを
  求めている。決定4 の取り消しとしてだけ使う。
- **届くまで後続の打鍵を保持する(ADR-292 のような保持)。** 確かめる手段が GJI に無い。
- **IME のキーで予約を取り消す(初版の決定4)。** T2 のとおり、トグルのキーで意図と逆になる。
- **herdr(GPUI)側を直す。** 原因が herdr にあると分かれば別に直す。chrome でも 1 回起きているので、それだけでは足りない。

## 測ること

実装の前:
- develop のビルドで同じ取りこぼしが起きるか(T4)。ADR-298 の記録係で記録する(所有者の都合に合わせる)。
- `IME_KEY_ECHO_WINDOW_MS`: 明示の閉じる押下から、次の時機になる打鍵までの時間の分布。ADR-298 の記録係に、文字のキーの
  **時刻だけ**(キーは記録しない)を足して測る。開け直し(ひらがなキー以外の手段を含む)までの時間の分布も測る。
  tuning-constants.md のとおり、実測と導出をコミット本文に書く。
- べき等の確認(T14): 閉の IME に VK_IME_OFF を送ったとき、IME の状態も、アプリが受け取るものも変わらないこと。GJI と
  Mozc Readable で、herdr・Edge・chrome・VS Code・Windows Terminal・メモ帳、Windows Terminal の中の vim・tmux
  (win32-input-mode)。Ctrl・Shift を押したまま時機を迎えた場合(`send_ime_mode_key` が解放と復元を前後に付ける)も。

実装の後:
- ADR-298 の記録係で、Ctrl+無変換の後に閉じなかった回が、再送で閉じたかを数える(決定7 のログと突き合わせる)。
- 誤った再送の疑い(決定7)が 0 件であること。

## 実装の範囲とテスト

再発ファミリー(fix-requires-evidence.md)の「IME actuation 合流点」「defer/replay キューの解放条件」「キー選択」に触れる。

- 予約・時機・取り消しの判断は純粋な状態機械にする(`state/ime_key_echo.rs`、Linux で単体テスト)。表で固定する:
  時機にする打鍵・しない打鍵(修飾キー、Ctrl・Alt・Win を押したまま、同じ打鍵の中で立った予約、外部の注入)、
  取り消し(awase 自身の送信、新しい押下、窓・focus 世代、期限、リセット、`key_seq`)、保持からの再生。
- 殻は事実の収集と Effect の発行だけ。再送の Effect の発行は `deliver_key_event` の 1 か所、実行は executor の 1 か所
  (`apply_mechanism` の呼び出し)。`tests/architecture_guard.rs` で「再送の発行と実行はそれぞれ 1 か所」を固定する(T15・T16)。
- 再送は新しい order の起案入口ではない(決定6)。ただし合流点の gate(`apply_sync`・`run_open_chain_async` の
  `decide_gate`)を通らない送信口になるので、InputRelay(ADR-119)の窓では予約を立てない(決定1 の条件に足す)。
  fix-requires-evidence.md の「IME actuation 合流点」の行に、この送信口を追記する。
- 可能なら、BUG-249 の 4 回を journal の再生のテストにする。

## 未決

- 決定1 の非同期の完了(`open_chain.rs`)で、押下 ID を完了まで運ぶ形(今の完了の型に足すか)。
- 決定5 の「新しく保留しない」が develop で成り立つか(測ること)。
- 開く向き(第 2 段)と MsImeDirect の扱い。
