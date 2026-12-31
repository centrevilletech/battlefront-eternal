-- An invented mission that uses a script extension without asking for it.
-- Setup calls one function; two more wait inside functions setup never runs.

function ScriptPreInit()
    SetLoadDisplayLevel("dc:LOAD\\harbor.lvl")
end

function ScriptInit()
    ReadDataFile("SIDE\\harbor.lvl")
end

function ScriptPostLoad()
    SetWorldKillBounds(4000, -100, 2000, 90)
    clip = GetWeaponAmmo(0)
    OnCharacterDeath(function(who)
        SetWeaponAmmo(who, 1)
    end)
    -- What a script still does after a call the game does not know.
    if clip == nil then
        AddReinforcements(1, 5)
    end
end
