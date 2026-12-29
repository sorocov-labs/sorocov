//! Adds coverage counters to a Soroban contract.
//!
//! wasmi, the engine Soroban runs contracts in, has no per-instruction
//! hook, so coverage can't be read from the outside. Instead every basic
//! block sets a bit in a mutable `i32` global, and a `__sorocov_flush`
//! function reports the bits as a contract event with the topics
//! `("sorocov", module_id)`. The bits leave the contract without touching
//! its linear memory: the flush builds a `Vec` with the `vec_new` and
//! `vec_push_back` host functions and hands it to `contract_event`.
//!
//! The flush runs when an exported function returns and just before an
//! `unreachable` or a `fail_with_error` call, so panics and contract
//! errors still report what ran. Soroban test snapshots keep events from
//! failed calls (marked `failed_call`), which is where `sorocov report`
//! reads them.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context as _, Result, bail};
use sha2::{Digest, Sha256};
use walrus::{
    ConstExpr, ExportItem, FunctionBuilder, FunctionId, FunctionKind, GlobalId, ImportKind,
    InstrSeqBuilder, Module, ModuleConfig, ValType,
    ir::{self, BinaryOp, Instr, InstrLocId, InstrSeqId, UnaryOp, Value},
};

use crate::{
    dwarf::LineTable,
    map::{CoverageMap, FlushMode, MAP_VERSION, Probe},
};

/// Event topic that marks a sorocov counter event.
pub const TOPIC: &str = "sorocov";

/// Name (and export name) of the function that reports the counters.
pub const FLUSH: &str = "__sorocov_flush";

/// Host functions sorocov calls, as `(module, name)` from soroban-env's
/// `env.json`. These names are part of the protocol and don't change.
const VEC_NEW: (&str, &str) = ("v", "_");
const VEC_PUSH_BACK: (&str, &str) = ("v", "6");
const CONTRACT_EVENT: (&str, &str) = ("x", "1");
const FAIL_WITH_ERROR: (&str, &str) = ("x", "5");

/// Val tags from soroban-env-common's `Tag` enum.
const TAG_U32: u64 = 4;
const TAG_SYMBOL_SMALL: u64 = 14;

pub struct Options {
    pub flush: FlushMode,
}

pub struct Instrumented {
    pub wasm: Vec<u8>,
    pub map: CoverageMap,
}

pub fn instrument(original: &[u8], opts: &Options) -> Result<Instrumented> {
    let lines = LineTable::new(original)?;
    if !lines.has_lines() {
        bail!(
            "the WASM file has no DWARF line tables; build it with `debug = \"line-tables-only\"` \
             and `strip = \"none\"` (see docs/build-profile.md)"
        );
    }
    let sha = Sha256::digest(original);
    let module_id = u32::from_be_bytes([sha[0], sha[1], sha[2], sha[3]]);

    let mut config = ModuleConfig::new();
    config
        .generate_dwarf(false)
        .generate_producers_section(false);
    let mut module = config.parse(original).context("parsing the WASM module")?;
    if module.exports.iter().any(|e| e.name == FLUSH) {
        bail!("this WASM file is already instrumented");
    }
    strip_debug_sections(&mut module);

    let imports = HostImports::find_or_add(&mut module)?;
    let originals: Vec<FunctionId> = module.funcs.iter_local().map(|(id, _)| id).collect();

    // Probe every basic block of the contract's own functions.
    let mut probes = ProbeSet::default();
    let mut words: Vec<GlobalId> = Vec::new();
    let mut pending: Vec<(FunctionId, InstrSeqId, Vec<PlannedProbe>)> = Vec::new();
    for &fid in &originals {
        let name = function_name(&module, fid);
        let func_index = probes.function(&name);
        let FunctionKind::Local(func) = &module.funcs.get(fid).kind else {
            continue;
        };
        let mut planned = Vec::new();
        plan_seq(
            func,
            func.entry_block(),
            func_index,
            &mut probes,
            &mut planned,
        );
        pending.push((fid, func.entry_block(), planned));
    }
    let probe_count = probes.probes.len();
    for i in 0..probe_count.div_ceil(32).max(1) {
        let word =
            module
                .globals
                .add_local(ValType::I32, true, false, ConstExpr::Value(Value::I32(0)));
        // Shows up in `wasm-tools print`, which helps when debugging.
        module.globals.get_mut(word).name = Some(format!("__sorocov_word_{i}"));
        words.push(word);
    }

    let flush = build_flush(&mut module, &imports, &words, module_id);
    for (fid, _, planned) in pending {
        let FunctionKind::Local(func) = &mut module.funcs.get_mut(fid).kind else {
            continue;
        };
        for p in planned {
            insert_probe(func, &p, &words);
        }
        insert_flushes(func, func.entry_block(), flush, &imports, opts.flush);
    }
    wrap_exports(&mut module, flush, &originals);
    module.exports.add(FLUSH, flush);

    // Turn instruction offsets into source lines.
    let mut files: BTreeMap<String, u32> = BTreeMap::new();
    let mut file_list = Vec::new();
    let mut map_probes = Vec::with_capacity(probe_count);
    for p in &probes.probes {
        let mut lines_hit: Vec<(u32, u32)> = Vec::new();
        for &off in &p.offsets {
            if let Some((file, line)) = lines.lookup(off) {
                let idx = *files.entry(file.to_string()).or_insert_with(|| {
                    file_list.push(file.to_string());
                    (file_list.len() - 1) as u32
                });
                if line != 0 && !lines_hit.contains(&(idx, line)) {
                    lines_hit.push((idx, line));
                }
            }
        }
        lines_hit.sort_unstable();
        map_probes.push(Probe {
            function: p.function,
            lines: lines_hit,
        });
    }

    let wasm = module.emit_wasm();
    validate_output(&wasm)?;
    Ok(Instrumented {
        wasm,
        map: CoverageMap {
            sorocov: MAP_VERSION,
            module_id,
            wasm_sha256: hex::encode(sha),
            words: words.len() as u32,
            flush: opts.flush,
            files: file_list,
            functions: probes.functions,
            probes: map_probes,
        },
    })
}

