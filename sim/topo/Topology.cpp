#include "Topology.hpp"
#include "../device/Device.hpp"
#include "../device/Port.hpp"
#include "../link/Link.hpp"
#include "../device/EndDevice.hpp"
#include "../device/Switch.hpp"
#include "../device/Router.hpp"
#include "../engine/Engine.hpp"
#include <stdexcept>
#include <algorithm>
#include <utility>
#include <memory>
#include <cstddef>

Topology::Topology() = default;
Topology::~Topology() = default;

template <class T>
static T *CreateDevice(std::map<std::string, std::unique_ptr<Device>> &devices,
                       Engine *engine, const std::string &name)
{
    if (devices.count(name))
        throw std::invalid_argument("Topology: duplicate device '" + name + "'");
    if (devices.size() >= Topology::kMaxDevices)
        throw std::length_error("device limit reached (4096)");

    auto dev = std::make_unique<T>();
    T *raw = dev.get();
    if (engine)
    {
        raw->SetClock(engine);
        raw->SetScheduler(engine);
    }
    devices[name] = std::move(dev);
    return raw;
}

void Topology::SetEngine(Engine *e)
{
    engine = e;
    for (auto &kv : devices)
    {
        kv.second->SetClock(e);
        kv.second->SetScheduler(e);
    }
    for (auto &l : links)
        l->SetScheduler(e);
}

void Topology::Clear()
{
    for(auto &f : faults)
        if(f.cancel)
            f.cancel->cancelled = true;
    links.clear();
    for(auto &kv : devices)
        if(kv.second && kv.second->life)
            kv.second->life->Kill();
    for(auto &d : retiredDevices)
        if(d && d->life)
            d->life->Kill();
    for(auto &p : ports)
        if(p && p->life)
            p->life->Kill();
    for(auto &p : retiredPorts)
        if(p && p->life)
            p->life->Kill();
    devices.clear();
    retiredDevices.clear();
    ports.clear();
    retiredPorts.clear();
    deviceIndex.clear();
    faults.clear();
    groups.clear();
}

namespace
{
    void DetachLinksFor(std::vector<std::unique_ptr<Link>> &links, Port *p)
    {
        if(!p) return;
        for(auto it = links.begin(); it != links.end(); )
        {
            Link *l = it->get();
            if(l->A == p || l->B == p)
            {
                Port *other = (l->A == p) ? l->B : l->A;
                if(other) other->Detach(l);
                p->Detach(l);
                it = links.erase(it);
                // Removing a link is a link-down for both endpoints, just
                // like Link::SetUp(false).  This lets STP, LACP, VRRP and
                // LLDP purge state before the owning port/device disappears.
                if(other && other->owner)
                    other->owner->OnLinkDown(other);
                if(p->owner)
                    p->owner->OnLinkDown(p);
            }
            else
            {
                ++it;
            }
        }
    }

    void RetirePort(std::vector<std::unique_ptr<Port>> &ports,
                    std::vector<std::unique_ptr<Port>> &retired, Port *p)
    {
        for(auto it = ports.begin(); it != ports.end(); ++it)
        {
            if(it->get() == p)
            {
                retired.push_back(std::move(*it));
                ports.erase(it);
                return;
            }
        }
    }
}

void Topology::RemovePort(const std::string &device, std::size_t idx)
{
    Device *d = FindDevice(device);
    if(idx >= d->portList.size())
        throw std::out_of_range("port index out of range for '" + device + "'");

    Port *p = d->portList[idx];
    DetachLinksFor(links, p);
    d->portList.erase(d->portList.begin() + idx);
    d->OnPortRemoved(p, idx);
    if(p->life)
        p->life->Kill();
    RetirePort(ports, retiredPorts, p);

    if(Router *r = dynamic_cast<Router *>(d))
        r->RebuildConnected();
}

void Topology::RemoveDevice(const std::string &name)
{
    Device *d = FindDevice(name);

    std::vector<Port *> owned = d->portList;
    for(Port *p : owned)
    {
        DetachLinksFor(links, p);
        if(p->life)
            p->life->Kill();
    }
    if(d->life)
        d->life->Kill();
    for(Port *p : owned)
        RetirePort(ports, retiredPorts, p);
    d->portList.clear();
    auto it = devices.find(name);
    if(it != devices.end())
    {
        retiredDevices.push_back(std::move(it->second));
        devices.erase(it);
    }
    deviceIndex.erase(name);
    for(auto git = groups.begin(); git != groups.end(); )
    {
        auto &v = git->second;
        v.erase(std::remove(v.begin(), v.end(), name), v.end());
        if(v.empty())
            git = groups.erase(git);
        else
            ++git;
    }
}

void Topology::Disconnect(const std::string &device, std::size_t idx)
{
    Port *p = FindPort(device, idx);
    DetachLinksFor(links, p);
}

