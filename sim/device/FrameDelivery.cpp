#include "FrameDelivery.hpp"
#include "Port.hpp"
#include "Device.hpp"
#include <utility>

void FrameDelivery::Execute(Engine &)
{
    if(to == nullptr || to->link == nullptr ||
       to->ingressEpoch != ingressEpoch)
        return;
    if(to->owner == nullptr || to->owner->lifecycle.epoch != deviceEpoch)
        return;
    to->Receive(frame);
}

const char *FrameDelivery::Name() const
{
    return "frame";
}

FrameDelivery::FrameDelivery(Port *to, FramePtr frame)
    : to(to), frame(std::move(frame))
{
    if(to != nullptr)
    {
        guard = to->life;
        ingressEpoch = to->ingressEpoch;
        deviceEpoch = to->owner ? to->owner->lifecycle.epoch : 0;
    }
}
