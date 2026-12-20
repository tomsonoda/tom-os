-- A 3D game: the player walks through a walled field seen through their
-- own eyes and picks up the coins before the time runs out. The world is
-- made of ready models (g3d.bricks, g3d.coin) with a map of it, drawn
-- each frame from the camera; an analog stick below turns (left and
-- right) and walks (forward and back), as far as it is pushed. Through
-- the eyes is for a maze, a drive, a flight or a 3D shooter; a game of a
-- hero who runs, jumps and fights is seen from behind instead (the 3D
-- action app, g3d.follow).
local W, H = gfx.mode("Coins 3D")
local PAD = 150                       -- the buttons; the view is above them
local SIZE = 24                       -- the field, from -SIZE to SIZE
local walls, coins, px, pz, yaw, score, time, state, flash

local function reset()
  walls = {}
  -- the walls around the field
  walls[#walls + 1] = { x = 0, z = SIZE, w = SIZE * 2, d = 1 }
  walls[#walls + 1] = { x = 0, z = -SIZE, w = SIZE * 2, d = 1 }
  walls[#walls + 1] = { x = SIZE, z = 0, w = 1, d = SIZE * 2 }
  walls[#walls + 1] = { x = -SIZE, z = 0, w = 1, d = SIZE * 2 }
  -- pillars inside, in a grid
  for i = -2, 2 do
    for j = -2, 2 do
      if (i + j) % 2 == 0 and not (i == 0 and j == 0) then
        walls[#walls + 1] = { x = i * 8, z = j * 8, w = 2, d = 2 }
      end
    end
  end
  coins = {}
  for i = 1, 10 do
    coins[i] = { x = math.random(-SIZE + 3, SIZE - 3), z = math.random(-SIZE + 3, SIZE - 3), taken = false }
  end
  px, pz, yaw, score, time, state, flash = 0, -4, 0, 0, 60 * 60, "play", 0
end

-- whether a place is inside a wall (with room for the player's body)
local function blocked(x, z)
  for _, w in ipairs(walls) do
    if math.abs(x - w.x) < w.w / 2 + 0.4 and math.abs(z - w.z) < w.d / 2 + 0.4 then return true end
  end
  return false
end

reset()
while true do
  gfx.clear(0x000000)
  -- the stick, in the middle of the band below the view
  local sx, sy = ui.stick(W // 2, H - PAD // 2, 64)

  if state == "play" then
    music.loop(music.samples.field)       -- the scene's music (the same song goes on)
    yaw = yaw + sx * 0.05
    local dx, dz = g3d.forward(yaw, sy * (sy > 0 and 0.12 or 0.08))
    -- each direction on its own: sliding along a wall
    if not blocked(px + dx, pz) then px = px + dx end
    if not blocked(px, pz + dz) then pz = pz + dz end
    for _, c in ipairs(coins) do
      if not c.taken and (c.x - px) ^ 2 + (c.z - pz) ^ 2 < 1.2 then
        c.taken, score, flash = true, score + 1, 10
        music.sfx.coin()
      end
    end
    time = time - 1
    if score == #coins then state = "won" music.stop() music.jingle(music.samples.win) end
    if time <= 0 then state = "over" music.stop() music.jingle(music.samples.lose) end
  end

  -- the world, from the player's eyes, in the part above the buttons
  g3d.view(0, 0, W, H - PAD)
  g3d.camera(px, 1.6, pz, yaw, -0.05)
  g3d.fog(0x9CC8E8, 45)
  g3d.sky(0x9CC8E8, 0x4E7A3C)
  for _, w in ipairs(walls) do g3d.bricks(w.x, 0, w.z, w.w, 3, w.d, 0xB0705A) end
  for _, c in ipairs(coins) do
    if not c.taken then g3d.coin(c.x, 0, c.z, 1.2) end
  end
  g3d.draw()
  g3d.map(W - 130, 44, 120)             -- the walls, the coins and the player from above

  -- on top, in 2D: what the player must know
  if flash > 0 then gfx.box(0, 0, W, H - PAD, 0xFFF0A0) gfx.box(1, 1, W - 2, H - PAD - 2, 0xFFF0A0) flash = flash - 3 end
  gfx.text(10, 10, "COINS " .. score .. "/" .. #coins, 0xFFFFFF, 2)
  gfx.text(W - 120, 10, "TIME " .. time // 60, 0xFFFFFF, 2)
  if state == "won" then
    if ui.message("ALL COINS!  TIME LEFT " .. time // 60, "PLAY AGAIN") then reset() end
  elseif state == "over" then
    if ui.message("TIME UP  " .. score .. " COINS", "PLAY AGAIN") then reset() end
  end
  gfx.flip()
end
