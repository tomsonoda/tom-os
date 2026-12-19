-- A 3D game written on the phone that gives a key only x and z: the
-- error is inside the kit, and must be told at the app's line.
local W, H = gfx.mode("Key")
local PAD = 170
local p, cam = { x = 0, y = 0, z = 0, yaw = 0 }, 0
local key = { x = 2, z = 5 }
while true do
  local sx, sy = ui.stick(84, H - PAD // 2, 64)
  g3d.view(0, 0, W, H - PAD)
  g3d.follow(p.x, p.y, p.z, cam, 6, 3)
  g3d.sky(0xA8D8F0, 0x5A9A48)
  g3d.person(p.x, p.y, p.z, p.yaw)
  g3d.key(key.x, key.z)
  g3d.draw()
  music.loop(music.samples.field)
  gfx.flip()
end
