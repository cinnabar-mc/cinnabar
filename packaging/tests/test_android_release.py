"""Exercise the release APK signing step without building the Android client."""

import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
ASSET = json.loads((ROOT / "packaging/release-assets.json").read_text())["manual_assets"]["android"]["arm64"]
SIGNING_SECRETS = (
    "CINNABAR_ANDROID_KEYSTORE_BASE64", "CINNABAR_ANDROID_KEY_ALIAS",
    "CINNABAR_ANDROID_STORE_PASSWORD", "CINNABAR_ANDROID_KEY_PASSWORD",
)


def signing_step():
    """Read the executable signing step so the fixture exercises the published workflow."""
    workflow = (ROOT / ".github/workflows/package.yml").read_text()
    block = workflow.split("      - name: Sign the release APK\n", 1)[1]
    script = block.split("        run: |\n", 1)[1].split("\n      - ", 1)[0]
    return "\n".join(line[10:] for line in script.splitlines())


class AndroidReleaseTests(unittest.TestCase):
    def setUp(self):
        """Use a fake apksigner that checks the imported key and records its temporary path."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.runner_temp = self.root / "runner temp"
        (self.runner_temp / "unsigned").mkdir(parents=True)
        (self.runner_temp / "unsigned/aligned.apk").write_text("fixture-apk")
        signer = self.root / "apksigner"
        signer.write_text('''#!/usr/bin/env bash
set -eu
[[ "$1" != verify ]] || { grep -q ^signed "$2"; exit; }
test "$2 $4 $6 $8 ${10}" = "--ks --ks-key-alias --ks-pass --key-pass --out"
test "$(cat "$3")" = fixture-keystore
test "$(stat -c %a "$3")" = 600
test "$5" = fixture-alias
test "$7 $CINNABAR_ANDROID_STORE_PASSWORD" = "env:CINNABAR_ANDROID_STORE_PASSWORD fixture-store-password"
test "$9 $CINNABAR_ANDROID_KEY_PASSWORD" = "env:CINNABAR_ANDROID_KEY_PASSWORD fixture-key-password"
printf '%s' "$3" > key-path
[[ "${FAIL_SIGNING:-}" != true ]] || exit 42
{ printf 'signed '; cat "${12}"; } > "${11}"
''')
        signer.chmod(0o755)
        self.env = dict(os.environ, RUNNER_TEMP=str(self.runner_temp), RELEASE_ASSET=ASSET, APKSIGNER=str(signer),
                        CINNABAR_ANDROID_KEYSTORE_BASE64=base64.b64encode(b"fixture-keystore").decode(),
                        CINNABAR_ANDROID_KEY_ALIAS="fixture-alias",
                        CINNABAR_ANDROID_STORE_PASSWORD="fixture-store-password",
                        CINNABAR_ANDROID_KEY_PASSWORD="fixture-key-password")

    def run_step(self):
        """Run the workflow shell with the runner's failure handling."""
        return subprocess.run(["bash", "-euo", "pipefail", "-c", signing_step()],
                              cwd=self.root, env=self.env, capture_output=True, text=True)

    def assert_key_removed(self):
        """The decoded keystore must not survive success or failed signing."""
        key = Path((self.root / "key-path").read_text())
        self.assertFalse(key.exists())
        self.assertFalse(list(self.runner_temp.glob("*.keystore")))

    def test_signed_apk_uses_the_manifest_name_and_removes_the_key(self):
        result = self.run_step()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.runner_temp / ASSET).read_bytes(), b"signed fixture-apk")
        self.assert_key_removed()

    def test_failed_signing_removes_the_key_and_publishes_no_apk(self):
        self.env["FAIL_SIGNING"] = "true"
        result = self.run_step()
        self.assertEqual(result.returncode, 42, result.stderr)
        self.assertFalse((self.runner_temp / ASSET).exists())
        self.assert_key_removed()

    def test_missing_signing_secrets_never_fall_back_to_a_test_key(self):
        for secret in SIGNING_SECRETS:
            with self.subTest(secret=secret):
                saved = self.env.pop(secret)
                result = self.run_step()
                self.env[secret] = saved
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(secret, result.stderr)
                self.assertFalse((self.root / "key-path").exists())
                self.assertFalse(list(self.runner_temp.glob("*.keystore")))

    def test_an_invalid_keystore_encoding_is_removed_without_signing(self):
        self.env["CINNABAR_ANDROID_KEYSTORE_BASE64"] = "invalid base64!"
        result = self.run_step()
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / "key-path").exists())
        self.assertFalse(list(self.runner_temp.glob("*.keystore")))


if __name__ == "__main__":
    unittest.main()
