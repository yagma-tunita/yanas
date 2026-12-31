#pragma once

#include "../core/EthernetFrame.hpp"
#include "../engine/Event.hpp"
#include <cstdint>

struct Port;

struct FrameDelivery : Event
{
    Port *to = nullptr;
    FramePtr frame;
    uint64_t ingressEpoch = 0;
    uint64_t deviceEpoch = 0;

    void Execute(Engine &) override;
    const char *Name() const override;

    FrameDelivery() = default;
    FrameDelivery(Port *to, FramePtr frame);
};
