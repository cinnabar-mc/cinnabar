#!/usr/bin/env python3
"""Derives this run's release key, which lets its packages prove to the Cinnabar API that release CI built them.

The API derives the same key from the build number a client reports, so releases need no registration. Only the
derived key reaches the build: it ships inside the packages, while CINNABAR_RELEASE_PROOF_KEY never leaves this step.
"""

import base64
import hashlib
import hmac
import os
from pathlib import Path


def build_key(secret, build_number):
    mac = hmac.new(secret.encode(), f"cinnabar-release-key/v1:{build_number}".encode(), hashlib.sha256)
    return base64.urlsafe_b64encode(mac.digest()).rstrip(b"=").decode()


def main():
    secret = os.environ.get("CINNABAR_RELEASE_PROOF_KEY")
    if not secret:
        print("::notice::No CINNABAR_RELEASE_PROOF_KEY; these packages cannot prove that release CI built them")
        return
    key = build_key(secret, os.environ["GITHUB_RUN_NUMBER"])
    print(f"::add-mask::{key}")
    path = Path(os.environ["RUNNER_TEMP"]) / "release-key"
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
        file.write(key)
    with open(os.environ["GITHUB_ENV"], "a") as env:
        env.write(f"CINNABAR_RELEASE_KEY_FILE={path.as_posix()}\n")


if __name__ == "__main__":
    main()
