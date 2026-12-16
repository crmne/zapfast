#!/usr/bin/env bash
# monitor-resources.sh — lightweight /proc sampling for a whatsappRust PID.
#
# Usage: scripts/monitor-resources.sh <pid> [interval_seconds] [samples] [csv_file] [data_dir]
#   pid         application PID (e.g. from run-test-profile.sh output)
#   interval    seconds between samples (default 5)
#   samples     number of samples, 0 = forever (default 0)
#   csv_file    optional CSV path (default: stdout only)
#   data_dir    optional app data dir to size each sample (state/cache roots)
#
# Columns: unix_time, elapsed_s, rss_kb, pss_kb, private_dirty_kb,
#          cpu_pct_of_one_core, threads, voluntary_switches,
#          nonvoluntary_switches, open_fds, data_bytes, mem_available_kb
# No daemon, no dependencies beyond bash + coreutils.
set -euo pipefail

pid="${1:?usage: monitor-resources.sh <pid> [interval] [samples] [csv] [data_dir]}"
interval="${2:-5}"
samples="${3:-0}"
csv="${4:-}"
data_dir="${5:-}"
clk="$(getconf CLK_TCK)"

header="unix_time,elapsed_s,rss_kb,pss_kb,private_dirty_kb,cpu_pct_of_one_core,threads,voluntary_switches,nonvoluntary_switches,open_fds,data_bytes,mem_available_kb"
echo "$header"
case "$csv" in
  "") : ;;
  *) echo "$header" > "$csv" ;;
esac

start_epoch="$(date +%s)"
prev_cpu=""
prev_time=""
n=0
while :; do
  [ -d "/proc/$pid" ] || { echo "monitor: pid $pid gone after $n samples" >&2; break; }
  now_epoch="$(date +%s)"
  elapsed=$((now_epoch - start_epoch))
  rss=0; pss=0; priv=0
  while read -r key value _; do
    case "$key" in
      Rss:) rss="$value" ;;
      Pss:) pss="$value" ;;
      Private_Dirty:) priv="$value" ;;
    esac
  done < "/proc/$pid/smaps_rollup"
  read -ra stat_fields < "/proc/$pid/stat"
  cpu_ticks=$(( ${stat_fields[13]} + ${stat_fields[14]} ))
  cpu_pct=""
  if [ -n "$prev_cpu" ]; then
    now_s="$(date +%s.%N)"
    dt="$(awk -v a="$prev_time" -v b="$now_s" 'BEGIN{print b-a}')"
    cpu_pct="$(awk -v a="$prev_cpu" -v b="$cpu_ticks" -v clk="$clk" -v dt="$dt" 'BEGIN{ if (dt>0) printf "%.2f", (b-a)/clk/dt*100; else print "0.00"}')"
    prev_time="$now_s"
  else
    prev_time="$(date +%s.%N)"
    cpu_pct="0.00"
  fi
  prev_cpu="$cpu_ticks"
  threads="${stat_fields[19]}"
  vol=0; nvol=0
  while read -r key value _; do
    case "$key" in
      voluntary_ctxt_switches:) vol="$value" ;;
      nonvoluntary_ctxt_switches:) nvol="$value" ;;
    esac
  done < "/proc/$pid/status"
  fds="$(find "/proc/$pid/fd" -mindepth 1 -maxdepth 1 2>/dev/null | wc -l)"
  data_bytes=0
  if [ -n "$data_dir" ] && [ -e "$data_dir" ]; then
    data_bytes="$(du -sb "$data_dir" 2>/dev/null | cut -f1)"
  fi
  mem_avail="$(awk '/^MemAvailable:/{print $2}' /proc/meminfo)"
  line="$now_epoch,$elapsed,$rss,$pss,$priv,$cpu_pct,$threads,$vol,$nvol,$fds,$data_bytes,$mem_avail"
  echo "$line"
  case "$csv" in
    "") : ;;
    *) echo "$line" >> "$csv" ;;
  esac
  n=$((n + 1))
  if [ "$samples" != "0" ] && [ "$n" -ge "$samples" ]; then
    break
  fi
  sleep "$interval"
done
