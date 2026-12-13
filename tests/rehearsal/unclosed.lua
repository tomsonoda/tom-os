-- A function closed with } instead of end (as a model wrote it on the
-- phone): the test run's error shows the lines it is about.
local W, H = gfx.mode("Critters")
local function make(level)
  local hp = level * 10
  return {level=level, hp=hp,
    atk=level * 2}
}

while true do
  gfx.clear(0x101020)
  gfx.text(10, 10, "HP " .. make(3).hp, 0xFFFFFF)
  gfx.flip()
end
