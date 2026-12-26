---
id: ADR-298
title: |-
  Mozc Readable を正解の記録にして、GJI で使う外の手がかりの精度を測る(IME の手がかりの検証の仕組み)
summary: |-
  GJI では、awase は外から見える手がかり(候補窓の SHOW/HIDE、IMM の読み、インジケーターの字形)で IME の状態を推測するしかなく、
  BUG-246・BUG-247 では手がかりの意味を実機ログから推定し直すことを繰り返した(ADR-297 の Opus レビュー 3 回で推定が 2 回外れた)。
  Mozc Readable は GJI と同じ Mozc 系で、IME の中の状態を共有メモリに出す。これを正解として、同じ時計で外の手がかりと awase が送った
  IME キーを並べる記録係(awase とは別のプロセス、Python)を作り、手がかりごとの当たり外れを数える。BUG-247 の核心(閉が届かなかったのか、
  閉じてから開き直されたのか)に答えるため、先に mozc-readable の共有メモリに開閉の変化の経路別の数と時刻を足す(段階 0)。
  分かったことは出典つきで 1 つの表に積み、GJI で予言が当たった項目だけを GJI の根拠に使う。
status: |-
  採用・段階 1 を実機で使用中(2026-12-26)。段階 0(mozc-readable `feat/shm-open-close-counts`、version 6)と段階 1 の記録係
  (`tools/ime-signal-lab`、schema 2 の `WM_NULL` の測定つき)を実装し、dragonflyg4 で 8 時間と 24 時間の記録に使った(BUG-249)。
  S1 の HIDE→SHOW の回数・S4・awase.log の突き合わせは未実装。段階 2 は未着手。
related_adr:
  - "ADR-261"
  - "ADR-265"
  - "ADR-267"
  - "ADR-268"
  - "ADR-269"
  - "ADR-297"
---

# ADR-298: Mozc Readable を正解の記録にして、GJI の外の手がかりの精度を測る

## 背景

- GJI では IME の中の状態を直接読めない。awase は候補窓の SHOW/HIDE(`win_event_obs.rs`)、IMM の読み、インジケーターの字形(ADR-261)から推測する。
  BUG-246・BUG-247 では「SHOW は変換の開始か」「閉の後に遅れた SHOW は来るか」「閉が効かなかったとき IME の中で何が起きたか」を、
  そのつど awase.log から推定し直し、2 回外れた(ADR-297 の背景)。
- Mozc Readable(ADR-265)は GJI と変換エンジン・TIP・候補窓の描画のコードが同じ系統で、共有メモリ `TipSharedState`
  (version 5、160 バイト、仕様は mozc-readable の `readable/docs/shared-memory.md`)に、開閉(`tsf_open`・`effective_open`)・入力モード・
  組成の段階(`phase`)・候補の種類(`candidate_category`)・TIP が見たキーダウンの通番(`key_seq`)・取りこぼしを補う数(`composition_start_count`・
  SUBMIT・REVERT など)を出す。
  - `update_tick_ms` は打鍵ごとの `key_seq` の書き込みでも進む(仕様 3-1、BUG-232)。開閉が変わった時刻には使えない。
  - pulse(`Local\mozc-readable-ime-changed`)は状態の項目の変化でだけ鳴る。version 4・5 の数と `key_seq` の変化では鳴らない。
- 候補窓のクラス名だけが違う(mozc の `src/base/const.h`: GJI は `GoogleJapaneseInputCandidateWindow`、Mozc Readable は `MozcCandidateWindow`)。
- 今の awase の読みは、調べる道具としては足りない。読むのは `MOZC_SHM_TIMER_MS`(500ms)ごとと打鍵の時で、pulse は待たない。
  `[mozc-shm]` の記録(`[diagnostics] mozc_shm_shadow`、既定は無効)は開閉とモードの結論が変わったときだけ。`win_event_obs.rs` は GJI のクラスしか見ない。
- **閉の行方を今の項目では決められない。** `VK_IME_OFF` は Mozc 内で `KeyEvent::OFF` になり、組成中は keymap の `IMEOff` で確定して DIRECT になる。
  その後に compartment が開へ戻される経路(アプリ・awase の drift correction・TIP のフォーカス時の処理)があると、記録係が pulse で起きた
  時点では開しか読めず、「閉が届かなかった」と区別できない。開閉の変化を数える項目が無いため。

