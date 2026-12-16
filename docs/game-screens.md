# The screens of Famicom games, and an app to start from for each

To give the model a working program to start from for any kind of game, every game released for the
Family Computer in Japan (1,052 titles, 1983 to 1994, from the list in the Japanese Wikipedia, "ファミリーコンピュータのゲームタイトル一覧")
was sorted by the layout of its main play screen. The sorting was done by a model from what it knows of each
game and the list's remarks, without playing them: 746 were marked sure, 260 fairly sure, 46 guessed.
The whole list with the pattern of each title is `famicom-screens.tsv` (number, title, pattern, sureness, note).

| pattern | titles | for example | recipe (`rust/src/prompts/recipes/`) |
|---|---|---|---|
| A2 side-scrolling action | 261 | アイスクライマー、忍者くん 魔城の冒険、スパルタンX | platform |
| T1 sports on a field | 110 | ベースボール、テニス、ゴルフ | batting |
| R1 RPG on a tile map | 91 | ドラゴンクエスト、ドラゴンクエストII 悪霊の神々、闘人魔境伝 ヘラクレスの栄光 | rpg |
| B1 table game (board, cards, mahjong) | 73 | 五目ならべ 連珠、麻雀、4人打ち麻雀 | board, cards |
| A4 top-down action | 68 | フロントライン、ドルアーガの塔、おにゃんこTOWN | topdown |
| G1 strategy on a map | 52 | 信長の野望・全国版、フリートコマンダー、独眼竜政宗 | tactics |
| R2 command adventure | 51 | ポートピア連続殺人事件、さんまの名探偵、北海道連鎖殺人 オホーツクに消ゆ | story |
| B2 machines and misc (slot, quiz) | 45 | ポパイの英語遊び、ドンキーコングJR.の算数遊び、ファミリーベーシック | slot |
| S1 vertical shooter | 34 | ゼビウス、スターフォース、1942 | shooter |
| A1 fixed-screen action | 32 | ドンキーコングJR.、ポパイ、マリオブラザーズ | ladders |
| D1 into the screen (pseudo-3D) | 30 | F1レース、けっきょく南極大冒険、ゲイモス | racing |
| S2 horizontal shooter | 29 | フォーメーションZ、高機動戦闘メカ ヴォルガードII、超時空要塞マクロス | shooter |
| A5 one-on-one fight | 28 | アーバンチャンピオン、イー・アル・カンフー、キン肉マン マッスルタッグマッチ | fighter |
| P1 falling-piece puzzle | 26 | テトリス、クォース、パラメデス | falling |
| G2 simulation by menus | 21 | 松本亨の株式必勝学、ベストプレープロ野球、ザ・マネーゲーム | shop |
| X none of these | 18 | ピンボール、アルカノイドII リベンジオブドゥ、キャプテン翼 | pinball (billiards, pinball); the others: see below |
| T2 overhead racing | 18 | エキサイトバイク、ロードファイター、ジッピーレース | topracer |
| P2 thinking puzzle on a grid | 18 | エッガーランド 迷宮の復活、アドベンチャーズ オブ ロロ、リトルマジック | push |
| D2 first-person dungeon | 16 | デジタル・デビル物語 女神転生、ウィザードリィ、ディープダンジョンIII 勇士への旅 | dungeon |
| A3 brawler with depth | 13 | 熱血硬派くにおくん、ダブルドラゴン、マッド・シティ | brawler |
| S4 shooting gallery | 7 | ワイルドガンマン、ダックハント、ホーガンズアレイ | target |
| S3 fixed-screen shooter | 7 | ドンキーコング3、ギャラクシアン、ギャラガ | shooter |
| BK block breaker | 4 | アルカノイド、ジャンボウ、ファミリーブロック | breakout |

Of the 18 that fit none, most are one of a few kinds: a ball on a table (pinball, billiards: `pinball`),
a view at an angle (isometric rooms, a street seen from above at a slant), a screen split in two for two players,
a climb up the front of a building, and games made of several kinds of screen in turn. Many others mix two
patterns (a role-playing game whose battles are cards, a shooter that scrolls both ways); they are under the one
their main screen is.

Besides these, three recipes are for kinds the Famicom hardly had: `rhythm` (notes falling onto a line, played
with several fingers), `pinball`, and `piano` (an instrument on the phone held sideways, `gfx.landscape`, its
pitches from `sound.freq`). The recipes that came before are `keys` (a calculator), `board`
(tic-tac-toe), `ball` (pong for two) and `list` (a to-do list).

Which words of a request choose which recipe is `rust/src/prompts/recipes/index.txt` (a request whose words
name none gets none). Every recipe is a whole program that runs on the phone's screen (360 wide), with a way
to win or lose and to start again, and passes the test run of the agent.

## Game Boy, PlayStation 1 to 5, Wii and Switch

