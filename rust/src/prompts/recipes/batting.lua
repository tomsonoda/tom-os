-- A sport on a field (here: batting in baseball), seen from above and
-- behind home plate. The pitcher throws, a tap swings the bat; when it
-- hits depends on the timing, and the timing sends the ball left, centre
-- or right. Fielders run for it. Three outs end an inning, three innings
-- the game. Other sports keep the same parts: a field drawn with rects,
-- players as boxes that move towards a target, a ball with a speed.
local W, H = gfx.mode("Batter")
local HOME = { x = W // 2, y = H - 160 }
local MOUND = { x = W // 2, y = H // 2 }
local fielders, ball, outs, inning, runs, bases, phase, wait, msg, strikes

local function new_pitch()
  ball = { x = MOUND.x, y = MOUND.y, vx = 0, vy = 0, flying = false }
  phase, wait = "ready", 60
  for i, f in ipairs(fielders) do f.x, f.y = f.home[1], f.home[2] end
end

local function reset()
  fielders = {}
  for _, p in ipairs({ { W * 0.2, H * 0.25 }, { W * 0.5, H * 0.15 }, { W * 0.8, H * 0.25 }, { W * 0.3, H * 0.45 }, { W * 0.7, H * 0.45 } }) do
    fielders[#fielders + 1] = { home = { math.floor(p[1]), math.floor(p[2]) }, x = 0, y = 0 }
  end
  outs, inning, runs, bases, strikes, msg = 0, 1, 0, 0, 0, "Tap to swing"
  new_pitch()
end

local function out(why)
  outs, strikes, msg = outs + 1, 0, why
  sound.tone(200, 120)
  if outs == 3 then
    outs, bases, inning = 0, 0, inning + 1
    msg = msg .. "  - side out"
    if inning > 3 then phase = "over" sound.melody("C5:100 G4:100 C5:300") return end
  end
  new_pitch()
end

local function safe(n)
  -- every runner goes on n bases, the batter to base n (bases: one bit a
  -- base, first base the lowest); those past third have scored
  bases = (bases << n) | (1 << (n - 1))
  local home = bases >> 3
  while home > 0 do
    runs, home = runs + (home & 1), home >> 1
  end
  bases = bases & 7
  msg = ({ "SINGLE!", "DOUBLE!", "TRIPLE!", "HOME RUN!" })[n]
  sound.melody(n == 4 and "C5:80 E5:80 G5:80 C6:200" or "E5:80 G5:120")
  strikes = 0
  new_pitch()
end

reset()
while true do
  local tapped = gfx.tap()
  if phase == "ready" then
    wait = wait - 1
    if wait == 0 then
      phase = "pitch"
      ball.vy = 4 + math.random() * 3 + inning * 0.5
      sound.tone(500, 30)
    end
  elseif phase == "pitch" then
    ball.y = ball.y + ball.vy
    local d = ball.y - HOME.y -- < 0: not there yet
    if tapped and not ball.swung then
      ball.swung = true
      if math.abs(d) < 22 then
        -- early sends it to the left, late to the right; near zero: far
        ball.flying, phase = true, "fly"
        local angle = -math.pi / 2 + d / 22 * 0.7
        local power = 9 - math.abs(d) / 5
        ball.vx, ball.vy = math.cos(angle) * power, math.sin(angle) * power
        sound.tone(900, 40, "noise")
      end
    end
    if d > 30 then
      strikes = strikes + 1
      sound.tone(300, 60)
      if strikes == 3 then out("STRIKE OUT") else msg = "STRIKE " .. strikes new_pitch() end
    end
  elseif phase == "fly" then
    ball.x, ball.y = ball.x + ball.vx, ball.y + ball.vy
    ball.vx, ball.vy = ball.vx * 0.985, ball.vy * 0.985 -- it slows, and lands
    local landed = ball.vx * ball.vx + ball.vy * ball.vy < 1
    -- every fielder runs to the ball; one that reaches it while it is
    -- still fast (in the air) catches it; once it has landed it is a hit
    local fast = ball.vx * ball.vx + ball.vy * ball.vy > 20
    for _, f in ipairs(fielders) do
      local dx, dy = ball.x - f.x, ball.y - f.y
      local d = math.sqrt(dx * dx + dy * dy)
      if d > 0 then f.x, f.y = f.x + dx / d * 1.6, f.y + dy / d * 1.6 end
      if d < 12 and fast then
        out("CAUGHT - OUT")
        break
      end
    end
    if phase == "fly" and landed then
      for _, f in ipairs(fielders) do
        if math.abs(ball.x - f.x) < 30 and math.abs(ball.y - f.y) < 30 then
          out("GROUND OUT") -- a fielder was there when it landed
          break
        end
      end
    end
    if phase == "fly" then
      if ball.x < 0 or ball.x > W then out("FOUL - OUT")
      elseif ball.y < 30 then safe(4) -- over the fence
      elseif landed then safe(ball.y < H * 0.2 and 3 or ball.y < H * 0.35 and 2 or 1) end
    end
  end
  gfx.clear(0x2F7A35)
  gfx.circle(HOME.x, HOME.y + 40, 120, 0xB08050, true) -- the infield's dirt
  gfx.rect(HOME.x - 6, HOME.y - 6, 12, 12, 0xFFFFFF)
  gfx.circle(MOUND.x, MOUND.y, 14, 0xB08050, true)
  for _, f in ipairs(fielders) do gfx.rect(math.floor(f.x) - 6, math.floor(f.y) - 6, 12, 12, 0xE04040) end
  gfx.rect(MOUND.x - 6, MOUND.y - 20, 12, 12, 0xE04040)              -- the pitcher
  gfx.rect(HOME.x - 30, HOME.y - 4, 16, 24, 0x3050F0)                 -- the batter
  if ball.swung or tapped then gfx.rect(HOME.x - 16, HOME.y + 2, 40, 6, 0xC08040) end -- the bat
  if phase ~= "ready" then gfx.circle(math.floor(ball.x), math.floor(ball.y), 5, 0xFFFFFF, true) end
  gfx.text(8, 8, string.format("INNING %d/3  OUTS %d  RUNS %d", math.min(inning, 3), outs, runs), 0xFFFFFF)
  for i = 0, 2 do -- the bases, lit when a runner is on
    gfx.rect(W - 80 + i * 22, 30, 16, 16, (bases >> i) & 1 == 1 and 0xFFFF00 or 0x405040)
  end
  if msg then gfx.text(8, H - 60, msg, 0xFFFFFF, #msg * 16 > W - 16 and 1 or 2) end
  if phase == "over" and ui.message(runs .. " RUNS", "PLAY AGAIN") then reset() end
  gfx.flip()
end
