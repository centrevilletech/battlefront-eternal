-- A guide who leads every waiting member of the first team in by hand.
ScriptCB_DoFile("01_arena_roster")

function ScriptInit()
    ConfigureArenaTeams()
    SetSpawnDelay(1, 0.2)
end

function ScriptPostLoad()
    SetProperty("cp_north", "Team", 0)
    OnCharacterSpawn(function(member)
        if IsCharacterHuman(member) then AddTeamPoints(1, 1) end
    end)
    local round = CreateTimer("round")
    SetTimerValue(round, 2)
    OnTimerElapse(function()
        for i = 0, GetTeamSize(1) - 1 do
            local member = GetTeamMember(1, i)
            if member and not GetCharacterUnit(member) then
                SpawnCharacter(member, GetPathPoint("south_spawn", 0))
            end
        end
        SetTimerValue(round, 2)
        StartTimer(round)
    end, round)
    StartTimer(round)
end
