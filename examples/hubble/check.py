#!/usr/bin/env python3
"""Compares every quote and number in this folder with the abstracts on arXiv.

    python3 check.py

It proves that the words and numbers were copied correctly. It can't tell
whether they were understood correctly: that takes someone who reads the paper.
"""
import json
import pathlib
import re
import sys
import time
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET

HERE = pathlib.Path(__file__).resolve().parent
ATOM = {"a": "http://www.w3.org/2005/Atom"}


def plain(text):
    return re.sub(r"\s+", " ", text).strip()


def fetch(ids):
    found = {}
    for i in range(0, len(ids), 40):
        query = urllib.parse.urlencode({"id_list": ",".join(ids[i:i + 40]), "max_results": 40})
        with urllib.request.urlopen(f"https://export.arxiv.org/api/query?{query}", timeout=60) as r:
            root = ET.fromstring(r.read())
        for entry in root.findall("a:entry", ATOM):
            arxiv = re.sub(r"v\d+$", "", entry.findtext("a:id", "", ATOM).split("/abs/")[-1])
            found[arxiv] = (plain(entry.findtext("a:title", "", ATOM)), plain(entry.findtext("a:summary", "", ATOM)))
        time.sleep(3)  # arXiv asks for this
    return found


def numbers(text):
    return {float(n) for n in re.findall(r"\d+(?:\.\d+)?|\.\d+", text)}


def main():
    units = [op for f in sorted(HERE.glob("*.json")) for op in json.loads(f.read_text())["operations"] if op.get("sources")]
    papers = fetch(sorted({s["id"] for u in units for s in u["sources"]}))
    wrong, computed = [], []
    for u in units:
        for s in u["sources"]:
            title, abstract = papers.get(s["id"], ("", ""))
            if plain(s["title"]) != title:
                wrong.append(f"{u['id']}: the title of {s['id']} is {title!r}")
            if plain(s["quote"]) not in abstract:
                wrong.append(f"{u['id']}: the quote isn't in the abstract of {s['id']}")
        quoted = numbers(" ".join(s["quote"] for s in u["sources"]))
        for m in u.get("measurements", []):
            for name in ("value", "uncertainty", "uncertainty_minus", "systematic"):
                n = m.get(name)
                if n is None or abs(n) in quoted:
                    continue
                note = f"{u['id']}: {name} {n} isn't in the quote. {m.get('conditions', '')}"
                (computed if "quadrature" in m.get("conditions", "") else wrong).append(note.strip())
    print(f"{len(units)} units from {len(papers)} papers")
    for line in computed:
        print("computed:", line)
    for line in wrong:
        print("WRONG:", line)
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main())
