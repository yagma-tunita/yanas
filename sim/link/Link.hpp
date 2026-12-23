#pragma once

#include <cstdint>
#include <random>
#include "../core/EthernetFrame.hpp"
#include "../core/TimeUnits.hpp"

struct Port;
struct Scheduler;

struct LinkPath
{
    uint64_t delay = Seconds(1);
    uint64_t rateBps = 10000000000ull;
    double lossPct = 0.0;
    double dupPct = 0.0;
    uint64_t jitter = 0;
    double ber = 0.0;
};

struct Link
{
    Port *A = nullptr;
    Port *B = nullptr;
    Scheduler *scheduler = nullptr;
    bool enabled = true;

    // path[0] is A -> B and path[1] is B -> A.  A cable can have
    // asymmetric capacity, propagation delay and bit-error rate.
    LinkPath path[2];

    uint16_t mtu = 1500;
    uint16_t ipIdCounter = 1;
    uint64_t busyUntil[2] = { 0, 0 };
    uint64_t busyTicks[2] = { 0, 0 };
    uint64_t frames[2] = { 0, 0 };
    uint64_t bytes[2] = { 0, 0 };
    uint64_t drops[2] = { 0, 0 };
    std::mt19937 rng{ 0x5eed1234u };

    int DirFrom(const Port *from) const { return from == B ? 1 : 0; }
    LinkPath &Path(int dir) { return path[dir & 1]; }
    const LinkPath &Path(int dir) const { return path[dir & 1]; }
    uint64_t Rate(int dir) const { return Path(dir).rateBps; }
    uint64_t RateFrom(const Port *from) const { return Rate(DirFrom(from)); }
    uint64_t IncomingRate(const Port *to) const { return Rate(DirFrom(to) ^ 1); }

    void SetScheduler(Scheduler *s);
    void SetDelay(uint64_t d);
    void SetDelay(int dir, uint64_t d);
    void SetUp(bool up);
    bool IsUp() const { return enabled; }
    void SetBer(double rate);
    void SetBer(int dir, double rate);

    void SetLoss(double pct);
    void SetLoss(int dir, double pct);
    void SetDup(double pct);
    void SetDup(int dir, double pct);
    void SetJitter(uint64_t max);
    void SetJitter(int dir, uint64_t max);
    void SetMtu(uint16_t bytes) { mtu = bytes; }
    void SetRate(uint64_t bps);
    void SetRate(int dir, uint64_t bps);
    uint64_t SerializationTicks(const EthernetFrame &frame, int dir = 0) const;
    uint64_t FreeAt(Port *from) const;
    void ClearImpair(int dir = -1);

    void Transmit(Port *from, const FramePtr &frame);
    Port* Other(Port*from) const;
    bool IsConnected() const;
    void Connected(Port *x, Port *y);

    Link() = default;
    Link(Port *A, Port *B);
};
