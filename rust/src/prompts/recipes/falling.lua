-- A falling-block puzzle: pieces of four squares fall into a well; a
-- full row is cleared. Buttons move, turn and drop. The well is a table
-- of rows, each a table of colours (0: empty).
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
    sound.melody("E4:150 C4:150 A3:300")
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
      sound.melody("E4:150 C4:150 A3:300")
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
    sound.tone(880, 80)
  else
    sound.tone(200, 30)
  end
  new_piece()
end

reset()
while true do
  local y, bw = H - PAD + 10, W // 4
  local left = ui.button(4, y, bw - 8, PAD - 20, "<")
  local turn = ui.button(bw + 4, y, bw - 8, PAD - 20, "TURN")
  local drop = ui.button(2 * bw + 4, y, bw - 8, PAD - 20, "DROP", 0x8A3A3A)
  local right = ui.button(3 * bw + 4, y, bw - 8, PAD - 20, ">")
  if not over then
    if left then try(-1, 0) end
    if right then try(1, 0) end
    if turn then try(0, 0, true) end
    if drop then
      while try(0, 1) do end
      land()
    else
      timer = timer + 1
      if timer >= math.max(8, 40 - lines * 2) then -- faster with every row cleared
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
    for _, c in ipairs(cells(piece)) do
      if c[2] >= 0 then gfx.rect(OX + c[1] * S, OY + c[2] * S, S - 1, S - 1, piece.color) end
    end
  end
  gfx.text(8, 8, "SCORE " .. score .. "   LINES " .. lines, 0xFFFFFF)
  if over and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
