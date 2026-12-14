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
local target, ui_drawing = gfx.__target, gfx.__ui
gfx.__target, gfx.__ui = nil, nil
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

-- 3D: a world of boxes, triangles and balls seen through a camera, drawn
-- as filled triangles, the far ones first, lit from above. y is up; the
-- camera looks along +z when its yaw is 0; a larger yaw turns it to the
-- right (towards +x), a larger pitch up. Angles are in radians, as for
-- math.sin. Each frame: g3d.camera, then what is to be seen, then
-- g3d.draw (gfx.flip draws what is left), then the 2D parts on top.
-- g3d.view(x, y, w, h) keeps the world inside a part of the canvas (the
-- part above the buttons); all of it unless told.
g3d = {}
local sin, cos, sqrt, tan = math.sin, math.cos, math.sqrt, math.tan
local NEAR = 0.05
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

function g3d.camera(x, y, z, yaw, pitch, fov)
  cam.x, cam.y, cam.z = x or 0, y or 0, z or 0
  cam.yaw, cam.pitch, cam.fov = yaw or 0, pitch or 0, fov or 70
  cy, sy, cp, sp = cos(cam.yaw), sin(cam.yaw), cos(cam.pitch), sin(cam.pitch)
  local _, _, w = area()
  focal = (w / 2) / tan(math.rad(cam.fov) / 2)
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
  if vz < NEAR then return nil end
  local ax, ay, w, h = area()
  return ax + w / 2 + vx / vz * focal, ay + h / 2 - vy / vz * focal, focal / vz
end

-- A polygon on the screen (xs, ys) cut to the part the world is seen in.
local function inside_area(xs, ys)
  local ax, ay, w, h = area()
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
-- corners go counter-clockwise seen from there).
local function polygon(pts, color, solid)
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
    local pin, qin = p[3] >= NEAR, q[3] >= NEAR
    if pin then cut[#cut + 1] = p end
    if pin ~= qin then
      local t = (NEAR - p[3]) / (q[3] - p[3])
      cut[#cut + 1] = { p[1] + (q[1] - p[1]) * t, p[2] + (q[2] - p[2]) * t, NEAR }
    end
  end
  if #cut < 3 then return end
  local ax, ay, w, h = area()
  local sx, sy2, depth = {}, {}, 0
  for i = 1, #cut do
    local p = cut[i]
    sx[i] = ax + w / 2 + p[1] / p[3] * focal
    sy2[i] = ay + h / 2 - p[2] / p[3] * focal
    depth = depth + p[3]
  end
  depth = depth / #cut
  sx, sy2 = inside_area(sx, sy2)
  if not sx then return end
  shown[#shown + 1] = { depth = depth, x = sx, y = sy2, color = shade(color, k, depth) }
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
-- (y), d deep (z). A wall, a house, a car, a crate.
function g3d.box(x, y, z, w, h, d, color)
  color = color or 0xC0C0C0
  local x0, x1, y0, y1, z0, z1 = x - w / 2, x + w / 2, y, y + h, z - d / 2, z + d / 2
  polygon({ { x0, y0, z0 }, { x0, y1, z0 }, { x1, y1, z0 }, { x1, y0, z0 } }, color, true) -- front (-z)
  polygon({ { x1, y0, z1 }, { x1, y1, z1 }, { x0, y1, z1 }, { x0, y0, z1 } }, color, true) -- back (+z)
  polygon({ { x0, y0, z1 }, { x0, y1, z1 }, { x0, y1, z0 }, { x0, y0, z0 } }, color, true) -- left (-x)
  polygon({ { x1, y0, z0 }, { x1, y1, z0 }, { x1, y1, z1 }, { x1, y0, z1 } }, color, true) -- right (+x)
  polygon({ { x0, y1, z0 }, { x0, y1, z1 }, { x1, y1, z1 }, { x1, y1, z0 } }, color, true) -- top
  polygon({ { x0, y0, z0 }, { x1, y0, z0 }, { x1, y0, z1 }, { x0, y0, z1 } }, color, true) -- bottom
end

-- A ball (a coin, an enemy, a planet): x, y, z its middle.
function g3d.ball(x, y, z, r, color)
  local px, py, scale = g3d.project(x, y, z)
  if not px then return end
  local _, _, depth = view(x, y, z)
  -- (a circle of 16 sides, cut to the view like the rest)
  local rr, xs, ys = math.max(1, r * scale), {}, {}
  for i = 1, 16 do
    local a = i * math.pi / 8
    xs[i], ys[i] = px + cos(a) * rr, py + sin(a) * rr
  end
  xs, ys = inside_area(xs, ys)
  if not xs then return end
  shown[#shown + 1] = { depth = depth, x = xs, y = ys, color = shade(color or 0xFFFFFF, 1, depth) }
end

-- The sky above the horizon and the ground below it, over the whole
-- canvas: drawn first, behind all else.
function g3d.sky(sky, ground)
  local ax, ay, w, h = area()
  local horizon = math.max(0, math.min(h, math.floor(h / 2 + focal * tan(cam.pitch))))
  if horizon > 0 then gfx.rect(ax, ay, w, horizon, sky or 0x87CEEB) end
  if horizon < h then gfx.rect(ax, ay + horizon, w, h - horizon, ground or 0x4A7A3A) end
end

-- Draws what was given since the last g3d.draw, the far things first.
function g3d.draw()
  table.sort(shown, function(a, b) return a.depth > b.depth end)
  for _, s in ipairs(shown) do
    local x, y = s.x, s.y
    for i = 2, #x - 1 do
      gfx.tri(x[1], y[1], x[i], y[i], x[i + 1], y[i + 1], s.color)
    end
  end
  shown = {}
end
