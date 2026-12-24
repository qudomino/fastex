local config = require("fastex.config")

local M = {}

function M.preview() require("fastex.preview").open() end

function M.follow() require("fastex.preview").toggle_following() end

--- Formats the buffer, or its lines from `lines.first` to `lines.last`.
function M.format(lines) require("fastex.format").run(lines) end

function M.pdf() require("fastex.pdf").make() end

function M.log() require("fastex.log").open() end

function M.restart() require("fastex.preview").restart() end

--- The preview's state for a statusline; a click on it toggles following.
function M.status()
  local preview = package.loaded["fastex.preview"]
  return preview and preview.status() or ""
end

function M.click(_, _, button)
  if button == "l" then M.follow() end
end

function M.map_keys(bufnr)
  local keys = config.options.keys
  if keys.preview then
    vim.keymap.set("n", keys.preview, M.preview, { buffer = bufnr, desc = "fastex: open preview" })
  end
  if keys.follow then
    vim.keymap.set("n", keys.follow, M.follow, { buffer = bufnr, desc = "fastex: toggle preview following" })
  end
end

function M.setup(options)
  config.set(options)
  for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(bufnr) and vim.list_contains({ "tex", "plaintex" }, vim.bo[bufnr].filetype) then
      M.map_keys(bufnr)
    end
  end
  if config.options.language_features then require("fastex.preview").start_server() end
end

return M
