// yanas net — shared command helpers (parsers and formatters used by the
// per-module command handlers).

#include "TopoCommandInternal.hpp"
#include "../core/SnmpMessage.hpp"
#include <cstddef>
#include <cstdint>
#include <iostream>
#include <map>
#include <stdexcept>
#include <vector>


const char *DeviceKind(const Device *d)
{
    if(dynamic_cast<const Router *>(d)) return "router";
    if(dynamic_cast<const Switch *>(d)) return "switch";
    return "end";
}

const char *ProtoName(uint8_t proto)
{
    if(proto == IpPacket::kTcp) return "tcp";
    if(proto == IpPacket::kUdp) return "udp";
    if(proto == IpPacket::kIcmp) return "icmp";
    return "other";
}

uint64_t ParseLinkRate(const std::string &s)
{
    if(s.empty())
        throw std::invalid_argument("rate must be <bps>|10g|25g|100g|400g");
    double mult = 1.0;
    std::string num = s;
    char last = s.back();
    if(last == 'g' || last == 'G') { mult = 1e9; num = s.substr(0, s.size() - 1); }
    else if(last == 'm' || last == 'M') { mult = 1e6; num = s.substr(0, s.size() - 1); }
    if(num.empty())
        throw std::invalid_argument("rate must be <bps>|10g|25g|100g|400g");
    double value = std::stod(num) * mult;
    if(value < 0.0 || value > 1e13)
        throw std::invalid_argument("link rate out of range");
    return uint64_t(value);
}

uint32_t ParseBgpCommunity(const std::string &s)
{
    if (s == "internet") return 0;
    if (s == "no-export") return Router::kBgpNoExport;
    if (s == "no-advertise") return Router::kBgpNoAdvertise;
    if (s == "no-export-subconfed") return Router::kBgpNoExportSubconfed;
    std::size_t colon = s.find(':');
    if(colon == std::string::npos || colon == 0 ||
       colon + 1 >= s.size())
        throw std::invalid_argument("BGP community must be ASN:VALUE or a well-known name");
    unsigned long hi = std::stoul(s.substr(0, colon));
    unsigned long lo = std::stoul(s.substr(colon + 1));
    if(hi > 65535 || lo > 65535)
        throw std::invalid_argument("BGP community ASN/value out of range");
    return (uint32_t(hi) << 16) | uint32_t(lo);
}

uint64_t ParseBgpRouteTarget(const std::string &s)
{
    std::size_t colon = s.find(':');
    if(colon == std::string::npos || colon == 0 ||
       colon + 1 >= s.size())
        throw std::invalid_argument("route target must be ASN:VALUE");
    unsigned long hi = std::stoul(s.substr(0, colon));
    unsigned long long lo = std::stoull(s.substr(colon + 1));
    if(hi > 65535 || lo > 0xFFFFFFFFull)
        throw std::invalid_argument("route target ASN/value out of range");
    return (uint64_t(0x0002) << 48) | (uint64_t(hi) << 32) | lo;
}

const char *OspfIfName(uint8_t s)
{
    switch(s)
    {
    case Router::OspfIfWaiting: return "Waiting";
    case Router::OspfIfDr: return "DR";
    case Router::OspfIfBdr: return "BDR";
    case Router::OspfIfDrOther: return "DROther";
    default: return "Down";
    }
}

const char *OspfNbrName(uint8_t s)
{
    switch(s)
    {
    case Router::OspfNbrInit: return "Init";
    case Router::OspfNbrTwoWay: return "2-Way";
    case Router::OspfNbrExStart: return "ExStart";
    case Router::OspfNbrExchange: return "Exchange";
    case Router::OspfNbrLoading: return "Loading";
    case Router::OspfNbrFull: return "Full";
    default: return "Down";
    }
}

const char *TcpStateName(int s)
{
    switch(s)
    {
    case TcpConnection::Listening: return "Listening";
    case TcpConnection::SynSent: return "SynSent";
    case TcpConnection::SynRcvd: return "SynRcvd";
    case TcpConnection::Established: return "Established";
    case TcpConnection::FinWait1: return "FinWait1";
    case TcpConnection::FinWait2: return "FinWait2";
    case TcpConnection::CloseWait: return "CloseWait";
    case TcpConnection::Closing: return "Closing";
    case TcpConnection::LastAck: return "LastAck";
    case TcpConnection::TimeWait: return "TimeWait";
    default: return "Closed";
    }
}

const char *PortState(const Port *p)
{        const Switch *sw = dynamic_cast<const Switch *>(p->owner);
    if(!sw || !sw->stpEnabled) return "up";
    switch(p->stp.state)
    {
    case StpPortState::Disabled:   return "disabled";
    case StpPortState::Blocking:   return "blocking";
    case StpPortState::Listening:  return "listening";
    case StpPortState::Learning:   return "learning";
    case StpPortState::Forwarding: return "forwarding";
    }
    return "up";
}

