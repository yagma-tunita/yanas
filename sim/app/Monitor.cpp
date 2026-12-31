#include "Monitor.hpp"
#include "../engine/Engine.hpp"
#include "../topo/Topology.hpp"
#include "../topo/ExperimentMetrics.hpp"
#include "../device/Device.hpp"
#include "../device/Port.hpp"
#include "../device/EndDevice.hpp"
#include "../device/Switch.hpp"
#include "../device/Router.hpp"
#include "../link/Link.hpp"
#include <algorithm>
#include <chrono>
#include <csignal>
#include <cstdint>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string>
#include <thread>
#include <vector>
#include <filesystem>
#include <unordered_map>

#ifdef _WIN32
#include <windows.h>
#include <io.h>
#include <stdio.h>
#else
#include <unistd.h>
#include <sys/stat.h>
#endif

namespace
{
    std::string Sanitize(const std::string &s)
    {
        std::string out = s;
        for(char &c : out)
            if(c == '|' || c == '\n' || c == '\r')
                c = ' ';
        return out;
    }

    const char *KindOf(const Device *d)
    {
        if(dynamic_cast<const Router *>(d)) return "router";
        if(dynamic_cast<const Switch *>(d)) return "switch";
        return "end";
    }

    void EnableAnsi()
    {
#ifdef _WIN32
        HANDLE h = GetStdHandle(STD_OUTPUT_HANDLE);
        if(h == INVALID_HANDLE_VALUE)
            return;
        DWORD mode = 0;
        if(GetConsoleMode(h, &mode))
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
#endif
    }

    std::string PidToken()
    {
        auto n = std::chrono::steady_clock::now().time_since_epoch().count();
        return std::to_string(static_cast<unsigned long long>(n));
    }

    std::string PosixQuote(const std::string &s)
    {
        std::string out = "'";
        for(char c : s)
        {
            if(c == '\'') out += "'\\''";
            else out += c;
        }
        out += "'";
        return out;
    }

    bool SpawnMonitor(const std::string &selfExe, const std::string &snapshot)
    {
        const std::string title = "yanas net monitor";
#ifdef _WIN32
        std::string cmd = "cmd /c start \"\" \"" + selfExe +
                          "\" --monitor-child \"" + snapshot +
                          "\" --monitor-title \"" + title + "\" >NUL 2>&1";
        return std::system(cmd.c_str()) == 0;
#elif defined(__APPLE__)
        const std::string script = snapshot + ".command";
        {
            std::ofstream out(script);
            if(!out)
                return false;
            out << "#!/bin/sh\nexec " << PosixQuote(selfExe)
                << " --monitor-child " << PosixQuote(snapshot)
                << " --monitor-title " << PosixQuote(title) << "\n";
        }
        chmod(script.c_str(), 0700);
        const std::string cmd = "open -a Terminal " + PosixQuote(script) +
                                " >/dev/null 2>&1";
        return std::system(cmd.c_str()) == 0;
#else
        if(!std::getenv("DISPLAY") && !std::getenv("WAYLAND_DISPLAY"))
            return false;
        const std::string child = PosixQuote(selfExe) + " --monitor-child " +
                                  PosixQuote(snapshot) + " --monitor-title " +
                                  PosixQuote(title);
        struct Term { const char *name; bool dashdash; };
        const Term terms[] = {
            { "x-terminal-emulator", false },
            { "gnome-terminal", true },
            { "konsole", false },
            { "xfce4-terminal", false },
            { "xterm", false }
        };
        for(const Term &t : terms)
        {
            std::string cmd = std::string(t.name) +
                (t.dashdash ? " -- " : " -e ") + child + " >/dev/null 2>&1";
            if(std::system(cmd.c_str()) == 0)
                return true;
        }
        return false;
#endif
    }

