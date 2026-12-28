//! Squad commands and AI voice lines: the command kinds,
//! the voice bank, and the entry lookup. Sending, distribution and
//! receipt are the core's (mod.rs), where the roster is.

pub mod command {
    pub const MOVE_OUT: f64 = 0.0;
    pub const AT_EASE: f64 = 1.0;
    pub const HOLD: f64 = 2.0;
    pub const FOLLOW: f64 = 3.0;
    pub const BOARD: f64 = 4.0;
    pub const UNBOARD: f64 = 5.0;
}

/// The command sound bank by offset.
pub const VO_BANK: [(f64, &str, &str); 13] = [
    (0x00 as f64, "FieldMoveOut", "tac_moveout"),
    (0x08 as f64, "FieldHold", "tac_hold"),
    (0x10 as f64, "FieldFollow", "tac_follow"),
    (0x18 as f64, "DriverGetIn", "tac_needgunner"),
    (0x20 as f64, "DriverGetOut", "tac_moveout"),
    (0x28 as f64, "PassengerMoveOut", "tac_spreadout"),
    (0x30 as f64, "PassengerStop", "tac_stop"),
    (0x38 as f64, "PassengerGetIn", "tac_needgunner"),
    (0x40 as f64, "PassengerGetOut", "tac_moveout"),
    (0x48 as f64, "GunnerAllClear", "tac_allclear"),
    (0x50 as f64, "GunnerSteady", "tac_stop"),
    (0x58 as f64, "GunnerGetIn", "tac_needgunner"),
    (0x60 as f64, "GunnerGetOut", "tac_moveout"),
];

/// The two authored banks share the same finite command table. Resolve
/// property text here so emitting a command never builds a String in a tick.
pub const VO_PROPERTIES:[[&str;2];13]=[
    ["AISCFieldMoveOutSound", "SCFieldMoveOutSound"],
    ["AISCFieldHoldSound", "SCFieldHoldSound"],
    ["AISCFieldFollowSound", "SCFieldFollowSound"],
    ["AISCDriverGetInSound", "SCDriverGetInSound"],
    ["AISCDriverGetOutSound", "SCDriverGetOutSound"],
    ["AISCPassengerMoveOutSound", "SCPassengerMoveOutSound"],
    ["AISCPassengerStopSound", "SCPassengerStopSound"],
    ["AISCPassengerGetInSound", "SCPassengerGetInSound"],
    ["AISCPassengerGetOutSound", "SCPassengerGetOutSound"],
    ["AISCGunnerAllClearSound", "SCGunnerAllClearSound"],
    ["AISCGunnerSteadySound", "SCGunnerSteadySound"],
    ["AISCGunnerGetInSound", "SCGunnerGetInSound"],
    ["AISCGunnerGetOutSound", "SCGunnerGetOutSound"],
];

/// Command -> bank offset, per context: 0 unboarded, 1
/// other boarded control, 2 (never selected), 3 mounted turret.
pub fn vo_offset(kind: f64, context: f64) -> Option<f64> {
    use command as k;
    let table: &[(f64, f64)] = if context == 0.0 {
        &[(k::MOVE_OUT, 0x00 as f64), (k::AT_EASE, 0x00 as f64), (k::HOLD, 0x08 as f64), (k::FOLLOW, 0x10 as f64)]
    } else if context == 1.0 {
        &[(k::BOARD, 0x18 as f64), (k::UNBOARD, 0x20 as f64)]
    } else if context == 2.0 {
        &[(k::MOVE_OUT, 0x28 as f64), (k::AT_EASE, 0x28 as f64), (k::HOLD, 0x30 as f64), (k::BOARD, 0x38 as f64), (k::UNBOARD, 0x40 as f64)]
    } else if context == 3.0 {
        &[(k::MOVE_OUT, 0x48 as f64), (k::AT_EASE, 0x48 as f64), (k::HOLD, 0x50 as f64), (k::BOARD, 0x58 as f64), (k::UNBOARD, 0x60 as f64)]
    } else {
        &[]
    };
    table.iter().find(|(c, _)| *c == kind).map(|e| e.1)
}

/// A bank entry (voEntry).
pub struct VoEntry {
    pub offset: f64,
    pub property: &'static str,
    pub suffix: &'static str,
}

pub fn vo_entry(kind: f64, context: f64, human: bool) -> Option<VoEntry> {
    let offset = vo_offset(kind, context)?;
    let index=VO_BANK.iter().position(|(value,_,_)|*value==offset)?;
    let (_,_,suffix)=VO_BANK[index];
    Some(VoEntry {
        offset: if human { offset + 0x68 as f64 } else { offset },
        property: VO_PROPERTIES[index][usize::from(human)],
        suffix,
    })
}

/// The `SQUAD_LABELS` index shown on a human player's HUD for `(kind, context)`,
/// or `None` when that combination has no HUD entry.
pub fn hud_label(kind: f64, context: f64) -> Option<u32> {
    use command as k;
    if context == 0.0 {
        match kind {
            x if x == k::MOVE_OUT => Some(0),
            x if x == k::HOLD => Some(1),
            x if x == k::FOLLOW => Some(2),
            x if x == k::AT_EASE => Some(3),
            _ => None,
        }
    } else if context == 1.0 {
        match kind {
            x if x == k::BOARD => Some(4),
            x if x == k::UNBOARD => Some(5),
            _ => None,
        }
    } else {
        None
    }
}
