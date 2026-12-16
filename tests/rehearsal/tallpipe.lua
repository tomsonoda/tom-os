-- a level with a pipe higher than the player can jump, and the rest of
-- the level beyond it
local W, H = gfx.mode("Tall pipe")
local G = H - ui.pad_height - 40
local solids = {
  { x = 0, y = G, w = W, h = 40 },
  { x = 300, y = G - 120, w = 48, h = 120 }, -- a jump rises about 76
  { x = 600, y = G - 60, w = 48, h = 60 },
}
local p = { x = 30, y = G - 20, w = 16, h = 20, vx = 0, vy = 0 }
music.loop(music.samples.town)
while true do
  local pad = ui.pad()
  p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)
  if pad.jumped and p.on_ground then p.vy = -9; music.sfx.jump() end
  p.vy = math.min(p.vy + 0.5, 10)
  game.move(p, p.vx, p.vy, solids)
  music.tick()
  gfx.clear(0x203040)
  for _, s in ipairs(solids) do gfx.rect(s.x, s.y, s.w, s.h, 0x40A040) end
  gfx.rect(math.floor(p.x), math.floor(p.y), p.w, p.h, 0xE04040)
  gfx.flip()
end