## 決定

### 段階 0: mozc-readable の共有メモリに開閉の変化の記録を足す(version 6、追記のみ)

1. **`tsf_open` が実際に変わった回数を、変えた経路別に数える。** 数えるのは `TipInputModeManager` の各入口の中で
   `tsf_state_.open_close` の前後の値が違ったときだけ(呼ばれた回数ではない。経路 (a) の `SetIMEOpen` は `OnChange` →
   `OnOpenCloseChangedAsync` → `OnChangeOpenClose` を起こすが、そのとき `tsf_state_` は既に同じ値なので二重には数えない。
   今の `OnChangeOpenClose` は前の値を `mozc_state_`〈effective〉から取るが、数える判定は `tsf_state_` の前後で行う)。経路:
   - (a) サーバーの応答(`OnReceiveCommand`)
   - (b) compartment の外からの変更(`OnChangeOpenClose`。OS・ctfmon・アプリ・他の TIP)
   - (c) フォーカス時の読み直し(`OnSetFocus`)
   - (d) 有効化(`OnInitialize`、`ActivateEx`)
   - (e) TIP 自身の UI(言語バーの `OnItemClick` が `SetIMEOpen(false)` を書く)。書く前後にスレッドごとの印を立て、`OnChangeOpenClose` が
     印を見て (b) から外す(`OnChange` の通知が同期で来ることを前提にする。非同期なら (b) に数えられる。未確認)
   - (f) 再変換(`OnUpdateOnOffModeAsync` が `OnChangeOpenClose(true)` を呼ぶ)
2. **経路別に、最後に変えた時刻・向き・打鍵の通番を持つ。** 時刻は `QueryPerformanceCounter`(Windows 10 以降はシステム全体で一貫し、
   プロセスをまたいで比べられる)。通番は (a) では `UpdatePrivateContext` が受け取る、その出力を生んだ打鍵の `key_seq`
   (編集セッションが非同期だと、その時点の `key_seq` は後の打鍵の番号になりうる)。ほかの経路はその時点の `key_seq`。
3. **経路 (a) の compartment への書き込みの失敗を数える。** `OnReceiveCommand` は `tsf_state_` を先に変えて共有メモリに出し、compartment への
   書き込み(`UpdatePrivateContext` の `TipStatus::SetIMEOpen`)はその後で、戻り値は今は捨てている。失敗すると共有メモリは閉・compartment は開になり、
   次の `OnSetFocus` が開に戻す(記録には「(a) で閉 → (c) で開」と見える)。失敗の数と最後の HRESULT を持つ。
4. **配置と互換。** 160 バイトの後ろに 8 バイト境界で追記し、u64 を先に置く。仕様の 3-2(旧サイズへの戻り方)に「160 バイトなら version 5」を、
   4-1(読む大きさ)に「version 6 以上なら新しいサイズ」を足す。awase の本番の読み手は `version >= 2` を受け入れ、version 5 以上は 160 バイトで map するので、
   変えなくてよい。仕様は mozc-readable の `readable/docs/shared-memory.md` を正とする(ADR-265)。
5. 経路ごとに「最後の 1 回」しか時刻を持たないので、2 回の読みの間に同じ経路で 2 回変わると、時刻は 1 つ失われる(数で回数は分かる)。

### 段階 1: 記録係と突き合わせ(実機)

