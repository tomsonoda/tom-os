-- Japanese text that fits at the right edge: 5 wide letters, 80 dots.
local W, H = gfx.mode("Kana")
while true do
  gfx.clear(0x101030)
  gfx.text(W - 84, 10, "こんにちは", 0xFFFFFF)
  gfx.flip()
end
