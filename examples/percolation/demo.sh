#!/bin/sh
# Builds a small repository out of real computations. Takes about ten seconds.
#
#   examples/percolation/demo.sh [folder]     (default: ./demo-lab)
#
# The three people are examples, all played by you. Every number is measured on
# your machine while this runs.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
scios=${SCIOS_BIN:-$here/../../target/release/scios}
lab=${1:-demo-lab}
mkdir -p "$lab"
SCIOS_REPO=$(cd "$lab" && pwd)
export SCIOS_REPO
cd "$here"

"$scios" init
for person in ana ben chloe; do "$scios" id new "example-$person" >/dev/null; done

echo; echo "Ana states a claim that could be wrong, and measures."
"$scios" commit theory.json
"$scios" run --as example-ana --id pc-union-find --domain percolation \
  --title "Threshold of the 64x64 square lattice, by union-find" \
  --input union_find.py --supports one-threshold -- python3 union_find.py 64 400 1

echo; echo "Ben replicates it with an unrelated program."
"$scios" run --as example-ben --id pc-flood-fill --domain percolation \
  --title "Threshold of the 64x64 square lattice, by flooding" \
  --input flood_fill.py --supports one-threshold --replicates pc-union-find -- python3 flood_fill.py 64 400 2

echo; echo "Chloe re-runs Ana's code, and reviews it."
"$scios" rerun pc-union-find --as example-chloe --allow-exec
"$scios" review pc-union-find --as example-chloe --verdict sound --checked code,methods \
  --competing-interests none --text "Read the program. Clusters are merged correctly and the error is the standard error of the mean."

echo; echo "Ana writes the argument."
"$scios" commit argument.json

echo; echo "Ben tries a tiny lattice, and gets a different answer."
"$scios" run --as example-ben --id pc-tiny --domain percolation \
  --title "Threshold of the 8x8 square lattice, by flooding" \
  --input flood_fill.py --challenges one-threshold -- python3 flood_fill.py 8 4000 4

echo; echo "What the graph says now:"
"$scios" show one-threshold
"$scios" conflicts
"$scios" verify
echo
echo "Next: is Ben's result a refutation, or is 8x8 a different subject? See README.md."
