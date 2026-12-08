#!/bin/sh
set -eu
export LC_ALL=C
umask 077

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    printf 'usage: %s SAMPLE_HTTP_URL [runs]\n' "$0" >&2
    exit 2
fi
sample=$1
runs=${2:-20}
case "$sample" in
    http://?*|https://?*) ;;
    *) printf 'Expected an HTTP or HTTPS sample URL.\n' >&2; exit 2 ;;
esac
case "$runs" in
    ''|*[!0-9]*) printf 'Expected 1 to 100 runs.\n' >&2; exit 2 ;;
esac
if ! [ "$runs" -ge 1 ] 2>/dev/null || ! [ "$runs" -le 100 ] 2>/dev/null; then
    printf 'Expected 1 to 100 runs.\n' >&2
    exit 2
fi

app=io.github.kidd365.libretv
tools=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
if [ ! -r "$tools/sample-pss.sh" ]; then
    printf 'Place sample-pss.sh next to this script.\n' >&2
    exit 2
fi
report=$(mktemp -d "$PWD/libretv-check.XXXXXXXX")
printf 'Report directory: %s\n' "$report"
{
    uname -sr
    if [ -r /proc/device-tree/model ]; then
        tr -d '\000' < /proc/device-tree/model
        printf '\n'
    fi
    gizlet target
    gizlet list | awk -v id="$app" '$1 == id { print; found = 1 } END { exit !found }'
} > "$report/system.txt" 2>&1 || {
    cat "$report/system.txt" >&2
    printf 'Install LibreTV before running this check.\n' >&2
    exit 1
}

trials="$report/trials.csv"
printf 'trial,resolution,first_frame_ms,decoded_frames,seek_position_ms,seek_elapsed_ms,cli_tree_peak_pss_kib,input_resolution\n' > "$trials"
trial=1
while [ "$trial" -le "$runs" ]; do
    log="$report/trial-$trial.log"
    memory="$report/trial-$trial-pss.csv"
    LIBRETV_TRACE=1 gizlet run "$app" --smoke "$sample" </dev/null > "$log" 2>&1 &
    run_pid=$!
    sh "$tools/sample-pss.sh" "$run_pid" 160 0.25 > "$memory" 2>/dev/null || :
    if ! wait "$run_pid"; then
        cat "$log" >&2
        gizlet run "$app" --probe > "$report/probe.log" 2>&1 || :
        exit 1
    fi
    peak=$(awk -F , '
        NR > 1 { if ($4 > peak) peak = $4 }
        END { print peak == "" ? "NA" : peak }
    ' "$memory")
    if ! metrics=$(awk -F '[=, ]+' -v peak="$peak" '
        /^[0-9]+x[0-9]+, first_frame_ms=[0-9]+, frames=[0-9]+, seek_position_ms=[0-9]+, seek_elapsed_ms=[0-9]+(, input=[0-9]+x[0-9]+)?$/ {
            input = (NF == 11 && $11 != "0x0") ? $11 : "NA"
            print $1 "," $3 "," $5 "," $7 "," $9 "," peak "," input
            matched++
        }
        END { exit matched != 1 }
    ' "$log"); then
        printf 'Trial %s did not produce timing data. Check the report and installed version.\n' "$trial" >&2
        exit 1
    fi
    printf '%s,%s\n' "$trial" "$metrics" >> "$trials"
    printf 'Trial %s/%s passed.\n' "$trial" "$runs"
    trial=$((trial + 1))
done

gizlet run "$app" --probe > "$report/probe.log" 2>&1
{
    for field in 3 6; do
        if [ "$field" -eq 3 ]; then name=first_frame_ms; else name=seek_elapsed_ms; fi
        awk -F , -v field="$field" 'NR > 1 { print $field }' "$trials" |
            sort -n |
            awk -v name="$name" '{
                samples[NR] = $1
            }
            END {
                median = (samples[int((NR + 1) / 2)] + samples[int((NR + 2) / 2)]) / 2
                p95 = samples[int((95 * NR + 99) / 100)]
                printf "%s median=%.1f p95=%d\n", name, median, p95
            }'
    done
    awk -F , '
        NR > 1 && $7 != "NA" { if ($7 > peak) peak = $7 }
        END { printf "cli_tree_peak_pss_kib=%s\n", peak == "" ? "NA" : peak }
    ' "$trials"
} > "$report/summary.txt"
cat "$report/probe.log" "$report/summary.txt"
