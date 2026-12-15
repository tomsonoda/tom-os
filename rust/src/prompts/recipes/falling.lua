-- A falling-block puzzle: pieces of four squares fall into a well; a
-- full row is cleared. Buttons move, turn and drop. The well is a table
-- of rows, each a table of colours (0: empty).
-- It teaches itself while it is played: the buttons show pictures of
-- what they do, a button not yet tried glows until it is pressed once,
-- a shadow shows where the piece will land, and the first pieces fall
-- slowly. The music is its own (never another game's).
local W, H = gfx.mode("Blocks")
local COLS, ROWS = 10, 20
local PAD = 110
local S = math.min((W - 20) // COLS, (H - PAD - 40) // ROWS) -- a square
local OX, OY = (W - COLS * S) // 2, 32
local SHAPES = {
  { { 0, 0 }, { 1, 0 }, { 2, 0 }, { 3, 0 } }, { { 0, 0 }, { 1, 0 }, { 0, 1 }, { 1, 1 } },
  { { 1, 0 }, { 0, 1 }, { 1, 1 }, { 2, 1 } }, { { 0, 0 }, { 0, 1 }, { 1, 1 }, { 2, 1 } },
  { { 2, 0 }, { 0, 1 }, { 1, 1 }, { 2, 1 } }, { { 1, 0 }, { 2, 0 }, { 0, 1 }, { 1, 1 } },
  { { 0, 0 }, { 1, 0 }, { 1, 1 }, { 2, 1 } },
}
local COLORS = { 0x40E0E0, 0xE0E040, 0xA040E0, 0x4060E0, 0xE09030, 0x40E040, 0xE04040 }
local well, piece, timer, score, lines, over
-- the buttons the player has tried (kept from one game to the next)
local tried = {}
local frame = 0
-- (written for this app: A minor, steady, 16 beats in every part)
local THEME = { bpm = 132, parts = {
  { wave = "square", volume = 0.13, notes = "A4:0.5 C5:0.5 E5:1 D5:0.5 C5:0.5 D5:1 E5:0.5 G5:0.5 F5:1 E5:1 D5:0.5 E5:0.5 C5:1 A4:1 B4:0.5 C5:0.5 D5:1 G4:1 A4:3" },
  { wave = "triangle", volume = 0.28, notes = "A2:1 E3:1 A2:1 E3:1 F2:1 C3:1 F2:1 C3:1 D3:1 A2:1 D3:1 A2:1 E2:1 B2:1 A2:2" },
  { wave = "noise", volume = 0.05, notes = "x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5 x:1 R:0.5 x:0.5" },
} }

local function cells(p)
  local out = {}
  for i, c in ipairs(p.cells) do out[i] = { p.x + c[1], p.y + c[2] } end
  return out
end

local function fits(p)
  for _, c in ipairs(cells(p)) do
    if c[1] < 0 or c[1] >= COLS or c[2] >= ROWS then return false end
    if c[2] >= 0 and well[c[2] + 1][c[1] + 1] ~= 0 then return false end
  end
  return true
end

local function new_piece()
  local k = math.random(#SHAPES)
  local c = {}
  for i, s in ipairs(SHAPES[k]) do c[i] = { s[1], s[2] } end
  -- size: the box it turns in (the long one 4, the square 0: it does not turn)
  piece = { cells = c, x = COLS // 2 - 1, y = 0, color = COLORS[k], size = k == 1 and 4 or k == 2 and 0 or 3 }
  if not fits(piece) then
    over = true
    music.jingle(music.samples.lose)
  end
end

local function reset()
  well = {}
  for r = 1, ROWS do
    well[r] = {}
    for c = 1, COLS do well[r][c] = 0 end
  end
  timer, score, lines, over = 0, 0, 0, false
  new_piece()
end

local function try(dx, dy, turn)
  local p = { cells = piece.cells, x = piece.x + dx, y = piece.y + dy, color = piece.color, size = piece.size }
  if turn then
    if p.size == 0 then return true end
    p.cells = {}
    for i, c in ipairs(piece.cells) do p.cells[i] = { p.size - 1 - c[2], c[1] } end -- a quarter turn in its box
  end
  if fits(p) then piece = p return true end
  return false
end

local function land()
  for _, c in ipairs(cells(piece)) do
    if c[2] < 0 then -- it stopped sticking out of the top: the well is full
      over = true
      music.jingle(music.samples.lose)
      return
    end
    well[c[2] + 1][c[1] + 1] = piece.color
  end
  local cleared = 0
  for r = ROWS, 1, -1 do
    local full = true
    for c = 1, COLS do if well[r][c] == 0 then full = false end end
    if full then
      table.remove(well, r)
      cleared = cleared + 1
    end
  end
  for _ = 1, cleared do -- new empty rows at the top for the cleared ones
    local row = {}
    for c = 1, COLS do row[c] = 0 end
    table.insert(well, 1, row)
  end
  if cleared > 0 then
    lines = lines + cleared
    score = score + ({ 100, 300, 500, 800 })[cleared]
    if cleared >= 4 then music.jingle(music.samples.levelup) else music.sfx.coin() end
  else
    sound.tone(200, 30)
  end
  new_piece()
end

-- Where the piece would land: its shadow, so the player sees what a
-- drop will do before trying it.
local function landing()
  local p = { cells = piece.cells, x = piece.x, y = piece.y }
  while true do
    local q = { cells = p.cells, x = p.x, y = p.y + 1 }
    if not fits(q) then return p end
    p = q
  end
end

reset()
while true do
  frame = frame + 1
  music.loop(THEME)
  local y, bw = H - PAD + 10, W // 4
  -- (pictures, not words: they say what each does, in any language)
  local names = { "left", "turn", "drop", "right" }
  local left = ui.button(4, y, bw - 8, PAD - 20, ":left")
  local turn = ui.button(bw + 4, y, bw - 8, PAD - 20, ":turn")
  local drop = ui.button(2 * bw + 4, y, bw - 8, PAD - 20, ":drop", 0x8A3A3A)
  local right = ui.button(3 * bw + 4, y, bw - 8, PAD - 20, ":right")
  for i, pressed in ipairs({ left, turn, drop, right }) do
    if pressed then tried[names[i]] = true end
  end
  if not over then
    if left then try(-1, 0) end
    if right then try(1, 0) end
    if turn then try(0, 0, true) end
    if drop then
      while try(0, 1) do end
      land()
    else
      timer = timer + 1
      -- (slow at first, while the buttons are learnt; faster with every
      -- row cleared)
      if timer >= math.max(8, (tried.drop and 40 or 60) - lines * 2) then
        timer = 0
        if not try(0, 1) then land() end
      end
    end
  end
  gfx.clear(0x101018)
  gfx.rect(OX - 2, OY - 2, COLS * S + 4, ROWS * S + 4, 0x404050)
  gfx.rect(OX, OY, COLS * S, ROWS * S, 0x000000)
  for r = 1, ROWS do
    for c = 1, COLS do
      if well[r][c] ~= 0 then gfx.rect(OX + (c - 1) * S, OY + (r - 1) * S, S - 1, S - 1, well[r][c]) end
    end
  end
  if not over then
    for _, c in ipairs(cells(landing())) do
      if c[2] >= 0 then gfx.box(OX + c[1] * S, OY + c[2] * S, S - 1, S - 1, 0x606070) end
    end
    for _, c in ipairs(cells(piece)) do
      if c[2] >= 0 then gfx.rect(OX + c[1] * S, OY + c[2] * S, S - 1, S - 1, piece.color) end
    end
    -- a button not tried yet glows, so that the player tries it
    if frame % 40 < 20 then
      for i, name in ipairs(names) do
        if not tried[name] then
          gfx.box((i - 1) * bw + 1, y - 3, bw - 2, PAD - 14, 0xFFD040)
          gfx.box((i - 1) * bw + 2, y - 2, bw - 4, PAD - 16, 0xFFD040)
        end
      end
    end
  end
  gfx.text(8, 8, "SCORE " .. score .. "   LINES " .. lines, 0xFFFFFF)
  if over and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
