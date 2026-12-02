#!/usr/bin/env python3
"""Record the raw bytes a terminal receives from Claude Code, for the pop panels fixtures.

Usage: record.py <name> <rows> <cols> [--tmux] [--env=NAME=VALUE ...] [--out=<log name>] [-- claude args]

The recording runs Claude Code (model haiku) in a scratch git repository
(/data/loupe-fixtures/work, one small text file), never in a real project.
Each <name> has its own script below. The log holds every byte up to the
snapshot; then Claude Code is killed with SIGTERM, without Ctrl-C, so the
log ends on the alternate screen. With --tmux the program runs inside the
pi-gate tmux settings, so the bytes pass through tmux as on the iMac tabs.
"""
import fcntl, os, pty, re, select, signal, struct, subprocess, sys, termios, time

WORK = '/data/loupe-fixtures/work'
HERE = os.path.dirname(os.path.abspath(__file__))
TMUX_SOCKET = 'loupe-fixture'

SCRIPTS = {}


def script(name):
    def register(fn):
        SCRIPTS[name] = fn
        return fn
    return register


class Session:
    def __init__(self, rows, cols, argv, log_path, extra_env):
        self.log = open(log_path, 'wb')
        self.recording = True
        self.pending = b''
        env = {k: v for k, v in os.environ.items()
               if not k.startswith('CLAUDE')}
        env['TERM'] = 'xterm-256color'
        env['COLORTERM'] = 'truecolor'
        env.update(extra_env)
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(WORK)
            os.execvpe(argv[0], argv, env)
        self.pid, self.fd = pid, fd
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
        self.last_output = time.time()

    def _answer(self, data):
        """Answer the queries a terminal answers, so Claude Code does not stall."""
        self.pending += data
        replies = [
            (b'\x1b]11;?', b'\x1b]11;rgb:2525/6565/7575\x1b\\'),
            (b'\x1b]10;?', b'\x1b]10;rgb:cdcd/d6d6/f4f4\x1b\\'),
            (b'\x1b[6n', b'\x1b[1;1R'),
            (b'\x1b[c', b'\x1b[?62;4c'),
            (b'\x1b[0c', b'\x1b[?62;4c'),
        ]
        cut = 0
        for query, reply in replies:
            for m in re.finditer(re.escape(query), self.pending):
                os.write(self.fd, reply)
                cut = max(cut, m.end())
        self.pending = self.pending[cut:][-16:]

    def pump(self, secs):
        end = time.time() + secs
        while time.time() < end:
            r, _, _ = select.select([self.fd], [], [], 0.1)
            if not r:
                continue
            try:
                d = os.read(self.fd, 65536)
            except OSError:
                return
            if not d:
                return
            if self.recording:
                self.log.write(d)
            self.last_output = time.time()
            self._answer(d)

    def settle(self, quiet=3.0, limit=90.0):
        """Pump until the program has printed nothing for `quiet` seconds."""
        end = time.time() + limit
        self.pump(0.5)
        while time.time() < end and time.time() - self.last_output < quiet:
            self.pump(0.2)

    def send(self, data, pause=0.4):
        os.write(self.fd, data)
        self.pump(pause)

    def type_line(self, text):
        """Type a message and submit it."""
        self.send(text.encode())
        self.send(b'\r', 0.3)

    def paste(self, text):
        self.send(b'\x1b[200~' + text.encode() + b'\x1b[201~', 1.0)

    def snapshot_and_kill(self):
        self.recording = False
        self.log.close()
        try:
            os.kill(self.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        subprocess.run(['tmux', '-L', TMUX_SOCKET, 'kill-server'],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(20):
            try:
                done, _status = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                return
            if done:
                return
            time.sleep(0.1)
        os.kill(self.pid, signal.SIGKILL)
        os.waitpid(self.pid, 0)


def start(s):
    """Wait for Claude Code to start; accept the folder trust prompt if shown."""
    s.settle(quiet=3.0, limit=40)
    s.log.flush()
    if b'Security guide' in open(s.log.name, 'rb').read():
        # the folder trust prompt starts on "No, exit": move to "Yes, I trust this folder"
        s.send(b'\x1b[B', 0.5)
        s.send(b'\r', 0.5)
    s.settle(quiet=3.0, limit=40)


def one_exchange(s):
    s.type_line('reply with only the word ok')
    s.settle()


@script('one-line')
def _(s):
    start(s)
    one_exchange(s)


@script('tmux')
def _(s):
    start(s)
    one_exchange(s)


@script('tool-call')
def _(s):
    start(s)
    s.send(b'Use the Bash tool to run ls in this folder.\\', 0.5)
    s.send(b'\r', 0.5)
    s.send(b'Then reply with only the word done.', 0.5)
    s.send(b'\r', 0.3)
    s.settle(quiet=4.0)


@script('diff')
def _(s):
    start(s)
    s.type_line('In notes.txt change the word hello to goodbye, using the Edit tool. Then reply with only the word done.')
    s.settle(quiet=4.0)
    # Claude Code collapses an edit to one summary line; Ctrl+O expands the transcript with the diff.
    s.send(b'\x0f', 1.0)
    s.settle(quiet=3.0)


@script('multiline-paste')
def _(s):
    start(s)
    s.paste('first pasted line\nsecond pasted line\nthird pasted line')
    s.settle(quiet=2.0)


@script('cutoff')
def _(s):
    start(s)
    s.type_line('Print the numbers 1 to 30 as plain text, one per line, in your reply, with no other words.')
    s.settle(quiet=4.0)
    s.type_line('reply with only the word ok')
    s.settle(quiet=4.0)


@script('dialog')
def _(s):
    start(s)
    one_exchange(s)
    s.type_line('Use the Bash tool to run: touch created-by-fixture.txt')
    s.settle(quiet=4.0, limit=60)


@script('picker')
def _(s):
    start(s)
    one_exchange(s)
    s.send(b'/model', 1.0)
    s.send(b'\r', 0.5)
    s.settle(quiet=3.0)


@script('shell')
def _(s):
    s.settle(quiet=2.0, limit=10)
    s.type_line('ls -la /')
    s.settle(quiet=2.0, limit=10)


def main():
    args = sys.argv[1:]
    extra = []
    if '--' in args:
        i = args.index('--')
        args, extra = args[:i], args[i + 1:]
    use_tmux = '--tmux' in args
    extra_env = dict(a[len('--env='):].split('=', 1) for a in args if a.startswith('--env='))
    out = next((a[len('--out='):] for a in args if a.startswith('--out=')), None)
    args = [a for a in args if a != '--tmux' and not a.startswith(('--env=', '--out='))]
    if len(args) != 3 or args[0] not in SCRIPTS:
        sys.exit(__doc__)
    name, rows, cols = args[0], int(args[1]), int(args[2])
    if name == 'shell':
        argv = ['bash', '--noprofile', '--norc']
    else:
        argv = ['claude', '--model', 'haiku'] + extra
    if use_tmux:
        argv = ['tmux', '-L', TMUX_SOCKET, '-f', os.path.expanduser('~/.pi-gate/tmux.conf'),
                'new-session'] + argv
    s = Session(rows, cols, argv, os.path.join(HERE, (out or name) + '.log'), extra_env)
    try:
        SCRIPTS[name](s)
    finally:
        s.snapshot_and_kill()


if __name__ == '__main__':
    main()
