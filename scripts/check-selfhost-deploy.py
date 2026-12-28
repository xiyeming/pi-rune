#!/usr/bin/env python3
"""Static checks guarding the self-hosted server deployment templates (single-repo build).

Pure stdlib (Python 3.8+). Runs `docker compose config --quiet` when docker is available.
Usage:
    python3 scripts/check-selfhost-deploy.py
"""

import argparse
import pathlib
import re
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def main() -> int:
    parser = argparse.ArgumentParser()
    args = parser.parse_args()

    dockerignore = ROOT / ".dockerignore"
    assert dockerignore.is_file(), ".dockerignore missing (guards multi-GB /target build context)"
    ignored = dockerignore.read_text(encoding="utf-8").splitlines()
    assert any(line.strip() in ("/target", "target") for line in ignored), ".dockerignore must exclude /target"

    dockerfile = (ROOT / "deploy/selfhost/Dockerfile").read_text(encoding="utf-8")
    assert "anomalyco/opencode" not in dockerfile and "OPENCODE_REF" not in dockerfile, (
        "Dockerfile must not fetch external anomalyco/opencode: all sources are in this repository"
    )
    compose_path = ROOT / "deploy/selfhost/docker-compose.yml"
    compose = compose_path.read_text(encoding="utf-8")
    assert "127.0.0.1:4179:4179" in compose, "compose port publish must default to host loopback"

    docker = shutil.which("docker")
    if docker:
        proc = subprocess.run(
            [docker, "compose", "-f", str(compose_path), "config", "--quiet"],
            capture_output=True, text=True,
        )
        if proc.returncode != 0:
            sys.stderr.write(proc.stderr)
            return proc.returncode
        print("docker compose config --quiet OK")
    else:
        print("docker not found; skipped `docker compose config --quiet`")

    print("selfhost deploy template checks OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
