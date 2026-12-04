#!/usr/bin/env python3
"""layout/*.yab → docs/layouts.html・docs/layouts.en.html を生成する(標準ライブラリのみ)。

使い方:
  python3 scripts/gen_layouts.py           # 書き出す
  python3 scripts/gen_layouts.py --check   # 生成結果と違えば失敗する
"""

import sys
from html import escape
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BASE = "nicola_keytop"
FACES = {
    "ローマ字シフト無し": "plain",
    "ローマ字左親指シフト": "left",
    "ローマ字右親指シフト": "right",
    "ローマ字小指シフト": "pinky",
}
KANA = dict(
    p.split(":")
    for p in (
        "a:あ i:い u:う e:え o:お ka:か ki:き ku:く ke:け ko:こ sa:さ si:し su:す se:せ so:そ "
        "ta:た ti:ち tu:つ te:て to:と na:な ni:に nu:ぬ ne:ね no:の ha:は hi:ひ fu:ふ he:へ ho:ほ "
        "ma:ま mi:み mu:む me:め mo:も ya:や yu:ゆ yo:よ ra:ら ri:り ru:る re:れ ro:ろ wa:わ wo:を nn:ん "
        "ga:が gi:ぎ gu:ぐ ge:げ go:ご za:ざ zi:じ zu:ず ze:ぜ zo:ぞ da:だ di:ぢ du:づ de:で do:ど "
        "ba:ば bi:び bu:ぶ be:べ bo:ぼ pa:ぱ pi:ぴ pu:ぷ pe:ぺ po:ぽ vu:ゔ "
        "la:ぁ li:ぃ lu:ぅ le:ぇ lo:ぉ lya:ゃ lyu:ゅ lyo:ょ ltu:っ"
    ).split()
)


def cell(s):
    """.yab の 1 セルを表示文字にする。未知の書き方は KeyError で止める。"""
    s = s.strip()
    if s.endswith("+CV4D"):
        return cell(s[: -len("+CV4D")]) + "+"
    if s == "無":
        return ""
    if s in ("後", "逃"):
        return {"後": "BS", "逃": "Esc"}[s]
    if len(s) >= 3 and s[0] == s[-1] == "'":
        return s[1:-1]
    return KANA["".join(chr(ord(c) - 0xFEE0) if "ａ" <= c <= "ｚ" else c for c in s)]


def load(name):
    faces, cur = {}, None
    for line in (ROOT / "layout" / f"{name}.yab").read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith(";"):
            continue
        if line.startswith("["):
            cur = faces.setdefault(FACES[line.strip("[]")], [])
        elif cur is not None:
            cur.append([cell(c) for c in line.split(",")])
    if set(faces) != set(FACES.values()) or any(len(f) != 4 for f in faces.values()):
        raise SystemExit(f"{name}: 面か行の数が想定と違います")
    return faces


KEY, GAP, INDENT = 54, 5, (0, 27, 41, 66)


def label(x, y, text, cls):
    if text in ("BS", "Esc"):
        cls += " sp"
    return f'<text class="{cls}" x="{x}" y="{y}">{escape(text)}</text>' if text else ""


def board(name, L, t, base=None, pinky=False):
    out, right = [], 0
    for r in range(4):
        for c in range(len(L["plain"][r])):
            x, y = INDENT[r] + c * (KEY + GAP) + 1, r * (KEY + GAP) + 1
            right = max(right, x + KEY)
            if pinky:
                body, diff = label(x + KEY / 2, y + 35, L["pinky"][r][c], "p"), False
            else:
                p, le, ri = (L[f][r][c] for f in ("plain", "left", "right"))
                diff = base is not None and [p, le, ri] != [base[f][r][c] for f in ("plain", "left", "right")]
                commit = p.endswith("+") and len(p) > 1
                p = p[:-1] if commit else p
                body = label(x + 13, y + 20, le, "lt") + label(x + KEY - 13, y + 20, ri, "rt")
                body += label(x + (19 if commit else KEY / 2), y + 45, p, "p")
                if commit:
                    body += f'<text class="cm" x="{x + 38}" y="{y + 44}">{t["commit"]}</text>'
            cls = "key diff" if diff else "key"
            out.append(f'<rect class="{cls}" x="{x}" y="{y}" width="{KEY}" height="{KEY}" rx="7"/>{body}')
    h, i = 4 * (KEY + GAP) - GAP + 2, f"k-{name}{'-pinky' if pinky else ''}"
    title = t["pinky_title"] if pinky else t["board_title"].format(name)
    return (
        f'<div class="kb"><svg viewBox="0 0 {right + 1} {h}" role="img" aria-labelledby="{i}">'
        f'<title id="{i}">{title}</title>\n' + "\n".join(out) + "</svg></div>"
    )


