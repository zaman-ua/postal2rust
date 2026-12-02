#!/bin/bash
# cold-cache A/B of the load-time CPU/GPU cap: alternates capped / uncapped pilot launches, survives board resets
OUT=$1; shift
: > $OUT
H=root@10.77.0.2
waitup() { for i in $(seq 1 90); do ssh -o ConnectTimeout=4 -o BatchMode=yes $H true 2>/dev/null && return 0; sleep 4; done; return 1; }
for cfg in "$@"; do
  waitup || { echo "$cfg: board never came back" >> $OUT; exit 1; }
  sleep 20   # let the boot settle
  name="cold-$cfg-$(date +%H%M%S)"
  if [ "$cfg" = capped ]; then CMD="CAPSECS=60 ./capped.sh Postal2Rust $name.log"; else CMD="./pilot.sh Postal2Rust $name.log"; fi
  ssh $H "cd /home/zaman/games/postal2rust; sync; echo 3 > /proc/sys/vm/drop_caches; rm -f $name.sum; nohup bash -c '$CMD' > $name.sum 2>&1 &" 2>/dev/null
  t0=$(date +%s); res=""
  while [ $(( $(date +%s) - t0 )) -lt 200 ]; do
    sleep 5
    if ! ping -c1 -W2 10.77.0.2 >/dev/null 2>&1; then sleep 3; ping -c1 -W2 10.77.0.2 >/dev/null 2>&1 || { res="RESET after $(( $(date +%s) - t0 )) s"; break; }; fi
    s=$(ssh -o ConnectTimeout=4 -o BatchMode=yes $H "cat /home/zaman/games/postal2rust/$name.sum" 2>/dev/null | grep -a windows)
    [ -n "$s" ] && { res="OK $s"; break; }
  done
  [ -z "$res" ] && res="TIMEOUT"
  echo "$cfg ($name): $res" >> $OUT
done
echo DONE >> $OUT
