-- A dungeon seen with the hero's own eyes: a grid of walls, one step or
-- one quarter turn at a time, the corridor drawn as frames that get
-- smaller with distance. A small map in the corner, monsters met on the
-- way, a staircase to find.
local W, H = gfx.mode("Dungeon")
local PAD = 200
local VW, VH = W, H - PAD
local MAP = {
  "##########",
  "#S...#...#",
  "#.##.#.#.#",
  "#.#..#.#.#",
  "#.#.##.#.#",
  "#......#.#",
  "###.#.##.#",
  "#...#....#",
  "#.###.##E#",
  "##########",
}
local DIRS = { { 0, -1 }, { 1, 0 }, { 0, 1 }, { -1, 0 } } -- north, east, south, west
local px, py, face, hp, seen, msg, foe, state

local function wall(x, y)
  local row = MAP[y + 1]
  return not row or x < 0 or x >= #row or row:sub(x + 1, x + 1) == "#"
end

local function reset()
  for y = 1, #MAP do
    local x = MAP[y]:find("S")
    if x then px, py = x - 1, y - 1 end
  end
  face, hp, seen, msg, foe, state = 2, 20, {}, "Find the way out (E).", nil, "walk"
  seen[py * 100 + px] = true
end

-- what is d squares ahead and o squares to the side (o < 0 left)
local function at(d, o)
  local f, r = DIRS[face], DIRS[face % 4 + 1]
  return px + f[1] * d + r[1] * o, py + f[2] * d + r[2] * o
end

local function draw_view()
  gfx.rect(0, 0, VW, VH // 2, 0x202030)   -- ceiling
  gfx.rect(0, VH // 2, VW, VH // 2, 0x403020) -- floor
  -- from the farthest frame to the nearest, so near walls cover far ones
  -- (the nearest frame fills the view, and no more)
  local size = function(d) return math.floor(math.min(VW, VH) / (d + 1)) end
  for d = 3, 0, -1 do
    local near, far = size(d), size(d + 1)
    local cx, cy = VW // 2, VH // 2
    local shade = 0xA0A0A0 - d * 0x202020
    for _, o in ipairs({ -1, 1 }) do
      local sx, sy = at(d, o)
      if wall(sx, sy) then -- a side wall: a slanting piece between two frames
        for i = 0, (near - far) // 2 do
          local x = o < 0 and cx - near // 2 + i or cx + near // 2 - i - 1
          local h = near - i * 2
          gfx.rect(x, cy - h // 2, 1, h, shade - 0x101010)
        end
      end
    end
    local fx, fy = at(d + 1, 0)
    if wall(fx, fy) then gfx.rect(cx - far // 2, cy - far // 2, far, far, shade) end
    if not wall(fx, fy) and MAP[fy + 1]:sub(fx + 1, fx + 1) == "E" then
      gfx.rect(cx - far // 4, cy, far // 2, far // 2, 0x40C0FF) -- the stairs
    end
  end
end

local function step(dir)
  local f = DIRS[(face - 1 + dir) % 4 + 1]
  if wall(px + f[1], py + f[2]) then
    msg = "A wall."
    sound.tone(120, 40)
    return
  end
  px, py = px + f[1], py + f[2]
  hp = math.min(20, hp + 1) -- a little health comes back with each step
  seen[py * 100 + px] = true
  msg = nil
  if MAP[py + 1]:sub(px + 1, px + 1) == "E" then
    state = "won"
    sound.melody("C5:120 E5:120 G5:300")
  elseif math.random(6) == 1 then
    foe = { hp = math.random(5, 9) }
    state, msg = "fight", "A ghoul blocks the way!"
    sound.tone(200, 200, "saw")
  end
end

reset()
while true do
  gfx.clear(0)
  local y = VH + 12
  if state == "walk" then
    if ui.button(W // 2 - 50, y, 100, 56, "^") then step(0) end -- 0: ahead
    if ui.button(W // 2 - 50, y + 64, 100, 56, "v") then step(2) end -- 2: back
    if ui.button(16, y + 32, 100, 56, "TURN L") then face = (face + 2) % 4 + 1 end
    if ui.button(W - 116, y + 32, 100, 56, "TURN R") then face = face % 4 + 1 end
  elseif state == "fight" then
    if ui.button(16, y, W - 32, 56, "ATTACK") then
      local hit = math.random(2, 5)
      foe.hp = foe.hp - hit
      sound.tone(300, 60, "noise")
      if foe.hp <= 0 then
        state, msg = "walk", "The ghoul falls."
      else
        local back = math.random(1, 4)
        hp = hp - back
        msg = "You hit it for " .. hit .. ". It hits you for " .. back .. "."
        if hp <= 0 then state = "dead" end
      end
    end
    if ui.button(16, y + 64, W - 32, 56, "RUN") then
      if math.random(2) == 1 then state, msg = "walk", "You got away." else
        hp = hp - 2
        msg = "It blocks you! (2 damage)"
        if hp <= 0 then state = "dead" end
      end
    end
  end
  draw_view()
  if state == "fight" or state == "dead" then
    gfx.circle(VW // 2, VH // 2, 60, 0x60A060, true)
    gfx.rect(VW // 2 - 25, VH // 2 - 15, 12, 12, 0xFF0000)
    gfx.rect(VW // 2 + 13, VH // 2 - 15, 12, 12, 0xFF0000)
  end
  -- the map of what has been seen, in a corner
  local s = 8
  for my = 0, #MAP - 1 do
    for mx = 0, #MAP[1] - 1 do
      if seen[my * 100 + mx] then gfx.rect(W - 10 * s - 8 + mx * s, 8 + my * s, s - 1, s - 1, 0x8080FF) end
    end
  end
  local d = DIRS[face]
  gfx.rect(W - 10 * s - 8 + px * s + 2 + d[1] * 2, 8 + py * s + 2 + d[2] * 2, 4, 4, 0xFFFF00)
  gfx.text(8, 8, "HP " .. math.max(0, hp) .. "  " .. ({ "N", "E", "S", "W" })[face], 0xFFFFFF)
  if msg then gfx.text(8, VH - 24, msg, 0xFFFFFF) end
  if state == "dead" and ui.message("You died in the dark.", "TRY AGAIN") then reset() end
  if state == "won" and ui.message("You found the way out!", "PLAY AGAIN") then reset() end
  gfx.flip()
end
