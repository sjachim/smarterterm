#!/bin/sh
# Build the vendored agent helper (vendor/intelligent-terminal/tools/wta) the way smarterterm
# ships it: with our product name in its texts. Extra arguments go to cargo (e.g. --release).
set -eu
cd "$(dirname "$0")/../vendor/intelligent-terminal/tools/wta"
WTA_PRODUCT_NAME=smarterterm exec cargo build "$@"
