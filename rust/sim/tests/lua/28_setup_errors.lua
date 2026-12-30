-- A register keeper whose list breaks off at a chosen place.
local scenario = ScriptCB_GetASSNumBots()
ScriptCB_DoFile("01_arena_roster")

function ScriptInit()
    if scenario == 2 then error("no list at all") end
    if scenario == 3 then while true do end end
    ConfigureArenaTeams()
    SetSpawnDelay(1, 0.2)
    if scenario == 4 then SetAttackingTeam(MISSING_TEAM) end
    SetTeamName(1, "read to the end")
end

function ScriptPostLoad()
    if scenario == 5 then error("no bell") end
    local bell = CreateTimer("bell")
    SetTimerValue(bell, 3)
    OnTimerElapse(function() MissionVictory(2) end, bell)
    StartTimer(bell)
    if scenario == 6 then error("bell rope torn") end
end

if scenario == 7 then error("footnote missing") end
