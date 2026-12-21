topo.add_device("A", "end")
topo.add_device("B", "end")
topo.add_port("A", "aa:bb:cc:00:90:01", "10.90.0.1/24")
topo.add_port("B", "aa:bb:cc:00:90:02", "10.90.0.2/24")
topo.connect("A:0", "B:0", 1)
topo.port_name("A:0", "uplink")
assert(topo.device("A").ports[1].name == "uplink")
assert(topo.device("A").crashed == false)

assert(topo.group_add("edge", "A", "B") == 2)
assert(#topo.group("edge") == 2)
local groups = topo.groups()
assert(#groups == 1 and groups[1] == "edge")

local m0 = metrics()
assert(m0.time == 0 and m0.devices == 2 and m0.nodeCrashes == 0)

local ticks = 0
local crashAt = 0
local recoverAt = 0
after(1, function(t)
  crashAt = t
  local n = crash({ "A" })
  assert(n == 1)
  local s = topo.node("A")
  assert(s.crashed == true and s.crashes == 1)
  ticks = ticks + 1
end)
after(2, function(t)
  recoverAt = t
  local n = topo.recover({ "A" }, "cold")
  assert(n == 1)
  local s = topo.node("A")
  assert(s.crashed == false and s.boots == 1 and s.cold == 1)
  ticks = ticks + 1
end)
every(1, function(t)
  ticks = ticks + 1
end, 3)
run(3)

assert(ticks == 5)
assert(crashAt == 1000000000)
assert(recoverAt == 2000000000)
local m1 = metrics()
assert(m1.nodeCrashes == 1 and m1.nodeBoots == 1)
assert(m1.nodeDownNs == 1000000000)
local a = topo.node("A")
assert(a.downNs == 1000000000)
assert(a.lastCrash == crashAt and a.lastBoot == recoverAt)

assert(crash("@edge") == 2)
assert(topo.node("A").crashed == true and topo.node("B").crashed == true)
assert(recover({ "@edge" }, "warm") == 2)
local m2 = metrics()
assert(m2.nodeCrashes == 3 and m2.nodeBoots == 3)
assert(topo.node("A").warm == 1 and topo.node("B").warm == 1)

local pending = 0
cancel_timers()
after(1, function() pending = pending + 1 end)
cancel_timers()
run(1)
assert(pending == 0)
local flows = topo.flows("A")
assert(#flows == 0)
log("lua runtime done")
