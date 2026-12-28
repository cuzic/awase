# ADR-299 Opus 敵対的レビュー round3

対象: `578e33c6`(ブランチ `docs/bug249-ime-key-blackout`)の `docs/adr/299-idempotent-ime-key-echo-before-next-key.md` と
`docs/known-bugs/BUG-249.md`。コードの行番号は origin/develop `7bc23205` のもの(この 2 コミットの差分は docs だけ。
`git diff --stat 7bc23205 578e33c6` で確認)。

## 結論

- **このまま実装すると、再送はほぼ毎回送られない**。押下の書き込みで `applied` が閉になった後に `apply_sync` を通すと、
  GjiDirect は already-matched で `None` を返し、`AlreadyMatched` で終わる(V1)。授権も、押下の授権ではなく
  `issue_open_warrant` を通るので、ADR-208 が押下だけ外した S-2・S-4 の棄却を受ける(V2)。
- **保持の形(手順 2)は成り立っていない**。解放の窓口が違うハンドラで、後続の打鍵が保持を追い越す。第 4 の保持の状態機械が
  定義されていない(V3)。「空」の判定も executor のキューだけで、出力側の退避・probe を見ていない(V4)。
- 役割での判定(U10)は、判定の位置では役割も ctx もまだ決まっていない(V5)。判定の位置を `kp_run_inner` の中、shadow の
  段の直前へ移すと、V5・keymap の照合(未決)・Nested/NonText(V11)がまとめて解ける。
- 取り消しの数 `probe_actuation_fence` は、ローマ字の出力では進まない。予約が常に捨てられることは無い(V12、問題なし)。
- 判定: **実装に進めない**。V1〜V5 を直してから round4 にする。方針(次の打鍵の直前にべき等に再送)は実現できる。

## round2 の判定

| ID | 判定 | 理由 |
| --- | --- | --- |
| U1 | 不十分 | (a) を選んだ。同期の送信の一覧も足した。だが手順 2 の保持が定義されておらず、解放の窓口も誤り(V3)。「空」の判定が狭い(V4) |
| U2 | 不十分 | `apply_sync` を通す形にした。だが already-matched で送られない(V1)、授権が押下と違う経路になる(V2)、チェーンを絞る手段が無い(V8) |
| U3 | 反映済み | `probe_actuation_fence` に変えた。`TSF_MARKER` の穴も書いた。進む範囲は V12 のとおり問題ない |
| U4 | 反映済み | shadow の同期経路・`ConflictEngineWins`・`attempts` を足し、非同期を第 1 段の外と書いた。事実の集め方は V9 |
| U5 | 反映済み | |
| U6 | 反映済み | |
| U7 | 反映済み | 送信の前の `key_seq` と `tsf_open` の両方にした。読む場所は V9 |
| U8 | 不十分 | 両方の時点で確かめる規則は書いた。だが実行の時点の窓口(`handle_wm_drain_output_queue`)が誤り(V3) |
| U9 | 反映済み | 位置の記述は合っている。ただしその位置では役割が決まらない(V5) |
| U10 | 不十分 | 方針は正しい。役割での判定を判定の位置で実現する手段が無い(V5)。親指キーの記述が誤り(V6) |
| U11 | 反映済み | `ImeModeFsm` の送信時刻だけを記録する。`apply_mechanism` の中の他の副作用は V7 |
| U12 | 反映済み | |
| U13 | 反映済み | |

---

## 新しい指摘

### V1(致命的): `apply_sync` を通すと、GjiDirect は already-matched で何も送らない

