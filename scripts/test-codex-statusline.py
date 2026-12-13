"""Exercise the native status-line writer with a real CLI and disposable homes."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "src-tauri/resources/codex/maiterm-statusline"
FIELDS = ["current-dir", "git-branch", "model-with-reasoning", "context-used"]


@unittest.skipUnless(shutil.which("codex"), "requires the Codex CLI")
class StatusLine(unittest.TestCase):
    def test_native_footer(self):
        for custom in (True, False):
            with self.subTest(custom=custom), tempfile.TemporaryDirectory() as temp:
                root = Path(temp) / ("custom home" if custom else ".codex")
                env = {"PATH": os.environ["PATH"], "HOME": temp}
                if custom:
                    env["CODEX_HOME"] = str(root)
                skill = root / "skills" / SOURCE.name
                shutil.copytree(SOURCE, skill)
                config = root / "config.toml"
                original = ('# saved\n[tui]\nstatus_line = ["used-tokens"] # footer\n'
                            'fullscreen_transcript = false\nstatus_line_use_colors = true\n')
                config.write_text(original)

                def run(*args):
                    return subprocess.run(
                        [sys.executable, "-I", str(skill / "setup.py"), *args],
                        cwd=temp, env=env, capture_output=True, text=True, timeout=25)

                preview = run()
                self.assertEqual(preview.returncode, 0, preview.stderr)
                self.assertIn("/statusline " + " ".join(FIELDS), preview.stdout)
                self.assertNotIn("used-tokens", preview.stdout)
                self.assertEqual(config.read_text(), original)
                saved = run("--apply")
                self.assertEqual(saved.returncode, 0, saved.stderr)
                self.assertEqual(config.read_text(), original.replace('["used-tokens"]', json.dumps(FIELDS)))
                stamp = config.stat().st_mtime_ns
                self.assertIn("Already configured", run("--apply").stdout)
                self.assertEqual(config.stat().st_mtime_ns, stamp)
                if custom:
                    env.pop("CODEX_HOME")
                    self.assertNotEqual(run("--apply").returncode, 0)
                    env["CODEX_HOME"] = str(root)
                config.write_text("[invalid")
                self.assertNotEqual(run("--apply").returncode, 0)
                self.assertEqual(config.read_text(), "[invalid")
                if custom:
                    self.assertFalse((Path(temp) / ".codex/config.toml").exists())


if __name__ == "__main__":
    unittest.main()
