-- A 3D tank battle seen from behind the player's tank: an analog stick
-- drives (where it is pushed, seen from the camera), one button fires.
-- Six red tanks wait in an old orchard with walls; all of them beaten
-- wins. The same way makes any 3D battle in an arena or a maze.
--  * the level is rows of letters (g3d.level): it draws the walls, stops
--    tanks and shots at them, and takes away the bricks a shot breaks;
--  * g3d.map shows the walls, the enemies and the player from above, and
--    an arrow warns of an enemy near and out of view (behind);
--  * g3d.hit flashes the side a blow came from;
--  * the first enemy stands straight ahead behind bricks: the first shot
--    opens the way, and the others are met one by one.
local W, H = gfx.mode("Iron Orchard")
local PAD = 170                       -- the controls; the view is above them
local SR = 64                         -- the stick's radius
local SX, SY = 20 + SR, H - PAD // 2  -- the stick's middle
local BW = 120                        -- the fire button
local BX = W - 20 - BW
local MAP = 120                       -- the map, at the right top
local SPEED, SHOT, R = 0.11, 0.4, 0.75 -- R: how much room a tank needs
-- # stone, B bricks (a shot breaks them), T tree, W water, E an enemy,
-- P the player, + a repair; the first row is the farthest
local ROWS = {
  "####################",
  "#..E......#....E...#",
  "#.BBB..T..#..BBB...#",
  "#......T..B........#",
  "#..##.....#...##...#",
  "#E..#..+..BB..#...E#",
  "#...#.....#...#....#",
  "#.T...WWW....WW..T.#",
  "#.T...WWW....WW..T.#",
  "#......E...........#",
  "#..##.......B..##..#",
  "#...#..BBB..B..#.E.#",
  "#.+.#.......B..#...#",
  "#.......P..........#",
  "####################",
}
local level, p, cam, foes, shots, repairs, bursts
local lives, beaten, state, t, fired, hurt

-- the shortest turn from angle a to angle b, a part `k` of it
local function turn(a, b, k)
  local d = (b - a + math.pi) % (2 * math.pi) - math.pi
  return a + d * k
end

local function reset()
  level = g3d.level(ROWS, 2.4)
  local start = level.all("P")[1]
  p = { x = start.x, z = start.z, yaw = 0, wait = 0 }
  cam = 0                             -- the camera's yaw: behind the tank
  foes = {}
  for i, e in ipairs(level.all("E")) do
    foes[i] = { x = e.x, z = e.z, yaw = math.pi, dir = math.pi, wait = 60 + i * 20, think = i * 15 }
  end
  repairs, shots, bursts = level.all("+"), {}, {}
  lives, beaten, state, t, fired, hurt = 3, 0, "play", 0, false, 0
end

