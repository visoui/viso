#!/usr/bin/env python3
"""Module docstring
over lines."""
import os
from typing import List, Optional


@dataclass(frozen=True)
class Point:
    x: float = 0.0
    y: float = 0.0

    def dist(self, other: "Point") -> float:
        return ((self.x - other.x) ** 2 + (self.y - other.y) ** 2) ** 0.5


def main(args: List[str]) -> Optional[int]:
    name = f"hello {args[0]!r} and {{literal}}"
    raw = rb'\d+'
    MAX_COUNT = 10
    if name is not None and len(args) > 1:
        print(name, raw, 1_000, 0x1F, 3.5j)
    return None  # comment
