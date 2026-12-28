# ADR-299 Opus 敵対的レビュー round2

対象: `25186dd9`(ブランチ `docs/bug249-ime-key-blackout`)の `docs/adr/299-idempotent-ime-key-echo-before-next-key.md` と
`docs/known-bugs/BUG-249.md`。コードの行番号は origin/develop `7bc23205` のもの。

## 結論

- **決定2 の「executor の FIFO で順序を保つ」は成り立たない**。打鍵の処理の中には、キューを通らずに同期で送る口が
  いくつもある(shadow toggle の書き込み、`[[keymap]]` の送信など)。T2 で IME のキーを時機に含めたため、利用者が
  ひらがなキーで開け直すと、shadow が先に VK_IME_ON を送り、その後にキューの再送が VK_IME_OFF で閉じる(U1)。
- **再送を `apply_mechanism` で送る案(T15 の反映)は、`architecture_guard` の固定(呼び出し元 2 か所)と ADR-089 §2.3 に
  反する**。3 本目の生の書き込み口になる(U2)。
- 取り消しの入口とした打刻(`note_ime_actuation_send` など)は時刻を置くだけの受け身の値で、分解能は約 15.6 ms。
  単調な数(`probe_actuation_fence`)で比べる必要がある(U3)。予約を立てる場所から shadow の同期経路が抜けている(U4)。
- TsfNative × GJI では、単発の VK_IME_OFF が BUG-124 の「@」を起こしうるとして ADR-208 が段階制御している。再送はこれを
  素通りする(U5)。
- 方針(べき等なキーを次の打鍵の直前に再送する)は実現できる。U1・U2・U3・U4・U5 を直せば実装に進める。

## round1 の判定

| ID | 判定 | 理由 |
| --- | --- | --- |
| T1 | 不十分 | 判定の位置と FIFO への積み方は書いた。だが、打鍵の効果がすべてキューを通るという前提が誤り(U1)。実行時の再確認も無い(U8) |
| T2 | 反映済み | 方針は正しい。ただし U1 のため、shadow の窓では意図の逆になる |
| T3 | 不十分(軽微) | 背景・BUG の誤りは直した。要求した awase.log の `[reinject]` の確認と、SendInput の戻り値・`[ime-io]` との突き合わせは「次の手」に無い |
| T4 | 反映済み | ビルドを明記し、mozc-direct を外し、develop での再記録を先にした。develop で再現しなかった場合の扱いは未記載(U12) |
| T5 | 反映済み(主張に誤り) | 決定6 を足した。ただし「打鍵の時点なので押下の外」は、時機の打鍵自身が明示の押下のときに成り立たない(U10) |
| T6 | 不十分 | 取り消しの規則は足した。入口の打刻は比べ方が決まらず(U3)、キューに積んだ後の取り消しも無い(U8) |
| T7 | 反映済み | 第 1 段は閉じる向きだけ。ただし同じ理由(Chrome の FocusChange・cold 化を通らない)は閉じる向きにも当たる(U11) |
| T8 | 不十分 | `kp_shadow_actuate` の同期経路が抜けた。`ConflictEngineWins` は shadow が先に完了するので、決定1 の書き方では判定できない(U4)。`mozc_target` が `None` のときの扱いを要求と逆にした理由が書かれていない |
| T9 | 不十分 | 窓 ≦ cap と GJI での扱いは書いた。「GJI では追随は起きない」は誤り。観測による belief の変化で予約を消す規則が無い(U6) |
| T10 | 不十分 | `key_seq` は足した。だが `key_seq` が進んだことは VK_IME_OFF が届いた証拠にならない(U7)。`key_seq` は既に読んでいる(U13) |
| T11 | 反映済み | |
| T12 | 不十分(軽微) | 判定の位置は決めた。`kp_run_inner` の中の保持(判定の位置より後)を書いていない。「同じ打鍵の中で立った予約」は位置で決まるので、規則として書く必要が無い(U9) |
| T13 | 反映済み | |
| T14 | 反映済み | ただし TsfNative の「@」(U5)が測定の対象に無い |
| T15 | 誤って反映 | `apply_mechanism` を直接呼ぶ形は guard に反する(U2) |
| T16 | 反映済み | |
| T17 | 反映済み | |