local function burst(x, z, color, text)
  bursts[#bursts + 1] = { x = x, z = z, color = color, text = text, age = 0 }
end

-- whether a tank at x, z would stand in a wall or in another tank
local function blocked(x, z, me)
  if level.blocked(x, z, R) then return true end
  if me ~= p and (x - p.x) ^ 2 + (z - p.z) ^ 2 < 3 then return true end
  for _, e in ipairs(foes) do
    if e ~= me and (x - e.x) ^ 2 + (z - e.z) ^ 2 < 3 then return true end
  end
  return false
end

-- a step towards `dir`; each direction on its own, to slide along a wall
local function drive(tank, dir, step)
  local dx, dz = g3d.forward(dir, step)
  local moved = false
  if not blocked(tank.x + dx, tank.z, tank) then tank.x, moved = tank.x + dx, true end
  if not blocked(tank.x, tank.z + dz, tank) then tank.z, moved = tank.z + dz, true end
  return moved
end

local function fire(tank, enemy)
  local dx, dz = g3d.forward(tank.yaw, 1.2)
  shots[#shots + 1] = { x = tank.x + dx, z = tank.z + dz, yaw = tank.yaw, enemy = enemy, age = 0 }
  music.sfx.shoot()
end

reset()
while true do
  t = t + 1
  -- the controls, in their band below the view
  local sx, sy = ui.stick(SX, SY, SR)
  local shoot = ui.held(BX, H - PAD + 20, BW, PAD - 40, ":fire", 0x8A3A3A)

  if state == "play" then
    music.loop(music.samples.battle)
    -- drive where the stick points, as seen from the camera
    local m = math.min(1, math.sqrt(sx * sx + sy * sy))
    if m > 0 then
      local dir = cam + math.atan(sx, sy)
      p.yaw = turn(p.yaw, dir, 0.2)
      drive(p, dir, SPEED * m)
      -- (the camera comes round slowly; not while the tank backs out)
      if sy > -0.3 then cam = turn(cam, p.yaw, 0.05 * m) end
    end
    p.wait = math.max(0, p.wait - 1)
    if (shoot or gfx.key("space")) and p.wait == 0 then
      p.wait, fired = 24, true
      fire(p, false)
    end
    -- the enemies: each drives about; one that sees the player near
    -- turns to them, waits a moment and fires
    for _, e in ipairs(foes) do
      local dx, dz = p.x - e.x, p.z - e.z
      local sees = dx * dx + dz * dz < 200 and level.sees(e.x, e.z, p.x, p.z)
      e.wait = math.max(0, e.wait - 1)
      if sees then
        e.yaw = turn(e.yaw, math.atan(dx, dz), 0.08)
        if e.wait == 0 then
          e.wait = 110
          fire(e, true)
        end
      else
        e.think = e.think - 1
        if e.think <= 0 or not drive(e, e.dir, 0.04) then
          e.dir, e.think = math.random(0, 3) * math.pi / 2, math.random(60, 160)
        end
        e.yaw = turn(e.yaw, e.dir, 0.1)
        e.wait = math.max(e.wait, 40)
      end
    end
    -- the shots: two short steps a frame, so that none jumps a wall
    for i = #shots, 1, -1 do
      local s, gone = shots[i], false
      s.age = s.age + 1
      for _ = 1, 2 do
        local dx, dz = g3d.forward(s.yaw, SHOT / 2)
        s.x, s.z = s.x + dx, s.z + dz
        local struck = level.hit(s.x, s.z)
        if struck then
          gone = true
          burst(s.x, s.z, 0xFFC060, struck == "B" and "CRASH" or "")
          if struck == "B" then music.sfx.explode() else music.sfx.hit() end
        elseif s.enemy then
          if (s.x - p.x) ^ 2 + (s.z - p.z) ^ 2 < 0.8 then
            gone = true
            if hurt == 0 then
              lives, hurt = lives - 1, 60
              music.sfx.hurt()
              local bx, bz = g3d.forward(s.yaw, -5)
              g3d.hit(p.x + bx, p.z + bz) -- (where the shot came from)
            end
          end
        else
          for k = #foes, 1, -1 do
            local e = foes[k]
            if (s.x - e.x) ^ 2 + (s.z - e.z) ^ 2 < 0.9 then
              gone, beaten = true, beaten + 1
              table.remove(foes, k)
              music.sfx.explode()
              burst(e.x, e.z, 0xFFE040, "+1")
              break
            end
          end
        end
        if gone then break end
      end
      if gone or s.age > 90 then table.remove(shots, i) end
    end
    -- a repair gives a life back
    for i = #repairs, 1, -1 do
      local r = repairs[i]
      if lives < 3 and (r.x - p.x) ^ 2 + (r.z - p.z) ^ 2 < 1.8 then
        table.remove(repairs, i)
        lives = lives + 1
        music.sfx.power()
        burst(r.x, r.z, 0xFF5070, "+1")
      end
    end
    hurt = math.max(0, hurt - 1)
    if #foes == 0 then state = "won" music.stop() music.jingle(music.samples.win) end
    if lives <= 0 then state = "over" music.stop() music.jingle(music.samples.lose) end
  end

  -- the world, from behind the tank, above the controls
  gfx.clear(0x101820)
  g3d.view(0, 0, W, H - PAD)
  g3d.follow(p.x, 0, p.z, cam, 7, 4.5)
  g3d.fog(0xB8D0D8, 60)
  g3d.sky(0xB8D0D8, 0x8A9A5A)
  level.draw()
  for _, r in ipairs(repairs) do g3d.heart(r.x, 0, r.z) end
  for _, e in ipairs(foes) do g3d.tank(e.x, 0, e.z, e.yaw, 0xC83830) end
  for _, s in ipairs(shots) do g3d.shot(s.x, 0.75, s.z, s.yaw, s.enemy) end
  if hurt % 10 < 6 then g3d.tank(p.x, 0, p.z, p.yaw, 0x3A78C8) end
  g3d.draw()

  -- on top, in 2D: what happened, the nearest enemy, the map
  for i = #bursts, 1, -1 do
    local b = bursts[i]
    b.age = b.age + 1
    local bx, by, unit = g3d.project(b.x, 0.8 + b.age * 0.03, b.z)
    if bx then
      local r = math.floor(unit * 0.3 * (1 + b.age / 6))
      local tw, ty = ui.width(b.text, 2), math.floor(by) - r - 20
      local tx = math.floor(bx) - tw // 2
      -- (only where all of it is seen: not cut at an edge of the view)
      if tx >= 0 and tx + tw <= W - MAP - 10 and ty >= 0 and ty + 16 <= H - PAD and r < 60 then
        if b.age < 10 then gfx.circle(math.floor(bx), math.floor(by), r, b.color) end
        gfx.text(tx, ty, b.text, b.color, 2)
      end
    end
    if b.age > 30 then table.remove(bursts, i) end
  end
  local near, best
  for _, e in ipairs(foes) do
    local d = (e.x - p.x) ^ 2 + (e.z - p.z) ^ 2
    if not best or d < best then near, best = e, d end
  end
  if near and state == "play" then g3d.guide(near.x, 1.2, near.z) end
  g3d.map(W - MAP - 10, 44, MAP)
  -- the fire button glows until the first shot
  if not fired then ui.glow(BX, H - PAD + 20, BW, PAD - 40) end
  for i = 1, 3 do
    art.sprite(10 + (i - 1) * 32, 10, art.samples.heart, 4, i <= lives and art.palette or { r = 0x505050 })
  end
  gfx.text(W - 150, 14, "TANKS " .. beaten .. "/" .. beaten + #foes, 0xFFFFFF, 2)
  if t < 180 and state == "play" then
    local goal = "Beat the red tanks!"
    local scale = ui.width(goal, 2) <= W - 20 and 2 or 1
    gfx.text((W - ui.width(goal, scale)) // 2, 44 + MAP + 16, goal, 0xFFF0A0, scale)
  end
  if state == "won" then
    if ui.message("THE ORCHARD IS FREE!", "PLAY AGAIN") then reset() end
  elseif state == "over" then
    if ui.message("BEATEN  " .. beaten .. " TANKS DOWN", "PLAY AGAIN") then reset() end
  end
  gfx.flip()
end
