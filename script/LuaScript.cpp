#include "LuaScript.hpp"
#include "../topo/CommandRunner.hpp"
#include "../engine/Engine.hpp"
#include "../topo/Topology.hpp"
#include "../topo/TopoCommandInternal.hpp"
#include "../device/Device.hpp"
#include "../device/EndDevice.hpp"
#include "../device/Switch.hpp"
#include "../device/Router.hpp"
#include "../device/Port.hpp"
#include "../core/Ipv4Subnet.hpp"
#include "../core/Ipv6.hpp"
#include "../core/Ipv6Subnet.hpp"
#include "../core/Mac.hpp"
#include "../core/TimeUnits.hpp"
#include <lua.hpp>
#include <iostream>
#include <fstream>
#include <string>
#include <sstream>
#include <memory>
#include <vector>
#include <exception>
#include <cstddef>
#include <cstdint>
#include <algorithm>

namespace
{
    constexpr std::streamoff kMaxScriptBytes = 4 * 1024 * 1024;
    constexpr long long kInstructionBudget = 50000000;
    long long g_luaBudget = 0;

    const char *kLabPrelude = R"LUA(
lab = {}
function lab.list()
  log("lab guides: two_hosts, switch_lan, vlan, ospf6, bgp, nat, vrrp")
end
function lab.reset()
  exec("new")
end
function lab.two_hosts(ip1, ip2)
  ip1 = ip1 or "10.0.0.1/24"
  ip2 = ip2 or "10.0.0.2/24"
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", ip1)
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02", ip2)
  topo.connect("PC1:0", "PC2:0")
  return { a = "PC1", b = "PC2", ip1 = ip1, ip2 = ip2 }
end
function lab.switch_lan(ip1, ip2)
  ip1 = ip1 or "10.0.0.1/24"
  ip2 = ip2 or "10.0.0.2/24"
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_device("SW1", "switch")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", ip1)
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02", ip2)
  topo.add_port("SW1", "11:11:11:11:11:01")
  topo.add_port("SW1", "11:11:11:11:11:02")
  topo.connect("PC1:0", "SW1:0")
  topo.connect("PC2:0", "SW1:1")
  return { a = "PC1", b = "PC2", switch = "SW1" }
end
function lab.vlan()
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_device("PC3", "end")
  topo.add_device("SW1", "switch")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", "10.0.0.1/24")
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02", "10.0.0.2/24")
  topo.add_port("PC3", "aa:aa:aa:aa:aa:03", "10.0.0.3/24")
  topo.add_port("SW1", "11:11:11:11:11:01")
  topo.add_port("SW1", "11:11:11:11:11:02")
  topo.add_port("SW1", "11:11:11:11:11:03")
  topo.connect("PC1:0", "SW1:0")
  topo.connect("PC2:0", "SW1:1")
  topo.connect("PC3:0", "SW1:2")
  exec("set-vlan SW1:0 10")
  exec("set-vlan SW1:1 10")
  exec("set-vlan SW1:2 20")
  return { a = "PC1", b = "PC2", c = "PC3", switch = "SW1" }
end
function lab.ospf6()
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_device("R1", "router")
  topo.add_device("R2", "router")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01")
  topo.add_port("R1", "aa:00:00:00:00:01")
  topo.add_port("R1", "aa:00:00:00:00:02")
  topo.add_port("R2", "aa:00:00:00:00:03")
  topo.add_port("R2", "aa:00:00:00:00:04")
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02")
  topo.connect("PC1:0", "R1:0")
  topo.connect("R1:1", "R2:0")
  topo.connect("R2:1", "PC2:0")
  topo.set_ip6("PC1", 0, "2001:db8:1::1/64")
  topo.set_ip6("R1", 0, "2001:db8:1::254/64")
  topo.set_ip6("R1", 1, "2001:db8:12::1/64")
  topo.set_ip6("R2", 0, "2001:db8:12::2/64")
  topo.set_ip6("R2", 1, "2001:db8:2::254/64")
  topo.set_ip6("PC2", 0, "2001:db8:2::2/64")
  topo.set_gateway6("PC1", "2001:db8:1::254")
  topo.set_gateway6("PC2", "2001:db8:2::254")
  topo.ospf6_router_id("R1", "1.1.1.1")
  topo.ospf6_router_id("R2", "2.2.2.2")
  topo.ospf6("R1", true)
  topo.ospf6("R2", true)
  return { a = "PC1", b = "PC2", r1 = "R1", r2 = "R2" }
end
function lab.bgp()
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_device("R1", "router")
  topo.add_device("R2", "router")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", "10.0.1.1/24")
  topo.add_port("R1", "aa:00:00:00:00:01", "10.0.1.254/24")
  topo.add_port("R1", "aa:00:00:00:00:02", "10.0.12.1/24")
  topo.add_port("R2", "aa:00:00:00:00:03", "10.0.12.2/24")
  topo.add_port("R2", "aa:00:00:00:00:04", "10.0.2.254/24")
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02", "10.0.2.1/24")
  topo.connect("PC1:0", "R1:0")
  topo.connect("R1:1", "R2:0")
  topo.connect("R2:1", "PC2:0")
  topo.set_gateway("PC1", "10.0.1.254")
  topo.set_gateway("PC2", "10.0.2.254")
  exec("bgp-as R1 65001")
  exec("bgp-router-id R1 10.0.12.1")
  exec("bgp-neighbor R1 10.0.12.2 65002")
  exec("bgp-network R1 10.0.1.0/24")
  exec("bgp R1 on")
  exec("bgp-as R2 65002")
  exec("bgp-router-id R2 10.0.12.2")
  exec("bgp-neighbor R2 10.0.12.1 65001")
  exec("bgp-network R2 10.0.2.0/24")
  exec("bgp R2 on")
  return { a = "PC1", b = "PC2", r1 = "R1", r2 = "R2" }
end
function lab.nat()
  topo.add_device("PC1", "end")
  topo.add_device("PC2", "end")
  topo.add_device("R1", "router")
  topo.add_device("R2", "router")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", "192.168.1.1/24")
  topo.add_port("R1", "aa:00:00:00:00:01", "192.168.1.254/24")
  topo.add_port("R1", "aa:00:00:00:00:02", "10.0.12.1/24")
  topo.add_port("R2", "aa:00:00:00:00:03", "10.0.12.2/24")
  topo.add_port("R2", "aa:00:00:00:00:04", "10.0.2.254/24")
  topo.add_port("PC2", "aa:aa:aa:aa:aa:02", "10.0.2.1/24")
  topo.connect("PC1:0", "R1:0")
  topo.connect("R1:1", "R2:0")
  topo.connect("R2:1", "PC2:0")
  topo.set_gateway("PC1", "192.168.1.254")
  topo.set_gateway("PC2", "10.0.2.254")
  topo.add_route("R1", "10.0.2.0/24", "10.0.12.2")
  exec("nat R1 on R1:0 R1:1")
  return { a = "PC1", b = "PC2", r1 = "R1", r2 = "R2" }
end
function lab.vrrp()
  topo.add_device("PC1", "end")
  topo.add_device("R1", "router")
  topo.add_device("R2", "router")
  topo.add_device("SW1", "switch")
  topo.add_port("PC1", "aa:aa:aa:aa:aa:01", "192.168.1.100/24")
  topo.add_port("R1", "aa:00:00:00:00:01", "192.168.1.1/24")
  topo.add_port("R2", "aa:00:00:00:00:02", "192.168.1.2/24")
  topo.add_port("SW1", "11:11:11:11:11:01")
  topo.add_port("SW1", "11:11:11:11:11:02")
  topo.add_port("SW1", "11:11:11:11:11:03")
  topo.connect("PC1:0", "SW1:0")
  topo.connect("R1:0", "SW1:1")
  topo.connect("R2:0", "SW1:2")
  topo.set_gateway("PC1", "192.168.1.254")
  exec("vrrp R1 R1:0 1 192.168.1.254 150")
  exec("vrrp R2 R2:0 1 192.168.1.254 100")
  return { a = "PC1", r1 = "R1", r2 = "R2", vip = "192.168.1.254" }
end
)LUA";

    void LuaBudgetHook(lua_State *L, lua_Debug *)
    {
        g_luaBudget -= 1000;
        if(g_luaBudget <= 0)
            (void)luaL_error(L, "lua script exceeded the instruction budget");
    }

    void OpenSafeLibs(lua_State *L)
    {
        luaL_requiref(L, LUA_GNAME, luaopen_base, 1);        lua_pop(L, 1);
        luaL_requiref(L, LUA_TABLIBNAME, luaopen_table, 1);  lua_pop(L, 1);
        luaL_requiref(L, LUA_STRLIBNAME, luaopen_string, 1); lua_pop(L, 1);
        luaL_requiref(L, LUA_MATHLIBNAME, luaopen_math, 1);  lua_pop(L, 1);
        luaL_requiref(L, LUA_UTF8LIBNAME, luaopen_utf8, 1);  lua_pop(L, 1);
        luaL_requiref(L, LUA_COLIBNAME, luaopen_coroutine, 1); lua_pop(L, 1);

        const char *blocked[] = { "dofile", "loadfile", "load", "require" };
        for(const char *name : blocked)
        {
            lua_pushnil(L);
            lua_setglobal(L, name);
        }
    }

    struct LuaTimerState
    {
        bool alive = true;
    };

    struct LuaCtx
    {
        CommandContext *cmd;
        lua_State *L = nullptr;
        bool failed = false;
        bool inCallback = false;
        std::string error;
        std::vector<std::shared_ptr<LuaTimerState>> timers;
    };

    int RunLuaCallback(LuaCtx *ctx, int ref, uint64_t nowNs)
    {
        lua_rawgeti(ctx->L, LUA_REGISTRYINDEX, ref);
        lua_pushinteger(ctx->L, lua_Integer(nowNs));
        int status = lua_pcall(ctx->L, 1, 0, 0);
        if(status != LUA_OK)
        {
            const char *msg = lua_tostring(ctx->L, -1);
            ctx->failed = true;
            ctx->error = msg ? msg : "lua callback error";
            lua_pop(ctx->L, 1);
            return status;
        }
        return status;
    }

    struct LuaOnceEvent : Event
    {
        LuaCtx *ctx;
        int ref;
        std::shared_ptr<LuaTimerState> state;
        LuaOnceEvent(LuaCtx *c, int r, std::shared_ptr<LuaTimerState> s)
            : ctx(c), ref(r), state(std::move(s)) {}
        void Execute(Engine &e) override
        {
            if(!state || !state->alive)
                return;
            ctx->inCallback = true;
            int status = RunLuaCallback(ctx, ref, e.Now());
            ctx->inCallback = false;
            luaL_unref(ctx->L, LUA_REGISTRYINDEX, ref);
            if(status != LUA_OK)
                e.halted = true;
        }
        const char *Name() const override { return "lua-after"; }
    };

    struct LuaRepeatEvent : Event
    {
        LuaCtx *ctx;
        int ref;
        std::shared_ptr<LuaTimerState> state;
        uint64_t periodNs;
        uint64_t remaining;
        LuaRepeatEvent(LuaCtx *c, int r, std::shared_ptr<LuaTimerState> s,
                       uint64_t p, uint64_t n)
            : ctx(c), ref(r), state(std::move(s)), periodNs(p), remaining(n) {}
        void Execute(Engine &e) override
        {
            if(!state || !state->alive)
                return;
            ctx->inCallback = true;
            int status = RunLuaCallback(ctx, ref, e.Now());
            ctx->inCallback = false;
            if(status != LUA_OK)
            {
                luaL_unref(ctx->L, LUA_REGISTRYINDEX, ref);
                e.halted = true;
                return;
            }
            if(remaining == 1)
            {
                luaL_unref(ctx->L, LUA_REGISTRYINDEX, ref);
                return;
            }
            if(remaining > 1)
                --remaining;
            if(state->alive && !ctx->failed)
                e.ScheduleAfter(periodNs,
                    std::make_unique<LuaRepeatEvent>(ctx, ref, state,
                                                     periodNs, remaining));
        }
        const char *Name() const override { return "lua-every"; }
    };

    bool SecondsToNs(lua_Number sec, uint64_t &ns)
    {
        if(sec < 0 || sec > 1e9)
            return false;
        ns = uint64_t(sec * 1e9 + 0.5);
        return true;
    }

    int L_exec(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *line = luaL_checkstring(L, 1);
        if(ctx->failed)
            return luaL_error(L, "%s", ctx->error.c_str());
        if(ctx->inCallback)
        {
            std::istringstream iss(line);
            std::string first;
            iss >> first;
            if(first == "run" || first == "wait" || first == "step" ||
               first == "bench" || first == "quit")
                return luaL_error(L, "%s is not allowed inside a timer callback", first.c_str());
        }
        try
        {
            RunScriptLine(*ctx->cmd, line);
        }
        catch (const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
        if(ctx->failed)
            return luaL_error(L, "%s", ctx->error.c_str());
        return 0;
    }

    int L_log(lua_State *L)
    {
        int n = lua_gettop(L);
        for (int i = 1; i <= n; i++)
        {
            std::size_t len = 0;
            const char *s = luaL_tolstring(L, i, &len);
            if (i > 1) std::cout << ' ';
            std::cout << s;
            lua_pop(L, 1);
        }
        std::cout << "\n";
        return 0;
    }

    bool ParsePortRef(const char *ref, std::string &device, std::size_t &idx)
    {
        std::string s = ref ? ref : "";
        std::size_t pos = s.rfind(':');
        if(pos == std::string::npos)
            return false;
        device = s.substr(0, pos);
        if(device.empty())
            return false;
        try
        {
            std::size_t used = 0;
            unsigned long value = std::stoul(s.substr(pos + 1), &used);
            if(used != s.size() - pos - 1)
                return false;
            idx = std::size_t(value);
        }
        catch(...)
        {
            return false;
        }
        return true;
    }

    bool ParseCidr(const std::string &s, Ipv4 &ip, uint8_t &prefix)
    {
        std::size_t pos = s.find('/');
        if(pos == std::string::npos)
            return false;
        try
        {
            ip = Ipv4(s.substr(0, pos));
            std::size_t used = 0;
            unsigned long p = std::stoul(s.substr(pos + 1), &used);
            if(used != s.size() - pos - 1 || p > 32)
                return false;
            prefix = uint8_t(p);
        }
        catch(...)
        {
            return false;
        }
        return true;
    }

    bool ParseIpv6Cidr(const std::string &s, Ipv6 &ip, uint8_t &prefix)
    {
        std::size_t pos = s.find('/');
        if(pos == std::string::npos)
            return false;
        if(!Ipv6::TryParse(s.substr(0, pos), ip))
            return false;
        std::string p = s.substr(pos + 1);
        if(p.empty() || p.size() > 3)
            return false;
        unsigned value = 0;
        for(char c : p)
        {
            if(c < '0' || c > '9')
                return false;
            value = value * 10 + unsigned(c - '0');
        }
        if(value > 128)
            return false;
        prefix = uint8_t(value);
        return true;
    }

    int L_topo_add_device(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        const char *kind = luaL_optstring(L, 2, "end");
        try
        {
            if(ctx->cmd->topo->devices.count(name))
                return luaL_error(L, "device '%s' already exists", name);
            if(std::string(kind) == "end")
                ctx->cmd->topo->AddEndDevice(name);
            else if(std::string(kind) == "switch")
                ctx->cmd->topo->AddSwitch(name);
            else if(std::string(kind) == "router")
                ctx->cmd->topo->AddRouter(name);
            else
                return luaL_error(L, "device kind must be end, switch, or router");
            lua_pushstring(L, name);
            return 1;
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
    }

    int L_topo_add_port(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *device = luaL_checkstring(L, 1);
        const char *mac = luaL_checkstring(L, 2);
        try
        {
            Port *p;
            if(lua_gettop(L) >= 3 && !lua_isnil(L, 3))
            {
                Ipv4 ip;
                uint8_t prefix = 0;
                if(!ParseCidr(luaL_checkstring(L, 3), ip, prefix))
                    return luaL_error(L, "address must be ip/prefix");
                p = ctx->cmd->topo->AddPort(device, Mac(mac), ip, prefix);
            }
            else
                p = ctx->cmd->topo->AddPort(device, Mac(mac));
            std::size_t idx = 0;
            Device *dev = ctx->cmd->topo->FindDevice(device);
            for(std::size_t i = 0; i < dev->portList.size(); ++i)
                if(dev->portList[i] == p)
                {
                    idx = i;
                    break;
                }
            lua_pushinteger(L, lua_Integer(idx));
            return 1;
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
    }

    int L_topo_connect(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        std::string da, db;
        std::size_t ia = 0, ib = 0;
        if(!ParsePortRef(luaL_checkstring(L, 1), da, ia) ||
           !ParsePortRef(luaL_checkstring(L, 2), db, ib))
            return luaL_error(L, "endpoints must be dev:port");
        lua_Integer delay = luaL_optinteger(L, 3, 1);
        if(delay < 0)
            return luaL_error(L, "delay must be non-negative");
        try
        {
            ctx->cmd->topo->Connect(da, ia, db, ib, Seconds(uint64_t(delay)));
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
        return 0;
    }

    int L_topo_add_route(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *router = luaL_checkstring(L, 1);
        const char *dst = luaL_checkstring(L, 2);
        const char *next = luaL_checkstring(L, 3);
        try
        {
            ctx->cmd->topo->AddRoute(router, Ipv4Subnet(dst), Ipv4(next));
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
        return 0;
    }

    int L_topo_set_ip6(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *device = luaL_checkstring(L, 1);
        std::size_t idx = std::size_t(luaL_checkinteger(L, 2));
        const char *cidr = luaL_checkstring(L, 3);
        Port *p = ctx->cmd->topo->FindPort(device, idx);
        if(!p)
            return luaL_error(L, "port %s:%zu does not exist", device, idx);
        Ipv6 ip;
        uint8_t prefix = 64;
        if(!ParseIpv6Cidr(cidr, ip, prefix))
            return luaL_error(L, "address must be ipv6/prefix");
        p->hasIp6 = true;
        p->ip6 = ip;
        p->prefix6 = prefix;
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(device));
        if(r)
            r->RebuildConnected6();
        return 0;
    }

    int L_topo_set_gateway(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *device = luaL_checkstring(L, 1);
        const char *gw = luaL_checkstring(L, 2);
        EndDevice *e = dynamic_cast<EndDevice *>(
            ctx->cmd->topo->FindDevice(device));
        if(!e)
            return luaL_error(L, "'%s' is not an end device", device);
        e->SetGateway(Ipv4(gw));
        return 0;
    }

    int L_topo_set_gateway6(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *device = luaL_checkstring(L, 1);
        Ipv6 gw;
        if(!Ipv6::TryParse(luaL_checkstring(L, 2), gw))
            return luaL_error(L, "invalid IPv6 gateway");
        EndDevice *e = dynamic_cast<EndDevice *>(
            ctx->cmd->topo->FindDevice(device));
        if(!e)
            return luaL_error(L, "'%s' is not an end device", device);
        e->SetGateway6(gw);
        return 0;
    }

    int L_topo_add_route6(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(name));
        if(!r)
            return luaL_error(L, "'%s' is not a router", name);
        Ipv6Subnet dst;
        Ipv6 next;
        if(!Ipv6Subnet::TryParse(luaL_checkstring(L, 2), dst))
            return luaL_error(L, "invalid IPv6 destination prefix");
        if(!Ipv6::TryParse(luaL_checkstring(L, 3), next))
            return luaL_error(L, "invalid IPv6 next hop");
        r->AddRoute6(dst, next, false);
        return 0;
    }

    int L_topo_ospf6(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(name));
        if(!r)
            return luaL_error(L, "'%s' is not a router", name);
        r->SetOspf6(lua_toboolean(L, 2) != 0);
        return 0;
    }

    int L_topo_ospf6_router_id(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(name));
        if(!r)
            return luaL_error(L, "'%s' is not a router", name);
        Ipv4 id(luaL_checkstring(L, 2));
        if(id.value == 0)
            return luaL_error(L, "OSPFv3 router-id must be nonzero");
        r->ospf6RouterIdCfg = id.value;
        if(r->ospf6Enabled)
            r->SetOspf6(true);
        return 0;
    }

    int L_topo_devices(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        lua_newtable(L);
        lua_Integer i = 1;
        for(const auto &kv : ctx->cmd->topo->devices)
        {
            lua_pushstring(L, kv.first.c_str());
            lua_rawseti(L, -2, i++);
        }
        return 1;
    }

    int L_topo_device(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Device *d = ctx->cmd->topo->FindDevice(name);
        if(!d)
        {
            lua_pushnil(L);
            return 1;
        }
        lua_newtable(L);
        lua_pushstring(L, name);
        lua_setfield(L, -2, "name");
        const char *kind = "end";
        if(dynamic_cast<Switch *>(d))
            kind = "switch";
        else if(dynamic_cast<Router *>(d))
            kind = "router";
        lua_pushstring(L, kind);
        lua_setfield(L, -2, "kind");
        const uint64_t nowNs = ctx->cmd->engine ? ctx->cmd->engine->Now() : 0;
        lua_pushboolean(L, d->IsCrashed());
        lua_setfield(L, -2, "crashed");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashes));
        lua_setfield(L, -2, "crashes");
        lua_pushinteger(L, lua_Integer(d->lifecycle.boots));
        lua_setfield(L, -2, "boots");
        lua_pushinteger(L, lua_Integer(d->lifecycle.coldBoots));
        lua_setfield(L, -2, "cold");
        lua_pushinteger(L, lua_Integer(d->lifecycle.warmBoots));
        lua_setfield(L, -2, "warm");
        lua_pushinteger(L, lua_Integer(d->Downtime(nowNs)));
        lua_setfield(L, -2, "downNs");
        lua_pushinteger(L, lua_Integer(d->lifecycle.lastCrashAt));
        lua_setfield(L, -2, "lastCrash");
        lua_pushinteger(L, lua_Integer(d->lifecycle.lastBootAt));
        lua_setfield(L, -2, "lastBoot");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashDroppedFrames));
        lua_setfield(L, -2, "crashDropFrames");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashDroppedBytes));
        lua_setfield(L, -2, "crashDropBytes");

        lua_newtable(L);
        for(std::size_t i = 0; i < d->portList.size(); ++i)
        {
            Port *p = d->portList[i];
            lua_newtable(L);
            lua_pushinteger(L, lua_Integer(i));
            lua_setfield(L, -2, "index");
            lua_pushstring(L, p->mac.ToString().c_str());
            lua_setfield(L, -2, "mac");
            if(!p->name.empty())
            {
                lua_pushstring(L, p->name.c_str());
                lua_setfield(L, -2, "name");
            }
            lua_pushinteger(L, lua_Integer(p->counters.rx));
            lua_setfield(L, -2, "rx");
            lua_pushinteger(L, lua_Integer(p->counters.tx));
            lua_setfield(L, -2, "tx");
            lua_pushinteger(L, lua_Integer(p->counters.drop));
            lua_setfield(L, -2, "drop");
            if(p->hasIp)
            {
                lua_pushstring(L, p->ip.ToString().c_str());
                lua_setfield(L, -2, "ip");
                lua_pushinteger(L, p->subnet.prefix);
                lua_setfield(L, -2, "prefix");
            }
            else
            {
                lua_pushnil(L);
                lua_setfield(L, -2, "ip");
            }
            if(p->hasIp6)
            {
                lua_pushstring(L, p->ip6.ToString().c_str());
                lua_setfield(L, -2, "ip6");
                lua_pushinteger(L, p->prefix6);
                lua_setfield(L, -2, "prefix6");
            }
            else
            {
                lua_pushnil(L);
                lua_setfield(L, -2, "ip6");
            }
            lua_pushinteger(L, p->vlan);
            lua_setfield(L, -2, "vlan");
            lua_pushboolean(L, p->tagged);
            lua_setfield(L, -2, "tagged");
            lua_rawseti(L, -2, lua_Integer(i + 1));
        }
        lua_setfield(L, -2, "ports");
        return 1;
    }

    int L_topo_routes(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(name));
        if(!r)
            return luaL_error(L, "'%s' is not a router", name);
        lua_newtable(L);
        lua_Integer i = 1;
        for(const Route &rt : r->routeTable)
        {
            lua_newtable(L);
            lua_pushstring(L, rt.dst.ToString().c_str());
            lua_setfield(L, -2, "dst");
            lua_pushstring(L, rt.nextHop.ToString().c_str());
            lua_setfield(L, -2, "next");
            lua_pushboolean(L, rt.direct);
            lua_setfield(L, -2, "direct");
            lua_pushboolean(L, rt.dynamic);
            lua_setfield(L, -2, "dynamic");
            lua_pushboolean(L, rt.bgp);
            lua_setfield(L, -2, "bgp");
            lua_pushinteger(L, rt.metric);
            lua_setfield(L, -2, "metric");
            lua_rawseti(L, -2, i++);
        }
        return 1;
    }

    int L_topo_bgp(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        Router *r = dynamic_cast<Router *>(ctx->cmd->topo->FindDevice(name));
        if(!r)
            return luaL_error(L, "'%s' is not a router", name);
        lua_newtable(L);
        lua_pushinteger(L, r->bgpLocalAs);
        lua_setfield(L, -2, "as");
        lua_pushstring(L, r->bgpRouterId.ToString().c_str());
        lua_setfield(L, -2, "id");
        lua_pushinteger(L, lua_Integer(r->bgpPaths.size()));
        lua_setfield(L, -2, "paths");
        lua_pushinteger(L, lua_Integer(r->bgpRib.size()));
        lua_setfield(L, -2, "rib");
        lua_newtable(L);
        lua_Integer i = 1;
        for(const BgpSelected &s : r->bgpRib)
        {
            lua_newtable(L);
            lua_pushstring(L, s.prefix.ToString().c_str());
            lua_setfield(L, -2, "prefix");
            lua_pushstring(L, s.nextHop.ToString().c_str());
            lua_setfield(L, -2, "next");
            lua_newtable(L);
            for(std::size_t j = 0; j < s.asPath.size(); ++j)
            {
                lua_pushinteger(L, s.asPath[j]);
                lua_rawseti(L, -2, lua_Integer(j + 1));
            }
            lua_setfield(L, -2, "aspath");
            lua_rawseti(L, -2, i++);
        }
        lua_setfield(L, -2, "selected");
        return 1;
    }

    void PushDeviceTable(lua_State *L, LuaCtx *ctx, const std::string &name)
    {
        Device *d = ctx->cmd->topo->FindDevice(name);
        lua_newtable(L);
        lua_pushstring(L, name.c_str());
        lua_setfield(L, -2, "name");
        const char *kind = "end";
        if(dynamic_cast<Switch *>(d))
            kind = "switch";
        else if(dynamic_cast<Router *>(d))
            kind = "router";
        lua_pushstring(L, kind);
        lua_setfield(L, -2, "kind");
        const uint64_t nowNs = ctx->cmd->engine ? ctx->cmd->engine->Now() : 0;
        lua_pushboolean(L, d->IsCrashed());
        lua_setfield(L, -2, "crashed");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashes));
        lua_setfield(L, -2, "crashes");
        lua_pushinteger(L, lua_Integer(d->lifecycle.boots));
        lua_setfield(L, -2, "boots");
        lua_pushinteger(L, lua_Integer(d->lifecycle.coldBoots));
        lua_setfield(L, -2, "cold");
        lua_pushinteger(L, lua_Integer(d->lifecycle.warmBoots));
        lua_setfield(L, -2, "warm");
        lua_pushinteger(L, lua_Integer(d->Downtime(nowNs)));
        lua_setfield(L, -2, "downNs");
        lua_pushinteger(L, lua_Integer(d->lifecycle.lastCrashAt));
        lua_setfield(L, -2, "lastCrash");
        lua_pushinteger(L, lua_Integer(d->lifecycle.lastBootAt));
        lua_setfield(L, -2, "lastBoot");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashDroppedFrames));
        lua_setfield(L, -2, "crashDropFrames");
        lua_pushinteger(L, lua_Integer(d->lifecycle.crashDroppedBytes));
        lua_setfield(L, -2, "crashDropBytes");
    }

    int L_topo_node(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        if(!ctx->cmd->topo->FindDevice(name))
        {
            lua_pushnil(L);
            return 1;
        }
        PushDeviceTable(L, ctx, name);
        return 1;
    }

    int L_topo_flows(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *name = luaL_checkstring(L, 1);
        EndDevice *e = dynamic_cast<EndDevice *>(ctx->cmd->topo->FindDevice(name));
        if(!e)
            return luaL_error(L, "'%s' is not an end device", name);
        lua_newtable(L);
        lua_Integer i = 1;
        for(const EndDevice::UdpFlowState &f : e->udpFlows)
        {
            lua_newtable(L);
            lua_pushinteger(L, lua_Integer(f.id));
            lua_setfield(L, -2, "id");
            lua_pushboolean(L, f.active);
            lua_setfield(L, -2, "active");
            lua_pushinteger(L, lua_Integer(f.sent));
            lua_setfield(L, -2, "sent");
            lua_pushinteger(L, lua_Integer(f.count));
            lua_setfield(L, -2, "count");
            lua_pushinteger(L, lua_Integer(f.count > f.sent ? f.count - f.sent : 0));
            lua_setfield(L, -2, "remaining");
            lua_pushstring(L, f.dst.ToString().c_str());
            lua_setfield(L, -2, "dst");
            lua_pushinteger(L, lua_Integer(f.port));
            lua_setfield(L, -2, "port");
            lua_pushinteger(L, lua_Integer(f.size));
            lua_setfield(L, -2, "size");
            lua_pushinteger(L, lua_Integer(f.interval));
            lua_setfield(L, -2, "interval");
            lua_rawseti(L, -2, i++);
        }
        return 1;
    }

    void AppendLuaStrings(lua_State *L, int first, int last,
                          std::vector<std::string> &out)
    {
        for(int idx = first; idx <= last; ++idx)
        {
            if(lua_isstring(L, idx))
                out.push_back(lua_tostring(L, idx));
            else if(lua_istable(L, idx))
            {
                lua_Integer n = luaL_len(L, idx);
                for(lua_Integer i = 1; i <= n; ++i)
                {
                    lua_rawgeti(L, idx, i);
                    if(!lua_isstring(L, -1))
                    {
                        lua_pop(L, 1);
                        luaL_error(L, "target list must contain strings");
                    }
                    out.push_back(lua_tostring(L, -1));
                    lua_pop(L, 1);
                }
            }
            else
                luaL_error(L, "target must be a string or table of strings");
        }
    }

    int L_topo_group_add(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *gname = luaL_checkstring(L, 1);
        std::vector<std::string> devices;
        AppendLuaStrings(L, 2, lua_gettop(L), devices);
        if(std::string(gname).empty())
            return luaL_error(L, "group name cannot be empty");
        auto &members = ctx->cmd->topo->groups[gname];
        for(const std::string &dev : devices)
        {
            if(!ctx->cmd->topo->FindDevice(dev))
                return luaL_error(L, "unknown device '%s'", dev.c_str());
            if(std::find(members.begin(), members.end(), dev) == members.end())
                members.push_back(dev);
        }
        lua_pushinteger(L, lua_Integer(members.size()));
        return 1;
    }

    int L_topo_group_remove(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *gname = luaL_checkstring(L, 1);
        std::vector<std::string> devices;
        AppendLuaStrings(L, 2, lua_gettop(L), devices);
        auto it = ctx->cmd->topo->groups.find(gname);
        if(it == ctx->cmd->topo->groups.end())
            return luaL_error(L, "unknown group '%s'", gname);
        for(const std::string &dev : devices)
            it->second.erase(std::remove(it->second.begin(), it->second.end(), dev),
                             it->second.end());
        if(it->second.empty())
            ctx->cmd->topo->groups.erase(it);
        return 0;
    }

    int L_topo_group_clear(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *gname = luaL_checkstring(L, 1);
        ctx->cmd->topo->groups.erase(gname);
        return 0;
    }

    int L_topo_group(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *gname = luaL_checkstring(L, 1);
        auto it = ctx->cmd->topo->groups.find(gname);
        if(it == ctx->cmd->topo->groups.end())
        {
            lua_pushnil(L);
            return 1;
        }
        lua_newtable(L);
        lua_Integer i = 1;
        for(const std::string &d : it->second)
        {
            lua_pushstring(L, d.c_str());
            lua_rawseti(L, -2, i++);
        }
        return 1;
    }

    int L_topo_groups(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        lua_newtable(L);
        lua_Integer i = 1;
        for(const auto &kv : ctx->cmd->topo->groups)
        {
            lua_pushstring(L, kv.first.c_str());
            lua_rawseti(L, -2, i++);
        }
        return 1;
    }

    int L_topo_crash(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        std::vector<std::string> tokens;
        AppendLuaStrings(L, 1, lua_gettop(L), tokens);
        try
        {
            std::vector<Device *> targets =
                ResolveDeviceTargets(*ctx->cmd->topo, tokens);
            uint64_t now = ctx->cmd->engine->Now();
            lua_Integer n = 0;
            for(Device *d : targets)
                if(d->Crash(now))
                    ++n;
            lua_pushinteger(L, n);
            return 1;
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
    }

    int L_topo_recover(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        int last = lua_gettop(L);
        std::string mode = "cold";
        if(last >= 2 && lua_isstring(L, last))
        {
            std::string m = lua_tostring(L, last);
            if(m == "cold" || m == "warm")
            {
                mode = m;
                --last;
            }
        }
        std::vector<std::string> tokens;
        AppendLuaStrings(L, 1, last, tokens);
        try
        {
            std::vector<Device *> targets =
                ResolveDeviceTargets(*ctx->cmd->topo, tokens);
            uint64_t now = ctx->cmd->engine->Now();
            bool cold = mode != "warm";
            lua_Integer n = 0;
            for(Device *d : targets)
                if(d->Boot(cold, now))
                    ++n;
            lua_pushinteger(L, n);
            return 1;
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
    }

    int L_topo_port_name(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        const char *ref = luaL_checkstring(L, 1);
        const char *name = luaL_checkstring(L, 2);
        std::string cmd = "port-name " + std::string(ref) + " " + name;
        try
        {
            RunScriptLine(*ctx->cmd, cmd);
        }
        catch(const std::exception &e)
        {
            return luaL_error(L, "%s", e.what());
        }
        return 0;
    }

    int L_topo_metrics(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        Topology &topo = *ctx->cmd->topo;
        Engine &engine = *ctx->cmd->engine;
        uint64_t rx = 0, tx = 0, portDrops = 0;
        uint64_t linkFrames = 0, linkBytes = 0, linkDrops = 0, linkBusy = 0;
        uint64_t qDepth = 0, qBytes = 0, qDrops = 0, redDrops = 0, ecn = 0;
        uint64_t qServed = 0, qDelaySum = 0, qDelayMax = 0;
        uint64_t pfcSent = 0, pfcRecv = 0;
        uint64_t udpSinkPackets = 0, udpSinkBytes = 0;
        uint64_t crashes = 0, boots = 0, downNs = 0, crashDropFrames = 0, crashDropBytes = 0;
        uint64_t now = engine.Now();
        for(const auto &kv : topo.devices)
        {
            const Device *d = kv.second.get();
            crashes += d->lifecycle.crashes;
            boots += d->lifecycle.boots;
            downNs += d->Downtime(now);
            crashDropFrames += d->lifecycle.crashDroppedFrames;
            crashDropBytes += d->lifecycle.crashDroppedBytes;
            if(const EndDevice *ed = dynamic_cast<const EndDevice *>(d))
            {
                udpSinkPackets += ed->udpSinkPackets;
                udpSinkBytes += ed->udpSinkBytes;
            }
            for(const Port *p : d->portList)
            {
                rx += p->counters.rx;
                tx += p->counters.tx;
                portDrops += p->counters.drop;
                if(p->link)
                {
                    const int side = p->link->A == p ? 0 : 1;
                    linkFrames += p->link->frames[side];
                    linkBytes += p->link->bytes[side];
                    linkDrops += p->link->drops[side];
                    linkBusy += p->link->busyTicks[side];
                }
                for(const Port::PortQueue &q : p->queue.list)
                {
                    qDepth += q.frames.size();
                    qBytes += q.bytes;
                    qDrops += q.drops;
                    redDrops += q.redDrops;
                    ecn += q.ecnMarks;
                    qServed += q.served;
                    qDelaySum += q.delaySum;
                    if(q.delayMax > qDelayMax)
                        qDelayMax = q.delayMax;
                }
                pfcSent += p->pfc.sent;
                pfcRecv += p->pfc.received;
            }
        }
        lua_newtable(L);
        auto setU = [&](const char *k, uint64_t v) {
            lua_pushinteger(L, lua_Integer(v));
            lua_setfield(L, -2, k);
        };
        auto setN = [&](const char *k, double v) {
            lua_pushnumber(L, lua_Number(v));
            lua_setfield(L, -2, k);
        };
        setU("time", now);
        setU("devices", topo.devices.size());
        setU("links", topo.links.size());
        setU("rxFrames", rx);
        setU("txFrames", tx);
        setU("portDrops", portDrops);
        setU("linkFrames", linkFrames);
        setU("linkBytes", linkBytes);
        setU("linkDrops", linkDrops);
        setU("linkBusyNs", linkBusy);
        setN("throughputBps", now ? double(linkBytes) * 8.0e9 / double(now) : 0.0);
        setU("queueDepthPackets", qDepth);
        setU("queueBytes", qBytes);
        setU("queueDrops", qDrops);
        setU("redDrops", redDrops);
        setU("ecnMarks", ecn);
        setU("queueServed", qServed);
        setN("avgQueueDelayNs", qServed ? double(qDelaySum) / double(qServed) : 0.0);
        setU("maxQueueDelayNs", qDelayMax);
        setU("pfcSent", pfcSent);
        setU("pfcReceived", pfcRecv);
        setU("udpSinkPackets", udpSinkPackets);
        setU("udpSinkBytes", udpSinkBytes);
        setU("nodeCrashes", crashes);
        setU("nodeBoots", boots);
        setU("nodeDownNs", downNs);
        setU("crashDroppedFrames", crashDropFrames);
        setU("crashDroppedBytes", crashDropBytes);
        return 1;
    }

    int L_now(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        lua_pushinteger(L, lua_Integer(ctx->cmd->engine->Now()));
        return 1;
    }

    int L_run(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        if(ctx->inCallback)
            return luaL_error(L, "run is not allowed inside a timer callback");
        if(lua_gettop(L) >= 1 && lua_isnumber(L, 1))
        {
            lua_Number sec = lua_tonumber(L, 1);
            if(sec < 0 || sec > 1e9)
                return luaL_error(L, "run duration out of range");
            ctx->cmd->engine->RunUntil(ctx->cmd->engine->Now() +
                                       Seconds(uint64_t(sec)));
        }
        else
            ctx->cmd->engine->Run();
        if(ctx->failed)
            return luaL_error(L, "%s", ctx->error.c_str());
        return 0;
    }

    int L_after(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        lua_Number sec = luaL_checknumber(L, 1);
        luaL_checktype(L, 2, LUA_TFUNCTION);
        uint64_t ns = 0;
        if(!SecondsToNs(sec, ns))
            return luaL_error(L, "after duration out of range");
        lua_pushvalue(L, 2);
        int ref = luaL_ref(L, LUA_REGISTRYINDEX);
        auto state = std::make_shared<LuaTimerState>();
        ctx->timers.push_back(state);
        ctx->cmd->engine->ScheduleAfter(ns,
            std::make_unique<LuaOnceEvent>(ctx, ref, state));
        return 0;
    }

    int L_every(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        lua_Number sec = luaL_checknumber(L, 1);
        luaL_checktype(L, 2, LUA_TFUNCTION);
        uint64_t ns = 0;
        if(!SecondsToNs(sec, ns) || ns == 0)
            return luaL_error(L, "every period must be > 0");
        uint64_t count = 0;
        if(lua_gettop(L) >= 3 && !lua_isnil(L, 3))
        {
            lua_Integer n = luaL_checkinteger(L, 3);
            if(n < 1)
                return luaL_error(L, "every count must be >= 1");
            count = uint64_t(n);
        }
        lua_pushvalue(L, 2);
        int ref = luaL_ref(L, LUA_REGISTRYINDEX);
        auto state = std::make_shared<LuaTimerState>();
        ctx->timers.push_back(state);
        ctx->cmd->engine->ScheduleAfter(ns,
            std::make_unique<LuaRepeatEvent>(ctx, ref, state, ns, count));
        return 0;
    }

    int L_cancel_timers(lua_State *L)
    {
        auto *ctx = static_cast<LuaCtx *>(lua_touserdata(L, lua_upvalueindex(1)));
        for(auto &s : ctx->timers)
            if(s)
                s->alive = false;
        ctx->timers.clear();
        return 0;
    }
}

bool RunLuaFile(Engine &engine, Topology &topo, const std::string &path, std::string &err)
{
    CommandContext cmd;
    cmd.engine = &engine;
    cmd.topo = &topo;

    LuaCtx ctx;
    ctx.cmd = &cmd;

    lua_State *L = luaL_newstate();
    if (!L)
    {
        err = "cannot create lua state";
        return false;
    }
    ctx.L = L;
    OpenSafeLibs(L);
    g_luaBudget = kInstructionBudget;
    lua_sethook(L, LuaBudgetHook, LUA_MASKCOUNT, 1000);

    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_exec, 1);
    lua_setglobal(L, "exec");

    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_run, 1);
    lua_setglobal(L, "run");

    lua_pushcfunction(L, L_log);
    lua_setglobal(L, "log");

    lua_pushcfunction(L, L_log);
    lua_setglobal(L, "print");

    lua_newtable(L);
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_add_device, 1);
    lua_setfield(L, -2, "add_device");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_add_port, 1);
    lua_setfield(L, -2, "add_port");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_connect, 1);
    lua_setfield(L, -2, "connect");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_add_route, 1);
    lua_setfield(L, -2, "add_route");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_set_ip6, 1);
    lua_setfield(L, -2, "set_ip6");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_set_gateway, 1);
    lua_setfield(L, -2, "set_gateway");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_set_gateway6, 1);
    lua_setfield(L, -2, "set_gateway6");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_add_route6, 1);
    lua_setfield(L, -2, "add_route6");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_ospf6, 1);
    lua_setfield(L, -2, "ospf6");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_ospf6_router_id, 1);
    lua_setfield(L, -2, "ospf6_router_id");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_devices, 1);
    lua_setfield(L, -2, "devices");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_device, 1);
    lua_setfield(L, -2, "device");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_routes, 1);
    lua_setfield(L, -2, "routes");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_bgp, 1);
    lua_setfield(L, -2, "bgp");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_now, 1);
    lua_setfield(L, -2, "now");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_node, 1);
    lua_setfield(L, -2, "node");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_flows, 1);
    lua_setfield(L, -2, "flows");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_metrics, 1);
    lua_setfield(L, -2, "metrics");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_group_add, 1);
    lua_setfield(L, -2, "group_add");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_group_remove, 1);
    lua_setfield(L, -2, "group_remove");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_group_clear, 1);
    lua_setfield(L, -2, "group_clear");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_group, 1);
    lua_setfield(L, -2, "group");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_groups, 1);
    lua_setfield(L, -2, "groups");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_crash, 1);
    lua_setfield(L, -2, "crash");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_recover, 1);
    lua_setfield(L, -2, "recover");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_recover, 1);
    lua_setfield(L, -2, "boot");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_port_name, 1);
    lua_setfield(L, -2, "port_name");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_after, 1);
    lua_setfield(L, -2, "after");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_every, 1);
    lua_setfield(L, -2, "every");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_cancel_timers, 1);
    lua_setfield(L, -2, "cancel_timers");
    lua_setglobal(L, "topo");

    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_now, 1);
    lua_setglobal(L, "now");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_crash, 1);
    lua_setglobal(L, "crash");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_recover, 1);
    lua_setglobal(L, "recover");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_topo_metrics, 1);
    lua_setglobal(L, "metrics");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_after, 1);
    lua_setglobal(L, "after");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_every, 1);
    lua_setglobal(L, "every");
    lua_pushlightuserdata(L, &ctx);
    lua_pushcclosure(L, L_cancel_timers, 1);
    lua_setglobal(L, "cancel_timers");

    if(luaL_dostring(L, kLabPrelude) != LUA_OK)
    {
        const char *msg = lua_tostring(L, -1);
        err = msg ? msg : "cannot load lab helpers";
        lua_close(L);
        return false;
    }

    {
        std::ifstream probe(path, std::ios::binary | std::ios::ate);
        if(!probe)
        {
            err = "cannot open '" + path + "'";
            lua_close(L);
            return false;
        }
        std::streamoff size = probe.tellg();
        if(size < 0 || size > kMaxScriptBytes)
        {
            err = "lua script too large (limit 4 MiB)";
            lua_close(L);
            return false;
        }
    }

    if (luaL_loadfile(L, path.c_str()) != LUA_OK)
    {
        const char *m = lua_tostring(L, -1);
        err = m ? m : "load error";
        lua_close(L);
        return false;
    }

    if (lua_pcall(L, 0, 0, 0) != LUA_OK)
    {
        const char *m = lua_tostring(L, -1);
        err = m ? m : "runtime error";
        for(auto &s : ctx.timers)
            if(s)
                s->alive = false;
        ctx.timers.clear();
        lua_close(L);
        return false;
    }

    for(auto &s : ctx.timers)
        if(s)
            s->alive = false;
    ctx.timers.clear();
    lua_close(L);
    return true;
}
