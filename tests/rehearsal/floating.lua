-- a platform game written on the phone (Qwen4-35B-A3B): its pictures are
-- drawn at scale 1, smaller than their boxes, at the top of them
local W, H = gfx.mode("Floating")
local VH = H - ui.pad_height
local GROUND = VH - 40
local LEVEL = 2400
local GRAV = 0.5
local JUMP = -9

local solids, coins, enemies, p, cam, score, coins_collected, lives, state
local hint_timer = 999999
local theme = { bpm = 140, parts = {
  { wave = "square", volume = 0.14, notes = "C5:0.5 E5:0.5 G5:0.5 C6:0.5 B5:0.5 G5:0.5 E5:0.5 C5:1 R:0.5 D5:0.5 E5:0.5 F5:0.5 G5:0.5 A5:0.5 G5:0.5 E5:1" },
  { wave = "triangle", volume = 0.28, notes = "C3:1 G2:1 C3:1 G2:1 F2:1 C3:1 G2:1 C3:1 D3:1 G2:1 B2:1 F2:1 C3:1 G2:1 C3:1" },
  { wave = "noise", volume = 0.05, notes = "x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5" },
} }

local function reset_level()
  solids = {}
  -- ground pieces: gaps between them are pits
  for _, g in ipairs({ { 0, 500 }, { 580, 400 }, { 1060, 500 }, { 1650, 750 } }) do
    solids[#solids + 1] = { x = g[1], y = GROUND, w = g[2], h = 40 }
  end
  -- brick platforms a jump can reach
  for _, f in ipairs({ { 220, 70 }, { 700, 60 }, { 860, 120 }, { 1250, 70 }, { 1800, 60 } }) do
    solids[#solids + 1] = { x = f[1], y = GROUND - f[2], w = 96, h = 16 }
  end
  -- green pipes (solid blocks the player can jump over)
  for _, q in ipairs({ { 420, 48 }, { 980, 64 }, { 1500, 80 } }) do
    solids[#solids + 1] = { x = q[1], y = GROUND - q[2], w = 32, h = q[2] }
  end
  coins = {}
  for _, s in ipairs(solids) do
    if s.h == 16 then coins[#coins + 1] = { x = s.x + 40, y = s.y - 24, w = 16, h = 16 } end
  end
  -- coin arc over the first pit
  for i = 0, 4 do
    coins[#coins + 1] = { x = 520 + i * 24, y = GROUND - 40 - math.sin(i / 4 * math.pi) * 30, w = 16, h = 16 }
  end
  enemies = {}
  for _, x in ipairs({ 380, 800, 1300, 1900, 2100 }) do
    enemies[#enemies + 1] = { x = x, y = GROUND - 20, w = 20, h = 20, vx = -1, from = x - 80, to = x + 80 }
  end
  p = { x = 30, y = GROUND - 24, w = 16, h = 24, vx = 0, vy = 0 }
  cam = 0
end

local function reset()
  score, coins_collected, lives, state = 0, 0, 3, "title"
  reset_level()
end

local function die()
  lives = lives - 1
  sound.tone(150, 200, "saw")
  if lives <= 0 then
    state = "over"
    sound.melody("E4:150 C4:150 A3:300")
  else
    p.x, p.y, p.vx, p.vy = 30, GROUND - 24, 0, 0
  end
end

reset()
while true do
  local pad = ui.pad()
  if state == "title" then
    if pad.jumped then state = "play" end
  elseif state == "play" then
    p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)
    if pad.jumped and p.on_ground then
      p.vy = JUMP
      sound.tone(520, 40)
      hint_timer = 0
    end
    p.vy = math.min(p.vy + GRAV, 10)
    local falling = p.vy > 0
    game.move(p, p.vx, p.vy, solids)
    p.x = math.max(0, p.x)
    if p.y > VH then die() end
    for i = #coins, 1, -1 do
      if game.hit(p, coins[i]) then
        table.remove(coins, i)
        score = score + 10
        coins_collected = coins_collected + 1
        sound.tone(880, 40)
      end
    end
    for i = #enemies, 1, -1 do
      local e = enemies[i]
      e.x = e.x + e.vx
      if e.x < e.from or e.x > e.to then e.vx = -e.vx end
      if game.hit(p, e) then
        if falling and p.y + p.h < e.y + e.h then
          table.remove(enemies, i)
          p.vy = -6
          score = score + 50
          sound.tone(300, 60, "noise")
          sound.tone(660, 80, "square")
        else
          die()
          break
        end
      end
    end
    if p.x > LEVEL - 60 then
      state = "won"
      sound.melody("C5:120 E5:120 G5:120 C6:300")
    end
    cam = math.max(0, math.min(LEVEL - W, p.x - W // 3))
    music.loop(theme)
  end

  gfx.clear(0x6CA0FF)
  for _, s in ipairs(solids) do
    local col = 0x408040
    if s.h == 16 then col = 0xC07030 elseif s.h > 16 then col = 0x20A020 end
    gfx.rect(s.x - cam, s.y, s.w, s.h, col)
  end
  for _, c in ipairs(coins) do art.sprite(c.x - cam, c.y, art.samples.coin, 1) end
  for _, e in ipairs(enemies) do art.sprite(e.x - cam, e.y, art.samples.slime, 1) end
  gfx.rect(LEVEL - 50 - cam, GROUND - 120, 4, 120, 0xFFFFFF)
  gfx.rect(LEVEL - 46 - cam, GROUND - 120, 30, 20, 0xFF4040)
  art.sprite(p.x - cam, p.y, art.samples.hero, 1)
  gfx.text(8, 8, "SCORE " .. score .. "  COINS " .. coins_collected .. "  LIFE " .. lives, 0xFFFFFF)
  gfx.text(8, 8, "SCORE " .. score .. "  COINS " .. coins_collected .. "  LIFE " .. lives, 0xFFFFFF)
  if state == "play" and p.x < 200 then
    gfx.text(p.x - cam + 24, p.y - 20, ">>>", 0xFFFF00)
  end
  if state == "title" then
    gfx.text(W // 2 - 80, VH // 2 - 20, "SUPER MARIO", 0xFFFFFF)
    gfx.text(W // 2 - 60, VH // 2 + 10, "TAP JUMP TO START", 0xFFFF00)
    if ui.button(W // 2 - 60, VH // 2 + 40, 120, 40, ":play Start") then
      state = "play"
      sound.tone(660, 60)
    end
  end
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  if state == "won" and ui.message("YOU WIN!  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
