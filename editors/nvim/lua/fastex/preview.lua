local config = require("fastex.config")
local message = require("fastex.message")
local server = require("fastex.server")
local window = require("fastex.window")

local M = {}

local REVEAL_INTERVAL_MS = 50

local addresses = {}
local following = true
local last_position = nil
local reveal_scheduled = false

function M.is_tex(bufnr)
  return vim.list_contains({ "tex", "plaintex" }, vim.bo[bufnr].filetype)
end

local function previewing_client(bufnr)
  if next(addresses) == nil or not M.is_tex(bufnr) then return nil end
  local client = server.get(bufnr)
  return client and addresses[client.id] and client
end

local function reveal_cursor()
  local client = following and previewing_client(vim.api.nvim_get_current_buf())
  if not client then return end
  local position = vim.lsp.util.make_position_params(0, client.offset_encoding)
  if vim.deep_equal(position, last_position) then return end
  last_position = position
  client:notify("fastex/reveal", position)
end

local function reveal_soon()
  if reveal_scheduled or not following then return end
  reveal_scheduled = true
  vim.defer_fn(function()
    reveal_scheduled = false
    reveal_cursor()
  end, REVEAL_INTERVAL_MS)
end

function M.address(client, on_address)
  client:request("fastex/preview", vim.NIL, function(err, result)
    if err or type(result) ~= "table" or type(result.url) ~= "string" then
      local reason = err and err.message or "it answered " .. vim.inspect(result)
      return message.error("the server did not give the preview's address: %s", reason)
    end
    on_address(result.url)
  end)
end

local function open_window(url)
  (config.options.open or window.open)(url)
end

local function connect(client, bufnr, previous_address)
  server.use(client)
  M.address(client, function(url)
    addresses[client.id] = url
    vim.cmd.redrawstatus()
    if url ~= previous_address then open_window(url) end
    server.select_document(client, bufnr)
    last_position = nil
    reveal_cursor()
  end)
end

function M.open()
  local bufnr = vim.api.nvim_get_current_buf()
  if not M.is_tex(bufnr) then
    return message.warn("the preview opens from a TeX buffer; this one has filetype `%s`.", vim.bo[bufnr].filetype)
  end
  server.with_client(bufnr, connect)
end

function M.start_server()
  server.enable()
end

function M.restart()
  server.restart(function(client) return addresses[client.id] end, connect)
end

function M.toggle_following()
  following = not following
  last_position = nil
  if following then
    reveal_cursor()
  else
    for id in pairs(addresses) do
      local client = vim.lsp.get_client_by_id(id)
      if client then client:notify("fastex/reveal", vim.NIL) end
    end
  end
  vim.cmd.redrawstatus()
  if next(addresses) == nil then
    message.info("the preview will %s the cursor once it is open.", following and "follow" or "not follow")
  end
end

function M.show_document(err, params, context)
  local response = vim.lsp.handlers["window/showDocument"](err, params, context)
  local client = vim.lsp.get_client_by_id(context.client_id)
  if client then last_position = vim.lsp.util.make_position_params(0, client.offset_encoding) end
  if params.takeFocus then (config.options.focus or window.focus_terminal)() end
  return response
end

function M.status()
  if not previewing_client(vim.api.nvim_get_current_buf()) then return "" end
  return "%@v:lua.require'fastex'.click@" .. (following and "\u{f06e} follow" or "\u{f070} fixed") .. "%X"
end

local group = vim.api.nvim_create_augroup("fastex.preview", { clear = true })

server.on("attach", function(_, bufnr)
  if not M.is_tex(bufnr) then return end
  vim.api.nvim_clear_autocmds({ group = group, buffer = bufnr })
  vim.api.nvim_create_autocmd({ "BufEnter", "CursorMoved", "CursorMovedI" }, {
    group = group,
    buffer = bufnr,
    callback = reveal_soon,
  })
end)

server.on("exit", function(client_id)
  addresses[client_id] = nil
  vim.cmd.redrawstatus()
end)

return M
