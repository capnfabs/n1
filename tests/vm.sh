#!/bin/sh
# Creates or starts the throwaway test VM. Delete it with: limactl delete -f n1-test
set -eu
if limactl list -q | grep -qx n1-test; then
  limactl start --tty=false n1-test
else
  limactl start --tty=false --name=n1-test --cpus=4 --memory=4 --disk=20 --mount-none template:ubuntu-26.04
fi