    std::vector<std::string> Split(const std::string &line, char sep)
    {
        std::vector<std::string> out;
        std::size_t start = 0;
        while(true)
        {
            std::size_t p = line.find(sep, start);
            if(p == std::string::npos)
            {
                out.push_back(line.substr(start));
                break;
            }
            out.push_back(line.substr(start, p - start));
            start = p + 1;
        }
        return out;
    }

    uint64_t ToU64(const std::string &s)
    {
        try { return s.empty() ? 0 : std::stoull(s); }
        catch(...) { return 0; }
    }

    struct DevRow
    {
        std::string name, kind, state;
        uint64_t crashes = 0, boots = 0, cold = 0, warm = 0;
        uint64_t downNs = 0, dropFrames = 0, dropBytes = 0;
        uint64_t rx = 0, tx = 0, drops = 0;
    };
    struct PortRow
    {
        std::string dev, name, state, stp, peer;
        uint64_t idx = 0, rx = 0, tx = 0, drop = 0, rate = 0;
        uint64_t frames = 0, bytes = 0, linkDrops = 0, busy = 0;
        uint64_t qDepth = 0, qBytes = 0, qDrops = 0, red = 0, ecn = 0;
        uint64_t pfcSent = 0, pfcRecv = 0;
    };
    struct QueueRow
    {
        std::string dev;
        uint64_t idx = 0, qidx = 0, depth = 0, bytes = 0, drops = 0;
        uint64_t red = 0, ecn = 0, served = 0, avgDelay = 0, maxDelay = 0;
    };
    struct FlowRow
    {
        std::string dev, dst;
        uint64_t id = 0, active = 0, sent = 0, count = 0, port = 0;
        uint64_t size = 0, interval = 0;
    };
    struct FaultRow
    {
        std::string kind, action, target, mode;
        uint64_t at = 0, recover = 0, period = 0, count = 0;
    };
    struct Snapshot
    {
        bool valid = false;
        uint64_t time = 0;
        std::vector<DevRow> devices;
        std::vector<PortRow> ports;
        std::vector<QueueRow> queues;
        std::vector<FlowRow> flows;
        std::vector<FaultRow> faults;
        std::vector<std::pair<std::string, std::string>> metrics;
    };

