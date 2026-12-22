#!/bin/bash
# Runs the remote file system tests against throw-away servers on localhost.
# Usage: scripts/test-remote.sh /path/to/rclone
set -euo pipefail
RCLONE=${1:-rclone}
cd "$(dirname "$0")/.."
D=$(mktemp -d)
export RUSTCOMMANDER_HOME=$D/conf
PIDS=()
cleanup() { kill "${PIDS[@]}" 2>/dev/null || true; rm -rf "$D"; }
trap cleanup EXIT
serve() { mkdir -p "$D/$1/bucket"; "$RCLONE" --config /dev/null --cache-dir "$D/cache" serve "$@" >"$D/$1.log" 2>&1 & PIDS+=($!); }
serve sftp "$D/sftp" --addr 127.0.0.1:52022 --user u --pass p
serve ftp "$D/ftp" --addr 127.0.0.1:52021 --user u --pass p --passive-port 52100-52200
serve webdav "$D/webdav" --addr 127.0.0.1:52080 --user u --pass p
serve s3 "$D/s3" --addr 127.0.0.1:52090 --auth-key key,secret
# The system's OpenSSH, with key login.
ssh-keygen -qt ed25519 -N '' -f "$D/host"; ssh-keygen -qt ed25519 -N '' -f "$D/id"
mkdir "$D/ssh"; cp "$D/id.pub" "$D/auth"
printf '%s\n' "Port 52222" "ListenAddress 127.0.0.1" "HostKey $D/host" "AuthorizedKeysFile $D/auth" "StrictModes no" \
  "UsePAM no" "PidFile none" "Subsystem sftp internal-sftp" >"$D/sshd_config"
/usr/sbin/sshd -D -e -f "$D/sshd_config" >"$D/sshd.log" 2>&1 & PIDS+=($!)
for p in 52022 52021 52080 52090 52222; do for _ in $(seq 50); do nc -z 127.0.0.1 $p 2>/dev/null && break; sleep 0.1; done; done
export MUC_REMOTE="${ONLY:-sftp://u:p@127.0.0.1:52022/bucket ftp://u:p@127.0.0.1:52021/bucket webdav://u:p@127.0.0.1:52080/bucket s3://key:secret@bucket/?endpoint=http://127.0.0.1:52090 sftp://$USER@127.0.0.1:52222$D/ssh?key=$D/id}"
export MUC_REMOTE_BAD="sftp://u:no@127.0.0.1:52022/ ftp://u:no@127.0.0.1:52021/ webdav://u:no@127.0.0.1:52080/ s3://key:no@bucket/?endpoint=http://127.0.0.1:52090"
cargo test -q --test remote -- --nocapture --test-threads 1 || { tail -n 15 "$D"/*.log; exit 1; }
