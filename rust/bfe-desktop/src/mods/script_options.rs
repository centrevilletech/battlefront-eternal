//! Static bytecode inspection of compiled Lua 5.0 mod option scripts.
//!
//! Reads `.lvl` (`ucfb` / `scr_`) archives strictly as data via `bfe-script`'s
//! validated chunk loader (never executing mod code) to discover:
//! - every `ScriptCB_IsFileExist("SIDE\\Skinchanger\\<Key>.txt")` flag check in
//!   `user_script_9.lvl` and the exact class properties its branch modifies;
//! - battle-option tags and default values declared in `load_save`.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use bfe_script::opcode::{Instruction, OpCode, LFIELDS_PER_FLUSH, MAXSTACK};
use bfe_script::{load_chunk, Constant, Proto, ScriptArchive};

/// Class properties that only alter visual appearance (models, textures,
/// cosmetic attachments, visual skeleton rigs, and buff aura particles) and
/// never change simulation rules, collision bounds, weapons, or flight.
pub const LOOK_ONLY_CLASS_PROPERTIES: &[&str] = &[
    "geometryname",
    "geometrylowres",
    "firstperson",
    "overridetexture",
    "overridetexture2",
    "geometryaddon",
    "addonattachjoint",
    "animatedaddon",
    "skeletonname",
    "skeletonlowres",
    "skeletonrootscale",
    "buffhealtheffect",
    "buffoffenseeffect",
    "buffdefenseeffect",
];

/// Whether `property` is in [`LOOK_ONLY_CLASS_PROPERTIES`] (ASCII case-insensitive).
pub fn is_look_only_property(property: &str) -> bool {
    let lower = property.trim().to_ascii_lowercase();
    LOOK_ONLY_CLASS_PROPERTIES.contains(&lower.as_str())
}

/// Information statically extracted from `user_script_9.lvl` for one skin flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkinScriptFlag {
    /// Original-case flag stem from `ScriptCB_IsFileExist("SIDE\\Skinchanger\\<key>.txt")`.
    pub key: String,
    /// True when the script runs this branch when the marker file is absent (`== 0`).
    pub checks_when_absent: bool,
    /// Distinct class property names set inside this flag's branch.
    pub properties: BTreeSet<String>,
    /// True only when the branch was understood unambiguously, modified at least
    /// one class property (never a flyer's `GeometryName`), made no gameplay calls,
    /// and every modified property is in [`LOOK_ONLY_CLASS_PROPERTIES`].
    pub look_only: bool,
    /// True when every call and property assignment in the branch was statically clear.
    pub branch_clear: bool,
}

/// One battle-option declaration parsed from a compiled `load_save` script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BattleScriptSetting {
    /// Setting tag string in `load_save` (for example `"aihero"`, `"awardEffects"`).
    pub tag: String,
    /// Default on/off state derived from `load_save`'s `default` and `buttonStrings`.
    pub default_on: bool,
}

#[derive(Debug, Clone, Default)]
enum RegVal {
    #[default]
    Unknown,
    Global(String),
    Str(String),
    Num(f32),
    Table(TableInfo),
    FileExistResult,
}

#[derive(Debug, Clone, Default)]
struct TableInfo {
    prop_names: Vec<String>,
    has_unknown_prop: bool,
    strings: Vec<String>,
    tag: Option<String>,
    default_num: Option<f32>,
    button_strings: Vec<String>,
}

#[derive(Debug, Clone)]
struct BranchEffects {
    properties: BTreeSet<String>,
    clear: bool,
    touches_flyer_geometry: bool,
}

impl Default for BranchEffects {
    fn default() -> Self {
        Self {
            properties: BTreeSet::new(),
            clear: true,
            touches_flyer_geometry: false,
        }
    }
}

impl BranchEffects {
    fn merge(&mut self, other: &BranchEffects) {
        self.properties.extend(other.properties.iter().cloned());
        self.clear &= other.clear;
        self.touches_flyer_geometry |= other.touches_flyer_geometry;
    }

    fn is_look_only(&self) -> bool {
        self.clear
            && !self.touches_flyer_geometry
            && !self.properties.is_empty()
            && self.properties.iter().all(|p| is_look_only_property(p))
    }
}

type PcRange = (usize, usize);

struct HelperDispatcher {
    proto: Rc<Proto>,
    /// Dispatch string argument -> `(branch_start_pc, branch_end_pc)`.
    branches: BTreeMap<String, PcRange>,
    /// When the entire dispatcher is a top-level `if/elseif` chain reaching
    /// `RETURN` without an unconditional `else`, holds any non-arg0 conditional
    /// branch bodies `(start_pc, end_pc)` that could still fire on an unmatched
    /// argument. `None` when the fallthrough path is unclear or has an `else`.
    unmatched_fallback_ranges: Option<Vec<PcRange>>,
}

/// Inspects a compiled `user_script_9.lvl` archive and returns every skinchanger
/// flag checked via `ScriptCB_IsFileExist("SIDE\\Skinchanger\\<key>.txt")`.
pub fn inspect_skinchanger_lvl(bytes: &[u8]) -> Result<BTreeMap<String, SkinScriptFlag>, String> {
    let archive = ScriptArchive::parse(bytes).map_err(|e| format!("Invalid script archive: {e}"))?;
    let mut found: BTreeMap<String, SkinScriptFlag> = BTreeMap::new();

    for script in archive.scripts() {
        let Ok(root) = load_chunk(script.body) else {
            continue;
        };
        let dispatchers = collect_helper_dispatchers(&root);
        let mut stack: Vec<Rc<Proto>> = vec![root];
        while let Some(proto) = stack.pop() {
            scan_proto_for_skin_flags(&proto, &dispatchers, &mut found);
            for child in proto.protos().iter().rev() {
                stack.push(Rc::clone(child));
            }
        }
    }

    Ok(found)
}

