#pragma once

#include "Mac.hpp"
#include <cstdint>
#include <cstddef>
#include <vector>
#include <string>
#include <memory>
#include <new>
#include <utility>

struct EthernetFrame
{
    static constexpr uint16_t kIPv4 = 0x0800;
    static constexpr uint16_t kIPv6 = 0x86DD;
    static constexpr uint16_t kARP  = 0x0806;
    static constexpr uint16_t kLLDP = 0x88CC;
    static constexpr uint16_t kSlow = 0x8809;
    static constexpr uint16_t kVlanTpid = 0x8100;
    static constexpr uint16_t kSTP  = 0x8E01;

    Mac dst;
    Mac src;
    uint16_t type = 0;
    std::vector<uint8_t> payload;

    bool hasVlanTag = false;
    uint16_t vlanId = 0;
    uint8_t vlanPcp = 0;
    bool vlanDei = false;

    // Intrusive reference count. Only MakeFrame hands out frames and only
    // FramePtr touches the count, so value copies of a frame carry a stale
    // count that nobody reads.
    mutable int refCount = 0;

    void Retain() const { ++refCount; }
    bool Drop() const { return --refCount == 0; }

    static void *operator new(std::size_t bytes);
    static void operator delete(void *p) noexcept;
    static void operator delete(void *p, std::size_t bytes) noexcept;

    bool HasVlan() const { return hasVlanTag; }
    uint16_t VlanId() const { return vlanId; }
    uint16_t Tci() const;

    EthernetFrame WithVlan(uint16_t vid, uint8_t pcp = 0, bool dei = false) const;
    EthernetFrame WithoutVlan() const;

    bool operator==(const EthernetFrame &e)const;
    bool IsBroadcast() const;
    std::string ToString() const;

    std::vector<uint8_t> ToBytes() const;
    static bool TryFromBytes(const uint8_t *data, std::size_t len, EthernetFrame &out);
    static bool TryFromBytes(const std::vector<uint8_t> &data, EthernetFrame &out);

    EthernetFrame() = default;
    EthernetFrame(Mac dst, Mac src, uint16_t type, std::vector<uint8_t> payload);
};

// Non-atomic intrusive reference to a frame. Replaces
// std::shared_ptr<const EthernetFrame>: the count lives in the frame itself and
// the frame object comes from a slab pool (see EthernetFrame::operator new),
// so handing a frame from hop to hop costs neither a heap allocation nor an
// atomic increment.
class FramePtr
{
public:
    FramePtr() = default;
    FramePtr(std::nullptr_t) {}

    FramePtr(const FramePtr &o) : ptr(o.ptr) { if(ptr) ptr->Retain(); }
    FramePtr(FramePtr &&o) noexcept : ptr(o.ptr) { o.ptr = nullptr; }
    ~FramePtr() { Reset(); }

    FramePtr &operator=(const FramePtr &o)
    {
        if(o.ptr) o.ptr->Retain();
        Reset();
        ptr = o.ptr;
        return *this;
    }

    FramePtr &operator=(FramePtr &&o) noexcept
    {
        if(this != &o)
        {
            Reset();
            ptr = o.ptr;
            o.ptr = nullptr;
        }
        return *this;
    }

    FramePtr &operator=(std::nullptr_t) { Reset(); return *this; }

    const EthernetFrame *get() const { return ptr; }
    const EthernetFrame *operator->() const { return ptr; }
    const EthernetFrame &operator*() const { return *ptr; }
    explicit operator bool() const { return ptr != nullptr; }

private:
    friend FramePtr AdoptFrame(EthernetFrame *frame);
    explicit FramePtr(EthernetFrame *p) : ptr(p) {}

    void Reset()
    {
        const EthernetFrame *old = ptr;
        ptr = nullptr;
        if(old && old->Drop())
            delete old;
    }

    const EthernetFrame *ptr = nullptr;
};

inline bool operator==(const FramePtr &a, const FramePtr &b) { return a.get() == b.get(); }
inline bool operator!=(const FramePtr &a, const FramePtr &b) { return a.get() != b.get(); }
inline bool operator==(const FramePtr &a, std::nullptr_t) { return a.get() == nullptr; }
inline bool operator!=(const FramePtr &a, std::nullptr_t) { return a.get() != nullptr; }
inline bool operator==(std::nullptr_t, const FramePtr &a) { return a.get() == nullptr; }
inline bool operator!=(std::nullptr_t, const FramePtr &a) { return a.get() != nullptr; }

// Takes ownership of a freshly allocated frame (reference count becomes 1).
FramePtr AdoptFrame(EthernetFrame *frame);

// Allocates the frame from the frame slab and returns it with one owner.
template<typename... Args>
FramePtr MakeFrame(Args &&...args)
{
    return AdoptFrame(new EthernetFrame(std::forward<Args>(args)...));
}

namespace FrameStats
{
    // Pooled frames currently alive / number of fallbacks to ::operator new.
    std::size_t PooledLive();
    std::size_t HeapAllocations();
}