6. **記録係は awase とは別のプロセスで、Python(ctypes)で書く(`tools/ime-signal-lab/recorder.py`)。** 既存の読み手
   (`tools/adr265_stage2/drive_belief_exp.py` の watcher、AppContainer の経路は `tools/mozc_shm_ci/shmci.py`、mozc-readable の
   `readable/docs/examples/read_ime_state.py`)を参考にする(どれも先頭 48 バイトしか読まないので、読む部分は version 6 の全体を読むように新しく書く)。awase の本番のコードは変えない。
   - 読むスレッドは、キーボードフォーカスを持つ窓(`GetGUIThreadInfo` の `hwndFocus`)のスレッド
     (`observer/mozc_shm.rs::focus_thread_and_process` と同じ式)。読み直しは pulse と 10ms の周期だけで行う(前景の変化と
     `EVENT_OBJECT_FOCUS` での読み直しは実装していない。周期が短いので足りると判断した)。
   - pulse を待ち、加えて短い周期でも読む(pulse の鳴らない数と `key_seq` のため)。周期は待機可能タイマーか `timeBeginPeriod(1)` で 10ms を実現する
     (使わないと約 15.6ms になる)。数の時刻は最大で周期 1 回分ずれる。
   - 同じプロセスで `SetWinEventHook` を張り、候補窓(両方のクラス名)の SHOW/HIDE・前景・フォーカスの変化を記録する。
   - `WH_KEYBOARD_LL` を張り、IME のキー(`VK_IME_ON`・`VK_IME_OFF`・`VK_KANJI`・`VK_DBE_*`・変換・無変換)と修飾キー(Ctrl・Shift・Alt の Down と Up)
     だけを、注入かどうか(`LLKHF_INJECTED`)と一緒に記録する。文字のキーは記録しない。**変換・無変換は awase では NICOLA の親指キー**なので、
     打鍵ごとに残すと文字の候補が絞れる。Ctrl を押しているときか注入のときだけ記録する(Ctrl+無変換・Ctrl+変換の明示の押下と、awase の送信は残る)。
   - フックの中ではファイルに書かない(行を書き込み用のスレッドのキューに入れるだけ)。LowLevelHooksTimeout を超えると Windows はフックを黙って外す。
     キーの行には `KBDLLHOOKSTRUCT.time` も残し、フックの遅れや外れを後から見られるようにする。読み・ping・書き込みのスレッドが例外で止まったら
     `error` の行を出して記録全体を止める(黙って止まると、共有メモリが変わらない記録が「キーが届かなかった」と区別できない)。awase の `[set-open] … outcome=` は送信の結果を受けてからの行で
     送った時刻ではなく、`AppliedWithoutSendInput`(908 回中 653 回)はキーを送っていないため、送った時刻はこちらで取る。
   - 時刻は `QueryPerformanceCounter`(段階 0 の項目と同じ時計。`QueryPerformanceFrequency` も最初に記録する)と、UTC の壁時計(`GetSystemTimePreciseAsFileTime`、awase.log と突き合わせるため)の両方。
   - 出力は JSON Lines。窓のタイトルと打鍵の文字は記録しない(クラス名・プロセス名・スレッド ID だけ)。
   - **schema 2(`WM_NULL` の応答時間、BUG-249 で追加)。** 開閉のキー(`VK_IME_ON`・`VK_IME_OFF`・英数・ひらがな・半角/全角)の Down のたびに、
     別のスレッドが、そのときフォーカスを持つ窓へ 1.5 秒間 50ms ごとに `WM_NULL` を `SendMessageTimeoutW`(`SMTO_ABORTIFHUNG`、2 秒)で送り、
     応答時間を `ping` の行に残す。`GUITHREADINFO.flags`(メニュー・移動/サイズ変更のモーダルループ)も残す。キーが IME に届かない間、
     アプリのスレッドが止まっていたのかを見る。測っている間に来た起点は 1 行にまとめる(`merged_triggers`)。
     **ping はアプリのスレッドに送るメッセージを増やすので、測る対象を変えうる**(BUG-249 では schema 2 にした後の 24 時間で失敗が 0 だった。
     ping が効いたのか、たまたまかは区別できていない)。`--no-ping` で送らない記録を取り、交互に比べる。
