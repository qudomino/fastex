local message = require("fastex.message")

local M = {}

local BROWSERS = {
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "google-chrome",
  "google-chrome-stable",
  "chromium",
  "chromium-browser",
}

local SKIM = "/Applications/Skim.app/Contents/SharedSupport/displayline"

local function open_in_default_browser(url)
  vim.notify_once(
    "fastex: neither Google Chrome nor Chromium is installed, so the preview opens in the default browser. "
      .. 'Install one of them, or set `open` in require("fastex").setup().',
    vim.log.levels.WARN
  )
  local _, err = vim.ui.open(url)
  if err then message.error("cannot open a browser: %s. The preview is at %s", err, url) end
end

function M.open(url)
  local browser = vim.iter(BROWSERS):find(function(name) return vim.fn.executable(name) == 1 end)
  if not browser then return open_in_default_browser(url) end
  vim.system({
    browser,
    "--user-data-dir=" .. vim.fs.joinpath(vim.fn.stdpath("cache"), "fastex-preview-chrome"),
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-gpu-rasterization",
    "--app=" .. url,
  }, { detach = true, stdout = false, stderr = false }, vim.schedule_wrap(function(result)
    if result.code ~= 0 and result.signal == 0 then
      message.error("%s exited with code %d. The preview is at %s", browser, result.code, url)
    end
  end))
end

function M.open_pdf(path, line, file)
  if vim.fn.has("mac") == 0 or vim.fn.executable(SKIM) == 0 then
    local _, err = vim.ui.open(path)
    if err then message.error("cannot open %s: %s", path, err) end
    return
  end
  vim.system({ SKIM, "-r", tostring(line), path, file }, { text = true }, vim.schedule_wrap(function(result)
    if result.code ~= 0 then message.error("cannot show %s in Skim: %s", path, vim.trim(result.stderr or "")) end
  end))
end

function M.focus_terminal()
  if vim.env.TERM_PROGRAM ~= "ghostty" then return end
  -- The terminal's tty is that of the TUI process, the parent of this one.
  vim.system({ "ps", "-o", "tty=", "-p", tostring(vim.uv.os_getppid()) }, { text = true }, function(ps)
    local tty = vim.trim(ps.stdout or "")
    if ps.code ~= 0 or not tty:match("^ttys%d+$") then return end
    local script = ('tell application "Ghostty" to focus (first terminal whose tty is "/dev/%s")'):format(tty)
    vim.system({ "osascript", "-e", script }, { text = true }, vim.schedule_wrap(function(result)
      if result.code ~= 0 then
        message.warn("cannot focus the Ghostty terminal: %s", vim.trim(result.stderr or ""))
      end
    end))
  end)
end

return M
