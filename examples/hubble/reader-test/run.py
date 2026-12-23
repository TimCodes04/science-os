#!/usr/bin/env python3
"""Runs the reader test on this computer.

    python3 run.py            start, then open http://127.0.0.1:8200
    python3 run.py --key      print the answer key for someone to check

Needs `cargo build --release` here and `npm run build` in science-os-web.
Answers are added to results/answers.jsonl, without names.
"""
import argparse
import json
import os
import pathlib
import random
import signal
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TEST = json.loads((HERE / "questions.json").read_text())
ITEMS = {q["id"]: q for s in TEST["sets"].values() for q in s}
PAGES = {
    "/": ("test.html", "text/html; charset=utf-8"),
    "/abstracts": ("abstracts.html", "text/html; charset=utf-8"),
    "/abstracts.json": ("abstracts.json", "application/json"),
}


def plan(person):
    """Which tool and which questions come first. Every four people get all four
    combinations, in random order, so practice and hard questions cancel out."""
    block, place = divmod(person - 1, 4)
    orders = [(tool, first) for tool in ("site", "abstracts") for first in "AB"]
    random.Random(f"hubble-{block}").shuffle(orders)
    tool, first = orders[place]
    other = {"site": "abstracts", "abstracts": "site", "A": "B", "B": "A"}
    return [(tool, first), (other[tool], other[first])]


def shown(question, person):
    """A question without its answer, with the options shuffled."""
    out = {k: question[k] for k in ("id", "text") if k in question}
    out["practice"] = question.get("practice", False)
    if "options" in question:
        order = list(range(len(question["options"])))
        if not question.get("keep_order"):
            random.Random(f"{person}-{question['id']}").shuffle(order)
        out["options"] = [{"value": i, "text": question["options"][i]} for i in order]
    return out


def is_right(question, answer):
    if answer is None:
        return False
    if "options" in question:
        return answer == question["answer"]
    return abs(answer - question["number"]) <= question["tolerance"]


class Results:
    def __init__(self, folder):
        folder.mkdir(parents=True, exist_ok=True)
        self.path = folder / "answers.jsonl"
        self.lock = threading.Lock()

    def add(self, line):
        with self.lock, self.path.open("a") as f:
            f.write(json.dumps({**line, "at": time.strftime("%Y-%m-%dT%H:%M:%S")}) + "\n")

    def next_person(self):
        with self.lock:
            lines = self.path.read_text().splitlines() if self.path.exists() else []
            person = 1 + max((json.loads(line)["person"] for line in lines), default=0)
            with self.path.open("a") as f:
                f.write(json.dumps({"kind": "reserved", "person": person}) + "\n")
            return person


def number(value, low, high):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not low <= value <= high:
        raise ValueError(f"{value!r} is not a number from {low} to {high}")
    return value


