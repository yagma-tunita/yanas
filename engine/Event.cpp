#include "Event.hpp"

#include <cstddef>
#include <new>

#include "../core/SlabPool.hpp"

namespace
{
    // 16-byte header in front of every event object: magic for pooled slots,
    // zero for the fallback path, so operator delete never has to guess.
    constexpr std::size_t kHeader = 16;
    constexpr std::uint64_t kPooledMagic = 0x45564E54504F4F4Cull;
    constexpr std::size_t kSlotBytes = 128;

    struct EventMemory
    {
        SlabPool pool{ kSlotBytes + kHeader, 256 };
        std::size_t heapAllocs = 0;

        static EventMemory &Get()
        {
            static EventMemory instance;
            return instance;
        }
    };
}

void *Event::operator new(std::size_t bytes)
{
    EventMemory &mem = EventMemory::Get();
    if(bytes <= kSlotBytes)
    {
        void *slot = mem.pool.Allocate(kSlotBytes);
        if(slot)
        {
            *reinterpret_cast<std::uint64_t *>(slot) = kPooledMagic;
            return static_cast<std::byte *>(slot) + kHeader;
        }
    }
    ++mem.heapAllocs;
    void *raw = ::operator new(bytes + kHeader);
    *reinterpret_cast<std::uint64_t *>(raw) = 0;
    return static_cast<std::byte *>(raw) + kHeader;
}

void Event::operator delete(void *p) noexcept
{
    if(!p)
        return;
    std::byte *raw = static_cast<std::byte *>(p) - kHeader;
    if(*reinterpret_cast<std::uint64_t *>(raw) == kPooledMagic)
        EventMemory::Get().pool.Release(raw);
    else
        ::operator delete(raw);
}

void Event::operator delete(void *p, std::size_t) noexcept
{
    Event::operator delete(p);
}

const char *Event::Name() const
{
    return "event";
}

namespace EventStats
{
    std::size_t PooledLive()
    {
        return EventMemory::Get().pool.Live();
    }

    std::size_t HeapAllocations()
    {
        return EventMemory::Get().heapAllocs;
    }
}
