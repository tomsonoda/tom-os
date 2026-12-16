// SPDX-License-Identifier: GPL-2.0-only
//! What tom-os knows of the games released in Japan (Famicom, Game Boy,
//! PlayStation 1 to 5, Wii, Switch; see docs/game-screens.md): for a
//! request that names one ("a game like ..."), the kind of play it is, its
//! screen, its scrolling and its scenes, so that the design starts from the
//! right kind of game. Only the kind: what is made is always an original
//! game, with its own name, characters, pictures, music, levels and story.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One line a game: console, title, other names (" / " between them),
/// pattern, dim, view, scroll, scenes, play.
const GAMES: &str = include_str!("prompts/games.tsv");

/// What each pattern is, and the app to start from for it (a recipe).
const PATTERNS: [(&str, &str, &str); 32] = [
    ("A1", "fixed-screen action", "ladders"),
    ("A2", "side-scrolling action", "platform"),
    ("A3", "brawler with depth (belt scroll)", "brawler"),
    ("A4", "top-down action", "topdown"),
    ("A5", "one-on-one fight", "fighter"),
    ("A6", "3D action seen from behind", "action3d"),
    ("B1", "table game (board, cards, mahjong)", "board"),
    ("B2", "machine or quiz (slot, pachinko, quiz, mini puzzles)", "slot"),
    ("BK", "block breaker", "breakout"),
    ("D1", "racing or flying into the screen", "racing"),
    ("D2", "first-person dungeon", "dungeon"),
    ("F1", "first-person 3D action", "world3d"),
    ("F2", "third-person shooter", "action3d"),
    ("G1", "strategy on a map", "tactics"),
    ("G2", "simulation by menus", "shop"),
    ("L1", "life and sandbox (live, build, farm, collect)", "topdown"),
    ("M1", "rhythm and music", "rhythm"),
    ("M2", "party and mini-game collection", ""),
    ("N1", "not a game (a tool, learning, fitness)", ""),
    ("P1", "falling-piece puzzle", "falling"),
    ("P2", "thinking puzzle on a grid", "push"),
    ("R1", "RPG on a 2D map with menu battles", "rpg"),
    ("R2", "command adventure (pictures and commands)", "story"),
    ("R3", "3D RPG", "rpg"),
    ("R4", "visual novel (pictures, text and choices)", "story"),
    ("S1", "vertical shooter", "shooter"),
    ("S2", "horizontal shooter", "shooter"),
    ("S3", "fixed-screen shooter", "shooter"),
    ("S4", "shooting gallery (aiming a sight)", "target"),
    ("T1", "sports on a field", "batting"),
    ("T2", "overhead racing", "topracer"),
    ("X", "a kind of its own", ""),
];

const CONSOLES: [(&str, &str); 9] = [
    ("fc", "Famicom"),
    ("gb", "Game Boy"),
    ("ps1", "PlayStation"),
    ("ps2", "PlayStation 2"),
    ("ps3", "PlayStation 3"),
    ("ps4", "PlayStation 4"),
    ("ps5", "PlayStation 5"),
    ("wii", "Wii"),
    ("switch", "Nintendo Switch"),
];

const VIEWS: [(&str, &str); 8] = [
    ("side", "seen from the side"),
    ("top", "seen from above"),
    ("slant", "seen from above at a slant"),
    ("behind", "seen from behind the player"),
    ("first", "seen through the player's eyes"),
    ("tv", "seen from a fixed camera, as on TV"),
    ("menu", "pictures, text and menus"),
    ("table", "a table seen from above"),
];

const SCROLLS: [(&str, &str); 9] = [
    ("none", "one screen, no scrolling"),
    ("side", "scrolls sideways"),
    ("vertical", "scrolls up or down"),
    ("four", "a map larger than the screen, scrolled every way"),
    ("flip", "screen by screen, room by room"),
    ("auto", "scrolls by itself"),
    ("into", "the course goes into the screen"),
    ("free", "a camera that moves freely in a 3D world"),
    ("rail", "moves along a fixed path in 3D"),
];

fn said<'a>(table: &[(&'a str, &'a str)], key: &'a str) -> &'a str {
    table.iter().find(|e| e.0 == key).map_or(key, |e| e.1)
}

