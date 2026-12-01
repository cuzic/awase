use awase::config::HalfWidthAlnumTogglePolicy;
use awase::types::{ScanCode, VkCode};

use crate::state::foreground_scope::ForegroundScope;
use crate::state::TickMs;

/// 左Shift単独タップによる「IME-ON 半角英数」持続トグルの次アクション。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfWidthAlnumAction {
    None,
    Enter,
    Exit,
}

/// このKeyUpを起こしたShiftキーの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftKeyUpKind {
    /// 左Shift、他の物理キーを一切介さない単独タップ。
    LeftTap,
    /// 左Shift、押下中に他の物理キーが挟まった（例: Shift+K のチョード）。
    LeftChord,
    /// 右Shift、他の物理キーを一切介さない単独タップ（緊急解除）。
    RightTap,
    /// 右Shift、押下中に他の物理キーが挟まった（例: Shift+K のチョード）。
    RightChord,
}

/// 半角英数持続トグルの entry/exit を純粋に計画する。
///
/// `toggle_active` が真のとき:
/// - 左右いずれかの**単独タップ**（`LeftTap`/`RightTap`）→ exit。左Shiftは
///   2回目タップとしてのトグルOFF、右Shiftは「緊急解除」——意味付けは違うが
///   どちらも exit する点は同じ。
/// - 左右いずれかの**チョード**（`LeftChord`/`RightChord`、例: Shift+K で
///   大文字を打つ）→ **exit しない**。半角英数トグルは「押しながらの他キー
///   入力」を大文字化するための一時的な Shift 修飾として使えるべきで、
///   Shift を離しただけでトグルが解除されてはユーザーが意図せず持続モード
///   から抜けてしまう（実機で報告された不具合。当初は左Shiftのみ対称に
///   修正していたが、右Shiftチョードで同じ不具合が再現することが分かり
///   左右対称に修正した）。
///
/// `toggle_active` の判定は `entry_supported` より**常に優先する**——
/// `entry_supported` は「新たに entry してよいか」だけを制御する条件であり、
/// 既に active な状態からの脱出をブロックしてはならない（entry 後に
/// IME 種別・belief・kill switch などが変化して `entry_supported` が
/// false に転じても、緊急解除で必ずかなへ戻れることを保証する）。
///
/// composition 中の entry ブロック（ADR-107 決定5の当初案）は撤去した
/// （known-bugs.md BUG-25追補5・追補10: 実機検証で preedit 非破壊・成功が
/// 再現し、ユーザーからもComposition中の発火を求める報告があったため）。
/// composition/候補ウィンドウ表示の状態はこの純粋関数の関知するところでは
/// なくなった。
#[must_use]
pub const fn plan_half_width_alnum_action(
    shift_up: ShiftKeyUpKind,
    toggle_active: bool,
    entry_supported: bool,
) -> HalfWidthAlnumAction {
    if toggle_active {
        if matches!(
            shift_up,
            ShiftKeyUpKind::LeftChord | ShiftKeyUpKind::RightChord
        ) {
            return HalfWidthAlnumAction::None;
        }
        return HalfWidthAlnumAction::Exit;
    }
    if entry_supported && matches!(shift_up, ShiftKeyUpKind::LeftTap) {
        return HalfWidthAlnumAction::Enter;
    }
    HalfWidthAlnumAction::None
}

/// このKeyUpを起こした物理Shiftの左右。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftSide {
    Left,
    Right,
}

/// [`HalfWidthAlnumState::on_shift_up`] が返す、呼び出し元が実行すべき副作用。
///
/// 実際の書き込み（IMC conv write / GJI SendInput / かな復元）は呼び出し元
/// （`runtime/key_pipeline.rs`）が担う。この型は「何をすべきか」の計画結果
/// のみを表し、副作用そのものは持たない（`plan_half_width_alnum_action` と
/// 同じ純粋計画の原則）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfWidthAlnumEffect {
    Nothing,
    EnterViaImcWrite,
    EnterViaGjiSendInput,
    /// 復元を実行する。`ownership` は「この exit が OS 書き込みの権利を誰から得たか」
    /// （ADR-245 決定4・6）。通常の左 Shift 2 回目タップ・右 Shift 緊急解除は
    /// `toggle_held == true` からなので [`ExitOwnership::FromToggle`]、離脱で戻り待ちへ
    /// 積まれたトグル（`toggle_held` は偽）を戻った窓で解く場合は
    /// [`ExitOwnership::FromResume`]。
    ExitRestoreKana {
        ownership: ExitOwnership,
    },
}

/// [`HalfWidthAlnumEffect::ExitRestoreKana`] の exit が OS 書き込みの権利をどこから得たか。
///
/// ADR-245 決定4。`begin_restore_kana()` の旧値（= 直前の `toggle_held`）が偽だと
/// 復元本体は「already inactive」で送信を全部飛ばす（`key_pipeline.rs`）。戻り待ちから
/// 取り出した exit では `toggle_held` が既に偽なので、取り出しそのものが INV-B の
/// 「true→false の遷移 1 回」の役を担う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitOwnership {
    /// `toggle_held` が真だった（`begin_restore_kana` の旧値が権利）。
    FromToggle,
    /// 戻り待ちのエントリを取り出した（取り出しが権利。`begin_restore_kana` の旧値は見ない）。
    FromResume,
}

/// この exit が OS 書き込みを持つか（ADR-245 決定4・検証 B-1）。殻はこの結果だけで分岐する。
/// `was_toggle_active` は `begin_restore_kana()` の戻り値。
#[must_use]
pub const fn exit_owns_write(ownership: ExitOwnership, was_toggle_active: bool) -> bool {
    match ownership {
        ExitOwnership::FromToggle => was_toggle_active,
        ExitOwnership::FromResume => true,
    }
}

/// 左右Shift単独タップによる「IME-ON 半角英数」持続トグルの全状態を1箇所に
/// 集約する。
///
/// 旧 `GateStore` の4フィールド（`left_shift_tap_candidate` /
/// `right_shift_tap_candidate` / `shift_conv_guard_pending` /
/// `half_width_alnum_toggle_active`）と、旧 `Runtime::
/// half_width_alnum_toggle_policy` フィールドを統合したもの。
///
/// フィールドは全て private。`.claude/rules/ime-belief-architecture.md` の
/// 「蓄積する値は書き込み経路を1箇所の関数に集約し、フィールドを private
/// 化する」という方針に従い、`GateStore`/`Runtime` を含む本モジュール外から
/// は以下のメソッド経由でのみ読み書きできる
/// （`crates/awase-windows/tests/architecture_guard.rs` が生フィールド名の
/// 本番コードからの出現数を 0 に固定する）。
#[derive(Debug, Default)]
pub struct HalfWidthAlnumState {
    /// 今回の左Shift downが単独タップ候補か。左Shift KeyDownでtrueにセット
    /// し、Shift保持中に他の非注入物理KeyDownが来たらfalseに倒す
    /// （チョード判定）。
    left_tap_armed: bool,
    /// `left_tap_armed` と対称の右Shift版。
    right_tap_armed: bool,
    /// 今回のShift downに対応する復元処理が必要か。`toggle_held`とは独立
    /// （トグルON中のShift downでも必ずtrueにする必要がある——立てないと
    /// KeyUp側でトグルOFF/右Shift緊急解除が発火しなくなる）。
    conv_guard_pending: bool,
    /// 左Shift単独タップによる「IME-ON半角英数」持続トグルが有効か。
    toggle_held: bool,
    /// `config.general.half_width_alnum_toggle` を反映するkill switch。
    entry_policy: HalfWidthAlnumTogglePolicy,
    /// 離脱時に IME へ何も送らず積んだ、戻り待ちのトグル（ADR-245 決定1・2）。
    return_pending: ReturnPending,
    /// トグルに入った時点（`commit_enter_*`）の前面スコープと IME 種別（真 = MS-IME 本体）。離脱の tick では
    /// 前面窓が既に移動先 B なので、殻は B のスコープを渡さずここから読む（ADR-245 決定2・S-PR2-1）。
    /// クリアは `begin_restore_kana`・`abandon_on_observed_follow`・`suspend_toggle_for_return`、
    /// `rearm_after_failed_gji_exit` は触らない。
    entered_in: Option<(ForegroundScope, bool)>,
    /// トグルに入った時点の tick（`mark_entered_tick`。`entered_in` と対で、クリアも同じ3箇所で揃える）。
    /// mozc-shm の観測ベースの手放し判定（ADR-290、`plan_mozc_shm_follow`）が、
    /// エントリより前の古い読みで即座に手放す誤判定を避けるための edge-trigger の基準点に使う。
    entered_at_tick_ms: Option<u64>,
    /// ADR-290(Opus round2、R2-1): エントリ以降に英数側(`eisu == Some(true)`)の読みを実際に観測したか
    /// (2段ラッチ)。`update_tick_ms`は「共有メモリに何か書いた最後の時刻」であり「モードが変わった
    /// 最後の時刻」ではない(mozc-readableの`tip_state_publisher.cc`は`key_seq`等、モード以外のフィールド
    /// の変化でも`update_tick_ms`を進める)。そのため「エントリより後」だけでは、エントリ直後の
    /// `VK_DBE_ALPHANUMERIC`自身がまだ`Hiragana`のまま`key_seq`だけ進めて書いた読みを「かなへの追随」と
    /// 誤認しうる。英数の読みを実際に1回経由したことを確認してから、その後のかなの読みだけを
    /// 「本当の追随」として受理する。`entered_at_tick_ms`と対でクリア・セットする。
    eisu_seen_since_entry: bool,
    /// 今の持続トグルが、打鍵列からの英数判定（ADR-263 `ime_on_eisu`）で入ったものか（BUG-222）。左Shift単独タップの
    /// 手動のトグルは偽。`commit_enter_*` が偽に戻し、殻が入りの成功後に [`Self::mark_entered_by_lang_detect`] で立てる。
    /// 戻り待ちには引き継がない（離脱で偽に戻る。戻った窓の復元は手動のトグルと同じ扱い）。
    entered_by_lang_detect: bool,
}

impl HalfWidthAlnumState {
    // ── 設定 ──────────────────────────────────────────────────────────

    /// `config.general.half_width_alnum_toggle` を反映する。起動時
    /// （`app/bootstrap.rs`）と設定リロード時（`apply_config_update`）の
    /// 両方から呼ぶこと（`Runtime::set_half_width_alnum_toggle_policy` 経由。
    /// `architecture_guard.rs` の reload guard テストがこの対称性を固定する）。
    pub fn set_policy(&mut self, policy: HalfWidthAlnumTogglePolicy) {
        self.entry_policy = policy;
    }

    // ── 物理キー観測 ──────────────────────────────────────────────────

    /// Shift以外の物理キーDownで、単独タップ候補を左右対称に折る。
    ///
    /// KeyDown/injected（BUG-14由来の自己注入除外）の判定は呼び出し側
    /// （`key_pipeline.rs::kp_stage_shift_conv_guard`）に残す。この関数は
    /// vkから「反対側の候補を折る」左右判定ロジックのみを持つ——engine層の
    /// イベント種別の意味論をstate層に持ち込まないため。
    pub fn note_physical_key_down(&mut self, vk: VkCode) {
        if vk != crate::vk::VK_LSHIFT {
            self.left_tap_armed = false;
        }
        if vk != crate::vk::VK_RSHIFT {
            self.right_tap_armed = false;
        }
    }

    pub fn arm_tap(&mut self, side: ShiftSide) {
        match side {
            ShiftSide::Left => self.left_tap_armed = true,
            ShiftSide::Right => self.right_tap_armed = true,
        }
    }

    pub fn arm_guard(&mut self) {
        self.conv_guard_pending = true;
    }

    pub fn disarm_guard(&mut self) {
        self.conv_guard_pending = false;
    }

    /// 旧 `mem::take(&mut gate.shift_conv_guard_pending)` 相当。
    pub fn take_guard(&mut self) -> bool {
        std::mem::take(&mut self.conv_guard_pending)
    }

    /// 読み取り専用（`kp_stage_shift_conv_guard`/`ir_decide_read_strategy` の
    /// `||` 左辺で使う）。
    #[must_use]
    pub const fn is_guard_pending(&self) -> bool {
        self.conv_guard_pending
    }

    // ── Shift KeyUp 判定 ──────────────────────────────────────────────

    /// このKeyUpが単独タップかチョードかを判定し、**左右両方の候補を
    /// disarmする**。
    ///
    /// 現行 `key_pipeline.rs` は KeyUp がどちらの Shift でも left/right
    /// 両方を `mem::take` している。`side` だけ disarm する実装に変えると
    /// BUG-25追補11の左右非対称（右Shiftチョードが常にExit扱いだった不具合）
    /// が再発するため、「両方disarmする」ことをメソッド名自体に刻む。
    ///
    /// モジュールprivate（`pub`ではない）: entry/exit判定は必ず`on_shift_up`
    /// を経由させ、この判定だけを外部から個別に呼んで`on_shift_up`の
    /// policy/entry_ime_ok判定を迂回できないようにする（テストは同一
    /// モジュール内の子`mod tests`からアクセスするため`pub`は不要）。
    fn take_shift_up_kind_disarming_both(&mut self, side: ShiftSide) -> ShiftKeyUpKind {
        let was_left = std::mem::take(&mut self.left_tap_armed);
        let was_right = std::mem::take(&mut self.right_tap_armed);
        match side {
            ShiftSide::Left => {
                if was_left {
                    ShiftKeyUpKind::LeftTap
                } else {
                    ShiftKeyUpKind::LeftChord
                }
            }
            ShiftSide::Right => {
                if was_right {
                    ShiftKeyUpKind::RightTap
                } else {
                    ShiftKeyUpKind::RightChord
                }
            }
        }
    }

    // ── Enter判定・確定 ───────────────────────────────────────────────

    /// Shift KeyUp を起点に「次に何をすべきか」を計画する。
    ///
    /// `entry_ime_ok` は `effective_open() && is_japanese_ime() &&
    /// is_user_enabled()` の3条件のみをまとめた1個のbool——このモジュールが
    /// 直接観測しない外部条件（`ImeStateHub`/`Engine`）を呼び出し元が事前に
    /// 集約したもの。**`Output::conv_mutation_allowed` は含まない**——
    /// conv書込権限はentry条件ではなく、呼び出し元
    /// `kp_stage_shift_conv_guard` 側の disarm_guard（一度 arm_guard した
    /// pending を降ろす側）にのみ効く、別軸の判定である。`uses_imc_conv_write`
    /// はアクティブIMEがMS-IME（IMC write可）かどうか——`entry_policy` が
    /// `MsImeOnly` のときの entry 可否と、Enter時にIMC書き込み経路とGJI
    /// SendInput経路のどちらを選ぶかの**両方**に使う。
    ///
    /// `pending_for_scope`（ADR-245 決定6）は「現在の前面スコープに一致する戻り待ちがある」
    /// 事実。真なら `toggle_held` が偽でも active として扱い、単独タップを Exit にする。
    /// 内部で `active = toggle_held || pending_for_scope` を
    /// [`plan_half_width_alnum_action`] へ渡す（純関数本体は変えない）。`Exit` を
    /// [`HalfWidthAlnumEffect::ExitRestoreKana`] に写すときだけ、`toggle_held` が偽で
    /// `pending_for_scope` が真なら [`ExitOwnership::FromResume`] にする。
    /// `toggle_held` と `pending_for_scope` が同時に真になる経路は無い。
    pub fn on_shift_up(
        &mut self,
        side: ShiftSide,
        entry_ime_ok: bool,
        uses_imc_conv_write: bool,
        pending_for_scope: bool,
    ) -> HalfWidthAlnumEffect {
        let shift_up_kind = self.take_shift_up_kind_disarming_both(side);
        let policy_allows_entry = match self.entry_policy {
            HalfWidthAlnumTogglePolicy::Off => false,
            HalfWidthAlnumTogglePolicy::MsImeOnly => uses_imc_conv_write,
            HalfWidthAlnumTogglePolicy::All => true,
        };
        let toggle_entry_supported = policy_allows_entry && entry_ime_ok;
        let toggle_held = self.toggle_held;
        let active = toggle_held || pending_for_scope;
        match plan_half_width_alnum_action(shift_up_kind, active, toggle_entry_supported) {
            HalfWidthAlnumAction::None => HalfWidthAlnumEffect::Nothing,
            HalfWidthAlnumAction::Enter => {
                if uses_imc_conv_write {
                    HalfWidthAlnumEffect::EnterViaImcWrite
                } else {
                    HalfWidthAlnumEffect::EnterViaGjiSendInput
                }
            }
            HalfWidthAlnumAction::Exit => HalfWidthAlnumEffect::ExitRestoreKana {
                ownership: if !toggle_held && pending_for_scope {
                    ExitOwnership::FromResume
                } else {
                    ExitOwnership::FromToggle
                },
            },
        }
    }

