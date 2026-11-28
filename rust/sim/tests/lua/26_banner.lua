-- A banner game on invented ground: one banner, two gates. Team 2's points
-- tally the banner's events (1 taken, 10 dropped, 100 sent home); team 1's
-- points count deliveries.
function ScriptPostLoad()
    SetFlagGameplayType("2flag")
    local banner = GetObjectPtr("banner")
    assert(banner, "the banner is missing")
    assert(GetObjectPtr("no_such_banner") == nil)
    assert(GetRegion("North_Gate") and GetRegion("nowhere") == nil)
    assert(ScriptCB_GetCTFCaptureLimit() == 5 and ScriptCB_GetCTFMaxTimeLimit() == 0)
    SetProperty(banner, "HomeRegion", "south_gate")
    SetProperty(banner, "AllowTeamPickup", 0)
    SetProperty(banner, "CarriedGeometryName", "pole_aloft")
    ActivateRegion("North_Gate")
    MapAddEntityMarker(banner, "pennant_icon", 2.0, 1, "YELLOW", true, false, true)
    MapAddRegionMarker(GetRegion("North_Gate"), "gate_icon", 4.0, 0, "RED")
    OnFlagPickUp(function(flag, who)
        if GetEntityName(flag) == "banner" and GetFlagCarrier(flag) == who and CanCharacterInteractWithFlag(who) then
            AddTeamPoints(2, 1)
            MapRemoveEntityMarker(flag)
        end
    end)
    OnFlagDrop(function(flag, who)
        if who and GetFlagCarrier("banner") == nil then AddTeamPoints(2, 10) end
    end)
    OnFlagReset(function(flag, who)
        if who == nil then AddTeamPoints(2, 100) end
    end)
    OnEnterRegion(function(region, who)
        if GetRegionName(region) == "north_gate" and GetFlagCarrier("banner") == who and IsCharacterInRegion(who, "North_Gate") then
            AddFlagCapturePoints(who)
            AddTeamPoints(GetCharacterTeam(who), 1)
            KillObject(banner)
        end
    end, "North_Gate")
end
