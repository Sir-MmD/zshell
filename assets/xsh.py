# Runs a script and gives it the objects it talks to the terminal with.
import json, os, socket, sys, threading, time, traceback


class _Line:
    """Questions to Zshell and its answers, one at a time."""

    def __init__(self):
        where = os.environ.pop("ZSHELL_SCRIPT")
        if ":" in where:
            # Windows: a port of this computer, and a word that proves who is calling.
            port, word = where.split(":")
            line = socket.create_connection(("127.0.0.1", int(port)))
            line.sendall((word + "\n").encode())
        else:
            line = socket.socket(fileno=int(where))
        self.file = line.makefile("rw", encoding="utf-8", newline="\n")
        self.lock = threading.Lock()

    def __call__(self, what, *args):
        with self.lock:
            self.file.write(json.dumps([what, list(args)]) + "\n")
            self.file.flush()
            answer = self.file.readline()
        if not answer:
            os._exit(0)
        done, value = json.loads(answer)
        if not done:
            raise RuntimeError(value)
        return value


_ask = _Line()


class _Path(str):
    """A path that can also be called to change it, as in LogFilePath("...")."""

    def __call__(self, path):
        _ask("LogFilePath=", str(path))


def _property(name, writable=False):
    return property(lambda self: _ask(name), (lambda self, value: _ask(name + "=", value)) if writable else None)


class Screen:
    Synchronous = False
    CurrentRow = _property("CurrentRow")
    CurrentRowInScreen = _property("CurrentRowInScreen")
    CurrentColumn = _property("CurrentColumn")
    Rows = _property("Rows")
    Columns = _property("Columns")

    def Send(self, text): _ask("Send", str(text))
    def WaitForString(self, text): _ask("WaitForStrings", [str(text)], 0)
    def WaitForStrings(self, texts, timeout=0): return _ask("WaitForStrings", [texts] if isinstance(texts, str) else [str(t) for t in texts], timeout)
    def Get(self, row, column, last_row, last_column): return _ask("Get", row, column, last_row, last_column)
    def Clear(self): _ask("Clear", True, True)
    def ClearScreen(self): _ask("Clear", True, False)
    def ClearBuffer(self): _ask("Clear", False, True)
    def IsAltScreen(self): return _ask("IsAltScreen")
    def GetClipboardText(self): return _ask("GetClipboardText")
    def SetClipboardText(self, text): _ask("SetClipboardText", str(text))
    def Encrypt(self, text): return _ask("Encrypt", str(text))
    def Decrypt(self, text): return _ask("Decrypt", str(text))


class Session:
    Connected = _property("Connected")
    LocalAddress = _property("LocalAddress")
    RemoteAddress = _property("RemoteAddress")
    RemotePort = _property("RemotePort")
    Path = _property("Path")
    Logging = _property("Logging")
    LogFilePath = property(lambda self: _Path(_ask("LogFilePath")), lambda self, path: _ask("LogFilePath=", str(path)))
    TabText = _property("TabText", True)
    SessionName = _property("SessionName")
    UserName = _property("UserName")
    Description = _property("Description")
    ScriptFolderPath = _property("ScriptFolderPath")

    def Open(self, session): _ask("Open", str(session))
    def Close(self): _ask("Close")
    def Sleep(self, milliseconds): time.sleep(max(float(milliseconds), 0) / 1000)
    def StartLog(self): _ask("StartLog")
    def StopLog(self): _ask("StopLog")
    def IsUtf8(self): return _ask("IsUtf8")
    def SelectTabName(self, name): return _ask("SelectTabName", str(name))
    def GetArgumentList(self): return list(sys.argv[1:])
    def GetArgumentCount(self): return len(sys.argv) - 1

    def AddTunneling(self, kind, source, port, target, target_port, local_only=False):
        return _ask("AddTunneling", int(kind), str(source), int(port), str(target), int(target_port), bool(local_only))

    def DeleteTunneling(self, kind, source, port): return _ask("DeleteTunneling", int(kind), str(source), int(port))


class Dialog:
    def MsgBox(self, text): return _ask("MessageBox", str(text), "", 0)
    Msgbox = MsgBox
    def MessageBox(self, text, title="", kind=0): return _ask("MessageBox", str(text), str(title), int(kind))
    def Prompt(self, text, title="", value="", hidden=False): return _ask("Prompt", str(text), str(title), str(value), bool(hidden))


class _Xsh:
    Screen, Session, Dialog = Screen(), Session(), Dialog()


def _run():
    del sys.argv[0]
    path = sys.argv[0]
    xsh = _Xsh()
    sys.modules["xsh"] = xsh
    sys.path.insert(0, os.path.dirname(os.path.abspath(path)))
    space = {"__name__": "__main__", "__file__": path, "__builtins__": __builtins__, "xsh": xsh}
    try:
        with open(path, "rb") as file:
            exec(compile(file.read(), path, "exec"), space)
        if callable(space.get("Main")):
            space["Main"]()
    except SystemExit:
        raise
    except BaseException as problem:
        # Only the part that belongs to the script.
        frames = [f for f in traceback.extract_tb(problem.__traceback__) if f.filename == path]
        where = f"line {frames[-1].lineno}: " if frames else ""
        if isinstance(problem, SyntaxError) and problem.filename == path:
            where = f"line {problem.lineno}: "
        sys.stderr.write(f"{where}{type(problem).__name__}: {problem}\n")
        sys.exit(1)


_run()
