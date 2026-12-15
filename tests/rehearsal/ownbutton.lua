-- a button of the app's own (a rectangle with words on it) whose words
-- stick out of it: sent back
local W, H = gfx.mode("Own")
while true do
  gfx.clear(0x101018)
  local bw = 80
  gfx.rect(60, H - 90, bw, 60, 0x3A4A6A)
  gfx.text(60 + bw // 2 - 64, H - 68, "もういちどあそぶ", 0xFFFFFF)
  local tx, ty = gfx.tap()
  gfx.flip()
end
