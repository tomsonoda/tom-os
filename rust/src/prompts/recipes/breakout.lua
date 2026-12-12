-- A breakout: a paddle along the bottom follows the finger, the ball
-- bounces off the walls, the paddle and the bricks, and breaks them.
-- Bricks are kept in a list and taken out with table.remove, going
-- through the list backwards; a level with no bricks left is won.
local W, H = gfx.mode("Breakout")
local COLS, ROWS = 8, 6
local BW, BH = (W - 16) // COLS, 18
local paddle, ball, bricks, score, lives, level, state

local function new_level()
  bricks = {}
  for r = 1, ROWS do
    for c = 1, COLS do
      bricks[#bricks + 1] = { x = 8 + (c - 1) * BW, y = 70 + (r - 1) * BH, w = BW - 2, h = BH - 2, color = ({ 0xE04040, 0xE09030, 0xE0E040, 0x40E040, 0x40A0E0, 0xA040E0 })[r] }
    end
  end
  ball = { x = W // 2, y = H - 140, w = 10, h = 10, vx = 0, vy = 0, stuck = true }
end

local function reset()
  paddle = { x = W // 2 - 40, y = H - 80, w = 80, h = 12 }
  score, lives, level, state = 0, 3, 1, "play"
  new_level()
end

reset()
while true do
  local mx, _, down = gfx.mouse()
  if state == "play" then
    if down then paddle.x = math.max(0, math.min(W - paddle.w, mx - paddle.w // 2)) end
    if ball.stuck then
      -- waits on the paddle until a tap serves it, up and a little to the side
      ball.x, ball.y = paddle.x + paddle.w // 2 - 5, paddle.y - 12
      if gfx.tap() then
        ball.stuck = false
        ball.vx, ball.vy = (math.random() < 0.5 and -1 or 1) * 2.5, -(4 + level * 0.5)
      end
    else
      ball.x = ball.x + ball.vx
      if ball.x < 0 or ball.x + ball.w > W then
        ball.vx = -ball.vx
        ball.x = math.max(0, math.min(W - ball.w, ball.x))
        sound.tone(440, 20)
      end
      ball.y = ball.y + ball.vy
      if ball.y < 40 then
        ball.vy, ball.y = math.abs(ball.vy), 40 -- the ceiling: from now on downwards
        sound.tone(440, 20)
      end
      if ball.vy > 0 and game.hit(ball, paddle) then
        -- where it hits the paddle decides the angle
        local where = (ball.x + 5 - paddle.x - paddle.w / 2) / (paddle.w / 2)
        ball.vx, ball.vy = where * 5 + (where >= 0 and 0.5 or -0.5), -math.abs(ball.vy) -- never straight up
        sound.tone(660, 30)
      end
      for i = #bricks, 1, -1 do
        if game.hit(ball, bricks[i]) then
          table.remove(bricks, i)
          ball.vy = -ball.vy -- one brick turns the ball once
          score = score + 10
          sound.tone(200 + i * 10, 50, "square")
          break
        end
      end
      if #bricks == 0 then
        level = level + 1
        sound.melody("C5:100 E5:100 G5:200")
        new_level()
      end
      if ball.y > H then
        lives = lives - 1
        sound.tone(150, 300, "noise")
        if lives == 0 then
          state = "over"
          sound.melody("E4:150 C4:150 A3:300")
        else
          ball.stuck = true
        end
      end
    end
  end
  gfx.clear(0x101020)
  for _, b in ipairs(bricks) do gfx.rect(b.x, b.y, b.w, b.h, b.color) end
  gfx.rect(paddle.x, paddle.y, paddle.w, paddle.h, 0xFFFFFF)
  if state == "play" then gfx.rect(math.floor(ball.x), math.floor(ball.y), ball.w, ball.h, 0xFFFFFF) end
  gfx.text(8, 10, "SCORE " .. score .. "  LIVES " .. lives .. "  LEVEL " .. level, 0xFFFFFF)
  if ball.stuck and state == "play" then gfx.text(W // 2 - 48, H // 2, "TAP TO SERVE", 0xFFFF80) end
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
