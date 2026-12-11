-- a function nothing calls: the ball never starts
local W, H = gfx.mode("Unused")
local ball = { x = W // 2, y = H // 2, vx = 0, vy = 0 }
function launch_ball()
  ball.vx, ball.vy = 3, -3
end
while true do
  gfx.clear(0x101010)
  ball.x, ball.y = ball.x + ball.vx, ball.y + ball.vy
  gfx.rect(ball.x, ball.y, 8, 8, 0xFFFFFF)
  gfx.flip()
end