    /// 打鍵列から英数入力と判定したとき（ADR-263 `ime_on_eisu`）の entry を計画する。
    ///
    /// 左Shift単独タップの entry と**同じ条件**（`entry_policy`・`entry_ime_ok`）で、同じ 2 経路（IMC write /
    /// GJI SendInput）のどちらかを選ぶ。すでに持続トグルが有効、または戻り待ちが積まれているときは何もしない
    /// （二重に入らない。戻り待ちのある窓で入ると、戻ったときの復元と食い違う）。
    #[must_use]
    pub fn plan_entry_for_language_detect(
        &self,
        entry_ime_ok: bool,
        uses_imc_conv_write: bool,
        pending_for_scope: bool,
    ) -> HalfWidthAlnumEffect {
        let policy_allows_entry = match self.entry_policy {
            HalfWidthAlnumTogglePolicy::Off => false,
            HalfWidthAlnumTogglePolicy::MsImeOnly => uses_imc_conv_write,
            HalfWidthAlnumTogglePolicy::All => true,
        };
        if self.toggle_held || pending_for_scope || !policy_allows_entry || !entry_ime_ok {
            return HalfWidthAlnumEffect::Nothing;
        }
        if uses_imc_conv_write {
            HalfWidthAlnumEffect::EnterViaImcWrite
        } else {
            HalfWidthAlnumEffect::EnterViaGjiSendInput
        }
    }

    /// 打鍵列から英数入力と判定したとき（ADR-263 `ime_on_eisu`）、**戻り待ちのある窓**では、入り直さずに戻り待ちから
    /// トグルを立て直すか（BUG-220）。真なら殻は戻り待ちを取り出し、注入せずにトグルを立てる（`rebuild_toggle_from_entry`
    /// と `ObservedEisu` の belief。ADR-245 決定 8 の `RebuildToggle` と同じ実行）。
    ///
    /// 戻り待ちのある窓 A の実 IME は、離脱で何も送っていないので**半角英数のまま**（ADR-245 の事実）。そこへ英数の打鍵が来た
    /// ので、入り直す（`plan_entry_for_language_detect`）と二重になり、かといって見送ると、保持した打鍵が流れた先の
    /// 戻り待ちの復元（最初の打鍵で Resume）が実 IME をかなへ戻し、英字がかなになる。打鍵列の判定（利用者の意図）に従い、
    /// 半角英数のまま保つ。
    ///
    /// 条件は `plan_entry_for_language_detect` の入りの条件（`entry_policy`・`entry_ime_ok`）と同じで、持続トグルが無く、
    /// 戻り待ちが積まれた時と今の IME 種別が同じこと（種別が違えば `plan_key_stage` の `Drop` と同じく何もしない）。
    #[must_use]
    pub fn plan_rebuild_from_return_for_language_detect(
        &self,
        entry_ime_ok: bool,
        uses_imc_conv_write: bool,
        entry: Option<ReturnPendingEntry>,
    ) -> bool {
        let policy_allows_entry = match self.entry_policy {
            HalfWidthAlnumTogglePolicy::Off => false,
            HalfWidthAlnumTogglePolicy::MsImeOnly => uses_imc_conv_write,
            HalfWidthAlnumTogglePolicy::All => true,
        };
        !self.toggle_held
            && policy_allows_entry
            && entry_ime_ok
            && entry.is_some_and(|e| e.uses_imc_conv_write == uses_imc_conv_write)
    }

    /// 持続トグルが打鍵列からの英数判定で入ったものだと記録する（BUG-222）。トグルが立っているときだけ効く。
    /// 殻は `commit_enter_*` の後（入りが成功したとき）に呼ぶ。
    pub fn mark_entered_by_lang_detect(&mut self) {
        self.entered_by_lang_detect = self.toggle_held;
    }

    /// 持続トグルが打鍵列からの英数判定で入ったものか。
    #[must_use]
    pub const fn is_entered_by_lang_detect(&self) -> bool {
        self.entered_by_lang_detect
    }

    /// BUG-222: 打鍵列からの英数判定で入ったトグル中に、素のひらがなキー（F2）が来たら、トグルを手放すか。
    ///
    /// 手動のトグル（左Shift単独タップ）は対象外（`024ca336`→`6b1e91b8` の取り下げの影響を自動の入りに閉じ込める。
    /// 所有者決定 2026-10-26）。対象は `entered_by_lang_detect` のトグル中の、物理（非注入）・非リピートの KeyDown・修飾なしの
    /// VK_DBE_HIRAGANA（0xF2）で、IME が GJI 系（Mozc を含む。クライアントが F2 を特殊キーとして処理する）かつ窓が
    /// TSF ネイティブのときだけ。OS へは書かない（キーは IME にそのまま届く）。
    #[must_use]
    pub fn plan_exit_on_hiragana_key(&self, f: &HiraganaKeyFacts) -> bool {
        self.toggle_held
            && self.entered_by_lang_detect
            && f.vk == 0xF2
            && f.is_fresh_physical_key_down
            && !f.modifier_held
            && f.ime_is_gji_family
            && f.window_is_tsf_native
    }

    /// IMC(MS-IME)経路のcommit。呼び出し元は現行`key_pipeline.rs`と同じく
    /// `actuate_conv_mode`呼び出しの**前**に無条件で呼ぶこと（順序を変えると
    /// 挙動変更になる、§3原則2）。
    ///
    /// `scope` は Enter 時の `win32::foreground_scope()`（無効なら控えない。離脱時に戻り待ちへ積まない）。
    pub fn commit_enter_imc(&mut self, scope: ForegroundScope) {
        self.toggle_held = true;
        self.entered_by_lang_detect = false;
        self.entered_in = scope.is_valid().then_some((scope, true));
    }

    /// GJI経路のcommit。呼び出し元は`send_gji_half_width_alnum_toggle`が
    /// `true`を返した場合のみ呼ぶこと（真のcommit-on-success、§3原則2）。
    pub fn commit_enter_gji(&mut self, scope: ForegroundScope) {
        self.toggle_held = true;
        self.entered_by_lang_detect = false;
        self.entered_in = scope.is_valid().then_some((scope, false));
    }

    /// ADR-290(BUG-230): `commit_enter_imc`/`commit_enter_gji`の**直後**に呼び出し元が渡す、
    /// トグルに入った tick。`commit_enter_*`自体の引数には加えない(既存の呼び出し元・テストの
    /// シグネチャを変えない、追加専用のメソッドにする)。mozc-shmの観測ベースの手放し判定
    /// (`plan_mozc_shm_follow`)の edge-trigger の基準点に使う。2段ラッチ
    /// (`eisu_seen_since_entry`、R2-1)も新しいエントリのたびに未観測へ戻す。
    pub fn mark_entered_tick(&mut self, tick_ms: TickMs) {
        self.entered_at_tick_ms = Some(tick_ms.0);
        self.eisu_seen_since_entry = false;
    }

    /// 読み取り専用。トグルが入っていない、または`mark_entered_tick`を呼ばれていない経路では`None`
    /// ——`None`なら`plan_mozc_shm_follow`は常に`None`(何もしない)を返す(分からないときは手放さない)。
    #[must_use]
    pub const fn entered_at_tick_ms(&self) -> Option<u64> {
        self.entered_at_tick_ms
    }

    /// ADR-290(R2-1): エントリ以降に英数側の読みを実際に観測済みか(2段ラッチの読み取り)。
    #[must_use]
    pub const fn eisu_seen_since_entry(&self) -> bool {
        self.eisu_seen_since_entry
    }

    /// ADR-290(R2-1): `plan_mozc_shm_follow`が`MarkEisuSeen`を返したときに呼び出し元が立てる。
    pub fn mark_eisu_seen_since_entry(&mut self) {
        self.eisu_seen_since_entry = true;
    }

    // ── Exit/Restore ──────────────────────────────────────────────────

    /// 「IME-ON半角英数」からかな入力への復元を開始する。
    ///
    /// 旧 `mem::replace(&mut gate.half_width_alnum_toggle_active, false)`
    /// 相当。戻り値は直前の `toggle_held`（= 実際にOS書き込みが必要かの
    /// 判定に使う）。
    pub fn begin_restore_kana(&mut self) -> bool {
        self.entered_in = None;
        self.entered_at_tick_ms = None;
        self.eisu_seen_since_entry = false;
        self.entered_by_lang_detect = false;
        std::mem::replace(&mut self.toggle_held, false)
    }

    /// GJI exitのSendInputが見送られた場合の巻き戻し。
    ///
    /// `begin_restore_kana` で false にした `toggle_held` を true に戻し、
    /// 次のタップ/緊急解除で再試行できるようにする（旧
    /// `kp_send_gji_restore_exit` の `gate.half_width_alnum_toggle_active =
    /// true` 相当）。
    ///
    /// ADR-290(Opus round2 R2-3): `begin_restore_kana`が消した`entered_at_tick_ms`/
    /// `eisu_seen_since_entry`をこの巻き戻しでは復元しない(巻き戻し前の値をそのまま持ち出すのではなく)
    /// ——`tick_ms`(呼び出し元の現在時刻)を新しいエントリ点として扱う。これにより、巻き戻した
    /// トグルもmozc-shmの観測ベースの手放し(R2-1のラッチ)の対象になる(巻き戻し以前は対象外のまま
    /// 固定されていた)。
    pub fn rearm_after_failed_gji_exit(&mut self, tick_ms: TickMs) {
        self.toggle_held = true;
        self.mark_entered_tick(tick_ms);
    }

    /// 直接観測（ADR-188）が実状態の「かな」（NATIVE の読み）へ追随したとき、持続トグルを OS 書き込みなしで手放す
    /// （ADR-244 D3）。戻り値は直前の `toggle_held`。
    ///
    /// `begin_restore_kana` と違い復元の SendInput/IMC 書き込みを伴わない——IME 側のモードキーが次のモードを既に
    /// 決めている。`note_explicit_ime_action` も呼ばない（呼ぶと同じ窓の後続の読みが ADR-188 R3 で捨てられる）。
    /// 手放さないと凍結（`ShiftConvGuard`）が続き、次の左 Shift タップが「開始」でなく「解除」になる。
    pub fn abandon_on_observed_follow(&mut self) -> bool {
        self.entered_in = None;
        self.entered_at_tick_ms = None;
        self.eisu_seen_since_entry = false;
        self.entered_by_lang_detect = false;
        std::mem::replace(&mut self.toggle_held, false)
    }

    /// ADR-294（回復キー）の内側の回復: 持続トグル・戻り待ち（ADR-245）・言語検出の由来をすべて OS 書き込みなしで解く。
    ///
    /// 回復キーの後の実 IME のかなは、awase が持つキーなら入力中でないときの書き込み（開・ひらがな）が、ひらがなキーなら
    /// IME 自身が決める（ここでは送らない）。`abandon_on_observed_follow` と同じ形でトグルを手放し、戻り待ちを全部捨てる
    /// （戻った窓で英数を復元しない）。タップ候補・Shift の保留（`conv_guard_pending`）は今の Shift の押下に属するので触らない。
    pub fn clear_for_recovery(&mut self) -> RecoveryClear {
        let lang_detect = self.entered_by_lang_detect;
        let toggle_was_held = self.abandon_on_observed_follow();
        let dropped_return_pending = self.return_pending.len();
        self.return_pending = ReturnPending::default();
        RecoveryClear {
            toggle_was_held,
            lang_detect,
            dropped_return_pending,
        }
    }

    /// BUG-242: MS-IME（IMC 書き込み）経路でトグルに入った 150ms 後の確かめ（entry verify）の計画。
    ///
    /// `entry_tick` は確かめを仕掛けた入りの tick（`mark_entered_tick` に渡した値）、`scope_now` は確かめの時点の
    /// 前面スコープ、`write_completed_before_read` は読みを始める前に入りの IMC 書き込みが完了していたか、
    /// `conv_native` は読んだ conv の NATIVE ビット（読めなければ `None`）。判断は [`plan_entry_verify`]。
    #[must_use]
    pub fn plan_entry_verify(
        &self,
        entry_tick: TickMs,
        scope_now: ForegroundScope,
        write_completed_before_read: bool,
        conv_native: Option<bool>,
    ) -> EntryVerifyPlan {
        let same_imc_entry_window = matches!(
            self.entered_in,
            Some((scope, true)) if scope == scope_now
        );
        plan_entry_verify(
            self.toggle_held,
            self.entered_at_tick_ms,
            entry_tick.0,
            same_imc_entry_window,
            write_completed_before_read,
            conv_native,
        )
    }

    // ── 戻り待ち（ADR-245） ───────────────────────────────────────────

    /// 離脱（`ir_notify_focus_changed`）の計画（ADR-245 決定1・2、M-PR2-1）。控えたスコープの有無を状態から読む。
    #[must_use]
    pub fn plan_leave(&self) -> LeavePlan {
        plan_leave(self.toggle_held, self.entered_in.is_some())
    }

    /// 離脱で、持続トグルを IME へ何も送らずに下ろし、控えがあれば戻り待ちへ積む（ADR-245 決定1・2）。
    ///
    /// `toggle_held` を下ろし（belief の補正は殻の仕事）、Enter 時に控えたスコープ・IME 種別と時刻のエントリを積む。
    /// 控えが無ければ（Enter 時にスコープが取れなかった）積まずにトグルだけ下ろす。トグルが立っていなければ
    /// 何もしない（[`SuspendOutcome::default`]）。
    pub fn suspend_toggle_for_return(&mut self, now: TickMs) -> SuspendOutcome {
        let entered_in = self.entered_in;
        if !self.begin_restore_kana() {
            return SuspendOutcome::default();
        }
        let Some((scope, uses_imc_conv_write)) = entered_in else {
            return SuspendOutcome {
                lowered: true,
                ..SuspendOutcome::default()
            };
        };
        SuspendOutcome {
            lowered: true,
            queued: true,
            dropped_oldest: self.return_pending.push(ReturnPendingEntry {
                scope,
                uses_imc_conv_write,
                at: now,
            }),
        }
    }

