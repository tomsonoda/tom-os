-- a button whose words are wider than the button: sent back
local W, H = gfx.mode("Long")
local n = 0
while true do
  gfx.clear(0x101018)
  gfx.text(10, 10, "COUNT " .. n, 0xFFFFFF)
  if ui.button(10, H - 80, 90, 60, "INCREASEBYONE") then n = n + 1 end
  gfx.flip()
end
