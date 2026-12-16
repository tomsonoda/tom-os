-- A 3D action game seen from behind the hero: an analog stick on the left
-- moves the hero in the direction it is pushed (seen from the camera), a
-- sword button and a jump button on the right. The camera stays behind
-- the hero's back and turns after them slowly. The hero gathers the gems
-- of a meadow while slimes come after them; a sword stroke beats a
-- slime, a touch costs a heart. The same way makes any game of a hero in
-- a 3D world: change what the world holds and what the buttons do.
local W, H = gfx.mode("Gem Meadow")
local PAD = 170                       -- the controls; the view is above them
local SR = 64                         -- the stick's radius
local SX, SY = 20 + SR, H - PAD // 2  -- the stick's middle
local SIZE = 28                       -- the meadow, from -SIZE to SIZE
local SPEED, GRAVITY, JUMP = 0.16, 0.02, 0.32
local p, cam, trees, gems, slimes, hearts, got, hurt, swing, state, moved

-- the shortest turn from angle a to angle b, a part `k` of it
local function turn(a, b, k)
  local d = (b - a + math.pi) % (2 * math.pi) - math.pi
  return a + d * k
end

local function reset()
  p = { x = 0, y = 0, z = 0, vy = 0, yaw = 0 }
  cam = 0                             -- the camera's yaw: behind the hero
  trees, gems, slimes = {}, {}, {}
  for i = 1, 18 do
    local a, d = i * 2.4, 8 + (i * 7) % 18
    trees[i] = { x = math.cos(a) * d, z = math.sin(a) * d, r = 0.6 }
  end
  for i = 1, 8 do
    local a, d = i * 0.785, 6 + (i % 3) * 7
    gems[i] = { x = math.sin(a) * d, z = math.cos(a) * d, taken = false }
  end
  for i = 1, 4 do
    local a = i * 1.57 + 0.6
    slimes[i] = { x = math.sin(a) * 18, z = math.cos(a) * 18, alive = true, hop = i * 15 }
  end
  hearts, got, hurt, swing, state, moved = 3, 0, 0, 0, "play", false
end

-- whether the hero, at x, z, stands in a tree or outside the meadow
local function blocked(x, z)
  if math.abs(x) > SIZE - 1 or math.abs(z) > SIZE - 1 then return true end
  for _, t in ipairs(trees) do
    if (x - t.x) ^ 2 + (z - t.z) ^ 2 < (t.r + 0.4) ^ 2 then return true end
  end
  return false
end

