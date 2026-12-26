# ADR-299 Opus 敵対的レビュー round1

対象: `05174293`(ブランチ `docs/bug249-ime-key-blackout`、origin/develop `7bc23205` から分岐)の
`docs/adr/299-idempotent-ime-key-echo-before-next-key.md` と `docs/known-bugs/BUG-249.md`。
コードの行番号は origin/develop `7bc23205` のもの。

結論を先に書く。

- **決定2 の順序の保証は、実コードと違う前提で書かれている**。hook はすべてのキーを消費し(`hook.rs:2055`)、素通しも
  engine スレッドが `enqueue_reinject` で SendInput し直す。「hook の中で送った VK_IME_OFF より打鍵が先に届く」経路は無い。
  再送をどこで、executor のキューに対してどの順で送るかを決め直す必要がある(T1)。
- **「IME のキーで取り消す」は誤り**。トグルのキーや NICOLA の親指キー(無変換・変換)では逆向きに働くか、再送が起きない。
  IME のキーも「再送してから通す」打鍵に含める方が正しい(T2)。半角英数トグル(ADR-245)など awase 自身の送信で
  予約を取り消す規則も無い(T6)。
- **動機となった実測の読み方に誤りがある**。無変換↑は Engine が消費していて OS へ送っていない。物理キーも awase が
  SendInput し直している。このため「130 ms 以上続く」「送り方の問題ではない」は根拠にならない。記録は develop に
  無い MozcDirect 入りの実験ビルドのものだ(T3・T4)。
- 開く向きの再送は観測された失敗が 0 件で、warmup・cold-start の再発ファミリーを踏む危険がある。まず閉じる向きだけで
  実装すること(T7)。ADR-208 の「1 押下につき書き込みは 1 回」との関係も ADR に書いていない(T5)。

---

## 事実誤認

### T1(致命的): 決定2 の順序の保証は、存在しない経路を前提にしている

- 根拠:
  - `hook.rs:2051-2055`: hook は `HOOK_KEYS.produce(event)` に積み、通常は**常に `LRESULT(1)` で消費する**。
    素通しの判定と再送は engine スレッドが行う。
  - `runtime/message_handlers.rs:271-276`: `process_key_event` が `PassThrough` を返すと `enqueue_reinject` する。
    `executor.rs:315-336` の doc(2026-09-05 訂正)も「`CallNextHookEx` で OS に直接届く経路は存在しない」と明記する。
  - `executor.rs:9-10, 101-104`: Relay が唯一のモードで、Filter モードは 2026-07-06 に撤去済み。「フック内で OS API を
    一切呼ばない」。
  - ADR は「素通しの打鍵をそのまま通すと、hook の中で送った VK_IME_OFF より先に OS へ届く。そこで打鍵を一度 `Consumed` にし…」
    と書く。実際には、打鍵は最初から消費されて ReinjectKey になっている。一方で、再送を hook スレッドから送る設計は
    Relay の不変条件に反する。
- 本当の順序の問題は別にある。
  - (a) 再送を engine スレッドで同期に SendInput すると、executor のキューに先に積まれた効果を追い越しうる。
    `guard_held` に park された ReinjectKey(`executor.rs:178-205`)、先行するローマ字の出力などだ。
  - (b) `deliver_key_event` には、Engine の前で処理を終える早期 return がある(`message_handlers.rs:205-262`)。
    NonText の素通し、`[[keymap]]`(`consume_keymap_match`)、`[[post_bypass]]` だ。`kp_run_inner` に置くと、
    これらの打鍵は再送の時機にならない。
- 要求:
  - 再送を executor の FIFO に積む Effect(新しい `InputEffect` の腕)にする。打鍵自身の ReinjectKey や Engine の効果より
    前に積み、キューの中の順序で保証する。同期で送るなら、キューと guard slot が空であることを前提として書き、
    空でないときの扱いを決める。
  - 時機の判定を置く 1 か所を、ファイル:関数で指定する。保持(T12)の後で、上の早期 return より前の位置になる。
  - 決定2 の「閉じる向き/開く向き」の 2 つの説明は、この 1 つの規則に置き換える。

