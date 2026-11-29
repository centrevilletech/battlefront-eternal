# Parity with the original games

This page compares the numbers Battlefront Eternal's simulation plays by with the values the original games' own data states. A harness sets battles up headless from a player's prepared game files, reads each number from the live world at the point where the code uses it (after the reading rule that code applies, such as a default for a missing field), and sets it beside the value in the game's data. Nothing on this page is tuned by hand: one command writes it on a machine with the game files (see [docs/parity-harness.md](parity-harness.md)).

Verdicts: **equal** (within one part in ten thousand; a time less than one 60 Hz step apart; a zoom of 0 or 1, which both mean none), **differs**, **not modelled** (the data states a gameplay value the simulation never reads) and **no source** (the data states nothing, so the simulation uses its own default, which still needs a cited behaviour to count).

Battles read for the 2004 game: `bes1:rep`, `bes1:all`, `bes2:rep`, `bes2:all`, `end1:all`, `geo1:rep`, `hot1:all`, `kam1:rep`, `kas1:rep`, `kas1:all`, `kas2:rep`, `kas2:all`, `nab1:rep`, `nab1:all`, `nab2:rep`, `nab2:all`, `rhn1:rep`, `rhn1:all`, `rhn2:rep`, `rhn2:all`, `tat1:rep`, `tat1:all`, `tat2:rep`, `tat2:all`, `tat3:rep`, `tat3:all`, `yav1:rep`, `yav1:all`, `yav2:rep`, `yav2:all`.

Battles read for the 2005 game: `cor1:cw:con`, `cor1:cw:ctf`, `cor1:gcw:con`, `cor1:gcw:ctf`, `dag1:cw:con`, `dag1:gcw:con`, `dea1:cw:con`, `dea1:cw:1flag`, `dea1:gcw:con`, `dea1:gcw:1flag`, `end1:gcw:con`, `end1:gcw:1flag`, `end1:gcw:hunt`, `fel1:cw:con`, `fel1:cw:1flag`, `fel1:gcw:con`, `fel1:gcw:1flag`, `geo1:cw:con`, `geo1:cw:hunt`, `geo1:cw:xl`, `hot1:gcw:con`, `hot1:gcw:1flag`, `hot1:gcw:xl`, `kam1:cw:con`, `kam1:cw:1flag`, `kam1:gcw:con`, `kam1:gcw:1flag`, `kas2:cw:con`, `kas2:cw:hunt`, `kas2:gcw:con`, `kas2:gcw:ctf`, `mus1:cw:con`, `mus1:cw:ctf`, `mus1:gcw:con`, `myg1:cw:con`, `myg1:gcw:con`, `nab2:cw:con`, `nab2:cw:ctf`, `nab2:cw:hunt`, `nab2:gcw:con`, `nab2:gcw:ctf`, `pol1:gcw:ctf`, `spa1:gcw:1flag`, `spa1:gcw:ass`, `spa3:cw:1flag`, `spa3:cw:ass`, `spa6:cw:1flag`, `spa6:cw:ass`, `spa7:cw:1flag`, `spa7:cw:ass`, `spa8:gcw:1flag`, `spa8:gcw:ass`, `spa9:gcw:1flag`, `spa9:gcw:ass`, `tan1:cw:con`, `tan1:cw:1flag`, `tan1:gcw:con`, `tan1:gcw:1flag`, `tat2:cw:con`, `tat2:cw:ctf`, `tat2:gcw:con`, `tat2:gcw:ctf`, `tat2:gcw:hunt`, `tat2:gcw:eli`, `tat3:cw:con`, `tat3:cw:1flag`, `tat3:gcw:con`, `tat3:gcw:1flag`, `uta1:cw:con`, `uta1:cw:1flag`, `uta1:gcw:con`, `uta1:gcw:1flag`, `yav1:cw:con`, `yav1:cw:1flag`, `yav1:gcw:con`, `yav1:gcw:1flag`.

## Totals

| Game | Area | Numbers | Equal | Differs | Not modelled | No source | Equal of compared |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2004 | **all** | 7968 | 5170 | 64 | 44 | 2690 | 98.0% |
| 2004 | Blasts | 189 | 160 | 0 | 0 | 29 | 100.0% |
| 2004 | Mounted turrets | 124 | 74 | 3 | 0 | 47 | 96.1% |
| 2004 | Rounds | 450 | 309 | 0 | 0 | 141 | 100.0% |
| 2004 | Command posts | 573 | 573 | 0 | 0 | 0 | 100.0% |
| 2004 | Vehicle seats | 784 | 479 | 28 | 0 | 277 | 94.5% |
| 2004 | Unit classes | 626 | 296 | 0 | 0 | 330 | 100.0% |
| 2004 | Mode rules | 312 | 296 | 0 | 0 | 16 | 100.0% |
| 2004 | Vehicles | 607 | 438 | 27 | 44 | 98 | 86.1% |
| 2004 | Weapons | 4303 | 2545 | 6 | 0 | 1752 | 99.8% |
| 2005 | **all** | 16366 | 11153 | 103 | 177 | 4933 | 97.6% |
| 2005 | Blasts | 270 | 228 | 0 | 0 | 42 | 100.0% |
| 2005 | Ground turrets | 954 | 781 | 29 | 0 | 144 | 96.4% |
| 2005 | melee | 138 | 127 | 0 | 0 | 11 | 100.0% |
| 2005 | Mounted turrets | 1318 | 212 | 9 | 0 | 1097 | 95.9% |
| 2005 | Soldier movement | 3026 | 2772 | 0 | 0 | 254 | 100.0% |
| 2005 | Rounds | 923 | 613 | 8 | 0 | 302 | 98.7% |
| 2005 | Vehicle pads | 324 | 324 | 0 | 0 | 0 | 100.0% |
| 2005 | Command posts | 612 | 594 | 0 | 0 | 18 | 100.0% |
| 2005 | Vehicle seats | 301 | 214 | 32 | 0 | 55 | 87.0% |
| 2005 | Unit classes | 1070 | 583 | 0 | 0 | 487 | 100.0% |
| 2005 | Space craft | 160 | 107 | 0 | 0 | 53 | 100.0% |
| 2005 | Mode rules | 152 | 152 | 0 | 0 | 0 | 100.0% |
| 2005 | Space turrets | 1380 | 1380 | 0 | 0 | 0 | 100.0% |
| 2005 | Vehicles | 527 | 274 | 25 | 177 | 51 | 57.6% |
| 2005 | Weapons | 5211 | 2792 | 0 | 0 | 2419 | 100.0% |

In the original 2005 game, rifle and sniper bolts hit the reticle centre at about 180 to 200 metres. The bolt comparison uses zero effective gravity and keeps the authored gravity in the data table.

## Known differences

Each line is one field with one pair of values; the classes it applies to follow.

