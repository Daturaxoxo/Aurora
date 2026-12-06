local context = rawget(_G, "AURORA_CONTEXT")
local source = string.gsub((debug.getinfo(1, "S") or {}).source or "", "^@", "")
local folder = string.match(source, "^(.*)[/\\][^/\\]+$")
local mod = string.match(source, "([^/\\]+)[/\\][Ss]cripts[/\\][^/\\]+$")
local Aurora = {
    Version = 1,
    Environment = { Aurora = context ~= nil, UE4SS = type(rawget(_G, "RegisterKeyBind")) == "function" },
    Script = { Name = (context and context.script) or mod or "script" },
    Game = { Id = context and context.game or nil },
}
local logFile = context and (context.root .. "\\Logs\\" .. context.script .. "\\runtime.log") or nil
local dataFolder = context and (context.root .. "\\Data\\" .. context.script) or folder
local configFile = dataFolder and (dataFolder .. "\\config.lua") or nil

local function text(...)
    local parts = {}
    for index = 1, select("#", ...) do
        parts[#parts + 1] = tostring((select(index, ...)))
    end
    return table.concat(parts, " ")
end

local function write(level, ...)
    local message = text(...)
    print(string.format("[%s] [%s] %s\n", Aurora.Script.Name, level, message))
    if logFile then
        local file = io.open(logFile, "a")
        if file then
            file:write(string.format("[%s] [%s] %s\n", os.date("%Y-%m-%d %H:%M:%S"), level, message))
            file:close()
        end
    end
end

Aurora.Log = {
    Info = function(...) write("INFO", ...) end,
    Warn = function(...) write("WARN", ...) end,
    Error = function(...) write("ERROR", ...) end,
    Debug = function(...) write("DEBUG", ...) end,
}
Aurora.LogLine = Aurora.Log.Info

local function serialize(value, indent)
    local kind = type(value)
    if kind == "string" then
        return string.format("%q", value)
    elseif kind == "number" or kind == "boolean" then
        return tostring(value)
    elseif kind == "table" then
        local keys = {}
        for key in pairs(value) do
            if type(key) == "string" or type(key) == "number" then
                keys[#keys + 1] = key
            end
        end
        table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
        local lines = {}
        for _, key in ipairs(keys) do
            local item = serialize(value[key], indent .. "    ")
            if item then
                lines[#lines + 1] = indent .. "    [" .. serialize(key, "") .. "] = " .. item .. ","
            end
        end
        if #lines == 0 then
            return "{}"
        end
        return "{\n" .. table.concat(lines, "\n") .. "\n" .. indent .. "}"
    end
    return nil
end

local values = {}
if configFile then
    local chunk = loadfile(configFile, "t", {})
    if chunk then
        local ok, data = pcall(chunk)
        if ok and type(data) == "table" then
            values = data
        end
    end
end

local function save()
    if not configFile then
        return false
    end
    local file = io.open(configFile, "w")
    if not file then
        return false
    end
    file:write("return " .. serialize(values, "") .. "\n")
    file:close()
    return true
end

Aurora.Config = {
    Get = function(key, default)
        local value = values[key]
        if value == nil then
            return default
        end
        return value
    end,
    Set = function(key, value)
        values[key] = value
        return save()
    end,
    All = function() return values end,
    Save = save,
}

function Aurora.DataPath()
    return dataFolder
end

local keyNames = {
    Enter = "RETURN", Escape = "ESCAPE", Space = "SPACE", Tab = "TAB", Backspace = "BACKSPACE",
    Delete = "DEL", Insert = "INS", Home = "HOME", End = "END", ["Page Up"] = "PAGE_UP", ["Page Down"] = "PAGE_DOWN",
    Up = "UP_ARROW", Down = "DOWN_ARROW", Left = "LEFT_ARROW", Right = "RIGHT_ARROW",
    Period = "OEM_PERIOD", Comma = "OEM_COMMA", Minus = "OEM_MINUS", Plus = "OEM_PLUS",
    ["0"] = "ZERO", ["1"] = "ONE", ["2"] = "TWO", ["3"] = "THREE", ["4"] = "FOUR",
    ["5"] = "FIVE", ["6"] = "SIX", ["7"] = "SEVEN", ["8"] = "EIGHT", ["9"] = "NINE",
    ["Num 0"] = "NUM_ZERO", ["Num 1"] = "NUM_ONE", ["Num 2"] = "NUM_TWO", ["Num 3"] = "NUM_THREE", ["Num 4"] = "NUM_FOUR",
    ["Num 5"] = "NUM_FIVE", ["Num 6"] = "NUM_SIX", ["Num 7"] = "NUM_SEVEN", ["Num 8"] = "NUM_EIGHT", ["Num 9"] = "NUM_NINE",
}

function Aurora.OnKey(hotkey, callback)
    local keys = rawget(_G, "Key")
    local modifiers = rawget(_G, "ModifierKey")
    if type(rawget(_G, "RegisterKeyBind")) ~= "function" or not keys or not modifiers then
        return false
    end
    local held = {}
    local key = nil
    for part in string.gmatch(hotkey, "[^+]+") do
        local name = string.match(part, "^%s*(.-)%s*$")
        local lower = string.lower(name)
        if lower == "ctrl" or lower == "control" then
            held[#held + 1] = modifiers.CONTROL
        elseif lower == "shift" then
            held[#held + 1] = modifiers.SHIFT
        elseif lower == "alt" then
            held[#held + 1] = modifiers.ALT
        else
            key = keys[keyNames[name] or string.upper(name)]
        end
    end
    if not key then
        write("WARN", "Unknown hotkey: " .. tostring(hotkey))
        return false
    end
    if #held > 0 then
        RegisterKeyBind(key, held, callback)
    else
        RegisterKeyBind(key, callback)
    end
    return true
end

function Aurora.Every(milliseconds, callback)
    if type(rawget(_G, "LoopAsync")) ~= "function" then
        return false
    end
    LoopAsync(milliseconds, function() return callback() == true end)
    return true
end

function Aurora.After(milliseconds, callback)
    if type(rawget(_G, "ExecuteWithDelay")) ~= "function" then
        return false
    end
    ExecuteWithDelay(milliseconds, callback)
    return true
end

_G.Aurora = Aurora
return Aurora
