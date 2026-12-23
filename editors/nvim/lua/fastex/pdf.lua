local config = require("fastex.config")
local message = require("fastex.message")
local preview = require("fastex.preview")
local server = require("fastex.server")
local window = require("fastex.window")

local M = {}

local QUICKFIX_TITLE = "fastex: errors in the PDF"

local function write_sources(project)
  for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
    local is_source = preview.is_tex(bufnr) or vim.bo[bufnr].filetype == "bib"
    if is_source and vim.bo[bufnr].modified and server.is_file(bufnr) and server.project(bufnr) == project then
      local ok, err = pcall(vim.api.nvim_buf_call, bufnr, function() vim.cmd("silent write") end)
      if not ok then return ("%s: %s"):format(vim.api.nvim_buf_get_name(bufnr), err:match("Vim%b():(.*)") or err) end
    end
  end
end

local function located(errors)
  local items = {}
  for _, line in ipairs(errors) do
    local file, number, text = line:match("^(/.-):(%d+): (.+)$")
    if file then table.insert(items, { filename = file, lnum = tonumber(number), text = text, type = "E" }) end
  end
  return items
end

local function fill_quickfix(items)
  local is_ours = vim.fn.getqflist({ title = 0 }).title == QUICKFIX_TITLE
  if #items == 0 and not is_ours then return end
  vim.fn.setqflist({}, is_ours and "r" or " ", { title = QUICKFIX_TITLE, items = items })
end

local function without_directory(line)
  return (line:gsub("^/.*/([^/]+:%d+: )", "%1"))
end

local function summary(errors)
  local items = located(errors)
  fill_quickfix(items)
  if #items == 0 then return table.concat(errors, "\n") end
  if #errors == 1 then return without_directory(errors[1]) end
  local places = #items == 1 and "one place" or #items .. " places"
  return ("%s `:copen` lists the errors in %s."):format(without_directory(errors[1]), places)
end

local function failure(text)
  local heading, errors = text:match("^([^\n]+:)\n(.+)$")
  if not heading then return text end
  return ("%s %s"):format(heading, summary(vim.split(errors, "\n")))
end

local function request(client, bufnr)
  local name = vim.api.nvim_buf_get_name(bufnr)
  local file = vim.uv.fs_realpath(name) or name
  local line = vim.fn.getbufinfo(bufnr)[1].lnum
  message.info("making the PDF …")
  client:request("fastex/pdf", { textDocument = { uri = vim.uri_from_bufnr(bufnr) } }, function(err, result)
    if err then return message.error("%s", failure(err.message)) end
    local errors = result.errors or {}
    if #errors == 0 then
      fill_quickfix({})
      message.info("the PDF is %s", result.path)
    else
      message.warn("the PDF was made with errors: %s", summary(errors))
    end
    local open = config.options.open_pdf or window.open_pdf
    open(result.path, line, file)
  end)
end

function M.make()
  local bufnr = vim.api.nvim_get_current_buf()
  if not preview.is_tex(bufnr) then
    return message.warn("a PDF is made from a TeX buffer; this one has filetype `%s`.", vim.bo[bufnr].filetype)
  end
  local problem = write_sources(server.project(bufnr))
  if problem then return message.error("no PDF was made, because a file cannot be written. %s", problem) end
  server.with_client(bufnr, request)
end

return M
