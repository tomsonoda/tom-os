-- a level far wider than the screen, drawn at x - cam: its pieces pass the
-- edges by design, and stand over them while the camera rests
local W, H = gfx.mode("World")
local cam = 0
while true do
  gfx.clear(0x6CA0FF)
  for i = 0, 20 do
    gfx.rect(i * 300 - cam, H - 40, 280, 40, 0x408040)
  end
  gfx.text(8, 8, "a world", 0xFFFFFF)
  gfx.flip()
end
