local W, H = gfx.mode("Good")
local n = 0
while true do
  local tx, ty = gfx.tap()
  if tx then n = n + 1 end
  gfx.clear(0x101020)
  gfx.rect(10, 10, W - 20, 40, 0x304060)
  gfx.text(20, 20, "taps " .. n, 0xffffff, 1)
  gfx.flip()
end