ORDER = ["nicola_keytop", "nicola", "nicola_kakutei", "nicola_us", "nicola_f", "nicola_kb232"]

JA = dict(
    lang="ja", file="layouts.html", other="layouts.en.html", other_label="English", suffix="",
    nav=["トップ", "使い方", "配列", "内部動作", "更新履歴"], brand="awase（合わせ）",
    title="同梱のキー配列", page="同梱のキー配列 — awase（合わせ）",
    meta="awase に同梱している NICOLA（親指シフト）配列 6 種類の図と選び方。",
    lead="awase には、NICOLA（親指シフト）配列が 6 種類入っています。かなの位置はどれも同じで、主に記号と右端のキーが違います。",
    choose="どれを選ぶか", th=["お使いのキーボード", "配列", "特徴"],
    commit="確定", board_title="{} の配列図", pinky_title="小指シフトの配列図",
    read="図の読み方",
    read_body="1 つのキーに 3 つの文字を書いています。下の大きい文字は単独で押したとき、左上は左親指キーと、右上は右親指キーと同時に押したときの文字です。空いているところは、割り当てがありません。",
    sample=["左親指と同時", "右親指と同時", "単独"],
    diff="青い枠のキーは、既定の <code>nicola_keytop</code> と違うところです。",
    switch="切り替え方",
    switch_body=["設定画面の「全般設定」タブで「レイアウト」を選び、「適用」を押します。", "トレイアイコンの右クリックメニューからも選べます。",
                 "自分で書き換えたいときは、設定画面の「配列編集」タブを使います（<a href=\"usage.html#settings\">使い方</a>）。"],
    switch_note="アップデートしても、選んでいる配列は変わりません。以前の既定だった <code>nicola</code> をお使いの場合、<code>nicola_keytop</code> にするには自分で切り替えます。",
    pinky="小指シフト（Shift キー）の面",
    pinky_body="JIS キーボード用の 5 種類で同じです。<code>nicola_us</code> は、US キーボードに無い右端のキーを除いて同じです。",
    sym="記号の多くは IME を通して送ります。そのため、実際に出る文字は IME の記号の設定で変わることがあります。",
    src="配列ファイルを見る",
    info={
        "nicola_keytop": ("標準的な JIS キーボード", "新規インストールの既定。右端のキーは刻印どおりの記号",
            ["NICOLA の規格が決めていない右端のキーに、JIS キーボードの刻印どおりの記号（［ ］ ： ＾ ￥）を割り当てています。",
             "＠ は、親指キーと同時に押したときに出ます。単独で押すと「、」です。"]),
        "nicola": ("標準的な JIS キーボード", "「ん」の右の 2 キーが Backspace と Esc",
            ["v1.16.1 以前の既定です。「ん」の右の 2 キー（刻印は「：」と「］」）を、Backspace と Esc として使います。ホームポジションのまま文字を消せます。",
             "右端のほかのキーは空いています。"]),
        "nicola_kakutei": ("標準的な JIS キーボード", "「。」「、」を打つと、その場で確定",
            ["<code>nicola_keytop</code> との違いは「。」と「、」だけです。文字を出した直後に Ctrl+M を送り、変換を確定します。やまぶき・やまぶきR・DvorakJ の「句読点で確定」と同じ考え方です。",
             "IME で Ctrl+M が「全確定」に割り当てられている必要があります。Ctrl+M を別の機能に使うアプリでは競合します。",
             "打鍵列機能（既定で有効）を使います。"]),
        "nicola_us": ("US キーボード", "US に無いキーを除いた配列。親指キーは Alt か Space",
            ["<code>nicola</code> から、US キーボードに無いキーを除いたものです。「ん」の右のキーは Backspace です。",
             "US キーボードには無変換・変換キーがありません。設定画面で、左右の Alt か Space を親指キーにします。",
             "設定画面の「キーボード配列」も US に切り替えてください。"]),
        "nicola_f": ("富士通の親指シフトキーボード（FKB7628-801 など）", "後退・取消の専用キーがある機種用",
            ["「ん」の右に「後退」「取消」の専用キーがある機種用です。この 2 キーは元から Backspace と Esc として働くので、配列では空けています。",
             "右端の記号（＾ ￥ ［）は、実機での確認が取れていません。", "「キーボード配列」は JIS のままで使います。"]),
        "nicola_kb232": ("富士通 FMV-KB232", "「、」や ＠ の位置がこの機種に固有",
            ["「、」が「ん」の右にあるなど、記号の位置がほかの機種と違います。",
             "利用者 1 名の実機から提供された配列です。個体や型番によって、記号の位置が合わないことがあります。", "「キーボード配列」は JIS のままで使います。"]),
    },
)

