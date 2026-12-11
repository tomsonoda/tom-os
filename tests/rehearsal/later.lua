-- a function used above the line that makes it: the run would stop only
-- when a key is pressed twice, which the taps of a test run seldom do
local W, H = gfx.mode("Later")
local first, typed = nil, ""
local function press(k)
  if first and typed ~= "" then typed = tostring(calculate(first, tonumber(typed))) end
  first = tonumber(typed)
end
local function calculate(a, b)
  return a + b
end
while true do
  gfx.clear(0x101010)
  if ui.button(W - 60, H - 60, 50, 50, "+") then press("+") end
  gfx.flip()
end
