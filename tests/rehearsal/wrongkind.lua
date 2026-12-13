-- One value too many in a multiple assignment: moves gets a table. The
-- test run's error says where moves is given its value.
local W, H = gfx.mode("Moves")
local chosen, matched, moves, win
chosen, matched, moves, win = {}, {}, {}, 0, false
while true do
  gfx.clear(0x101020)
  gfx.text(10, 10, "MOVES " .. moves, 0xFFFFFF)
  gfx.flip()
end