reset()
while true do
  -- the controls, in their band below the view
  local sx, sy = ui.stick(SX, SY, SR)
  local bx = W - 20 - 2 * 76
  local strike = ui.button(bx, H - PAD + 20, 76, PAD - 40, ":fire")
  local jump = ui.held(bx + 80, H - PAD + 20, 72, PAD - 40, ":jump", 0x8A3A3A)

  if state == "play" then
    music.loop(music.samples.field)
    -- move where the stick points, as seen from the camera
    local m = math.min(1, math.sqrt(sx * sx + sy * sy))
    if m > 0 then
      moved = true
      local dir = cam + math.atan(sx, sy)
      p.yaw = turn(p.yaw, dir, 0.3)
      local dx, dz = g3d.forward(dir, SPEED * m)
      if not blocked(p.x + dx, p.z) then p.x = p.x + dx end
      if not blocked(p.x, p.z + dz) then p.z = p.z + dz end
      -- the camera comes round behind the hero, slowly; not while the
      -- hero walks towards it (it would spin)
      if sy > -0.3 then cam = turn(cam, p.yaw, 0.05 * m) end
    end
    -- jumping and falling back to the ground
    if (jump or gfx.key("space")) and p.y == 0 then p.vy = JUMP music.sfx.jump() end
    p.vy = p.vy - GRAVITY
    p.y = math.max(0, p.y + p.vy)
    if p.y == 0 then p.vy = 0 end
    -- a sword stroke: a slime in front of the hero, near, is beaten
    if (strike or gfx.key("enter")) and swing == 0 then
      swing = 12
      music.sfx.shoot()
      local fx, fz = g3d.forward(p.yaw, 1.2)
      for _, s in ipairs(slimes) do
        if s.alive and (s.x - p.x - fx) ^ 2 + (s.z - p.z - fz) ^ 2 < 2.2 then
          s.alive = false
          music.sfx.hit()
        end
      end
    end
    if swing > 0 then swing = swing - 1 end
    -- gems
    for _, g in ipairs(gems) do
      if not g.taken and (g.x - p.x) ^ 2 + (g.z - p.z) ^ 2 < 1.2 and p.y < 1.5 then
        g.taken, got = true, got + 1
        music.sfx.coin()
      end
    end
    -- slimes hop towards the hero when it is near
    for _, s in ipairs(slimes) do
      if s.alive then
        s.hop = s.hop + 1
        local dx, dz = p.x - s.x, p.z - s.z
        local d = math.sqrt(dx * dx + dz * dz)
        if d < 14 and d > 0.1 and s.hop % 40 < 20 then
          s.x, s.z = s.x + dx / d * 0.07, s.z + dz / d * 0.07
        end
        if d < 1 and hurt == 0 and p.y < 0.8 then
          hearts, hurt = hearts - 1, 60
          music.sfx.hurt()
          -- pushed back, away from the slime
          local kx, kz = -dx / math.max(d, 0.1) * 2, -dz / math.max(d, 0.1) * 2
          if not blocked(p.x + kx, p.z + kz) then p.x, p.z = p.x + kx, p.z + kz end
        end
      end
    end
    if hurt > 0 then hurt = hurt - 1 end
    if got == #gems then state = "won" music.stop() music.jingle(music.samples.win) end
    if hearts <= 0 then state = "over" music.stop() music.jingle(music.samples.lose) end
  end

  -- the world, from behind the hero, above the controls
  g3d.view(0, 0, W, H - PAD)
  g3d.follow(p.x, p.y, p.z, cam, 6, 3)
  g3d.fog(0xA8D8F0, 50)
  g3d.sky(0xA8D8F0, 0x5A9A48)
  for _, t in ipairs(trees) do
    g3d.box(t.x, 0, t.z, 0.5, 1.6, 0.5, 0x7A5030)
    g3d.ball(t.x, 2.3, t.z, 1.2, 0x2E7A34)
  end
  local spin = math.sin(tomos.time_ms() / 200) * 0.2
  for _, g in ipairs(gems) do
    if not g.taken then g3d.ball(g.x, 0.8 + spin, g.z, 0.35, 0x40E0F0) end
  end
  for _, s in ipairs(slimes) do
    if s.alive then
      local up = (s.hop % 40 < 20) and 0.25 or 0
      g3d.ball(s.x, 0.45 + up, s.z, 0.45, 0x48C048)
    end
  end
  -- the hero (blinking while hurt): legs, body, head, and the sword in front
  if hurt % 10 < 6 then
    g3d.box(p.x, p.y, p.z, 0.5, 0.6, 0.4, 0x3A4A8A)
    g3d.box(p.x, p.y + 0.6, p.z, 0.6, 0.7, 0.45, 0x2E8A3A)
    g3d.ball(p.x, p.y + 1.55, p.z, 0.3, 0xF2C8A0)
    local fx, fz = g3d.forward(p.yaw, swing > 0 and 0.9 or 0.45)
    g3d.ball(p.x + fx, p.y + (swing > 0 and 1.0 or 1.55), p.z + fz, swing > 0 and 0.2 or 0.08, swing > 0 and 0xE8E8F0 or 0x101010)
  end
  g3d.draw()

  -- on top, in 2D: hearts, gems, and the first hint
  for i = 1, 3 do
    art.sprite(10 + (i - 1) * 32, 10, art.samples.heart, 4, i <= hearts and art.palette or { r = 0x505050 })
  end
  gfx.text(W - 150, 14, "GEMS " .. got .. "/" .. #gems, 0xFFFFFF, 2)
  if not moved then
    gfx.text(10, H - PAD - 28, "Push the stick to walk", 0xFFFFFF)
  end
  if state == "won" then
    if ui.message("ALL GEMS FOUND!", "PLAY AGAIN") then reset() end
  elseif state == "over" then
    if ui.message("THE SLIMES WON  " .. got .. " GEMS", "PLAY AGAIN") then reset() end
  end
  gfx.flip()
end
