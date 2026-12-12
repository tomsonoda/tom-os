-- A piano: the phone held sideways, as many keys as fit at a size a finger
-- can press, chords with several fingers, < > moves the keys an octave.
local W, H = gfx.landscape("Piano")

local WHITE = 17                    -- white keys across the screen
local KW = W // WHITE               -- the width of a white key
local TOP = 44                      -- the band above the keys
local KH = H - TOP                  -- the height of a white key
local BH = KH * 6 // 10             -- black keys are shorter...
local BW = KW * 6 // 10             -- ...and narrower
-- the seven white keys of an octave, in semitones above its C; black
-- keys sit after C, D, F, G and A
local STEPS = { 0, 2, 4, 5, 7, 9, 11 }
local NAMES = { "C", "D", "E", "F", "G", "A", "B" }
local HAS_BLACK = { true, true, false, true, true, true, false }

-- the MIDI number of the leftmost key: C4 (a phone's small speaker hardly
-- plays notes below it)
local low = 60
local down = {}                     -- MIDI number -> true while a finger is on it

-- the keys on the screen: rectangles with their MIDI number, black ones first
-- (they lie over the white ones, so a finger on one is on it, not below)
local function keys()
  local white, black = {}, {}
  for i = 0, WHITE - 1 do
    local octave, n = i // 7, i % 7 + 1
    local midi = low + octave * 12 + STEPS[n]
    white[#white + 1] = { x = i * KW, y = TOP, w = KW, h = KH, midi = midi, name = NAMES[n] .. (midi // 12 - 1) }
    if HAS_BLACK[n] and i < WHITE - 1 then
      black[#black + 1] = { x = (i + 1) * KW - BW // 2, y = TOP, w = BW, h = BH, midi = midi + 1, black = true }
    end
  end
  return white, black
end

local function key_at(white, black, x, y)
  for _, k in ipairs(black) do
    if x >= k.x and x < k.x + k.w and y >= k.y and y < k.y + k.h then return k end
  end
  for _, k in ipairs(white) do
    if x >= k.x and x < k.x + k.w and y >= k.y and y < k.y + k.h then return k end
  end
end

while true do
  local white, black = keys()
  -- which keys the fingers are on now; a key that was not down before
  -- starts its note (sound.freq gives the exact pitch of a MIDI number)
  local now = {}
  for _, f in ipairs(gfx.touches()) do
    local k = key_at(white, black, f.x, f.y)
    if k then
      now[k.midi] = true
      if not down[k.midi] then sound.tone(sound.freq(k.midi), 1500, "piano", 0.6) end
    end
  end
  down = now

  gfx.clear(0x202020)
  for _, k in ipairs(white) do
    gfx.rect(k.x + 1, k.y, k.w - 2, k.h - 2, down[k.midi] and 0xA0C8FF or 0xF4F4F0)
    if k.name:sub(1, 1) == "C" then gfx.text(k.x + KW // 2 - 8, H - 24, k.name, 0x606060) end
  end
  for _, k in ipairs(black) do
    gfx.rect(k.x, k.y, k.w, k.h, down[k.midi] and 0x4070C0 or 0x101010)
  end
  -- the band above: move the keys an octave down or up
  if ui.button(4, 4, 80, 36, "<") and low > 24 then low = low - 12 end
  if ui.button(W - 84, 4, 80, 36, ">") and low < 84 then low = low + 12 end
  ui.label(90, 4, W - 180, 36, "C" .. (low // 12 - 1) .. " - " .. white[#white].name, 0xFFFFFF)
  gfx.flip()
end