---

## 新しい指摘

### U1(致命的): 打鍵の処理の中に、キューを通らない同期の送信がある。FIFO では順序を保てない

- 根拠:
  - `runtime/key_pipeline.rs:1540`: shadow toggle の同期経路は `ImeController::apply` を打鍵の処理の中で直接呼び、
    その場で SendInput する。キューには積まない。
  - `runtime/message_handlers.rs:326`: `[[keymap]]` は `send_keymap_target` をその場で送る。決定2 は判定を
    `consume_keymap_match` より前に置くと書くので、keymap の打鍵の出力は、キューの再送より**先に**届く。
  - 他にも同期の送信がある: `kp_restore_kana_from_half_width`(`ime.rs:1676`)、shift-conv-guard の
    `VK_DBE_HIRAGANA`(`key_pipeline.rs:3179`)、`cancel_composition`。
  - 場面: Ctrl+無変換が届かず、IME は開いたまま、belief は閉。利用者がひらがな(または半角/全角)を押す。決定2 で
    再送をキューに積む → 同じ打鍵の shadow が belief を開に倒し、VK_IME_ON をその場で送る → 後でキューの再送が
    VK_IME_OFF を送り、IME が閉じる。利用者の意図の逆で、belief(開)とも食い違う。BUG-249 の表では「閉じた後に
    ひらがなキーで開け直した回」が 46 回、0.4〜1.4 秒後で、窓の中に入る。
- 要求:
  - 「打鍵の効果はすべて executor のキューを通る」という前提を捨て、順序の保証を次のどちらかで書き直す。
    - (a) 判定の位置で、executor のキューと guard slot が空なら、再送をその場で同期に送ってから打鍵を処理する。
      空でなければ、打鍵を保持して(既存の保持と同じ `INPUT_DEFER.replay_later`)、キューが空になってから再送と再生をする。
    - (b) キューに積むなら、実行時に再確認し(U8)、積んだ後に awase が開閉を動かす送信をしていたら再送を捨てる。
      keymap の打鍵は、同期の送信が先に出るので時機にしない(予約を残す)。
  - 同期で送る口の一覧を ADR に書き、純粋な表で「時機の打鍵の処理中に awase が開閉を送ったら再送しない」を固定する。

### U2(高): `apply_mechanism` を executor から呼ぶと、guard で固定した 3 本目の生の書き込み口になる

- 根拠:
  - `tests/architecture_guard.rs:3168-3190`(`raw_mechanism_write_sites_are_confined_to_chain_writers`): 本番の
    `apply_mechanism(` の呼び出し元は `ime_controller.rs` 1 件と `runtime/open_chain.rs` 1 件に固定されている。
  - `ime_controller.rs:66-91` の doc: 3 本目は `falls_through` 規則も `Actuation` のアフィン性(INV-41)も通らない、
    と明記する。ADR-089 §2.3 の決定。
  - 実際の型は `apply_mechanism(mechanism, command: Option<MechanismCommand>, open, view)`。ADR の書き方とも違う。
- 要求:
  - 次のどちらかを選び、ADR に書く。
    - (a) 再送も `ActuationOrder` を発行し(`press=None`、授権の理由は「echo」)、同期チェーンの合流点(`apply_sync`)を通す。
      chain は GjiDirect だけに絞る。gate・warrant・journal の記録が揃う。
    - (b) 生の送信口を足す。そのときは ADR-089 §2.3 の改訂、guard の件数の変更、INV-41 の例外を決定として書く。
  - どちらでも、`architecture_guard` の該当テストの変更を「実装の範囲とテスト」に書く。

### U3(高): 取り消しの入口とした打刻は、時刻を置くだけの値。比べ方が決まらない

