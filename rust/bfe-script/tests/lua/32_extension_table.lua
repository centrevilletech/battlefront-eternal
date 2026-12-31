-- An invented mission that reads the extension's table unasked when it starts.

function ScriptInit()
    ReadDataFile("SIDE\\harbor.lvl")
end

function ScriptPostLoad()
    version = GameExt.version
end
