# Embedded after bridge.py and HOOK_BUDGETS during partial SSH setup.
import json
from urllib.parse import urlencode


def deliver():
    payload = sys.stdin.buffer.read()
    event = json.loads(payload).get("hook_event_name")
    if event not in HOOK_BUDGETS:
        return None
    # One deadline covers both proof attempts and the POST. Socket timeouts
    # alone cannot bound a listener that sends a slow stream of bytes.
    # The hook shell may ignore the alarm or inherit a blocked signal mask.
    signal.signal(signal.SIGALRM, signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGALRM})
    signal.alarm(HOOK_BUDGETS[event])
    prime = event == "SessionStart"
    query = {"runtime": "codex", "tab_id": os.environ["MAITERM_TAB_ID"]}
    if prime:
        query.update(prime="1", format="codex")
    for candidate in sys.argv[1:]:
        result = verified_connection(candidate)
        if not result:
            continue
        _, conn = result
        try:
            if conn.sock is None:
                return None
            conn.sock.settimeout(3 if prime else 2)
            conn.request("POST", "/hooks?" + urlencode(query), body=payload, headers={
                "Content-Type": "application/json",
                "Authorization": "Bearer " + os.environ["MAITERM_AUTH"],
            })
            response = conn.getresponse()
            if prime and response.status == 200:
                return json.loads(response.read())
            return None
        finally:
            # Never replay an event after an ambiguous delivery failure.
            conn.close()


reply = deliver()
print(json.dumps(reply if isinstance(reply, dict) else {}))