7. **突き合わせのスクリプト(`tools/ime-signal-lab/analyze.py`)** は記録係の JSONL を主に、awase.log は awase の判断(`[set-open]` の outcome・`[drift]` の再送・
   `[gji-*]`)にだけ使う。出力に awase.log の文字(`[key-output]` の `romaji=`)を写さない。最初に測るもの:
   - **S1 候補窓の SHOW**: SHOW の時刻と `composition_start_count` の増加の差。変換の途中の HIDE→SHOW の回数(未実装)。
   - **S2 閉のキー**: 記録係が見た注入の `VK_IME_OFF` から、`tsf_open` が 0 になるまでの時間を、送った時点の `phase`・`candidate_category` ごとに。
     結果を次の表で分ける(段階 0 の経路別の数を使う)。

     | 観測 | 解釈 |
     | --- | --- |
     | `key_seq` が増えず、(b) が閉にした | OS か ctfmon が `VK_IME_OFF` を処理して compartment を直接書いた(TIP にキーは届かない) |
     | `key_seq` も (b) も増えない | TIP にも compartment にも届いていない |
     | `key_seq` が増え、(a) が閉にし、以後閉のまま | Mozc の `IMEOff` で正常に閉じた |
     | (a) が閉にし、書き込みの失敗が増え、(c) が開にした | compartment への書き込みが失敗し、フォーカス時に開へ戻った |
     | (a) が閉にした後、(b) か (c) が開にした(書き込みの失敗なし) | 閉じてから外かフォーカス時の処理が開き直した |
     | (a) が閉にした後、(a) が開にした | Mozc が開き直した(awase の drift correction の注入の `VK_IME_ON`・`[drift]` と突き合わせる) |
     | `key_seq` と `key_eaten_count` が増え、(a) が増えず、開のまま | TIP がキーを食べたが閉にしなかった(Ctrl が押されたままで `Ctrl+OFF` になった可能性。同じ時刻の修飾キーの記録を見る) |
     | `key_seq` と `key_passed_count` が増え、開のまま | TIP がキーを食べずに素通りさせた |
     | `submit_terminated_count` が増え、開のまま | アプリ(Edge)が組成を打ち切った(BUG-247 の対立仮説) |

     注: `IMEOff` は確定(`Commit`)してから DIRECT にする。確定はサーバーの応答の `result` 経由なので、SUBMIT の数は増えない。
     Mozc の keymap は修飾キーまで完全一致で引き、ms-ime の keymap にあるのは修飾なしの `OFF` だけなので、Ctrl+無変換の Ctrl が TIP の読む時点で
     まだ押されていると `IMEOff` にならない(awase は `send_ime_mode_key` で Ctrl を一時的に離すが、間に合うかは未確認。BUG-247 の対立仮説)。

     判定に使う読みの窓は 300ms(BUG-249 の失敗の定義と同じ)と、次の IME のキーの Down の手前の、早い方まで。窓の中で一度でも
     `tsf_open=0` を読めたら閉じたとする(経路ごとに最後の 1 回しか持たないので、閉じた後に同じ経路 (a) で開け直すと、窓の最後の読み
     だけでは閉が消える。利用者がひらがなキーで開け直す回がこれに当たる)。送る前から閉の回は別に数える(`already_closed`)。
   - **S3 閉の後の遅れた SHOW**: 閉が効いた後に、閉の前の組成の SHOW が来た件数(ADR-297 の決定 1 の前提)。
   - **S5 `WM_NULL` の応答**(schema 2): 応答時間の分布と、S2 の各件の近くの最大の応答時間。
   - **S4 字形**(未実装): インジケーターの字形の観測(ADR-261、`indicator_evidence.rs`)と `tsf_open` の一致率。字形は GJI でも読めるので、移し替えが効けば GJI の開閉を
     直接見る手段になる(字形が TIP の言語バーの項目由来で Mozc と GJI に共通かは未確認。これも確かめる)。
8. **失敗の定義は記録係の側に置く。** 「注入の `VK_IME_OFF` の後 N ms(段階 1 の分布から決める)以内に `tsf_open` が 0 にならない」。
   Mozc Readable の上では awase の振る舞いが GJI と違う(`[gji-*]` の C1 は動かず、ADR-268 の共有メモリの読みが働き、閉が効かなければ drift correction が
   再送する)。awase の再送(`[drift]`)を記録に並べ、最初の閉のキーの結果だけで数える。
9. **実機の手順**: dragonflyg4 を Mozc Readable に戻し(BUG-246 の D1、所有者の操作)、段階 0 の版を入れ、記録係を常駐させて、ふだんの使い方で数日分を取る。
   最初の問いは「BUG-247 と同じ失敗(閉が効かない)が Mozc Readable × Edge でも起きるか」。起きなかったとき「GJI に固有」と結論するのは、
   S2 の前提(閉のキーが同じ状態から同じ頻度で送られている)が GJI の記録とそろっているときだけにする。

