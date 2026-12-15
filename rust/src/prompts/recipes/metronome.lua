-- A metronome: a click on every beat, the first beat of a bar higher.
-- The next beat is due at a time kept in milliseconds (not counted in
-- frames), so the tempo is exact; TAP sets the tempo from two taps.
local W, H = gfx.mode("Metronome")
local bpm, beats, on = 100, 4, false
local next_at, beat = 0, 0
local taps = {}

while true do
  local now = tomos.time_ms()
  if on and now >= next_at then
    beat = beat % beats + 1
    sound.tone(beat == 1 and 1760 or 880, 40, "square", beat == 1 and 0.5 or 0.3)
    -- from when it was due, not from now: late frames do not slow it down
    next_at = math.max(next_at, now - 100) + 60000 / bpm
  end

  gfx.clear(0x1A1A22)
  ui.label(0, 50, W, 60, tostring(bpm), 0xFFFFFF, 4)
  ui.label(0, 120, W, 20, "beats per minute", 0x9090A0)
  -- the beats of the bar, the current one lit
  local size = (W - 40) // beats
  for i = 1, beats do
    local lit = on and i == beat and now - (next_at - 60000 / bpm) < 150
    gfx.circle(20 + (i - 1) * size + size // 2, 200, math.min(24, size // 2 - 4), lit and (i == 1 and 0xFF8040 or 0x40C0FF) or 0x404050, true)
  end
  local y = 260
  if ui.button(16, y, 70, 56, "-5") then bpm = math.max(30, bpm - 5) end
  if ui.button(92, y, 70, 56, "-1") then bpm = math.max(30, bpm - 1) end
  if ui.button(W - 162, y, 70, 56, "+1") then bpm = math.min(250, bpm + 1) end
  if ui.button(W - 86, y, 70, 56, "+5") then bpm = math.min(250, bpm + 5) end
  for i, b in ipairs({ 2, 3, 4, 6 }) do
    if ui.button(16 + (i - 1) * ((W - 32) // 4), y + 72, (W - 32) // 4 - 6, 48, b .. "/4", b == beats and 0x406090 or 0x303040) then beats, beat = b, 0 end
  end
  if ui.button(16, y + 136, W - 32, 56, "TAP") then
    -- the tempo from the time between this tap and the last one
    if #taps > 0 and now - taps[#taps] > 2000 then taps = {} end -- a new count
    taps[#taps + 1] = now
    if #taps > 4 then table.remove(taps, 1) end
    if #taps >= 2 then
      bpm = math.max(30, math.min(250, math.floor(60000 * (#taps - 1) / (taps[#taps] - taps[1]) + 0.5)))
    end
  end
  if ui.button(16, H - 90, W - 32, 70, on and "STOP" or "START", on and 0x804040 or 0x2E7050) then
    on, beat, next_at = not on, 0, now
  end
  gfx.flip()
end
