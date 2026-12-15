"""Embedded in the SSH launcher. argv[1] is the last installed tunnel port."""
import hashlib
import hmac
import http.client
import json
import os
import secrets
import signal
import subprocess
import sys
import time

NAMES = ("maiterm", "maiterm-dev")


def identify(port):
    # The shell can carry a prediction and the installer can belong to a
    # different machine. Never give either listener a token to test ownership.
    if not port or len(port) > 5 or not port.isascii() or not port.isdigit() or not 0 < int(port) <= 65535:
        return None
    nonce = secrets.token_hex(16)
    conn = http.client.HTTPConnection("127.0.0.1", int(port), timeout=1)
    try:
        conn.request("GET", "/codex-bridge/" + nonce)
        response = conn.getresponse()
        if response.status != 200:
            return None
        answer = response.read(65)
        for name in NAMES:
            challenge = "maiterm-codex-v1:{}:{}:{}".format(nonce, name, os.environ["MAITERM_AUTH"])
            if hmac.compare_digest(answer, hashlib.sha256(challenge.encode()).hexdigest().encode()):
                return name
    except (OSError, http.client.HTTPException):
        pass
    finally:
        conn.close()
    return None


def route():
    ports = list(dict.fromkeys([os.environ.get("MAITERM_PORT"), sys.argv[1]]))
    # An automatic resume can get here just before the forward opens.
    deadline = time.monotonic() + 2
    while True:
        for port in ports:
            name = identify(port)
            if name:
                return name, str(int(port))
        if time.monotonic() >= deadline:
            return None, "unavailable"
        time.sleep(0.3)


def entries():
    home = os.environ.get("CODEX_HOME") or os.path.expanduser("~/.codex")
    try:
        import tomllib
        with open(os.path.join(home, "config.toml"), "rb") as config:
            return tomllib.load(config).get("mcp_servers", {})
    except ImportError:
        # Older Python on the host. Ask Codex about these two entries only.
        result = {}
        for name in NAMES:
            try:
                raw = subprocess.check_output(["codex", "mcp", "get", name, "--json"],
                                              stderr=subprocess.DEVNULL, timeout=2)
                result[name] = json.loads(raw)["transport"]
            except (OSError, subprocess.SubprocessError, ValueError, KeyError):
                pass
        return result
    except (OSError, ValueError):
        return {}


# Bound the entire probe even if an unrelated service trickles a reply.
class ProbeDeadline(Exception):
    pass


def timed_out(*_):
    raise ProbeDeadline


signal.signal(signal.SIGALRM, timed_out)
signal.alarm(4)
try:
    server, port = route()
except ProbeDeadline:
    server, port = None, "unavailable"
finally:
    signal.alarm(0)
    signal.signal(signal.SIGALRM, signal.SIG_DFL)
os.environ["MAITERM_CODEX_INSTALLED_PORT"] = sys.argv[1]
os.environ["MAITERM_CODEX_ROUTE"] = port
if server:
    os.environ["MAITERM_PORT"] = port
else:
    print("maiTerm could not verify the SSH forward. Starting Codex without the bridge.", file=sys.stderr)

args = ["codex"]
configured = entries()
for name in NAMES:
    entry = configured.get(name, {})
    # Codex merges dotted overrides with existing tables. Never add a URL
    # to a stdio command or create a disabled entry without a transport.
    if entry.get("command"):
        continue
    key = "mcp_servers." + name
    if name == server:
        args.extend(["-c", key + '={url="http://127.0.0.1:' + port +
                     '/mcp",env_http_headers={x-maiterm-authorization="MAITERM_AUTH",x-maiterm-tab="MAITERM_TAB_ID"}}'])
    elif (entry.get("env_http_headers") or {}).get("x-maiterm-tab") == "MAITERM_TAB_ID":
        args.extend(["-c", key + ".enabled=false"])
os.execvp("codex", args + sys.argv[2:])
