-- An adventure told in pictures and words: each scene has a picture, a
-- text and a few choices (LOOK, TAKE, GO...), and what was found is
-- kept. The story is a table of scenes; a choice may need an item, give
-- one, or lead to another scene.
local W, H = gfx.mode("Mystery")
local SCENES = {
  hall = { pic = { 0x705040, 0x302010 }, text = "An old house. The door behind you has shut. Stairs go up; a door leads to the kitchen.",
    choices = { { "Go upstairs", go = "study" }, { "Go to the kitchen", go = "kitchen" }, { "Open the front door", need = "key", go = "out", no = "It is locked." } } },
  kitchen = { pic = { 0xC0C0A0, 0x606050 }, text = "A cold kitchen. A drawer is half open.",
    choices = { { "Look in the drawer", give = "lamp", say = "A small lamp. You take it." }, { "Back to the hall", go = "hall" } } },
  study = { pic = { 0x202030, 0x101018 }, text = "A dark study. You can hardly see anything.",
    choices = { { "Light the lamp", need = "lamp", go = "lit", no = "It is too dark to find anything." }, { "Back to the hall", go = "hall" } } },
  lit = { pic = { 0x806030, 0x403018 }, text = "By the lamp's light: a desk, and a painting that hangs crooked.",
    choices = { { "Search the desk", say = "Only old letters." }, { "Move the painting", give = "key", say = "A key was behind it!" }, { "Back to the hall", go = "hall" } } },
  out = { pic = { 0x80C0FF, 0x40A040 }, text = "The key turns. Fresh air! You are out.", ending = true },
}
local scene, items, said

local function reset()
  scene, items, said = "hall", {}, nil
end

-- text broken into lines that fit
local function write(s, x, y, w)
  local per = (w - 8) // 8
  for line in s:gmatch("[^\n]+") do
    while #line > per do
      local cut = line:sub(1, per + 1):match(".*() ") or per
      gfx.text(x, y, line:sub(1, cut - 1), 0xFFFFFF)
      line, y = line:sub(cut + 1), y + 18
    end
    gfx.text(x, y, line, 0xFFFFFF)
    y = y + 18
  end
end

reset()
while true do
  local s = SCENES[scene]
  gfx.clear(0x000000)
  -- the picture: here only two colours and a frame; draw the place with gfx
  local ph = H // 3
  gfx.rect(8, 8, W - 16, ph, s.pic[1])
  gfx.rect(8, 8 + ph * 2 // 3, W - 16, ph // 3, s.pic[2])
  gfx.box(8, 8, W - 16, ph, 0xFFFFFF)
  write(s.text, 16, ph + 24, W - 32)
  if said then write(said, 16, ph + 100, W - 32) end
  local held = {}
  for k in pairs(items) do held[#held + 1] = k end
  table.sort(held)
  gfx.text(16, H - 28, "ITEMS: " .. (#held > 0 and table.concat(held, ", ") or "none"), 0xC0C0C0)
  if s.ending then
    if ui.message("THE END", "PLAY AGAIN") then reset() end
  else
    for i, c in ipairs(s.choices) do
      if ui.button(16, ph + 150 + (i - 1) * 58, W - 32, 50, c[1]) then
        if c.need and not items[c.need] then
          said = c.no
          sound.tone(150, 80)
        else
          said = c.say
          if c.give then
            if items[c.give] then said = "There is nothing more." end
            items[c.give] = true
          end
          if c.go then scene = c.go end
        end
      end
    end
  end
  gfx.flip()
end
