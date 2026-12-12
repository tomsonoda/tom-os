-- A role-playing game: a map of tiles larger than the screen in every
-- direction, seen from above (the camera follows the hero and stops at
-- the map's edges), people to talk to, and battles fought by choosing
-- from a menu. The map is a list of strings, one character a tile.
local W, H = gfx.mode("Quest")
local T = 32                        -- a tile
local PAD = 190                     -- the controls' part of the screen
local VW, VH = W, H - PAD           -- the part the map is seen through
local MAP = {
  "########################",
  "#......~~~.....T.......#",
  "#..T...~~~.........T...#",
  "#......===......####...#",
  "#..........T....#..#...#",
  "#...####........#C.#...#",
  "#...#..#.........=.....#",
  "#...#.K#....~~~~.......#",
  "#....=......~~~~...T...#",
  "#...........~~~~.......#",
  "#..T...................#",
  "#.............T......D.#",
  "########################",
}
local COLOR = { ["#"] = 0x606060, ["."] = 0x40A040, ["~"] = 0x3060D0, ["T"] = 0x206020, ["="] = 0xB09050, ["K"] = 0x40A040, ["C"] = 0x40A040, ["D"] = 0x40A040 }
local function tile(tx, ty)
  local row = MAP[ty + 1]
  return row and row:sub(tx + 1, tx + 1) or "#"
end
local function walkable(tx, ty)
  local t = tile(tx, ty)
  return t == "." or t == "="
end
-- people and things stand on a tile; `say` is shown when the hero faces them and presses A
local things = {
  { x = 6, y = 7, color = 0xF0D060, say = "King: A dragon lives in the east. Please defeat it!" },
  { x = 17, y = 5, color = 0xC08040, say = "You open the chest: a potion! (HP is full again)", heal = true },
  { x = 21, y = 11, color = 0xD03030, say = "The dragon attacks!", boss = true },
}
local hero, moving, mode, text, enemy, won

local function reset()
  hero = { x = 2, y = 2, px = 2 * T, py = 2 * T, hp = 30, max = 30, level = 1, exp = 0, dx = 0, dy = 1 }
  moving, mode, text, enemy, won = false, "walk", nil, nil, false
  for _, t in ipairs(things) do t.gone = false end
end

local function thing_at(tx, ty)
  for _, t in ipairs(things) do
    if t.x == tx and t.y == ty and not t.gone then return t end
  end
end

local function start_battle(name, hp, power, boss)
  enemy = { name = name, hp = hp, power = power, boss = boss }
  mode, text = "battle", name .. " appears!"
  sound.tone(180, 200, "saw")
end

-- four arrows and a button: (dx, dy) and whether A was pressed now
local function controls()
  local s, x, y = 56, 12, H - PAD + 10
  local dx = (ui.held(x + s * 2, y + s, s, s, ">") and 1 or 0) - (ui.held(x, y + s, s, s, "<") and 1 or 0)
  local dy = (ui.held(x + s, y + s * 2, s, s, "v") and 1 or 0) - (ui.held(x + s, y, s, s, "^") and 1 or 0)
  return dx, dy, ui.button(W - 104, y + 40, 88, 88, "A", 0x8A3A3A)
end

local function walk(dx, dy, a)
  if moving then
    -- slide to the tile the hero is going to, 4 pixels a frame
    hero.px = hero.px + (hero.x * T - hero.px > 0 and 4 or hero.x * T - hero.px < 0 and -4 or 0)
    hero.py = hero.py + (hero.y * T - hero.py > 0 and 4 or hero.y * T - hero.py < 0 and -4 or 0)
    if hero.px == hero.x * T and hero.py == hero.y * T then
      moving = false
      -- a step in the wild may meet a monster
      if tile(hero.x, hero.y) == "." and math.random(12) == 1 then start_battle("Slime", 8 + hero.level * 2, 3, false) end
    end
  elseif a then
    local t = thing_at(hero.x + hero.dx, hero.y + hero.dy)
    if t then
      mode, text = "talk", t.say
      if t.heal then hero.hp, t.gone = hero.max, true end -- (an open chest is empty)
      if t.boss then start_battle("Dragon", 40, 7, true) end
    end
  elseif dx ~= 0 or dy ~= 0 then
    if dx ~= 0 then dy = 0 end -- one direction at a time
    hero.dx, hero.dy = dx, dy
    local nx, ny = hero.x + dx, hero.y + dy
    if walkable(nx, ny) and not thing_at(nx, ny) then
      hero.x, hero.y, moving = nx, ny, true
    end
  end
end

local function battle()
  local y = H - PAD + 20
  local fight = ui.button(16, y, W - 32, 44, "FIGHT")
  local heal = ui.button(16, y + 52, W - 32, 44, "HEAL (once a battle)", enemy.healed and 0x404040 or nil)
  local run = ui.button(16, y + 104, W - 32, 44, "RUN")
  if fight then
    local hit = math.random(4, 7) + hero.level * 2
    enemy.hp = enemy.hp - hit
    text = "You hit " .. enemy.name .. " for " .. hit .. "."
    sound.tone(300, 60, "noise")
  elseif heal then
    if enemy.healed then
      text = "No potion is left."
    else
      enemy.healed = true
      hero.hp = math.min(hero.max, hero.hp + 15)
      text = "You feel better."
    end
  elseif run then
    if not enemy.boss then
      mode, text = "walk", nil
      return
    end
    text = "You cannot run from this one!"
  else
    return -- nothing chosen yet
  end
  if enemy.hp <= 0 then
    hero.exp = hero.exp + (enemy.boss and 50 or 5)
    text = enemy.name .. " is defeated!"
    if enemy.boss then won, things[3].gone = true, true end
    if hero.exp >= hero.level * 10 then
      hero.level, hero.max = hero.level + 1, hero.max + 8
      hero.hp = hero.max
      text = text .. " Level " .. hero.level .. "!"
      sound.melody("C5:100 E5:100 G5:200")
    end
    mode = "talk" -- shows the text, then back to the map
  else
    local hit = math.random(1, enemy.power)
    hero.hp = hero.hp - hit
    text = text .. " " .. enemy.name .. " hits you for " .. hit .. "."
    if hero.hp <= 0 then mode = "dead" end
  end
end

-- text in lines of the panel's width
local function say(s, x, y, w)
  local per, line = (w - 16) // 8, 0
  while #s > 0 do
    local cut = #s <= per and #s or (s:sub(1, per + 1):match(".*() ") or per)
    gfx.text(x + 8, y + 8 + line * 18, s:sub(1, cut), 0xFFFFFF)
    s, line = s:sub(cut + 1), line + 1
  end
end

reset()
while true do
  gfx.clear(0x000000)
  if mode == "walk" and not won then
    walk(controls())
  elseif mode == "talk" then
    if ui.button(W - 104, H - PAD + 50, 88, 88, "OK", 0x8A3A3A) then mode, text = "walk", nil end
  elseif mode == "battle" then
    battle()
  end
  -- the camera keeps the hero in the middle and stops at the map's edges
  local mw, mh = #MAP[1] * T, #MAP * T
  local cx = math.max(0, math.min(mw - VW, hero.px + T // 2 - VW // 2))
  local cy = math.max(0, math.min(mh - VH, hero.py + T // 2 - VH // 2))
  if mode == "battle" or mode == "dead" then
    gfx.rect(0, 0, VW, VH, 0x101030)
    if enemy.hp > 0 then gfx.circle(VW // 2, VH // 2, enemy.boss and 70 or 40, enemy.boss and 0xD03030 or 0x40C0C0, true) end
    gfx.text(16, 16, enemy.name .. "  HP " .. math.max(0, enemy.hp), 0xFFFFFF, 2)
  else
    -- only the tiles that can be seen are drawn
    for ty = cy // T, (cy + VH) // T do
      for tx = cx // T, (cx + VW) // T do
        gfx.rect(tx * T - cx, ty * T - cy, T, T, COLOR[tile(tx, ty)] or 0)
      end
    end
    for _, t in ipairs(things) do
      if not t.gone then gfx.rect(t.x * T + 6 - cx, t.y * T + 6 - cy, T - 12, T - 12, t.color) end
    end
    gfx.rect(hero.px + 6 - cx, hero.py + 4 - cy, T - 12, T - 8, 0x3050F0)
    gfx.rect(hero.px + 13 + hero.dx * 8 - cx, hero.py + 13 + hero.dy * 8 - cy, 6, 6, 0xFFFFFF) -- where it faces
  end
  gfx.rect(0, VH, W, PAD, 0x202020)
  gfx.text(8, VH - 20, "HP " .. math.max(0, hero.hp) .. "/" .. hero.max .. "  LV " .. hero.level, 0xFFFFFF)
  if text then
    gfx.rect(8, VH - 110, W - 16, 84, 0x000000)
    gfx.box(8, VH - 110, W - 16, 84, 0xFFFFFF)
    say(text, 8, VH - 110, W - 16)
  end
  if mode == "dead" and ui.message("You were defeated...", "TRY AGAIN") then reset() end
  if won and mode == "walk" and ui.message("The land is saved!", "PLAY AGAIN") then reset() end
  gfx.flip()
end