EN = dict(
    lang="en", file="layouts.en.html", other="layouts.html", other_label="日本語", suffix=".en",
    nav=["Home", "Usage", "Layouts", "Internals", "Changelog"], brand="awase (合わせ)",
    title="Bundled layouts", page="Bundled layouts — awase (合わせ)",
    meta="Diagrams of the six NICOLA (thumb-shift) layouts bundled with awase, and how to choose one.",
    lead="awase comes with six NICOLA (thumb-shift) layouts. The kana are in the same places in all of them; the differences are mainly in the symbols and the keys at the right edge.",
    choose="Which one to choose", th=["Your keyboard", "Layout", "What is different"],
    commit="+OK", board_title="Diagram of {}", pinky_title="Diagram of the little-finger shift face",
    read="How to read the diagrams",
    read_body="Each key shows three characters. The large one at the bottom is what you get by pressing the key alone. The top left is with the left thumb key, and the top right is with the right thumb key. Blanks are unassigned.",
    sample=["With left thumb", "With right thumb", "Alone"],
    diff="Keys with a blue outline differ from the default, <code>nicola_keytop</code>.",
    switch="How to switch",
    switch_body=["In the settings window, choose the layout on the General Settings tab and press Apply.", "You can also choose it from the tray icon's right-click menu.",
                 "To change a layout yourself, use the Layout Editor tab in the settings window (<a href=\"usage.en.html#settings\">Usage</a>)."],
    switch_note="Updating awase does not change the layout you have chosen. If you use <code>nicola</code>, the former default, switch to <code>nicola_keytop</code> yourself if you want it.",
    pinky="Little-finger shift (Shift key) face",
    pinky_body="This is the same in the five layouts for JIS keyboards. <code>nicola_us</code> is the same except for the right-edge keys that US keyboards do not have.",
    sym="Most symbols are sent through the IME, so the character you actually get can depend on the IME's symbol settings.",
    src="View the layout file",
    info={
        "nicola_keytop": ("Standard JIS keyboard", "Default for new installs. Right-edge keys give the printed symbols",
            ["The right-edge keys that the NICOLA specification leaves undefined give the symbols printed on a JIS keyboard (［ ］ ： ＾ ￥).",
             "＠ comes out when you press its key together with a thumb key. Alone, the key gives 、."]),
        "nicola": ("Standard JIS keyboard", "The two keys right of ん are Backspace and Esc",
            ["The default through v1.16.1. The two keys to the right of ん (printed ： and ］) work as Backspace and Esc, so you can delete without leaving the home position.",
             "The other right-edge keys are unassigned."]),
        "nicola_kakutei": ("Standard JIS keyboard", "Typing 。 or 、 also commits the text",
            ["Only 。 and 、 differ from <code>nicola_keytop</code>. Right after the character, awase sends Ctrl+M to commit the conversion (marked +OK in the diagram). It is the same idea as \"confirm on punctuation\" in Yamabuki, Yamabuki R and DvorakJ.",
             "Ctrl+M must be assigned to \"confirm all\" in your IME. It conflicts with apps that use Ctrl+M for something else.",
             "It uses the keystroke-sequence feature, which is on by default."]),
        "nicola_us": ("US keyboard", "Without the keys US keyboards lack. Thumb keys are Alt or Space",
            ["This is <code>nicola</code> without the keys that US keyboards do not have. The key to the right of ん is Backspace.",
             "US keyboards have no Muhenkan or Henkan key. In the settings window, set the left and right Alt keys, or Space, as thumb keys.",
             "Also switch the keyboard layout in the settings window to US."]),
        "nicola_f": ("Fujitsu thumb-shift keyboard (FKB7628-801 etc.)", "For models with dedicated 後退 and 取消 keys",
            ["For models with dedicated 後退 (Backspace) and 取消 (Cancel) keys to the right of ん. Those two already work as Backspace and Esc, so the layout leaves them unassigned.",
             "The right-edge symbols (＾ ￥ ［) have not been confirmed on a real keyboard.", "Leave the keyboard layout setting on JIS."]),
        "nicola_kb232": ("Fujitsu FMV-KB232", "、 and ＠ are in places specific to this model",
            ["Symbols are in different places from other models; for example, 、 is to the right of ん.",
             "This layout was provided by one user from their own keyboard, so symbols may not match on other units or models.", "Leave the keyboard layout setting on JIS."]),
    },
)

