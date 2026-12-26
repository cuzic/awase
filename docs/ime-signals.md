# IME の外の手がかりの精度(ADR-298 の知見の表)

[ADR-298](adr/298-mozc-readable-signal-lab.md) の記録係(`tools/ime-signal-lab/`)で、Mozc Readable の共有メモリを正解として測った、外の手がかりの当たり外れ。
「GJI での予言と結果」が空の行は GJI の判断の根拠にしない(ADR-298 決定 11)。

| 手がかり | Mozc Readable で測った値 | GJI での予言と結果 | 出典(記録の日付・run ID・GJI の版・Mozc のコミット) | 使っている ADR・BUG |
| --- | --- | --- | --- | --- |
| 漢字キー(`VK_KANJI`)の閉の届き方 | TIP のキーシンクに届かない(`key_seq` が増えない)。Windows が IME のホットキーとして開閉の compartment を書き、`open_change_count` は compartment の経路(1)で +1 | (未) | CI、windows-latest、素の EDIT、2026-12-08、mozc-readable run 47963200048・47971974418(`9617d4240`) | ADR-298 |
| 組成中の `VK_IME_OFF` | 閉じる。`open_change_count` は Mozc の応答の経路(0)だけ +1、経路の `key_seq` は `VK_IME_OFF` の打鍵の番号。`submit_terminated_count` は増えない | (未。BUG-247 は GJI × Edge で閉じない例) | 同上(素の EDIT、1 回) | ADR-298・BUG-247 |
