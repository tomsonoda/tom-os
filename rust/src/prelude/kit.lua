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
local flip = gfx.flip
local frame = 0
function gfx.flip(...)
  for i = 1, #later do later[i]() end
  later = {}
  last_boxes, boxes = boxes, {}
  frame = frame + 1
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

-- (When a program is tried out of sight, the taps are told where the
-- buttons are, so that each one is pressed.)
local target = gfx.__target
gfx.__target = nil

local function label(x, y, w, h, text, color, scale)
  text = tostring(text or "")
  scale = scale or 1
  local tw = 0
  for _, c in utf8.codes(text) do tw = tw + (c < 128 and 8 or 16) * scale end
  gfx.text(x + (w - tw) // 2, y + (h - 16 * scale) // 2, text, color or 0xFFFFFF, scale)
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
  if target then target(x + w // 2, y + h // 2) end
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
  return ui.button(x + 24, y + h - 64, w - 48, 48, button or "OK", 0x0E9F8E) and not new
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
  local left = ui.held(4, y + 8, bw - 8, h - 16, "<")
  local right = ui.held(bw + 4, y + 8, bw - 8, h - 16, ">")
  local jump = ui.held(2 * bw + 4, y + 8, W - 2 * bw - 8, h - 16, "JUMP", 0x8A3A3A)
  -- (a keyboard, where there is one, does the same)
  left = left or gfx.key("left")
  right = right or gfx.key("right")
  jump = jump or gfx.key("space") or gfx.key("up")
  if left then pad.dir = -1 elseif right then pad.dir = 1 elseif not jump then pad.dir = 0 end
  local out = { left = left or (jump and pad.dir < 0), right = right or (jump and pad.dir > 0), jump = jump, jumped = jump and not pad.was }
  pad.was = jump
  return out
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
  return o.on_ground
end