/// A game as the data has it.
struct Game<'a> {
    console: &'a str,
    title: &'a str,
    pattern: &'a str,
    dim: &'a str,
    view: &'a str,
    scroll: &'a str,
    scenes: &'a str,
    play: &'a str,
    /// the names it is found by, made plain
    names: Vec<String>,
    /// names in Latin letters only, as words between single spaces: they
    /// are found as whole words ("eve" is not in "every")
    latin: Vec<String>,
    /// those names from each place a word of them begins (after a space
    /// or a sign): a series is found by the start of one
    heads: Vec<String>,
}

fn games() -> impl Iterator<Item = Game<'static>> {
    GAMES.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() < 9 {
            return None;
        }
        let mut names: Vec<String> = Vec::new();
        let mut latin: Vec<String> = Vec::new();
        let mut heads: Vec<String> = Vec::new();
        for n in core::iter::once(f[1]).chain(f[2].split(" / ")) {
            let whole = plain(n);
            if whole.chars().count() < 3 || generic(&whole) {
                continue;
            }
            if n.is_ascii() {
                let w = words(n);
                if !latin.contains(&w) {
                    latin.push(w);
                }
                continue;
            }
            if !names.contains(&whole) {
                names.push(whole);
            }
            for (i, c) in n.char_indices() {
                // (a word begins at the start, and after a space or a sign)
                if i == 0 || !(c.is_alphanumeric() || ('\u{3041}'..='\u{30FF}').contains(&c) && c != '・') {
                    let head = plain(&n[i..]);
                    if !head.is_empty() && !heads.contains(&head) {
                        heads.push(head);
                    }
                }
            }
        }
        Some(Game { console: f[0], title: f[1], pattern: f[3], dim: f[4], view: f[5], scroll: f[6], scenes: f[7], play: f[8], names, latin, heads })
    })
}

/// Words that name a kind of game, not a game or a series: a title that
/// is only one of them, or a word of the request that is one, finds
/// nothing ("テニス" asks for tennis, not for the game called so).
const GENERIC: &[&str] = &[
    "ゲーム", "アプリ", "ソフト", "みたい", "シューティング", "パズル", "アクション", "レース", "レーシング", "ロールプレイング",
    "シミュレーション", "アドベンチャー", "スポーツ", "サッカー", "テニス", "ゴルフ", "野球", "麻雀", "将棋", "囲碁", "カード",
    "トランプ", "ボード", "クイズ", "ピンボール", "リズム", "ダンス", "ホラー", "ブロック", "ジャンプ", "キャラクター", "プレイ",
    "ステージ", "モード", "スマホ", "横スクロール", "縦スクロール", "スクロール", "落ちもの", "落ち物", "格闘", "戦略", "育成",
    "経営", "rpg", "game", "games", "app", "like", "make", "the", "and", "play", "puzzle", "action", "racing", "shooting",
    "シューター", "ストーリー", "ファンタジー", "ドライブ", "バトル", "ボール", "ベースボール", "バスケ", "バスケットボール",
    "ボウリング", "ビリヤード", "オセロ", "チェス", "ブラックジャック", "ポーカー", "スロット", "パチンコ", "メモ", "電卓",
    "タイマー", "時計", "ピアノ", "メトロノーム", "瞑想", "ヒーリング", "迷路", "ダンジョン", "テトリス風", "作成", "作って",
    "リスト", "マシン", "アプリケーション", "ツール", "ノート", "メモ帳", "カレンダー", "style", "kind",
    // (things a game is about, not its name)
    "ドラゴン", "モンスター", "スター", "ワールド", "ロボット", "プリンセス", "ニンジャ", "忍者", "サムライ", "キャット", "ドッグ",
    "ヒーロー", "ファイター", "パーティ", "パーティー", "ストーリー", "クエスト", "エンジェル", "ゴースト", "ゾンビ", "スペース",
    "宇宙", "ドリーム", "ファミリー", "キッズ", "ワンダー", "マジック", "アイランド", "シティ", "ランド", "キング", "クイーン",
    "ナイト", "ハンター", "ウォーズ", "ミステリー", "ラブ", "フレンズ", "ペット", "動物", "電車", "料理", "クッキング", "ペイント",
    "フィッシング", "釣り", "モグラ", "もぐら", "サバイバル", "タワー", "ディフェンス", "カート", "ゴーカート", "ヒーリング",
];

