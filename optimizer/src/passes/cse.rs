use std::{collections::HashMap, hash::Hash};

use itertools::Itertools;
use serde_json::json;

use crate::{
    domain::{self, Binding, Identifier, ScalarOp, SsaBlock, SsaCallable, SsaUnit},
    map::{BitMap, BlockId, InstrId, VarId, ViewMap},
    passes::common::*,
    SirPass, SsaForm,
};

pub struct CsePass;

impl SirPass for CsePass {
    type In = SsaForm;

    type Out = SsaForm;

    fn perform(input: SsaUnit) -> SsaUnit {
        SsaUnit {
            callables: input
                .callables
                .into_iter()
                .map(|callable| match callable {
                    SsaCallable::Function {
                        blocks,
                        entry,
                        name,
                        params,
                        result,
                    } => {
                        let ssa_blocks = perform_cse(blocks, &params, &entry);
                        SsaCallable::Function {
                            blocks: ssa_blocks,
                            entry,
                            name,
                            params,
                            result,
                        }
                    }
                    SsaCallable::Routine {
                        blocks,
                        entry,
                        name,
                        params,
                    } => {
                        let ssa_blocks = perform_cse(blocks, &params, &entry);
                        SsaCallable::Routine {
                            blocks: ssa_blocks,
                            entry,
                            name,
                            params,
                        }
                    }
                })
                .collect(),
            exports: input.exports,
            form: input.form,
            format: input.format,
            frames: input.frames,
            layouts: input.layouts,
            profile: input.profile,
            version: input.version,
        }
    }
}