- 根拠:
  - `ime_actuation_decision.rs:379-388`: GjiDirect の command は `gji_direct_already_matches(inputs.shadow_on, open, ..)`
    (`:248-254`)が真なら `None`。`shadow_on == Some(false)`・`open == false`・`candidate_was_seen == false` で真。
  - `ime_controller.rs:226-246`: `None` は送らずに `ImeOpenOutcome::AlreadyMatched`。
  - `shadow_on` は `build_ime_control_view(applied)` の引数そのもの(`platform.rs:1126-1150`)。押下の書き込みが Applied で
    完了すると `applied` は閉になる。押下の order は D1 で未知化される(`explicit_press_applied_pair`)が、`press=None` の
    order は「従来どおり `applied` をそのまま渡す」(`ime_actuation_decision.rs:215-217` の doc)。
  - 再送が必要な場面(閉を送ったが届かず、awase は閉と信じている)は、まさに `applied` が閉の場面。全件が省略される。
- 要求:
  - 再送の view は `build_ime_control_view(None)`(drift correction と同じ、`ir_apply_drift_correction`)で作る、と決定2 に書く。
  - 決定7 のログと表に、outcome が `AlreadyMatched` なら「送っていない」と区別して出す。
  - テスト: `applied=Confirmed(false)` の状態で再送が `SendVk(VK_IME_OFF)` を返すことを、`decide_attempt` の表で固定する。

### V2(高): `press=None` の order の授権は、失敗の場面でこそ下りない

- 根拠:
  - `actuation_chain.rs:351-364`: `issue` は `issue_open_warrant`(押下でない授権)を使う。押下の授権に替えるのは
    `with_press(Some)` だけ(`:368-375`)。
  - `open_warrant.rs:164-167`: 押下でない授権は `is_japanese_ime == false` で棄却(ADR-208 の S-2。`208-*.md:33`)。
  - `open_warrant.rs:180-187`: Step 1 の IntentStore は `target`(`shadow_model.current_focus()`、`platform_state.rs:1983`)
    の一致が要る。`current_focus == None` なら外れる(S-4)。
  - 外れると Step 3(`:189-207`)。Actuating プールの開の観測(`evidence.rs:129-135` の Gji・ObserverPoll など)が残って
    いれば `finalize(false, true)` で `None`。IME が実際に開いたままの失敗の場面では、開の観測が来ていてもおかしくない。
  - ADR は「授権の配線は未確認」と書いたまま、`ExplicitUserIntent` を前提にしている。
- 要求:
  - 再送の授権を決める。案: 元の押下の授権(`WarrantBasis::ExplicitPress`)を予約に持たせ、再送の order を専用の
    コンストラクタ(例 `ActuationOrder::issue_echo`)で作る。Step 0(安全弁)は押下と同じく先に効かせる。`PressLedger` は使わない。
  - `open_warrant.rs` の表に、再送の授権の行(`is_japanese_ime=false`・`current_focus=None`・開の観測あり)を足す。
  - `issue_echo` を作る場所を 1 か所に固定する guard を足す。

### V3(致命的): 手順 2 の保持が定義されておらず、解放の窓口も誤り

- 根拠:
  - executor のキューを流すのは `handle_wm_execute_effects`(`message_handlers.rs:829-835`)と `TIMER_OUTPUT_GUARD`
    (`:522-527`)の `drain_deferred`。`handle_wm_drain_output_queue`(`:1785-`)が流すのは `INPUT_DEFER` で、executor の
    キューではない。ADR の「キューが空になったら(`handle_wm_drain_output_queue` の末尾)」では、空になったことを知れない。
  - `INPUT_DEFER.replay_later` は積んだ直後に `post_drain_output_queue` する(`input_defer.rs:56-69`)。打鍵をそこへ直接
    入れると、キューが空になる前に再生され、判定に戻る(待てない)。既存の 3 つの保持は、自分のバッファを持ち、解放の時に
    だけ `replay_later` を呼ぶ(`focus_switch_hold.rs:153-167` など)。
  - hook の打鍵は `handle_wm_key_from_hook` から直接 `deliver_key_event` に入る(`:484-494`)。順序を保つ仕組みは無い。
    予約を「発行済み」にすると、後続の打鍵は判定に引っかからず、保持中の打鍵を追い越す。既存の保持は「保持中に届いた打鍵は
    保持に足す」を明示している(`deliver_key_event` の冒頭のコメント、ADR-245 追補 2 R2 M-2)。
  - Down を保持して Up を通す非対称、上限・期限のタイマーも書かれていない。
