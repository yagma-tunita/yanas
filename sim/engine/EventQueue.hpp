#pragma once

#include <cstdint>
#include <cstddef>
#include <memory>
#include <vector>
#include "Event.hpp"

// Ordering used by the overflow heap: ascending `time`, then ascending `seq`.
struct EventCompare
{
    bool operator()(const std::unique_ptr<Event> &a, const std::unique_ptr<Event> &b) const;
};

// Event queue: a four-level hierarchical timing wheel (64 slots x 6 bits per
// level, 1 ns granularity, 2^24 ns horizon) in front of a min-heap.
//
// Events within the horizon of the wheel's cursor live in the wheel and are
// popped in amortised O(1); events further out - and events scheduled behind
// the cursor, which discarding a cancelled event can cause - live in the heap
// and are moved into the wheel once the cursor comes within range.
//
// Ordering is exactly the previous heap ordering: ascending `time`, then
// ascending `seq`. `Engine::ScheduleAt` assigns `seq` from one monotonically
// increasing counter, so the events that share a timestamp are already in `seq`
// order inside a level-0 bucket (a slot at level 0 holds exactly one timestamp).
struct EventQueue
{
    static constexpr int kLevels = 4;
    static constexpr int kBits = 6;
    static constexpr int kSlots = 1 << kBits;
    static constexpr uint64_t kHorizon = uint64_t(1) << (kBits * kLevels);

    void Push(std::unique_ptr<Event> ev);
    std::unique_ptr<Event> Pop();
    // Peeking may advance the wheel cursor, so it is not a const operation.
    const Event *Top();
    void Clear();
    bool Empty() const;
    std::size_t Size() const;
    void Reserve(std::size_t n);

private:
    // Wheel. A bucket is a FIFO: level 0 pops from the front through `head`,
    // coarser levels are only ever drained whole.
    std::vector<std::unique_ptr<Event>> slots[kLevels][kSlots];
    std::size_t head[kSlots] = {};
    std::uint64_t mask[kLevels] = {};

    // Overflow min-heap: times outside the wheel horizon, or behind the cursor.
    std::vector<std::unique_ptr<Event>> heap;

    // Reused when a bucket is cascaded down a level; kept so cascading does not
    // allocate.
    std::vector<std::unique_ptr<Event>> scratch;

    std::uint64_t cursor = 0;
    std::size_t count = 0;

    EventCompare less;

    void PlaceWheel(std::unique_ptr<Event> ev);
    void DrainOverflow();
    bool FindNextBucket(int &level, int &slot);
    uint64_t EarliestInBucket(int level, int slot) const;
    void SetCursor(uint64_t t);
    void Redistribute(int level, int slot);
    void Seek();
    std::unique_ptr<Event> PopHeap();
    void HeapPush(std::unique_ptr<Event> ev);
};
