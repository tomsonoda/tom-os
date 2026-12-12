-- A table with a ball that rolls by itself (here: pinball): gravity
-- pulls the ball down, it bounces off round bumpers and the walls, and
-- two flippers at the bottom, held with the left and right halves of
-- the screen, knock it back up. Billiards and the like use the same
-- ball: a speed that slows a little every frame, and bounces.
local W, H = gfx.mode("Pinball")
local BOTTOM = H - 40
local bumpers = {
  { x = W * 0.3, y = H * 0.25, r = 22 }, { x = W * 0.7, y = H * 0.25, r = 22 },
  { x = W * 0.5, y = H * 0.4, r = 26 }, { x = W * 0.25, y = H * 0.55, r = 16 }, { x = W * 0.75, y = H * 0.55, r = 16 },
}
-- a flipper turns about its pivot (x, y): angle a goes from DOWN (at rest)
-- to UP (held), quickly up and slower down; a flipper that is turning up
-- strikes the ball, harder the nearer its tip
local DOWN, UP = 0.5, -0.45
local FL = { { x = W * 0.18, y = BOTTOM - 90, len = W * 0.3, side = 1, a = DOWN }, { x = W * 0.82, y = BOTTOM - 90, len = W * 0.3, side = -1, a = DOWN } }
local STEPS = 4 -- small steps a frame: a fast ball or flipper does not pass through things
local ball, score, balls, state

local function launch()
  ball = { x = W - 20, y = BOTTOM - 140, vx = -2.5 - math.random(), vy = -13, r = 8 }
end

local function reset()
  score, balls, state = 0, 3, "play"
  launch()
end

-- bounce the ball off a line segment (a flipper or a slope); `push(t)` is an
-- extra kick, t being where it hits (0 at the start of the segment, 1 at its end)
local function segment(x1, y1, x2, y2, push)
  local dx, dy = x2 - x1, y2 - y1
  local t = math.max(0, math.min(1, ((ball.x - x1) * dx + (ball.y - y1) * dy) / (dx * dx + dy * dy)))
  local px, py = x1 + t * dx, y1 + t * dy
  local nx, ny = ball.x - px, ball.y - py
  local d = math.sqrt(nx * nx + ny * ny)
  if d < ball.r and d > 0 then
    nx, ny = nx / d, ny / d
    ball.x, ball.y = px + nx * ball.r, py + ny * ball.r
    local v = ball.vx * nx + ball.vy * ny
    if v < 0 then
      ball.vx, ball.vy = ball.vx - 1.8 * v * nx, ball.vy - 1.8 * v * ny
    end
    if push then
      local p = push(t)
      ball.vx, ball.vy = ball.vx + nx * p, ball.vy + ny * p
    end
  end
end

reset()
while true do
  -- a finger on the left half holds the left flipper up, on the right half the right one
  local held = { false, false }
  for _, f in ipairs(gfx.touches()) do held[f.x < W // 2 and 1 or 2] = true end
  if state == "play" then
    for _ = 1, STEPS do
      ball.vy = ball.vy + 0.24 / STEPS
      ball.x, ball.y = ball.x + ball.vx / STEPS, ball.y + ball.vy / STEPS
      if ball.x < ball.r then ball.x, ball.vx = ball.r, math.abs(ball.vx) * 0.9 end
      if ball.x > W - ball.r then ball.x, ball.vx = W - ball.r, -math.abs(ball.vx) * 0.9 end
      if ball.y < ball.r + 30 then ball.y, ball.vy = ball.r + 30, math.abs(ball.vy) * 0.9 end
      for _, b in ipairs(bumpers) do
        local dx, dy = ball.x - b.x, ball.y - b.y
        local d = math.sqrt(dx * dx + dy * dy)
        if d < b.r + ball.r and d > 0 then
          ball.x, ball.y = b.x + dx / d * (b.r + ball.r), b.y + dy / d * (b.r + ball.r)
          ball.vx, ball.vy = dx / d * 7, dy / d * 7 -- a bumper kicks the ball away
          b.lit = 8
          score = score + 100
          sound.tone(700 + b.r * 10, 30)
        end
      end
      -- the slopes that lead to the flippers, and the flippers themselves
      segment(0, BOTTOM - 160, FL[1].x, FL[1].y)
      segment(W, BOTTOM - 160, FL[2].x, FL[2].y)
      for i, f in ipairs(FL) do
        local was = f.a
        if held[i] then f.a = math.max(UP, f.a - 0.28 / STEPS) else f.a = math.min(DOWN, f.a + 0.12 / STEPS) end
        local rising = f.a < was
        f.ex, f.ey = f.x + f.side * f.len * math.cos(f.a), f.y + f.len * math.sin(f.a)
        segment(f.x, f.y, f.ex, f.ey, rising and function(t) return 1 + 3 * t end or nil)
      end
    end
    for _, b in ipairs(bumpers) do b.lit = math.max(0, (b.lit or 0) - 1) end
    if ball.y > H + 20 then
      balls = balls - 1
      sound.tone(150, 300, "saw")
      if balls == 0 then state = "over" sound.melody("E4:150 C4:150 A3:300") else launch() end
    end
  end
  gfx.clear(0x101030)
  for _, b in ipairs(bumpers) do gfx.circle(math.floor(b.x), math.floor(b.y), b.r, (b.lit or 0) > 0 and 0xFFFFFF or 0xE04080, true) end
  gfx.line(0, BOTTOM - 160, math.floor(FL[1].x), math.floor(FL[1].y), 0xC0C0C0)
  gfx.line(W, BOTTOM - 160, math.floor(FL[2].x), math.floor(FL[2].y), 0xC0C0C0)
  for _, f in ipairs(FL) do
    for k = -2, 2 do gfx.line(math.floor(f.x), math.floor(f.y) + k, math.floor(f.ex or f.x), math.floor(f.ey or f.y) + k, 0xFFD040) end
  end
  if state == "play" then gfx.circle(math.floor(ball.x), math.floor(ball.y), ball.r, 0xE0E0E0, true) end
  gfx.text(8, 8, "SCORE " .. score .. "   BALLS " .. balls, 0xFFFFFF)
  if state == "over" and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
