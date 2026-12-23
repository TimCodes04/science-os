"""Site percolation threshold on the square lattice, by adding sites one at a
time and tracking clusters with union-find (Newman and Ziff, PRL 85, 4104, 2000).

Usage: python3 union_find.py <lattice size> <samples> <seed>
"""
import json
import math
import random
import sys

size, samples, seed = (int(a) for a in sys.argv[1:4])
rng = random.Random(seed)


def spanning_fraction():
    n = size * size
    top, bottom = n, n + 1
    parent = list(range(n + 2))
    is_open = [False] * n

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    order = list(range(n))
    rng.shuffle(order)
    for count, site in enumerate(order, 1):
        is_open[site] = True
        row, col = divmod(site, size)
        joined = []
        if row == 0:
            joined.append(top)
        if row == size - 1:
            joined.append(bottom)
        if row > 0 and is_open[site - size]:
            joined.append(site - size)
        if row < size - 1 and is_open[site + size]:
            joined.append(site + size)
        if col > 0 and is_open[site - 1]:
            joined.append(site - 1)
        if col < size - 1 and is_open[site + 1]:
            joined.append(site + 1)
        for other in joined:
            parent[find(other)] = find(site)
        if find(top) == find(bottom):
            return count / n


values = [spanning_fraction() for _ in range(samples)]
mean = sum(values) / samples
error = math.sqrt(sum((v - mean) ** 2 for v in values) / (samples - 1) / samples)
json.dump(
    [
        {
            "metric": "site_percolation_threshold",
            "value": mean,
            "uncertainty": error,
            "samples": samples,
            "unit": "1",
            "subject": "square lattice",
            "conditions": f"mean spanning fraction, {size}x{size}, open boundaries",
        }
    ],
    open("results.json", "w"),
)
