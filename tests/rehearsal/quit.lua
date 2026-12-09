-- a button that covers the canvas ends the program: its own way out
local W, H = gfx.mode("Quit")
while true do
  local tx, ty = gfx.tap()
  if tx then os.exit() end
  gfx.clear(0x101020)
  gfx.rect(0, 0, W, H, 0x803030)
  gfx.text(10, 10, "quit", 0xffffff, 1)
  gfx.flip()
end
