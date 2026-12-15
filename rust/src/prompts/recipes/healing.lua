-- Music that plays itself (here: healing music): soft notes of a scale
-- chosen at random, slowly, over a sound of rain or waves, until a timer
-- runs out. A sound that goes on (rain) is noise made once as samples
-- and played again each time it ends; notes are the 'piano' wave.
local W, H = gfx.mode("Healing")
local SCALE = { 0, 2, 4, 7, 9 }            -- a scale of five notes: nothing clashes
local MINUTES = { 5, 15, 30, 60 }
local BACKS = { "rain", "waves", "none" }
local LOOP_S, RATE = 4, 8000

-- noise made once: rain is noise that is soft and even, waves swell and fall
local function make(kind)
  local s, n, last = {}, LOOP_S * RATE, 0
  for i = 1, n do
    local r = math.random() * 2 - 1
    last = last * 0.85 + r * 0.15       -- a little smoother: less hiss
    local swell = kind == "waves" and (0.5 - 0.5 * math.cos(i / n * 2 * math.pi)) or 0.6
    s[i] = last * swell
  end
  return s
end
local sounds = { rain = make("rain"), waves = make("waves") }

local playing, minutes, back, volume = false, 15, "rain", 0.4
local ends, next_note, loop_at = 0, 0, 0
local dots = {}                           -- circles that drift on the screen

local function start()
  playing, ends, next_note, loop_at = true, tomos.time_ms() + minutes * 60000, 0, 0
end

local function stop()
  playing = false
  sound.stop()
end

while true do
  local now = tomos.time_ms()
  if playing then
    if now >= ends then stop() end
    if now >= next_note then
      -- one note, sometimes two together; the next one in 1.5 to 4 seconds
      local root = 48 + 12 * math.random(0, 2)
      local midi = root + SCALE[math.random(#SCALE)]
      sound.tone(sound.freq(midi), 5000, "piano", volume * 0.6)
      if math.random(3) == 1 then sound.tone(sound.freq(midi + 7), 5000, "piano", volume * 0.4) end
      next_note = now + math.random(1500, 4000)
      -- (a ripple grows to about 100: it starts where it stays clear of
      -- the edges and of the buttons below y = H - 240)
      dots[#dots + 1] = { x = math.random(100, W - 100), y = math.random(110, math.max(110, H - 350)), r = 4, life = 240, color = 0x6080C0 + (midi % 12) * 0x0808 }
    end
    if back ~= "none" and now >= loop_at then
      sound.play(sounds[back], RATE, volume * 0.5)
      loop_at = now + LOOP_S * 1000 - 30
    end
  end

  gfx.clear(0x0A1020)
  for i = #dots, 1, -1 do
    local d = dots[i]
    d.r, d.life, d.y = d.r + 0.4, d.life - 1, d.y - 0.2
    if d.life <= 0 then table.remove(dots, i)
    else gfx.circle(d.x, math.floor(d.y), math.floor(d.r), d.life > 120 and d.color or 0x203050) end
  end
  ui.label(0, 30, W, 30, "Healing", 0xC0D0FF, 2)
  if playing then
    local left = math.max(0, ends - now) // 1000
    ui.label(0, 70, W, 20, string.format("%d:%02d left", left // 60, left % 60), 0x8090B0)
  end

  -- the choices: how long, which sound, how loud
  local y = H - 240
  for i, m in ipairs(MINUTES) do
    if ui.button(16 + (i - 1) * ((W - 32) // 4), y, (W - 32) // 4 - 6, 44, m .. " min", m == minutes and 0x406090 or 0x26304A) then minutes = m end
  end
  for i, b in ipairs(BACKS) do
    if ui.button(16 + (i - 1) * ((W - 32) // 3), y + 52, (W - 32) // 3 - 6, 44, b, b == back and 0x406090 or 0x26304A) then
      back, loop_at = b, 0
      sound.stop()
    end
  end
  if ui.button(16, y + 104, 60, 44, "-") then volume = math.max(0.1, volume - 0.1) end
  ui.label(76, y + 104, W - 152, 44, "volume " .. math.floor(volume * 10 + 0.5), 0xFFFFFF)
  if ui.button(W - 76, y + 104, 60, 44, "+") then volume = math.min(1, volume + 0.1) end
  if ui.button(16, y + 156, W - 32, 60, playing and "STOP" or "PLAY", playing and 0x804040 or 0x2E7050) then
    if playing then stop() else start() end
  end
  gfx.flip()
end
