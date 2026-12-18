-- A hint written over the stick itself: sent back, with where the stick
-- is and the line that writes the hint.
local W, H = gfx.mode("On stick")
local PAD, SR = 170, 64
local SX, SY = 20 + SR, H - PAD // 2
local x, y = 0, 0
while true do
  gfx.clear(0x103010)
  local sx, sy = ui.stick(SX, SY, SR)
  x, y = (x + sx * 4) % W, (y - sy * 4) % (H - PAD)
  gfx.circle(math.floor(x), math.floor(y), 10, 0xFFFFFF, true)
  gfx.text(10, SY - 8, "Collect rupees", 0xFFFFFF)
  gfx.flip()
end
