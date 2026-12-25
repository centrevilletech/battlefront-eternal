-- An invented add-on script that adds battles to maps the shell already lists,
-- in each of the ways add-ons do: its own loop over the list, the patched
-- shell's helper behind a test for it, and an entry put in place of the shell's
-- in the list a patched shell's function returns. Then it asks for a script nobody holds, and stops on an error.
for i, entry in sp_missionselect_listbox_contents do
	if entry.mapluafile == "qq1%s_%s" then
		entry.era_x = 1
		entry.mode_con_x = 1
		entry.change = { era_x = { name = "An invented legion" } }
	end
end
if AddNewGameModes then
	AddNewGameModes(sp_missionselect_listbox_contents, "QQ2%s_%s", { era_y = 1, mode_con_y = 1 })
end
custom_GetMPMissionList()[1] = { mapluafile = "qq1%s_%s", era_c = 1, mode_con_c = 1, era_x = 1, mode_con_x = 1 }
if ScriptCB_IsFileExist("..\\..\\addon\\QQX\\data\\_LVL_PC\\mission.lvl") == 1 then
	AddDownloadableContent("qq1", "qq1x_con", 4)
end
ScriptCB_DoFile("nobody_holds_this")
AddDownloadableContent("qq2", "qq2y_con", 4)
local gone = nil
gone.field = 1
AddDownloadableContent("qq2", "never_reached", 4)
