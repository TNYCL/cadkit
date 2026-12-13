#!/usr/bin/env python3
"""Check synthetic rational quadratic crossings against a high-precision analytic solution."""

from __future__ import annotations

import argparse
import json
import math
import random
import subprocess
import tempfile
from decimal import Decimal as D
from decimal import localcontext
from pathlib import Path

Point = tuple[D, D]
COUNT = 64
LIMIT = 0.01


def subtract(a: Point, b: Point) -> Point:
    return a[0] - b[0], a[1] - b[1]


def cross(a: Point, b: Point) -> D:
    return a[0] * b[1] - a[1] * b[0]


def roots(controls: list[Point], weight: D, start: Point, end: Point) -> list[Point]:
    # Payda pozitiftir. Doğruya işaretli uzaklığın payı ikinci dereceden bir polinomdur.
    direction = subtract(end, start)
    s, f, e = [w * cross(direction, subtract(p, start))
               for w, p in zip([1, weight, 1], controls)]
    a, b, c = s - 2 * f + e, 2 * (f - s), s
    delta = (b * b - 4 * a * c).sqrt()
    result = []
    for t in sorted(((-b - delta) / (2 * a), (-b + delta) / (2 * a))):
        if not 0 < t < 1:
            raise ValueError("expected two interior roots")
        coeff = [(1 - t) ** 2, 2 * t * (1 - t) * weight, t * t]
        x, y = [sum(k * value for k, value in zip(coeff, axis)) / sum(coeff)
                for axis in zip(*controls)]
        result.append((x, y))
    return result


def drawing() -> tuple[str, list[Point]]:
    rng = random.Random(975310)
    entities, expected = [], []
    for i in range(COUNT):
        angle = math.radians(13.1 + 137.31 * i)
        u, v = math.cos(angle), math.sin(angle)
        weight = rng.uniform(0.5, 2)
        height = 6 * weight / (1 + weight) * rng.uniform(0.15, 0.95)

        def transform(x, y):
            return 80 * (i % 10) + x * u - y * v, 80 * (i // 10) + x * v + y * u

        controls = [transform(-10, 0), transform(0, 6), transform(10, 0)]
        (x0, y0), (x1, y1) = transform(-14, height), transform(14, height)
        entities.append(
            "0\nSPLINE\n8\n0\n70\n12\n71\n2\n72\n6\n73\n3\n74\n0\n"
            + "40\n0\n" * 3 + "40\n1\n" * 3
            + f"41\n1\n41\n{weight}\n41\n1\n"
            + "".join(f"10\n{x}\n20\n{y}\n" for x, y in controls)
            + f"0\nLINE\n8\n0\n10\n{x0}\n20\n{y0}\n11\n{x1}\n21\n{y1}\n"
        )
        expected.extend(roots([(D(x), D(y)) for x, y in controls], D(weight),
                              (D(x0), D(y0)), (D(x1), D(y1))))
    header = "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1032\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n"
    return header + "".join(entities) + "0\nENDSEC\n0\nEOF\n", expected


def grid_crossing(proof: dict, event: dict) -> Point:
    def edge(key: str):
        index = event[key]["edge"]
        vertices = proof["paths"][event[key]["path"]]["vertices"]
        # Izgara noktası ikili kayan nokta çarpımından sonra kesin ondalık değere çevrilir.
        a, b = [(D(x * proof["grid"]), D(y * proof["grid"]))
                for x, y in vertices[index:index + 2]]
        return a, subtract(b, a)

    a, u = edge("first")
    b, v = edge("second")
    det = cross(u, v)
    t = cross(subtract(b, a), v) / det
    s = cross(subtract(b, a), u) / det
    if not (0 < t < 1 and 0 < s < 1 and det * event["orientation"] > 0):
        raise ValueError("grid intersection is not a proper directed crossing")
    return a[0] + t * u[0], a[1] + t * u[1]


def check(binary: Path, folder: Path) -> None:
    source, output, witness = folder / "input.dxf", folder / "out.dxf", folder / "proof.json"
    dxf, expected = drawing()
    source.write_text(dxf, encoding="ascii")
    args = [source, output, "--certificate", witness, "--max-crossing-shift", str(LIMIT)]
    for command in ["certify", "verify"]:
        subprocess.run([binary, command, *args], check=True, stdout=subprocess.DEVNULL)
    proof = json.loads(witness.read_bytes())
    if len(proof["crossings"]) != len(expected):
        raise ValueError("unexpected crossing count")
    peak = D(0)
    for i, (original, event) in enumerate(zip(expected, proof["crossings"])):
        pair = event["first"]["path"], event["second"]["path"]
        if pair != (2 * (i // 2), 2 * (i // 2) + 1):
            raise ValueError(f"unexpected path pair for event {i}")
        target = grid_crossing(proof, event)
        bounds = event["enclosure"]
        for point in [original, target]:
            if not all(D(bounds["min"][k]) <= p <= D(bounds["max"][k])
                       for k, p in zip("xy", point)):
                raise ValueError(f"crossing {i} outside its claimed enclosure")
        dx, dy = subtract(original, target)
        shift = (dx * dx + dy * dy).sqrt()
        if not shift <= D(event["shift_bound"]) <= D(LIMIT):
            raise ValueError(f"invalid displacement bound at crossing {i}")
        peak = max(peak, shift)
    print(f"Checked {len(expected)} crossings, grid {proof['grid']}, largest measured shift {peak:.8f}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the built cadkit CLI")
    with localcontext() as context, tempfile.TemporaryDirectory() as directory:
        context.prec = 75
        check(parser.parse_args().binary.resolve(), Path(directory))
