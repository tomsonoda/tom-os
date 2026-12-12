-- A shooting gallery: targets come up and fly about; a tap on one hits
-- it. Limited shots in each round, a number of hits needed to go on, and
-- rounds get faster.
local W, H = gfx.mode("Gallery")
local targets, round, hits, shots, need, timer, score, state, flash

local function new_round()
  -- (more hits are needed each round, with some shots to spare)
  need = math.min(6 + round, 12)
  targets, hits, shots, timer, flash = {}, 0, need + 4, 0, nil
end

local function reset()
  round, score, state = 1, 0, "play"
  new_round()
end

reset()
while true do
  local tx, ty = gfx.tap()
  if state == "play" then
    timer = timer + 1
    -- a new target now and then, from the left or the right, on a curve
    if #targets < 3 and timer % math.max(20, 70 - round * 8) == 0 then
      local from = math.random(2) == 1 and -30 or W + 30
      local y = math.random(100, H // 2)
      targets[#targets + 1] = { x = from, y = y, y0 = y, vx = (from < 0 and 1 or -1) * (1.5 + round * 0.4), t = 0, r = 18 }
    end
    if tx and shots > 0 then
      shots = shots - 1
      flash = { tx, ty, 6 }
      sound.tone(300, 40, "noise")
      for i = #targets, 1, -1 do
        local t = targets[i]
        if (tx - t.x) ^ 2 + (ty - t.y) ^ 2 <= (t.r + 6) ^ 2 then -- a little larger than drawn: fingers are wide
          table.remove(targets, i)
          hits, score = hits + 1, score + 100 * round
          sound.tone(900, 60)
          break
        end
      end
    end
    for i = #targets, 1, -1 do
      local t = targets[i]
      t.t = t.t + 1
      t.x = t.x + t.vx
      t.y = t.y0 + math.sin(t.t / 12) * 24 -- up and down about its line
      if t.x < -40 or t.x > W + 40 then table.remove(targets, i) end
    end
    if hits >= need then
      round = round + 1
      sound.melody("C5:100 E5:100 G5:200")
      new_round()
    elseif shots == 0 then
      state = "over"
      sound.melody("E4:150 C4:150 A3:300")
    end
  end
  gfx.clear(0x203040)
  gfx.rect(0, H * 2 // 3, W, H // 3, 0x305020)
  for _, t in ipairs(targets) do
    gfx.circle(math.floor(t.x), math.floor(t.y), t.r, 0xFFFFFF, true)
    gfx.circle(math.floor(t.x), math.floor(t.y), t.r * 2 // 3, 0xE03030, true)
    gfx.circle(math.floor(t.x), math.floor(t.y), t.r // 3, 0xFFFFFF, true)
  end
  if flash then
    gfx.circle(flash[1], flash[2], 10, 0xFFFF80, false)
    flash[3] = flash[3] - 1
    if flash[3] == 0 then flash = nil end
  end
  gfx.text(8, 10, "ROUND " .. round .. "  HITS " .. hits .. "/" .. need .. "  SHOTS " .. shots, 0xFFFFFF)
  gfx.text(8, 30, "SCORE " .. score, 0xFFFFFF)
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
