-- A 3D action game seen from behind the hero: an analog stick on the left
-- moves the hero in the direction it is pushed (seen from the camera), a
-- sword button and a jump button on the right. The camera stays behind
-- the hero's back and turns after them slowly. The hero gathers the gems
-- of a meadow; slimes sleep by some of them, and a touch costs a heart.
-- The same way makes any game of a hero in a 3D world: change what the
-- world holds and what the buttons do.
-- It teaches itself, as a good game does from its first screen, with no
-- page of rules:
--  * the goal is said once, in one line, and then shown: each gem has a
--    beacon of light seen over the trees, and an arrow leads to the next;
--  * the first gem lies straight ahead, a few steps away, and a trail of
--    gems goes on from it: the first push of the stick is rewarded;
--  * each new thing is met alone, where it is needed: a gem up on a rock
--    (the jump button glows before it), then a sleeping slime by a gem
--    (the sword button glows when it is near);
--  * every action is answered at once: a sound, a burst, a "+1";
--  * each thing is known at a glance by its look, made with the ready
--    models: the gems float, turn and twinkle (things to take), the
--    slimes have eyes and teeth and turn to the hero (enemies; asleep,
--    their eyes are shut), the trees, rocks and the old wall stand still.
local W, H = gfx.mode("Gem Meadow")
local PAD = 170                       -- the controls; the view is above them
local SR = 64                         -- the stick's radius
local SX, SY = 20 + SR, H - PAD // 2  -- the stick's middle
local BW = 76                         -- the width of each button
local BX = W - 20 - 2 * BW            -- the sword button; jump right of it
local SIZE = 28                       -- the meadow, from -SIZE to SIZE
local SPEED, GRAVITY, JUMP = 0.16, 0.02, 0.32
local MAP = 120                       -- the map, at the right top
local GOAL = "Gather the 8 gems!"
local p, cam, trees, rocks, walls, gems, slimes, drops, bursts
local hearts, got, hurt, swing, state, t, jumped

-- the shortest turn from angle a to angle b, a part `k` of it
local function turn(a, b, k)
  local d = (b - a + math.pi) % (2 * math.pi) - math.pi
  return a + d * k
end

