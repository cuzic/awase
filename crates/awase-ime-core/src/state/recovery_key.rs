//! ADR-294: 回復キーの約束の判断の核(純粋)。
//!
//! 所有者の目標: 「モードずれがたとえ起きても、冪等なキー(ひらがな、Ctrl+変換など)を押せば必ず回復するようにしたい。
//! ただ、変換中・入力中に変な動作になるのは避けたい」。
//!
//! 回復を 2 つに分ける(ADR-294 決定2):
//! - **内側の回復**(belief を開・かなへ、モードに関わる持ち越し状態の解除、`user_enabled` を ON): IME に何も送らない。
//!   いつでも行う(入力中も)。
//! - **IME への書き込み**(開・ひらがなの書き込み): 入力中・変換中は行わない。「入力中かもしれない」証拠が 1 つでも
//!   あれば入力中とみなす([`CompositionEvidence::may_be_composing`])。
//!
//! 閉じる方向の回復キー(決定9、`keys.ime_off` の修飾付きコンボ、既定 Ctrl+無変換)は、旧・Z とも明示操作として閉にし、
//! 持ち越し状態を解き、入力中でも IME へ「閉じる」を 1 回で書く(閉じたときの未確定の文字の扱いは IME に任せる)。
//! `user_enabled` は変えない。
//!
//! 物理のひらがなキー(決定3)はキー自体を IME へ素通しし、awase からは何も足さない(IME への書き込みは常に無し)。
//! 予測表に行が無い(分からない)ときも開・ひらがなとみなす([`hiragana_key_recovery`]・[`assumed_hiragana_prediction`])。
//!
//! 殻(`crates/awase-windows/src/runtime/recovery_key.rs`)は事実を集めてここを呼び、結果を配線するだけ。

use crate::state::ime_kind::ImeKindId;
use crate::state::key_effect_predictor::{Conv, KeyTrack, PredictedEffect, Prediction};
use awase::engine::{AssumedReason, InputModeState};

/// 回復キーの種類(ADR-294 決定3・4)。`keys.ime_toggle` は冪等でないので含めない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryTrigger {
    /// エンジン ON キー(`keys.engine_on`、既定 Ctrl+Shift+変換)。
    EngineOnKey,
    /// `keys.ime_on` のうち修飾付きのコンボ(既定 Ctrl+変換)。修飾なしの単独キー(ADR-206 の役割)は含めない。
    ImeOnCombo,
    /// `keys.ime_off` のうち修飾付きのコンボ(既定 Ctrl+無変換)。閉じる方向の回復キー(決定9)。修飾なしの単独キー
    /// (無変換単独など、ADR-206 の役割)は含めない。
    ImeOffCombo,
    /// トレイの「状態をリセット」。
    TrayReset,
    /// 物理のひらがなキー(VK_DBE_HIRAGANA、自動リピートを除く)。
    HiraganaKey,
}

impl RecoveryTrigger {
    /// awase が持つキー(IME への書き込みを awase が行いうる)か。ひらがなキーは IME 自身が処理するので偽。
    #[must_use]
    pub const fn awase_owned(self) -> bool {
        !matches!(self, Self::HiraganaKey)
    }

    /// IME を開く方向の回復か(閉じる方向は [`Self::ImeOffCombo`] だけ)。belief の書き方(開・かな/閉)と、回復の押下として
    /// 控える `SetOpen` の向き(U1 の already-matched の解禁)を決める。
    #[must_use]
    pub const fn opens_ime(self) -> bool {
        !matches!(self, Self::ImeOffCombo)
    }

    /// 回復キーを続けて押したかの追跡(決定6)で回復キーとして数えるか。決定6 は開く方向の入力中の書き込みの止めを越える規則
    /// なので、閉じる方向(常に書く)は数えず、他のキーとして続きを切る。物理のひらがなキーも数えない。
    #[must_use]
    pub const fn counts_for_repeat(self) -> bool {
        matches!(self, Self::EngineOnKey | Self::ImeOnCombo | Self::TrayReset)
    }

    /// ログ・journal 用の短い名前。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::EngineOnKey => "engine-on-key",
            Self::ImeOnCombo => "ime-on-combo",
            Self::ImeOffCombo => "ime-off-combo",
            Self::TrayReset => "tray-reset",
            Self::HiraganaKey => "hiragana-key",
        }
    }
}

// ADR-294 決定2 の「入力中かもしれない」証拠と書き込みの止めの述語(`CompositionEvidence::may_be_composing`)は、ADR-295 の閉の保留
// (`holds_closed_read`)と同じ型を共有するので `composition_evidence` に置く(PR #967 で統合)。2 つの述語は倒す向きが逆なので両方残す
// (書き込みの止めは `Indeterminate`・観測の composing を数え、閉の保留は数えない)。Z の段階と GJI の候補窓の可視は、どちらの述語でも
// 殻(`ImeStateHub::composition_evidence_at`)が「今のフォーカスへ移った後」の規則で埋める。
pub use crate::state::composition_evidence::{
    gji_wrote_recently, stage_may_be_composing, CompositionEvidence,
};

