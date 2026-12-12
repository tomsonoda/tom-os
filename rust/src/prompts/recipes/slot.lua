-- A slot machine: three reels turn; each STOP button stops one. The same
-- symbol on all three pays. Coins are kept between plays in a file.
local W, H = gfx.mode("Slots")
local SYMBOLS = { { "7", 0xE02020, 50 }, { "BAR", 0x202020, 20 }, { "@", 0xE0A000, 10 }, { "$", 0x20A020, 5 }, { "*", 0x2060E0, 3 } }
local REEL = { 1, 5, 4, 3, 5, 2, 4, 5, 3, 4, 5, 1, 4, 3, 5, 2 } -- the order of the symbols on a reel
local reels, coins, spinning, msg

local function load()
  coins = tonumber(tomos.read_file("coins.txt") or "") or 50
end

local function save() tomos.write_file("coins.txt", tostring(coins)) end

local function reset()
  reels = {}
  for i = 1, 3 do reels[i] = { pos = math.random(#REEL), speed = 0, stopped = true } end
  spinning, msg = false, "1 coin a play"
end

load()
reset()
while true do
  gfx.clear(0x401020)
  local rw, rh = (W - 64) // 3, 200
  if not spinning and coins > 0 and ui.button(16, H - 200, W - 32, 64, "SPIN (1 coin)", 0x0E9F8E) then
    coins, spinning, msg = coins - 1, true, nil
    for i, r in ipairs(reels) do r.speed, r.stopped = 0.12 + i * 0.03, false end
    save()
  end
  for i, r in ipairs(reels) do
    local x = 16 + (i - 1) * (rw + 16)
    if not r.stopped then
      r.pos = r.pos + r.speed
      if ui.button(x, H - 120, rw, 60, "STOP") then
        r.pos, r.stopped = math.floor(r.pos + 0.5), true -- it stops on a whole symbol
        sound.tone(400 + i * 100, 40)
      end
    end
    -- the symbol in the middle and the ones above and below
    gfx.rect(x, 120, rw, rh, 0xFFFFFF)
    -- the symbols move up as pos grows: symbol pos is on the line, pos + 1 below it
    for k = -1, 2 do
      local s = SYMBOLS[REEL[(math.floor(r.pos) + k) % #REEL + 1]]
      local shift = math.floor((r.pos % 1) * 60)
      local y = 120 + rh // 2 - 20 + k * 60 - shift
      if y > 112 and y < 120 + rh - 24 then gfx.text(x + rw // 2 - #s[1] * 8, y, s[1], s[2], 2) end
    end
  end
  gfx.rect(16, 120 + rh // 2 - 2, W - 32, 2, 0xE02020) -- the line that pays
  if spinning and reels[1].stopped and reels[2].stopped and reels[3].stopped then
    spinning = false
    local a, b, c = REEL[reels[1].pos % #REEL + 1], REEL[reels[2].pos % #REEL + 1], REEL[reels[3].pos % #REEL + 1]
    if a == b and b == c then
      coins = coins + SYMBOLS[a][3]
      msg = "WIN " .. SYMBOLS[a][3] .. " coins!"
      sound.melody("C5:80 E5:80 G5:80 C6:200")
    else
      msg = "No luck"
    end
    save()
  end
  gfx.text(16, 40, "COINS " .. coins, 0xFFFF80, 2)
  if msg then gfx.text(16, 80, msg, 0xFFFFFF) end
  if coins <= 0 and not spinning and ui.message("No coins left", "50 MORE COINS") then
    coins, msg = 50, "1 coin a play"
    save()
  end
  gfx.flip()
end
