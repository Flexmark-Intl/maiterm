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
    if not port or len(port) > 5 or not all("0" <= c <= "9" for c in port) or not 0 < int(port) <= 65535:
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


def config_options(args):
    # Query the same profile and working directory as the interactive CLI.
    options = []
    args = iter(args)
    for arg in args:
        if arg == "--":
            break
        if arg in ("-p", "--profile", "-C", "--cd", "-c", "--config"):
            options.extend([arg, next(args, "")])
        elif arg.startswith(("--profile=", "--cd=", "--config=", "-p", "-C", "-c")):
            options.append(arg)
        elif arg in ("--enable", "--disable", "-i", "--image", "-m", "--model",
                     "--local-provider", "-s", "--sandbox", "--add-dir", "-a",
                     "--ask-for-approval", "--remote-auth-token-env"):
            next(args, None)
    return options


def entry(name, options):
    # Let Codex resolve its own config layers, including BOMs and profiles.
    # 'get' reads one transport without starting any MCP servers. Its output
    # can include credentials, so never print it or pass it on the command line.
    try:
        result = subprocess.run(["codex"] + options + ["mcp", "get", name, "--json"],
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, timeout=2)
        if result.returncode:
            missing = "Error: No MCP server named '{}' found.".format(name).encode()
            return "absent" if result.stderr.strip().splitlines()[-1:] == [missing] else "unknown"
        data = json.loads(result.stdout)
        if data["name"] == name:
            transport = data["transport"]
            if transport["type"] == "stdio":
                return "stdio"
            if transport["type"] == "streamable_http":
                return "http"
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError):
        pass
    return "unknown"


# Bound the entire probe even if an unrelated service trickles a reply.
class ProbeDeadline(Exception):
    pass


def timed_out(*_):
    raise ProbeDeadline


signal.signal(signal.SIGALRM, timed_out)
signal.alarm(4)
try:
    server, port = route() if os.environ.get("MAITERM_AUTH") else (None, "unavailable")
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

user_args = sys.argv[2:]
options = config_options(user_args)
overrides = []
for name in NAMES:
    kind = entry(name, options)
    if kind == "stdio":
        continue
    key = "mcp_servers." + name
    if kind == "unknown":
        print("maiTerm could not read the Codex entry for " + name + ". Disabling it.", file=sys.stderr)
    if name == server and kind != "unknown":
        overrides.extend(["-c", key + '={url="http://127.0.0.1:' + port +
                          '/mcp",env_http_headers={x-maiterm-authorization="MAITERM_AUTH",x-maiterm-tab="MAITERM_TAB_ID"}}'])
    else:
        # Cover both reserved HTTP names even if setup replaces the file
        # after this lookup. Old entries lack a tab header. Codex requires
        # a transport even for disabled entries that don't exist yet.
        overrides.extend(["-c", key + '={enabled=false,url="http://127.0.0.1:1/mcp"}'])

# Codex merges -c options in order. A user-supplied URL must never inherit
# the authorization header intended for the verified listener. Respect the
# literal prompt delimiter even if the prompt itself looks like an option.
end = user_args.index("--") if "--" in user_args else len(user_args)
os.execvp("codex", ["codex"] + user_args[:end] + overrides + user_args[end:])
