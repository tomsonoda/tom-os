-- A 3D game: the player walks through a walled field seen through their
-- own eyes and picks up the coins before the time runs out. The world is
-- made of g3d boxes (walls, pillars), balls (coins) and a floor, drawn
-- each frame from the camera; turning and walking use held buttons along
-- the bottom. The same way makes a maze, a drive, a flight or a 3D
-- shooter: change what the world holds and how the camera moves.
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
  -- the buttons (one finger each; several at once)
  local bw = W // 4
  local left = ui.held(0, H - PAD, bw, PAD, "<")
  local back = ui.held(bw, H - PAD, bw, PAD, "v")
  local fwd = ui.held(bw * 2, H - PAD, bw, PAD, "^")
  local right = ui.held(bw * 3, H - PAD, W - bw * 3, PAD, ">")

  if state == "play" then
    music.loop(music.samples.field)       -- the scene's music (the same song goes on)
    if left or gfx.key("left") then yaw = yaw - 0.04 end
    if right or gfx.key("right") then yaw = yaw + 0.04 end
    local step = 0
    if fwd or gfx.key("up") then step = 0.12 end
    if back or gfx.key("down") then step = -0.08 end
    local dx, dz = g3d.forward(yaw, step)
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
  for _, w in ipairs(walls) do g3d.box(w.x, 0, w.z, w.w, 3, w.d, 0xB0705A) end
  local spin = math.sin(time / 10) * 0.15
  for _, c in ipairs(coins) do
    if not c.taken then g3d.ball(c.x, 1 + spin, c.z, 0.4, 0xFFD030) end
  end
  g3d.draw()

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