    /// `RebuildToggle`（ADR-245 決定8）: 取り出したエントリから、注入せずにトグルを立て直す。
    /// `commit_enter_gji` は呼ばない（SendInput の成功がcommitの条件のため）。控えをエントリから戻すので、
    /// 次の離脱で再び戻り待ちへ積める。
    ///
    /// ADR-290(Opus round2 R2-3): `tick_ms`(呼び出し元の現在時刻)を新しいエントリ点として
    /// `mark_entered_tick`に渡す——戻り待ちから立て直したトグルも mozc-shm の観測ベースの手放し
    /// (R2-1のラッチ)の対象にする(以前は`entered_at_tick_ms`が`None`のままで対象外固定だった)。
    pub fn rebuild_toggle_from_entry(&mut self, entry: ReturnPendingEntry, tick_ms: TickMs) {
        self.toggle_held = true;
        self.entered_by_lang_detect = false;
        self.entered_in = Some((entry.scope, entry.uses_imc_conv_write));
        self.mark_entered_tick(tick_ms);
    }

    /// 戻り待ちが 1 件でもあるか。空のときは殻が打鍵ごとの `foreground_scope()` を呼ばない（ADR-245 決定2）。
    #[must_use]
    pub const fn has_return_pending(&self) -> bool {
        !self.return_pending.is_empty()
    }

    /// `scope` と完全一致（pid と hwnd の両方）する戻り待ちを取り出さずに見る。
    #[must_use]
    pub fn find_return_pending(&self, scope: ForegroundScope) -> Option<ReturnPendingEntry> {
        self.return_pending.find_for_scope(scope)
    }

    /// `scope` と完全一致する戻り待ちを取り出す（INV-B の「1 回」の役。取り出しと同時にエントリが消える）。
    pub fn take_return_pending(&mut self, scope: ForegroundScope) -> Option<ReturnPendingEntry> {
        self.return_pending.take_for_scope(scope)
    }

    /// 寿命（`max_age_ms`。殻は `tuning::HWND_CACHE_MAX_AGE_MS` を渡す）を超えた戻り待ちを捨て、捨てた件数を返す。
    pub fn prune_return_pending(&mut self, now: TickMs, max_age_ms: u64) -> usize {
        self.return_pending.prune_expired(now, max_age_ms)
    }

    // ── 状態照会 ──────────────────────────────────────────────────────

    #[must_use]
    pub const fn is_toggle_active(&self) -> bool {
        self.toggle_held
    }

    /// conv 観測（OS poll・idle conv check の読み取り結果）を凍結すべきか。
    ///
    /// Shift conv 安全網のブリップ中（`is_guard_pending`）、または左Shift単独タップによる
    /// 半角英数持続トグル中（`is_toggle_active`）は、awase 自身が意図して conv を動かして
    /// いるので、観測を belief に反映してはならない。`key_pipeline.rs`・`ime_refresh.rs` の
    /// 3 箇所が同じ式を持っていたものの単一の窓口（ECRS R2）。
    #[must_use]
    pub const fn freezes_conv_observation(&self) -> bool {
        self.is_guard_pending() || self.is_toggle_active()
    }
}

/// 直接観測の追随の結果から、持続トグルを手放すべきか（ADR-244 D3・D4）。
///
/// - 手放すのは **Microsoft IME 本体で、観測された読みが NATIVE（`eisu == Some(false)`）で、追随の後に belief が
///   英数でなくなっているとき**だけ。`belief_left_eisu` は追随（`InputModeObserved`）が reducer の予測の fence
///   （`KEY_EFFECT_SETTLE_MS` 以内の予測が優先）に捨てられなかったか。捨てられて belief が英数のまま残ったのに
///   トグルだけ手放すと、「belief は英数・トグルは無し」になり、次の Shift タップが「開始」になる。
/// - キー押下を根拠にはしない（`024ca336`〜`6b1e91b8` の「素通しのキーが来たら無条件に手放す」案は、読みが届かず
///   `か` のままで、GJI の MS-IME プリセットに `ro` を出して戻した）。
/// - GJI は手放さない（挙動を変えない。GJI の追随で `toggle_held` が残る潜在課題は BUG-186 の範囲外）。
/// - 英数の読み（`Some(true)`）や追随なしでは手放さない（全角英数 `conv=0x18` は NATIVE が無く英数のまま）。
#[must_use]
pub fn should_abandon_on_observed_follow(
    kind: crate::state::ime_kind::ImeKindId,
    eisu: Option<bool>,
    belief_left_eisu: bool,
) -> bool {
    matches!(kind, crate::state::ime_kind::ImeKindId::MsIme)
        && eisu == Some(false)
        && belief_left_eisu
}

/// [`plan_entry_verify`] の結果（BUG-242）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryVerifyPlan {
    /// 何もしない（書き込みが効いた・読めなかった・確かめの対象の入りがもう無い）。
    Keep,
    /// IMC への英数の書き込みが効いていない。呼び出し元はトグルを OS 書き込みなしで手放し
    /// （`abandon_on_observed_follow`）、belief を `AssumedRomaji{UserHalfWidthAlnumToggleOff}` ×
    /// `UserHalfWidthAlnumToggle`（旧 `ImeModel` と候補Z の両方に届く、ADR-291 D1′）で戻し、`notify_engine_refresh()` を呼ぶ。
    Revert,
}

/// MS-IME の半角英数トグル（IMC へ conv=0x0000 を書く経路）に入った 150ms 後の読みから、トグルを取り消すかを決める
/// （BUG-242、issue #950）。
///
/// Windows Terminal（`InputSite`、TSF ネイティブ）では IMC の書き込みが `Written` を返しても実 IME はひらがなのまま
/// （150ms 後の conv=0x19、NATIVE）だった。それでも belief を英数にしたままだと、Engine が `NotRomajiInput` で止まり、
/// 窓を切り替えるまで戻らない。取り消すのは次のすべてが成り立つときだけ:
///
/// - トグルが立っている（`toggle_held`。2 回目のタップ・右 Shift・離脱・追随の手放しで既に下りていれば何もしない）。
/// - 確かめを仕掛けた入りと同じ入り（`entered_at_tick_ms == Some(entry_tick)`。その後に下りて入り直したなら、その入り自身の
///   確かめに任せる）。
/// - 入った窓が今も前面で、入りが IMC 経路（`same_imc_entry_window`。別の窓の conv を読んで取り消さない）。
/// - 読みを始める前に、入りの IMC 書き込み（`actuate_conv_mode` が非同期に起動したもの）が完了していた
///   （`write_completed_before_read`）。150ms の待ちは書き込みの起動から数えるので、書き込みが遅れると書き込み前の
///   NATIVE を読みうる。そこで取り消すと、後から英数の書き込みが届いて「IME は英数・belief はローマ字」になり、
///   ローマ字がリテラル化する（PR #958 レビュー推奨1）。未完了なら取り消さない（従来どおりトグルを保つ）。
/// - 読みが NATIVE（`conv_native == Some(true)`）。読めない（`None`）ときは分からないので取り消さない。
#[must_use]
pub const fn plan_entry_verify(
    toggle_held: bool,
    entered_at_tick_ms: Option<u64>,
    entry_tick: u64,
    same_imc_entry_window: bool,
    write_completed_before_read: bool,
    conv_native: Option<bool>,
) -> EntryVerifyPlan {
    let same_entry = matches!(entered_at_tick_ms, Some(t) if t == entry_tick);
    if toggle_held
        && same_entry
        && same_imc_entry_window
        && write_completed_before_read
        && matches!(conv_native, Some(true))
    {
        EntryVerifyPlan::Revert
    } else {
        EntryVerifyPlan::Keep
    }
}

/// [`plan_mozc_shm_follow`]が返す、1回の読みに対する次の操作（ADR-290、Opus round2 R2-1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MozcShmFollowPlan {
    /// 何もしない（エントリ前の読み・まだ判定に使える情報が無い・既に確定した状態と同じ）。
    None,
    /// エントリ後に英数側の読みを初めて観測した。呼び出し元は`mark_eisu_seen_since_entry`を呼ぶこと。
    MarkEisuSeen,
    /// 手放すべき。呼び出し元は`abandon_on_observed_follow`を呼ぶこと。
    Abandon,
}

/// mozc-readable の共有メモリ(`effective_mode`)の観測(edge-triggered・2段ラッチ)から、持続トグルを
/// 手放すべきかを計画する(ADR-290、BUG-230。Opus敵対的レビュー round1 F1/F2・round2 R2-1を踏まえた版)。
///
/// `update_tick_ms`は「共有メモリに何か書いた最後の時刻」であり「モードが変わった最後の時刻」では
/// ない——mozc-readableの書き手(`tip_state_publisher.cc`)は`key_seq`等、モード以外のフィールドの
/// 変化でも`update_tick_ms`を進める(`shared-memory.md` §3-1)。そのため「`update_tick_ms`がエントリ
/// より後」だけでは、エントリ直後の`VK_DBE_ALPHANUMERIC`自身がまだ`Hiragana`のまま`key_seq`だけ進めて
/// 書いた読みを「かなへの追随」と誤認しうる(round2 R2-1)。
///
/// このため2段ラッチにした: エントリ後に**まず英数側(`eisu == Some(true)`)の読みを実際に観測する**
/// (`MarkEisuSeen`)まで、かなの読みを追随とは認めない。英数を観測済みの状態で、エントリより後の
/// かなの読み(`eisu == Some(false)`)が来たときだけ`Abandon`を返す。共有メモリは最新値しか持たない
/// ため、英数の読みの後に来たかなの読みは、エントリ後に実際にMozcが切替えた証拠になる
/// (`update_tick_ms`自体の精度に依らない)。
///
/// `entered_at_tick_ms`が`None`(トグルが入っていない・`mark_entered_tick`を呼ばれていない経路)、
/// または読みの`update_tick_ms`がエントリの tick 以下(≦)なら常に`None`(エントリの**前**に
/// mozc-readable が書いた古い値を、入った直後に「追随した」と誤認しない)。
///
/// **belief は一切参照・変更しない**——`should_abandon_on_observed_follow`(ADR-244 D3、MS-IME 本体)と
/// 違い、この判定だけでは「観測した」ことを belief に書かない(`InputModeObserved`を構築しない)。
/// 手放すと決めたら、呼び出し元は`apply_input_mode_correction(AssumedRomaji{UserHalfWidthAlnumToggleOff},
/// InputModeApplyStrategy::UserHalfWidthAlnumToggle)`を無条件dispatchし、直後に`notify_engine_refresh()`
/// を呼ぶこと(ADR-291 D1′、BUG-231)。Mozc の`Hiragana`は awase の`ObservedKana`(JIS かな直接入力)と
/// 同義ではないため、観測を直接`ObservedKana`として書くと engine が`Inactive(NotRomajiInput)`のまま
/// 戻らない(ADR-290 D1′ F1)。旧版はBUG-222と同じ`eisu_reset_on_turn_on_while_open`→
/// `UserTurnOnEisuReset`経由だったが、このstrategyは`general.belief_v2`(既定true)下でEngineが読む
/// 候補Z(`scope_belief.rs::scope_event_of`)の変換表に無く無視されるため、旧`ImeModel`だけが
/// romaji-capableへ補正されZが英数のまま取り残され、Engineが最大数秒`Inactive(NotRomajiInput)`に
/// 固着した(BUG-231)。`UserHalfWidthAlnumToggle`は同変換表にあり、旧モデルとZの両方に届く。
#[must_use]
pub const fn plan_mozc_shm_follow(
    entered_at_tick_ms: Option<u64>,
    eisu_seen_since_entry: bool,
    eisu: Option<bool>,
    update_tick_ms: u64,
) -> MozcShmFollowPlan {
    let Some(entered_at) = entered_at_tick_ms else {
        return MozcShmFollowPlan::None;
    };
    if update_tick_ms <= entered_at {
        return MozcShmFollowPlan::None;
    }
    match eisu {
        Some(true) if !eisu_seen_since_entry => MozcShmFollowPlan::MarkEisuSeen,
        Some(false) if eisu_seen_since_entry => MozcShmFollowPlan::Abandon,
        _ => MozcShmFollowPlan::None,
    }
}

// ── 戻り待ち（ADR-245、BUG-193） ──────────────────────────────────────
//
// 窓 A で持続半角英数にしたまま別プロセスの窓 B へ移ると、離脱時の強制復元は世代の bump で
// 必ず中断し、F2 等は移動先 B に届く。ADR-245 は離脱時に IME へ何も送らず、A を覚えておいて、
// A に戻って最初の打鍵の手前で復元する。このブロックはその判断の核（純関数と小さな型）。
// 事実の収集（前面スコープ・物理の修飾キー・予測の答え等）と OS への書き込みは殻（PR 2）の仕事。

/// [`HalfWidthAlnumState::plan_exit_on_hiragana_key`] が読む打鍵と窓の事実（BUG-222）。
#[derive(Debug, Clone, Copy)]
pub struct HiraganaKeyFacts {
    pub vk: u16,
    /// 非注入・非リピートの KeyDown か。
    pub is_fresh_physical_key_down: bool,
    /// Shift/Ctrl/Alt/Win のいずれかが押されているか（`modifier_snapshot`）。
    pub modifier_held: bool,
    /// `active_ime_kind() == GoogleJapaneseInput`（Mozc 系を含む）。
    pub ime_is_gji_family: bool,
    /// 窓が実質 TSF ネイティブか（`is_effectively_tsf_native`）。
    pub window_is_tsf_native: bool,
}

/// 戻り待ちの最大件数（ADR-245 決定2）。超えたら古いものから捨てる。
pub const RETURN_PENDING_CAPACITY: usize = 4;

/// 戻り待ちの 1 件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnPendingEntry {
    /// トグルに入った窓。照合は `win32::foreground_scope()` 1 本で作った値同士（pid と hwnd の完全一致）。
    pub scope: ForegroundScope,
    /// Enter 時の IME 種別（`on_shift_up` の `uses_imc_conv_write` と同じ。真 = MS-IME 本体、偽 = GJI）。
    pub uses_imc_conv_write: bool,
    /// 積んだ時刻。寿命の判定に使う。
    pub at: TickMs,
}

/// [`HalfWidthAlnumState::clear_for_recovery`] が解いたもの（ログ・テスト用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryClear {
    /// 持続トグルが立っていたか。
    pub toggle_was_held: bool,
    /// そのトグルが言語検出（ADR-263）で入ったものか。
    pub lang_detect: bool,
    /// 捨てた戻り待ちの件数。
    pub dropped_return_pending: usize,
}

/// 戻り待ちの集合（容量 [`RETURN_PENDING_CAPACITY`]、古い順）。
#[derive(Debug, Default)]
pub struct ReturnPending {
    entries: Vec<ReturnPendingEntry>,
}

impl ReturnPending {
    /// 積む。同じスコープの古いエントリは置き換える（同じ窓が二重に待たない）。容量を超えたら古いものから
    /// 捨て、**捨てた件数**を返す（置き換えは数えない。ログは殻が出す）。
    pub fn push(&mut self, entry: ReturnPendingEntry) -> usize {
        self.entries.retain(|e| e.scope != entry.scope);
        self.entries.push(entry);
        let excess = self.entries.len().saturating_sub(RETURN_PENDING_CAPACITY);
        drop(self.entries.drain(..excess));
        excess
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// `scope` と完全一致するエントリ。pid だけが一致する別窓は対象にしない。
    #[must_use]
    pub fn find_for_scope(&self, scope: ForegroundScope) -> Option<ReturnPendingEntry> {
        self.entries.iter().find(|e| e.scope == scope).copied()
    }

    /// `scope` と完全一致するエントリを取り出す。他のエントリは保持する（別窓＝保持）。
    pub fn take_for_scope(&mut self, scope: ForegroundScope) -> Option<ReturnPendingEntry> {
        let idx = self.entries.iter().position(|e| e.scope == scope)?;
        Some(self.entries.remove(idx))
    }

    /// 寿命切れのエントリを捨て、捨てた件数を返す。
    pub fn prune_expired(&mut self, now: TickMs, max_age_ms: u64) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|e| !return_pending_expired(e.at, now, max_age_ms));
        before - self.entries.len()
    }
}