/// 回復の計画。内側の回復は常に行う(`inner` は常に真。型で明示するために持つ)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryPlan {
    /// 内側の回復(belief・持ち越し状態・`user_enabled`)。常に真。
    pub inner: bool,
    /// IME への書き込み(開・ひらがな)を行うか。入力中かもしれないとき(awase のキーの 1 回目)・ひらがなキーでは偽。
    /// トレイの「状態をリセット」は常に真(決定8)。
    pub ime_write: bool,
    /// 書き込みの前に未確定の文字を取り消すか(トレイの「状態をリセット」で入力中かもしれないとき、決定8)。
    pub cancel_composition: bool,
}

/// 回復の計画(ADR-294 決定2・3・決定6)。
///
/// `consecutive`: awase が持つ回復キーを、間に他のキーを挟まずに続けて押した 2 回目以降か([`RecoveryRepeat`])。
/// 2 回目は入力中とみなされていても IME へ書く(決定6、所有者の決定 U4(a))。ひらがなキーは常に書かない。
///
/// トレイの「状態をリセット」は最後の手段(決定8、所有者の決定): 入力中の判定で書き込みを止めず、常に書く(`consecutive` は
/// 使わない)。入力中かもしれないなら、書く前に未確定の文字を取り消す(打ちかけの文字は消えてよい)。
///
/// 閉じる方向の回復キー(決定9、所有者の決定): 入力中でも 1 回で IME へ「閉じる」を書く(`consecutive` は使わない)。未確定の
/// 文字を awase から取り消さない(閉じたときの確定・破棄は IME に任せる)。
#[must_use]
pub const fn plan_recovery(
    trigger: RecoveryTrigger,
    evidence: &CompositionEvidence,
    consecutive: bool,
) -> RecoveryPlan {
    plan_recovery_with(
        trigger,
        evidence,
        consecutive,
        awase::config::RecoveryWhileComposing::SecondPress,
    )
}

/// [`plan_recovery`] に、入力中の開く方向の回復キーの扱い（`general.recovery_while_composing`、利用者の好み）を足したもの。
///
/// `while_composing` が効くのはエンジン ON のキー・修飾付きの `keys.ime_on`（開く方向）で、入力中かもしれないときだけ:
/// - `SecondPress`（既定）: 決定6 のとおり、続けて押した 2 回目で書く。
/// - `FirstPress`: 1 回目で書く（未確定の文字の確定・取り消しは IME に任せる）。
/// - `Never`: 何回押しても書かない（内側の回復だけ）。
///
/// 入力中でないときは常に書く。ひらがなキー・閉じる方向・トレイの「状態をリセット」は設定に依らない。
#[must_use]
pub const fn plan_recovery_with(
    trigger: RecoveryTrigger,
    evidence: &CompositionEvidence,
    consecutive: bool,
    while_composing: awase::config::RecoveryWhileComposing,
) -> RecoveryPlan {
    use awase::config::RecoveryWhileComposing;
    let composing = evidence.may_be_composing();
    match trigger {
        RecoveryTrigger::TrayReset => RecoveryPlan {
            inner: true,
            ime_write: true,
            cancel_composition: composing,
        },
        RecoveryTrigger::HiraganaKey => RecoveryPlan {
            inner: true,
            ime_write: false,
            cancel_composition: false,
        },
        RecoveryTrigger::ImeOffCombo => RecoveryPlan {
            inner: true,
            ime_write: true,
            cancel_composition: false,
        },
        RecoveryTrigger::EngineOnKey | RecoveryTrigger::ImeOnCombo => RecoveryPlan {
            inner: true,
            ime_write: !composing
                || match while_composing {
                    RecoveryWhileComposing::SecondPress => consecutive,
                    RecoveryWhileComposing::FirstPress => true,
                    RecoveryWhileComposing::Never => false,
                },
            cancel_composition: false,
        },
    }
}

/// トレイの「状態をリセット」で、IME がかな入力モード(BUG-106)と分かるか(決定8)。既存の `[kana-lock]` の検出
/// (`kp_stage_kana_lock_warn` のヒステリシスが警告中)か、OS のかな入力ロック(`GetKeyState(VK_KANA)`)が ON のとき。
/// GJI のかな入力化などは、この 2 つでは分からない(既知の限界)。
#[must_use]
pub const fn kana_input_detected(
    hysteresis_warned: bool,
    os_kana_lock: awase::engine::KanaLockReading,
) -> bool {
    hysteresis_warned || matches!(os_kana_lock, awase::engine::KanaLockReading::On)
}

