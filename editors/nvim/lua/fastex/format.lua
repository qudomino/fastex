local config = require("fastex.config")
local message = require("fastex.message")
local server = require("fastex.server")

local M = {}

local function range_of(bufnr, lines)
  if not lines then return nil end
  local last = vim.api.nvim_buf_get_lines(bufnr, lines.last - 1, lines.last, true)[1]
  return { start = { lines.first, 0 }, ["end"] = { lines.last, #last } }
end

function M.run(lines)
  local bufnr = vim.api.nvim_get_current_buf()
  if not server.is_source(bufnr) then
    local problem = "only TeX and BibTeX buffers can be formatted; this one has filetype `%s`."
    return message.warn(problem, vim.bo[bufnr].filetype)
  end
  if not config.options.language_features then
    return message.warn('formatting needs `language_features = true` in require("fastex").setup().')
  end
  local range = range_of(bufnr, lines)
  server.with_client(bufnr, function(client)
    vim.lsp.buf.format({ id = client.id, bufnr = bufnr, range = range, async = true })
  end)
end

return M