    Snapshot ReadSnapshot(const std::string &path)
    {
        Snapshot s;
        std::ifstream in(path);
        if(!in)
            return s;
        std::string line;
        bool sawHeader = false;
        while(std::getline(in, line))
        {
            if(!line.empty() && line.back() == '\r')
                line.pop_back();
            auto f = Split(line, '|');
            if(f.empty())
                continue;
            if(f[0] == "V")
            {
                sawHeader = f.size() >= 2 && f[1] == "1";
                continue;
            }
            if(!sawHeader)
                continue;
            if(f[0] == "T" && f.size() >= 2)
                s.time = ToU64(f[1]);
            else if(f[0] == "D" && f.size() >= 14)
            {
                DevRow r;
                r.name = f[1]; r.kind = f[2]; r.state = f[3];
                r.crashes = ToU64(f[4]); r.boots = ToU64(f[5]);
                r.cold = ToU64(f[6]); r.warm = ToU64(f[7]);
                r.downNs = ToU64(f[8]); r.dropFrames = ToU64(f[9]);
                r.dropBytes = ToU64(f[10]); r.rx = ToU64(f[11]);
                r.tx = ToU64(f[12]); r.drops = ToU64(f[13]);
                s.devices.push_back(std::move(r));
            }
            else if(f[0] == "P" && f.size() >= 22)
            {
                PortRow r;
                r.dev = f[1]; r.idx = ToU64(f[2]); r.name = f[3];
                r.state = f[4]; r.stp = f[5]; r.rx = ToU64(f[6]);
                r.tx = ToU64(f[7]); r.drop = ToU64(f[8]); r.rate = ToU64(f[9]);
                r.frames = ToU64(f[10]); r.bytes = ToU64(f[11]);
                r.linkDrops = ToU64(f[12]); r.busy = ToU64(f[13]);
                r.qDepth = ToU64(f[14]); r.qBytes = ToU64(f[15]);
                r.qDrops = ToU64(f[16]); r.red = ToU64(f[17]);
                r.ecn = ToU64(f[18]); r.pfcSent = ToU64(f[19]);
                r.pfcRecv = ToU64(f[20]); r.peer = f[21];
                s.ports.push_back(std::move(r));
            }
            else if(f[0] == "Q" && f.size() >= 12)
            {
                QueueRow r;
                r.dev = f[1]; r.idx = ToU64(f[2]); r.qidx = ToU64(f[3]);
                r.depth = ToU64(f[4]); r.bytes = ToU64(f[5]);
                r.drops = ToU64(f[6]); r.red = ToU64(f[7]);
                r.ecn = ToU64(f[8]); r.served = ToU64(f[9]);
                r.avgDelay = ToU64(f[10]); r.maxDelay = ToU64(f[11]);
                s.queues.push_back(std::move(r));
            }
            else if(f[0] == "F" && f.size() >= 10)
            {
                FlowRow r;
                r.dev = f[1]; r.id = ToU64(f[2]); r.active = ToU64(f[3]);
                r.sent = ToU64(f[4]); r.count = ToU64(f[5]); r.dst = f[6];
                r.port = ToU64(f[7]); r.size = ToU64(f[8]);
                r.interval = ToU64(f[9]);
                s.flows.push_back(std::move(r));
            }
            else if(f[0] == "X" && f.size() >= 9)
            {
                FaultRow r;
                r.kind = f[1]; r.action = f[2]; r.at = ToU64(f[3]);
                r.target = f[4]; r.mode = f[5]; r.recover = ToU64(f[6]);
                r.period = ToU64(f[7]); r.count = ToU64(f[8]);
                s.faults.push_back(std::move(r));
            }
            else if(f[0] == "M" && f.size() >= 3)
                s.metrics.push_back({ f[1], f[2] });
            else if(f[0] == "E")
                s.valid = true;
        }
        return s;
    }

    std::string Metric(const Snapshot &s, const std::string &key)
    {
        for(const auto &kv : s.metrics)
            if(kv.first == key)
                return kv.second;
        return "0";
    }

