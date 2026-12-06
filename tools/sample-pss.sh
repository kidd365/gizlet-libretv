#!/bin/sh
set -eu
export LC_ALL=C

if [ "$#" -lt 1 ] || [ "$#" -gt 3 ]; then
    printf 'usage: %s PID [samples] [interval-seconds]\n' "$0" >&2
    exit 2
fi

app_pid=$1
samples=${2:-30}
interval=${3:-1}

for value in "$app_pid" "$samples"; do
    case "$value" in
        ''|*[!0-9]*) printf 'Expected positive integers.\n' >&2; exit 2 ;;
    esac
    if [ "$value" -le 0 ]; then
        printf 'Expected positive integers.\n' >&2
        exit 2
    fi
done
if ! awk -v value="$interval" 'BEGIN { exit !(value ~ /^[0-9]+(\.[0-9]+)?$/ && value > 0) }'; then
    printf 'Expected a positive sampling interval.\n' >&2
    exit 2
fi

printf 'elapsed_s,pid,sampled_processes,pss_kib,rss_kib,mem_available_kib\n'
read -r start _ < /proc/uptime
index=0
while [ "$index" -lt "$samples" ]; do
    read -r uptime _ < /proc/uptime
    ps -e -o pid= -o ppid= | awk -v root="$app_pid" -v start="$start" -v uptime="$uptime" '
        { parent[$1] = $2 }

        function sample(pid, path, line, fields, found) {
            path = "/proc/" pid "/smaps_rollup"
            while ((getline line < path) > 0) {
                split(line, fields)
                if (fields[1] == "Pss:") {
                    pss += fields[2]
                    found = 1
                } else if (fields[1] == "Rss:") {
                    rss += fields[2]
                }
            }
            close(path)
            count += found
            return found
        }

        END {
            if (!sample(root)) {
                print "Cannot read smaps_rollup for PID " root > "/dev/stderr"
                exit 1
            }
            for (pid in parent) {
                if (pid == root) continue
                ancestor = parent[pid]
                while (ancestor > 1 && ancestor in parent && ancestor != root) {
                    ancestor = parent[ancestor]
                }
                if (ancestor == root) sample(pid)
            }
            available = ""
            while ((getline line < "/proc/meminfo") > 0) {
                split(line, fields)
                if (fields[1] == "MemAvailable:") {
                    available = fields[2]
                    break
                }
            }
            close("/proc/meminfo")
            printf "%.2f,%s,%d,%d,%d,%s\n", uptime - start, root, count, pss, rss, available
        }
    '
    index=$((index + 1))
    if [ "$index" -lt "$samples" ]; then
        sleep "$interval"
    fi
done
