#include "EventQueue.hpp"
#include <utility>

// ---- overflow min-heap (the previous binary heap, unchanged) ----

bool EventCompare::operator()(const std::unique_ptr<Event> &a, const std::unique_ptr<Event> &b) const
{
    if (a->time != b->time)
        return a->time > b->time;
    return a->seq > b->seq;
}

void EventQueue::HeapPush(std::unique_ptr<Event> ev)
{
    heap.push_back(std::move(ev));
    std::size_t i = heap.size() - 1;
    while(i > 0)
    {
        std::size_t parent = (i - 1) / 2;
        if(!less(heap[parent], heap[i]))
            break;
        std::swap(heap[parent], heap[i]);
        i = parent;
    }
}

std::unique_ptr<Event> EventQueue::PopHeap()
{
    if(heap.empty())
        return nullptr;

    std::unique_ptr<Event> ev = std::move(heap.front());
    std::unique_ptr<Event> last = std::move(heap.back());
    heap.pop_back();
    if(!heap.empty())
    {
        heap.front() = std::move(last);
        std::size_t i = 0;
        while(true)
        {
            std::size_t left = i * 2 + 1;
            std::size_t right = left + 1;
            std::size_t best = i;
            if(left < heap.size() && less(heap[best], heap[left]))
                best = left;
            if(right < heap.size() && less(heap[best], heap[right]))
                best = right;
            if(best == i)
                break;
            std::swap(heap[i], heap[best]);
            i = best;
        }
    }
    return ev;
}

// ---- timing wheel ----
//
// Invariants kept by PlaceWheel and SetCursor, with d = event.time - cursor:
//   level 0   : d < 64
//   level l>0 : 2^(6l) <= d < 2^(6(l+1))
// They give two facts Seek relies on: the earliest event of the queue sits in
// the lowest non-empty level, and inside that level in the first non-empty slot
// scanning forward from the cursor's own slot (every event of the level is less
// than one full cycle of 64 slots ahead).

void EventQueue::PlaceWheel(std::unique_ptr<Event> ev)
{
    const uint64_t d = ev->time - cursor;
    int level = 0;
    while(level < kLevels - 1 && d >= (uint64_t(1) << (kBits * (level + 1))))
        ++level;
    const int slot = int((ev->time >> (kBits * level)) & (kSlots - 1));
    std::vector<std::unique_ptr<Event>> &bucket = slots[level][slot];
    if(level == 0 && head[slot] < bucket.size() && bucket.back()->seq > ev->seq)
    {
        // A cascaded event can be older than the events already queued for this
        // timestamp, so a level-0 bucket is kept ordered by `seq` instead of
        // relying on insertion order alone.
        std::size_t at = bucket.size();
        while(at > head[slot] && bucket[at - 1]->seq > ev->seq)
            --at;
        bucket.insert(bucket.begin() + std::ptrdiff_t(at), std::move(ev));
    }
    else
    {
        bucket.push_back(std::move(ev));
    }
    mask[level] |= (uint64_t(1) << slot);
}

void EventQueue::Redistribute(int level, int slot)
{
    std::vector<std::unique_ptr<Event>> &v = slots[level][slot];
    const std::size_t from = (level == 0) ? head[slot] : 0;
    scratch.clear();
    for(std::size_t i = from; i < v.size(); ++i)
        if(v[i])
            scratch.push_back(std::move(v[i]));
    v.clear();
    if(level == 0)
        head[slot] = 0;
    mask[level] &= ~(uint64_t(1) << slot);

    for(std::unique_ptr<Event> &ev : scratch)
    {
        if(ev->time < cursor || ev->time - cursor >= kHorizon)
            HeapPush(std::move(ev));
        else
            PlaceWheel(std::move(ev));
    }
    scratch.clear();
}

// Advancing the cursor can leave events in a level they are no longer due in;
// cascade every bucket whose window the cursor has reached.
void EventQueue::SetCursor(uint64_t t)
{
    if(t <= cursor)
        return;

    uint64_t from[kLevels] = {};
    uint64_t to[kLevels] = {};
    for(int l = 1; l < kLevels; ++l)
    {
        from[l] = cursor >> (kBits * l);
        to[l] = t >> (kBits * l);
    }
    cursor = t;

    for(int l = 1; l < kLevels; ++l)
    {
        if(to[l] == from[l])
            continue;
        if(to[l] - from[l] >= uint64_t(kSlots))
        {
            for(int s = 0; s < kSlots; ++s)
                if(mask[l] & (uint64_t(1) << s))
                    Redistribute(l, s);
            continue;
        }
        for(uint64_t w = from[l] + 1; w <= to[l]; ++w)
        {
            const int s = int(w & (kSlots - 1));
            if(mask[l] & (uint64_t(1) << s))
                Redistribute(l, s);
        }
    }
}

