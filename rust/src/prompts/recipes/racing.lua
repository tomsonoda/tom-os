-- A racing game seen from behind the car, the road going into the
-- distance: each row of the screen below the horizon is a slice of road
-- further away, drawn narrower, and the road's curve shifts the far
-- slices sideways. The car steers with two held buttons; other cars come
-- from the distance and grow. The same way of drawing makes a skiing or
-- running game, or a shooter flying into the screen.
local W, H = gfx.mode("Racer")
local PAD = 120
local VH = H - PAD                -- the view; the controls below it
local HORIZON = VH // 3
local LENGTH = 400                -- the course, in segments; laps go round it
local course, x, speed, dist, cars, lap, time, state, crash

local function reset()
  -- the course: how much each segment curves
  course = {}
  for i = 1, LENGTH do
    local s = (i // 50) % 4
    course[i] = ({ 0, 0.6, 0, -0.8 })[s + 1]
  end
  x, speed, dist, lap, time, state, crash = 0, 0, 0, 1, 0, "race", 0
  cars = {}
  for i = 1, 6 do cars[i] = { at = i * 60, lane = (i % 3) - 1, speed = 2.2 } end
end

local function curve_at(d)
  return course[math.floor(d) % LENGTH + 1]
end

reset()
while true do
  local left = ui.held(8, VH + 10, W // 3 - 12, PAD - 20, "<")
  local right = ui.held(W - W // 3 + 4, VH + 10, W // 3 - 12, PAD - 20, ">")
  local brake = ui.held(W // 3 + 4, VH + 10, W // 3 - 8, PAD - 20, "BRAKE", 0x8A3A3A)
  if state == "race" then
    time = time + 1 / 60
    if crash > 0 then
      crash, speed = crash - 1, 0.5
    else
      speed = brake and math.max(0, speed - 0.1) or math.min(4, speed + 0.03)
    end
    x = x + ((right and 1 or 0) - (left and 1 or 0)) * 0.04 * (speed / 4 + 0.3)
    x = x - curve_at(dist) * speed * 0.006 -- a curve pushes the car outwards
    if math.abs(x) > 1 then speed = math.min(speed, 1.5) end -- off the road: slow
    x = math.max(-1.6, math.min(1.6, x))
    dist = dist + speed * 0.1
    for _, c in ipairs(cars) do
      c.at = c.at + c.speed * 0.1
      local ahead = (c.at - dist) % LENGTH
      -- close in front, in the same place across: a crash
      if ahead < 1.0 and crash == 0 and math.abs(c.lane * 0.5 - x) < 0.35 then
        crash = 40
        sound.tone(120, 200, "noise")
      end
    end
    if dist >= lap * LENGTH then
      lap = lap + 1
      sound.melody("C5:100 G5:200")
      if lap > 3 then
        state = "done"
        sound.melody("C5:120 E5:120 G5:120 C6:300")
      end
    end
  end

  -- a row of the road from x1 to x2, the part that is on the screen
  local function span(x1, x2, y, c)
    x1, x2 = math.max(0, x1), math.min(W, x2)
    if x2 > x1 then gfx.rect(x1, y, x2 - x1, 2, c) end
  end
  gfx.clear(0x60A0F0)
  gfx.rect(0, HORIZON, W, VH - HORIZON, 0x308030)
  -- the road, row by row from the horizon down: near rows are wide
  local shift, rowcx = 0, {}
  for y = VH - 1, HORIZON, -2 do
    local z = (y - HORIZON) / (VH - HORIZON)  -- 1 near, 0 far
    local depth = 1 / (z + 0.05)               -- how far away the row is
    shift = shift + curve_at(dist + depth) * (1 - z) * 2
    local half = math.floor(W * 0.45 * z + 2)
    -- the bend grows with distance; the car's place across shifts the near rows most
    local cx = W // 2 + math.floor(shift * 0.5 - x * W * 0.45 * z)
    rowcx[y] = cx
    local stripe = math.floor(dist + depth) % 2 == 0
    span(cx - half - half // 8, cx + half + half // 8, y, stripe and 0xE0E0E0 or 0xC03030)
    span(cx - half, cx + half, y, stripe and 0x606060 or 0x686868)
    if stripe then span(cx - 1, cx + 2, y, 0xFFFFFF) end
  end
  -- the other cars, far ones first, at the size and place of their row
  table.sort(cars, function(a, b) return (a.at - dist) % LENGTH > (b.at - dist) % LENGTH end)
  for _, c in ipairs(cars) do
    local ahead = (c.at - dist) % LENGTH
    if ahead > 0.5 and ahead < 25 then
      local z = 1 / ahead - 0.05
      if z > 0 and z <= 1 then
        local y = HORIZON + math.floor(z * (VH - HORIZON))
        local half = W * 0.45 * z
        local road = rowcx[y - (y - VH + 1) % 2] or W // 2 -- the middle of the road on that row
        local cx = road + math.floor((c.lane * 0.5) * half)
        local w = math.max(4, math.floor(60 * z))
        if cx - w // 2 >= 0 and cx + w // 2 <= W then gfx.rect(cx - w // 2, y - w // 2, w, w // 2, 0x2040C0) end
      end
    end
  end
  -- the player's car, always at the bottom in the middle
  gfx.rect(W // 2 - 30, VH - 50, 60, 30, crash % 8 < 4 and 0xE02020 or 0xFFFFFF)
  gfx.rect(W // 2 - 34, VH - 28, 14, 14, 0x101010)
  gfx.rect(W // 2 + 20, VH - 28, 14, 14, 0x101010)
  gfx.text(8, 8, string.format("LAP %d/3  %.1f s  %d km/h", math.min(lap, 3), time, math.floor(speed * 60)), 0xFFFFFF)
  if state == "done" and ui.message(string.format("FINISH  %.1f s", time), "RACE AGAIN") then reset() end
  gfx.flip()
end