### 知見の表と GJI への移し替え

10. **表は `docs/ime-signals.md`(frontmatter なし、`docs/` 直下の一般の文書)。** 行は手がかり、列は「Mozc Readable で測った値」「GJI での予言と結果」
   「出典(記録の日付・run ID、GJI の版、Mozc Readable の基にした Mozc のコミット)」「使っている ADR・BUG」。
11. **移し替えは予言で確かめる。** 「外の出方がそろう ⇒ 中の解釈も同じ」とはしない(同じ外の出方を生む中の仕組みが複数ありうる)。Mozc Readable で
   仮説を立てたら、仮説ごとに GJI で違う外の出方になる操作(例: 閉の後に Esc・BS・別のキーを送る)を決め、GJI でその出方を確かめた行だけを
   「GJI で確かめた」とする。GJI の I/O の手がかり(`gji_recent_write`)は Mozc 系では閾値に届かず(ADR-269、`ConverterTarget::NoEvidence`)比べられないので、表に入れない。
12. **段階 2(CI)**: 段階 1 で測るべき状態が分かってから、`edge_gji_off_ci` の Edge の操作を Mozc Readable と GJI の 2 つで回す 1 回限りの検証を作る
    (結果を表に書いたら撤去する)。
13. **位置づけ**: `tools/ime-signal-lab/` は表を育てる間は常設の道具として置き、配布物に入れない。表の行が増えなくなったら(または awase の判断に
    使う知見が別の ADR に移ったら)撤去を検討する。ただし BUG-249 と ADR-299 の「測ること」(develop での再現、再送の効果)がこの記録係に
    頼っているので、それらが閉じるまでは撤去しない。記録係の結果を awase の belief や送信の判断に使うのは、表の知見を根拠に別の ADR で決める。

## 採らなかった案

- **awase の中で記録する(`[mozc-shm]` の記録を広げる)。** awase はスレッド 1 つのメッセージループで、pulse を待つには待機の仕組みを足す必要がある。
  読みの周期を短くすると本番の負荷と挙動が変わる。調べる道具のために本番を変えない。
- **記録係を Rust の bin にする。** 既存の Python の読み手を使える。この環境には link.exe が無く、Rust の bin は CI でしかビルドできない。速さが要ると分かったら移す。
- **段階 0 を後回しにする(今の項目で始める)。** BUG-247 の核心の問い(届かなかったのか、開き直されたのか、書き込みが失敗したのか)に答えられない記録を、所有者の手間をかけて数日取ることになる。
- **GJI の中を直接調べる(デバッガ・API の横取り)。** 配布版の GJI の中に手を入れることになり、保守と再現の費用が大きい。

## 制約

- Mozc Readable と GJI は、版・辞書・サジェストの設定・独自の部分で違いうる。表の「GJI での予言と結果」の列が空の行は、GJI の根拠にしない。
- 共有メモリは TIP が書く。TIP より手前(アプリの TSF の実装、例えば Edge)で起きることは、外の手がかりと SUBMIT の数からしか分からない。
- BUG-247 は素の CI では GJI でも再現しなかった(run 47716751349)。段階 2 で再現する保証は無い。実機の段階 1 を先にするのはこのため。
- 記録係のフックが物理キーを見られるのは、awase より後に入れたときだけ(後に入れた低レベルフックが先に呼ばれる)。awase を再起動すると
  awase が先になり、物理キーは消費されて記録から消える。記録からはこれを検出できないので、awase を再起動したら記録係も入れ直す。
- 記録には打鍵の文字を残さないが、IME のキーと `key_seq` の変化の時刻(打鍵の間隔)と、窓の切り替えの時刻とプロセス名は残る。記録を外へ出すとき
  (issue・PR)は、プロセス名を伏せ、打鍵の時刻を間引く。
- ADR-297 は別のブランチ(`fix/bug246-bug247-gji-unreadable`)にある。番号はそれに続けたが、マージの順序によっては索引の並びを直す。
