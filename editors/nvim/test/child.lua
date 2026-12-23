local M = {}
M.__index = M

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
local plugin = vim.fs.dirname(here)

function M.start(files, setup, ...)
  local directory = vim.fn.tempname()
  vim.fn.mkdir(directory, "p")
  local root = assert(vim.uv.fs_realpath(directory))
  for name, text in pairs(files) do
    local path = vim.fs.joinpath(root, name)
    vim.fn.mkdir(vim.fs.dirname(path), "p")
    vim.fn.writefile(vim.split(text, "\n"), path)
  end
  local environment = {}
  for _, kind in ipairs({ "CONFIG", "DATA", "STATE", "CACHE" }) do
    environment["XDG_" .. kind .. "_HOME"] = vim.fs.joinpath(root, ".xdg", kind:lower())
  end
  local job = vim.fn.jobstart({ vim.v.progpath, "--embed", "--headless", "--clean", "-n" }, {
    rpc = true,
    cwd = root,
    env = environment,
  })
  local child = setmetatable({ job = job, root = root }, M)
  child:lua([[
    local plugin, tests = ...
    vim.g.maplocalleader = ","
    vim.opt.rtp:prepend(plugin)
    package.path = tests .. "/?.lua;" .. package.path
    vim.cmd("filetype plugin on | runtime! plugin/fastex.lua")
    _G.notifications, _G.opened, _G.pdfs, _G.focused = {}, {}, {}, 0
    vim.notify = function(text) table.insert(_G.notifications, text) end
    _G.recording = {
      open = function(url) table.insert(_G.opened, url) end,
      focus = function() _G.focused = _G.focused + 1 end,
      open_pdf = function(path, line, file) table.insert(_G.pdfs, { path, line, file }) end,
    }
  ]], plugin, here)
  child:lua(setup, ...)
  return child
end

function M:lua(code, ...)
  return vim.rpcrequest(self.job, "nvim_exec_lua", code, { ... })
end

function M:keys(keys)
  vim.rpcrequest(self.job, "nvim_input", keys)
end

function M:path(name)
  return vim.fs.joinpath(self.root, name)
end

function M:edit(name)
  self:lua("vim.cmd.edit(...)", self:path(name))
end

function M:status()
  return self:lua([[return require("fastex").status()]])
end

function M:notifications()
  return table.concat(self:lua("return _G.notifications"), "\n")
end

function M:wait(what, code, ...)
  local arguments = { ... }
  local value
  local reached = vim.wait(20000, function()
    value = self:lua(code, unpack(arguments))
    return value ~= nil and value ~= vim.NIL and value ~= false
  end, 20)
  if not reached then
    error(("timed out waiting for %s\nnotifications: %s\nend of lsp.log:\n%s"):format(what, self:notifications(), self:log_tail()), 2)
  end
  return value
end

function M:log_tail()
  return self:lua([[
    local ok, lines = pcall(vim.fn.readfile, vim.lsp.log.get_filename(), "", -15)
    return ok and table.concat(vim.iter(lines):map(function(line) return line:sub(1, 300) end):totable(), "\n") or ""
  ]])
end

function M:settle()
  self:lua("vim.wait(200)")
end

function M:stop()
  pcall(vim.rpcrequest, self.job, "nvim_command", "qall!")
  if vim.fn.jobwait({ self.job }, 5000)[1] == -1 then vim.fn.jobstop(self.job) end
  vim.fn.delete(self.root, "rf")
end

return M
