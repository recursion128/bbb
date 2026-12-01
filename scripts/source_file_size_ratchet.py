"""Source-file size ratchet for every hand-written crate.

A file that several lanes must edit at once is a conflict magnet, and a file
nobody can read in one sitting is a review hazard, so hand-written Rust
sources in every crate carry a line cap. Files that were already
over the cap when the rule landed are pinned in the ratchet data file with the
line count they may not exceed; every split lowers or drops the pin, nothing
raises it. Generated sources (``// @generated`` header) are exempt: their size
is the size of the Vanilla fact they carry.

Usage:
    source_file_size_ratchet.py check    exit 0 when every file is within its
                                         bound, 1 with the offenders listed
    source_file_size_ratchet.py update   rewrite the data file: drop pins that
                                         are no longer needed, lower pins to
                                         the current count, never raise one,
                                         add no new pin (a new offender must be
                                         split, not pinned)
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
DATA_PATH = Path("scripts/data/source-file-size-ratchet.json")
GENERATED_MARKER = "// @generated"
SCHEMA_VERSION = 1
MAX_LINE_CAP = 3000


def load_data(repo_root: Path) -> dict:
    return json.loads((repo_root / DATA_PATH).read_text(encoding="utf-8"))


def workspace_roots(repo_root: Path) -> list[str] | None:
    """Derive crate roots directly from `[workspace].members` in `Cargo.toml`."""
    manifest_path = repo_root / "Cargo.toml"
    if not manifest_path.is_file():
        return None
    manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    workspace = manifest.get("workspace")
    if not isinstance(workspace, dict):
        return None
    raw_members = workspace.get("members")
    if not isinstance(raw_members, list) or not raw_members:
        return None
    raw_excludes = workspace.get("exclude") or []
    excluded: set[str] = set()
    for pattern in raw_excludes:
        if any(ch in pattern for ch in "*?["):
            for matched in repo_root.glob(pattern):
                excluded.add(matched.relative_to(repo_root).as_posix())
        else:
            excluded.add(Path(pattern).as_posix().rstrip("/"))

    roots: list[str] = []
    seen: set[str] = set()
    for entry in raw_members:
        if any(ch in entry for ch in "*?["):
            candidates = sorted(
                path.relative_to(repo_root).as_posix()
                for path in repo_root.glob(entry)
                if path.is_dir() and (path / "Cargo.toml").is_file()
            )
        else:
            candidates = [Path(entry).as_posix().rstrip("/")]
        for candidate in candidates:
            if candidate in excluded or candidate in seen:
                continue
            seen.add(candidate)
            roots.append(candidate)
    return sorted(roots)


def resolve_roots(repo_root: Path, data: dict) -> list[str]:
    """Use Cargo workspace membership when present; fall back to fixture `roots`."""
    ws_roots = workspace_roots(repo_root)
    if ws_roots is not None:
        return ws_roots
    return list(data.get("roots", []))


def _git_stdout(repo_root: Path, *args: str) -> str | None:
    result = subprocess.run(
        ["git", "-C", str(repo_root), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if result.returncode != 0:
        return None
    return result.stdout.strip()


def _baseline_refs(repo_root: Path, explicit_ref: str | None) -> list[str]:
    if explicit_ref is not None:
        return [explicit_ref]
    head = _git_stdout(repo_root, "rev-parse", "--verify", "--quiet", "HEAD")
    if not head:
        return []
    dirty = bool(
        _git_stdout(repo_root, "status", "--porcelain", "--", DATA_PATH.as_posix())
    )
    refs: list[str] = []
    if dirty:
        refs.append("HEAD")
    env_base = os.environ.get("BBB_DIFF_CHECK_BASE", "").strip()
    if env_base and _git_stdout(repo_root, "rev-parse", "--verify", "--quiet", f"{env_base}^{{commit}}"):
        refs.append(env_base)
    else:
        found_branch_base = False
        for candidate in ("main", "refs/remotes/origin/main"):
            if _git_stdout(repo_root, "rev-parse", "--verify", "--quiet", candidate):
                merge_base = _git_stdout(repo_root, "merge-base", "HEAD", candidate)
                if merge_base and merge_base != head:
                    refs.append(merge_base)
                    found_branch_base = True
                break
        if not found_branch_base and not dirty:
            parent = _git_stdout(repo_root, "rev-parse", "--verify", "--quiet", "HEAD~1")
            if parent:
                refs.append("HEAD~1")
    return list(dict.fromkeys(refs))


def load_baseline_data(repo_root: Path, ref: str) -> dict | None:
    raw = _git_stdout(repo_root, "show", f"{ref}:{DATA_PATH.as_posix()}")
    if not raw:
        return None
    return json.loads(raw)


def pin_policy_violations(
    data: dict,
    baseline: dict | None,
    *,
    baseline_label: str = "baseline",
) -> list[str]:
    """Enforce that `line_cap` never rises and pins only shrink or get dropped."""
    violations: list[str] = []
    if data["line_cap"] > MAX_LINE_CAP:
        violations.append(
            f"line_cap {data['line_cap']} exceeds maximum allowed cap {MAX_LINE_CAP}"
        )
    if baseline is None:
        return violations
    if data["line_cap"] > baseline["line_cap"]:
        violations.append(
            f"line_cap increased from {baseline['line_cap']} ({baseline_label}) to {data['line_cap']}"
        )
    base_pins = baseline.get("pinned", {})
    for path, bound in sorted(data["pinned"].items()):
        if path not in base_pins:
            violations.append(
                f"new pin added for {path} (bound {bound}) vs {baseline_label}; "
                "split the file instead of adding a pin"
            )
        elif bound > base_pins[path]:
            violations.append(
                f"pin for {path} increased from {base_pins[path]} ({baseline_label}) to {bound}; "
                "pins only ever shrink"
            )
    return violations


def is_generated(path: Path) -> bool:
    with path.open(encoding="utf-8", errors="replace") as handle:
        return handle.readline().startswith(GENERATED_MARKER)


def count_lines(path: Path) -> int:
    with path.open("rb") as handle:
        return sum(1 for _ in handle)


def scan(repo_root: Path, data: dict) -> dict[str, int]:
    """Line counts for every hand-written Rust file under all workspace crate roots."""
    counts: dict[str, int] = {}
    for root in resolve_roots(repo_root, data):
        root_dir = repo_root / root
        if not root_dir.is_dir():
            continue
        for path in sorted(root_dir.rglob("*.rs")):
            rel_parts = path.relative_to(root_dir).parts
            if rel_parts and rel_parts[0] == "target":
                continue
            if is_generated(path):
                continue
            counts[path.relative_to(repo_root).as_posix()] = count_lines(path)
    return counts


def offenders(data: dict, counts: dict[str, int]) -> list[tuple[str, int, int]]:
    cap = data["line_cap"]
    pins = data["pinned"]
    bad = []
    for path, count in sorted(counts.items()):
        bound = pins.get(path, cap)
        if count > bound:
            bad.append((path, count, bound))
    return bad


def stale_pins(data: dict, counts: dict[str, int]) -> list[str]:
    """Pins whose file is gone or already within the cap."""
    cap = data["line_cap"]
    return sorted(path for path in data["pinned"] if path not in counts or counts[path] <= cap)


def check(repo_root: Path, *, baseline_ref: str | None = None) -> int:
    data = load_data(repo_root)
    policy_errors: list[str] = []
    refs = _baseline_refs(repo_root, baseline_ref)
    if not refs:
        policy_errors.extend(pin_policy_violations(data, None))
    else:
        for ref in refs:
            baseline = load_baseline_data(repo_root, ref)
            if baseline is None and baseline_ref is not None:
                policy_errors.append(
                    f"baseline ref {ref!r} does not contain {DATA_PATH.as_posix()}"
                )
                continue
            policy_errors.extend(pin_policy_violations(data, baseline, baseline_label=ref))

    counts = scan(repo_root, data)
    bad = offenders(data, counts)
    stale = stale_pins(data, counts)
    for err in policy_errors:
        print(f"source size ratchet: {err}", file=sys.stderr)
    for path, count, bound in bad:
        pinned = " (pinned)" if path in data["pinned"] else ""
        print(
            f"source size ratchet: {path} has {count} lines, bound {bound}{pinned}",
            file=sys.stderr,
        )
    for path in stale:
        print(
            f"source size ratchet: pin for {path} is stale; run `update` to drop it",
            file=sys.stderr,
        )
    if policy_errors or bad or stale:
        print(
            "source size ratchet fix: split the file into a facade plus domain modules "
            "(moves only, pub(super)); pins only ever shrink",
            file=sys.stderr,
        )
        return 1
    print(
        f"source size ratchet: {len(counts)} hand-written files within the "
        f"{data['line_cap']}-line cap, {len(data['pinned'])} pinned"
    )
    return 0


def update(repo_root: Path) -> int:
    data = load_data(repo_root)
    counts = scan(repo_root, data)
    cap = data["line_cap"]
    pins = {}
    for path, bound in data["pinned"].items():
        count = counts.get(path)
        if count is None or count <= cap:
            continue
        pins[path] = min(bound, count)
    data["pinned"] = dict(sorted(pins.items()))
    (repo_root / DATA_PATH).write_text(
        json.dumps(data, indent=2, sort_keys=False) + "\n", encoding="utf-8"
    )
    print(f"source size ratchet: {len(pins)} pins kept")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=("check", "update"))
    parser.add_argument("--repo-root", type=Path, default=REPO_ROOT)
    parser.add_argument(
        "--baseline",
        default=None,
        help="git ref whose ratchet data file defines the maximum allowed pins and line_cap",
    )
    args = parser.parse_args(argv)
    if args.command == "check":
        return check(args.repo_root, baseline_ref=args.baseline)
    return update(args.repo_root)


if __name__ == "__main__":
    sys.exit(main())
