#pragma once

#include <map>
#include <unordered_map>
#include <memory>
#include <string>
#include <vector>
#include <cstdint>
#include <cstddef>

#include "../core/Ipv4.hpp"
#include "../core/Ipv4Subnet.hpp"
#include "../core/Mac.hpp"
#include "../core/TimeUnits.hpp"
#include "../engine/LifeToken.hpp"

struct Engine;
struct Device;
struct Port;
struct Link;
struct EndDevice;
struct Switch;
struct Router;
struct Event;

struct FaultCancel
{
    bool cancelled = false;
    // Shared by every event in one fault injection.  Multi-target crashes use
    // one composite token that depends on every affected device, so removing
    // any participant cancels the surviving scheduled actions as well.
    LifeTokenPtr guard;
};

struct Topology
{
    static constexpr std::size_t kMaxDevices = 4096;
    static constexpr std::size_t kMaxPorts = 65536;
    static constexpr std::size_t kMaxLinks = 65536;
    static constexpr std::size_t kMaxPortsPerDevice = 1024;

    struct FaultSpec
    {
        uint64_t at = 0;
        std::string target;
        std::string action;
        std::string kind = "at";
        uint64_t period = 0;
        uint64_t count = 0;
        uint64_t up = 0;
        uint64_t recoverAfter = 0;
        std::string mode = "cold";
        std::shared_ptr<FaultCancel> cancel;
    };

    Engine *engine = nullptr;
    std::map<std::string, std::unique_ptr<Device>> devices;
    std::unordered_map<std::string, Device *> deviceIndex;
    std::vector<std::unique_ptr<Port>> ports;
    // Objects removed from a live topology stay allocated until Clear/reset.
    // Delayed frames and protocol timers may still mention their addresses;
    // their lifetime tokens are already dead, so queued work is skipped.  This
    // keeps removal safe for every protocol cache, including caches added by
    // future features, without paying a full topology scan per deletion.
    std::vector<std::unique_ptr<Port>> retiredPorts;
    std::vector<std::unique_ptr<Device>> retiredDevices;
    std::vector<std::unique_ptr<Link>> links;
    std::vector<FaultSpec> faults;
    std::map<std::string, std::vector<std::string>> groups;

    Topology();
    ~Topology();

    void SetEngine(Engine *e);
    void Clear();

    EndDevice *AddEndDevice(const std::string &name);
    Switch *AddSwitch(const std::string &name);
    Router *AddRouter(const std::string &name);

    Port *AddPort(const std::string &device, const Mac &mac);
    Port *AddPort(const std::string &device, const Mac &mac, const Ipv4 &ip, uint8_t prefix);

    Link *Connect(const std::string &devA, std::size_t idxA,
                  const std::string &devB, std::size_t idxB,
                  uint64_t delay = Seconds(1));

    void AddRoute(const std::string &router, const Ipv4Subnet &dst, const Ipv4 &nextHop);

    void RemoveDevice(const std::string &name);
    void RemovePort(const std::string &device, std::size_t idx);
    void Disconnect(const std::string &device, std::size_t idx);
    void RenameDevice(const std::string &oldName, const std::string &newName);
    void SetPortIp(const std::string &device, std::size_t idx, const Ipv4 &ip, uint8_t prefix);

    Device *FindDevice(const std::string &name);
    Port *FindPort(const std::string &device, std::size_t idx);
};
