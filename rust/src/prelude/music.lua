-- Music for apps: songs of several parts (a melody, a bass, drums)
-- written as notes, played in time while the app draws its frames, and
-- sound effects. In Lua, like an app. The songs in music.samples were
-- written for tom-os; an app uses one as it is, or writes its own in
-- the same way.
--
-- A song: { bpm = 120, parts = { { wave = "square", volume = 0.2,
--   notes = "C5:1 E5:0.5 G5:0.5 R:1 C4+E4+G4:2" }, ... } }
-- A note is NAME:BEATS: C5 (C of octave 5; # and b for sharp and flat),
-- R a rest, x a drum hit (on a "noise" part), C4+E4+G4 a chord. Every
-- part of a song is as long (in beats) as the others: the song loops
-- after the longest one.
music = {}

local parsed = setmetatable({}, { __mode = "k" })
local volume = 1
-- what plays: the song that loops, and a jingle over it
local loop_song, loop_start, loop_next
local once_song, once_start, once_next

local function parse(text)
  local notes, t = {}, 0
  for tok in tostring(text or ""):gmatch("%S+") do
    local name, beats = tok:match("^([^:]+):([%d%.]+)$")
    beats = tonumber(beats)
    if name and beats then
      notes[#notes + 1] = { at = t, beats = beats, name = name }
      t = t + beats
    end
  end
  return notes, t
end

local function prepare(song)
  local p = parsed[song]
  if p then return p end
  p = { length = 0, parts = {}, beat = 60000 / (song.bpm or 120) }
  for i, part in ipairs(song.parts or {}) do
    local notes, len = parse(part.notes)
    p.parts[i] = { notes = notes, wave = part.wave or "square", volume = part.volume or 0.2 }
    if len > p.length then p.length = len end
  end
  parsed[song] = p
  return p
end

local function play_note(part, note, ms, delay)
  if note.name == "R" or not (sound and sound.tone) then return end
  local v = part.volume * volume
  if v <= 0 then return end
  local dur = math.max(30, math.floor(ms * 0.9))
  delay = math.max(0, math.floor(delay))
  for name in note.name:gmatch("[^+]+") do
    if name == "x" or part.wave == "noise" then
      sound.tone(180, math.min(dur, 90), { wave = "noise", volume = v, delay = delay })
    else
      local ok, hz = pcall(sound.freq, name)
      if ok and hz then sound.tone(hz, dur, { wave = part.wave, volume = v, delay = delay }) end
    end
  end
end

-- (notes due before the next frame are given now, each with its delay,
-- so that they sound in time however the frames fall)
local AHEAD = 50

-- Plays what is due of a song begun at `start`; `next` holds each
-- part's next note. Returns false when a song that does not loop is over.
local function advance(song, start, next, now, loops)
  local p = prepare(song)
  if p.length <= 0 then return false end
  local beats = (now - start) / p.beat
  if beats >= p.length then
    if not loops then return false end
    return nil -- (begin again)
  end
  for i, part in ipairs(p.parts) do
    local k = next[i] or 1
    local ahead = beats + AHEAD / p.beat
    while part.notes[k] and part.notes[k].at <= ahead and part.notes[k].at < p.length do
      local n = part.notes[k]
      -- (a note long past, after a slow frame, is left out)
      if beats - n.at < 0.5 then
        play_note(part, n, n.beats * p.beat, (n.at - beats) * p.beat)
      end
      k = k + 1
    end
    next[i] = k
  end
  return true
end

-- Called every frame (by gfx.flip).
function music.tick()
  local now = tomos.time_ms()
  if once_song then
    if not advance(once_song, once_start, once_next, now, false) then
      once_song = nil
      -- (the music goes on from its beginning after the jingle)
      if loop_song then loop_start, loop_next = now, {} end
    end
    return
  end
  if loop_song then
    if advance(loop_song, loop_start, loop_next, now, true) == nil then
      loop_start, loop_next = loop_start + prepare(loop_song).length * prepare(loop_song).beat, {}
      advance(loop_song, loop_start, loop_next, now, true)
    end
  end
end

-- Plays a song over and over. Calling it every frame with the same song
-- changes nothing: call it in each scene with that scene's song.
function music.loop(song)
  if song == loop_song then return end
  loop_song, loop_start, loop_next = song, tomos.time_ms(), {}
end

-- Plays a song once (a jingle: won, lost, a level up); the loop stops
-- meanwhile and begins again after it.
function music.jingle(song)
  once_song, once_start, once_next = song, tomos.time_ms(), {}
end

function music.stop()
  loop_song, once_song = nil, nil
end

-- How loud all music is, 0..1 (1 unless told).
function music.volume(v)
  volume = math.max(0, math.min(1, tonumber(v) or 1))
end

local flip = gfx.flip
function gfx.flip(...)
  music.tick()
  return flip(...)
end

-- Sound effects, short, for the events of a game.
music.sfx = {}
-- (a tone after `delay` ms)
local function later(hz, ms, wave, v, delay) sound.tone(hz, ms, { wave = wave, volume = v, delay = delay }) end
-- (a bright rise of three notes, D6 G6 D7, made for tom-os)
function music.sfx.coin() later(1175, 45, "square", 0.28, 0) later(1568, 45, "square", 0.28, 45) later(2349, 100, "triangle", 0.3, 90) end
function music.sfx.jump() for i = 0, 5 do later(300 + i * 80, 25, "square", 0.25, i * 20) end end
function music.sfx.hit() later(120, 120, "noise", 0.5, 0) end
function music.sfx.explode() later(80, 400, "noise", 0.6, 0) end
function music.sfx.shoot() for i = 0, 4 do later(1400 - i * 200, 20, "square", 0.2, i * 15) end end
function music.sfx.select() later(660, 40, "triangle", 0.35, 0) end
function music.sfx.power() for i = 0, 7 do later(sound.freq(60 + i * 2), 40, "square", 0.25, i * 35) end end
function music.sfx.hurt() later(220, 80, "saw", 0.35, 0) later(150, 140, "saw", 0.35, 70) end

-- Songs to use as they are, or to learn from: the melody on a square
-- wave, the bass lower on a triangle, the drums on noise, every part
-- as long as the others.
music.samples = {
  -- a bright title theme (C major)
  title = { bpm = 112, parts = {
    { wave = "square", volume = 0.16, notes = "E5:1 G5:0.5 C6:0.5 B5:1 G5:1 A5:1 F5:0.5 A5:0.5 G5:2 E5:1 G5:0.5 C6:0.5 D6:1 C6:0.5 B5:0.5 A5:1 G5:1 C6:2" },
    { wave = "triangle", volume = 0.3, notes = "C3:1 G2:1 C3:1 G2:1 F2:1 C3:1 G2:1 D3:1 C3:1 G2:1 G2:1 D3:1 F2:1 C3:1 C3:2" },
    { wave = "noise", volume = 0.06, notes = "x:1 R:0.5 x:0.5 x:1 R:1 x:1 R:0.5 x:0.5 x:1 R:1 x:1 R:0.5 x:0.5 x:1 R:1 x:1 R:0.5 x:0.5 x:1 x:1" },
  } },
  -- walking about a field or a level (C major, lively)
  field = { bpm = 128, parts = {
    { wave = "square", volume = 0.15, notes = "C5:0.5 D5:0.5 E5:1 G5:1 E5:1 F5:0.5 E5:0.5 D5:1 G4:2 A4:0.5 B4:0.5 C5:1 E5:1 D5:0.5 C5:0.5 D5:1 B4:1 C5:2" },
    { wave = "triangle", volume = 0.3, notes = "C3:0.5 G3:0.5 C3:0.5 G3:0.5 C3:0.5 G3:0.5 C3:0.5 G3:0.5 F2:0.5 C3:0.5 F2:0.5 C3:0.5 G2:0.5 D3:0.5 G2:0.5 D3:0.5 A2:0.5 E3:0.5 A2:0.5 E3:0.5 F2:0.5 C3:0.5 G2:0.5 D3:0.5 G2:0.5 D3:0.5 G2:0.5 B2:0.5 C3:2" },
    { wave = "noise", volume = 0.05, notes = "x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 R:0.5 x:1 R:1" },
  } },
  -- a fight (A minor, fast)
  battle = { bpm = 150, parts = {
    { wave = "square", volume = 0.15, notes = "A4:0.5 A4:0.5 C5:0.5 A4:0.5 E5:1 D5:1 C5:0.5 B4:0.5 A4:0.5 B4:0.5 C5:1 E4:1 F4:0.5 A4:0.5 C5:0.5 F5:0.5 E5:1 C5:1 D5:0.5 C5:0.5 B4:0.5 G#4:0.5 A4:2" },
    { wave = "triangle", volume = 0.32, notes = "A2:0.5 A3:0.5 A2:0.5 A3:0.5 A2:0.5 A3:0.5 A2:0.5 A3:0.5 A2:0.5 A3:0.5 A2:0.5 A3:0.5 E2:0.5 E3:0.5 E2:0.5 E3:0.5 F2:0.5 F3:0.5 F2:0.5 F3:0.5 F2:0.5 F3:0.5 F2:0.5 F3:0.5 E2:0.5 E3:0.5 E2:0.5 E3:0.5 A2:2" },
    { wave = "noise", volume = 0.07, notes = "x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:0.5 R:0.5 x:0.5 x:0.5 x:2" },
  } },
  -- a town or a shop (C major, gentle)
  town = { bpm = 100, parts = {
    { wave = "sine", volume = 0.25, notes = "G4:1 C5:1 E5:1 D5:0.5 C5:0.5 D5:1 A4:1 F4:2 E4:1 G4:1 C5:1 B4:0.5 A4:0.5 G4:1 B4:1 C5:2" },
    { wave = "triangle", volume = 0.28, notes = "C3:2 G2:2 D3:2 F2:2 C3:2 E2:2 G2:2 C3:2" },
  } },
  -- thinking (a puzzle, a quiet tool; C major, slow)
  calm = { bpm = 84, parts = {
    { wave = "sine", volume = 0.22, notes = "E5:1.5 D5:0.5 C5:1 G4:1 A4:1.5 B4:0.5 C5:2 F5:1.5 E5:0.5 D5:1 C5:1 D5:3 R:1" },
    { wave = "triangle", volume = 0.25, notes = "C3:2 E3:2 A2:2 F2:2 F2:2 G2:2 G2:4" },
  } },
  -- jingles, played once (music.jingle)
  win = { bpm = 140, parts = {
    { wave = "square", volume = 0.2, notes = "C5:0.33 E5:0.33 G5:0.34 C6:2" },
    { wave = "triangle", volume = 0.3, notes = "C3:1 C3:2" },
  } },
  lose = { bpm = 90, parts = {
    { wave = "square", volume = 0.18, notes = "G4:0.5 F#4:0.5 F4:0.5 E4:2" },
    { wave = "triangle", volume = 0.3, notes = "C3:1.5 C2:2" },
  } },
  levelup = { bpm = 160, parts = {
    { wave = "square", volume = 0.18, notes = "C5:0.25 D5:0.25 E5:0.25 F5:0.25 G5:0.25 A5:0.25 B5:0.25 C6:1.25" },
  } },
}

-- Pixel art drawn in code: a picture is a list of rows of letters, each
-- letter a color of the palette and "." nothing. Runs of one color are
-- drawn as one rectangle. art.sprite(x, y, rows [, scale, palette, flip])
-- (scale: dots per letter, 4 unless told; flip: mirrored left to right).
art = {}
local drawn = game.__drawn -- (a rehearsal looks at the pictures drawn)
game.__drawn = nil
art.palette = {
  k = 0x101010, w = 0xF4F4F4, r = 0xD83A3A, g = 0x3CB44A, b = 0x3A6AD8, y = 0xF4D03A,
  o = 0xF08A24, p = 0xF4A0C0, n = 0x8A5A2E, s = 0xF2C8A0, d = 0x505060, l = 0xB0B4BC,
  c = 0x48D0E8, v = 0x9A4AD0, m = 0x1E7A34, e = 0x2A2A8A,
}

function art.sprite(x, y, rows, scale, palette, flip)
  scale, palette = scale or 4, palette or art.palette
  if drawn then drawn(y, #(rows[1] or "") * scale, #rows * scale) end
  for j = 1, #rows do
    local row = rows[j]
    if flip then row = row:reverse() end
    local i, n = 1, #row
    while i <= n do
      local ch = row:sub(i, i)
      local k = i
      while k < n and row:sub(k + 1, k + 1) == ch do k = k + 1 end
      local color = palette[ch]
      if color then
        gfx.rect(math.floor(x + (i - 1) * scale), math.floor(y + (j - 1) * scale), (k - i + 1) * scale, scale, color)
      end
      i = k + 1
    end
  end
end

-- A picture drawn where the box o (x, y, w, h: what game.move moves) is:
-- as wide as the box (the largest whole scale that fits), its feet on the
-- box's bottom, in the middle; cam_x, cam_y: the camera (0 unless told).
-- So a character stands on the ground it stands on, not above or in it.
function art.on(o, rows, cam_x, cam_y, flip, palette)
  local cols = #(rows[1] or "")
  if cols == 0 then return end
  local scale = math.max(1, math.floor(o.w / cols))
  local pw, ph = cols * scale, #rows * scale
  art.sprite(math.floor(o.x - (cam_x or 0) + (o.w - pw) / 2), math.floor(o.y - (cam_y or 0) + o.h - ph), rows, scale, palette, flip)
end

-- The width and the height of a picture drawn at `scale`.
function art.size(rows, scale)
  scale = scale or 4
  return #(rows[1] or "") * scale, #rows * scale
end

-- Pictures to use as they are, or to learn from (made for tom-os).
art.samples = {
  hero = { "..nnnn..", ".nnnnnn.", ".sskssk.", ".ssssss.", "..rrrr..", ".rrrrrr.", "s.rrrr.s", "..bbbb..", "..b..b..", ".nn..nn." },
  slime = { "..gggg..", ".gggggg.", "gkwggkwg", "gggggggg", "gggggggg", ".g.gg.g." },
  bat = { "d......d", "dd.dd.dd", "dddddddd", ".drddrd.", "..dddd..", "...dd..." },
  coin = { ".yyyy.", "yywyoy", "ywyyoy", "yyyyoy", "yyyooy", ".yyyy." },
  heart = { ".rr.rr.", "rrrrrrr", "rrrrrrr", ".rrrrr.", "..rrr..", "...r..." },
  star = { "...y...", "...y...", "yyyyyyy", ".yyyyy.", "..yyy..", ".yy.yy.", "y.....y" },
  tree = { "..ggg..", ".ggggg.", "ggmgggg", ".ggggg.", "gggggmg", "ggggggg", "..nnn..", "..nnn..", "..nnn.." },
  house = { "....r....", "...rrr...", "..rrrrr..", ".rrrrrrr.", "rrrrrrrrr", ".lllllll.", ".lcllnnl.", ".lcllnnl." },
  ship = { "....w....", "...lwl...", "...lwl...", "..llcll..", ".lllclll.", "lrlllllrl", "l.lllll.l", "..o...o.." },
  rock = { "..ddd...", ".dlldd..", "dlllddd.", "ddlldddd", ".dddddd." },
}
