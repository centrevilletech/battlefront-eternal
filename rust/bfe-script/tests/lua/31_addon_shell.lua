-- An invented shell: the mission lists as missionlist declares them, with each
-- list's entries tables of their own.
gMapModes = { { key = "mode_con", subst = "con" } }
gMapEras = { { key = "era_c", subst = "c" } }
local function list()
	return {
		{ mapluafile = "qq1%s_%s", era_c = 1, mode_con_c = 1 },
		{ mapluafile = "qq2%s_%s", era_c = 1, mode_con_c = 1 },
	}
end
sp_missionselect_listbox_contents = list()
mp_missionselect_listbox_contents = list()
ScriptCB_ShellOnly("not an add-on's call")