/// 回復キーを押した窓(ADR-294 決定6)。キーは前面の窓(`ForegroundScope::hwnd`)、トレイの「状態をリセット」はメニューを開く前の
/// フォーカスの窓(`tray::menu_target_hwnd`)で、取り方が違うので別の種類として比べる(キーとトレイは続きにしない)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatWindow {
    /// 回復キーを押したときの前面の窓。
    Foreground(isize),
    /// トレイの「状態をリセット」の対象の窓。
    TrayTarget(isize),
}

/// 回復キーを続けて押したかの追跡(ADR-294 決定6、所有者の決定 U4(a))。
///
/// 「続けて」は、(1) 間に他のキーの押下が無く、(2) 直前の回復キーと同じ窓([`RepeatWindow`])で押したこと。窓は回復キーを押した
/// 時点で比べるので、同じプロセスの別の窓・タブ(前面の窓が変わる)への移動でも切れる。時間の上限は設けない(実測が無く、既存の
/// 定数にこの意味のものが無いため)。自動リピートは数えない(状態を変えない)。修飾キー単独の押下(Ctrl・Shift の押し直し)は
/// 他のキーに数えない。回復キーの種類が違っても(エンジン ON キーと Ctrl+変換)同じ窓なら続けて押したとみなす。物理のひらがなキーは
/// awase から書かないので回復キーとして数えず、他のキーとして続きを切る。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecoveryRepeat {
    /// 直前の(リピート・修飾キー単独を除く)押下が awase の回復キーだったなら、その窓。
    last_recovery_window: Option<RepeatWindow>,
}

/// [`RecoveryRepeat::note_key_down`] に渡す、打鍵の事実。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatKeyFacts {
    /// awase が持つ回復キー(エンジン ON キー・修飾付きの `keys.ime_on`)の押下なら、押した窓。他のキーは `None`。
    pub recovery_window: Option<RepeatWindow>,
    /// 自動リピートの Down か。
    pub auto_repeat: bool,
    /// 修飾キー単独の押下か。
    pub modifier_only: bool,
}

impl RecoveryRepeat {
    /// 物理キーの Down ごとに呼ぶ。戻り値: この押下が回復キーの 2 回目以降(同じ窓で続けて押した)か。
    pub fn note_key_down(&mut self, f: RepeatKeyFacts) -> bool {
        if f.auto_repeat || f.modifier_only {
            return false;
        }
        let consecutive =
            f.recovery_window.is_some() && f.recovery_window == self.last_recovery_window;
        self.last_recovery_window = f.recovery_window;
        consecutive
    }

    /// エンジンの打鍵処理(`kp_run_inner`)より前に返ったキーの押下(NonText の窓・`[[keymap]]` に一致したキー・
    /// `[[post_bypass]]` のキー・入れ子の再注入)。回復キーではないので続きを切る。自動リピート・修飾キー単独は数えない。
    pub fn note_other_key_down(&mut self, auto_repeat: bool, modifier_only: bool) {
        let _ = self.note_key_down(RepeatKeyFacts {
            recovery_window: None,
            auto_repeat,
            modifier_only,
        });
    }

    /// フォーカスの変化(別のプロセスへの切り替え、`ir_notify_focus_changed`)で続きを切る。同じプロセスの中の窓の移動は
    /// [`Self::note_key_down`] の窓の比較が切る(この入口は保険)。
    pub fn reset_on_focus_change(&mut self) {
        self.last_recovery_window = None;
    }

    /// キー以外の回復(トレイの「状態をリセット」、`target` はメニューを開く前のフォーカスの窓)。トレイ同士で、同じ対象の窓の
    /// ときだけ続きとみなす。戻り値は [`Self::note_key_down`] と同じ。
    pub fn note_tray_reset(&mut self, target: isize) -> bool {
        self.note_key_down(RepeatKeyFacts {
            recovery_window: Some(RepeatWindow::TrayTarget(target)),
            auto_repeat: false,
            modifier_only: false,
        })
    }
}

/// panic_reset とトレイの「状態をリセット」が共有する後始末(`Runtime::reset_input_state_head`)の IME への宛先(ADR-294 決定8)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetTarget {
    /// その時点の前面の窓(フォーカス)。キーで呼ぶ panic_reset だけ(前面がユーザーの窓)。
    Foreground,
    /// 控えておいた窓(トレイではメニューを開く前のフォーカスの窓)。トレイの操作中の前面はトレイ自身かメニューの一時ウィンドウ
    /// なので(`tray.rs::MENU_TARGET_HWND` の doc、2026-07-24 の実機)、前面を宛先にしない。
    Window(isize),
    /// 宛先が無い(トレイで窓を控えられなかった)。IME への後始末の書き込みはしない。
    Nothing,
}

/// 後始末を呼ぶ入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetCaller {
    /// IME 関連キー連打の panic_reset。
    PanicReset,
    /// トレイの「状態をリセット」(`captured` はメニューを開く前に控えた窓、0 は無し)。
    TrayReset,
}