- 要求(どちらかを選ぶ):
  - (a) 第 4 の保持として定義する。純粋な状態機械(`state/ime_key_echo_hold.rs`)と殻。`hold_on_delivery` に足し、保持中の
    打鍵は Down/Up とも足す。解放は `drain_deferred` の後(`handle_wm_execute_effects`・`TIMER_OUTPUT_GUARD`)で
    `has_pending()` が偽になったとき、期限、上限、フォーカス変化、panic、設定の再読み込み。再生は `replay_later` の 1 か所。
  - (b) 保持をやめる。判定の時点でキューが空でなければ、まず `drain_deferred` を同期に呼ぶ。それでも空でなければ(guard に
    park)、再送を executor のキューの末尾に積む Effect にし、実行の時点で決定4 を確かめ直す。U1 の逆転が起きるのは、時機の
    打鍵の処理の中で同期に開閉を送る場合だけ(shadow toggle・かなへの復元)。そこで「キューが空でなく、時機の打鍵が IME の
    キーなら予約を捨てる」を規則にする。keymap と Ctrl 付きの打鍵は既に予約を残す側なので、同期の送信と重ならない。
  - (b) の方が保持を増やさない。(a) を選ぶなら、fix-requires-evidence.md の defer/replay の行に足す窓口をすべて列挙する。

### V4(高): 「空」の判定が executor のキューだけで、出力の退避と probe を見ていない

- 根拠:
  - `executor.rs:269-271`: `has_pending()` は `queue` と `guard_held` だけ。
  - executor 自身は、素通しを即時に送るかの判定に `self.has_pending() || platform.has_pending_tsf_work()` を使う
    (`executor.rs:485`)。TSF/GJI の probe が走っている間は待つ。
  - probe の間に届いた別のモーラの VK は `Output` の `pending_deferred` に退避される(`output/mod.rs:1070-1078`、
    `vk_send.rs` の `DeferGate`)。これは executor のキューに無い。
  - `OUTPUT_GATE` が有効な間、hook の打鍵は `INPUT_DEFER` に入る(`input_defer.rs:44-53`)。
  - 判定の位置で同期に VK_IME_OFF を送ると、退避中のモーラを追い越す。GJI の warmup・Chrome の probe が走っている最中に
    開閉を変え、probe の読みを壊す。
- 要求:
  - 「空」を `!executor.has_pending() && !platform.has_pending_tsf_work() && pending_deferred_len() == 0 && OUTPUT_GATE が無効`
    と定義する。純粋な表で固定する。
  - 測ることの「キューが空でない割合」を、この定義で測る。

### V5(中): 判定の位置では、役割も ctx もまだ決まっていない

- 根拠:
  - `key_shadow_action` を付ける `enrich_key_role` は `kp_run_inner` の中(`key_pipeline.rs:66`)。打鍵ごとのラッチ
    (`latch_step`、`runtime/mod.rs:668-740`)を進めるので、判定の位置で先に呼ぶと 2 回進む。F13〜F24 の役割は暫定で、
    `settle_fkey_role_latch` が shadow の段の後で上書きする。
  - `matches_ime_set_open`(`engine.rs:952-959`)は ctx を要る。`kp_run_inner` は ctx を変えうる段(`lang_check_apply`・
    `kp_stage_half_width_return`・`kp_stage_idle_conv_check`)の後で `engine_owns_open_key` を評価し直している
    (`key_pipeline.rs:119-124` のコメント)。判定の位置の ctx は古い。
