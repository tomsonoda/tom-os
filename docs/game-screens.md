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
