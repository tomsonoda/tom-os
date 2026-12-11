-- A calculator. Three things are kept: the first number, the operator,
-- and the text being typed. Every key is one ui.button.
local W, H = gfx.mode("Calculator")
local first, op, typed = nil, nil, ""
local fresh = false -- the display shows a result: the next digit begins a new number

local function apply(a, o, b)
  if o == "+" then return a + b end
  if o == "-" then return a - b end
  if o == "*" then return a * b end
  if b == 0 then return nil end
  return a / b
end

local function show(n)
  if n == nil then return "Error" end
  if n == math.floor(n) and math.abs(n) < 1e15 then return string.format("%d", n) end
  return string.format("%.10g", n)
end

local function press(k)
  if k == "C" then
    first, op, typed, fresh = nil, nil, "", false
  elseif k == "." or k:match("^%d$") then
    if fresh then typed, fresh = "", false end
    if k == "." and typed:find(".", 1, true) then return end
    if k == "." and typed == "" then typed = "0" end
    typed = typed .. k
  else -- + - * / =
    local now = tonumber(typed)
    if first and op and now and not fresh then
      first = apply(first, op, now) -- 2 * 3 + ... : the 6 is worked out first
      typed = show(first)
    elseif now then
      first = now
    end
    if first == nil or k == "=" then op = nil else op = k end
    fresh = true
  end
end

local rows = { { "7", "8", "9", "/" }, { "4", "5", "6", "*" }, { "1", "2", "3", "-" }, { "0", ".", "=", "+" }, { "C" } }
local gap, top = 6, 110 -- the keys begin below the display
local kw = (W - gap * 5) // 4
local kh = math.min(70, (H - top - gap * 6) // 5)

while true do
  gfx.clear(0x202428)
  gfx.rect(gap, 20, W - gap * 2, 70, 0x101214)
  local text = typed ~= "" and typed or "0"
  -- to the right; at scale 2 a character is 16 wide
  gfx.text(W - gap * 3 - #text * 16, 40, text, 0xFFFFFF, 2)
  for r, row in ipairs(rows) do
    for c, k in ipairs(row) do
      local w = #row == 1 and W - gap * 2 or kw
      local color = k:match("%d") and 0x3A4A6A or (k == "C" and 0x8A3A3A or 0x6A4A2A)
      if ui.button(gap + (c - 1) * (kw + gap), top + (r - 1) * (kh + gap), w, kh, k, color) then press(k) end
    end
  end
  gfx.flip()
end
