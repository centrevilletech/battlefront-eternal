//! Orient a mission's map picture before the deployment and battle views share it.
//! The angle may be set in ScriptPostLoad, after a joining client's setup has
//! finished. Read only a direct literal request in a verified entry script.
//! No second script execution and no change to the battle's rules.

use bfe_script::{
    opcode::{Instruction, OpCode},
    Constant,
};

impl super::FlightChart {
    /// Reverse the pixel order once, preserving each RGBA tuple. All views
    /// share this picture and the same world-space marker coordinates.
    pub(crate) fn orient(&self, rgba: &mut [u8]) {
        if self.half_turn {
            rgba.as_chunks_mut::<4>().0.reverse();
        }
    }
}

pub(super) fn turned(content: &bfe_content_native::BattleContent) -> Option<bool> {
    use sha2::{Digest, Sha256};
    let battle = &content.content.battle;
    let name = battle.swbf2.as_ref()?.map_admission.mission_name.as_deref()?;
    let mission = battle.map_data.get("missions")?.get(name)?;
    let script = mission.get("scripts")?.as_array()?.first()?;
    let hash = script.get("sha256")?.as_str()?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let path = content.textures.path(&format!("scripts/{hash}.luac")).ok()?;
    let bytes = bfe_content::files::read_file(&path, 8 << 20).ok()?;
    if format!("{:x}", Sha256::digest(&bytes)) != hash {
        return None;
    }
    let entry = bfe_script::load_chunk(&bytes).ok()?;
    for &[function, assign] in entry.code().array_windows() {
        if function.op() != Some(OpCode::Closure)
            || assign.op() != Some(OpCode::SetGlobal)
            || function.a() != assign.a()
        {
            continue;
        }
        let Constant::String(key) = entry.constants().get(assign.bx())? else { continue };
        if matches!(key.as_ref(), b"ScriptInit" | b"ScriptPostLoad") {
            let setup = entry.protos().get(function.bx())?;
            if half_turn(setup.code(), setup.constants()) {
                return Some(true);
            }
        }
    }
    Some(false)
}

// Only the single-argument form requests a half turn of the artwork
// relative to the posts. Leave computed and conditional requests alone.
fn half_turn(code: &[Instruction], constants: &[Constant]) -> bool {
    for &[get, angle, call] in code.array_windows() {
        match get.op() {
            Some(OpCode::Jmp | OpCode::Return | OpCode::ForLoop | OpCode::TForLoop | OpCode::TForPrep) => break,
            Some(OpCode::LoadBool) if get.c() != 0 => break,
            Some(OpCode::GetGlobal) => {}
            _ => continue,
        }
        if matches!(constants.get(get.bx()), Some(Constant::String(key)) if key.as_ref() == b"SetMapNorthAngle") {
            return angle.op() == Some(OpCode::LoadK) && angle.a() == get.a() + 1
                && matches!(constants.get(angle.bx()), Some(Constant::Number(180.)))
                && call.op() == Some(OpCode::Call) && call.a() == get.a() && call.b() == 2;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_script::opcode::{POS_A, POS_B, POS_BX, POS_C};

    #[test]
    fn chart_turn_reverses_both_axes_and_keeps_channels_together() {
        let mut chart = super::super::FlightChart {
            symbols: Default::default(), path: String::new(), center: [0.; 2], half: [1.; 2], half_turn: false,
        };
        let mut pixels: [u8; 16] = std::array::from_fn(|i| i as u8);
        let original = pixels;
        chart.orient(&mut pixels);
        assert_eq!(pixels, original);
        chart.half_turn = true;
        chart.orient(&mut pixels);
        assert_eq!(pixels, [12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3]);
    }

    #[test]
    fn chart_turn_requires_the_direct_single_argument_request() {
        let load = |op: OpCode, a: u32, k: u32| Instruction(op as u32 | (a << POS_A) | (k << POS_BX));
        let call = |args: u32| Instruction(OpCode::Call as u32 | ((args + 1) << POS_B) | (1 << POS_C));
        let north = load(OpCode::GetGlobal, 0, 0);
        let degrees = load(OpCode::LoadK, 1, 1);
        let flag = load(OpCode::LoadK, 2, 2);
        let constants = [Constant::String("SetMapNorthAngle".as_bytes().into()), Constant::Number(180.), Constant::Number(1.)];
        assert!(half_turn(&[north, degrees, call(1)], &constants));
        assert!(!half_turn(&[north, degrees, flag, call(2)], &constants));
        assert!(!half_turn(&[north, load(OpCode::LoadK, 1, 2), call(1)], &constants));
        assert!(!half_turn(&[north, degrees, call(2)], &constants));
        assert!(!half_turn(&[north, degrees], &constants));
        assert!(!half_turn(&[load(OpCode::Jmp, 0, 0), north, degrees, call(1)], &constants));
    }
}
