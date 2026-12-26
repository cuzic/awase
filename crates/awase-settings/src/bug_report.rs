use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use awase_windows::bug_report::{
    APP_LOG_WINDOW_SECS, BugReportDiagnostics, BugReportImeKind, BugReportInput,
    LOG_EXCERPT_UNCOMPRESSED_MAX_BYTES, LogEditSummary, MAX_BODY_BYTES, MAX_SEND_ATTEMPTS,
    RETENTION_HINT, RETRY_MIN_LOG_BYTES, RetryPlan, SendFailure, SymptomCategory,
    attach_logs_with_budget, build_payload_json_fitting, clear_unchecked_attachments,
    journal_json_to_rows, plan_retry, recent_app_log_rows, retry_budget_bytes,
    rows_to_journal_json, unix_seconds_to_rfc3339,
};

/// `awase.log` が `info` レベルでまばらでも、末尾から最低これだけの行は付ける
/// （10 分に 1 行も無いことがある。Opus round2 M-C1）。
const APP_LOG_MIN_ROWS: usize = 200;
use eframe::egui;

#[derive(Debug, Clone)]
pub(crate) struct BugReportArgs {
    pub(crate) journal_path: Option<PathBuf>,
    pub(crate) ime_kind: BugReportImeKind,
    pub(crate) diagnostics_path: Option<PathBuf>,
    /// 実際の `log::` 出力（`awase.log`）のパス。journal（構造化イベント）とは
    /// 別系統の添付（BUG-34 横展開）。
    pub(crate) app_log_path: Option<PathBuf>,
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 添付チェックボックスは独立トグルとして意図的にbool
pub(crate) struct BugReportApp {
    symptom_category: Option<SymptomCategory>,
    description: String,
    attach_log: bool,
    attach_state_snapshot: bool,
    attach_config: bool,
    attach_layout: bool,
    attach_retro_eval_stats: bool,
    attach_ime_keymap: bool,
    /// issue #165（hook_starved）用（2026-09-28追記）。他の`attach_*`と異なり
    /// **既定オフ**（他アプリの起動状況が丸ごと分かるため開示範囲が広い）。
    attach_running_processes: bool,
    /// journal（`UnifiedJournal` の JSON 配列）を 1 entry = 1 行に分けたもの
    /// （ADR-222）。画面に表示し、行単位で削除できる。送信時に残っている行を
    /// 配列に戻して gzip する（消した行は送信内容に含まれない）。
    journal_rows: Option<Vec<String>>,
    journal_status: String,
    /// `awase.log`（`.old` も含む）の直近 `APP_LOG_WINDOW_SECS` 秒ぶんを、
    /// 時刻で始まる行ごとに分けたもの。扱いは `journal_rows` と同じ。
    app_log_rows: Option<Vec<String>>,
    app_log_status: String,
    /// 読み込み直後の行数。ユーザーが削除した件数（= 初期 - 現在）を、送信内容の
    /// `ReportEdited` の印に残すために持つ。
    journal_rows_initial: usize,
    app_log_rows_initial: usize,
    /// ログの読み込み結果の受け口。journal/awase.log（`.old` を含め最大 40MB）の読み込みと
    /// 解析は、ウィンドウ生成の中で同期実行すると初回表示が遅れて背面で開く（BUG-73 の
    /// 再発。Opus round2 M-C2）ので、別スレッドで行う。`Some` の間は送信できない。
    log_loader: Option<Receiver<LoadedLogs>>,
    /// 終了時に削除する一時ファイル（journal のダンプ・診断情報）。全打鍵が平文で入っており、
    /// 送信の成否に関わらず残さない。送信失敗時の再送用ファイルは別（`save_failed_payload`）。
    temp_files: Vec<PathBuf>,
    ime_kind: BugReportImeKind,
    diagnostics: BugReportDiagnostics,
    os_version: String,
    reported_at: String,
    preview_json: String,
    last_generated_preview: String,
    /// journal/awase.log の添付を自動的に切り詰めた場合の通知文。`status`
    /// （送信中/送信結果/エラー用）とは別フィールドにしている —
    /// 同じフィールドで扱うと、デバウンスによるプレビュー再生成が
    /// 送信成功時の report_id や送信失敗時の保存先パスのような、
    /// まだユーザーが読んでいない重要な情報を上書きしてしまう。
    log_shrink_notice: Option<String>,
    /// 説明欄・添付チェックボックスの変更があった時刻。プレビュー再生成
    /// （JSON 全体を最大 ~500KB 再シリアライズする、決して軽くない処理）を
    /// キー入力のたびに同期実行すると、egui の即時モード再描画と相まって
    /// テキスト入力に体感できる遅延が出る（実機報告）。変更を即座には
    /// 反映せず、最後の変更から `PREVIEW_DEBOUNCE` 経過してから 1 回だけ
    /// 生成する（デバウンス）。
    pending_preview_refresh: Option<std::time::Instant>,
    status: String,
    pending: Option<Receiver<SendOutcome>>,
    /// CJK フォント読み込み（`setup_fonts`）を初回フレームで一度だけ行った
    /// か。`run()` のウィンドウ生成クロージャ内で同期的に読み込むと、
    /// トレイ（バックグラウンドプロセス）から起動されたウィンドウが前面へ
    /// 表示される前にフォントパース（数MBのCJK .ttc）で数百ms 遅延し、
    /// Windows の「新規ウィンドウへのフォアグラウンド許可」の猶予時間を
    /// 逃して背面のまま開くことがあった（BUG-72 対応時の副作用、
    /// 実機で「一瞬表示されてすぐ消える」と報告）。ウィンドウ生成自体は
    /// 即座に行い、フォント読み込みは最初の `update()` へ遅延させる。
    fonts_initialized: bool,
}

/// 別スレッドで読み込んだログ（行の一覧と状態文言）。
#[derive(Debug)]
struct LoadedLogs {
    journal: (Option<Vec<String>>, String),
    app_log: (Option<Vec<String>>, String),
}

impl Drop for BugReportApp {
    fn drop(&mut self) {
        // journal のダンプには直近 10 分の全打鍵が平文で入っている。送信の成否に関わらず
        // ウィンドウを閉じるときに削除する（Opus round2 M-E4）。失敗しても無視する。
        for path in &self.temp_files {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn load_logs(
    journal_path: Option<&PathBuf>,
    app_log_path: Option<&PathBuf>,
    now_unix: i64,
) -> LoadedLogs {
    LoadedLogs {
        journal: load_journal_rows(journal_path),
        app_log: load_app_log_rows(app_log_path, now_unix),
    }
}

#[derive(Debug)]
enum SendOutcome {
    Success {
        report_id: String,
        /// 本体が上限を超えた、または失敗して再送したため、ログを古い側から縮めて送った。
        shrunk: bool,
        /// 何回目の送信で成功したか（1 = 初回）。
        attempts: u32,
    },
    /// 送信に失敗したので、ログを縮めて再送する（途中経過。最終結果ではない）。
    Retrying {
        /// ここまでに失敗した回数。
        failed_attempts: u32,
        /// 失敗の理由（短くしたもの）。
        reason: String,
        /// ログを縮めて再送するか（false なら、同じ大きさで待ってから再送する）。
        shrinking: bool,
    },
    /// 送信内容を作れなかった（プレビュー JSON が壊れている、上限を超える等）。
    /// 作れていないので、ローカルへの保存もしない。
    NotBuilt { message: String },
    Failure {
        message: String,
        saved_payload: Result<PathBuf, String>,
    },
}

impl BugReportApp {
    pub(crate) fn new(args: &BugReportArgs) -> Self {
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        // ログの読み込みは別スレッド（理由は `log_loader` のコメント）。添付するログが
        // 無い（パスが無い）ときは待つ理由が無いので、その場で済ませる。
        let (journal_rows, journal_status, app_log_rows, app_log_status, log_loader) =
            if args.journal_path.is_none() && args.app_log_path.is_none() {
                let loaded = load_logs(None, None, now_unix);
                (
                    loaded.journal.0,
                    loaded.journal.1,
                    loaded.app_log.0,
                    loaded.app_log.1,
                    None,
                )
            } else {
                let (tx, rx) = mpsc::channel();
                let (journal_path, app_log_path) =
                    (args.journal_path.clone(), args.app_log_path.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(load_logs(
                        journal_path.as_ref(),
                        app_log_path.as_ref(),
                        now_unix,
                    ));
                });
                let loading = "ログを読み込み中です…".to_owned();
                (None, loading.clone(), None, loading, Some(rx))
            };
        let temp_files: Vec<PathBuf> = [args.journal_path.clone(), args.diagnostics_path.clone()]
            .into_iter()
            .flatten()
            .collect();
        let reported_at = current_reported_at();
        let os_version = detect_os_version();
        let diagnostics = load_diagnostics(args.diagnostics_path.as_ref());
        let mut app = Self {
            symptom_category: None,
            description: String::new(),
            attach_log: true,
            attach_state_snapshot: true,
            attach_config: true,
            attach_layout: true,
            attach_retro_eval_stats: true,
            attach_ime_keymap: true,
            attach_running_processes: false,
            journal_rows,
            journal_status,
            app_log_rows,
            app_log_status,
            journal_rows_initial: 0,
            app_log_rows_initial: 0,
            log_loader,
            temp_files,
            ime_kind: args.ime_kind,
            diagnostics,
            os_version,
            reported_at,
            preview_json: String::new(),
            last_generated_preview: String::new(),
            log_shrink_notice: None,
            pending_preview_refresh: None,
            status: "症状カテゴリを選択して、送信前の内容を確認してください。".to_owned(),
            pending: None,
            fonts_initialized: false,
        };
        app.refresh_preview_if_unedited();
        app
    }

    /// 添付チェックボックス（現在7個）とその下のステータスラベルを描画する。
    /// `update` の行数を抑えるための抽出（clippy::too_many_lines）。
    /// 戻り値: いずれかのチェックボックスが変化したか。
    fn draw_attachment_checkboxes(&mut self, ui: &mut egui::Ui) -> bool {
        let attach_log_changed = ui
            .checkbox(
                &mut self.attach_log,
                "ログを添付する（journal + awase.log）",
            )
            .on_hover_text(attachment_hover_text(
                "直近約10分のすべてのキー入力イベント記録(journal)と、直近10分の実行ログ(awase.log)を\n送信内容に含めます（この間に打った文字はすべて含まれます）。どのキーがいつどう\n処理されたかが分かり、原因調査に最も役立ちます。含めたくない行は、下のログ一覧で\n「削除」できます。",
                "これらのログは送信しません。",
            ))
            .changed();
        let attach_state_snapshot_changed = ui
            .checkbox(
                &mut self.attach_state_snapshot,
                "内部状態スナップショットを添付する",
            )
            .on_hover_text(attachment_hover_text(
                // BugReportStateSnapshot (awase-windows::bug_report) が実際に
                // 持つフィールドに合わせた説明。OSの「変換モード」自体は含まれない
                // — input_mode はローマ字/かな/英数の内部判定状態であり別物
                // （/code-review opus 指摘: 事実と異なる説明はユーザーが症状を
                // 文章で書かずに済ませてしまう分、報告の質を下げる）。
                "報告時点のIME ON/OFF・入力モード（ローマ字/かな/英数の内部判定）、\nフォーカス中のアプリ種別、メモリ使用量などawase内部の状態を\n送信内容に含めます。",
                "内部状態は送信しません。",
            ))
            .changed();
        let attach_config_changed = ui
            .checkbox(
                &mut self.attach_config,
                "設定ファイル(config.toml)を添付する",
            )
            .on_hover_text(attachment_hover_text(
                "現在の設定ファイル(config.toml)を送信内容に含めます。\nキー割り当てや無効化アプリなどの設定内容が、症状の再現に役立ちます。",
                "設定ファイルは送信しません。",
            ))
            .changed();
        let attach_layout_changed = ui
            .checkbox(&mut self.attach_layout, "配列ファイル(.yab)を添付する")
            .on_hover_text(attachment_hover_text(
                "使用中の配列ファイル(.yab)を送信内容に含めます。\nカスタム配列を使っている場合、変換ミスの再現に必要です。",
                "配列ファイルは送信しません。",
            ))
            .changed();
        let attach_retro_eval_stats_changed = ui
            .checkbox(
                &mut self.attach_retro_eval_stats,
                "変換判定の統計情報を添付する",
            )
            .on_hover_text(attachment_hover_text(
                // ADR-120 決定0a-report。打鍵内容は含まず、3鍵同時打鍵の判定回数
                // などの累積カウンタのみを送る（/code-review opus 指摘の規範
                // 「事実と異なる説明はユーザーが症状を文章で書かずに済ませて
                // しまう分、報告の質を下げる」に倣い、正確に書く）。
                "打鍵内容は含めず、3鍵同時打鍵の判定回数・訂正操作の発生回数などの\n累積カウンタのみを送信内容に含めます。かな1文字も含みません。",
                "この統計情報は送信しません。",
            ))
            .changed();
        let attach_ime_keymap_changed = ui
            .checkbox(
                &mut self.attach_ime_keymap,
                "IMEのキーマップ設定を添付する",
            )
            .on_hover_text(attachment_hover_text(
                // ADR-148。GJI(Google日本語入力)ならconfig1.dbから、MS-IMEなら
                // レジストリから読み取った、無変換/変換キー等へのIME ON/OFF割当て
                // 設定を送信内容に含める。
                //
                // /code-review指摘: 「使用中でない側のIMEの情報は含めない」と
                // 以前ここに書いていたが不正確だった。GJI/MS-IMEとも「生値・
                // 分類系」フィールド（config1.db/レジストリの内容そのもの）は
                // 実際にはime_kindに関わらず常時送る（ADR-148決定3、レビュー
                // F8/F9）。ime_kindでゲートされるのは「採用系」フィールド
                // （awaseが実際に採用した値）のみ。つまりGJI利用中でも、
                // 生のMS-IMEレジストリDWORD値は（値が読めれば）送られる。
                "使用中のIME(Google日本語入力またはMicrosoft IME)の、無変換/変換キー等への\nIME ON/OFF割り当て設定(Google日本語入力のカスタム表のIME関連の行を含む)と、\nキー効果の学習結果(IMEの状態×キーの番号だけ。打鍵内容は含みません)を\n送信内容に含めます。IMEが勝手にON/OFFする、親指キーが効かないといった\n症状の原因調査に役立ちます。",
                "IMEのキーマップ設定は送信しません。",
            ))
            .changed();
        let attach_running_processes_changed = ui
            .checkbox(
                &mut self.attach_running_processes,
                "実行中のプロセス名一覧を添付する（既定オフ）",
            )
            .on_hover_text(attachment_hover_text(
                // issue #165（hook_starved）用。他のawase実行中ソフトの一覧が
                // 分かってしまうため、他のチェックボックスと違い既定でオフ。
                "現在実行中の全プロセスの実行ファイル名（フォルダのパスは含みません）を\n送信内容に含めます。キー入力が一時的に反応しなくなる不具合の原因調査で、\n競合しうる常駐ソフトの手がかりになります。他のアプリの起動状況が\n分かってしまうため、既定ではオフにしています。",
                "実行中のプロセス名一覧は送信しません。",
            ))
            .changed();
        ui.label(&self.journal_status);
        ui.label(&self.app_log_status);
        attach_log_changed
            || attach_state_snapshot_changed
            || attach_config_changed
            || attach_layout_changed
            || attach_retro_eval_stats_changed
            || attach_ime_keymap_changed
            || attach_running_processes_changed
    }

    /// 生成済みのプレビュー JSON を反映する。デバウンス完了時と「プレビュー
    /// を再生成」ボタンの両方から使う共通処理（片方だけ更新すると、
    /// 縮小通知の表示漏れや `pending_preview_refresh` の消し忘れのような
    /// 差異が生まれるため一本化している）。
    fn apply_generated_preview(&mut self, json: String, shrunk: bool) {
        self.preview_json.clone_from(&json);
        self.last_generated_preview = json;
        self.log_shrink_notice = shrunk.then(|| {
            "送信内容が上限を超えていたため、添付ログ(journal/awase.log)を自動的に切り詰めました。"
                .to_owned()
        });
    }

    fn refresh_preview_if_unedited(&mut self) {
        if self.preview_json != self.last_generated_preview {
            return;
        }
        match self.generated_preview() {
            Ok((json, shrunk)) => self.apply_generated_preview(json, shrunk),
            Err(e) => {
                let json = format!("{{\n  \"error\": \"{}\"\n}}", escape_json_string(&e));
                self.preview_json.clone_from(&json);
                self.last_generated_preview = json;
            }
        }
    }

    /// プレビュー JSON（ログ以外の項目）を生成する。戻り値の bool は縮小の有無で、
    /// ログを入れないので常に false（互換のため形を保っている）。
    fn generated_preview(&self) -> Result<(String, bool), String> {
        let symptom_category = self
            .symptom_category
            .ok_or_else(|| "症状カテゴリを選択してください。".to_owned())?;
        let (json, used_budget) = build_payload_json_fitting(
            &BugReportInput {
                app_version: env!("CARGO_PKG_VERSION"),
                os_version: &self.os_version,
                ime_kind: self.ime_kind,
                ime_product_name: self.diagnostics.ime_product_name.as_deref(),
                keyboard_model: &self.diagnostics.keyboard_model,
                windows_keyboard_layout: &self.diagnostics.windows_keyboard_layout,
                competing_software: self.diagnostics.competing_software.clone(),
                symptom_category,
                description: &self.description,
                attach_log: self.attach_log,
                // ログはプレビューに入れない（数 MB になり、編集可能な JSON に
                // 埋めると UI が固まる）。画面下の一覧で行を削除でき、送信時に
                // 残っている行を gzip して差し込む（`attach_logs_to_preview_json`）。
                journal_json: None,
                app_log: None,
                state_snapshot: self.diagnostics.state_snapshot.clone(),
                attach_state_snapshot: self.attach_state_snapshot,
                config_toml: self.diagnostics.config_toml.as_deref(),
                attach_config: self.attach_config,
                layout_yab: self.diagnostics.layout_yab.as_deref(),
                attach_layout: self.attach_layout,
                attach_retro_eval_stats: self.attach_retro_eval_stats,
                retro_eval_stats: self.diagnostics.retro_eval_stats,
                attach_ime_keymap: self.attach_ime_keymap,
                gji_keymap: self.diagnostics.gji_keymap.clone(),
                msime_key_assignment: self.diagnostics.msime_key_assignment.clone(),
                legacy_msime_keymap: self.diagnostics.legacy_msime_keymap.clone(),
                keymap_learn: self.diagnostics.keymap_learn.clone(),
                attach_running_processes: self.attach_running_processes,
                running_processes: self.diagnostics.running_processes.clone(),
                indicator_evidence: self.diagnostics.indicator_evidence.clone(),
                reported_at: &self.reported_at,
            },
            MAX_BODY_BYTES,
        )
        .map_err(|e| e.to_string())?;
        // ログは入れていないので、ここでは縮小は起きない（`used_budget` は未使用）。
        // 縮小の通知は送信時（`SendOutcome::Success::shrunk`）に出す。
        let _ = used_budget;
        // ログはプレビューに入れていないので、`null` のままだと「ログが付かない」ように
        // 見える。添付する場合は、送信時に何が入るかを値として示す（送信時にこの 2 項目は
        // 必ず上書きされる）。
        let json = if self.attach_log {
            const PLACEHOLDER: &str =
                "\"(送信時に、下のログ一覧に残っている行を圧縮して入れます)\"";
            json.replace(
                "\"log_excerpt_gz\": null",
                &format!("\"log_excerpt_gz\": {PLACEHOLDER}"),
            )
            .replace(
                "\"app_log_excerpt_gz\": null",
                &format!("\"app_log_excerpt_gz\": {PLACEHOLDER}"),
            )
        } else {
            json
        };
        Ok((json, false))
    }

    /// 別スレッドで読み込んだログを受け取る。届くまでは定期的に再描画する。
    fn poll_log_loader(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.log_loader.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(loaded) => {
                self.journal_rows_initial = loaded.journal.0.as_ref().map_or(0, Vec::len);
                self.app_log_rows_initial = loaded.app_log.0.as_ref().map_or(0, Vec::len);
                (self.journal_rows, self.journal_status) = loaded.journal;
                (self.app_log_rows, self.app_log_status) = loaded.app_log;
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.log_loader = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                let failed = "ログの読み込みに失敗しました（ログは添付されません）。".to_owned();
                self.journal_status.clone_from(&failed);
                self.app_log_status = failed;
            }
        }
    }

    fn poll_send_result(&mut self) {
        let Some(rx) = self.pending.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(SendOutcome::Retrying {
                failed_attempts,
                reason,
                shrinking,
            }) => {
                let action = if shrinking {
                    "ログを縮めて再送します"
                } else {
                    "少し待って、同じ内容で再送します"
                };
                self.status = format!(
                    "送信に失敗したため、{action}（{failed_attempts}/{MAX_SEND_ATTEMPTS} 回目の失敗: {reason}）"
                );
                // 途中経過なので、受信口は返して最終結果を待つ。
                self.pending = Some(rx);
            }
            Ok(SendOutcome::Success {
                report_id,
                shrunk,
                attempts,
            }) => {
                self.status = if attempts > 1 {
                    format!(
                        "送信しました（ログを縮めて {attempts} 回目で成功）。report_id: {report_id}"
                    )
                } else {
                    format!("送信しました。report_id: {report_id}")
                };
                self.log_shrink_notice = shrunk.then(|| {
                    "添付ログ(journal/awase.log)は、送信の上限と失敗のため、古い側から切り詰めて送りました。"
                        .to_owned()
                });
            }
            Ok(SendOutcome::NotBuilt { message }) => {
                self.status = format!("送信できませんでした: {message}");
            }
            Ok(SendOutcome::Failure {
                message,
                saved_payload,
            }) => {
                self.status = match saved_payload {
                    // 保存したファイルには、直近 10 分に入力した文字の記録が入っている
                    // （gzip + base64 は符号化であって保護ではない）。再送する機能は無いので、
                    // 開発者へ渡す場合以外は削除するよう、はっきり伝える（Opus round3 M-R4）。
                    Ok(saved_path) => format!(
                        "送信できませんでした: {message}\n送信内容を {} に保存しました。このファイルには、直近10分に入力した文字の記録が含まれます。再送する機能はまだ無いので、開発者へ渡す場合以外は、不要になったら削除してください。",
                        saved_path.display()
                    ),
                    Err(save_error) => format!(
                        "送信できませんでした: {message}\n送信内容のローカル保存にも失敗しました: {save_error}"
                    ),
                };
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.pending = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                "送信処理が予期せず終了しました。".clone_into(&mut self.status);
            }
        }
    }