/// 戻り待ちが寿命を超えたか。`max_age_ms` は殻が `tuning::HWND_CACHE_MAX_AGE_MS` を渡す
/// （新しい時間定数は作らない、ADR-245 決定2）。ちょうど `max_age_ms` は有効。
#[must_use]
pub const fn return_pending_expired(at: TickMs, now: TickMs, max_age_ms: u64) -> bool {
    now.saturating_sub(at.0) > max_age_ms
}

/// 判断点 (a): 離脱（`ir_notify_focus_changed`）で何をするか（ADR-245 決定1・10、M-PR2-1）。
///
/// 殻の実行は「`Nothing` 以外ならトグルを下ろして belief を補正する」「`SuspendAndQueue` なら積む」の 2 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeavePlan {
    /// IME へは何も送らず、トグルを下ろして戻り待ちへ積む（belief を戻すのは従来どおり殻）。
    SuspendAndQueue,
    /// トグルを下ろして belief だけ戻す。積まない（Enter 時にスコープが取れなかった。所有者判断 2026-10-08）。
    /// `Nothing` にすると B へトグルと ObservedEisu が持ち越され B で NICOLA が止まる（round1 B-3）。
    SuspendWithoutReturn,
    /// トグルは立っていない。何もしない。
    Nothing,
}

/// [`HalfWidthAlnumState::suspend_toggle_for_return`] の結果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SuspendOutcome {
    /// `toggle_held` を下ろした。
    pub lowered: bool,
    /// 戻り待ちへ積んだ。
    pub queued: bool,
    /// 容量超過で捨てた古いエントリの件数（ログは殻が出す）。
    pub dropped_oldest: usize,
}

/// 離脱の計画。トグルが立っていれば必ず下ろす。Enter 時に有効なスコープを控えていれば戻り待ちへ積む。
#[must_use]
pub const fn plan_leave(toggle_active: bool, has_entry_scope: bool) -> LeavePlan {
    if !toggle_active {
        LeavePlan::Nothing
    } else if has_entry_scope {
        LeavePlan::SuspendAndQueue
    } else {
        LeavePlan::SuspendWithoutReturn
    }
}

/// [`KeyStagePlan::Drop`] の理由。ログ・`basis` で区別する（ADR-245 決定5 の S4-1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// 「IME モードの役割」のキー。ユーザーが選んだモードを上書きしない。
    ImeModeRole,
    /// `effective_open()` が偽（B から持ち越された偽。belief が閉なのにトグルを立て直すと辻褄が合わない）。
    /// GJI のエントリだけ（MS-IME 本体は半角英数トグル中に閉と読まれるので見ない）。
    EffectiveOpenFalse,
    /// Enter 時と照合時の IME 種別が違う。
    ImeKindMismatch,
    /// 現在の窓が `app_disabled`。
    AppDisabled,
    /// 寿命切れ。
    Expired,
}

impl DropReason {
    /// ログ・`basis` 用の固定文字列。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ImeModeRole => "IME モードの役割のキー",
            Self::EffectiveOpenFalse => "effective_open 偽(B から持ち越し)",
            Self::ImeKindMismatch => "IME 種別不一致",
            Self::AppDisabled => "app_disabled",
            Self::Expired => "寿命切れ",
        }
    }
}

/// 判断点 (b): 戻り待ちがスコープと一致した窓での、打鍵の段の結果（ADR-245 決定5、優先順位は上から）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStagePlan {
    /// 何もしない（エントリは残す）。修飾キー自身の KeyDown/KeyUp。
    Nothing,
    /// 送信なしでエントリを捨てる。
    Drop(DropReason),
    /// 注入せずにトグルを立て直し、belief を ObservedEisu にする（GJI でひらがなキーが SET と確かめられないとき）。
    RebuildToggle,
    /// 物理の修飾キーが押されている。エントリを残して次の打鍵で判断する。
    Deferred,
    /// 復元を実行する（`ExitOwnership::FromResume`）。
    Resume,
}

impl KeyStagePlan {
    /// この結果でエントリを消費する（戻り待ちから取り出す）か。`Nothing`・`Deferred` は残す。
    #[must_use]
    pub const fn consumes_entry(self) -> bool {
        matches!(self, Self::Drop(_) | Self::RebuildToggle | Self::Resume)
    }
}

/// [`plan_key_stage`] に渡す事実。殻が集める。
#[derive(Debug, Clone, Copy)]
#[expect(clippy::struct_excessive_bools)]
pub struct KeyStageFacts {
    /// 非注入・非リピートの KeyDown か。KeyUp と auto-repeat（`was_down`）は `Nothing`（S-PR2-2。B で押した
    /// 文字キーを A に戻ってから離したときの KeyUp で Resume/Drop が走らないように）。
    pub is_fresh_key_down: bool,
    /// スコープが一致した戻り待ちのエントリ。
    pub entry: ReturnPendingEntry,
    /// 打鍵の時刻。
    pub now: TickMs,
    /// 寿命（`tuning::HWND_CACHE_MAX_AGE_MS`）。
    pub max_age_ms: u64,
    /// 現在の IME 種別（`entry.uses_imc_conv_write` と同じ意味）。
    pub uses_imc_conv_write_now: bool,
    /// 修飾キー（Shift/Ctrl/Alt/Win）自身の KeyDown/KeyUp か。
    pub is_modifier_key: bool,
    /// `enrich_key_role` が IME モードの役割を付けた、または `matches_ime_set_open`/`matches_ime_off` が真のキー。
    /// 修飾キーの有無を問わない。
    pub is_ime_mode_role_key: bool,
    /// 親指キーの役割が付いたキー（`is_ime_mode_role_key` から除く）。
    pub is_thumb_key: bool,
    pub effective_open: bool,
    pub app_disabled: bool,
    /// GJI のひらがなキー（F2）が SET か。`hiragana_key_is_set` の答え（予測なしは `None`）。MS-IME 本体では見ない。
    pub hiragana_key_is_set: Option<bool>,
    /// Shift/Ctrl/Alt/Win のいずれかを物理的に押している。
    pub physical_modifier_down: bool,
}

/// 打鍵の段の判定（ADR-245 決定5）。次の優先順位で上から決める。Drop・RebuildToggle を Deferred より先に
/// 判定するのは、Ctrl+変換でひらがなに戻した A に、後から RebuildToggle や F2 を重ねないため。
///
/// 0. KeyDown でない・auto-repeat・注入 → `Nothing`（S-PR2-2）
/// 1. 修飾キー自身 → `Nothing`
/// 2. IME モードの役割のキー（親指キーを除く） → `Drop(ImeModeRole)`
/// 3. effective_open 偽(GJI のみ。MS-IME 本体は半角英数トグル中に閉と読まれるので見ない)・IME 種別不一致・
///    app_disabled・寿命切れ → `Drop(..)`
/// 4. GJI で F2 が SET と確かめられない → `RebuildToggle`（修飾キーの有無を問わない）
/// 5. 物理の修飾キー押下中 → `Deferred`
/// 6. それ以外（親指キー+文字を含む） → `Resume`
#[must_use]
pub const fn plan_key_stage(f: &KeyStageFacts) -> KeyStagePlan {
    if !f.is_fresh_key_down || f.is_modifier_key {
        return KeyStagePlan::Nothing;
    }
    if f.is_ime_mode_role_key && !f.is_thumb_key {
        return KeyStagePlan::Drop(DropReason::ImeModeRole);
    }
    // MS-IME 本体(IMC 経路)は窓ごとに IME の状態を持ち、B の閉は A に持ち越されない。しかも半角英数トグル中の
    // A 自身が閉(`imm=C`)と読まれる(CI run 39119247220: 戻った A は `imm=C/0x10`)。偽を持ち越しとみなすのは
    // TSF 系(GJI)の窓だけ。
    if !f.effective_open && !f.entry.uses_imc_conv_write {
        return KeyStagePlan::Drop(DropReason::EffectiveOpenFalse);
    }
    if f.entry.uses_imc_conv_write != f.uses_imc_conv_write_now {
        return KeyStagePlan::Drop(DropReason::ImeKindMismatch);
    }
    if f.app_disabled {
        return KeyStagePlan::Drop(DropReason::AppDisabled);
    }
    if return_pending_expired(f.entry.at, f.now, f.max_age_ms) {
        return KeyStagePlan::Drop(DropReason::Expired);
    }
    // GJI（MS-IME 本体は IMC の SET と VK_DBE_HIRAGANA の SET なので判定は不要）。
    if !f.entry.uses_imc_conv_write && !matches!(f.hiragana_key_is_set, Some(true)) {
        return KeyStagePlan::RebuildToggle;
    }
    if f.physical_modifier_down {
        return KeyStagePlan::Deferred;
    }
    KeyStagePlan::Resume
}

/// 判断点 (c) の KeyDown 側: Shift の KeyDown で単独タップの候補（ガード）を落とすか。
///
/// ADR-245 決定6 の R4-1。トグル中、または現在の前面スコープに戻り待ちがあるときは落とさない（KeyUp の
/// ExitOnTap に届かせる。エンジン OFF など `entry_context_ok` が偽の構成でも）。
/// `entry_context_ok` は `effective_open && is_japanese_ime && is_user_enabled && conv_mutation_allowed`。
#[must_use]
pub const fn shift_key_down_disarms_guard(
    toggle_active: bool,
    pending_for_scope: bool,
    entry_context_ok: bool,
) -> bool {
    if toggle_active || pending_for_scope {
        return false;
    }
    !entry_context_ok
}

/// win32k が自分で作った（キーボードの物理操作ではない）キーに立てるスキャンコードのビット
/// （`SCANCODE_SIMULATED`）。低レベルキーボードフックの `KBDLLHOOKSTRUCT::scanCode` にそのまま現れる。
pub const SCANCODE_SIMULATED: u32 = 0x200;

/// この Shift の KeyDown/KeyUp が、OS（キーボード）が挟んだ偽の Shift か（BUG-239、issue #944）。
///
/// NumLock ON で拡張の矢印キー（Ins/Del/Home/End/PgUp/PgDn も同じ）を Shift を押したまま打つと、
/// 矢印の前後に偽の Shift の Up/Down（左 Shift なら `vk 0xA0, scan 0x22A`）が挟まる。これを
/// 左 Shift の押下・解放として扱うと、矢印の KeyDown で折った単独タップの候補を偽の Down で
/// 立て直し、続く偽の Up で「左 Shift の単独タップ」と判定して半角英数トグルが入切する
/// （Shift Up と 0xF0/0xF2 を注入し、範囲選択が外れる・再変換になる）。
///
/// 偽の Shift は単独タップの候補の開始・完了・取り消しのどれにも使わない。呼び出し元
/// （`key_pipeline.rs::kp_stage_shift_conv_guard`）は、Shift のイベントでこれが真なら、
/// `note_physical_key_down`・`arm_tap`・`arm_guard`・`take_guard`/`on_shift_up` のどれも呼ばない。
#[must_use]
pub const fn is_simulated_shift_scan(scan: ScanCode) -> bool {
    scan.0 & SCANCODE_SIMULATED != 0
}

#[cfg(test)]
mod tests {
    use super::{plan_half_width_alnum_action as plan, HalfWidthAlnumAction, ShiftKeyUpKind};

    #[test]
    fn freezes_conv_observation_is_guard_or_toggle() {
        let mut s = super::HalfWidthAlnumState::default();
        assert!(!s.freezes_conv_observation());
        s.arm_guard();
        assert!(s.freezes_conv_observation());
        s.disarm_guard();
        assert!(!s.freezes_conv_observation());
        s.toggle_held = true;
        assert!(s.freezes_conv_observation());
    }