- 要求:
  - 判定の位置を `kp_run_inner` の中、`engine_owns_open_key` の評価の直後・`kp_stage_shadow_ime_toggle` の直前へ移すことを検討する。
    役割・ctx・`engine_owns_open_key` がそろう。この位置より前の同期の送信は `kp_stage_half_width_return` だけで、窓に戻った
    直後(予約はフォーカス変化で捨てている)に限られる。Phase A の ime-off-rescue の発火は Effect をキューに積むだけ。
  - この位置なら、keymap・post_bypass・NonText・Nested の打鍵は自然に判定を通らない(予約を残す)。未決の「keymap の照合を
    判定の前に行う」は不要になる。保持(V3 (a))を残すなら、`kp_run_inner` の中の保持と同じ形にする。
  - 位置を動かさないなら、ラッチを進めない純粋な問い合わせ関数を作り、古い ctx で誤る場合を表に書く。

### V6(中): 親指キーの記述が実コードと違う

- 根拠:
  - 予約が生きている間は belief が閉で、Engine は非活性。`engine.rs:995-1018`: 非活性のとき、開閉の役割を持つ親指キーの
    単独押下は `thumb_open_role_action` で **Down の時点で**絶対の `SetOpen` になる(ADR-206)。
  - 役割の無い親指キーは、文字ではなく生の無変換・変換として素通しになる。「Engine が親指シフトとして消費」「素通しの文字として
    届く」はどちらも閉の窓では起きない。
- 要求:
  - 親指キーの行を直す。役割で開閉する親指キーは「予約を捨てる」側、役割の無い親指キーは「時機にする」側。表で固定する。

### V7(中): 再送の outcome と副作用の扱いが決まっていない

- 根拠:
  - shadow の同期経路は、`apply` の後に `record.caller` を付けて journal に書き、`on_ime_apply_complete` を呼ぶ
    (`key_pipeline.rs:1540-1555`)。`on_ime_apply_complete` は `record_ime_apply_result` で `applied` を書く(`runtime/mod.rs:923-960`)。
    ADR は「belief・`applied` には触れない」と書くが、journal に何を書き、完了の処理を呼ぶかを書いていない。
  - `apply_mechanism` は送信のついでに次を行う: `note_own_send`(ADR-293 の保留を延ばす、`ime_controller.rs:122-126`)、
    `note_ime_actuation_send`(ADR-292 D1b/G3 の settle の起点、`ime.rs:172`)、`reset_candidate_was_seen`(ADR-171 の
    desync の証拠を消費、`ime_controller.rs:128-147`)。決定5 は最初の 1 つしか書いていない。
- 要求:
  - 「journal に `ActuationDecision`(`caller = ime_key_echo`)を書く。`on_ime_apply_complete` は呼ばない。`ImeModeFsm` の
    送信時刻だけ記録する」と書き、guard で固定する。
  - 上の 3 つの副作用を列挙し、それぞれ受け入れる理由を書く(特に ADR-292 の settle が再送で延びること)。

### V8(中): チェーンを GjiDirect に絞る手段が無い。呼び出し元の数え方も違う

- 根拠:
  - `apply_sync` はチェーンを `decide_chain(inputs)` で決める(`sync_actuation.rs:241`)。絞る引数は無い。
  - 予約が立つのは同期の GjiDirect が Applied のときだけ。同期になるのは `imm_cross_is_first_applicable` が偽のとき
    (`sync_actuation.rs:68-77`)で、GJI では `Imm32Unavailable`・`TsfNative` の `CHAIN_GJI_ONLY`(`app_ime_policy.rs:121-136`)。
    つまりチェーンは既に GjiDirect だけ。
  - 殻から送るなら `ImeController::apply` を呼ぶ。`apply_sync(` の呼び出し元は増えない(`architecture_guard.rs:5773-5777` は
    ファイルごとの件数)。一方 `ImeController::apply` の呼び出し元は、どの guard も固定していない。
- 要求:
  - 「絞る」をやめ、「実行の時点で `decide_chain(inputs) == [GjiDirect]` でなければ予約を捨てる」を決定4 に足す。
  - 「`apply_sync` の呼び出し元が 1 つ増える」を直す。代わりに `ImeController::apply` の呼び出し元を固定する guard を足す。

