#!/usr/bin/env python3
"""Guard the numbering in `docs/LESSONS.md`.

A lesson id is referenced from code comments, commit messages and experience
notes, so a duplicate or a gap makes those references lie. Two rules:

  1. no id appears twice;
  2. the ids run 1..N with no gap.

Exit code 0 when both hold, 1 with one line per problem otherwise.
"""

import re
import sys
from pathlib import Path

LESSONS = Path(__file__).resolve().parent.parent / "docs" / "LESSONS.md"
HEADING = re.compile(r"^##\s+L(\d+)\b", re.MULTILINE)


def main() -> int:
    try:
        text = LESSONS.read_text(encoding="utf-8")
    except FileNotFoundError:
        print(f"missing {LESSONS}")
        return 1

    ids = [int(m.group(1)) for m in HEADING.finditer(text)]
    if not ids:
        print("no `## L<n>` headings found")
        return 1

    problems = []
    seen = {}
    for n in ids:
        seen[n] = seen.get(n, 0) + 1
    for n, count in sorted(seen.items()):
        if count > 1:
            problems.append(f"L{n} appears {count} times")

    expected = list(range(1, len(ids) + 1))
    for want, got in zip(expected, sorted(ids)):
        if want != got:
            problems.append(f"expected L{want}, found L{got} (gap)")
            break

    if problems:
        for p in problems:
            print(p)
        return 1
    print(f"lessons: {len(ids)} ids, no duplicates, no gaps")
    return 0


if __name__ == "__main__":
    sys.exit(main())