### T3(高): BUG-249 の「届かなかったキー」の解釈が、awase の配送経路と合っていない

- 根拠:
  - `src/engine/engine.rs:507-522`: Engine が消費した KeyDown の KeyUp は、`UpDuty::Consume` で消費される。Ctrl+無変換
    (`keys.ime_off`)の無変換↓は Engine が `SetOpen` に使って消費する。このため**無変換↑は、成功した回も失敗した回も
    OS へ送られない**見込みが高い。ADR の「132 ms 後の物理の無変換↑も届いていない」(背景の表、却下した案の 1 つ目)は、
    届かない状態が続いた証拠にならない。残る下限は Ctrl↑ の +66 ms だけだ。
  - T1 のとおり、物理の Ctrl↑ も awase の SendInput(`enqueue_reinject`)で OS に届く。BUG-249 の「awase が注入した
    キーも物理キーも同じように落ちているので、awase の送り方ではない」は成り立たない。届かなかったキーも、届いた
    次の文字も、すべて awase の SendInput だ。
- 要求:
  - awase.log で、失敗した 4 回の無変換↑・Ctrl↑ が実際に再送されたかを確かめる(`[reinject]`・`[engine-input]` の行)。
    BUG-249 の「分かっていること」と、ADR の背景・却下した案の 1 つ目を直す。
  - 「awase の engine スレッドがその間止まっていた」「awase の SendInput がまとめて落ちた」という仮説を、原因の候補に
    戻す。ADR-298 の記録係の schema 2(`WM_NULL`)に加え、同じ時間帯の awase 側の SendInput の戻り値と、
    `[ime-io]` の時刻も突き合わせる。
  - 「一定時間後の再送は一緒に落ちる」の根拠は、66 ms の下限で書き直す。この案を却下する理由が「利用者の打鍵の方が
    確実に届く」だけになるなら、そう書く。

### T4(高): 記録は develop に無い MozcDirect 入りのビルドのもの。決定1 の除外理由も develop では成り立たない

- 根拠:
  - `crates/awase-ime-core/src/state/actuation_chain.rs:140-147`: develop の `WriteMechanism` は ImmCross・GjiDirect・
    MsImeDirect の 3 つだけ。BUG-249 の `[mozc-direct] cmd_window_handle の(tid,pid)不一致` を出すコード
    (`cf23417b` 以降)は、`origin/exp/mozc-direct-actuation-step2`・`origin/ci/mozc-direct-chrome` にしか無い
    (`git merge-base --is-ancestor 372b8680 origin/develop` → 偽)。
  - `mozc_shm.rs:459-465`: develop の `OwnSend.nonce` は常に `None`。nonce/ack による確認は未実装。
- 要求:
  - BUG-249 と ADR の背景に、記録したビルド(ブランチ・コミット)を書く。MozcDirect の試行は送信の前に PostMessage と
    待ち時間を足すので、失敗の再現条件に効いていないとは言えない(herdr の 3 回はすべてこの経路)。
  - 決定1 の「mozc-direct(nonce/ack で確かめられる)」を消すか、「develop に入ったら」という条件付きにする。
  - develop のビルドで同じ記録を取り、失敗が再現するかを確かめてから閾値の測定に進む。

---

## 不変条件・既存の設計との矛盾

### T5(高): ADR-208 の「1 押下につき書き込みは 1 回」「同じ押下内の再試行はしない」を破る。改訂を明記していない

- 根拠:
  - `docs/adr/208-*.md:51`: 「1押下につき書き込みは1回(向きを問わない)」「同じ押下内の再試行はしない。次の押下で直る=INV-L2」。
  - 同 `:60`: 全列挙テスト(`state/explicit_press.rs`)は「絶対キー1回」を固定している。
  - ADR-299 は「`PressLedger` の予約は取らない(…別物として)」と書くだけだ。
