-- Reads an app's program before it is tried and finds what cannot work
-- whatever the user does: a name that is nothing, a function used above
-- the line that makes it, a part of gfx, ui, ... that does not exist.
-- These are what a small model gets wrong most often, and a test run
-- finds them only if it happens to reach the line. It says only what is
-- certain: a wrong complaint costs minutes.
--
-- lint(source, env) returns nil or one sentence for the writer. `env` is
-- the table of globals the program will run with.
local KEYWORDS = {}
for w in ("and break do else elseif end false for function goto if in local nil not or repeat return then true until while"):gmatch("%a+") do
  KEYWORDS[w] = true
end
-- the tables whose parts are checked
local PARTS = { gfx = true, ui = true, game = true, g3d = true, music = true, art = true, tomos = true, sound = true, math = true, string = true, table = true, utf8 = true, os = true }
local WAVES = { square = true, sine = true, triangle = true, saw = true, noise = true, piano = true }

-- The program as a list of tokens {kind, text, line}: kind is "name",
-- "key" (a keyword), "str", "num" or "op".
local function tokens(src)
  local out, i, line, n = {}, 1, 1, #src
  local function long_end(at)
    -- [[ or [==[ at `at`: where what it opens ends, or nil
    local eq = src:match("^%[(=*)%[", at)
    if not eq then return nil end
    local _, e = src:find("]" .. eq .. "]", at, true)
    return e or n
  end
  while i <= n do
    local c = src:sub(i, i)
    if c == "\n" then
      line = line + 1
      i = i + 1
    elseif c:match("%s") then
      i = i + 1
    elseif src:sub(i, i + 1) == "--" then
      local e = long_end(i + 2)
      if e then
        for _ in src:sub(i, e):gmatch("\n") do line = line + 1 end
        i = e + 1
      else
        i = (src:find("\n", i, true) or n + 1)
      end
    elseif c:match("[%a_]") then
      local w = src:match("^[%w_]+", i)
      out[#out + 1] = { KEYWORDS[w] and "key" or "name", w, line }
      i = i + #w
    elseif c:match("%d") or (c == "." and src:sub(i + 1, i + 1):match("%d")) then
      local w = src:match("^0[xX][%x%.]+[pP]?[+-]?%d*", i) or src:match("^[%d%.]+[eE]?[+-]?%d*", i)
      out[#out + 1] = { "num", w, line }
      i = i + #w
    elseif c == '"' or c == "'" then
      local j = i + 1
      while j <= n do
        local d = src:sub(j, j)
        if d == "\\" then
          -- (\z goes on in the next line)
          if src:sub(j + 1, j + 1) == "z" then j = (src:find("%S", j + 2) or n + 1) else j = j + 2 end
        elseif d == c or d == "\n" then break
        else j = j + 1 end
      end
      out[#out + 1] = { "str", src:sub(i + 1, j - 1), line }
      i = j + 1
    elseif c == "[" and long_end(i) then
      local e = long_end(i)
      out[#out + 1] = { "str", "", line }
      for _ in src:sub(i, e):gmatch("\n") do line = line + 1 end
      i = e + 1
    else
      local three, two = src:sub(i, i + 2), src:sub(i, i + 1)
      local w = c
      if three == "..." then w = three
      elseif two == "==" or two == "~=" or two == "<=" or two == ">=" or two == ".." or two == "::" or two == "//" or two == "<<" or two == ">>" then w = two end
      out[#out + 1] = { "op", w, line }
      i = i + #w
    end
  end
  return out
end

function lint(src, env)
  local t = tokens(src)
  local function is(i, kind, text)
    local k = t[i]
    return k ~= nil and k[1] == kind and (text == nil or k[2] == text)
  end
  -- every name that is made local somewhere (with the token that does
  -- it), every name that is given a value as a global, every use
  -- (`other`: also made as a function's own name for what it is given,
  -- or a loop's: then a use above a `local` may be one of those)
  local made, how_often, other, global, uses, parts = {}, {}, {}, {}, {}, {}
  local function makes(i, given)
    local name = t[i][2]
    made[name] = made[name] or i
    how_often[name] = (how_often[name] or 0) + 1
    other[name] = other[name] or given
    t[i].makes = true
  end
  local function names_from(i, given)
    -- a list of names: a, b, c (with <const> and the like); returns the
    -- token after it
    while is(i, "name") do
      makes(i, given)
      i = i + 1
      if is(i, "op", "<") and is(i + 1, "name") and is(i + 2, "op", ">") then
        t[i + 1].field = true
        i = i + 3
      end
      if not is(i, "op", ",") then break end
      i = i + 1
    end
    return i
  end
  -- what encloses each token: "{" for a table being written
  local braces = {}
  for i = 1, #t do
    local k = t[i]
    if k[1] == "op" and k[2] == "{" then braces[#braces + 1] = "{"
    elseif k[1] == "op" and k[2] == "}" then braces[#braces] = nil
    elseif k[1] == "key" and k[2] == "function" then
      -- function a.b:c(x, y) / local function f(x) / function(x)
      local j = i + 1
      if is(j, "name") then
        if is(i - 1, "key", "local") then
          makes(j)
        elseif not (is(j + 1, "op", ".") or is(j + 1, "op", ":")) then
          global[t[j][2]] = true
          t[j].given = true
        else
          t[j].owner = true
        end
        j = j + 1
        while (is(j, "op", ".") or is(j, "op", ":")) and is(j + 1, "name") do
          if is(j, "op", ":") then
            made.self, other.self = made.self or j, true -- (a method's own)
          end
          t[j + 1].field = true
          if is(j - 1, "name") and PARTS[t[j - 1][2]] then parts[t[j - 1][2] .. "." .. t[j + 1][2]] = true end
          j = j + 2
        end
      end
      if is(j, "op", "(") then
        j = j + 1
        while is(j, "name") or is(j, "op", ",") or is(j, "op", "...") do
          if is(j, "name") then makes(j, true) end
          j = j + 1
        end
      end
    elseif k[1] == "key" and k[2] == "local" and is(i + 1, "name") then
      names_from(i + 1)
    elseif k[1] == "key" and k[2] == "for" then
      names_from(i + 1, true)
    elseif k[1] == "key" and k[2] == "goto" and is(i + 1, "name") then
      t[i + 1].field = true
    elseif k[1] == "op" and k[2] == "::" and is(i + 1, "name") then
      t[i + 1].field = true
    elseif k[1] == "name" then
      if is(i - 1, "op", ".") or is(i - 1, "op", ":") then
        k.field = true
      elseif braces[#braces] == "{" and is(i + 1, "op", "=") and (is(i - 1, "op", "{") or is(i - 1, "op", ",") or is(i - 1, "op", ";")) then
        k.field = true -- a key of the table being written
      end
    elseif k[1] == "op" and k[2] == "=" then
      -- a, b = ... gives values to a and b; t.x = ... to a part of t
      local j = i - 1
      while is(j, "name") do
        if is(j - 1, "op", ".") then
          if is(j - 2, "name") and PARTS[t[j - 2][2]] and not (is(j - 3, "op", ".") or is(j - 3, "op", ":")) then
            parts[t[j - 2][2] .. "." .. t[j][2]] = true
          end
          break
        end
        if not t[j].field and not t[j].makes then
          global[t[j][2]] = true
          t[j].given = true
        end
        if not is(j - 1, "op", ",") then break end
        j = j - 2
      end
    end
  end
  for i = 1, #t do
    local k = t[i]
    if k[1] == "name" and not k.field and not k.makes then uses[#uses + 1] = i end
  end

  -- 1. a function (or other local) used above the line that makes it
  for _, i in ipairs(uses) do
    local name = t[i][2]
    local at = made[name]
    if at and how_often[name] == 1 and not other[name] and i < at and not global[name] and env[name] == nil and not t[i].given then
      local what = is(at - 1, "key", "function") and "function " .. name or name
      return ("line %d uses %s, but `local %s` is only made on line %d, further down: above that line the name is nothing (nil). Move the whole definition of %s up, above line %d (or write `local %s` near the top of the file and, where it is defined now, `%s = ...` without `local`).")
        :format(t[i][3], name, what, t[at][3], name, t[i][3], name, name)
    end
  end
  -- 2. a name that is nothing
  for _, i in ipairs(uses) do
    local name = t[i][2]
    if not made[name] and not global[name] and env[name] == nil then
      local call = is(i + 1, "op", "(")
      return ("line %d uses %s, which is not defined anywhere in the program and is no part of the system%s. Define it above that line, or use what exists.")
        :format(t[i][3], call and name .. "()" or name, call and " (calling it stops the app)" or "")
    end
  end
  -- 3. a part of gfx, ui, ... that does not exist
  for i = 1, #t - 2 do
    local own = t[i]
    if own[1] == "name" and PARTS[own[2]] and not own.field and not made[own[2]] and not global[own[2]]
      and is(i + 1, "op", ".") and is(i + 2, "name") and type(env[own[2]]) == "table" then
      local full = own[2] .. "." .. t[i + 2][2]
      if env[own[2]][t[i + 2][2]] == nil and not parts[full] then
        local have = {}
        for name in pairs(env[own[2]]) do have[#have + 1] = name end
        table.sort(have)
        return ("line %d uses %s, which does not exist. %s has: %s."):format(own[3], full, own[2], table.concat(have, ", "))
      end
    end
  end
  -- 4. a sound in a wave that does not exist
  for i = 1, #t - 3 do
    if is(i, "name", "sound") and is(i + 1, "op", ".") and is(i + 2, "name") and is(i + 3, "op", "(")
      and (t[i + 2][2] == "tone" or t[i + 2][2] == "note") then
      local depth, j = 1, i + 4
      while t[j] and depth > 0 do
        if is(j, "op", "(") then depth = depth + 1
        elseif is(j, "op", ")") then depth = depth - 1
        elseif depth == 1 and t[j][1] == "str" and not WAVES[t[j][2]] and (is(j - 1, "op", ",") and (is(j + 1, "op", ",") or is(j + 1, "op", ")"))) and not t[j][2]:match("^[A-G][#b]?%d$") then
          return ("line %d: sound.%s has no wave '%s'. The waves are 'square', 'sine', 'triangle', 'saw', 'noise' and 'piano'."):format(t[j][3], t[i + 2][2], t[j][2])
        end
        j = j + 1
      end
    end
  end
  -- 5. text:trim() and the like: a way of a text that Lua does not have
  -- (and the program does not make: no part of anything is called so)
  local fields = {}
  for i = 1, #t do
    if t[i][1] == "name" and t[i].field and not is(i - 1, "op", ":") then fields[t[i][2]] = true end
    if is(i, "key", "function") then
      -- function a.b:c()
      local j = i + 1
      while is(j, "name") and (is(j + 1, "op", ".") or is(j + 1, "op", ":")) do j = j + 2 end
      if is(j, "name") then fields[t[j][2]] = true end
    end
  end
  local FILE = { read = true, write = true, close = true, lines = true, seek = true, flush = true, setvbuf = true }
  for i = 2, #t - 1 do
    if is(i, "name") and is(i - 1, "op", ":") and is(i + 1, "op", "(") and not is(i - 2, "name", "self") then
      local name = t[i][2]
      if env.string[name] == nil and not FILE[name] and not fields[name] and not made[name] and not global[name] then
        local have = {}
        for k in pairs(env.string) do have[#have + 1] = k end
        table.sort(have)
        return ("line %d calls :%s(), which nothing has: the program does not make it, and a text has only %s. Write what it should do with those.")
          :format(t[i][3], name, table.concat(have, ", "))
      end
    end
  end
  -- 6. a function that is made and never used: what it does never happens
  local used = {}
  for _, i in ipairs(uses) do
    if not t[i].given then used[t[i][2]] = true end
  end
  for i = 2, #t - 1 do
    if is(i, "key", "function") and is(i + 1, "name") and is(i + 2, "op", "(") and not used[t[i + 1][2]] then
      local name = t[i + 1][2]
      return ("line %d makes the function %s, but nothing ever calls it, so what it does never happens. Call %s() where it is needed (or remove it if it is not).")
        :format(t[i][3], name, name)
    end
  end
  -- 7. nothing that could be a program
  local calls = 0
  for i = 1, #t do
    if is(i, "op", "(") then calls = calls + 1 end
  end
  if calls == 0 then
    return "the file holds no program: nothing in it is ever called. Write the app's Lua program into it, beginning with `local W, H = gfx.mode(\"name\")`."
  end
  return nil
end
