vim.opt.runtimepath:prepend(vim.env.FASTEX_PLUGIN)
vim.opt.termguicolors = true
vim.opt.shortmess:append("IF")
vim.opt.swapfile = false
vim.opt.ruler = false
vim.opt.showcmd = false
vim.opt.showmode = false
vim.opt.laststatus = 0
vim.opt.wrap = true
vim.opt.linebreak = true
require("fastex").setup({
  cmd = { vim.env.FASTEX_BIN, "lsp" },
  open = function(url) vim.fn.writefile({ url }, vim.env.FASTEX_URL_FILE) end,
})