    /// 送信条件を満たしていない理由（`None` なら送信可能）。このUI側では
    /// ボタンの活性化判定（`can_send`）と送信直前のバリデーション
    /// （`start_send`）が同じ2条件をそれぞれ手書きで再実装しており、
    /// どちらか1箇所だけ条件を変えるとドリフトしうる状態だったため、
    /// 判定をここへ一本化する（無効化理由のツールチップは本メソッド追加と
    /// 同時に新設した3つ目の呼び出し元であり、独立した重複ではなかった。
    /// /code-review opus 指摘: 旧版のこのコメントは3箇所とも一本化前から
    /// 手書きで存在していたかのように書かれており不正確だった）。
    ///
    /// 「その他」に説明必須というルール自体は、送信payloadを組み立てる
    /// `awase_windows::bug_report::build_payload_with_log_budget` 側にも
    /// 独立した検証（`BugReportPayloadError::DescriptionRequiredForOther`）
    /// が存在する。これはUI側の事前チェックとは別に、ライブラリ関数が
    /// 自身の入力契約を守るための意図的な多重防御であり、本メソッドが
    /// 一本化しているのは「UI側」のみ（/code-review opus 指摘:
    /// このdocが一本化の範囲を誇張していた）。
    fn missing_send_requirement(&self) -> Option<&'static str> {
        if self.log_loader.is_some() {
            return Some("ログを読み込み中です。しばらくお待ちください。");
        }
        if self.symptom_category.is_none() {
            return Some("症状カテゴリを選択してください。");
        }
        if self.symptom_category == Some(SymptomCategory::Other)
            && self.description.trim().is_empty()
        {
            return Some("「その他」を選んだ場合は説明欄への入力が必要です。");
        }
        None
    }

