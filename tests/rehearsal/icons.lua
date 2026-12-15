-- every picture in a button of any size, words with a picture, and
-- words that fit only on two lines: all inside their buttons, passes
local W, H = gfx.mode("Icons")
local n = #ui.icons
assert(n >= 26 and ui.width("ab") == 16 and ui.width("あ", 2) == 32)
while true do
  gfx.clear(0x101018)
  local cols = 6
  local bw = (W - 8) // cols
  for i, name in ipairs(ui.icons) do
    local c, r = (i - 1) % cols, (i - 1) // cols
    ui.button(4 + c * bw, 4 + r * 44, bw - 4, 40, ":" .. name)
  end
  local y = 4 + (n // cols + 1) * 44
  ui.button(4, y, W // 2 - 8, 60, ":play スタート")
  ui.button(W // 2, y, W // 2 - 4, 40, ":again Again")
  ui.button(4, y + 70, 96, 48, "もういちど あそぶ")
  ui.button(110, y + 70, 120, 48, "PLAY AGAIN")
  gfx.flip()
end
