#!/bin/bash
# Runs the debug build with a script (see src/ui/script.rs) in a sandbox of its own.
# Usage: scripts/ui.sh script.txt [output dir]
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT=${2:-$(mktemp -d)}
mkdir -p "$OUT"
cd "$OUT"
rm -rf conf left right
mkdir -p conf java left/folder/sub right
[ -f prefs.json ] && cp prefs.json conf/preferences.json || cat > conf/preferences.json <<J
{"startup":"custom","startup_left":"$OUT/left","startup_right":"$OUT/right","confirm_quit":false}
J
printf 'hello\nworld\n' > left/readme.txt; printf '\000\001\002bin' > left/data.bin
echo x > left/file2.txt; echo x > left/file10.txt; echo hidden > left/.hidden; echo in > left/folder/inner.txt
ln -s readme.txt left/link; head -c 200000 /dev/urandom > left/big.dat
(cd left && zip -qr arc.zip folder readme.txt)
export RUSTCOMMANDER_HOME=$OUT/conf MUCOMMANDER_JAVA_HOME=$OUT/java MUC_SCRIPT=$SCRIPT
perl -e 'alarm 90; exec @ARGV' "$ROOT/target/debug/rustcommander" -AppleLanguages '(en)'
