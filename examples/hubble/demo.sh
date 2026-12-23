#!/bin/sh
# Loads what 136 papers say about the Hubble constant into a new repository.
#
#   examples/hubble/demo.sh [folder]     (default: ./hubble-lab)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
scios=${SCIOS_BIN:-$here/../../target/release/scios}
lab=${1:-hubble-lab}
mkdir -p "$lab"
SCIOS_REPO=$(cd "$lab" && pwd)
export SCIOS_REPO

"$scios" init
"$scios" id new hubble-reader --kind agent
for part in questions values explanations argument; do "$scios" commit "$here/$part.json" >/dev/null; done
"$scios" status
echo
"$scios" question hubble-tension
echo
echo "To read it in a browser, from the web app's folder after npm run build:"
echo "  scios --repo $SCIOS_REPO serve --web dist"