    fn start_send(&mut self) {
        if self.pending.is_some() {
            return;
        }
        if let Some(reason) = self.missing_send_requirement() {
            reason.clone_into(&mut self.status);
            return;
        }
        // デバウンス中（直近の変更からまだ PREVIEW_DEBOUNCE 経過していない）に
        // 送信ボタンを押した場合、プレビューが最新の入力内容を反映していない
        // ことがあるため、送信直前に確定させる。
        if self.pending_preview_refresh.is_some() {
            self.refresh_preview_if_unedited();
            self.pending_preview_refresh = None;
        }
        // 送信するのは「プレビュー（ログ以外）+ 画面に残っているログ行」。ログの圧縮は
        // 数 MB を扱うので、UI スレッドを止めないよう送信スレッド側で行う（ADR-222）。
        // 外したはずの添付が編集済みのプレビューに残っていても送らない(issue #625)。
        let preview = match clear_unchecked_attachments(&self.preview_json, |flag| match flag {
            "attach_state_snapshot" => self.attach_state_snapshot,
            "attach_config" => self.attach_config,
            "attach_layout" => self.attach_layout,
            "attach_retro_eval_stats" => self.attach_retro_eval_stats,
            "attach_ime_keymap" => self.attach_ime_keymap,
            "attach_running_processes" => self.attach_running_processes,
            _ => false,
        }) {
            Ok(json) => json,
            Err(e) => {
                self.status = format!("送信内容を組み立てられませんでした: {e}");
                return;
            }
        };
        let journal_json = self.journal_rows.as_deref().map(rows_to_journal_json);
        let app_log = self.app_log_rows.as_ref().map(|rows| rows.join("\n"));
        // 送るかどうかはチェックボックスの値で決める（プレビューを編集済みだと、プレビュー
        // 内の `attach_log` は古いまま。Opus round2 B-A1）。削除件数は編集の印に残す。
        let attach_log_checked = self.attach_log;
        let edits = LogEditSummary {
            journal_rows_deleted: self
                .journal_rows_initial
                .saturating_sub(self.journal_rows.as_ref().map_or(0, Vec::len)),
            app_log_rows_deleted: self
                .app_log_rows_initial
                .saturating_sub(self.app_log_rows.as_ref().map_or(0, Vec::len)),
            // 送信スレッドが、再送のたびに回数を入れる。
            send_attempt: 0,
        };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        "送信中です...".clone_into(&mut self.status);
        std::thread::spawn(move || {
            // 失敗したら、ログを縮めて再送する（ADR-222）。Workers Free の CPU 超過
            // （Error 1102、5xx）や本体上限（413）、タイムアウトで、大きい報告が
            // 通らないときに、自動で小さくして通す。何を再送するかは
            // `should_retry_smaller`、どれだけ縮めるかは `retry_budget_bytes`。
            let largest_log = journal_json
                .as_deref()
                .map_or(0, str::len)
                .max(app_log.as_deref().map_or(0, str::len));
            let mut first_body: Option<String> = None;
            // 試した回数と、ログを縮めた回数（同じ大きさでの再送は縮めた回数に数えない）。
            let mut attempt: u32 = 0;
            let mut shrinks: u32 = 0;
            let outcome = loop {
                let start_budget = if shrinks == 0 {
                    LOG_EXCERPT_UNCOMPRESSED_MAX_BYTES
                } else {
                    retry_budget_bytes(largest_log, shrinks)
                };
                let attempt_edits = LogEditSummary {
                    send_attempt: attempt,
                    ..edits
                };
                let (body, shrunk) = match attach_logs_with_budget(
                    &preview,
                    attach_log_checked,
                    journal_json.as_deref(),
                    app_log.as_deref(),
                    attempt_edits,
                    MAX_BODY_BYTES,
                    start_budget,
                ) {
                    Ok(built) => built,
                    Err(e) => {
                        break SendOutcome::NotBuilt {
                            message: e.to_string(),
                        };
                    }
                };
                if body.len() > MAX_BODY_BYTES {
                    break SendOutcome::NotBuilt {
                        message: format!(
                            "送信内容が大きすぎます({}KB > {}KB上限)。ログの行を削除するか、設定ファイル・配列ファイルの添付を外してください。",
                            body.len() / 1024,
                            MAX_BODY_BYTES / 1024,
                        ),
                    };
                }
                // 失敗時にローカルへ保存するのは、縮める前（最も情報が多い）の送信内容。
                if first_body.is_none() {
                    first_body = Some(body.clone());
                }
                match send_report(&body) {
                    Ok(report_id) => {
                        break SendOutcome::Success {
                            report_id,
                            shrunk: shrunk || shrinks > 0,
                            attempts: attempt + 1,
                        };
                    }
                    Err(failure) => {
                        attempt += 1;
                        // ログが小さければ、縮めても本体はほとんど変わらないので縮めての再送はしない
                        // （同じ大きさでの再送は、ログの大きさに関わらず意味がある）。
                        let plan = match plan_retry(&failure, attempt) {
                            RetryPlan::Shrink if largest_log <= RETRY_MIN_LOG_BYTES => {
                                RetryPlan::GiveUp
                            }
                            other => other,
                        };
                        match plan {
                            RetryPlan::GiveUp => {
                                break SendOutcome::Failure {
                                    saved_payload: save_failed_payload(
                                        first_body.as_deref().unwrap_or(&body),
                                    ),
                                    message: failure.to_string(),
                                };
                            }
                            RetryPlan::Shrink => shrinks += 1,
                            RetryPlan::SameSize { delay_secs } => {
                                std::thread::sleep(std::time::Duration::from_secs(delay_secs));
                            }
                        }
                        let _ = tx.send(SendOutcome::Retrying {
                            failed_attempts: attempt,
                            reason: failure.to_string().chars().take(80).collect(),
                            shrinking: matches!(plan, RetryPlan::Shrink),
                        });
                    }
                }
            };
            let _ = tx.send(outcome);
        });
    }
}