fn perform_cse(ssa_blocks: Vec<SsaBlock>, params: &[Binding], entry: &Identifier) -> Vec<SsaBlock> {
    let ssa = SsaData::new(ssa_blocks, params, entry);
    let entry = ssa.cfg.by_name[entry];
    let dom = DomTree::new(&ssa.cfg, entry);

    fn visit(
        block: BlockId,
        value_table: &mut UndoHashMap<OpKey, Operand>,
        replaced_vars: &mut ViewMap<VarId, Option<Operand>>,
        removed_instrs: &mut BitMap<InstrId>,
        dom: &DomTree,
        ssa: &SsaData,
    ) {
        value_table.save();

        for instr_key in ssa.block_instrs[block].iter().copied() {
            match &ssa.instrs[instr_key] {
                Instr::Dynamic(_) => {}
                Instr::Scalar(scalar) => match scalar.op {
                    ScalarOp::Div | ScalarOp::Rem => {}
                    ScalarOp::Copy => {
                        replaced_vars[scalar.res] = Some(scalar.args[0].clone());
                        removed_instrs.insert(instr_key);
                    }
                    _ => {
                        let op_key = OpKey {
                            op: scalar.op,
                            args: scalar
                                .args
                                .iter()
                                .map(|op| match op {
                                    Operand::Var(var_id) => replaced_vars[*var_id]
                                        .as_ref()
                                        .cloned()
                                        .unwrap_or_else(|| op.clone()),
                                    _ => op.clone(),
                                })
                                .collect(),
                        };
                        if let Some(prev) = value_table.get(&op_key) {
                            replaced_vars[scalar.res] = Some(prev.clone());
                            removed_instrs.insert(instr_key);
                        } else {
                            value_table.insert(op_key, Operand::Var(scalar.res));
                        }
                    }
                },
            }
        }
        for child in dom.children[block].iter() {
            visit(child, value_table, replaced_vars, removed_instrs, dom, ssa);
        }
        value_table.rollback();
    }

    let mut value_table = UndoHashMap::new();
    let mut replaced_vars = ssa.var_defs.view_map(|_, _| None);
    let mut removed_instrs = ssa.instr_defs.bitmap_zeros();
    visit(
        entry,
        &mut value_table,
        &mut replaced_vars,
        &mut removed_instrs,
        &dom,
        &ssa,
    );

    ssa.cfg
        .blocks
        .iter()
        .map(|(blk_key, def)| {
            let resolve_operand = |op: &Operand| match op {
                Operand::Var(var_key) => {
                    let mut replace_key = *var_key;
                    while let Some(replacement) = &replaced_vars[replace_key] {
                        match replacement {
                            Operand::Var(var_key) => {
                                replace_key = *var_key;
                            }
                            Operand::I64(int) => {
                                return domain::Operand::I64(
                                    domain::Integer::try_from(format!("{}", *int)).unwrap(),
                                );
                            }
                            Operand::Bool(b) => {
                                return domain::Operand::Bool(*b);
                            }
                        }
                    }
                    domain::Operand::Var(ssa.var_defs[replace_key].bind.name.clone())
                }
                Operand::I64(int) => {
                    domain::Operand::I64(domain::Integer::try_from(format!("{}", *int)).unwrap())
                }
                Operand::Bool(b) => domain::Operand::Bool(*b),
            };

            let mut instructions = Vec::new();
            for phi_key in ssa.block_phis[blk_key].iter().copied() {
                let phi = &ssa.phis[phi_key];
                let ssa_instr = domain::SsaInstruction::Phi(domain::Phi {
                    incoming: phi
                        .values
                        .iter()
                        .sorted_by(|a, b| Ord::cmp(a.0, b.0))
                        .map(|(blk_key, op)| domain::PhiIncomingItem {
                            pred: ssa.cfg.blocks[*blk_key].name.clone(),
                            value: resolve_operand(op),
                        })
                        .collect(),
                    op: json!("phi"),
                    results: [ssa.var_defs[phi.res].bind.clone()],
                });
                instructions.push(ssa_instr);
            }
            for instr_key in ssa.block_instrs[blk_key].iter().copied() {
                if removed_instrs.contains(instr_key) {
                    continue;
                }
                let instr = &ssa.instrs[instr_key];
                let ssa_instr = match instr {
                    Instr::Scalar(scalar) => domain::Instruction::Scalar(domain::Scalar {
                        args: scalar.args.iter().map(resolve_operand).collect(),
                        op: scalar.op,
                        results: [ssa.var_defs[scalar.res].bind.clone()],
                    }),
                    Instr::Dynamic(dynamic) => {
                        let args = dynamic.args.iter().map(resolve_operand).collect();
                        match ssa.instr_defs[instr_key].1.clone() {
                            domain::Instruction::Call(call) => {
                                domain::Instruction::Call(domain::Call {
                                    args,
                                    callee: call.callee,
                                    op: call.op,
                                    results: [ssa.var_defs[dynamic.res[0]].bind.clone()],
                                })
                            }
                            domain::Instruction::Run(run) => {
                                domain::Instruction::Run(domain::Run {
                                    args,
                                    op: run.op,
                                    results: [ssa.var_defs[dynamic.res[0]].bind.clone()],
                                    target: run.target,
                                })
                            }
                            domain::Instruction::Runtime(runtime) => {
                                domain::Instruction::Runtime(domain::Runtime {
                                    args,
                                    attributes: runtime.attributes,
                                    name: runtime.name,
                                    op: runtime.op,
                                    results: dynamic
                                        .res
                                        .iter()
                                        .map(|var_key| ssa.var_defs[*var_key].bind.clone())
                                        .collect(),
                                })
                            }
                            _ => unreachable!(),
                        }
                    }
                };
                instructions.push(domain::SsaInstruction::Instruction(ssa_instr));
            }

            let terminator = match &ssa.block_terminators[blk_key] {
                Terminator::Jump(jump) => domain::Jump {
                    op: json!("jump"),
                    target: ssa.cfg.blocks[jump.to].name.clone(),
                }
                .into(),
                Terminator::Branch(branch) => {
                    let fact = resolve_operand(&branch.condition);
                    match &fact {
                        domain::Operand::Bool(b) => {
                            let target = if *b { branch.then } else { branch.else_ };
                            domain::Jump {
                                op: json!("jump"),
                                target: ssa.cfg.blocks[target].name.clone(),
                            }
                            .into()
                        }
                        _ => domain::Branch {
                            args: [fact],
                            else_: ssa.cfg.blocks[branch.else_].name.clone(),
                            op: json!("branch"),
                            then: ssa.cfg.blocks[branch.then].name.clone(),
                        }
                        .into(),
                    }
                }
                Terminator::Exit(exit) => match exit.orig.clone() {
                    domain::Exit::Return(return_) => domain::Exit::Return(domain::Return {
                        args: [resolve_operand(&exit.args[0])],
                        op: return_.op,
                    }),
                    domain::Exit::Tail(tail) => domain::Exit::Tail(domain::Tail {
                        args: exit.args.iter().map(resolve_operand).collect(),
                        op: tail.op,
                        target: tail.target,
                    }),
                    domain::Exit::TailEntry(tail_entry) => {
                        domain::Exit::TailEntry(domain::TailEntry {
                            args: exit.args.iter().map(resolve_operand).collect(),
                            op: tail_entry.op,
                            signature: tail_entry.signature,
                        })
                    }
                    domain::Exit::Resume(resume) => domain::Exit::Resume(domain::Resume {
                        args: [resolve_operand(&exit.args[0])],
                        op: resume.op,
                    }),
                    domain::Exit::Fail(fail) => domain::Exit::Fail(domain::Fail {
                        error: fail.error,
                        op: fail.op,
                    }),
                }
                .into(),
            };
            SsaBlock {
                instructions,
                name: def.name.clone(),
                terminator,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct OpKey {
    op: ScalarOp,
    args: Vec<Operand>,
}

struct UndoHashMap<K: Eq + Hash + Clone, V> {
    inner: HashMap<K, V>,
    journal: Vec<Vec<K>>,
}
impl<K: Eq + Hash + Clone, V> UndoHashMap<K, V> {
    fn new() -> Self {
        Self {
            inner: HashMap::new(),
            journal: Vec::new(),
        }
    }
    fn get(&self, key: &K) -> Option<&V> {
        self.inner.get(key)
    }
    fn insert(&mut self, key: K, value: V) {
        self.journal.last_mut().unwrap().push(key.clone());
        self.inner.insert(key, value);
    }
    fn save(&mut self) {
        self.journal.push(Vec::new());
    }
    fn rollback(&mut self) {
        for key in self.journal.last().unwrap() {
            self.inner.remove(key);
        }
        self.journal.pop();
    }
}
