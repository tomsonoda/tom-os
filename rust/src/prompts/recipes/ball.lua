-- A game with a ball and paddles (here: pong for two on one screen, one
-- at the top and one at the bottom). Each player's finger is found with
-- gfx.touches(): gfx.mouse would see only one of them. For a breakout,
-- keep the bottom paddle and put bricks (boxes, found with game.hit)
-- where the top player is.
local W, H = gfx.mode("Pong")
local PW, PH = 80, 12
local top = { x = W // 2 - PW // 2, y = 40, w = PW, h = PH, score = 0 }
local bottom = { x = W // 2 - PW // 2, y = H - 40 - PH, w = PW, h = PH, score = 0 }
local ball = { x = 0, y = 0, w = 10, h = 10, vx = 0, vy = 0 }
local winner

local function serve(dir)
  ball.x, ball.y = W // 2 - 5, H // 2 - 5
  ball.vx, ball.vy = (math.random() < 0.5 and -1 or 1) * 2.5, dir * 4
end

local function reset()
  top.score, bottom.score, winner = 0, 0, nil
  serve(1)
end

-- the ball leaves a paddle at an angle that depends on where it hit
local function bounce(p, dir)
  local where = (ball.x + ball.w / 2 - (p.x + p.w / 2)) / (p.w / 2) -- -1 .. 1
  ball.vx = where * 5
  ball.vy = dir * math.min(math.abs(ball.vy) + 0.3, 9)
  sound.tone(660, 30)
end

reset()
while true do
  -- every finger moves the paddle of the half of the screen it is in
  for _, f in ipairs(gfx.touches()) do
    local p = f.y < H // 2 and top or bottom
    p.x = math.max(0, math.min(W - p.w, f.x - p.w // 2))
  end
  if not winner then
    ball.x, ball.y = ball.x + ball.vx, ball.y + ball.vy
    if ball.x < 0 then ball.x, ball.vx = 0, -ball.vx end
    if ball.x > W - ball.w then ball.x, ball.vx = W - ball.w, -ball.vx end
    if ball.vy < 0 and game.hit(ball, top) then bounce(top, 1) end
    if ball.vy > 0 and game.hit(ball, bottom) then bounce(bottom, -1) end
    if ball.y < -ball.h then bottom.score = bottom.score + 1 sound.tone(200, 120) serve(1) end
    if ball.y > H then top.score = top.score + 1 sound.tone(200, 120) serve(-1) end
    if top.score >= 5 then winner = "TOP" elseif bottom.score >= 5 then winner = "BOTTOM" end
  end
  gfx.clear(0x101010)
  gfx.rect(0, H // 2, W, 1, 0x404040)
  gfx.text(10, H // 2 - 40, tostring(top.score), 0xFFFFFF, 2)
  gfx.text(10, H // 2 + 10, tostring(bottom.score), 0xFFFFFF, 2)
  gfx.rect(top.x, top.y, top.w, top.h, 0xFF8040)
  gfx.rect(bottom.x, bottom.y, bottom.w, bottom.h, 0x40A0FF)
  if not winner then gfx.rect(math.floor(ball.x), math.floor(ball.y), ball.w, ball.h, 0xFFFFFF) end
  if winner and ui.message(winner .. " WINS", "PLAY AGAIN") then reset() end
  gfx.flip()
end