    void Render(const Snapshot &s, const std::string &path, uint64_t frame)
    {
        std::cout << "\x1b[2J\x1b[H";
        std::cout << "yanas net live monitor  (frame " << frame << ")\n";
        std::cout << "sim_time=" << s.time << "ns  snapshot=" << path << "\n";
        std::cout << "------------------------------------------------------------\n";
        std::cout << "[Overview]\n";
        uint64_t up = 0, crashed = 0;
        for(const DevRow &d : s.devices)
            if(d.state == "crashed") ++crashed;
            else ++up;
        std::cout << "  devices=" << s.devices.size() << " up=" << up
                  << " crashed=" << crashed << " ports=" << s.ports.size()
                  << " queues=" << s.queues.size() << " flows=" << s.flows.size()
                  << "\n";
        std::cout << "  throughput=" << Metric(s, "throughputBps") << "bps"
                  << " rx_frames=" << Metric(s, "rxFrames")
                  << " tx_frames=" << Metric(s, "txFrames")
                  << " port_drops=" << Metric(s, "portDrops")
                  << " link_drops=" << Metric(s, "linkDrops") << "\n";
        std::cout << "  queue_depth=" << Metric(s, "queueDepthPackets")
                  << " queue_bytes=" << Metric(s, "queueBytes")
                  << " queue_drops=" << Metric(s, "queueDrops")
                  << " red_drops=" << Metric(s, "redDrops")
                  << " ecn_marks=" << Metric(s, "ecnMarks")
                  << " pfc_sent=" << Metric(s, "pfcSent")
                  << " pfc_recv=" << Metric(s, "pfcReceived") << "\n";
        std::cout << "  udp_sink_packets=" << Metric(s, "udpSinkPackets")
                  << " udp_sink_bytes=" << Metric(s, "udpSinkBytes")
                  << " node_crashes=" << Metric(s, "nodeCrashes")
                  << " node_boots=" << Metric(s, "nodeBoots")
                  << " node_down_ns=" << Metric(s, "nodeDownNs")
                  << " crash_drop_frames=" << Metric(s, "crashDroppedFrames")
                  << " crash_drop_bytes=" << Metric(s, "crashDroppedBytes") << "\n";

        std::cout << "[Nodes]\n";
        const std::size_t maxRows = 14;
        for(std::size_t i = 0; i < s.devices.size() && i < maxRows; ++i)
        {
            const DevRow &d = s.devices[i];
            std::cout << "  " << d.name << " kind=" << d.kind
                      << " state=" << d.state << " crashes=" << d.crashes
                      << " boots=" << d.boots << " downNs=" << d.downNs
                      << " rx=" << d.rx << " tx=" << d.tx << " drop=" << d.drops
                      << "\n";
        }
        if(s.devices.size() > maxRows)
            std::cout << "  ... " << (s.devices.size() - maxRows) << " more\n";

        std::cout << "[Ports / Links]\n";
        for(std::size_t i = 0; i < s.ports.size() && i < maxRows; ++i)
        {
            const PortRow &p = s.ports[i];
            std::cout << "  " << p.dev << ":" << p.idx;
            if(!p.name.empty() && p.name != "-")
                std::cout << "(" << p.name << ")";
            std::cout << " state=" << p.state << " stp=" << p.stp
                      << " peer=" << p.peer << " rate=" << p.rate
                      << " frames=" << p.frames << " bytes=" << p.bytes
                      << " drops=" << p.linkDrops << " qDepth=" << p.qDepth
                      << " qDrops=" << p.qDrops << " ecn=" << p.ecn << "\n";
        }
        if(s.ports.size() > maxRows)
            std::cout << "  ... " << (s.ports.size() - maxRows) << " more\n";

        std::cout << "[Queues]\n";
        std::size_t qshown = 0;
        for(const QueueRow &q : s.queues)
        {
            if(q.depth == 0 && q.drops == 0 && q.served == 0)
                continue;
            if(qshown++ >= maxRows)
            {
                std::cout << "  ... more active queues\n";
                break;
            }
            std::cout << "  " << q.dev << ":" << q.idx << " q" << q.qidx
                      << " depth=" << q.depth << " bytes=" << q.bytes
                      << " drops=" << q.drops << " red=" << q.red
                      << " ecn=" << q.ecn << " served=" << q.served
                      << " avgDelayNs=" << q.avgDelay << " maxDelayNs=" << q.maxDelay
                      << "\n";
        }
        if(qshown == 0)
            std::cout << "  (no queue activity)\n";

        std::cout << "[Flows]\n";
        std::size_t fshown = 0;
        for(const FlowRow &f : s.flows)
        {
            if(fshown++ >= maxRows)
            {
                std::cout << "  ... " << (s.flows.size() - maxRows) << " more\n";
                break;
            }
            std::cout << "  " << f.dev << " flow=" << f.id
                      << " active=" << (f.active ? "on" : "off")
                      << " sent=" << f.sent << "/" << f.count
                      << " dst=" << f.dst << ":" << f.port
                      << " size=" << f.size << " intervalNs=" << f.interval << "\n";
        }
        if(s.flows.empty())
            std::cout << "  (no UDP flows)\n";

        std::cout << "[Faults / Crash schedule]\n";
        std::size_t xshown = 0;
        for(const FaultRow &x : s.faults)
        {
            if(xshown++ >= 10)
            {
                std::cout << "  ... " << (s.faults.size() - 10) << " more\n";
                break;
            }
            std::cout << "  " << x.kind << " action=" << x.action
                      << " target=" << x.target << " at=" << x.at;
            if(x.action == "crash")
                std::cout << " mode=" << x.mode << " recover=" << x.recover
                          << " period=" << x.period << " count=" << x.count;
            std::cout << "\n";
        }
        if(s.faults.empty())
            std::cout << "  (no faults)\n";
        std::cout << "------------------------------------------------------------\n";
        std::cout << "Read-only live view; send commands in the initial console window.\n";
        std::cout.flush();
    }

