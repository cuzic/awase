---
id: ADR-282
title: |-
  IME の開閉と Engine の活性の belief: 小さな修正(局所修正)と、IME の保持単位ごとに主張をラッチするゼロベース案を同じオラクルで比べて決める(書き込みの根拠は belief から分ける)
summary: |-
  BUG-223(GJI の tsf-native / imm32-unavailable 窓で、IME は ON なのに Engine が OFF のまま数秒〜数十秒続き、「こうしき」が「るしき」になった)と、
  所有者の方針(2026-10-26)「IME が ON でかなモード(ひらがな・カタカナ)なら必ず Engine ON。逆は OFF」を受けた設計の比較。**決定するのは原則だけで、方式は比較の結果と所有者の判断の後に決める**。
  確定: 所有者の判断 4 件、書き込みの根拠(drift correction・授権)を belief から分ける原則(D8)、IME への書き込みの方針は変えない(D9)。
  比較する候補: (S) 今の構造への小さな修正(L1: 予測の開で `desired_open` を書く、L2: 読めない窓の窓切替で ON、L3: `IntentStore` をスレッド鍵にし予測も入れる、L4: 持ち越しを窓の種類で分ける、L5: 窓をまたぐ時刻順で `IntentStore` の古い行を無効にする)と、
  (Z) IME の保持単位(スコープ)ごとに「最後に受け入れた主張」をラッチするゼロベース案。
  測定(擬似 IME のオラクル): IME の状態を全窓で共有するモデル(shared)・全字母で msime の I1 違反 405 本が L1 で 153 本(核の最小列 36 → 0)。窓ごとに別スレッドのモデル(per-thread)・全字母では 185 本で、L1〜L3 は I1 と I2 を同時には減らさない。
  残る 153 本は嘘の観測 32・外部変更 121 で、どの候補でも観測の手段と既定の設計が要る。
  保持単位の CI 測定(各セル 2 試行、Windows Server)と実機(GJI・Windows 11、Edge)では、読める Win32 窓と Chromium の窓は独立。MS-IME × Windows Terminal は「A を開にしておくと WT が開」(一方向)。GJI × tsf-native(BUG-223 の窓)は未確定。
  実機の再現(「r;にちは」)は、窓 A に残った `IntentStore` の明示 OFF(TTL 30 秒の内側)が、A へ戻った時に `resolve_open_at` の結果を上書きした型(A の実 IME が ON だったこと自体は報告による。その理由〈B での操作が効いたか、A の OFF が届いていなかったか〉は未確認)で、L1 では消えない。
  所有者の決定(2026-10-26): (1) O3・O4 は候補 S にも要件として課す(I3・I4・I6 を S にも測る)。(2) O3 と方針が衝突したら「IME ON かつかな」を優先し、O3 の「最後の明示操作」を窓をまたぐ時刻順で定義し直す(窓 A の古い明示 OFF は、A と開を共有すると測れた向きの窓で後から ON にされた時点で失効)。(3) U11: MS-IME の EDIT → WT の開の共有には O4 を適用しない。(4) U15: 測っていない・未確定の組の既定は O4(独立)。(5) U10: 端末を ON 寄りから外さない。S′ か Z かは B0 → B1 → V0 の比較の後に決める。
  **所有者の決定(2026-10-26、V0 の比較〈§14.4〉の後)**: (O8) Z を本番へ進める。(O9) U2 を先に使う(新しいスレッドは閉で始まる)。(O10) B1c は今はしない。GJI × tsf-native は O6 の既定(独立)のまま進め、V1 の shadow の journal で確かめる。
