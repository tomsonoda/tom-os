-- a ball that leaves at the bottom and comes back: there for a moment only
local W, H = gfx.mode("Falls")
local y = 0
while true do
  y = y + 7
  if y > H + 40 then y = 0 end
  gfx.clear(0x101020)
  gfx.rect(W // 2, y, 8, 8, 0xffffff)
  gfx.flip()
end