| Game | Area | Field | Game data | Ours | How our code reads it | Classes | Why |
| --- | --- | --- | ---: | ---: | --- | --- | --- |
| 2004 | Mounted turrets | `AimerPitchLimitMax` | 20 | 30 | 2005: aimer within view; 2004: aimer or view | `bes_bldg_aaa_turret` |  |
| 2004 | Mounted turrets | `AimerPitchLimitMin` | -10 | -25 | 2005: aimer within view; 2004: aimer or view | `hoth_bldg_dish_turret` |  |
| 2004 | Mounted turrets | `AimerPitchLimitMin` | -10 | -35 | 2005: aimer within view; 2004: aimer or view | `yav_bldg_tower_turret` |  |
| 2004 | Vehicle seats | `YawLimitMax` | 0 | 180 | degrees, else 180 | `imp_hover_fightertank/seat0`, `rep_hover_fightertank/seat0`, `rep_walk_atte/seat0` | As above. |
| 2004 | Vehicle seats | `YawLimitMax` | 15 | 180 | degrees, else 180 | `cis_hover_stap/seat0`, `imp_hover_speederbike/seat0`, `rep_hover_speederbike/seat0` | As above. |
| 2004 | Vehicle seats | `YawLimitMax` | 35 | 180 | degrees, else 180 | `imp_walk_atat/seat0`, `imp_walk_atst/seat0`, `imp_walk_atst_jungle/seat0`, `imp_walk_atst_snow/seat0` | As above. |
| 2004 | Vehicle seats | `YawLimitMax` | 45 | 180 | degrees, else 180 | `cis_walk_spider/seat0` | As above. |
| 2004 | Vehicle seats | `YawLimitMax` | 90 | 180 | degrees, else 180 | `all_hover_combatspeeder/seat0`, `cis_hover_aat/seat0`, `tat_hover_skiff/seat0` | As above. |
| 2004 | Vehicle seats | `YawLimitMin` | -15 | -180 | degrees, else -180 | `cis_hover_stap/seat0`, `imp_hover_speederbike/seat0`, `rep_hover_speederbike/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2004 | Vehicle seats | `YawLimitMin` | -35 | -180 | degrees, else -180 | `imp_walk_atat/seat0`, `imp_walk_atst/seat0`, `imp_walk_atst_jungle/seat0`, `imp_walk_atst_snow/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2004 | Vehicle seats | `YawLimitMin` | -45 | -180 | degrees, else -180 | `cis_walk_spider/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2004 | Vehicle seats | `YawLimitMin` | -90 | -180 | degrees, else -180 | `all_hover_combatspeeder/seat0`, `cis_hover_aat/seat0`, `tat_hover_skiff/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2004 | Vehicle seats | `YawLimitMin` | 0 | -180 | degrees, else -180 | `imp_hover_fightertank/seat0`, `rep_hover_fightertank/seat0`, `rep_walk_atte/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2004 | Vehicles | `Acceleraton` | 2.4 | 47.4545 | x ?? 8, times the pace for an animal | `all_walk_tauntaun` | Our code multiplies an animal's acceleration by its walk pace. |
| 2004 | Vehicles | `Acceleraton` | 5 | 97.7224 | x ?? 8, times the pace for an animal | `gun_walk_kaadu` | Our code multiplies an animal's acceleration by its walk pace. |
| 2004 | Vehicles | `ForwardTurnSpeed` | 0.03 | none | read nowhere | `cis_walk_spider`, `imp_walk_atat`, `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_atte` |  |
| 2004 | Vehicles | `ForwardTurnSpeed` | 1 | none | read nowhere | `all_walk_tauntaun`, `gun_walk_kaadu` |  |
| 2004 | Vehicles | `MaxSpeed` | 1 | 19.7727 | the walk clips' pace, else x ?? 12 | `all_walk_tauntaun` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxSpeed` | 2 | 2.2222 | the walk clips' pace, else x ?? 12 | `imp_walk_atat` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxSpeed` | 2.5 | 2.795 | the walk clips' pace, else x ?? 12 | `rep_walk_atte` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxSpeed` | 3 | 2.9686 | the walk clips' pace, else x ?? 12 | `cis_walk_spider` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxSpeed` | 5 | 19.5445 | the walk clips' pace, else x ?? 12 | `gun_walk_kaadu` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxSpeed` | 5 | 6.4823 | the walk clips' pace, else x ?? 12 | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2004 | Vehicles | `MaxStrafeSpeed` | 2.5 | 0 | 0 for walkers | `all_walk_tauntaun`, `gun_walk_kaadu` |  |
| 2004 | Vehicles | `MaxStrafeSpeed` | 3 | 0 | 0 for walkers | `cis_walk_spider` |  |
| 2004 | Vehicles | `MaxStrafeSpeed` | 3.5 | 0 | 0 for walkers | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_atte` |  |
| 2004 | Vehicles | `PCMaxTurnSpeed` | 1 | none | read nowhere | `imp_walk_atat` |  |
| 2004 | Vehicles | `PCMaxTurnSpeed` | 2 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2004 | Vehicles | `PCMaxTurnSpeed` | 20 | none | read nowhere | `cis_walk_spider` |  |
| 2004 | Vehicles | `PCTurnRate` | 20 | none | read nowhere | `cis_hover_aat`, `cis_tread_hailfire` |  |
| 2004 | Vehicles | `PCTurnRate` | 25 | none | read nowhere | `cis_hover_stap`, `tat_hover_skiff` |  |
| 2004 | Vehicles | `PCTurnRate` | 30 | none | read nowhere | `all_hover_combatspeeder`, `imp_hover_fightertank`, `rep_hover_fightertank` |  |
| 2004 | Vehicles | `PilotSkillRepairScale` | 0.01 | none | read nowhere | `rep_fly_gunship` |  |
| 2004 | Vehicles | `PilotSkillRepairScale` | 0.03 | none | read nowhere | `all_fly_ywing`, `imp_fly_tiebomber` |  |
| 2004 | Vehicles | `PilotSkillRepairScale` | 0.04 | none | read nowhere | `all_fly_xwing`, `cis_fly_droidfighter`, `imp_fly_tiefighter`, `rep_fly_jedifighter` |  |
| 2004 | Vehicles | `StoppedTurnSpeed` | 0.05 | none | read nowhere | `imp_walk_atat` |  |
| 2004 | Vehicles | `StoppedTurnSpeed` | 0.1 | none | read nowhere | `cis_walk_spider`, `rep_walk_atte` |  |
| 2004 | Vehicles | `StoppedTurnSpeed` | 0.5 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2004 | Vehicles | `StoppedTurnSpeed` | 1 | none | read nowhere | `all_walk_tauntaun`, `gun_walk_kaadu` |  |
| 2004 | Vehicles | `TurnFilter` | 2 | none | read nowhere | `tat_hover_skiff` |  |
| 2004 | Vehicles | `TurnFilter` | 4 | none | read nowhere | `cis_hover_stap` |  |
| 2004 | Vehicles | `TurnFilter` | 5 | none | read nowhere | `all_hover_combatspeeder`, `cis_hover_aat`, `cis_tread_hailfire`, `imp_hover_fightertank`, `imp_hover_speederbike`, `rep_hover_fightertank` and 1 more |  |
| 2004 | Vehicles | `TurnRate` | 1 | 1.5 | max(x ?? 2, 1.5) | `all_fly_ywing`, `cis_fly_maf`, `imp_fly_tiebomber`, `rep_fly_gunship` |  |
| 2004 | Vehicles | `TurnRate` | 1.25 | 1.5 | max(x ?? 2, 1.5) | `all_fly_snowspeeder`, `all_fly_xwing`, `cis_fly_droidfighter`, `cis_fly_geofighter`, `imp_fly_tiefighter`, `rep_fly_jedifighter` |  |
| 2004 | Weapons | `LockOnRange` | 0 | 150 | x \|\| 0 | `all_weap_hover_combatspeeder_missile`, `imp_weap_hover_fightertank_missile`, `rep_weap_hover_fightertank_missile` | Our code turns a vehicle's missile into a guided launcher with fixed lock numbers (150 m, 1 s), whatever its class states. |
| 2004 | Weapons | `LockTime` | 0 | 1 | as given | `all_weap_hover_combatspeeder_missile`, `imp_weap_hover_fightertank_missile`, `rep_weap_hover_fightertank_missile` | As above: the vehicle missile's fixed lock numbers. |
| 2005 | Ground turrets | `AimerPitchLimits max` | 20 | 10 | aim limit in degrees | `hot1/gun1` |  |
| 2005 | Ground turrets | `AimerPitchLimits max` | 35 | 10 | aim limit in degrees | `yav1/tower1`, `yav1/tower11`, `yav1/tower4`, `yav1/tower5`, `yav1/tower6`, `yav1/tower7` and 1 more |  |
| 2005 | Ground turrets | `AimerPitchLimits max` | 40 | 10 | aim limit in degrees | `hot1/defendme`, `hot1/hoth_bldg_dish_turret0`, `hot1/hoth_bldg_dish_turret1`, `hot1/hoth_bldg_dish_turret10`, `hot1/hoth_bldg_dish_turret11`, `hot1/hoth_bldg_dish_turret12` and 10 more |  |
| 2005 | Ground turrets | `AimerPitchLimits max` | 40 | 30 | aim limit in degrees | `kas2/newhott`, `kas2/seatur1`, `kas2/seatur2`, `kas2/tur_bldg_recoilless_lg1`, `kas2/tur_bldg_recoilless_lg6` |  |
| 2005 | Mounted turrets | `RiderShown` | 0 | 1 | Pilot9Pose or PilotAnimation | `tur_bldg_beam`, `tur_bldg_geoturret`, `tur_bldg_hoth_dishturret`, `tur_bldg_laser`, `tur_bldg_recoilless_kas`, `tur_bldg_recoilless_lg` and 3 more |  |
| 2005 | Rounds | `Gravity` | 0.1 | 0 | flies straight | `cis_weap_hero_jangopistol_ord`, `rep_weap_inf_chaingun_ord` | These bullet and beam classes fly straight here. Their authored gravity has no dedicated flight measurement. |
| 2005 | Rounds | `Gravity` | 1 | 0 | flies straight | `all_weap_hero_targetpistol_ord`, `all_weap_inf_shotgun_ord`, `cis_weap_inf_shotgun_ord`, `imp_weap_inf_shotgun_ord`, `rep_weap_inf_shotgun_ord`, `tat_weap_inf_tuskensniperrifle_ord` | These bullet and beam classes fly straight here. Their authored gravity has no dedicated flight measurement. |
| 2005 | Vehicle seats | `YawLimitMax` | 0 | 180 | degrees, else 180 | `all_hover_combatspeeder/seat0`, `cis_tread_snailtank/seat0`, `imp_hover_fightertank/seat0`, `rep_hover_fightertank/seat0` | As above. |
| 2005 | Vehicle seats | `YawLimitMax` | 15 | 180 | degrees, else 180 | `cis_hover_stap/seat0`, `imp_hover_speederbike/seat0`, `rep_hover_barcspeeder/seat0` | As above. |
| 2005 | Vehicle seats | `YawLimitMax` | 20 | 180 | degrees, else 180 | `rep_walk_atte/seat0` | As above. |
| 2005 | Vehicle seats | `YawLimitMax` | 35 | 180 | degrees, else 180 | `imp_walk_atat/seat0` | As above. |
| 2005 | Vehicle seats | `YawLimitMax` | 90 | 180 | degrees, else 180 | `all_walk_tauntaun/seat0`, `cis_hover_aat/seat0`, `cis_walk_spider/seat0`, `imp_walk_atst/seat0`, `imp_walk_atst_jungle/seat0`, `imp_walk_atst_snow/seat0` and 1 more | As above. |
| 2005 | Vehicle seats | `YawLimitMin` | -15 | -180 | degrees, else -180 | `cis_hover_stap/seat0`, `imp_hover_speederbike/seat0`, `rep_hover_barcspeeder/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2005 | Vehicle seats | `YawLimitMin` | -20 | -180 | degrees, else -180 | `rep_walk_atte/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2005 | Vehicle seats | `YawLimitMin` | -35 | -180 | degrees, else -180 | `imp_walk_atat/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2005 | Vehicle seats | `YawLimitMin` | -90 | -180 | degrees, else -180 | `all_walk_tauntaun/seat0`, `cis_hover_aat/seat0`, `cis_walk_spider/seat0`, `imp_walk_atst/seat0`, `imp_walk_atst_jungle/seat0`, `imp_walk_atst_snow/seat0` and 1 more | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2005 | Vehicle seats | `YawLimitMin` | 0 | -180 | degrees, else -180 | `all_hover_combatspeeder/seat0`, `cis_tread_snailtank/seat0`, `imp_hover_fightertank/seat0`, `rep_hover_fightertank/seat0` | A driver's view turns all the way round; the class limits how far it may turn from the hull. |
| 2005 | Vehicles | `AICollisionRadius` | 2 | none | read nowhere | `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `AIUseHoverPhysics` | 1 | none | read nowhere | `all_walk_tauntaun`, `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `Acceleraton` | 2.4 | 47.4545 | x ?? 8, times the pace for an animal | `all_walk_tauntaun` | Our code multiplies an animal's acceleration by its walk pace. |
| 2005 | Vehicles | `BoostAcceleration` | 10 | none | read nowhere | `cis_tread_snailtank` | Not read: no ground boost yet. |
| 2005 | Vehicles | `BoostAcceleration` | 100 | none | read nowhere | `cis_hover_aat`, `cis_hover_stap`, `cis_tread_hailfire`, `imp_hover_fightertank`, `imp_hover_speederbike`, `imp_walk_atst` and 5 more | Not read: no ground boost yet. |
| 2005 | Vehicles | `BoostAcceleration` | 101 | none | read nowhere | `all_fly_snowspeeder` | Not read: no ground boost yet. |
| 2005 | Vehicles | `BoostAcceleration` | 75 | none | read nowhere | `all_hover_combatspeeder` | Not read: no ground boost yet. |
| 2005 | Vehicles | `BoostSpeed` | 10 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_oneman_atst` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostSpeed` | 17 | none | read nowhere | `cis_hover_aat` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostSpeed` | 20 | none | read nowhere | `all_hover_combatspeeder`, `imp_hover_fightertank`, `rep_hover_fightertank` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostSpeed` | 25 | none | read nowhere | `cis_tread_snailtank` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostSpeed` | 30 | none | read nowhere | `all_walk_tauntaun`, `cis_hover_stap`, `cis_tread_hailfire` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostSpeed` | 40 | none | read nowhere | `imp_hover_speederbike`, `rep_hover_barcspeeder` | A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet. |
| 2005 | Vehicles | `BoostTurnSpeed` | 0.3 | none | read nowhere | `all_walk_tauntaun`, `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2005 | Vehicles | `BoostTurnSpeed` | 0.4 | none | read nowhere | `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `EjectResistance` | 0.01 | none | read nowhere | `all_fly_snowspeeder`, `cis_hover_stap`, `imp_hover_speederbike`, `rep_hover_barcspeeder` |  |
| 2005 | Vehicles | `EjectResistance` | 0.02 | none | read nowhere | `cis_hover_aat`, `cis_tread_snailtank`, `rep_hover_fightertank` |  |
| 2005 | Vehicles | `EjectResistance` | 0.03 | none | read nowhere | `all_hover_combatspeeder`, `cis_tread_hailfire`, `cis_walk_spider`, `imp_hover_fightertank`, `imp_walk_atst`, `imp_walk_atst_jungle` and 2 more |  |
| 2005 | Vehicles | `EnergyAutoRestore` | 10 | none | read nowhere | `cis_hover_stap`, `cis_tread_snailtank` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyAutoRestore` | 15 | none | read nowhere | `imp_hover_speederbike`, `rep_hover_barcspeeder` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyAutoRestore` | 20 | none | read nowhere | `all_walk_tauntaun` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyAutoRestore` | 7.5 | none | read nowhere | `all_hover_combatspeeder`, `cis_hover_aat`, `cis_tread_hailfire`, `imp_hover_fightertank`, `rep_hover_fightertank` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyAutoRestore` | 9 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_oneman_atst` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyBar` | 100 | none | read nowhere | `all_walk_tauntaun`, `cis_tread_snailtank` | As above: a ground vehicle has no boost energy yet. |
| 2005 | Vehicles | `EnergyBar` | 40 | none | read nowhere | `cis_hover_stap` | As above: a ground vehicle has no boost energy yet. |
| 2005 | Vehicles | `EnergyBar` | 50 | none | read nowhere | `all_hover_combatspeeder`, `imp_hover_fightertank`, `imp_hover_speederbike`, `rep_hover_barcspeeder`, `rep_hover_fightertank` | As above: a ground vehicle has no boost energy yet. |
| 2005 | Vehicles | `EnergyBar` | 60 | none | read nowhere | `cis_hover_aat`, `cis_tread_hailfire` | As above: a ground vehicle has no boost energy yet. |
| 2005 | Vehicles | `EnergyBar` | 80 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_oneman_atst` | As above: a ground vehicle has no boost energy yet. |
| 2005 | Vehicles | `EnergyBoostDrain` | 10 | none | read nowhere | `all_walk_tauntaun` | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyBoostDrain` | 20 | none | read nowhere | `all_hover_combatspeeder`, `cis_hover_aat`, `cis_hover_stap`, `cis_tread_hailfire`, `cis_tread_snailtank`, `imp_hover_fightertank` and 7 more | A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning. |
| 2005 | Vehicles | `EnergyCostJump` | 20 | none | read nowhere | `all_walk_tauntaun` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.03 | none | read nowhere | `imp_walk_atat` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.13 | none | read nowhere | `rep_walk_atte` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.2 | none | read nowhere | `cis_walk_spider` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.5 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.6 | none | read nowhere | `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `ForwardTurnSpeed` | 0.8 | none | read nowhere | `all_walk_tauntaun` |  |
| 2005 | Vehicles | `HitLocation` | 4 | none | read nowhere | `all_hover_combatspeeder`, `cis_hover_aat`, `cis_tread_hailfire`, `cis_tread_snailtank`, `cis_walk_spider`, `imp_hover_fightertank` and 4 more | A hull's weak spot (the damage multiplier its HitLocation names) is not modelled yet. |
| 2005 | Vehicles | `MaxSpeed` | 2 | 2.2222 | the walk clips' pace, else x ?? 12 | `imp_walk_atat` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxSpeed` | 2.5 | 2.795 | the walk clips' pace, else x ?? 12 | `rep_walk_atte` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxSpeed` | 20 | 19.7727 | the walk clips' pace, else x ?? 12 | `all_walk_tauntaun` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxSpeed` | 3 | 2.9686 | the walk clips' pace, else x ?? 12 | `cis_walk_spider` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxSpeed` | 5 | 5.2021 | the walk clips' pace, else x ?? 12 | `rep_walk_oneman_atst` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxSpeed` | 5 | 6.4823 | the walk clips' pace, else x ?? 12 | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` | Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured. |
| 2005 | Vehicles | `MaxStrafeSpeed` | 2.5 | 0 | 0 for walkers | `all_walk_tauntaun` | Our walkers turn with A and D; the class gives a sideways speed. Whether the 2005 walker steps sideways is not yet measured. |
| 2005 | Vehicles | `MaxStrafeSpeed` | 3 | 0 | 0 for walkers | `cis_walk_spider` | Our walkers turn with A and D; the class gives a sideways speed. Whether the 2005 walker steps sideways is not yet measured. |
| 2005 | Vehicles | `MaxStrafeSpeed` | 3.5 | 0 | 0 for walkers | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow`, `rep_walk_atte` | Our walkers turn with A and D; the class gives a sideways speed. Whether the 2005 walker steps sideways is not yet measured. |
| 2005 | Vehicles | `MovingTurnOnly` | 1 | none | read nowhere | `cis_tread_hailfire` |  |
| 2005 | Vehicles | `PCMaxTurnSpeed` | 1 | none | read nowhere | `imp_walk_atat` |  |
| 2005 | Vehicles | `PCMaxTurnSpeed` | 2 | none | read nowhere | `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2005 | Vehicles | `PCMaxTurnSpeed` | 20 | none | read nowhere | `cis_walk_spider` |  |
| 2005 | Vehicles | `PCMaxTurnSpeed` | 3 | none | read nowhere | `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `PCTurnRate` | 20 | none | read nowhere | `cis_hover_aat`, `cis_tread_hailfire`, `cis_tread_snailtank` |  |
| 2005 | Vehicles | `PCTurnRate` | 25 | none | read nowhere | `cis_hover_stap` |  |
| 2005 | Vehicles | `PCTurnRate` | 30 | none | read nowhere | `all_hover_combatspeeder`, `imp_hover_fightertank`, `rep_hover_fightertank` |  |
| 2005 | Vehicles | `PilotSkillRepairScale` | 0.02 | none | read nowhere | `all_fly_snowspeeder` |  |
| 2005 | Vehicles | `SeatCount` | 1 | 2 | authored seats | `all_fly_snowspeeder`, `all_hover_combatspeeder`, `cis_hover_aat`, `imp_hover_fightertank`, `imp_walk_atst`, `imp_walk_atst_jungle` and 2 more |  |
| 2005 | Vehicles | `SeatCount` | 1 | 3 | authored seats | `rep_walk_atte` |  |
| 2005 | Vehicles | `StoppedTurnSpeed` | 0.05 | none | read nowhere | `imp_walk_atat` |  |
| 2005 | Vehicles | `StoppedTurnSpeed` | 0.13 | none | read nowhere | `rep_walk_atte` |  |
| 2005 | Vehicles | `StoppedTurnSpeed` | 0.3 | none | read nowhere | `cis_walk_spider` |  |
| 2005 | Vehicles | `StoppedTurnSpeed` | 0.5 | none | read nowhere | `all_walk_tauntaun`, `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2005 | Vehicles | `StoppedTurnSpeed` | 0.8 | none | read nowhere | `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 1 | none | read nowhere | `cis_hover_stap`, `imp_hover_speederbike`, `rep_hover_barcspeeder` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 10 | none | read nowhere | `cis_hover_aat`, `cis_tread_snailtank`, `imp_walk_atst`, `imp_walk_atst_jungle`, `imp_walk_atst_snow` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 12.5 | none | read nowhere | `cis_walk_spider` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 2.5 | none | read nowhere | `all_fly_snowspeeder` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 5 | none | read nowhere | `cis_tread_hailfire`, `rep_walk_oneman_atst` |  |
| 2005 | Vehicles | `TimeRequiredToEject` | 7.5 | none | read nowhere | `all_hover_combatspeeder`, `imp_hover_fightertank`, `rep_hover_fightertank` |  |
| 2005 | Vehicles | `TimeTilReboard` | 5 | none | read nowhere | `all_fly_snowspeeder`, `all_hover_combatspeeder`, `cis_hover_aat`, `cis_hover_stap`, `cis_tread_hailfire`, `cis_tread_snailtank` and 9 more |  |
| 2005 | Vehicles | `TurnFilter` | 10 | none | read nowhere | `all_hover_combatspeeder`, `cis_hover_aat`, `cis_tread_hailfire`, `cis_tread_snailtank`, `imp_hover_fightertank`, `rep_hover_fightertank` |  |
| 2005 | Vehicles | `TurnFilter` | 15 | none | read nowhere | `cis_hover_stap`, `imp_hover_speederbike`, `rep_hover_barcspeeder` |  |
| 2005 | Vehicles | `TurnRate` | 0.8 | 1.5 | max(x ?? 2, 1.5) | `all_fly_snowspeeder` | Our flight floors a flyer's TurnRate at 1.5, so the snowspeeder's 0.8 turns at 1.5. |

