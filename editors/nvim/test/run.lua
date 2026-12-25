local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
package.path = here .. "/?.lua;" .. package.path

local Child = require("child")

local only = _G.arg and _G.arg[1]
local passed, failed, skipped = 0, 0, 0

local function test(name, body)
  if only and not name:find(only, 1, true) then return end
  local ok, result = xpcall(body, debug.traceback)
  if ok and type(result) == "string" then
    skipped = skipped + 1
    print("skip " .. name .. ": " .. result)
  elseif ok then
    passed = passed + 1
    print("ok   " .. name)
  else
    failed = failed + 1
    print("FAIL " .. name .. "\n" .. tostring(result))
  end
end

local function equal(expected, actual)
  if not vim.deep_equal(expected, actual) then
    error(("expected: %s\nactual: %s"):format(vim.inspect(expected), vim.inspect(actual)), 2)
  end
end

local function contains(text, part)
  if not text:find(part, 1, true) then error(("%q does not contain %q"):format(text, part), 2) end
end

local article = table.concat({
  "\\documentclass{article}",
  "\\begin{document}",
  "\\section{One}",
  "Some words about nothing in particular.",
  "é𝒳 after two wide characters.",
  "\\end{document}",
}, "\n")

local documents = {
  ["paper/fastex.toml"] = "",
  ["paper/main.tex"] = article,
  ["paper/second.tex"] = article,
  ["paper/chapter.tex"] = "First line.\nSecond line.\nThird line.",
  ["paper/refs.bib"] = "@book{a, title = {A}}",
  ["other/fastex.toml"] = "",
  ["other/main.tex"] = article,
}

local setup_with_fake = [[
  local options, server = ...
  _G.fake = require("fake")
  require("fastex").setup(vim.tbl_extend("force", { cmd = _G.fake.cmd(server) }, _G.recording, options or {}))
]]

local function with_child(setup, arguments, body)
  local child = Child.start(documents, setup, unpack(arguments))
  local ok, result = xpcall(body, debug.traceback, child)
  child:stop()
  if not ok then error(result, 0) end
  return result
end

local function with_fake(options, body, server)
  return with_child(setup_with_fake, { options, server or vim.empty_dict() }, body)
end

local function open_preview(child, name)
  child:edit(name or "paper/main.tex")
  local before = child:lua("return #_G.opened")
  child:keys(",p")
  child:wait("the preview to open", "return #_G.opened > ...", before)
end

local function reveals(child)
  return child:lua("return _G.fake.reveals()")
end

local function sent(child, method)
  return child:lua("return _G.fake.messages(...)", method)
end

test("nothing starts before the first preview", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:keys("jjix<Esc>")
    child:settle()
    equal(0, child:lua("return #_G.fake.servers"))
    equal(false, child:lua([[return vim.lsp.is_enabled("fastex")]]))
    equal("", child:status())
    child:keys(",p")
    child:wait("the preview", "return #_G.opened == 1")
    equal({ "http://127.0.0.1:4001/" }, child:lua("return _G.opened"))
  end)
end)

test("a preview starts no server for other projects", function()
  with_fake({}, function(child)
    child:edit("other/main.tex")
    open_preview(child)
    child:edit("other/main.tex")
    child:settle()
    equal(1, child:lua("return #_G.fake.servers"))
    equal("", child:status())
    open_preview(child, "other/main.tex")
    equal({ "http://127.0.0.1:4001/", "http://127.0.0.1:4002/" }, child:lua("return _G.opened"))
  end)
end)

