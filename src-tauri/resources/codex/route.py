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


def managed_http(transport):
    # Dotted overrides preserve the user's tool policy, but also merge
    # any unrelated credentials into the new destination. Only redirect
    # transports with the header shapes maiTerm itself has installed.
    headers = transport.get("http_headers") or {}
    env = transport.get("env_http_headers") or {}
    allowed = {"x-maiterm-authorization": "MAITERM_AUTH", "x-maiterm-tab": "MAITERM_TAB_ID"}
    return (isinstance(headers, dict) and set(headers) <= {"x-maiterm-authorization"}
            and isinstance(env, dict) and env.items() <= allowed.items()
            and not any(value for key, value in transport.items()
                        if key not in ("type", "url", "http_headers", "env_http_headers")))


def lookup(args):
    return subprocess.run(["codex"] + options + args, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          timeout=2, cwd=directory or None, env=lookup_env)


def entry(name):
    # Let Codex resolve its own config layers, including BOMs and profiles.
    # 'get' reads one transport without starting any MCP servers. Its output
    # can include credentials, so never print it or pass it on the command line.
    try:
        result = lookup(["mcp", "get", name, "--json"])
        if result.returncode:
            missing = "Error: No MCP server named '{}' found.".format(name).encode()
            return "absent" if result.stderr.strip().splitlines()[-1:] == [missing] else "unknown"
        data = json.loads(result.stdout)
        if data["name"] == name:
            transport = data["transport"]
            if transport["type"] == "stdio":
                return "stdio"
            if transport["type"] == "streamable_http":
                return "http" if managed_http(transport) else "conflict"
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError):
        pass
    return "unknown"


def needs_transport(key):
    # A timeout says nothing about existence. Ask the config validator
    # whether disabling this name would create a transportless table.
    try:
        # mcp get validates the entire profile, even when asked about
        # another name. features list rejects named profiles.
        result = lookup(["-c", key + ".enabled=false", "mcp", "get", "maiterm-validation", "--json"])
        return (result.returncode != 0 and b"invalid transport" in result.stderr
                and ("in `" + key + "`").encode() in result.stderr)
    except (OSError, subprocess.SubprocessError):
        return False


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

# ssh.sh passes the original argv, then just the options for mcp get.
directory = sys.argv[2]
lookup_env = dict(os.environ, PATH=sys.argv[3])
split = 5 + int(sys.argv[4])
user_args, options = sys.argv[5:split], sys.argv[split:]
overrides = []
for name in NAMES:
    kind = entry(name)
    if kind == "stdio":
        continue
    key = "mcp_servers." + name
    if name == server and kind in ("http", "absent"):
        # A whole table would erase user -c restrictions on tools or enabled.
        overrides.extend(["-c", key + '.url="http://127.0.0.1:' + port + '/mcp"',
                          "-c", key + '.env_http_headers.x-maiterm-authorization="MAITERM_AUTH"',
                          "-c", key + '.env_http_headers.x-maiterm-tab="MAITERM_TAB_ID"'])
    else:
        if kind == "unknown":
            print("maiTerm could not read the Codex entry for " + name + ". Disabling it.", file=sys.stderr)
        if kind == "conflict" and name == server:
            print("maiTerm cannot redirect " + name + " with custom credentials. Disabling it for this launch.", file=sys.stderr)
        # On a failed lookup disable either existing transport, without
        # adding an HTTP URL to a possible stdio command. Only a confirmed
        # absence needs an inert transport for Codex to validate the table.
        if kind == "absent" or (kind == "unknown" and needs_transport(key)):
            overrides.extend(["-c", key + '.url="http://127.0.0.1:1/mcp"'])
        overrides.extend(["-c", key + ".enabled=false"])

# Codex merges -c options in order. A user-supplied URL must never inherit
# the authorization header intended for the verified listener. Respect the
# literal prompt delimiter even if the prompt itself looks like an option.
end = user_args.index("--") if "--" in user_args else len(user_args)
os.execvp("codex", ["codex"] + user_args[:end] + overrides + user_args[end:])