/// 後始末の宛先を決める。トレイは決して前面を宛先にしない。
#[must_use]
pub const fn reset_target(caller: ResetCaller, captured: Option<isize>) -> ResetTarget {
    match (caller, captured) {
        (ResetCaller::PanicReset, _) => ResetTarget::Foreground,
        (ResetCaller::TrayReset, Some(h)) if h != 0 => ResetTarget::Window(h),
        (ResetCaller::TrayReset, _) => ResetTarget::Nothing,
    }
}

/// awase が持つ回復キーの belief の書き方(ADR-294 決定2・決定4′・決定7・決定9)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryBeliefWrite {
    /// 開く方向(開・かな)か、閉じる方向(閉、決定9)か([`RecoveryTrigger::opens_ime`])。閉じる方向は入力モードを書かず
    /// (`overwrite_mode` を見ない)、閉の明示意図を必ず書いて旧・Z の追跡の段階を消す。
    pub open: bool,
    /// 入力モードをかなへ上書きするか([`overwrites_input_mode`])。
    pub overwrite_mode: bool,
    /// この回復で IME へ書き込むか([`RecoveryPlan::ime_write`])。書くなら追跡の段階を消す(決定7)。
    pub ime_write: bool,
}

/// 回復の開の明示意図(`UserImeSetIntent`)を書くか(ADR-294 決定7、所有者の決定)。`UserImeSetIntent` の reduce は旧・Z の両方の
/// 追跡の段階(`KeyTrack::stage`)を `None` に消す。
///
/// - IME へ書き込むとき(`ime_write`)は必ず書く: 段階は belief が開である前提で進むので、入力が終わっていても(マウスでの確定・
///   Tab 等)入力中のまま残ることがある。残ると回復キーの 1 回目が書かず、ADR-295(入力中は IMM 系の閉の読みを保留する)が
///   閉の読みを保留し続ける。
/// - 入力中とみなして書かない(1 回目)ときは、旧・Z の両方が既に開で入力中の段階を追跡していれば書かない(段階を消さない)。
#[must_use]
pub const fn writes_open_intent(ime_write: bool, both_open: bool, composing_stage: bool) -> bool {
    ime_write || !(both_open && composing_stage)
}

/// 回復の belief の書き込みで、明示意図(`UserImeSetIntent{Command}`、向きは `write.open`)を書くか(決定7・決定9)。
/// 開く方向は [`writes_open_intent`]。閉じる方向は常に書く(入力中でも IME へ閉を書くので、旧・Z の追跡の段階を残さない)。
#[must_use]
pub const fn recovery_writes_intent(
    write: RecoveryBeliefWrite,
    both_open: bool,
    composing_stage: bool,
) -> bool {
    !write.open || writes_open_intent(write.ime_write, both_open, composing_stage)
}

/// 押下の書き込みで `applied` を未知にするか(ADR-208 D1 の `engine_press_unknowns_applied` に ADR-294 決定2(U1) を重ねる)。
/// 回復キーの押下の書き込み(`recovery_press`: 開く方向の開、閉じる方向〈決定9〉の閉)は実質 TSF ネイティブの窓でも未知にする
/// (already-matched の省略をしない)。
#[must_use]
pub const fn press_unknowns_applied(engine_unknowns_applied: bool, recovery_press: bool) -> bool {
    engine_unknowns_applied || recovery_press
}

/// 回復キーが入力モードの belief をかなへ上書きしてよいか(ADR-294 決定4′)。
///
/// 閉じていた GJI は閉→開で変換モードを保持する(BUG-159)。awase が英数を追跡している(`gji_retains_tracked_eisu`)
/// 閉の GJI では、開けても英数のままで、閉の IME へはひらがなキーを送らない(決定2b)ので、かなへ上書きすると
/// NICOLA のかながリテラルで出る(develop では正しく英数のままだった場面の退行)。段階2(開の後にひらがなを書く順序づけ)
/// までは、この組だけ従来どおり上書きしない。
#[must_use]
pub const fn overwrites_input_mode(was_open_before: bool, gji_retains_tracked_eisu: bool) -> bool {
    was_open_before || !gji_retains_tracked_eisu
}

/// 回復の後の入力モード(開・かな)。`InputModeApplied { strategy: RecoveryKey }` で旧・Z の両方へ書く。
pub const RECOVERED_MODE: InputModeState = InputModeState::AssumedRomaji {
    reason: AssumedReason::RecoveryKey,
};

/// 物理のひらがなキーの予測の結果から、回復するかを決める(ADR-294 決定3)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiraganaKeyRecovery {
    /// 表に行が無い(分からない): 開・ひらがなとみなして回復する([`assumed_hiragana_prediction`] を予測として使う)。
    AssumeOpenKana,
    /// 表が開・かなを示す: 表の予測のまま回復する。
    TableOpenKana,
    /// 表が開・かな以外(トグルで英数へ・閉など)を示す: 表に従い、回復しない。
    FollowTable,
}

