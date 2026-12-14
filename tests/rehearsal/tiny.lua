-- A button no finger hits for sure.
local W, H = gfx.mode("Tiny")
local n = 0
while true do
  gfx.clear(0x202030)
  if ui.button(10, 10, 20, 20, "x") then n = n + 1 end
  gfx.text(10, 60, "pressed " .. n, 0xFFFFFF)
  gfx.flip()
end