- 根拠:
  - `hook.rs:385-389`(`note_ime_actuation_send`)、`hook.rs:363-367`(`note_imm_cross_write`)、`hook.rs:404-416`
    (`note_own_send`)は、`GetTickCount64` の値を atomic に置くだけ。呼び出しを知らせる仕組みではない。
  - 分解能は約 15.6 ms(`mozc_shm.rs` の `classify_own_request` の doc も同じ限界を書いている)。予約を立てた送信と、
    同じ目盛りの中の別の送信を区別できない。
  - `note_own_send` は `mozc_target` が `Some` のときだけ打つ(`ime_controller.rs:124,186`)。
  - shift-conv-guard の `VK_DBE_HIRAGANA`(`key_pipeline.rs:3179`、`TSF_MARKER`)はどの打刻も打たない。
  - 既に単調な数がある: `probe_actuation_fence::bump`(`probe_actuation_fence.rs:156`)。`send_input_safe` と
    `imm::send_ime_control` の物理の境界で、IME の actuation の印のある送信ごとに 1 進む。
- 要求:
  - 予約に「立てた時点の `probe_actuation_fence::current()`」を持たせる。判定の時点と実行の時点で値が違えば、awase が
    別の開閉の送信をしたとして予約を捨てる。再送自身は、送る直前に値を確かめ、送った後の値で予約を消す。
  - `TSF_MARKER` の `VK_DBE_HIRAGANA` を数えないことを、既知の穴として書くか、数える側に足す。

### U4(高): 予約を立てる場所から shadow の同期経路が抜けている。`ConflictEngineWins` は決定1 の書き方では判定できない

- 根拠:
  - `key_pipeline.rs:1528-1552`: shadow の同期経路は `dispatch_set_open` を通らず、`ImeController::apply` を直接呼ぶ。
    決定1 が挙げる 2 か所(`dispatch_set_open` と `open_chain.rs` の非同期の完了)のどちらでもない。
  - `press_ledger.rs:19-25`: 評価順は shadow → Engine の `SetOpen`。shadow の書き込みは打鍵の処理の中で完了し、
    Engine の `SetOpen` は後で executor が実行する。shadow が完了した時点では、Engine が逆向きで勝つかがまだ分からない。
  - Engine が `ConflictEngineWins` で開を書いても、outcome が `UnsafeToToggle`(Win 押下中)なら打刻も無い。shadow の
    閉の予約が残り、次の打鍵で閉が再送される。
  - 非同期の完了 `post_async_ime_apply_complete(open, outcome, generation, reason)`(`message_handlers.rs:899`)は、
    押下 ID も、どの機構で Applied になったか(ImmCross か、`fallback_write` の GjiDirect か)も運ばない。同期の
    `SetOpenDispatch::SyncChain { outcome }`(`sync_actuation.rs:292`)も機構を返さない(`record.attempts` には残る)。
- 要求:
  - 決定1 の場所に `kp_shadow_actuate` の同期経路を足す。
  - 「`PressLedger` の同じ押下の予約が逆向きに変わったら(`ConflictEngineWins`)、送信の成否によらず予約を捨てる」を
    規則に足し、表で固定する。
  - Applied になった機構は `record.attempts` の最後の Applied から取る、と書く。非同期の完了に押下 ID と機構を足す形を
    未決から決定に上げる(第 1 段で非同期を対象外にするなら、そう書く)。

### U5(高): TsfNative × GJI では、再送の VK_IME_OFF が BUG-124 の「@」を起こしうる

- 根拠:
  - `ime_actuation_decision.rs:211-213`(`engine_press_unknowns_applied`): ADR-208 は TsfNative の窓で `applied` の
    未知化を止めている。L3' の実機 A/B(WT×GJI×PSReadLine で押下ごとの「@」の率、n≥30)が済むまでの段階制御。
  - `docs/known-bugs/BUG-124.md`: TsfNative × GJI で単発の VK_IME_OFF を送る構成は、「@」が出た旧ケース3と同型。
  - 再送は成功した約 97% の回でも 1 回余分に送る。`applied` による省略も通らない。
