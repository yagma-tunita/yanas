#pragma once

#include <chrono>
#include <string>

struct Engine;
struct Topology;

struct MonitorSession
{
    std::string snapshotPath;
    std::string stopPath;
    bool available = false;
    bool spawned = false;
    std::chrono::steady_clock::time_point lastWrite{};

    bool Start(Topology &topo, Engine &engine, const std::string &selfExe,
               bool openWindow);
    void Publish(Topology &topo, Engine &engine, bool force = false);
    void Stop();
    ~MonitorSession();
};

bool IsInteractiveTerminal();
bool WriteMonitorSnapshot(const std::string &path, Topology &topo, Engine &engine);
bool RunMonitorChild(const std::string &snapshotPath, const std::string &title);
