-- sounds in every frame, and waiting for them: a rehearsal is silent
local W, H = gfx.mode("Loud")
while true do
  sound.tone(440, 500)
  sound.melody("C4:200 E4:200 G4:400")
  sound.wait()
  gfx.clear(0x101020)
  gfx.rect(10, 10, W - 20, 40, 0x304060)
  gfx.flip()
end