- 要求:
  - 第 1 段は `is_effectively_tsf_native` の窓を対象外にする。入れるなら、ADR-208 L3' と同じ A/B(「@」の率、develop と
    再送版、各 n≥30)をマージ条件に書く。測ることの一覧に「@」を足す。

### U6(中): 観測による belief の変化で予約を消す規則が無い。「GJI では追随が起きない」は誤り

- 根拠:
  - 送信を伴わずに belief が開へ動く経路がある: mozc-shm の追随(cap を過ぎた後、`note_own_send` が打たれない
    `mozc_target=None`、物理のモードキーの予測で supersede された場合〈`mozc_shm.rs` の `classify_own_request`、
    `superseded` の枝〉)、`ir_follow_direct_mode_key_read`、`KeyEffectPredicted`。後の 2 つは共有メモリの無い GJI でも働く。
  - belief が開に動いた後に閉の再送をすると、IME は閉・belief と Engine は開になる。BUG-249 の逆向きの食い違いを
    awase が作る。
- 要求:
  - 判定の時点と実行の時点で、`effective_open`(または `desired_open`)が予約の向きと違えば予約を捨てる。表に足す。
  - 決定5 の「共有メモリの無い GJI では、この保留も追随も起きない」を、「mozc-shm の保留・追随は起きない。他の経路の
    追随は上の規則で扱う」に直す。

### U7(中): `key_seq` が進んだことは、VK_IME_OFF が届いた証拠にならない

- 根拠:
  - BUG-249 の成功した回で `key_seq` が 2〜5 進んだのは、VK_IME_OFF と前後の Ctrl の合計。取りこぼしが短くて、
    VK_IME_OFF だけが落ち、Ctrl の復元(+6 ms)や送り直した Ctrl↑(+67 ms)が届けば、`key_seq` は進むが IME は開のまま。
  - 基準の `key_seq` を送信の後に読むと、Mozc が既に処理していて進まないことがある(この場合は再送するだけで安全側)。
- 要求:
  - 取り消しの条件を「送信の前に読んだ `key_seq` より進み、かつ同じ読みで `tsf_open`(または `effective_open`)が閉」にする。
  - 基準は送信の前に読む、と書く。

### U8(中): キューに積んだ後、実行までの間の再確認が無い。「再送したら予約を消す」がいつか決まっていない

- 根拠:
  - `executor.rs:178-205, 236-247`: 前の ReinjectKey が guard slot に park されると、後ろの再送も待つ。確定キーは
    `has_pending_tsf_work` が下りるまで待つ(`executor.rs:281-297`)。その間にフォーカス・押下・belief が変わりうる。
  - `handle_wm_drain_output_queue` は複数の打鍵を 1 回で処理する。積んだ時点で予約を消さないと、同じバッチの 2 打目も
    再送を積む。
- 要求:
  - 積んだ時点で予約を「発行済み」にする(2 回目は積まない)。実行の時点で、決定4 のすべての条件(窓・focus 世代・期限・
    U3 の数・U6 の belief・押下)を確かめ直し、外れていれば送らずにログを出す。表で固定する。

### U9(低): 判定の位置の記述が実コードと少しずれる

- 根拠:
  - `message_handlers.rs:173` の `hold_on_delivery` と NonText の間に、`[[keymap]]` のラッチ(`:184-204`)と `Nested` の
    素通し(`:206-210`)がある。ADR はこの 2 つを挙げていない。
  - `key_pipeline.rs:101-118`: 判定の位置より後にも保持がある(`resume_hold_on_key`、`key_effect_open_hold_on_key`、
    `kp_stage_half_width_return`)。保持された打鍵は再生で再び `deliver_key_event` を通るが、予約は既に発行済み。
  - 判定は `process_key_event` より前で 1 回だけ行うので、同じ打鍵の処理の中で立った予約は、規則が無くても見えない。
