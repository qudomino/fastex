local subcommands = { "follow", "format", "log", "pdf", "preview", "restart" }

vim.api.nvim_create_user_command("Fastex", function(command)
  if not vim.list_contains(subcommands, command.args) then
    return require("fastex.message").error("unknown command `%s`; the commands are %s.", command.args, table.concat(subcommands, ", "))
  end
  local lines = command.range > 0 and { first = command.line1, last = command.line2 } or nil
  if lines and command.args ~= "format" then
    return require("fastex.message").error("`:Fastex %s` takes no range.", command.args)
  end
  require("fastex")[command.args](lines)
end, {
  nargs = 1,
  range = true,
  desc = "Control the fastex preview",
  complete = function(lead)
    return vim.tbl_filter(function(name) return vim.startswith(name, lead) end, subcommands)
  end,
})

vim.api.nvim_create_autocmd("FileType", {
  group = vim.api.nvim_create_augroup("fastex.keys", { clear = true }),
  pattern = { "tex", "plaintex" },
  callback = function(event) require("fastex").map_keys(event.buf) end,
})
