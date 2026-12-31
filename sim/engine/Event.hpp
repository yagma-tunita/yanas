#pragma once

#include <cstdint>
#include <cstddef>
#include <memory>
#include "LifeToken.hpp"

struct Engine;

struct Event
{
    uint64_t time = 0;
    uint64_t seq = 0;
    bool cancelled = false;
    // Delayed events capture the lifetime of the object they will call into.
    // A null guard is valid for short-lived infrastructure events that own
    // all of the state they touch.
    LifeTokenPtr guard;

    Event() = default;
    Event(const Event&) = delete;
    Event& operator=(const Event&) = delete;

    virtual ~Event() = default;
    virtual void Execute(Engine & engine) = 0;
    virtual const char* Name()const;
    bool Stale() const { return guard && !guard->Alive(); }

    // Every event object — including every derived event created through
    // std::make_unique — allocates from the process-wide event slab, so a
    // steady-state simulation performs no heap allocation per event. Objects
    // that do not fit a slot fall back to the global allocator transparently.
    static void *operator new(std::size_t bytes);
    static void operator delete(void *p) noexcept;
    static void operator delete(void *p, std::size_t) noexcept;
};

namespace EventStats
{
    std::size_t PooledLive();
    std::size_t HeapAllocations();
}
