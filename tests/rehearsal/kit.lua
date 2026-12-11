-- a small platform game made of the ready-made parts (ui, game)
local W, H = gfx.mode("Kit")
local ground = H - ui.pad_height - 40
local solids = { { x = 0, y = ground, w = 900, h = 40 }, { x = 140, y = ground - 70, w = 110, h = 16 }, { x = 420, y = ground - 50, w = 96, h = 16 },
  { x = -20, y = 0, w = 20, h = H }, { x = 900, y = 0, w = 20, h = H } }
local coins = { { x = 60, y = ground - 20, w = 12, h = 12 }, { x = 180, y = ground - 90, w = 12, h = 12 }, { x = 600, y = ground - 20, w = 12, h = 12 } }
local p = { x = 30, y = 40, w = 16, h = 20, vx = 0, vy = 0 }
local score, cam = 0, 0
assert(game.hit({ x = 0, y = 0, w = 10, h = 10 }, { x = 9, y = 9, w = 5, h = 5 }))
assert(not game.hit({ x = 0, y = 0, w = 10, h = 10 }, { x = 10, y = 0, w = 5, h = 5 }))
local frames = 0
while true do
  frames = frames + 1
  gfx.clear(0x60A0FF)
  for _, b in ipairs(solids) do
    local x0, x1 = math.max(0, b.x - cam), math.min(W, b.x + b.w - cam)
    if x1 > x0 then gfx.rect(x0, b.y, x1 - x0, b.h, 0x805020) end
  end
  for i = #coins, 1, -1 do
    local c = coins[i]
    if game.hit(p, c) then table.remove(coins, i) score = score + 1 sound.tone(990, 40)
    elseif c.x - cam >= 0 and c.x + c.w - cam <= W then gfx.rect(c.x - cam, c.y, c.w, c.h, 0xFFD000) end
  end
  local pad = ui.pad()
  p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)
  if pad.jumped and p.on_ground then p.vy = -9 sound.tone(660, 40) end
  p.vy = math.min(p.vy + 0.5, 10)
  game.move(p, p.vx, p.vy, solids)
  -- (it never falls through the ground or leaves the world)
  assert(math.floor(p.y) + p.h <= ground, "fell through the ground")
  assert(p.x >= 0 and p.x + p.w <= 900, "left the world")
  cam = math.max(0, math.min(900 - W, math.floor(p.x) - W // 2))
  local px = math.floor(p.x) - cam
  gfx.rect(math.max(0, math.min(W - p.w, px)), math.floor(p.y), p.w, p.h, 0xE03030)
  if ui.button(8, 8, 96, 40, "Score " .. score) then score = 0 end
  for _, f in ipairs(gfx.touches()) do assert(f.x >= 0 and f.x < W and f.y >= 0 and f.y < H) end
  -- (a text to change, and the panel a game ends with)
  local name, changed = ui.input(112, 8, W - 120, 40, "tom", "name")
  assert(name == "tom" and changed == false)
  if frames > 60 and ui.message("GAME OVER  " .. score, "PLAY AGAIN") then frames = 0 end
  gfx.flip()
end