    #[test]
    fn entry_only_on_inactive_left_shift_tap() {
        assert_eq!(
            plan(ShiftKeyUpKind::LeftTap, false, true),
            HalfWidthAlnumAction::Enter
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightTap, false, true),
            HalfWidthAlnumAction::None
        );
        assert_eq!(
            plan(ShiftKeyUpKind::LeftChord, false, true),
            HalfWidthAlnumAction::None
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightChord, false, true),
            HalfWidthAlnumAction::None
        );
    }

    #[test]
    fn active_toggle_taps_exit_but_chords_persist_symmetrically() {
        // 2回目の左Shiftタップ・右Shift単独タップ（緊急解除）は exit。
        assert_eq!(
            plan(ShiftKeyUpKind::LeftTap, true, true),
            HalfWidthAlnumAction::Exit
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightTap, true, true),
            HalfWidthAlnumAction::Exit
        );
        // 左右どちらのチョード（Shift+文字キーで大文字を打つ用途）も
        // exit しない — トグル中に Shift を離しただけで持続モードから
        // 抜けてしまう不具合の修正（実機報告、左右対称）。
        assert_eq!(
            plan(ShiftKeyUpKind::LeftChord, true, true),
            HalfWidthAlnumAction::None
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightChord, true, true),
            HalfWidthAlnumAction::None
        );
    }

    #[test]
    fn unsupported_entry_blocks_enter_but_never_blocks_tap_exit() {
        // entry_supported=false は新規 entry を止めるだけで、既に active な
        // トグルからの脱出（緊急解除）はブロックしない — entry 後に IME種別
        // 変化・kill switch・belief 変化等で entry_supported が false に
        // 転じても、ユーザーは必ずかなへ戻れる。
        assert_eq!(
            plan(ShiftKeyUpKind::LeftTap, false, false),
            HalfWidthAlnumAction::None
        );
        assert_eq!(
            plan(ShiftKeyUpKind::LeftTap, true, false),
            HalfWidthAlnumAction::Exit
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightTap, true, false),
            HalfWidthAlnumAction::Exit
        );
        // チョードは entry_supported の値に関わらず常に None（exitしない
        // という結論自体は entry 可否の設定と無関係）。
        assert_eq!(
            plan(ShiftKeyUpKind::LeftChord, true, false),
            HalfWidthAlnumAction::None
        );
        assert_eq!(
            plan(ShiftKeyUpKind::RightChord, true, false),
            HalfWidthAlnumAction::None
        );
    }

    // ── `HalfWidthAlnumState` の遷移テーブルテスト（§9） ──────────────

    use super::{
        ExitOwnership, HalfWidthAlnumEffect as Effect, HalfWidthAlnumState,
        HalfWidthAlnumTogglePolicy, ShiftSide,
    };

    /// 左右対称性: `LeftTap`/`LeftChord`/`RightTap`/`RightChord` の4パターンを
    /// トグルON/OFF双方で確認する。トグルOFF側は既存
    /// `entry_only_on_inactive_left_shift_tap` と同じ非対称（`RightTap` は
    /// 緊急解除専用でEnterしない）を state 経由でも保つことを固定する。
    #[test]
    fn on_shift_up_left_right_symmetry_across_toggle_states() {
        // トグル非アクティブ側。
        for (side, arm, expect) in [
            (ShiftSide::Left, true, Effect::EnterViaImcWrite), // LeftTap
            (ShiftSide::Left, false, Effect::Nothing),         // LeftChord
            (ShiftSide::Right, true, Effect::Nothing), // RightTap（緊急解除は非アクティブ時は無効）
            (ShiftSide::Right, false, Effect::Nothing), // RightChord
        ] {
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(HalfWidthAlnumTogglePolicy::All);
            if arm {
                state.arm_tap(side);
            }
            let effect = state.on_shift_up(side, true, true, false);
            assert_eq!(effect, expect, "toggle inactive: side={side:?} arm={arm}");
        }

        // トグルアクティブ側: Tapはexit、Chordは何もしない（左右対称）。
        for (side, arm, expect) in [
            (
                ShiftSide::Left,
                true,
                Effect::ExitRestoreKana {
                    ownership: ExitOwnership::FromToggle,
                },
            ), // LeftTap
            (ShiftSide::Left, false, Effect::Nothing), // LeftChord
            (
                ShiftSide::Right,
                true,
                Effect::ExitRestoreKana {
                    ownership: ExitOwnership::FromToggle,
                },
            ), // RightTap（緊急解除）
            (ShiftSide::Right, false, Effect::Nothing), // RightChord
        ] {
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(HalfWidthAlnumTogglePolicy::All);
            state.commit_enter_imc(scope(1, 1));
            if arm {
                state.arm_tap(side);
            }
            let effect = state.on_shift_up(side, true, true, false);
            assert_eq!(effect, expect, "toggle active: side={side:?} arm={arm}");
        }
    }

    /// 左右非対称の再発防止テスト（BUG-25追補11型）: `note_physical_key_down`
    /// は反対側の候補**だけ**を折り、自分自身の候補は生き残る。
    /// `take_shift_up_kind_disarming_both` は呼んだ側に関わらず**必ず両方**を
    /// disarmする。
    ///
    /// m2（Opus敵対的レビュー指摘）: 旧実装は `arm_tap(Right)` を
    /// `note_physical_key_down(VK_RSHIFT)` の**後**に呼んでいたため、
    /// `note_physical_key_down` を「無条件に両方false」へ変異させても
    /// このテストは通ってしまっていた（ミューテーション耐性ゼロ）。
    /// `arm_tap` を検証対象の呼び出しより**前**に置き、直後に
    /// `take_shift_up_kind_disarming_both` で確認する順序に組み替える。
    #[test]
    fn note_physical_key_down_folds_only_the_opposite_side_bug25_addendum11() {
        // ケース1: VK_RSHIFT の物理KeyDownは左候補を折る（`vk != VK_LSHIFT`）。
        {
            let mut state = HalfWidthAlnumState::default();
            state.arm_tap(ShiftSide::Left);
            state.note_physical_key_down(crate::vk::VK_RSHIFT);
            assert_eq!(
                state.take_shift_up_kind_disarming_both(ShiftSide::Left),
                ShiftKeyUpKind::LeftChord,
                "note_physical_key_down(VK_RSHIFT) は左候補を折るはずなので、\
                 左Shiftのkeyupはチョード扱いになるべき"
            );
        }
        // ケース2: VK_RSHIFT 自身の物理KeyDownは右候補を折らない
        // （`vk != VK_RSHIFT` が false になるため）。arm_tap を
        // note_physical_key_down より前に置くことで、「無条件に両方false」
        // という変異にもこのテストが反応する（変異があればここが
        // RightChordになり失敗する）。
        {
            let mut state = HalfWidthAlnumState::default();
            state.arm_tap(ShiftSide::Right);
            state.note_physical_key_down(crate::vk::VK_RSHIFT);
            assert_eq!(
                state.take_shift_up_kind_disarming_both(ShiftSide::Right),
                ShiftKeyUpKind::RightTap,
                "note_physical_key_down(VK_RSHIFT) は右候補（自分自身の\
                 KeyDown）を折ってはならない"
            );
        }
        // ケース3（新規）: 対称に、VK_LSHIFT 自身の物理KeyDownは左候補を
        // 折らない。
        {
            let mut state = HalfWidthAlnumState::default();
            state.arm_tap(ShiftSide::Left);
            state.note_physical_key_down(crate::vk::VK_LSHIFT);
            assert_eq!(
                state.take_shift_up_kind_disarming_both(ShiftSide::Left),
                ShiftKeyUpKind::LeftTap,
                "note_physical_key_down(VK_LSHIFT) は左候補（自分自身の\
                 KeyDown）を折ってはならない"
            );
        }
        // ケース4: take_shift_up_kind_disarming_both は呼んだ側に関係なく
        // 必ず両方をdisarmする（左を取った直後に右を取るとチョード扱いに
        // なる——`side` だけ disarm する実装に変えると `RightTap` になって
        // しまい退行を検知できなくなる）。
        {
            let mut state = HalfWidthAlnumState::default();
            state.arm_tap(ShiftSide::Left);
            state.arm_tap(ShiftSide::Right);
            let _ = state.take_shift_up_kind_disarming_both(ShiftSide::Left);
            assert_eq!(
                state.take_shift_up_kind_disarming_both(ShiftSide::Right),
                ShiftKeyUpKind::RightChord,
                "take_shift_up_kind_disarming_both は呼んだ側に関係なく\
                 両方をdisarmするべき（直前のLeft呼び出しで既にdisarm済み\
                 のはず）"
            );
        }
    }

    /// GJI失敗時の巻き戻し: `begin_restore_kana` → `rearm_after_failed_gji_exit`
    /// → 次の `begin_restore_kana` が再び `true`（直前active）を返すこと。
    #[test]
    fn failed_gji_exit_rearms_toggle_for_retry() {
        let mut state = HalfWidthAlnumState::default();
        state.commit_enter_gji(scope(1, 1));
        assert!(state.is_toggle_active());

        assert!(
            state.begin_restore_kana(),
            "commit_enter_gji 直後の begin_restore_kana は直前activeとしてtrueを返すべき"
        );
        assert!(!state.is_toggle_active());

        state.rearm_after_failed_gji_exit(TickMs(500));
        assert!(
            state.is_toggle_active(),
            "GJI SendInput見送り後は再試行に備えてtoggle_heldをtrueへ戻すべき"
        );
        assert_eq!(
            state.entered_at_tick_ms(),
            Some(500),
            "ADR-290(R2-3): 巻き戻しも新しいエントリ点として記録し、mozc-shmの観測ベースの手放しの対象にすること"
        );
        assert!(
            state.begin_restore_kana(),
            "巻き戻し後の再試行でも begin_restore_kana は直前activeとしてtrueを返すべき"
        );
    }

    /// Enter Effectの真理値表: `entry_policy`(`Off`/`MsImeOnly`/`All`) ×
    /// `uses_imc_conv_write`(true/false) × `toggle_held`(true/false) ×
    /// `entry_ime_ok`(true/false) × `ShiftKeyUpKind`4種の全組み合わせで
    /// `on_shift_up` の戻り値が `plan_half_width_alnum_action` + policy 判定
    /// から導出される期待値と一致することを確認する。
    ///
    /// m3（Opus敵対的レビュー指摘）: 旧実装は `entry_ime_ok` を常に `true`
    /// 固定していたため、`on_shift_up` 内の
    /// `policy_allows_entry && entry_ime_ok` の `&&` を `||` へ変異させても
    /// 全パターンが通ってしまっていた（ミューテーション耐性ゼロ）。
    /// `entry_ime_ok` を5軸目としてtrue/false両方回し、期待値側の
    /// `toggle_entry_supported` 計算にも同じ `&&` を反映する。
    #[test]
    fn enter_effect_truth_table_across_policy_ime_and_toggle_state() {
        for policy in [
            HalfWidthAlnumTogglePolicy::Off,
            HalfWidthAlnumTogglePolicy::MsImeOnly,
            HalfWidthAlnumTogglePolicy::All,
        ] {
            for uses_imc in [true, false] {
                for toggle_active in [true, false] {
                    for entry_ime_ok in [true, false] {
                        for kind in [
                            ShiftKeyUpKind::LeftTap,
                            ShiftKeyUpKind::LeftChord,
                            ShiftKeyUpKind::RightTap,
                            ShiftKeyUpKind::RightChord,
                        ] {
                            let side = match kind {
                                ShiftKeyUpKind::LeftTap | ShiftKeyUpKind::LeftChord => {
                                    ShiftSide::Left
                                }
                                ShiftKeyUpKind::RightTap | ShiftKeyUpKind::RightChord => {
                                    ShiftSide::Right
                                }
                            };
                            let mut state = HalfWidthAlnumState::default();
                            state.set_policy(policy);
                            if toggle_active {
                                state.commit_enter_imc(scope(1, 1));
                            }
                            if matches!(kind, ShiftKeyUpKind::LeftTap | ShiftKeyUpKind::RightTap) {
                                state.arm_tap(side);
                            }

                            let effect = state.on_shift_up(side, entry_ime_ok, uses_imc, false);

                            let policy_allows_entry = match policy {
                                HalfWidthAlnumTogglePolicy::Off => false,
                                HalfWidthAlnumTogglePolicy::MsImeOnly => uses_imc,
                                HalfWidthAlnumTogglePolicy::All => true,
                            };
                            let toggle_entry_supported = policy_allows_entry && entry_ime_ok;
                            let action = plan(kind, toggle_active, toggle_entry_supported);
                            let expected = match action {
                                HalfWidthAlnumAction::None => Effect::Nothing,
                                HalfWidthAlnumAction::Enter => {
                                    if uses_imc {
                                        Effect::EnterViaImcWrite
                                    } else {
                                        Effect::EnterViaGjiSendInput
                                    }
                                }
                                HalfWidthAlnumAction::Exit => Effect::ExitRestoreKana {
                                    ownership: ExitOwnership::FromToggle,
                                },
                            };
                            assert_eq!(
                                effect, expected,
                                "policy={policy:?} uses_imc={uses_imc} \
                                 toggle_active={toggle_active} \
                                 entry_ime_ok={entry_ime_ok} kind={kind:?}"
                            );
                        }
                    }
                }
            }
        }

        // MsImeOnly + GJI環境: Enter系Effectは絶対に出ない
        // （policy=MsImeOnlyの存在意義そのもの）。
        for kind in [ShiftKeyUpKind::LeftTap, ShiftKeyUpKind::RightTap] {
            let side = if matches!(kind, ShiftKeyUpKind::LeftTap) {
                ShiftSide::Left
            } else {
                ShiftSide::Right
            };
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(HalfWidthAlnumTogglePolicy::MsImeOnly);
            state.arm_tap(side);
            let effect = state.on_shift_up(side, true, false, false); // uses_imc=false = GJI
            assert_ne!(
                effect,
                Effect::EnterViaGjiSendInput,
                "MsImeOnly policy下でGJI環境のEnterが発火してはならない (kind={kind:?})"
            );
            assert_ne!(effect, Effect::EnterViaImcWrite);
        }

        // toggle_held=true からの Exit は policy に関わらず必ず出る
        // （緊急解除はkill switchの対象外）。
        for policy in [
            HalfWidthAlnumTogglePolicy::Off,
            HalfWidthAlnumTogglePolicy::MsImeOnly,
            HalfWidthAlnumTogglePolicy::All,
        ] {
            for uses_imc in [true, false] {
                let mut state = HalfWidthAlnumState::default();
                state.set_policy(policy);
                state.commit_enter_imc(scope(1, 1));
                state.arm_tap(ShiftSide::Left);
                let effect = state.on_shift_up(ShiftSide::Left, true, uses_imc, false);
                assert_eq!(
                    effect,
                    Effect::ExitRestoreKana {
                        ownership: ExitOwnership::FromToggle,
                    },
                    "policy={policy:?} uses_imc={uses_imc}: トグルON中の緊急解除は \
                     policyに関係なく発火するべき"
                );
            }
        }
    }

    /// ADR-244 D3: 手放すのは MS-IME 本体 × NATIVE の読み(eisu=Some(false)) × 追随後に belief が英数でないときだけ。
    #[test]
    fn abandon_only_for_ms_ime_native_read_that_took_effect() {
        use super::should_abandon_on_observed_follow as f;
        use crate::state::ime_kind::ImeKindId::{Gji, MsIme};
        assert!(f(MsIme, Some(false), true));
        // 予測の fence に追随を捨てられ、belief が英数のまま残ったときは手放さない（belief は英数・トグルは無し、を作らない）。
        assert!(!f(MsIme, Some(false), false));
        // 英数の読み・追随なしでは手放さない(全角英数 conv=0x18 は eisu=Some(true) のまま)。
        assert!(!f(MsIme, Some(true), true));
        assert!(!f(MsIme, None, true));
        // GJI は従来どおり手放さない。
        assert!(!f(Gji, Some(false), true));
        assert!(!f(Gji, Some(true), true));
        assert!(!f(Gji, None, true));
    }

    /// ADR-290(BUG-230、Opusレビュー後のF2修正): mozc-shmの観測は、エントリの tick より後に書かれた
    /// 読みだけを「このトグル区間中の観測」として認める。エントリ**以前**の古い`hiragana`(decide_use の
    /// Held/lost-write fallback を経由して受け入れられたものを含む)で即座に手放す誤判定を防ぐ。
    #[test]
    fn mozc_shm_kana_follow_requires_an_eisu_read_after_entry_before_abandoning() {
        use super::{
            plan_mozc_shm_follow as f,
            MozcShmFollowPlan::{Abandon, MarkEisuSeen, None as NoPlan},
        };
        // エントリ(tick=1000)より前のupdate_tick_ms(=900、エントリ前からshmに残っていた古いhiragana)
        // では、かな読みでも何もしない(round1 F2)。
        assert_eq!(f(Some(1000), false, Some(false), 900), NoPlan);
        // エントリと同時刻(境界)もまだ「後」ではないので何もしない。
        assert_eq!(f(Some(1000), false, Some(false), 1000), NoPlan);
        // round2 R2-1の反例: エントリより後のかな読みが来ても、英数の読みをまだ観測していなければ
        // (eisu_seen_since_entry=false)手放さない——これがエントリ直後のVK_DBE_ALPHANUMERIC自身の
        // key_seq書き込み(モードはまだHiraganaのまま)を「追随した」と誤認する経路(R2-1)。
        assert_eq!(f(Some(1000), false, Some(false), 1001), NoPlan);
        // エントリより後の英数の読みは、ラッチを立てる計画を返す(まだ手放さない)。
        assert_eq!(f(Some(1000), false, Some(true), 1001), MarkEisuSeen);
        // 既にラッチが立っていれば、英数の読みは何もしない(既に観測済み)。
        assert_eq!(f(Some(1000), true, Some(true), 1001), NoPlan);
        // ラッチが立った後(eisu_seen_since_entry=true)のかな読みで、ようやく手放す。
        assert_eq!(f(Some(1000), true, Some(false), 1002), Abandon);
        // 判定不能(None、Direct等)では、ラッチの有無に関わらず何もしない。
        assert_eq!(f(Some(1000), true, None, 2000), NoPlan);
        assert_eq!(f(Some(1000), false, None, 2000), NoPlan);
        // エントリ自体が記録されていない(None、トグル非アクティブ・rebuild前等)では常に何もしない
        // (分からないときは手放さない、フェイルセーフ)。
        assert_eq!(f(None, true, Some(false), 2000), NoPlan);
    }

    /// `commit_enter_imc`/`commit_enter_gji`の直後に`mark_entered_tick`を呼ぶ使い方と、
    /// `begin_restore_kana`/`abandon_on_observed_follow`でのクリア、2段ラッチの出入りを固定する。
    #[test]
    fn entered_at_tick_ms_and_eisu_latch_are_set_on_entry_and_cleared_on_exit_or_abandon() {
        use super::HalfWidthAlnumState;

        let mut st = HalfWidthAlnumState::default();
        assert_eq!(st.entered_at_tick_ms(), None, "初期状態はNone");
        assert!(!st.eisu_seen_since_entry(), "初期状態は未観測");

        st.commit_enter_imc(scope(1, 1));
        assert_eq!(
            st.entered_at_tick_ms(),
            None,
            "commit_enter_imc単独ではまだentered_at_tick_msを立てない(呼び出し元が別途mark_entered_tickを呼ぶ)"
        );
        st.mark_entered_tick(TickMs(1000));
        assert_eq!(st.entered_at_tick_ms(), Some(1000));
        assert!(!st.eisu_seen_since_entry());

        st.mark_eisu_seen_since_entry();
        assert!(st.eisu_seen_since_entry());

        assert!(st.begin_restore_kana());
        assert_eq!(
            st.entered_at_tick_ms(),
            None,
            "begin_restore_kanaでクリアすること(entered_inと対)"
        );
        assert!(
            !st.eisu_seen_since_entry(),
            "begin_restore_kanaでラッチもクリアすること"
        );

        st.commit_enter_gji(scope(1, 1));
        st.mark_entered_tick(TickMs(2000));
        assert_eq!(st.entered_at_tick_ms(), Some(2000));
        st.mark_eisu_seen_since_entry();
        assert!(st.abandon_on_observed_follow());
        assert_eq!(
            st.entered_at_tick_ms(),
            None,
            "abandon_on_observed_followでクリアすること(entered_inと対)"
        );
        assert!(
            !st.eisu_seen_since_entry(),
            "abandon_on_observed_followでラッチもクリアすること"
        );

        // 新しいエントリ(mark_entered_tick)は、前回のラッチを引き継がず未観測へ戻す。
        st.commit_enter_imc(scope(1, 1));
        st.mark_entered_tick(TickMs(3000));
        assert!(
            !st.eisu_seen_since_entry(),
            "新しいエントリのたびにラッチを未観測へ戻すこと"
        );
    }

    /// ADR-244 D3: 手放しは OS 書き込みを伴わず、直前の toggle_held を返す。手放した後の復元(begin_restore_kana)は不要。
    #[test]
    fn abandon_on_observed_follow_clears_toggle_without_a_restore_request() {
        use super::HalfWidthAlnumState;
        let mut st = HalfWidthAlnumState::default();
        st.commit_enter_imc(scope(1, 1));
        assert!(st.is_toggle_active());
        assert!(st.abandon_on_observed_follow());
        assert!(!st.is_toggle_active());
        // 二重呼び出しは何も起こさず、復元の取りこぼしも誤って立てることもない。
        assert!(!st.abandon_on_observed_follow());
        assert!(!st.begin_restore_kana());
    }

    // ── ADR-245: 戻り待ち・離脱/打鍵の段/Shift KeyUp の判断 ──────────────

    use super::{
        exit_owns_write, plan_key_stage, plan_leave, return_pending_expired,
        shift_key_down_disarms_guard, DropReason, HalfWidthAlnumEffect, HiraganaKeyFacts,
        KeyStageFacts, KeyStagePlan, LeavePlan, ReturnPending, ReturnPendingEntry, SuspendOutcome,
        RETURN_PENDING_CAPACITY,
    };
    use crate::state::foreground_scope::ForegroundScope;
    use crate::state::TickMs;

    const MAX_AGE: u64 = 3_600_000;

    const fn scope(pid: u32, hwnd: isize) -> ForegroundScope {
        ForegroundScope { pid, hwnd }
    }

    const fn entry(pid: u32, hwnd: isize, uses_imc: bool, at: u64) -> ReturnPendingEntry {
        ReturnPendingEntry {
            scope: scope(pid, hwnd),
            uses_imc_conv_write: uses_imc,
            at: TickMs(at),
        }
    }

    /// 既定は「MS-IME 本体、開、通常の文字キー、修飾キーなし、寿命内」= `Resume` になる事実。
    const fn facts() -> KeyStageFacts {
        KeyStageFacts {
            entry: entry(10, 0x100, true, 1_000),
            now: TickMs(2_000),
            max_age_ms: MAX_AGE,
            uses_imc_conv_write_now: true,
            is_fresh_key_down: true,
            is_modifier_key: false,
            is_ime_mode_role_key: false,
            is_thumb_key: false,
            effective_open: true,
            app_disabled: false,
            hiragana_key_is_set: None,
            physical_modifier_down: false,
        }
    }

    /// GJI（`uses_imc_conv_write == false`）版の既定事実。F2 は SET と確かめられている。
    const fn gji_facts() -> KeyStageFacts {
        KeyStageFacts {
            entry: entry(10, 0x100, false, 1_000),
            uses_imc_conv_write_now: false,
            hiragana_key_is_set: Some(true),
            ..facts()
        }
    }

    /// ADR-245 決定4・検証 B-1: `FromResume` は `begin_restore_kana` の旧値（偽）に関わらず OS 書き込みを持つ。
    #[test]
    fn exit_owns_write_from_resume_ignores_the_old_toggle_value() {
        assert!(exit_owns_write(ExitOwnership::FromResume, false));
        assert!(exit_owns_write(ExitOwnership::FromResume, true));
        assert!(exit_owns_write(ExitOwnership::FromToggle, true));
        assert!(!exit_owns_write(ExitOwnership::FromToggle, false));
    }

    /// 決定6: 戻り待ちがあるとき、`toggle_held` が偽でも単独タップは Exit（`FromResume`）になる。
    #[test]
    fn on_shift_up_with_pending_for_scope_exits_from_resume() {
        for side in [ShiftSide::Left, ShiftSide::Right] {
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(HalfWidthAlnumTogglePolicy::All);
            state.arm_tap(side);
            assert_eq!(
                state.on_shift_up(side, true, true, true),
                Effect::ExitRestoreKana {
                    ownership: ExitOwnership::FromResume
                },
                "side={side:?}: 戻り待ちあり + toggle_held 偽 = FromResume"
            );
        }
    }

    /// 決定6: エンジン OFF など `entry_ime_ok` が偽・policy が Off でも、戻り待ちからの Exit は止まらない
    /// （緊急解除と同じく entry 条件の対象外）。
    #[test]
    fn on_shift_up_pending_exit_ignores_entry_conditions() {
        for policy in [
            HalfWidthAlnumTogglePolicy::Off,
            HalfWidthAlnumTogglePolicy::MsImeOnly,
            HalfWidthAlnumTogglePolicy::All,
        ] {
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(policy);
            state.arm_tap(ShiftSide::Left);
            assert_eq!(
                state.on_shift_up(ShiftSide::Left, false, false, true),
                Effect::ExitRestoreKana {
                    ownership: ExitOwnership::FromResume
                },
                "policy={policy:?}"
            );
        }
    }

    /// 決定6: 戻り待ちがあってもチョード（Shift+文字）は Exit しない。
    #[test]
    fn on_shift_up_with_pending_chord_does_nothing() {
        for side in [ShiftSide::Left, ShiftSide::Right] {
            let mut state = HalfWidthAlnumState::default();
            state.set_policy(HalfWidthAlnumTogglePolicy::All);
            // arm しない = チョード。
            assert_eq!(state.on_shift_up(side, true, true, true), Effect::Nothing);
        }
    }

    /// `toggle_held` が真なら `pending_for_scope` に関わらず従来どおり `FromToggle`、どちらも偽なら従来どおり Enter。
    #[test]
    fn on_shift_up_without_pending_keeps_existing_ownership_and_enter() {
        let mut state = HalfWidthAlnumState::default();
        state.set_policy(HalfWidthAlnumTogglePolicy::All);
        state.commit_enter_imc(scope(1, 1));
        state.arm_tap(ShiftSide::Left);
        assert_eq!(
            state.on_shift_up(ShiftSide::Left, true, true, false),
            Effect::ExitRestoreKana {
                ownership: ExitOwnership::FromToggle
            }
        );
        let mut state = HalfWidthAlnumState::default();
        state.set_policy(HalfWidthAlnumTogglePolicy::All);
        state.arm_tap(ShiftSide::Left);
        assert_eq!(
            state.on_shift_up(ShiftSide::Left, true, true, false),
            Effect::EnterViaImcWrite
        );
    }

    /// 決定6 の R4-1: トグル中・戻り待ちあり（エンジン OFF 等で文脈が偽でも）はガードを落とさない。
    #[test]
    fn shift_key_down_keeps_guard_for_toggle_or_pending_even_with_engine_off() {
        // 通常: 文脈が偽なら落とす、真なら落とさない。
        assert!(shift_key_down_disarms_guard(false, false, false));
        assert!(!shift_key_down_disarms_guard(false, false, true));
        // トグル中・戻り待ちあり: 文脈が偽でも落とさない。
        assert!(!shift_key_down_disarms_guard(true, false, false));
        assert!(!shift_key_down_disarms_guard(false, true, false));
        assert!(!shift_key_down_disarms_guard(false, true, true));
    }

    #[test]
    fn return_pending_expired_boundary() {
        assert!(!return_pending_expired(TickMs(100), TickMs(100), 50));
        assert!(!return_pending_expired(TickMs(100), TickMs(150), 50));
        assert!(return_pending_expired(TickMs(100), TickMs(151), 50));
        // now が at より前（時計の巻き戻り）でも飽和して期限切れにしない。
        assert!(!return_pending_expired(TickMs(100), TickMs(50), 0));
    }

    /// 離脱: トグル中なら必ず下ろす。控えがあれば積む、無ければ積まずに下ろす（M-PR2-1）。
    #[test]
    fn plan_leave_has_three_variants() {
        assert_eq!(plan_leave(true, true), LeavePlan::SuspendAndQueue);
        assert_eq!(plan_leave(true, false), LeavePlan::SuspendWithoutReturn);
        assert_eq!(plan_leave(false, true), LeavePlan::Nothing);
        assert_eq!(plan_leave(false, false), LeavePlan::Nothing);
    }

    /// 状態経由の計画: Enter 時に有効なスコープを控えたら SuspendAndQueue、無効スコープなら SuspendWithoutReturn。
    #[test]
    fn state_plan_leave_reads_the_entered_scope() {
        let mut state = HalfWidthAlnumState::default();
        assert_eq!(state.plan_leave(), LeavePlan::Nothing);
        state.commit_enter_imc(scope(10, 0x100));
        assert_eq!(state.plan_leave(), LeavePlan::SuspendAndQueue);
        let mut no_scope = HalfWidthAlnumState::default();
        no_scope.commit_enter_gji(ForegroundScope::INVALID);
        assert_eq!(no_scope.plan_leave(), LeavePlan::SuspendWithoutReturn);
        // pid 0・hwnd 0 の無効スコープも控えない。
        let mut half = HalfWidthAlnumState::default();
        half.commit_enter_imc(scope(0, 2));
        assert_eq!(half.plan_leave(), LeavePlan::SuspendWithoutReturn);
    }

    /// ADR-294: 回復キーの内側の回復は、トグル・言語検出の由来・戻り待ちを全部解く（報告 01M5ZZY7 型: トグル中のリセット）。
    #[test]
    fn clear_for_recovery_releases_toggle_lang_detect_and_return_pending() {
        let mut state = HalfWidthAlnumState::default();
        // 窓 A で入って離れ（戻り待ち）、窓 B で言語検出が入った。
        state.commit_enter_imc(scope(10, 0x100));
        let _ = state.suspend_toggle_for_return(TickMs(5));
        state.commit_enter_gji(scope(11, 0x200));
        state.mark_entered_by_lang_detect();
        state.mark_entered_tick(TickMs(9));
        assert!(state.is_toggle_active() && state.has_return_pending());
        let cleared = state.clear_for_recovery();
        assert_eq!(
            cleared,
            super::RecoveryClear {
                toggle_was_held: true,
                lang_detect: true,
                dropped_return_pending: 1,
            }
        );
        assert!(!state.is_toggle_active());
        assert!(!state.is_entered_by_lang_detect());
        assert!(!state.has_return_pending());
        assert_eq!(state.entered_at_tick_ms(), None);
        assert_eq!(state.plan_leave(), LeavePlan::Nothing, "控えも消える");
        // 冪等: 2 回目は何も解かない。
        assert_eq!(
            state.clear_for_recovery(),
            super::RecoveryClear {
                toggle_was_held: false,
                lang_detect: false,
                dropped_return_pending: 0,
            }
        );
    }

    /// 離脱=SuspendAndQueue: toggle_held が下りて Enter 時の控えが戻り待ちへ積まれる（状態遷移のみ。IME へは何も送らない）。
    #[test]
    fn suspend_lowers_toggle_and_queues_the_entered_scope() {
        let mut state = HalfWidthAlnumState::default();
        state.commit_enter_imc(scope(10, 0x100));
        assert!(!state.has_return_pending());
        assert_eq!(
            state.suspend_toggle_for_return(TickMs(5)),
            SuspendOutcome {
                lowered: true,
                queued: true,
                dropped_oldest: 0
            }
        );
        assert!(!state.is_toggle_active());
        assert!(state.has_return_pending());
        assert_eq!(
            state.find_return_pending(scope(10, 0x100)),
            Some(entry(10, 0x100, true, 5))
        );
        // 控えは消費される（二度目の離脱では何も起こらない）。
        assert_eq!(state.plan_leave(), LeavePlan::Nothing);
        // トグルが立っていなければ何も積まない。
        let mut idle = HalfWidthAlnumState::default();
        assert_eq!(
            idle.suspend_toggle_for_return(TickMs(5)),
            SuspendOutcome::default()
        );
        assert!(!idle.has_return_pending());
    }

    /// M-PR2-1: トグル中 + 控え無し → SuspendWithoutReturn（`toggle_held` は下り、戻り待ちは空）。
    #[test]
    fn suspend_without_entered_scope_lowers_toggle_but_queues_nothing() {
        let mut state = HalfWidthAlnumState::default();
        state.commit_enter_gji(ForegroundScope::INVALID);
        assert_eq!(state.plan_leave(), LeavePlan::SuspendWithoutReturn);
        assert_eq!(
            state.suspend_toggle_for_return(TickMs(5)),
            SuspendOutcome {
                lowered: true,
                queued: false,
                dropped_oldest: 0
            }
        );
        assert!(!state.is_toggle_active());
        assert!(!state.has_return_pending());
    }

    /// S-PR2-1: 控えのクリア条件。begin_restore_kana・abandon_on_observed_follow はクリアし、
    /// rearm_after_failed_gji_exit はクリアしない（そもそも触らない）。
    #[test]
    fn entered_scope_is_cleared_by_exit_paths() {
        let mut a = HalfWidthAlnumState::default();
        a.commit_enter_imc(scope(1, 1));
        a.begin_restore_kana();
        assert_eq!(a.plan_leave(), LeavePlan::Nothing);
        let mut b = HalfWidthAlnumState::default();
        b.commit_enter_imc(scope(1, 1));
        b.abandon_on_observed_follow();
        b.rearm_after_failed_gji_exit(TickMs(1));
        assert_eq!(
            b.plan_leave(),
            LeavePlan::SuspendWithoutReturn,
            "rearm は控えを復元しない（控えはクリア済み）"
        );
        // rearm は控えがあれば触らない。
        let mut c = HalfWidthAlnumState::default();
        c.commit_enter_gji(scope(1, 1));
        c.rearm_after_failed_gji_exit(TickMs(1));
        assert_eq!(c.plan_leave(), LeavePlan::SuspendAndQueue);
    }

    /// S-PR2-3: RebuildToggle の状態操作。toggle_held を立て、控えをエントリから戻す（次の離脱で再び積める）。
    /// `commit_enter_gji` を呼ばないことは、控えの値がエントリ由来であることで固定する。
    #[test]
    fn rebuild_toggle_restores_toggle_and_entered_scope_from_the_entry() {
        let mut state = HalfWidthAlnumState::default();
        state.commit_enter_gji(scope(10, 0x100));
        state.suspend_toggle_for_return(TickMs(1));
        let taken = state
            .take_return_pending(scope(10, 0x100))
            .expect("積んだエントリ");
        assert!(!state.is_toggle_active());
        state.rebuild_toggle_from_entry(taken, TickMs(5));
        assert!(state.is_toggle_active());
        assert_eq!(
            state.entered_at_tick_ms(),
            Some(5),
            "ADR-290(R2-3): 立て直しも新しいエントリ点として記録すること"
        );
        assert_eq!(state.plan_leave(), LeavePlan::SuspendAndQueue);
        // 再び離脱すると同じスコープ・同じ IME 種別で積み直される。
        state.suspend_toggle_for_return(TickMs(9));
        assert_eq!(
            state.find_return_pending(scope(10, 0x100)),
            Some(entry(10, 0x100, false, 9))
        );
    }

    /// 打鍵の段は KeyDown（非注入・非リピート）だけで評価する。ほかは何があっても Nothing（S-PR2-2）。
    #[test]
    fn key_stage_non_fresh_key_down_is_nothing() {
        let f = KeyStageFacts {
            is_fresh_key_down: false,
            effective_open: false,
            is_ime_mode_role_key: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Nothing);
    }

    /// 戻り+文字キー: 一致したエントリを取り出すと消える（INV-B の「1 回」）。別窓のエントリは保持する。
    #[test]
    fn take_returns_the_matching_entry_once_and_keeps_other_windows() {
        let mut state = HalfWidthAlnumState::default();
        for (pid, hwnd) in [(10, 0x100), (20, 0x200)] {
            state.commit_enter_gji(scope(pid, hwnd));
            state.suspend_toggle_for_return(TickMs(1));
        }
        // 別窓（C）では取り出せず、どちらも保持。
        assert_eq!(state.take_return_pending(scope(30, 0x300)), None);
        assert!(state.has_return_pending());
        // A に戻る。
        assert_eq!(
            state.take_return_pending(scope(10, 0x100)),
            Some(entry(10, 0x100, false, 1))
        );
        assert_eq!(
            state.take_return_pending(scope(10, 0x100)),
            None,
            "二重に取れない"
        );
        // B の分は残る。
        assert_eq!(
            state.find_return_pending(scope(20, 0x200)),
            Some(entry(20, 0x200, false, 1))
        );
    }

    /// pid だけ一致（別 hwnd）は Resume の対象にしない。
    #[test]
    fn same_pid_different_hwnd_is_not_a_match() {
        let mut rp = ReturnPending::default();
        rp.push(entry(10, 0x100, true, 1));
        assert_eq!(rp.find_for_scope(scope(10, 0x101)), None);
        assert_eq!(rp.take_for_scope(scope(10, 0x101)), None);
        assert_eq!(rp.len(), 1);
        // hwnd だけ一致（別 pid）も対象外。
        assert_eq!(rp.find_for_scope(scope(11, 0x100)), None);
    }

    /// 容量超過: 古いものから捨て、捨てた件数を返す。
    #[test]
    fn push_over_capacity_drops_oldest_first_and_reports_count() {
        let mut rp = ReturnPending::default();
        for hwnd in [0x100, 0x101, 0x102, 0x103] {
            assert_eq!(rp.push(entry(1, hwnd, true, 1)), 0);
        }
        assert_eq!(rp.len(), RETURN_PENDING_CAPACITY);
        assert_eq!(rp.push(entry(2, 0x900, true, 99)), 1);
        assert_eq!(rp.len(), RETURN_PENDING_CAPACITY);
        assert_eq!(
            rp.find_for_scope(scope(1, 0x100)),
            None,
            "最も古いものが落ちる"
        );
        assert!(rp.find_for_scope(scope(1, 0x101)).is_some());
        assert!(rp.find_for_scope(scope(2, 0x900)).is_some());
        assert_eq!(RETURN_PENDING_CAPACITY, 4, "ADR-245 決定2: 容量 4");
    }

    /// 同じスコープの再 push は置き換え（二重に待たない。捨てた件数には数えない）。
    #[test]
    fn push_same_scope_replaces_without_counting_as_dropped() {
        let mut rp = ReturnPending::default();
        rp.push(entry(1, 0x100, true, 1));
        assert_eq!(rp.push(entry(1, 0x100, false, 7)), 0);
        assert_eq!(rp.len(), 1);
        assert_eq!(
            rp.find_for_scope(scope(1, 0x100)),
            Some(entry(1, 0x100, false, 7))
        );
    }

    /// 寿命切れの除去: 期限内は残し、超えたものだけ捨てて件数を返す。
    #[test]
    fn prune_expired_removes_only_entries_older_than_max_age() {
        let mut rp = ReturnPending::default();
        rp.push(entry(1, 0x1, true, 0));
        rp.push(entry(2, 0x2, true, 600));
        assert_eq!(rp.prune_expired(TickMs(1_000), 500), 1);
        assert!(rp.find_for_scope(scope(1, 0x1)).is_none());
        assert!(rp.find_for_scope(scope(2, 0x2)).is_some());
        assert_eq!(rp.prune_expired(TickMs(1_000), 500), 0);
        // 状態経由でも同じ。
        let mut state = HalfWidthAlnumState::default();
        state.commit_enter_imc(scope(1, 1));
        state.suspend_toggle_for_return(TickMs(0));
        assert_eq!(state.prune_return_pending(TickMs(MAX_AGE + 1), MAX_AGE), 1);
        assert!(!state.has_return_pending());
    }

    #[test]
    fn key_stage_default_facts_resume() {
        assert_eq!(plan_key_stage(&facts()), KeyStagePlan::Resume);
        assert_eq!(plan_key_stage(&gji_facts()), KeyStagePlan::Resume);
    }

    /// 行 1: 修飾キー自身の KeyDown/KeyUp は何もしない（他の条件より先。Drop 条件が揃っていても）。
    #[test]
    fn key_stage_modifier_key_itself_is_nothing() {
        let f = KeyStageFacts {
            is_modifier_key: true,
            effective_open: false,
            is_ime_mode_role_key: true,
            physical_modifier_down: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Nothing);
        assert!(!KeyStagePlan::Nothing.consumes_entry());
    }

    /// 行 3: Drop の理由は個別に区別できる。
    #[test]
    fn key_stage_drop_reasons_are_distinguished() {
        let cases = [
            (
                KeyStageFacts {
                    effective_open: false,
                    ..gji_facts()
                },
                DropReason::EffectiveOpenFalse,
            ),
            (
                KeyStageFacts {
                    uses_imc_conv_write_now: false,
                    ..facts()
                },
                DropReason::ImeKindMismatch,
            ),
            (
                KeyStageFacts {
                    app_disabled: true,
                    ..facts()
                },
                DropReason::AppDisabled,
            ),
            (
                KeyStageFacts {
                    now: TickMs(1_000 + MAX_AGE + 1),
                    ..facts()
                },
                DropReason::Expired,
            ),
        ];
        let mut labels = Vec::new();
        for (f, reason) in cases {
            assert_eq!(plan_key_stage(&f), KeyStagePlan::Drop(reason));
            assert!(KeyStagePlan::Drop(reason).consumes_entry());
            labels.push(reason.label());
        }
        labels.push(DropReason::ImeModeRole.label());
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), 5, "理由はログで区別できること");
    }

    /// 行 3 は行 5 より先: effective_open 偽で物理の修飾キー押下中でも Deferred でなく Drop（入れ替えの検出）。
    #[test]
    fn key_stage_drop_precedes_deferred() {
        let f = KeyStageFacts {
            effective_open: false,
            physical_modifier_down: true,
            ..gji_facts()
        };
        assert_eq!(
            plan_key_stage(&f),
            KeyStagePlan::Drop(DropReason::EffectiveOpenFalse)
        );
    }

    /// 行 3: MS-IME 本体(IMC 経路)は effective_open 偽でも Drop しない(半角英数トグル中の A 自身が閉と読まれる)。
    /// 物理の修飾キー押下中なら Deferred、そうでなければ Resume。
    #[test]
    fn key_stage_msime_ignores_effective_open_false() {
        let f = KeyStageFacts {
            effective_open: false,
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Resume);
        let f = KeyStageFacts {
            effective_open: false,
            physical_modifier_down: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Deferred);
    }

    /// 寿命はちょうど上限なら有効（Resume）。
    #[test]
    fn key_stage_entry_at_exact_max_age_is_still_valid() {
        let f = KeyStageFacts {
            now: TickMs(1_000 + MAX_AGE),
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Resume);
    }

    /// 行 2: IME モードの役割のキー（修飾キーの有無を問わない）は Drop。親指キーは除く。
    /// Ctrl+変換（`keys.ime_on` の組み合わせ）= IME モードの役割 + 物理 Ctrl 押下中でも Drop。
    #[test]
    fn key_stage_ime_mode_role_key_drops_but_thumb_key_resumes() {
        let role = KeyStageFacts {
            is_ime_mode_role_key: true,
            ..facts()
        };
        assert_eq!(
            plan_key_stage(&role),
            KeyStagePlan::Drop(DropReason::ImeModeRole)
        );
        let ctrl_henkan = KeyStageFacts {
            is_ime_mode_role_key: true,
            physical_modifier_down: true,
            ..facts()
        };
        assert_eq!(
            plan_key_stage(&ctrl_henkan),
            KeyStagePlan::Drop(DropReason::ImeModeRole),
            "Ctrl+変換は Deferred でなく Drop（行 2 は行 5 より先）"
        );
        let thumb = KeyStageFacts {
            is_ime_mode_role_key: true,
            is_thumb_key: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&thumb), KeyStagePlan::Resume);
        // 親指キー+文字（Shift 押下なし）も Resume。
        let thumb_plain = KeyStageFacts {
            is_thumb_key: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&thumb_plain), KeyStagePlan::Resume);
    }

    /// 行 2 は行 3 より先（ImeModeRole の理由が優先して残る）。
    #[test]
    fn key_stage_role_drop_precedes_state_drops() {
        let f = KeyStageFacts {
            is_ime_mode_role_key: true,
            effective_open: false,
            app_disabled: true,
            ..facts()
        };
        assert_eq!(
            plan_key_stage(&f),
            KeyStagePlan::Drop(DropReason::ImeModeRole)
        );
    }

    /// 行 5: Shift/Ctrl 押下中の文字キーは Deferred（エントリは残す）。
    #[test]
    fn key_stage_physical_modifier_defers_and_keeps_entry() {
        let f = KeyStageFacts {
            physical_modifier_down: true,
            ..facts()
        };
        assert_eq!(plan_key_stage(&f), KeyStagePlan::Deferred);
        assert!(!KeyStagePlan::Deferred.consumes_entry());
        let g = KeyStageFacts {
            physical_modifier_down: true,
            ..gji_facts()
        };
        assert_eq!(plan_key_stage(&g), KeyStagePlan::Deferred);
    }

    /// 行 4: GJI で F2 が SET と確かめられない（トグル/予測なし）は RebuildToggle。修飾キーの有無を問わない。
    /// Ctrl 押下中で予測がトグルでも RebuildToggle（行 5 の Deferred より先）。
    #[test]
    fn key_stage_gji_non_set_rebuilds_toggle_regardless_of_modifiers() {
        for set in [Some(false), None] {
            for modifier_down in [false, true] {
                let f = KeyStageFacts {
                    hiragana_key_is_set: set,
                    physical_modifier_down: modifier_down,
                    ..gji_facts()
                };
                assert_eq!(
                    plan_key_stage(&f),
                    KeyStagePlan::RebuildToggle,
                    "set={set:?} modifier_down={modifier_down}"
                );
            }
        }
        assert!(KeyStagePlan::RebuildToggle.consumes_entry());
        // 予測が SET なら Resume。
        assert_eq!(plan_key_stage(&gji_facts()), KeyStagePlan::Resume);
    }

    /// MS-IME 本体では F2 の予測を見ない（IMC の SET と VK_DBE_HIRAGANA の SET）。
    #[test]
    fn key_stage_ms_ime_ignores_hiragana_prediction() {
        for set in [None, Some(false), Some(true)] {
            let f = KeyStageFacts {
                hiragana_key_is_set: set,
                ..facts()
            };
            assert_eq!(plan_key_stage(&f), KeyStagePlan::Resume, "set={set:?}");
        }
    }

    /// 行 3 は行 4 より先: effective_open 偽の GJI は RebuildToggle でなく Drop。
    #[test]
    fn key_stage_drop_precedes_rebuild_toggle() {
        let f = KeyStageFacts {
            effective_open: false,
            hiragana_key_is_set: None,
            ..gji_facts()
        };
        assert_eq!(
            plan_key_stage(&f),
            KeyStagePlan::Drop(DropReason::EffectiveOpenFalse)
        );
    }

    #[test]
    fn only_resume_drop_and_rebuild_consume_the_entry() {
        assert!(KeyStagePlan::Resume.consumes_entry());
        assert!(!KeyStagePlan::Nothing.consumes_entry());
        assert!(!KeyStagePlan::Deferred.consumes_entry());
    }
    #[test]
    fn language_detect_entry_follows_the_same_conditions_as_the_shift_tap_entry() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        assert_eq!(
            st.plan_entry_for_language_detect(true, false, false),
            HalfWidthAlnumEffect::EnterViaGjiSendInput
        );
        assert_eq!(
            st.plan_entry_for_language_detect(true, true, false),
            HalfWidthAlnumEffect::EnterViaImcWrite
        );
        // IME が使えない・日本語 IME でない・Engine が無効（entry_ime_ok が偽）なら入らない。
        assert_eq!(
            st.plan_entry_for_language_detect(false, true, false),
            HalfWidthAlnumEffect::Nothing
        );
    }

    #[test]
    fn language_detect_entry_respects_the_policy() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::Off);
        assert_eq!(
            st.plan_entry_for_language_detect(true, true, false),
            HalfWidthAlnumEffect::Nothing,
            "半角英数トグルを無効にしている利用者には入らない"
        );
        st.set_policy(HalfWidthAlnumTogglePolicy::MsImeOnly);
        assert_eq!(
            st.plan_entry_for_language_detect(true, false, false),
            HalfWidthAlnumEffect::Nothing,
            "MS-IME だけを許す設定では GJI には入らない"
        );
        assert_eq!(
            st.plan_entry_for_language_detect(true, true, false),
            HalfWidthAlnumEffect::EnterViaImcWrite
        );
    }

    #[test]
    fn language_detect_entry_does_not_double_enter() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        st.commit_enter_gji(scope(1, 1));
        assert_eq!(
            st.plan_entry_for_language_detect(true, false, false),
            HalfWidthAlnumEffect::Nothing,
            "すでに持続トグル中"
        );
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        assert_eq!(
            st.plan_entry_for_language_detect(true, false, true),
            HalfWidthAlnumEffect::Nothing,
            "戻り待ちのある窓では入らない（戻ったときの復元と食い違う）"
        );
    }

    /// BUG-220 の再現: 窓 A で入る → 別プロセスの窓 B へ離脱（戻り待ちに積む）→ A へ戻って英数と判定。
    /// 入り直しの計画は `Nothing`（`skipped-toggle-unavailable`）で、これは設計どおり（二重に入らない）。
    /// 不具合は殻がそのまま見送り、保持した打鍵が戻り待ちの Resume（かなへ復元）に先に取られたこと。
    #[test]
    fn bug_220_return_to_window_with_pending_then_english_detected() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        let a = scope(1, 10);
        st.commit_enter_gji(a);
        // B へ離脱: トグルは下り、A が戻り待ちに積まれる。
        let out = st.suspend_toggle_for_return(TickMs(1000));
        assert!(out.lowered && out.queued);
        let pending = st.find_return_pending(a);
        assert!(pending.is_some(), "A に戻り待ちが残る");
        // A に戻って英数と判定: 入り直しは見送り（現状どおり）。
        assert_eq!(
            st.plan_entry_for_language_detect(true, false, pending.is_some()),
            HalfWidthAlnumEffect::Nothing
        );
        // 修正: 戻り待ちから立て直す（A の実 IME は半角英数のまま）。
        assert!(st.plan_rebuild_from_return_for_language_detect(true, false, pending));
    }

    #[test]
    fn rebuild_from_return_for_language_detect_conditions() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        let e = Some(entry(1, 10, false, 0));
        assert!(st.plan_rebuild_from_return_for_language_detect(true, false, e));
        assert!(
            !st.plan_rebuild_from_return_for_language_detect(true, false, None),
            "戻り待ちが無ければ立て直さない（通常の入りの計画に任せる）"
        );
        assert!(
            !st.plan_rebuild_from_return_for_language_detect(false, false, e),
            "entry_ime_ok が偽なら立て直さない"
        );
        assert!(
            !st.plan_rebuild_from_return_for_language_detect(true, true, e),
            "IME 種別が積んだときと違えば立て直さない（plan_key_stage の Drop と同じ）"
        );
        st.set_policy(HalfWidthAlnumTogglePolicy::Off);
        assert!(!st.plan_rebuild_from_return_for_language_detect(true, false, e));
        st.set_policy(HalfWidthAlnumTogglePolicy::MsImeOnly);
        assert!(
            !st.plan_rebuild_from_return_for_language_detect(true, false, e),
            "MS-IME だけを許す設定では GJI に入らない"
        );
        assert!(st.plan_rebuild_from_return_for_language_detect(
            true,
            true,
            Some(entry(1, 10, true, 0))
        ));
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        st.commit_enter_gji(scope(1, 10));
        assert!(
            !st.plan_rebuild_from_return_for_language_detect(true, false, e),
            "持続トグル中は立て直さない"
        );
    }

    fn f2_facts() -> HiraganaKeyFacts {
        HiraganaKeyFacts {
            vk: 0xF2,
            is_fresh_physical_key_down: true,
            modifier_held: false,
            ime_is_gji_family: true,
            window_is_tsf_native: true,
        }
    }

    /// BUG-222 の再現（修正前は存在しない判断）: lang-detect が入れたトグル中の素の F2 でトグルを手放す。
    #[test]
    fn bug_222_f2_exits_the_lang_detect_toggle() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        st.commit_enter_gji(scope(1, 10));
        st.mark_entered_by_lang_detect();
        assert!(st.is_entered_by_lang_detect());
        assert!(st.plan_exit_on_hiragana_key(&f2_facts()));
        // 殻は OS 書き込みなしで手放す。
        assert!(st.abandon_on_observed_follow());
        assert!(!st.is_toggle_active());
        assert!(!st.is_entered_by_lang_detect());
    }

    /// 対照: 手動のトグル（左Shift単独タップ。由来なし）は F2 で手放さない。
    #[test]
    fn bug_222_manual_toggle_is_not_exited_by_f2() {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::All);
        st.commit_enter_gji(scope(1, 10));
        assert!(!st.plan_exit_on_hiragana_key(&f2_facts()));
        // 由来の印は、トグルが立っていなければ付かない。
        let mut st = HalfWidthAlnumState::default();
        st.mark_entered_by_lang_detect();
        assert!(!st.is_entered_by_lang_detect());
    }

    #[test]
    fn bug_222_f2_exit_conditions() {
        let mut st = HalfWidthAlnumState::default();
        st.commit_enter_imc(scope(1, 10));
        st.mark_entered_by_lang_detect();
        let ok = f2_facts();
        assert!(st.plan_exit_on_hiragana_key(&ok));
        let cases = [
            HiraganaKeyFacts { vk: 0xF0, ..ok },
            HiraganaKeyFacts {
                is_fresh_physical_key_down: false,
                ..ok
            },
            HiraganaKeyFacts {
                modifier_held: true,
                ..ok
            },
            HiraganaKeyFacts {
                ime_is_gji_family: false,
                ..ok
            },
            HiraganaKeyFacts {
                window_is_tsf_native: false,
                ..ok
            },
        ];
        for c in cases {
            assert!(!st.plan_exit_on_hiragana_key(&c), "{c:?}");
        }
        // 再入り・窓の離脱・手放しで由来は消える。
        st.commit_enter_imc(scope(1, 10));
        assert!(!st.is_entered_by_lang_detect(), "手動の入りは由来なし");
        st.mark_entered_by_lang_detect();
        let _ = st.suspend_toggle_for_return(TickMs(1));
        assert!(!st.is_entered_by_lang_detect(), "離脱で由来は消える");
    }

    // ── BUG-242: MS-IME の IMC 書き込みが効かなかった入りの取り消し ─────────────

    /// 単体の表: 5 条件がすべて揃ったときだけ取り消す。
    #[test]
    fn bug_242_plan_entry_verify_truth_table() {
        use super::{
            plan_entry_verify as f,
            EntryVerifyPlan::{Keep, Revert},
        };
        assert_eq!(f(true, Some(100), 100, true, true, Some(true)), Revert);
        // 書き込みが効いた(英数)・読めなかったときは取り消さない。
        assert_eq!(f(true, Some(100), 100, true, true, Some(false)), Keep);
        assert_eq!(f(true, Some(100), 100, true, true, None), Keep);
        // トグルが既に下りている(2 回目のタップで復元した直後の読み。実機ログで NATIVE=true の 4 件はすべてこれ)。
        assert_eq!(f(false, None, 100, true, true, Some(true)), Keep);
        // 入り直した後の古い確かめ。
        assert_eq!(f(true, Some(250), 100, true, true, Some(true)), Keep);
        // 別の窓が前面・GJI 経路の入り。
        assert_eq!(f(true, Some(100), 100, false, true, Some(true)), Keep);
        // 書き込みが読みの前に完了していない(書き込み前の NATIVE かもしれない。PR #958 レビュー推奨1)。
        assert_eq!(f(true, Some(100), 100, true, false, Some(true)), Keep);
        assert_eq!(f(true, Some(100), 100, true, false, Some(false)), Keep);
        assert_eq!(f(true, Some(100), 100, true, false, None), Keep);
    }

    /// issue #950 の流れ: IMC 経路で入り、150ms 後の読みが NATIVE → Revert、手放すとトグルは下りる。
    #[test]
    fn bug_242_native_read_after_imc_entry_reverts_the_toggle() {
        use super::{EntryVerifyPlan, HalfWidthAlnumState};
        let mut st = HalfWidthAlnumState::default();
        let a = scope(19484, 0x6080);
        st.commit_enter_imc(a);
        st.mark_entered_tick(TickMs(1_000));
        // 書き込みが読みの前に完了していなければ、NATIVE でも取り消さない(PR #958 レビュー推奨1)。
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, false, Some(true)),
            EntryVerifyPlan::Keep
        );
        assert!(st.is_toggle_active());
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, true, Some(true)),
            EntryVerifyPlan::Revert
        );
        assert!(st.abandon_on_observed_follow());
        assert!(!st.is_toggle_active());
        // 手放した後に同じ確かめがもう一度来ても何もしない。
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, true, Some(true)),
            EntryVerifyPlan::Keep
        );
    }

    /// 書き込みが効いた(英数の読み)・別の窓・GJI の入り・入り直しのときは取り消さない。
    #[test]
    fn bug_242_entry_verify_keeps_the_toggle_otherwise() {
        use super::{EntryVerifyPlan::Keep, HalfWidthAlnumState};
        let a = scope(1, 1);
        let b = scope(2, 2);
        let mut st = HalfWidthAlnumState::default();
        st.commit_enter_imc(a);
        st.mark_entered_tick(TickMs(1_000));
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, true, Some(false)),
            Keep
        );
        assert_eq!(st.plan_entry_verify(TickMs(1_000), a, true, None), Keep);
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), b, true, Some(true)),
            Keep
        );
        // 2 回目のタップで下り、すぐに入り直した: 1 回目の確かめは 2 回目の入りに触らない。
        assert!(st.begin_restore_kana());
        st.commit_enter_imc(a);
        st.mark_entered_tick(TickMs(1_200));
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, true, Some(true)),
            Keep
        );
        // 入りのスコープが取れなかった(無効)なら、窓を確かめられないので取り消さない。
        let mut st = HalfWidthAlnumState::default();
        st.commit_enter_imc(ForegroundScope::INVALID);
        st.mark_entered_tick(TickMs(1_000));
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), ForegroundScope::INVALID, true, Some(true)),
            Keep
        );
        // GJI の入り。
        let mut st = HalfWidthAlnumState::default();
        st.commit_enter_gji(a);
        st.mark_entered_tick(TickMs(1_000));
        assert_eq!(
            st.plan_entry_verify(TickMs(1_000), a, true, Some(true)),
            Keep
        );
    }
}

