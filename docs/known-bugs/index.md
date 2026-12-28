# awase 既知の不具合 — 索引

> 1件1ファイルに分割済み。各ファイル先頭の frontmatter に完全なタイトル文字列・関連コミット・関連ADRを保持する。
> ここでの「概要」列は元タイトルの機械的な先頭切り出し（意味的な要約ではない）。判断が必要な場合は必ずファイル本文を開くこと。

## BUG一覧

| BUG | 状態(v2.0.0時点) | 概要 |
|---|---|---|
| [BUG-001](BUG-001.md) | 機構撤去済み | TSF cold-start — probe バジェット超過で1文字目がリテラルになる (WezTerm) |
| [BUG-002](BUG-002.md) | 機構撤去済み | Chrome cold-start — probe タイミング想定外で1文字目がリテラルになる |
| [BUG-003](BUG-003.md) | 機構撤去済み | LiteralDetect 偽陽性（false positive CompositionConfirmed） |
| [BUG-004](BUG-004.md) | 対応しない(既知の制限) | GJI モニター切断時のフォールバック |
| [BUG-005](BUG-005.md) | 未修正(現行コードに残存を確認) | SessionExpired 閾値 (2000ms) が任意値 |
| [BUG-006](BUG-006.md) | 機構撤去済み(本文の注記どおり) | focus_epoch のオーバーフロー ~~（解消済み）~~ |
| [BUG-007](BUG-007.md) | 解決済み(コード確認のみ) | Edge/Chrome フォーカス約500ms後に Engine が必ず OFF になる（偽 FocusProbe 観測） |
| [BUG-008](BUG-008.md) | 解決済み(コード確認のみ) | 外部注入 VK_KANA によるかなロックトグルで JIS かな入力化（GJI/Windows Terminal） |
| [BUG-009](BUG-009.md) | 解決済み(実機確認済み) | post_to_main_thread の誤配送 — WM_IME_KIND_CHANGED / WM_FOCUS_KIND_UPDATE がワーカースレッドから main に届か… |
| [BUG-010](BUG-010.md) | 解決済み(コード確認のみ) | MS-IME で物理ひらがなキー（VK_DBE_HIRAGANA）が食い逃げされ IME ON にならない |
| [BUG-011](BUG-011.md) | 機構撤去済み | UIA 結果のキャッシュキー取り違えで Edge が永久 NonText（全キーがエンジン素通し） |
| [BUG-012](BUG-012.md) | 解決済み(コード確認のみ) | UIA 非同期 focus 分類の適用を無効化（(pid,class) キャッシュ粒度がブラウザと構造的に不一致） |
| [BUG-013](BUG-013.md) | 解決済み(コード確認のみ) | MS-IME cold start — IME ON 遷移直後の送信で先頭文字がリテラル化（「を」→「wお」） |
| [BUG-014](BUG-014.md) | 解決済み(コード確認のみ) | 外部注入 VK_DBE_HIRAGANA を物理かなキーと誤読し、ユーザーの IME OFF を Engine ON で上書きし続ける |
| [BUG-015](BUG-015.md) | 解決済み(コード確認のみ) | Shift 面使用後の Shift 解放で MS-IME が英数モードに落ち、かな入力が数秒壊れる |
| [BUG-016](BUG-016.md) | 機構撤去済み | フォーカス遷移の settle スキップに再試行がなく、belief ON × 実 IME OFF が放置される |
| [BUG-017](BUG-017.md) | 解決済み(コード確認のみ) | CLSID ベース IME 種別の単発フリップで GjiFsm が丸ごと再構築され、Chrome 入力中に cold が単語ごとに発火し続ける |
| [BUG-018](BUG-018.md) | 解決済み(コード確認のみ) | 無操作中の AppKind (TsfNative⇔Uwp/InputSite) 往復後、再開直後の入力が部分欠落する（修正済み） |
| [BUG-019](BUG-019.md) | 機構撤去済み | 一発だけのカタカナ conv 誤読を warmup が鵜呑みにし、GJI が実際にカタカナへ固定される（修正済み） |
| [BUG-020](BUG-020.md) | 解決済み(コード確認のみ) | ドリフト補正の再送が non-ImmCross アプリで no-op のため IME ON / Engine OFF が固定化する（修正済み・実機検証待ち） |
| [BUG-021](BUG-021.md) | 機構撤去済み | Chrome の cold-start 復帰処理が重症度 (Short/Medium/Long) を無視し、確定キー/IME再有効化のたびに過剰発火する |
| [BUG-022](BUG-022.md) | 解決済み(コード確認のみ) | MS Edge で Uwp⇔TsfNative フォーカス往復後、conv=Eisu(英数) に固着し nicola が入力できなくなる |
| [BUG-023](BUG-023.md) | 解決済み(コード確認のみ) | 画面ロック中に離された修飾キーの KeyUp が失われ、Shift/Ctrl が恒久的に stuck する（修正済み・実機再現確認待ち） |
| [BUG-024](BUG-024.md) | 解決済み(実機確認済み) | `is_partial_literal()` が romaji 自体の compose 結果ではなく warmup F2 への |
| [BUG-025](BUG-025.md) | 解決済み(CI検証済み・実機未確認、2026-10-04) | 左Shift単独タップによる「IME-ON 半角英数」持続トグル（BUG-15 hold方式の置換） |
| [BUG-026](BUG-026.md) | 解決済み(コード確認のみ) | FocusChanged 直後 conv が既に NATIVE の場合、idle-conv-check の steady-state 分岐が engine 復帰を永久に見送る |
| [BUG-027](BUG-027.md) | 解決済み(実機確認済み) | per-VK confirm ループが `vk_sent 未設定` を検出すると、リカバリなしで romaji（と巻き込んだ後続文字）を丸ごと失う |
| [BUG-028](BUG-028.md) | 解決済み(コード確認のみ) | `flush_raw_tsf_literal_recovery` が `pending_gji_key_responses` を drain せず、`StartProbe` が数秒… |
| [BUG-029](BUG-029.md) | 解決済み(コード確認のみ) | Chrome per-VK confirm が VK1 以降を誤って `SuspectedLiteral` 判定し、 |
| [BUG-030](BUG-030.md) | 解決済み(コード確認のみ) | `LiteralDetectCore::poll`（`run_per_vk_confirm` 以外の literal-detect 経路）が候補ウィンドウ可視でも SHOW イベン… |
| [BUG-031](BUG-031.md) | 機構撤去済み | `NativeF2Down`（非 TSF）が warm 中でも無条件に cold-mark し、連続 typing の1文字を無用な per-VK confirm レースに晒す |
| [BUG-032](BUG-032.md) | 機構撤去済み | `send_vk_dbe_hiragana_pair` が Win キー押下中のスキップを送信成功と |
| [BUG-033](BUG-033.md) | 機構撤去済み | `Imm32Unavailable` プロファイルでは drift correction が構造的に一度も発火し得ない（belief 自身を「観測」として書き戻す循環） |
| [BUG-034](BUG-034.md) | 解決済み(コード確認のみ) | `SendMessageTimeoutW(SMTO_ABORTIFHUNG)` の `timeout_ms` 未保証により、エンジンスレッド上の同期 IME 読み取りが数秒ブロック… |
| [BUG-035](BUG-035.md) | 解決済み(コード確認のみ) | per-VK confirm が世代をまたいだ stale な confirm 根拠を現世代の証拠として |
| [BUG-036](BUG-036.md) | 機構撤去済み | `RawTsfLiteralRecovery` give-up が Chrome GJI reinit を backspace flush より先に送り、未確定 preedit が… |
| [BUG-037](BUG-037.md) | 機構撤去済み | Ctrl+T 等の同一プロセス内フォーカス移動で IME belief が実状態と乖離しても、唯一の訂正手段（物理 IME キー）が no-op に握り潰される |
| [BUG-038](BUG-038.md) | 解決済み(コード確認のみ) | `RawTsfLiteralRecovery` の give-up 分岐が `pending_deferred` を flush しないため、probe 実行中に届いた別の打鍵が消… |
| [BUG-039](BUG-039.md) | 解決済み(コード確認のみ) | `literal_session_confirmed` が FocusChange・長時間 idle・アプリ切替をまたいで持ち越され、新しい cold セッションの先頭文字が li… |
| [BUG-040](BUG-040.md) | 解決済み(コード確認のみ) | `nc_for_plan` が `gji_settled`（GJI probe の実測結果）を見ずに confirm-key ヒントだけで `nc_fired` を昇格し、genu… |
| [BUG-041](BUG-041.md) | 解決済み(コード確認のみ) | `decide_alt_impersonation` が KeyUp 時点で「なりすまし発動中」フラグを stuck true のまま持ち越し、後続の無関係な Alt 押下まで m… |
| [BUG-042](BUG-042.md) | 解決済み(コード確認のみ) | IME ON・Engine OFF から一切復旧できない（Ctrl+Shift+変換 が no-op、トレイ「状態をリセット」が誤ったウィンドウを対象にする） |
| [BUG-043](BUG-043.md) | 解決済み(コード確認のみ) | `ir_apply_drift_correction`（Blacklist/TsfNative パス）が observation store を更新しないため、同じ IME-OFF… |
| [BUG-044](BUG-044.md) | 解決済み(コード確認のみ) | `tray_wnd_proc` の「到達不能」判断が逆で、トレイ右クリックのコンテキストメニューが一切表示されなくなった |
| [BUG-045](BUG-045.md) | 未修正(現行コードに構造が残存) | per-VK confirm の literal 判定が「代理指標のタイムアウト」に基づく belief であり、actual な TSF composition 状態と乖離しても… |
| [BUG-047](BUG-047.md) | 解決済み(コード確認のみ) | `Vk`/`Tsf` 注入モードで記号（句読点「。」「、」・長音「ー」等）を送ると、cold-start ウォームアップ保護が無いため半角のまま出力される |
| [BUG-048](BUG-048.md) | 機構撤去済み | `Engine::check_active_transition` の対称 `SetOpen` echo がユーザーの明示的な IME OFF 意図（`last_intent`）を… |
| [BUG-049](BUG-049.md) | 解決済み(コード確認のみ) | 小指シフト面（物理 Shift）の全角記号が `shift-conv-guard` の conv 書き込みと競合し半角化する（BUG-47 とは別原因、Phase 1・Phase … |
| [BUG-050](BUG-050.md) | 解決済み(コード確認のみ) | 一度カタカナに入ると IME-ON コンボを押しても永久に復旧できない（デッドロック解消・トリガーとも解消済み、詳細は追補参照） |
| [BUG-051](BUG-051.md) | 対応しない(既知の制限) | TsfNative の drift correction が `TIMER_IME_REFRESH` の恒久停止で再起動されず、IME OFF で Engine ON のまま最大8… |
| [BUG-052](BUG-052.md) | 対応しない(既知の制限) | `PhysicalKeyDisposition::plan` が `VK_DBE_KATAKANA` の KeyDown を「shadow_toggle 不発なら安全」として素通し… |
| [BUG-053](BUG-053.md) | 解決済み(コード確認のみ) | Win キー押下時に検索UIが開くと KeyUp が失われ `PHYSICAL_KEY_STATE[VK_LWIN]` が恒久的にスタックし、以後 IME ON/OFF の実送信が… |
| [BUG-054](BUG-054.md) | 機構撤去済み | `apply_force_on_for_imm_broken` の `conv_mode_policy=force` 経路が20msごとのVK_IME_ON無限再送ループに縮退し、… |
| [BUG-055](BUG-055.md) | 解決済み(コード確認のみ) | `get_ime_wnd`/`set_ime_romaji_mode` が `GetForegroundWindow()`（トップレベル）基準の `ImmGetDefaultIME… |
| [BUG-056](BUG-056.md) | 解決済み(コード確認のみ) | `learn_imm_capability_on_focus` が `ImmGetDefaultIMEWnd`=NULL を1回観測しただけで `Unavailable` を確定し… |
| [BUG-057](BUG-057.md) | 解決済み(コード確認のみ) | `classify_ime_snapshot` の `OsPoll` 観測が `ime_on` を見ずに `conv` だけで英数(`ObservedEisu`)判定するため、一瞬… |
| [BUG-058](BUG-058.md) | 解決済み(コード確認のみ) | 小指シフト面のチョード（Shift+数字等）が `OutputActiveGuard` と `shift-conv-guard` 復元の循環待ちに陥り、通常速度の打鍵でも毎回 ~5… |
| [BUG-059](BUG-059.md) | 解決済み(コード確認のみ) | `ImeModeFsm::on_conversion_mode_read` が FocusChange 直後の cold 判定用ポーリング（1回読み）だけで `confirmed=… |
| [BUG-060](BUG-060.md) | 機構撤去済み(本文の「クローズ」どおり) | `conv_mode_policy = force` 運用中に LINE で全打鍵が「い」になる／IME が JIS かなになる（**クローズ**: 前提機構が ADR-094 で… |
| [BUG-061](BUG-061.md) | 対応しない(既知の制限) | Windows Terminal + MS-IME で JIS かな入力に固定され復旧できない（**解決不能と確定**: Win32 にローマ字/かな入力方式を外部から切り替える公… |
| [BUG-062](BUG-062.md) | 解決済み(実機確認済み) | 物理 Alt+VK_KANA（MS-IME の「ローマ字/JIS かな入力方式切替」ショートカット）を swallow して JIS かな固着を未然に防止（BUG-61 の根本原因… |
| [BUG-063](BUG-063.md) | 再現待ち | 仮想デスクトップ切替後 Windows Terminal で半角のつもりが「くした」とかな変換される（IME belief と actuation の根拠が未分離） |
| [BUG-064](BUG-064.md) | 解決済み(実機確認済み) | config1.db に旧 awase 実験由来の残骸バインドが実在する（F13/F14/F21/F22、バグではなく既知の事実の記録） |
| [BUG-065](BUG-065.md) | 解決済み(コード確認のみ) | `TSF_OBS_TEST_LOCK` 共有ロックが `.lock().unwrap()` で non-poison-resilient なため、1テストの真の失敗が無関係な10テ… |
| [BUG-066](BUG-066.md) | 解決済み(コード確認のみ) | 全角ハイフンマイナス「－」が Chrome/Firefox 等（VK/TSF 送信経路）で長音「ー」に化ける（`build_symbol_to_vk` の VK_OEM_MINUS… |
| [BUG-067](BUG-067.md) | 解決済み(コード確認のみ) | Alt 押下中の合成 `VK_DBE_HIRAGANA` 注入で MS-IME が JIS かな直接入力へ切り替わる（`kp_restore_kana_from_half_widt… |
| [BUG-068](BUG-068.md) | 要確認 | `Blind` drift correction の give-up 後再武装が「鮮度」を「新情報」の代理指標として使うため、TsfNative で短周期に再武装し VK_IME_… |
| [BUG-069](BUG-069.md) | 解決済み(実機確認済み) | `ir_post_focus_change_snapshot` が belief を `applied=Confirmed` へ偽装し、TsfNative の force-on /… |
| [BUG-070](BUG-070.md) | 解決済み(実機確認済み) | GJI 候補確定タイミングで eager warmup（`ConfirmKeyUp`）が GJI の `EndComposition` と競合し、`@` がリテラルとして漏れる |
| [BUG-071](BUG-071.md) | 解決済み(CI検証済み・MSI のみ、ZIP と実機は未確認) | バージョンアップ時に `config.toml`/`layout/*.yab` が失われる（MSI の `MajorUpgrade` スケジューリング欠落 + ZIP アンインスト… |
| [BUG-072](BUG-072.md) | 解決済み(実機確認済み) | タスクトレイ「不具合を報告」ウィンドウの日本語が文字化け（トーフ表示）する |
| [BUG-073](BUG-073.md) | 解決済み(実機確認済み) | BUG-72修正の副作用で「不具合を報告」ウィンドウが背面のまま開き「一瞬表示されてすぐ消える」ように見える |
| [BUG-074](BUG-074.md) | 部分修正(2026-10-04、GJI×Imm32Unavailable のみ・TsfNative 未対応・実機未検証) | `RawTsfLiteralRecovery` の give-up（2連続 raw-tsf-literal）で文字が痕跡なく完全に失われる — BUG-29 が予告していた「次回の… |
| [BUG-075](BUG-075.md) | 未修正 | `StaleConfirm` 回収が「先頭 VK は着弾していない」と無条件に仮定して romaji 全体を再送するため、着弾済みの子音が二重になり促音が増える |
| [BUG-077](BUG-077.md) | 解決済み(コード確認のみ) | TsfNative でフォーカス復帰直後の最初のキーが resync 完了前に PassThrough でリテラル出力される（Alt+Tab 復帰直後の「rの」化） |
| [BUG-078](BUG-078.md) | 解決済み(コード確認のみ) | リモートデスクトップ接続後にローカル側 Ctrl が押しっぱなしになる（Excel/iTunes で入力が壊れる） |
| [BUG-079](BUG-079.md) | 解決済み(実機確認済み) | awase.exe / awase-settings.exe にアプリケーションマニフェストが無いため、Windows のプログラム互換性アシスタント(PCA)が「管理者として実行… |
| [BUG-080](BUG-080.md) | 解決済み(コード確認のみ) | 起動時・モーダルポンプ中のフックキー配送で打鍵が消える/順序が壊れる可能性 |
| [BUG-081](BUG-081.md) | 解決済み(コード確認のみ) | bootstrap直後の初回フォーカスだけ定常のprocess_changed判定を通らない |
| [BUG-082](BUG-082.md) | 解決済み(コード確認のみ) | トレイメニュー表示中のCtrl+C/--exit-afterでアプリが終了しない可能性 |
| [BUG-083](BUG-083.md) | 解決済み(コード確認のみ) | /code-review(Opus敵対的レビュー)によるADR-105/102実装の追加是正5件 |
| [BUG-084](BUG-084.md) | 解決済み(コード確認のみ) | Ctrl+prefix後のpost-bypass latchが別の前景窓の最初の1キーへ誤適用される |
| [BUG-085](BUG-085.md) | 解決済み(コード確認のみ) | `dispatch_probe_actions` の早期returnがdeferred VKフラッシュとGjiFsm通知の両方を飛ばし、`pending_gji_warmup` が… |
| [BUG-086](BUG-086.md) | 解決済み(コード確認のみ) | `EndComposition` が `ColdKind`/`ProbeParams` を固定値で再構築し、Medium/Long probe の `forces_prepend_… |
| [BUG-087](BUG-087.md) | 未修正(現行コードに残存を確認) | `send_romaji_as_tsf_warm` の `LiteralDetectFsm` install が直前の段の検出窓を無警告で破棄しうる（ADR-103の対象外、事前存… |
| [BUG-088](BUG-088.md) | 解決済み(コード確認のみ) | `HOOK_KEYS` リング overflow時にキーが無警告で消える（配送経路、ADR-102/105コードレビュー指摘2） |
| [BUG-089](BUG-089.md) | 対応しない(既知の制限) | gate中にdeferされたCtrl+key（tmux prefix等）ではGJI composition キャンセルが効かない（ADR-102/105コードレビュー指摘4、未対応… |
| [BUG-090](BUG-090.md) | 解決済み(コード確認のみ) | PowerToys「マウスなしでコンピューターを制御」(Mouse Without Borders) 使用中に物理「英数」キーが効かない（「かな」は効く、**追補で根本原因を特定・… |
| [BUG-091](BUG-091.md) | 再現待ち | ネイティブ Win32 マルチフィールドダイアログでのフィールド間 Tab 直後、進行中の FocusProbe/ImmCrossProbe/idle-conv-check の観測… |
| [BUG-092](BUG-092.md) | 解決済み(コード確認のみ) | BUG-33 追補 — `Imm32Unavailable`/`TsfNative` の shadow フォールバック観測 laundering を型で閉じた（ADR-106 決定… |
| [BUG-093](BUG-093.md) | 機構撤去済み(v2 で該当コード自体が無く、症状は構造的に発生しない) | MS-IME の無変換単独タップ delegate が変換中 composition を破棄する |
| [BUG-094](BUG-094.md) | 解決済み(コード確認のみ) | 親指キーを無変換/変換に選び直すと設定画面のドロップダウンが消える |
| [BUG-095](BUG-095.md) | 解決済み(コード確認のみ) | `.yab`のクォート崩れリテラルが無警告で受理される（レイアウト検証不足） |
| [BUG-097](BUG-097.md) | 解決済み(コード確認のみ) | IME apply pending 上書き後の旧成功完了が stale 扱いされ applied が固着する |
| [BUG-098](BUG-098.md) | 主な窓は M-3(`cf48bc67`)で閉じた。残りは小さな窓で実害の記録なし(2026-10-06 訂正、案 D) | generation なし非同期 shadow toggle の完了と focus epoch ゲート |
| [BUG-100](BUG-100.md) | 機構撤去済み | `key_remap` の latch (`LATCHED_TARGET`) が KeyUp 消失や一部の swallow 経路で stuck する |
| [BUG-101](BUG-101.md) | 解決済み(実機確認済み) | `Engine::on_input` の Phase 0 が Consume 済み KeyDown に対応する KeyUp を FSM に一切届けていない（2026-03-31 混… |
| [BUG-102](BUG-102.md) | 解決済み(コード確認のみ) | 起動直後にフォーカスしていたアプリの `ImmCrossProbe`（High）観測が導出から外れ、Medium の定期ポーリングに負ける（bootstrap フェンス desyn… |
| [BUG-103](BUG-103.md) | 修正済み(2026-10-04、実機未検証) | `[[post_bypass]]` は `reload_config()` で反映されない（設定変更に再起動が必要） |
| [BUG-104](BUG-104.md) | 解決済み(コード確認のみ) | 独自 `.yab` レイアウトが UTF-8 でないと起動時に無言でバンドル版へ差し替わる |
| [BUG-105](BUG-105.md) | 解決済み(コード確認のみ) | NICOLA 3鍵仲裁が char1 解放済みなら無条件で char2 側を優先し、タイトな重なりでも無視する |
| [BUG-106](BUG-106.md) | 未修正(根本原因未特定、検知・通知のみ実装) | Teams(WebView2/MS-IME) で送信 romaji VK が JIS かな配列として解釈される |
| [BUG-107](BUG-107.md) | 解決済み(コード確認のみ) | `ImmCapabilityStore` の学習キャッシュが `class_name` のみをキーにしており、winitの汎用クラス名を介して無関係なプロセスの誤学習が `awas… |
| [BUG-108](BUG-108.md) | 解決済み(コード確認のみ) | タスクトレイの「学習キャッシュをクリア」メニュー項目が完全な no-op になっている |
| [BUG-109](BUG-109.md) | 解決済み(コード確認のみ) | `drain_pending_deferred_before_send_if_queue_only`（ADR-123 決定4-3）が recovery resend 自身の送信より… |
| [BUG-110](BUG-110.md) | 要確認 | 物理IMEキー1回の低確度な検出で、NICOLA変換エンジンがフォーカス変更まで無期限停止する |
| [BUG-111](BUG-111.md) | 解決済み(実機確認済み) | `run_ime_refresh` の 500ms 周期リフレッシュが実フォーカス変更の有無に関わらず `[imm-learning] profile 降格` ログを毎ティック再発… |
| [BUG-112](BUG-112.md) | 再現待ち | `ImmCapabilityStore` が `awase-settings.exe` を稀に `Unavailable` と誤学習し恒久化する（BUG-107 の「あ混入」の残存… |
| [BUG-113](BUG-113.md) | 解決済み(実機・CI で再発なし) | Windows Terminal + GJI で、Engine 有効時に物理半角/全角キー（`VK_DBE_SBCSCHAR`）を押すと余分な「@」が出力される（**二重actua… |
| [BUG-114](BUG-114.md) | 解決済み(実機確認済み) | Windows Terminal（TsfNative プロファイル）の `FocusChanged` 分類が `Standard`/`ImmCross` にフォールバックし、dri… |
| [BUG-115](BUG-115.md) | 解決済み(コード確認のみ) | `awase-gji-config` の `session_keymap` フィールド番号が誤っており、GJI が無変換/変換キーでIME ON/OFFを制御する overlay … |
| [BUG-116](BUG-116.md) | 解決済み(実機確認済み) | Shift+物理かなキー（JIS配列 `VK_DBE_KATAKANA`）でカタカナ変換に切り替わらない（BUG-52修正のリグレッション、**決定1/2実装・実機確認済み**） |
| [BUG-117](BUG-117.md) | 再現待ち(Chrome+GJI では再現せず、2026-10-04) | `UserImeSetIntent{source: PhysicalImeKey}` が発生源を検証せず `desired_open` を無条件上書きし、Edge(TsfNativ… |
| [BUG-118](BUG-118.md) | 機構撤去済み | 無変換/変換 delegate-to-open-axis の `TurnOn` 方向が構造的に発火できず、GJI 自身が IME を ON にしても NICOLA 変換が起動しない… |
| [BUG-119](BUG-119.md) | 機構撤去済み | GJI自動検出の無変換/変換 `delegate_to_open_axis` が、ユーザーが明示的に選んだ「常に送出する（パススルー）」設定を無視して物理キーを握りつぶす（**`T… |
| [BUG-120](BUG-120.md) | 対応しない(既知の制限) | Windows Defenderが`Behavior:Win32/Persistence.A!.ml`としてawase.exeを誤検知（対策は補助的、未確認・恒久対策はコード署名） |
| [BUG-121](BUG-121.md) | 再現待ち | `Ctrl+無変換`（`keys.ime_off`既定ホットキー）が、実IME状態と belief がズレた直後に稀に「@」を誘発する（既存の独立バグ、develop回帰ではない・… |
| [BUG-122](BUG-122.md) | 機構撤去済み | ADR-153決定1「ケース2」（無変換/変換単独タップの明示config、`"on"`方向）が、`IntentWitness::from_physical` の witness … |
| [BUG-123](BUG-123.md) | 機構撤去済み | ADR-153決定1「ケース2」修正（BUG-122）後、`*_solo_tap_always_suppress = false`環境で無変換/変換キー単独タップがGJIへ二重の信… |
| [BUG-124](BUG-124.md) | 機構撤去済み(「@」の再発可否は実機未確認) | ADR-153決定1「ケース3」の"off"×belief既にOFFを全面撤回したところ、GJI自身のTSFキー横取りによる「@」再現に逆戻りした（設計の見直し不足、同日中に「抑止… |
| [BUG-125](BUG-125.md) | 機構撤去済み | 明示config対象VKが現在のNICOLA親指キー設定と一致しない場合、GJI自動検出由来のactuationがマスクされず二重actuationしうる（/code-review… |
| [BUG-126](BUG-126.md) | 対応しない(既知の制限) | （未確認・理論的リスクとして調査しクローズ）タイマー経路の親指タイムスタンプがdrain replay時にライブ再取得され、別の押下の値と誤って比較されうる懸念——実機未再現、失敗… |
| [BUG-127](BUG-127.md) | 解決済み(コード確認のみ) | `OUTPUT_GATE` drain replay 中、親指キー押下タイムスタンプがイベント捕捉時点ではなくリプレイ実行時点のライブ値で再構築され、既に消費済みの押下と無関係な後… |
| [BUG-128](BUG-128.md) | 解決済み(実機確認済み) | Chrome で Ctrl+無変換 直後に explorer.exe 内の別 UWP 入力面へフォーカスが移ると、無関係な cached ON が復元され force-ON まで誤発火する |
| [BUG-129](BUG-129.md) | 解決済み(コード確認のみ) | 【解決済み・仕様と判定】`flush_pending`の`PendingCharThumb`腕が`ComposingHint`（現`ThumbRawVkEmission`）を参照しない件、根本原因はコード見… |
| [BUG-130](BUG-130.md) | 解決済み(コード確認のみ) | `tsf::probe::tests::check_now_show_only_confirm_becomes_stale_after_grace_expires` がwindows-build CIで稀にflake（テスト自体の不具合、実装バグではない） |
| [BUG-131](BUG-131.md) | 機構撤去済み | `kana_mode_restore_key_down`（ADR-137決定2のM-2ラッチ）の解除条件がDBEキーのDown/Up vk非対称で成立せず固着する |
| [BUG-132](BUG-132.md) | 解決済み(コード確認のみ) | `hook.rs`の`LEFT_THUMB_DOWN_AT_US`がDBEキーのDown/Up vk非対称で親指キー押下中ラッチしうる（修正済み・実機未検証） |
| [BUG-133](BUG-133.md) | 機構撤去済み | Standardプロファイル×ImmCross失敗フォールバック時、随伴warmupがGjiDirectStrategyの実送信直後に重複する（修正済み、ADR-167） |
| [BUG-134](BUG-134.md) | 解決済み(コード確認のみ) | tray.rs::restart_self()がBUG-79と同型のos error 50で失敗しうる（修正済み・実機未検証） |
| [BUG-135](BUG-135.md) | 機構撤去済み | ADR-121のVK_IME_ON冪等再送、即時パスがpending_explicit_reassertラッチを解除せず冗長送信しうる（クローズ: 対象機構自体を撤去済み） |
| [BUG-136](BUG-136.md) | 機構撤去済み | ADR-121のVK_IME_ON冪等再送ゲートがVK_DBE_HIRAGANA限定で、対称のはずのKatakana/Henkan/Muhenkanが対象外（クローズ: 対象機構自体を撤去済み） |
| [BUG-137](BUG-137.md) | 機構撤去済み | explicit_ime_action_targetのKeyDown/KeyUpステートレス再評価が、押下中にbeliefが変化すると孤立KeyUpを漏らしうる（未修正） |
| [BUG-139](BUG-139.md) | 解決済み(コード確認のみ) | ADR-163のActuationDecisionRecord診断が、with_app再入時のskipカウンタ二重加算と一部同期記録点のcaller未設定を持っていた（修正済み） |
| [BUG-140](BUG-140.md) | 解決済み(コード確認のみ) | `right_thumb_key`と同じキーを`keys.ime_detect.on`に登録すると、変換キー単独タップ毎にIME再適用が暴発し、GJI自身の変換機能と競合+「あ」混入 |
| [BUG-141](BUG-141.md) | 解決済み(コード確認のみ) | gji_direct_already_matchesがcandidate_was_seen desync証拠を無視し2・3回目のCtrl+無変換を無送信で握り潰す（ADR-171「案Z」で修正案起草済み） |
| [BUG-142](BUG-142.md) | 再現待ち | Windows Terminal + GJI、物理半角/全角キーの繰り返し押下でIME ON/Engine ONに固着。原因はshadow-toggleの固定方向no-op誤判定、keys.ime_detect.toggleでToggle解決に変えると実機A/Bで解消確定（ADR-175） |
| [BUG-143](BUG-143.md) | 機構撤去済み | classify_mode_key_ime_actionがsession_keymap==CUSTOM以外ではcustom_keymap_tableを一切参照せず、実在するHenkan=IMEOn設定を無視していた（ADR-174、修正済み） |
| [BUG-144](BUG-144.md) | 機構撤去済み | 較正probeループがフォーカス不一致時にtracker.tick()をスキップし、settle window外の値がpostとして混入しうる（ADR-176 176-T9a、コードレビューで発見・修正済み） |
| [BUG-145](BUG-145.md) | 解決済み(コード確認のみ) | 文字→無変換/変換の押下間隔が閾値をわずかに超えると、チョードが文字単独+親指単独タップに割れ、生の親指VKがGJIへ届いて半角英数化する（ADR-182、決定1・1b・1c修正済み） |
| [BUG-146](BUG-146.md) | 解決済み(コード確認のみ) | 半角英数（ObservedEisu）検出時にawaseがopen軸へfalseを書く（IMEはONのままなのにbelief/intentだけOFF扱い、起票のみ・未修正） |
| [BUG-147](BUG-147.md) | 再現待ち | awase起動中、まれに物理キー1押下がGJI(ATOKプリセット)に届かない（awase側ログは正常な通過→再注入。クリーンな条件では再現せず、原因未確定、ADR-186） |
| [BUG-148](BUG-148.md) | 解決済み(CI検証済み・実機未確認) | awase起動時に既にフォーカスがあるアプリでは、プロセス切替まで明示IME意図が記録されず、FSM委譲のSetOpenが全てUnwarrantedでキーが飲み込まれる |
| [BUG-149](BUG-149.md) | 修正済み・CI 検証済み(素通し設定、実機未検証、2026-10-06) | Chrome(TsfNative)で、ひらがなキー/Shift+無変換によるかな→半角英数のあと、EngineがOFFにならず英数なのにNICOLAが動き続ける（3/3再現、awase停止の対照は正常、原因は一部のみ特定、未修正、ADR-186） |
| [BUG-150](BUG-150.md) | 修正済み・CI 検証済み(実 Chrome の素通し設定、実機未検証、2026-10-06) | ATOKプリセットで無変換/変換をパススルーする設定(既定)では、実IMEはGJIが開閉するのにEngineが追随しない（IME OFFでもEngine ONのまま） |
| [BUG-151](BUG-151.md) | 解決済み(CI検証済み・実機未確認) | cold(awaseがまだIMEを書き込んでいない)状態で、ひらがなキーによるかな→半角英数の後にEngineがOFFにならないことがある(20ms再読み取りがSkipTyping) |
| [BUG-152](BUG-152.md) | 解決済み(実機確認済み) | Microsoft IME本体で、最初のImmCross set-openがタイムアウトすると非冪等なVK_KANJIトグルが開いたIMEを閉じ、Engine ON + IME OFFになる |
| [BUG-153](BUG-153.md) | 解決済み(実機確認済み) | ADR-191の撤去後、awaseが書かない英数(0xF0)・カタカナ(0xF1)をSuppress列挙が握りつぶす疑い(実機では起きず、Suppress対象を狭めた) |
| [BUG-154](BUG-154.md) | 解決済み(実機確認済み) | awaseが通したIMEモードキー（ひらがな0xF2など）の再注入が`wScan=0`で、実機のGJI（MS-IMEプリセット）ではIMEを開かない（ADR-191の撤去後、awase無しなら開くF2が閉→開に失敗） |
| [BUG-155](BUG-155.md) | 解決済み(実機確認済み) | 通過マークの追随（意図の破棄と60ms読み直し）が、直前の読み取り失敗から今回成功して観測失敗カウントがリセットされると黙って止まり、予測がfenceで無視されたまま約12秒Engineが固まる（ADR-191、実機co… |
| [BUG-156](BUG-156.md) | 解決済み(CI検証済み・実機未確認) | 予測(KeyEffectPredicted)がbeliefだけを動かしても、awaseの書き込み記録(applied)が古いまま残り、GjiDirectのalready-matched判定が古い記録で書き込みを省く（半角… |
| [BUG-157](BUG-157.md) | 解決済み(CI検証済み・実機未確認) | 通過させたモードキーの結果(実IMEの開閉)を desired_open へ採らず、ドリフト補正がユーザーの操作(ひらがなで開いたIME)を閉じ直す |
| [BUG-158](BUG-158.md) | 解決済み(CI検証済み・実機未確認) | 通過させたモードキーの直後の読み取りが空振り(MS-IME本体のime_on=None)だと、古い明示意図が残りポーリングが止まったまま次のモードキーまでEngineが固まる |
| [BUG-159](BUG-159.md) | 解決済み(CI検証済み・実機未確認) | GJIで英数のまま半角/全角を閉→開すると、awaseが入力モードを英数→ひらがなに直し、Engineだけ ON になる(読めない窓) |
| [BUG-160](BUG-160.md) | 解決済み(コード確認のみ) | Shift+無変換/変換で`ModeKeyConfig::Passthrough`を設定したユーザーには即座の素通しが効かず、NICOLAのチョード保留(PendingThumb)に入ってしまう |
| [BUG-161](BUG-161.md) | 解決済み(コード確認のみ) | 旧UI「IMEオン/オフ」トグル(コード`CE`)は無変換/変換キーの実IME挙動を変えない、という2026-09-07記述の誤りが実機検証(7パターン)で判明 |
| [BUG-162](BUG-162.md) | 解決済み(閉ループ・CI 検証済み。残る限界も v2.0.0 で再現せず、2026-10-04) | develop最新(2026-09-23)でADR-186撤去実験の`baseline`(期待PASS)がFAILする(`outcome=Unwarranted`が2件、未修正) |
| [BUG-163](BUG-163.md) | 解決済み(CI検証済み・実機未確認) | 起動直後の`desired_open=true`初期値により、IMEを閉じて起動するとdrift correctionが`set_ime_open(true)`を繰り返す(修正済み・CI確認済み、実機確認待ち) |
| [BUG-164](BUG-164.md) | 構造は残存・症状は v2.0.0 の閉ループで再現せず(2026-10-04) | 古い High 観測が新しい Medium 観測を隠す(`most_recent_trusted`/`derive_any`、鮮度窓3秒内は時刻を見ない、未修正) |
| [BUG-165](BUG-165.md) | 解決済み(CI検証済み・実機未確認) | TsfNative+GJI の高速打鍵で cold probe 中に `pending_deferred` 上限(32 VK)超過し文字が消える(修正済み・クローズ) |
| [BUG-166](BUG-166.md) | 解決済み(CI検証済み・実機未確認) | MS-IME+EDIT で起動直後に `ime_on=Some(false)` を観測し Engine が約14秒OFFのままローマ字が生で入る(ハーネス修正済み・未再現でクローズ) |
| [BUG-167](BUG-167.md) | 解決済み(コード確認のみ) | 設定GUIが書く `Ctrl+Shift+VK_F12` を `parse_hotkey` が `VK_VK_F12` と解釈し、エンジン切替ホットキーが無言で登録されない |
| [BUG-168](BUG-168.md) | 解決済み(CI検証済み・実機未確認) | Chrome+GJI で StaleConfirm 2連続 → reinit(IME OFF→ON)が入力中の未確定文字を全消失させる(修正済み・CI確認済み・実機未確認) |
| [BUG-169](BUG-169.md) | 未修正(CI の特性テストで再現、2026-10-04) | 設定GUIの n-gram ファイル欄を空にして保存しても、次の読み込みで既定のファイルに戻る(既存の制約・未修正) |
| [BUG-170](BUG-170.md) | 解決済み(実機確認済み) | Unwarranted 経路で GjiFsm への同期が届かず OffCold に固着、毎打鍵 per-VK→StaleConfirm→ESC で未確定文字が消える(GJI+Edge/Meet。修正済み・実機検証済み(2026-09-30)・残作業あり) |
| [BUG-171](BUG-171.md) | 未修正(コード上は残存・CI では途中の語の ESC を再現できず、2026-10-04) | per-VK confirm の StaleConfirm(escape=true)が途中の語で既存の未確定文字まで ESC で消す(未修正) |
| [BUG-172](BUG-172.md) | 一部解決(GJI × 実 Chrome は解決済み・CI検証済み、MS-IME 側は修正せず) | MS-IME+TsfNative で IME が閉じていても、msime-ready ゲートが conv の NATIVE を「ON確認」と扱い生ローマ字が入る(CI観測、実機未確認) |
| [BUG-173](BUG-173.md) | 解決済み(コード確認のみ・実機未確認) | GJI + TSFネイティブで物理ひらがなキー(0xF2)が常にSuppressされ、カタカナ固着から戻れない（ADR-100でwarmupがVK_IME_ON化し代替F2再送の契約が崩れていた） |
| [BUG-174](BUG-174.md) | 機構撤去済み(原因かどうかは実機未確定) | Ctrl↑のたびに awase 自身が `VK_IME_ON` を注入していた(CtrlUp warmup)。「@」報告の被疑箇所として撤去(原因かは実機未確認) |
| [BUG-175](BUG-175.md) | 機構撤去済み | eager warmup(`VK_IME_ON` の合成注入)が Win 以外の修飾キー押下中にも送られ、WT+GJI で Ctrl+Shift 押下中に「@」が出る(eager warmup は ADR-212 で撤去済み、知見は ADR-208 L3' に引き継ぎ) |
| [BUG-176](BUG-176.md) | 要確認(一部修正済み・CI検証済み、実機の偽 OFF は未解決) | 実 Edge(GJI・Imm32Unavailable)で他プロセスが注入した VK_IME_OFF の後、IME は開いたままなのに awase が open=false へ追随して Engine を OFF にする(偽 OFF。初回セッションのみ・再現条件不明、#377 の効果自体は実機で確認済み) |
| [BUG-177](BUG-177.md) | 解決済み(実機確認済み) | JIS キーボード実機(GJI)で学習プロセスが自分の注入した半角/全角(0xF3/0xF4)のキーアップを「物理入力」と数え、序盤で必ず interference 失敗する |
| [BUG-178](BUG-178.md) | 解決済み(実機確認済み) | GJI(session_keymap=2 + 古い custom 表が残る構成)の実機で awase-keymap-learn-win が cell=73/84 のまま 22 分以上進まず終了しない |
| [BUG-179](BUG-179.md) | 解決済み(CI検証済み・実機未確認) | CI の MS-IME 構成で awase 起動後に起動した Chrome へ IME 操作なしで k,a を打つと kiu になる |
| [BUG-182](BUG-182.md) | 解決済み(コード確認のみ・実機未確認) | panic_reset が非 Imm32 窓（Chrome/Edge・TsfNative）で実 IME を開かない（ADR-213 P2c の ActivationSync 撤去による回帰） |
| [BUG-180](BUG-180.md) | 解決済み(CI検証済み・実機未確認) | 候補窓 SHOW/HIDE の保留 latch が IME OFF・フォーカス変更で捨てられず、次の drain で前セッションの StartComposition が配られる |
| [BUG-181](BUG-181.md) | 解決済み(コード確認のみ・実機未確認) | `hook.rs`の`physical_key_state`がVK単位のため、Down=0xF2/Up=0xF0の物理ひらがなキーの2回目以降の押下が押下IDを失う |
| [BUG-183](BUG-183.md) | 解決済み(CI検証済み・実機未確認) | 入力言語のホットキー経由でロシア語へ切り替えると、awase が日本語入力のまま残る(Alt+Shift・Win+Space では即座に非活性になる) |
| [BUG-184](BUG-184.md) | 再現待ち(再現せず・要追加情報) | MS-IME で物理 英数 キー(IME OFF)を Suppress して ImmCross で閉じる際、未確定文字を確定せず、消える疑い |
| [BUG-185](BUG-185.md) | 対応しない(既知の制限) | MS-IME × Chrome で、入力中の文字が残っている間の OFF が IME を閉じず半角英数になる(対応しない既知の制限) |
| [BUG-186](BUG-186.md) | 修正済み(CI 検証済み・実機未確認、PR #556、ADR-244) | 半角英数持続トグル中に IME 側のモードキー(変換・英数・ひらがな)でかなへ戻すと Engine が OFF のまま(`か`、実 Chrome × MS-IME 本体) |
| [BUG-187](BUG-187.md) | 対応しない(却下相当、現行機序なし) | GJI(ATOKプリセット)が injected=false の VK_DBE_HIRAGANA を周期送信し IME OFF を巻き戻す疑い |
| [BUG-188](BUG-188.md) | 未修正(CI で再現、ADR-227 D0-5) | TsfNative(Windows Terminal)で外部から IME が閉じたあと、Engine ON × IME 閉の drift で生ローマ字が出る |
| [BUG-189](BUG-189.md) | 修正実装済み・CI 確認待ち(ADR-233) | Flutter × MS-IME で古い ImmCrossProbe(High,false)が優先され打鍵の途中で Engine が一瞬 OFF になる |
| [BUG-190](BUG-190.md) | 修正実装済み・CI 確認済み・実機未検証(ADR-238) | MS-IME の一過性の conv=0 を 1 回の読みで英数モードと採用して Engine が止まる |
| [BUG-191](BUG-191.md) | 調査済み・現状のまま記録のみ(所有者判断 2026-10-06、再開条件は BUG-191.md) | ImmCross(Standard)で古い ImmCrossProbe が drift 補正の根拠に選ばれ続け、StaleObservation で補正が見送られる |
| [BUG-192](BUG-192.md) | 修正済み(CI 検証済み・実機未確認、PR #556 に同梱、2026-10-08) | ひらがなキー直後の持続半角英数 → 無変換で入力が空になる(実 Chrome × MS-IME 本体) |
| [BUG-193](BUG-193.md) | 修正済み(CI の strict で確認、実機は未確認、2026-10-18) | プロセスをまたぐフォーカス移動で、持続半角英数トグルの強制復元が旧窓に届かず、旧窓が半角英数のまま残る(MS-IME 本体・GJI)
| [BUG-194](BUG-194.md) | 構造は残存・実環境では未観測(2026-10-08) | RAW_TSF_LITERAL(raw TSF リテラルの回収待ち)に focus 世代ガードが無く、record と flush の間に FocusChange が割り込むと別窓へ BS/ESC/再送が届きうる
| [BUG-195](BUG-195.md) | 起票(原因は仮説のみ、2026-10-09) | GJI を使っているのに awase が Microsoft IME と同定し、MS-IME 用の msime-ready ゲートで Windows Terminal の「の」が生ローマ字 `no` になる |
| [BUG-196](BUG-196.md) | CI 再現・修正で解消(実機未確認、2026-10-10) | 英数を F13〜F24 に割り当てた構成で、GJI が半角英数になっても Engine が ON のまま追随しない |
| [BUG-197](BUG-197.md) | 起票(原因確定・修正未着手、2026-10-10) | 音声入力ソフト(Spokenly)が注入する Ctrl+V の V が、注入 Ctrl を修飾として数えないため「ふ」に化ける |
| [BUG-198](BUG-198.md) | 起票(CI 再現・原因は仮説、2026-10-10) | 他アプリが KEYEVENTF_UNICODE(VK_PACKET)で注入した文字が、awase 経由だと保留→再注入で失われ丸ごと消える |
| [BUG-199](BUG-199.md) | CI 再現(経路B)・修正案あり(PR #613、ADR-256、2026-10-11) | モードキー直後の窓の中の追随が arm より前の awase の書き込みを見ず、窓より遅く届く書き込みが古い観測で上書きされる(経路B を修正、経路A は再現なし) |
| [BUG-200](BUG-200.md) | 未修正・切り分け済み(2026-10-12、ADR-258 D0')。追随(ADR-227 (i))は働き、残る害は最初の1打鍵の消失 | IME が実際は OFF で awase の認識が ON のとき、Imm32Unavailable × GJI の窓で、追随より前に最初の1打鍵が raw TSF リテラル回収の Backspace で消える |
| [BUG-201](BUG-201.md) | ADR-260 修正・developマージ済み(PR #627、`feb955fdd`)、CI実測で確認(2026-11-16)。報告の一太郎(観測の無い窓)には効かない・実機未確認 | 英数(複合キー・トグル)を押しても、belief と実 IME の入力モードの逆位相が解消されず固定される(Imm32Unavailable × GJI) |
| [BUG-202](BUG-202.md) | 修正済み(PR #636、`c816800e`、2026-10-18)。実機の実害・修正後の実機確認は未実施(ADR-264 決定 7) | 右クリックメニュー(#32768)の項目にカーソルを乗せると、focus 追跡がメニュー窓を窓の切替として拾い、tsf-gate が PendingWarmup になって保持キーが解除される |
| [BUG-203](BUG-203.md) | 未修正(CI の近似の窓で確認、2026-10-17)。実 Chrome+GJI では flip 再現せず(2026-10-18)、優先度下げ | GJI の観測の無い窓で、メニューから Direct Input(IME 閉)を選んだ直後、GJI の I/O 推論が belief を ON に倒して Engine を有効化する |
| [BUG-204](BUG-204.md) | 食い違い自体は未修正(初期値の改名のみ実施、2026-10-18)。実機の実害は未確認。フォーカス移動の関連は実機(ATOK + 変換キー)で救われた。機序は ADR-266 | belief の入力モードの初期値(以前は ObservedRomaji=「観測済み」と名乗っていた。現在は AssumedRomaji{Startup})が、閉→開で「変えない」のまま残って、半角英数を覚えた IME の開いた結果と食い違う(フォーカス移動で前の窓のモードが残る関連も同票) |
| [BUG-205](BUG-205.md) | 修正済み(2026-10-18、変換キー・Space・無変換で入った場合を実測で確定)。無変換のみ IME によって逆(ATOK は破棄) | 変換中の Esc の後の入力中の段階が、予測器(Esc の保持→段階なし)と擬似 IME の仮定(Esc→入力中)で食い違った。実測で、変換キー・Space は入力中に戻り、無変換は ATOK だけ入力を破棄すると確定し、予測器を直した |
| [BUG-206](BUG-206.md) | 未調査(オフラインの集計のみ、2026-10-18)。実機の実害は未確認 | GJI の MS-IME プリセットで、閉からひらがな・半角/全角・無変換を押しても IME が閉のまま、という実測が表(格子)と食い違う(`--walk` で 44/296 打鍵、閉から開くはずのキーの 58% が開かない)。読みが嘘をついているのか表が外れているのかは未確定 |

## その他の資料

| 資料 | ファイル |
|---|---|
| 実装アーキテクチャ概要（2026-06-02 時点） | [architecture-overview.md](architecture-overview.md) |
| デバッグ方法 | [debugging-guide.md](debugging-guide.md) |
| 2026-07-25: Windows実機での`cargo test --lib -p awase-windows`初回実行で判明したテスト自体の不具合（実装バグではない） | [NOTE-2026-07-25-test-infra.md](NOTE-2026-07-25-test-infra.md) |
| FEATURE-115: 打鍵列機能（ADR-115）実装状況・既知の限界 | [FEATURE-115.md](FEATURE-115.md) |
| [BUG-207](BUG-207.md) | 修正を PR にした(2026-10-18、CI 待ち)。実機の確認は未実施 | Mozc Readable で入力すると、awase が raw-tsf-literal と誤判定して入力した文字をバックスペースで消す(I/O の監視が GoogleIMEJaConverter に固定され、Mozc 系の mozc_server を見ていない) |
| [BUG-208](BUG-208.md) | 修正を PR にした(2026-10-19)。実機の確認は未実施 | Mozc Readable で、ひらがなにはなるのに変換候補にならない(GJI 用の PendingGjiConfirm と eager unicode が Mozc で永久に続き、かなが直接送られる) |
| [BUG-209](BUG-209.md) | 修正を PR にした(2026-10-19)。実機は未確認 | Mozc Readable で、cold の最初のローマ字がリテラルになる(「をもと」→「wo もと」。BUG-208 の修正が露出させた) |
| [BUG-210](BUG-210.md) | 対象のコードごと撤去(2026-10-22、ECRS MB-02) | warm パスの literal 検出ベースラインが送信後に取られ、応答の速い GJI の write が吸収されて literal と誤判定しうる |
| [BUG-211](BUG-211.md) | 未修正(2026-10-22、擬似 IME の全列挙で発見)。実害は未確認 | 入力中の BS(予測なし)の後、予測器の追跡の段階が Typing のまま残り、未確定文字が空になった後の変換・無変換・英数・半角/全角・IME OFF の開閉を誤予測する |
| [BUG-212](BUG-212.md) | 未修正(2026-10-22、擬似 IME の全列挙で発見)。実害は未確認 | GJI の MS-IME プリセットで半角カタカナ(conv 0x13)のとき、予測器は 0x13 を表せずひらがなとみなし、英数キーを「半角英数へ」と予測する(実 IME はひらがなへ) |
| [BUG-213](BUG-213.md) | 修正を PR にした(2026-10-22)。実害は CI で再現 | トレイ・engine_toggle_hotkey 起点の ON が、押下 ID が無い(press=None)ため applied の「すでに一致」で省かれ、実 IME が閉じたまま残る(実 Chrome × GJI)
| [BUG-214](BUG-214.md) | 修正を PR にした(2026-10-23)。CI で再現・確認、実機は未確認 | 窓切替から 0〜30ms の最初の 1 打鍵が前の窓の IME 状態で処理される(#809 で TsfGate を撤去した後)。WT・WezTerm × GJI では素通しの変換キーが GJI を閉じ、以後ローマ字のまま |
| [BUG-215](BUG-215.md) | 修正を PR にした(2026-10-24)。実機再確認は未了 | Zoom のチャット欄で、正しく入った文字を awase が raw-tsf-literal の回収(Backspace)で毎回消す |
| [BUG-216](BUG-216.md) | 修正を PR にした(2026-10-24)。擬似窓で再現・確認、実機は未確認 | 2 番目のキーの書き込みだけが閾値に届かない窓で、ESC + 全体の再送が連鎖して文字が消える(per-VK の 2 番目以降の疑い) |
| [BUG-217](BUG-217.md) | 修正を PR にした(2026-10-24)。実機の再測定あり | Zoom のチャット入力欄で、awase が注入するキーの「↓から↑まで」が短すぎて母音などが落ちる(かくにんをおねがいします → かｋにんをんぎします。) |
| [BUG-218](BUG-218.md) | 修正を PR にした(2026-10-25)。実機は未確認 | Windows Terminal で Ctrl+無変換(IME OFF)の直後に、フォーカス検出の遅れで古いキャッシュの ON が復元され、エンジンだけが ON になる(「zoom」が「zotumo」)|
| [BUG-219](BUG-219.md) | 未修正(2026-10-25)。原因の一部は確定、再現は未了 | Mozc Readable + Chrome で、打鍵中に belief が一瞬 IME OFF に倒れ、その間の打鍵が変換されず素通りする(「かんけいできますか？」が「かんけいできますw１」に) |
| [BUG-220](BUG-220.md) | 修正を PR にした(2026-10-25)。実機は未確認 | ime_on_eisu が、半角英数の戻り待ちのある窓へ戻った直後に入りを見送り、「function」がかなになる |
| [BUG-221](BUG-221.md) | 修正済み・実機確認済み(2026-10-26、#849) | Ctrl を押したままひらがなキー(F2)を押すと、実 IME は ON なのに awase の belief は OFF のまま残り、直後の「た」が素の E になる(Windows Terminal×GJI) |
| [BUG-222](BUG-222.md) | 修正を PR にした(2026-10-26)。実機は未確認 | ime_on_eisu で入った半角英数のあと F2 を押しても、tsf-native × Mozc で Engine が活性に戻らない |
| [BUG-223](BUG-223.md) | 修正済み(2026-10-27、ADR-282 の Z を既定に、#893)。CI で確認、実機は未確認 | 窓切替で desired_open の false が持ち越され、IME は ON なのに belief が OFF のまま Engine OFF で「こうしき」が「るしき」になる(GJI) |
| [BUG-224](BUG-224.md) | 修正を PR にした(2026-10-26)。実機は未確認 | lang_detect の保持中に窓が変わって保持列を捨てると、修飾キー(Shift)の Up も捨てて OS で押されたままになる。パニックリセットが保持を解放しない |
| [BUG-225](BUG-225.md) | 修正を PR にした(2026-10-28)。実機は未確認 | Mozc の cold 最初の送信 `ko` の先頭 `k` を TIP が見ず、`kおちら` になる。入力中の文字ができているので確認済み扱いで回収されない |
| [BUG-226](BUG-226.md) | 対象の窓に LINE を足す PR を出した(2026-10-28)。実機は未確認 | LINE(Qt663QWindowIcon)では ADR-270 の確認も ADR-284 の回収も張られず、cold の最初の `ko` が `kおちら` になる |
| [BUG-227](BUG-227.md) | 修正を PR にした(2026-10-29)。実機は未確認 | Mozc の確認が成功しても連続失敗の数が戻らず、次のリテラルで `s` を消さずに諦めて「さいしんか」が `sあいしんか` になる |
| [BUG-228](BUG-228.md) | 修正を PR にした(2026-11-08)。実機は未確認 | decider="lr" が無操作後の数字キー単打だけで英数と誤判定し、ime_on_eisu の不可逆な入りを起こす(dragonflyg4・msedge) |
| [BUG-230](BUG-230.md) | 原因1はADR-290 D1″で修正・developマージ済み(2026-11-10、#933)。原因2(GJI確認)は未着手。実機確認は未着手 | 半角英数トグル保持中にひらがなキー(F2)を押しても toggle_held が解除されず、Mozc の実際のモード切替完了を待たずにNICOLAのローマ字を送るため、一時的にローマ字がリテラルで出力される |
| [BUG-231](BUG-231.md) | 原因特定、ADR-291 D1′として修正・developマージ済み(PR #938、`96fa5e40d`、2026-11-13)。実機デプロイ後の再確認は未着手 | ADR-290適用後も、かなキーで半角英数トグルを手放したあとEngineの活性再評価が次の物理キー/フォーカス変更まで走らず、最大約13.5秒ローマ字がリテラルで出力され続ける |
| [BUG-232](BUG-232.md) | 原因確定、ADR-291 D5として修正・developマージ済み(PR #935、`97d849bfe`、2026-11-12) | Chromeで明示的にIME OFFキーを押した直後(~100ms)、mozc-shmの古い読みがEngineが読む候補Zを再びONへ上書きし、直後の打鍵(「mermaid」の最初の"m")がローマ字変換されてしまう |
| [BUG-233](BUG-233.md) | 原因確定、ADR-292のG3・Pとしてdevelopマージ済み(PR #936、`6439bc7d2`、2026-11-12)。round5レビューでPの既知の限界を記録。実機確認は未着手(dragonflyg4オフライン) | Zed(`herdr-app.exe`)でモードキー直後、mozc-shm実測の裏取り前にローマ字を送信し「これ、」が`kore,`とリテラル化する |
| [BUG-234](BUG-234.md) | 修正をマージ(2026-12-04、PR #941)。実機未確認・settle の値は暫定 | settle窓(170ms)がMozc自身の非同期な開閉切替完了(実測最大約2秒、BUG-230)より短く、明示OFF直後の古い読みを外部変化と誤認してbeliefを再びONへ戻す(「svg」が「sfuse」になる) |
| [BUG-235](BUG-235.md) | CI で再現を固定(2026-12-15)。原因未調査 | 同一プロセス内の窓移動(ADR-245 Q4)で、MS-IME本体・GJI+MS-IMEプリセットは戻ってもリテラルのまま固着する |
| [BUG-240](BUG-240.md) | 原因確定・修正(issue #948、`60072094`・`6f8c9500`、PR #960、2026-12-01)。実機確認は未着手 | v2.3.0: GJI × Chrome・Edge(Imm32Unavailable)で英数キーを押して半角英数にしても、Engine が読む候補Z がかなのまま残り、asdf が「うしてけ」になる |
| [BUG-241](BUG-241.md) | 原因確定・修正(issue #949、BUG-240 と同じ修正、PR #960、2026-12-01)。実機確認は未着手 | MS-IME × Outlook(_WwG)で左Shiftの半角英数トグルを無変換・変換で解いても、直接観測(ADR-244 D3)のかなへの追随を候補Zが捨て、Engineが再起動まで非活性のまま固まる |
| [BUG-244](BUG-244.md) | 原因確定、CUSTOM 表の英数・ひらがな・カタカナの行から予測する修正(issue #952)。実機未確認 | GJI のカスタムキーマップ・未学習で、awase 起動後に開いた Excel(Imm32Unavailable)に移ると閉の既定で Engine が OFF になり、ひらがなキーで GJI が開いても約 41 秒 OFF のまま残る |
| [BUG-242](BUG-242.md) | 修正済み(issue #950、PR)。実機では未確認 | MS-IME × Windows Terminal で左Shift単独タップの半角英数トグルの IMC 書き込みが効かなくても belief を英数にして Engine を止め、変換・無変換で戻らない |
| [BUG-238](BUG-238.md) | 原因確定(Tera Term)、修正済み(v2.4.0〜、issue #943)。実機は未確認 | 矢印キー・Del の送り直し(RawKeyEvent::reinject)で拡張キーの印が落ち、scan と拡張ビットで判別するアプリにテンキーとして届く(Tera Term で ↑→「8」) |
| [BUG-243](BUG-243.md) | 誤判定は未修正。現状を擬似窓テストで固定(2026-12-01)。実機未確認 | GJIの書き込み量が閾値(350B)に届かない構成(サジェスト・リアルタイム変換を切ったGJIのChrome、GJI 3.34のFirefox)で、per-VKの確認が正しく入っているとみられる入力を毎回SuspectedLiteralと判定する |
| [BUG-239](BUG-239.md) | 原因確定、修正(`2b2a2f5f`、issue #944)。実機確認は未着手 | NumLock ON の Shift+矢印でキーボードが挟む偽の Shift(scan 0x22A)を左 Shift の単独タップと誤認し、半角英数トグルが入切して範囲選択が外れる・再変換になる |
| [BUG-236](BUG-236.md) | 修正済み(v2.4.0〜)。実機は未確認 | 配列で「・」と「／」を打ち分けても、両方が VK_OEM_2 で IME へ送られ、IME の記号の設定でどちらか一方に揃う |
| [BUG-237](BUG-237.md) | 原因確認(ATOK の分、2026-12-01)。修正は未着手 | 読めない窓(Edge・VS Code・検索窓)で、ATOK などでは英数・かなキーに Engine が追随せず、認識と実 IME が逆のまま固定される |
| [BUG-245](BUG-245.md) | 修正(ADR-296 段階 1)。実機は未確認 | ATOK など(キー設定を読めない IME)で学習した結果が、GJI・Microsoft IME に戻したあとの予測に使われ… |
| [BUG-246](BUG-246.md) | 修正済み(v2.5.0〜)。実機は未確認 | GJI × Chrome で英数キーを続けて 2 回押すと、2 回目を自動リピートとみなして追随せず、awase と IME の入力モードが逆に… |
| [BUG-247](BUG-247.md) | 修正済み(PR #988、8f0fdb9e)。CI の実機経路で確認 | Ctrl/Shift+半角/全角(VK_KANJI)のコンボ設定が 0xF3/0xF4 で届くため照合に一致せず働かない(issue #986) |
| [BUG-249](BUG-249.md) | develop(mozc-direct)の 24 時間で 0 回(2026-12-28)。注入の経路は原因調査中 | Ctrl+無変換で IME を閉じたのに、その前後約 0.7〜0.9 秒のキーがまとめて IME に届かず、IME は開いたまま次の文字がひらがなで入る… |
