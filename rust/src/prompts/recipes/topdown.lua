-- An action game seen from above: the hero walks in four directions (eight
-- with two fingers on two arrows)
-- through a world of rooms, one screen each; leaving a room at an edge
-- shows the next one. Enemies wander, a sword hits what is in front, and
-- hearts are the life. For one large scrolling map instead of rooms,
-- draw everything at x - camx, y - camy (see how a role-playing game
-- does it).
local W, H = gfx.mode("Adventure")
local PAD = 190
local T = 30                          -- a tile
local COLS, ROWS = W // T, (H - PAD - 24) // T
local OX, OY = (W - COLS * T) // 2, 24 -- where the room is drawn
local RW, RH = COLS * T, ROWS * T
-- the world: 3 x 3 rooms; each has walls around it with openings to its neighbours
local WORLD = 3
local rx, ry, hero, enemies, walls, keys, got, state, swing

local function build_room()
  walls, enemies = {}, {}
  local function wall(x, y, w, h) walls[#walls + 1] = { x = x, y = y, w = w, h = h } end
  local gap0, gap1 = RW // 2 - T, RW // 2 + T      -- the opening in a top or bottom wall
  local vgap0, vgap1 = RH // 2 - T, RH // 2 + T    -- and in a side wall
  -- top and bottom: whole at the world's edge, with an opening otherwise
  for _, side in ipairs({ { 0, ry == 1 }, { RH - T, ry == WORLD } }) do
    if side[2] then wall(0, side[1], RW, T) else wall(0, side[1], gap0, T) wall(gap1, side[1], RW - gap1, T) end
  end
  for _, side in ipairs({ { 0, rx == 1 }, { RW - T, rx == WORLD } }) do
    if side[2] then wall(side[1], 0, T, RH) else wall(side[1], 0, T, vgap0) wall(side[1], vgap1, T, RH - vgap1) end
  end
  -- some rocks, the same in a room every time it is entered (worked out
  -- from the room's place), and none in the middle, where the hero
  -- starts and the keys lie
  for i = 1, 4 do
    local cx, cy = 2 + (rx * 7 + ry * 13 + i * 5) % (COLS - 4), 2 + (rx * 11 + ry * 3 + i * 7) % (ROWS - 4)
    if math.abs(cx * T + T // 2 - RW // 2) > 2 * T or math.abs(cy * T + T // 2 - RH // 2) > 2 * T then
      wall(cx * T, cy * T, T, T)
    end
  end
  for _ = 1, 2 + (rx + ry) // 2 do
    -- a place that is not in a rock, nor near the middle (where the hero may stand)
    local e
    repeat
      e = { x = math.random(2 * T, RW - 3 * T), y = math.random(2 * T, RH - 3 * T), w = 20, h = 20, dx = 1, dy = 0, turn = 0, hp = 2 }
      local free = math.abs(e.x - RW // 2) > 3 * T or math.abs(e.y - RH // 2) > 3 * T
      for _, w in ipairs(walls) do
        if game.hit(e, w) then free = false end
      end
    until free
    enemies[#enemies + 1] = e
  end
end

local function reset()
  rx, ry = 2, 2
  hero = { x = RW // 2 - 10, y = RH // 2 - 10, w = 20, h = 20, fx = 0, fy = 1, hearts = 5, safe = 60 }
  -- a key lies in each corner room: all four win the game
  keys = { ["1,1"] = true, ["3,1"] = true, ["1,3"] = true, ["3,3"] = true }
  got, state, swing = 0, "play", 0
  build_room()
end

local function controls()
  local s, x, y = 56, 12, H - PAD + 10
  local dx = (ui.held(x + s * 2, y + s, s, s, ">") and 1 or 0) - (ui.held(x, y + s, s, s, "<") and 1 or 0)
  local dy = (ui.held(x + s, y + s * 2, s, s, "v") and 1 or 0) - (ui.held(x + s, y, s, s, "^") and 1 or 0)
  return dx, dy, ui.button(W - 104, y + 40, 88, 88, "A", 0x8A3A3A)
end

-- the box the sword covers, in front of the hero
local function sword()
  return { x = hero.x + hero.fx * 22, y = hero.y + hero.fy * 22, w = 20, h = 20 }
end

reset()
while true do
  local dx, dy, a = controls()
  if state == "play" then
    if dx ~= 0 or dy ~= 0 then hero.fx, hero.fy = dx, dy end
    game.move(hero, dx * 3, dy * 3, walls)
    -- out at an edge: into the next room, at its other side
    local moved = true
    if hero.x < -10 then rx, hero.x = rx - 1, RW - 30
    elseif hero.x > RW - 10 then rx, hero.x = rx + 1, 10
    elseif hero.y < -10 then ry, hero.y = ry - 1, RH - 30
    elseif hero.y > RH - 10 then ry, hero.y = ry + 1, 10
    else moved = false end
    if moved then build_room() end
    if a and swing == 0 then
      swing = 12
      sound.tone(700, 40)
    end
    if swing > 0 then swing = swing - 1 end
    hero.safe = math.max(0, hero.safe - 1)
    for i = #enemies, 1, -1 do
      local e = enemies[i]
      e.turn = e.turn - 1
      if e.turn <= 0 then
        local d = ({ { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } })[math.random(4)]
        e.dx, e.dy, e.turn = d[1], d[2], math.random(30, 90)
      end
      game.move(e, e.dx, e.dy, walls)
      e.x = math.max(T, math.min(RW - T - e.w, e.x)) -- enemies stay in their room
      e.y = math.max(T, math.min(RH - T - e.h, e.y))
      if swing == 11 and game.hit(sword(), e) then
        e.hp = e.hp - 1
        game.move(e, hero.fx * 16, hero.fy * 16, walls) -- knocked back, but not into a rock
        sound.tone(250, 60, "noise")
        if e.hp <= 0 then table.remove(enemies, i) end
      elseif hero.safe == 0 and game.hit(hero, e) then
        hero.hearts, hero.safe = hero.hearts - 1, 60 -- a moment in which nothing hurts
        sound.tone(150, 150, "saw")
        if hero.hearts <= 0 then state = "over" end
      end
    end
    local here = rx .. "," .. ry
    if keys[here] and game.hit(hero, { x = RW // 2 - 8, y = RH // 2 - 8, w = 16, h = 16 }) then
      keys[here] = nil
      got = got + 1
      sound.melody("E5:80 A5:160")
      if got == 4 then state = "won" end
    end
  end

  gfx.clear(0x000000)
  gfx.rect(OX, OY, RW, RH, 0x2F6B35)
  for _, w in ipairs(walls) do gfx.rect(OX + w.x, OY + w.y, w.w, w.h, 0x7A6A55) end
  if keys[rx .. "," .. ry] then gfx.rect(OX + RW // 2 - 8, OY + RH // 2 - 8, 16, 16, 0xFFD020) end
  for _, e in ipairs(enemies) do gfx.rect(OX + e.x, OY + e.y, e.w, e.h, 0xC03030) end
  if hero.safe % 8 < 4 then gfx.rect(OX + hero.x, OY + hero.y, hero.w, hero.h, 0x40A0FF) end
  if swing > 6 then
    local s = sword()
    gfx.rect(OX + s.x + 6, OY + s.y + 6, 8, 8, 0xFFFFFF)
  end
  gfx.rect(0, H - PAD, W, PAD, 0x202020)
  gfx.text(8, 4, "HEARTS " .. hero.hearts .. "   KEYS " .. got .. "/4   ROOM " .. rx .. "-" .. ry, 0xFFFFFF)
  if state == "over" and ui.message("GAME OVER", "TRY AGAIN") then reset() end
  if state == "won" and ui.message("All four keys: YOU WIN!", "PLAY AGAIN") then reset() end
  gfx.flip()
end
