-- A module.
local M = {}

--[[ A block
comment ]]
function M.greet(name)
  local msg = "hello " .. name
  if name == nil then
    return 'nobody'
  end
  for i = 1, 10 do
    print(i, msg, true)
  end
  return msg
end

return M