Mac MakeMac(std::uint32_t id)
{
    Mac m(0x02, 0x00, 0x00, 0x00, 0x00, 0x00);
    m.bytes[2] = uint8_t((id >> 24) & 0xFF);
    m.bytes[3] = uint8_t((id >> 16) & 0xFF);
    m.bytes[4] = uint8_t((id >> 8) & 0xFF);
    m.bytes[5] = uint8_t(id & 0xFF);
    return m;
}

void GenerateTree(Topology &topo, unsigned depth, unsigned fanout)
{
    if(depth == 0 || depth > 8 || fanout < 1 || fanout > 10)
        throw std::invalid_argument("generate: depth 1-8, fanout 1-10");

    long double total = 0.0L, term = 1.0L, leaves = 1.0L;
    for(unsigned i = 0; i <= depth; ++i)
    {
        total += term;
        if(i < depth) term *= fanout;
        leaves = term;
    }
    if(total > 3000.0L)
        throw std::invalid_argument("generate: topology too large");
    if(leaves > 250.0L)
        throw std::invalid_argument("generate: too many leaves for /24");

    std::uint32_t macId = 1;
    unsigned swCount = 1;
    unsigned hostCount = 0;

    topo.AddSwitch("SW1");
    std::vector<std::string> level;
    level.push_back("SW1");

    for(unsigned d = 0; d < depth; ++d)
    {
        std::vector<std::string> next;
        for(const std::string &parent : level)
        {
            for(unsigned f = 0; f < fanout; ++f)
            {
                std::string child = "SW" + std::to_string(++swCount);
                std::size_t pIdx = topo.FindDevice(parent)->portList.size();
                topo.AddSwitch(child);
                topo.AddPort(parent, MakeMac(macId++));
                topo.AddPort(child, MakeMac(macId++));
                topo.Connect(parent, pIdx, child, 0);
                next.push_back(child);
            }
        }
        level.swap(next);
    }

    for(const std::string &leaf : level)
    {
        std::string host = "H" + std::to_string(++hostCount);
        topo.AddEndDevice(host);
        topo.AddPort(host, MakeMac(macId++),
                     Ipv4(10, 0, 0, uint8_t(1 + hostCount)), 24);
        std::size_t leafIdx = topo.FindDevice(leaf)->portList.size();
        topo.AddPort(leaf, MakeMac(macId++));
        topo.Connect(host, 0, leaf, leafIdx);
    }

    std::cout << "generated tree: " << swCount << " switches, "
              << hostCount << " hosts\n";
}

namespace
{
    void ConnectFreshPorts(Topology &topo, const std::string &a,
                           const std::string &b, std::uint32_t &macId)
    {
        Device *da = topo.FindDevice(a);
        Device *db = topo.FindDevice(b);
        if(!da || !db)
            throw std::invalid_argument("generate: missing device");
        std::size_t ai = da->portList.size();
        std::size_t bi = db->portList.size();
        topo.AddPort(a, MakeMac(macId++));
        topo.AddPort(b, MakeMac(macId++));
        topo.Connect(a, ai, b, bi);
    }
}

void GenerateLeafSpine(Topology &topo, unsigned leaves, unsigned spines,
                       unsigned hostsPerLeaf)
{
    if(leaves < 1 || leaves > 512 || spines < 1 || spines > 512 ||
       hostsPerLeaf < 1 || hostsPerLeaf > 254)
        throw std::invalid_argument(
            "generate leaf-spine: leaves/spines 1-512, hosts 1-254");
    long long devices = (long long)leaves + spines +
                        (long long)leaves * hostsPerLeaf;
    long long links = (long long)leaves * spines +
                      (long long)leaves * hostsPerLeaf;
    if(devices > 3000)
        throw std::invalid_argument("generate: topology too large");
    if(links > 20000)
        throw std::invalid_argument("generate: too many links");

    std::uint32_t macId = 1;
    std::vector<std::string> spineNames;
    std::vector<std::string> leafNames;
    for(unsigned s = 0; s < spines; ++s)
    {
        spineNames.push_back("SP" + std::to_string(s + 1));
        topo.AddSwitch(spineNames.back());
    }
    for(unsigned l = 0; l < leaves; ++l)
    {
        leafNames.push_back("LF" + std::to_string(l + 1));
        topo.AddSwitch(leafNames.back());
    }
    unsigned hostCount = 0;
    for(unsigned l = 0; l < leaves; ++l)
    {
        for(unsigned s = 0; s < spines; ++s)
            ConnectFreshPorts(topo, leafNames[l], spineNames[s], macId);
        for(unsigned h = 0; h < hostsPerLeaf; ++h)
        {
            std::string host = "H" + std::to_string(++hostCount);
            topo.AddEndDevice(host);
            topo.AddPort(host, MakeMac(macId++),
                         Ipv4(10, uint8_t((l >> 8) + 1), uint8_t(l & 0xFF),
                              uint8_t(h + 1)), 24);
            ConnectFreshPorts(topo, host, leafNames[l], macId);
        }
    }
    std::cout << "generated leaf-spine: " << (leaves + spines)
              << " switches, " << hostCount << " hosts, "
              << links << " links\n";
}

