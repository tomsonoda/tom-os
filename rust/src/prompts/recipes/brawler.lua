-- A brawler: a street seen from the side with some depth, so the hero
-- walks left, right, and up and down the street; enemies come in groups,
-- and the street scrolls on only when a group is beaten. Things are drawn
-- from the back of the street to the front (by their y).
local W, H = gfx.mode("Brawler")
local PAD = 170
local TOP, BOTTOM = H // 3, H - PAD - 10   -- the part of the street one can walk on
local LENGTH = 1800
local hero, enemies, cam, wave, score, state

local function reset()
  hero = { x = 40, y = (TOP + BOTTOM) // 2, hp = 30, face = 1, punch = 0, hurt = 0 }
  enemies, cam, wave, score, state = {}, 0, 0, 0, "play"
end

local function next_wave()
  wave = wave + 1
  for i = 1, 1 + wave do
    -- (each comes at its own height, so that they do not pile up in one)
    enemies[#enemies + 1] = { x = cam + W + i * 40, y = TOP + (i * 53) % (BOTTOM - TOP), hp = 3, hurt = 0, wait = math.random(20, 60), dy = (i % 3 - 1) * 6 }
  end
end

reset()
while true do
  local s, x, y = 52, 10, H - PAD + 8
  local dx = (ui.held(x + s * 2, y + s, s, s, ">") and 1 or 0) - (ui.held(x, y + s, s, s, "<") and 1 or 0)
  local dy = (ui.held(x + s, y + s * 2 - 6, s, s, "v") and 1 or 0) - (ui.held(x + s, y, s, s, "^") and 1 or 0)
  local punch = ui.button(W - 120, y + 30, 110, 100, "PUNCH", 0x8A3A3A)
  if state == "play" then
    -- the street goes on only when no enemy is left
    local limit = #enemies > 0 and cam + W - 30 or LENGTH
    hero.x = math.max(cam, math.min(limit, hero.x + dx * 2.5))
    hero.y = math.max(TOP, math.min(BOTTOM, hero.y + dy * 2))
    if dx ~= 0 then hero.face = dx end
    if #enemies == 0 then
      cam = math.max(cam, math.min(LENGTH - W, hero.x - W // 3))
      if hero.x >= LENGTH - 40 then
        state = "won"
        sound.melody("C5:100 E5:100 G5:100 C6:300")
      elseif wave < 4 and hero.x > (wave + 1) * 350 then
        next_wave()
      end
    end
    if punch and hero.punch == 0 then hero.punch = 14 end
    if hero.punch > 0 then hero.punch = hero.punch - 1 end
    hero.hurt = math.max(0, hero.hurt - 1)
    for i = #enemies, 1, -1 do
      local e = enemies[i]
      e.hurt = math.max(0, e.hurt - 1)
      local ddx, ddy = hero.x - e.x, hero.y + e.dy - e.y
      -- an enemy hits when it is beside the hero on the same line of the street
      if math.abs(ddy) < 10 and math.abs(ddx) < 36 then
        e.wait = e.wait - 1
        if e.wait <= 0 and hero.hurt == 0 and e.hurt == 0 then
          hero.hp, hero.hurt, e.wait = hero.hp - 3, 30, math.random(40, 80)
          sound.tone(150, 100, "noise")
          if hero.hp <= 0 then state = "over" sound.melody("E4:150 C4:150 A3:300") end
        end
      elseif e.hurt == 0 then
        e.x = e.x + (ddx > 0 and 1 or -1) * (math.abs(ddx) > 30 and 1.2 or 0)
        e.y = e.y + (ddy > 0 and 1 or -1) * (math.abs(ddy) > 4 and 0.8 or 0)
      end
      -- the hero's fist, in front of him, on his line
      if hero.punch == 8 and math.abs(ddy) < 14 and ddx * -hero.face > 0 and math.abs(ddx) < 50 then
        e.hp, e.hurt, e.x = e.hp - 1, 20, e.x + hero.face * 20
        sound.tone(300, 50, "noise")
        if e.hp <= 0 then
          table.remove(enemies, i)
          score = score + 100
        end
      end
    end
  end
  gfx.clear(0x403050)
  gfx.rect(0, TOP - 40, W, BOTTOM - TOP + 80, 0x605858)
  for k = 0, LENGTH, 200 do gfx.rect(k - cam, TOP - 120, 120, 80, 0x302838) end -- buildings behind
  -- everyone, from the back of the street to the front
  local all = { { x = hero.x, y = hero.y, c = hero.hurt % 6 < 3 and 0x40A0FF or 0xFFFFFF, hero = true } }
  for _, e in ipairs(enemies) do all[#all + 1] = { x = e.x, y = e.y, c = e.hurt > 0 and 0xFFFFFF or 0xC04040 } end
  table.sort(all, function(a, b) return a.y < b.y end)
  for _, o in ipairs(all) do
    local sx = math.floor(o.x - cam)
    gfx.rect(sx - 14, math.floor(o.y) - 60, 28, 60, o.c)
    if o.hero and hero.punch > 4 then gfx.rect(sx + (hero.face > 0 and 14 or -34), math.floor(o.y) - 45, 20, 8, o.c) end
  end
  gfx.rect(8, 10, math.max(0, hero.hp) * 4, 10, 0x40E040)
  gfx.text(8, 26, "SCORE " .. score, 0xFFFFFF)
  if #enemies == 0 and state == "play" and cam > 0 then gfx.text(W - 80, 30, "GO >", 0xFFFF00, 2) end
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  if state == "won" and ui.message("STREET CLEARED!  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
