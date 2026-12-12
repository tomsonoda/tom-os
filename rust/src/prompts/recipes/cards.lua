-- A card game against the computer (here: the one whose cards come
-- closest to 21 without going over wins). A deck of 52 is made and
-- shuffled; cards are drawn from it and shown as small boxes.
local W, H = gfx.mode("Twenty-one")
local SUITS, RANKS = { "S", "H", "D", "C" }, { "A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K" }
local deck, you, dealer, chips, bet, state, msg

local function shuffled()
  local d = {}
  for _, s in ipairs(SUITS) do for i, r in ipairs(RANKS) do d[#d + 1] = { rank = r, suit = s, value = math.min(i, 10) } end end
  for i = #d, 2, -1 do -- each card swapped with one before it, at random
    local j = math.random(i)
    d[i], d[j] = d[j], d[i]
  end
  return d
end

local function total(hand)
  local sum, aces = 0, 0
  for _, c in ipairs(hand) do
    sum = sum + c.value
    if c.rank == "A" then aces = aces + 1 end
  end
  while aces > 0 and sum + 10 <= 21 do sum, aces = sum + 10, aces - 1 end -- an ace may count 11
  return sum
end

-- a card from the deck (a new deck when it is used up)
local function card()
  if #deck == 0 then deck = shuffled() end
  return table.remove(deck)
end

local function deal()
  if #deck < 15 then deck = shuffled() end
  you, dealer = { card(), card() }, { card(), card() }
  state, msg = "you", nil
  sound.tone(600, 30)
end

local function finish()
  -- the dealer draws only if the player is not already over
  while total(you) <= 21 and total(dealer) < 17 do dealer[#dealer + 1] = card() end
  local a, b = total(you), total(dealer)
  if a > 21 then msg, chips = "Over 21: you lose", chips - bet
  elseif b > 21 or a > b then msg, chips = "You win!", chips + bet
  elseif a == b then msg = "A draw"
  else msg, chips = "The dealer wins", chips - bet end
  state = "done"
  sound.tone(msg == "You win!" and 880 or 300, 120)
end

local function reset()
  deck, chips, bet = shuffled(), 100, 10
  deal()
end

local function draw_hand(hand, y, hide)
  local step = math.min(56, (W - 66) // math.max(#hand - 1, 1)) -- many cards overlap to fit
  for i, c in ipairs(hand) do
    local x = 16 + (i - 1) * step
    gfx.rect(x, y, 50, 72, 0xFFFFFF)
    gfx.box(x, y, 50, 72, 0x000000)
    if hide and i == 2 then
      gfx.rect(x + 4, y + 4, 42, 64, 0x3050A0)
    else
      local red = c.suit == "H" or c.suit == "D"
      gfx.text(x + 6, y + 8, c.rank, red and 0xD02020 or 0x000000, 2)
      gfx.text(x + 6, y + 44, c.suit, red and 0xD02020 or 0x000000, 2)
    end
  end
end

reset()
while true do
  gfx.clear(0x206030)
  gfx.text(16, 16, "DEALER" .. (state == "done" and ("  " .. total(dealer)) or ""), 0xFFFFFF)
  draw_hand(dealer, 40, state == "you")
  gfx.text(16, 160, "YOU  " .. total(you), 0xFFFFFF)
  draw_hand(you, 184, false)
  gfx.text(16, 290, "CHIPS " .. chips .. "   BET " .. bet, 0xFFFF80)
  if msg then gfx.text(16, 316, msg, 0xFFFFFF, 2) end
  local y = H - 140
  if state == "you" then
    if ui.button(16, y, (W - 40) // 2, 60, "HIT") then
      you[#you + 1] = card()
      sound.tone(600, 30)
      if total(you) > 21 then finish() end
    end
    if ui.button(24 + (W - 40) // 2, y, (W - 40) // 2, 60, "STAND") then finish() end
  elseif state == "done" and chips > 0 then
    if ui.button(16, y, (W - 40) // 2, 60, "BET -> " .. (bet == 10 and 20 or 10)) then bet = bet == 10 and 20 or 10 end
    if ui.button(24 + (W - 40) // 2, y, (W - 40) // 2, 60, "DEAL", 0x0E9F8E) then bet = math.min(bet, chips) deal() end
  end
  if state == "done" and chips <= 0 and ui.message("No chips left", "START AGAIN") then reset() end
  gfx.flip()
end