## Values the data leaves to the engine

The data states nothing for these fields, so the code's default applies. Each default needs a source: the original game's own default, shown by a measured behaviour.

| Game | Area | Field | Ours | How our code reads it | Classes |
| --- | --- | --- | ---: | --- | ---: |
| 2004 | Blasts | `AnimalScale` | 1 | x ?? 1 | 1 |
| 2004 | Blasts | `BuildingScale` | 1 | x ?? 1 | 1 |
| 2004 | Blasts | `Damage` | 0 | x \|\| 0 | 1 |
| 2004 | Blasts | `DamageRadiusInner` | 0 | x \|\| 0 | 3 |
| 2004 | Blasts | `DamageRadiusOuter` | 0 | x \|\| 0 | 1 |
| 2004 | Blasts | `DroidScale` | 1 | x ?? 1 | 1 |
| 2004 | Blasts | `PersonScale` | 1 | x ?? 1 | 1 |
| 2004 | Blasts | `ShieldScale` | 1 | x ?? 1 | 19 |
| 2004 | Blasts | `VehicleScale` | 1 | x ?? 1 | 1 |
| 2004 | Mounted turrets | `AimerPitchLimitMax` | 45 | 2005: aimer within view; 2004: aimer or view | 2 |
| 2004 | Mounted turrets | `AimerPitchLimitMin` | -45 | 2005: aimer within view; 2004: aimer or view | 2 |
| 2004 | Mounted turrets | `AimerPitchRate` | 1 | x ?? 1 | 7 |
| 2004 | Mounted turrets | `AimerYawLimitMax` | 30 | degrees, else 30 | 2 |
| 2004 | Mounted turrets | `AimerYawLimitMin` | -30 | degrees, else -30 | 2 |
| 2004 | Mounted turrets | `AimerYawRate` | 2 | x ?? 2 | 7 |
| 2004 | Mounted turrets | `IsPilotExposed` | 1 | IsPilotExposed ?? 1 | 5 |
| 2004 | Mounted turrets | `MaxHealth` | no limit | x ?? inf | 1 |
| 2004 | Mounted turrets | `MuzzleCount` | 1 | resolved fire points | 3 |
| 2004 | Mounted turrets | `SelfPiloted` | 0 | PilotType == self | 7 |
| 2004 | Mounted turrets | `TurnFilter` | 10 | x ?? 10 | 7 |
| 2004 | Mounted turrets | `YawLimitMax` | 180 | degrees, else 180 | 1 |
| 2004 | Mounted turrets | `YawLimitMin` | -180 | degrees, else -180 | 1 |
| 2004 | Rounds | `AnimalScale` | 1 | x ?? 1 | 28 |
| 2004 | Rounds | `BuildingScale` | 1 | x ?? 1 | 12 |
| 2004 | Rounds | `Damage` | 0 | x \|\| 0 | 11 |
| 2004 | Rounds | `DroidScale` | 1 | x ?? 1 | 12 |
| 2004 | Rounds | `Gravity` | 0 | flies straight | 30 |
| 2004 | Rounds | `LifeSpan` | not a number | as given | 1 |
| 2004 | Rounds | `PersonScale` | 1 | x ?? 1 | 12 |
| 2004 | Rounds | `ShieldScale` | 1 | x ?? 1 | 22 |
| 2004 | Rounds | `VehicleScale` | 1 | x ?? 1 | 12 |
| 2004 | Rounds | `Velocity` | not a number | as given | 1 |
| 2004 | Vehicle seats | `AimerCount` | 0 | parsed aimers | 10 |
| 2004 | Vehicle seats | `AimerPitchLimitMax` | 45 | degrees, else 45 | 9 |
| 2004 | Vehicle seats | `AimerPitchLimitMin` | -45 | degrees, else -45 | 9 |
| 2004 | Vehicle seats | `AimerPitchRate` | 1 | x ?? 1 | 41 |
| 2004 | Vehicle seats | `AimerYawLimitMax` | 30 | degrees, else 30 | 8 |
| 2004 | Vehicle seats | `AimerYawLimitMin` | -30 | degrees, else -30 | 8 |
| 2004 | Vehicle seats | `AimerYawRate` | 2 | x ?? 2 | 41 |
| 2004 | Vehicle seats | `IsPilotExposed` | 1 | IsPilotExposed ?? 1 | 15 |
| 2004 | Vehicle seats | `MuzzleCount` | 0 | resolved fire points | 7 |
| 2004 | Vehicle seats | `MuzzleCount` | 1 | resolved fire points | 14 |
| 2004 | Vehicle seats | `MuzzleCount` | 2 | resolved fire points | 19 |
| 2004 | Vehicle seats | `MuzzleCount` | 3 | resolved fire points | 2 |
| 2004 | Vehicle seats | `MuzzleCount` | 33 | resolved fire points | 1 |
| 2004 | Vehicle seats | `MuzzleCount` | 4 | resolved fire points | 7 |
| 2004 | Vehicle seats | `MuzzleCount` | 6 | resolved fire points | 1 |
| 2004 | Vehicle seats | `PitchLimitMax` | 28.6479 | up-positive degrees | 2 |
| 2004 | Vehicle seats | `PitchLimitMin` | -28.6479 | up-positive degrees | 2 |
| 2004 | Vehicle seats | `PitchRate` | 0 | seat PitchRate, else 1 | 1 |
| 2004 | Vehicle seats | `PitchRate` | 0.75 | seat PitchRate, else 1 | 1 |
| 2004 | Vehicle seats | `PitchRate` | 1 | seat PitchRate, else 1 | 10 |
| 2004 | Vehicle seats | `PitchRate` | 1.75 | seat PitchRate, else 1 | 1 |
| 2004 | Vehicle seats | `TurnRate` | 0 | seat TurnRate, else body | 1 |
| 2004 | Vehicle seats | `TurnRate` | 0.6 | seat TurnRate, else body | 2 |
| 2004 | Vehicle seats | `TurnRate` | 1 | seat TurnRate, else body | 3 |
| 2004 | Vehicle seats | `TurnRate` | 1.5 | seat TurnRate, else body | 6 |
| 2004 | Vehicle seats | `TurnRate` | 2 | seat TurnRate, else body | 1 |
| 2004 | Vehicle seats | `WeaponAmmo` | 0 | weapon 0 ammo | 36 |
| 2004 | Vehicle seats | `WeaponAmmo` | 1 | weapon 0 ammo | 4 |
| 2004 | Vehicle seats | `WeaponAmmo` | 20 | weapon 0 ammo | 1 |
| 2004 | Vehicle seats | `WeaponAmmo` | 32 | weapon 0 ammo | 1 |
| 2004 | Vehicle seats | `WeaponAmmo` | 4 | weapon 0 ammo | 1 |
| 2004 | Vehicle seats | `WeaponAmmo` | 5 | weapon 0 ammo | 1 |
| 2004 | Vehicle seats | `WeaponAmmo` | 6 | weapon 0 ammo | 3 |
| 2004 | Vehicle seats | `YawLimitMax` | 180 | degrees, else 180 | 4 |
| 2004 | Vehicle seats | `YawLimitMin` | -180 | degrees, else -180 | 4 |
| 2004 | Unit classes | `JetFuelCost` | 0.2 | x ?? 0.2 | 48 |
| 2004 | Unit classes | `JetFuelInitialCost` | 0 | x ?? 0 | 48 |
| 2004 | Unit classes | `JetFuelMinBorder` | 0.1 | x ?? 0.1 | 48 |
| 2004 | Unit classes | `JetFuelRechargeRate` | 0 | x ?? 0 | 48 |
| 2004 | Unit classes | `JetJump` | 7 | x ?? 7 | 48 |
| 2004 | Unit classes | `JetPush` | 14 | x ?? 14 | 48 |
| 2004 | Unit classes | `NoEnterVehicles` | 0 | x != 0 | 42 |
| 2004 | Mode rules | `reinforcements` | 2147483647 | mission rule | 16 |
| 2004 | Vehicles | `BoostSpeed` | 45 | as given | 2 |
| 2004 | Vehicles | `BoostSpeed` | 50 | as given | 1 |
| 2004 | Vehicles | `BoostSpeed` | 60 | as given | 1 |
| 2004 | Vehicles | `BoostSpeed` | 72 | as given | 4 |
| 2004 | Vehicles | `BoostSpeed` | 82 | as given | 2 |
| 2004 | Vehicles | `Deceleration` | 10 | x ?? 10 | 6 |
| 2004 | Vehicles | `Deceleration` | 47.4545 | x ?? 10 | 1 |
| 2004 | Vehicles | `Deceleration` | 97.7224 | x ?? 10 | 1 |
| 2004 | Vehicles | `EnergyAutoRestore` | 12 | flight class tuning | 11 |
| 2004 | Vehicles | `EnergyBar` | 100 | flight power bar (fixed 100) | 11 |
| 2004 | Vehicles | `EnergyBoostDrain` | 25 | flight class tuning | 11 |
| 2004 | Vehicles | `GravityScale` | 4 | x ?? 1 | 1 |
| 2004 | Vehicles | `HealthType` | 3 | 0 person, 1 animal, 2 droid, 3 vehicle, 4 building | 10 |
| 2004 | Vehicles | `LandedHeight` | 0 | x ?? 0 | 9 |
| 2004 | Vehicles | `LevelDamp` | 1 | x ?? 3 | 5 |
| 2004 | Vehicles | `LevelSpring` | 2 | x ?? 10 | 4 |
| 2004 | Vehicles | `LevelSpring` | 7 | x ?? 10 | 1 |
| 2004 | Vehicles | `LiftDamp` | 2 | x ?? 2 | 2 |
| 2004 | Vehicles | `LiftSpring` | 5 | x ?? 5 | 2 |
| 2004 | Vehicles | `MaxHealth` | 1000 | x ?? 1000 | 3 |
| 2004 | Vehicles | `Repairable` | 1 | HealthType == vehicle | 10 |
| 2004 | Weapons | `CrouchMoveSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `CrouchStillSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `KickBuildup` | 2 | x \|\| 2 | 117 |
| 2004 | Weapons | `KickStrength` | 0 | x when truthy, else 0 | 113 |
| 2004 | Weapons | `LockOnRange` | 0 | x \|\| 0 | 17 |
| 2004 | Weapons | `LockTime` | not a number | as given | 42 |
| 2004 | Weapons | `MaxRange` | 60 | x ?? 60 | 124 |
| 2004 | Weapons | `MaxStrength` | 1 | x ?? 1 | 15 |
| 2004 | Weapons | `MinRange` | 0 | x ?? 0 | 124 |
| 2004 | Weapons | `MinStrength` | 0.3 | x ?? 0.3 | 15 |
| 2004 | Weapons | `OptimalRange` | 30 | x ?? 30 | 124 |
| 2004 | Weapons | `PitchSpread` | 0 | x \|\| 0 | 76 |
| 2004 | Weapons | `ProneMoveSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `ProneStillSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `SpreadLimit` | no limit | x ?? no limit | 88 |
| 2004 | Weapons | `SpreadPerShot` | 0 | x \|\| 0 | 83 |
| 2004 | Weapons | `SpreadRecoverRate` | 0 | x \|\| 0 | 83 |
| 2004 | Weapons | `SpreadThreshold` | 0 | x \|\| 0 | 88 |
| 2004 | Weapons | `StandMoveSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `StandStillSpread` | 0 | x ?? 0 | 92 |
| 2004 | Weapons | `Velocity` | 10 | x ?? 10 | 15 |
| 2004 | Weapons | `YawSpread` | 0 | x \|\| 0 | 76 |
| 2005 | Blasts | `BuildingScale` | 1 | x ?? 1 | 6 |
| 2005 | Blasts | `DamageRadiusInner` | 0 | x \|\| 0 | 6 |
| 2005 | Blasts | `DamageRadiusOuter` | 0.1 | x \|\| 0 | 2 |
| 2005 | Blasts | `DamageRadiusOuter` | 0.3 | x \|\| 0 | 4 |
| 2005 | Blasts | `ShieldScale` | 1 | x ?? 1 | 24 |
| 2005 | Ground turrets | `AimerPitchLimits max` | 30 | aim limit in degrees | 13 |
| 2005 | Ground turrets | `AimerPitchLimits max` | 45 | aim limit in degrees | 6 |
| 2005 | Ground turrets | `AimerPitchLimits max` | 5 | aim limit in degrees | 14 |
| 2005 | Ground turrets | `AimerPitchLimits min` | -15 | aim limit in degrees | 17 |
| 2005 | Ground turrets | `AimerPitchLimits min` | -20 | aim limit in degrees | 13 |
| 2005 | Ground turrets | `AimerPitchLimits min` | -45 | aim limit in degrees | 3 |
| 2005 | Ground turrets | `AimerYawLimits max` | 30 | aim limit in degrees | 19 |
| 2005 | Ground turrets | `AimerYawLimits min` | -30 | aim limit in degrees | 19 |
| 2005 | Ground turrets | `PitchLimits max` | 45 | aim limit in degrees | 3 |
| 2005 | Ground turrets | `PitchLimits min` | -45 | aim limit in degrees | 3 |
| 2005 | Ground turrets | `YawLimits max` | 180 | aim limit in degrees | 17 |
| 2005 | Ground turrets | `YawLimits min` | -180 | aim limit in degrees | 17 |
| 2005 | melee | `NumDamageEdges` | 1 | first x, else 1 | 11 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 10 | 2005: aimer within view; 2004: aimer or view | 16 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 15 | 2005: aimer within view; 2004: aimer or view | 6 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 20 | 2005: aimer within view; 2004: aimer or view | 2 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 30 | 2005: aimer within view; 2004: aimer or view | 4 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 45 | 2005: aimer within view; 2004: aimer or view | 47 |
| 2005 | Mounted turrets | `AimerPitchLimitMax` | 5 | 2005: aimer within view; 2004: aimer or view | 2 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -10 | 2005: aimer within view; 2004: aimer or view | 3 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -15 | 2005: aimer within view; 2004: aimer or view | 17 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -20 | 2005: aimer within view; 2004: aimer or view | 6 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -30 | 2005: aimer within view; 2004: aimer or view | 1 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -35 | 2005: aimer within view; 2004: aimer or view | 1 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -45 | 2005: aimer within view; 2004: aimer or view | 46 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | -5 | 2005: aimer within view; 2004: aimer or view | 1 |
| 2005 | Mounted turrets | `AimerPitchLimitMin` | 0 | 2005: aimer within view; 2004: aimer or view | 2 |
| 2005 | Mounted turrets | `AimerPitchRate` | 1 | x ?? 1 | 77 |
| 2005 | Mounted turrets | `AimerYawLimitMax` | 0 | degrees, else 30 | 26 |
| 2005 | Mounted turrets | `AimerYawLimitMax` | 10 | degrees, else 30 | 1 |
| 2005 | Mounted turrets | `AimerYawLimitMax` | 30 | degrees, else 30 | 45 |
| 2005 | Mounted turrets | `AimerYawLimitMax` | 5 | degrees, else 30 | 4 |
| 2005 | Mounted turrets | `AimerYawLimitMax` | 70 | degrees, else 30 | 1 |
| 2005 | Mounted turrets | `AimerYawLimitMin` | -10 | degrees, else -30 | 1 |
| 2005 | Mounted turrets | `AimerYawLimitMin` | -30 | degrees, else -30 | 45 |
| 2005 | Mounted turrets | `AimerYawLimitMin` | -5 | degrees, else -30 | 4 |
| 2005 | Mounted turrets | `AimerYawLimitMin` | -70 | degrees, else -30 | 1 |
| 2005 | Mounted turrets | `AimerYawLimitMin` | 0 | degrees, else -30 | 26 |
| 2005 | Mounted turrets | `AimerYawRate` | 2 | x ?? 2 | 77 |
| 2005 | Mounted turrets | `IsPilotExposed` | 1 | IsPilotExposed ?? 1 | 9 |
| 2005 | Mounted turrets | `MaxHealth` | no limit | x ?? inf | 1 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 0.04 | x ?? 2 | 2 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 0.2 | x ?? 2 | 1 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 0.85 | x ?? 2 | 1 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 1 | x ?? 2 | 3 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 1.85 | x ?? 2 | 1 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 2 | x ?? 2 | 42 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 2.85 | x ?? 2 | 3 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 3.8 | x ?? 2 | 2 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 4.8 | x ?? 2 | 1 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 5 | x ?? 2 | 13 |
| 2005 | Mounted turrets | `MaxTurnSpeed` | 90.8 | x ?? 2 | 8 |
| 2005 | Mounted turrets | `MuzzleCount` | 0 | resolved fire points | 42 |
| 2005 | Mounted turrets | `MuzzleCount` | 1 | resolved fire points | 11 |
| 2005 | Mounted turrets | `MuzzleCount` | 2 | resolved fire points | 24 |
| 2005 | Mounted turrets | `PitchLimitMax` | 10 | up-positive degrees | 3 |
| 2005 | Mounted turrets | `PitchLimitMax` | 15 | up-positive degrees | 6 |
| 2005 | Mounted turrets | `PitchLimitMax` | 20 | up-positive degrees | 1 |
| 2005 | Mounted turrets | `PitchLimitMax` | 30 | up-positive degrees | 7 |
| 2005 | Mounted turrets | `PitchLimitMax` | 35 | up-positive degrees | 2 |
| 2005 | Mounted turrets | `PitchLimitMax` | 40 | up-positive degrees | 8 |
| 2005 | Mounted turrets | `PitchLimitMax` | 45 | up-positive degrees | 47 |
| 2005 | Mounted turrets | `PitchLimitMax` | 5 | up-positive degrees | 2 |
| 2005 | Mounted turrets | `PitchLimitMax` | 55 | up-positive degrees | 1 |
| 2005 | Mounted turrets | `PitchLimitMin` | -10 | up-positive degrees | 2 |
| 2005 | Mounted turrets | `PitchLimitMin` | -15 | up-positive degrees | 10 |
| 2005 | Mounted turrets | `PitchLimitMin` | -20 | up-positive degrees | 8 |
| 2005 | Mounted turrets | `PitchLimitMin` | -35 | up-positive degrees | 3 |
| 2005 | Mounted turrets | `PitchLimitMin` | -40 | up-positive degrees | 6 |
| 2005 | Mounted turrets | `PitchLimitMin` | -45 | up-positive degrees | 46 |
| 2005 | Mounted turrets | `PitchLimitMin` | -5 | up-positive degrees | 1 |
| 2005 | Mounted turrets | `PitchLimitMin` | -60 | up-positive degrees | 1 |
| 2005 | Mounted turrets | `RespawnTime` | no limit | x ?? inf | 13 |
| 2005 | Mounted turrets | `SelfPiloted` | 0 | PilotType == self | 63 |
| 2005 | Mounted turrets | `SelfPiloted` | 1 | PilotType == self | 10 |
| 2005 | Mounted turrets | `TurnFilter` | 10 | x ?? 10 | 77 |
| 2005 | Mounted turrets | `YawLimitMax` | 10 | degrees, else 180 | 1 |
| 2005 | Mounted turrets | `YawLimitMax` | 180 | degrees, else 180 | 73 |
| 2005 | Mounted turrets | `YawLimitMax` | 30 | degrees, else 180 | 1 |
| 2005 | Mounted turrets | `YawLimitMax` | 65 | degrees, else 180 | 1 |
| 2005 | Mounted turrets | `YawLimitMax` | 70 | degrees, else 180 | 1 |
| 2005 | Mounted turrets | `YawLimitMin` | -10 | degrees, else -180 | 1 |
| 2005 | Mounted turrets | `YawLimitMin` | -180 | degrees, else -180 | 73 |
| 2005 | Mounted turrets | `YawLimitMin` | -30 | degrees, else -180 | 1 |
| 2005 | Mounted turrets | `YawLimitMin` | -65 | degrees, else -180 | 1 |
| 2005 | Mounted turrets | `YawLimitMin` | -70 | degrees, else -180 | 1 |
| 2005 | Soldier movement | `ControlSpeed crouch forward` | 0.7 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed crouch strafe` | 0.6 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed crouch turn` | 1 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jet forward` | 0.3 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jet strafe` | 0.3 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jet turn` | 1 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jump forward` | 0.03 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jump strafe` | 0.03 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed jump turn` | 0.5 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed roll forward` | 0.02 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed roll strafe` | 0.02 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed roll turn` | 0.6 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed sprint forward` | 1.5 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed sprint strafe` | 0.5 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed sprint turn` | 0.2 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed stand forward` | 1 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed stand strafe` | 1 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed stand turn` | 1 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed tumble forward` | 0 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed tumble strafe` | 0 | last row, else class default | 5 |
| 2005 | Soldier movement | `ControlSpeed tumble turn` | 0.1 | last row, else class default | 5 |
| 2005 | Soldier movement | `EnergyBar` | 100 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyCostJump` | 10 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyCostJumpSprint` | 30 | last value, else class default | 89 |
| 2005 | Soldier movement | `EnergyCostRoll` | 10 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyDrainSprint` | 20 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyMinSprint` | 20 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyRestore` | 10 | last value, else class default | 5 |
| 2005 | Soldier movement | `EnergyRestoreIdle` | 15 | last value, else class default | 5 |
| 2005 | Soldier movement | `JumpForwardSpeedFactor` | 1.3 | last value, else class default | 5 |
| 2005 | Soldier movement | `JumpHeight` | 1.7778 | last value, else class default | 5 |
| 2005 | Soldier movement | `JumpStrafeSpeedFactor` | 1 | last value, else class default | 5 |
| 2005 | Soldier movement | `RollSpeedFactor` | 1.7 | last value, else class default | 5 |
| 2005 | Soldier movement | `SprintAccelerateTime` | 0.5 | last value, else class default | 5 |
| 2005 | Rounds | `Acceleration` | 0 | x, else 0 | 55 |
| 2005 | Rounds | `AnimalScale` | 1 | x ?? 1 | 39 |
| 2005 | Rounds | `BuildingScale` | 0.1 | x ?? 1 | 2 |
| 2005 | Rounds | `BuildingScale` | 1 | x ?? 1 | 13 |
| 2005 | Rounds | `Damage` | 0 | uncharged emitter | 8 |
| 2005 | Rounds | `Damage` | 0 | x \|\| 0 | 10 |
| 2005 | Rounds | `Damage` | 400 | x \|\| 0 | 3 |
| 2005 | Rounds | `Damage` | 75 | x \|\| 0 | 2 |
| 2005 | Rounds | `DamageFinalDamage` | 50 | as given | 2 |
| 2005 | Rounds | `DamageTransitionDelay` | 0.4 | x, else 0 | 2 |
| 2005 | Rounds | `DamageTransitionPeriod` | 0.2 | x, else 0 | 2 |
| 2005 | Rounds | `DroidScale` | 1 | x ?? 1 | 17 |
| 2005 | Rounds | `Gravity` | 0 | flies straight | 31 |
| 2005 | Rounds | `Gravity` | 1.75 | x ?? 1 | 3 |
| 2005 | Rounds | `LifeSpan` | 0.8 | as given | 2 |
| 2005 | Rounds | `LifeSpan` | not a number | as given | 20 |
| 2005 | Rounds | `MaxDamage` | 0 | fully charged emitter | 8 |
| 2005 | Rounds | `PersonScale` | 1 | x ?? 1 | 15 |
| 2005 | Rounds | `ShieldScale` | 0.25 | x ?? 1 | 2 |
| 2005 | Rounds | `ShieldScale` | 1 | x ?? 1 | 24 |
| 2005 | Rounds | `VehicleScale` | 0.1 | x ?? 1 | 2 |
| 2005 | Rounds | `VehicleScale` | 1 | x ?? 1 | 13 |
| 2005 | Rounds | `Velocity` | 150 | as given | 2 |
| 2005 | Rounds | `Velocity` | 40 | x ?? 35 | 3 |
| 2005 | Rounds | `Velocity` | not a number | as given | 20 |
| 2005 | Rounds | `Velocity` | not a number | instant | 2 |
| 2005 | Command posts | `captureTime` | 10 | placed post, class, then mission rule | 9 |
| 2005 | Command posts | `neutralizeTime` | 12 | placed post, class, then mission rule | 9 |
| 2005 | Vehicle seats | `AimerCount` | 0 | parsed aimers | 1 |
| 2005 | Vehicle seats | `AimerPitchRate` | 1 | x ?? 1 | 17 |
| 2005 | Vehicle seats | `AimerYawRate` | 2 | x ?? 2 | 17 |
| 2005 | Vehicle seats | `IsPilotExposed` | 1 | IsPilotExposed ?? 1 | 5 |
| 2005 | Vehicle seats | `MuzzleCount` | 0 | resolved fire points | 1 |
| 2005 | Vehicle seats | `MuzzleCount` | 33 | resolved fire points | 1 |
| 2005 | Vehicle seats | `PitchRate` | 1 | seat PitchRate, else 1 | 5 |
| 2005 | Vehicle seats | `TurnRate` | 0.6 | seat TurnRate, else body | 1 |
| 2005 | Vehicle seats | `TurnRate` | 1 | seat TurnRate, else body | 1 |
| 2005 | Vehicle seats | `TurnRate` | 1.5 | seat TurnRate, else body | 3 |
| 2005 | Vehicle seats | `TurnRate` | 2 | seat TurnRate, else body | 1 |
| 2005 | Vehicle seats | `YawLimitMax` | 180 | degrees, else 180 | 1 |
| 2005 | Vehicle seats | `YawLimitMin` | -180 | degrees, else -180 | 1 |
| 2005 | Unit classes | `JetFuelCost` | 0.2 | x ?? 0.2 | 71 |
| 2005 | Unit classes | `JetFuelInitialCost` | 0 | x ?? 0 | 71 |
| 2005 | Unit classes | `JetFuelMinBorder` | 0.1 | x ?? 0.1 | 71 |
| 2005 | Unit classes | `JetFuelRechargeRate` | 0 | x ?? 0 | 71 |
| 2005 | Unit classes | `JetJump` | 7 | x ?? 7 | 71 |
| 2005 | Unit classes | `JetPush` | 14 | x ?? 14 | 71 |
| 2005 | Unit classes | `NoEnterVehicles` | 0 | x != 0 | 61 |
| 2005 | Space craft | `Acceleration` | 40 | flight chassis | 5 |
| 2005 | Space craft | `Acceleration` | 50 | flight chassis | 3 |
| 2005 | Space craft | `MaxSpeed` | 105 | flight chassis | 2 |
| 2005 | Space craft | `MaxSpeed` | 85 | flight chassis | 1 |
| 2005 | Space craft | `MaxSpeed` | 95 | flight chassis | 5 |
| 2005 | Space craft | `MidSpeed` | 60 | flight chassis | 1 |
| 2005 | Space craft | `MidSpeed` | 70 | flight chassis | 5 |
| 2005 | Space craft | `MidSpeed` | 80 | flight chassis | 2 |
| 2005 | Space craft | `MinSpeed` | 35 | flight chassis | 8 |
| 2005 | Space craft | `PitchRate` | 1 | flight chassis | 2 |
| 2005 | Space craft | `PitchRate` | 1.25 | flight chassis | 5 |
| 2005 | Space craft | `RollRate` | 3.15 | flight chassis | 7 |
| 2005 | Space craft | `TurnRate` | 0.75 | flight chassis | 2 |
| 2005 | Space craft | `TurnRate` | 1 | flight chassis | 4 |
| 2005 | Space craft | `TurnRate` | 1.25 | flight chassis | 1 |
| 2005 | Vehicles | `Deceleration` | 10 | x ?? 10 | 7 |
| 2005 | Vehicles | `Deceleration` | 47.4545 | x ?? 10 | 1 |
| 2005 | Vehicles | `EnergyAutoRestore` | 12 | flight class tuning | 1 |
| 2005 | Vehicles | `EnergyBar` | 100 | flight power bar (fixed 100) | 1 |
| 2005 | Vehicles | `EnergyBoostDrain` | 25 | flight class tuning | 1 |
| 2005 | Vehicles | `GravityScale` | 4 | x ?? 1 | 1 |
| 2005 | Vehicles | `HealthType` | 3 | 0 person, 1 animal, 2 droid, 3 vehicle, 4 building | 8 |
| 2005 | Vehicles | `LegPairCount` | 1 | parsed leg pairs | 3 |
| 2005 | Vehicles | `LegPairCount` | 2 | parsed leg pairs | 1 |
| 2005 | Vehicles | `LegRayHitLength` | 5 | x ?? 4 | 1 |
| 2005 | Vehicles | `LiftDamp` | 2 | x ?? 2 | 2 |
| 2005 | Vehicles | `LiftSpring` | 5 | x ?? 5 | 2 |
| 2005 | Vehicles | `MaxStrafeSpeed` | 0 | 0 for walkers | 1 |
| 2005 | Vehicles | `OmegaZDamp` | 0 | x ?? 0 | 1 |
| 2005 | Vehicles | `Repairable` | 1 | HealthType == vehicle | 8 |
| 2005 | Vehicles | `WalkerOrientRoll` | 0 | x != 0 | 5 |
| 2005 | Vehicles | `WalkerOrientRoll` | 1 | x != 0 | 1 |
| 2005 | Vehicles | `WalkerWidth` | 1 | x ?? 1 | 5 |
| 2005 | Vehicles | `WalkerWidth` | 10 | x ?? 1 | 1 |
| 2005 | Weapons | `CrouchMoveSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `CrouchStillSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `HeatPerShot` | 0 | x \|\| 0 | 81 |
| 2005 | Weapons | `HeatRecoverRate` | 0 | x \|\| 0 | 78 |
| 2005 | Weapons | `HeatThreshold` | 1 | x ?? 1 | 78 |
| 2005 | Weapons | `InitialSalvoDelay` | 0 | max(0, x \|\| 0) | 16 |
| 2005 | Weapons | `KickStrength` | 0 | x when truthy, else 0 | 137 |
| 2005 | Weapons | `LockOnRange` | 0 | x \|\| 0 | 20 |
| 2005 | Weapons | `LockTime` | not a number | as given | 40 |
| 2005 | Weapons | `MaxPressedTime` | 0 | x \|\| 0 | 96 |
| 2005 | Weapons | `MaxRange` | 60 | x ?? 60 | 44 |
| 2005 | Weapons | `MaxStrength` | 1 | x ?? 1 | 17 |
| 2005 | Weapons | `MinRange` | 0 | x ?? 0 | 44 |
| 2005 | Weapons | `MinStrength` | 0.3 | x ?? 0.3 | 17 |
| 2005 | Weapons | `OptimalRange` | 30 | x ?? 30 | 44 |
| 2005 | Weapons | `PitchSpread` | 0 | x \|\| 0 | 68 |
| 2005 | Weapons | `ProneMoveSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `ProneStillSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `RoundsPerClip` | not a number | as given | 1 |
| 2005 | Weapons | `SalvoCount` | 1 | max(1, floor(x \|\| 1)) | 42 |
| 2005 | Weapons | `SalvoDelay` | 0 | max(0, x \|\| 0) | 42 |
| 2005 | Weapons | `ShotDelay` | 0 | x \|\| 0 | 4 |
| 2005 | Weapons | `ShotElevate` | 0 | x when truthy, else 0 | 141 |
| 2005 | Weapons | `ShotsPerSalvo` | 1 | max(x \|\| 1, 1) | 106 |
| 2005 | Weapons | `SpreadLimit` | no limit | x ?? no limit | 82 |
| 2005 | Weapons | `SpreadPerShot` | 0 | x \|\| 0 | 81 |
| 2005 | Weapons | `SpreadPerShot` | 0.05 | x \|\| 0 | 1 |
| 2005 | Weapons | `SpreadRecoverRate` | 0 | x \|\| 0 | 72 |
| 2005 | Weapons | `SpreadRecoverRate` | 1 | x \|\| 0 | 9 |
| 2005 | Weapons | `SpreadRecoverRate` | 3 | x \|\| 0 | 1 |
| 2005 | Weapons | `SpreadThreshold` | 0 | x \|\| 0 | 82 |
| 2005 | Weapons | `StandMoveSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `StandStillSpread` | 0 | x ?? 0 | 100 |
| 2005 | Weapons | `TriggerSingle` | 0 | x > 0 | 51 |
| 2005 | Weapons | `Velocity` | 10 | x ?? 10 | 37 |
| 2005 | Weapons | `YawSpread` | 0 | x \|\| 0 | 68 |
| 2005 | Weapons | `ZoomMin` | 1 | x \|\| 1 | 65 |
| 2005 | Weapons | `ammo` | 0 | as given | 71 |
| 2005 | Weapons | `ammo` | 1 | as given | 19 |
| 2005 | Weapons | `ammo` | 10 | as given | 1 |
| 2005 | Weapons | `ammo` | 2 | as given | 1 |
| 2005 | Weapons | `ammo` | 20 | as given | 1 |
| 2005 | Weapons | `ammo` | 3 | as given | 17 |
| 2005 | Weapons | `ammo` | 30 | as given | 1 |
| 2005 | Weapons | `ammo` | 4 | as given | 11 |
| 2005 | Weapons | `ammo` | 5 | as given | 12 |
| 2005 | Weapons | `ammo` | 50 | as given | 2 |
| 2005 | Weapons | `ammo` | 6 | as given | 5 |
| 2005 | Weapons | `ammo` | 7 | as given | 9 |
| 2005 | Weapons | `ammo` | 8 | as given | 4 |

