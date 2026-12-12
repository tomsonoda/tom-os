-- An action game on one fixed screen seen from the side: floors joined by
-- ladders, enemies walking on the floors, things to collect; all of them
-- collected clears the stage. The player walks with the pad and climbs a
-- ladder with the up and down buttons while standing at it.
local W, H = gfx.mode("Ladders")
local PAD = 150
local FLOORS = 5
local GAP = (H - PAD - 60) // FLOORS        -- from one floor to the next
local function floor_y(i) return 60 + i * GAP end -- the top of floor i (1 at the top)
local ladders, gems, enemies, p, score, lives, stage, state

local function reset_stage()
  ladders, gems, enemies = {}, {}, {}
  for i = 1, FLOORS - 1 do
    -- two ladders between floor i and i + 1, at places that change with the stage
    for k = 1, 2 do
      local x = 20 + ((i * 97 + k * 151 + stage * 53) % (W - 60))
      ladders[#ladders + 1] = { x = x, y = floor_y(i), w = 24, h = GAP, top = i }
    end
  end
  for i = 1, FLOORS do
    for k = 1, 2 do gems[#gems + 1] = { x = 30 + ((i * 71 + k * 131) % (W - 60)), y = floor_y(i) - 18, w = 12, h = 12 } end
    if i < FLOORS then
      enemies[#enemies + 1] = { x = (i * 89) % (W - 30), y = floor_y(i) - 20, w = 20, h = 20, vx = (i % 2 == 0 and 1 or -1) * math.min(1.8, 0.8 + stage * 0.3) }
    end
  end
  p = { x = 20, y = floor_y(FLOORS) - 24, w = 16, h = 24, on = nil, safe = 0 }
end

local function reset()
  score, lives, stage, state = 0, 3, 1, "play"
  reset_stage()
end

-- the ladder the player stands at, if any
local function ladder_here()
  for _, l in ipairs(ladders) do
    if p.x + p.w / 2 > l.x and p.x + p.w / 2 < l.x + l.w and p.y + p.h >= l.y - 2 and p.y + p.h <= l.y + l.h + 2 then return l end
  end
end

reset()
while true do
  local y, bw = H - PAD + 8, W // 4
  local left = ui.held(4, y + 36, bw - 8, 64, "<")
  local right = ui.held(bw + 4, y + 36, bw - 8, 64, ">")
  local up = ui.held(2 * bw + 4, y, 2 * bw - 8, 64, "UP")
  local down = ui.held(2 * bw + 4, y + 70, 2 * bw - 8, 64, "DOWN")
  if state == "play" then
    local l = ladder_here()
    if p.on then
      -- on a ladder: only up and down, until a floor is reached
      if up then p.y = p.y - 2 end
      if down then p.y = p.y + 2 end
      p.y = math.max(p.on.y - p.h, math.min(p.on.y + p.on.h - p.h, p.y))
      if (p.y + p.h == p.on.y or p.y + p.h == p.on.y + p.on.h) and (left or right) then p.on = nil end
    else
      p.x = math.max(0, math.min(W - p.w, p.x + ((right and 2 or 0) - (left and 2 or 0))))
      if l and ((up and p.y + p.h > l.y) or (down and p.y + p.h < l.y + l.h)) then
        p.on = l
        p.x = l.x + l.w // 2 - p.w // 2
      end
    end
    for i = #gems, 1, -1 do
      if game.hit(p, gems[i]) then
        table.remove(gems, i)
        score = score + 10
        sound.tone(880, 40)
      end
    end
    p.safe = math.max(0, p.safe - 1)
    for _, e in ipairs(enemies) do
      e.x = e.x + e.vx
      if e.x < 0 or e.x > W - e.w then e.vx = -e.vx end
      if p.safe == 0 and game.hit(p, e) then
        p.safe = 60 -- a moment in which nothing hurts
        lives = lives - 1
        sound.tone(150, 250, "saw")
        p.x, p.y, p.on = 20, floor_y(FLOORS) - 24, nil
        if lives == 0 then
          state = "over"
          sound.melody("E4:150 C4:150 A3:300")
        end
      end
    end
    if #gems == 0 then
      sound.melody("C5:100 E5:100 G5:200")
      if stage == 5 then
        state = "won"
      else
        stage = stage + 1
        reset_stage()
      end
    end
  end
  gfx.clear(0x000020)
  for i = 1, FLOORS do gfx.rect(0, floor_y(i), W, 6, 0xB06030) end
  for _, l in ipairs(ladders) do
    gfx.rect(l.x, l.y, 3, l.h, 0xE0E0E0)
    gfx.rect(l.x + l.w - 3, l.y, 3, l.h, 0xE0E0E0)
    for k = 8, l.h, 12 do gfx.rect(l.x, l.y + k, l.w, 2, 0xE0E0E0) end
  end
  for _, g in ipairs(gems) do gfx.rect(g.x, g.y, g.w, g.h, 0x40E0FF) end
  for _, e in ipairs(enemies) do gfx.rect(e.x, e.y, e.w, e.h, 0xE04040) end
  gfx.rect(p.x, p.y, p.w, p.h, 0xFFE040)
  gfx.text(8, 10, "SCORE " .. score .. "  LIVES " .. lives .. "  STAGE " .. stage, 0xFFFFFF)
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  if state == "won" and ui.message("ALL 5 STAGES!  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
