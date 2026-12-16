-- A side-scrolling platform game: a level much wider than the screen,
-- seen from the side; the camera follows the player. The ground and the
-- platforms are boxes, game.move stops the player at them, ui.pad is the
-- controls, and art.on draws each character on its box. Coins to
-- collect, enemies to jump on, pits to fall into, a flag at the end.
local W, H = gfx.mode("Platformer")
local VH = H - ui.pad_height       -- the game is drawn above the pad
local GROUND = VH - 40
local LEVEL = 2400                 -- how wide the level is
local solids, coins, enemies, p, cam, score, lives, state

local function reset_level()
  -- ground in pieces: the spaces between them are pits
  solids = {}
  for _, g in ipairs({ { 0, 500 }, { 580, 400 }, { 1060, 500 }, { 1650, 750 } }) do
    solids[#solids + 1] = { x = g[1], y = GROUND, w = g[2], h = 40 }
  end
  -- platforms a jump can reach (a jump is about 80 high)
  for _, f in ipairs({ { 220, 70 }, { 700, 60 }, { 860, 120 }, { 1250, 70 }, { 1800, 60 } }) do
    solids[#solids + 1] = { x = f[1], y = GROUND - f[2], w = 96, h = 16 }
  end
  coins = {}
  for _, s in ipairs(solids) do
    if s.h == 16 then coins[#coins + 1] = { x = s.x + 40, y = s.y - 24, w = 16, h = 16 } end
  end
  enemies = {}
  for _, x in ipairs({ 380, 800, 1300, 1900, 2100 }) do
    enemies[#enemies + 1] = { x = x, y = GROUND - 18, w = 24, h = 18, vx = -1, from = x - 80, to = x + 80 }
  end
  -- (each box as large as its picture: art.on draws it on the box)
  p = { x = 30, y = GROUND - 20, w = 16, h = 20, vx = 0, vy = 0, left = false }
  cam = 0
end

local function reset()
  score, lives, state = 0, 3, "play"
  reset_level()
end

local function die()
  lives = lives - 1
  sound.tone(150, 200, "saw")
  if lives <= 0 then
    state = "over"
    sound.melody("E4:150 C4:150 A3:300")
  else
    -- back to the start of the level (never to a place that may be a pit)
    p.x, p.y, p.vx, p.vy = 30, GROUND - 20, 0, 0
  end
end

reset()
while true do
  local pad = ui.pad()
  if state == "play" then
    p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)
    if p.vx ~= 0 then p.left = p.vx < 0 end
    if pad.jumped and p.on_ground then
      p.vy = -9
      sound.tone(520, 40)
    end
    p.vy = math.min(p.vy + 0.5, 10)
    local falling = p.vy > 0
    game.move(p, p.vx, p.vy, solids)
    p.x = math.max(0, p.x)
    if p.y > VH then die() end -- fell into a pit
    for i = #coins, 1, -1 do   -- backwards: removing does not skip one
      if game.hit(p, coins[i]) then
        table.remove(coins, i)
        score = score + 10
        sound.tone(880, 40)
      end
    end
    for i = #enemies, 1, -1 do
      local e = enemies[i]
      e.x = e.x + e.vx
      if e.x < e.from or e.x > e.to then e.vx = -e.vx end
      if game.hit(p, e) then
        if falling and p.y + p.h < e.y + e.h then -- from above: stomped
          table.remove(enemies, i)
          p.vy = -6
          score = score + 50
          sound.tone(300, 60, "noise")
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
  end

  gfx.clear(0x6CA0FF)
  for _, s in ipairs(solids) do
    gfx.rect(s.x - cam, s.y, s.w, s.h, s.h == 16 and 0xC07030 or 0x408040)
  end
  for _, c in ipairs(coins) do gfx.circle(c.x + 8 - cam, c.y + 8, 7, 0xFFD020, true) end
  -- characters drawn on their boxes, so they stand on what they stand on
  for _, e in ipairs(enemies) do art.on(e, art.samples.slime, cam) end
  gfx.rect(LEVEL - 50 - cam, GROUND - 120, 4, 120, 0xFFFFFF) -- the flag
  gfx.rect(LEVEL - 46 - cam, GROUND - 120, 30, 20, 0xFF4040)
  art.on(p, art.samples.hero, cam, 0, p.left)
  gfx.text(8, 8, "SCORE " .. score .. "  LIFE " .. lives, 0xFFFFFF)
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  if state == "won" and ui.message("YOU WIN!  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
