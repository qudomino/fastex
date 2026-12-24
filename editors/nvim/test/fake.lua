local M = { sent = {}, servers = {}, port = 4000 }

local function answer(server, method)
  if method == "initialize" then
    return nil, {
      capabilities = {
        positionEncoding = server.encoding,
        textDocumentSync = { openClose = true, change = 2 },
        documentFormattingProvider = true,
        documentRangeFormattingProvider = true,
      },
    }
  elseif method == "fastex/preview" then
    return nil, { url = ("http://127.0.0.1:%d/"):format(server.port) }
  elseif method == "fastex/pdf" then
    local reply = table.remove(server.pdf, 1)
    return reply.error, reply.result
  elseif method == "textDocument/formatting" then
    local start = { line = 0, character = 0 }
    return nil, { { range = { start = start, ["end"] = start }, newText = "% formatted\n" } }
  elseif method == "textDocument/rangeFormatting" then
    return nil, {}
  elseif method == "shutdown" then
    return nil, vim.NIL
  end
  return { code = -32601, message = "not handled: " .. method }
end

function M.cmd(options)
  options = options or {}
  return function(dispatchers)
    M.port = M.port + 1
    local server = {
      port = options.port or M.port,
      encoding = options.encoding or "utf-8",
      pdf = options.pdf or {},
      dispatchers = dispatchers,
      closing = false,
    }
    table.insert(M.servers, server)

    function server.exit(code, signal)
      if server.closing then return end
      server.closing = true
      dispatchers.on_exit(code, signal)
    end

    local function record(method, params)
      table.insert(M.sent, { server = #M.servers, method = method, params = params })
    end

    local id = 0
    return {
      request = function(method, params, callback)
        id = id + 1
        record(method, params)
        local request = id
        vim.schedule(function()
          if server.closing then return end
          if method == "initialize" and options.exit_on_start then return server.exit(options.exit_on_start, 0) end
          local err, result = answer(server, method)
          callback(err, result, request)
        end)
        return true, request
      end,
      notify = function(method, params)
        if server.closing then return false end
        record(method, params)
        if method == "exit" then vim.schedule(function() server.exit(0, 0) end) end
        return true
      end,
      is_closing = function() return server.closing end,
      terminate = function() server.exit(0, 15) end,
    }
  end
end

function M.messages(method)
  return vim.iter(M.sent):filter(function(message) return message.method == method end):totable()
end

function M.reveals()
  return vim.iter(M.messages("fastex/reveal")):map(function(message)
    local position = message.params ~= vim.NIL and message.params.position
    return position and { position.line, position.character } or "none"
  end):totable()
end

function M.show_document(uri, line, character)
  local position = { line = line, character = character }
  return M.servers[#M.servers].dispatchers.server_request("window/showDocument", {
    uri = uri,
    takeFocus = true,
    selection = { start = position, ["end"] = position },
  })
end

function M.serve_http(bodies)
  local listener = assert(vim.uv.new_tcp())
  assert(listener:bind("127.0.0.1", 0))
  listener:listen(8, function()
    local socket = assert(vim.uv.new_tcp())
    listener:accept(socket)
    local request = ""
    socket:read_start(function(_, data)
      request = request .. (data or "")
      local path = request:match("^GET (%S+) HTTP/1%.1\r\n.*\r\n\r\n$")
      if not path then return end
      socket:read_stop()
      local body = bodies[path]
      local head = body and "HTTP/1.1 200 OK" or "HTTP/1.1 404 Not Found"
      local response = ("%s\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s"):format(head, #(body or ""), body or "")
      socket:write(response, function() socket:close() end)
    end)
  end)
  return listener:getsockname().port
end

return M