void GenerateFatTree(Topology &topo, unsigned k)
{
    if(k < 2 || k > 20 || (k & 1U))
        throw std::invalid_argument("generate fat-tree: even k in 2..20");
    const unsigned half = k / 2;
    long long switches = (long long)half * half + (long long)k * k;
    long long hosts = (long long)k * half * half;
    if(switches + hosts > 3000)
        throw std::invalid_argument("generate: topology too large");
    long long links = (long long)k * half * half * 3;
    if(links > 20000)
        throw std::invalid_argument("generate: too many links");

    std::uint32_t macId = 1;
    unsigned serial = 0;
    std::vector<std::vector<std::string>> core(half,
        std::vector<std::string>(half));
    for(unsigned a = 0; a < half; ++a)
        for(unsigned j = 0; j < half; ++j)
        {
            core[a][j] = "CORE" + std::to_string(++serial);
            topo.AddSwitch(core[a][j]);
        }

    unsigned hostCount = 0;
    for(unsigned p = 0; p < k; ++p)
    {
        std::vector<std::string> agg(half), edge(half);
        for(unsigned a = 0; a < half; ++a)
        {
            agg[a] = "AGG" + std::to_string(p + 1) + "_" +
                     std::to_string(a + 1);
            topo.AddSwitch(agg[a]);
        }
        for(unsigned e = 0; e < half; ++e)
        {
            edge[e] = "EDGE" + std::to_string(p + 1) + "_" +
                      std::to_string(e + 1);
            topo.AddSwitch(edge[e]);
        }
        for(unsigned a = 0; a < half; ++a)
        {
            for(unsigned e = 0; e < half; ++e)
                ConnectFreshPorts(topo, agg[a], edge[e], macId);
            for(unsigned j = 0; j < half; ++j)
                ConnectFreshPorts(topo, agg[a], core[a][j], macId);
        }
        for(unsigned e = 0; e < half; ++e)
            for(unsigned h = 0; h < half; ++h)
            {
                std::string host = "H" + std::to_string(++hostCount);
                topo.AddEndDevice(host);
                topo.AddPort(host, MakeMac(macId++),
                             Ipv4(10, uint8_t(p + 1), uint8_t(e + 1),
                                  uint8_t(h + 1)), 24);
                ConnectFreshPorts(topo, host, edge[e], macId);
            }
    }
    std::cout << "generated fat-tree: " << switches << " switches, "
              << hostCount << " hosts, " << links << " links\n";
}

void GenerateHypercube(Topology &topo, unsigned dimension)
{
    if(dimension < 1 || dimension > 6)
        throw std::invalid_argument("generate hypercube: dimension 1..6");
    const unsigned n = 1U << dimension;
    std::uint32_t macId = 1;
    std::vector<std::string> switches(n);
    for(unsigned i = 0; i < n; ++i)
    {
        switches[i] = "N" + std::to_string(i);
        topo.AddSwitch(switches[i]);
    }
    for(unsigned i = 0; i < n; ++i)
    {
        std::string host = "H" + std::to_string(i + 1);
        topo.AddEndDevice(host);
        topo.AddPort(host, MakeMac(macId++),
                     Ipv4(10, 0, uint8_t(i), 1), 24);
        ConnectFreshPorts(topo, host, switches[i], macId);
    }
    unsigned links = n;
    for(unsigned i = 0; i < n; ++i)
        for(unsigned b = 0; b < dimension; ++b)
            if((i & (1U << b)) == 0)
            {
                ConnectFreshPorts(topo, switches[i],
                                  switches[i | (1U << b)], macId);
                ++links;
            }
    std::cout << "generated hypercube: " << n << " switches, "
              << n << " hosts, " << links << " links\n";
}

std::pair<std::string, std::size_t> ParsePortRef(const std::string &s)
{
    auto pos = s.find(':');
    if (pos == std::string::npos)
        throw std::invalid_argument("expected <device>:<index>, got '" + s + "'");
    std::string name = s.substr(0, pos);
    std::size_t idx = std::stoul(s.substr(pos + 1));
    return { name, idx };
}

void ParseIpPrefix(const std::string &s, Ipv4 &ip, uint8_t &prefix)
{
    auto pos = s.find('/');
    if (pos == std::string::npos)
        throw std::invalid_argument("expected <ip>/<prefix>, got '" + s + "'");

    if (!Ipv4::TryParse(s.substr(0, pos), ip))
        throw std::invalid_argument("bad ip in '" + s + "'");

    std::string right = s.substr(pos + 1);
    if (right.empty())
        throw std::invalid_argument("bad prefix in '" + s + "'");

    unsigned p = 0;
    for (char c : right)
    {
        if (c < '0' || c > '9')
            throw std::invalid_argument("bad prefix in '" + s + "'");
        p = p * 10 + unsigned(c - '0');
        if (p > 32)
            throw std::invalid_argument("prefix out of range in '" + s + "'");
    }
    prefix = uint8_t(p);
}
