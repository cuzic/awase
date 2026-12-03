//! IMEキー効果の学習(状態×キー→効果の表を作る)の巡回プランナとシミュレータ(ADR-191)。
//! ADR-176 の較正UI(ユーザーが押して確定する)とは別物。
//!
//! 実機のIMEを「観測できる部分(status)と観測できない部分(隠れ状態)を持つMealy機械」とみなし、
//! (status, キー)→結果 の表を少ない押下・少ない待ちで埋める巡回を計画する。
//! OS非依存の純粋ロジック(Windows APIもVKコードも持たない)で、実機なしにLinuxでテストできる。
//! キーは抽象ID(`KeyId`)で表し、実機のVKとの対応は呼び出し側(ドライバ)が持つ。
//!
//! 構成: `model`(Mealy機械の型) / `sim`(実機の代わり) / `cost`(待ちモデル) / `anomaly`(異常とリセット段階) /
//! `graph`(プランナ用グラフ・巡回計画) / `table`(観測表) / `exec`(実行器) / `strategy`(S0〜S9、定義は同モジュールのdoc) /
//! `metrics`(指標) / `sample_models`(具体的なモデル例=合成ランダムモデルとATOK風モデル) /
//! `verify`(段階2: 独立ランダムウォークでの自己検証、誤りに強い分類) /
//! `persist`(学習結果の永続化フォーマット、ADR-195段階3) / `staleness`(学習済み表の陳腐化検出、
//! ADR-195段階8) / `revalidation`(バージョン相当の情報の不一致を「要再検証」として扱う判定、
//! ADR-196決定3a) / `minimize`(段階5: 隠れ状態を最小のMealy機械として求めるpartition refinement) /
//! `external_write`(学習窓への外部からの書き込みの直接観測、ADR-196決定1b) /
//! `judgement`(学習結果の採否判定、ADR-196決定1a・1b項目7〜9・1e) /
//! `remeasure`(内蔵表と食い違ったセルの再測定、ADR-196決定1b項目7〜8)。

pub mod anomaly;
pub mod cost;
pub mod exec;
pub mod external_write;
pub mod fingerprint;
pub mod graph;
pub mod judgement;
pub mod metrics;
pub mod minimize;
pub mod mismatch_tag;
pub mod model;
pub mod persist;
pub mod remeasure;
pub mod revalidation;
pub mod rng;
pub mod sample_models;
pub mod sim;
pub mod staleness;
pub mod store;
pub mod strategy;
pub mod table;
pub mod verify;
pub mod walk_trace;

/// 学習プロセス(`awase-keymap-learn-win`)が打つ、実機の VK コード。学習表のセルのキーはこの中から選ばれる。
///
/// 学習の挙動は変えず、不具合報告(ADR-259)が「学習キー数 × 状態数」から添付する学習表のセル数の上限を導くために、
/// バイナリクレートの中から共有クレートへ移した。
pub const LEARN_KEYS: [u32; 14] = [
    0x1D, 0x1C, 0xF2, 0xF1, 0xF0, 0xF3, 0x19, 0x16, 0x1A, 0x1B, 0x0D, 0x20, 0x08, 0x41,
];

/// 学習表の 1 キーあたりの状態数の上限: open(2)× `raw & 0x0B` の取りうる値(8)× composing(2)。
pub const LEARN_STATUSES_PER_KEY: usize = 2 * 8 * 2;
