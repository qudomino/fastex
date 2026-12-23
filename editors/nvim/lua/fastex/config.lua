local M = {}

local defaults = {
  cmd = { "fastex", "lsp" },
  language_features = false,
  keys = { preview = "<localleader>p", follow = "<localleader>f" },
}

local function rule(accepts, expected)
  return { accepts = accepts, expected = expected }
end

local function of_type(name)
  return rule(function(value) return type(value) == name end, "a " .. name)
end

local rules = {
  cmd = rule(function(value)
    return type(value) == "function" or (vim.islist(value) and type(value[1]) == "string")
  end, "a list of the executable and its arguments, or a function"),
  main = of_type("string"),
  format = rule(function(value) return value == "latex" or value == "plain" end, '"latex" or "plain"'),
  output_directory = of_type("string"),
  debounce_ms = rule(function(value)
    return type(value) == "number" and value >= 0 and value % 1 == 0
  end, "a whole number of milliseconds"),
  language_features = of_type("boolean"),
  keys = of_type("table"),
  open = of_type("function"),
  focus = of_type("function"),
  open_pdf = of_type("function"),
}

local key_rule = rule(function(value) return type(value) == "string" or value == false end, "a key or false")
local key_rules = { preview = key_rule, follow = key_rule }

local function check(given, known, prefix)
  for name, value in vim.spairs(given) do
    local expectation = known[name]
    if not expectation then
      local names = vim.tbl_keys(known)
      table.sort(names)
      error(("fastex: unknown option `%s%s`; the options are %s"):format(prefix, name, table.concat(names, ", ")), 0)
    end
    if not expectation.accepts(value) then
      error(("fastex: `%s%s` must be %s, not %s"):format(prefix, name, expectation.expected, vim.inspect(value)), 0)
    end
  end
end

M.options = vim.deepcopy(defaults)

function M.set(given)
  given = given or {}
  check(given, rules, "")
  check(given.keys or {}, key_rules, "keys.")
  M.options = vim.tbl_deep_extend("force", vim.deepcopy(defaults), given)
end

local function absolute(path, root)
  path = vim.fs.normalize(path)
  return vim.startswith(path, "/") and path or vim.fs.joinpath(root or vim.fn.getcwd(), path)
end

function M.initialization_options(root)
  local options = M.options
  return {
    debounceMs = options.debounce_ms,
    main = options.main and absolute(options.main, root),
    format = options.format,
    outputDirectory = options.output_directory,
    languageFeatures = options.language_features,
  }
end

return M