/// journal ファイルを読み、1 entry = 1 行に分ける。
fn load_journal_rows(path: Option<&PathBuf>) -> (Option<Vec<String>>, String) {
    let Some(path) = path else {
        return (None, "添付ログ(journal): なし".to_owned());
    };
    let json = match std::fs::read_to_string(path) {
        Ok(json) => json,
        Err(e) => {
            return (
                None,
                format!(
                    "添付ログ(journal)を読めませんでした: {} ({e})",
                    path.display()
                ),
            );
        }
    };
    match journal_json_to_rows(&json) {
        Ok(rows) => {
            let status = format!(
                "添付ログ(journal): {} 行（打鍵は直近10分）({})",
                rows.len(),
                path.display()
            );
            (Some(rows), status)
        }
        Err(e) => (
            None,
            format!(
                "添付ログ(journal)を解析できませんでした: {} ({e})",
                path.display()
            ),
        ),
    }
}

/// `awase.log`（ローテーションされた `.old` も含む）の直近 `APP_LOG_WINDOW_SECS` 秒を行に分ける。
///
/// 時刻で始まる行ごとに分ける。ローテーション直後は `awase.log` がほぼ空で、
/// 直近の内容が `.old` 側にあるため、両方を読む。
fn load_app_log_rows(path: Option<&PathBuf>, now_unix: i64) -> (Option<Vec<String>>, String) {
    let Some(path) = path else {
        return (None, "添付ログ(awase.log): なし".to_owned());
    };
    let mut old_path = path.as_os_str().to_os_string();
    old_path.push(".old");
    let old = std::fs::read_to_string(PathBuf::from(old_path)).unwrap_or_default();
    let current = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if old.is_empty() => {
            return (
                None,
                format!(
                    "添付ログ(awase.log)を読めませんでした: {} ({e})",
                    path.display()
                ),
            );
        }
        Err(_) => String::new(),
    };
    let rows = recent_app_log_rows(
        &format!("{old}\n{current}"),
        APP_LOG_WINDOW_SECS,
        now_unix,
        APP_LOG_MIN_ROWS,
    );
    let status = format!(
        "添付ログ(awase.log): 直近{}分 {} 行 ({})",
        APP_LOG_WINDOW_SECS / 60,
        rows.len(),
        path.display()
    );
    (Some(rows), status)
}

