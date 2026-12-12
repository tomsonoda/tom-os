-- A thinking puzzle on a grid: the worker pushes boxes onto the marked
-- places; a box can be pushed, never pulled. Levels are lists of strings,
-- one character a square: # wall, . goal, $ box, @ worker, * box on a
-- goal. UNDO takes back a move, RESTART begins the level again.
local W, H = gfx.mode("Boxes")
local LEVELS = {
  { "#######", "#.  $ #", "# $@  #", "#  . ##", "#######" },
  { "########", "#  .   #", "# $$ # #", "#. @   #", "########" },
  { "  #####", "###   #", "#.@$  #", "### $.#", "#.##$ #", "# # . ##", "#$ *$$.#", "#   .  #", "########" },
}
local level, map, worker, moves, undo, state

local function load(n)
  level, map, moves, undo, state = n, {}, 0, {}, "play"
  for y, row in ipairs(LEVELS[n]) do
    map[y] = {}
    for x = 1, #row do
      local c = row:sub(x, x)
      if c == "@" then worker, c = { x = x, y = y }, " " end
      map[y][x] = c
    end
  end
end

local function at(x, y) return map[y] and map[y][x] or "#" end
local function box(c) return c == "$" or c == "*" end

local function solved()
  for _, row in ipairs(map) do
    for _, c in ipairs(row) do if c == "$" then return false end end
  end
  return true
end

local function go(dx, dy)
  local nx, ny = worker.x + dx, worker.y + dy
  local c = at(nx, ny)
  if c == "#" then return end
  local saved = { wx = worker.x, wy = worker.y, map = {} }
  for y, row in ipairs(map) do saved.map[y] = { table.unpack(row) } end
  if box(c) then
    local bx, by = nx + dx, ny + dy
    local b = at(bx, by)
    if b == "#" or box(b) then return end
    map[by][bx] = b == "." and "*" or "$"
    map[ny][nx] = c == "*" and "." or " "
    sound.tone(map[by][bx] == "*" and 880 or 300, 40)
  end
  undo[#undo + 1] = saved
  worker.x, worker.y, moves = nx, ny, moves + 1
  if solved() then
    state = "solved"
    sound.melody("C5:100 E5:100 G5:100 C6:250")
  end
end

load(1)
while true do
  gfx.clear(0x202020)
  local s, x, y = 64, W // 2 - 96, H - 64 - 3 * 64 - 8 -- the arrows end above UNDO
  if state == "play" then
    if ui.button(x + s, y, s, s, "^") then go(0, -1) end
    if ui.button(x, y + s, s, s, "<") then go(-1, 0) end
    if ui.button(x + s * 2, y + s, s, s, ">") then go(1, 0) end
    if ui.button(x + s, y + s * 2, s, s, "v") then go(0, 1) end
  end
  if ui.button(8, H - 56, W // 2 - 12, 48, "UNDO") and #undo > 0 then
    local u = table.remove(undo)
    map, worker.x, worker.y, moves, state = u.map, u.wx, u.wy, moves - 1, "play"
  end
  if ui.button(W // 2 + 4, H - 56, W // 2 - 12, 48, "RESTART") then load(level) end
  -- squares as large as the level allows
  local cols = 0
  for _, row in ipairs(map) do cols = math.max(cols, #row) end
  local t = math.min((W - 16) // cols, (H - 300) // #map, 48)
  local ox, oy = (W - cols * t) // 2, 40
  for gy, row in ipairs(map) do
    for gx, c in ipairs(row) do
      local px, py = ox + (gx - 1) * t, oy + (gy - 1) * t
      if c == "#" then gfx.rect(px, py, t, t, 0x806050)
      else gfx.rect(px, py, t, t, 0x303030) end
      if c == "." or c == "*" then gfx.circle(px + t // 2, py + t // 2, t // 5, 0xE04040, true) end
      if box(c) then gfx.rect(px + 3, py + 3, t - 6, t - 6, c == "*" and 0x40C040 or 0xC09040) end
    end
  end
  gfx.circle(ox + (worker.x - 1) * t + t // 2, oy + (worker.y - 1) * t + t // 2, t // 3, 0x40A0FF, true)
  gfx.text(8, 8, "LEVEL " .. level .. "/" .. #LEVELS .. "   MOVES " .. moves, 0xFFFFFF)
  if state == "solved" then
    local last = level == #LEVELS
    if ui.message(last and "ALL SOLVED!" or ("LEVEL " .. level .. " CLEAR"), last and "FROM THE START" or "NEXT") then
      load(last and 1 or level + 1)
    end
  end
  gfx.flip()
end
