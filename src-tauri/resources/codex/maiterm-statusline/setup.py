# managed by maiTerm: Codex status line
"""Preview locally. Persist a single field through Codex's own TOML writer."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import threading

FIELDS = ["current-dir", "git-branch", "model-with-reasoning", "context-used"]


def remove_skill():
    folder = Path(__file__).absolute().parent
    files = [folder / "SKILL.md", folder / "setup.py"]
    marker = folder / ".maiterm.sha256"
    if folder.name != "maiterm-statusline" or folder.is_symlink() or any(
            p.is_symlink() or not p.is_file() for p in files + [marker]):
        raise SystemExit("No managed skill to remove.")
    if hashlib.sha256(b"".join(p.read_bytes() for p in files)).hexdigest() != marker.read_text():
        raise SystemExit("Skill files have changed. Leaving them in place.")
    for path in files + [marker]:
        path.unlink()
    if not any(folder.iterdir()):
        folder.rmdir()
    print("Removed the skill. Your footer preference is unchanged.")


def apply():
    root = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex").absolute()
    config = root / "config.toml"
    if Path(__file__).resolve().parent != (root / "skills/maiterm-statusline").resolve():
        raise SystemExit("This skill belongs to another Codex home. No change made.")
    if config.is_symlink():
        raise SystemExit("Use the Codex /statusline picker for a symlinked config.")
    # Speak JSONL over private pipes. Wait for each response before closing stdin.
    with subprocess.Popen(["codex", "app-server"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as server:
        timer = threading.Timer(15, server.kill)
        timer.start()

        def call(seq, method, params):
            request = dict(id=seq, method=method, params=params)
            server.stdin.write((json.dumps(request) + "\n").encode())
            server.stdin.flush()
            for line in server.stdout:
                reply = json.loads(line)
                if reply.get("id") == seq:
                    if "error" in reply:
                        raise SystemExit("Codex declined the change. Check your config or use /statusline.")
                    return reply["result"]
            raise SystemExit("Codex stopped before confirming the change.")

        try:
            init = call(1, "initialize", {"clientInfo": {"name": "maiterm-statusline", "version": "1"}})
            if not init.get("codexHome") or Path(init["codexHome"]).resolve() != root.resolve():
                raise SystemExit("Codex reported a different configuration directory. No change made.")
            layers = call(2, "config/read", {"includeLayers": True})["layers"]
            user = next((layer for layer in layers if layer["name"]["type"] == "user"
                         and not layer["name"].get("profile")
                         and Path(layer["name"]["file"]).resolve() == config.resolve()), None)
            if not user:
                raise SystemExit("No matching user configuration. Use /statusline.")
            if user["config"].get("tui", {}).get("status_line") == FIELDS:
                print("Already configured in", config)
                return
            result = call(3, "config/value/write", dict(
                keyPath="tui.status_line", value=FIELDS, mergeStrategy="replace", expectedVersion=user["version"]))
            if result.get("status") not in ("ok", "okOverridden"):
                raise SystemExit("Could not confirm the status line setting.")
            print("Saved in", config)
            if result.get("overriddenMetadata") or result["status"] == "okOverridden":
                print("Another setting overrides this preference.")
        finally:
            timer.cancel()
            server.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--apply", action="store_true", help="save for future Codex sessions")
    actions.add_argument("--remove-skill", action="store_true", help="remove this managed skill")
    args = parser.parse_args()
    if args.remove_skill:
        remove_skill()
        raise SystemExit(0)
    print("Example   ~/work/maiTerm · main · gpt-6 high · Context 48% used")
    print("/statusline", *FIELDS, flush=True)
    if args.apply:
        apply()
