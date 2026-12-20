-- Parts that many apps need and that are easy to get wrong, ready made:
-- buttons, an on-screen game pad, boxes that hit each other and a body
-- that moves through a world of solid places. In Lua, like an app.
ui = {}
game = {}

local function inside(px, py, x, y, w, h)
  return px and px >= x and px < x + w and py >= y and py < y + h
end

-- Whether a finger is in the box: any of them, where the screen tells
-- several apart (two thumbs on a game pad).
local function finger_in(x, y, w, h)
  for _, f in ipairs(gfx.touches()) do
    if inside(f.x, f.y, x, y, w, h) then return true end
  end
  return false
end

-- What ui draws is kept until gfx.flip and drawn then, on top of all
-- else: so it shows whether the app calls ui before or after gfx.clear
-- and its own drawing.
local later = {}
-- The boxes of ui.held and ui.button in the order they were called, this
-- frame and the one before: one called later is drawn over the earlier
-- ones (a piano's black key over its white keys), and a finger there is
-- on it alone. An app calls them in the same order every frame, so the
-- last frame tells what lies over a box before this frame's calls do.
local boxes, last_boxes = {}, {}
-- (When a program is tried out of sight, the taps are told where the
-- buttons are, so that each one is pressed, and when ui draws its own
-- parts, which are not the app's.)
local target, ui_drawing, cramped, level, view3d = gfx.__target, gfx.__ui, gfx.__cramped, gfx.__level, gfx.__view3d
gfx.__target, gfx.__ui, gfx.__cramped, gfx.__level, gfx.__view3d = nil, nil, nil, nil, nil
-- (the button of ui.message lies over the game on purpose)
local modal = false
local flip = gfx.flip
local frame = 0
function gfx.flip(...)
  -- (3D that was given and not drawn yet: under ui's parts)
  if g3d and g3d.draw then g3d.draw() end
  if ui_drawing then ui_drawing(true) end
  for i = 1, #later do later[i]() end
  if ui_drawing then ui_drawing(false) end
  later = {}
  last_boxes, boxes = boxes, {}
  frame = frame + 1
  if g3d.frame_over then g3d.frame_over() end
  return flip(...)
end

-- Notes a box of ui.held or ui.button; returns its place in the order.
local function box(x, y, w, h)
  boxes[#boxes + 1] = { x, y, w, h }
  return #boxes
end

-- Whether a finger is in the box and not on a box over it.
local function finger_on(n, x, y, w, h)
  for _, f in ipairs(gfx.touches()) do
    if inside(f.x, f.y, x, y, w, h) then
      local covered = false
      for m = n + 1, #last_boxes do
        local b = last_boxes[m]
        if inside(f.x, f.y, b[1], b[2], b[3], b[4]) then covered = true break end
      end
      if not covered then return true end
    end
  end
  return false
end


-- The letters of a text (code points; bytes if it is not UTF-8).
local function letters(text)
  local out = {}
  if not pcall(function() for _, c in utf8.codes(text) do out[#out + 1] = c end end) then
    out = {}
    for i = 1, #text do out[i] = text:byte(i) < 128 and text:byte(i) or 63 end
  end
  return out
end

-- How wide letters i..j are drawn at scale 1: 8 dots a letter, 16 a
-- wide one (a kana, a kanji, a full-width sign).
local function span(cs, i, j)
  local tw = 0
  for k = i or 1, j or #cs do tw = tw + (cs[k] < 128 and 8 or 16) end
  return tw
end

-- How wide a text is drawn (at `scale`, 1 unless told): for an app that
-- puts text in boxes of its own.
function ui.width(text, scale)
  return span(letters(tostring(text or ""))) * math.max(1, math.floor(scale or 1))
end

-- Pictures for buttons, drawn to fit any size: a button whose text is
-- ":left" (or ":play Start", a picture and a word) shows the picture.
-- A picture tells what a button does in every language, and stays
-- inside the button however small it is.
local icons = {}
local floor, sqrt2, pi = math.floor, math.sqrt, math.pi

-- (a line `t` dots thick)
local function thick(x1, y1, x2, y2, t, c)
  local dx, dy = x2 - x1, y2 - y1
  local len = sqrt2(dx * dx + dy * dy)
  if len < 1 then gfx.circle(floor(x1), floor(y1), math.max(1, t // 2), c, true) return end
  local nx, ny = -dy / len * t / 2, dx / len * t / 2
  gfx.tri(floor(x1 + nx), floor(y1 + ny), floor(x2 + nx), floor(y2 + ny), floor(x2 - nx), floor(y2 - ny), c)
  gfx.tri(floor(x1 + nx), floor(y1 + ny), floor(x2 - nx), floor(y2 - ny), floor(x1 - nx), floor(y1 - ny), c)
end
local function tri(c, ...)
  local p = { ... }
  for i = 1, 6 do p[i] = floor(p[i]) end
  gfx.tri(p[1], p[2], p[3], p[4], p[5], p[6], c)
end
local function fill(x, y, w, h, c) gfx.rect(floor(x), floor(y), math.max(1, floor(w)), math.max(1, floor(h)), c) end
-- (an arc of a circle from angle a to b, with an arrowhead at b)
local function arc(cx, cy, r, a, b, t, c, head)
  local n = 12
  local px, py = cx + math.cos(a) * r, cy + math.sin(a) * r
  for i = 1, n do
    local u = a + (b - a) * i / n
    local qx, qy = cx + math.cos(u) * r, cy + math.sin(u) * r
    thick(px, py, qx, qy, t, c)
    px, py = qx, qy
  end
  if head then
    local d = b > a and 1 or -1
    local tx, ty = -math.sin(b) * d, math.cos(b) * d -- the way it goes on
    local ox, oy = math.cos(b), math.sin(b)
    local k = t * 1.6
    tri(c, px + tx * k * 1.2, py + ty * k * 1.2, px + ox * k, py + oy * k, px - ox * k, py - oy * k)
  end
end
local function speaker(cx, cy, r, c)
  fill(cx - r * 0.85, cy - r * 0.3, r * 0.4, r * 0.6, c)
  tri(c, cx - r * 0.5, cy - r * 0.3, cx + r * 0.05, cy - r * 0.8, cx + r * 0.05, cy + r * 0.8)
  tri(c, cx - r * 0.5, cy - r * 0.3, cx + r * 0.05, cy + r * 0.8, cx - r * 0.5, cy + r * 0.3)
end
function icons.left(cx, cy, r, t, c) tri(c, cx - r * 0.8, cy, cx + r * 0.6, cy - r * 0.8, cx + r * 0.6, cy + r * 0.8) end
function icons.right(cx, cy, r, t, c) tri(c, cx + r * 0.8, cy, cx - r * 0.6, cy - r * 0.8, cx - r * 0.6, cy + r * 0.8) end
function icons.up(cx, cy, r, t, c) tri(c, cx, cy - r * 0.8, cx - r * 0.8, cy + r * 0.6, cx + r * 0.8, cy + r * 0.6) end
function icons.down(cx, cy, r, t, c) tri(c, cx, cy + r * 0.8, cx - r * 0.8, cy - r * 0.6, cx + r * 0.8, cy - r * 0.6) end
function icons.back(cx, cy, r, t, c)
  thick(cx - r * 0.3, cy, cx + r * 0.8, cy, t, c)
  tri(c, cx - r * 0.85, cy, cx - r * 0.2, cy - r * 0.6, cx - r * 0.2, cy + r * 0.6)
end
function icons.next(cx, cy, r, t, c)
  thick(cx - r * 0.8, cy, cx + r * 0.3, cy, t, c)
  tri(c, cx + r * 0.85, cy, cx + r * 0.2, cy - r * 0.6, cx + r * 0.2, cy + r * 0.6)
end
-- (turning clockwise: a piece, a picture; again: once more, from the start)
function icons.turn(cx, cy, r, t, c) arc(cx, cy, r * 0.7, -pi * 0.8, pi * 0.55, t, c, true) end
function icons.again(cx, cy, r, t, c) arc(cx, cy, r * 0.7, pi * 1.8, pi * 0.45, t, c, true) end
function icons.drop(cx, cy, r, t, c)
  tri(c, cx, cy + r * 0.35, cx - r * 0.7, cy - r * 0.8, cx + r * 0.7, cy - r * 0.8)
  fill(cx - r * 0.8, cy + r * 0.55, r * 1.6, math.max(2, t), c)
end
function icons.jump(cx, cy, r, t, c)
  tri(c, cx, cy - r * 0.85, cx - r * 0.75, cy + r * 0.05, cx + r * 0.75, cy + r * 0.05)
  fill(cx - r * 0.25, cy, r * 0.5, r * 0.45, c)
  fill(cx - r * 0.8, cy + r * 0.65, r * 1.6, math.max(2, t), c)
end
function icons.fire(cx, cy, r, t, c)
  gfx.circle(floor(cx), floor(cy), floor(r * 0.35), c, true)
  for i = 0, 7 do
    local a = i * pi / 4
    thick(cx + math.cos(a) * r * 0.5, cy + math.sin(a) * r * 0.5, cx + math.cos(a) * r * 0.85, cy + math.sin(a) * r * 0.85, math.max(2, t // 2), c)
  end
end
function icons.sword(cx, cy, r, t, c)
  -- a blade from the lower left up to the right, its guard and its grip
  thick(cx - r * 0.35, cy + r * 0.35, cx + r * 0.75, cy - r * 0.75, math.max(3, t), c)
  thick(cx - r * 0.65, cy + r * 0.05, cx - r * 0.05, cy + r * 0.65, math.max(3, t), c)
  thick(cx - r * 0.4, cy + r * 0.4, cx - r * 0.8, cy + r * 0.8, math.max(4, t + 1), c)
end
function icons.play(cx, cy, r, t, c) tri(c, cx + r * 0.8, cy, cx - r * 0.55, cy - r * 0.8, cx - r * 0.55, cy + r * 0.8) end
function icons.pause(cx, cy, r, t, c)
  fill(cx - r * 0.6, cy - r * 0.75, r * 0.4, r * 1.5, c)
  fill(cx + r * 0.2, cy - r * 0.75, r * 0.4, r * 1.5, c)
end
function icons.stop(cx, cy, r, t, c) fill(cx - r * 0.65, cy - r * 0.65, r * 1.3, r * 1.3, c) end
function icons.ok(cx, cy, r, t, c)
  thick(cx - r * 0.75, cy, cx - r * 0.2, cy + r * 0.55, t, c)
  thick(cx - r * 0.2, cy + r * 0.55, cx + r * 0.8, cy - r * 0.6, t, c)
end
function icons.close(cx, cy, r, t, c)
  thick(cx - r * 0.6, cy - r * 0.6, cx + r * 0.6, cy + r * 0.6, t, c)
  thick(cx - r * 0.6, cy + r * 0.6, cx + r * 0.6, cy - r * 0.6, t, c)
end
function icons.plus(cx, cy, r, t, c)
  fill(cx - r * 0.7, cy - t / 2, r * 1.4, t, c)
  fill(cx - t / 2, cy - r * 0.7, t, r * 1.4, c)
end
function icons.minus(cx, cy, r, t, c) fill(cx - r * 0.7, cy - t / 2, r * 1.4, t, c) end
function icons.sound(cx, cy, r, t, c)
  speaker(cx - r * 0.15, cy, r, c)
  arc(cx + r * 0.05, cy, r * 0.45, -pi / 4, pi / 4, math.max(2, t // 2), c)
  arc(cx + r * 0.05, cy, r * 0.8, -pi / 4, pi / 4, math.max(2, t // 2), c)
end
function icons.mute(cx, cy, r, t, c)
  speaker(cx - r * 0.15, cy, r, c)
  thick(cx + r * 0.3, cy - r * 0.35, cx + r * 0.9, cy + r * 0.35, math.max(2, t // 2), c)
  thick(cx + r * 0.3, cy + r * 0.35, cx + r * 0.9, cy - r * 0.35, math.max(2, t // 2), c)
end
function icons.home(cx, cy, r, t, c)
  tri(c, cx, cy - r * 0.85, cx - r * 0.85, cy - r * 0.05, cx + r * 0.85, cy - r * 0.05)
  fill(cx - r * 0.6, cy - r * 0.1, r * 1.2, r * 0.9, c)
end
function icons.menu(cx, cy, r, t, c)
  for i = -1, 1 do fill(cx - r * 0.75, cy + i * r * 0.55 - t / 2, r * 1.5, t, c) end
end
function icons.star(cx, cy, r, t, c)
  local p = {}
  for i = 0, 9 do
    local a = -pi / 2 + i * pi / 5
    local d = (i % 2 == 0) and r * 0.9 or r * 0.38
    p[i] = { cx + math.cos(a) * d, cy + math.sin(a) * d }
  end
  for i = 0, 9 do
    local q = p[(i + 1) % 10]
    tri(c, cx, cy, p[i][1], p[i][2], q[1], q[2])
  end
end
function icons.heart(cx, cy, r, t, c)
  gfx.circle(floor(cx - r * 0.4), floor(cy - r * 0.25), floor(r * 0.45), c, true)
  gfx.circle(floor(cx + r * 0.4), floor(cy - r * 0.25), floor(r * 0.45), c, true)
  tri(c, cx - r * 0.84, cy - r * 0.1, cx + r * 0.84, cy - r * 0.1, cx, cy + r * 0.85)
end
function icons.music(cx, cy, r, t, c)
  gfx.circle(floor(cx - r * 0.3), floor(cy + r * 0.5), floor(r * 0.3), c, true)
  fill(cx - r * 0.05, cy - r * 0.8, math.max(2, t * 0.7), r * 1.3, c)
  tri(c, cx - r * 0.05, cy - r * 0.8, cx + r * 0.6, cy - r * 0.35, cx - r * 0.05, cy - r * 0.35)
end
function icons.help(cx, cy, r, t, c)
  arc(cx, cy - r * 0.35, r * 0.4, -pi, pi * 0.5, t, c)
  thick(cx, cy + r * 0.05, cx, cy + r * 0.3, t, c)
  fill(cx - t / 2, cy + r * 0.55, t, t, c)
end
-- (other names a model may well use for the same pictures)
icons.restart, icons.retry, icons.rotate, icons.reset = icons.again, icons.again, icons.turn, icons.again
icons.check, icons.yes, icons.no, icons.cancel, icons.cross = icons.ok, icons.ok, icons.close, icons.close, icons.close
icons.start, icons.shoot, icons.add, icons.remove, icons.hint = icons.play, icons.fire, icons.plus, icons.minus, icons.help
icons.attack, icons.strike = icons.sword, icons.sword

-- The names of the pictures, for the program and for whoever writes one.
ui.icons = {}
for name in pairs(icons) do ui.icons[#ui.icons + 1] = name end
table.sort(ui.icons)

-- A text in a box: on one line if it fits (at `scale`, smaller if it
-- must), else on two, and never out of the box; a text that still does
-- not fit is cut, and a rehearsal is told. ":name" is a picture.
local function label(x, y, w, h, text, color, scale)
  text = tostring(text or "")
  color = color or 0xFFFFFF
  local name, caption = text:match("^:([%a]+)%s*(.*)$")
  if name and icons[name:lower()] then
    local draw = icons[name:lower()]
    local cw = span(letters(caption))
    local r
    if caption ~= "" and h >= 56 and cw <= w - 4 then
      -- a picture above, the word below
      r = math.min(w, h - 24) * 0.32
      draw(x + w / 2, y + (h - 20) / 2, r, math.max(2, floor(r / 4)), color)
      gfx.text(x + (w - cw) // 2, y + h - 20, caption, color)
    elseif caption ~= "" and cw + h <= w - 4 then
      -- a picture before the word
      r = h * 0.3
      local left = x + (w - cw - h * 0.8) // 2
      draw(left + r, y + h / 2, r, math.max(2, floor(r / 4)), color)
      gfx.text(floor(left + h * 0.8), y + (h - 16) // 2, caption, color)
    else
      r = math.min(w, h) * 0.32
      draw(x + w / 2, y + h / 2, r, math.max(2, floor(r / 4)), color)
    end
    return
  end
  if name and cramped and #text <= 16 and not text:find("%s") then cramped(text, -1, w, h) end
  local cs = letters(text)
  local tw = span(cs)
  local room = w - 4
  -- one line, as large as asked if it fits
  local s = math.max(1, floor(scale or 1))
  while s > 1 and (tw * s > room or 16 * s > h) do s = s - 1 end
  if tw * s <= room then
    gfx.text(x + (w - tw * s) // 2, y + (h - 16 * s) // 2, text, color, s)
    return
  end
  -- two lines: broken at the space nearest the middle, or between two
  -- wide letters (Japanese breaks anywhere); never inside a word
  if h >= 36 and #cs >= 2 then
    local best, best_d
    local spaced = false
    for i = 1, #cs do if cs[i] == 32 then spaced = true end end
    for i = 1, #cs - 1 do
      -- (at a space where there is one: "もういちど あそぶ" breaks there)
      local ok = cs[i + 1] == 32 or cs[i] == 32 or (not spaced and cs[i] >= 128 and cs[i + 1] >= 128)
      if ok then
        local d = math.abs(span(cs, 1, i) - tw / 2)
        if not best or d < best_d then best, best_d = i, d end
      end
    end
    if best then
      local a, b = {}, {}
      for i = 1, #cs do
        if i <= best then a[#a + 1] = cs[i] else b[#b + 1] = cs[i] end
      end
      while a[#a] == 32 do a[#a] = nil end
      while b[1] == 32 do table.remove(b, 1) end
      local wa, wb = span(a), span(b)
      if #a > 0 and #b > 0 and wa <= room and wb <= room then
        local top = y + (h - 34) // 2
        gfx.text(x + (w - wa) // 2, top, utf8.char(table.unpack(a)), color)
        gfx.text(x + (w - wb) // 2, top + 18, utf8.char(table.unpack(b)), color)
        return
      end
    end
  end
  -- it does not fit: as much of it as fits, and ".." (the writer is told)
  if cramped then cramped(text, tw, w, h) end
  local keep = {}
  local used = 16
  for i = 1, #cs do
    local cw = cs[i] < 128 and 8 or 16
    if used + cw > room then break end
    keep[#keep + 1] = cs[i]
    used = used + cw
  end
  local shown = (#keep > 0 and utf8.char(table.unpack(keep)) or "") .. ".."
  local sw = span(keep) + 16
  gfx.text(x + (w - sw) // 2, y + (h - 16) // 2, shown, color)
end

-- Text in the middle of a box.
function ui.label(x, y, w, h, text, color, scale)
  later[#later + 1] = function() label(x, y, w, h, text, color, scale) end
end

-- Draws a button and returns true once when it is pressed.
function ui.button(x, y, w, h, text, color, text_color)
  local tx, ty = gfx.tap()
  local on = finger_in(x, y, w, h)
  box(x, y, w, h)
  if target then target(x + w // 2, y + h // 2, w, h, text, modal and "modal" or "button") end
  color = color or 0x3A4A6A
  later[#later + 1] = function()
    gfx.rect(x, y, w, h, on and 0xFFFFFF or color)
    gfx.box(x, y, w, h, 0x000000)
    label(x, y, w, h, text, on and 0x000000 or (text_color or 0xFFFFFF), (h >= 56 and w >= 40) and 2 or 1)
  end
  if inside(tx, ty, x, y, w, h) then
    if sound and sound.tone then sound.tone(880, 20) end
    return true
  end
  return false
end

-- Draws a button and returns true while a finger is on it (and not on
-- a ui.held or ui.button called after it, which lies over it).
function ui.held(x, y, w, h, text, color)
  local on = finger_on(box(x, y, w, h), x, y, w, h)
  if target then target(x + w // 2, y + h // 2, w, h, text, "held") end
  later[#later + 1] = function()
    gfx.rect(x, y, w, h, on and 0xFFFFFF or (color or 0x3A4A6A))
    gfx.box(x, y, w, h, 0x000000)
    label(x, y, w, h, text, on and 0x000000 or 0xFFFFFF, 2)
  end
  return on and true or false
end

-- A box of text the user can change. Draws the box with `text` in it
-- (`hint`, in grey, while it is empty) and returns the text: a tap on
-- the box brings the keyboard, the user writes (Japanese too) and
-- presses Enter, and the new text is returned, with true after it.
--   name = ui.input(10, 10, W - 20, 40, name, "your name")
function ui.input(x, y, w, h, text, hint)
  text = tostring(text or "")
  hint = tostring(hint or "")
  later[#later + 1] = function()
    gfx.rect(x, y, w, h, 0xFFFFFF)
    gfx.box(x, y, w, h, 0x0E9F8E)
    if text == "" then
      gfx.text(x + 8, h >= 32 and h < 64 and y + (h - 16) // 2 or y + 6, hint, 0x9AA5A8)
      return
    end
    -- in lines as wide as the box; of a text too long for it, the end
    local lines, line, tw = {}, {}, 0
    for _, c in utf8.codes(text) do
      local cw = c < 128 and 8 or 16
      if tw + cw > w - 16 then
        lines[#lines + 1] = table.concat(line)
        line, tw = {}, 0
      end
      line[#line + 1] = utf8.char(c)
      tw = tw + cw
    end
    lines[#lines + 1] = table.concat(line)
    local fit = math.max(1, (h - 8) // 20)
    local first = math.max(1, #lines - fit + 1)
    local ty = (fit == 1 and h >= 32) and y + (h - 16) // 2 or y + 6
    for i = first, #lines do
      gfx.text(x + 8, ty + (i - first) * 20, lines[i], 0x000000)
    end
  end
  local tx, ty = gfx.tap()
  if inside(tx, ty, x, y, w, h) then
    local new = tomos.readline(hint, text)
    if new and new ~= text then return new, true end
  end
  return text, false
end

-- What a game shows when it is won or over: a panel in the middle of
-- the screen with `text` and one button. Returns true once, when the
-- button is pressed (a new touch: a finger still down from the game
-- does not count).
--   if over then if ui.message("GAME OVER  " .. score, "PLAY AGAIN") then reset() end end
local message_at = -9
function ui.message(text, button)
  local W, H = gfx.size()
  local w, h = math.min(W - 32, 320), 150
  local x, y = (W - w) // 2, (H - h) // 2
  later[#later + 1] = function()
    gfx.rect(x, y, w, h, 0x101820)
    gfx.box(x, y, w, h, 0xFFFFFF)
  end
  -- (a text of several lines: each on its own, up to three)
  local lines = {}
  for line in (tostring(text or "") .. "\n"):gmatch("(.-)\n") do
    if line ~= "" and #lines < 3 then lines[#lines + 1] = line end
  end
  if #lines == 0 then lines[1] = "" end
  local each = 60 // #lines
  for i, line in ipairs(lines) do
    ui.label(x, y + 12 + (i - 1) * each, w, each, line, 0xFFFFFF, (#lines == 1 and #line * 16 <= w - 16) and 2 or 1)
  end
  -- (in the frame the panel comes up, a press is one that was made on
  -- the game, where the button is now)
  local new = message_at ~= frame - 1 and message_at ~= frame
  message_at = frame
  modal = true
  local pressed = ui.button(x + 24, y + h - 64, w - 48, 48, button or "OK", 0x0E9F8E)
  modal = false
  return pressed and not new
end

-- A game pad along the bottom of the screen: call it once a frame.
-- Returns a table with left, right, jump (true while held) and jumped
-- (true in the frame the jump begins). Two thumbs work, one on an arrow
-- and one on the jump button; one finger is enough too: going from an
-- arrow to the jump button keeps the direction while jumping. The
-- arrow keys and the space bar do the same where there is a keyboard.
-- ui.pad_height is how much of the bottom it takes.
ui.pad_height = 96
local pad = { dir = 0, was = false }
function ui.pad()
  local W, H = gfx.size()
  local h = ui.pad_height
  local y = H - h
  local bw = W // 4
  later[#later + 1] = function() gfx.rect(0, y, W, h, 0x202020) end
  -- (pictures: what each does is seen at once, in any language)
  local left = ui.held(4, y + 8, bw - 8, h - 16, ":left")
  local right = ui.held(bw + 4, y + 8, bw - 8, h - 16, ":right")
  local jump = ui.held(2 * bw + 4, y + 8, W - 2 * bw - 8, h - 16, ":jump", 0x8A3A3A)
  -- (a keyboard, where there is one, does the same)
  left = left or gfx.key("left")
  right = right or gfx.key("right")
  jump = jump or gfx.key("space") or gfx.key("up")
  if left then pad.dir = -1 elseif right then pad.dir = 1 elseif not jump then pad.dir = 0 end
  local out = { left = left or (jump and pad.dir < 0), right = right or (jump and pad.dir > 0), jump = jump, jumped = jump and not pad.was }
  pad.was = jump
  return out
end

-- A blinking glow round a part of the screen (x, y, w, h): round the
-- button to press now, or one not tried yet, so that the eye goes there
-- and the player tries it. Call it in the frames it should glow.
function ui.glow(x, y, w, h, color)
  if frame % 40 >= 22 then return end
  color = color or 0xFFD040
  later[#later + 1] = function()
    gfx.box(x - 4, y - 4, w + 8, h + 8, color)
    gfx.box(x - 3, y - 3, w + 6, h + 6, color)
    gfx.box(x - 2, y - 2, w + 4, h + 4, color)
  end
end

-- A game controller along the bottom of the screen, laid out as on a
-- game console: a cross of four arrows on the left (the directions) and
-- round buttons A and B on the right (the actions). Call it once a frame.
-- `kinds` says what is there and what each shows: a picture (":turn",
-- ":drop", ":fire", ":jump" ...) or false where nothing is; by default the
-- four arrows and A. Returns a table: left, right, up, down, a, b (true
-- while held), and in .pressed (the frame each is pressed) and .again
-- (pressed, then again and again while it is held: moving a piece or a
-- cursor one step at a time). Arrow keys, Z or space (A) and X (B) do the
-- same where there is a keyboard. kinds.hint: the names of buttons that
-- glow, so that the player tries them (those not pressed yet).
-- ui.gamepad_height is how much of the bottom it takes.
--   local c = ui.gamepad({ up = ":turn", a = ":drop" })   -- falling blocks
--   if c.again.left then move(-1) end  if c.pressed.up then turn() end
ui.gamepad_height = 190
local held_for = {}
function ui.gamepad(kinds)
  kinds = kinds or {}
  local W, H = gfx.size()
  local h = ui.gamepad_height
  local y0 = H - h
  later[#later + 1] = function() gfx.rect(0, y0, W, h, 0x202020) end
  local s = math.min((h - 16) // 3, W // 7)
  local cx, cy = 12 + s + s // 2, y0 + h // 2
  local out, pressed, again = {}, {}, {}
  local function each(name, on)
    local n = on and (held_for[name] or 0) + 1 or 0
    held_for[name] = n
    out[name], pressed[name] = on, n == 1
    -- (again after a third of a second, then every fourth frame)
    again[name] = n == 1 or (n >= 20 and (n - 20) % 4 == 0)
  end
  local function glow(name, draw)
    if kinds.hint and kinds.hint[name] and frame % 40 < 20 then later[#later + 1] = draw end
  end
  local function kind(name, default)
    local k = kinds[name]
    if k == false then return nil end
    return k or default
  end
  -- the cross
  local arms = {
    { "up", ":up", cx - s // 2, cy - s // 2 - s, "up" },
    { "down", ":down", cx - s // 2, cy + s // 2, "down" },
    { "left", ":left", cx - s // 2 - s, cy - s // 2, "left" },
    { "right", ":right", cx + s // 2, cy - s // 2, "right" },
  }
  later[#later + 1] = function() gfx.rect(cx - s // 2, cy - s // 2, s, s, 0x3A4A6A) end
  for _, a in ipairs(arms) do
    local k = kind(a[1], a[2])
    local on = false
    if k then
      on = ui.held(a[3], a[4], s, s, k)
      local x, y = a[3], a[4]
      glow(a[1], function()
        gfx.box(x + 1, y + 1, s - 2, s - 2, 0xFFD040)
        gfx.box(x + 2, y + 2, s - 4, s - 4, 0xFFD040)
      end)
    end
    each(a[1], on or (k ~= nil and gfx.key(a[5])) or false)
  end
  -- the round buttons: A on the right, B below and left of it
  local r = math.min(s * 3 // 4 + 6, (W // 2 - 24) // 4)
  local buttons = {
    { "a", ":ok", W - 16 - r, cy - r // 2, 0x8A3A3A, { "z", "space" } },
    { "b", nil, W - 28 - 3 * r, cy + r // 2, 0x3A6A8A, { "x" } },
  }
  for _, b in ipairs(buttons) do
    local k = kind(b[1], b[2])
    local on = false
    if k then
      local x, y, d = b[3] - r, b[4] - r, 2 * r
      on = finger_on(box(x, y, d, d), x, y, d, d)
      if target then target(b[3], b[4], d, d, k, "held") end
      local bx, by, color = b[3], b[4], b[5]
      later[#later + 1] = function()
        gfx.circle(bx, by, r, on and 0xFFFFFF or color, true)
        gfx.circle(bx, by, r, 0x000000)
        label(bx - r, by - r, d, d, k, on and 0x000000 or 0xFFFFFF, 2)
      end
      glow(b[1], function()
        gfx.circle(bx, by, r - 2, 0xFFD040)
        gfx.circle(bx, by, r - 3, 0xFFD040)
      end)
      for _, key in ipairs(b[6]) do on = on or gfx.key(key) end
    end
    each(b[1], on)
  end
  out.pressed, out.again = pressed, again
  return out
end

-- An analog stick: a round pad at cx, cy of radius r that a thumb pushes
-- in any direction, as far as it likes. Returns x, y from -1 to 1 (x to
-- the right, y up: forward), 0, 0 when it is let go; how far it is pushed
-- is how fast to go. The thumb that took it keeps it while it slides off
-- the pad, and another finger (on a button beside it) is not taken. The
-- arrow keys do the same where there is a keyboard. For moving and
-- turning in 3D, where four arrows give only four directions.
--   local sx, sy = ui.stick(90, H - 90, 64)
local sticks = {}
function ui.stick(cx, cy, r)
  r = r or 64
  local key = cx .. "," .. cy
  local st = sticks[key] or {}
  sticks[key] = st
  local fingers = gfx.touches()
  local f
  -- the finger it had (the nearest to where it was), or a new one on it
  if st.x then
    local best
    for _, t in ipairs(fingers) do
      local d = (t.x - st.x) ^ 2 + (t.y - st.y) ^ 2
      if not best or d < best then best, f = d, t end
    end
  end
  if not f then
    for _, t in ipairs(fingers) do
      if (t.x - cx) ^ 2 + (t.y - cy) ^ 2 <= (r * 1.2) ^ 2 then f = t break end
    end
  end
  local x, y = 0, 0
  if f then
    st.x, st.y = f.x, f.y
    x, y = (f.x - cx) / r, (cy - f.y) / r
    local m = math.sqrt(x * x + y * y)
    if m > 1 then x, y = x / m, y / m end
    -- (a thumb resting in the middle does not move anything)
    if m < 0.15 then x, y = 0, 0 end
  else
    st.x = nil
    if gfx.key("left") then x = -1 elseif gfx.key("right") then x = 1 end
    if gfx.key("up") then y = 1 elseif gfx.key("down") then y = -1 end
  end
  box(cx - r, cy - r, 2 * r, 2 * r)
  -- (it glows until it is first pushed: that is the first thing to try)
  if x ~= 0 or y ~= 0 then st.tried = true end
  if not st.tried and frame % 40 < 22 then
    later[#later + 1] = function()
      gfx.circle(cx, cy, r + 3, 0xFFD040)
      gfx.circle(cx, cy, r + 4, 0xFFD040)
      gfx.circle(cx, cy, r + 5, 0xFFD040)
    end
  end
  -- (tried out of sight: a finger held on it pushes it forward)
  if target then target(cx, cy, 2 * r, 2 * r, ":stick", "stick") end
  later[#later + 1] = function()
    gfx.circle(cx, cy, r, 0x2A3550, true)
    gfx.circle(cx, cy, r, 0x8090B0)
    gfx.circle(cx, cy, r // 2, 0x4A5878)
    local kr = math.max(10, r * 4 // 10)
    gfx.circle(math.floor(cx + x * (r - kr)), math.floor(cy - y * (r - kr)), kr, f and 0xFFFFFF or 0xC8D0E0, true)
  end
  return x, y
end

-- Whether two boxes (tables with x, y, w, h) overlap.
function game.hit(a, b)
  return a.x < b.x + b.w and b.x < a.x + a.w and a.y < b.y + b.h and b.y < a.y + a.h
end

-- Whether the box o, put at x, y, is in something solid. `solid` is a
-- list of boxes (tables with x, y, w, h) or a function(px, py).
local function blocked(o, x, y, solid)
  if type(solid) == "table" then
    for _, b in ipairs(solid) do
      if x < b.x + b.w and b.x < x + o.w and y < b.y + b.h and b.y < y + o.h then return true end
    end
    return false
  end
  -- the corners and, on long sides, places between them
  local nx, ny = math.max(1, (o.w + 7) // 8), math.max(1, (o.h + 7) // 8)
  for i = 0, nx do
    local px = x + math.min(o.w - 1, i * o.w // nx)
    for j = 0, ny do
      if i == 0 or i == nx or j == 0 or j == ny then
        if solid(px, y + math.min(o.h - 1, j * o.h // ny)) then return true end
      end
    end
  end
  return false
end

-- (In a rehearsal: how high the box o can jump, from how fast it takes
-- off and how it falls, and whether a wall of the level stands higher
-- than that above the ground before it, with nothing to climb on: the
-- rest of the level could then never be reached.)
local leaps = setmetatable({}, { __mode = "k" })
local looked = setmetatable({}, { __mode = "k" })
local function walls(o, solid, rise, reach)
  for _, s in ipairs(solid) do
    -- the ground just before it, on the left: the highest top below its top
    local fx, floor = s.x - 1, nil
    for _, b in ipairs(solid) do
      if b ~= s and b.x <= fx and fx < b.x + b.w and b.y > s.y and (not floor or b.y < floor.y) then floor = b end
    end
    -- (higher than a jump, and not one to walk under)
    if floor and floor.y - s.y > rise + 1 and s.y + s.h > floor.y - o.h then
      local beyond, step = false, false
      for _, b in ipairs(solid) do
        if b.x >= s.x + s.w then beyond = true end
        -- something to climb on first, near it
        if b ~= s and b ~= floor and b.y < floor.y and b.y - s.y <= rise + 1
          and b.x < s.x + s.w and b.x + b.w >= s.x - reach then
          step = true
        end
      end
      if beyond and not step then
        return string.format(
          "the level has a wall the player cannot get over: the box at x=%d, y=%d (%d x %d) stands %d dots above the ground before it, but a jump of the player rises only about %d dots, and nothing lower stands before it to climb on, so the rest of the level can never be reached. Every pipe, step or wall the player must pass must be at most %d dots higher than the ground it is jumped from (or have a step before it): work its height out from the jump (a jump that takes off at v dots a frame, with g more each frame, rises about v*v/(2*g) + v/2 dots).",
          math.floor(s.x), math.floor(s.y), math.floor(s.w), math.floor(s.h), math.floor(floor.y - s.y), math.floor(rise), math.floor(rise * 0.8))
      end
    end
  end
end
-- (and whether the player's picture is as tall as its box: drawn smaller
-- at the top of the box, it floats above the ground the box stands on)
local player, unlike = nil, 0
if level then
  game.__drawn = function(y, w, h)
    if player and math.floor(y) == math.floor(player.y) and math.abs(h - player.h) > 2 then
      unlike = unlike + 1
      if unlike == 30 then
        level(string.format(
          "the player's picture is %d x %d dots, but its box (what game.move moves and stands on the ground) is %d x %d, and the picture is drawn at the top of the box: so the player floats %d dots %s the ground and the pipes it stands on. Draw characters with art.on(o, rows, cam) (as wide as the box, the feet on the box's bottom), and make each box as large as its picture (art.size(rows, scale)); enemies the same.",
          math.floor(w), math.floor(h), math.floor(player.w), math.floor(player.h), math.abs(math.floor(player.h - h)), h < player.h and "above" or "into"))
      end
    end
  end
end
local function leap(o, dx, dy, solid)
  local j = leaps[o]
  if not j then
    j = { ground = false, v0 = 0, g = nil, last = nil, vx = 0 }
    leaps[o] = j
  end
  if j.ground and not o.on_ground and dy < 0 then
    j.v0 = math.max(j.v0, -dy)
    player = o
  end
  -- (gravity from two frames of falling, where nothing cuts a jump short)
  if not o.on_ground and j.last and j.last > 0 and dy > j.last then
    j.g = math.min(j.g or math.huge, dy - j.last)
  end
  j.last = (not o.on_ground) and dy or nil
  -- (how fast it runs)
  if o.on_ground then j.vx = math.max(j.vx, math.abs(dx)) end
  j.ground = o.on_ground
  if j.v0 > 0 and j.g and type(solid) == "table" then
    local rise = j.v0 * j.v0 / (2 * j.g) + j.v0 / 2
    -- (how far a jump goes on while it rises: a step nearer than that to
    -- a wall helps over it; one that is not known: ten times its width)
    local reach = j.vx > 0 and j.vx * (j.v0 / j.g + 1) or 10 * o.w
    if looked[solid] ~= rise + reach then
      looked[solid] = rise + reach
      local found = walls(o, solid, rise, reach)
      if found then level(found) end
    end
  end
end

-- Moves the box o (x, y, w, h) by dx, dy and stops it at what is solid:
-- `solid` is a list of boxes (platforms, walls, the ground: tables with
-- x, y, w, h), or a function(px, py) that says whether a point is solid.
-- Sets o.on_ground (standing), o.hit_head and o.hit_wall, and sets o.vx
-- or o.vy to 0 where it stopped.
function game.move(o, dx, dy, solid)
  o.on_ground, o.hit_head, o.hit_wall = false, false, false
  local function go(d, axis)
    local left = math.abs(d)
    local s = d < 0 and -1 or 1
    -- (a short way that is free is taken in one step)
    if left > 0 and left <= 8 then
      local nx, ny = o.x, o.y
      if axis == "x" then nx = nx + d else ny = ny + d end
      if not blocked(o, math.floor(nx), math.floor(ny), solid) then
        o.x, o.y = nx, ny
        return
      end
    end
    while left > 0 do
      local step = math.min(left, 1) * s
      local nx, ny = o.x, o.y
      if axis == "x" then nx = nx + step else ny = ny + step end
      if blocked(o, math.floor(nx), math.floor(ny), solid) then
        -- (it rests on a whole pixel)
        if axis == "x" then o.x = math.floor(o.x) else o.y = math.floor(o.y) end
        if axis == "x" then
          o.hit_wall = true
          if o.vx then o.vx = 0 end
        else
          if s > 0 then o.on_ground = true else o.hit_head = true end
          if o.vy then o.vy = 0 end
        end
        return
      end
      o.x, o.y = nx, ny
      left = left - 1
    end
  end
  go(dx, "x")
  go(dy, "y")
  -- standing: something solid just below
  if not o.on_ground and dy >= 0 and blocked(o, math.floor(o.x), math.floor(o.y) + 1, solid) then
    o.on_ground = true
  end
  if level then leap(o, dx, dy, solid) end
  return o.on_ground
end

-- 3D: a world of boxes, triangles and balls seen through a camera, drawn
-- as filled sides, the nearer thing seen at every point, lit from above. y is up; the
-- camera looks along +z when its yaw is 0; a larger yaw turns it to the
-- right (towards +x), a larger pitch up. Angles are in radians, as for
-- math.sin. Each frame: g3d.camera, then what is to be seen, then
-- g3d.draw (gfx.flip draws what is left), then the 2D parts on top.
-- g3d.view(x, y, w, h) keeps the world inside a part of the canvas (the
-- part above the buttons); all of it unless told.
g3d = {}
local sin, cos, sqrt, tan = math.sin, math.cos, math.sqrt, math.tan
-- (things nearer than this are not drawn)
local near = 0.05
-- (the drawing itself, done by the machine: see World in gfx.rs)
local world_begin, world_side, world_ball = gfx.__world, gfx.__side, gfx.__sphere
gfx.__world, gfx.__side, gfx.__sphere = nil, nil, nil
local cam = { x = 0, y = 1.6, z = 0, yaw = 0, pitch = 0, fov = 70 }
local cy, sy, cp, sp, focal = 1, 0, 1, 0, 1
local shown = {}
local vx0, vy0, vw, vh
-- the part of the canvas the world is seen in
local function area()
  if vw then return vx0, vy0, vw, vh end
  local w, h = gfx.size()
  return 0, 0, w, h
end

function g3d.view(x, y, w, h)
  if x then vx0, vy0, vw, vh = x, y, w, h else vw = nil end
end
local fog_color, fog_far
-- the light: from above, a little from the front left
local LX, LY, LZ = -0.36, 0.86, -0.36

-- (tried out of sight: where the camera of this frame is, the eyes or
-- behind a character, which must then be drawn there)
local eyes, hero = false, nil
-- What g3d.map shows: what was drawn this frame and the one before (an
-- app may ask for the map before it draws the world), where the player
-- is, and the last blows taken (g3d.hit).
local marks, last_marks, me, blows = {}, {}, { x = 0, z = 0, yaw = 0 }, {}
local function mark(kind, x, z, a, b, c)
  if #marks < 600 then marks[#marks + 1] = { kind = kind, x = x, z = z, a = a, b = b, c = c } end
end
-- (a character: the player's own, where the camera's hero stands, or an
-- enemy; `awake` false: one that sleeps)
local function creature(x, z, yaw, awake)
  if hero and (x - hero[1]) ^ 2 + (z - hero[3]) ^ 2 < 0.5 then me.yaw = yaw or me.yaw
  else mark("enemy", x, z, awake ~= false) end
end

function g3d.camera(x, y, z, yaw, pitch, fov)
  eyes, hero = true, nil
  cam.x, cam.y, cam.z = x or 0, y or 0, z or 0
  cam.yaw, cam.pitch, cam.fov = yaw or 0, pitch or 0, fov or 70
  cy, sy, cp, sp = cos(cam.yaw), sin(cam.yaw), cos(cam.pitch), sin(cam.pitch)
  local _, _, w = area()
  focal = (w / 2) / tan(math.rad(cam.fov) / 2)
  me.x, me.z, me.yaw = cam.x, cam.z, cam.yaw
end

-- The camera behind a character (seen from its back, as in most 3D
-- action games): the character stands at x, y, z (its feet) and faces
-- `yaw`; the camera is `dist` behind it and `height` above its feet,
-- looking along `yaw` and a little down, at the character. Give it the
-- camera's own yaw, which follows the character's slowly (see the 3D
-- action app), not the character's, so the view does not jerk.
function g3d.follow(x, y, z, yaw, dist, height, fov)
  dist, height = dist or 6, height or 3
  local dx, dz = g3d.forward(yaw, dist)
  g3d.camera(x - dx, y + height, z - dz, yaw, -math.atan(height - 1, dist), fov)
  -- (what stands between the camera and the character, a tree or a wall,
  -- is seen through: g3d.draw tells the machine where the character is)
  eyes, hero = false, { x, y, z }
  me.x, me.z = x, z
end

-- A distance to fade into `color` by (things at `far` are all that color).
function g3d.fog(color, far)
  fog_color, fog_far = color, far
end

-- (a point of the world in the camera's view: x right, y up, z ahead)
local function view(x, y, z)
  local dx, dy, dz = x - cam.x, y - cam.y, z - cam.z
  local x1 = dx * cy - dz * sy
  local z1 = dx * sy + dz * cy
  return x1, dy * cp - z1 * sp, dy * sp + z1 * cp
end

-- Where a point of the world is on the screen: x, y and how large one
-- unit there looks, in pixels; nil when it is behind the camera.
function g3d.project(x, y, z)
  local vx, vy, vz = view(x, y, z)
  if vz < near then return nil end
  local ax, ay, w, h = area()
  return ax + w / 2 + vx / vz * focal, ay + h / 2 - vy / vz * focal, focal / vz
end

-- A polygon (xs, ys) cut to a rectangle.
local function inside(xs, ys, ax, ay, w, h)
  local edges = {
    function(x, y) return x >= ax end, function(x, y) return x <= ax + w end,
    function(x, y) return y >= ay end, function(x, y) return y <= ay + h end,
  }
  local cuts = {
    function(x1, y1, x2, y2) local t = (ax - x1) / (x2 - x1) return ax, y1 + (y2 - y1) * t end,
    function(x1, y1, x2, y2) local t = (ax + w - x1) / (x2 - x1) return ax + w, y1 + (y2 - y1) * t end,
    function(x1, y1, x2, y2) local t = (ay - y1) / (y2 - y1) return x1 + (x2 - x1) * t, ay end,
    function(x1, y1, x2, y2) local t = (ay + h - y1) / (y2 - y1) return x1 + (x2 - x1) * t, ay + h end,
  }
  for e = 1, 4 do
    local ok, cut = edges[e], cuts[e]
    local ox, oy = {}, {}
    local n = #xs
    for i = 1, n do
      local x1, y1, x2, y2 = xs[i], ys[i], xs[i % n + 1], ys[i % n + 1]
      local in1, in2 = ok(x1, y1), ok(x2, y2)
      if in1 then ox[#ox + 1], oy[#oy + 1] = x1, y1 end
      if in1 ~= in2 then
        local cx, cy2 = cut(x1, y1, x2, y2)
        ox[#ox + 1], oy[#oy + 1] = cx, cy2
      end
    end
    xs, ys = ox, oy
    if #xs < 3 then return nil end
  end
  return xs, ys
end

-- dx, dz of a step of `dist` in the direction of `yaw` (to move forward).
function g3d.forward(yaw, dist)
  dist = dist or 1
  return sin(yaw) * dist, cos(yaw) * dist
end

local function shade(color, k, depth)
  local r, g, b = (color >> 16) & 255, (color >> 8) & 255, color & 255
  r, g, b = r * k, g * k, b * k
  if fog_far then
    local t = math.min(1, math.max(0, depth / fog_far))
    r = r + (((fog_color >> 16) & 255) - r) * t
    g = g + (((fog_color >> 8) & 255) - g) * t
    b = b + ((fog_color & 255) - b) * t
  end
  return (math.floor(r) << 16) | (math.floor(g) << 8) | math.floor(b)
end

-- A flat polygon of the world (a list of {x, y, z}, in order around it).
-- `solid`: it is one side of a closed body, seen only from outside (its
-- corners go counter-clockwise seen from there). Of two at the same
-- place the later one is seen (a door on a wall). Gives how far it is
-- (`over`, when given), or nil when it is not seen.
local function polygon(pts, color, solid, over)
  local a, b, c = pts[1], pts[2], pts[3]
  local ux, uy, uz = b[1] - a[1], b[2] - a[2], b[3] - a[3]
  local vx, vy, vz = c[1] - a[1], c[2] - a[2], c[3] - a[3]
  local nx, ny, nz = uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx
  local len = sqrt(nx * nx + ny * ny + nz * nz)
  if len == 0 then return end
  nx, ny, nz = nx / len, ny / len, nz / len
  local towards = nx * (cam.x - a[1]) + ny * (cam.y - a[2]) + nz * (cam.z - a[3])
  if solid and towards <= 0 then return end
  local lit = nx * LX + ny * LY + nz * LZ
  if not solid and towards < 0 then lit = -lit end
  local k = 0.55 + 0.45 * math.max(0, lit)
  -- in view, and cut where it passes behind the camera
  local v = {}
  for i = 1, #pts do
    local x, y, z = view(pts[i][1], pts[i][2], pts[i][3])
    v[i] = { x, y, z }
  end
  local cut = {}
  for i = 1, #v do
    local p, q = v[i], v[i % #v + 1]
    local pin, qin = p[3] >= near, q[3] >= near
    if pin then cut[#cut + 1] = p end
    if pin ~= qin then
      local t = (near - p[3]) / (q[3] - p[3])
      cut[#cut + 1] = { p[1] + (q[1] - p[1]) * t, p[2] + (q[2] - p[2]) * t, near }
    end
  end
  if #cut < 3 then return end
  local ax, ay, w, h = area()
  local mx, my = ax + w / 2, ay + h / 2
  local side, depth = { 0, false }, 0
  local x0, x1, y0, y1 = math.huge, -math.huge, math.huge, -math.huge
  for i = 1, #cut do
    local p = cut[i]
    local x, y = mx + p[1] / p[3] * focal, my - p[2] / p[3] * focal
    side[3 * i], side[3 * i + 1], side[3 * i + 2] = x, y, p[3]
    if x < x0 then x0 = x end
    if x > x1 then x1 = x end
    if y < y0 then y0 = y end
    if y > y1 then y1 = y end
    depth = depth + p[3]
  end
  if x1 <= ax or x0 >= ax + w or y1 <= ay or y0 >= ay + h then return end
  depth = depth / #cut
  side[1] = shade(color, k, depth)
  -- (the ground under the character is never seen through)
  side[2] = hero ~= nil and math.abs(ny) > 0.9 and a[2] <= hero[2] + 0.3
  shown[#shown + 1] = { depth = depth, side = side, x0 = x0, x1 = x1, y0 = y0, y1 = y1 }
  return over or depth
end

-- A triangle of the world, seen from both sides.
function g3d.tri(x1, y1, z1, x2, y2, z2, x3, y3, z3, color)
  polygon({ { x1, y1, z1 }, { x2, y2, z2 }, { x3, y3, z3 } }, color or 0xFFFFFF, false)
end

-- A flat rectangle lying on the ground (or at height y): x, z its middle.
function g3d.floor(x, y, z, w, d, color)
  local x0, x1, z0, z1 = x - w / 2, x + w / 2, z - d / 2, z + d / 2
  polygon({ { x0, y, z0 }, { x0, y, z1 }, { x1, y, z1 }, { x1, y, z0 } }, color or 0x808080, false)
end

-- A box: x, z the middle of its foot, y its bottom; w wide (x), h high
-- (y), d deep (z). A wall, a house, a car, a crate. `yaw` turns it.
local turned_box
function g3d.box(x, y, z, w, h, d, color, yaw)
  color = color or 0xC0C0C0
  -- (one that stands in the way is on the map)
  if y < 0.5 and h >= 0.9 and math.max(w, d) >= 0.9 then mark("wall", x, z, w, d, color) end
  if yaw and yaw ~= 0 then return turned_box(x, y, z, w, h, d, color, yaw) end
  local x0, x1, y0, y1, z0, z1 = x - w / 2, x + w / 2, y, y + h, z - d / 2, z + d / 2
  polygon({ { x0, y0, z0 }, { x0, y1, z0 }, { x1, y1, z0 }, { x1, y0, z0 } }, color, true) -- front (-z)
  polygon({ { x1, y0, z1 }, { x1, y1, z1 }, { x0, y1, z1 }, { x0, y0, z1 } }, color, true) -- back (+z)
  polygon({ { x0, y0, z1 }, { x0, y1, z1 }, { x0, y1, z0 }, { x0, y0, z0 } }, color, true) -- left (-x)
  polygon({ { x1, y0, z0 }, { x1, y1, z0 }, { x1, y1, z1 }, { x1, y0, z1 } }, color, true) -- right (+x)
  polygon({ { x0, y1, z0 }, { x0, y1, z1 }, { x1, y1, z1 }, { x1, y1, z0 } }, color, true) -- top
  polygon({ { x0, y0, z0 }, { x1, y0, z0 }, { x1, y0, z1 }, { x0, y0, z1 } }, color, true) -- bottom
end

-- A ball (a coin, an enemy, a planet): x, y, z its middle. `light`: it
-- shines by itself (a spark), so that it is not shaded.
function g3d.ball(x, y, z, r, color, light)
  local px, py, scale = g3d.project(x, y, z)
  if not px then return end
  local _, _, depth = view(x, y, z)
  local rr = math.max(1, r * scale)
  local ax, ay, w, h = area()
  if px + rr <= ax or px - rr >= ax + w or py + rr <= ay or py - rr >= ay + h then return end
  shown[#shown + 1] = { depth = depth, ball = { shade(color or 0xFFFFFF, 1, depth), not light, px, py, depth, rr, r },
    x0 = px - rr, x1 = px + rr, y0 = py - rr, y1 = py + rr }
end

-- A column of light standing on x, y, z, `high` tall (8): a goal seen
-- from afar, over the trees, so that the player knows where to go.
-- It is sparks of light rising one after another, not a solid column:
-- a stick standing on a gem would make it a tree or a lollipop. Next to
-- the hero it is not drawn (the arrow bounces over the goal there).
function g3d.beacon(x, y, z, color, high)
  high, color = high or 8, color or 0xFFF0A0
  if hero and (x - hero[1]) ^ 2 + (z - hero[3]) ^ 2 < 9 then return end
  for i = 0, 9 do
    local u = (i / 10 + frame * 0.004) % 1
    g3d.ball(x, y + u * high, z, 0.13 * (1 - u * 0.5), color, true)
  end
end

-- (an arrow at the edge of the view that points to a place out of it)
local function edge_arrow(x, y, z, color, size, now)
  local ax, ay, w, h = area()
  local px, py = g3d.project(x, y, z)
  -- the way to it as seen on the screen: right is right, ahead is up
  local vx, _, vz = view(x, y, z)
  local dx, dy = vx, -vz
  if px and vz > 0 then dx, dy = px - (ax + w / 2), py - (ay + h / 2) end
  local len = sqrt(dx * dx + dy * dy)
  if len < 0.001 then return end
  dx, dy = dx / len, dy / len
  local k = math.min((w / 2 - 40 * size) / math.max(math.abs(dx), 0.001), (h / 2 - 40 * size) / math.max(math.abs(dy), 0.001))
  -- (it moves a little towards the way it points, again and again)
  k = k - math.abs(frame % 30 - 15) / 2
  local ex, ey = ax + w / 2 + dx * k, ay + h / 2 + dy * k
  local nx, ny = -dy, dx
  local function show()
    tri(0x000000, ex + dx * 31 * size, ey + dy * 31 * size, ex - dx * 18 * size + nx * 24 * size, ey - dy * 18 * size + ny * 24 * size, ex - dx * 18 * size - nx * 24 * size, ey - dy * 18 * size - ny * 24 * size)
    tri(color, ex + dx * 26 * size, ey + dy * 26 * size, ex - dx * 14 * size + nx * 20 * size, ey - dy * 14 * size + ny * 20 * size, ex - dx * 14 * size - nx * 20 * size, ey - dy * 14 * size - ny * 20 * size)
  end
  if now then show() else later[#later + 1] = show end
end

-- An arrow that leads to x, y, z: bouncing over it while it is in view,
-- and at the edge of the view, pointing the way, while it is not (beside
-- or behind the camera). Drawn on top of the world. True when in view.
function g3d.guide(x, y, z, color)
  color = color or 0xFFE040
  mark("goal", x, z, color)
  local ax, ay, w, h = area()
  local px, py = g3d.project(x, y, z)
  if px and px >= ax + 24 and px <= ax + w - 24 and py >= ay + 48 and py <= ay + h - 16 then
    local top = floor(py - 52 - math.abs(frame % 30 - 15))
    later[#later + 1] = function()
      tri(0x000000, px, top + 36, px - 21, top - 3, px + 21, top - 3)
      tri(color, px, top + 31, px - 17, top, px + 17, top)
    end
    return true
  end
  edge_arrow(x, y, z, color, 1)
  return false
end

-- Ready-made models: a player must tell at a glance what each thing is.
-- Enemies have faces (eyes, brows, teeth) and turn to the hero; things
-- to take float, spin and twinkle, with a shadow under them; the scenery
-- (trees, rocks, walls, houses) stands still. Each stands on x, y, z (its
-- feet, or the ground under it), faces `yaw` and is `size` times as large.

-- (a model's own space: x to its right, y up, z ahead, turned by yaw and
-- made k times as large, its feet at x, y, z)
local function place(x, y, z, yaw, k)
  return { x = x, y = y or 0, z = z, c = cos(yaw or 0), s = sin(yaw or 0), k = k or 1 }
end
local function at(F, px, py, pz)
  px, py, pz = px * F.k, py * F.k, pz * F.k
  return { F.x + px * F.c + pz * F.s, F.y + py, F.z - px * F.s + pz * F.c }
end

-- (whether a body of radius r round x, y, z is all out of the view)
local function away(x, y, z, r)
  local vx, vy, vz = view(x, y, z)
  if vz + r < near then return true end
  if vz <= r then return false end
  local _, _, w, h = area()
  return (math.abs(vx) - r) / vz * focal > w / 2 or (math.abs(vy) - r) / vz * focal > h / 2
end

-- (one side of a closed body, turned to face away from the body's
-- middle c, so that the order of its corners does not matter)
local function side(pts, color, c, over)
  local a, b, d = pts[1], pts[2], pts[3]
  local ux, uy, uz = b[1] - a[1], b[2] - a[2], b[3] - a[3]
  local vx, vy, vz = d[1] - a[1], d[2] - a[2], d[3] - a[3]
  local nx, ny, nz = uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx
  if nx * (a[1] - c[1]) + ny * (a[2] - c[2]) + nz * (a[3] - c[3]) < 0 then
    local r = {}
    for i = #pts, 1, -1 do r[#r + 1] = pts[i] end
    pts = r
  end
  return polygon(pts, color, true, over)
end

-- (a box in a model's space: x, z the middle of its foot, y its bottom)
local function mbox(F, x, y, z, w, h, d, color)
  local x0, x1, y1, z0, z1 = x - w / 2, x + w / 2, y + h, z - d / 2, z + d / 2
  local p = {
    at(F, x0, y, z0), at(F, x1, y, z0), at(F, x1, y, z1), at(F, x0, y, z1),
    at(F, x0, y1, z0), at(F, x1, y1, z0), at(F, x1, y1, z1), at(F, x0, y1, z1),
  }
  local c = at(F, x, y + h / 2, z)
  side({ p[1], p[2], p[6], p[5] }, color, c)
  side({ p[2], p[3], p[7], p[6] }, color, c)
  side({ p[3], p[4], p[8], p[7] }, color, c)
  side({ p[4], p[1], p[5], p[8] }, color, c)
  side({ p[5], p[6], p[7], p[8] }, color, c)
  side({ p[1], p[2], p[3], p[4] }, color, c)
end

turned_box = function(x, y, z, w, h, d, color, yaw) mbox(place(x, y, z, yaw), 0, 0, 0, w, h, d, color) end

-- (a round body turned on a lathe: rings of `n` corners, from the bottom
-- up, each {radius, height}; a radius 0 is a point. `color` is one color
-- or one for each band between two rings.)
local function lathe(F, x, y, z, rings, n, color)
  local pts = {}
  for i, r in ipairs(rings) do
    local ring = {}
    for j = 1, n do
      local a = j * 2 * math.pi / n
      ring[j] = at(F, x + r[1] * cos(a), y + r[2], z + r[1] * sin(a))
    end
    pts[i] = ring
  end
  local c = at(F, x, y + (rings[1][2] + rings[#rings][2]) / 2, z)
  for i = 1, #rings - 1 do
    local col = type(color) == "table" and (color[i] or color[#color]) or color
    local lo, hi = pts[i], pts[i + 1]
    for j = 1, n do
      local k = j % n + 1
      if rings[i][1] == 0 then side({ lo[1], hi[j], hi[k] }, col, c)
      elseif rings[i + 1][1] == 0 then side({ lo[j], lo[k], hi[1] }, col, c)
      else side({ lo[j], lo[k], hi[k], hi[j] }, col, c) end
    end
  end
  local first = type(color) == "table" and color[1] or color
  local last = type(color) == "table" and color[#color] or color
  if rings[1][1] > 0 then side(pts[1], first, c) end
  if rings[#rings][1] > 0 then side(pts[#rings], last, c) end
end

local function mball(F, x, y, z, r, color)
  local p = at(F, x, y, z)
  g3d.ball(p[1], p[2], p[3], r * F.k, color)
end

-- (a color k times as bright)
local function tint(color, k)
  local r, g, b = (color >> 16) & 255, (color >> 8) & 255, color & 255
  r, g, b = math.min(255, floor(r * k)), math.min(255, floor(g * k)), math.min(255, floor(b * k))
  return (r << 16) | (g << 8) | b
end

-- An upright cylinder (a trunk, a pillar, a tower) and a cone (a roof, a
-- spike, a pine): x, z the middle of the foot, y the bottom.
function g3d.cylinder(x, y, z, r, h, color, sides)
  lathe(place(x, y, z), 0, 0, 0, { { r, 0 }, { r, h } }, sides or 10, color or 0xC0C0C0)
end
function g3d.cone(x, y, z, r, h, color, sides)
  lathe(place(x, y, z), 0, 0, 0, { { r, 0 }, { 0, h } }, sides or 10, color or 0xC0C0C0)
end

-- A dark round shadow on the ground at x, y, z: under a thing that
-- floats or jumps, to show where it is.
function g3d.shadow(x, y, z, r)
  r = r or 0.4
  local _, _, d = view(x, y, z)
  local pts = {}
  for i = 1, 10 do
    local a = -i * math.pi / 5
    pts[i] = { x + r * cos(a), y + 0.02, z + r * sin(a) }
  end
  polygon(pts, 0x000000, false, d - 0.05)
end

-- (a twinkle: a little white star now and then over a thing to take)
local function twinkle(x, y, z, seed)
  local t = (frame + seed) % 50
  if t > 8 then return end
  local px, py = g3d.project(x, y, z)
  if not px then return end
  local ax, ay, w, h = area()
  local r = 7 - math.abs(t - 4)
  px, py = floor(px), floor(py)
  if px - r < ax or px + r > ax + w or py - r < ay or py + r > ay + h then return end
  later[#later + 1] = function()
    gfx.rect(px - r * 2, py - 1, r * 4 + 1, 3, 0xFFFFFF)
    gfx.rect(px - 1, py - r * 2, 3, r * 4 + 1, 0xFFFFFF)
  end
end

-- (a number of its own for each place, so that things side by side do
-- not move as one)
local function seed(x, z) return floor(math.abs(x * 7.3 + z * 13.1) * 10) % 97 end

-- Things to take: they float over the ground at x, y, z, turn and
-- twinkle, with a shadow under them. A gem (a crystal of six sides), a
-- coin, a heart (a life given back), a key.
function g3d.gem(x, y, z, color, size)
  size = size or 1
  mark("item", x, z, color or 0x30D0F0)
  if away(x, y + size, z, size) then return end
  local n = seed(x, z)
  local up = 0.9 * size + sin((frame + n) / 10) * 0.12
  g3d.shadow(x, y, z, 0.3 * size)
  color = color or 0x30D0F0
  lathe(place(x, y + up - 0.45 * size, z, frame * 0.05 + n, size), 0, 0, 0,
    { { 0, 0 }, { 0.28, 0.28 }, { 0.28, 0.62 }, { 0, 0.9 } }, 6,
    { tint(color, 0.75), color, tint(color, 1.3) })
  twinkle(x, y + up + 0.3 * size, z, n)
end

function g3d.coin(x, y, z, size)
  size = size or 1
  mark("item", x, z, 0xFFD030)
  if away(x, y + size, z, size) then return end
  local n = seed(x, z)
  local F = place(x, y + 0.85 * size + sin((frame + n) / 10) * 0.1, z, frame * 0.08 + n, size)
  g3d.shadow(x, y, z, 0.28 * size)
  local front, back = {}, {}
  for i = 1, 12 do
    local a = i * math.pi / 6
    front[i] = at(F, 0.33 * cos(a), 0.33 * sin(a), 0.05)
    back[i] = at(F, 0.33 * cos(a), 0.33 * sin(a), -0.05)
  end
  local c = at(F, 0, 0, 0)
  side(front, 0xFFD030, c)
  side(back, 0xFFD030, c)
  for i = 1, 12 do
    local k = i % 12 + 1
    side({ front[i], front[k], back[k], back[i] }, 0xB88A18, c)
  end
  twinkle(x, y + 1.1 * size, z, n)
end

function g3d.heart(x, y, z, size)
  size = size or 1
  mark("item", x, z, 0xFF5070)
  if away(x, y + size, z, size) then return end
  local n = seed(x, z)
  local F = place(x, y + 0.85 * size + sin((frame + n) / 10) * 0.1, z, frame * 0.06, size)
  g3d.shadow(x, y, z, 0.28 * size)
  -- (flat, seen from both sides: two round lobes and a point below)
  for _, lx in ipairs({ -0.15, 0.15 }) do
    local pts = {}
    for i = 1, 10 do
      local a = i * math.pi / 5
      pts[i] = at(F, lx + 0.17 * cos(a), 0.1 + 0.17 * sin(a), 0)
    end
    polygon(pts, 0xF03050, false)
  end
  polygon({ at(F, -0.31, 0.06, 0), at(F, 0.31, 0.06, 0), at(F, 0, -0.33, 0) }, 0xF03050, false)
  twinkle(x, y + 1.1 * size, z, n)
end

function g3d.key(x, y, z, color, size)
  size, color = size or 1, color or 0xFFD030
  mark("item", x, z, color)
  if away(x, y + size, z, size) then return end
  local n = seed(x, z)
  local F = place(x, y + 0.85 * size + sin((frame + n) / 10) * 0.1, z, frame * 0.06, size)
  g3d.shadow(x, y, z, 0.25 * size)
  -- (a ring, a shaft and two teeth, standing up)
  local ring = {}
  for i = 1, 10 do
    local a = i * math.pi / 5
    ring[i] = at(F, 0.13 * cos(a), 0.22 + 0.13 * sin(a), 0)
  end
  polygon(ring, color, false)
  mbox(F, 0, -0.35, 0, 0.07, 0.5, 0.07, color)
  mbox(F, 0.07, -0.33, 0, 0.1, 0.06, 0.06, color)
  mbox(F, 0.07, -0.2, 0, 0.1, 0.06, 0.06, color)
  twinkle(x, y + 1.1 * size, z, n)
end

-- A treasure chest (open: its lid up and its gold seen).
function g3d.chest(x, y, z, yaw, open, size)
  size = size or 1
  if not open then mark("item", x, z, 0xE0A040) end
  if away(x, y, z, size) then return end
  local F = place(x, y, z, yaw, size)
  mbox(F, 0, 0, 0, 0.9, 0.5, 0.6, 0x8A5426)
  mbox(F, 0, 0.18, 0, 0.94, 0.1, 0.64, 0xE0B030)
  if open then
    mbox(F, 0, 0.5, -0.3, 0.9, 0.5, 0.08, 0x9A6430)
    mball(F, 0, 0.55, 0, 0.2, 0xFFE060)
    twinkle(at(F, 0, 0.8, 0)[1], y + 0.8 * size, at(F, 0, 0.8, 0)[3], 0)
  else
    mbox(F, 0, 0.5, 0, 0.9, 0.22, 0.6, 0x9A6430)
    mbox(F, 0, 0.36, 0.31, 0.14, 0.18, 0.04, 0xE0B030)
  end
end

-- (eyes looking ahead from a face: white, a pupil, and brows slanting
-- down to the middle, angry; or shut, with z's rising over a sleeper)
local function face(F, x, y, z, apart, r, pupil, awake)
  for _, s in ipairs({ -1, 1 }) do
    local ex = x + s * apart
    if awake then
      mball(F, ex, y, z, r, 0xFFFFFF)
      mball(F, ex, y, z + r * 0.75, r * 0.55, pupil)
      local a, b, c = at(F, ex - s * r * 1.3, y + r * 1.1, z + r * 0.6), at(F, ex + s * r * 1.5, y + r * 2.1, z + r * 0.4),
        at(F, ex + s * r * 1.5, y + r * 1.5, z + r * 0.5)
      polygon({ a, b, c }, 0x181010, false)
    else
      mbox(F, ex, y - r * 0.1, z, r * 1.6, r * 0.25, r * 0.3, 0x181010)
    end
  end
end

local function sleeping(x, y, z, n)
  local t = (frame + n) % 90
  local px, py = g3d.project(x, y + t * 0.012, z)
  if not px then return end
  local ax, ay, w, h = area()
  px, py = floor(px + t / 4), floor(py)
  if px < ax or px + 10 > ax + w or py < ay or py + 16 > ay + h then return end
  later[#later + 1] = function() gfx.text(px, py, "z", 0xFFFFFF, 2) end
end

-- Enemies. A slime: a soft dome that wobbles, its eyes on the way it
-- faces (turn it to the hero: yaw = math.atan(hero.x - x, hero.z - z));
-- `awake` false: eyes shut, z's over it. The caller makes it hop (y).
function g3d.slime(x, y, z, yaw, color, size, awake)
  size, color = size or 1, color or 0x48C048
  creature(x, z, yaw, awake)
  if away(x, y + 0.5 * size, z, size) then return end
  if awake == nil then awake = true end
  local n = seed(x, z)
  local h = 0.75 * (1 + sin((frame + n) / (awake and 5 or 14)) * 0.08)
  local F = place(x, y, z, yaw, size)
  g3d.shadow(x, y, z, 0.55 * size)
  lathe(F, 0, 0, 0, { { 0.5, 0 }, { 0.54, 0.22 * h }, { 0.44, 0.58 * h }, { 0.25, 0.88 * h }, { 0, h } }, 10,
    { tint(color, 0.7), color, color, tint(color, 1.2) })
  -- (a shine on top, eyes on the front, and two teeth)
  mball(F, -0.12, 0.8 * h, 0.12, 0.07, tint(color, 1.7))
  face(F, 0, 0.55 * h, 0.42, 0.15, 0.1, 0x101010, awake)
  if awake then
    polygon({ at(F, -0.1, 0.3 * h, 0.52), at(F, -0.02, 0.3 * h, 0.53), at(F, -0.06, 0.18 * h, 0.53) }, 0xFFFFFF, false)
    polygon({ at(F, 0.02, 0.3 * h, 0.53), at(F, 0.1, 0.3 * h, 0.52), at(F, 0.06, 0.18 * h, 0.53) }, 0xFFFFFF, false)
  else
    sleeping(x, y + h * size, z, n)
  end
end

-- A monster that walks on two legs: horns, red eyes, teeth and a club.
-- `step` goes up as it walks (its distance walked * 4), to move its
-- legs and arms; `awake` as for the slime.
function g3d.monster(x, y, z, yaw, color, size, step, awake)
  size, color, step = size or 1, color or 0x8A4AA8, step or 0
  creature(x, z, yaw, awake)
  if away(x, y + size, z, 1.5 * size) then return end
  if awake == nil then awake = true end
  local F = place(x, y, z, yaw, size)
  local sw = sin(step) * 0.16
  g3d.shadow(x, y, z, 0.5 * size)
  mbox(F, -0.17, 0, sw, 0.22, 0.55, 0.26, tint(color, 0.6))
  mbox(F, 0.17, 0, -sw, 0.22, 0.55, 0.26, tint(color, 0.6))
  mbox(F, 0, 0.5, 0, 0.72, 0.65, 0.48, color)
  mbox(F, -0.46, 0.6, -sw, 0.18, 0.5, 0.2, color)
  mbox(F, 0.46, 0.6, sw, 0.18, 0.5, 0.2, color)
  -- (the club, in the right hand, held up)
  mbox(F, 0.46, 0.75, 0.22 + sw, 0.14, 0.75, 0.14, 0x6A4022)
  mball(F, 0, 1.45, 0, 0.36, tint(color, 1.15))
  lathe(F, -0.2, 1.65, 0, { { 0.08, 0 }, { 0, 0.32 } }, 5, 0xF0E8D0)
  lathe(F, 0.2, 1.65, 0, { { 0.08, 0 }, { 0, 0.32 } }, 5, 0xF0E8D0)
  face(F, 0, 1.5, 0.3, 0.13, 0.09, 0xE02020, awake)
  if awake then
    polygon({ at(F, -0.13, 1.33, 0.36), at(F, -0.05, 1.33, 0.37), at(F, -0.09, 1.2, 0.36) }, 0xFFFFFF, false)
    polygon({ at(F, 0.05, 1.33, 0.37), at(F, 0.13, 1.33, 0.36), at(F, 0.09, 1.2, 0.36) }, 0xFFFFFF, false)
  else
    sleeping(x, y + 1.8 * size, z, seed(x, z))
  end
end

-- A bat that flies at x, y, z (its middle), flapping, its red eyes ahead.
function g3d.bat(x, y, z, yaw, color, size)
  size, color = size or 1, color or 0x3A2A4A
  creature(x, z, yaw)
  if away(x, y, z, size) then return end
  local F = place(x, y, z, yaw, size)
  local up = sin(frame / 3 + seed(x, z)) * 0.35
  mball(F, 0, 0, 0, 0.22, color)
  for _, s in ipairs({ -1, 1 }) do
    polygon({ at(F, s * 0.12, 0.05, 0.05), at(F, s * 0.8, up + 0.1, -0.05), at(F, s * 0.45, up * 0.5 - 0.12, -0.1) }, tint(color, 1.2), false)
    polygon({ at(F, s * 0.12, 0.05, 0.05), at(F, s * 0.12, -0.08, -0.1), at(F, s * 0.45, up * 0.5 - 0.12, -0.1) }, tint(color, 1.2), false)
    lathe(F, s * 0.12, 0.15, 0, { { 0.05, 0 }, { 0, 0.15 } }, 4, color)
  end
  face(F, 0, 0.03, 0.18, 0.08, 0.06, 0xFF3020, true)
end

-- A person: the hero, or someone to meet. `look` gives the colors (skin,
-- hair, shirt, pants, shoes) and, if wanted, a pointed hat (hat = color)
-- and a sword (sword = true); `step` goes up as they walk (distance
-- walked * 4), to swing their legs and arms; `swing` from 1 down to 0
-- while a sword stroke lasts (0: the sword held up).
function g3d.person(x, y, z, yaw, look, step, swing, size)
  look, step, swing, size = look or {}, step or 0, swing or 0, size or 1
  if hero and (x - hero[1]) ^ 2 + (z - hero[3]) ^ 2 < 0.5 then me.yaw = yaw or 0 else mark("person", x, z) end
  if away(x, y + size, z, 1.3 * size) then return end
  local F = place(x, y, z, yaw, size)
  local skin, hair = look.skin or 0xF2C8A0, look.hair or 0x6A3A1A
  local shirt, pants, shoes = look.shirt or 0x3070C0, look.pants or 0x6A5440, look.shoes or 0x4A3020
  local sw = sin(step) * 0.18
  g3d.shadow(x, y, z, 0.38 * size)
  mbox(F, -0.13, 0.1, sw, 0.2, 0.55, 0.22, pants)
  mbox(F, 0.13, 0.1, -sw, 0.2, 0.55, 0.22, pants)
  mbox(F, -0.13, 0, sw + 0.04, 0.22, 0.12, 0.32, shoes)
  mbox(F, 0.13, 0, -sw + 0.04, 0.22, 0.12, 0.32, shoes)
  mbox(F, 0, 0.62, 0, 0.56, 0.62, 0.32, shirt)
  mbox(F, -0.37, 0.72, -sw * 0.8, 0.16, 0.5, 0.18, shirt)
  mball(F, -0.37, 0.68, -sw * 0.8, 0.09, skin)
  local rz = swing > 0 and 0.2 or sw * 0.8
  mbox(F, 0.37, 0.72, rz, 0.16, 0.5, 0.18, shirt)
  mball(F, 0.37, 0.68, rz, 0.09, skin)
  mball(F, 0, 1.52, -0.05, 0.3, hair)
  mball(F, 0, 1.5, 0.02, 0.27, skin)
  mball(F, -0.1, 1.53, 0.26, 0.045, 0x201810)
  mball(F, 0.1, 1.53, 0.26, 0.045, 0x201810)
  if look.hat then lathe(F, 0, 1.68, -0.04, { { 0.3, 0 }, { 0, 0.5 } }, 8, look.hat) end
  if look.sword then
    -- (held up at the right hand; in a stroke, swept from right to left)
    local hx, hy, hz, tx, ty, tz = 0.4, 0.72, rz + 0.1, 0.55, 1.25, rz + 0.95
    if swing > 0 then
      local a = (1 - swing) * math.pi
      hx, hy, hz = 0.2, 0.9, 0.3
      tx, ty, tz = 1.0 * cos(a), 0.95, 0.3 + 1.0 * sin(a)
    end
    local dx, dz = tz - hz, -(tx - hx)
    local len = math.max(0.01, sqrt(dx * dx + dz * dz))
    dx, dz = dx / len * 0.08, dz / len * 0.08
    local wy = swing > 0 and 0 or 0.08
    polygon({ at(F, hx - dx, hy - wy, hz - dz), at(F, hx + dx, hy + wy, hz + dz), at(F, tx, ty, tz) }, 0xE8E8F0, false)
    mball(F, hx, hy, hz, 0.07, 0xE0B030)
  end
end

-- Scenery. A tree ("round", "pine"), its trunk at x, z on the ground y;
-- a hero should not walk through it (its trunk is 0.3 * size wide).
function g3d.tree(x, y, z, size, kind)
  -- (also as it was first given: g3d.tree(x, z [, size, kind]))
  if z == nil or type(size) == "string" then x, y, z, size, kind = x, 0, y, z, size end
  size = size or 1
  mark("tree", x, z, size)
  if away(x, y + 1.6 * size, z, 1.8 * size) then return end
  local F = place(x, y, z, seed(x, z), size)
  if kind == "pine" then
    lathe(F, 0, 0, 0, { { 0.17, 0 }, { 0.15, 0.8 } }, 5, 0x6A4428)
    lathe(F, 0, 0.6, 0, { { 1.0, 0 }, { 0, 1.3 } }, 8, 0x24603A)
    lathe(F, 0, 1.25, 0, { { 0.78, 0 }, { 0, 1.1 } }, 8, 0x2C7444)
    lathe(F, 0, 1.85, 0, { { 0.55, 0 }, { 0, 0.9 } }, 8, 0x36884E)
  else
    lathe(F, 0, 0, 0, { { 0.2, 0 }, { 0.15, 1.3 } }, 5, 0x7A5030)
    lathe(F, 0, 1.05, 0, { { 0, 0 }, { 0.95, 0.45 }, { 0.9, 1.15 }, { 0, 1.65 } }, 7, { 0x25652C, 0x2E7A34, 0x3A9040 })
  end
end

-- A rock: w wide, h high (its top is flat: a hero may stand on it).
function g3d.rock(x, y, z, w, h, color)
  w, h, color = w or 1.5, h or 1, color or 0x8A8478
  mark("wall", x, z, w, w, color)
  if away(x, y + h / 2, z, w + h) then return end
  lathe(place(x, y, z, seed(x, z)), 0, 0, 0, { { w * 0.52, 0 }, { w * 0.58, h * 0.45 }, { w * 0.42, h } }, 7,
    { tint(color, 0.8), color })
end

-- (a wall's side of bricks: from corner o, `len` along u, h high, its
-- outside n; far away it is drawn plain)
local function brick_side(o, u, n, len, h, color, c)
  local rows = math.max(1, floor(h / 0.4 + 0.5))
  local bh = h / rows
  local segs = math.max(1, math.ceil(len / 4))
  local sl = len / segs
  local nb = math.max(1, floor(sl / 0.8 + 0.5))
  local bw = sl / nb
  local function pt(s, yy, out)
    return { o[1] + u[1] * s + n[1] * out, o[2] + yy, o[3] + u[3] * s + n[3] * out }
  end
  local mortar, g = tint(color, 0.55), 0.05
  for sg = 0, segs - 1 do
    local s0 = sg * sl
    local face = { pt(s0, 0, 0), pt(s0 + sl, 0, 0), pt(s0 + sl, h, 0), pt(s0, h, 0) }
    local m = pt(s0 + sl / 2, h / 2, 0)
    local _, _, d = view(m[1], m[2], m[3])
    if d > 16 then
      side(face, color, c)
    else
      local depth = side(face, mortar, c)
      if depth then
        for r = 0, rows - 1 do
          local y0, y1 = r * bh + g / 2, (r + 1) * bh - g / 2
          local off = (r % 2) * bw / 2
          for b = 0, nb do
            local a0 = math.max(0, b * bw - off) + g / 2
            local a1 = math.min(sl, (b + 1) * bw - off) - g / 2
            if a1 - a0 > g then
              local k = 0.9 + ((b * 7 + r * 13 + sg * 5) % 5) * 0.05
              side({ pt(s0 + a0, y0, 0.005), pt(s0 + a1, y0, 0.005), pt(s0 + a1, y1, 0.005), pt(s0 + a0, y1, 0.005) },
                tint(color, k), c, depth - 0.001)
            end
          end
        end
      end
    end
  end
end

-- A wall of bricks or stones, as g3d.box (x, z the middle of its foot, y
-- its bottom; w wide, h high, d deep): red bricks, grey castle stones.
function g3d.bricks(x, y, z, w, h, d, color)
  color = color or 0xB05A40
  mark("wall", x, z, w, d, color)
  if away(x, y + h / 2, z, (w + h + d) / 2) then return end
  local x0, x1, z0, z1 = x - w / 2, x + w / 2, z - d / 2, z + d / 2
  local c = { x, y + h / 2, z }
  brick_side({ x0, y, z0 }, { 1, 0, 0 }, { 0, 0, -1 }, w, h, color, c)
  brick_side({ x1, y, z1 }, { -1, 0, 0 }, { 0, 0, 1 }, w, h, color, c)
  brick_side({ x0, y, z1 }, { 0, 0, -1 }, { -1, 0, 0 }, d, h, color, c)
  brick_side({ x1, y, z0 }, { 0, 0, 1 }, { 1, 0, 0 }, d, h, color, c)
  side({ { x0, y + h, z0 }, { x1, y + h, z0 }, { x1, y + h, z1 }, { x0, y + h, z1 } }, tint(color, 1.1), c)
end

-- A house, w wide and d deep, its door on the side it faces (yaw), with
-- windows, a wall color and a roof color.
function g3d.house(x, y, z, w, d, yaw, wall, roof)
  w, d, wall, roof = w or 4, d or 4, wall or 0xE8DCC0, roof or 0xB04030
  mark("wall", x, z, w, d, roof)
  if away(x, y + 1.7, z, (w + d) / 2 + 2) then return end
  local F = place(x, y, z, yaw)
  local x0, x1, z0, z1, H = -w / 2, w / 2, -d / 2, d / 2, 2.2
  local c = at(F, 0, H / 2, 0)
  local front = side({ at(F, x0, 0, z1), at(F, x1, 0, z1), at(F, x1, H, z1), at(F, x0, H, z1) }, wall, c)
  local right = side({ at(F, x1, 0, z0), at(F, x1, 0, z1), at(F, x1, H, z1), at(F, x1, H, z0) }, wall, c)
  local left = side({ at(F, x0, 0, z0), at(F, x0, 0, z1), at(F, x0, H, z1), at(F, x0, H, z0) }, wall, c)
  side({ at(F, x0, 0, z0), at(F, x1, 0, z0), at(F, x1, H, z0), at(F, x0, H, z0) }, wall, c)
  local function on(depth, pts, color) if depth then side(pts, color, c, depth - 0.001) end end
  -- the door, and a window on each side of it and on the sides
  local f = z1 + 0.01
  on(front, { at(F, -0.4, 0, f), at(F, 0.4, 0, f), at(F, 0.4, 1.5, f), at(F, -0.4, 1.5, f) }, 0x6A4022)
  if w >= 3 then
    for _, wx in ipairs({ -w / 4 - 0.3, w / 4 + 0.3 }) do
      on(front, { at(F, wx - 0.35, 0.9, f), at(F, wx + 0.35, 0.9, f), at(F, wx + 0.35, 1.6, f), at(F, wx - 0.35, 1.6, f) }, 0x80B8E0)
    end
  end
  on(right, { at(F, x1 + 0.01, 0.9, -0.35), at(F, x1 + 0.01, 0.9, 0.35), at(F, x1 + 0.01, 1.6, 0.35), at(F, x1 + 0.01, 1.6, -0.35) }, 0x80B8E0)
  on(left, { at(F, x0 - 0.01, 0.9, -0.35), at(F, x0 - 0.01, 0.9, 0.35), at(F, x0 - 0.01, 1.6, 0.35), at(F, x0 - 0.01, 1.6, -0.35) }, 0x80B8E0)
  -- the roof: two slopes from the front and back to a ridge, over the eaves
  local e, top = 0.3, H + math.min(w, d) * 0.4
  local rc = at(F, 0, H + 0.3, 0)
  local a, b = at(F, x0 - e, H - 0.1, z1 + e), at(F, x1 + e, H - 0.1, z1 + e)
  local a2, b2 = at(F, x0 - e, H - 0.1, z0 - e), at(F, x1 + e, H - 0.1, z0 - e)
  local r0, r1 = at(F, x0 - e, top, 0), at(F, x1 + e, top, 0)
  side({ a, b, r1, r0 }, roof, rc)
  side({ a2, b2, r1, r0 }, roof, rc)
  side({ a, a2, r0 }, tint(roof, 0.8), rc)
  side({ b, b2, r1 }, tint(roof, 0.8), rc)
end

-- A flag on a pole: a goal, a place reached (y the ground under it).
function g3d.flag(x, y, z, color)
  mark("goal", x, z, color or 0xE03030)
  if away(x, y + 1.5, z, 2) then return end
  g3d.cylinder(x, y, z, 0.06, 3, 0xD0D0D0, 6)
  g3d.ball(x, y + 3.05, z, 0.1, 0xFFD030)
  local wave = sin(frame / 6) * 0.15
  polygon({ { x, y + 2.95, z }, { x, y + 2.3, z }, { x + 1.0, y + 2.6 + wave * 0.4, z + wave } }, color or 0xE03030, false)
end

-- A tank: `yaw` the way it drives, `turret` the way its gun points (yaw
-- when left out). The player's own, where the camera's hero stands, or an
-- enemy: give them colors far apart. Its gun ends 1.2 * size ahead of its
-- middle, 0.75 * size high: a shot starts there.
function g3d.tank(x, y, z, yaw, color, size, turret)
  size, color, yaw = size or 1, color or 0x3A78C8, yaw or 0
  creature(x, z, turret or yaw)
  if away(x, y + 0.5 * size, z, 1.5 * size) then return end
  local F, G = place(x, y, z, yaw, size), place(x, y, z, turret or yaw, size)
  g3d.shadow(x, y, z, 0.75 * size)
  for _, s in ipairs({ -1, 1 }) do
    mbox(F, s * 0.45, 0, 0, 0.26, 0.36, 1.35, 0x30302C)
    mbox(F, s * 0.45, 0.36, 0, 0.3, 0.06, 1.4, tint(color, 0.7))
  end
  mbox(F, 0, 0.16, 0, 0.66, 0.36, 1.2, color)
  lathe(G, 0, 0.5, -0.05, { { 0.38, 0 }, { 0.36, 0.22 }, { 0.26, 0.34 } }, 8, tint(color, 1.2))
  mbox(G, 0, 0.66, 0.7, 0.13, 0.13, 0.95, tint(color, 0.75))
  mbox(G, 0, 0.64, 1.15, 0.19, 0.17, 0.14, 0x30302C)
end

-- A shot that flies at x, y, z towards yaw: bright, with a tail. `enemy`
-- true: red, and on the map.
function g3d.shot(x, y, z, yaw, enemy, color)
  color = color or (enemy and 0xFF5030 or 0xFFF080)
  if enemy then mark("shot", x, z) end
  local dx, dz = g3d.forward(yaw or 0, 0.22)
  for i = 0, 2 do g3d.ball(x - dx * i, y, z - dz * i, 0.15 - i * 0.04, color, true) end
end

-- A level from rows of letters, seen from above, the first row the
-- farthest (+z), the middle of it at 0, 0; each letter a square of `cell`
-- (2) units. "#" a stone wall, "B" a wall of bricks that a shot breaks,
-- "T" a tree, "R" a rock, "W" water (no way through, but shots pass);
-- any other letter is open ground that the app reads with level.all.
--   level.draw()               draws it all
--   level.blocked(x, z, r)     whether a body of radius r does not fit there
--   level.all("E")             a list of { x =, z = }: where the letter is
--   level.hit(x, z)            a shot there: the letter it struck, or nil;
--                              bricks are gone after it
--   level.sees(x, z, x2, z2)   nothing that stops a shot lies between
--   level.at(x, z), level.set(x, z, letter)
function g3d.level(rows, cell)
  cell = cell or 2
  local L, grid, wide, deep, runs = {}, {}, 0, #rows, nil
  for j, row in ipairs(rows) do
    grid[j] = {}
    for i = 1, #row do grid[j][i] = row:sub(i, i) end
    wide = math.max(wide, #row)
  end
  local function middle(i, j) return (i - (wide + 1) / 2) * cell, ((deep + 1) / 2 - j) * cell end
  local function square(x, z) return floor(x / cell + (wide + 1) / 2 + 0.5), floor((deep + 1) / 2 - z / cell + 0.5) end
  local function letter(i, j)
    if j < 1 or j > deep or i < 1 or i > wide then return "#" end
    return grid[j][i] or "."
  end
  local stops = { ["#"] = true, B = true, T = true, R = true, W = true }
  L.cell, L.w, L.d = cell, wide * cell, deep * cell
  function L.at(x, z) return letter(square(x, z)) end
  function L.set(x, z, c)
    local i, j = square(x, z)
    if grid[j] and i >= 1 and i <= wide then grid[j][i], runs = c, nil end
  end
  function L.blocked(x, z, r)
    r = r or 0.4
    local i0, j1 = square(x - r, z - r)
    local i1, j0 = square(x + r, z + r)
    for j = j0, j1 do
      for i = i0, i1 do if stops[letter(i, j)] then return true end end
    end
    return false
  end
  function L.all(c)
    local found = {}
    for j = 1, deep do
      for i = 1, wide do
        if grid[j][i] == c then
          local x, z = middle(i, j)
          found[#found + 1] = { x = x, z = z }
        end
      end
    end
    return found
  end
  function L.hit(x, z)
    local c = L.at(x, z)
    if not stops[c] or c == "W" then return nil end
    if c == "B" then L.set(x, z, ".") end
    return c
  end
  function L.sees(x, z, x2, z2)
    local n = math.ceil(math.max(math.abs(x2 - x), math.abs(z2 - z)) / cell * 4)
    for k = 1, n do
      local c = L.at(x + (x2 - x) * k / n, z + (z2 - z) * k / n)
      if stops[c] and c ~= "W" then return false end
    end
    return true
  end
  function L.draw()
    -- (squares of one kind side by side are one long thing)
    if not runs then
      runs = {}
      for j = 1, deep do
        local i = 1
        while i <= wide do
          local c, n = grid[j][i], 1
          if c == "#" or c == "B" or c == "W" then
            while grid[j][i + n] == c do n = n + 1 end
          end
          if stops[c] then
            local x, z = middle(i + (n - 1) / 2, j)
            runs[#runs + 1] = { c = c, x = x, z = z, w = n * cell }
          end
          i = i + n
        end
      end
    end
    for _, r in ipairs(runs) do
      if r.c == "#" then g3d.bricks(r.x, 0, r.z, r.w, cell * 0.9, cell, 0x8C909A)
      elseif r.c == "B" then g3d.bricks(r.x, 0, r.z, r.w, cell * 0.7, cell, 0xB8603C)
      elseif r.c == "T" then g3d.tree(r.x, 0, r.z, cell / 2)
      elseif r.c == "R" then g3d.rock(r.x, 0, r.z, cell * 0.9, cell * 0.5)
      else
        mark("wall", r.x, r.z, r.w, cell, 0x3070C0)
        g3d.floor(r.x, 0.01, r.z, r.w, cell, 0x3A80D0)
      end
    end
  end
  return L
end

-- Puts something the app draws by itself (from boxes and balls) on the
-- map: kind "enemy", "item" or "goal".
function g3d.mark(kind, x, z, color)
  if kind == "enemy" then mark("enemy", x, z, true) else mark(kind, x, z, color or 0xFFE040) end
end

-- The player was hit by what is at x, z: the edge of the view on that
-- side flashes red (the bottom: from behind).
function g3d.hit(x, z)
  blows[#blows + 1] = { x = x, z = z, t = frame }
end

-- The map, seen from above, turned so that up is the way the camera
-- looks: the player in the middle (a white arrow), what stands in the way,
-- enemies red (dark: asleep), things to take in their own color, the goal
-- of g3d.guide a ring, at the edge while it is farther away. All of it is
-- what the g3d models drew; nothing has to be given. Enemies that are
-- near and out of view have a red arrow at the edge of the view, too.
-- x, y, size: its place (the view's right top), range: how far it shows.
function g3d.map(x, y, size, range)
  local ax, ay, w, h = area()
  size = floor(size or math.max(90, math.min(150, math.min(w, h) * 0.25)))
  x, y, range = floor(x or ax + w - size - 10), floor(y or ay + 44), range or 20
  later[#later + 1] = function()
    local list = #marks > 0 and marks or last_marks
    local mx, my, k = x + size / 2, y + size / 2, size / 2 / range
    local c, s = cos(cam.yaw), sin(cam.yaw)
    local function at_map(wx, wz)
      local dx, dz = wx - me.x, wz - me.z
      return mx + (dx * c - dz * s) * k, my - (dx * s + dz * c) * k
    end
    local function shape(xs, ys, color)
      xs, ys = inside(xs, ys, x, y, size, size)
      if not xs then return end
      for i = 2, #xs - 1 do tri(color, xs[1], ys[1], xs[i], ys[i], xs[i + 1], ys[i + 1]) end
    end
    local function dot(px, py, r, color)
      px, py = floor(px), floor(py)
      if px - r < x or py - r < y or px + r >= x + size or py + r >= y + size then return false end
      gfx.rect(px - r, py - r, 2 * r + 1, 2 * r + 1, color)
      return true
    end
    gfx.rect(x, y, size, size, 0x18241C)
    -- (what the camera sees lies between the two sides of this fan)
    local half = math.rad(cam.fov) / 2
    local fx = math.min(size / 2, size / 2 * tan(half))
    shape({ mx, mx - fx, mx + fx }, { my, my - fx / tan(half), my - fx / tan(half) }, 0x2C4034)
    for _, m in ipairs(list) do
      if m.kind == "wall" then
        local xs, ys, a, b = {}, {}, m.a / 2, m.b / 2
        for i, q in ipairs({ { -a, -b }, { a, -b }, { a, b }, { -a, b } }) do xs[i], ys[i] = at_map(m.x + q[1], m.z + q[2]) end
        shape(xs, ys, m.c or 0x909090)
      elseif m.kind == "tree" then
        local px, py = at_map(m.x, m.z)
        dot(px, py, 2, 0x4CA050)
      end
    end
    for _, m in ipairs(list) do
      local px, py = at_map(m.x, m.z)
      if m.kind == "item" then dot(px, py, 2, m.a)
      elseif m.kind == "person" then dot(px, py, 2, 0xFFFFFF)
      elseif m.kind == "shot" then dot(px, py, 1, 0xFF9060)
      elseif m.kind == "goal" then
        px = math.max(x + 6, math.min(x + size - 7, px))
        py = math.max(y + 6, math.min(y + size - 7, py))
        if frame % 30 < 22 then gfx.circle(floor(px), floor(py), 5, m.a) gfx.circle(floor(px), floor(py), 4, m.a) end
      end
    end
    local threats = {}
    for _, m in ipairs(list) do
      if m.kind == "enemy" then
        local px, py = at_map(m.x, m.z)
        if dot(px, py, 4, 0x000000) then dot(px, py, 3, m.a and 0xFF3030 or 0x904040) end
        local d = (m.x - me.x) ^ 2 + (m.z - me.z) ^ 2
        local sx = g3d.project(m.x, 0.8, m.z)
        if m.a and d < (range * 0.7) ^ 2 and not (sx and sx > ax and sx < ax + w) then
          threats[#threats + 1] = { x = m.x, z = m.z, d = d }
        end
      end
    end
    local a = me.yaw - cam.yaw
    local dx, dy = sin(a), -cos(a)
    tri(0x000000, mx + dx * 10, my + dy * 10, mx - dx * 7 - dy * 8, my - dy * 7 + dx * 8, mx - dx * 7 + dy * 8, my - dy * 7 - dx * 8)
    tri(0xFFFFFF, mx + dx * 7, my + dy * 7, mx - dx * 5 - dy * 5, my - dy * 5 + dx * 5, mx - dx * 5 + dy * 5, my - dy * 5 - dx * 5)
    gfx.box(x, y, size, size, #threats > 0 and 0xFF4040 or 0xC8D8D0)
    table.sort(threats, function(p, q) return p.d < q.d end)
    for i = 1, math.min(3, #threats) do edge_arrow(threats[i].x, 0.8, threats[i].z, 0xFF3030, 0.8, true) end
  end
end

-- (the edges of the view that flash after a blow)
local function show_blows()
  for i = #blows, 1, -1 do
    local b = blows[i]
    if frame - b.t > 30 then table.remove(blows, i)
    elseif (frame - b.t) % 10 < 7 then
      local ax, ay, w, h = area()
      local vx = (b.x - me.x) * cy - (b.z - me.z) * sy
      local vz = (b.x - me.x) * sy + (b.z - me.z) * cy
      later[#later + 1] = function()
        local t = 10
        if math.abs(vx) > math.abs(vz) then gfx.rect(floor(vx > 0 and ax + w - t or ax), ay, t, h, 0xE03030)
        else gfx.rect(ax, floor(vz > 0 and ay or ay + h - t), w, t, 0xE03030) end
      end
    end
  end
end

-- The sky above the horizon and the ground below it, over the whole
-- canvas: drawn first, behind all else.
function g3d.sky(sky, ground)
  local ax, ay, w, h = area()
  local horizon = math.max(0, math.min(h, math.floor(h / 2 + focal * tan(cam.pitch))))
  if horizon > 0 then gfx.rect(ax, ay, w, horizon, sky or 0x87CEEB) end
  if horizon < h then gfx.rect(ax, ay + horizon, w, h - horizon, ground or 0x4A7A3A) end
end

-- Draws what was given since the last g3d.draw.
function g3d.draw()
  -- (tried out of sight: is anything drawn where the camera behind a
  -- character looks, as far away as the character is?)
  if view3d and #shown > 0 and (eyes or hero) then
    if hero then
      local hx, hy = g3d.project(hero[1], hero[2] + 0.8, hero[3])
      local _, _, d = view(hero[1], hero[2] + 0.8, hero[3])
      local seen = false
      for _, s in ipairs(shown) do
        if hx and math.abs(s.depth - d) < 2 then
          if hx >= s.x0 and hx <= s.x1 and hy >= s.y0 and hy <= s.y1 then seen = true break end
        end
      end
      view3d(seen and "seen" or "unseen")
    else
      view3d("eyes")
    end
    eyes = false
  end
  show_blows()
  if #shown == 0 then return end
  local ax, ay, w, h = area()
  local cw, ch = gfx.size()
  -- (the light as the camera sees it, and the character it follows)
  local lx, lz = LX * cy - LZ * sy, LX * sy + LZ * cy
  local hx, hy, unit
  if hero then hx, hy, unit = g3d.project(hero[1], hero[2] + 0.9, hero[3]) end
  if hx then
    world_begin(ax, ay, w, h, cw, ch, lx, LY * cp - lz * sp, LY * sp + lz * cp, hx, hy, unit * 1.6, focal / unit)
  else
    world_begin(ax, ay, w, h, cw, ch, lx, LY * cp - lz * sp, LY * sp + lz * cp)
  end
  for _, s in ipairs(shown) do
    if s.side then world_side(table.unpack(s.side)) else world_ball(table.unpack(s.ball)) end
  end
  shown = {}
end

-- (the next frame's map starts empty)
function g3d.frame_over()
  if #marks > 0 then last_marks, marks = marks, {} end
end