void Topology::RenameDevice(const std::string &oldName, const std::string &newName)
{
    if(newName.empty())
        throw std::invalid_argument("device name cannot be empty");
    if(devices.count(newName))
        throw std::invalid_argument("device '" + newName + "' already exists");

    auto it = devices.find(oldName);
    if(it == devices.end())
        throw std::invalid_argument("unknown device '" + oldName + "'");

    devices[newName] = std::move(it->second);
    devices.erase(it);
    deviceIndex.erase(oldName);
    deviceIndex.erase(newName);
    for(auto &kv : groups)
        for(std::string &member : kv.second)
            if(member == oldName)
                member = newName;
}

void Topology::SetPortIp(const std::string &device, std::size_t idx,
                         const Ipv4 &ip, uint8_t prefix)
{
    Port *p = FindPort(device, idx);
    p->SetIp(ip, prefix);

    Device *d = FindDevice(device);
    if(Router *r = dynamic_cast<Router *>(d))
        r->RebuildConnected();
}

EndDevice *Topology::AddEndDevice(const std::string &name)
{
    return CreateDevice<EndDevice>(devices, engine, name);
}

Switch *Topology::AddSwitch(const std::string &name)
{
    return CreateDevice<Switch>(devices, engine, name);
}

Router *Topology::AddRouter(const std::string &name)
{
    return CreateDevice<Router>(devices, engine, name);
}

Port *Topology::AddPort(const std::string &device, const Mac &mac)
{
    Device *dev = FindDevice(device);
    if (ports.size() >= kMaxPorts)
        throw std::length_error("port limit reached (65536)");
    if (dev->portList.size() >= kMaxPortsPerDevice)
        throw std::length_error("ports-per-device limit reached (1024)");

    auto up = std::make_unique<Port>();
    Port *p = up.get();
    p->mac = mac;
    p->owner = dev;
    p->nicRateBps = dev->EgressRateLimit();
    ports.push_back(std::move(up));
    dev->AddPort(p);
    return p;
}

Port *Topology::AddPort(const std::string &device, const Mac &mac,
                        const Ipv4 &ip, uint8_t prefix)
{
    Device *dev = FindDevice(device);
    if (ports.size() >= kMaxPorts)
        throw std::length_error("port limit reached (65536)");
    if (dev->portList.size() >= kMaxPortsPerDevice)
        throw std::length_error("ports-per-device limit reached (1024)");

    auto up = std::make_unique<Port>(mac, dev, ip, prefix, nullptr);
    Port *p = up.get();
    p->nicRateBps = dev->EgressRateLimit();
    ports.push_back(std::move(up));
    dev->AddPort(p);
    return p;
}

Link *Topology::Connect(const std::string &devA, std::size_t idxA,
                        const std::string &devB, std::size_t idxB,
                        uint64_t delay)
{
    Port *a = FindPort(devA, idxA);
    Port *b = FindPort(devB, idxB);
    if (a == nullptr || b == nullptr)
        throw std::invalid_argument("Topology: unknown port");
    if (a == b)
        throw std::invalid_argument("Topology: cannot connect a port to itself");
    if (links.size() >= kMaxLinks)
        throw std::length_error("link limit reached (65536)");
    if (a->link != nullptr)
        throw std::invalid_argument("Topology: port '" + devA + ":" +
                                    std::to_string(idxA) + "' is already connected");
    if (b->link != nullptr)
        throw std::invalid_argument("Topology: port '" + devB + ":" +
                                    std::to_string(idxB) + "' is already connected");

    auto up = std::make_unique<Link>(a, b);
    Link *l = up.get();
    l->SetScheduler(engine);
    l->SetDelay(delay);
    links.push_back(std::move(up));
    return l;
}

void Topology::AddRoute(const std::string &router, const Ipv4Subnet &dst, const Ipv4 &nextHop)
{
    Device *d = FindDevice(router);
    Router *r = dynamic_cast<Router *>(d);
    if (!r)
        throw std::invalid_argument("Topology: '" + router + "' is not a router");
    r->AddRoute(dst, nextHop, false);
}

Device *Topology::FindDevice(const std::string &name)
{
    auto hit = deviceIndex.find(name);
    if(hit != deviceIndex.end())
        return hit->second;
    auto it = devices.find(name);
    if (it == devices.end())
        throw std::invalid_argument("Topology: unknown device '" + name + "'");
    deviceIndex.emplace(name, it->second.get());
    return it->second.get();
}

Port *Topology::FindPort(const std::string &device, std::size_t idx)
{
    Device *d = FindDevice(device);
    if (idx >= d->portList.size())
        throw std::out_of_range("Topology: port index out of range for '" + device + "'");
    return d->portList[idx];
}
