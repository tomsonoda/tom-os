-- A meditation timer: a circle that grows while you breathe in, stays
-- while you hold, and shrinks while you breathe out, for as many minutes
-- as chosen; a bell at the start and at the end. Times come from
-- tomos.time_ms, so the rhythm stays right even if frames are late.
local W, H = gfx.mode("Meditate")
-- breathing patterns: seconds in, hold, out, hold
local PATTERNS = {
  { name = "4-4-6", 4, 4, 6, 0 },
  { name = "4-7-8", 4, 7, 8, 0 },
  { name = "box 4", 4, 4, 4, 4 },
}
local WORDS = { "Breathe in", "Hold", "Breathe out", "Hold" }
local MINUTES = { 3, 5, 10, 20 }

local pattern, minutes = PATTERNS[1], 5
local started, ends = nil, 0
local last_phase

local function bell()
  -- a bell: a low note and two higher ones, all fading
  sound.tone(sound.freq("G4"), 4000, "piano", 0.5)
  sound.tone(sound.freq("D5"), 4000, "piano", 0.3)
  sound.tone(sound.freq("B5"), 3000, "sine", 0.15)
end

-- where in the breath we are: the phase (1..4) and how far through it (0..1)
local function breath(ms)
  local total = 0
  for i = 1, 4 do total = total + pattern[i] end
  local t = (ms / 1000) % total
  for i = 1, 4 do
    if t < pattern[i] then return i, t / pattern[i] end
    t = t - pattern[i]
  end
  return 4, 1
end

while true do
  local now = tomos.time_ms()
  gfx.clear(0x101820)
  local cx, cy = W // 2, H // 2 - 80
  local small, big = 50, math.min(W // 2 - 20, 150)
  if started then
    local phase, f = breath(now - started)
    if phase ~= last_phase and pattern[phase] > 0 then
      sound.tone(sound.freq(phase == 1 and "E5" or phase == 3 and "C5" or "D5"), 300, "sine", 0.1)
      last_phase = phase
    end
    -- the circle: in grows it, out shrinks it, a hold keeps it
    local size = phase == 1 and f or phase == 2 and 1 or phase == 3 and 1 - f or 0
    local eased = 0.5 - 0.5 * math.cos(size * math.pi)
    local r = math.floor(small + (big - small) * eased)
    gfx.circle(cx, cy, r + 6, 0x203848)
    gfx.circle(cx, cy, r, 0x4A90A8, true)
    ui.label(0, cy - 12, W, 24, WORDS[phase], 0xFFFFFF, 2)
    local left = math.max(0, ends - now) // 1000
    ui.label(0, cy + big + 30, W, 20, string.format("%d:%02d", left // 60, left % 60), 0x90A8B8, 2)
    if now >= ends then
      started = nil
      bell()
    end
    if ui.button(16, H - 80, W - 32, 60, "END", 0x604040) then started = nil end
  else
    gfx.circle(cx, cy, small, 0x4A90A8, true)
    ui.label(0, 40, W, 30, "Meditate", 0xFFFFFF, 2)
    local y = H - 260
    for i, p in ipairs(PATTERNS) do
      if ui.button(16 + (i - 1) * ((W - 32) // 3), y, (W - 32) // 3 - 6, 48, p.name, p == pattern and 0x40708A or 0x26384A) then pattern = p end
    end
    for i, m in ipairs(MINUTES) do
      if ui.button(16 + (i - 1) * ((W - 32) // 4), y + 60, (W - 32) // 4 - 6, 48, m .. " min", m == minutes and 0x40708A or 0x26384A) then minutes = m end
    end
    if ui.button(16, H - 100, W - 32, 72, "BEGIN", 0x2E7050) then
      started, ends, last_phase = now, now + minutes * 60000, nil
      bell()
    end
  end
  gfx.flip()
end
