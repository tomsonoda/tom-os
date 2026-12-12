-- A management game played with menus and numbers: run a shop for 30
-- days. Each day: buy stock, set the price, open; how many customers buy
-- depends on the price and the weather. Money is kept day to day; the
-- goal is a sum of money by the last day.
local W, H = gfx.mode("Lemonade")
local GOAL, DAYS = 2000, 30
local day, money, stock, price, weather, report, state, history

local WEATHER = { { "Sunny", 1.4 }, { "Cloudy", 1.0 }, { "Rainy", 0.5 } }

local function reset()
  day, money, stock, price, state, history = 1, 100, 0, 5, "plan", {}
  weather = WEATHER[math.random(3)]
  report = "Day 1. Buy cups, set a price, then open."
end

local function open_shop()
  -- customers: more in good weather, fewer at a high price
  local want = math.floor((60 - price * 4) * weather[2] + math.random(-5, 5))
  local sold = math.max(0, math.min(stock, want))
  money = money + sold * price
  stock = 0 -- what is left goes bad over night
  history[#history + 1] = sold * price
  report = string.format("Day %d (%s): sold %d of %d, +%d", day, weather[1], sold, math.max(0, want), sold * price)
  sound.tone(sold > 0 and 880 or 220, 80)
  day = day + 1
  if money >= GOAL then state = "won" sound.melody("C5:100 E5:100 G5:100 C6:300")
  elseif day > DAYS or money < 20 then -- (less than 10 cups cost: nothing more can be done)
    state, report = "lost", day > DAYS and ("Day " .. DAYS .. " is over: " .. money) or ("Out of money: " .. money)
    sound.melody("E4:150 C4:300")
  else weather = WEATHER[math.random(3)] end
end

local function buy(n)
  if money >= n * 2 then
    money, stock = money - n * 2, stock + n
    sound.tone(600, 30)
  else
    report = "Not enough money (a cup costs 2)."
  end
end

reset()
while true do
  gfx.clear(0xFFF4D0)
  gfx.text(16, 16, "DAY " .. math.min(day, DAYS) .. "/" .. DAYS, 0x402000, 2)
  gfx.text(16, 52, "MONEY  " .. money .. "  (goal " .. GOAL .. ")", 0x402000)
  gfx.text(16, 72, "WEATHER  " .. weather[1], 0x402000)
  gfx.text(16, 92, "CUPS  " .. stock .. "     PRICE  " .. price, 0x402000)
  gfx.text(16, 120, report, 0x804000)
  -- the takings of every day so far, as bars
  local bw = math.max(2, (W - 32) // DAYS)
  for i, v in ipairs(history) do
    local h = math.min(100, v // 3)
    gfx.rect(16 + (i - 1) * bw, 250 - h, bw - 1, h, 0x40A040)
  end
  gfx.box(16, 150, W - 32, 102, 0xC0A080)
  if state == "plan" then
    local y = 280
    if ui.button(16, y, (W - 48) // 3, 52, "+10 CUPS") then buy(10) end
    if ui.button(24 + (W - 48) // 3, y, (W - 48) // 3, 52, "+30 CUPS") then buy(30) end
    if ui.button(32 + 2 * (W - 48) // 3, y, (W - 48) // 3, 52, "+50 CUPS") then buy(50) end
    if ui.button(16, y + 64, (W - 40) // 2, 52, "PRICE -1") then price = math.max(1, price - 1) end
    if ui.button(24 + (W - 40) // 2, y + 64, (W - 40) // 2, 52, "PRICE +1") then price = math.min(15, price + 1) end
    if ui.button(16, y + 140, W - 32, 64, "OPEN THE SHOP", 0x0E9F8E) then open_shop() end
  end
  if state == "won" and ui.message("You reached " .. GOAL .. " on day " .. (day - 1) .. "!", "PLAY AGAIN") then reset() end
  if state == "lost" and ui.message(report, "TRY AGAIN") then reset() end
  gfx.flip()
end