### V9(中): 予約に入れる事実を、どこで集めるかが書かれていない

- 根拠:
  - `dispatch_set_open` は核で、OS を読まない(`sync_actuation.rs:19-22` の doc)。送信の前の Mozc の `key_seq` と
    `(tid, pid)` は、殻(`executor.rs::dispatch_ime_set_open`)が `dispatch_set_open` を呼ぶ前に読み、`SetOpenRequest` に
    載せる必要がある。閉じる押下のたびに共有メモリを 1 回読むことになる。
  - Engine の `SetOpen` は executor のキューで実行される。予約が立つのは `WM_EXECUTE_EFFECTS` の drain の中。executor は
    `ImeStateHub` しか持たない(`platform_state.rs:1991-1994`)。予約の置き場所が決まっていない。
- 要求:
  - 予約の置き場所(`ImeStateHub` の中の純粋な状態か、`Runtime` か)と、事実を集める殻の場所を 2 経路ぶん書く。

### V10(低): `EventOrigin` に新しい区別は要らない

- 根拠: `event_origin.rs:132` の `EventSource::SelfActuated { strategy: &'static str }` がある。`issue_self_actuation_order`
  (`platform_state.rs:2017-2029`)も同じ形。variant を足すと journal の直列化と網羅の match が全部動く。
- 要求: `SelfActuated { strategy: "ime_key_echo" }` を使う、と直す。

### V11(低): 判定の位置が Nested・NonText の早期 return より前

- 根拠: `message_handlers.rs:206-227`。Nested は awase 自身のモーダルのポンプの中、NonText はタスクバーなど。どちらも awase は
  手を出さない窓。`focus_kind` はフォーカスの変化なしに UIA の結果で変わる(`handle_wm_focus_kind_update`)。
- 要求: V5 の移動を採らないなら、Nested・NonText では予約を残して再送しない、と書く。

### V12(問題なし、記述の補足): `probe_actuation_fence` の進む範囲

- 根拠:
  - 進むのは `send_input_safe` で `IME_KANJI_MARKER` の入力、または `TSF_MARKER` の VK_IME_ON/OFF(`win32.rs:222-239, 366-372`)と、
    `IMC_GET*` 以外の `WM_IME_CONTROL`(`imm.rs:233-236`)。ローマ字の出力・reinject・F2 の warmup では進まない。
  - `IME_KANJI_MARKER` を使うのは `send_ime_mode_key` と `send_ime_mode_key_with_shift_release_prefix` だけ(`ime.rs:153-157,
    235-247`)。開閉のほか VK_DBE_* のモードキー(かなへの復元・半角英数のトグル・回復キー)でも進む。
- 要求: 決定4 に「開閉以外のモードキー・変換モードの書き込みでも捨てる(安全側)」と書く。値は押下の送信が終わった後
  (`apply_sync` から戻った後)に読む、と書く。

### V13(低): ime-off-rescue で遅れて発火した閉じる押下は、直後の打鍵を守れない

- 根拠: `key_pipeline.rs:209-221` で Ctrl+無変換を 50 ms 保留し、次の Ctrl↑ 以外の打鍵の `kp_run_inner` の Phase A
  (`:76-101`)で発火する。その打鍵が文字なら、閉の直後に同じ処理で届き、再送の時機は来ない。
- 要求: 範囲外として書く。測ることに、記録係のデータで rescue 経由の閉じる押下の割合を足す。

### V14(中): 検証計画に、送られないこと・授権・保持の表が無い

- 要求: 実装の範囲とテストに次を足す。
  - V1: `applied` が閉でも再送が送ること(`decide_attempt` の表)。
  - V2: 再送の授権の表。
  - V3/V4: 「空」の定義と、保持(または Effect)の全窓口。保持中に届いた打鍵が追い越さないこと。
  - V7: 再送が `on_ime_apply_complete` を呼ばないことの guard。
