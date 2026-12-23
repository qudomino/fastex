local subcommands = { "follow", "log", "pdf", "preview", "restart" }

vim.api.nvim_create_user_command("Fastex", function(command)
  if not vim.list_contains(subcommands, command.args) then
    return require("fastex.message").error("unknown command `%s`; the commands are %s.", command.args, table.concat(subcommands, ", "))
  end
  require("fastex")[command.args]()
end, {
  nargs = 1,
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
