-- A list of texts the user writes (here: a to-do list). Each text is
-- written with ui.input; the list is saved whenever it changes and read
-- again at the start. A notepad is the same with one large ui.input.
local W, H = gfx.mode("To-do")
local items = {} -- each {text = "...", done = false}
local new = ""

local function save()
  local lines = {}
  for _, it in ipairs(items) do lines[#lines + 1] = (it.done and "x " or "- ") .. it.text end
  tomos.write_file("list.txt", table.concat(lines, "\n"))
end

local function load()
  local data = tomos.read_file("list.txt") or ""
  for line in data:gmatch("[^\n]+") do
    items[#items + 1] = { text = line:sub(3), done = line:sub(1, 1) == "x" }
  end
end

load()
while true do
  gfx.clear(0x18202A)
  gfx.text(10, 12, "To-do", 0xFFFFFF, 2)
  -- the new text and the button that adds it
  new = ui.input(10, 56, W - 90, 40, new, "new item")
  if ui.button(W - 72, 56, 62, 40, "Add") and new:match("%S") then
    table.insert(items, { text = new, done = false })
    new = ""
    save()
  end
  -- the items: a box to tick, the text (a tap on it changes it), a button to remove
  local remove
  for i, it in ipairs(items) do
    local y = 110 + (i - 1) * 46
    if y + 40 > H then break end
    if ui.button(10, y, 40, 40, it.done and "x" or "", it.done and 0x2E8B57 or 0x3A4A6A) then
      it.done = not it.done
      save()
    end
    local text, changed = ui.input(56, y, W - 56 - 56, 40, it.text)
    if changed then it.text = text save() end
    if ui.button(W - 50, y, 40, 40, "-", 0x8A3A3A) then remove = i end
  end
  if remove then
    table.remove(items, remove)
    save()
  end
  gfx.flip()
end
