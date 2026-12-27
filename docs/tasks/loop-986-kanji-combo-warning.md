# loop-986: 修飾付きの `VK_KANJI` のコンボを設定の検証で警告する(issue #986 の案 2)

**状態:** オーナーの判断待ち(`.loop/queue.json` の state は `blocked_owner`)。issue #986 の対応は案 1〜3 のどれにするかが未決定。案 2 を採ると決まったら state を `todo` にする。案 1(照合で 0x19・0xF3・0xF4 を同じキーとみなす)を採るなら、この spec は使わずに書き直す。

## 背景(issue #986 から引用)

- IME が動いているとき、半角/全角キーは `VK_DBE_SBCSCHAR`(0xF3)/`VK_DBE_DBCSCHAR`(0xF4)として届く。report `01M56C2XM5RQSFJEVN26VANVA6` の journal では、Ctrl+半角/全角の押下が 10 回とも 0xF3/0xF4 で、0x19 は 0 回だった。
- Engine の照合 `src/engine/engine.rs::matches_key_combo` は VK の完全一致なので、`engine_on = "Ctrl+VK_KANJI"` は一致しない。
- Alt+半角/全角 は 0x19 で届く(`src/config.rs` の `VK_KANJI` の説明のコメント)。

## やること

1. **先に再現テストを書く**(`src/config.rs` の `mod tests`)。`[keys]` の `engine_on = ["Ctrl+VK_KANJI"]` を含む TOML を `AppConfig::from_toml_str` で読み、`validate()` の警告に「半角/全角キーは 0xF3/0xF4 で届くので一致しない」旨の文が無いことを確かめて、テストが落ちることを見る。
2. `AppConfig::validate()` に検証を 1 つ足す(既存の `validate_thumb_key_in_ime_combos` と同じ形)。対象は `keys.engine_on`・`engine_off`・`ime_on`・`ime_off`・`ime_toggle`。`VK_KANJI` を Ctrl か Shift と組み合わせ、かつ Alt を含まないコンボがあれば、フィールド名とコンボを入れた警告を 1 件ずつ出す。
3. テストを足す: 無修飾の `VK_KANJI`・`Alt+VK_KANJI` は警告しない。`Ctrl+VK_KANJI`・`Shift+VK_KANJI` は警告する。どの対象フィールドでも警告が出る。
4. `docs/known-bugs/` に BUG-NNN.md を足す(次の空き番号。別のブランチと番号がぶつかっていないか `git ls-tree origin/develop docs/known-bugs/` で確かめる)。30 行以内で、症状・原因・今回の対処(警告だけで照合は変えない)・report の ID を書き、`index.md` に 1 行足す。

## しないこと

- 照合(`matches_key_combo`)・hook・`kp_stage_shadow_ime_toggle` は変えない(案 1 は別の判断)。
- 設定画面(`crates/awase-settings`)は変えない(案 3 は別の判断)。

## verify

`cargo test -p awase --lib config && cargo clippy -p awase --lib -- -D warnings -A clippy::cargo && cargo fmt -- --check`
