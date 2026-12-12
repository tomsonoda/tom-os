-- A rhythm game: notes come down four lanes towards a line; a tap in a
-- lane as a note crosses the line hits it. The song is a list of (beat,
-- lane, pitch); the notes are placed by the time of their beat, so they
-- reach the line on the beat. Several fingers may tap at once.
local W, H = gfx.mode("Rhythm")
local LANES = 4
local LW = W // LANES
local LINE = H - 180                -- where notes are to be hit
local BPM = 120
local MS = 60000 / BPM              -- one beat
local AHEAD = 1500                  -- a note is seen this long before its time
local SONG = { -- beat, lane, note
  { 1, 1, "C5" }, { 2, 2, "D5" }, { 3, 3, "E5" }, { 4, 4, "F5" }, { 5, 3, "E5" }, { 6, 2, "D5" }, { 7, 1, "C5" },
  { 9, 1, "E5" }, { 9, 4, "G5" }, { 10, 2, "F5" }, { 11, 3, "E5" }, { 11.5, 2, "D5" }, { 12, 1, "C5" },
  { 13, 4, "G5" }, { 14, 3, "A5" }, { 15, 4, "G5" }, { 15.5, 3, "F5" }, { 16, 2, "E5" }, { 17, 1, "C5" }, { 17, 4, "C6" },
}
local start, notes, score, combo, judged, state, was

local function reset()
  -- (was, the fingers already down, is kept: the one on PLAY AGAIN is no tap)
  start, score, combo, state, was = tomos.time_ms() + 1500, 0, 0, "play", was or {}
  notes = {}
  for i, n in ipairs(SONG) do notes[i] = { t = n[1] * MS, lane = n[2], pitch = n[3] } end
  judged = nil
end

reset()
while true do
  local now = tomos.time_ms() - start
  -- each lane is tapped when a finger comes down in it (held fingers do not tap again)
  local down = {}
  for _, f in ipairs(gfx.touches()) do
    if f.y > H // 3 then down[math.min(LANES, f.x // LW + 1)] = true end
  end
  if state == "play" then
    for lane = 1, LANES do
      if down[lane] and not was[lane] then
        -- the note of this lane nearest to now, if near enough
        local best, bi = math.huge, nil
        for i, n in ipairs(notes) do
          if n.lane == lane and not n.done and math.abs(n.t - now) < best then best, bi = math.abs(n.t - now), i end
        end
        if bi and best < 150 then
          local n = notes[bi]
          n.done = true
          judged = best < 60 and "PERFECT" or "GOOD"
          combo = combo + 1
          score = score + (best < 60 and 100 or 50) + combo * 2
          sound.note(n.pitch, 150, "triangle")
        else
          sound.tone(120, 30, "noise")
        end
      end
    end
    for _, n in ipairs(notes) do
      if not n.done and now > n.t + 150 then n.done, n.missed, combo, judged = true, true, 0, "MISS" end
    end
    if now > SONG[#SONG][1] * MS + 1000 then
      state = "done"
      sound.melody("C5:100 E5:100 G5:100 C6:300")
    end
  end
  was = down
  gfx.clear(0x100818)
  for lane = 1, LANES do
    gfx.rect((lane - 1) * LW + 2, 0, LW - 4, H, down[lane] and 0x302848 or 0x181028)
  end
  gfx.rect(0, LINE - 2, W, 4, 0xFFFFFF)
  -- each note where its time puts it: at the line when now reaches its time
  for _, n in ipairs(notes) do
    if not n.done then
      local y = LINE - (n.t - now) / AHEAD * LINE
      if y > -20 and y < H then gfx.rect((n.lane - 1) * LW + 8, math.floor(y) - 8, LW - 16, 16, ({ 0xFF4060, 0x40C0FF, 0x60FF60, 0xFFD040 })[n.lane]) end
    end
  end
  gfx.text(8, 8, "SCORE " .. score .. "   COMBO " .. combo, 0xFFFFFF)
  if judged then gfx.text(W // 2 - #judged * 8, LINE + 30, judged, 0xFFFF80, 2) end
  if now < 0 then gfx.text(W // 2 - 40, H // 3, "READY", 0xFFFFFF, 2) end
  if state == "done" and ui.message("SCORE " .. score, "PLAY AGAIN") then reset() end
  gfx.flip()
end
