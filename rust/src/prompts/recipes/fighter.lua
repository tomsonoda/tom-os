-- A one-on-one fight seen from the side, in one arena: two fighters,
-- each with a life bar; punch, kick and guard, a round timer, best of
-- three rounds. The other fighter is played by the computer.
local W, H = gfx.mode("Fighter")
local PAD = 150
local FLOOR = H - PAD - 30
local you, cpu, round, wins, timer, state, pause

local function fighter(x, face, color)
  return { x = x, y = FLOOR - 80, w = 40, h = 80, vx = 0, face = face, color = color, life = 100, act = nil, t = 0, guard = false, stun = 0 }
end

local function new_round()
  you, cpu = fighter(60, 1, 0x3070E0), fighter(W - 100, -1, 0xE04040)
  timer, pause = 60 * 60, 90
end

local function reset()
  round, wins, state = 1, { 0, 0 }, "fight"
  new_round()
end

-- start a move: what it does, how long it lasts, when it hits
local MOVES = { punch = { reach = 40, dmg = 6, time = 16, at = 6 }, kick = { reach = 60, dmg = 10, time = 26, at = 12 } }
local function start(f, name)
  if not f.act and f.stun == 0 then f.act, f.t = name, 0 end
end

local function update(f, other)
  if f.stun > 0 then f.stun, f.vx = f.stun - 1, 0 end
  f.x = math.max(0, math.min(W - f.w, f.x + f.vx))
  -- the two do not walk through each other
  if f.x < other.x and f.x + f.w > other.x then f.x = other.x - f.w
  elseif f.x > other.x and f.x < other.x + other.w then f.x = other.x + other.w end
  if f.act then
    local m = MOVES[f.act]
    f.t = f.t + 1
    if f.t == m.at then
      local reach = f.face > 0 and other.x - (f.x + f.w) or f.x - (other.x + other.w)
      if reach < m.reach then
        if other.guard then
          other.life = other.life - 1
          sound.tone(500, 30)
        else
          other.life = other.life - m.dmg
          other.stun, other.act = 15, nil
          other.x = other.x + f.face * 12
          sound.tone(180, 70, "noise")
        end
      end
    end
    if f.t >= m.time then f.act = nil end
  end
  f.face = other.x > f.x and 1 or -1
end

-- the computer: comes close, attacks, sometimes guards
local function think(f, other)
  local gap = math.abs(other.x - f.x) - f.w
  -- it decides to guard once, when an attack begins
  if other.act and other.t == 1 then f.guarding = math.random(3) == 1 end
  f.guard = other.act ~= nil and f.guarding and not f.act and f.stun == 0
  f.vx = 0
  if f.guard or f.act then return end
  if gap > 50 then f.vx = 2 * f.face
  elseif math.random(30) == 1 then start(f, gap < 40 and "punch" or "kick")
  elseif math.random(60) == 1 then f.vx = -2 * f.face end
end

local function draw(f)
  local c = f.stun > 0 and 0xFFFFFF or f.color
  gfx.rect(f.x + 10, f.y, 20, 20, c)           -- head
  gfx.rect(f.x + 5, f.y + 20, 30, 35, c)        -- body
  gfx.rect(f.x + 5, f.y + 55, 10, 25, c)        -- legs
  gfx.rect(f.x + 25, f.y + 55, 10, 25, c)
  local front = f.face > 0 and f.x + f.w or f.x
  if f.act == "punch" and f.t >= 4 then gfx.rect(front - (f.face < 0 and 30 or 0), f.y + 25, 30, 8, c) end
  if f.act == "kick" and f.t >= 8 then gfx.rect(front - (f.face < 0 and 50 or 0), f.y + 55, 50, 10, c) end
  if f.guard then gfx.rect(front - (f.face < 0 and 6 or 0), f.y + 15, 6, 40, 0xFFFF80) end
end

reset()
while true do
  local y, bw = H - PAD + 8, W // 4
  local left = ui.held(4, y, bw - 8, 64, "<")
  local right = ui.held(bw + 4, y, bw - 8, 64, ">")
  local guard = ui.held(4, y + 72, 2 * bw - 8, 64, "GUARD")
  local punch = ui.button(2 * bw + 4, y, 2 * bw - 8, 64, "PUNCH", 0x8A3A3A)
  local kick = ui.button(2 * bw + 4, y + 72, 2 * bw - 8, 64, "KICK", 0x8A3A3A)
  if state == "fight" then
    if pause > 0 then
      pause = pause - 1
    else
      you.guard = guard and not you.act
      you.vx = you.guard and 0 or ((right and 3 or 0) - (left and 3 or 0))
      if punch then start(you, "punch") end
      if kick then start(you, "kick") end
      think(cpu, you)
      update(you, cpu)
      update(cpu, you)
      timer = timer - 1
      local ended = you.life <= 0 or cpu.life <= 0 or timer <= 0
      if ended and you.life == cpu.life then
        new_round() -- a draw: the round again
      elseif ended then
        local winner = you.life > cpu.life and 1 or 2
        wins[winner] = wins[winner] + 1
        sound.melody(winner == 1 and "C5:100 E5:100 G5:200" or "E4:150 C4:300")
        if wins[winner] == 2 then state = winner == 1 and "won" or "lost"
        else round = round + 1 new_round() end
      end
    end
  end
  gfx.clear(0x302040)
  gfx.rect(0, FLOOR, W, H - PAD - FLOOR, 0x806040)
  -- life bars
  gfx.rect(8, 50, (W // 2 - 16) * math.max(0, you.life) // 100, 12, 0x40E040)
  gfx.rect(W - 8 - (W // 2 - 16) * math.max(0, cpu.life) // 100, 50, (W // 2 - 16) * math.max(0, cpu.life) // 100, 12, 0x40E040)
  gfx.text(W // 2 - 12, 28, tostring(timer // 60), 0xFFFFFF, 2)
  gfx.text(8, 8, "ROUND " .. round .. "   " .. wins[1] .. " - " .. wins[2], 0xFFFFFF)
  draw(you)
  draw(cpu)
  if pause > 30 and state == "fight" then gfx.text(W // 2 - 56, FLOOR // 2, "ROUND " .. round, 0xFFFF00, 2) end
  if state == "won" and ui.message("YOU WIN!", "FIGHT AGAIN") then reset() end
  if state == "lost" and ui.message("YOU LOSE...", "FIGHT AGAIN") then reset() end
  gfx.flip()
end
