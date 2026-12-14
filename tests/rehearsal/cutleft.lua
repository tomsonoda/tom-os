-- The score begins left of the screen: its first letters are cut off.
local W, H = gfx.mode("Cut")
while true do
  gfx.clear(0x101030)
  gfx.text(-20, 10, "SCORE 120", 0xFFFFFF, 2)
  gfx.flip()
end
