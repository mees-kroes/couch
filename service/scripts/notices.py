#!/usr/bin/env python3
"""Generate or verify THIRD_PARTY.txt for the `couch` binary from cargo metadata."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict, deque
import json
from pathlib import Path
import re
import subprocess
import sys

REPO_ROOT = Path(__file__).resolve().parent.parent
OUTPUT_PATH = REPO_ROOT / "THIRD_PARTY.txt"
NOTICE_PREFIXES = ("license", "licence", "copying", "notice", "unlicense")
TARGET_PLATFORM = "x86_64-unknown-linux-gnu"

FILENAME_SPDX_HINTS: tuple[tuple[str, str], ...] = (
    ("license-apache", "Apache-2.0"),
    ("licence-apache", "Apache-2.0"),
    ("license-mit", "MIT"),
    ("licence-mit", "MIT"),
    ("license-zlib", "Zlib"),
    ("license-0bsd", "0BSD"),
    ("license-isc", "ISC"),
    ("license-boost", "BSL-1.0"),
    ("license-unicode", "Unicode-3.0"),
    ("unlicense", "Unlicense"),
)


def load_metadata(repo_root: Path) -> dict:
    cmd = [
        "cargo",
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--offline",
        "--filter-platform",
        TARGET_PLATFORM,
    ]
    out = subprocess.check_output(cmd, cwd=repo_root, text=True)
    return json.loads(out)


def walk_normal_crates(metadata: dict) -> list[dict]:
    packages = {pkg["id"]: pkg for pkg in metadata["packages"]}
    workspace_members = set(metadata["workspace_members"])
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}

    couch_ids = [
        pkg["id"]
        for pkg in metadata["packages"]
        if pkg["name"] == "couch" and pkg["id"] in workspace_members
    ]
    if len(couch_ids) != 1:
        raise RuntimeError(f"expected one workspace package named 'couch', found {len(couch_ids)}")
    root_id = couch_ids[0]

    visited = {root_id}
    queue = deque([root_id])
    while queue:
        current = queue.popleft()
        for dep in nodes[current]["deps"]:
            kinds = dep.get("dep_kinds", [])
            if any(entry.get("kind") is None for entry in kinds):
                pkg_id = dep["pkg"]
                if pkg_id not in visited:
                    visited.add(pkg_id)
                    queue.append(pkg_id)

    crates = [packages[pkg_id] for pkg_id in visited if pkg_id not in workspace_members]
    crates.sort(key=lambda pkg: (pkg["name"], pkg["version"]))
    return crates


def find_notice_files(crate_dir: Path) -> list[Path]:
    found: list[Path] = []
    if not crate_dir.is_dir():
        return found
    for entry in sorted(crate_dir.iterdir(), key=lambda path: path.name):
        if entry.is_file():
            if entry.name.lower().startswith(NOTICE_PREFIXES):
                found.append(entry)
        elif entry.is_dir():
            for child in sorted(entry.iterdir(), key=lambda path: path.name):
                if child.is_file() and child.name.lower().startswith(NOTICE_PREFIXES):
                    found.append(child)
    found.sort(key=lambda path: path.relative_to(crate_dir).as_posix())
    return found


def normalize_text(raw: str) -> str:
    lines = [line.rstrip() for line in raw.replace("\r\n", "\n").replace("\r", "\n").splitlines()]
    return "\n".join(lines).strip()


def infer_spdx_for_file(filename: str, pkg_license: str | None) -> str | None:
    lower = filename.lower()
    for prefix, spdx in FILENAME_SPDX_HINTS:
        if lower.startswith(prefix):
            return spdx
    if pkg_license:
        cleaned = pkg_license.strip().strip("()")
        if not re.search(r"\b(?:OR|AND)\b|/", cleaned):
            return cleaned
    return None


def parse_spdx_clauses(expr: str) -> list[list[str]]:
    """Split a simple SPDX expression into AND-clauses of OR-alternatives."""
    clauses: list[list[str]] = []
    for raw_clause in re.split(r"\s+AND\s+", expr.strip()):
        clause = raw_clause.strip().strip("()")
        if not clause:
            continue
        alts = [
            part.strip().strip("()")
            for part in re.split(r"\s+OR\s+|/", clause)
            if part.strip().strip("()")
        ]
        if alts:
            clauses.append(alts)
    return clauses


def choose_fallback_texts(
    crate_label: str,
    license_expr: str | None,
    reference_texts: dict[str, str],
) -> list[tuple[str, str]]:
    if not license_expr:
        raise RuntimeError(f"{crate_label}: has no licence file and no SPDX license expression")
    clauses = parse_spdx_clauses(license_expr)
    if not clauses:
        raise RuntimeError(f"{crate_label}: cannot parse license expression {license_expr!r}")

    chosen: list[tuple[str, str]] = []
    for alts in clauses:
        if "Apache-2.0" in alts and "Apache-2.0" in reference_texts:
            chosen.append(("Apache-2.0", reference_texts["Apache-2.0"]))
            continue
        matched = next((alt for alt in alts if alt in reference_texts), None)
        if matched is None:
            raise RuntimeError(
                f"{crate_label}: no licence file and no reference text available for {alts!r}"
            )
        chosen.append((matched, reference_texts[matched]))
    return chosen


def collect_notices(crates: list[dict]) -> tuple[list[tuple[str, str, str, str]], list[tuple[list[str], str]]]:
    crate_files: dict[str, list[tuple[Path, str]]] = {}
    spdx_candidates: dict[str, Counter[str]] = defaultdict(Counter)

    for pkg in crates:
        label = f"{pkg['name']} {pkg['version']}"
        crate_dir = Path(pkg["manifest_path"]).parent
        files = find_notice_files(crate_dir)
        entries: list[tuple[Path, str]] = []
        for path in files:
            text = normalize_text(path.read_text(encoding="utf-8", errors="replace"))
            if not text:
                continue
            entries.append((path, text))
            inferred = infer_spdx_for_file(path.name, pkg.get("license"))
            if inferred:
                spdx_candidates[inferred][text] += 1
        crate_files[label] = entries

    reference_texts: dict[str, str] = {}
    for spdx, counts in spdx_candidates.items():
        # Pick the most widely shared text for this SPDX identifier, with deterministic tie-breaking.
        best_text = min(counts.items(), key=lambda item: (-item[1], item[0]))[0]
        reference_texts[spdx] = best_text

    rows: list[tuple[str, str, str, str]] = []
    text_to_crates: dict[str, set[str]] = defaultdict(set)

    for pkg in crates:
        name = pkg["name"]
        version = pkg["version"]
        label = f"{name} {version}"
        license_expr = pkg.get("license") or pkg.get("license_file") or "-"
        repository = pkg.get("repository") or pkg.get("homepage") or "-"
        entries = crate_files[label]

        if entries:
            rows.append((name, version, license_expr, repository))
            for _, text in entries:
                text_to_crates[text].add(label)
        else:
            fallbacks = choose_fallback_texts(label, pkg.get("license"), reference_texts)
            chosen_names = ", ".join(spdx for spdx, _ in fallbacks)
            row_license = f"{license_expr} (no licence file in crate; using {chosen_names} text)"
            rows.append((name, version, row_license, repository))
            for _, text in fallbacks:
                text_to_crates[text].add(label)

    grouped: list[tuple[list[str], str]] = []
    for text, labels in text_to_crates.items():
        sorted_labels = sorted(labels, key=lambda item: tuple(item.split(" ", 1)))
        grouped.append((sorted_labels, text))
    grouped.sort(key=lambda item: (item[0], item[1]))
    return rows, grouped


def format_notices(
    rows: list[tuple[str, str, str, str]],
    grouped: list[tuple[list[str], str]],
) -> str:
    headers = ("Name", "Version", "Licence", "Repository")
    widths = [len(col) for col in headers]
    for row in rows:
        for idx, value in enumerate(row):
            widths[idx] = max(widths[idx], len(value))

    def fmt_row(cols: tuple[str, str, str, str]) -> str:
        return (
            f"{cols[0]:<{widths[0]}}  "
            f"{cols[1]:<{widths[1]}}  "
            f"{cols[2]:<{widths[2]}}  "
            f"{cols[3]}"
        ).rstrip()

    lines = [
        "Third-party licences and notices for Couch.",
        "Generated by scripts/notices.py from Cargo.lock.",
        "",
        f"Crates: {len(rows)}",
        f"Distinct texts: {len(grouped)}",
        "",
        fmt_row(headers),
        fmt_row(tuple("-" * width for width in widths)),
    ]
    for row in rows:
        lines.append(fmt_row(row))

    separator = "=" * 80
    divider = "-" * 80
    for labels, text in grouped:
        lines.extend([
            "",
            separator,
            f"Crates: {', '.join(labels)}",
            divider,
            text,
        ])

    return "\n".join(lines) + "\n"


def render(repo_root: Path = REPO_ROOT) -> str:
    metadata = load_metadata(repo_root)
    crates = walk_normal_crates(metadata)
    rows, grouped = collect_notices(crates)
    return format_notices(rows, grouped)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate or verify THIRD_PARTY.txt from cargo metadata."
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Fail if THIRD_PARTY.txt is missing or out of date.",
    )
    args = parser.parse_args(argv)

    generated = render(REPO_ROOT)
    if args.check:
        if not OUTPUT_PATH.is_file():
            print("THIRD_PARTY.txt is missing; run python3 scripts/notices.py", file=sys.stderr)
            return 1
        current = OUTPUT_PATH.read_text(encoding="utf-8")
        if current != generated:
            print(
                "THIRD_PARTY.txt is out of date; run python3 scripts/notices.py",
                file=sys.stderr,
            )
            return 1
        return 0

    OUTPUT_PATH.write_text(generated, encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