    volatile std::sig_atomic_t g_monitorStop = 0;
    void OnMonitorSignal(int) { g_monitorStop = 1; }
}

bool IsInteractiveTerminal()
{
#ifdef _WIN32
    return _isatty(_fileno(stdin)) != 0;
#else
    return isatty(STDIN_FILENO) != 0;
#endif
}

bool WriteMonitorSnapshot(const std::string &path, Topology &topo, Engine &engine)
{
    const std::string tmp = path + ".tmp";
    std::ofstream out(tmp, std::ios::binary | std::ios::trunc);
    if(!out)
        return false;
    ExperimentMetrics metrics;
    metrics.time = engine.Now();
    metrics.devices = topo.devices.size();
    metrics.links = topo.links.size();
    std::unordered_map<const Port *, std::string> portRefs;
    portRefs.reserve(topo.ports.size() * 2 + 1);
    for(const auto &kv : topo.devices)
    {
        const Device *d = kv.second.get();
        for(std::size_t i = 0; i < d->portList.size(); ++i)
        {
            const Port *p = d->portList[i];
            std::string ref = kv.first + ":" + std::to_string(i);
            if(!p->name.empty())
                ref += "(" + p->name + ")";
            portRefs[p] = std::move(ref);
        }
    }

    out << "V|1\n";
    out << "T|" << metrics.time << "\n";
    for(const auto &kv : topo.devices)
    {
        const Device *d = kv.second.get();
        uint64_t rx = 0, tx = 0, drops = 0;
        for(const Port *p : d->portList)
        {
            rx += p->counters.rx;
            tx += p->counters.tx;
            drops += p->counters.drop;
        }
        const uint64_t down = d->Downtime(metrics.time);
        metrics.rxFrames += rx;
        metrics.txFrames += tx;
        metrics.portDrops += drops;
        metrics.nodeCrashes += d->lifecycle.crashes;
        metrics.nodeBoots += d->lifecycle.boots;
        metrics.nodeDownNs += down;
        metrics.crashDroppedFrames += d->lifecycle.crashDroppedFrames;
        metrics.crashDroppedBytes += d->lifecycle.crashDroppedBytes;
        out << "D|" << Sanitize(kv.first) << "|" << KindOf(d) << "|"
            << (d->IsCrashed() ? "crashed" : "up") << "|"
            << d->lifecycle.crashes << "|" << d->lifecycle.boots << "|"
            << d->lifecycle.coldBoots << "|" << d->lifecycle.warmBoots << "|"
            << down << "|" << d->lifecycle.crashDroppedFrames << "|"
            << d->lifecycle.crashDroppedBytes << "|"
            << rx << "|" << tx << "|" << drops << "\n";
        const EndDevice *ed = dynamic_cast<const EndDevice *>(d);
        if(ed)
        {
            metrics.udpSinkPackets += ed->udpSinkPackets;
            metrics.udpSinkBytes += ed->udpSinkBytes;
        }
        for(std::size_t pi = 0; pi < d->portList.size(); ++pi)
        {
            const Port *p = d->portList[pi];
            std::string peer = "-";
            if(p->link)
            {
                Port *other = p->link->Other(const_cast<Port *>(p));
                if(other)
                {
                    auto pit = portRefs.find(other);
                    if(pit != portRefs.end())
                        peer = pit->second;
                }
            }
            uint64_t qDepth = 0, qBytes = 0, qDrops = 0, red = 0, ecn = 0;
            for(const Port::PortQueue &q : p->queue.list)
            {
                qDepth += q.frames.size();
                qBytes += q.bytes;
                qDrops += q.drops;
                red += q.redDrops;
                ecn += q.ecnMarks;
                out << "Q|" << Sanitize(kv.first) << "|" << pi << "|"
                    << (&q - p->queue.list.data()) << "|" << q.frames.size() << "|"
                    << q.bytes << "|" << q.drops << "|" << q.redDrops << "|"
                    << q.ecnMarks << "|" << q.served << "|"
                    << (q.served ? q.delaySum / q.served : 0) << "|"
                    << q.delayMax << "\n";
            }
            metrics.queueDepthPackets += qDepth;
            metrics.queueBytes += qBytes;
            metrics.queueDrops += qDrops;
            metrics.redDrops += red;
            metrics.ecnMarks += ecn;
            metrics.pfcSent += p->pfc.sent;
            metrics.pfcReceived += p->pfc.received;
            if(p->link)
            {
                const int side = p->link->A == p ? 0 : 1;
                metrics.linkFrames += p->link->frames[side];
                metrics.linkBytes += p->link->bytes[side];
                metrics.linkDrops += p->link->drops[side];
                metrics.linkBusyNs += p->link->busyTicks[side];
            }
            out << "P|" << Sanitize(kv.first) << "|" << pi << "|"
                << (p->name.empty() ? "-" : Sanitize(p->name)) << "|"
                << (p->fault.down ? "down" : p->fault.deviceDown ? "device-down" : "up")
                << "|" << (p->link && p->link->enabled ? "up" : "down") << "|"
                << p->counters.rx << "|" << p->counters.tx << "|"
                << p->counters.drop << "|"
                << (p->link ? p->link->RateFrom(p) : 0) << "|"
                << (p->link ? p->link->frames[p->link->A == p ? 0 : 1] : 0) << "|"
                << (p->link ? p->link->bytes[p->link->A == p ? 0 : 1] : 0) << "|"
                << (p->link ? p->link->drops[p->link->A == p ? 0 : 1] : 0) << "|"
                << (p->link ? p->link->busyTicks[p->link->A == p ? 0 : 1] : 0) << "|"
                << qDepth << "|" << qBytes << "|" << qDrops << "|" << red << "|"
                << ecn << "|" << p->pfc.sent << "|" << p->pfc.received << "|"
                << Sanitize(peer) << "\n";
            if(ed)
                for(const EndDevice::UdpFlowState &f : ed->udpFlows)
                    out << "F|" << Sanitize(kv.first) << "|" << f.id << "|"
                        << (f.active ? 1 : 0) << "|" << f.sent << "|"
                        << f.count << "|" << f.dst.ToString() << "|"
                        << f.port << "|" << f.size << "|" << f.interval << "\n";
        }
    }
    for(const Topology::FaultSpec &f : topo.faults)
        out << "X|" << Sanitize(f.kind) << "|" << Sanitize(f.action) << "|"
            << f.at << "|" << Sanitize(f.target) << "|" << Sanitize(f.mode) << "|"
            << f.recoverAfter << "|" << f.period << "|" << f.count << "\n";
    if(metrics.time)
        metrics.throughputBps = double(metrics.linkBytes) * 8.0e9 / double(metrics.time);
    out << "M|throughputBps|" << metrics.throughputBps << "\n"
        << "M|rxFrames|" << metrics.rxFrames << "\n"
        << "M|txFrames|" << metrics.txFrames << "\n"
        << "M|portDrops|" << metrics.portDrops << "\n"
        << "M|linkFrames|" << metrics.linkFrames << "\n"
        << "M|linkBytes|" << metrics.linkBytes << "\n"
        << "M|linkDrops|" << metrics.linkDrops << "\n"
        << "M|linkBusyNs|" << metrics.linkBusyNs << "\n"
        << "M|queueDepthPackets|" << metrics.queueDepthPackets << "\n"
        << "M|queueBytes|" << metrics.queueBytes << "\n"
        << "M|queueDrops|" << metrics.queueDrops << "\n"
        << "M|redDrops|" << metrics.redDrops << "\n"
        << "M|ecnMarks|" << metrics.ecnMarks << "\n"
        << "M|pfcSent|" << metrics.pfcSent << "\n"
        << "M|pfcReceived|" << metrics.pfcReceived << "\n"
        << "M|udpSinkPackets|" << metrics.udpSinkPackets << "\n"
        << "M|udpSinkBytes|" << metrics.udpSinkBytes << "\n"
        << "M|nodeCrashes|" << metrics.nodeCrashes << "\n"
        << "M|nodeBoots|" << metrics.nodeBoots << "\n"
        << "M|nodeDownNs|" << metrics.nodeDownNs << "\n"
        << "M|crashDroppedFrames|" << metrics.crashDroppedFrames << "\n"
        << "M|crashDroppedBytes|" << metrics.crashDroppedBytes << "\n"
        << "E|\n";
    out.close();
    if(!out)
        return false;
    std::error_code ec;
    std::filesystem::rename(tmp, path, ec);
    if(ec)
    {
        std::filesystem::remove(path, ec);
        std::filesystem::rename(tmp, path, ec);
        if(ec)
        {
            std::filesystem::remove(tmp, ec);
            return false;
        }
    }
    return true;
}

