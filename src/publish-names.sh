#!/bin/bash
# Installed by n1. Announces the names in the file $1 (one per line) on the local network, as
# NAME.local, and again when the Pi's address changes. n1 restarts this when the file changes.
set -u
mapfile -t names < "$1"
declare -A pids
current=

address() { # the one used to reach other networks; nothing is sent
  ip -4 -o route get 192.0.2.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p'
}

while true; do
  now=$(address)
  if [ "$now" != "$current" ]; then
    for name in "${!pids[@]}"; do kill "${pids[$name]}" 2>/dev/null; done
    pids=()
    current=$now
  fi
  if [ -n "$now" ]; then
    running=" $(jobs -pr | tr '\n' ' ')"
    for name in "${names[@]}"; do
      # Not running: new, lost the name to another device, or Avahi was restarted
      if [[ "$running" != *" ${pids[$name]:-none} "* ]]; then
        avahi-publish -a -R "$name.local" "$now" &
        pids[$name]=$!
      fi
    done
  fi
  sleep 5
done