## Behaviour

What the data alone cannot give, measured twice: by a scripted soldier in our simulation, holding the keys a player would, and in the original game from 60 fps captures of play with keyboard and mouse (a Republic clone rifleman in both). A row is equal when ours falls within the original measurement's uncertainty. 14 of 15 rows are equal.

| Game | Map | Measured | Ours | Original | Tolerance | Verdict | How ours | How the original |
| --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 2005 | `tat2` | run forward (m/s) | 7.319 | 6.6 | 0.9 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | back off (m/s) | 5.25 | 4.7 | 0.8 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | strafe left (m/s) | 5.277 | 5.1 | 1.1 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | strafe right (m/s) | 5.25 | 5 | 1.6 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | crouched forward (m/s) | 4.813 | 4.8 | 0.7 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | sprint (m/s) | 10.5 | 10.2 | 1.5 | equal | the scripted soldier holds the keys a player would; ground speed is the fastest half second | player marker on the in-game map over time |
| 2005 | `tat2` | sprint key to first energy spent (s) | 0.367 | 0.38 | 0.05 | equal | from the sprint key to the first drop of the energy bar | frames from the sprint key to the first narrower energy bar (the bar shows a roll's cost 0.05 s after its key) |
| 2005 | `tat2` | sprint drain (%/s) | 16.667 | 16.66 | 0.15 | equal | share of a full bar spent per second of straight sprint | slope of the energy bar's width over a full sprint |
| 2005 | `tat2` | standing jump airtime (s) | 0.85 | 0.87 | 0.03 | equal | ticks with the body above where it stood | frames from the backdrop leaving its resting place to its return |
| 2005 | `tat2` | running jump, first 0.95 s (m) | 8.818 | 7.8 | 1.5 | equal | ground covered from the jump key, forward held | player marker on the in-game map over time |
| 2005 | `geo1` | sprinting jump, first 1.00 s (m) | 13.08 | 11.98 | 2.1 | equal | ground covered from the jump key, sprint held | player marker on the in-game map over time |
| 2005 | `tat2` | forward roll (m) | 8.187 | 9.3 | 1.5 | equal | ground covered from the roll key to rest after a 0.16 s run-up | player marker on the in-game map over time |
| 2005 | `tat2` | side roll right (m) | 9.431 | 8.5 | 1.5 | equal | ground covered from the roll key to rest, direction 0.2 s before | player marker on the in-game map over time |
| 2005 | `tat2` | roll cost (%) | 20.833 | 20.85 | 0.25 | equal | share of a full energy bar spent by the roll | pixels the energy bar lost at the roll, of its full width |
| 2005 | `tat2` | empty to full (s) | none | 8.03 | 0.05 | not measured |  | frames from the empty energy bar to the full one, keys released |

<!-- harness digest: 92ebcce8 -->
