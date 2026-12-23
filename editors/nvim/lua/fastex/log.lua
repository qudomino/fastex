local message = require("fastex.message")
local preview = require("fastex.preview")
local server = require("fastex.server")

local M = {}

local log_buffer

local function buffer()
  if not (log_buffer and vim.api.nvim_buf_is_valid(log_buffer)) then
    log_buffer = vim.api.nvim_create_buf(false, true)
    vim.api.nvim_buf_set_name(log_buffer, "fastex://log")
  end
  return log_buffer
end

local function show(text)
  local bufnr = buffer()
  vim.bo[bufnr].readonly, vim.bo[bufnr].modifiable = false, true
  vim.api.nvim_buf_set_lines(bufnr, 0, -1, false, vim.split(text:gsub("\n$", ""), "\n", { plain = true }))
  vim.bo[bufnr].readonly, vim.bo[bufnr].modifiable = true, false
  local win = vim.fn.bufwinid(bufnr)
  if win == -1 then
    vim.cmd("botright sbuffer " .. bufnr)
  else
    vim.api.nvim_set_current_win(win)
  end
end

local function fetch(url, on_text)
  if vim.fn.executable("curl") ~= 1 then
    return message.error("cannot read the build log: `curl` is not on the PATH. The log is at %s", url)
  end
  local command = { "curl", "--disable", "--silent", "--show-error", "--fail", "--noproxy", "*", "--max-time", "10", url }
  vim.system(command, {}, vim.schedule_wrap(function(result)
    if result.code ~= 0 then
      return message.error(
        "cannot read the build log from %s: %s. `:Fastex restart` restarts the server.",
        url,
        vim.trim(result.stderr or "")
      )
    end
    on_text(result.stdout)
  end))
end

function M.open()
  local client = server.current()
  if not client then
    return message.warn("there is no build log, because the server is not running. `:Fastex preview` in a TeX buffer starts it.")
  end
  server.use(client)
  preview.address(client, function(url)
    fetch(url .. "log", function(text)
      if text == "" then return message.info("there is no build log yet: no build has finished.") end
      show(text)
    end)
  end)
end

return M
