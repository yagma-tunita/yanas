// yanas net — command dispatcher.
//
// Execution lives in the per-module handler files (CmdCore/CmdL2/CmdL3/
// CmdServices/CmdHardware); this file only builds the name -> handler table
// once and dispatches with a single hash lookup.

#include "TopoCommand.hpp"
#include "TopoCommandInternal.hpp"
#include <sstream>
#include <algorithm>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>

std::vector<std::string> Tokenize(const std::string &line)
{
    std::istringstream iss(line);
    std::vector<std::string> tokens;
    std::string w;
    while (iss >> w)
        tokens.push_back(w);
    return tokens;
}

namespace
{
    std::unordered_map<std::string, TopoCmdHandler> BuildCommandTable()
    {
        std::vector<TopoCmdEntry> entries;
        RegisterTopoCoreCommands(entries);
        RegisterTopoL2Commands(entries);
        RegisterTopoL3Commands(entries);
        RegisterTopoServicesCommands(entries);
        RegisterTopoHardwareCommands(entries);
        std::unordered_map<std::string, TopoCmdHandler> table;
        table.reserve(entries.size() * 2);
        for (const TopoCmdEntry &e : entries)
            table.emplace(e.name, e.fn);
        return table;
    }
}

void ExecuteCommand(Topology &topo, const std::vector<std::string> &t)
{
    if (t.empty())
        return;

    static const std::unordered_map<std::string, TopoCmdHandler> table =
        BuildCommandTable();

    auto it = table.find(t[0]);
    if (it != table.end())
    {
        it->second(topo, t);
        return;
    }
    const std::size_t maxWords = std::min<std::size_t>(4, t.size());
    for (std::size_t words = maxWords; words >= 2; --words)
    {
        std::string joined = t[0];
        for (std::size_t i = 1; i < words; ++i)
            joined += "-" + t[i];
        auto jt = table.find(joined);
        if (jt == table.end())
            continue;
        std::vector<std::string> args;
        args.reserve(t.size() - words + 1);
        args.push_back(joined);
        args.insert(args.end(), t.begin() + words, t.end());
        jt->second(topo, args);
        return;
    }
    throw std::invalid_argument("unknown command '" + t[0] + "'");
}