test("the server receives unsaved text of all TeX and BibTeX buffers of the project", function()
  with_fake({}, function(child)
    child:edit("paper/refs.bib")
    equal("", child:lua([[return vim.fn.maparg(",p", "n")]]))
    child:edit("paper/chapter.tex")
    child:lua([[vim.api.nvim_buf_set_lines(0, 0, 1, false, { "Unsaved." })]])
    open_preview(child)
    child:wait("three documents", [[return #_G.fake.messages("textDocument/didOpen") == 3]])
    local texts = {}
    for _, message in ipairs(sent(child, "textDocument/didOpen")) do
      texts[vim.fs.basename(message.params.textDocument.uri)] = message.params.textDocument.text
    end
    equal("Unsaved.\nSecond line.\nThird line.\n", texts["chapter.tex"])
    equal(article .. "\n", texts["main.tex"])
    equal("@book{a, title = {A}}\n", texts["refs.bib"])
  end)
end)

test("the key shows the document of the current buffer when several are open", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:edit("paper/second.tex")
    open_preview(child, "paper/main.tex")
    child:wait("the document to be selected", [[return #_G.fake.messages("textDocument/didChange") == 1]])
    local last = child:lua([[
      return vim.iter(_G.fake.sent):rfind(function(message) return vim.startswith(message.method, "textDocument/") end)
    ]])
    equal("textDocument/didChange", last.method)
    equal({}, last.params.contentChanges)
    equal(vim.uri_from_fname(child:path("paper/main.tex")), last.params.textDocument.uri)
  end)
end)

test("the options are sent as initialization options", function()
  with_fake({}, function(child)
    open_preview(child)
    local params = sent(child, "initialize")[1].params
    equal({ languageFeatures = false }, params.initializationOptions)
    equal(true, params.capabilities.window.showDocument.support)
    equal(vim.uri_from_fname(child:path("paper")), params.rootUri)
  end)
  local options = { main = "main.tex", format = "latex", output_directory = "out", debounce_ms = 40 }
  with_fake(options, function(child)
    open_preview(child, "paper/chapter.tex")
    equal({
      main = child:path("paper/main.tex"),
      format = "latex",
      outputDirectory = "out",
      debounceMs = 40,
      languageFeatures = false,
    }, sent(child, "initialize")[1].params.initializationOptions)
  end)
end)

test("with language features the server starts with the first TeX buffer", function()
  with_fake({ language_features = true }, function(child)
    child:edit("paper/main.tex")
    child:wait("the server", [[return #_G.fake.messages("textDocument/didOpen") == 1]])
    equal({ languageFeatures = true }, sent(child, "initialize")[1].params.initializationOptions)
    equal({}, child:lua("return _G.opened"))
    equal("", child:status())
    open_preview(child)
    child:keys("j")
    child:wait("the cursor's line", "return #_G.fake.reveals() == 2")
    equal(1, child:lua("return #_G.fake.servers"))
  end)
end)

test("a file outside any project can be previewed", function()
  with_fake({}, function(child)
    child:lua([[vim.lsp.config("fastex", { root_markers = { "no such marker" } })]])
    open_preview(child)
    equal(vim.NIL, sent(child, "initialize")[1].params.rootUri)
    child:edit("other/main.tex")
    child:wait("the second document", [[return #_G.fake.messages("textDocument/didOpen") == 2]])
    equal(1, child:lua("return #_G.fake.servers"))
  end)
end)

test("the key opens the window again on the same server", function()
  with_fake({}, function(child)
    open_preview(child)
    open_preview(child)
    equal({ "http://127.0.0.1:4001/", "http://127.0.0.1:4001/" }, child:lua("return _G.opened"))
    equal(1, child:lua("return #_G.fake.servers"))
  end)
end)

test("pressing the key twice while the server starts opens one window", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua([[require("fastex").preview() require("fastex").preview()]])
    child:wait("the preview", "return #_G.opened == 1")
    child:settle()
    equal(1, child:lua("return #_G.opened"))
    equal(1, child:lua("return #_G.fake.servers"))
  end)
end)

test("the preview follows the cursor in the server's encoding", function()
  for encoding, character in pairs({ ["utf-8"] = 7, ["utf-16"] = 4 }) do
    with_fake({}, function(child)
      open_preview(child)
      child:wait("the first position", "return #_G.fake.reveals() == 1")
      equal({ { 0, 0 } }, reveals(child))
      child:keys("4Gfw")
      child:wait("the second position", "return vim.deep_equal(_G.fake.reveals()[#_G.fake.reveals()], { 3, 5 })")
      child:keys("5G0fa")
      child:wait("the third position", "return _G.fake.reveals()[#_G.fake.reveals()][1] == 4")
      equal({ 4, character }, reveals(child)[#reveals(child)])
      equal(vim.uri_from_fname(child:path("paper/main.tex")), sent(child, "fastex/reveal")[1].params.textDocument.uri)
    end, { encoding = encoding })
  end
end)

test("the preview follows the cursor in insert mode, after the text it refers to", function()
  with_fake({}, function(child)
    open_preview(child)
    child:keys("4Gonew words")
    child:wait("the position after the typed text", "return vim.deep_equal(_G.fake.reveals()[#_G.fake.reveals()], { 4, 9 })")
    local typed = child:lua([[
      local text = ""
      for _, message in ipairs(_G.fake.sent) do
        if message.method == "textDocument/didChange" then
          for _, change in ipairs(message.params.contentChanges) do text = text .. change.text end
        end
      end
      return text
    ]])
    contains(typed:gsub("\n", ""), "new words")
    equal("fastex/reveal", child:lua("return _G.fake.sent[#_G.fake.sent].method"))
  end)
end)

test("every change is sent at once", function()
  with_fake({}, function(child)
    open_preview(child)
    equal(3, child:lua([[
      local function changes() return #_G.fake.messages("textDocument/didChange") end
      local before = changes()
      for _, letter in ipairs({ "a", "b", "c" }) do vim.api.nvim_buf_set_text(0, 0, 0, 0, 0, { letter }) end
      return changes() - before
    ]]))
  end)
end)

test("moving quickly sends few positions and always the last one", function()
  with_fake({}, function(child)
    open_preview(child)
    child:keys("4G0")
    child:wait("the start of the line", "return _G.fake.reveals()[#_G.fake.reveals()][1] == 3")
    local before = #reveals(child)
    for _ = 1, 30 do child:keys("l") end
    child:wait("the last position", "return _G.fake.reveals()[#_G.fake.reveals()][2] == 30")
    if #reveals(child) - before > 10 then error(#reveals(child) - before .. " positions were sent") end
  end)
end)

test("following is turned off and on", function()
  with_fake({}, function(child)
    open_preview(child)
    child:wait("the first position", "return #_G.fake.reveals() == 1")
    child:keys(",f")
    child:wait("the position to be withdrawn", "return _G.fake.reveals()[2] == 'none'")
    child:keys("3G")
    child:settle()
    equal(2, #reveals(child))
    child:keys(",f")
    child:wait("the current position", "return #_G.fake.reveals() == 3")
    equal({ 2, 0 }, reveals(child)[3])
  end)
end)

test("a preview opened while following is off gets no position", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua([[require("fastex").follow()]])
    contains(child:notifications(), "the preview will not follow the cursor")
    open_preview(child)
    child:settle()
    equal({}, reveals(child))
  end)
end)

test("a click in the preview moves the cursor without a position being sent back", function()
  with_fake({}, function(child)
    open_preview(child)
    child:wait("the first position", "return #_G.fake.reveals() == 1")
    local response = child:lua([[return _G.fake.show_document(...)]], vim.uri_from_fname(child:path("paper/main.tex")), 3, 5)
    equal({ success = true }, response)
    child:settle()
    equal({ 4, 5 }, child:lua("return vim.api.nvim_win_get_cursor(0)"))
    equal(1, child:lua("return _G.focused"))
    equal(1, #reveals(child))
    child:lua([[return _G.fake.show_document(...)]], vim.uri_from_fname(child:path("paper/chapter.tex")), 2, 0)
    child:settle()
    equal("chapter.tex", child:lua([[return vim.fs.basename(vim.api.nvim_buf_get_name(0))]]))
    equal(1, #reveals(child))
    child:keys("k")
    child:wait("the next movement", "return #_G.fake.reveals() == 2")
    equal({ 1, 0 }, reveals(child)[2])
  end)
end)

test("the statusline component shows the state and toggles following", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    equal("", child:status())
    open_preview(child)
    contains(child:status(), "follow")
    equal("\u{f06e} follow", child:lua([[return vim.api.nvim_eval_statusline(require("fastex").status(), {}).str]]))
    child:lua([[require("fastex").click(0, 1, "r", "")]])
    contains(child:status(), "follow")
    child:lua([[require("fastex").click(0, 1, "l", "")]])
    contains(child:status(), "fixed")
    child:edit("paper/refs.bib")
    equal("", child:status())
    child:lua("vim.cmd.enew()")
    equal("", child:status())
  end)
end)

test("restarting keeps the preview: a new address opens a window, the same one does not", function()
  with_fake({}, function(child)
    open_preview(child)
    child:lua("vim.cmd('Fastex restart')")
    child:wait("the second preview", "return #_G.opened == 2")
    equal({ "http://127.0.0.1:4001/", "http://127.0.0.1:4002/" }, child:lua("return _G.opened"))
    equal(2, child:lua("return #_G.fake.servers"))
    equal(1, #sent(child, "shutdown"))
    contains(child:status(), "follow")
    child:keys("2G")
    child:wait("the position", "return _G.fake.reveals()[#_G.fake.reveals()][1] == 1")
    equal("", child:notifications())
  end)
  with_fake({}, function(child)
    open_preview(child)
    child:lua("vim.cmd('Fastex restart')")
    child:wait("the second server", [[return #_G.fake.messages("fastex/preview") == 2]])
    child:wait("the state to return", [[return require("fastex").status() ~= ""]])
    equal(1, child:lua("return #_G.opened"))
  end, { port = 4100 })
end)

test("a restarted server is asked for the address it had", function()
  with_child([[
    require("fastex").setup(_G.recording)
    _G.commands = {}
    local fake = require("fake")
    vim.lsp.rpc.start = function(command, dispatchers)
      table.insert(_G.commands, command)
      return fake.cmd({ port = 4200 })(dispatchers)
    end
    vim.fn.executable = function() return 1 end
  ]], {}, function(child)
    open_preview(child)
    child:lua("vim.cmd('Fastex restart')")
    child:wait("the second server", "return #_G.commands == 2")
    equal({ { "fastex", "lsp" }, { "fastex", "lsp", "--port", "4200" } }, child:lua("return _G.commands"))
  end)
end)

test("restarting without a server says how to start one", function()
  with_fake({}, function(child)
    child:lua("vim.cmd('Fastex restart')")
    contains(child:notifications(), "the server is not running. `:Fastex preview`")
  end)
end)

test("the build log opens in a read-only buffer and is refreshed", function()
  with_child([[
    _G.fake = require("fake")
    _G.pages = { ["/log"] = "" }
    local port = _G.fake.serve_http(_G.pages)
    require("fastex").setup(vim.tbl_extend("force", { cmd = _G.fake.cmd({ port = port }) }, _G.recording))
  ]], {}, function(child)
    child:lua("vim.cmd('Fastex log')")
    contains(child:notifications(), "the server is not running")
    open_preview(child)
    child:lua("vim.cmd('Fastex log')")
    child:wait("the notice of an empty log", [[return table.concat(_G.notifications):find("no build has finished", 1, true)]])
    child:lua([[_G.pages["/log"] = "This is a log\nwith two lines\n" vim.cmd("Fastex log")]])
    child:wait("the log", [[return vim.api.nvim_buf_get_name(0) == "fastex://log"]])
    equal({ "This is a log", "with two lines" }, child:lua("return vim.api.nvim_buf_get_lines(0, 0, -1, false)"))
    equal({ "nofile", false, true }, child:lua("return { vim.bo.buftype, vim.bo.modifiable, vim.bo.readonly }"))
    equal(2, child:lua("return #vim.api.nvim_list_wins()"))
    child:lua([[_G.pages["/log"] = "Another log\n" vim.cmd("Fastex log")]])
    child:wait("the new log", [[return vim.api.nvim_buf_get_lines(0, 0, -1, false)[1] == "Another log"]])
    equal(2, child:lua("return #vim.api.nvim_list_wins()"))
    child:lua([[_G.pages["/log"] = nil vim.cmd("Fastex log")]])
    child:wait("the error", [[return table.concat(_G.notifications):find("cannot read the build log from", 1, true)]])
  end)
end)

local function made(path, errors)
  return { result = { path = path, runs = 1, errors = errors } }
end

local function quickfix(child)
  return child:lua([[
    return vim.iter(vim.fn.getqflist()):map(function(item)
      return { vim.fs.basename(vim.api.nvim_buf_get_name(item.bufnr)), item.lnum, item.text }
    end):totable()
  ]])
end

test("the PDF is made from written files and shown at the cursor's line", function()
  with_fake({}, function(child)
    child:lua("vim.o.hidden = true")
    for _, name in ipairs({ "paper/refs.bib", "paper/chapter.tex", "other/main.tex", "paper/main.tex" }) do
      child:edit(name)
      child:lua([[vim.api.nvim_buf_set_lines(0, 0, 0, false, { "% changed" })]])
    end
    child:lua("vim.cmd('4') vim.cmd('Fastex pdf')")
    child:wait("the PDF", "return #_G.pdfs == 1")
    equal({ { "/out/main.pdf", 4, child:path("paper/main.tex") } }, child:lua("return _G.pdfs"))
    contains(child:notifications(), "making the PDF")
    contains(child:notifications(), "the PDF is /out/main.pdf")
    equal(
      { textDocument = { uri = vim.uri_from_fname(child:path("paper/main.tex")) } },
      sent(child, "fastex/pdf")[1].params
    )
    for name, first in pairs({
      ["paper/refs.bib"] = "% changed",
      ["paper/chapter.tex"] = "% changed",
      ["paper/main.tex"] = "% changed",
      ["other/main.tex"] = "\\documentclass{article}",
    }) do
      equal(first, vim.fn.readfile(child:path(name))[1])
    end
    equal({}, child:lua("return _G.opened"))
    equal("", child:status())
  end, { pdf = { made("/out/main.pdf") } })
end)

test("a preview and a PDF asked for while the server starts are both given", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua([[require("fastex").preview() require("fastex").pdf() require("fastex").pdf()]])
    child:wait("both", "return #_G.opened == 1 and #_G.pdfs == 1")
    child:settle()
    equal({ 1, 1, 1 }, child:lua("return { #_G.opened, #_G.pdfs, #_G.fake.servers }"))
  end, { pdf = { made("/out/main.pdf") } })
end)

test("TeX's errors go to the quickfix list, and a PDF without errors empties it", function()
  local failure = "TeX made no PDF of /p/main.tex:\n/p/main.tex:3: Undefined control sequence.\n/p/one.tex:7: Missing $ inserted."
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua("vim.cmd('Fastex pdf')")
    child:wait("the failure", [[return table.concat(_G.notifications):find("main.tex:3: Undefined", 1, true)]])
    contains(child:notifications(), "TeX made no PDF of /p/main.tex: main.tex:3: Undefined control sequence. `:copen` lists the errors in 2 places.")
    equal({ { "main.tex", 3, "Undefined control sequence." }, { "one.tex", 7, "Missing $ inserted." } }, quickfix(child))
    equal({}, child:lua("return _G.pdfs"))

    child:lua("vim.cmd('Fastex pdf')")
    child:wait("the PDF", "return #_G.pdfs == 1")
    contains(child:notifications(), "the PDF was made with errors: one.tex:7: Missing $ inserted.")
    equal({ { "one.tex", 7, "Missing $ inserted." } }, quickfix(child))

    child:lua("vim.cmd('Fastex pdf')")
    child:wait("the second PDF", "return #_G.pdfs == 2")
    equal({}, quickfix(child))

    child:lua([[vim.fn.setqflist({}, " ", { title = "mine", items = { { text = "kept" } } })]])
    child:lua("vim.cmd('Fastex pdf')")
    child:wait("the last failure", [[return table.concat(_G.notifications):find("cannot run pdflatex", 1, true)]])
    equal("mine", child:lua("return vim.fn.getqflist({ title = 0 }).title"))
  end, {
    pdf = {
      { error = { code = -32803, message = failure } },
      made("/out/main.pdf", { "/p/one.tex:7: Missing $ inserted." }),
      made("/out/main.pdf"),
      { error = { code = -32803, message = "cannot run pdflatex; is TeX Live on PATH?" } },
    },
  })
end)

test("no PDF is made when a file cannot be written or the buffer is not TeX", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua([[vim.bo.readonly = true vim.api.nvim_buf_set_lines(0, 0, 0, false, { "% changed" }) vim.cmd("Fastex pdf")]])
    contains(child:notifications(), "no PDF was made, because a file cannot be written.")
    contains(child:notifications(), "main.tex: E45")
    child:lua("vim.cmd('edit! paper/refs.bib') vim.cmd('Fastex pdf')")
    contains(child:notifications(), "this one has filetype `bib`")
    equal(0, child:lua("return #_G.fake.servers"))
  end)
end)

test("the PDF opens in Skim on macOS and otherwise in the default viewer", function()
  with_fake({}, function(child)
    child:lua([[
      _G.commands, _G.viewed = {}, {}
      vim.system = function(command) table.insert(_G.commands, command) end
      vim.ui.open = function(path) table.insert(_G.viewed, path) end
      _G.show = function(system, has_skim)
        vim.fn.has = function(feature) return feature == system and 1 or 0 end
        vim.fn.executable = function() return has_skim and 1 or 0 end
        require("fastex.window").open_pdf("/out/main.pdf", 7, "/p/main.tex")
      end
      _G.show("mac", true)
      _G.show("mac", false)
      _G.show("linux", true)
    ]])
    local displayline = "/Applications/Skim.app/Contents/SharedSupport/displayline"
    equal({ { displayline, "-r", "7", "/out/main.pdf", "/p/main.tex" } }, child:lua("return _G.commands"))
    equal({ "/out/main.pdf", "/out/main.pdf" }, child:lua("return _G.viewed"))
  end)
end)

test("a server that exits with an error is reported and can be started again", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:keys(",p")
    child:wait("the error", [[return table.concat(_G.notifications):find("the server stopped (exit code 1", 1, true)]])
    contains(child:notifications(), "lsp.log")
    contains(child:notifications(), "`:Fastex preview` in a TeX buffer starts it again")
    equal("", child:status())
  end, { exit_on_start = 1 })
  with_fake({}, function(child)
    open_preview(child)
    child:lua("_G.fake.servers[1].exit(101, 0)")
    child:wait("the error", [[return table.concat(_G.notifications):find("exit code 101", 1, true)]])
    child:wait("the state to disappear", [[return require("fastex").status() == ""]])
    open_preview(child)
    equal("http://127.0.0.1:4002/", child:lua("return _G.opened[2]"))
  end)
end)

test("a missing executable is reported", function()
  with_child([[
    require("fastex").setup(vim.tbl_extend("force", { cmd = { "no-such-fastex", "lsp" } }, _G.recording))
  ]], {}, function(child)
    child:edit("paper/main.tex")
    equal("", child:notifications())
    child:keys(",p")
    child:wait("the error", "return #_G.notifications > 0")
    contains(child:notifications(), "cannot run `no-such-fastex`")
    contains(child:notifications(), "set `cmd`")
  end)
end)

test("a buffer that cannot be previewed is reported", function()
  with_fake({}, function(child)
    child:edit("paper/refs.bib")
    child:lua("vim.cmd('Fastex preview')")
    contains(child:notifications(), "this one has filetype `bib`")
    child:lua("vim.cmd.enew() vim.bo.filetype = 'tex' vim.cmd('Fastex preview')")
    contains(child:notifications(), "this buffer has no file name")
    equal(0, child:lua("return #_G.fake.servers"))
  end)
end)

test("wrong options are rejected", function()
  with_fake({}, function(child)
    local function rejection(options)
      return child:lua("local ok, err = pcall(require('fastex').setup, ...) return not ok and err or 'accepted'", options)
    end
    contains(rejection({ debounce = 10 }), "fastex: unknown option `debounce`; the options are cmd, debounce_ms, focus")
    contains(rejection({ keys = { preveiw = "x" } }), "unknown option `keys.preveiw`; the options are follow, preview")
    contains(rejection({ format = "context" }), '`format` must be "latex" or "plain"')
    contains(rejection({ main = 3 }), "`main` must be a string")
    contains(rejection({ cmd = "fastex lsp" }), "`cmd` must be a list")
  end)
end)

test("keys can be changed and disabled", function()
  with_fake({ keys = { preview = "<leader>x", follow = false } }, function(child)
    child:edit("paper/main.tex")
    equal(true, child:lua([[return vim.fn.maparg("<leader>x", "n", false, true).buffer == 1]]))
    equal("", child:lua([[return vim.fn.maparg(",f", "n")]]))
    equal("", child:lua([[return vim.fn.maparg(",p", "n")]]))
  end)
end)

test("commands are completed and unknown ones are reported", function()
  with_fake({}, function(child)
    equal({ "follow", "format", "log", "pdf", "preview", "restart" }, child:lua([[return vim.fn.getcompletion("Fastex ", "cmdline")]]))
    equal({ "restart" }, child:lua([[return vim.fn.getcompletion("Fastex r", "cmdline")]]))
    child:lua("vim.cmd('Fastex nothing')")
    contains(child:notifications(), "unknown command `nothing`")
    child:lua("vim.cmd('1Fastex log')")
    contains(child:notifications(), "`:Fastex log` takes no range")
  end)
end)

test("formatting asks for the whole buffer or for the lines given", function()
  with_fake({ language_features = true }, function(child)
    child:edit("paper/main.tex")
    child:wait("the server", "return #vim.lsp.get_clients({ bufnr = 0 }) == 1")
    child:lua("vim.cmd('Fastex format')")
    child:wait("the formatted text", "return vim.api.nvim_buf_get_lines(0, 0, 1, false)[1] == '% formatted'")
    equal(1, child:lua("return #_G.fake.messages('textDocument/formatting')"))
    child:lua("vim.cmd('2,3Fastex format')")
    child:wait("the request", "return #_G.fake.messages('textDocument/rangeFormatting') == 1")
    local range = child:lua("return _G.fake.messages('textDocument/rangeFormatting')[1].params.range")
    local first_line_after = range["end"].line + (range["end"].character > 0 and 1 or 0)
    equal({ 1, 0, 3 }, { range.start.line, range.start.character, first_line_after })
    equal("", child:notifications())
  end)
end)

test("formatting says what it needs", function()
  with_fake({}, function(child)
    child:edit("paper/main.tex")
    child:lua("vim.cmd('Fastex format')")
    contains(child:notifications(), "formatting needs `language_features = true`")
    child:lua("vim.cmd.edit('paper/notes.md') vim.bo.filetype = 'markdown' vim.cmd('Fastex format')")
    contains(child:notifications(), "only TeX and BibTeX buffers can be formatted; this one has filetype `markdown`")
  end)
end)

test("another client on the buffer is left alone", function()
  with_fake({}, function(child)
    child:lua([[
      _G.other = { shown = 0 }
      vim.lsp.config("texlab", {
        cmd = function(dispatchers)
          _G.other.dispatchers = dispatchers
          return _G.fake.cmd({ encoding = "utf-16" })(dispatchers)
        end,
        filetypes = { "tex" },
        root_markers = { "fastex.toml" },
        handlers = { ["window/showDocument"] = function() _G.other.shown = _G.other.shown + 1 return { success = true } end },
      })
      vim.lsp.enable("texlab")
      _G.default_handler = vim.lsp.handlers["window/showDocument"]
    ]])
    open_preview(child)
    child:settle()
    child:lua([[_G.other.dispatchers.server_request("window/showDocument", { uri = "file:///x", takeFocus = true })]])
    equal(1, child:lua("return _G.other.shown"))
    equal(0, child:lua("return _G.focused"))
    equal(true, child:lua([[return vim.lsp.handlers["window/showDocument"] == _G.default_handler]]))
    child:lua("vim.cmd('Fastex restart')")
    child:wait("the restart", "return #_G.opened == 2")
    equal(1, child:lua([[return #vim.lsp.get_clients({ bufnr = 0, name = "texlab" })]]))
    equal(3, child:lua("return #_G.fake.servers"))
  end)
end)

local function with_programs(scripts, body)
  if vim.fn.has("mac") == 1 then return "it replaces the browser by a script, which works only on Linux" end
  with_child([[
    local scripts = ...
    local directory = vim.fn.getcwd() .. "/programs"
    vim.fn.mkdir(directory)
    for name, text in pairs(scripts) do
      vim.fn.writefile(vim.split(text, "\n"), directory .. "/" .. name)
      vim.uv.fs_chmod(directory .. "/" .. name, 493)
    end
    vim.env.PATH = directory
    vim.ui.open = function(url) table.insert(_G.opened, url) end
    _G.fake = require("fake")
    require("fastex").setup({ cmd = _G.fake.cmd() })
  ]], { scripts }, body)
end

test("the preview opens in a Chrome app window with a profile of its own", function()
  return with_programs({ ["google-chrome"] = '#!/bin/sh\necho "$@" > "$0.arguments"' }, function(child)
    child:edit("paper/main.tex")
    child:keys(",p")
    child:wait("Chrome", "return vim.uv.fs_stat('programs/google-chrome.arguments') and vim.fn.readfile('programs/google-chrome.arguments')[1]")
    equal(
      ("--user-data-dir=%s --no-first-run --no-default-browser-check --disable-gpu-rasterization --app=http://127.0.0.1:4001/"):format(
        child:lua([[return vim.fn.stdpath("cache") .. "/fastex-preview-chrome"]])
      ),
      child:lua("return vim.fn.readfile('programs/google-chrome.arguments')[1]")
    )
  end)
end)

test("without Chrome the preview opens in the default browser, with a notice", function()
  return with_programs(vim.empty_dict(), function(child)
    open_preview(child)
    equal({ "http://127.0.0.1:4001/" }, child:lua("return _G.opened"))
    contains(child:notifications(), "neither Google Chrome nor Chromium is installed")
  end)
end)

test("the real server previews, follows the cursor, answers a click and serves its log", function()
  local binary = vim.env.FASTEX_BIN
  if not binary then return "FASTEX_BIN is not set" end
  with_child([[
    require("fastex").setup(vim.tbl_extend("force", { cmd = { ..., "lsp" }, format = "plain" }, _G.recording))
  ]], { binary }, function(child)
    child:lua([[
      vim.fn.writefile({ "First paragraph.", "\\vfill\\eject", "Second page.", "\\bye" }, "paper/plain.tex")
      vim.fn.writefile({ "Another document.", "\\bye" }, "paper/another.tex")
      vim.cmd.edit("paper/plain.tex")
      vim.cmd.edit("paper/another.tex")
    ]])
    open_preview(child, "paper/plain.tex")
    local address = child:lua("return _G.opened[1]")
    contains(address, "http://127.0.0.1:")
    local status = child:wait("a build", [[
      local result = vim.system({ "curl", "--silent", ... }):wait()
      local status = result.code == 0 and vim.json.decode(result.stdout)
      return status and #status.pages == 2 and status
    ]], address .. "status")
    equal(true, status.ok)

    child:lua([[_G.browser = require("websocket").connect(...)]], tonumber(address:match(":(%d+)/")))
    child:wait("the document in the browser", [[return _G.browser:last("doc") ~= nil]])
    child:keys("3G")
    local target = child:wait("the second page to be revealed", [[
      local reveal = _G.browser:last("reveal")
      local target = reveal and reveal.targets[1]
      return target and target.page == 1 and target
    ]])

    child:keys("1G")
    child:wait("the first page to be revealed", [[return _G.browser:last("reveal").targets[1].page == 0]])
    child:lua([[
      local target = ...
      _G.browser:send({ t = "open", id = 1, page = target.page, x = target.x + 1, y = target.y + target.h / 2 })
    ]], target)
    child:wait("the source of the click", "return vim.api.nvim_win_get_cursor(0)[1] == 3")
    equal(1, child:lua("return _G.focused"))

    child:lua("vim.cmd('Fastex log')")
    child:wait("the log", [[return vim.api.nvim_buf_get_name(0) == "fastex://log"]])
    contains(child:lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '\\n')"), "plain.tex")

    child:lua("vim.cmd.wincmd('p') vim.cmd('Fastex restart')")
    child:wait("the server to stop", [[return require("fastex").status() == ""]])
    child:wait("the server to return", [[return require("fastex").status() ~= ""]])
    equal({ address }, child:lua("return _G.opened"))
    equal("", child:notifications())
  end)
end)

test("the real server formats a buffer, and only the paragraph of the line given", function()
  local binary = vim.env.FASTEX_BIN
  if not binary then return "FASTEX_BIN is not set" end
  with_child([[
    require("fastex").setup(vim.tbl_extend("force", { cmd = { ..., "lsp" }, language_features = true }, _G.recording))
  ]], { binary }, function(child)
    child:lua([[
      vim.fn.writefile({ "One", "line.", "", "Another", "line.", "", "\\bye" }, "paper/plain.tex")
      vim.cmd.edit("paper/plain.tex")
    ]])
    child:wait("the server", "return #vim.lsp.get_clients({ bufnr = 0 }) == 1")
    local text = "return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '|')"
    child:lua("vim.cmd('4Fastex format')")
    child:wait("the second paragraph", "return vim.api.nvim_buf_line_count(0) == 6")
    equal("One|line.||Another line.||\\bye", child:lua(text))
    child:lua("vim.cmd('Fastex format')")
    child:wait("the first paragraph", "return vim.api.nvim_buf_line_count(0) == 5")
    equal("One line.||Another line.||\\bye", child:lua(text))
    equal("", child:notifications())
  end)
end)

test("the real server formats a BibTeX buffer without a document", function()
  local binary = vim.env.FASTEX_BIN
  if not binary then return "FASTEX_BIN is not set" end
  with_child([[
    require("fastex").setup(vim.tbl_extend("force", { cmd = { ..., "lsp" }, language_features = true }, _G.recording))
  ]], { binary }, function(child)
    child:lua([[
      vim.fn.writefile({ "@book{a, title={A}}" }, "other/refs.bib")
      vim.cmd.edit("other/refs.bib")
    ]])
    child:wait("the server", "return #vim.lsp.get_clients({ bufnr = 0 }) == 1")
    child:lua("vim.cmd('Fastex format')")
    child:wait("the entry", "return vim.api.nvim_buf_line_count(0) == 3")
    equal("@book{a,|  title = {A}|}", child:lua("return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), '|')"))
    equal("", child:notifications())
  end)
end)

test("the real server makes a PDF of the written files", function()
  local binary = vim.env.FASTEX_BIN
  if not binary then return "FASTEX_BIN is not set" end
  with_child([[
    require("fastex").setup(vim.tbl_extend("force", { cmd = { ..., "lsp" }, output_directory = "out" }, _G.recording))
  ]], { binary }, function(child)
    child:lua([[
      vim.fn.writefile({ "Saved.", "\\bye" }, "paper/plain.tex")
      vim.cmd.edit("paper/plain.tex")
      vim.api.nvim_buf_set_lines(0, 0, 0, false, { "Added \\nothing." })
      vim.cmd("Fastex pdf")
    ]])
    child:wait("the PDF", "return #_G.pdfs == 1")
    equal({ { child:path("paper/out/plain.pdf"), 2, child:path("paper/plain.tex") } }, child:lua("return _G.pdfs"))
    equal({ { "plain.tex", 1, "Undefined control sequence." } }, quickfix(child))
    equal(1, vim.fn.filereadable(child:path("paper/out/plain.synctex.gz")))
  end)
end)

print(("%d passed, %d failed, %d skipped"):format(passed, failed, skipped))
os.exit(failed == 0 and 0 or 1)
