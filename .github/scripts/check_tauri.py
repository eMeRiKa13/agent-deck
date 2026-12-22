"""Check the IPC fix floor and detect changes to Tauri's public advisories."""

import argparse
import json
from pathlib import Path
import re
import sys
import tomllib

HERE = Path(__file__).resolve().parent
LOCK = HERE.parents[1] / "src-tauri" / "Cargo.lock"
BASELINE = HERE / "tauri-advisories.json"
ADVISORIES = "https://github.com/tauri-apps/tauri/security/advisories"


def check_lock(lock):
    # GHSA-w28w-mhc8-qvjv. A pre-release or a new major needs explicit review.
    versions = [pkg["version"] for pkg in lock["package"] if pkg["name"] == "tauri"]
    if not versions:
        raise ValueError("Tauri is missing from Cargo.lock")
    for version in versions:
        match = re.fullmatch(r"2\.([0-9]+)\.([0-9]+)", version)
        if not match or tuple(map(int, match.groups())) < (11, 6):
            raise ValueError("Expected stable Tauri 2 >= 2.11.6 in every locked copy")


def check_advisories(records, baseline):
    # One page currently covers the entire repository. Fail closed if it fills up.
    if not isinstance(records, list) or not records or len(records) >= 100:
        raise ValueError("Expected a complete non-empty page of published Tauri advisories")
    observed = {}
    for item in records:
        identifier = item["ghsa_id"]
        if item["state"] != "published" or not re.fullmatch(
            r"GHSA-[a-z0-9]{4}(-[a-z0-9]{4}){2}", identifier
        ):
            raise ValueError("Invalid public advisory")
        if identifier in observed or not re.fullmatch(
            r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", item["updated_at"]
        ):
            raise ValueError("Duplicate advisory or invalid update date")
        observed[identifier] = item["updated_at"]

    changed = sorted(key for key in observed if observed[key] != baseline.get(key))
    missing = baseline.keys() - observed.keys()
    if changed or missing:
        details = [
            f"Review {ADVISORIES}/{key} updated {observed[key]}" for key in changed
        ]
        if missing:
            details.append(f"{len(missing)} recorded advisories missing from the response")
        details.append("Vendor review required. See SECURITY.md before editing the baseline")
        raise ValueError("\n".join(details))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("response", type=Path, nargs="?", help="Tauri repository advisories JSON")
    args = parser.parse_args()
    with LOCK.open("rb") as file:
        check_lock(tomllib.load(file))
    print("Locked Tauri versions meet the IPC fix requirement")
    if args.response:
        check_advisories(json.loads(args.response.read_bytes()), json.loads(BASELINE.read_bytes()))
        print("Published Tauri advisories match the reviewed baseline")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError) as error:
        sys.exit(f"Tauri check failed. {error}")