fn load_diagnostics(path: Option<&PathBuf>) -> BugReportDiagnostics {
    let Some(path) = path else {
        return BugReportDiagnostics::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|json| serde_json::from_str::<BugReportDiagnostics>(&json).ok())
        .unwrap_or_default()
}

/// 添付チェックボックスの「ONにすると/OFFにすると」ツールチップの定型部分を
/// 1箇所にまとめる。`main.rs` の `SoloTapSuppressMode::hover_text`（内容は
/// バリアントごとに異なるが、同様に引数を差し込んだ `String` を都度
/// `format!` で組み立てる）と同じ方式に合わせている。
fn attachment_hover_text(on_effect: &str, off_effect: &str) -> String {
    format!("ONにすると: {on_effect}\nOFFにすると: {off_effect}")
}

/// 説明欄・添付チェックボックスの変更後、プレビュー再生成を実際に行うまで
/// 待つ時間。キー入力のたびに同期実行しない理由は `pending_preview_refresh`
/// フィールドのコメント参照。
const PREVIEW_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);

impl BugReportApp {
    /// 送信/プレビュー再生成ボタンとステータス行。`egui::TopBottomPanel::bottom`
    /// で画面下部に固定表示する（`update` の行数を抑えるための抽出、
    /// clippy::too_many_lines 対策も兼ねる）。ボタンが通常フローの末尾に
    /// あると、症状カテゴリ・説明欄・チェックボックス・プレビューを積み上げた
    /// 縦方向の合計高さがウィンドウの初期サイズを超えたとき、
    /// `CentralPanel` はスクロールしないためボタンごと可視領域外に押し
    /// 出されてしまう（ウィンドウを広げるまで送信ボタンの存在に気付けない、
    /// という実機報告があった）。固定位置に置くことで、ウィンドウサイズに
    /// 関わらず常に見える。
    fn draw_bottom_actions(&mut self, ui: &mut egui::Ui, pending: bool) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let missing_requirement = self.missing_send_requirement();
            let can_send = missing_requirement.is_none();
            let send_response = ui
                .add_enabled(!pending && can_send, egui::Button::new("送信"))
                .on_hover_text("押すと: 送信前プレビュー（ログ以外）と、下のログ一覧に残っている行を awase 開発チームへ送信します。");
            // 無効化理由の文字列(format!)は、実際にボタンが無効な時だけ
            // 組み立てる（毎フレーム無条件に確保していたのを、活性化状態と
            // 同じ条件でガードして避ける。/code-review opus 指摘）。「送信中」
            // と「未入力」で理由が異なるのは、両方を並べると、例えば「その他」
            // を選択済みなのに「症状カテゴリを選択してください」という満たして
            // いる条件の否定文言まで一緒に見え、既に入力済みの項目をユーザーに
            // 再度疑わせるため（/code-review opus 指摘）。
            let send_response = if pending || !can_send {
                let reason = if pending {
                    "送信中です。完了までお待ちください。".to_owned()
                } else {
                    // ボタンが無効化されるのは pending か missing_requirement が
                    // Some の場合だけなので、この else 節に来る時点で
                    // missing_requirement は必ず Some だが、万一の不整合でも
                    // panic せず無難な文言に倒れるようフォールバックを残す。
                    format!(
                        "灰色の間は送信できません: {}",
                        missing_requirement.unwrap_or("入力内容を確認してください。")
                    )
                };
                send_response.on_disabled_hover_text(reason)
            } else {
                send_response
            };
            if send_response.clicked() {
                self.start_send();
            }
            if ui
                .button("プレビューを再生成")
                .on_hover_text(
                    "押すと: 症状カテゴリ・説明・添付設定を反映して、送信前プレビューを\n最新の内容に作り直します。プレビューを直接編集した内容は上書きされます。",
                )
                .clicked()
            {
                // デバウンス中の保留があれば、これから同期的に再生成する
                // ので不要（残しておくと ~300ms 後にもう一度、同じ重い
                // 再構築が無駄に走る）。
                self.pending_preview_refresh = None;
                if let Ok((json, shrunk)) = self.generated_preview() {
                    self.apply_generated_preview(json, shrunk);
                }
            }
        });
        ui.label(&self.status);
        if let Some(notice) = &self.log_shrink_notice {
            ui.colored_label(egui::Color32::from_rgb(180, 120, 0), notice);
        }
        ui.add_space(4.0);
    }

    /// 見出し・症状カテゴリ・説明欄・添付チェックボックス・プレビュー
    /// エリア。呼び出し側の `ScrollArea` の中に描画される。送信先ホスト名
    /// / エンドポイントURLは表示しない（ユーザー向けに有用な情報ではなく、
    /// 内部実装の詳細を不必要に露出するだけのため）。
    fn draw_form(&mut self, ui: &mut egui::Ui) {
        ui.heading("不具合を報告");
        ui.add_space(6.0);
        ui.label(format!("保存期間: {RETENTION_HINT}"));
        ui.label("保持期間は ADR-095 の未決定事項の暫定値として、調査に必要な期間と削除の見通しを両立する90日を表示しています。");
        ui.add_space(8.0);

        let symptom_category_hover = "選ぶと: 起きた症状に最も近いカテゴリを記録します。\n該当するものが無い場合は「その他」を選び、説明欄に詳細を記入してください。";
        ui.label("症状カテゴリ")
            .on_hover_text(symptom_category_hover);
        let previous_category = self.symptom_category;
        egui::ComboBox::from_id_salt("symptom_category")
            .selected_text(
                self.symptom_category
                    .map_or("選択してください", SymptomCategory::label),
            )
            .show_ui(ui, |ui| {
                for category in SymptomCategory::ALL {
                    ui.selectable_value(
                        &mut self.symptom_category,
                        Some(category),
                        category.label(),
                    );
                }
            })
            .response
            .on_hover_text(symptom_category_hover);
        let category_changed = self.symptom_category != previous_category;

        ui.add_space(8.0);
        // ツールチップは見出しラベル側にのみ付ける。編集中のテキスト入力欄
        // 本体に付けると、内容を読んでいる／書いている最中にマウスが
        // 静止しただけでツールチップが本文の上に被さって隠してしまう
        // （/code-review opus 指摘）。
        ui.label("説明（任意）").on_hover_text(
            "起きたこと・再現手順を自由に記入できます。\n症状カテゴリで「その他」を選んだ場合は入力が必須です。",
        );
        let desc_changed = ui
            .add(
                egui::TextEdit::multiline(&mut self.description)
                    .desired_rows(5)
                    .lock_focus(true),
            )
            .changed();

        let attachments_changed = self.draw_attachment_checkboxes(ui);

        if category_changed || desc_changed || attachments_changed {
            // 重いプレビュー再生成（ペイロード全体の再シリアライズ、
            // 最大 ~500KB）を毎フレーム同期実行するとテキスト入力に
            // 遅延が出るため、ここでは即座に実行せずデバウンスする
            // （実際の再生成は `update` 末尾で経過時間を見て行う）。
            self.pending_preview_refresh = Some(std::time::Instant::now());
        }

        ui.separator();
        // ツールチップを見出しラベル側にのみ付ける理由は上の「説明（任意）」
        // と同じ（編集中の本体に付けると内容の上に被さって隠れる）。
        ui.label("送信前プレビュー（ログ以外の項目。この内容を編集してから送信できます）")
            .on_hover_text(
                "送信する内容のうち、ログ以外の項目です。ここを直接編集すると、その内容が\nそのまま送信されます。個人情報などが含まれていないか確認・修正できます。\nログ(journal / awase.log)は数MBになるため、下の一覧で確認・行の削除をします。",
            );
        egui::ScrollArea::vertical()
            .id_salt("bug_report_preview_scroll")
            .max_height(320.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.preview_json)
                        .desired_rows(18)
                        .desired_width(f32::INFINITY)
                        .code_editor()
                        .lock_focus(true),
                );
            });

        if self.attach_log {
            ui.add_space(6.0);
            ui.label(
                "添付ログ（送信するのは、ここに残っている行を圧縮したものです。不要な行は「削除」で消せます）",
            );
            ui.label(&self.journal_status);
            draw_log_rows(
                ui,
                "bug_report_journal_rows",
                "journal（キー入力・IME状態の記録）",
                self.journal_rows.as_mut(),
                BulkDelete::TypedTextRows,
            );
            ui.label(&self.app_log_status);
            draw_log_rows(
                ui,
                "bug_report_app_log_rows",
                "awase.log（実行ログ）",
                self.app_log_rows.as_mut(),
                BulkDelete::None,
            );
        }
    }
}