/// BUG-239（issue #944）: NumLock ON の Shift+矢印でキーボードが挟む偽の Shift（`scan 0x22A`）を、
/// 左 Shift の単独タップと誤認しない。
#[cfg(test)]
mod simulated_shift_tests {
    use super::{
        is_simulated_shift_scan, HalfWidthAlnumEffect as Effect, HalfWidthAlnumState,
        HalfWidthAlnumTogglePolicy, ShiftSide,
    };
    use crate::state::foreground_scope::ForegroundScope;
    use awase::types::{ScanCode, VkCode};

    const VK_LSHIFT: VkCode = crate::vk::VK_LSHIFT;
    const VK_LEFT: VkCode = VkCode(0x25);
    const SCAN_LSHIFT: ScanCode = ScanCode(0x2A);
    const SCAN_FAKE_LSHIFT: ScanCode = ScanCode(0x22A);
    const SCAN_LEFT: ScanCode = ScanCode(0x4B);

    /// `key_pipeline.rs::kp_stage_shift_conv_guard`（殻）が `HalfWidthAlnumState` を呼ぶ順序の写し。
    /// 文脈の条件（IME ON・engine 有効など）は全部真、Ctrl/Alt/Win は押していないものとする。
    /// `skip_simulated` が偽なら修正前の殻（偽の Shift も実の Shift と同じに扱う）。
    fn feed(
        st: &mut HalfWidthAlnumState,
        vk: VkCode,
        scan: ScanCode,
        down: bool,
        skip_simulated: bool,
    ) -> Effect {
        let is_shift = vk == VK_LSHIFT;
        if is_shift && skip_simulated && is_simulated_shift_scan(scan) {
            return Effect::Nothing;
        }
        if down {
            st.note_physical_key_down(vk);
        }
        if !is_shift {
            return Effect::Nothing;
        }
        if down {
            st.arm_tap(ShiftSide::Left);
            st.arm_guard();
            return Effect::Nothing;
        }
        if !st.take_guard() {
            return Effect::Nothing;
        }
        st.on_shift_up(ShiftSide::Left, true, true, false)
    }

