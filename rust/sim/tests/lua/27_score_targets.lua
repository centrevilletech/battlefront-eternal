-- Mode score targets on invented ground: each branch mirrors how one 2005
-- mode script declares its team points and score limit at ScriptPostLoad.
function ScriptPostLoad()
    local mode = ScriptCB_GetASSNumBots()
    if mode == 1 then
        -- Hunt: shows team points and requests the hunt score limit (mode 1).
        ShowTeamPoints(1, true)
        ShowTeamPoints(2, true)
        ScriptCB_ShowHuntScoreLimit(1)
    elseif mode == 2 then
        -- Hero Assault: shows team points and requests the assault limit (mode 2).
        ShowTeamPoints(1, true)
        ShowTeamPoints(2, true)
        ScriptCB_ShowHuntScoreLimit(2)
    elseif mode == 3 then
        -- XL/Uber: shows team points, requests uber limit (mode 3), sets script limit.
        ShowTeamPoints(1, true)
        ShowTeamPoints(2, true)
        ScriptCB_ShowHuntScoreLimit(3)
        ScriptCB_SetUberScoreLimit(275)
    elseif mode == 4 then
        -- Capture the Flag: shows team points and reads the capture limit.
        ShowTeamPoints(1, true)
        ShowTeamPoints(2, true)
        local _ = ScriptCB_GetCTFCaptureLimit()
    elseif mode == 5 then
        -- Space Assault: shows team points without ShowHuntScoreLimit or CTF.
        ShowTeamPoints(1, true)
        ShowTeamPoints(2, true)
    elseif mode == 6 then
        -- Conquest: tickets only, never shows team points or a score target.
        SetReinforcementCount(1, 120)
        SetReinforcementCount(2, 120)
    end
end