/// Inspects a compiled `interface_controller.lvl` or `ingame_controller.lvl` archive
/// for battle quick-settings declarations inside `load_save` (returning tag + default).
pub fn inspect_load_save_lvl(bytes: &[u8]) -> Result<Vec<BattleScriptSetting>, String> {
    let archive = ScriptArchive::parse(bytes).map_err(|e| format!("Invalid script archive: {e}"))?;
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    // Prefer a script named `load_save` when present, otherwise inspect all scripts.
    let has_named = archive
        .scripts()
        .iter()
        .any(|s| s.name.eq_ignore_ascii_case("load_save"));

    for script in archive.scripts() {
        if has_named && !script.name.eq_ignore_ascii_case("load_save") {
            continue;
        }
        let Ok(root) = load_chunk(script.body) else {
            continue;
        };
        let mut stack: Vec<Rc<Proto>> = vec![root];
        while let Some(proto) = stack.pop() {
            extract_quick_settings(&proto, &mut seen, &mut out);
            for child in proto.protos().iter().rev() {
                stack.push(Rc::clone(child));
            }
        }
    }

    Ok(out)
}

fn const_str(proto: &Proto, idx: usize) -> Option<String> {
    match proto.constants().get(idx)? {
        Constant::String(raw) => Some(decode_latin1(raw)),
        _ => None,
    }
}

fn const_num(proto: &Proto, idx: usize) -> Option<f32> {
    match proto.constants().get(idx)? {
        Constant::Number(n) => Some(*n),
        _ => None,
    }
}

fn decode_latin1(raw: &[u8]) -> String {
    let slice = raw.split(|b| *b == 0).next().unwrap_or(raw);
    slice.iter().map(|&b| b as char).collect()
}

fn rk_val(proto: &Proto, regs: &[RegVal], op: usize) -> RegVal {
    if op >= MAXSTACK {
        let kidx = op - MAXSTACK;
        match proto.constants().get(kidx) {
            Some(Constant::String(raw)) => RegVal::Str(decode_latin1(raw)),
            Some(Constant::Number(n)) => RegVal::Num(*n),
            _ => RegVal::Unknown,
        }
    } else {
        regs.get(op).cloned().unwrap_or(RegVal::Unknown)
    }
}

fn extract_skinchanger_flag_key(path: &str) -> Option<String> {
    let normalized = path.trim().replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    let marker = "side/skinchanger/";
    let pos = lower.find(marker)?;
    if pos > 0 && lower.as_bytes()[pos - 1] != b'/' {
        return None;
    }
    let rest = &normalized[pos + marker.len()..];
    if rest.contains('/') {
        return None;
    }
    let lower_rest = rest.to_ascii_lowercase();
    let stem_len = lower_rest.strip_suffix(".txt")?.len();
    let stem = rest[..stem_len].trim();
    if stem.is_empty() {
        return None;
    }
    Some(stem.to_string())
}

fn collect_helper_dispatchers(root: &Rc<Proto>) -> BTreeMap<String, HelperDispatcher> {
    let mut dispatchers = BTreeMap::new();
    let mut stack: Vec<Rc<Proto>> = vec![Rc::clone(root)];
    while let Some(proto) = stack.pop() {
        let code = proto.code();
        let mut closure_regs: Vec<Option<Rc<Proto>>> = vec![None; MAXSTACK];
        for ins in code {
            let Some(op) = ins.op() else {
                continue;
            };
            match op {
                OpCode::Closure => {
                    if ins.a() < MAXSTACK {
                        closure_regs[ins.a()] = proto.protos().get(ins.bx()).cloned();
                    }
                }
                OpCode::Move => {
                    if ins.a() < MAXSTACK {
                        closure_regs[ins.a()] = closure_regs.get(ins.b()).cloned().flatten();
                    }
                }
                OpCode::SetGlobal => {
                    if let (Some(target_proto), Some(name)) = (
                        closure_regs.get(ins.a()).cloned().flatten(),
                        const_str(&proto, ins.bx()),
                    ) {
                        if let Some(dispatcher) = index_string_arg_branches(target_proto) {
                            dispatchers.insert(name, dispatcher);
                        }
                    }
                }
                OpCode::Call
                | OpCode::TailCall
                | OpCode::LoadK
                | OpCode::LoadNil
                | OpCode::LoadBool
                | OpCode::GetGlobal
                | OpCode::GetUpval
                | OpCode::GetTable
                | OpCode::NewTable
                    if ins.a() < MAXSTACK =>
                {
                    closure_regs[ins.a()] = None;
                }
                _ => {}
            }
        }
        for child in proto.protos().iter().rev() {
            stack.push(Rc::clone(child));
        }
    }
    dispatchers
}