- 要求:
  - ADR-208 の該当の文に例外を加える改訂を、この ADR の決定として書く。「GjiDirect の絶対キーに限り、送った後の
    最初の打鍵の直前に 1 回だけ再送する。押下の書き込み(`Delivery`)の外の動作として扱う」といった内容になる。
  - 全列挙テストのオラクルに再送を入れるか、入れない理由(打鍵の時点で起きるので押下の決定の外にある)を書く。

### T6(高): awase 自身の別の送信で予約を取り消す規則が無い。半角英数トグルが壊れる

- 根拠:
  - `hook.rs:1655-1657`: awase 自身の注入(`IME_KANJI_MARKER` など)は、分類の前に `CallNextHookEx` で返る。決定4 の
    「IME のキーの押下(物理・注入を問わない)」は、awase 自身の送信を見ることができない。
  - 次の経路が予約を見ずに IME を動かす。
    - ADR-245 の半角英数トグル: 左 Shift の単独タップで、`send_ime_mode_key_with_shift_release_prefix`
      (`ime.rs:194`)が `VK_DBE_ALPHANUMERIC` を送る。Shift は修飾キーなので、決定2 の時機にも決定4 の取り消しにもならない。
    - drift correction(`ImeController::apply` 経由)。
    - ImmCross の書き込み。
    - `kp_restore_kana_from_half_width`(`ime.rs:1676`)。
  - 例: 開く押下の後に Shift のタップで半角英数にし、`abc` と打つ。最初の `a` の前に VK_IME_ON が再送される。
    `tsf/ime_mode_fsm.rs:9`・`tsf/observer.rs:229` は「VK_IME_ON の後に GJI がひらがなへ移る」と書いている。
    そうなら、トグルが黙って外れる。
- 要求:
  - 「awase が開閉・モードを動かす目的で送ったもの(機構を問わない)」で予約を取り消すか置き換える。取り消しの入口は、
    既にある打刻(`hook::note_ime_actuation_send`〈`ime.rs:172`〉、`note_own_send`、`note_imm_cross_write`)に寄せる。
    再送自身の打刻は除く。
  - べき等の確かめ(測ること)に「VK_IME_ON が、開いている IME の入力モード(半角英数・カタカナ)を変えないか」を加える。

### T7(高): 開く向きの再送は観測された失敗が 0 件で、warmup・cold-start の再発ファミリーを踏む

- 根拠:
  - BUG-249 の 4 回はすべて閉じる向きだった。開く向きの取りこぼしの記録は無い。
  - `tsf/ime_mode_fsm.rs:51-55, 186-196`: Chrome では VK_IME_ON/OFF の送信で FocusChange が起きる。送ってから 100 ms は
    `on_set_open_applied` が打った `last_vk_send_ms` で区別している。再送は `on_set_open_applied` を通らないので、
    この FocusChange で `ImeModeFsm` が Unknown に戻る。
  - `platform.rs:1106-1115`: `SetOpen(true)` では composition を cold にする。再送はこれを通らない。
  - VK_IME_ON の eager warmup は ADR-212 P4 で、確定キーと重なる送信は BUG-70 で、それぞれ撤去された
    (`platform.rs:1031-1035`)。再送は、全体の約 97% を占める**成功した回**でも、最初の打鍵の直前に VK_IME_ON を送る。
  - probe や回収の最中なら、`state/deferred_gate_plan.rs` の退避の判断を通らずに送ることになる。
- 要求:
  - 第 1 段は閉じる向きだけを実装する。開く向きは、Chrome・WezTerm・VS Code × GJI のソークでリテラル化
    (BUG-002 型)が増えないことを確かめてから足す。ADR-212 P4 の合格条件と同じ形にする。
  - 開く向きを入れるなら、`on_set_open_applied` と cold 化を通すか、通さない理由を書く。probe・回収の最中は
    `plan_blocking` で退避する。

