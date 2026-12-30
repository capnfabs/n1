#!/bin/bash
# Installed by n1. Announces the names in the file $1 (one per line) on the local network, as
# NAME.local, and again when the Pi's addresses change. n1 restarts this when the file changes.
# Which addresses, and why: decisions/2026-12-30-announce-private-ipv6.md in n1's repository.
set -u
mapfile -t names < "$1"
declare -A pids # by "NAME ADDRESS"

addresses() { # the IPv4 one used to reach other networks (nothing is sent), then an IPv6 one of the same interface
  local dev v4 v6
  read -r dev v4 < <(ip -4 -o route get 192.0.2.1 2>/dev/null | sed -n 's/.* dev \([^ ]*\).* src \([0-9.]*\).*/\1 \2/p')
  [ -n "$v4" ] || return
  echo "$v4"
  v6=$(ip -6 -o addr show dev "$dev" -tentative -deprecated -temporary 2>/dev/null | sed -n 's/.* inet6 \([^/ ]*\).*/\1/p')
  grep -m1 '^f[cd]..:' <<< "$v6" || grep -m1 '^fe[89ab].:' <<< "$v6"
}

while true; do
  mapfile -t now < <(addresses)
  for key in "${!pids[@]}"; do
    if [[ " ${now[*]} " != *" ${key#* } "* ]]; then
      kill "${pids[$key]}" 2>/dev/null
      unset 'pids[$key]'
    fi
  done
  running=" $(jobs -pr | tr '\n' ' ')"
  for name in "${names[@]}"; do
    # IPv6 only while IPv4 is up: if another device takes the name, clients must not get a mix of both devices
    v4_up=yes
    for address in "${now[@]}"; do
      key="$name $address"
      if [[ "$running" == *" ${pids[$key]:-none} "* ]]; then
        [ -n "$v4_up" ] || kill "${pids[$key]}" 2>/dev/null
      elif [ -n "$v4_up" ]; then
        # Not running: new, lost the name to another device, or Avahi was restarted
        avahi-publish -a -R "$name.local" "$address" &
        pids[$key]=$!
        v4_up=
      fi
    done
  done
  sleep 5
done
