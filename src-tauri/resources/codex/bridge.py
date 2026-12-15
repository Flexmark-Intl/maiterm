"""Loopback proof shared by the SSH launcher and the recovery hook."""
import hashlib
import hmac
import http.client
import os
import secrets
import signal
import sys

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