---

## 分類の欠陥

### T2(高): 「IME のキーで取り消す」は、トグルのキーと親指キーで誤る

- 根拠:
  - 閉じる押下が届かず、IME は開いたまま、belief は閉とする。利用者が開けるつもりで半角/全角(トグル)や Alt+` を押すと、
    取り消しの後にトグルが届いて**閉じる**。利用者の意図の逆になる。再送してからトグルを通せば、意図どおり開く。
  - 絶対キー(ひらがな・英数)は、再送の後に通しても結果は変わらない。ADR が懸念する「開け直しを閉じる」は、
    再送をキーの**前**に送れば起きない。
  - NICOLA の親指キー: 開く向き(Engine が有効)では、無変換・変換は親指シフトとして Engine が消費する。IME には届かない。
    親指を先に押す同時打鍵は多いので、取り消しのせいで開く向きの再送がほとんど起きない。
  - `keys.ime_on/off` などには任意のコンボを割り当てられる。awase の判定は役割で行っている
    (`enrich_key_role`・`key_shadow_action`・`engine.matches_ime_off`)。VK の一覧で分類する決定2・4 は、これと食い違う。
- 要求:
  - 修飾キー以外の物理 KeyDown(IME のキーを含む)はすべて時機とし、再送してから通す。決定4 の「IME のキーで取り消す」は消す。
  - 取り消しを残すなら、VK の一覧ではなく、その打鍵の役割(Engine の SetOpen・shadow の書き込み・IME へ素通しして
    開閉を動かすか)で判定する。親指キーとして Engine が消費する打鍵は、取り消しではなく時機にする。

### T11(中): Ctrl・Alt・Win を押したままの打鍵を時機にすると、送信が失敗するか、Alt 付きで送られる

- 根拠:
  - `ime.rs:141-146`: Win を押している間は `send_ime_mode_key` が送らずに `false` を返す。
  - `ime.rs:149-151`: Alt は解放しない。Alt+X が時機になると、Alt+VK_IME_OFF が送られる。
  - Ctrl+C・Alt+Tab のようなショートカットは composition に入らないので、時機にする必要が無い。打鍵を遅らせる
    (Alt+Tab の ReinjectKey)害だけが残る。
- 要求:
  - Ctrl・Alt・Win のどれかを押したままの打鍵は時機にせず、予約を残す(Shift は時機に含める)。送信が失敗したとき
    予約を消すか残すかを表に書く。

### T12(中): 保持と同じ打鍵の中での発行の扱いが未決のまま。未決では実装できない

- 根拠:
  - 保持には `resume_hold`・`key_effect_open_hold`(`key_pipeline.rs:103-111`)・`focus_switch_hold`・
    `kp_stage_half_width_return`(`:114-118`)がある。
  - ime-off-rescue の Phase A(`key_pipeline.rs:74-97`): 50 ms 保留した無変換は、次の打鍵の処理の中で入れ子の
    `kp_run_inner` で発火する。`SetOpen` の送信(drain)は、その打鍵が時機の判定を通った後になる。このため、予約は
    「最初の打鍵」の後に立ち、2 打目の前で再送される。NICOLA の親指の単独タップ(`resolve_pending_thumb_as_single`)が
    次のキーで確定する場合も同じ形になりうる。要確認。
- 要求:
  - 時機の判定は「保持の後、実際に Engine または OS へ配送する直前」の 1 か所に置く(T1 と同じ場所)。保持に入る
    時点では判定しない。保持からの再生(`INPUT_DEFER.replay_later`)も同じ場所を通ることを書く。
  - 「同じ打鍵の処理の中で明示の押下が発行された」場合は、その打鍵を時機にしない。上の 2 つの経路を純粋側の表で固定する。

### T8(中): 決定1 の置き場所(`apply_mechanism`)では押下 ID も最終の向きも分からない

- 根拠:
  - `ime_controller.rs:99-104`: `apply_mechanism` の引数に `PressId` は無い。呼び出し元は、drift correction を含む
    `ImeController::apply`(`:344`)と、非同期の `fallback_write`(`open_chain.rs:506`)だ。
  - 同じ押下で shadow(非同期)と Engine(同期)が逆向きを要求した場合(`press_ledger.rs` の `ConflictEngineWins`)を
    考える。完了の順は同期が先、非同期が後になりうる。「最後に Applied になった送信」で予約を立てると、負けた側の
    向きを再送しうる。
- 要求:
  - 予約は押下 ID を知っている層で立てる(`dispatch_set_open`・`kp_shadow_actuate` からの経路)。向きは PressLedger が
    決めた最終の向きにし、それと一致する送信が Applied になったときだけ立てる。
  - 送り先は、`imm_cross_write` と同じく await の前に捕獲する(`open_chain.rs:236-241`)。`mozc_target` が `None` なら
    予約を立てないと明記する。

---

## belief と追随

### T9(中): 決定5 が挙げる追随の経路が違う。ADR-293 の保留で 2 秒までは既に止まっている

- 根拠:
  - BUG-249 の追随は `platform_state.rs:2870-2880`(`report_mozc_shm` の `follow external change`)。
  - `ir_follow_external_change`(`ime_refresh.rs:440-461`)は、ADR-205 の「外部が注入した IME キーの直後の監視窓」
    (Imm32Unavailable × GJI)だ。BUG-249 とは関係が無い。awase 自身の再送はこれを武装しない。
  - 一方、決定5 は `ir_follow_direct_mode_key_read`(`ime_refresh.rs:470-`)、drift correction、定期 poll を挙げていない。
  - `mozc_shm.rs:529-575`: 自分の送信と食い違う読みは、`MOZC_OPEN_CLOSE_SETTLE_MS = 2000`(`tuning.rs:121`)まで
    `Pending` で保留される(supersede されない限り)。BUG-249 の「1〜2 秒後に追随」は、この 2 秒と合わない。
    T4 の実験ビルドとの違いかもしれない。
  - 再送で `note_own_send` を打ち直すと、保留はさらに 2 秒延びる。
- 要求:
  - 決定5 の保留は、殻で追随を飛ばす形にしない。純粋な核(`classify_own_request`/`report_mozc_shm`)に「再送の予約が
    生きている(向き)」を事実として渡す形にし、表で固定する(ime-belief-architecture.md)。
  - 窓の長さと 2000 ms の cap の関係(窓 ≦ cap なら決定5 は不要)を書く。共有メモリの無い GJI では決定5 が何も
    しないことも明記する。drift correction については、同じ向きなら再送の代わりになる(予約を消す)、逆向きなら保留する、
    と決める。

### T10(中): 追随の保留は、awase に見えない開け直しの証拠も隠す。届いたかの判定に `key_seq` を使うこと

- 根拠:
  - 決定4 の共有メモリでの取り消しは「予約の向きへの変化を送信の後に記録した」を読みで判定する。`update_tick_ms` は
    ブロック全体の dirty の時刻(`mozc_shm.rs:505-513` の N3)で、読みはサンプリングだ。「閉じた後すぐ言語バーで
    開けた」は「届かなかった」と見分けられない。決定5 はその開け直しへの追随を止めたうえで、再送で閉じてしまう。
  - BUG-249 自身は、Mozc の `key_seq` が進んだかで成功と失敗を見分けている。develop の `ShmState`
    (`mozc_shm.rs:285-296`)は `key_seq` を読んでいない。
- 要求:
  - 送信の後に送り先のスレッドの `key_seq` が進んだら(Mozc がキーを受け取ったら)、予約を取り消す。この条件を決定4 に
    加える。ShmState に `key_seq` を加えるか、別の読みで取る。

---

## 誤った再送の場面

### T13(中): awase に見えない開閉の変化の後に、再送が利用者の意図を覆す

- 場面:
  - 言語バーや IME のアイコンのマウス操作。
  - アプリ自身が入力欄ごとに IME を切り替える(ブラウザのフォーム、パスワード欄の出入り)。
  - 同じスレッドの中でのフォーカスの移動(EVENT_OBJECT_FOCUS)。
  - 他のツールの注入。
- GJI ではどれも検出できない。決定3 は「長すぎると」と書くだけで、測る分布にこれらが入っていない。
- 要求:
  - 同じスレッドの中でのフォーカスの移動(focus 世代の変化)でも予約を取り消す。
  - 再送のたびに `[ime-echo]` の行(向き・経過 ms・時機のキーの種類・取り消しの理由)を出す。ADR-298 の記録係で
    「再送の後 2 秒以内に利用者が逆向きに直した回」を数え、合格条件に入れる。

### T14(中): 既にその向きの IME は VK と Ctrl の上げ下げをアプリへ通す。べき等の確かめの範囲が狭い

- 根拠:
  - BUG-249 の表は「Mozc は通しただけ」と書く。つまり、閉じている IME へ送った VK_IME_OFF はアプリに届く。
  - `send_ime_mode_key` は、Ctrl・Shift を押していればその解放と復元を前後に付ける(`ime.rs:148-157`)。
  - win32-input-mode の端末(Windows Terminal・ConPTY)は、すべてのキーのイベントを中のアプリへ符号化して送る。
  - 成功した回の約 97% で、この余分なイベントが毎回出る。
- 要求:
  - べき等の確かめに、win32-input-mode の端末の中のアプリ(vim・tmux)で受け取る列を加える。Ctrl・Shift を押したまま
    時機を迎えた場合も加える。

---

## 実装の範囲・検証

### T15(低): `actuation_call_guard` の記述が違う。本当の問題は、合流点の外の新しい送信口

- 根拠:
  - `lints/actuation_call_guard/src/lib.rs:66-95`: `send_ime_mode_key` は制限の対象ではない。`send_input_safe` を
    呼んでよい関数の一つとして載っているだけだ。呼び出し元を増やしても、許可リストの更新は要らない。
  - 一方で再送は `apply_sync`/`run_open_chain_async` の gate(InputRelay の `decide_gate` など)を通らない、新しい
    送信口になる。
- 要求:
  - 再送は `apply_mechanism(GjiDirect, SendVk(..), open, view)` を今の view で呼ぶ形にする。こうすれば OwnSend の打刻と
    `candidate_was_seen` の消費が揃う。
  - `architecture_guard.rs` に「再送の呼び出しは 1 か所」のテストを足す。fix-requires-evidence.md の「IME actuation
    合流点」の行にこの入口を追記する。

### T16(低): テストの置き場所

- 根拠: `ime_key_sequence_golden.rs` は `#![cfg(windows)]` で、Linux では走らない。中身も戦略の選択の golden だ。
  再送は打鍵の時点の判断なので、置き場所として合わない。
- 要求:
  - `state/ime_key_echo.rs` の純粋な表(時機・取り消し・保持・同じ打鍵の中での発行・awase 自身の送信)を主にする。
  - T1 の 1 か所と T15 のガードを `architecture_guard` で固定する。
  - 可能なら、BUG-249 の 4 回の journal を再生のテストにする。

### T17(低): 細部の抜け

- 外部が注入した非 IME のキー(スクリーンキーボード・音声入力・リモート)も、IME に入れば同じ症状になる。時機に
  含めるか、含めない理由を書く。
- `IME_KEY_ECHO_WINDOW_MS` は `#[measured(...)]` が必須だ。測定(T4 の develop での再記録)が実装より先になる。
- MsImeDirect の VK_IME_OFF はコード上べき等と書かれている(`ime_controller.rs:161-163`)。閉じる向きだけでも対象に
  するかを決める。ADR-208 の例外 4(a)(MS-IME × Chrome)とどう関係するかも書く。