/// Checks the instrumented module with wasmparser, so a sorocov bug shows
/// up here rather than as an obscure host error in a test. Soroban checks
/// which WASM features a contract uses when it is uploaded.
fn validate_output(wasm: &[u8]) -> Result<()> {
    wasmparser::Validator::new()
        .validate_all(wasm)
        .map(|_| ())
        .map_err(|e| {
            anyhow::anyhow!(
                "sorocov produced an invalid module ({e}); please open an issue and attach the contract"
            )
        })
}

fn strip_debug_sections(module: &mut Module) {
    let names: Vec<String> = module
        .customs
        .iter()
        .map(|(_, c)| c.name().to_string())
        .filter(|n| n.starts_with(".debug_"))
        .collect();
    for n in names {
        module.customs.remove_raw(&n);
    }
}

fn function_name(module: &Module, fid: FunctionId) -> String {
    match &module.funcs.get(fid).name {
        Some(raw) => readable_name(raw),
        None => format!("func{}", fid.index()),
    }
}

/// Demangles a Rust symbol without its hash suffix. Names that aren't
/// mangled come back unchanged.
fn readable_name(raw: &str) -> String {
    format!("{:#}", rustc_demangle::demangle(raw))
}

struct HostImports {
    vec_new: FunctionId,
    vec_push_back: FunctionId,
    contract_event: FunctionId,
    fail_with_error: Option<FunctionId>,
    all: Vec<FunctionId>,
}

impl HostImports {
    fn find_or_add(module: &mut Module) -> Result<Self> {
        let existing: HashMap<(String, String), FunctionId> = module
            .imports
            .iter()
            .filter_map(|i| match i.kind {
                ImportKind::Function(f) => Some(((i.module.clone(), i.name.clone()), f)),
                _ => None,
            })
            .collect();
        let all = existing.values().copied().collect();
        let get = |m: &mut Module,
                   (mo, na): (&str, &str),
                   params: &[ValType]|
         -> Result<FunctionId> {
            if let Some(&f) = existing.get(&(mo.to_string(), na.to_string())) {
                let ty = m.types.get(m.funcs.get(f).ty());
                if ty.params() != params || ty.results() != [ValType::I64] {
                    bail!(
                        "the module imports host function `{mo}.{na}` as {}, but Soroban's is {}; \
                         is this a Soroban contract?",
                        signature(ty.params(), ty.results()),
                        signature(params, &[ValType::I64])
                    );
                }
                return Ok(f);
            }
            let ty = m.types.add(params, &[ValType::I64]);
            Ok(m.add_import_func(mo, na, ty).0)
        };
        let vec_new = get(module, VEC_NEW, &[])?;
        let vec_push_back = get(module, VEC_PUSH_BACK, &[ValType::I64, ValType::I64])?;
        let contract_event = get(module, CONTRACT_EVENT, &[ValType::I64, ValType::I64])?;
        let fail_with_error = existing
            .get(&(FAIL_WITH_ERROR.0.into(), FAIL_WITH_ERROR.1.into()))
            .copied();
        Ok(Self {
            vec_new,
            vec_push_back,
            contract_event,
            fail_with_error,
            all,
        })
    }
}

