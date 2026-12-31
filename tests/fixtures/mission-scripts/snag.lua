-- The crews are ready, but the winch never stops.
function ScriptInit()
    for side, class in ipairs({ "rep_winder", "cis_winder" }) do
        SetUnitCount(side, 2)
        AddUnitClass(side, class, 1, 2)
    end
end

function ScriptPostLoad()
    while true do end
end
