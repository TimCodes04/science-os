# Reader test

Does the site help people answer questions faster and more correctly than reading abstracts? If it doesn't, a better design is needed before more features.

Each person answers five questions with the site and five with a searchable list of the same 136 abstracts. Both lists of questions cover the same five kinds of task. The computer decides which tool and which list come first, balanced over every four people.

## Before the first person

1. **Have the answers checked.** Someone who knows cosmology should read the key without having seen the site. The questions, the answers and the site's texts all come from the same AI agent, so a shared mistake is possible.

   ```bash
   python3 run.py --key
   ```

2. **Try it with two people** whose results don't count, and fix what confuses them. Don't change the questions or the site after that.

   ```bash
   python3 run.py --results pilot
   ```

3. **Find 20 people** who read English well and don't work on this topic. Physics students are ideal, because they are closest to the readers the site is for. Leave out anyone who has seen the site, or knows which tool you made.

## Running it

It needs `cargo build --release` in this repository and `npm run build` in `science-os-web`. Use one computer with a wide screen, and allow pop-ups for the page.

```bash
python3 run.py
```

Open <http://127.0.0.1:8200> and hand over the computer. Allow 45 minutes per person. Reload the page for the next one.

Say this, and nothing about who made what:

> You'll look things up with two tools. We want to know how the tools compare, not how good you are. I can't help with the questions, but tell me if something is broken.

Sit out of sight and note where people get stuck. That will teach you more than the numbers.

Something you can send to invite people:

> I'm testing two ways to look up what science knows about a question, and I need people to try both. It takes 45 minutes on my computer, and you don't need to know the topic. I store your answers and times under a number, not your name. Would you have time this week?

Answers are kept in `results/answers.jsonl`, which git ignores. It holds no names, so don't add any. If someone asks you to delete theirs, remove the lines with their number.

## The rule, fixed in advance

```bash
python3 analyse.py
```

- **What counts:** the time to a right answer. A wrong or missing answer costs the full four minutes, so quick guessing doesn't pay.
- **The site is better** if people are faster with p < 0.05 and it has at least as many right answers.
- **Wrong but sure** is counted separately. If the site produces more of it, that is worse than being slow, because it misleads.
- **The comparison stays hidden until 20 people have finished.** Stopping as soon as the numbers look good would make them meaningless. Whoever stops early is left out and counted.

Why 20? This is the chance to detect a difference, simulated with guessed spreads (`python3 analyse.py --power`):

| People | 1.5 times faster | 2 times faster |
|---|---|---|
| 12 | 36% | 69% |
| 20 | 56% | 91% |

So "no difference shown" doesn't mean that there is none, unless it is a large one.

## What it can't tell you

- **Abstracts are a weak opponent.** Most people would ask a search engine or an AI assistant, or read a review article. Beating abstracts is the first hurdle, not the last.
- **It tests looking things up**, not whether someone understands the debate, trusts the site or would come back.
- **One topic**, chosen because it suits the site: many numbers and a clear dispute.
- **The site's texts were written by the same agent as the questions.** The wording was checked so that obvious search words lead to an answer in both tools, but that bias can't be removed completely.

The abstracts come from arXiv, with formulas turned into plain text.
