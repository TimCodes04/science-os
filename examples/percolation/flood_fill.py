"""Site percolation threshold on the square lattice, without union-find: give
every site a random height and raise the water level until a path of flooded
sites crosses the lattice. The lowest such level is found with Dijkstra's method.

Usage: python3 flood_fill.py <lattice size> <samples> <seed>
"""
import heapq
import json
import statistics
import sys
from random import Random

size, samples, seed = map(int, sys.argv[1:])
rng = Random(seed)


def crossing_level():
    height = [[rng.random() for _ in range(size)] for _ in range(size)]
    queue = [(h, 0, c) for c, h in enumerate(height[0])]
    heapq.heapify(queue)
    done = set()
    while True:
        level, r, c = heapq.heappop(queue)
        if (r, c) in done:
            continue
        done.add((r, c))
        if r == size - 1:
            return level
        for y, x in ((r + 1, c), (r - 1, c), (r, c + 1), (r, c - 1)):
            if 0 <= y < size and 0 <= x < size and (y, x) not in done:
                heapq.heappush(queue, (max(level, height[y][x]), y, x))


levels = [crossing_level() for _ in range(samples)]
with open("results.json", "w") as f:
    json.dump(
        [
            {
                "metric": "site percolation threshold",
                "value": statistics.fmean(levels),
                "uncertainty": statistics.stdev(levels) / samples**0.5,
                "samples": samples,
                "unit": "1",
                "subject": "square lattice",
                "conditions": f"mean crossing level, {size}x{size}, open boundaries",
            }
        ],
        f,
    )
