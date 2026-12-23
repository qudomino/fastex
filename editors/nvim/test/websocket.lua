local bit = require("bit")

local M = {}
M.__index = M

local function decode(buffer)
  if #buffer < 2 then return nil end
  local opcode = bit.band(buffer:byte(1), 0x0f)
  local length, start = bit.band(buffer:byte(2), 0x7f), 3
  local extended = length == 126 and 2 or length == 127 and 8 or 0
  if #buffer < 2 + extended then return nil end
  if extended > 0 then
    length = 0
    for index = 3, 2 + extended do length = length * 256 + buffer:byte(index) end
    start = 3 + extended
  end
  if #buffer < start + length - 1 then return nil end
  return opcode, buffer:sub(start, start + length - 1), buffer:sub(start + length)
end

function M.connect(port)
  local client = setmetatable({ socket = assert(vim.uv.new_tcp()), received = {} }, M)
  local buffer, upgraded = "", false
  client.socket:connect("127.0.0.1", port, function(err)
    assert(not err, err)
    client.socket:read_start(function(_, data)
      buffer = buffer .. (data or "")
      if not upgraded then
        local _, finish = buffer:find("\r\n\r\n", 1, true)
        if not finish then return end
        assert(buffer:match("^HTTP/1.1 101"), buffer)
        upgraded, buffer = true, buffer:sub(finish + 1)
      end
      local opcode, payload, rest = decode(buffer)
      while opcode do
        buffer = rest
        if opcode == 1 then table.insert(client.received, vim.json.decode(payload)) end
        opcode, payload, rest = decode(buffer)
      end
    end)
    client.socket:write(table.concat({
      "GET /ws HTTP/1.1",
      "Host: 127.0.0.1:" .. port,
      "Connection: Upgrade",
      "Upgrade: websocket",
      "Sec-WebSocket-Version: 13",
      "Sec-WebSocket-Key: ZmFzdGV4LW52aW0tdGVzdA==",
      "\r\n",
    }, "\r\n"))
  end)
  return client
end

function M:send(message)
  local payload = vim.json.encode(message)
  assert(#payload < 126)
  self.socket:write(string.char(0x81, bit.bor(0x80, #payload), 0, 0, 0, 0) .. payload)
end

function M:last(kind)
  return vim.iter(self.received):rfind(function(message) return message.t == kind end)
end

return M