bool MonitorSession::Start(Topology &topo, Engine &engine, const std::string &selfExe,
                           bool openWindow)
{
    snapshotPath = (std::filesystem::temp_directory_path() /
                    ("yanas-monitor-" + PidToken() + ".snap")).string();
    stopPath = snapshotPath + ".stop";
    std::error_code ec;
    std::filesystem::remove(stopPath, ec);
    std::filesystem::remove(snapshotPath, ec);
    available = WriteMonitorSnapshot(snapshotPath, topo, engine);
    if(!available)
        return false;
    lastWrite = std::chrono::steady_clock::now();
    if(openWindow)
        spawned = SpawnMonitor(selfExe, snapshotPath);
    return true;
}

void MonitorSession::Publish(Topology &topo, Engine &engine, bool force)
{
    if(!available)
        return;
    auto now = std::chrono::steady_clock::now();
    if(!force && now - lastWrite < std::chrono::milliseconds(100))
        return;
    if(WriteMonitorSnapshot(snapshotPath, topo, engine))
        lastWrite = now;
}

void MonitorSession::Stop()
{
    if(!available)
        return;
    {
        std::ofstream stop(stopPath);
        stop << "stop\n";
    }
    std::error_code ec;
    std::filesystem::remove(snapshotPath, ec);
    std::filesystem::remove(snapshotPath + ".tmp", ec);
    available = false;
}

MonitorSession::~MonitorSession()
{
    Stop();
}

bool RunMonitorChild(const std::string &snapshotPath, const std::string &title)
{
    EnableAnsi();
    if(!title.empty())
        std::cout << "\x1b]0;" << title << "\x07" << std::flush;
    std::signal(SIGINT, OnMonitorSignal);
    std::signal(SIGTERM, OnMonitorSignal);
    const std::string stopPath = snapshotPath + ".stop";
    uint64_t frame = 0;
    int missing = 0;
    while(!g_monitorStop)
    {
        std::error_code ec;
        if(std::filesystem::exists(stopPath, ec))
        {
            std::filesystem::remove(stopPath, ec);
            break;
        }
        Snapshot s = ReadSnapshot(snapshotPath);
        if(s.valid)
        {
            missing = 0;
            Render(s, snapshotPath, ++frame);
        }
        else
        {
            ++missing;
            if(missing == 1)
            {
                std::cout << "\x1b[2J\x1b[Hyanas net live monitor\nwaiting for snapshot "
                          << snapshotPath << " ...\n" << std::flush;
            }
            if(missing > 40)
                break;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(250));
    }
    return true;
}
