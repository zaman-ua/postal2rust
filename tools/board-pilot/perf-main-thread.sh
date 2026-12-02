#!/bin/bash
cd /home/zaman/games/postal2rust
rm -f /tmp/p2.data p2.sum
./pilot.sh Postal2Rust p2.log > p2.sum 2>&1 &
for i in $(seq 1 120); do P=$(ps -eo pid,comm | awk '$2=="Postal2Rust"{print $1; exit}'); [ -n "$P" ] && break; sleep 1; done
sleep 40
perf record -e "cpu-clock/freq=499/" --call-graph fp -t $P -o /tmp/p2.data -- sleep 50 > /tmp/p2.perf.log 2>&1
perf script -i /tmp/p2.data -F tid,time,event,ip,sym 2>/dev/null | gzip -c > /tmp/p2.script.gz
echo PERF2-DONE >> p2.sum
