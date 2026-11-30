-- An invented add-on script: it appends one entry to each of the shell's
-- mission lists and declares its missions, the way an add-on's addme script
-- does. The lists must exist before it runs.
local count = table.getn(sp_missionselect_listbox_contents)
sp_missionselect_listbox_contents[count + 1] = { isModLevel = 1, mapluafile = "QQX%s_%s", era_c = 1, mode_con_c = 1 }
mp_missionselect_listbox_contents[table.getn(mp_missionselect_listbox_contents) + 1] = sp_missionselect_listbox_contents[count + 1]
AddDownloadableContent("QQX", "QQXc_con", 4)