/// 予測の効果が「開・かな」か(開閉が閉でなく、入力モードがかな)。開閉の予測が無いときは打鍵前の開(`open_before`)で見る。
#[must_use]
pub const fn effect_is_open_kana(effect: &PredictedEffect, open_before: bool) -> bool {
    let open = match effect.open {
        Some(o) => o,
        None => open_before,
    };
    open && matches!(
        effect.mode,
        Some(InputModeState::ObservedRomaji | InputModeState::AssumedRomaji { .. })
    )
}

/// ひらがなキーの予測(`None` = 予測なし)から回復するかを決める。
#[must_use]
pub const fn hiragana_key_recovery(
    prediction: Option<&PredictedEffect>,
    open_before: bool,
) -> HiraganaKeyRecovery {
    match prediction {
        None => HiraganaKeyRecovery::AssumeOpenKana,
        Some(effect) if effect.is_noop() => HiraganaKeyRecovery::AssumeOpenKana,
        Some(effect) if effect_is_open_kana(effect, open_before) => {
            HiraganaKeyRecovery::TableOpenKana
        }
        Some(_) => HiraganaKeyRecovery::FollowTable,
    }
}

/// 表に行が無いひらがなキーを「開・ひらがな」とみなす予測(ADR-294 決定3、所有者の決定)。
/// 追跡の変換モードはひらがな(C19)、段階は打鍵前のまま(入力中の F2 は未確定文字を確定しない)。
#[must_use]
pub const fn assumed_hiragana_prediction(track_before: KeyTrack) -> Prediction {
    Prediction {
        effect: PredictedEffect {
            open: Some(true),
            mode: Some(InputModeState::AssumedRomaji {
                reason: AssumedReason::KeyEffectPrediction,
            }),
        },
        track: KeyTrack {
            conv: Some(Conv::C19),
            stage: track_before.stage,
        },
    }
}

/// awase が持つ回復キーの、ひらがなへの書き込みの手段(ADR-294 決定2)。開の書き込みは Engine の `SetOpen`(押下 ID 付き)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeWritePlan {
    /// IMC の読み書き(NATIVE|FULLSHAPE|ROMAN を立て KATAKANA を落とす)。IMM が効かない窓では効かないが害も無い
    /// (既存の Ctrl+変換 のリセット〈`kp_reset_to_hiragana_romaji_capsoff`〉と同じ)。
    pub imc: bool,
    /// IME 自身のひらがなキー(scan 付き VK_DBE_HIRAGANA)を送る。
    pub hiragana_key: bool,
}

/// ひらがなキーを送ってよいかの事実。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeWriteFacts {
    /// 今の IME(GJI / MS-IME 系)。
    pub ime: ImeKindId,
    /// MS-IME 本体と CLSID で同定できたか(ATOK 等の互換 IME を除く)。
    pub ms_ime_native: bool,
    /// GJI のひらがなキーが開いた IME をかなへ SET するか(`key_effect_predictor::hiragana_key_is_set`)。
    pub gji_hiragana_key_is_set: Option<bool>,
    /// 回復の前に belief が開だったか。閉の IME にひらがなキーを送るとかなロックの同族のハザードがある
    /// (BUG-15 追補7。`kp_restore_kana_from_half_width` と同じ条件)。
    pub was_open_before: bool,
    /// Win・Alt が押下中か(`hook::ime_mode_key_injection_blocked_by_modifier`)。
    pub blocking_modifier_held: bool,
}

