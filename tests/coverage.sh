#!/usr/bin/env bash
set -e
cd "$(dirname "$0")/.." || exit 1

THRESHOLD="${COVERAGE_MIN:-85}"
COV="${COV_BUILD:-build/cov}"
EXE="$COV/ysn"

rm -rf "$COV"
JOBS="${JOBS:-4}"
if ! make BUILD="$COV" TARGET="$EXE" COVERAGE=1 -j"$JOBS" >/tmp/yn_cov_build.log 2>&1; then
    echo "coverage: build failed"
    tail -20 /tmp/yn_cov_build.log
    exit 1
fi

run() {
    [ -e "$1" ] || return 0
    timeout "${COV_TEST_TIMEOUT:-10}" "$EXE" "$1" >/dev/null 2>&1 || true
}

echo "coverage: scenarios"
for t in tests/*.txt tests/*.lua tests/config.yn; do
    run "$t"
done
printf 'demo\nstate\nquit\n' | timeout "${COV_TEST_TIMEOUT:-10}" "$EXE" >/dev/null 2>&1 || true
printf 'help\nhelp topics\ncheatsheet\nsearch bgp\nabout\ndoctor\ncheck\nreport\ndraw\nstate\nquit\n' | timeout 120 "$EXE" >/dev/null 2>&1 || true
"$EXE" --help >/dev/null 2>&1 || true
"$EXE" --version >/dev/null 2>&1 || true
"$EXE" --features >/dev/null 2>&1 || true
"$EXE" --jobs 2 examples/01_two_hosts.txt no_such_file.txt >/dev/null 2>&1 || true
echo "coverage: unit"
"$EXE" --json tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --log /tmp/yn_cov_log.jsonl tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --report tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --check tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --digest tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --trace /tmp/yn_cov_trace.jsonl tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --jobs 2 examples/01_two_hosts.txt examples/03_router.txt >/dev/null 2>&1 || true
"$EXE" --json --log /tmp/yn_cov_jsonl tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --jobs 1 examples/01_two_hosts.txt >/dev/null 2>&1 || true
"$EXE" --expect-digest 00 tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --bogus >/dev/null 2>&1 || true
"$EXE" --check >/dev/null 2>&1 || true
"$EXE" --jobs 0 >/dev/null 2>&1 || true
"$EXE" --check --strict tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --report --digest tests/auto_ping.txt >/dev/null 2>&1 || true
printf 'node status\nquit\n' | timeout 5 "$EXE" --monitor on -i tests/auto_ping.txt >/dev/null 2>&1 || true
cat > /tmp/yn_cov_monitor_scene.txt <<'EOF'
add device A end
add device B end
add port A aa:bb:cc:00:91:01 10.91.0.1/24
add port B aa:bb:cc:00:91:02 10.91.0.2/24
port name A:0 uplink
port name B:0 uplink
connect A:0 B:0 0
port queue A:0 on 4096 16 mgmt red ecn 100
port queue A:0 prio 1 on 4096 16
udp-flow A 10.91.0.2 5000 2 64 1
fault crash at 2s @all recover 1s cold
group edge add A B
EOF
printf 'node status\nquit\n' | timeout 5 "$EXE" --monitor on -i /tmp/yn_cov_monitor_scene.txt >/dev/null 2>&1 || true
rm -f /tmp/yn_cov_monitor_scene.txt /tmp/yanas-monitor-*
cat > /tmp/yn_cov_monitor.snap <<'EOF'
V|1
T|1000
D|A|end|up|0|0|0|0|0|0|0|1|1|0
P|A|0|uplink|up|up|1|1|0|10000000000|1|100|0|50|0|0|0|0|0|0|0|B:0
Q|A|0|0|2|128|1|0|0|5|100|200
F|A|1|1|1|2|10.0.0.2|5000|64|1000000000
X|at|crash|1000|A|cold|0|0|0
M|throughputBps|10
M|rxFrames|1
E|
EOF
rm -f /tmp/yn_cov_monitor.snap.stop
( sleep 1; touch /tmp/yn_cov_monitor.snap.stop ) &
timeout 3 "$EXE" --monitor attach /tmp/yn_cov_monitor.snap >/dev/null 2>&1 || true
rm -f /tmp/yn_cov_monitor.snap /tmp/yn_cov_monitor.snap.stop /tmp/yanas-monitor-*
{
  echo "V|1"; echo "T|2000"
  for i in $(seq 1 16); do echo "D|D$i|end|up|0|0|0|0|0|0|0|1|1|0"; done
  for i in $(seq 1 16); do echo "P|D$i|0|-|up|up|1|1|0|10000000000|1|100|0|50|0|0|0|0|0|0|0|-"; done
  for i in $(seq 1 16); do echo "Q|D$i|0|0|1|64|0|0|0|1|10|10"; done
  for i in $(seq 1 16); do echo "F|D$i|1|1|1|2|10.0.0.2|5000|64|1000000000"; done
  for i in $(seq 1 12); do echo "X|at|crash|1000|D$i|cold|0|0|0"; done
  echo "E|"
} > /tmp/yn_cov_monitor_big.snap
rm -f /tmp/yn_cov_monitor_big.snap.stop
( sleep 1; touch /tmp/yn_cov_monitor_big.snap.stop ) &
timeout 3 "$EXE" --monitor attach /tmp/yn_cov_monitor_big.snap >/dev/null 2>&1 || true
printf 'V|1\nT|0\nD|A|end|up|0|0|0|0|0|0|0|0|0|0\nE|\n' > /tmp/yn_cov_monitor_empty.snap
rm -f /tmp/yn_cov_monitor_empty.snap.stop
( sleep 1; touch /tmp/yn_cov_monitor_empty.snap.stop ) &
timeout 3 "$EXE" --monitor attach /tmp/yn_cov_monitor_empty.snap >/dev/null 2>&1 || true
rm -f /tmp/yn_cov_monitor_big.snap /tmp/yn_cov_monitor_big.snap.stop /tmp/yn_cov_monitor_empty.snap /tmp/yn_cov_monitor_empty.snap.stop /tmp/yanas-monitor-*
cat > /tmp/yn_cov_lua_error.lua <<'EOF'
after(1, function() error("boom") end)
run(2)
EOF
"$EXE" -q /tmp/yn_cov_lua_error.lua >/dev/null 2>&1 || true
cat > /tmp/yn_cov_lua_every_error.lua <<'EOF'
every(1, function() error("boom") end, 2)
run(3)
EOF
"$EXE" -q /tmp/yn_cov_lua_every_error.lua >/dev/null 2>&1 || true
cat > /tmp/yn_cov_lua_callbacks.lua <<'EOF'
after(1, function()
  assert(not pcall(function() run(1) end))
  assert(not pcall(function() exec("run 1") end))
end)
run(2)
EOF
"$EXE" -q /tmp/yn_cov_lua_callbacks.lua >/dev/null 2>&1 || true
cat > /tmp/yn_cov_edges.txt <<'EOF'
add device A end
fault crash at
fault crash at 1s
fault crash at 1s @none
fault crash every 0s A
fault crash count 1
node crash
node recover
node bogus
node status @none
port name A:0 bad!name
group edge add NOPE
describe NOPE
describe A:9
port queue
port queue A:0 off
port queue A:0 on
port queue A:0 on 100 1 mgmt bad
port queue A:0 prio 9 on 100
port queue A:0 red 0 0 1 0.5
port queue A:0 wred 0 64 0 1 0.5
port sched A:0
port sched A:0 wrr
queue status A:9
link stats A:9
switch delay SW 1ns
switch buffer SW 100
pfc A:0
pfc A:0 status
set nic A rate bad
set link A:0 bad
set port A:0 bad
set device A bad
set device A mtbf bad
fault flap A:0 1 1
fault every 1s A:0 down 0
fault at 1s A:0 down
EOF
"$EXE" -q --keep-going /tmp/yn_cov_edges.txt >/dev/null 2>&1 || true
rm -f /tmp/yn_cov_lua_error.lua /tmp/yn_cov_lua_every_error.lua /tmp/yn_cov_lua_callbacks.lua /tmp/yn_cov_edges.txt
"$EXE" --monitor off -q tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --monitor auto -q tests/auto_ping.txt >/dev/null 2>&1 || true
"$EXE" --monitor bogus >/dev/null 2>&1 || true
"$EXE" --monitor attach >/dev/null 2>&1 || true
"$EXE" --param bad >/dev/null 2>&1 || true
"$EXE" --sweep bad tests/experiment_sweep_nonexistent.txt >/dev/null 2>&1 || true
"$EXE" --no-lua tests/lua_ping.lua >/dev/null 2>&1 || true
"$EXE" --quiet --keep-going tests/auto_ping.txt >/dev/null 2>&1 || true
for tmpl in basic ospf6 multicast; do
    rm -rf /tmp/yn_cov_init
    "$EXE" init /tmp/yn_cov_init --template "$tmpl" >/dev/null 2>&1 || true
    "$EXE" -q /tmp/yn_cov_init/lab.txt >/dev/null 2>&1 || true
    rm -rf /tmp/yn_cov_init
done

mkdir -p "$COV"
if g++ -std=c++17 -O0 -g --coverage -iquote . \
        tests/unit/*.cpp \
        "$COV"/obj/core/*.o "$COV"/obj/device/*.o "$COV"/obj/device/end/*.o "$COV"/obj/device/router/*.o "$COV"/obj/link/*.o \
        "$COV"/obj/engine/*.o "$COV"/obj/topo/*.o "$COV"/obj/netstack/*.o "$COV"/obj/app/LineEditor.o \
        -o "$COV"/cov_unit --coverage -lm >/tmp/yn_cov_unit.log 2>&1; then
    timeout 300 ./"$COV"/cov_unit >/dev/null 2>&1 || true
else
    echo "coverage: unit binary build failed"
    tail -15 /tmp/yn_cov_unit.log
    make clean >/dev/null 2>&1
    exit 1
fi

rm -f ./*.gcov
for d in core device device/end device/router link engine topo netstack app; do
    gcov -o "$COV/obj/$d" "$COV"/obj/$d/*.gcno
done >/tmp/yn_gcov.txt 2>&1 || true

awk -v THRESH="$THRESHOLD" '
  /^File / {
    f = $0;
    infile = ($0 ~ /\.cpp/ && $0 !~ /\/usr\// && $0 !~ /third_party\// && $0 !~ /\/usr\/lib\//);
    havefile = 1;
    next;
  }
  /No executable lines/ {
    havefile = 0;
    next;
  }
  /Lines executed:/ {
    if(!havefile) next;
    havefile = 0;
    if(!infile) next;
    if(seen[f]) next;
    seen[f] = 1;
    p=$2; sub(/.*:/,"",p); sub(/%/,"",p); t=$4+0;
    executed += (p+0)*t/100.0; total += t;
  }
  END {
    if(total == 0) { print "coverage: no data"; exit 1; }
    pct = executed*100.0/total;
    printf "coverage: %.1f%% (%d/%d project lines), threshold %s%%\n", pct, int(executed+0.5), total, THRESH;
    if(pct+0 < THRESH+0) exit 1;
  }
' /tmp/yn_gcov.txt

rc=$?
rm -f ./*.gcov
rm -f tests/netsim_test.pcap tests/netsim_tcp_test.pcap tests/netsim_saved.yn tests/netsim_ipv6_saved.yn tests/netsim_acl_saved.yn tests/netsim_acl6_saved.yn tests/netsim_nat_saved.yn tests/netsim_span_saved.yn tests/netsim_bgp_saved.yn tests/netsim_bgp_filter_saved.yn tests/netsim_bgp_asf_saved.yn tests/netsim_bgp_prepend_saved.yn tests/netsim_bgp_comm_saved.yn tests/netsim_bgp_max_saved.yn tests/netsim_lldp_saved.yn tests/netsim_bgp_rr_saved.yn tests/netsim_vrrp_saved.yn tests/netsim_portsec_saved.yn tests/netsim_lacp_saved.yn tests/netsim_stpguard_saved.yn tests/netsim_slaac_saved.yn tests/netsim_bgp_comm_saved2.yn tests/netsim_bgp_rt_saved.yn tests/netsim_pbr_saved.yn tests/netsim_igmp_saved.yn tests/netsim_snmp_saved.yn tests/netsim_snmp_v2_saved.yn tests/netsim_snmp_v3_saved.yn tests/netsim_snmp_v3_priv_saved.yn tests/netsim_qos_saved.yn tests/netsim_qospol_saved.yn tests/netsim_qosrem_saved.yn tests/netsim_dhcp6_saved.yn tests/netsim_dhcp6pd_saved.yn tests/netsim_mroute6_saved.yn tests/netsim_bgp_agg_saved.yn tests/netsim_mroute_saved.yn tests/netsim_pim_sm_saved.yn tests/netsim_pim6_sm_saved.yn tests/netsim_vrf_saved.yn tests/ospf6_saved.yn tests/netsim_ospf6_ipsec_saved.yn tests/bgp6_saved.yn
exit "$rc"