void EventQueue::DrainOverflow()
{
    while(!heap.empty())
    {
        const uint64_t t = heap.front()->time;
        if(t < cursor || t - cursor >= kHorizon)
            break;
        PlaceWheel(PopHeap());
    }
}

bool EventQueue::FindNextBucket(int &level, int &slot)
{
    for(int l = 0; l < kLevels; ++l)
    {
        if(mask[l] == 0)
            continue;
        const int base = int((cursor >> (kBits * l)) & (kSlots - 1));
        for(int i = 0; i < kSlots; ++i)
        {
            const int s = (base + i) & (kSlots - 1);
            if(mask[l] & (uint64_t(1) << s))
            {
                level = l;
                slot = s;
                return true;
            }
        }
    }
    return false;
}

uint64_t EventQueue::EarliestInBucket(int level, int slot) const
{
    const std::vector<std::unique_ptr<Event>> &bucket = slots[level][slot];
    const std::size_t from = (level == 0) ? head[slot] : 0;
    uint64_t earliest = ~uint64_t(0);
    for(std::size_t i = from; i < bucket.size(); ++i)
        if(bucket[i] && bucket[i]->time < earliest)
            earliest = bucket[i]->time;
    return earliest;
}

// Moves the cursor forward until the earliest queued event is either the front
// of the current level-0 bucket or the top of the overflow heap.
void EventQueue::Seek()
{
    DrainOverflow();
    for(;;)
    {
        int level = 0;
        int slot = 0;
        if(!FindNextBucket(level, slot))
            return;
        if(level == 0 && slot == int(cursor & (kSlots - 1)))
            return;
        const uint64_t earliest = EarliestInBucket(level, slot);
        if(earliest == ~uint64_t(0) || earliest <= cursor)
            return;
        SetCursor(earliest);
    }
}

std::unique_ptr<Event> EventQueue::Pop()
{
    if(count == 0)
        return nullptr;

    Seek();
    const int current = int(cursor & (kSlots - 1));
    const bool pastInHeap = !heap.empty() && heap.front()->time < cursor;
    std::unique_ptr<Event> ev;
    if(pastInHeap || (mask[0] & (uint64_t(1) << current)) == 0)
    {
        ev = PopHeap();
        // The heap only answers when its top is the earliest event in the queue,
        // so the wheel can follow it: that is what brings far-future events
        // back into the wheel as the simulation advances.
        if(ev && ev->time > cursor)
            SetCursor(ev->time);
    }
    else
    {
        std::vector<std::unique_ptr<Event>> &bucket = slots[0][current];
        ev = std::move(bucket[head[current]]);
        ++head[current];
        if(head[current] >= bucket.size())
        {
            bucket.clear();
            head[current] = 0;
            mask[0] &= ~(uint64_t(1) << current);
        }
    }
    --count;
    return ev;
}

const Event *EventQueue::Top()
{
    if(count == 0)
        return nullptr;

    Seek();
    const int current = int(cursor & (kSlots - 1));
    if(!heap.empty() && heap.front()->time < cursor)
        return heap.front().get();
    if(mask[0] & (uint64_t(1) << current))
        return slots[0][current][head[current]].get();
    return heap.empty() ? nullptr : heap.front().get();
}

void EventQueue::Push(std::unique_ptr<Event> ev)
{
    ++count;
    // Behind the cursor, or beyond the wheel horizon: the heap keeps it and
    // hands it back once the cursor is close enough.
    if(ev->time < cursor || ev->time - cursor >= kHorizon)
    {
        HeapPush(std::move(ev));
        return;
    }
    PlaceWheel(std::move(ev));
}

void EventQueue::Clear()
{
    for(int l = 0; l < kLevels; ++l)
    {
        for(int s = 0; s < kSlots; ++s)
            slots[l][s].clear();
        mask[l] = 0;
    }
    for(int s = 0; s < kSlots; ++s)
        head[s] = 0;
    heap.clear();
    scratch.clear();
    cursor = 0;
    count = 0;
}

bool EventQueue::Empty() const { return count == 0; }
std::size_t EventQueue::Size() const { return count; }
void EventQueue::Reserve(std::size_t n) { heap.reserve(n); }