/// Whether a word is made of nothing but generic words ("アクションゲーム",
/// "カードゲーム"), or of digits ("2048", "3d").
fn generic(word: &str) -> bool {
    if word.chars().all(|c| c.is_ascii_digit() || c == 'd') {
        return true;
    }
    // (made of: each place in it is the end of a generic word that starts
    // where another one ended)
    let mut ends = alloc::vec![false; word.len() + 1];
    ends[0] = true;
    for i in 0..word.len() {
        if !ends[i] || !word.is_char_boundary(i) {
            continue;
        }
        for g in GENERIC {
            if word[i..].starts_with(g) {
                ends[i + g.len()] = true;
            }
        }
    }
    ends[word.len()]
}

/// A text made plain for comparing: full-width letters and digits as
/// ASCII, small letters, without spaces and signs.
fn plain(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        if c.is_alphanumeric() || ('\u{3041}'..='\u{30FF}').contains(&c) && c != '・' {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// A text as its words in small letters, each between single spaces:
/// " the legend of zelda ".
fn words(s: &str) -> String {
    let mut out = String::from(" ");
    for c in s.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        };
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

/// The words of a request a series is named by: runs of 3 or more
/// letters of one script (katakana or kanji), as "ゼルダ" in
/// "ゼルダみたいなゲーム". (Not Latin: an English word is far more often a
/// word than a series, "endless" as much as "zelda".)
fn runs(request: &str) -> Vec<String> {
    let kind = |c: char| match c {
        '\u{30A1}'..='\u{30FA}' | 'ー' => 1,
        '\u{4E00}'..='\u{9FFF}' => 2,
        _ => 0,
    };
    let mut out: Vec<String> = Vec::new();
    let mut run = String::new();
    let mut last = 0;
    for c in plain(request).chars().chain(core::iter::once(' ')) {
        let k = kind(c);
        if k != last || k == 0 {
            if last != 0 && run.chars().count() >= 3 && !out.contains(&run) {
                out.push(core::mem::take(&mut run));
            }
            run.clear();
        }
        if k != 0 {
            run.push(c);
        }
        last = k;
    }
    out
}

fn line(g: &Game) -> String {
    let what = PATTERNS.iter().find(|p| p.0 == g.pattern).map_or("", |p| p.1);
    let dim = match g.dim {
        "3" => "3D",
        "25" => "3D pictures played on a flat plane",
        _ => "2D",
    };
    format!(
        "- 「{}」 ({}): {what}, {dim}, {}, {}; scenes: {}; play: {}",
        g.title,
        said(&CONSOLES, g.console),
        said(&VIEWS, g.view),
        said(&SCROLLS, g.scroll),
        g.scenes,
        g.play
    )
}

/// The games a request names, as lines for the model, and the app to
/// start from that the first one's kind has (if any). A whole title is
/// found first (the longest); otherwise a word of the request that begins
/// titles (a series) gives up to three of them, of different kinds: the
/// kind of `preferred` (the app to start from that the request's words
/// chose: マリオ asks for a platform game) first, then the kinds the
/// series has most often.
pub fn named(request: &[u8], preferred: Option<&str>) -> Option<(String, Option<&'static str>)> {
    let request = String::from_utf8_lossy(request);
    let asked = plain(&request);
    let spaced = words(&request);
    let mut best: Option<(usize, Game)> = None;
    for g in games() {
        let found = g
            .names
            .iter()
            .filter(|n| asked.contains(n.as_str()))
            .chain(g.latin.iter().filter(|w| spaced.contains(w.as_str())))
            .map(|n| n.chars().filter(|c| *c != ' ').count())
            .max();
        if let Some(n) = found {
            if best.as_ref().is_none_or(|b| n > b.0) {
                best = Some((n, g));
            }
        }
    }
    let mut chosen: Vec<Game> = Vec::new();
    if let Some((_, g)) = best {
        chosen.push(g);
    } else {
        // (the longest word first: "ドラゴンクエスト" before "クエスト")
        let mut words = runs(&request);
        words.retain(|w| !generic(w));
        words.sort_by_key(|w| core::cmp::Reverse(w.chars().count()));
        for w in words {
            // (the kinds the series has most often first, each by its
            // first game)
            // (a series: some title begins with the word; then every title
            // with it counts, "スーパーマリオ" too)
            if !games().any(|g| g.heads.iter().any(|h| h.starts_with(w.as_str()))) {
                continue;
            }
            let mut kinds: Vec<(usize, Game)> = Vec::new();
            for g in games() {
                if !g.names.iter().any(|n| n.contains(w.as_str())) {
                    continue;
                }
                match kinds.iter_mut().find(|k| k.1.pattern == g.pattern) {
                    Some(k) => k.0 += 1,
                    None => kinds.push((1, g)),
                }
            }
            let first = |g: &Game| preferred.is_some() && PATTERNS.iter().any(|p| p.0 == g.pattern && Some(p.2) == preferred);
            kinds.sort_by_key(|k| (!first(&k.1), core::cmp::Reverse(k.0)));
            chosen.extend(kinds.into_iter().take(3).map(|k| k.1));
            if !chosen.is_empty() {
                break;
            }
        }
    }
    let first = chosen.first()?;
    let recipe = PATTERNS.iter().find(|p| p.0 == first.pattern).map(|p| p.2).filter(|r| !r.is_empty());
    let lines: Vec<String> = chosen.iter().map(line).collect();
    Some((lines.join("\n"), recipe))
}

/// What goes to the model with them.
pub const HEAD: &str = "\n\nGames the request names, as tom-os knows them. They show only the kind of game wanted: its screen, scrolling, scenes and play. Make an original game of that kind: its own name, characters, pictures, music, levels and story, never those of these games (nor anything that would pass for them).\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn named_(asked: &str) -> Option<(String, Option<&'static str>)> {
        named(asked.as_bytes(), None)
    }

    #[test]
    fn plain_and_runs() {
        assert_eq!(plain("ＤＲＡＧＯＮ・クエスト Ⅱ!"), "dragonクエストⅱ");
        assert_eq!(runs("ゼルダみたいなゲームを作って"), ["ゼルダ", "ゲーム"]);
    }

    #[test]
    fn every_line_is_whole() {
        let n = games().count();
        assert!(n > 13000, "{n} games");
        for g in games() {
            assert!(PATTERNS.iter().any(|p| p.0 == g.pattern), "{}: {}", g.title, g.pattern);
            assert!(!g.scenes.is_empty() && !g.play.is_empty(), "{}", g.title);
        }
    }

    #[test]
    fn a_title_named() {
        // (a whole title, written without its dot)
        let (said, recipe) = named_("クロノトリガーみたいなRPGを作って").unwrap();
        assert!(said.starts_with("- 「クロノ・トリガー」 (PlayStation): RPG on a 2D map"), "{said}");
        assert_eq!(recipe, Some("rpg"));
        // (in English, in full-width letters)
        let (said, _) = named_("Ｍｉｎｅｃｒａｆｔ like game").unwrap();
        assert!(said.contains("life and sandbox"), "{said}");
        // (a title in Latin letters is a whole word or words of the request)
        assert!(named_("a game like the legend of zelda breath of the wild").is_some());
        for asked in ["endless", "make an endless runner", "everything about icons", "a snake game"] {
            assert!(named_(asked).is_none(), "{asked}: {:?}", named_(asked).map(|n| n.0));
        }
    }

    #[test]
    fn a_series_named() {
        let (said, recipe) = named_("ゼルダみたいなゲームがほしい").unwrap();
        assert!(said.lines().count() >= 2 && said.contains("ゼルダの伝説"), "{said}");
        assert!(recipe == Some("topdown") || recipe == Some("action3d"), "{recipe:?}");
        let (said, _) = named_("ブレスオブザワイルドっぽいの").unwrap();
        assert!(said.contains("3D action seen from behind"), "{said}");
        // (the kind the words of the request ask for comes first)
        let (said, recipe) = named("マリオみたいなゲーム".as_bytes(), Some("platform")).unwrap();
        assert!(said.starts_with("- 「") && said.lines().next().unwrap().contains("side-scrolling action"), "{said}");
        assert_eq!(recipe, Some("platform"));
    }

    #[test]
    fn a_kind_is_not_a_game() {
        for asked in [
            "テニスのゲームを作って", "電卓を作って", "シューティングゲームを作って", "make a puzzle game", "ピアノ",
            "ToDoリストを作って", "横スクロールのアクションゲーム", "カードゲーム", "ドラゴンを倒すゲーム", "宇宙のロボットのゲーム",
        ] {
            assert!(named(asked.as_bytes(), None).is_none(), "{asked}: {:?}", named(asked.as_bytes(), None).map(|n| n.0));
        }
    }
}

