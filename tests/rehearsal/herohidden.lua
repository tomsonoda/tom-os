-- A 3D game whose camera follows the hero, but the hero is never drawn:
-- the player sees a meadow move and no one in it.
local W, H = gfx.mode("No hero")
local PAD = 170
local p, cam = { x = 0, y = 0, z = 0 }, 0
while true do
  local sx, sy = ui.stick(84, H - PAD // 2, 64)
  local dx, dz = g3d.forward(cam + math.atan(sx, sy), 0.15 * math.min(1, math.sqrt(sx * sx + sy * sy)))
  p.x, p.z = p.x + dx, p.z + dz
  g3d.view(0, 0, W, H - PAD)
  g3d.follow(p.x, p.y, p.z, cam, 6, 3)
  g3d.sky(0xA8D8F0, 0x5A9A48)
  for i = 1, 12 do
    g3d.box(math.sin(i) * 12, 0, math.cos(i) * 12, 0.6, 2, 0.6, 0x7A5030)
  end
  g3d.draw()
  music.loop(music.samples.field)
  gfx.flip()
end