/// 一覧の見出し横に出す、種類別の一括削除ボタン（journal の、入力した文字が分かる行）。
#[derive(Clone, Copy)]
enum BulkDelete {
    None,
    /// journal 用: 入力した文字が分かる行（`JournalEntry::contains_typed_text()` が真の型。
    /// 打鍵 `KeyInput`・送ったキー `SentInput`・`LiteralDetect`）をすべて削除する（ADR-250 決定 7）。
    TypedTextRows,
}

/// journal の行のうち、入力した文字が分かる型（`awase_windows::journal::TYPED_TEXT_TYPE_NAMES`）の
/// 記録かどうか。`journal_json_to_rows` が出す 1 行（`{"seq":..,"elapsed_ms":..,"entry":{"type":"X",..}}`）
/// の `entry.type` の値で決める（文字列の部分一致ではない。他のフィールドの中身に型名があっても誤爆しない）。
/// JSON として読めない行は、消し漏れより送信を避ける側に倒して「入力文字を含む」とみなす。
fn is_typed_text_row(row: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(row) else {
        return true;
    };
    value["entry"]["type"]
        .as_str()
        .is_some_and(|ty| awase_windows::journal::TYPED_TEXT_TYPE_NAMES.contains(&ty))
}

/// 行 `index` より前（古い側）をすべて削除する。削除した件数を返す。
fn delete_rows_before(rows: &mut Vec<String>, index: usize) -> usize {
    let n = index.min(rows.len());
    rows.drain(..n);
    n
}

/// 入力した文字が分かる行（打鍵・送ったキー・`LiteralDetect`）をすべて削除する。削除した件数を返す。
fn delete_typed_text_rows(rows: &mut Vec<String>) -> usize {
    let before = rows.len();
    rows.retain(|row| !is_typed_text_row(row));
    before - rows.len()
}

/// ログの行一覧（読み取り専用。行の削除だけできる）。
///
/// ADR-095 決定4 条件2「折りたたみ・非表示状態がデフォルトにならないこと」により、
/// 既定で開く。数万行になりうるので `ScrollArea::show_rows` で見えている行だけを描画する。
/// 複数行の行（panic のバックトレース等）は 1 行目と行数だけを表示するが、**行にマウスを
/// 乗せると全文が出る**（ユーザー名を含むパスが 2 行目以降に入りうるため、全文を見られない
/// まま送らない。Opus round2 B-E2）。削除は 1 行ずつのほか、「これより前をすべて削除」と
/// （journal のみ）「入力した文字が分かる行をすべて削除」ができる。削除した行は `rows` から取り除かれ、
/// 送信内容（圧縮データ）に含まれない。
fn draw_log_rows(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    rows: Option<&mut Vec<String>>,
    bulk: BulkDelete,
) {
    let Some(rows) = rows else {
        return;
    };
    egui::CollapsingHeader::new(format!("{title}（{} 行）", rows.len()))
        .id_salt(id)
        .default_open(true)
        .show(ui, |ui| {
            if matches!(bulk, BulkDelete::TypedTextRows)
                && ui
                    .button("入力した文字が分かる行をすべて削除")
                    .on_hover_text("入力した文字が分かる行（打鍵の記録・awase が送ったキー・文字化け判定の記録）を一括で消します。\n原因調査には役立つ情報なので、消すと調べにくくなります。")
                    .clicked()
            {
                delete_typed_text_rows(rows);
            }
            // 実際の 1 行は `ui.horizontal`（高さは最低 `interact_size.y`）の中に小さなボタン 2 つと
            // ラベルが並ぶ。宣言した高さより実際の行が高いと、スクロールの末尾で最新の行に届かない
            // （Opus round2/round3 M-UI1。実機で要確認）ので、`interact_size.y` を下限にする。
            let row_height = (ui.text_style_height(&egui::TextStyle::Monospace) + 4.0)
                .max(ui.spacing().interact_size.y);
            let mut remove: Option<usize> = None;
            let mut remove_before: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt(format!("{id}_scroll"))
                .max_height(240.0)
                .auto_shrink([false, true])
                .show_rows(ui, row_height, rows.len(), |ui, range| {
                    for index in range {
                        let row = &rows[index];
                        let mut lines = row.lines();
                        let first = lines.next().unwrap_or("");
                        let extra = lines.count();
                        ui.horizontal(|ui| {
                            if ui.small_button("削除").clicked() {
                                remove = Some(index);
                            }
                            if ui
                                .small_button("以前を削除")
                                .on_hover_text("この行より前（古い側）の行をすべて削除します。")
                                .clicked()
                            {
                                remove_before = Some(index);
                            }
                            let text = if extra > 0 {
                                format!("{first}  (+{extra}行)")
                            } else {
                                first.to_owned()
                            };
                            ui.add(
                                egui::Label::new(egui::RichText::new(text).monospace().small())
                                    .truncate(),
                            )
                            // 切り詰められた行・複数行の行も、全文をここで確認できる。
                            .on_hover_text(row.as_str());
                        });
                    }
                });
            if let Some(index) = remove_before {
                delete_rows_before(rows, index);
            } else if let Some(index) = remove {
                rows.remove(index);
            }
        });
}

impl eframe::App for BugReportApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.fonts_initialized {
            // ウィンドウ自体は `run()` が既に生成・表示済み。ここで初めて
            // CJK フォントを読み込むのは、ウィンドウ生成クロージャの中で
            // 同期的に読み込むとウィンドウの初回表示が数百ms遅れ、
            // Windows がトレイ（バックグラウンドプロセス）由来の新規
            // ウィンドウへ与えるフォアグラウンド表示の猶予を逃してしまう
            // ため（詳細は `fonts_initialized` フィールドのコメント参照）。
            crate::setup_fonts(ctx);
            self.fonts_initialized = true;
            ctx.request_repaint();
        }

        self.poll_send_result();
        self.poll_log_loader(ctx);
        // 送信中（再送を含め最悪で約 2 分）に閉じると、プロセスが終わって送信スレッドも止まり、
        // 報告が消える（ローカル保存も行われない）。送信中は閉じさせない（Opus round3 m-R5）。
        if self.pending.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            "送信中は閉じられません。完了までお待ちください。".clone_into(&mut self.status);
        }

        // このフレームで最新のプレビュー/通知を描画できるよう、デバウンス
        // 完了判定はパネル描画より前に行う（描画後に行うと、更新結果は
        // 次の repaint まで画面に反映されない — egui は即時モードGUIで、
        // 明示的な repaint 要求か新規入力がない限り再描画しないため）。
        if let Some(since) = self.pending_preview_refresh {
            let elapsed = since.elapsed();
            if elapsed >= PREVIEW_DEBOUNCE {
                self.refresh_preview_if_unedited();
                self.pending_preview_refresh = None;
            } else {
                ctx.request_repaint_after(
                    PREVIEW_DEBOUNCE
                        .checked_sub(elapsed)
                        .unwrap_or(std::time::Duration::ZERO),
                );
            }
        }

        let pending = self.pending.is_some();

        egui::TopBottomPanel::bottom("bug_report_actions")
            .show(ctx, |ui| self.draw_bottom_actions(ui, pending));

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("bug_report_main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| self.draw_form(ui));
        });

        if pending {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

pub(crate) fn run(args: &BugReportArgs) -> eframe::Result<()> {
    let args = args.clone();
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([720.0, 760.0])
        .with_min_inner_size([520.0, 420.0])
        .with_title("awase 不具合報告");
    // `awase-settings` の通常起動（`SettingsApp::new`）は `setup_fonts` で
    // CJK フォントを読み込むが、`--bug-report` 起動はこの `run_native`
    // 呼び出しが独立した別ウィンドウであり同じ呼び出しを経由しないため、
    // 元々は日本語グリフが一切無い egui 既定フォントのままになっていた
    // （「症状カテゴリ」等のラベルや JSON プレビュー中の日本語がトーフ表示
    // ＝文字化けに見える、BUG-72）。
    //
    // コードレビュー指摘（BUG-72 対応の副作用）: フォント読み込みをこの
    // ウィンドウ生成クロージャ内で同期的に行うと、CJK .ttc（数MB）の
    // パースでウィンドウの初回表示が数百ms遅れ、トレイ（バックグラウンド
    // プロセス）から起動されたウィンドウに Windows が与える「新規ウィンドウ
    // へのフォアグラウンド許可」の猶予時間を逃し、ウィンドウが背面のまま
    // 開いて「一瞬表示されてすぐ消えたように見える」実機報告があった
    // （BUG-73）。フォント読み込みは `BugReportApp::update()` の初回フレーム
    // へ遅延させ（`fonts_initialized` フィールド参照）、ウィンドウ生成
    // 自体はここで即座に行う。
    crate::startup_failure::run_with_fallback("awase-bug-report", viewport, move |_cc| {
        Box::new(BugReportApp::new(&args)) as Box<dyn eframe::App>
    })
}

fn current_reported_at() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    unix_seconds_to_rfc3339(secs)
}