    /// 報告 01M8MZC3 の journal seq 231〜255（PowerPoint、MS-IME）の並び:
    /// 実の左 Shift Down → (← Down, 偽 Shift Up, 偽 Shift Down, ← Up, 偽 Shift Up, 偽 Shift Down) × 2。
    fn journal_sequence() -> Vec<(VkCode, ScanCode, bool)> {
        let mut seq = vec![(VK_LSHIFT, SCAN_LSHIFT, true)];
        for _ in 0..2 {
            seq.extend([
                (VK_LEFT, SCAN_LEFT, true),
                (VK_LSHIFT, SCAN_FAKE_LSHIFT, false),
                (VK_LSHIFT, SCAN_FAKE_LSHIFT, true),
                (VK_LEFT, SCAN_LEFT, false),
                (VK_LSHIFT, SCAN_FAKE_LSHIFT, false),
                (VK_LSHIFT, SCAN_FAKE_LSHIFT, true),
            ]);
        }
        seq
    }

    fn new_state() -> HalfWidthAlnumState {
        let mut st = HalfWidthAlnumState::default();
        st.set_policy(HalfWidthAlnumTogglePolicy::MsImeOnly);
        st
    }

    fn run(skip_simulated: bool) -> (Vec<Effect>, Effect) {
        let mut st = new_state();
        let mut effects = Vec::new();
        for (vk, scan, down) in journal_sequence() {
            let e = feed(&mut st, vk, scan, down, skip_simulated);
            // 殻が Enter/Exit を実行した結果をトグルへ写す。
            match e {
                Effect::Nothing => continue,
                Effect::EnterViaImcWrite | Effect::EnterViaGjiSendInput => {
                    st.commit_enter_imc(ForegroundScope { pid: 1, hwnd: 1 });
                }
                Effect::ExitRestoreKana { .. } => {
                    let _ = st.begin_restore_kana();
                }
            }
            effects.push(e);
        }
        // 実の左 Shift の Up（範囲選択の終わり）。
        let last = feed(&mut st, VK_LSHIFT, SCAN_LSHIFT, false, skip_simulated);
        (effects, last)
    }

