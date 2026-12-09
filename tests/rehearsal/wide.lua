-- bricks of a fixed width: the last column reaches over the right edge
local W, H = gfx.mode("Wide")
local bw = math.floor(W / 7)
while true do
  gfx.clear(0x101020)
  for i = 0, 7 do
    gfx.rect(4 + i * (bw + 4), 40, bw, 16, 0xff4040)
  end
  gfx.flip()
end
