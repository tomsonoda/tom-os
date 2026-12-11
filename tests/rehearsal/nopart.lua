-- a part of gfx that does not exist, on a line a test run does not reach
local W, H = gfx.mode("No part")
local over = false
while true do
  gfx.clear(0x101010)
  gfx.text(10, 10, "playing", 0xFFFFFF)
  if over then
    gfx.wait(500)
  end
  gfx.flip()
end
