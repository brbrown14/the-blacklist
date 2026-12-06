#!/bin/sh
# Host checks for node-exporter's textfile collector
# (docs/08-ops-legal-trust/observability.md): GPU present, driver branch,
# clock offset, Xid errors. Run as root every minute by
# blacklist-host-checks.timer:
#   sh deploy/host/host-checks.sh [TEXTFILE_DIR]
# UNVERIFIED: never run.
set -u

TEXTFILE_DIR="${1:-${BLACKLIST_TEXTFILE_DIR:-/srv/blacklist/textfile}}"
OUT="$TEXTFILE_DIR/bb_host.prom"
TMP="$OUT.$$"

smi_ok=0
branch=unknown
if version="$(nvidia-smi --query-gpu=driver_version --format=csv,noheader 2>/dev/null | head -n 1)" && [ -n "$version" ]; then
    smi_ok=1
    branch="${version%%.*}"
    case "$branch" in *[!0-9]*|"") branch=unknown ;; esac
fi

# Clock offset from chrony or systemd-timesyncd; absent when neither answers.
offset=""
if command -v chronyc >/dev/null 2>&1; then
    offset="$(chronyc -c tracking 2>/dev/null | cut -d, -f5)"
elif command -v timedatectl >/dev/null 2>&1; then
    # "Offset: +1.234ms" / "-12us" / "+0.5s"
    raw="$(timedatectl timesync-status 2>/dev/null | sed -n 's/^ *Offset: *//p')"
    case "$raw" in
        *us) offset="$(echo "${raw%us}" | awk '{printf "%.6f", $1 / 1000000}')" ;;
        *ms) offset="$(echo "${raw%ms}" | awk '{printf "%.6f", $1 / 1000}')" ;;
        *s)  offset="$(echo "${raw%s}" | awk '{printf "%.6f", $1}')" ;;
    esac
fi

# NVIDIA Xid errors in the kernel log since boot (a counter: resets on boot).
xid="$(journalctl -k -b --no-pager 2>/dev/null | grep -c 'NVRM: Xid' || true)"

{
    echo "# HELP bb_host_nvidia_smi_ok 1 when nvidia-smi answers on the host."
    echo "# TYPE bb_host_nvidia_smi_ok gauge"
    echo "bb_host_nvidia_smi_ok $smi_ok"
    echo "# HELP bb_host_driver_branch The NVIDIA driver branch (the GTX 1080 needs 580)."
    echo "# TYPE bb_host_driver_branch gauge"
    echo "bb_host_driver_branch{branch=\"$branch\"} 1"
    if [ -n "$offset" ]; then
        echo "# HELP bb_host_time_offset_seconds Clock offset from the time source."
        echo "# TYPE bb_host_time_offset_seconds gauge"
        echo "bb_host_time_offset_seconds $offset"
    fi
    echo "# HELP bb_host_gpu_xid_errors_total NVIDIA Xid errors in the kernel log since boot."
    echo "# TYPE bb_host_gpu_xid_errors_total counter"
    echo "bb_host_gpu_xid_errors_total ${xid:-0}"
} > "$TMP" && mv "$TMP" "$OUT"