/// `(i64, i64) -> i64`, for error messages.
fn signature(params: &[ValType], results: &[ValType]) -> String {
    let list = |ts: &[ValType]| {
        ts.iter()
            .map(|t| format!("{t:?}").to_lowercase())
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("({}) -> ({})", list(params), list(results))
}

#[derive(Default)]
struct ProbeSet {
    functions: Vec<String>,
    probes: Vec<RawProbe>,
}

struct RawProbe {
    function: u32,
    offsets: Vec<u32>,
}

impl ProbeSet {
    fn function(&mut self, name: &str) -> u32 {
        self.functions.push(name.to_string());
        (self.functions.len() - 1) as u32
    }
    fn new_probe(&mut self, function: u32) -> usize {
        self.probes.push(RawProbe {
            function,
            offsets: Vec::new(),
        });
        self.probes.len() - 1
    }
}

/// Where a probe goes: before instruction `index` of sequence `seq`.
struct PlannedProbe {
    seq: InstrSeqId,
    index: usize,
    probe: usize,
}

/// Plans a probe at the start of `seq` and after every instruction that
/// ends a basic block, recording which original instructions each probe
/// covers. Nested sequences are planned recursively.
fn plan_seq(
    func: &walrus::LocalFunction,
    seq: InstrSeqId,
    function: u32,
    probes: &mut ProbeSet,
    planned: &mut Vec<PlannedProbe>,
) {
    let instrs = &func.block(seq).instrs;
    let mut current = probes.new_probe(function);
    planned.push(PlannedProbe {
        seq,
        index: 0,
        probe: current,
    });
    let mut split = false;
    for (index, (instr, loc)) in instrs.iter().enumerate() {
        if split {
            current = probes.new_probe(function);
            planned.push(PlannedProbe {
                seq,
                index,
                probe: current,
            });
            split = false;
        }
        if !loc.is_default() {
            probes.probes[current].offsets.push(loc.data());
        }
        match instr {
            Instr::Block(b) => {
                plan_seq(func, b.seq, function, probes, planned);
                split = true;
            }
            Instr::Loop(l) => {
                plan_seq(func, l.seq, function, probes, planned);
                split = true;
            }
            Instr::IfElse(ie) => {
                plan_seq(func, ie.consequent, function, probes, planned);
                plan_seq(func, ie.alternative, function, probes, planned);
                split = true;
            }
            Instr::BrIf(_) | Instr::Call(_) | Instr::CallIndirect(_) => split = true,
            _ => {}
        }
    }
}

/// Inserts `word |= bit` before the planned instruction. Probes are
/// inserted from the end of each sequence backwards so earlier indexes
/// stay valid; `insert_probe` is called in plan order, which is forward,
/// so it recomputes the index from the instructions already inserted.
fn insert_probe(func: &mut walrus::LocalFunction, p: &PlannedProbe, words: &[GlobalId]) {
    let global = words[p.probe / 32];
    let bit = 1i32.wrapping_shl((p.probe % 32) as u32);
    let instrs = &mut func.block_mut(p.seq).instrs;
    // Count probes already inserted before this index in this sequence:
    // each is 4 instructions with a default location.
    let mut real = 0;
    let mut at = 0;
    while at < instrs.len() && real < p.index {
        if !is_probe_instr(&instrs[at]) {
            real += 1;
        }
        at += 1;
    }
    while at < instrs.len() && is_probe_instr(&instrs[at]) {
        at += 1;
    }
    let probe = [
        Instr::GlobalGet(ir::GlobalGet { global }),
        Instr::Const(ir::Const {
            value: Value::I32(bit),
        }),
        Instr::Binop(ir::Binop {
            op: BinaryOp::I32Or,
        }),
        Instr::GlobalSet(ir::GlobalSet { global }),
    ];
    for (k, i) in probe.into_iter().enumerate() {
        instrs.insert(at + k, (i, InstrLocId::new(PROBE_LOC)));
    }
}

/// Location used to tag instructions sorocov inserted.
const PROBE_LOC: u32 = 0xffff_fffe;

fn is_probe_instr((_, loc): &(Instr, InstrLocId)) -> bool {
    !loc.is_default() && loc.data() == PROBE_LOC
}

/// Calls the flush function before traps and contract errors (and, in
/// `calls` mode, before every host function call).
fn insert_flushes(
    func: &mut walrus::LocalFunction,
    seq: InstrSeqId,
    flush: FunctionId,
    imports: &HostImports,
    mode: FlushMode,
) {
    let mut children = Vec::new();
    let instrs = &mut func.block_mut(seq).instrs;
    let mut i = 0;
    while i < instrs.len() {
        let needs_flush = match &instrs[i].0 {
            Instr::Unreachable(_) => true,
            Instr::Call(c) if Some(c.func) == imports.fail_with_error => true,
            Instr::Call(c) if mode == FlushMode::Calls && imports.all.contains(&c.func) => true,
            Instr::Block(b) => {
                children.push(b.seq);
                false
            }
            Instr::Loop(l) => {
                children.push(l.seq);
                false
            }
            Instr::IfElse(ie) => {
                children.push(ie.consequent);
                children.push(ie.alternative);
                false
            }
            _ => false,
        };
        if needs_flush {
            instrs.insert(
                i,
                (
                    Instr::Call(ir::Call { func: flush }),
                    InstrLocId::new(PROBE_LOC),
                ),
            );
            i += 1;
        }
        i += 1;
    }
    for c in children {
        insert_flushes(func, c, flush, imports, mode);
    }
}

/// Small-symbol encoding of `s` as a Soroban `Val`.
fn symbol_val(s: &str) -> u64 {
    let mut body = 0u64;
    for b in s.bytes() {
        let code = match b {
            b'_' => 1,
            b'0'..=b'9' => 2 + (b - b'0'),
            b'A'..=b'Z' => 12 + (b - b'A'),
            b'a'..=b'z' => 38 + (b - b'a'),
            _ => unreachable!("topic symbols are [_0-9A-Za-z]"),
        } as u64;
        body = (body << 6) | code;
    }
    (body << 8) | TAG_SYMBOL_SMALL
}

fn u32_val(v: u32) -> u64 {
    ((v as u64) << 32) | TAG_U32
}

/// Builds `__sorocov_flush`: if any counter bit is set, emit
/// `contract_event(["sorocov", module_id], [word0, word1, ...])` with each
/// word as a `U32Val`, then clear the words.
fn build_flush(
    module: &mut Module,
    imports: &HostImports,
    words: &[GlobalId],
    module_id: u32,
) -> FunctionId {
    let mut b = FunctionBuilder::new(&mut module.types, &[], &[]);
    b.name(FLUSH.into());
    let topics = module.locals.add(ValType::I64);
    let data = module.locals.add(ValType::I64);
    {
        let mut body = b.func_body();
        // Return early when nothing ran since the last flush.
        body.global_get(words[0]);
        for &w in &words[1..] {
            body.global_get(w).binop(BinaryOp::I32Or);
        }
        body.unop(UnaryOp::I32Eqz);
        body.if_else(
            None,
            |t: &mut InstrSeqBuilder| {
                t.return_();
            },
            |_| {},
        );

        body.call(imports.vec_new).local_set(topics);
        body.local_get(topics)
            .i64_const(symbol_val(TOPIC) as i64)
            .call(imports.vec_push_back)
            .local_set(topics);
        body.local_get(topics)
            .i64_const(u32_val(module_id) as i64)
            .call(imports.vec_push_back)
            .local_set(topics);
        body.call(imports.vec_new).local_set(data);
        for &w in words {
            body.local_get(data)
                .global_get(w)
                .unop(UnaryOp::I64ExtendUI32)
                .i64_const(32)
                .binop(BinaryOp::I64Shl)
                .i64_const(TAG_U32 as i64)
                .binop(BinaryOp::I64Or)
                .call(imports.vec_push_back)
                .local_set(data);
            body.i32_const(0).global_set(w);
        }
        body.local_get(topics)
            .local_get(data)
            .call(imports.contract_event)
            .drop();
    }
    b.finish(vec![], &mut module.funcs)
}

/// Points each exported contract function at a wrapper that calls the
/// original and then flushes.
fn wrap_exports(module: &mut Module, flush: FunctionId, originals: &[FunctionId]) {
    let targets: Vec<(walrus::ExportId, String, FunctionId)> = module
        .exports
        .iter()
        .filter_map(|e| match e.item {
            ExportItem::Function(f) if originals.contains(&f) => Some((e.id(), e.name.clone(), f)),
            _ => None,
        })
        .collect();
    let mut wrappers: HashMap<FunctionId, FunctionId> = HashMap::new();
    for (eid, export, f) in targets {
        let wrapper = *wrappers.entry(f).or_insert_with(|| {
            let ty = module.types.get(module.funcs.get(f).ty()).clone();
            let params: Vec<_> = ty.params().iter().map(|&t| module.locals.add(t)).collect();
            let results: Vec<_> = ty.results().iter().map(|&t| module.locals.add(t)).collect();
            let mut b = FunctionBuilder::new(&mut module.types, ty.params(), ty.results());
            // Several exports can share a function; the first one names it.
            b.name(format!("__sorocov_wrap_{export}"));
            {
                let mut body = b.func_body();
                for &p in &params {
                    body.local_get(p);
                }
                body.call(f);
                for &r in results.iter().rev() {
                    body.local_set(r);
                }
                body.call(flush);
                for &r in &results {
                    body.local_get(r);
                }
            }
            b.finish(params, &mut module.funcs)
        });
        module.exports.get_mut(eid).item = ExportItem::Function(wrapper);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_matches_soroban_small_symbol_encoding() {
        // "a" is code 38: body 38, shifted past the 8 tag bits.
        assert_eq!(symbol_val("a"), (38 << 8) | 14);
        assert_eq!(symbol_val("_0"), ((1 << 6 | 2) << 8) | 14);
    }

    #[test]
    fn refuses_a_host_import_with_the_wrong_type() {
        let mut m = Module::default();
        let ty = m.types.add(&[ValType::I32], &[ValType::I32]);
        m.add_import_func("x", "1", ty);
        let err = HostImports::find_or_add(&mut m)
            .err()
            .expect("a mistyped import must be refused");
        let msg = err.to_string();
        assert!(msg.contains("`x.1`"), "{msg}");
        assert!(msg.contains("(i32) -> (i32)"), "{msg}");
    }

    #[test]
    fn reuses_a_host_import_with_the_right_type() {
        let mut m = Module::default();
        let ty = m.types.add(&[ValType::I64, ValType::I64], &[ValType::I64]);
        let (f, _) = m.add_import_func("x", "1", ty);
        let imports = HostImports::find_or_add(&mut m).unwrap();
        assert_eq!(imports.contract_event, f);
    }

    #[test]
    fn validation_accepts_a_valid_module() {
        let mut m = Module::default();
        let mut b = FunctionBuilder::new(&mut m.types, &[], &[]);
        b.func_body().i32_const(1).drop();
        let f = b.finish(vec![], &mut m.funcs);
        m.exports.add("f", f);
        assert!(validate_output(&m.emit_wasm()).is_ok());
    }

    #[test]
    fn validation_rejects_a_broken_module() {
        // A code section with one body and no function section.
        let broken = [0, 97, 115, 109, 1, 0, 0, 0, 10, 4, 1, 2, 0, 11];
        let err = validate_output(&broken).unwrap_err().to_string();
        assert!(err.contains("invalid module"), "{err}");
    }

    #[test]
    fn demangles_rust_symbols_without_the_hash() {
        assert_eq!(
            readable_name("_ZN7counter7Counter9increment17h0123456789abcdefE"),
            "counter::Counter::increment"
        );
        assert_eq!(readable_name("increment"), "increment");
    }

    #[test]
    fn u32_val_puts_the_value_in_the_major_bits() {
        assert_eq!(u32_val(7), (7 << 32) | 4);
    }
}