local function reset()
  p = { x = 0, y = 0, z = 0, vy = 0, yaw = 0, step = 0 }
  cam = 0                             -- the camera's yaw: behind the hero
  -- the first gems straight ahead, then a trail bending to the right:
  -- one up on a rock (a jump), one by a sleeping slime (the sword), and
  -- the last ones further away, found by their beacons
  gems = {
    { x = 0, z = 4 }, { x = 0, z = 7 }, { x = 1.5, z = 10 },
    { x = 5, z = 12, y = 1.2 },
    { x = 10, z = 12 }, { x = 15, z = 5 }, { x = 9, z = -6 }, { x = -9, z = -4 },
  }
  for _, g in ipairs(gems) do g.y, g.taken = g.y or 0, false end
  rocks = { { x = 5, z = 12, w = 2.2, h = 1.2 } }
  -- trees round the edge, and clumps away from the trail
  trees = {}
  for i = 1, 24 do
    local a = i * math.pi / 12
    trees[#trees + 1] = { x = math.sin(a) * 24, z = math.cos(a) * 24, kind = i % 3 == 0 and "round" or "pine" }
  end
  for _, c in ipairs({ { -6, 8 }, { -5, 14 }, { 6, 3 }, { 18, 14 }, { 4, -12 }, { -14, 6 } }) do
    trees[#trees + 1] = { x = c[1], z = c[2], kind = "round" }
  end
  -- an old wall beside the trail: a landmark
  walls = { { x = -3.5, z = 11, w = 3, h = 1.6, d = 0.6 } }
  -- slimes sleep until the hero comes near; then they hop after them
  slimes = {
    { x = 11, z = 14, alive = true, hop = 0, awake = false },
    { x = 16, z = 7, alive = true, hop = 10, awake = false },
    { x = -10, z = -7, alive = true, hop = 20, awake = false },
  }
  drops = {}                         -- hearts left by beaten slimes
  bursts = {}
  hearts, got, hurt, swing, state, t, jumped = 3, 0, 0, 0, "play", 0, false
end

-- the height of the ground at x, z: the top of a rock, or 0
local function ground(x, z)
  for _, r in ipairs(rocks) do
    if math.abs(x - r.x) < r.w / 2 and math.abs(z - r.z) < r.w / 2 then return r.h end
  end
  return 0
end

-- whether the hero, at x, z and height y, is in a tree, in a rock, or
-- outside the meadow
local function blocked(x, z, y)
  if math.abs(x) > SIZE - 1 or math.abs(z) > SIZE - 1 then return true end
  for _, tr in ipairs(trees) do
    if (x - tr.x) ^ 2 + (z - tr.z) ^ 2 < 1.0 then return true end
  end
  for _, w in ipairs(walls) do
    if math.abs(x - w.x) < w.w / 2 + 0.3 and math.abs(z - w.z) < w.d / 2 + 0.3 then return true end
  end
  return ground(x, z) > y + 0.05
end

-- a burst of light where something happened, and what it gave
local function burst(x, y, z, color, text)
  bursts[#bursts + 1] = { x = x, y = y, z = z, color = color, text = text, age = 0 }
end

-- the gem the arrow leads to: the first one not taken, in the trail's order
local function next_gem()
  for _, g in ipairs(gems) do
    if not g.taken then return g end
  end
end

reset()
while true do
  t = t + 1
  -- the controls, in their band below the view
  local sx, sy = ui.stick(SX, SY, SR)
  local strike = ui.button(BX, H - PAD + 20, BW, PAD - 40, ":sword")
  local jump = ui.held(BX + BW + 4, H - PAD + 20, BW - 4, PAD - 40, ":jump", 0x8A3A3A)

  if state == "play" then
    music.loop(music.samples.field)
    -- move where the stick points, as seen from the camera
    local m = math.min(1, math.sqrt(sx * sx + sy * sy))
    if m > 0 then
      local dir = cam + math.atan(sx, sy)
      p.yaw = turn(p.yaw, dir, 0.3)
      local dx, dz = g3d.forward(dir, SPEED * m)
      if not blocked(p.x + dx, p.z, p.y) then p.x = p.x + dx end
      if not blocked(p.x, p.z + dz, p.y) then p.z = p.z + dz end
      p.step = p.step + m * 0.5          -- (the legs swing as the hero walks)
      -- the camera comes round behind the hero, slowly; not while the
      -- hero walks towards it (it would spin)
      if sy > -0.3 then cam = turn(cam, p.yaw, 0.05 * m) end
    end
    -- jumping, falling, and standing on a rock
    local floor_y = ground(p.x, p.z)
    if (jump or gfx.key("space")) and p.y <= floor_y then
      p.vy, jumped = JUMP, true
      music.sfx.jump()
    end
    p.vy = p.vy - GRAVITY
    p.y = p.y + p.vy
    if p.y <= floor_y then p.y, p.vy = floor_y, 0 end
    -- a sword stroke: a slime in front of the hero, near, is beaten
    if (strike or gfx.key("enter")) and swing == 0 then
      swing = 12
      music.sfx.shoot()
      local fx, fz = g3d.forward(p.yaw, 1.2)
      for _, s in ipairs(slimes) do
        if s.alive and (s.x - p.x - fx) ^ 2 + (s.z - p.z - fz) ^ 2 < 2.2 then
          s.alive = false
          -- a beaten slime leaves a heart, when one is missing
          if hearts < 3 then drops[#drops + 1] = { x = s.x, z = s.z } end
          music.sfx.hit()
          burst(s.x, 0.6, s.z, 0x80FF80, "POW")
        end
      end
    end
    if swing > 0 then swing = swing - 1 end
    -- gems: taken where the hero's body reaches them
    for _, g in ipairs(gems) do
      if not g.taken and (g.x - p.x) ^ 2 + (g.z - p.z) ^ 2 < 1.2 and math.abs(p.y - g.y) < 0.8 then
        g.taken, got = true, got + 1
        music.sfx.coin()
        burst(g.x, g.y + 0.8, g.z, 0x40E0F0, "+1")
      end
    end
    for i = #drops, 1, -1 do
      local d = drops[i]
      if (d.x - p.x) ^ 2 + (d.z - p.z) ^ 2 < 1.2 then
        table.remove(drops, i)
        hearts = math.min(3, hearts + 1)
        music.sfx.power()
        burst(d.x, 1.2, d.z, 0xF03050, "+1")
      end
    end
    -- slimes wake when the hero is near, and hop towards them
    for _, s in ipairs(slimes) do
      if s.alive then
        local dx, dz = p.x - s.x, p.z - s.z
        local d = math.sqrt(dx * dx + dz * dz)
        if not s.awake and d < 5 then s.awake = true music.sfx.select() burst(s.x, 1.4, s.z, 0xFFE040, "!") end
        if s.awake then
          s.hop = s.hop + 1
          if d < 12 and d > 0.1 and s.hop % 40 < 20 then
            s.x, s.z = s.x + dx / d * 0.05, s.z + dz / d * 0.05
          end
        end
        if d < 1 and hurt == 0 and p.y < 0.8 then
          hearts, hurt = hearts - 1, 60
          music.sfx.hurt()
          g3d.hit(s.x, s.z)           -- (the side it came from flashes)
          -- pushed back, away from the slime
          local kx, kz = dx / math.max(d, 0.1) * 2, dz / math.max(d, 0.1) * 2
          if not blocked(p.x + kx, p.z + kz, p.y) then p.x, p.z = p.x + kx, p.z + kz end
        end
      end
    end
    if hurt > 0 then hurt = hurt - 1 end
    if got == #gems then state = "won" music.stop() music.jingle(music.samples.win) end
    if hearts <= 0 then state = "over" music.stop() music.jingle(music.samples.lose) end
  end

  -- the world, from behind the hero, above the controls (the whole
  -- canvas is cleared first: the band of the controls too, or a glow
  -- drawn there once would stay)
  gfx.clear(0x101820)
  g3d.view(0, 0, W, H - PAD)
  g3d.follow(p.x, p.y, p.z, cam, 6, 3)
  g3d.fog(0xA8D8F0, 50)
  g3d.sky(0xA8D8F0, 0x5A9A48)
  -- the scenery stands still
  for _, tr in ipairs(trees) do g3d.tree(tr.x, 0, tr.z, 1, tr.kind) end
  for _, r in ipairs(rocks) do g3d.rock(r.x, 0, r.z, r.w, r.h) end
  for _, w in ipairs(walls) do g3d.bricks(w.x, 0, w.z, w.w, w.h, w.d, 0x9A948A) end
  -- the gems float and twinkle, each with its beacon seen from afar
  for _, g in ipairs(gems) do
    if not g.taken then
      g3d.gem(g.x, g.y, g.z, 0x30D0F0)
      g3d.beacon(g.x, g.y + 1.8, g.z, 0xC8F8FF)
    end
  end
  for _, d in ipairs(drops) do g3d.heart(d.x, 0, d.z) end
  -- the slimes face the hero; asleep, their eyes are shut
  for _, s in ipairs(slimes) do
    if s.alive then
      local up = (s.awake and s.hop % 40 < 20) and 0.25 or 0
      g3d.slime(s.x, up, s.z, math.atan(p.x - s.x, p.z - s.z), 0x48C048, 1, s.awake)
    end
  end
  -- the hero (blinking while hurt), the sword swept in a stroke
  if hurt % 10 < 6 then
    g3d.person(p.x, p.y, p.z, p.yaw, { sword = true }, p.step, swing / 12)
  end
  g3d.draw()

  -- on top, in 2D: what happened, where to go, and what to press now
  for i = #bursts, 1, -1 do
    local b = bursts[i]
    b.age = b.age + 1
    local bx, by, unit = g3d.project(b.x, b.y + b.age * 0.03, b.z)
    if bx then
      local r = math.floor(unit * 0.3 * (1 + b.age / 6))
      local tw, ty = ui.width(b.text, 2), math.floor(by) - r - 20
      local tx = math.floor(bx) - tw // 2
      -- (only where all of it is seen: not cut at an edge of the view)
      if tx >= 0 and tx + tw <= W - MAP - 10 and ty >= 0 and ty + 16 <= H - PAD and r < 60 then
        if b.age < 12 then gfx.circle(math.floor(bx), math.floor(by), r, b.color) end
        gfx.text(tx, ty, b.text, b.color, 2)
      end
    end
    if b.age > 30 then table.remove(bursts, i) end
  end
  local g = next_gem()
  if g and state == "play" then g3d.guide(g.x, g.y + 1.6, g.z) end
  -- the map: the hero, the trees and walls, gems and slimes from above;
  -- it also warns of a slime near and out of view
  g3d.map(W - MAP - 10, 44, MAP)
  -- the jump button glows before the rock until a jump is tried; the
  -- sword button whenever an awake slime is near, until one is beaten
  for _, r in ipairs(rocks) do
    if not jumped and (r.x - p.x) ^ 2 + (r.z - p.z) ^ 2 < 12 then ui.glow(BX + BW + 4, H - PAD + 20, BW - 4, PAD - 40) end
  end
  for _, s in ipairs(slimes) do
    if s.alive and s.awake and (s.x - p.x) ^ 2 + (s.z - p.z) ^ 2 < 16 and swing == 0 then
      ui.glow(BX, H - PAD + 20, BW, PAD - 40)
    end
  end
  -- hearts, gems, and the goal, said once at the start
  for i = 1, 3 do
    art.sprite(10 + (i - 1) * 32, 10, art.samples.heart, 4, i <= hearts and art.palette or { r = 0x505050 })
  end
  gfx.text(W - 150, 14, "GEMS " .. got .. "/" .. #gems, 0xFFFFFF, 2)
  if t < 180 and state == "play" then
    local scale = ui.width(GOAL, 2) <= W - 20 and 2 or 1
    gfx.text((W - ui.width(GOAL, scale)) // 2, 44 + MAP + 16, GOAL, 0xFFF0A0, scale)
  end
  if state == "won" then
    if ui.message("ALL GEMS FOUND!", "PLAY AGAIN") then reset() end
  elseif state == "over" then
    if ui.message("THE SLIMES WON  " .. got .. " GEMS", "PLAY AGAIN") then reset() end
  end
  gfx.flip()
end