/// ひらがなへの書き込みの手段を決める。ひらがなキーは、開いていた IME で、そのキーがかなへ SET すると分かるときだけ。
#[must_use]
pub const fn plan_mode_write(f: &ModeWriteFacts) -> ModeWritePlan {
    let key_sets_kana = match f.ime {
        ImeKindId::MsIme => f.ms_ime_native,
        ImeKindId::Gji => matches!(f.gji_hiragana_key_is_set, Some(true)),
    };
    ModeWritePlan {
        imc: true,
        hiragana_key: key_sets_kana && f.was_open_before && !f.blocking_modifier_held,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::key_effect_predictor::Stage;

    fn ev() -> CompositionEvidence {
        CompositionEvidence::default()
    }

    #[test]
    fn any_single_evidence_means_composing() {
        assert!(!ev().may_be_composing());
        let cases = [
            CompositionEvidence {
                observed_composing: true,
                ..ev()
            },
            CompositionEvidence {
                tracked_stage: Stage::Typing,
                ..ev()
            },
            CompositionEvidence {
                z_tracked_stage: Stage::ConvSpace,
                ..ev()
            },
            CompositionEvidence {
                tracked_stage: Stage::Indeterminate,
                ..ev()
            },
            CompositionEvidence {
                gji_candidate_visible: true,
                ..ev()
            },
            CompositionEvidence {
                gji_recent_write: true,
                ..ev()
            },
        ];
        for c in cases {
            assert!(c.may_be_composing(), "{c:?}");
        }
    }

    #[test]
    fn awase_owned_keys_write_only_when_not_composing_and_hiragana_never_writes() {
        let composing = CompositionEvidence {
            observed_composing: true,
            ..ev()
        };
        let plan = |ime_write, cancel_composition| RecoveryPlan {
            inner: true,
            ime_write,
            cancel_composition,
        };
        for t in [RecoveryTrigger::EngineOnKey, RecoveryTrigger::ImeOnCombo] {
            assert_eq!(plan_recovery(t, &ev(), false), plan(true, false));
            assert_eq!(plan_recovery(t, &composing, false), plan(false, false));
        }
        // 決定9: 閉じる方向は入力中でも 1 回で書き、未確定の文字を awase から取り消さない。
        for e in [ev(), composing] {
            for consecutive in [false, true] {
                assert_eq!(
                    plan_recovery(RecoveryTrigger::ImeOffCombo, &e, consecutive),
                    plan(true, false)
                );
            }
        }
        for e in [ev(), composing] {
            assert_eq!(
                plan_recovery(RecoveryTrigger::HiraganaKey, &e, true),
                plan(false, false)
            );
        }
        // 決定8: トレイは入力中でも書き、入力中なら先に未確定の文字を取り消す。続けて押したかは見ない。
        for consecutive in [false, true] {
            assert_eq!(
                plan_recovery(RecoveryTrigger::TrayReset, &ev(), consecutive),
                plan(true, false)
            );
            assert_eq!(
                plan_recovery(RecoveryTrigger::TrayReset, &composing, consecutive),
                plan(true, true)
            );
        }
    }

    /// `general.recovery_while_composing`: 入力中の開く方向の回復キーだけが変わり、入力中でないとき・閉じる方向・ひらがなキー・
    /// トレイは設定に依らない。既定（`SecondPress`）は `plan_recovery` と同じ。
    #[test]
    fn while_composing_policy_changes_only_opening_keys_while_composing() {
        use awase::config::RecoveryWhileComposing::{FirstPress, Never, SecondPress};
        let composing = CompositionEvidence {
            tracked_stage: Stage::Typing,
            ..ev()
        };
        let triggers = [
            RecoveryTrigger::EngineOnKey,
            RecoveryTrigger::ImeOnCombo,
            RecoveryTrigger::ImeOffCombo,
            RecoveryTrigger::HiraganaKey,
            RecoveryTrigger::TrayReset,
        ];
        for t in triggers {
            for e in [ev(), composing] {
                for consecutive in [false, true] {
                    assert_eq!(
                        plan_recovery_with(t, &e, consecutive, SecondPress),
                        plan_recovery(t, &e, consecutive),
                        "既定は従来と同じ: {t:?} consecutive={consecutive}"
                    );
                    let opening = matches!(
                        t,
                        RecoveryTrigger::EngineOnKey | RecoveryTrigger::ImeOnCombo
                    );
                    if !opening || !e.may_be_composing() {
                        for p in [FirstPress, Never] {
                            assert_eq!(
                                plan_recovery_with(t, &e, consecutive, p),
                                plan_recovery(t, &e, consecutive),
                                "{t:?} {p:?} は設定に依らない"
                            );
                        }
                    }
                }
            }
        }
        for t in [RecoveryTrigger::EngineOnKey, RecoveryTrigger::ImeOnCombo] {
            for consecutive in [false, true] {
                assert!(plan_recovery_with(t, &composing, consecutive, FirstPress).ime_write);
                assert!(!plan_recovery_with(t, &composing, consecutive, Never).ime_write);
                assert!(!plan_recovery_with(t, &composing, consecutive, Never).cancel_composition);
                assert!(
                    !plan_recovery_with(t, &composing, consecutive, FirstPress).cancel_composition
                );
            }
        }
    }

    /// 決定6(U4(a)): 1 回目は入力中で書かない、続けて押した 2 回目は書く。間に文字キーを挟むと切れる。リピート・修飾キー単独は
    /// 数えない。種類の違う回復キーも続けて押したとみなす。
    #[test]
    fn second_consecutive_press_writes_even_while_composing() {
        let composing = CompositionEvidence {
            tracked_stage: Stage::Typing,
            ..ev()
        };
        const A: RepeatWindow = RepeatWindow::Foreground(0xA);
        const B: RepeatWindow = RepeatWindow::Foreground(0xB);
        let key = |window: Option<RepeatWindow>, auto_repeat, modifier_only| RepeatKeyFacts {
            recovery_window: window,
            auto_repeat,
            modifier_only,
        };
        let mut r = RecoveryRepeat::default();
        let first = r.note_key_down(key(Some(A), false, false));
        assert!(!first);
        assert!(!plan_recovery(RecoveryTrigger::EngineOnKey, &composing, first).ime_write);
        // リピートと修飾キー単独の押し直しは数えない。
        assert!(!r.note_key_down(key(Some(A), true, false)));
        assert!(!r.note_key_down(key(None, false, true)));
        let second = r.note_key_down(key(Some(A), false, false));
        assert!(second, "種類の違う回復キーでも同じ窓なら 2 回目");
        assert!(plan_recovery(RecoveryTrigger::ImeOnCombo, &composing, second).ime_write);
        // 間に文字キーを挟むと切れる。
        assert!(!r.note_key_down(key(None, false, false)));
        assert!(!r.note_key_down(key(Some(A), false, false)));
        // 別の窓(同じプロセスの別の窓・タブを含む)で押すと切れる。
        assert!(
            !r.note_key_down(key(Some(B), false, false)),
            "窓 B の 1 回目"
        );
        assert!(
            r.note_key_down(key(Some(B), false, false)),
            "窓 B で続けて 2 回目"
        );
        // フォーカスの変化の入口でも切れる。
        r.reset_on_focus_change();
        assert!(!r.note_key_down(key(Some(B), false, false)));
        // エンジンより前に返ったキー(NonText の窓等)も他のキーとして切る。リピート・修飾キー単独は切らない。
        r.note_other_key_down(true, false);
        r.note_other_key_down(false, true);
        assert!(r.note_key_down(key(Some(B), false, false)));
        r.note_other_key_down(false, false);
        assert!(!r.note_key_down(key(Some(B), false, false)));
        // トレイはトレイ同士・同じ対象の窓だけ続きとみなす(キーの後のトレイは 1 回目)。
        assert!(!r.note_tray_reset(0xB));
        assert!(r.note_tray_reset(0xB));
        assert!(!r.note_tray_reset(0xC));
        assert!(!r.note_key_down(key(Some(RepeatWindow::Foreground(0xC)), false, false)));
        // ひらがなキーは続けて押しても書かない。
        assert!(!plan_recovery(RecoveryTrigger::HiraganaKey, &ev(), true).ime_write);
    }

    /// 決定9: 閉じる方向だけが開かない方向で、続けて押したかの追跡に数えない。
    #[test]
    fn ime_off_combo_closes_and_does_not_count_for_repeat() {
        assert!(!RecoveryTrigger::ImeOffCombo.opens_ime());
        assert!(!RecoveryTrigger::ImeOffCombo.counts_for_repeat());
        assert!(RecoveryTrigger::ImeOffCombo.awase_owned());
        for t in [
            RecoveryTrigger::EngineOnKey,
            RecoveryTrigger::ImeOnCombo,
            RecoveryTrigger::TrayReset,
            RecoveryTrigger::HiraganaKey,
        ] {
            assert!(t.opens_ime(), "{t:?}");
        }
        assert!(!RecoveryTrigger::HiraganaKey.counts_for_repeat());
    }

    /// U1: 回復キーの押下は TsfNative(D1 が止まっている窓)でも applied を未知にする。他の押下は変えない。
    #[test]
    fn recovery_open_unknowns_applied_even_where_d1_is_held() {
        assert!(press_unknowns_applied(false, true));
        assert!(press_unknowns_applied(true, false));
        assert!(!press_unknowns_applied(false, false));
    }

    /// 決定8(PR #965 の 4 回目のレビュー): トレイの後始末は前面(トレイ自身・メニュー)ではなく控えた窓へ書く。
    #[test]
    fn tray_reset_never_targets_the_foreground() {
        assert_eq!(
            reset_target(ResetCaller::PanicReset, None),
            ResetTarget::Foreground
        );
        assert_eq!(
            reset_target(ResetCaller::TrayReset, Some(0x1234)),
            ResetTarget::Window(0x1234)
        );
        assert_eq!(
            reset_target(ResetCaller::TrayReset, None),
            ResetTarget::Nothing
        );
        assert_eq!(
            reset_target(ResetCaller::TrayReset, Some(0)),
            ResetTarget::Nothing
        );
    }

    /// 決定8: かな入力モードの検出は、既存のヒステリシスの警告か OS のかな入力ロックだけ。
    #[test]
    fn kana_input_is_detected_by_hysteresis_or_os_kana_lock() {
        use awase::engine::KanaLockReading;
        assert!(kana_input_detected(true, KanaLockReading::Unknown));
        assert!(kana_input_detected(false, KanaLockReading::On));
        assert!(!kana_input_detected(false, KanaLockReading::Off));
        assert!(!kana_input_detected(false, KanaLockReading::Unknown));
    }

    /// 決定7: IME へ書き込むときは段階を消す(開の明示意図を書く)。書かない 1 回目は、両方開で入力中の段階があれば消さない。
    #[test]
    fn open_intent_is_written_whenever_the_ime_is_written() {
        assert!(writes_open_intent(true, true, true));
        assert!(!writes_open_intent(false, true, true));
        assert!(writes_open_intent(false, false, true));
        assert!(writes_open_intent(false, true, false));
    }

    /// 決定9: 閉じる方向は、IME へ書くか・両方開か・入力中の段階かに依らず、閉の明示意図を書く。
    #[test]
    fn close_recovery_always_writes_the_intent() {
        for (ime_write, both_open, composing_stage) in [
            (true, true, true),
            (false, true, true),
            (false, false, false),
        ] {
            let close = RecoveryBeliefWrite {
                open: false,
                overwrite_mode: false,
                ime_write,
            };
            assert!(recovery_writes_intent(close, both_open, composing_stage));
            let open = RecoveryBeliefWrite {
                open: true,
                ..close
            };
            assert_eq!(
                recovery_writes_intent(open, both_open, composing_stage),
                writes_open_intent(ime_write, both_open, composing_stage)
            );
        }
    }

    /// 決定4′: 閉の GJI で英数を追跡しているときだけ、入力モードを上書きしない(BUG-159)。
    #[test]
    fn closed_gji_with_tracked_eisu_keeps_the_mode() {
        assert!(overwrites_input_mode(true, true));
        assert!(overwrites_input_mode(false, false));
        assert!(!overwrites_input_mode(false, true));
    }

    #[test]
    fn gji_recent_write_window() {
        assert!(!gji_wrote_recently(0, 10_000, 500));
        assert!(gji_wrote_recently(9_600, 10_000, 500));
        assert!(!gji_wrote_recently(9_500, 10_000, 500));
    }

    #[test]
    fn hiragana_key_without_row_is_assumed_open_kana() {
        assert_eq!(
            hiragana_key_recovery(None, false),
            HiraganaKeyRecovery::AssumeOpenKana
        );
        let noop = PredictedEffect {
            open: None,
            mode: None,
        };
        assert_eq!(
            hiragana_key_recovery(Some(&noop), true),
            HiraganaKeyRecovery::AssumeOpenKana
        );
        let p = assumed_hiragana_prediction(KeyTrack {
            conv: Some(Conv::C10),
            stage: Stage::Typing,
        });
        assert_eq!(p.effect.open, Some(true));
        assert!(effect_is_open_kana(&p.effect, false));
        assert_eq!(p.track.conv, Some(Conv::C19));
        assert_eq!(p.track.stage, Stage::Typing, "入力中の段階は変えない");
    }

    #[test]
    fn hiragana_key_follows_a_table_row_that_is_not_open_kana() {
        let kana = PredictedEffect {
            open: Some(true),
            mode: Some(RECOVERED_MODE),
        };
        assert_eq!(
            hiragana_key_recovery(Some(&kana), false),
            HiraganaKeyRecovery::TableOpenKana
        );
        // 開閉の予測なし・かな: 打鍵前が開ならかな、閉なら回復しない。
        let mode_only = PredictedEffect {
            open: None,
            mode: Some(RECOVERED_MODE),
        };
        assert_eq!(
            hiragana_key_recovery(Some(&mode_only), true),
            HiraganaKeyRecovery::TableOpenKana
        );
        assert_eq!(
            hiragana_key_recovery(Some(&mode_only), false),
            HiraganaKeyRecovery::FollowTable
        );
        // トグル(ATOK 型、かな→英数)。
        let toggle = PredictedEffect {
            open: Some(true),
            mode: Some(InputModeState::ObservedEisu),
        };
        assert_eq!(
            hiragana_key_recovery(Some(&toggle), true),
            HiraganaKeyRecovery::FollowTable
        );
    }

    #[test]
    fn hiragana_key_is_sent_only_when_it_sets_kana_on_an_open_ime() {
        let base = ModeWriteFacts {
            ime: ImeKindId::Gji,
            ms_ime_native: false,
            gji_hiragana_key_is_set: Some(true),
            was_open_before: true,
            blocking_modifier_held: false,
        };
        assert!(plan_mode_write(&base).hiragana_key);
        assert!(plan_mode_write(&base).imc);
        for f in [
            ModeWriteFacts {
                gji_hiragana_key_is_set: Some(false),
                ..base
            },
            ModeWriteFacts {
                gji_hiragana_key_is_set: None,
                ..base
            },
            ModeWriteFacts {
                was_open_before: false,
                ..base
            },
            ModeWriteFacts {
                blocking_modifier_held: true,
                ..base
            },
            ModeWriteFacts {
                ime: ImeKindId::MsIme,
                ms_ime_native: false,
                ..base
            },
        ] {
            assert!(!plan_mode_write(&f).hiragana_key, "{f:?}");
        }
        assert!(
            plan_mode_write(&ModeWriteFacts {
                ime: ImeKindId::MsIme,
                ms_ime_native: true,
                gji_hiragana_key_is_set: None,
                ..base
            })
            .hiragana_key
        );
    }
}
