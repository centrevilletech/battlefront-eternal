-- An invented mission that plays with or without a script extension.

local function active(section, key)
    return GameExt and GameExt.IsPatchActive and GameExt.IsPatchActive(section, key)
end

function ScriptInit()
    if active("LimitIncreases", "Harbor") then
        ReadDataFile("SIDE\\harbor_large.lvl")
    else
        ReadDataFile("SIDE\\harbor.lvl")
    end
end

function ScriptPostLoad()
    if GameExt then
        SetWorldKillBounds(4000, -100, 2000, 90)
    end
    if GetMissionName then
        name = GetMissionName()
    end
end
