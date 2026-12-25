local config = require("fastex.config")
local message = require("fastex.message")

local M = { name = "fastex" }

local SOURCES = { "tex", "plaintex", "bib" }

local wanted = {}
local waiting = {}
local ports = {}
local on_stopped = {}
local listeners = { attach = {}, exit = {} }

function M.on(event, listener)
  table.insert(listeners[event], listener)
end

local function emit(event, ...)
  for _, listener in ipairs(listeners[event]) do listener(...) end
end

local function project_of(root)
  return root or "no root"
end

local function is_usable(client)
  return client.name == M.name and not client:is_stopped() and not on_stopped[client.id]
end

local function clients(filter)
  return vim.tbl_filter(is_usable, vim.lsp.get_clients(vim.tbl_extend("force", { name = M.name }, filter or {})))
end

function M.get(bufnr)
  return clients({ bufnr = bufnr })[1]
end

local last_client
local previewed_buffers = {}

function M.current()
  local last = last_client and clients({ id = last_client })[1]
  return M.get(0) or last or clients()[1]
end

function M.use(client)
  last_client = client.id
end

-- The server previews the document that changed last, and an empty change counts as one.
function M.select_document(client, bufnr)
  previewed_buffers[client.id] = bufnr
  client:notify("textDocument/didChange", {
    textDocument = { uri = vim.uri_from_bufnr(bufnr), version = vim.lsp.util.buf_versions[bufnr] },
    contentChanges = {},
  })
end

function M.is_file(bufnr)
  local name = vim.api.nvim_buf_get_name(bufnr)
  return vim.bo[bufnr].buftype == "" and name ~= "" and not name:match("^%a[%w+.-]*://")
end

local function root_of(bufnr)
  return vim.fs.root(bufnr, vim.lsp.config[M.name].root_markers)
end

function M.project(bufnr)
  return project_of(root_of(bufnr))
end

local function missing_executable()
  local cmd = config.options.cmd
  if type(cmd) == "function" or vim.fn.executable(vim.fs.normalize(cmd[1])) == 1 then return nil end
  return ("cannot run `%s`: there is no such executable. Install it with `cargo install --path crates/fastex-view` "):format(cmd[1])
    .. 'in the fastex repository, or set `cmd` in require("fastex").setup().'
end

local function launch(dispatchers, client_config)
  local cmd = config.options.cmd
  if type(cmd) == "function" then return cmd(dispatchers, client_config) end
  local command = vim.list_extend({ vim.fs.normalize(cmd[1]) }, cmd, 2)
  local project = project_of(client_config.root_dir)
  local names_port = vim.iter(command):any(function(argument) return vim.startswith(argument, "--port") end)
  if ports[project] and not names_port then vim.list_extend(command, { "--port", ports[project] }) end
  ports[project] = nil
  return vim.lsp.rpc.start(command, dispatchers, {
    cwd = client_config.cmd_cwd,
    env = client_config.cmd_env,
    detached = client_config.detached,
  })
end

function M.enable()
  vim.lsp.enable(M.name)
  if vim.v.vim_did_enter == 0 then
    vim.api.nvim_create_autocmd("VimEnter", { once = true, callback = function() vim.lsp.enable(M.name) end })
  end
end

local function report_exit(code, signal)
  message.error(
    "the server stopped (exit code %d, signal %d). Its messages are in %s. `:Fastex preview` in a TeX buffer starts it again.",
    code,
    signal,
    vim.lsp.log.get_filename()
  )
end

local function exited(code, signal, client_id)
  local client = vim.lsp.get_client_by_id(client_id)
  emit("exit", client_id)
  previewed_buffers[client_id] = nil
  local resume = on_stopped[client_id]
  on_stopped[client_id] = nil
  if resume then return resume() end
  if vim.v.exiting ~= vim.NIL then return end
  local project = client and project_of(client.root_dir)
  local was_starting = project and waiting[project] ~= nil
  if project then waiting[project] = nil end
  if code ~= 0 or was_starting or (signal ~= 0 and signal ~= 15) then report_exit(code, signal) end
end

local function wait(project, bufnr, action)
  waiting[project] = waiting[project] or {}
  waiting[project][action] = bufnr
end

function M.is_source(bufnr)
  return vim.list_contains(SOURCES, vim.bo[bufnr].filetype)
end

function M.with_client(bufnr, action)
  local client = M.get(bufnr)
  if client then return action(client, bufnr) end
  if not M.is_file(bufnr) then
    return message.warn("this buffer has no file name, which the server needs. Name it with `:file NAME.tex` first.")
  end
  local problem = missing_executable()
  if problem then return message.error("%s", problem) end
  local project = M.project(bufnr)
  wanted[project] = true
  wait(project, bufnr, action)
  if next(on_stopped) == nil then M.enable() end
end

local function document_buffer(client)
  local candidates = { vim.api.nvim_get_current_buf(), previewed_buffers[client.id] }
  return vim.iter(candidates):find(function(bufnr)
    return client.attached_buffers[bufnr] and vim.bo[bufnr].filetype ~= "bib"
  end) or next(client.attached_buffers)
end

function M.restart(address_of, resume)
  if next(on_stopped) ~= nil then return end
  local problem = missing_executable()
  if problem then return message.error("%s", problem) end
  local running = clients()
  if #running == 0 then
    if next(wanted) == nil and not config.options.language_features then
      return message.warn("the server is not running. `:Fastex preview` in a TeX buffer starts it.")
    end
    return M.enable()
  end
  for _, client in ipairs(running) do
    local project = project_of(client.root_dir)
    local address = address_of(client)
    local bufnr = document_buffer(client)
    wanted[project] = true
    if address then
      ports[project] = address:match(":(%d+)")
      if bufnr then
        wait(project, bufnr, function(successor) resume(successor, bufnr, address) end)
      end
    end
    on_stopped[client.id] = function()
      if next(on_stopped) == nil then M.enable() end
    end
  end
  for _, client in ipairs(running) do client:stop() end
end

M.client_config = {
  cmd = launch,
  filetypes = SOURCES,
  root_markers = { "fastex.toml", "latexmkrc", ".latexmkrc", ".git" },
  root_dir = function(bufnr, on_dir)
    if not M.is_file(bufnr) then return end
    local root = root_of(bufnr)
    if not (config.options.language_features or wanted[project_of(root)]) then return end
    local problem = missing_executable()
    if problem then return vim.notify_once("fastex: " .. problem, vim.log.levels.ERROR) end
    on_dir(root)
  end,
  reuse_client = function(client, client_config)
    return is_usable(client) and client.root_dir == client_config.root_dir
  end,
  before_init = function(params, client_config)
    params.initializationOptions = config.initialization_options(client_config.root_dir)
  end,
  exit_timeout = 2000,
  flags = { debounce_text_changes = 0 },
  handlers = {
    ["window/showDocument"] = function(...) return require("fastex.preview").show_document(...) end,
  },
  on_exit = vim.schedule_wrap(exited),
}

vim.api.nvim_create_autocmd("LspAttach", {
  group = vim.api.nvim_create_augroup("fastex.server", { clear = true }),
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if not client or client.name ~= M.name then return end
    emit("attach", client, event.buf)
    local project = project_of(client.root_dir)
    local actions = waiting[project] or {}
    waiting[project] = nil
    for action, bufnr in pairs(actions) do
      if bufnr == event.buf then
        action(client, bufnr)
      else
        wait(project, bufnr, action)
      end
    end
  end,
})

return M
