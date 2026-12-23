local M = {}

local function notify(level)
  return function(text, ...)
    vim.notify("fastex: " .. text:format(...), vim.log.levels[level])
  end
end

M.info = notify("INFO")
M.warn = notify("WARN")
M.error = notify("ERROR")

return M
