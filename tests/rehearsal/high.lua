-- rows counted from the bottom: the top row is above the canvas
local W, H = gfx.mode("High")
local bh = math.floor(H / 7) - 10
local startY = H - (bh * 7 + 10)
while true do
  gfx.clear(0x101020)
  for r = -1, 3 do
    gfx.rect(10, startY + r * (bh + 10), W - 20, bh, 0x3050a0)
  end
  gfx.flip()
end