The same was done for the games of seven more consoles, and the Famicom games were looked at once more with the
same questions, so that tom-os knows the kind of play of any of them a user names (`game-titles.tsv`, 13,365 titles):

| console | titles | which | most common patterns | 2D / 3D / both |
|---|---|---|---|---|
| Famicom | 1,052 | all | A2, T1, R1, B1 | 1,016 / 11 / 25 |
| Game Boy | 787 | released in Japan | A2, R1, T1, B1 | 770 / 5 / 12 |
| PlayStation | 3,279 | all | B1, B2, D1, T1 | 2,117 / 1,017 / 145 |
| PlayStation 2 | 2,929 | all | R4, A6, T1, D1 | 1,364 / 1,440 / 125 |
| PlayStation 3 | 981 | sold as a package | A6, T1, A5, F1 | 192 / 749 / 40 |
| PlayStation 4 | 1,218 | sold as a package | A6, R4, R3, F1 | 339 / 792 / 87 |
| PlayStation 5 | 541 | sold as a package | A6, R3, A2, F1 | 114 / 388 / 39 |
| Wii | 461 | released in Japan | A6, M2, T1, M1 | 106 / 322 / 33 |
| Nintendo Switch | 2,117 | sold as a package | R4, A6, A2, R3 | 1,236 / 758 / 123 |

The titles are from the Japanese Wikipedia's list of each console ("ゲームボーイのゲームタイトル一覧",
"PlayStationのゲームタイトル一覧" and its yearly parts, and so on; CC BY-SA 4.0). Titles only sold for download
(over 12,000 on the Switch alone) are not in it. Each title was sorted by a model from what it knows, without
playing it, 200 titles at a time: 6,191 marked sure, 5,492 fairly sure, 1,682 guessed. Of the Famicom patterns
above, 8 were changed (Family BASIC is a tool, not a game: N1).

Every title has:

- **pattern**: the layout of its main play screen, the codes of the table above and these, for what came after the Famicom:

  | pattern | titles | for example | recipe |
  |---|---|---|---|
  | A6 3D action seen from behind | 1,405 | バイオハザード、ゼルダの伝説 ブレス オブ ザ ワイルド、モンスターハンター | action3d |
  | R4 visual novel (pictures, text, choices) | 1,390 | ときめきメモリアル、学校であった怖い話S | story |
  | R3 3D RPG | 573 | ファイナルファンタジーVII、ドラゴンクエストXI | rpg |
  | F1 first-person 3D | 326 | KING'S FIELD、ジャンピングフラッシュ! | world3d |
  | N1 not a game (tool, learning, fitness) | 306 | RPGツクール3、魚群探知機 ポケットソナー | none |
  | M1 rhythm and music | 275 | パラッパラッパー、ビートマニア、太鼓の達人 | rhythm |
  | M2 party and mini-game collection | 245 | Wii Sports、ゲームボーイギャラリー | none |
  | F2 third-person shooter | 235 | アーマード・コア、スプラトゥーン2 | action3d |
  | L1 life and sandbox | 229 | 牧場物語GB、あつまれ どうぶつの森、Minecraft | topdown |

- **dim**: 2 (2D), 3 (a 3D world), 25 (3D pictures played on a flat plane or from a fixed camera);
- **view**: side, top, slant (quarter view), behind, first (through the player's eyes), tv (a fixed camera, as on TV), menu (pictures, text and menus), table;
- **scroll**: none, side, vertical, four (a map larger than the screen), flip (screen by screen), auto, into (the course goes into the screen), free (a camera moving freely in 3D), rail;
- **sure**: h, m or l, as above;
- **scenes**: how one scene leads to the next, in generic words ("title > world map > stage left to right > boss > next world");
- **play**: what the player does again and again ("run, jump on enemies, collect coins").

No names of characters, places or stories are kept: only the kind of play.

### How tom-os uses it

`rust/src/prompts/games.tsv` holds the same without the publisher, year and sureness, and is part of the kernel
(`rust/src/games.rs`, about 1.9 MB). When the first request of a conversation names a game ("クロノトリガーみたいなRPG",
"a game like the legend of zelda"), the agent looks it up: a whole title first (the longest found; in Latin
letters only as whole words); otherwise a katakana or kanji word that begins a title, as a series ("ゼルダ"),
which gives up to three of its kinds, the one the request's other words ask for first (マリオ: the platform game)
and then the kinds it has most often. Words that name a kind of game, not a game ("テニス", "アクションゲーム",
"ドラゴン"), find nothing. What is found goes to the model with the request, for the design: the kind, the screen,
the scrolling, the scenes and the play, said to be only the kind of game wanted, never its name, characters,
pictures, music, levels or story. When the request's words choose no app to start from, the pattern of the game
does (R1: `rpg`). The user sees it as `[reference: the kind of game named]`.
