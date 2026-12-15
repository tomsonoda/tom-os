-- the same game, played: the player runs and jumps with the pad
local W, H = gfx.mode("Live pad")
local solids = { { x = 0, y = H - ui.pad_height - 40, w = W, h = 40 } }
local p = { x = 30, y = 0, w = 16, h = 20, vx = 0, vy = 0 }
music.loop(music.samples.town)
while true do
  local pad = ui.pad()
  p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)
  if pad.jumped and p.on_ground then p.vy = -9; music.sfx.jump() end
  p.vy = math.min(p.vy + 0.5, 10)
  game.move(p, p.vx, p.vy, solids)
  music.tick()
  gfx.clear(0x203040)
  for _, s in ipairs(solids) do gfx.rect(s.x, s.y, s.w, s.h, 0x806040) end
  gfx.rect(math.floor(p.x), math.floor(p.y), p.w, p.h, 0xE04040)
  gfx.flip()
end