CSS = """*,*::before,*::after{box-sizing:border-box;margin:0;padding:0}
:root{--accent:#2563EB;--bg:#fff;--bg-alt:#F8FAFC;--text:#1E293B;--text-secondary:#475569;--border:#E2E8F0;--line:#94A3B8;--soft:#DBEAFE;--lt:#B91C1C;--rt:#1D4ED8}
@media(prefers-color-scheme:dark){:root{--accent:#60A5FA;--bg:#0F172A;--bg-alt:#1E293B;--text:#E2E8F0;--text-secondary:#94A3B8;--border:#334155;--line:#64748B;--soft:#1E3A5F;--lt:#FCA5A5;--rt:#93C5FD}}
body{font-family:system-ui,-apple-system,sans-serif;line-height:1.7;color:var(--text);background:var(--bg)}
a{color:var(--accent);text-decoration:none} a:hover{text-decoration:underline}
.container{max-width:860px;margin:0 auto;padding:0 1.5rem}
.site-nav{background:var(--bg-alt);border-bottom:1px solid var(--border);padding:.75rem 1.5rem}
.site-nav .inner{max-width:860px;margin:0 auto;display:flex;flex-wrap:wrap;align-items:center;gap:.4rem 1.5rem}
.site-nav .brand{font-weight:700}
.site-nav a{font-size:.92rem;color:var(--text-secondary);white-space:nowrap} .site-nav a.active{color:var(--accent);font-weight:600}
.page-header{background:var(--bg-alt);border-bottom:1px solid var(--border);padding:3rem 1.5rem 2.2rem;text-align:center}
.page-header h1{font-size:1.9rem} .page-header p{color:var(--text-secondary);max-width:640px;margin:.6rem auto 0}
section{padding:2.6rem 0;border-bottom:1px solid var(--border);scroll-margin-top:1rem}
h2{font-size:1.35rem;margin-bottom:.7rem} p,li{color:var(--text-secondary);font-size:.95rem} ul{padding-left:1.4em;margin:.4rem 0 1rem} li{margin-bottom:.3rem}
.tw{overflow-x:auto} table{width:100%;border-collapse:collapse;font-size:.92rem}
th,td{text-align:left;vertical-align:top;padding:.6rem .8rem;border-bottom:1px solid var(--border)} td{color:var(--text-secondary)}
code{font-family:ui-monospace,Consolas,monospace;font-size:.92em;color:var(--text)}
.kb{overflow-x:auto;margin:1rem 0} .kb svg{display:block;width:100%;min-width:620px;height:auto} .sample{display:block;width:100%;max-width:400px;height:auto;margin:1rem 0}
svg text{font-family:system-ui,-apple-system,"Noto Sans JP",sans-serif;text-anchor:middle;fill:var(--text)}
svg .key{fill:var(--bg);stroke:var(--line);stroke-width:1.2} svg .diff{fill:var(--soft);stroke:var(--accent);stroke-width:2.4}
svg .p{font-size:20px;font-weight:700} svg .lt{font-size:15px;fill:var(--lt)} svg .rt{font-size:15px;fill:var(--rt)}
svg .sp{font-size:12px} svg .cm{font-size:11px;font-weight:700;fill:var(--accent)} svg .n{font-size:14px;text-anchor:start} svg .ln{stroke:var(--line);stroke-width:1.5;fill:none}
footer{text-align:center;padding:2.5rem 1.5rem;color:var(--text-secondary);font-size:.9rem;background:var(--bg-alt)}"""


