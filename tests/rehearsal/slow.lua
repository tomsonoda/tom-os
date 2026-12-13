-- Every frame takes long (as on a busy machine): the test run's time runs
-- out before its frames do, which is not ending by itself.
local W, H = gfx.mode("Slow")
while true do
  local t = tomos.time_ms()
  while tomos.time_ms() - t < 100 do end
  gfx.clear(0x101020)
  gfx.rect(10, 10, W - 20, 40, 0x304060)
  gfx.flip()
end
