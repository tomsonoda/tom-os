-- A shooting game that scrolls: the ship stays on the screen, the stars
-- and the enemies come towards it. Here upwards (the ship at the bottom
-- follows the finger and fires by itself); for one that scrolls sideways
-- swap x and y: the ship at the left, enemies from the right. For
-- invaders in rows, make the enemies once and move them together.
local W, H = gfx.mode("Shooter")
local ship, shots, enemies, bullets, stars, score, lives, over, frame

local function reset()
  ship = { x = W // 2 - 12, y = H - 120, w = 24, h = 24, safe = 0 }
  shots, enemies, bullets, stars = {}, {}, {}, {}
  for i = 1, 40 do stars[i] = { x = math.random(0, W - 1), y = math.random(0, H - 1), v = math.random(1, 3) } end
  score, lives, over, frame = 0, 3, false, 0
end

reset()
while true do
  frame = frame + 1
  if not over then
    -- the ship goes towards the finger, a little above it so that it can be seen
    local mx, my, down = gfx.mouse()
    if down then
      ship.x = ship.x + math.max(-8, math.min(8, mx - 12 - ship.x))
      ship.y = ship.y + math.max(-8, math.min(8, my - 70 - ship.y))
      ship.x = math.max(0, math.min(W - ship.w, ship.x))
      ship.y = math.max(40, math.min(H - ship.h, ship.y))
    end
    if frame % 8 == 0 then
      shots[#shots + 1] = { x = ship.x + 10, y = ship.y - 8, w = 4, h = 10 }
      sound.tone(900, 15, "square", 0.2)
    end
    -- more enemies as the score grows; each kind moves its own way
    if frame % math.max(15, 45 - score // 100) == 0 then
      local kind = math.random(3)
      local x = math.random(40, W - 64)
      enemies[#enemies + 1] = { x = x, x0 = x, y = -24, w = 24, h = 24, kind = kind, t = 0, hp = kind == 3 and 3 or 1 }
    end
    for i = #shots, 1, -1 do
      shots[i].y = shots[i].y - 10
      if shots[i].y < -10 then table.remove(shots, i) end
    end
    for i = #enemies, 1, -1 do
      local e = enemies[i]
      e.t = e.t + 1
      e.y = e.y + (e.kind == 3 and 1 or 2)
      if e.kind == 2 then e.x = e.x0 + math.sin(e.t / 15) * 40 end -- weaves about where it came in
      if e.kind == 3 and e.t % 60 == 0 then                        -- shoots at the ship
        local dx, dy = ship.x - e.x, ship.y - e.y
        local d = math.max(1, math.sqrt(dx * dx + dy * dy))
        bullets[#bullets + 1] = { x = e.x + 10, y = e.y + 20, w = 6, h = 6, vx = dx / d * 3, vy = dy / d * 3 }
      end
      local gone = e.y > H
      for j = #shots, 1, -1 do
        if not gone and game.hit(shots[j], e) then
          table.remove(shots, j)
          e.hp = e.hp - 1
          if e.hp <= 0 then
            gone = true
            score = score + e.kind * 10
            sound.tone(200, 80, "noise")
          end
        end
      end
      if not gone and ship.safe == 0 and game.hit(ship, e) then
        gone = true
        ship.hurt = true
      end
      if gone then table.remove(enemies, i) end
    end
    for i = #bullets, 1, -1 do
      local b = bullets[i]
      b.x, b.y = b.x + b.vx, b.y + b.vy
      if ship.safe == 0 and game.hit(ship, b) then
        ship.hurt = true
        table.remove(bullets, i)
      elseif b.y > H or b.y < 0 or b.x < 0 or b.x > W then
        table.remove(bullets, i)
      end
    end
    ship.safe = math.max(0, ship.safe - 1)
    if ship.hurt then
      ship.hurt = false
      lives, ship.safe = lives - 1, 90
      sound.tone(120, 300, "noise")
      if lives <= 0 then
        over = true
        sound.melody("E4:150 C4:150 A3:300")
      end
    end
  end
  gfx.clear(0x000010)
  for _, s in ipairs(stars) do
    s.y = (s.y + s.v) % H -- the stars passing by are the scrolling
    gfx.pixel(s.x, s.y, 0x8080A0)
  end
  for _, s in ipairs(shots) do gfx.rect(s.x, s.y, s.w, s.h, 0xFFFF80) end
  for _, e in ipairs(enemies) do
    gfx.rect(e.x, e.y, e.w, e.h, ({ 0xE04040, 0xE0A030, 0xA040E0 })[e.kind])
  end
  for _, b in ipairs(bullets) do gfx.circle(b.x + 3, b.y + 3, 3, 0xFF80FF, true) end
  if not over and ship.safe % 8 < 4 then
    gfx.rect(ship.x + 8, ship.y, 8, 24, 0x60C0FF)
    gfx.rect(ship.x, ship.y + 12, 24, 8, 0x60C0FF)
  end
  gfx.text(8, 8, "SCORE " .. score .. "   SHIPS " .. lives, 0xFFFFFF)
  if over and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
