-- A race seen from above: the track is a loop drawn on the ground; the
-- car turns with two held buttons and speeds up by itself. Off the track
-- the car is slow. The camera follows the car, so the track can be far
-- larger than the screen. Laps count when the car passes the checkpoints
-- in order.
local W, H = gfx.mode("Circuit")
local PAD = 110
local VH = H - PAD
-- the middle line of the track: points, joined in a loop
local TRACK = { { 300, 200 }, { 900, 200 }, { 1100, 400 }, { 1000, 800 }, { 600, 700 }, { 400, 1000 }, { 150, 900 }, { 120, 450 } }
local WIDTH = 90 -- of the road
local car, lap, next_cp, time, started, state

local function reset()
  car = { x = 300, y = 200, angle = 0, speed = 0 }
  lap, next_cp, time, started, state = 1, 2, 0, tomos.time_ms(), "race"
end

-- how far (x, y) is from the middle line
local function off_road(x, y)
  local best = math.huge
  for i = 1, #TRACK do
    local a, b = TRACK[i], TRACK[i % #TRACK + 1]
    local dx, dy = b[1] - a[1], b[2] - a[2]
    local t = math.max(0, math.min(1, ((x - a[1]) * dx + (y - a[2]) * dy) / (dx * dx + dy * dy)))
    local px, py = a[1] + t * dx - x, a[2] + t * dy - y
    best = math.min(best, px * px + py * py)
  end
  return math.sqrt(best) > WIDTH / 2
end

reset()
while true do
  local left = ui.held(8, VH + 10, W // 2 - 12, PAD - 20, "<")
  local right = ui.held(W // 2 + 4, VH + 10, W // 2 - 12, PAD - 20, ">")
  if state == "race" then
    time = (tomos.time_ms() - started) / 1000
    car.angle = car.angle + ((right and 1 or 0) - (left and 1 or 0)) * 0.05
    local top = off_road(car.x, car.y) and 1.5 or 5
    car.speed = car.speed + (car.speed < top and 0.08 or -0.15)
    car.x, car.y = car.x + math.cos(car.angle) * car.speed, car.y + math.sin(car.angle) * car.speed
    local cp = TRACK[next_cp]
    if (car.x - cp[1]) ^ 2 + (car.y - cp[2]) ^ 2 < (WIDTH) ^ 2 then
      if next_cp == 1 then
        lap = lap + 1
        sound.melody("C5:80 G5:160")
        if lap > 3 then
          state = "done"
          sound.melody("C5:100 E5:100 G5:100 C6:300")
        end
      else
        sound.tone(700, 30)
      end
      next_cp = next_cp % #TRACK + 1
    end
  end
  local cx, cy = car.x - W // 2, car.y - VH // 2 -- the camera
  gfx.clear(0x3A8A3A)
  -- the road: circles along each piece of the middle line
  for i = 1, #TRACK do
    local a, b = TRACK[i], TRACK[i % #TRACK + 1]
    local n = math.floor(math.sqrt((b[1] - a[1]) ^ 2 + (b[2] - a[2]) ^ 2) / 20)
    for k = 0, n do
      local x, y = a[1] + (b[1] - a[1]) * k / n - cx, a[2] + (b[2] - a[2]) * k / n - cy
      if x > -WIDTH and x < W + WIDTH and y > -WIDTH and y < VH + WIDTH then
        gfx.circle(math.floor(x), math.floor(y), WIDTH // 2, 0x606060, true)
      end
    end
  end
  local cp = TRACK[next_cp]
  gfx.circle(math.floor(cp[1] - cx), math.floor(cp[2] - cy), 8, next_cp == 1 and 0xFFFFFF or 0xFFFF00, true)
  -- the car: a box turned to its angle, as a few points along it
  for k = -10, 10, 2 do
    local x, y = W // 2 + math.cos(car.angle) * k, VH // 2 + math.sin(car.angle) * k
    gfx.circle(math.floor(x), math.floor(y), 6, 0xE02020, true)
  end
  gfx.rect(0, VH, W, PAD, 0x202020)
  gfx.text(8, 8, string.format("LAP %d/3   %.1f s", math.min(lap, 3), time), 0xFFFFFF)
  if state == "done" and ui.message(string.format("FINISH  %.1f s", time), "RACE AGAIN") then reset() end
  gfx.flip()
end
