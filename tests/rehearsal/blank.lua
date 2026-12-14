-- Clears the screen and shows it, but draws nothing on it.
local W, H = gfx.mode("Blank")
while true do
  gfx.clear(0x000000)
  gfx.flip()
end
