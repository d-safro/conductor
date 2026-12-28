# yt-dlp kept warm (src/catalog/warm.rs): Python and yt-dlp are loaded once, and each run Conductor asks for is a
# copy of this process (fork), so it starts at once instead of loading them again. A run is exactly what the same
# command line would do (yt_dlp.main with its arguments); its output and errors go to two sockets Conductor listens
# on, and its exit code is said here when it ends.
#
#   python -c <this> <yt-dlp's own script> <seconds unused before it ends>
#
# Asked on stdin, one JSON object a line: {"id", "argv", "out", "err"} (out, err: the sockets' paths). Answers on
# stdout, one a line: {"ready": version} once, then {"id", "pid"} when a run has begun and {"pid", "exit"} when it
# has ended. It ends when stdin closes (Conductor is gone) or nothing was asked for that long.
import json, os, select, signal, socket, sys, traceback, zipfile

script = os.path.abspath(sys.argv[1])
idle = float(sys.argv[2])
# yt-dlp as one file (a zip of its code), or run from its source folder; installed, it's found as it is
if zipfile.is_zipfile(script):
    sys.path.insert(0, script)
elif os.path.isfile(os.path.join(os.path.dirname(script), "yt_dlp", "__init__.py")):
    sys.path.insert(0, os.path.dirname(script))

import yt_dlp

try:
    import yt_dlp.extractor.youtube  # what every run here uses: loaded once, not by each run
except Exception:
    pass
try:
    from yt_dlp.version import __version__ as version
except Exception:
    version = "?"

wake_r, wake_w = os.pipe()
os.set_blocking(wake_r, False)
os.set_blocking(wake_w, False)
signal.set_wakeup_fd(wake_w)
signal.signal(signal.SIGCHLD, lambda *_: None)


def say(v):
    sys.stdout.write(json.dumps(v) + "\n")
    sys.stdout.flush()


def connect(path):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(path)
    return s


def child(req):
    """The run itself, in the copy: its output to Conductor's sockets, then yt-dlp as the command line would be."""
    code = 1
    try:
        signal.set_wakeup_fd(-1)
        signal.signal(signal.SIGCHLD, signal.SIG_DFL)
        os.setsid()  # its own group: stopping it stops what it started too (ffmpeg, deno)
        out, err = connect(req["out"]), connect(req["err"])
        null = os.open(os.devnull, os.O_RDONLY)
        os.dup2(null, 0)
        os.dup2(out.fileno(), 1)
        os.dup2(err.fileno(), 2)
        for fd in (null, wake_r, wake_w):
            os.close(fd)
        out.close()
        err.close()
        sys.argv = ["yt-dlp"] + req["argv"]
        try:
            yt_dlp.main(req["argv"])
            code = 0
        except SystemExit as e:
            if e.code is None:
                code = 0
            elif isinstance(e.code, int):
                code = e.code
            else:
                sys.stderr.write(f"{e.code}\n")
                code = 1
    except BaseException:
        traceback.print_exc()
    finally:
        try:
            sys.stdout.flush()
            sys.stderr.flush()
        finally:
            os._exit(code)


def reap(running):
    while running:
        try:
            pid, status = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            running.clear()
            return
        if pid == 0:
            return
        running.discard(pid)
        say({"pid": pid, "exit": os.waitstatus_to_exitcode(status)})


say({"ready": version})
running, pending = set(), b""
while True:
    try:
        ready, _, _ = select.select([0, wake_r], [], [], None if running else idle)
    except InterruptedError:
        continue
    if not ready and not running:
        break  # unused for a while: Conductor starts it again when it's needed
    if wake_r in ready:
        try:
            while os.read(wake_r, 4096):
                pass
        except BlockingIOError:
            pass
    reap(running)
    if 0 in ready:
        chunk = os.read(0, 1 << 16)
        if not chunk:
            break  # Conductor is gone
        pending += chunk
        while b"\n" in pending:
            line, pending = pending.split(b"\n", 1)
            if not line.strip():
                continue
            req = json.loads(line)
            pid = os.fork()
            if pid == 0:
                child(req)
            running.add(pid)
            say({"id": req["id"], "pid": pid})
# what's still running goes on by itself (Conductor stops it if it needs to)
