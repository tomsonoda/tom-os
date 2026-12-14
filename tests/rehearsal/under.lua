-- The player stands partly under a button: no band of its own for the
-- controls.
local W, H = gfx.mode("Under")
while true do
  gfx.clear(0x103010)
  gfx.rect(W // 2 - 20, H - 100, 40, 40, 0xE03030)
  if ui.button(W // 2 - 60, H - 80, 120, 70, "FIRE") then end
  gfx.flip()
end