/// Indexes `if arg0 == "SomeName" then ... end` branches in a 1-arg dispatcher
/// function such as `ChangeSkin(skinName)`. Handles both inline `RK(x)` constants
/// (`k < 384`) and `LOADK` into a register (`k >= 384`). Also walks the top-level
/// `if/elseif` chain to determine whether an unmatched argument reaches `RETURN`
/// without an unconditional `else`, collecting any non-arg0 conditional branches
/// encountered along the chain so callers can verify they are look-only.
fn index_string_arg_branches(proto: Rc<Proto>) -> Option<HelperDispatcher> {
    let mut branches = BTreeMap::new();
    let mut chain_targets: BTreeMap<usize, usize> = BTreeMap::new();
    let code = proto.code();
    let mut regs = vec![RegVal::Unknown; MAXSTACK];
    for pc in 0..code.len() {
        let ins = code[pc];
        match ins.op() {
            Some(OpCode::LoadK) if ins.a() < MAXSTACK => {
                regs[ins.a()] = const_str(&proto, ins.bx())
                    .map(RegVal::Str)
                    .unwrap_or(RegVal::Unknown);
            }
            Some(OpCode::Move) if ins.a() < MAXSTACK => {
                regs[ins.a()] = regs.get(ins.b()).cloned().unwrap_or(RegVal::Unknown);
            }
            Some(OpCode::Eq) if ins.a() == 0 => {
                let arg_str = if ins.b() == 0 {
                    match rk_val(&proto, &regs, ins.c()) {
                        RegVal::Str(s) => Some(s),
                        _ => None,
                    }
                } else if ins.c() == 0 {
                    match rk_val(&proto, &regs, ins.b()) {
                        RegVal::Str(s) => Some(s),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(name) = arg_str {
                    if let Some(end_pc) = following_jmp_target(code, pc + 1) {
                        let start_pc = pc + 2;
                        if end_pc > start_pc && end_pc <= code.len() {
                            branches.entry(name).or_insert((start_pc, end_pc));
                            let entry_pc = if pc > 0
                                && code[pc - 1].op() == Some(OpCode::LoadK)
                                && (code[pc - 1].a() == ins.b() || code[pc - 1].a() == ins.c())
                            {
                                pc - 1
                            } else {
                                pc
                            };
                            chain_targets.insert(entry_pc, end_pc);
                        }
                    }
                }
            }
            Some(
                OpCode::Call
                | OpCode::TailCall
                | OpCode::LoadBool
                | OpCode::LoadNil
                | OpCode::GetGlobal
                | OpCode::GetUpval
                | OpCode::GetTable
                | OpCode::NewTable
                | OpCode::Closure
                | OpCode::SelfOp,
            ) if ins.a() < MAXSTACK => {
                regs[ins.a()] = RegVal::Unknown;
            }
            _ => {}
        }
    }

    if branches.is_empty() {
        return None;
    }

    // Walk the top-level dispatch chain from pc = 0 to check whether an unmatched
    // argument reaches `RETURN` without an unconditional `else`.
    let mut cursor = 0usize;
    let mut steps = 0usize;
    let mut fallback_ranges = Vec::new();
    let unmatched_fallback_ranges = loop {
        if steps > code.len() {
            break None;
        }
        steps += 1;
        if let Some(&next) = chain_targets.get(&cursor) {
            cursor = next;
            continue;
        }
        if let Some((body_start, next)) = match_global_eq_branch(code, cursor) {
            fallback_ranges.push((body_start, next));
            cursor = next;
            continue;
        }
        if code.get(cursor).and_then(|i| i.op()) == Some(OpCode::Return) {
            break Some(fallback_ranges);
        }
        break None;
    };

    Some(HelperDispatcher {
        proto,
        branches,
        unmatched_fallback_ranges,
    })
}

/// Matches a `GetGlobal [+ LoadK] + Eq + Jmp` conditional branch starting at `pc`,
/// returning `(body_start_pc, end_pc)`.
fn match_global_eq_branch(code: &[Instruction], pc: usize) -> Option<(usize, usize)> {
    let first = *code.get(pc)?;
    if first.op() != Some(OpCode::GetGlobal) {
        return None;
    }
    let reg = first.a();
    let (eq_pc, extra_reg) = match code.get(pc + 1).and_then(|i| i.op()) {
        Some(OpCode::Eq) => (pc + 1, None),
        Some(OpCode::LoadK) => {
            let load = code[pc + 1];
            if code.get(pc + 2).and_then(|i| i.op()) != Some(OpCode::Eq) {
                return None;
            }
            (pc + 2, Some(load.a()))
        }
        _ => return None,
    };
    let eq = code[eq_pc];
    if eq.a() != 0 {
        return None;
    }
    let uses_reg = eq.b() == reg || eq.c() == reg;
    if !uses_reg {
        return None;
    }
    if let Some(kreg) = extra_reg {
        if eq.b() != kreg && eq.c() != kreg {
            return None;
        }
    }
    let end_pc = following_jmp_target(code, eq_pc + 1)?;
    let body_start = eq_pc + 2;
    (end_pc > body_start && end_pc <= code.len()).then_some((body_start, end_pc))
}

fn following_jmp_target(code: &[Instruction], jmp_pc: usize) -> Option<usize> {
    let ins = *code.get(jmp_pc)?;
    if ins.op() != Some(OpCode::Jmp) {
        return None;
    }
    let next = i32::try_from(jmp_pc + 1).ok()?;
    let target = next.checked_add(ins.sbx())?;
    usize::try_from(target).ok().filter(|&t| t <= code.len())
}

fn scan_proto_for_skin_flags(
    proto: &Proto,
    dispatchers: &BTreeMap<String, HelperDispatcher>,
    found: &mut BTreeMap<String, SkinScriptFlag>,
) {
    let code = proto.code();
    let mut regs = vec![RegVal::Unknown; MAXSTACK];

    for pc in 0..code.len() {
        let ins = code[pc];
        let Some(op) = ins.op() else {
            continue;
        };
        match op {
            OpCode::GetGlobal => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = const_str(proto, ins.bx())
                        .map(RegVal::Global)
                        .unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::LoadK => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = if let Some(s) = const_str(proto, ins.bx()) {
                        RegVal::Str(s)
                    } else if let Some(n) = const_num(proto, ins.bx()) {
                        RegVal::Num(n)
                    } else {
                        RegVal::Unknown
                    };
                }
            }
            OpCode::Move => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = regs.get(ins.b()).cloned().unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::Call => {
                let a = ins.a();
                let is_fe = matches!(
                    regs.get(a),
                    Some(RegVal::Global(name)) if name == "ScriptCB_IsFileExist"
                );
                let arg = regs.get(a + 1).cloned();
                if a < MAXSTACK {
                    regs[a] = RegVal::Unknown;
                }
                if !is_fe {
                    continue;
                }
                let Some(RegVal::Str(path)) = arg else {
                    continue;
                };
                let Some(key) = extract_skinchanger_flag_key(&path) else {
                    continue;
                };
                if a < MAXSTACK {
                    regs[a] = RegVal::FileExistResult;
                }

                // Look ahead for the branch test (`EQ` + `JMP`) directly after the call.
                let mut checks_when_absent = false;
                let mut effects = BranchEffects {
                    properties: BTreeSet::new(),
                    clear: false,
                    touches_flyer_geometry: false,
                };
                for test_pc in (pc + 1)..code.len().min(pc + 4) {
                    let test_ins = code[test_pc];
                    if test_ins.op() != Some(OpCode::Eq) {
                        continue;
                    }
                    let cmp_num = if test_ins.b() == a {
                        match rk_val(proto, &regs, test_ins.c()) {
                            RegVal::Num(n) => Some(n),
                            _ => None,
                        }
                    } else if test_ins.c() == a {
                        match rk_val(proto, &regs, test_ins.b()) {
                            RegVal::Num(n) => Some(n),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let Some(num) = cmp_num else {
                        continue;
                    };
                    let Some(end_pc) = following_jmp_target(code, test_pc + 1) else {
                        continue;
                    };
                    let start_pc = test_pc + 2;
                    let eq_zero = num == 0.0;
                    let eq_one = num == 1.0;
                    if !eq_zero && !eq_one {
                        continue;
                    }
                    // `EQ A=0` skips the JMP when equal, so `== 0` enters the branch when absent.
                    // `EQ A=1` skips the JMP when not equal, so `~= 1` enters the branch when absent.
                    checks_when_absent = if test_ins.a() == 0 { eq_zero } else { eq_one };
                    if end_pc > start_pc {
                        let mut visited = BTreeSet::new();
                        effects = analyze_branch_range(
                            proto,
                            start_pc,
                            end_pc,
                            dispatchers,
                            &mut visited,
                        );
                    }
                    break;
                }

                let lower = key.to_ascii_lowercase();
                let look_only = effects.is_look_only();
                found
                    .entry(lower)
                    .and_modify(|existing| {
                        existing.properties.extend(effects.properties.iter().cloned());
                        existing.branch_clear &= effects.clear;
                        existing.look_only = existing.look_only && look_only;
                    })
                    .or_insert(SkinScriptFlag {
                        key,
                        checks_when_absent,
                        properties: effects.properties,
                        look_only,
                        branch_clear: effects.clear,
                    });
            }
            OpCode::LoadBool
            | OpCode::LoadNil
            | OpCode::GetUpval
            | OpCode::GetTable
            | OpCode::NewTable
            | OpCode::Closure
            | OpCode::SelfOp
                if ins.a() < MAXSTACK =>
            {
                regs[ins.a()] = RegVal::Unknown;
            }
            _ => {}
        }
    }
}

fn analyze_branch_range(
    proto: &Proto,
    start_pc: usize,
    end_pc: usize,
    dispatchers: &BTreeMap<String, HelperDispatcher>,
    visited: &mut BTreeSet<(String, String)>,
) -> BranchEffects {
    let mut effects = BranchEffects::default();
    let code = proto.code();
    let limit = end_pc.min(code.len());
    let mut regs = vec![RegVal::Unknown; MAXSTACK];

    for &ins in &code[start_pc..limit] {
        let Some(op) = ins.op() else {
            effects.clear = false;
            continue;
        };
        match op {
            OpCode::GetGlobal => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = const_str(proto, ins.bx())
                        .map(RegVal::Global)
                        .unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::LoadK => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = if let Some(s) = const_str(proto, ins.bx()) {
                        RegVal::Str(s)
                    } else if let Some(n) = const_num(proto, ins.bx()) {
                        RegVal::Num(n)
                    } else {
                        RegVal::Unknown
                    };
                }
            }
            OpCode::Move => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = regs.get(ins.b()).cloned().unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::NewTable => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = RegVal::Table(TableInfo::default());
                }
            }
            OpCode::SetTable => {
                let key = rk_val(proto, &regs, ins.b());
                let val = rk_val(proto, &regs, ins.c());
                if let Some(RegVal::Table(tbl)) = regs.get_mut(ins.a()) {
                    if let RegVal::Str(k) = key {
                        if k.eq_ignore_ascii_case("name") {
                            if let RegVal::Str(prop) = val {
                                tbl.prop_names.push(prop);
                            } else {
                                tbl.has_unknown_prop = true;
                            }
                        }
                    }
                }
            }
            OpCode::SetList | OpCode::SetListO => {
                let a = ins.a();
                let count = if op == OpCode::SetList {
                    (ins.bx() % LFIELDS_PER_FLUSH) + 1
                } else {
                    // Flush consecutive populated registers after `a`.
                    let mut n = 0usize;
                    while a + 1 + n < MAXSTACK {
                        if matches!(regs[a + 1 + n], RegVal::Unknown) {
                            break;
                        }
                        n += 1;
                    }
                    n
                };
                let mut gathered_props = Vec::new();
                let mut gathered_unknown = false;
                let mut gathered_strings = Vec::new();
                for offset in 1..=count {
                    let Some(slot) = regs.get(a + offset) else {
                        break;
                    };
                    match slot {
                        RegVal::Str(s) => gathered_strings.push(s.clone()),
                        RegVal::Table(sub) => {
                            gathered_props.extend(sub.prop_names.iter().cloned());
                            gathered_unknown |= sub.has_unknown_prop;
                            gathered_strings.extend(sub.strings.iter().cloned());
                        }
                        _ => {}
                    }
                }
                if let Some(RegVal::Table(tbl)) = regs.get_mut(a) {
                    tbl.prop_names.extend(gathered_props);
                    tbl.has_unknown_prop |= gathered_unknown;
                    tbl.strings.extend(gathered_strings);
                }
            }
            OpCode::Call | OpCode::TailCall => {
                let a = ins.a();
                let callee = regs.get(a).cloned().unwrap_or(RegVal::Unknown);
                match callee {
                    RegVal::Global(name) if name == "SetClassProperty" => {
                        let cls = regs.get(a + 1).cloned();
                        let prop = regs.get(a + 2).cloned();
                        if let Some(RegVal::Str(p)) = prop {
                            if p.eq_ignore_ascii_case("geometryname")
                                && matches!(cls, Some(RegVal::Str(ref c)) if c.to_ascii_lowercase().contains("_fly_"))
                            {
                                effects.touches_flyer_geometry = true;
                            }
                            effects.properties.insert(p);
                        } else {
                            effects.clear = false;
                        }
                    }
                    RegVal::Global(name) if name == "uf_changeClassProperties" => {
                        let classes_arg = regs.get(a + 1).cloned();
                        let props_arg = regs.get(a + 2).cloned();
                        if let Some(RegVal::Table(tbl)) = props_arg {
                            if tbl.has_unknown_prop || tbl.prop_names.is_empty() {
                                effects.clear = false;
                            } else {
                                let has_flyer = matches!(
                                    classes_arg,
                                    Some(RegVal::Table(ref ctbl))
                                        if ctbl.strings.iter().any(|c| c.to_ascii_lowercase().contains("_fly_"))
                                );
                                for p in tbl.prop_names {
                                    if has_flyer && p.eq_ignore_ascii_case("geometryname") {
                                        effects.touches_flyer_geometry = true;
                                    }
                                    effects.properties.insert(p);
                                }
                            }
                        } else {
                            effects.clear = false;
                        }
                    }
                    RegVal::Global(name) if dispatchers.contains_key(&name) => {
                        let arg = regs.get(a + 1).cloned();
                        if let (Some(disp), Some(RegVal::Str(arg_key))) =
                            (dispatchers.get(&name), arg)
                        {
                            if let Some(&(sub_start, sub_end)) = disp.branches.get(&arg_key) {
                                let visit_key = (name.clone(), arg_key);
                                if visited.insert(visit_key) {
                                    let sub_effects = analyze_branch_range(
                                        &disp.proto,
                                        sub_start,
                                        sub_end,
                                        dispatchers,
                                        visited,
                                    );
                                    effects.merge(&sub_effects);
                                }
                            } else if let Some(ref fallback_ranges) = disp.unmatched_fallback_ranges
                            {
                                // Unmatched arg falls through the `if/elseif` chain to `RETURN`.
                                // Propagate any gameplay hazard from non-arg0 guards along the
                                // chain without crediting their look-only properties to this flag.
                                for &(fb_start, fb_end) in fallback_ranges {
                                    let visit_key = (
                                        name.clone(),
                                        format!("__fallback_{fb_start}_{fb_end}"),
                                    );
                                    if visited.insert(visit_key) {
                                        let sub_effects = analyze_branch_range(
                                            &disp.proto,
                                            fb_start,
                                            fb_end,
                                            dispatchers,
                                            visited,
                                        );
                                        effects.clear &= sub_effects.clear;
                                        effects.touches_flyer_geometry |=
                                            sub_effects.touches_flyer_geometry;
                                        for p in sub_effects.properties {
                                            if !is_look_only_property(&p) {
                                                effects.properties.insert(p);
                                            }
                                        }
                                    }
                                }
                            } else {
                                effects.clear = false;
                            }
                        } else {
                            effects.clear = false;
                        }
                    }
                    RegVal::Global(name)
                        if matches!(
                            name.as_str(),
                            "uf_isKnownClass"
                                | "IsCampaign"
                                | "print"
                                | "ScriptCB_IsFileExist"
                        ) => {}
                    _ => {
                        effects.clear = false;
                    }
                }
                if a < MAXSTACK {
                    regs[a] = RegVal::Unknown;
                }
            }
            OpCode::SetGlobal => {
                // Modifying global state from a flag branch is not guaranteed look-only.
                effects.clear = false;
            }
            OpCode::LoadBool
            | OpCode::LoadNil
            | OpCode::GetUpval
            | OpCode::GetTable
            | OpCode::Closure
            | OpCode::SelfOp
                if ins.a() < MAXSTACK =>
            {
                regs[ins.a()] = RegVal::Unknown;
            }
            _ => {}
        }
    }

    effects
}

