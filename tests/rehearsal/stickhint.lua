-- A hint just above the band of the controls, as in the recipe for 3D
-- games, and a stick in that band: the hint is not under the stick (the
-- stick is pressed above its middle in a test run, but covers only where
-- it is drawn).
local W, H = gfx.mode("Stick hint")
local PAD, SR = 170, 64
local SX, SY = 20 + SR, H - PAD // 2
local x, y = 0, 0
while true do
  gfx.clear(0x103010)
  local sx, sy = ui.stick(SX, SY, SR)
  x, y = (x + sx * 4) % W, (y - sy * 4) % (H - PAD)
  gfx.circle(math.floor(x), math.floor(y), 10, 0xFFFFFF, true)
  gfx.text(10, H - PAD - 28, "Collect rupees, open the chests", 0xFFFFFF)
  gfx.flip()
end
