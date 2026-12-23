#!/usr/bin/env python3
"""Compares the two tools. The rule was fixed before anyone took the test.

    python3 analyse.py [results/answers.jsonl]
    python3 analyse.py --peek      compare before everyone has taken part
    python3 analyse.py --power     how large a difference the test can detect
"""
import json
import math
import pathlib
import random
import statistics
import sys

HERE = pathlib.Path(__file__).resolve().parent
CAP = json.loads((HERE / "questions.json").read_text())["cap_seconds"]
TOOLS = ("site", "abstracts")
PLANNED = 20


def cost(answer):
    """Seconds to a right answer. A wrong or missing one costs the full time,
    so guessing quickly doesn't pay."""
    return max(1.0, min(answer["seconds"], CAP)) if answer["right"] else CAP


def log_ratio(answers):
    """One person: how much longer the site took than the abstracts, as a logarithm."""
    total = {t: sum(cost(a) for a in answers if a["tool"] == t) for t in TOOLS}
    return math.log(total["site"] / total["abstracts"])


def p_value(ratios, shift=0.0):
    """Exact test: if the tool made no difference, each person's result was as
    likely to come out the other way round, because chance chose the order."""
    centred = [r - shift for r in ratios]
    seen = abs(sum(centred)) - 1e-9
    n = len(centred)
    if n <= 14:
        sums = [0.0]
        for c in centred:
            sums = [s + d for s in sums for d in (c, -c)]
    else:
        rng = random.Random(1)
        sums = [sum(c if rng.random() < 0.5 else -c for c in centred) for _ in range(20_000)] + [sum(centred)]
    return sum(abs(s) >= seen for s in sums) / len(sums)


def interval(ratios):
    """All differences the test can't rule out at 5%."""
    middle = statistics.fmean(ratios)
    ends = []
    for sign in (-1, 1):
        inside, outside = 0.0, 5.0
        if p_value(ratios, middle + sign * outside) > 0.05:
            return None  # too few people to rule anything out
        for _ in range(20):
            half = (inside + outside) / 2
            if p_value(ratios, middle + sign * half) > 0.05:
                inside = half
            else:
                outside = half
        ends.append(math.exp(middle + sign * inside))
    return ends


def read(path):
    people = {}
    for line in pathlib.Path(path).read_text().splitlines():
        row = json.loads(line)
        person = people.setdefault(row["person"], {"answers": [], "end": None, "start": None})
        if row["kind"] == "answer" and not row["practice"]:
            person["answers"].append(row)
        elif row["kind"] in ("start", "end"):
            person[row["kind"]] = row
    return people


def report(path, peek):
    people = {k: v for k, v in read(path).items() if v["start"]}
    whole = {k: v for k, v in people.items() if len(v["answers"]) == 10}
    print(f"{len(whole)} people finished, {len(people) - len(whole)} stopped early and are left out\n")
    if not whole:
        return
    if len(whole) < PLANNED and not peek:
        print(f"The comparison appears after {PLANNED} people. Stopping when the numbers look good would make them meaningless.")
        return
    every = [a for v in whole.values() for a in v["answers"]]
    print(f"{'':28}{'site':>10}{'abstracts':>12}")
    count = {t: [a for a in every if a["tool"] == t] for t in TOOLS}

    def line(name, f):
        print(f"{name:28}{f(count['site']):>10}{f(count['abstracts']):>12}")

    line("right", lambda a: f"{sum(x['right'] for x in a)}/{len(a)}")
    line("wrong but sure", lambda a: sum(not x["right"] and x["sure"] == 3 for x in a))
    line("not found or out of time", lambda a: sum(x["answer"] is None for x in a))
    line("already known", lambda a: sum(x["from_memory"] for x in a))
    line("median seconds when right", lambda a: round(statistics.median([x["seconds"] for x in a if x["right"]] or [math.nan]), 0))
    line("would rather use", lambda a: sum(bool(v["end"]) and v["end"]["preferred"] == a[0]["tool"] for v in whole.values()))

    print("\nRight answers by question, site against abstracts")
    for q in sorted({a["question"] for a in every}):
        cells = [[a for a in count[t] if a["question"] == q] for t in TOOLS]
        print("  " + q + "   " + "   ".join(f"{sum(a['right'] for a in c)}/{len(c)}" for c in cells))

    ratios = [log_ratio(v["answers"]) for v in whole.values()]
    ratio, p, ends = math.exp(statistics.fmean(ratios)), p_value(ratios), interval(ratios)
    print(f"\nTime to right answers, site divided by abstracts: {ratio:.2f}" + (f" (95% interval {ends[0]:.2f} to {ends[1]:.2f})" if ends else ""))
    print(f"p = {p:.3f}, exact sign-flip test over {len(ratios)} people")

    right = {t: sum(a["right"] for a in count[t]) for t in TOOLS}
    sure = {t: sum(not a["right"] and a["sure"] == 3 for a in count[t]) for t in TOOLS}
    if len(whole) < PLANNED:
        verdict = f"Too early: the plan needs {PLANNED} people."
    elif p < 0.05 and ratio < 1 and right["site"] >= right["abstracts"]:
        verdict = "The site is better at this task."
    elif p < 0.05 and ratio > 1:
        verdict = "The site is worse at this task."
    else:
        verdict = "No difference shown. That isn't proof that there is none: look at the interval."
    print("\n" + verdict)
    if sure["site"] > sure["abstracts"]:
        print("Warning: the site left people sure of wrong answers more often. Find out why before anything else.")
    comments = [(k, v["end"]["comment"]) for k, v in whole.items() if v["end"] and v["end"]["comment"].strip()]
    for person, text in comments:
        print(f"\n[{person}] {text}")


def power():
    """Made-up people. The spreads are guesses, not measurements."""
    rng = random.Random(7)

    def person(speedup):
        answers = []
        own, liking = rng.gauss(0, 0.4), rng.gauss(0, 0.25)
        for tool in TOOLS:
            for _ in range(5):
                effect = -math.log(speedup) + liking if tool == "site" else 0
                seconds = 100 * math.exp(own + effect + rng.gauss(0, 0.6))
                answers.append({"tool": tool, "seconds": seconds, "right": seconds < CAP and rng.random() < 0.8})
        return log_ratio(answers)

    # The t-test gives nearly the same answer as the exact one, much faster.
    critical = {8: 2.365, 12: 2.201, 16: 2.131, 20: 2.093, 24: 2.069}

    def detects(ratios):
        return abs(statistics.fmean(ratios)) > critical[len(ratios)] * statistics.stdev(ratios) / math.sqrt(len(ratios))

    speeds = (1.0, 1.3, 1.5, 2.0, 2.5)
    print("Chance to detect a difference, simulated 2,000 times\n" + f"{'people':>8}" + "".join(f"{f'{s}x faster':>14}" for s in speeds))
    for n in critical:
        print(f"{n:>8}" + "".join(f"{sum(detects([person(s) for _ in range(n)]) for _ in range(2000)) / 2000:>14.0%}" for s in speeds))


if __name__ == "__main__":
    if "--power" in sys.argv:
        power()
    else:
        paths = [a for a in sys.argv[1:] if not a.startswith("--")]
        report(paths[0] if paths else HERE / "results" / "answers.jsonl", "--peek" in sys.argv)
