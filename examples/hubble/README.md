# How fast is the universe expanding?

Two families of measurements disagree about the Hubble constant, and nobody knows why. This folder turns that debate into questions, claims and links, to test whether it can be read without opening the papers.

```bash
examples/hubble/demo.sh
```

| File | Content |
|---|---|
| `questions.json` | Three questions: how fast, why the answers differ, and how much early dark energy there was |
| `values.json` | 117 published values from 1 paper each. 33 were replaced by a later result of the same team or method |
| `explanations.json` | Ten proposed reasons for the disagreement, with evidence and objections |
| `argument.json` | What is left of those reasons |

## What to know before you trust it

- **An AI agent transcribed it, from the abstracts only.** Nobody has reviewed it. That is why every unit says "unreviewed".
- **The selection isn't systematic.** It covers the main methods and teams, with 136 papers from arXiv. Papers that only report a value in the full text are missing.
- **The titles, summaries and links are the agent's.** So are the conditions under "what would prove it wrong". The quotes and numbers are the authors'.
- **Three errors were computed**, by adding published errors in quadrature. Their conditions say so.
- **Distances in σ assume independent errors.** Many of these results share supernovae, calibrators or the microwave background.

If you know this field, corrections are welcome. A review of one value is more useful than another value.

## Check it

```bash
python3 examples/hubble/check.py
```

This fetches the abstracts from arXiv and compares every title, quote and number. It proves that they were copied correctly, not that they were understood correctly.

## Does it help readers?

Nobody knows yet. [reader-test](reader-test/README.md) is an experiment to find out: the site against the abstracts of the same papers.
