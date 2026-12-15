-- a falling-block game whose music is the melody known from Tetris,
-- moved to another key and written in another rhythm: found by reading
local W, H = gfx.mode("Song")
local theme = { bpm = 150, parts = {
  { wave = "square", volume = 0.15, notes = "A5:1 E5:0.5 F5:0.5 G5:1 F5:0.5 E5:0.5 D5:1 D5:0.5 F5:0.5 A5:1 G5:0.5 F5:0.5 E5:1.5 F5:0.5 G5:1 A5:1 F5:1 D5:1 D5:2" },
  { wave = "triangle", volume = 0.3, notes = "D3:4 A2:4 D3:4 A2:4" },
} }
while true do
  music.loop(theme)
  gfx.clear(0x101018)
  gfx.text(10, 10, "BLOCKS", 0xFFFFFF)
  gfx.flip()
end
