"""Runs a command in a terminal of the given size, joined to standard input and output."""

import fcntl
import os
import pty
import select
import struct
import sys
import termios

columns, rows, command = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
pid, terminal = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.environ["COLORTERM"] = "truecolor"
    os.execvp(command[0], command)
fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
while True:
    ready, _, _ = select.select([0, terminal], [], [])
    for source, target in ((0, terminal), (terminal, 1)):
        if source not in ready:
            continue
        try:
            data = os.read(source, 65536)
        except OSError:
            data = b""
        if not data:
            os.close(terminal)
            sys.exit()
        os.write(target, data)
