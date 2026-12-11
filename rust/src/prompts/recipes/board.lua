-- A game on a board of squares (here: tic-tac-toe for two). A square is
-- chosen with gfx.tap, which is one press: never with gfx.mouse, which
-- stays down. The end is shown with ui.message.
local W, H = gfx.mode("Tic-tac-toe")
local N = 3
local size = math.min(W - 40, H - 200) // N -- one square
local left, top = (W - size * N) // 2, 90   -- the board, below the line of text
local board, turn, winner, moves

local function reset()
  board = {}
  for i = 1, N * N do board[i] = "" end
  turn, winner, moves = "X", nil, 0
end

local LINES = { { 1, 2, 3 }, { 4, 5, 6 }, { 7, 8, 9 }, { 1, 4, 7 }, { 2, 5, 8 }, { 3, 6, 9 }, { 1, 5, 9 }, { 3, 5, 7 } }
local function check()
  for _, l in ipairs(LINES) do
    local a = board[l[1]]
    if a ~= "" and a == board[l[2]] and a == board[l[3]] then return a end
  end
  if moves == N * N then return "draw" end
  return nil
end

reset()
while true do
  gfx.clear(0x101820)
  -- one press, one move
  local tx, ty = gfx.tap()
  if tx and not winner and tx >= left and ty >= top then
    local col, row = (tx - left) // size, (ty - top) // size
    local i = row * N + col + 1
    if col < N and row < N and board[i] == "" then
      board[i] = turn
      moves = moves + 1
      sound.tone(turn == "X" and 660 or 520, 40)
      winner = check()
      turn = turn == "X" and "O" or "X"
    end
  end
  ui.label(0, 30, W, 40, winner and "" or ("Turn: " .. turn), 0xFFFFFF, 2)
  for i = 1, N * N do
    local x, y = left + (i - 1) % N * size, top + (i - 1) // N * size
    gfx.rect(x + 2, y + 2, size - 4, size - 4, 0x24384C)
    if board[i] ~= "" then
      gfx.text(x + size // 2 - 16, y + size // 2 - 32, board[i], board[i] == "X" and 0xFF6060 or 0x60C0FF, 4)
    end
  end
  if winner then
    local text = winner == "draw" and "Draw" or (winner .. " wins")
    if ui.message(text, "PLAY AGAIN") then reset() end
  end
  gfx.flip()
end
