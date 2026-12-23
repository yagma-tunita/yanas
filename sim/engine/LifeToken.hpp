#pragma once

#include <memory>
#include <utility>
#include <vector>

// A small cooperative lifetime flag shared by an owner (device, port or TCP
// connection) and the work it has scheduled.  Delayed work may outlive the
// object that created it; checking the token before every callback keeps that
// work harmless without forcing the simulation queue to support cancellation
// by id (which would make removals O(number of queued events)).
//
// Tokens are shared_ptr-owned so queued events can retain a token after its
// owner is destroyed.  Owners must call Kill() (their destructors do) rather
// than relying on the token's destructor: queued events still hold a
// reference to it.
class LifeToken
{
public:
    LifeToken() = default;
    LifeToken(const LifeToken&) = delete;
    LifeToken& operator=(const LifeToken&) = delete;

    bool Alive() const noexcept { return alive; }

    // Dependents are weak children.  A composite token (for example a fault
    // affecting several devices) dies when any owner it depends on dies.
    // Killing is idempotent and marks the token dead before recursing, so
    // accidentally introduced cycles cannot recurse forever.
    void AddDependent(const std::shared_ptr<LifeToken>& child) noexcept
    {
        if(!child || child.get() == this)
            return;
        if(!alive)
        {
            child->Kill();
            return;
        }
        for(const auto& existing : dependents)
            if(existing.lock() == child)
                return;
        dependents.emplace_back(child);
    }

    void Kill() noexcept
    {
        if(!alive)
            return;
        alive = false;
        auto children = std::move(dependents);
        dependents.clear();
        for(auto& weak : children)
            if(auto child = weak.lock())
                child->Kill();
    }

private:
    bool alive = true;
    std::vector<std::weak_ptr<LifeToken>> dependents;
};

using LifeTokenPtr = std::shared_ptr<LifeToken>;
