#pragma once

#include <cstddef>
#include <cstdint>

struct Engine;
struct Topology;

struct ExperimentMetrics
{
    uint64_t time = 0;
    std::size_t devices = 0;
    std::size_t links = 0;
    uint64_t rxFrames = 0;
    uint64_t txFrames = 0;
    uint64_t portDrops = 0;
    uint64_t linkFrames = 0;
    uint64_t linkBytes = 0;
    uint64_t linkDrops = 0;
    uint64_t linkBusyNs = 0;
    double throughputBps = 0.0;
    uint64_t queueDepthPackets = 0;
    uint64_t queueBytes = 0;
    uint64_t queueDrops = 0;
    uint64_t redDrops = 0;
    uint64_t ecnMarks = 0;
    uint64_t queueServed = 0;
    double avgQueueDelayNs = 0.0;
    uint64_t maxQueueDelayNs = 0;
    uint64_t pfcSent = 0;
    uint64_t pfcReceived = 0;
    uint64_t udpSinkPackets = 0;
    uint64_t udpSinkBytes = 0;
    uint64_t nodeCrashes = 0;
    uint64_t nodeBoots = 0;
    uint64_t nodeDownNs = 0;
    uint64_t crashDroppedFrames = 0;
    uint64_t crashDroppedBytes = 0;
};

ExperimentMetrics CollectExperimentMetrics(Topology &topo, Engine &engine);