fn flush_quick_setting(
    tbl: &TableInfo,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<BattleScriptSetting>,
) {
    let (Some(tag), Some(num)) = (&tbl.tag, tbl.default_num) else {
        return;
    };
    if tag.is_empty() || !seen.insert(tag.clone()) {
        return;
    }
    let idx = if (num - 1.0).abs() < 0.01 {
        0usize
    } else if (num - 2.0).abs() < 0.01 {
        1usize
    } else {
        return;
    };
    let default_on = if let Some(label) = tbl.button_strings.get(idx) {
        let leaf = label
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(label)
            .to_ascii_lowercase();
        match leaf.as_str() {
            "on" | "yes" => true,
            "off" | "no" => false,
            _ => idx == 1,
        }
    } else {
        idx == 1
    };
    out.push(BattleScriptSetting {
        tag: tag.clone(),
        default_on,
    });
}

fn extract_quick_settings(
    proto: &Proto,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<BattleScriptSetting>,
) {
    let has_tag = proto
        .constants()
        .iter()
        .any(|c| matches!(c, Constant::String(raw) if decode_latin1(raw) == "tag"));
    let has_default = proto
        .constants()
        .iter()
        .any(|c| matches!(c, Constant::String(raw) if decode_latin1(raw) == "default"));
    if !has_tag || !has_default {
        return;
    }

    let mut regs = vec![RegVal::Unknown; MAXSTACK];
    for ins in proto.code() {
        let Some(op) = ins.op() else {
            continue;
        };
        match op {
            OpCode::GetGlobal => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = const_str(proto, ins.bx())
                        .map(RegVal::Global)
                        .unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::LoadK => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = if let Some(s) = const_str(proto, ins.bx()) {
                        RegVal::Str(s)
                    } else if let Some(n) = const_num(proto, ins.bx()) {
                        RegVal::Num(n)
                    } else {
                        RegVal::Unknown
                    };
                }
            }
            OpCode::Move => {
                if ins.a() < MAXSTACK {
                    regs[ins.a()] = regs.get(ins.b()).cloned().unwrap_or(RegVal::Unknown);
                }
            }
            OpCode::NewTable => {
                if ins.a() < MAXSTACK {
                    if let RegVal::Table(prev) = &regs[ins.a()] {
                        flush_quick_setting(prev, seen, out);
                    }
                    regs[ins.a()] = RegVal::Table(TableInfo::default());
                }
            }
            OpCode::Call => {
                let a = ins.a();
                let propagated = match (regs.get(a), regs.get(a + 1)) {
                    (Some(RegVal::Global(name)), Some(RegVal::Str(arg)))
                        if name == "ScriptCB_getlocalizestr" || name == "ScriptCB_ununicode" =>
                    {
                        RegVal::Str(arg.clone())
                    }
                    _ => RegVal::Unknown,
                };
                if a < MAXSTACK {
                    regs[a] = propagated;
                }
            }
            OpCode::SetTable => {
                let key = rk_val(proto, &regs, ins.b());
                let val = rk_val(proto, &regs, ins.c());
                if let Some(RegVal::Table(tbl)) = regs.get_mut(ins.a()) {
                    if let RegVal::Str(k) = key {
                        match k.as_str() {
                            "tag" => {
                                if let RegVal::Str(t) = val {
                                    tbl.tag = Some(t);
                                }
                            }
                            "default" => {
                                if let RegVal::Num(n) = val {
                                    tbl.default_num = Some(n);
                                }
                            }
                            "buttonStrings" => {
                                if let RegVal::Table(sub) = val {
                                    tbl.button_strings = sub.strings;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            OpCode::SetList | OpCode::SetListO => {
                let a = ins.a();
                let count = if op == OpCode::SetList {
                    (ins.bx() % LFIELDS_PER_FLUSH) + 1
                } else {
                    let mut n = 0usize;
                    while a + 1 + n < MAXSTACK {
                        if matches!(regs[a + 1 + n], RegVal::Unknown) {
                            break;
                        }
                        n += 1;
                    }
                    n
                };
                let mut strings = Vec::new();
                for offset in 1..=count {
                    let Some(slot) = regs.get(a + offset) else {
                        break;
                    };
                    match slot {
                        RegVal::Str(s) => strings.push(s.clone()),
                        RegVal::Table(sub) => flush_quick_setting(sub, seen, out),
                        _ => {}
                    }
                }
                if let Some(RegVal::Table(tbl)) = regs.get_mut(a) {
                    tbl.strings.extend(strings);
                }
            }
            OpCode::LoadBool
            | OpCode::LoadNil
            | OpCode::GetUpval
            | OpCode::GetTable
            | OpCode::Closure
            | OpCode::SelfOp
                if ins.a() < MAXSTACK =>
            {
                regs[ins.a()] = RegVal::Unknown;
            }
            _ => {}
        }
    }
    for reg in &regs {
        if let RegVal::Table(tbl) = reg {
            flush_quick_setting(tbl, seen, out);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use bfe_script::chunk::{LUA_SIGNATURE, LUA_VERSION_BYTE, TEST_NUMBER};
    use bfe_script::opcode::{
        OpCode, MAXARG_SBX, MAXSTACK, POS_A, POS_B, POS_BX, POS_C, SIZE_A, SIZE_B, SIZE_C, SIZE_OP,
    };

    pub(crate) enum ConstSpec {
        Num(f32),
        Str(String),
    }

    pub(crate) struct ProtoSpec {
        pub(crate) num_params: u8,
        pub(crate) max_stack: u8,
        pub(crate) constants: Vec<ConstSpec>,
        pub(crate) protos: Vec<ProtoSpec>,
        pub(crate) code: Vec<u32>,
    }

    impl ProtoSpec {
        pub(crate) fn new(num_params: u8, max_stack: u8) -> Self {
            Self {
                num_params,
                max_stack,
                constants: Vec::new(),
                protos: Vec::new(),
                code: Vec::new(),
            }
        }

        pub(crate) fn k_str(&mut self, s: &str) -> usize {
            if let Some(pos) = self.constants.iter().position(|c| matches!(c, ConstSpec::Str(v) if v == s)) {
                return pos;
            }
            let idx = self.constants.len();
            self.constants.push(ConstSpec::Str(s.to_string()));
            idx
        }

        pub(crate) fn k_num(&mut self, n: f32) -> usize {
            if let Some(pos) = self.constants.iter().position(|c| matches!(c, ConstSpec::Num(v) if *v == n)) {
                return pos;
            }
            let idx = self.constants.len();
            self.constants.push(ConstSpec::Num(n));
            idx
        }
    }

    pub(crate) fn ins_abc(op: OpCode, a: usize, b: usize, c: usize) -> u32 {
        (op as u32) | ((c as u32) << POS_C) | ((b as u32) << POS_B) | ((a as u32) << POS_A)
    }

    pub(crate) fn ins_abx(op: OpCode, a: usize, bx: usize) -> u32 {
        (op as u32) | ((bx as u32) << POS_BX) | ((a as u32) << POS_A)
    }

    pub(crate) fn ins_asbx(op: OpCode, a: usize, sbx: i32) -> u32 {
        let bx = (sbx + MAXARG_SBX) as u32;
        (op as u32) | (bx << POS_BX) | ((a as u32) << POS_A)
    }

    pub(crate) fn rk_k(kidx: usize) -> usize {
        MAXSTACK + kidx
    }

    fn encode_proto(spec: &ProtoSpec, out: &mut Vec<u8>) {
        // Empty source string (size_t = 0)
        out.extend_from_slice(&0u32.to_le_bytes());
        // line_defined = 0
        out.extend_from_slice(&0i32.to_le_bytes());
        // nups, num_params, is_vararg, max_stack
        out.push(0);
        out.push(spec.num_params);
        out.push(0);
        out.push(spec.max_stack);
        // line_info, local_vars, upvalue_names: all empty
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());
        // constants
        out.extend_from_slice(&(spec.constants.len() as i32).to_le_bytes());
        for c in &spec.constants {
            match c {
                ConstSpec::Num(n) => {
                    out.push(3);
                    out.extend_from_slice(&n.to_le_bytes());
                }
                ConstSpec::Str(s) => {
                    out.push(4);
                    let bytes = s.as_bytes();
                    out.extend_from_slice(&((bytes.len() + 1) as u32).to_le_bytes());
                    out.extend_from_slice(bytes);
                    out.push(0);
                }
            }
        }
        // child protos
        out.extend_from_slice(&(spec.protos.len() as i32).to_le_bytes());
        for child in &spec.protos {
            encode_proto(child, out);
        }
        // instructions
        out.extend_from_slice(&(spec.code.len() as i32).to_le_bytes());
        for &word in &spec.code {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }

    pub(crate) fn encode_lua50_chunk(root: &ProtoSpec) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&LUA_SIGNATURE);
        out.push(LUA_VERSION_BYTE);
        out.push(1); // little-endian
        out.push(4); // sizeof(int)
        out.push(4); // sizeof(size_t)
        out.push(4); // sizeof(Instruction)
        out.push(SIZE_OP);
        out.push(SIZE_A);
        out.push(SIZE_B);
        out.push(SIZE_C);
        out.push(4); // sizeof(lua_Number = f32)
        out.extend_from_slice(&TEST_NUMBER.to_le_bytes());
        encode_proto(root, &mut out);
        out
    }

    fn ucfb_chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len() + 3);
        out.extend_from_slice(tag);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out
    }

    pub(crate) fn encode_script_lvl(scripts: &[(&str, &ProtoSpec)]) -> Vec<u8> {
        let mut inner = Vec::new();
        for (name, spec) in scripts {
            let mut scr = Vec::new();
            let mut name_bytes = name.as_bytes().to_vec();
            name_bytes.push(0);
            scr.extend_from_slice(&ucfb_chunk(b"NAME", &name_bytes));
            scr.extend_from_slice(&ucfb_chunk(b"INFO", &[1u8]));
            let mut body = encode_lua50_chunk(spec);
            body.push(0); // trailing NUL matching retail scr_ BODY chunks
            scr.extend_from_slice(&ucfb_chunk(b"BODY", &body));
            inner.extend_from_slice(&ucfb_chunk(b"scr_", &scr));
        }
        ucfb_chunk(b"ucfb", &inner)
    }

    /// Emits `if ScriptCB_IsFileExist("SIDE\\Skinchanger\\<flag>.txt") == <cmp_val> then <body_ops> end`.
    pub(crate) fn emit_flag_branch(
        p: &mut ProtoSpec,
        flag_key: &str,
        cmp_val: f32,
        emit_body: impl FnOnce(&mut ProtoSpec),
    ) {
        let k_fe = p.k_str("ScriptCB_IsFileExist");
        let k_path = p.k_str(&format!("SIDE\\Skinchanger\\{flag_key}.txt"));
        let k_cmp = p.k_num(cmp_val);
        p.code.push(ins_abx(OpCode::GetGlobal, 0, k_fe));
        p.code.push(ins_abx(OpCode::LoadK, 1, k_path));
        p.code.push(ins_abc(OpCode::Call, 0, 2, 2));
        p.code.push(ins_abc(OpCode::Eq, 0, 0, rk_k(k_cmp)));
        let jmp_idx = p.code.len();
        p.code.push(0); // patched below
        emit_body(p);
        let sbx = (p.code.len() - jmp_idx - 1) as i32;
        p.code[jmp_idx] = ins_asbx(OpCode::Jmp, 0, sbx);
    }

    /// Emits `SetClassProperty(cls, prop, val)` using registers 0..=3.
    pub(crate) fn emit_set_class_prop(p: &mut ProtoSpec, cls: &str, prop: &str, val: &str) {
        let k_fn = p.k_str("SetClassProperty");
        let k_cls = p.k_str(cls);
        let k_prop = p.k_str(prop);
        let k_val = p.k_str(val);
        p.code.push(ins_abx(OpCode::GetGlobal, 0, k_fn));
        p.code.push(ins_abx(OpCode::LoadK, 1, k_cls));
        p.code.push(ins_abx(OpCode::LoadK, 2, k_prop));
        p.code.push(ins_abx(OpCode::LoadK, 3, k_val));
        p.code.push(ins_abc(OpCode::Call, 0, 4, 1));
    }

    /// Emits a `load_save` quick-settings function returning `(tag, default_num)` entries.
    pub(crate) fn build_load_save_lvl(entries: &[(&str, f32)]) -> Vec<u8> {
        let mut child = ProtoSpec::new(0, 16);
        let k_tag = child.k_str("tag");
        let k_default = child.k_str("default");
        let k_btns = child.k_str("buttonStrings");
        let k_off = child.k_str("common.off");
        let k_on = child.k_str("common.on");
        child.code.push(ins_abc(OpCode::NewTable, 0, entries.len(), 0));
        for &(tag, def_val) in entries {
            let k_tval = child.k_str(tag);
            let k_dval = child.k_num(def_val);
            child.code.push(ins_abc(OpCode::NewTable, 1, 0, 3));
            child.code.push(ins_abc(OpCode::SetTable, 1, rk_k(k_tag), rk_k(k_tval)));
            child.code.push(ins_abc(OpCode::NewTable, 2, 2, 0));
            child.code.push(ins_abx(OpCode::LoadK, 3, k_off));
            child.code.push(ins_abx(OpCode::LoadK, 4, k_on));
            child.code.push(ins_abx(OpCode::SetList, 2, 1));
            child.code.push(ins_abc(OpCode::SetTable, 1, rk_k(k_btns), 2));
            child.code.push(ins_abc(OpCode::SetTable, 1, rk_k(k_default), rk_k(k_dval)));
        }
        child.code.push(ins_abc(OpCode::Return, 0, 2, 0));
        child.code.push(ins_abc(OpCode::Return, 0, 1, 0));

        let mut root = ProtoSpec::new(0, 4);
        root.protos.push(child);
        let k_name = root.k_str("getDefaultQuickSettings");
        root.code.push(ins_abx(OpCode::Closure, 0, 0));
        root.code.push(ins_abx(OpCode::SetGlobal, 0, k_name));
        root.code.push(ins_abc(OpCode::Return, 0, 1, 0));
        encode_script_lvl(&[("load_save", &root)])
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    #[test]
    fn inspects_skinchanger_branches_classifying_look_only_vs_server_choice() {
        let mut root = ProtoSpec::new(0, 16);
        emit_flag_branch(&mut root, "NewLookHero", 1.0, |p| {
            emit_set_class_prop(p, "rep_hero_sample", "GeometryName", "sample_mdl");
            emit_set_class_prop(p, "rep_hero_sample", "GeometryLowRes", "sample_low");
        });
        emit_flag_branch(&mut root, "NewScaleHero", 1.0, |p| {
            emit_set_class_prop(p, "all_hero_sample", "GeometryName", "sample_mdl");
            emit_set_class_prop(p, "all_hero_sample", "CollisionRootScale", "0.95");
        });
        emit_flag_branch(&mut root, "FlyerSwap", 1.0, |p| {
            emit_set_class_prop(p, "rep_fly_sample", "GeometryName", "sample_ship");
        });
        emit_flag_branch(&mut root, "OpaqueFlag", 1.0, |p| {
            let k_fn = p.k_str("SetAIVehicleNotifyRadius");
            let k_val = p.k_num(30.0);
            p.code.push(ins_abx(OpCode::GetGlobal, 0, k_fn));
            p.code.push(ins_abx(OpCode::LoadK, 1, k_val));
            p.code.push(ins_abc(OpCode::Call, 0, 2, 1));
        });
        root.code.push(ins_abc(OpCode::Return, 0, 1, 0));

        let lvl = encode_script_lvl(&[("user_script_9", &root)]);
        let flags = inspect_skinchanger_lvl(&lvl).unwrap();

        let look = flags.get("newlookhero").unwrap();
        assert!(look.look_only);
        assert!(look.branch_clear);
        assert!(look.properties.contains("GeometryName"));
        assert!(look.properties.contains("GeometryLowRes"));

        let scaled = flags.get("newscalehero").unwrap();
        assert!(!scaled.look_only);
        assert!(scaled.properties.contains("CollisionRootScale"));

        let flyer = flags.get("flyerswap").unwrap();
        assert!(!flyer.look_only);

        let opaque = flags.get("opaqueflag").unwrap();
        assert!(!opaque.look_only);
        assert!(!opaque.branch_clear);
    }

    #[test]
    fn inspects_load_save_quick_setting_defaults() {
        let lvl = build_load_save_lvl(&[
            ("aihero", 1.0),
            ("heroVO", 2.0),
            ("awardEffects", 2.0),
            ("awardWeapons", 1.0),
            ("saveSpOptions", 1.0),
        ]);
        let settings = inspect_load_save_lvl(&lvl).unwrap();
        assert_eq!(
            settings,
            vec![
                BattleScriptSetting { tag: "aihero".into(), default_on: false },
                BattleScriptSetting { tag: "heroVO".into(), default_on: true },
                BattleScriptSetting { tag: "awardEffects".into(), default_on: true },
                BattleScriptSetting { tag: "awardWeapons".into(), default_on: false },
                BattleScriptSetting { tag: "saveSpOptions".into(), default_on: false },
            ]
        );
    }

    #[test]
    fn helper_dispatcher_checks_matched_and_unmatched_fallthrough() {
        // Helper dispatcher `ApplyVariant(name)`:
        //   if name == "LookOnly" then SetClassProperty(..., "GeometryName", ...)
        //   elseif GlobalGuard == "ExtraLook" then SetClassProperty(..., "GeometryLowRes", ...)
        //   elseif name == "Scaled" then SetClassProperty(..., "CollisionRootScale", "0.95")
        //   end
        let mut helper = ProtoSpec::new(1, 16);
        let k_look = helper.k_str("LookOnly");
        helper.code.push(ins_abc(OpCode::Eq, 0, 0, rk_k(k_look)));
        let j1 = helper.code.len();
        helper.code.push(0);
        emit_set_class_prop(&mut helper, "rep_inf_sample", "GeometryName", "look_mdl");
        let after1 = helper.code.len();
        helper.code[j1] = ins_asbx(OpCode::Jmp, 0, (after1 - j1 - 1) as i32);

        let k_guard_global = helper.k_str("GlobalGuard");
        let k_guard_val = helper.k_str("ExtraLook");
        helper.code.push(ins_abx(OpCode::GetGlobal, 1, k_guard_global));
        helper.code.push(ins_abc(OpCode::Eq, 0, 1, rk_k(k_guard_val)));
        let j2 = helper.code.len();
        helper.code.push(0);
        emit_set_class_prop(&mut helper, "rep_inf_sample", "GeometryLowRes", "look_low");
        let after2 = helper.code.len();
        helper.code[j2] = ins_asbx(OpCode::Jmp, 0, (after2 - j2 - 1) as i32);

        let k_scaled = helper.k_str("Scaled");
        helper.code.push(ins_abc(OpCode::Eq, 0, 0, rk_k(k_scaled)));
        let j3 = helper.code.len();
        helper.code.push(0);
        emit_set_class_prop(&mut helper, "all_inf_sample", "CollisionRootScale", "0.95");
        let after3 = helper.code.len();
        helper.code[j3] = ins_asbx(OpCode::Jmp, 0, (after3 - j3 - 1) as i32);
        helper.code.push(ins_abc(OpCode::Return, 0, 1, 0));

        let mut root = ProtoSpec::new(0, 16);
        root.protos.push(helper);
        let k_helper = root.k_str("ApplyVariant");
        root.code.push(ins_abx(OpCode::Closure, 0, 0));
        root.code.push(ins_abx(OpCode::SetGlobal, 0, k_helper));

        let emit_call_helper = |p: &mut ProtoSpec, arg: &str| {
            let kf = p.k_str("ApplyVariant");
            let ka = p.k_str(arg);
            p.code.push(ins_abx(OpCode::GetGlobal, 0, kf));
            p.code.push(ins_abx(OpCode::LoadK, 1, ka));
            p.code.push(ins_abc(OpCode::Call, 0, 2, 1));
        };

        emit_flag_branch(&mut root, "MatchedLook", 1.0, |p| {
            emit_call_helper(p, "LookOnly");
        });
        emit_flag_branch(&mut root, "MatchedScaled", 1.0, |p| {
            emit_call_helper(p, "Scaled");
        });
        emit_flag_branch(&mut root, "UnmatchedWithOwnLook", 1.0, |p| {
            emit_call_helper(p, "NoSuchKey");
            emit_set_class_prop(p, "rep_inf_sample", "OverrideTexture", "tex_blue");
        });
        emit_flag_branch(&mut root, "UnmatchedOnly", 1.0, |p| {
            emit_call_helper(p, "NoSuchKey");
        });
        root.code.push(ins_abc(OpCode::Return, 0, 1, 0));

        let lvl = encode_script_lvl(&[("user_script_9", &root)]);
        let flags = inspect_skinchanger_lvl(&lvl).unwrap();

        assert!(flags.get("matchedlook").unwrap().look_only);
        assert!(!flags.get("matchedscaled").unwrap().look_only);
        assert!(flags.get("unmatchedwithownlook").unwrap().look_only);
        // Unmatched helper call with no own properties remains conservative ServerChoice.
        assert!(!flags.get("unmatchedonly").unwrap().look_only);
    }
}
