-- A strategy game on a map of squares, taking turns: tap one of your
-- units, then a lit square to move it there or a red enemy next to it to
-- attack. END TURN lets the computer move its units. A side with no
-- units left loses. Terrain changes how far a unit can go.
local W, H = gfx.mode("Tactics")
local COLS, ROWS = 8, 10
local T = math.min(W // COLS, (H - 140) // ROWS)
local OX, OY = (W - COLS * T) // 2, 36
local MAP = { -- . grass, f forest (costs 2), ~ water (cannot be crossed), ^ mountain (costs 3)
  "..f....f", ".ff..~..", "....~~..", "..^.....", ".^^..f..",
  "..f..^^.", ".....^..", "..~~....", "..~..ff.", "f.....f.",
}
local COST = { ["."] = 1, f = 2, ["^"] = 3 }
local COLOR = { ["."] = 0x60A040, f = 0x2F6B35, ["~"] = 0x3060D0, ["^"] = 0x907050 }
local units, chosen, reach, turn, state, msg

local function reset()
  units = {}
  local function add(side, x, y, kind)
    local k = kind == "knight" and { hp = 12, atk = 5, move = 5 } or { hp = 8, atk = 4, move = 4 }
    units[#units + 1] = { side = side, x = x, y = y, kind = kind, hp = k.hp, max = k.hp, atk = k.atk, move = k.move, done = false }
  end
  add(1, 1, 9, "knight") add(1, 3, 9, "soldier") add(1, 5, 9, "soldier") add(1, 6, 8, "knight")
  add(2, 1, 0, "knight") add(2, 3, 1, "soldier") add(2, 6, 0, "soldier") add(2, 7, 1, "knight")
  chosen, reach, turn, state, msg = nil, nil, 1, "play", "Your turn"
end

local function tile(x, y) return MAP[y + 1]:sub(x + 1, x + 1) end
local function unit_at(x, y)
  for _, u in ipairs(units) do if u.x == x and u.y == y then return u end end
end

-- every square the unit can get to this turn: cost of the way, as in a flood
local function reachable(u)
  local best, list = { [u.y * COLS + u.x] = 0 }, { { u.x, u.y } }
  local i = 1
  while list[i] do
    local x, y = list[i][1], list[i][2]
    for _, d in ipairs({ { 1, 0 }, { -1, 0 }, { 0, 1 }, { 0, -1 } }) do
      local nx, ny = x + d[1], y + d[2]
      if nx >= 0 and nx < COLS and ny >= 0 and ny < ROWS and COST[tile(nx, ny)] then
        local other = unit_at(nx, ny)
        local c = best[y * COLS + x] + COST[tile(nx, ny)]
        if c <= u.move and (not other or other.side == u.side) and c < (best[ny * COLS + nx] or 99) then
          best[ny * COLS + nx] = c
          list[#list + 1] = { nx, ny }
        end
      end
    end
    i = i + 1
  end
  for k in pairs(best) do -- a square another unit stands on is passed through, not stopped on
    local o = unit_at(k % COLS, k // COLS)
    if o and o ~= u then best[k] = nil end
  end
  return best
end

local function attack(a, d)
  local dmg = a.atk + math.random(0, 2) - (tile(d.x, d.y) == "f" and 1 or 0)
  d.hp = d.hp - dmg
  msg = a.kind .. " hits " .. d.kind .. " for " .. dmg
  sound.tone(220, 80, "noise")
  if d.hp <= 0 then
    for i, u in ipairs(units) do if u == d then table.remove(units, i) break end end
    msg = msg .. ", and it falls"
  end
  a.done = true
end

local function count(side)
  local n = 0
  for _, u in ipairs(units) do if u.side == side then n = n + 1 end end
  return n
end

local function near(a, b) return math.abs(a.x - b.x) + math.abs(a.y - b.y) == 1 end

-- the computer: each unit walks towards the nearest enemy and attacks if it can
local function enemy_turn()
  -- (a list of its own: a unit that falls is taken out of units meanwhile)
  local reds = {}
  for _, u in ipairs(units) do if u.side == 2 then reds[#reds + 1] = u end end
  for _, u in ipairs(reds) do
    if u.side == 2 and u.hp > 0 then
      local target, far = nil, 99
      for _, o in ipairs(units) do
        if o.side == 1 then
          local d = math.abs(o.x - u.x) + math.abs(o.y - u.y)
          if d < far then target, far = o, d end
        end
      end
      if target and not near(u, target) then
        local best, bx, by = 99, u.x, u.y
        for k in pairs(reachable(u)) do
          local x, y = k % COLS, k // COLS
          local d = math.abs(target.x - x) + math.abs(target.y - y)
          if d < best then best, bx, by = d, x, y end
        end
        u.x, u.y = bx, by
      end
      if target and near(u, target) then attack(u, target) end
    end
  end
  for _, u in ipairs(units) do u.done, u.moved = false, false end
  if count(1) == 0 then state = "lost" end
end

reset()
while true do
  gfx.clear(0x101010)
  local tx, ty = gfx.tap()
  if state == "play" and tx then
    local gx, gy = (tx - OX) // T, (ty - OY) // T
    if tx >= OX and gx < COLS and ty >= OY and gy < ROWS then
      local u = unit_at(gx, gy)
      if u and u.side == 1 and not u.done then
        -- a unit that has moved can still attack, but not move again
        chosen, reach = u, (not u.moved) and reachable(u) or {}
        sound.tone(660, 20)
      elseif chosen and u and u.side == 2 and near(chosen, u) then
        attack(chosen, u)
        chosen, reach = nil, nil
        if count(2) == 0 then state = "won" sound.melody("C5:100 E5:100 G5:200 C6:300") end
      elseif chosen and reach and reach[gy * COLS + gx] then
        chosen.x, chosen.y, chosen.moved = gx, gy, true
        reach = nil
        -- after moving, an enemy next to it can still be attacked; otherwise it is done
        local any = false
        for _, o in ipairs(units) do if o.side == 2 and near(chosen, o) then any = true end end
        if any then msg = "Tap a red unit to attack" else chosen.done, chosen = true, nil end
      else
        chosen, reach = nil, nil
      end
    end
  end
  if state == "play" and ui.button(W - 128, H - 64, 120, 52, "END TURN", 0x8A3A3A) then
    chosen, reach = nil, nil
    enemy_turn()
    if state == "play" then msg = "Your turn" end
  end
  for y = 0, ROWS - 1 do
    for x = 0, COLS - 1 do
      local c = COLOR[tile(x, y)]
      if reach and reach[y * COLS + x] then c = 0xA0D0FF end
      gfx.rect(OX + x * T, OY + y * T, T - 1, T - 1, c)
    end
  end
  for _, u in ipairs(units) do
    local px, py = OX + u.x * T, OY + u.y * T
    local c = u.side == 1 and (u.done and 0x506080 or 0x3050F0) or 0xD03030
    if u.kind == "knight" then gfx.circle(px + T // 2, py + T // 2, T // 2 - 4, c, true)
    else gfx.rect(px + 5, py + 5, T - 10, T - 10, c) end
    gfx.rect(px + 3, py + T - 6, (T - 6) * u.hp // u.max, 3, 0x40FF40)
    if u == chosen then gfx.box(px + 1, py + 1, T - 3, T - 3, 0xFFFF00) end
  end
  gfx.text(8, 10, "BLUE " .. count(1) .. "  RED " .. count(2), 0xFFFFFF)
  if msg then gfx.text(8, H - 92, msg, 0xFFFFFF) end
  if state == "won" and ui.message("VICTORY!", "PLAY AGAIN") then reset() end
  if state == "lost" and ui.message("DEFEAT...", "PLAY AGAIN") then reset() end
  gfx.flip()
end