- 要求:
  - 位置を「`hold_on_delivery` の直後、keymap のラッチ・`Nested`・NonText・keymap・post_bypass の早期 return より前」と
    正確に書く。`kp_run_inner` の中の保持は「再送の後に保持される。順序は崩れない」と書く。
  - 決定2 の「同じ打鍵の処理の中で予約が立った場合」は、「判定は処理の前に 1 回。その時点で生きている予約だけを見る」に
    置き換える。

### U10(中): 時機の打鍵自身が明示の押下のとき、1 打鍵に逆向きの書き込みが 2 つ出る

- 根拠:
  - `208-*.md:51`: 「1 押下につき書き込みは 1 回(向きを問わない)」。BUG-113 の二重送信を防ぐための規則。
  - 次の打鍵が Ctrl+変換(Engine の `SetOpen(true)`)なら、再送の VK_IME_OFF と押下の VK_IME_ON が続けて出る。
    結果は開で正しいが、再送は不要で、GJI の TSF に逆向きの送信を 2 つ重ねる。
  - 決定6 の「再送は押下の決定の外」は、この場合に成り立たない。全列挙テストは押下 1 つの `Delivery` を見るので、
    これを検出しない。
- 要求:
  - 時機の打鍵が、絶対キーで書く(または A1 の絶対キーを Allow する)明示の押下なら、再送せずに予約を捨てる。
    トグルのキーと IME 以外のキーだけを再送の時機にする。役割(`key_shadow_action`・Engine の `matches_ime_*`)で判定する。
  - 決定6 にこの場合を書く。

### U11(中): 閉じる向きの再送も、`on_ime_applied` の後処理(Chrome の FocusChange の区別・cold 化)を通らない

- 根拠:
  - `tsf/ime_mode_fsm.rs:51-55, 186-196`: VK_IME_ON/OFF の送信の後 100 ms の FocusChange は `last_vk_send_ms` で区別する。
    `on_set_open_applied`(`platform.rs:1090`)を通らない再送の後の FocusChange では、状態が Unknown に戻る。
  - `platform.rs:1106-1115`: `SetOpen(false)` でも composition を cold にする(`ColdReason::SetOpenFalse`、
    「warm+TSF Enter leak」対策)。
  - ADR は T7 でこれらを開く向きの除外理由にしたが、閉じる向きの再送が通らないことには触れていない。
- 要求:
  - 閉じる向きでこれらを通さなくてよい理由を書くか、`ImeModeFsm` の送信時刻と cold 化だけを再送でも行う(belief と
    `applied` には触れない)。Chrome で再送が FocusChange を起こし、focus の処理(PR #809 の窓切替の保持など)を
    動かさないかを測ることに足す。

### U12(低): 窓 ≦ 2000 ms の上限が残す範囲と、develop で再現しなかったときの扱いが書かれていない

- 根拠:
  - 決定3 は窓を `MOZC_OPEN_CLOSE_SETTLE_MS`(`tuning.rs:121`、2000 ms)以下にする。閉じる押下の後、2 秒より後に最初の
    打鍵をする回は守られない。
  - 測ることの最初の項目(develop での再現)が否だった場合に、この ADR をどうするかが無い。
- 要求:
  - 測る分布から、2000 ms より後の回の割合を出し、範囲外として書く。
  - develop で再現しない場合の扱い(実験ビルドの mozc-direct 側の問題として閉じる、など)を未決に書く。

### U13(低): 事実の記述の細部

- `mozc_shm.rs:529-575` は 2 つある同名のファイルのうち `crates/awase-ime-core/src/state/mozc_shm.rs`(`classify_own_request`
  は 531-578 行)。パスを書く。
- 決定4 の「develop の `ShmState` は `key_seq` を読んでいない」: `ShmState` には無いが、`CompositionFields::key_seq`
  (`awase-ime-core/src/state/mozc_shm.rs:158`)を `observer/mozc_shm.rs:200` の `ComposeBlock` で既に読んでいる。これを使う、と書く。
- `ime.rs:141-146`(Win)・`ime.rs:149-151`(Alt)・`ime_controller.rs:161-163`・`hook.rs:2051-2055`・`208-*.md:51` は合っている。
