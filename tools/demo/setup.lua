vim.loader.enable(false) -- its cache of the old runtimepath would find a configuration's own copy of the plugin first
vim.opt.runtimepath:prepend(vim.env.FASTEX_PLUGIN)
for name in pairs(package.loaded) do
  if vim.startswith(name, "fastex") then package.loaded[name] = nil end
end
vim.cmd.runtime("plugin/fastex.lua")
require("fastex").setup({
  cmd = { vim.env.FASTEX_BIN or "fastex", "lsp" },
  language_features = true,
  open = function(url) vim.fn.writefile({ url }, vim.env.FASTEX_URL_FILE) end,
  focus = function() end,
})