def page(t, Ls):
    s, base = t["suffix"], Ls[BASE]
    hrefs = ["index", "usage", "layouts", "internals", "changelog"]
    nav = "\n".join(
        f'    <a href="{h}{s}.html"{" class=\"active\"" if h == "layouts" else ""}>{n}</a>' for h, n in zip(hrefs, t["nav"])
    )
    rows = "\n".join(
        f'<tr><td>{t["info"][n][0]}</td><td><a href="#{n}"><code>{n}</code></a></td><td>{t["info"][n][1]}</td></tr>' for n in ORDER
    )
    a, b, c = t["sample"]
    sample = (
        '<svg class="sample" viewBox="0 0 400 96" aria-hidden="true"><rect class="key" x="6" y="8" width="80" height="80" rx="9"/>'
        '<text class="lt" x="26" y="36" style="font-size:20px">え</text><text class="rt" x="66" y="36" style="font-size:20px">が</text>'
        '<text class="p" x="46" y="76" style="font-size:26px">か</text>'
        '<path class="ln" d="M26,14V2H126V14H140M66,44V48H140M62,70H140"/>'
        f'<text class="n" x="148" y="19">{a}: え</text><text class="n" x="148" y="53">{b}: が</text><text class="n" x="148" y="75">{c}: か</text></svg>'
    )
    parts = []
    for n in ORDER:
        who, _, notes = t["info"][n]
        lis = "".join(f"<li>{x}</li>" for x in notes)
        parts.append(
            f'<section id="{n}">\n<div class="container">\n<h2><code>{n}</code></h2>\n<p>{who}</p>\n'
            f'{board(n, Ls[n], t, None if n == BASE else base)}\n<ul>{lis}</ul>\n'
            f'<p><a href="https://github.com/cuzic/awase/blob/main/layout/{n}.yab">{t["src"]}</a></p>\n</div>\n</section>\n'
        )
    sw = "".join(f"<li>{x}</li>" for x in t["switch_body"])
    return f"""<!DOCTYPE html>
<!-- scripts/gen_layouts.py が layout/*.yab から生成する。直接編集しない。 -->
<html lang="{t['lang']}">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>{t['page']}</title>
<meta name="description" content="{t['meta']}">
<style>
{CSS}
</style>
</head>
<body>
<nav class="site-nav">
  <div class="inner">
    <span class="brand">{t['brand']}</span>
{nav}
    <a href="https://github.com/cuzic/awase">GitHub</a>
    <a href="{t['other']}">{t['other_label']}</a>
  </div>
</nav>
<div class="page-header"><h1>{t['title']}</h1><p>{t['lead']}</p></div>
<section id="choose"><div class="container"><h2>{t['choose']}</h2>
<div class="tw"><table><tr>{''.join(f'<th>{x}</th>' for x in t['th'])}</tr>
{rows}
</table></div></div></section>
<section id="read"><div class="container"><h2>{t['read']}</h2><p>{t['read_body']}</p>
{sample}
<p>{t['diff']}</p><p>{t['sym']}</p></div></section>
{''.join(parts)}<section id="pinky"><div class="container"><h2>{t['pinky']}</h2><p>{t['pinky_body']}</p>
{board(BASE, base, t, pinky=True)}</div></section>
<section id="switch"><div class="container"><h2>{t['switch']}</h2><ul>{sw}</ul><p>{t['switch_note']}</p></div></section>
<footer><p><a href="index{s}.html">{t['nav'][0]}</a> | <a href="https://github.com/cuzic/awase">GitHub</a></p><p>License: MIT / Apache 2.0</p></footer>
</body>
</html>
"""


def main():
    found = {p.stem for p in (ROOT / "layout").glob("*.yab")}
    if found != set(ORDER):
        raise SystemExit(f"layout/ の配列と ORDER が違います: {sorted(found ^ set(ORDER))}")
    Ls = {n: load(n) for n in ORDER}
    # ページの説明文が前提にしている事実を確かめる。
    base = Ls[BASE]
    for n in ORDER:
        for a, b in zip(Ls[n]["pinky"], base["pinky"]):
            if a != (b[: len(a)] if n == "nicola_us" else b):
                raise SystemExit(f"{n}: 小指シフトの面が {BASE} と違います")
        for f in ("plain", "left", "right"):
            for r in range(1, 4):
                for a, b in zip(Ls[n][f][r][:10], base[f][r][:10]):
                    if a.rstrip("+") != b:
                        raise SystemExit(f"{n}: かなの位置が {BASE} と違います ({f} {r}: {a} {b})")
    bad = []
    for t in (JA, EN):
        out, text = ROOT / "docs" / t["file"], page(t, Ls)
        if "--check" not in sys.argv:
            out.write_text(text, encoding="utf-8")
        elif not out.exists() or out.read_text(encoding="utf-8") != text:
            bad.append(t["file"])
    if bad:
        raise SystemExit(f"{', '.join(bad)} が古いです。python3 scripts/gen_layouts.py を実行してください")


if __name__ == "__main__":
    main()