    #[test]
    fn simulated_bit_is_only_the_0x200_bit() {
        assert!(is_simulated_shift_scan(SCAN_FAKE_LSHIFT));
        assert!(is_simulated_shift_scan(ScanCode(0x236)), "右 Shift の偽");
        assert!(!is_simulated_shift_scan(SCAN_LSHIFT));
        assert!(!is_simulated_shift_scan(ScanCode(0x36)), "実の右 Shift");
    }

    /// 修正前の殻の写しでは、偽の Shift の Up で半角英数トグルが入切する（報告の症状の再現）。
    #[test]
    fn without_the_fix_fake_shift_toggles_half_width_alnum() {
        let (effects, _) = run(false);
        assert!(
            effects.contains(&Effect::EnterViaImcWrite),
            "修正前は偽の Shift の Up が単独タップになる: {effects:?}"
        );
    }

    /// 偽の Shift を除けば、Shift+←×2 は単なるチョードで、トグルは入りも抜けもしない。
    #[test]
    fn fake_shift_around_arrows_never_toggles() {
        let (effects, last) = run(true);
        assert!(
            effects.is_empty(),
            "偽の Shift でトグルが動いた: {effects:?}"
        );
        assert_eq!(
            last,
            Effect::Nothing,
            "実の Shift の Up はチョード（← を挟んだ）"
        );
    }

    /// 偽の Shift を除いても、実の左 Shift の単独タップは従来どおりトグルに入る。
    #[test]
    fn real_left_shift_solo_tap_still_enters() {
        let mut st = new_state();
        assert_eq!(
            feed(&mut st, VK_LSHIFT, SCAN_LSHIFT, true, true),
            Effect::Nothing
        );
        assert_eq!(
            feed(&mut st, VK_LSHIFT, SCAN_LSHIFT, false, true),
            Effect::EnterViaImcWrite
        );
    }

    /// 偽の Shift は取り消しにも使わない: 実の Shift の押下中に偽の Up/Down だけが挟まっても
    /// （矢印無し）候補は残り、実の Up で単独タップになる。押していないときの偽の Down/Up だけでは何も起きない。
    #[test]
    fn fake_shift_alone_neither_arms_nor_cancels() {
        let mut st = new_state();
        let _ = feed(&mut st, VK_LSHIFT, SCAN_LSHIFT, true, true);
        assert_eq!(
            feed(&mut st, VK_LSHIFT, SCAN_FAKE_LSHIFT, false, true),
            Effect::Nothing
        );
        let _ = feed(&mut st, VK_LSHIFT, SCAN_FAKE_LSHIFT, true, true);
        assert_eq!(
            feed(&mut st, VK_LSHIFT, SCAN_LSHIFT, false, true),
            Effect::EnterViaImcWrite
        );

        let mut st = new_state();
        let _ = feed(&mut st, VK_LSHIFT, SCAN_FAKE_LSHIFT, true, true);
        assert_eq!(
            feed(&mut st, VK_LSHIFT, SCAN_FAKE_LSHIFT, false, true),
            Effect::Nothing
        );
    }
}