fn detect_os_version() -> String {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "ver"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Windows".to_owned())
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::consts::OS.to_owned()
    }
}

fn save_failed_payload(body: &str) -> Result<PathBuf, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = std::env::temp_dir().join(format!("awase_bug_report_failed_{secs}.json"));
    match std::fs::write(&path, body) {
        Ok(()) => Ok(path),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn escape_json_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 受付に送る。成功したら report_id（201 でも本文を読めなかったときは `"(不明)"`）。
#[cfg(target_os = "windows")]
fn send_report(body: &str) -> Result<String, SendFailure> {
    winhttp_send_report(body)
}

#[cfg(not(target_os = "windows"))]
fn send_report(_body: &str) -> Result<String, SendFailure> {
    Err(SendFailure::Transport(
        "WinHTTP 送信は Windows でのみ利用できます".to_owned(),
    ))
}

#[cfg(target_os = "windows")]
fn winhttp_send_report(body: &str) -> Result<String, SendFailure> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetTimeouts,
    };
    use windows::core::{PCWSTR, w};

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
    impl Handle {
        fn new(handle: *mut core::ffi::c_void, label: &str) -> Result<Self, String> {
            if handle.is_null() {
                Err(format!("{label} に失敗しました"))
            } else {
                Ok(Self(handle))
            }
        }
    }

    let bytes = body.as_bytes();
    let body_len = u32::try_from(bytes.len()).map_err(|_| "送信内容が大きすぎます".to_owned())?;
    // NUL終端を含めない: windows crate の WinHttpSendRequest バインディングは
    // `Option<&[u16]>` の `slice.len()` をそのまま `dwHeadersLength`（文字数）
    // として WinHTTP API に渡す（ポインタ渡しではなく明示的な長さ渡し）。
    // NUL終端(0)を含めて collect すると長さが実際の文字数より1多く報告され、
    // 余分な NUL 文字がヘッダー文字列の一部として解釈され、実機で
    // `WinHttpSendRequest: パラメーターが間違っています (0x80070057)` に
    // なることを確認した。
    let headers: Vec<u16> = "Content-Type: application/json\r\n"
        .encode_utf16()
        .collect();

    unsafe {
        let session = Handle::new(
            WinHttpOpen(
                w!("awase-bug-report/1.0"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "WinHttpOpen",
        )?;
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000)
            .map_err(|e| format!("WinHttpSetTimeouts: {e}"))?;
        let connect = Handle::new(
            WinHttpConnect(session.0, w!("report.awase.cc"), 443, 0),
            "WinHttpConnect",
        )?;
        let request = Handle::new(
            WinHttpOpenRequest(
                connect.0,
                w!("POST"),
                w!("/v1/reports"),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "WinHttpOpenRequest",
        )?;
        WinHttpSendRequest(
            request.0,
            Some(&headers),
            Some(bytes.as_ptr().cast()),
            body_len,
            body_len,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;

        let mut status_code = 0_u32;
        let mut status_len = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status_code).cast()),
            &raw mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e}"))?;

        // 201 は受付が**保存済み**という意味なので、本文（report_id）を読めなくても失敗にしない。
        // 失敗にすると「応答が無い失敗」として再送され、確実に重複する（Opus round3 M-R1）。
        let response = read_response_body(request.0);
        if status_code == 201 {
            return Ok(response
                .ok()
                .and_then(|text| parse_report_id(&text))
                .unwrap_or_else(|| "(不明。送信は成功しています)".to_owned()));
        }
        return Err(SendFailure::Http {
            status: u16::try_from(status_code).unwrap_or(u16::MAX),
            body: response.unwrap_or_else(|e| format!("(本文を読めませんでした: {e})")),
        });
    }
}