def handler(results, site):
    class Handler(BaseHTTPRequestHandler):
        def reply(self, status, body, kind="application/json"):
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path not in PAGES:
                return self.reply(404, b"not found", "text/plain")
            name, kind = PAGES[self.path]
            self.reply(200, (HERE / name).read_bytes(), kind)

        def do_POST(self):
            # Another web page can't send this type without asking first.
            if self.headers.get("Content-Type") != "application/json":
                return self.reply(415, b"{}")
            try:
                given = json.loads(self.rfile.read(min(int(self.headers["Content-Length"]), 20_000)))
                reply = {"/start": self.start, "/answer": self.answer, "/end": self.end}[self.path](given)
            except (KeyError, TypeError, ValueError) as error:
                return self.reply(400, json.dumps({"error": str(error)}).encode())
            self.reply(200, json.dumps(reply).encode())

        def start(self, given):
            knows = number(given["knows"], 1, 4)
            person = results.next_person()
            parts = plan(person)
            results.add({"kind": "start", "person": person, "knows": knows, "plan": parts})
            urls = {"site": site, "abstracts": "/abstracts"}
            return {
                "person": person,
                "cap": TEST["cap_seconds"],
                "parts": [{"tool": t, "url": urls[t], "questions": [shown(q, person) for q in TEST["sets"][s]]} for t, s in parts],
            }

        def answer(self, given):
            person = number(given["person"], 1, 10**6)
            question = ITEMS[given["question"]]
            answer = given["answer"]
            if answer is not None:
                number(answer, -10**9, 10**9)
            tool = next(t for t, s in plan(person) if question in TEST["sets"][s])
            results.add({
                "kind": "answer", "person": person, "question": question["id"], "practice": question.get("practice", False),
                "tool": tool, "answer": answer, "right": is_right(question, answer),
                "seconds": round(number(given["seconds"], 0, 10**5), 1), "timed_out": bool(given["timed_out"]),
                "sure": None if answer is None else number(given["sure"], 1, 3), "from_memory": bool(given["from_memory"]),
            })
            return {}

        def end(self, given):
            person = number(given["person"], 1, 10**6)
            if given["preferred"] not in ("site", "abstracts", "neither"):
                raise ValueError("unknown choice")
            results.add({"kind": "end", "person": person, "preferred": given["preferred"], "comment": str(given["comment"])[:5000]})
            return {}

        def log_message(self, *args):
            pass

    return Handler


def print_key():
    papers = {p["id"]: p for p in json.loads((HERE / "abstracts.json").read_text())}
    for q in ITEMS.values():
        print(f"\n{q['id']}{' (practice)' if q.get('practice') else ''}. {q['text']}")
        for i, option in enumerate(q.get("options", [])):
            print(f"   {'->' if i == q['answer'] else '  '} {option}")
        if "number" in q:
            print(f"   -> {q['number']} (± {q['tolerance']} accepted)")
        for proof in filter(None, (q, q.get("also"))):
            assert proof["quote"] in papers[proof["source"]]["abstract"], q["id"]
            print(f"      “{proof['quote']}” — {papers[proof['source']]['title']}, https://arxiv.org/abs/{proof['source']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--key", action="store_true", help="print the answer key and stop")
    parser.add_argument("--port", type=int, default=8200, help="the site uses the next one")
    parser.add_argument("--web", type=pathlib.Path, default=ROOT.parent / "science-os-web" / "dist", help="the built web app")
    parser.add_argument("--results", type=pathlib.Path, default=HERE / "results")
    args = parser.parse_args()
    if args.key:
        return print_key()

    scios = pathlib.Path(os.environ.get("SCIOS_BIN", ROOT / "target" / "release" / "scios")).resolve()
    if not scios.exists():
        sys.exit(f"{scios} is missing. Run `cargo build --release` in {ROOT}.")
    if not (args.web / "index.html").exists():
        sys.exit(f"{args.web} has no built web app. Run `npm run build` in science-os-web, or pass --web.")

    with tempfile.TemporaryDirectory() as lab:
        subprocess.run([str(HERE.parent / "demo.sh"), lab], check=True, stdout=subprocess.DEVNULL, env={**os.environ, "SCIOS_BIN": str(scios)})
        # Being told to stop ends the site too, not only this script.
        signal.signal(signal.SIGTERM, signal.default_int_handler)
        # Nobody can register, so a participant can't change the data.
        site = subprocess.Popen(
            [str(scios), "--repo", lab, "serve", "--web", str(args.web.resolve()), "--port", str(args.port + 1)],
            stdout=subprocess.DEVNULL,
        )
        try:
            server = ThreadingHTTPServer(("127.0.0.1", args.port), handler(Results(args.results), f"http://127.0.0.1:{args.port + 1}/"))
            print(f"Open http://127.0.0.1:{args.port}\nAnswers go to {args.results / 'answers.jsonl'}\nPress Ctrl+C to stop.", flush=True)
            server.serve_forever()
        except KeyboardInterrupt:
            pass
        finally:
            site.terminate()
            site.wait()


if __name__ == "__main__":
    main()
