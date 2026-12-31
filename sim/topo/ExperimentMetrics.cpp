#include "ExperimentMetrics.hpp"
#include "Topology.hpp"
#include "../engine/Engine.hpp"
#include "../device/Device.hpp"
#include "../device/Port.hpp"
#include "../device/EndDevice.hpp"
#include "../link/Link.hpp"

ExperimentMetrics CollectExperimentMetrics(Topology &topo, Engine &engine)
{
    ExperimentMetrics m;
    m.time = engine.Now();
    m.devices = topo.devices.size();
    m.links = topo.links.size();
    uint64_t queueDelaySum = 0;
    for(const auto &kv : topo.devices)
    {
        const Device *d = kv.second.get();
        m.nodeCrashes += d->lifecycle.crashes;
        m.nodeBoots += d->lifecycle.boots;
        m.nodeDownNs += d->Downtime(m.time);
        m.crashDroppedFrames += d->lifecycle.crashDroppedFrames;
        m.crashDroppedBytes += d->lifecycle.crashDroppedBytes;
        if(const EndDevice *ed = dynamic_cast<const EndDevice *>(d))
        {
            m.udpSinkPackets += ed->udpSinkPackets;
            m.udpSinkBytes += ed->udpSinkBytes;
        }
        for(const Port *p : d->portList)
        {
            m.rxFrames += p->counters.rx;
            m.txFrames += p->counters.tx;
            m.portDrops += p->counters.drop;
            if(p->link)
            {
                const int side = p->link->A == p ? 0 : 1;
                m.linkFrames += p->link->frames[side];
                m.linkBytes += p->link->bytes[side];
                m.linkDrops += p->link->drops[side];
                m.linkBusyNs += p->link->busyTicks[side];
            }
            for(const Port::PortQueue &q : p->queue.list)
            {
                m.queueDepthPackets += q.frames.size();
                m.queueBytes += q.bytes;
                m.queueDrops += q.drops;
                m.redDrops += q.redDrops;
                m.ecnMarks += q.ecnMarks;
                m.queueServed += q.served;
                queueDelaySum += q.delaySum;
                if(q.delayMax > m.maxQueueDelayNs)
                    m.maxQueueDelayNs = q.delayMax;
            }
            m.pfcSent += p->pfc.sent;
            m.pfcReceived += p->pfc.received;
        }
    }
    if(m.time)
        m.throughputBps = double(m.linkBytes) * 8.0e9 / double(m.time);
    if(m.queueServed)
        m.avgQueueDelayNs = double(queueDelaySum) / double(m.queueServed);
    return m;
}