#[cfg(target_os = "windows")]
unsafe fn read_response_body(request: *mut core::ffi::c_void) -> Result<String, String> {
    use windows::Win32::Networking::WinHttp::{WinHttpQueryDataAvailable, WinHttpReadData};

    let mut out = Vec::new();
    loop {
        let mut available = 0_u32;
        unsafe {
            WinHttpQueryDataAvailable(request, &raw mut available)
                .map_err(|e| format!("WinHttpQueryDataAvailable: {e}"))?;
        }
        if available == 0 {
            break;
        }
        let mut buf = vec![0_u8; usize::try_from(available).unwrap_or(0)];
        let mut read = 0_u32;
        unsafe {
            WinHttpReadData(request, buf.as_mut_ptr().cast(), available, &raw mut read)
                .map_err(|e| format!("WinHttpReadData: {e}"))?;
        }
        buf.truncate(usize::try_from(read).unwrap_or(0));
        out.extend_from_slice(&buf);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(target_os = "windows")]
fn parse_report_id(response: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(response).ok()?;
    value
        .get("report_id")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod font_guard_tests {
    use super::BugReportApp;

    fn read_own_source() -> String {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        std::fs::read_to_string(std::path::Path::new(manifest_dir).join("src/bug_report.rs"))
            .expect("failed to read src/bug_report.rs")
            .replace("\r\n", "\n")
    }

    /// 回帰テスト(BUG-72): `--bug-report` ウィンドウは `SettingsApp::new()`
    /// を経由しない独立したウィンドウ生成（`startup_failure::run_with_fallback`
    /// 経由、内部で `eframe::run_native` を呼ぶ）のため、CJK フォントを
    /// 読み込む `setup_fonts()` を明示的に呼ばない限り日本語グリフが一切無い
    /// egui 既定フォントのままになり、「症状カテゴリ」等のラベルや JSON
    /// プレビュー中の日本語がトーフ表示（文字化けに見える）になる。通常の
    /// ユニットテストでは egui のヘッドレス描画を要し検証しづらいため、
    /// `architecture_guard.rs`/`wix_installer_guard.rs` に倣いソースファイル
    /// の文字列走査で機械的に固定する。
    ///
    /// 回帰テスト(BUG-73): `setup_fonts` をウィンドウ生成クロージャ内で
    /// 同期的に呼ぶと、CJK .ttc（数MB）のパースでウィンドウの初回表示が
    /// 数百ms遅れ、トレイ（バックグラウンドプロセス）から起動された
    /// ウィンドウに Windows が与える「新規ウィンドウへのフォアグラウンド
    /// 許可」の猶予時間を逃し、ウィンドウが背面のまま開く（実機で
    /// 「一瞬表示されてすぐ消えたように見える」と報告）。BUG-72の修正時に
    /// この副作用を作り込んだため、「ウィンドウ生成クロージャは
    /// `setup_fonts` を呼ばない（ウィンドウ生成を遅延させない）」ことも
    /// 同時に固定する。
    ///
    /// コードレビュー指摘: 以前は `eframe::run_native(` という文字列を探して
    /// いたが、その呼び出し自体を `startup_failure::run_with_fallback` へ
    /// 委譲したことでこのファイルから文字列が消え、このテストが自分自身の
    /// 検索コード（この doc コメントや `find("eframe::run_native(")` という
    /// リテラル）にマッチして意図と無関係な範囲を切り出し、閉じ括弧の
    /// 探索に失敗して panic するようになっていた。実際にウィンドウ生成
    /// クロージャを渡している `run_with_fallback(` を探すよう修正する。
    #[test]
    fn setup_fonts_is_deferred_to_first_update_not_run_native_closure() {
        let src = read_own_source();

        let run_native_pos = src
            .find("run_with_fallback(")
            .expect("bug_report.rs must call startup_failure::run_with_fallback");
        let closure_end = src[run_native_pos..]
            .find("\n    })")
            .map(|i| run_native_pos + i)
            .expect("could not find end of run_with_fallback(...) call");
        let closure_body = &src[run_native_pos..closure_end];
        assert!(
            !closure_body.contains("setup_fonts"),
            "run_with_fallback()'s window-creation closure must NOT call setup_fonts \
             synchronously (BUG-73: delays the window's first show past Windows' \
             foreground-grant window for background-process-spawned windows); \
             closure body was:\n{closure_body}"
        );

        let update_pos = src
            .find("impl eframe::App for BugReportApp")
            .and_then(|p| src[p..].find("fn update(").map(|i| p + i))
            .expect("BugReportApp must implement eframe::App::update");
        let update_body = &src[update_pos..(update_pos + 800).min(src.len())];
        assert!(
            update_body.contains("setup_fonts(ctx)"),
            "BugReportApp::update() must call setup_fonts(ctx) on its first frame \
             (gated by fonts_initialized) or Japanese text renders as tofu boxes; \
             update() head was:\n{update_body}"
        );
    }

    /// 回帰テスト: `fonts_initialized` は `BugReportApp::new()` の時点では
    /// 常に `false`（フォント読み込みが `update()` の初回フレームへ遅延
    /// されていることの直接確認）。
    #[test]
    fn new_app_has_fonts_not_yet_initialized() {
        let args = super::BugReportArgs {
            journal_path: None,
            ime_kind: awase_windows::bug_report::BugReportImeKind::Unknown,
            diagnostics_path: None,
            app_log_path: None,
        };
        let app = BugReportApp::new(&args);
        assert!(!app.fonts_initialized);
    }
}

#[cfg(test)]
mod log_rows_tests {
    use super::{
        BugReportApp, BugReportArgs, delete_rows_before, delete_typed_text_rows, load_app_log_rows,
        unix_seconds_to_rfc3339,
    };
    use std::path::PathBuf;

    fn unique_temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!("awase_test_{}_{nanos}_{name}", std::process::id()))
    }

    #[test]
    fn delete_rows_before_drops_older_rows_only() {
        let mut rows: Vec<String> = (0..5).map(|i| i.to_string()).collect();
        assert_eq!(delete_rows_before(&mut rows, 3), 3);
        assert_eq!(rows, vec!["3", "4"]);
        assert_eq!(delete_rows_before(&mut rows, 0), 0);
        // 範囲外を指定しても panic せず、全部消えるだけ。
        assert_eq!(delete_rows_before(&mut rows, 99), 2);
        assert!(rows.is_empty());
    }

    #[test]
    fn delete_typed_text_rows_removes_key_input_sent_input_and_literal_detect_only() {
        let mut rows = vec![
            r#"{"seq":1,"elapsed_ms":1,"entry":{"type":"KeyInput","event":{"vk_code":65}}}"#.to_owned(),
            r#"{"seq":2,"elapsed_ms":2,"entry":{"type":"ImeEvent"}}"#.to_owned(),
            r#"{"seq":3,"elapsed_ms":3,"entry":{"type":"SentInput","issue_us":1,"accepted":1,"events":[]}}"#.to_owned(),
            r#"{"seq":4,"elapsed_ms":4,"entry":{"type":"FocusTransition"}}"#.to_owned(),
            r#"{"seq":5,"elapsed_ms":5,"entry":{"type":"LiteralDetect"}}"#.to_owned(),
            // 他のフィールドの中身に型名があっても消さない(部分一致ではない)。
            r#"{"seq":6,"elapsed_ms":6,"entry":{"type":"GjiFsmTransition","trigger":"\"type\":\"KeyInput\""}}"#.to_owned(),
        ];
        assert_eq!(delete_typed_text_rows(&mut rows), 3);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|r| r.contains("GjiFsmTransition")));
        assert!(
            rows.iter()
                .all(|r| !r.contains(r#""type":"KeyInput""#) || r.contains("GjiFsmTransition"))
        );
    }

    #[test]
    fn unreadable_journal_row_is_treated_as_typed_text() {
        let mut rows = vec![
            "not json".to_owned(),
            r#"{"entry":{"type":"ImeEvent"}}"#.to_owned(),
        ];
        assert_eq!(delete_typed_text_rows(&mut rows), 1);
        assert_eq!(rows, vec![r#"{"entry":{"type":"ImeEvent"}}"#.to_owned()]);
    }

    #[test]
    fn load_app_log_rows_reads_old_and_current_files_and_windows_on_now() {
        let now: i64 = 1_790_000_000;
        let line = |offset: i64, body: &str| {
            let ts = unix_seconds_to_rfc3339(u64::try_from(now + offset).unwrap());
            format!("{}.000000Z {body}", ts.trim_end_matches('Z'))
        };
        let path = unique_temp_path("awase.log");
        let mut old = path.as_os_str().to_os_string();
        old.push(".old");
        let old = PathBuf::from(old);
        // 窓の外（古い）・窓の中（ローテーション前に書かれた分）・現行ファイルの分。
        std::fs::write(
            &old,
            format!(
                "{}\n{}\n",
                line(-7200, "INFO ancient"),
                line(-120, "INFO in-old")
            ),
        )
        .unwrap();
        std::fs::write(&path, format!("{}\n", line(-5, "WARN in-current"))).unwrap();

        let (rows, status) = load_app_log_rows(Some(&path), now);
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::remove_file(&path);
        let rows = rows.expect("読めるはず");
        // ancient は窓の外だが、末尾 `APP_LOG_MIN_ROWS`(200) 行は残すので全 3 行が残る。
        assert_eq!(rows.len(), 3);
        assert!(rows[1].ends_with("in-old") && rows[2].ends_with("in-current"));
        assert!(status.contains("3 行"), "{status}");
    }

    #[test]
    fn load_app_log_rows_reports_unreadable_and_absent_paths() {
        let (rows, status) = load_app_log_rows(None, 0);
        assert!(rows.is_none() && status.contains("なし"));
        let (rows, status) = load_app_log_rows(Some(&unique_temp_path("missing.log")), 0);
        assert!(
            rows.is_none() && status.contains("読めませんでした"),
            "{status}"
        );
    }

    #[test]
    fn dropping_the_app_deletes_the_temporary_journal_dump() {
        // journal のダンプには直近 10 分の全打鍵が平文で入っている。ウィンドウを閉じたら
        // 送信の成否に関わらず残さない（Opus round2 M-E4）。
        let journal = unique_temp_path("journal.json");
        std::fs::write(&journal, "[]").unwrap();
        let args = BugReportArgs {
            journal_path: Some(journal.clone()),
            ime_kind: awase_windows::bug_report::BugReportImeKind::Unknown,
            diagnostics_path: None,
            app_log_path: None,
        };
        let mut app = BugReportApp::new(&args);
        // 読み込みスレッドが journal を開いている間は（Windows では）削除できないので、
        // 読み込みの完了を待ってから閉じる。
        let ctx = eframe::egui::Context::default();
        for _ in 0..200 {
            app.poll_log_loader(&ctx);
            if app.log_loader.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(app.log_loader.is_none(), "ログの読み込みが終わらない");
        drop(app);
        assert!(!journal.exists(), "一時ファイルが残っている");
    }

    #[test]
    fn send_is_blocked_while_logs_are_loading() {
        let journal = unique_temp_path("journal2.json");
        std::fs::write(&journal, "[]").unwrap();
        let args = BugReportArgs {
            journal_path: Some(journal.clone()),
            ime_kind: awase_windows::bug_report::BugReportImeKind::Unknown,
            diagnostics_path: None,
            app_log_path: None,
        };
        let mut app = BugReportApp::new(&args);
        // 読み込み中は、ログを落として送ってしまわないよう送信できない。
        if app.log_loader.is_some() {
            assert!(
                app.missing_send_requirement()
                    .is_some_and(|r| r.contains("読み込み中"))
            );
        }
        let ctx = eframe::egui::Context::default();
        for _ in 0..200 {
            app.poll_log_loader(&ctx);
            if app.log_loader.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        drop(app);
        let _ = std::fs::remove_file(&journal);
    }
}