status: |-
  **Z 採用(既定)**(2026-10-27、V2-3 PR #893 `58517793c`): Engine の入力(`InputContext` の `ime_on`・`input_mode`)を候補 Z(U2・U3 込み)から読む。IME への書き込み・drift・授権は旧の belief のまま(D8・D9)。**旧への戻し方**: `config.toml` の `[general]` に `belief_v2 = false`(起動時と設定の再読み込みで効く)。採用の判定は §14.6。実機での確認(再デプロイ)は未実施。
  起草(2026-10-26)→ Opus レビュー round 1(B2・M9・m9)→ round 2(B1・M6・m7)→ round 3(B1・M4・m6)を反映(2026-10-26)。所有者の決定 2 件(O3・O4 は S にも課す、U14 は「IME ON かつかな」を優先)と、決定 3 件(O5: U11、O6: U15、O7: U10。2026-10-26)を反映。
  構造を「ゼロベース設計の提案」から「小さな修正とゼロベース案の比較(決定は比較の結果と所有者の判断の後)」へ作り直した(round 2 RM3)。
  依存: PR #857(基準の測定)はマージ済み。PR #868(局所修正 L1〜L3 の測定)はマージ済み。保持単位の CI 測定は run 40327981441・再測定 run 40397245969(ブランチ `ci/adr282-ime-scope`。MS-IME × WT の開の共有は EDIT → WT の向きだけ 6/6、GJI × WT は未確定)、文書は PR #872(OPEN)。
  PR #854(BUG-223)は OPEN。CI 検証バッチ(§6.5)の B1a〜B1c(tsf-native の保持単位)が最優先で未実施。**S′ か Z かは、B0 → B1 → V0 の比較の後に決める**(B1 が決まらなければ §6.5 の B1a の出口。L1 は単独では O4・D8 に反して不合格、§3)。Opus レビュー round 4(M3・m5)を反映。
  **所有者が 2026-10-26 に Z + U2 を選択**(O8〜O10。V0 の比較は §14.3・§14.4、PR #874〜#881)。V1(スコープごとの追跡と shadow の配線。観測のみ)は #883・#884・#888 で develop に入った。所有者は実機への再デプロイをしないと決めたので(2026-10-27)、実機の journal は集めず、CI のオラクルの結果だけを §14.5 に書いた。V2 は所有者の指示(2026-10-27、オラクルで旧より悪い設定が無ければ事前の確認なし)で V2-1(#891、切替点を `engine_belief` の 1 か所に)・V2-2(#892、隠し設定 `belief_v2`)・V2-3(#893、既定を Z)と進めた(§14.6)。
  U1・U2・U3・U5・U8・U10・U11・U12・U14・U15 は所有者の決定で確定。U4・U6・U7・U9・U13 は提案どおりで進める(未確認。V1 で支障が出たら知らせる)。BUG-223 の区間 2・3・5 は元のログが失われ型が未検証(§1.1)。
related_adr:
  - "ADR-082"
  - "ADR-087"
  - "ADR-089"
  - "ADR-098"
  - "ADR-106"
  - "ADR-165"
  - "ADR-179"
  - "ADR-187"
  - "ADR-188"
  - "ADR-191"
  - "ADR-199"
  - "ADR-205"
  - "ADR-208"
  - "ADR-212"
  - "ADR-213"
  - "ADR-214"
  - "ADR-233"
  - "ADR-245"
  - "ADR-255"
  - "ADR-260"
  - "ADR-262"
  - "ADR-263"
  - "ADR-268"
  - "ADR-273"
  - "ADR-277"
  - "ADR-279"
  - "ADR-280"
  - "ADR-281"
---

# ADR-282: IME の開閉と Engine の活性の belief — 小さな修正とゼロベース案を比べて決める

調べた版: `origin/develop` `ebd744b6d`(§4.14 の確認は `82e00b655`。両者の間の差分は `crates/awase-windows/tests/` の 3 ファイルだけで、本番のコードは同じ。`git diff --stat ebd744b6d 82e00b655 -- crates`)。行番号は `ebd744b6d` のもの。
棚卸し: PR #858(`origin/docs/belief-zero-base-inventory` の `docs/tasks/belief-zero-base-inventory-2026-10-26/`、`ff75d5d58`)。基準の測定: PR #857(マージ済み。`37fc37e75` の `docs/tasks/belief-engine-invariant-baseline-2026-10-26.md` と golden)。
局所修正の測定: PR #868(`origin/docs/belief-local-fixes` `5efea3527` の `docs/tasks/belief-engine-invariant-local-fixes-2026-10-26.md`)。cargo はローカルで実行していない。実機のログは本 ADR の起草者は読んでいない(実機の値は team-lead の報告の転記)。
レビューの指摘への対応は §15(round 1)・§16(round 2)。

## 0. 位置づけ: 確定すること・比べること・決め方

### 0.1 確定(本 ADR で決める)

| # | 内容 |
|---|---|
| O1〜O4 | 所有者の判断 4 件(§1.4)。中身は変えない。**O3・O4 は候補 S にも要件として課す**(所有者の決定 2026-10-26、round 3 R3B1 への回答)。適用範囲の問いは U2・U3・U10・U11 |
| O3′ | **O3 の「最後の明示操作」の定義(所有者の決定 2026-10-26、U14 の確定)**: 「IME ON かつかな」と O3 が衝突したら前者を優先する。明示操作の勝ち負けは**窓をまたぐ時刻順**で決める: 窓 A の明示 OFF は、**B → A の向きで IME の開を共有すると測れた窓 B** で、それより後に ON にされた(明示 ON、表のセルで決まるモードキーの予測〈押した後の状態で記録、L1′〉、または信頼できる観測)時点で失効する。共有の表は向きつき(B → A)で持ち、共有と測れた向きだけに使う。**測っていない・未確定の組は O4(独立)を既定にし、失効させない**(O6、U15 の決定)。独立の組では、A の記録は A の状態を指すので失効しない |
| O5 | **U11 の決定(2026-10-26)**: MS-IME 本体の Win32 EDIT → Windows Terminal の向きで測った開の共有(CI 6/6、§1.4・§14.2)には O4 を適用しない。この向きでは、belief も EDIT 側の開を WT へ持ち越す(WT 側の開閉軸の初期値を EDIT 側の最新の開閉の主張にする。変換モード軸は持ち越さない)。逆向き(WT → EDIT)・閉の向き・往復は O4(独立) |
| O6 | **U15 の決定(2026-10-26)**: 測っていない窓の組・共有が未確定の組(GJI × tsf-native を含む)の既定は **O4(窓ごとに独立)**。O3′ の ON の伝播は、共有と測れた向き(今は O5 の向きだけ)に限る |
| O7 | **U10 の決定(2026-10-26)**: O2 の適用範囲はそのまま。端末(Windows Terminal・WezTerm)を ON 寄りの対象から外す変更はしない |
| O8 | **方式の決定(2026-10-26、V0 の比較〈§14.3・§14.4〉の後)**: 候補 Z(スコープごとのラッチ + 信頼表)を本番へ進める。S′ は採らない(U12 は「S が合格しなかったので Z」で確定)。移行は §9 の V1(shadow)→ V2(切り替え)→ V3(撤去)。**V1 から V2 へ進む前に、shadow の journal の結果を持って所有者に戻す** |
| O9 | **U2 の決定(2026-10-26)**: 実測の事前「awase の起動後に作られたスレッドは閉で始まる」を O2 より先に使う。条件は今の `thread_scope::should_assume_closed` と同じ(測定済みの入力設定の共有と IME の種類)。主張ではなく事前で、観測 1 つ(Low でも)・明示操作・O5 の引き継ぎで覆る(`ScopeBelief::with_new_thread_prior`) |
| O10 | **B1c の決定(2026-10-26)**: B1c(GJI × tsf-native の保持単位の実機の手動確認)は今はしない。GJI × tsf-native は O6 の既定(独立)のまま進め、V1 の shadow の journal で旧と Z の食い違いを確かめる(§6.5 の B1a の出口 (b)) |
| D8 | **書き込みの根拠を belief から分ける原則**(候補 S にも課す。今の構造でも授権 Step 4c が `desired_open`〈初期値 true・`HwndCacheRestored`・通過の揃えが書く〉を読むので、すでに満たしていない。§4.9)(ADR-087 P11 の適用)。drift correction・授権に入るのは利用者の操作(今の `UserIntentSource` の `PhysicalImeKey`・`SyncKey`・`Command`)だけで、寿命は今のまま(drift は `last_intent` と同じく窓切替・予測・通過で消える、授権 Step 1 は `IntentStore` の 10/30 秒)。belief の側をどう変えても(候補 S・Z のどちらでも)、予測・既定・lang-detect・半角英数トグル・パニックリセットは書き込みの根拠に入れない |
| D9 | IME への書き込みの方針(何をいつ書くか)は変えない。ADR-191・199・212・213 のまま |

### 0.2 比べる候補

| 候補 | 中身 | 節 |
|---|---|---|
| **S: 小さな修正** | L1(予測の開で `desired_open` を書く)、L1′(表のセルの押した後の状態で書く)、L2(読めない窓の窓切替で ON)、L3(`IntentStore` をスレッド鍵にし予測も入れる)、L4(持ち越しを窓の種類で分ける)、L5(窓をまたぐ時刻順で `IntentStore` の古い行を無効にする)とその組み合わせ | §3 |
| **Z: スコープごとのラッチ(ゼロベース案)** | belief を IME の保持単位ごとに持ち、「最後に受け入れた主張」をラッチする。明示操作は ON・OFF・修飾付きを同じ型、受け入れは信頼表と柵、不確実なときは O2 の既定 | §4 |

どちらの候補でも要るもの(候補と独立): 観測の手段と既定の設計(残る 153 本は嘘の観測・外部変更で、どの候補でも減らない。§14.2)、修飾付きのモードキーの写像表(§4.13、BUG-221・ADR-281)、CI 検証バッチ(§6.5)。

### 0.3 決め方(V0 の出口)

1. **前提の測定**: B1a〜B1c(tsf-native の窓の保持単位。BUG-223 の窓)・B2(新しいスレッドの初期状態)。結果で、窓の種類ごとに「持ち越すか」の事実が決まる。
2. **同じオラクルで比べる**: 基準の測定のオラクルを、窓の種類を混ぜた窓モデル(測った事実どおり)に拡張し(§6.2)、候補 S の各案と候補 Z を数える。I1・I2 を並べ、核の最小列・BUG-223 の列・実機の再現の列(§1.1.1、`IntentStore` の上書き型)を合否に使う。
3. **所有者の判断**: S の組み合わせが合格条件(§6.1。I1・I2 に加えて I3・I4・I6、D8)を満たせば、S を採り Z は採らない(U12)。O3・O4 を課すので、TTL で古い値へ戻る・別の窓へ持ち越す S の案は不合格になり、比べる対象は O3・O4・D8 を満たすように作り直した S′(例: L1′+L5a+D8 の調整、TTL を使わない形)と Z に絞られる。そのとき Z の部分のうち、§4.13(写像表)・§4.4 の信頼表の考え方(読めない窓 × GJI 系の IMM を反証に使わない)だけを別に採るかを決める。
   S で満たせない型が残り、Z がそれを消すと示せたときだけ Z へ進む。**Z が今より仕組みを減らせる見込みは、まだ示せていない**(§4.0)。
4. **S′ の中身(round 4 R4M1)**: I6(時間の経過だけで belief が変わらない)と D8(授権の `IntentStore` は今の TTL)を同時に満たすには、S′ は少なくとも次を今の構造に足す。
   (a) **明示意図の記録の分離**: belief 用の記録(寿命なし。O3′ の窓をまたぐ時刻順で失効)と、授権用の `IntentStore`(今の 10/30 秒)を分ける。同じ `IntentStore` を belief では寿命なし・授権では 10/30 秒にはできない。これは Z の `write_basis` の分離と同じ。
   (b) **フォールバックの後退を止める**: `resolve_open_at` の鮮度 3 秒の `derive_any`、`expires_at` で消える観測(例: `MozcShm` の 1000ms)の後の `most_recent_trusted`・`DesiredFallback` は、時間だけで別の値へ移りうる。I6 を満たすには「その窓で最後に受け入れた値」を保持する(実質のラッチ)必要がある。
   (c) 窓の組の共有の表(向きつき、L4・L5a)、(d) 押した後の状態での予測の記録(L1′)、(e) 授権 Step 4c の入力の差し替え(D8)。
   (O5・O6 により、(c) の表で共有を当てはめるのは MS-IME の EDIT → WT の開だけ。それ以外は独立。)
   **S′ と Z の差**: (a)〜(e) を足した S′ は、グローバルな `ImeModel` 1 つ + 窓の組の共有の表 + belief 用の明示意図の記録 + 最後の値の保持。Z は、これをスコープごとの表に置き換える。差は「グローバルな値を窓の組の表で持ち越し/失効させる」か「スコープごとの行を持つ」かに絞られる。I6 を課した S′ は Z に近づき、「小さな修正」とは言えない規模になる(§9.1)。

## 1. 背景

### 1.1 実機の事故(BUG-223)

`origin/fix/focus-desired-fallback-off:docs/known-bugs/BUG-223.md`(PR #854、OPEN)より。dragonflyg4(GJI、develop 43359222)で「こうしき」が「るしき」。journal の `effective-open-flip → false` のうち所有者の IME-OFF キーでない区間が 5 つ。

- (a) 区間 1・4: 単独の `DeriveMedium{ObserverPoll}`、`DeriveHigh(ImmCrossProbe)` が偽の閉(BUG-219 と同型)。
- (b) 区間 2・3・5: 観測が無く `desired_open`(前窓の false)へ後退(`DesiredFallback`)。区間 3 は直前の操作が F2。
- 未確認(BUG-223 自身): (b) の各区間の直前の明示 OFF の有無。窓切替の後も IME が ON だった理由(全窓で共有か、移動先の状態か)。
- **注意(round 2 RB1 の教訓)**: `[effective-open-flip]` の行の `decided_by` は `resolve_open_at` の根拠で、`IntentStore` の上書きは別の項目 `intent_store_override` に出る(書式は `crates/awase-windows/src/state/platform_state.rs:1254`、`intent_store_override = decision.value != shadow`)。
  BUG-223 の区間の分類が `intent_store_override` を見て行われたかは未確認(BUG-223.md の記述からは分からない)。
- **区間 2・3・5 の型は未検証(team-lead の報告、2026-10-26)**: 元の `awase.log` はサイズで回転して失われた(残っている `awase.log.old`・`awase.log.before-*` は 10/26 08:31Z 以降と 10/25 08:52Z 以降)。当時抽出した行は 200 文字で切れていて、`shadow_model=`・`intent_store_override=` の手前で切れていた。
  よって区間 2・3・5 が `desired_open` の後退(`DesiredFallback` が false)か `IntentStore` の上書きかは分からない。区間 1(単独の `DeriveMedium{ObserverPoll}`)は検証済み。
  **ハーネスの「BUG-223 の 4 本」は、今のコードに `desired-fallback` の型があることの回帰の列としては有効だが、実機の BUG-223 の事故を写しているとは言えない**(合格条件の根拠を弱めて使う。§6.1)。

### 1.1.1 実機の再現(2026-10-26、team-lead の報告の転記。起草者は `awase.log` を読んでいない)

所有者の dragonflyg4(GJI、develop `aa208a1c`。lang-detect の設定は報告では `mode=ImeOnEisu scope=All eisu_threshold=13 ja_threshold=14`。転記の誤りでないかは未確認)。
手順: 窓 A で自動の半角英数 → 窓 B で F2 → 窓 A に戻って親指シフトで「こんにちは」→ 結果「r;にちは」(最初の 2 文字が素の英数)。時刻は UTC。行は team-lead が全文を再取得したもの(検証できたのは 20:29〜20:32 UTC の 8 行)。

| # | 時刻 | 行 | 読み |
|---|---|---|---|
| 1 | 20:31:10.522 | `→ false decided_by=ExplicitIntent shadow_model=false intent_store_override=false` | 明示 OFF(`last_intent`・`desired_open=false`・`IntentStore` に A の hwnd の OFF の行、TTL 30 秒) |
| 2 | 20:31:12.585 | `→ true decided_by=DesiredFallback shadow_model=true intent_store_override=false` | 窓 B への入場。**`DesiredFallback` が true** = この時点で `desired_open` は true(1 と 2 の間で何が true にしたかは未確認。候補: 入場時のキャッシュ復元 `HwndCacheRestored`) |
| 3 | 20:31:13.976 | `[key-effect-predict] vk=0xF2 open=None mode=None track=KeyTrack{conv:Some(C19), stage:None}` | B で F2。belief が既に開なので開閉の予測は付かない(予測器は変化があるときだけ出す、`key_effect_predictor.rs:641`) |
| 4 | 20:31:16.629 | `→ false decided_by=DecidedBy { base: DesiredFallback, .. } shadow_model=true intent_store_override=true` | A へ戻る。`resolve_open_at` は true(`DesiredFallback` = true)だが、**A の hwnd に残っていた `IntentStore` の OFF の行(手順 1 から約 6.1 秒、TTL 30 秒の内側)が上書きして false**。Engine OFF |
| 5 | 20:31:17.934 | `→ true decided_by=KeyEffectPrediction` | 予測が `IntentStore` の行を消す(`platform_state.rs:361-365`)ので true に戻る。その間の 2 打鍵(lang-detect の `presses=2`)が素の `r;` |

ほかに単独の `DeriveMedium{ObserverPoll, second: None}` による OFF への反転が 2 回(20:29:08.757、0.5 秒後に true。20:32:06.059、0.7 秒後に true。BUG-223 の区間 1 と同じ型)。

**読み(round 2 RB1 で訂正)**:
- この再現の型は「**窓 A に残った明示 OFF の `IntentStore` の行が、A へ戻った時の真の ON を上書きした**」で、`desired_open` の持ち越しではない。**L1(`desired_open` を書く)では消えない**(`IntentStore` は `resolve_open_at` の結果を丸ごと上書きする)。
- A の実 IME が戻った時に ON だった理由は未確認で、2 通りある: (i) A と B が開閉を共有していて、B の F2 が A にも効いた、(ii) 手順 1 の OFF が A の実 IME を閉じていなかった。A・B の窓の種類も未確認。
- **(i) なら**、「最後の明示操作が勝つ」は窓をまたいだ時刻順で解釈すべき(B の F2 〈20:31:13.97〉は A の OFF 〈20:31:10.52〉より新しい)。**(ii) なら**、awase の明示 OFF の記録と実 IME が食い違っていて、記録を信じ続けるほど誤りが長く続く。
- **手順 1 の OFF が利用者の操作だったか**(team-lead の報告では「所有者の IME-OFF 操作」)を、ログの手順 1 の直前の行で確かめる必要がある。自動の半角英数の入り(lang-detect)が開閉軸の OFF の意図を残しているなら、それ自体が別の不具合。
- 案 Z をそのまま(スコープを per-thread、主張に寿命なし)入れると、この OFF は A のスコープに行の寿命(1 時間)まで残り、**今の 30 秒より悪化する**。今の 30 秒は、O3 と方針の衝突を時間で丸めている。
- **所有者の決定(O3′・O6)の下での扱い**: (i) の読みの列のうち、B → A の向きで開の共有が測れた組では、B で後から ON にされた時点で A の OFF は失効し、A に戻ったとき Engine は ON。**A・B が測っていない・未確定の組(GJI × tsf-native を含む)では O6 により独立として扱うので失効せず、この再現の型は残る**(§5)。ただし B の F2 は今 `open=None`(手順 3)で開の操作として記録されないので、押した後の状態での記録(L1′・§4.13-5)が要る。(ii) の読み(A の OFF が A の実 IME に届いていない)は、観測の無い窓ではどの候補でも検出できない(§2.1)。

### 1.2 基準の測定(PR #857)と局所修正の測定(PR #868)の数字(字母をそろえて読む)

| 窓モデル | 字母 | base の I1 違反(msime) | 出典 |
|---|---|---:|---|
| shared(全窓が同じスレッド) | 全字母 19 種・長さ 3 | 405 | 基準の測定・PR #868 |
| per-thread(窓ごとに別スレッド、初めての窓は閉) | 全字母 19 種・長さ 3 | **185** | PR #868(`5efea3527` の文書の表) |
| per-thread | 核の字母 12 種・長さ 3 | 9 | 基準の測定 |

- round 1 までの本文と summary の「shared 405 本、per-thread 9 本」は字母が違う数字を並べていた(round 2 RM1)。同じ全字母では per-thread も 185 本ある。
- shared の主因は `desired-fallback` 297(ON の予測が窓切替で捨てられ前窓の `desired_open` に戻る)。最小列 `key:hiragana > focus:wezterm`。BUG-223 の 4 本は shared でだけ違反。
- ハーネスの物理キーは全部 `has_shadow_action: false`・`unreadable: false`・`observable_toggle_guard: false` で予測の経路に流す(`harness.rs` の `key_mods`)。`key:ime-on`・`key:hankaku-zenkaku` で始まる列は本番と経路が違う。
- **ハーネスは実機の再現(§1.1.1)の型を今の字母で作れるか未確認**: `IntentStore` の上書きが効く列(明示 OFF → 別の窓で ON → 30 秒以内に戻る)と、窓の種類で共有が違う窓モデルが要る(§6.2)。

### 1.3 今の構造の問題(棚卸し 04-complexity の X1〜X11)

| # | 問題 | 候補 S | 候補 Z |
|---|---|---|---|
| X1 | 明示意図の保管場所が 5 つ(`desired_open`・`last_intent`・`IntentStore`・`persistent_explicit_off`・`key_effect.open`)で寿命がばらばら | 減らない(L3 は `IntentStore` の役割を増やす) | belief 側は 1 つ。書き込みの根拠(D8)に `last_intent`・`IntentStore` が残るので 5 → 3 |
| X2 | `desired_open` の意味が 8 つ混在 | 減らない(L1・L2 は書き手を増やす) | 廃止して意味ごとに分ける |
| X3 | ON と OFF の非対称(A1〜A9) | L1 で経路の非対称の一部が減る | belief 側は対称 |
| X4 | 窓切替の後処理が窓の種類ごとに別 | L2・L4・L5a で規則が増える(L4・L5a は「窓の組の共有の表」を要し、これは Z の `ScopeModel` と同じデータ) | スコープの切り替え + 既定 + 窓の種類ごとの表 |
| X6 | 優先順位が 2 層(`resolve_open_at` の上に `IntentStore`) | 残る(実機の再現の型はこの 2 層目で起きた) | belief 側は 1 層 |

### 1.4 所有者の方針と判断(2026-10-26)、保持単位の測定

方針: IME が ON でかなモード(ひらがな・カタカナ)なら、必ず Engine ON。例外は `user_enabled` が偽のとき(ほかは U1・U3)。逆に IME OFF・半角英数・直接入力なら Engine OFF。

| # | 所有者の判断 |
|---|---|
| O1 | 「かな」の範囲 = ひらがな・カタカナ。半角英数・直接入力は含まない |
| O2 | 不確実なとき(観測が読めない窓で IME の状態が分からない)は窓の種類で分ける。読めない窓は ON 寄り、読める窓は観測を信じる |
| O3 | 最後の明示操作が勝つ。ON も OFF も対称。窓切替や観測の寿命切れで古い値に戻らない。観測が反証する場合の扱いは設計する |
| O4 | 窓切替では IME の状態を窓ごとに独立させ、持ち越さない。新しい窓は、その窓の直前の記録、無ければ不確実の方針 |
| (追加) | L1 は tsf-native の CI 測定(B1a〜B1c)と O3・O4 を S に課す決定の後に決める(2026-10-26、team-lead 経由) |
| (決定) | O3・O4 は候補 S にも要件として課す(2026-10-26) |
| (決定) | O3 と方針が衝突したら「IME ON かつかな」を優先。O3 の「最後の明示操作」は窓をまたぐ時刻順(O3′、§0.1)(2026-10-26) |

**保持単位の測定**(小標本。「スレッドごと」と言い切らない):

| 出典 | 環境 | IME | A > B | 開閉 | 変換モード | 試行 |
|---|---|---|---|---|---|---|
| `191-gji-state-scope-spec.md` §2.1(run 35623301916。artifact は失効、プローブのブランチも無い) | Windows Server、SPI=0、自前の Win32 EDIT、MS-IME は IMM32 HKL として同定 | GJI・MS-IME | 同じスレッドの別欄/別窓は共有、別スレッド・別プロセスは独立 | 同左 | 同左 | 2 回 × 反復 2 |
| run 40327981441(`ci/adr282-ime-scope`、ジョブログの `SCOPE:` 行を `gh api .../jobs/{121589556404,121589557165}/logs` で確認) | Windows Server | MS-IME 本体 | edit>edit・edit>chrome・chrome>edit・wt>edit | independent | independent | 各 2/2 |
| 同 | 同 | MS-IME 本体 | **edit>wt**(B = Windows Terminal、tsf-native) | **shared-open**(A を開にしておくと WT で `ka` が `か`) | independent | 2/2 |
| 同 | 同 | GJI | edit>edit・edit>chrome・chrome>edit | independent | independent | 各 2/2 |
| 同 | 同 | GJI | wt>edit | independent | independent | **1/1**(2 試行中 1 回有効) |
| 同 | 同 | GJI | edit>wt | **inconclusive**(B で ON キーが効かない、ctl_on=mixed 1/2) | inconclusive | — |
| 実機(team-lead の報告。ブランチ `exp/ime-scope-realmachine` `37ab1cf86` で Chrome の代わりに Edge。起草者は生ログ未読) | Windows 11 23H2(ビルド 22631)、SPI=0、awase 停止 | GJI | edit>edit・edit>Edge・Edge>edit | independent | independent | 各 2/2 |
| **再測定** run 40397245969(head `8f80eec2e`、ジョブ `scope (msime)` 121833875821・`scope (gji)` 121833875179 のログの `SCOPE:` 行を確認) | Windows Server | MS-IME 本体 | **edit>wt** | **shared-open** | independent | **6/6**(ctl_direct=`ka` 6/6、ctl_on=`hira` 6/6、s1=`hira` 6/6) |
| 同 | 同 | MS-IME 本体 | wt>edit | inconclusive(対照が取れず ctl=none) | inconclusive | s1=`ka` 6/6・s3=`hira` 6/6(傾向は独立) |
| 同 | 同 | GJI | edit>wt | **inconclusive**(s1=mixed 3/6) | inconclusive(ctl_on=mixed 3/6) | **B 単独の対照も不安定**(ctl_direct=`ka` 4/6、ctl_on=mixed 3/6) |
| 同 | 同 | GJI | wt>edit | inconclusive(ctl=none) | inconclusive | 有効 3 ラウンド: s1=`ka` 3/3・s3=`hira` 3/3(傾向は独立) |
| **B1a**(run 40409165055、変種 4 つ × 6 回。§6.5) | 同 | GJI | edit>wt | **inconclusive**(4 変種とも。対照が安定しない) | inconclusive | WT の窓は全部、実行の開始時から居た 1 つの WT のプロセス(pid 3084)に開いた。同じ回の 4 セルの結果がそろい回ごとに入れ替わる。WT のプロセスの状態が閉の回(3/3)では A=EDIT の開は B=WT に伝わらない(対の読み) |
| 同 | 同 | MS-IME 本体 | edit>wt | shared-open(4 変種とも) | independent | 6/6(ON キーの scan を変えても同じ) |

- **再測定の読み**: MS-IME × WT の `edit>wt` の開の共有は 6/6 で再現した(測定済み)。GJI × WT は 6 ラウンドでも、B 単独の対照(WT で ON キーを押す)が安定せず判定できない(ハーネスの雑音か GJI の WT での挙動かは切り分けられていない)。**BUG-223 の窓(GJI × tsf-native)の保持単位は未確定のまま**で、MS-IME × WT の結果を GJI に当てはめる証拠は無い。
- 測っていないもの: GJI × tsf-native(実機・CI とも決まらず。**BUG-223 と §1.1.1 の窓の種類**)、WezTerm、UWP/XAML、同じプロセスの別スレッド、閉の向き(A を閉にして WT へ)・往復・WT の起動順(A を設定した後に WT を起動したなら「引き継ぎ」ではなく新しい窓の初期化かもしれない)、マウス・タスクバーの切替。
- MS-IME × WT の振る舞いの仕組みは未検証(TSF の keyboard open-close コンパートメントは候補の 1 つ)。**測ったのは「開の一方向」だけ**。

## 2. 不変条件(比較の物差し)

検査の語彙は `harness.rs` と基準の測定のもの。「真」は擬似 IME の、いまフォーカスのあるスレッドの状態。**窓モデルは測った事実で窓の種類を混ぜたもの(§6.2)を主にし、shared・per-thread の純粋なモデルは感度の確認として並べる**。

| # | 不変条件 | 検査の形 | 合格条件 |
|---|---|---|---|
| I1 | 真が 開 ∧ かな ∧ `user_enabled` ∧ 日本語 IME なら Engine は Active | オラクル(全列挙・ランダム探索) | 「awase の操作・窓切替・正しい観測だけ」かつ予測の外れを含まない列で 0。BUG-223 の 4 本・§1.1.1 の型の列で 0 |
| I2 | 真が 閉、または 開 ∧ 半角英数なら Inactive | 同 | 既定の区分(O2 で ON に倒した列)以外で 0。既定の区分を含めた総数を窓の種類別に旧と並べ、増える分を所有者が受け入れるか判断(U10) |
| I3 | 最後の明示操作が勝つ: スコープ S で明示操作 v の後、S に新しい明示操作・受け入れた観測が無い限り、S にフォーカスがある間の belief は v | `op(v) @S` の後に他スコープへの移動・時間・受け入れない観測を挟んで S へ戻る。v は ON・OFF | **S・Z とも 0**(所有者の決定)。**「スコープ」は測った保持単位**。O3′ により、共有(または未確定)の窓の組では、他の窓での後の ON が S の OFF を失効させる(その場合の belief は ON で、I3 の違反に数えない)。開を引き継ぐ窓での定義の細部は U11 と B1a の後(round 2 m4) |
| I4 | スコープの独立 | 変成関係(S の事象と全体の事象だけを残した列と一致) | S・Z とも、独立と測れた組(PerThread)で 0 |
| I5 | 古い観測で戻らない(settle 170ms・字形 1300ms・旧 epoch/hwnd) | 読み取り開始時刻を op より前にした観測 | 0 |
| I6 | 寿命で後退しない | `advance_ms(N)`、Z は N < `HWND_CACHE_MAX_AGE_MS`(3,600,000) | S・Z とも、N = 3,500・11,000・31,000・60,000 で違反 0(Z は 3,599,000 も)。**今の構造の `IntentStore` の TTL(10/30 秒)・鮮度 3 秒で古い値へ戻る S の案は不合格**(L3 の長い静止での悪化〈核の最小列 36 → 80〉はこれに当たる) |
| I7 | 既定・予測・awase 起点の操作は書き込みを授権しない(D8) | 授権の入力の検査、`WriteCommand` の件数 | S・Z とも 0(D8 を S にも課す)。Step 4c に届く本番の呼び出し元の列挙(§4.9)を前提にする(round 3 m5) |
| I8 | `user_enabled` が偽なら Inactive | 事象を足す | 0 |
| I9 | Engine が非活性になった瞬間に保留キーを flush | Engine の単体テスト | 維持 |
| I10 | 修飾付きのモードキー(0xF0〜0xF4 × Ctrl・Shift・Alt)で効果が 開 ∧ かな なら KeyDown の直後に Active(BUG-221)。効果の無い修飾付きで Active にしない | 格子の「届いた VK × 修飾」のセル。擬似 IME は修飾を知らない(`key_ctrl` の doc、`grid-tables/*.json` に修飾付きのセルが無い)ので拡張が要る | 0 |

### 2.1 0 にできない違反

- 外部変更 × 読めない窓、嘘の観測 × 読める窓: どの候補でも残る(§14.2 の 153 本)。
- 既定の区分: O2 の帰結。**per-thread の窓(新しいスレッドは閉で始まる)では、候補 Z の D5 も L2 と同じ向きで I2 を増やす**(L2 の実測: msime per-thread の I2 57 → 165)。避けられるのは U2(実測の事前で閉)を採った場合だけ(round 2 RM1)。
- 予測の外れ: 候補 Z・L1 では窓切替をまたいで残る(今は窓切替で消えるので偶然直る)。
- 保持単位の誤り: 真が開を共有するのに独立として持つ(またはその逆)と、I1 と I3 は両立しない(§4.1)。

## 3. 候補 S: 小さな修正

定義はすべて `ImeModel::reduce`(`crates/awase-ime-core/src/state/ime_model.rs`)と `ImeStateHub`(`crates/awase-windows/src/state/platform_state.rs`)の範囲。確かめた前提: ポーリングの停止は `explicit_intent()` = `last_intent` だけを見る(`platform_state.rs:319-321`、`runtime/mod.rs:1196,1217`)。
`KeyEffectPredicted` は `desired_open` を書かず、開閉の予測があれば現フォーカスの `IntentStore` の行を消す(`platform_state.rs:361-365`)。`resolve_effective`(`:2186`)は `IntentStore` の行があれば `resolve_open_at` の結果を丸ごと上書きする。

| 案 | 変えること | 測定(PR #868、msime) | 狙う型 | 副作用・壊すテスト |
|---|---|---|---|---|
| L1 | `KeyEffectPredicted{open: Some(v)}` で `desired_open = v`(`last_intent` は `None` のまま) | shared: I1 405 → 153、核の最小列 36 → 0、I2 35 → 31。per-thread: I1 185 → 185、核の最小列 20 → 32、I2 57 → **109** | `desired-fallback` | per-thread の窓で持ち越した ON が I2 になる。`ime_model` の 2 本・`architecture_guard` の 1 本(予測は `desired_open` を書かない) |
| L1′ | L1 を、変化があるときだけでなく、表のセルが決まっていれば押した後の状態(`after_open`)で書く | 未測定 | belief が既に開のときの F2(§1.1.1 の手順 3) | 予測器の出力の変更(`key_effect_predictor.rs:641`) |
| L2 | `reduce_focus_changed` の最後で profile が TsfNative/Imm32Unavailable(InputRelay 除く)なら `desired_open = true` | shared: I1 405 → 256、I2 35 → **99**。per-thread: I1 185 → 216、I2 57 → **165** | O2 の最小形 | 読めない窓へ移って真が閉のとき I2。`warmup_gate_focus_scope` の 2 本・`check_drift_correction_ignores_heuristic_default_alone_without_explicit_intent` |
| L3 | `IntentStore` の鍵を窓のスレッドに、予測値も記録(TTL 10/30 秒) | shared: I1 405 → 165。長い静止の字母で核の最小列 36 → **80** | 戻った窓での予測 | TTL 切れで悪化。授権 Step 1 に予測が入る(ADR-087 に反する)。`architecture_guard` の `IntentStore` の記録箇所・`random_key_walks_keep_predictions_consistent_with_truth`・`prediction_exhaustive_golden` |
| L4 | L1(または L1′)+ 持ち越しを窓の種類で分ける: 開を引き継ぐと測れた窓への入場だけ `desired_open` を持ち越し、独立と測れた窓(読める Win32・Chromium)への入場では持ち越さず窓の記録/O2 の既定を使う。**GJI × tsf-native の扱いは B1a の後に決める**(round 2 m6) | 未測定(§6.2 の混合の窓モデルが要る) | 窓の種類で違う保持単位 | 窓の種類の表が要る(今の構造に「窓の種類ごとの持ち越し規則」が 1 つ増える) |
| L5a | `IntentStore` を引くとき、**他の窓でそれより新しい明示操作(予測を含む)があれば、古い行で上書きしない**(窓をまたぐ時刻順。開を共有する窓の組に限る) | 未測定 | §1.1.1 の実機の再現(A の古い OFF の行が B の F2 の後も効く) | 開を共有しない組(読める Win32・Chromium)では誤り(B の操作は A に効かない)。組の判定は L4 と同じ表が要る |
| L5b | 予測が `IntentStore` の行を消す範囲を、現フォーカスの hwnd から「同じスレッドの全 hwnd」へ広げる | 未測定 | 同じスレッドの別 hwnd に残る古い行 | §1.1.1 の A・B が別スレッドなら効かない |

- **D8 との関係(round 3 R3M1)**: L1(予測)・L2(既定)は `desired_open` を書くので、授権 Step 4c(Blind の窓で `desired_open` を読む、`open_warrant.rs:224`)を通じて予測・既定が書き込みの根拠になり、D8 に反する。S の案は「**+ D8 の調整**(Step 4c の入力を `desired_open` から利用者の操作の値へ替える)」の形で定義し直して測る。L1 は加えて、ADR-191 決定 3 の実装の固定(予測は `desired_open` を書かない。ドリフト補正が IME へ書き戻さないため)を破る。
- **O3・O4 との関係(所有者の決定)**: L1・L2 は別の窓へ値を持ち越すので O4(独立と測れた組)に、L3 は TTL で古い値へ戻るので O3 に反し、そのままでは不合格。残るのは、持ち越しを「共有(または未確定)の組」に限り(L4)、TTL を使わずに時刻順で古い OFF を失効させる(L5a)形。
- **L5a の定義(round 3 R3M2、O6 で更新)**: 「他の窓」= B → A の向きで A と IME の開を共有すると測れた窓 B(今は O5 の向き〈MS-IME の EDIT → WT〉だけ)。測っていない・未確定の組は含めない(O6)。「明示操作」= 利用者の明示 ON/OFF・表のセルで決まるモードキー(予測を含む。押した後の状態で記録、L1′)・信頼できる観測。A の行より新しい操作があれば A の行は失効する。
  **向き**: 共有と測れた**向き**(B → A で共有を測った場合)だけで対称に失効させる(B の後の閉〈F0 の予測など〉も A の ON を失効させる)。今測れているのは MS-IME の EDIT → WT の開だけ(round 4 R4M3)。未確定の組では失効させない(O6。round 4 版の「未確定の組では ON 向きだけ失効」は所有者の決定で取り下げ)。
- **§1.1.1 を消すには L1′+L5a が要る**: B の F2 は `open=None`(開の記録が無い)ので、L5a 単独では A の OFF を失効させる操作が B に無い。
- L1+L2・L2+L3 は単独より悪い(shared: 184・194)。
- L5 の「`IntentStore` の OFF の TTL を短くする」は採らない(時間だけの規則で、実測の根拠が無い。取り下げ #5・#8)。
- **候補 S の要点**: ハーネスの `desired-fallback` の型は L1 で消える(実機の BUG-223 の区間がこの型かは未検証、§1.1)。実機の再現の型(`IntentStore` の上書き)は L1 では消えず、**L1′+L5a** が要る。O3・O4・D8 を課すと、採れる S′ は「L1′+L4+L5a+D8 の調整(TTL に頼らない)」の形に絞られ、これは「窓の組の共有の表」と「窓をまたぐ時刻順の記録」を今の構造に足すことになる(X4・X6 の 2 層は残る)。
- **S′ の規模の見当(round 4 m4、根拠のない目安)**: `ime_model.rs` に belief 用の明示意図の記録と最後の値の保持(`resolve_open_at` の後退の段の差し替え、数百行)、`platform_state.rs` に授権用の `IntentStore` との分離と `resolve_effective` の差し替え(数百行)、窓の組の共有の表(`awase-ime-core` に新モジュール、百〜数百行)、予測器の押した後の状態(`key_effect_predictor.rs`、数十行)、Step 4c の入力(`open_warrant.rs`、数十行)、壊れる既存テストの書き換え(`warmup_gate_focus_scope`・`architecture_guard`・`ime_model` の単体テストなど)。Z(§9.1)より小さいが、PR #868 の L1〜L3(数行〜数十行)よりは 1〜2 桁大きい。

## 4. 候補 Z: スコープごとのラッチ(ゼロベース案)

### 4.0 Z が簡素化になるか(round 2 RM3 の問い)

Z の状態: スコープの表(粒度は窓の種類 × IME × 軸のデータ)、信頼表(窓の種類 × IME × 証拠源、共有メモリの block の有無の軸を含む)、書き込みの根拠(D8: `last_intent`・`IntentStore` をそのまま保持)、観測プール、`Hwnd` → (pid, tid) の正規化、行の寿命、スコープごとの `key_track`、古い `ImeEvent` の再生の写像。
今と比べて減るのは belief 側の保管場所(5 → belief 1 + 書き込み側 2)と `resolve_open_at` の段・`desired_open` の 8 つの意味。増えるのはスコープの表・粒度の表・正規化。移行は `effective_open()` 161 か所・27 ファイルの分類を含む(§9.1)。
**差し引きで仕組みが減ると、今は示せていない**。Z を採るのは、候補 S で消せない型が残り、Z がそれを消すと V0 で示せたときに限る。
S′ との差は §0.3 の 4(S′ も I6・D8 を満たすには明示意図の記録の分離と最後の値の保持が要り、Z の一部と同じになる)。

### 4.1 スコープと粒度

- **粒度をデータにする**: `ScopeModel` を (IME の種類, 窓の種類, 軸) ごとに持つ。値は `PerThread`(鍵 = (pid, フォーカス先のスレッド))か `Shared`。
- **初期値は O4 のとおり `PerThread`。例外は O5 の向きだけ**: MS-IME 本体の Win32 EDIT → Windows Terminal の開閉軸は「入場時に開を引き継ぐ」(`InheritOnEntry`。開の引き継ぎだけ、直前の窓から〈round 2 RM2 の狭め方〉。変換モード軸は `PerThread`)。それ以外の向き・測っていない組・未確定の組(GJI × tsf-native を含む)は `PerThread`(O6)。
- **I1 と I3 の両立**: 粒度が真と一致すれば両立する(I3 の「スコープ」が真の共有の範囲そのものになるので、最後の明示操作 = 真を最後に変えた操作)。一致しないとき両方を満たす規則は無い(新しい窓に入ったとき、独立なら窓自身の直前の状態、共有なら全体の最新の操作が正しい。同じ入力から逆の結論を求める)。別スコープの操作を弱い証拠として伝播する案も、どちらに倒しても片方の真で外れる。よって粒度は測って決める。
- **§1.1.1 の型と Z**: A・B が開を共有するなら(i)、`Shared`(または引き継ぎ)のスコープで B の F2(押した後の状態で記録、§4.13-5)が A の OFF より新しいので勝ち、Engine は ON。独立なら(ii)、A の OFF が A のスコープに残り、Z は今(30 秒)より長く OFF を保つ(悪化)。どちらかは B1a〜B1c で決まる。
- **鍵の関数を 1 つにする**(round 1 M2): `scope_of(foreground_tid) = (pid, GetGUIThreadInfo(foreground_tid).hwndFocus のスレッド)`(前例 `crates/awase-windows/src/focus/thread_scope.rs:365`)を、明示操作の帰属(押下時点)と参照の両方で使う。WebView2・`AttachThreadInput`・別スレッドの子窓・UWP で `hwndFocus` が IME の状態を持つスレッドを返すかは未確認(BUG-91: `hwndFocus` は真の最上位とは限らない)。
  tid が取れないときは `Hwnd(hwndFocus)` に落とし、後で tid が取れたら (pid, tid) の行へ移して 1 行にする(新しい主張を残す)。
- **行の寿命**: 最後のフォーカスから `HWND_CACHE_MAX_AGE_MS`(3,600,000、`tuning.rs:223`)。新しい定数を足さないための流用で、意味は「キャッシュの鮮度」から「主張の最大持続時間」に変わる。`EXPLICIT_OFF_INTENT_TTL_MS` の doc(`tuning.rs:365-397`)は、`IntentStore` に 1 時間を流用したのを ADR-087 round4 M-A で「誤記録の最悪持続時間そのもの」と指摘されて 30 秒へ縮めた経緯を書いている。
  Z は belief 側だけで 1 時間を使い、書き込みの根拠(D8)には使わないので drift の固着は起きないが、**belief 側の誤り(§1.1.1 の (ii) の型)は最大 1 時間続きうる**。

### 4.2 状態

```rust
// 擬似コード。名前は案。
struct BeliefStore {
    scopes: Map<ScopeKey, ScopeBelief>,
    focused: Option<(ScopeKey, FocusFence, WindowClass)>,
    observations: ObservationStore,   // 今の観測プール(授権 Step 3 の入力でもある)
    globals: Globals,                 // user_enabled・is_japanese_ime・ime_kind・panic guard
    write_basis: WriteBasis,          // D8: drift の根拠(今の last_intent 相当)・授権の根拠(今の IntentStore)。寿命は今のまま
}
struct ScopeBelief { open: Option<Claim<bool>>, mode: Option<Claim<ModeClass>>, last_op: Option<ExplicitOp>, key_track: KeyTrack, half_width: HalfWidthLink, last_focused_at: Tick }
struct Claim<T> { value: T, basis: ClaimBasis, at: Tick, fence: ClaimFence }
enum ClaimBasis { Explicit { origin: OpOrigin, certainty: Certainty, press: Option<PressId> }, Observed { source, confidence }, MeasuredPrior(PriorRule) /* U2 で認められた場合だけ */, UncertainDefault(WindowClass) }
enum Certainty { Written, Predicted }
enum OpOrigin { UserKey, UserCommand, LangDetect, HalfWidthToggle, PanicReset }
enum ModeClass { Kana, Eisu, KanaInputMethod, Unknown }   // Kana = ひらがな・カタカナ(ローマ字入力)
```

- `ModeClass` と `InputModeState` の対応: `ObservedRomaji`・`AssumedRomaji{..}` → `Kana`、`ObservedEisu` → `Eisu`、`ObservedKana`(JIS かな入力方式、`src/engine/mode_state.rs:14`)→ `KanaInputMethod`(U5)、`Unknown` → `Unknown`。Engine へは今の `InputModeState` に写す。
- `applied`(ADR-098)・`force_guards`・`observe_miss_monitor`・`focus_generation_watermark` は今どおり(belief の主張ではない。窓切替の扱いも `reduce_focus_changed` のまま)。

### 4.3 更新(`evolve`)

1. スコープの決定(観測は柵が今のフォーカスと一致するとき、明示操作は押下時点の `scope_of`)。2. 受け入れ判定(§4.4。却下は journal へ)。3. 主張の更新(明示操作は `last_op` も。`OpOrigin ∈ {UserKey, UserCommand}` は §4.9 の規則で `write_basis` にも)。4. 観測は受け入れの可否によらず今どおりプールに記録(プールの寿命切れは主張に影響しない)。

### 4.4 受け入れ判定と信頼表(1 ソースの観測で成り立つ形)

前提: 観測プールはソースごとに最新 1 件(`per_source`)。`derive_any` は「新鮮な High 単独 → Medium 以上の無競合多数決(1 ソースでも可)」(テスト `derive_open_medium_single_source`)。授権 Step 3 にも `MediumConsensus{second: None}` → `SingleIndirect`(`open_warrant.rs:205-210`)。

| 新しい事象 | 今の主張の根拠 | 覆す条件 |
|---|---|---|
| 明示操作 | どれでも | 常に覆す(O3) |
| 観測 High・Medium(信頼表で反証可) | 明示操作 | 読み取り開始時刻が `fence`(op + 170ms、字形は + 1300ms)より後で、プール全体で矛盾が無い。Medium 1 つでも覆す |
| 同上 | 観測 | 読み取り開始時刻の新しいほう(同時刻なら信頼度の高いほう。ADR-233 A')。古い High は新しい Medium に勝たない(BUG-189)。BUG-219 型は信頼表で防ぐ |
| 同上 | 既定・実測の事前 | 1 つで覆す |
| 観測 Low(`FocusProbe`・`HeuristicDefault`) | 主張なし・既定 | 入る/覆す |
| 観測 Low | 明示操作・Medium 以上 | 覆さない(C-c6) |
| 信頼表で反証不可 | どれでも | 覆さない(記録だけ) |
| 時間の経過・観測の寿命切れ | どれでも | 覆さない(I6) |

信頼表(データ。初期値は今の挙動から作り、ハーネスと実機 CI で確かめる):

| 窓の種類 × IME | IMM 系(`ObserverPoll`・`ImmCrossProbe`・`FocusProbe`) | `MozcShm` | ADR-205 の監視窓 | ADR-188/244 の直接観測 | `TaskbarGlyph` |
|---|---|---|---|---|---|
| 読める窓 × GJI 系 | 反証可 | 反証可 | — | — | 設定が belief 配線のときだけ(今は `ui_max_level` が Observe で不可) |
| 読める窓 × MS-IME 本体(IMC 経路) | 反証可。**半角英数トグル中の開閉の読み(閉)は反証不可**(`half_width_alnum.rs:738-740` のコメント、CI run 39119247220) | — | — | — | 同上 |
| tsf-native・imm32-unavailable × GJI(Google 版)・Mozc 系で共有メモリの block がある | **反証不可**(BUG-223(a)・BUG-219) | 反証可(ADR-268) | 反証可(開閉の遷移のみ。今は Mozc 系を外している) | モード軸のみ(今は Mozc 系を外している) | 同上 |
| tsf-native・imm32-unavailable × Mozc 系で共有メモリの block が無い | 反証不可 | — | 未確定(U13、§4.14-2) | 未確定(U13) | 同上 |
| tsf-native・imm32-unavailable × MS-IME 本体 | 未確定(U7) | — | 反証可 | モード軸のみ | 同上 |
| InputRelay | 反証不可(`class_names.rs:192-193`「この窓由来の open 観測も belief に取り込まない」) | — | — | — | — |

- 入力中・変換中の IMM の読み(2026-12-01、CI run 46571847440、awase なし): GJI(2 プリセット)・MS-IME 本体・Mozc Readable × 読める窓・実 Chrome・Edge・Electron の 24 構成で、偽の閉・偽の開とも 0 件。ただし CI の GJI・Mozc の conv は `0x9` で、実機の偽の閉(`conv=0x19`)の状態を作れていない。表は変えない(「反証不可」の行を緩める根拠にならない)。詳細は [docs/tasks/imm-read-composition-2026-12-01.md](../tasks/imm-read-composition-2026-12-01.md)・BUG-219。awase を動かしたまま(NICOLA の注入、conv 0x9・0x19、入力中に変換を押した 21〜30ms 後の awase 自身の読みを含む、31 構成)でも 0 件だった(run 46577238640・46582145239、[docs/tasks/imm-read-with-awase-2026-12-01.md](../tasks/imm-read-with-awase-2026-12-01.md))。CI では再現しないので、表は変えない。
- round 1 で足した「共有メモリの `Held` の読みで観測の年齢を延ばす」規則は**削除した**(round 2 RM4): `MozcShm` は `BeliefPool`(`evidence.rs` の `declare_evidence!`)で授権 Step 3 の入力にならず、ADR-268 は drift の根拠からも外している。`Held` は「操作の直後で IME の処理前かもしれない」読み(`mozc_shm.rs:380-384`)で、新しい確認として鮮度を作るのは観測の偽装(`.claude/rules/ime-belief-architecture.md` の禁止パターン 2)の精神に反する。§4.14-1 への対応は「主張のラッチで失効の影響を受けない」だけ。

### 4.5 窓切替

前のスコープの行は残し、新しいスコープの行を引く(無ければ §4.6)。観測プールの柵を進める(ADR-106)。`key_track` はスコープの行に持つ(191 spec §3.4)。`applied` 等は今どおり。`write_basis` の drift の根拠は今の `last_intent` と同じく窓切替で捨てる。授権の根拠(`IntentStore`)は今のまま。
消える処理: グローバルな `desired_open` の持ち越し、`plan_tsf_cache_restore`、`apply_hwnd_cache_restore` を belief に書くこと、`reset_stale_ime_on_for_imm_broken` を belief の観測として扱うこと。
BUG-128(粗い鍵)・BUG-218(追跡の遅れ)は、粗い鍵を使わないこと・押下時点のスコープへの記録と時刻の比較で守る(`tsf_cache_restore.rs:80` の規則を一般化)。

### 4.6 不確実なときの既定(O2)

1. 読める窓: 同期の `FocusProbe`(Low)・非同期の `ImmCrossProbe` が届けば主張にする。読めなければ 2。
2. 読めない窓、または 1 で読めなかった窓: 開閉 = ON、モード = かな(`UncertainDefault`)。
- 実測の事前(「awase の起動後に作られたスレッドは閉で始まる」、`thread_scope.rs` の doc・191 spec §3.2)は、使うと新しいスレッドの読めない窓で O2 を部分的に反転させるので、決定には入れない(U2)。**per-thread の窓で I2 を増やさない条件は U2 と U10 にかかっている**(§2.1)。
- モードの主張が無い・古い根拠の `Eisu` だけのときは、開閉 ON なら `Kana`(今の `eisu_reset_on_ime_on` と experiments エントリ 26 の E4〈循環デッドロック対策〉の役割を引き継ぐ。TsfNative での効果は検証不能のまま)。
- 失敗のモード: 端末(Windows Terminal・WezTerm は tsf-native で長時間動くプロセス、英字のコマンド入力が主)で、実 IME が OFF のとき ON に倒すと `git status` などが NICOLA の仮名のローマ字として入る。OFF キー 1 回でそのスコープは OFF を保つが、行の寿命・パニックリセット・再起動で既定に戻る。BUG-200 の機会も増える。既定は授権に入れない(D8)。

### 4.7 Engine の活性の導出(O1)

`Engine::compute_state`(`src/engine/engine.rs:272`)の 4 条件のまま、`ime_on` と `input_mode` をフォーカス中のスコープの主張から作る。読める窓で窓切替の直後にモードが `Unknown` のとき、開閉が ON(主張か既定)なら `AssumedRomaji` として写す(`Unknown` のままだと読みが返るまで `NotRomajiInput`)。
PR #817(マージ済み、「窓切替直後、refresh 前の最初の打鍵を保持して再生する」)の対象の窓は未確認。

### 4.8 今の構造との対応(候補 Z を採った場合)

| 今の仕組み | Z での行き先 |
|---|---|
| `desired_open` | 明示意図の値 → 主張と `last_op`、既定 → §4.6、drift の比較 → `write_basis`、持ち越し → 無し(`Shared` の組なら 1 つの主張が続く)、placeholder → 主張なし、授権 Step 4c → §4.9、`decide_use`(`platform_state.rs:2146-2149`)→ スコープの主張 |
| `last_intent` | belief からは消え、drift の根拠(`write_basis`)として残る(寿命は今のまま) |
| `IntentStore` | belief からは消え(§1.1.1 の上書きの層が無くなる)、授権 Step 1 の根拠として残る |
| `persistent_explicit_off` | 時刻の一般則に吸収 |
| `key_effect`・`input_mode` | 主張(`Predicted`)。窓切替で消えない |
| `ObservationStore` | 残る。`most_recent_trusted`・`DesiredFallback` の段は belief では不要 |
| `HeuristicDefault` の観測 | 授権 Step 4a の入力として書き込みを残す。belief では既定・実測の事前として読む |
| `ModeKeyPassedThrough{align_desired}` | 揃える役割は不要。通過マークは読み直しの予約と drift の根拠を消す役割で残る |
| `ImeEvent` の列挙値 | journal の再生のため残す(ADR-082) |

### 4.9 書き込みの根拠(D8)と授権

**今の経路 → `OpOrigin` → belief/drift/授権の写像**(round 2 RM5。`ebd744b6d` で確認):

| 今の経路 | 今の記録 | `OpOrigin` | belief の主張(Z) | drift の根拠 | 授権 Step 1(`IntentStore`) |
|---|---|---|---|---|---|
| 物理 IME キーで `shadow_action` を持つもの(0x16/0x1A、トグル解決の 0x19・0xF3/F4、F13〜F24 の役割 Toggle) | `UserImeSetIntent{PhysicalImeKey}`(`IntentWitness::from_physical`、`evidence.rs:395-399`) | `UserKey`(`Written`) | 入る | 入る(今と同じ) | 入る(今と同じ) |
| 設定された同期キー(Shift+Space 等) | `UserImeSetIntent{SyncKey}`(`from_sync_key`、`evidence.rs:403-407`) | `UserKey`(`Written`) | 入る | 入る | 入る |
| Engine の `SetOpen` 要求(`keys.ime_*` の組み合わせ・無変換/変換の単独タップの開閉など、`on_engine_set_open_request`、`platform_state.rs:984-995`。`write_set_open_request` `:2012` も同じ `Command`) | `UserImeSetIntent{Command}` + `record_explicit_intent(.., Command, ..)` | `UserCommand`(`Written`) | 入る | 入る | 入る |
| 表引きの物理モードキー(F2・F1・F0・無変換/変換の生キー通過など。修飾付きは §4.13) | `KeyEffectPredicted`(`desired_open` を書かず `IntentStore` の行を消す) | `UserKey`(`Predicted`) | 入る | 入らない(今と同じ。予測は `last_intent` を立てない) | 入らない(今と同じ) |
| lang-detect のひらがなキー(`lang_detect_write_hiragana`、`lang_detect_shadow.rs:382`。授権を通さない一回きり、`applied` を書かない、ADR-262 D3) | 予測の経路で追随 | `LangDetect` | 入る | 入らない | 入らない |
| 半角英数トグルの出入り(ADR-107・245) | `InputModeApplied` | `HalfWidthToggle` | モード軸に入る | 入らない | 入らない |
| パニックリセット | `PanicReset` + `ForceGuard` | `PanicReset` | 入る | 入らない | 入らない(Step 0 の安全弁は今どおり) |

- `drift_correction.rs:230` の `UserIntentSource::Command` はテスト(`fn with_intent`)の構築で、本番の経路ではない。
- 旧版の `OpOrigin::Engine` は `UserCommand` に統合した(今の `Command` が Engine の `SetOpen` を含むため。分けると `keys.ime_*` が書き込みの根拠から漏れる)。

**授権の Step ごとの入力**(`open_warrant.rs:158-227`): Step 0(安全弁)・押下(ADR-208 D3)・Step 1(`IntentStore`)・Step 3(`derive_actuating`)・Step 4a(`HeuristicDefault` の観測)は今のまま。
**Step 4c に届きうる非押下の order の起案元(`ebd744b6d` で列挙、round 3 R3M1・m5)**: drift correction(`runtime/ime_refresh.rs:1030`・`:1287`)、shadow toggle(`runtime/key_pipeline.rs:1420`・`:1494`。押下 ID が載れば `press_warrant` に替わる)、Engine の判断(`state/sync_actuation.rs:365`・`:373`、`with_press(press)` で押下 ID が無いときは非押下)、InputRelay の gate の記録用(`:329`、捨てる order)。いずれも `ActuationOrder::issue`(`actuation_chain.rs:353-362`)で `issue_open_warrant` を通る。実際に Step 4c まで落ちるか(Step 1 の `IntentStore` の行・Step 3 の観測・Step 4a が無い場合)は経路ごとに未確認。
Step 4c(`OwnSsot`、Blind のとき `desired_open`)の新しい入力は未決: 今の `desired_open` は窓切替で持ち越され初期値 true を含む。`write_basis.drift` は窓切替で消えるので、そのまま使うと Step 4c は窓切替の後ほぼ授権しなくなる(round 2 m5)。**Step 4c に届く本番の呼び出し元を列挙してから入力と合格条件を決める**(未確認)。候補 S では Step 4c は今のまま(L1・L2 は `desired_open` を変えるので Step 4c の結果が変わりうる。PR #868 の `WriteCommand` は base 131〜136 に対して全変種 131〜136)。

### 4.10 半角英数トグル・戻り待ち(ADR-107・244・245)

表現はモード軸の主張(`HalfWidthToggle`・`LangDetect`)。出入りの条件は今のまま(取り下げ #6: `024ca336` のキー押下での手放しは実 Chrome × MS-IME 本体で `か` のまま・GJI の MS-IME プリセットで `ro`、revert `6b1e91b8`)。トグル中の予測は今どおり捨てる(ADR-244 M-2)。
トグルの出入りは開閉軸を触らない(MS-IME 本体のトグル中の閉の読みは信頼表で反証不可)。窓切替では離脱したスコープの行が `Eisu` と戻り待ちを持ったまま残る。BUG-220 の取り合いは `plan_rebuild_from_return_for_language_detect` のまま(前提の食い違いは §4.14-3)。

### 4.11 lang-detect・ADR-262・ADR-279

lang-detect のひらがなキーは Z の belief では `LangDetect` の主張、書き込みの根拠には入れない(§4.9)。誤判定の重さは U8。InputRelay は lang-detect の対象外(`lang_detect_shadow.rs:315`)。ADR-262 の ON の送信は主張として記録しない(「belief・IntentStore は動かさない」)。ADR-279 は受け入れ判定に打鍵列の反証の源を足す形で載る(本 ADR では実装しない)。

### 4.12 ポーリング(前提つきの案 P6)

ADR-191 決定 3 が予測を `UserImeSetIntent` にしなかった理由は 2 つ(QB1・QB2): (1) `last_intent` を立てるとポーリングが止まる、(2) `desired_open` への新イベントは `resolve_open_at` で観測に負ける。Z・L1 とも予測で `last_intent` を立てないので (1) は起きない。
P6(明示意図があってもポーリングを止めない)は別の目的の案で、今の早期 return(`runtime/mod.rs:1187-1222`)が担う役割を置き換えてからでないと採らない(experiments エントリ 13): ADR-187 の通過マークの保護、ADR-279 P0 の `drift_follow_would_ensure_timer` の起点(`:1202`・`:1219`)、「GJI の I/O 推論を drift の根拠にしない」(`:1199-1201` のコメント)、drift の周期実行の機会、「@」(BUG-113 系)との関係(未確認、§6.5 B8)。採らない場合も Z・S は成り立つ。

### 4.13 モードキーの効果の表(修飾付きを含む。BUG-221・ADR-281。候補 S・Z と独立に要る)

所有者の判断(2026-10-26): 「BUG-221 の残りは、ゼロベース設計の中でやる」。今の状態: ADR-281 の A′(GJI/Mozc 系は 0xF0〜0xF4 × Ctrl・Shift・Alt を素のキーとして予測、MS-IME 本体〈CLSID で同定〉は 0xF2 × Ctrl だけ、Win は抑止、判定は届いた VK)で修正済み・所有者の実機確認済み(Ctrl+F2)。未実施: MS-IME 本体の 0xF0・0xF1・0xF3・0xF4 × 修飾、D2'。

1. 修飾付きも、表で効果が決まるセルなら明示操作(Z)/予測(S)。決まらないセルは観測に委ねる。
2. 今の述語(`plan_key_effect_track` の `ModeKeyModifiers`)を IME ごとの写像表のデータにし、各行に根拠の種類((a) 実測の格子、(b) IME の仕様の読み、(c) IME の設定の読み取り)を付ける。修飾付きは注入学習しない(ADR-281 の却下案)。
3. D2'(GJI の F2 の後の Converter I/O で確定・取り消し)は、読めない窓 × GJI 系の開閉の観測の源の候補。まず観測のみ(§6.5 B6)。
4. ADR-281 の Shift の注意(`mode_key_follow_admits_modifiers`、`mode_key_pass.rs:265`)を引き継ぐ。
5. **押した後の状態**: 予測器は開閉を変化があるときだけ出す(`key_effect_predictor.rs:641`)。Z(と L1′)で明示操作を「最後の操作の状態」として持つには、表のセルの押した後の状態(`after_open`)が要る。round 1 版はこれを §1.1.1 の手順 3 で根拠づけたが、§1.1.1 の Engine OFF の原因は `IntentStore` の上書きだった(RB1)。手順 3 の F2 が開の記録にならなかったこと自体は事実で、L5a(窓をまたぐ時刻順)で B の F2 を A の OFF より新しい操作として扱うにも、この記録が要る。
6. 予測の入力の作り直し: `kp_predict_key_effect`(`key_pipeline.rs:1908`)の `PredictInput` は、`open` = `effective_open()`(`IntentStore` の上書きを含む)、`mode` = グローバルな `input_mode()`、`conv_raw` = `prev_conversion_mode()`、`track` = トグル中は変換モードを捨てた `key_track()`。
   「`ObservedEisu` 中の F2 が no prediction」(BUG-222 のログにも)の原因は `conv_raw`・`Indeterminate`・`observable_toggle_guard`・開閉の入力のどれかで未確認(GJI の表には `on-c10-none|hiragana → ON/0x19` がある)。Z では入力をスコープの行から作る。BUG-212 の早期 return(§4.14-4)と合わせ、「予測しない」と「段階の追跡を更新する」を分ける。

### 4.14 別セッションの Opus コードレビューからの入力 4 件(`82e00b655` で確認、症状はいずれも未確認)

1. **MozcShm の観測が打鍵中に失効しうる**: `report_mozc_shm`(`platform_state.rs:2138-2182`)は `decide_use`(`mozc_shm.rs:397-418`)が `Use` のときだけ報告し、`Held` では何も出さない。基準は `hook::last_operation_tick_ms()`(`hook.rs:345-350`、全キーと ImmCross の書き込み)。IME の状態が変わらない打鍵中は `Held` が続き、`MOZC_SHM_OBSERVATION_TTL_MS`(1000)で失効しうる。頻度は未実測(B10)。反映: Z の主張のラッチで失効の影響を受けない。S では対象外(U13 と同じく別に扱う)。
2. **`gji_evidence_absent()` が共有メモリの block の実在を見ていない**: `direct_mode_key_watch_kind_for`・`external_change_watch_applies_for`(`runtime/mod.rs:2501-2522`)は、Mozc 系(表示名の一致で GJI 系だが Google 版でない、`converter_target.rs:30-35`)なら直接読みと監視窓を外す。理由は「共有メモリが担う」だが `block_present()`(`mozc_shm_shadow.rs:34`)は見ていない。反映: 信頼表の軸、U13、B9。
3. **BUG-220 の修正の前提の食い違い**: `plan_rebuild_from_return_for_language_detect`(`half_width_alnum.rs:351-366`)は「窓 A の実 IME は半角英数のまま」を前提にし、`plan_key_stage` のコメント(`:738-740`)は「GJI の TSF 窓は持ち越す」を前提にする。保持単位の問題(§4.1)そのもの。B1 に「B でひらがなにして A に戻る」セル。コードは本 ADR では変えない。
4. **BUG-212 の早期 return が段階の追跡を飛ばす**: `key_effect_predictor.rs:594-596` の `return None` が Esc の段階の規則(BUG-162、`:610-633`)より前。反映: §4.13-6。

含めないもの(team-lead の指示どおり): Zoom の key_pacer、lang-detect の保持破棄での Shift、パニックリセットと lang-detect の保持。

## 5. O3 と方針の衝突 → 所有者の決定(O3′)

- 衝突: 方針「IME が ON でかななら必ず Engine ON」と O3「最後の明示操作が勝つ(寿命で戻らない)」は、awase の明示操作の記録と実 IME が食い違い、それを覆す観測が無い窓で衝突する(§1.1.1)。今の構造は `IntentStore` の 30 秒の TTL と、予測で行を消す規則で時間的に丸めている。
- **所有者の決定(2026-10-26)**: 「IME ON かつかな」を優先する。O3 の「最後の明示操作」を窓をまたぐ時刻順で定義し直す(O3′、§0.1)。窓 A の古い明示 OFF は、B → A の向きで開を共有すると測れた窓 B で後から ON にされた時点で失効する。測っていない・未確定の組は O4(独立)で失効しない(O6)。
- 帰結: 候補 S では L1′+L5a(+L4・D8 の調整)、候補 Z では O5 の向きだけ `InheritOnEntry`。どちらも「向きつきの窓の組の共有の表」が要る。
- **§1.1.1 の実機の再現と BUG-223 の窓(GJI × tsf-native)は未確定の組なので、O6 の既定(独立)では A の OFF は失効せず、(i) の読みでも消えない**。消えるのは、B1a〜B1c で GJI × tsf-native のその向きの共有が測れたときだけ。O6 は、端末の例(WT で OFF → Chrome で F2 → WT に戻るとコマンドが仮名になる)を避けることを優先した決定で、その代わりにこの型が残る(所有者の決定の帰結として明記する)。
- 残る限界: (ii) の読み(awase の OFF が A の実 IME に届いていない)は、他の窓での ON が無ければ失効しないので、観測の無い窓ではどの候補でも検出できない。合格条件から分けて「誤りが続いた時間」を報告する(§6.1)。

## 6. 検証計画

### 6.1 合格条件(V0)

| 窓モデル | I1 | I2 | I3・I4・I6・I7(O3・O4・D8) |
|---|---|---|---|
| 測った事実で混ぜたモデル(主)。**未確定の組(GJI × tsf-native など)は既定 O4(独立)で回して合格を要件にし、「共有」の値は感度として件数を報告する**(O6 で round 3 R3M3 の「両方で合格」を置き換えた) | 核の列(予測の外れを除く)で 0。§1.1.1 の型は **(i) の読みの列のうち、共有と測れた向きの列で 0**(未確定の組の列は O6 で失効させないので、件数を報告する)。(ii) の読み(OFF が A の実 IME に届いていない)は合格条件から外し、件数と「誤りが続いた時間」を報告。ハーネスの BUG-223 の 4 本は今のコードの型の回帰の列として 0(実機の事故の再現とは扱わない、§1.1) | 既定の区分以外で 0。既定の区分を含めた総数を窓の種類別に旧と並べる(U10・U2 の判断材料) | **S・Z とも同じ強さで 0**(所有者の決定) |
| 純粋な shared・純粋な per-thread(感度) | 件数を報告 | 件数を報告 | 件数を報告 |

- 候補 S′(O3・O4・D8 を満たす形に作り直した S)と候補 Z を同じ表に並べる。S′ が主のモデルで合格すれば S′ を採る(U12)。
- **感度の回し方(round 4 m2 を O6 で更新)**: 未確定の組を「共有」として回した場合に、既定(独立)では残る I1 違反の件数(§1.1.1・BUG-223 の型)と、「共有」にした場合に増える I2(端末の例)の件数を並べて報告する。B1a〜B1c の結果で組の扱いを変えるときの材料にする。

### 6.2 ハーネスの拡張

| 写していないもの | 扱い |
|---|---|
| **窓の種類で保持単位を混ぜた窓モデル**(読める Win32・Chromium は独立、MS-IME × WT は B1a の結果に従う、GJI × tsf-native は B1a の後) | 擬似 IME の窓モデルに窓の種類ごとの共有の規則を足す。未確定の組は両方の値で回す |
| **`IntentStore` の上書きの列**(明示 OFF → 別の窓で ON → TTL 内に戻る。§1.1.1) | 字母に「30 秒以内の往復」と、必要なら `advance:11000ms`・`31000ms` を足す |
| hwnd キャッシュ復元・TSF の ON キャッシュ復元 | 旧の比較用に写す(B7 を基準線に) |
| 起動前からあるスレッド(真の初期状態が開/閉) | 両方で列挙 |
| 押下時点の前面と追跡のずれ(BUG-218) | `focus_to` の遅延 |
| 通過マーク・パニックリセット・`user_enabled` の切り替え | 事象を足す |
| lang-detect の保持・半角英数トグル・戻り待ち | 取り下げ #6 の失敗の列を必ず入れる |
| MS-IME 本体のトグル中の閉の読み | 擬似 IME に足す |
| 周期の poll、読めない窓の IMM の嘘 | 事象・字母に足す |
| 修飾付きのモードキー | 遷移表に「届いた VK × 修飾」の行(ADR-281 の CI の結果、未測定は B4) |
| 予測の入力(`unreadable`・`observable_toggle_guard`・`conv_raw`) | 本番と同じ入力の作り方を写す。BUG-222 の列 |
| 授権の入力・`WriteCommand` | Step 4c に届く入力を写す |
| `Engine::on_input`・flush、TSF の composition・cold/warm | Engine の単体テスト・実機 CI |

### 6.3 その他の検査

参照モデル(§4.4 の表から書いた小さなもの)との差分、I4 の変成関係、`cargo mutants`(受け入れ判定の条件)、台帳の回帰列(§7)。

### 6.4 段階 V0(本番は触らない)

0. 前提: B0(観測のみのログの改善)を V0 より前に別の PR で入れる(round 4 m3)。B1a〜B1c・B2 の結果(決まらなければ §6.5 の B1a の出口)。PR #868 の測定。
1. 候補 S の未測定の案(L1′・L4・L5a・L5b)と候補 Z の純粋な核を、ハーネスの上でだけ実装する(Z の核は `crates/awase-ime-core` の新モジュール、本番からは呼ばない)。
2. §6.1 の表を CI の `test` ジョブで回す。
3. 所有者が §6.1 の結果と U2・U12 で判断する。
4. 戻し方: 本番に配線していないので消すだけ。
5. 結果: 所有者が Z + U2 を選んだ(O8・O9、2026-10-26)。次は §9 の V1。

### 6.5 CI 検証バッチ(今は実施しない。優先度順)

| # | 何を測るか | 構成 | 合否・読み方 | 結果で何が変わるか | 規模 |
|---|---|---|---|---|---|
| B0 | **観測のみのログの改善(挙動は変えない)**: `[effective-open-flip]` の行に、上書きした `IntentStore` の行の記録時刻・hwnd・経過、`desired_open` の値、直前の明示操作の種類(`UserIntentSource`・予測・lang-detect など)を足す。BUG-223 の区間 2・3・5 のように型を後から確かめられない事態を防ぐ(team-lead の提案) | 本番(develop)に診断として入れ、所有者の実機の次の事象で読む | — | 次の実機の事象で、`IntentStore` の上書き・`desired_open` の後退・予測の型を区別できる | `platform_state.rs` のログの 1 行の拡張(数十行)。**V0 にも測定にも依存しないので、V0 より前に別の PR で入れる**(round 4 m3) |
| B1a | **(実施済み・対照は安定せず: run 40409165055〈変種 4 つ × 6 回〉。H1〈ON キーの scan〉は否定、H2〈WT のプロセス〉は既存の 1 プロセスで変種が効かず未検証。出口 (a) B1c へ。詳細は `docs/tasks/adr282-ime-state-scope-measurement-2026-10-26.md` の B1a の節。測定コミット `7bb82b98a`、撤去コミット `ab6e5eb5e`)** (旧: 一部実施済み: run 40397245969、6 ラウンド。MS-IME × WT の開の共有は 6/6 で確定、GJI × WT は対照が不安定で未確定。次の手: ハーネスの待ち・ウォームアップの見直しで GJI × WT の対照〈B 単独で ON キー → `か`〉を安定させる、または実機の WT〈B1c〉)** **GJI × Windows Terminal の保持単位**。CI の `edit>wt` が inconclusive(B で ON キーが効かない)。原因(注入の宛先・WT の起動直後・GJI の TSF の warm/cold)を切り分け、試行数を増やす。**MS-IME × WT も含め、閉の向き(A を閉にして WT へ)・往復(WT で変えて A へ、A で変えて WT へ)・起動順(WT を A の設定の前/後に起動)のセルを足す**(round 2 RM2) | `ime-scope.yml`(`ci/adr282-ime-scope`) | 対照(B 単独で ON キー → `か`)が 3/3 以上のうえで各セル 3 試行以上 | 開を共有する組の表(L4・L5a・Z の `ScopeModel`、U11)。BUG-223・§1.1.1 の窓の種類の説明 | ハーネスの修正、数十行 |
| B1a の出口 | **B1a が決まらないとき(round 4 R4M2)**: run 40397245969 の 6 ラウンドでも GJI × WT は対照(B 単独で ON キー → `か`)が不安定で判定できなかった。出口の順: (c) まず対照の不安定の原因(GJI × WT で注入した ON キーが効かない)を直すことを B1a の前提に置き、ハーネスの待ち・ウォームアップを見直して 1 回だけ再測定する。(a) それでも決まらなければ B1c(所有者の実機の手動確認)の結果で決める。(b) B1c もできなければ、未確定の組は O6 の既定(独立)で扱って V0・V1 へ進み、V1 の shadow の journal(B0 のログの項目)で確かめる | — | — | B1a が決まらないことで手順が止まらない | — |
| B1b | WezTerm・UWP/XAML・同じプロセスの別スレッド・WebView2 のホスト | 同 | 各セル 3 試行以上 | 表の未確定の行 | 起動部品、数十〜百行 |
| B1c | 実機の tsf-native 窓での手動確認(所有者。dragonflyg4 に WT か WezTerm を入れる) | 手順書(A で ON にして B で `ka`、逆向き、閉の向き、各 3 回、awase 停止) | 3/3 | CI と実機の差、BUG-223 の窓の種類での決め手 | 手順書のみ |
| B2 | 新しいスレッドの窓は閉で始まるか(U2)。TSF で同定した MS-IME 本体・実アプリの新しい窓 | B1 と同じ | 3/3 閉 | U2 の判断材料 | B1 に含める |
| B3 | 窓切替から IME の状態が確かになるまでの遅れ | `sc-focusrestore-*` に journal の集計 | 分布 | 読める窓の既定・§4.1 の誤りの持続時間の見積もり | 判定 1 本 |
| B4 | BUG-221 の残り (1): MS-IME 本体の 0xF0・0xF1・0xF3・0xF4 × Ctrl・Shift・Alt | `sc-adr281-nat-*`(`tools/e2e/ime_key_matrix/check_modifier_mode_key.py`) | 各 3/3、素のセルとの一致、Ctrl の KeyUp 後の競合 | 写像表・擬似 IME の修飾の行 | 構成の追加十数行 |
| B5 | BUG-221 の残り (2): 修飾付き F2 の直後の最初の NICOLA 打鍵を文字で確かめる | `sc-adr281-awase-*` に文字の判定 | 3/3 で素の `E` が出ない | 反映の時点 | 構成と判定 |
| B6 | D2'(観測のみ)| GJI 構成で journal に予測・I/O・実 IME | 一致率・遅れ | 信頼表に入れるか | 観測専用のログ |
| B7 | TSF 窓の ON キャッシュ復元の効き方(BUG-128・218) | 実 Chrome・WT の往復 | 旧の記録 | 基準線 | 構成の追加 |
| B8 | P6 の副作用(「@」・GJI の I/O 推論が drift の材料に入るか) | P6 を有効にした版で GJI × WT の `sc-*`・`ts-*` | 「@」0 件、drift の送信件数が旧と同じ | P6 を採るか | V1 の段階 |
| B9 | 共有メモリの無い Mozc 系(公式 Mozc)× 実 Chrome で外部切替に追随する証拠があるか | `*-mozc-*` に公式 Mozc | 追随の有無・時間 | U13 | 構成の追加 |
| B10 | 打鍵中の MozcShm の `Held` の割合と失効の回数 | `mozc-shm-e2e.yml` に打鍵ストレスと観測専用のログ | 割合・回数 | §4.14-1 の影響の大きさ | 観測専用のログ |

- いずれも windows-latest(Windows Server)。所有者の実機(Windows 11)とは違いうる。

## 7. 台帳との照合(棚卸し 02-ledger の各規則)

「引き継ぐ」「代替で守る(Z)」「不要(Z)」。候補 S は今の構造に足すだけなので、全部「引き継ぐ」(壊すテストは §3)。

| 出典 | 規則 | Z での扱い |
|---|---|---|
| BUG-46・052・116、ADR-191 | 物理 IME キーの配送 | 引き継ぐ(belief の外) |
| BUG-110・114(experiments 20) | 明示意図が無い間の drift の抑止・無限再送の防止 | 引き継ぐ(D8: drift の根拠は今のまま) |
| BUG-113 | `shadow_on` を `Option<bool>` のまま | 引き継ぐ。P6 との関係は未確認(B8) |
| BUG-128・218 | 粗い鍵の復元・追跡の遅れ | 代替で守る(§4.5) |
| BUG-151 | 通過後の読み直し・意図でポーリングが止まらない | 引き継ぐ |
| BUG-157 | 通過後に `desired_open` を揃える | 不要(Z では `desired_open` が無い) |
| BUG-163 | placeholder の揃え | 代替で守る(主張なしに最初の観測) |
| BUG-186・193・220・222、ADR-244・245 | 半角英数トグルの出入り・戻り待ち | 引き継ぐ(§4.10、BUG-220 の前提は §4.14-3) |
| BUG-189・ADR-233 | 新しい Medium が古い High に勝つ | 引き継ぐ(§4.4) |
| BUG-194・200・207 | raw TSF リテラル回収 | 引き継ぐ(BUG-200 は既定 ON で機会が増える) |
| BUG-205・211・212 | 予測器の段階規則 | 引き継ぐ(BUG-212 の早期 return は §4.13-6) |
| BUG-219 | Mozc 系を `[direct-follow]` から外す | 代替で守る(信頼表。外す条件を「共有メモリの block がある」に寄せる案は U13) |
| BUG-221・ADR-281 | A′ | 引き継ぐ+範囲を本 ADR に含める(§4.13) |
| BUG-223 | (修正なし) | 比較の目標(§6.1) |
| C-b3・C-b4・experiments 26 E4 | キャッシュの `ObservedEisu`・IME-ON の経路と eisu reset | 代替で守る(§4.6・§4.10) |
| ADR-087・089・098・106・165・179・187・188・199・205・208・212・213・244・255・260・262・263・268・273・280 | (棚卸し 02-ledger §B) | 引き継ぐ(書き込み側・予測器側・観測の源は変えない。ADR-187 の「意図を捨てる」と ADR-188/205/268 の追随の尾部は、Z では受け入れ判定に吸収) |
| 定数 | `OBSERVATION_FRESH_WINDOW_MS`=3000 等 | 値は変えない。`EXPLICIT_*_INTENT_TTL_MS` は授権の根拠に残る |

## 8. 取り下げた方式との照合(棚卸し 03-constraints (d) の 9 件 + experiments エントリ 13・20・26)

| # | 取り下げた方式 | S | Z |
|---|---|---|---|
| 1 | 観測・belief に合わせて IME へ書き直す補正 | 繰り返さない(書き込みは変えない) | 繰り返さない(D8・D9) |
| 2 | 観測が無いことを根拠に意図を偽装する | L2 は `desired_open` を窓の種類で書く。`last_intent` を立てないので意図の偽装ではないが、`desired_open` の「既定」の意味をさらに混ぜる(X2)。L1 も予測で `desired_open` を書き、ADR-191 決定 3 の実装の固定(予測は `desired_open` を書かない。ドリフト補正が IME へ書き戻さないため)を破る | 既定は自分の名前の根拠で持つ |
| 3 | 窓種から「日本語 IME が無い」を観測として書く | 繰り返さない | 繰り返さない |
| 4 | 信頼度優先で古い High を残す | 変えない | 繰り返さない |
| 5 | 時間だけで復元を抑制する | L5 の「OFF の TTL を短くする」は採らない | 時刻の新しさで決める |
| 6 | キー押下でトグルを手放す | 変えない | 繰り返さない |
| 7 | IME OFF に送るキーを動かす | 変えない | 変えない |
| 8 | 実測なしの暫定定数 | 足さない | 足さない(行の寿命は流用) |
| 9 | 窓切替で「ON へ戻す」方向の修正は BUG-128・218 を再発させうる | L1・L2・L4 は ON へ戻す方向を含む。L2 は I2 を増やす(実測)。BUG-128・218 の列をハーネスで確かめる | 既定の ON は記録の無い読めない窓で ON に倒す(O2)。授権に入らないので force-ON は起きない |
| E13 | 1 つのガードが複数の経路を守る | — | P6 は前提つき(§4.12) |
| E20 | drift の無限再送 | — | D8 |
| E26 | eisu reset の循環デッドロック対策 | — | §4.6 |

## 9. 移行(候補ごと)

- **候補 S**: 案ごとに 1 PR。壊すテスト(§3)の期待を、測定(§14)と所有者の判断を根拠に書き換える。再発ファミリーなので `.claude/rules/fix-requires-evidence.md` の (a)(回帰テスト: オラクルの golden と BUG-223・§1.1.1 の列)。戻し方は revert(`.claude/rules/experiment-logging.md` に従い失敗の条件を本文に書く)。
- **候補 Z**: V0 → V1(shadow: 本番で旧と新を並べ、食い違いを journal の `[belief-v2]` に)→ V2(隠し設定で切替)→ V3(撤去。`ImeEvent` の列挙値は残す)。各段の終わりの判定は、V1 で「新が誤り」の分類が既定の区分以外で 0、V2 で所有者の実機で一定期間 BUG-223 型の報告が無いこと。

### 9.1 候補 Z の見積もり(round 1 M8)

参照(`git grep -F -c <語> ebd744b6d -- '*.rs'`): `desired_open` 402 か所・39 ファイル、`effective_open()` 161・27、`intent_store` 86・14、`input_mode()` 83・17、`explicit_intent()` 76・14。`platform_state.rs` 5,634 行・`key_pipeline.rs` 3,632 行・`ime_model.rs` 4,417 行・`focus_tracking.rs` 975 行。
主な作業: 新モジュール(800〜1,500 行の見当、根拠なし)、ハーネスの拡張(千行規模)、`effective_open()`・`input_mode()` の読み手 27 ファイルの分類(`half_width_alnum.rs`・`conv_classify.rs`・`explicit_press.rs`・`force_guard.rs`・`focus_probe_plan.rs`・`output/conv_actuation.rs`・`output/mod.rs`・`runtime/ime_refresh.rs`・`indicator_glyph_shadow.rs`・`lang_detect_shadow.rs`・`message_handlers.rs`・`mozc_shm_shadow.rs` ほか)、
V1 の shadow で殻(ADR-275 で core へ移さないと決めた `platform_state.rs`)が一時的に数百行太る、journal の再生(`journal_replay.rs`)、`architecture_guard.rs` の固定テスト群、dylint(`ime_event_guard`・`observation_source_guard`)、`drift_follow_would.rs`、`ime_decision_view.rs`、不具合報告のスナップショット、予測器(§4.13)。
候補 S の各案は数行〜数十行(PR #868 の文書〈`5efea3527`〉の変種の定義の行: L1 +7 行、L2 +9 行、L3 +33/−12 行。`ime_model.rs`/`platform_state.rs` の差分)+ 壊すテストの書き換え。O3・O4・D8 を課した S′(L1′+L4+L5a+D8 の調整)は未実装で規模も未見積もり。

**L4 か S の組み合わせが合格したときに撤去する Z の部分**(round 2 RM3 の求め): スコープの表・`ScopeBelief`・`Claim` のラッチ・`Hwnd` の正規化・行の寿命・`OpOrigin` の belief 側の型・`evolve`/`decide`/`derive` の核・V1〜V3。残すもの: D8 の原則(今の構造がすでに満たしているかを確かめるだけ)、§4.13 の写像表、§4.4 の信頼表の考え方(「読めない窓 × GJI 系の IMM を反証に使わない」を今の `derive_any` の入口に入れるか)、CI 検証バッチ。

## 10. 却下した案

| 案 | 理由 |
|---|---|
| 局所修正だけで済ませる | **まだ捨てていない**(§0.3・U12) |
| hwnd を鍵にする | 読める窓では同じスレッドの別 hwnd は共有(191 spec §3.1)。読めない窓は B1 で見直す |
| グローバル 1 つのまま窓切替で既定へリセット | O4 に合わない、戻った窓の明示 OFF を失う |
| belief の主張に TTL を付ける(Z)・時間で既定へ戻す折衷 | O3 に合わない。U14 は所有者の決定(O3′: 窓をまたぐ時刻順で失効)で確定し、時間による折衷は採らなかった |
| `IntentStore` の OFF の TTL を短くする | 時間だけの規則で実測の根拠が無い(取り下げ #5・#8) |
| 不確実なときは常に OFF・lang-detect の判定を待つ | O2 に反する / 重さと誤判定(ADR-280) |
| 観測を窓ごとに保存して観測として使う | ADR-106 に反する |
| 別スコープの明示操作を弱い証拠として伝播する | どちらに倒しても片方の真で外れる(§4.1) |
| `Written` と `Predicted` で覆す条件を変える | O3(同じ重さ)に合わない |
| 共有メモリの `Held` の読みで観測の年齢を延ばす | round 2 RM4(§4.4) |
| `InheritOnEntry` を初期値に入れる | round 2 RM2・RM6(§4.1)。U11 と B1a の後 |

## 11. リスク

1. 保持単位の誤り(読めない窓は未測定。粒度を誤ると I1 と I3 が両立しない)。
2. 既定 ON の誤り(端末、BUG-200)。per-thread の窓で I2 が増える(U2。端末を外さないのは O7 の決定)。
2b. O6 の帰結: GJI × tsf-native(BUG-223・§1.1.1 の窓)は未確定なので独立として扱い、他の窓での ON は A の OFF を失効させない。その組が実際には共有なら、§1.1.1 の型は残る(§5)。
3. 開を共有する窓の組の一般化(測ったのは開の一方向・2 試行)。
4. 押下時点の鍵の取得(`hwndFocus` が UWP・TSF ネイティブで真のフォーカスを返すか)。
5. P6 の副作用(§4.12)。
6. lang-detect の誤判定が belief で利用者の操作と同じ重さ(U8)。
7. 予測の外れが窓切替をまたいで残る(Z・L1)。
8. Z の移行の規模(§9.1)。
9. Z の寿命の無い主張: §1.1.1 の (ii) の型(OFF が実 IME に届いていない)は、O3′ でも他の窓での ON が無ければ失効しないので、今の 30 秒から最大 1 時間へ延びうる。S′ も TTL に頼らないなら同じ(§5)。
10. MS-IME 本体のトグル中の閉の読み(信頼表の行の漏れ)。
11. ハーネスの仮定への過適合。
12. 候補 S の L4・L5a は「窓の組の共有の表」を今の構造に足す。測定が小標本のまま表を作ると、誤った組で持ち越し/上書きの規則が働く。

## 12. 未決(所有者の確認が要ること)

| # | 問い | 提案(決定ではない) |
|---|---|---|
| (U1、確定) | 方針の例外に `disable_apps`・`FocusKind::NonText`・日本語でない IME を含めるか | **所有者の決定(2026-10-26)**: 含める(今の挙動) |
| (U2、確定) | 実測の事前(新しいスレッドは閉)を O2 より先に使うか | **所有者の決定(2026-10-26)**: 先に使う(O9) |
| (U3、確定) | InputRelay を O2 の ON 寄りに含めるか(事実: actuation を所有しない〈`ime_actuation_decision.rs:152`〉、観測を belief に取り込まない〈`class_names.rs:192-193`〉、lang-detect の対象外〈`lang_detect_shadow.rs:315`〉、予測の `unreadable` から除く。窓切替の後処理での扱いは未読) | **所有者の決定(2026-10-26)**: 含めない |
| U4 | O4 の「窓ごと」を「IME が状態を持つ単位ごと」と読んでよいか | 測った単位で読む(読める窓・Chromium は独立。tsf-native は B1a〜B1c の後)。**提案どおりで進める(未確認、2026-10-26)。V1 で支障が出たら所有者に知らせる** |
| (U5、確定) | JIS かな入力方式のときの Engine | **所有者の決定(2026-10-26)**: OFF のまま |
| U6 | `compute_state` の外の入口(X7)をそろえるか | そろえない。**提案どおりで進める(未確認、2026-10-26)** |
| U7 | 信頼表の未確定のセル | V0 と実機 CI で決める。**提案どおりで進める(未確認、2026-10-26)** |
| (U8、確定) | awase 起点の明示操作(lang-detect 等)の belief での重さ | **所有者の決定(2026-10-26)**: 利用者の操作と同じ重さ。書き込みの根拠(D8)には入れない |
| U9 | 修飾付きの割り当てを IME の設定から読む範囲 | 今は扱わない。**提案どおりで進める(未確認、2026-10-26)** |
| (U10、確定) | O2 の適用範囲(端末を ON 寄りから外すか) | **所有者の決定(2026-10-26)**: そのまま。外さない(O7) |
| (U11、確定) | MS-IME の EDIT → WT の開の共有に O4 を適用するか | **所有者の決定(2026-10-26)**: 適用しない(O5) |
| (U15、確定) | 測っていない窓の組の既定 | **所有者の決定(2026-10-26)**: O4(窓ごとに独立)。O3′ の ON の伝播は測った向きだけ(O6) |
| (U12、確定) | V0 で候補 S が合格したら、Z ではなく S を採るか | **所有者の決定(2026-10-26)**: Z を採る(O8) |
| U13 | 共有メモリの無い Mozc 系で直接読み・監視窓を戻すか | B9 の後。**提案どおりで進める(未確認、2026-10-26)** |
| (U14、確定) | O3 と方針の衝突 | **所有者の決定(2026-10-26)**: 「IME ON かつかな」を優先。O3′(§0.1・§5) |

## 13. 所有者の判断(2026-10-26、決定)

1. 「かな」= ひらがな・カタカナ。半角英数・直接入力は含まない。
2. 不確実なときは窓の種類で分ける。読めない窓は ON 寄り、読める窓は観測。
3. 最後の明示操作が勝つ(ON も OFF も対称)。窓切替や観測の寿命切れで古い値に戻らない。観測が反証する場合の扱いは設計する。
4. 窓切替では IME の状態を窓ごとに独立させ、持ち越さない。
5. BUG-221 の残りはこの設計の中でやる。CI 検証はこの文脈でまとめてやる。L1 は tsf-native の CI 測定(B1a〜B1c)と、O3・O4 を S に課す決定の後に決める。
6. **O3・O4 は候補 S にも要件として課す**(round 3 R3B1 への回答)。
7. **O3 と方針が衝突したら「IME ON かつかな」を優先**。O3 の「最後の明示操作」は窓をまたぐ時刻順(O3′)。
8. **U11**: MS-IME の EDIT → WT で測った開の共有には O4 を適用しない(O5)。
9. **U15**: 測っていない窓の組の既定は O4(独立)。O3′ の ON の伝播は測った向きだけ(O6)。
10. **U10**: O2 の適用範囲はそのまま。端末を ON 寄りから外さない(O7)。
11. S′ か Z かは、B0 → B1 → V0 の比較の後に決める。
12. **Z を本番へ進める**(O8、2026-10-26、§14.4 の比較の後)。
13. **U2 を先に使う**(新しいスレッドは閉で始まる。O9)。
14. **B1c は今はしない**。O6 の既定(独立)のまま進め、V1 の shadow の journal で確かめる(O10)。
15. **U1・U3・U5・U8**(2026-10-26): U1 は含める(`disable_apps`・`FocusKind::NonText`・日本語でない IME は例外、今の挙動)。U3 は含めない(InputRelay は O2 の ON 寄りに入れない)。U5 は OFF のまま(JIS かな入力方式)。U8 は利用者の操作と同じ重さ(書き込みの根拠 D8 には入れない)。U4・U6・U7・U9・U13 は提案どおりで未確認のまま進める。
   V1 の shadow(PR #884)は、U1 の例外の窓と U3 の InputRelay の窓も含めて Z を並走させ、journal の比較に残す(Z の既定はまだ窓の種類で分けない)。U3 は V2(採用への切り替え)の前に Z の既定へ入れる。

## 14. 測定の結果

### 14.1 局所修正 L1〜L3(PR #868、マージ済み。`5efea3527` の文書の表を確認して引いた。CI run 40296295547 で決定的に一致と同文書)

I1(T=0。括弧は読める窓の poll が 1 回届いた後も残る本数):

| 変種 | atok shared | msime shared | msime-native shared | atok per-thread | msime per-thread |
|---|---:|---:|---:|---:|---:|
| base | 315 (290) | 405 (375) | 405 (375) | 197 (172) | 185 (155) |
| L1 | 183 (164) | 153 (135) | 153 (135) | 191 (172) | 185 (167) |
| L2 | 229 (208) | 256 (232) | 256 (232) | 201 (180) | 216 (192) |
| L3 | 189 (173) | 165 (148) | 165 (153) | 195 (179) | 181 (164) |
| L1+L2 | 191 (172) | 184 (164) | 184 (164) | 199 (180) | 216 (196) |
| L2+L3 | 197 (183) | 194 (177) | 194 (184) | 203 (189) | 220 (203) |

- 核の最小列(msime): shared base 36 → L1 0・L2 14・L3 16・L1+L2 6・L2+L3 22。per-thread base 20 → L1 32・L2 18・L3 20。長い静止の字母で shared の L3 は 80。
- I2(核の字母、msime): shared base 35 → L1 31・L2 99・L3 29・L2+L3 67。per-thread base 57 → L1 109・L2 165・L3 57・L2+L3 165。
- BUG-223 の 4 本 + `key:hiragana > focus:wezterm`: base の msime/msime-native shared で 5/5 違反、全変種で 0/5。T=2000ms でも本数は変わらない。`WriteCommand` は base・全変種とも 131〜136。
- 限界(同文書): TSF 窓・hwnd キャッシュの復元を写していない。L3 の授権の参照は窓の鍵のまま。**§1.1.1 の `IntentStore` の上書きの型は、この測定の字母で現れているかが分からない**。

### 14.2 結論(現時点)

- **ハーネスの shared の型(BUG-223 の 4 本)は L1 で消える**。ただし実機が全窓で共有という事実は無く(§1.4)、実機の BUG-223 の区間 2・3・5 がこの型かは未検証(§1.1)。L1 は O4(独立の組への持ち越し)と D8(Step 4c)に反するので、そのままでは採れない。
- **実機の再現(§1.1.1)は `IntentStore` の上書きの型で、L1 では消えない**。消すには **L1′+L5a**(押した後の状態で記録し、共有または未確定の組で窓をまたぐ時刻順に古い OFF を失効させる。所有者の決定 O3′ に沿う)が要る。(ii) の読みはどの候補でも消せない。
- **残る 153 本(L1 の後、msime shared)は嘘の観測 32・外部変更 121** で、どの候補でも減らない。観測の手段(信頼表・MozcShm・ADR-205・字形・ADR-279)と既定の設計が要る。
- **per-thread の窓では、L1〜L3 は I1 と I2 を同時に減らさない**。O2 を守る限り、Z の既定も L2 と同じ向きで I2 を増やす(§2.1)。per-thread の窓で I2 を増やさない条件は U2・U10 で、Z を採ること自体ではない(round 2 RM1 で訂正。round 1 版の「per-thread ではゼロベースが要る」は支えられない)。
- **窓の種類で保持単位が違う**(読める窓・Chromium は独立、MS-IME × WT は開の一方向の引き継ぎの候補、GJI × tsf-native は未確定)。単一の局所修正は片方の窓で I2 を増やすので、窓の種類で規則を分ける L4(と L5a)を V0 で測る。L4・L5a は「窓の組の共有の表」を今の構造に足すだけで、Z ほどの移行は要らない。
- **窓の組の共有の表(2026-10-26 時点、向きつき A → B = 「A で設定して B へ移る」。round 4 R4M3)**:

| IME | A → B | 開閉 | 変換モード | 出典 |
|---|---|---|---|---|
| GJI・MS-IME | Win32 EDIT → Win32 EDIT、EDIT → Chromium、Chromium → EDIT | 独立 | 独立 | CI 各 2/2(run 40327981441)、実機 GJI 各 2/2(Edge) |
| MS-IME | Win32 EDIT → WT | **共有(開)** | 独立 | CI 6/6(run 40397245969) |
| MS-IME | WT → Win32 EDIT | 独立の傾向(対照が取れず判定は inconclusive) | 同 | CI s1=`ka` 6/6(conv の s3 は か 6/6 で独立) |
| GJI | Win32 EDIT → WT | **未確定**(対照が不安定。B1a の変種でも安定せず) | 未確定 | CI 3/6。B1a の対の読みでは、WT のプロセスの状態が閉の回に EDIT の開は伝わらない(3/3)。新しい WT の窓は同じ WT のプロセスの前の窓の状態を持つ傾向 |
| GJI | WT → Win32 EDIT | 独立の傾向(有効 3 ラウンド) | 同 | CI 3/3 |
| 任意 | WT → Chromium、Chromium → WT、WT → WT、Chromium → Chromium、WT → WezTerm、UWP/XAML、同じプロセスの別スレッド、ほか | 未測定 | 未測定 | — |

  出典の文書: PR #872(OPEN、`docs/adr282-ime-scope-measurement` `9e4606f36` の `docs/tasks/adr282-ime-state-scope-measurement-2026-10-26.md`)。環境は windows-latest = Windows Server 2025 Datacenter(build 26100)、`SPI_GETTHREADLOCALINPUTSETTINGS = 0`、B は毎回新しいプロセス、操作はキー(SendInput)だけ。
  同文書の読み: **変換モード(半角英数)は測れた全構成で引き継がない**。MS-IME × WT は向きで非対称(EDIT → WT の開だけ共有、原因は未解明)。GJI × WT は回ごとに結果が偶数/奇数で入れ替わり(直前のセルの持ち越しか WT 内での ON キーの受け方かは切り分けられていない)、共有とも独立とも言えない。
  **既定(所有者の決定)**: 共有を当てはめるのは MS-IME の EDIT → WT の開だけ(O5)。それ以外の向き・未確定・未測定の組は独立(O6)。L4・L5a・Z の初期値はこの既定に従い、未確定の組の「共有」は §6.1 の感度としてだけ回す。
- **Z が要るのは、L4・L5a の組み合わせでも消えない型が残り、Z がそれを消すと示せたときだけ**。今は示せていない(§4.0)。

### 14.3 V0 の比較(候補 Z・Z+U2 と旧。PR #874〜#877、2026-10-26)

擬似 IME・擬似窓のオラクル(`crates/awase-windows/tests/belief_engine_invariant.rs`)で、旧(今の本物の `ImeStateHub`)と、候補 Z の純粋な核
(`crates/awase-ime-core/src/state/scope_belief.rs`、本番からは呼ばない)を同じ事象列で並走させた。数値は develop の golden
(`crates/awase-windows/tests/golden/belief_engine_invariant_violations.txt`)の値。括弧内は核の最小列(awase の操作・窓切替・正しい観測だけ)。

| 設定 | 字母 | I1 旧 | I1 Z | I1 Z+U2 | I2 旧 | I2 Z | I2 Z+U2 |
|---|---|---:|---:|---:|---:|---:|---:|
| atok shared | 全字母 | 315 (18) | 191 (8) | — | 43 | 0 | — |
| msime shared | 全字母 | 405 (36) | 147 (4) | — | 35 | 28 | — |
| msime-native shared | 全字母 | 405 (36) | 148 (0) | — | 35 | 0 | — |
| msime per-thread | 核の字母 | 9 (6) | 36 (5) | 2 (2) | 57 | 185 | 26 |
| msime-native mixed(WT 型は開を引き継ぐ、O5) | 核の字母 | 31 (6) | 37 (3) | 0 | 57 | 155 | 0 |
| msime mixed(引き継がない、O6) | 核の字母 | 9 (6) | 36 (5) | 2 (2) | 57 | 185 | 26 |
| msime mixed(引き継ぐ) | 核の字母 | 33 (6) | 34 (5) | 2 (2) | 57 | 169 | 26 |

- **I6**(時間の経過だけで belief が変わる、核の字母・長さ 2): 旧は各設定 1 本、Z は 0 本。
- **§1.1.1 の型の列**: 旧は shared の msime・msime-native で I1 違反、Z は全設定で違反なし。
- **shared**(全窓が同じスレッド)では、Z が I1 を大きく減らす。残りの大半は外部変更・嘘の観測を含む列(どの候補でも残る、§2.1)。
- **per-thread・混ぜた窓モデル**では、Z の I1・I2 は旧より多い。原因は、初めて行く窓(擬似 IME では新しいスレッドは閉で始まる)を O2 の既定で ON に倒すこと。
  そのため、ON の前提で F0 を予測して入力モードを英数と誤る。**U2 の案(実測の事前「新しいスレッドは閉」)を足した Z+U2 は、旧より少ない**。
- **近似**: Z は追跡(`key_track`)を本物の hub から借りる。Z+U2 に残る I1 の 2 本(`key:eisu` の 3 連など)は、この近似によるもの。本番に入れるならスコープごとの追跡が要る。
- S′ は所有者の指示で別のモデルとして作り、同じオラクルで比べた(§14.4)。
- **所有者に戻す点**(2026-10-26 時点):
  1. S′ か Z か(上の理由で、実質は「Z を本番へ進めるか、局所修正〈L1 等〉にとどめるか」)。
  2. U2(実測の事前を O2 より先に使うか)。V0 では、Z を per-thread・混ぜた窓モデルで旧より良くする唯一の変種。
  3. B1c(GJI × tsf-native の保持単位。B1a の CI では対照が安定しなかった)。

### 14.4 S′ と Z の比較(所有者が選ぶための表と読み。PR #880、2026-10-26)

**比べたもの**(どちらも擬似 IME の上だけ。本番のコードは変えていない):
- **Z**: `crates/awase-ime-core/src/state/scope_belief.rs`。スコープ(スレッド)ごとの表と、信頼表(読めない窓の IMM 系・conv の推測は反証に使わない)。
- **S′**: `crates/awase-windows/tests/support/sprime.rs`。今の構造(グローバルな belief 1 つと、今の `derive_any` と同じ観測の導出)に、§0.3 の 4 の部品 (a)〜(d) を足したもの。
  (e) Step 4c は、V0 のモデルが授権に入力しないので写していない。
  O3・O4 を満たすための窓ごとの記録(c)を持つ。
- U2(新しいスレッドの事前)は、両方とも「ON に倒す」(O2 のまま)と「閉で始まる」(U2 の案)の 2 通りで回した。
- 数値は develop の golden `crates/awase-windows/tests/golden/belief_engine_alt_comparison.txt`(旧は `belief_engine_invariant_violations.txt`)の値。

**表**(I1・I2 は T=0 で違反した列の数。括弧内は核の最小列〈awase の操作・窓切替・正しい観測だけ〉。shared は全字母、それ以外は核の字母。長さ 3)

| 設定 | 旧 I1 / I2 | Z(ON) | Z(閉) | S′(ON) | S′(閉) |
|---|---|---|---|---|---|
| atok shared | 315(18) / 43 | 191(8) / 0 | — | 191(8) / 6 | — |
| msime shared | 405(36) / 35 | 147(4) / 28 | — | 147(4) / 34 | — |
| msime per-thread | 9(6) / 57 | 36(5) / 185 | 2(2) / 26 | 33(5) / 185 | 2(2) / 62 |
| msime-native 混ぜた窓モデル(WT 型は開を引き継ぐ、O5) | 31(6) / 57 | 37(3) / 155 | **0 / 0** | 34(3) / 155 | 3(0) / 34 |
| msime 混ぜた窓モデル(引き継がない、O6) | 9(6) / 57 | 36(5) / 185 | 2(2) / 26 | 33(5) / 185 | 2(2) / 62 |
| msime 混ぜた窓モデル(引き継ぐ) | 33(6) / 57 | 34(5) / 169 | 2(2) / 26 | 31(5) / 169 | 2(2) / 60 |

| 不変条件 | 旧 | Z | S′ |
|---|---|---|---|
| I3(明示操作をしたスレッドへ戻るとその値) | 0 本 | 0 本 | 0 本 |
| I4(スレッドを離れて戻っても値が変わらない) | 6 本(per-thread・混ぜた窓モデル。例 `key:eisu > focus:wezterm > focus:explorer`) | 0 本 | 0 本 |
| I6(時間の経過だけで変わらない) | 1 本 | 0 本 | 0 本 |
| I7(既定・予測・awase 起点は授権しない) | — | 構成上 0(授権に入力しない) | 構成上 0 |
| §1.1.1 の型の列 | shared で違反 | 違反なし | 違反なし |

**読み(どの型がどちらで消え、どちらで残るか)**
- **両方で消える型**: `desired-fallback`(窓切替で前窓の `desired_open` に戻る。BUG-223 の核)、I4・I6 の違反、§1.1.1 の型。どれも「窓ごとの記録」と「寿命で後退しない」で消える。この 2 つは S′ と Z が共通に持つ部品(O3・O4 を課すと両方に要る)。
- **Z でだけ消える型**: I2 の `truth-closed-but-engine-on/s-derive-medium`。読めない窓で conv の推測が「開」と嘘をつく列で、S′ は受け入れて Engine を ON にする(msime shared で 6 本、per-thread の閉の版で 36 本)。原因は、S′ に信頼表が無いこと。
- **S′ が少し少ない型**: I1 で Z より 3 本前後少ない。同じ conv の推測が正しいとき(IME が実際に開)に、S′ は受け入れて Engine を ON にするため。信頼表の裏返しで、Z は嘘を防ぐ代わりに正しい推測も使わない。
- **両方で残る型**: 外部変更・嘘の観測を含む列(shared の I1 の残りの大半)と、`key:eisu` の 3 連など(Z・S′ とも追跡〈`key_track`〉を本物の hub から借りる近似によるもの)。
- **U2 の効き方**: 「ON に倒す」(O2 のまま)では、Z・S′ とも per-thread・混ぜた窓モデルで旧より悪くなる(I1 9→33〜36、I2 57→185)。「閉で始まる」(U2 の案)では、両方とも旧より良くなる。Z は I2 で S′ より少ない(26 対 62、MS-IME 本体の混ぜた窓モデルで 0 対 34)。
- **差の正体**: S′ と Z の結果の差は「信頼表(読めない窓の IMM 系・conv の推測を反証に使わない)の有無」と「観測の導出(鮮度 3 秒の間は古い High が勝つ今の `derive_any` か、新しい観測が勝つ Z か)」から来る。窓をまたぐ持ち方(窓ごとの記録)は同じ形。
  したがって、所有者の選択は実質「今の構造に (a)〜(d) と窓ごとの記録を足す(S′)」か、「スコープ表と信頼表で作り直す(Z)」か。前者に信頼表を足せば、結果は Z に近づく見込み(未測定)。

**所有者が選ぶための材料**
| 観点 | S′ | Z |
|---|---|---|
| オラクルの結果 | Z とほぼ同じ。I2 で読めない窓の嘘を受け入れるぶん多い | I2 が最も少ない(U2 の案と組むと MS-IME 本体の混ぜた窓モデルで 0/0) |
| 本番への入れ方 | 今の `ImeModel`・`ImeStateHub` に部品を足す。`IntentStore` の belief 用・授権用の分離、`resolve_open_at` の後退の段の差し替え、窓ごとの記録の新設、`desired_open` の意味の整理が要る(§3 の S′ の規模の見当) | 新しい核(`scope_belief.rs`、純粋部分は実装済み)を V1 の shadow で並走させ、V2 で切り替え、V3 で旧を撤去(§9.1 の規模) |
| 残る仕組み | 今の 6 段の優先順位・`IntentStore`・`desired_open` は残り、部品が増える | 置き換え。移行の規模が大きい(`effective_open()` 161 か所など) |
| 共通して要るもの | U2 の判断、スコープごとの追跡(`key_track`)、B1c(GJI × tsf-native の保持単位)、観測の手段(外部変更・嘘の観測) | 同じ |

**所有者の選択(2026-10-26)**: **Z + U2**(O8・O9)。B1c は今はしない(O10)。次の段階 V1 で、スコープごとの追跡(V0 の Z が本物の hub から借りていた `key_track` を Z の行に持たせる)と、本番での shadow の配線(観測のみ。旧と Z の食い違いを journal に残す)を入れる。V2(採用への切り替え)の前に、shadow の結果を持って所有者に戻す。

### 14.5 V1 の CI の結果(本番の配線を通した並走。PR #883・#884・#887・#888、2026-10-27)

**範囲**: 所有者は実機への再デプロイをしないと決めた(2026-10-27)ので、実機の `BeliefV2` journal は集めていない。以下は擬似 IME・擬似窓のオラクルの CI の結果だけで、実機の窓・IME の挙動は確かめていない。V2(採用への切り替え)は所有者の指示があるまで出さない。

**入れたもの**
- 段階 1(#883): Z の行に追跡(`key_track`)を持たせ(V0 は本物の hub の追跡を借りる近似だった)、`ImeEvent`・予測からの写像(`scope_event_of`・`scope_event_of_prediction`)を核に置いた。
- 段階 2(#884): `ImeStateHub` が Z を shadow として並走させ、旧との食い違いを `JournalEntry::BeliefV2` と `[belief-v2]` に残す。観測のみで、旧の belief・Engine・書き込み・意図・drift には入れない。
- U3(#888): InputRelay の窓は主張なしで閉(`WindowFacts::on_lean`)。
- 配線の検証(#887): 本物の hub の shadow を、殻と同じ口(窓切替は `scope_shadow_focus`/`scope_shadow_end_focus`、打鍵は Z 自身の予測を `scope_shadow_key`)で動かすモデル「配線Z+U2」をオラクルに足した。明示 ON/OFF・観測は、hub が `dispatch_event` で自分で写す。

**結果**(I1 / I2 は T=0 で違反した列の数。括弧内は核の最小列。golden `crates/awase-windows/tests/golden/belief_engine_alt_comparison.txt`、#887 の `cf98e52cf`)

| 設定 | 旧 | Z+U2(ハーネスの写像) | 配線Z+U2(本番の配線) | S′+U2 |
|---|---|---|---|---|
| msime per-thread | 9(6) / 57 | 0 / 0 | 0 / 0 | 3 / 36 |
| msime-native 混ぜた窓モデル(WT 型は開を引き継ぐ、O5) | 31(6) / 57 | 0 / 0 | 0 / 0 | 3 / 34 |
| msime 混ぜた窓モデル(引き継がない、O6) | 9(6) / 57 | 0 / 0 | 0 / 0 | 3 / 36 |
| msime 混ぜた窓モデル(引き継ぐ) | 33(6) / 57 | 0 / 0 | 0 / 0 | 3 / 34 |

- 配線Z+U2 の数値は、全設定でハーネスの写像で動かす Z+U2 と同じ。本番の写像(世代の照合・信頼表の源の列挙)とハーネスの写像の差は、このオラクルの字母の範囲では結果に出ない。
- I3・I4 は、配線Z+U2 を含む全モデルで 0 本(per-thread・混ぜた窓モデル)。§1.1.1 の型の列も、配線Z+U2 で違反なし。
- 段階 1 の追跡のスコープ化で、V0 の数値(§14.3・§14.4)が変わった。Z+U2 は per-thread・混ぜた窓モデルで I1 2 → 0・I2 26 → 0。shared は Z の I2 が 28 → 0、S′ の I2 が 34 → 6。S′+U2 は I2 が 26〜34 本残る(信頼表が無いため、§14.4 の読みのまま)。
- 測っていないもの:
  - shared の設定(atok・msime)は U2 の変種を回していない(窓をまたいで同じスレッドなので U2 が効かない)ので、配線Z+U2 も回していない。shared の Z(U2 なし)は I1 148〜183・I2 0。
  - InputRelay の窓(U3)はオラクルの擬似窓に無く、核の単体テストだけ。
  - 実機で、`focus_thread_of` が返すスレッドが IME の状態を持つスレッドか(§4.1 の未確認)。

### 14.6 V2: Z の採用(既定)の判定と戻し方(PR #891・#892・#893、2026-10-27)

**段階**: V2-1(#891、挙動不変): Engine の入力を `ImeStateHub::engine_belief()` の 1 か所から読む(`build_input_context` の 3 か所とハーネス。architecture_guard で固定)。V2-2(#892): 隠し設定 `general.belief_v2` で旧/Z を選ぶ(起動時と設定の再読み込みの両方で `Runtime::set_belief_v2`)。V2-3(#893): 既定を `true`(Z)にした。
変えたのは Engine の入力だけで、IME への書き込み・drift correction・授権は旧の belief のまま(D8・D9)。

**判定**(所有者の条件: I1〜I7 が旧以下、I1・I2 は shared・per-thread・混ぜた窓モデルのすべてで旧以下、I3・I4・I6 が 0)。数値は golden `belief_engine_adopted.txt`(本物の hub を `set_engine_belief_z(true)` にして本物の Engine の活性で測ったもの)と基準 `belief_engine_invariant_violations.txt`。

| 設定 | I1 旧 → 採用Z | I2 旧 → 採用Z | ランダム探索の I1 旧 → 採用Z |
|---|---|---|---|
| atok shared(全字母) | 315 → 183 | 43 → 0 | 182 → 131 |
| msime shared(全字母) | 405 → 148 | 35 → 0 | 220 → 104 |
| msime-native shared(全字母) | 405 → 148 | 35 → 0 | 218 → 110 |
| msime per-thread(核の字母) | 9 → 0 | 57 → 0 | 171 → 118 |
| msime-native 混ぜた窓モデル(引き継ぐ) | 31 → 0 | 57 → 0 | 173 → 120 |
| msime 混ぜた窓モデル(引き継がない) | 9 → 0 | 57 → 0 | 169 → 123 |
| msime 混ぜた窓モデル(引き継ぐ) | 33 → 0 | 57 → 0 | 179 → 105 |

- I3・I4・I6 は全設定で 0 本(旧の I6 は各設定 1 本: `derive-medium(true) → most-recent-trusted(false)`)。I7 は構成上 0(既定・予測・awase 起点は授権に入れない、D8)。BUG-223 の列(§1.1.1 を含む)は全設定で違反なし。
- shared に残る I1(148〜183 本)は、どれも嘘の観測か外部変更を含む列(嘘 27〜28 本・外部変更 121〜155 本。awase の操作・窓切替・正しい観測だけの最小の列は 0 本)。§14.2 の「どの候補でも観測の手段と既定の設計が要る」型。根拠の分類は `belief-off/z-explicit`(59〜101 本)と `belief-off/z-observed-high`(79 本)が大半。

**旧への戻し方**: `config.toml` の `[general]` に `belief_v2 = false` を書く。設定の再読み込みでも起動時でも効き、Engine の入力が旧の belief(`effective_open`・`input_mode`)に戻る。shadow の比較(`[belief-v2]`・`JournalEntry::BeliefV2`)はどちらでも続く。

**未確認**: 実機での確認(所有者の決定で再デプロイしない、2026-10-27)。実機の V1 の shadow の journal(dragonflyg4、起動後 714 件の `[belief-v2]`)では、開閉の食い違い 219 件の大半が「旧=desired-fallback で開、Z=z-explicit で閉」(107 件、BUG-223 の型)、閉→開は derive-high / z-observed-medium の 18 件だった(team-lead の報告の転記。実 IME の実状態との照合は未実施)。B1c(GJI × WT)は実機でも対照が安定せず不定。

## 15. Opus レビュー round 1 への対応(2026-10-26)

| ID | 対応 |
|---|---|
| B1 | 反映(出典の範囲の限定、粒度のデータ化、モデル別の合格条件、B1 を V0 の前提に)。round 2 で数字の取り違え(9 本)をさらに訂正 |
| B2 | 反映(D8、Step 0〜4c、drift (a) の訂正、Step 4a のため `HeuristicDefault` の書き込みを残す) |
| M1 | 反映(1 ソースの観測で成り立つ受け入れ判定、Low の行) |
| M2 | 反映(鍵の関数を 1 つ、正規化) |
| M3 | 反映(MS-IME 本体のトグル中の閉の読みは反証不可) |
| M4 | 反映(I1 から予測の外れを除く、I2 の総数を旧と並べる、I6 の範囲) |
| M5 | 反映(L1〜L3 を定義・測定、§9 A の理由の訂正) |
| M6 | 反映(実測の事前を U2 に)。round 2 RM6 で `InheritOnEntry` も初期値から外した |
| M7 | 反映(端末のコスト、U10、U3 の事実) |
| M8 | 反映(見積もりの作り直し) |
| M9 | 反映(P6 を前提つき、早期 return の役割、experiments 13・20・26) |
| m1〜m9 | 反映(`engine.rs:272`、`applied` の置き場所、読める窓の `Unknown`、値の流用の理由、U3 の事実、BUG-113 の行、status の依存 PR) |

## 16. Opus レビュー round 2 への対応(2026-10-26)

| ID | 対応 |
|---|---|
| RB1 | 反映: §1.1.1 をログの書式(`platform_state.rs:1254`、`intent_store_override`)に合わせて書き直した(手順 4 の OFF は `IntentStore` の上書き、`DesiredFallback` は true)。L1 では消えないこと、Z は 30 秒から 1 時間へ悪化させることを明記。§4.13-5 の根拠を書き直し。手順 1 の中身の確認と、O3 と方針の衝突を U14・§5 に。L5a・L5b を候補 S に足した |
| RM1 | 反映: §1.2 に字母をそろえた表(shared 405・per-thread 全字母 185・核の字母 9)。summary の「9 本」を削除。§2.1・§14.2 に「O2 の下では Z も per-thread で L2 と同じ I2 のコスト。避ける条件は U2・U10」 |
| RM2 | 反映: `InheritOnEntry` を初期値から外し、候補の規則を「開の引き継ぎだけ、直前の窓から」に狭めた。B1a に閉の向き・往復・起動順のセルを足した |
| RM3 | 反映: タイトル・summary・§0 を「比べて決める」に作り直し、確定(O1〜O4・D8・D9)と比べる候補(S・Z)を分けた。§4.0 に Z が簡素化になるかの評価(示せていない)、§9.1 に S が合格したときに撤去する Z の部分の一覧 |
| RM4 | 反映: `Held` で年齢を延ばす規則を削除(§4.4・§10) |
| RM5 | 反映: §4.9 に今の経路 → `OpOrigin` → belief/drift/授権の写像表。`OpOrigin::Engine` を `UserCommand` に統合。`drift_correction.rs:230` はテストの構築と確認 |
| RM6 | 反映: `ScopeModel` の初期値は O4 のとおり全部 `PerThread`。開の共有は U11 の選択肢 |
| m1 | 確認のみ(引用は一致) |
| m2 | 反映: lang-detect の設定値は報告の転記で未確認と明記 |
| m3 | 対応不要(妥当との評価) |
| m4 | 反映: I3 の開を引き継ぐ窓での定義は U11 と B1a の後に書くと明記 |
| m5 | 反映: Step 4c の入力は未決とし、本番の呼び出し元の列挙を先にする(§4.9・I7) |
| m6 | 反映: L4 の定義に「GJI × tsf-native は B1a の後」 |
| m7 | 反映: 保持単位の表に試行数を併記し、「スレッドごと」と言い切らない |

## 17. Opus レビュー round 3 への対応と所有者の決定(2026-10-26)

| ID | 対応 |
|---|---|
| R3B1 | 反映(所有者の決定): O3・O4 を S にも要件として課す。§0.1・§0.3・§2(I3・I4・I6・I7 を S・Z とも)・§6.1 の表に I3・I4・I6・I7 の列を足し、TTL で戻る・持ち越す S の案は不合格と明記。比べる対象を S′ と Z に絞った |
| R3M1 | 反映: L1・L2 が Step 4c を通じて D8 に反することを §3 に明記し、S を「+ D8 の調整」の形で定義し直す。今の構造でも Step 4c は D8 を満たしていないこと(§0.1)、Step 4c に届きうる非押下の order の起案元の列挙(§4.9) |
| R3M2 | 反映: §1.1.1 を消すには L1′+L5a が要る(§3・§14.2)。L5a の「他の窓」(共有または未確定の組)・「明示操作」(予測の閉を含む)・向き(共有の組は対称、未確定の組は ON 向きだけ、所有者の決定に沿う)を定義 |
| R3M3 | 反映: 未確定の組は両方の値で合格を要件に(§6.1)。§1.1.1 の (i) の読みだけを合格条件にし、(ii) は報告と「誤りが続いた時間」に分けた |
| R3M4 | 反映(確認できず): 区間 2・3・5 は元のログが失われ型が未検証(team-lead の確認)と §1.1 に明記し、ハーネスの BUG-223 の 4 本を「今のコードの型の回帰の列」に弱めた。B0(観測のみのログの改善)を §6.5 に足した |
| m1 | 反映: summary の「B で ON にした後」を「A の実 IME が ON だった(理由は未確認)」に |
| m2 | 反映: status・§1.4・§13 の L1 の条件を「B1a〜B1c と O3・O4 を S に課す決定の後」に |
| m3 | 反映: §1.3 の S の列に L4・L5a の「窓の組の共有の表」(Z の `ScopeModel` と同じデータ)を足した |
| m4 | 反映: L3 +33/−12 行の出典(PR #868 の文書の変種の定義)を添えた |
| m5 | 反映: I7 の合格条件を Step 4c の呼び出し元の列挙を前提に(§2・§4.9) |
| m6 | 反映: §8 #2 に L1 が ADR-191 決定 3 の実装の固定を破ることを足した |

所有者の決定の反映箇所: (1) O3・O4 を S に課す → §0.1・§0.3・§1.4・§2(I3・I4・I6・I7)・§3(O3・O4 との関係)・§6.1・§13-6。(2) U14 → §0.1 の O3′・§1.1.1・§2(I3)・§3(L5a の向き)・§5・§12・§13-7・§14.2。
U2・U10 は「判断を V0 の後にすることの了承」に絞った(§12)。

## 18. Opus レビュー round 4 への対応(2026-10-26)

レビューが読んだ版は `7f8b60756`。run 40397245969(MS-IME × WT の開の共有 6/6)は、その次のコミット `708beff40` で §1.4 に入れてある。

| ID | 対応 |
|---|---|
| R4M1 | 反映: §0.3 の 4 に S′ の中身を明記した。(a) 明示意図の記録を belief 用(寿命なし)と授権用(`IntentStore`、10/30 秒)に分ける、(b) フォールバックの後退(鮮度 3 秒・`expires_at`)を止める、(c) 向きつきの共有の表、(d) L1′、(e) Step 4c。S′ と Z の差は「グローバルな値を窓の組の表で持ち越し/失効させる」か「スコープごとの行を持つ」かに絞られる、と §0.3・§4.0 に書いた |
| R4M2 | 反映: §6.5 に B1a の出口を足した。(c) 対照の不安定の原因を直して 1 回再測定する → (a) B1c → (b) O3′ と U15 の既定で V0・V1 へ進み、shadow の journal で確かめる。run 40397245969 は §1.4 に入れ済み(`708beff40`)。U11 を今すぐ問える形にした |
| R4M3 | 反映: 共有の表を向きつき(A → B)にした(§14.2)。L5a の対称は測った向きだけ(§3)。未確定の組では O3 の対称を ON 向きに限って破ることを O3′ に明記した。測っていない組の既定(O3′ か O4 か)を U15 として、端末の例を添えて所有者に問う形にした |
| m1 | 反映: O3′ の失効の契機に予測(L1′)を含めた |
| m2 | 反映: 未確定の組で O3′ が失効させた件数を、I2 の増加と結び付けて報告する(§6.1) |
| m3 | 反映: B0 は V0 にも測定にも依存しないので、V0 より前に別の PR で入れる(§6.4・§6.5) |
| m4 | 反映: S′ の規模の見当を §3 に書いた(Z より小さいが、L1〜L3 より 1〜2 桁大きい) |
| m5 | 反映: status の条件を「S′ と Z のどちらにするか」に直し、「B1a〜B1c(または出口)と V0 の後」に絞った |

追記(2026-10-26): 保持単位の測定の文書 PR #872 を §14.2 の向きつきの表に取り込んだ(出典・環境〈Windows Server 2025 build 26100〉・「変換モードは測れた全構成で引き継がない」・未測定の向き〈WT → Chromium・Chromium → WT・WT → WT〉・GJI × WT の回ごとの入れ替わり)。

## 19. 所有者の決定 3 件(U11・U15・U10、2026-10-26)の反映

| 決定 | 反映箇所 |
|---|---|
| U11: MS-IME の EDIT → WT の開の共有に O4 を適用しない | §0.1 の O5、§4.1 の初期値(この向きだけ `InheritOnEntry`)、§12、§13-8 |
| U15: 測っていない窓の組の既定は O4(独立)、O3′ の ON の伝播は測った向きだけ | §0.1 の O3′・O6、§3 の L5a(round 4 版の「未確定の組では ON 向きだけ失効」を取り下げ)、§5(§1.1.1・BUG-223 の窓は未確定なので、既定では消えないことを帰結として明記)、§6.1(未確定の組は既定〈独立〉で合格を要件に、「共有」は感度)、§6.5 の B1a の出口 (b)、§11 の 2b、§12、§13-9、§14.2 の既定 |
| U10: 端末を ON 寄りから外さない | §0.1 の O7、§11 の 2、§12、§13-10 |
| status | 「S′ か Z かは B0 → B1 → V0 の比較の後に決める」(§13-11) |
