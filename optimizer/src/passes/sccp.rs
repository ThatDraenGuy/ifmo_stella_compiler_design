use std::{
    collections::HashMap,
    iter::{empty, once},
};

use itertools::Itertools;
use serde_json::json;

use crate::{
    domain::{self, Identifier, ScalarOp, SsaBlock, SsaCallable, SsaUnit},
    map::{BitMap, BlockId, EdgeId, InstrId, PhiId, VarId, VecMap, WorkQueue},
    passes::common::*,
    SirPass, SsaForm,
};

pub struct SccpPass;

impl SirPass for SccpPass {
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
                        let ssa_blocks = perform_sccp(blocks, &entry, &params);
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
                        let ssa_blocks = perform_sccp(blocks, &entry, &params);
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

fn perform_sccp(
    ssa_blocks: Vec<SsaBlock>,
    entry: &Identifier,
    params: &[domain::Binding],
) -> Vec<SsaBlock> {
    let ssa = SsaData::new(ssa_blocks, params, entry);

    let mut var_facts = ssa.var_defs.view_map(|_, var_def| match &var_def.src {
        VarSource::Param => Fact::Any,
        _ => Fact::Unknown,
    });

    let mut edges_by_blocks = HashMap::new();
    let mut edges: VecMap<EdgeId, _> = VecMap::new();
    let entry_edge = edges.insert(Edge {
        from: None,
        to: ssa.cfg.by_name[entry],
    });
    edges_by_blocks.insert(
        Edge {
            from: None,
            to: ssa.cfg.by_name[entry],
        },
        entry_edge,
    );
    for (key, terminator) in ssa.block_terminators.iter() {
        let mut insert_edge = |edge: Edge| {
            let key = edges.insert(edge.clone());
            edges_by_blocks.insert(edge, key);
        };
        match terminator {
            Terminator::Jump(jump) => {
                insert_edge(Edge {
                    from: Some(key),
                    to: jump.to,
                });
            }
            Terminator::Branch(branch) => {
                insert_edge(Edge {
                    from: Some(key),
                    to: branch.then,
                });
                insert_edge(Edge {
                    from: Some(key),
                    to: branch.else_,
                });
            }
            Terminator::Exit(_exit) => {}
        };
    }

    let mut edge_work = edges.work_queue(once(entry_edge));
    let mut var_work = ssa.var_defs.work_queue(empty());
    let mut alive_edges = edges.bitmap_zeros();
    let mut alive_blocks = ssa.cfg.blocks.bitmap_zeros();
    loop {
        let mut recalculate = |recalc_key: RecalcKey,
                               var_work: &mut WorkQueue<VarId>,
                               edge_work: &mut WorkQueue<EdgeId>,
                               alive_edges: &BitMap<EdgeId>| {
            let fact_from_operand = |op: &Operand| match op {
                Operand::Var(var_key) => var_facts[*var_key].clone(),
                Operand::I64(int) => Fact::I64(*int),
                Operand::Bool(b) => Fact::Bool(*b),
            };
            let fact_from_scalar = |op: &ScalarOp, args: &[Operand]| {
                if args
                    .iter()
                    .any(|arg| matches!(fact_from_operand(arg), Fact::Any))
                {
                    return Fact::Any;
                }
                if args
                    .iter()
                    .any(|arg| matches!(fact_from_operand(arg), Fact::Unknown))
                {
                    return Fact::Unknown;
                }
                match op {
                    ScalarOp::Copy => fact_from_operand(&args[0]),
                    ScalarOp::Add => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_int(a.wrapping_add(b))
                    }
                    ScalarOp::Sub => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_int(a.wrapping_sub(b))
                    }
                    ScalarOp::Mul => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_int(a.wrapping_mul(b))
                    }
                    ScalarOp::Div => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        if b == 0 {
                            Fact::Any
                        } else {
                            Fact::wrap_int(a.wrapping_div(b))
                        }
                    }
                    ScalarOp::Rem => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        if b == 0 {
                            Fact::Any
                        } else {
                            Fact::wrap_int(a.wrapping_rem(b))
                        }
                    }
                    ScalarOp::Lt => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_bool(a < b)
                    }
                    ScalarOp::Le => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_bool(a <= b)
                    }
                    ScalarOp::Gt => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_bool(a > b)
                    }
                    ScalarOp::Ge => {
                        let a = fact_from_operand(&args[0]).unwrap_int();
                        let b = fact_from_operand(&args[1]).unwrap_int();
                        Fact::wrap_bool(a >= b)
                    }
                    ScalarOp::Not => {
                        let a = fact_from_operand(&args[0]).unwrap_bool();
                        Fact::wrap_bool(!a)
                    }
                    ScalarOp::And => {
                        let a = fact_from_operand(&args[0]).unwrap_bool();
                        let b = fact_from_operand(&args[1]).unwrap_bool();
                        Fact::wrap_bool(a & b)
                    }
                    ScalarOp::Or => {
                        let a = fact_from_operand(&args[0]).unwrap_bool();
                        let b = fact_from_operand(&args[1]).unwrap_bool();
                        Fact::wrap_bool(a | b)
                    }
                    ScalarOp::Xor => {
                        let a = fact_from_operand(&args[0]).unwrap_bool();
                        let b = fact_from_operand(&args[1]).unwrap_bool();
                        Fact::wrap_bool(a ^ b)
                    }
                    ScalarOp::Eq => {
                        let a = fact_from_operand(&args[0]);
                        let b = fact_from_operand(&args[1]);
                        Fact::wrap_bool(a == b)
                    }
                    ScalarOp::Ne => {
                        let a = fact_from_operand(&args[0]);
                        let b = fact_from_operand(&args[1]);
                        Fact::wrap_bool(a != b)
                    }
                }
            };
            match recalc_key {
                RecalcKey::Instr(instr_key) => match &ssa.instrs[instr_key] {
                    Instr::Scalar(scalar) => {
                        let fact = fact_from_scalar(&scalar.op, &scalar.args);
                        if &var_facts[scalar.res] != &fact {
                            var_facts[scalar.res] = fact;
                            var_work.push_back(scalar.res);
                        }
                    }
                    Instr::Dynamic(dynamic) => {
                        for res in dynamic.res.iter().copied() {
                            if &var_facts[res] != &Fact::Any {
                                var_facts[res] = Fact::Any;
                                var_work.push_back(res);
                            }
                        }
                    }
                },
                RecalcKey::Phi(phi_key) => {
                    let phi = &ssa.phis[phi_key];
                    let fact = phi
                        .values
                        .iter()
                        .filter(|(blk_key, _)| {
                            alive_edges.contains(
                                edges_by_blocks[&Edge {
                                    from: Some(**blk_key),
                                    to: ssa.phi_defs[phi_key].0,
                                }],
                            )
                        })
                        .map(|(_, op)| fact_from_operand(op))
                        .reduce(Fact::merge)
                        .unwrap_or(Fact::Unknown);
                    if &var_facts[phi.res] != &fact {
                        var_facts[phi.res] = fact;
                        var_work.push_back(phi.res);
                    }
                }
                RecalcKey::Terminator(block_key) => match &ssa.block_terminators[block_key] {
                    Terminator::Jump(jump) => {
                        edge_work.push_back(
                            edges_by_blocks[&Edge {
                                from: Some(block_key),
                                to: jump.to,
                            }],
                        );
                    }
                    Terminator::Branch(branch) => match &branch.condition {
                        Operand::Var(var_key) => match &var_facts[*var_key] {
                            Fact::Unknown => {}
                            Fact::Any => {
                                edge_work.push_back(
                                    edges_by_blocks[&Edge {
                                        from: Some(block_key),
                                        to: branch.then,
                                    }],
                                );
                                edge_work.push_back(
                                    edges_by_blocks[&Edge {
                                        from: Some(block_key),
                                        to: branch.else_,
                                    }],
                                );
                            }
                            Fact::Bool(b) => {
                                let to = if *b { branch.then } else { branch.else_ };
                                edge_work.push_back(
                                    edges_by_blocks[&Edge {
                                        from: Some(block_key),
                                        to,
                                    }],
                                );
                            }
                            _ => unreachable!(),
                        },
                        Operand::Bool(b) => {
                            let to = if *b { branch.then } else { branch.else_ };
                            edges_by_blocks[&Edge {
                                from: Some(block_key),
                                to,
                            }];
                        }
                        _ => unreachable!(),
                    },
                    Terminator::Exit(_exit) => {}
                },
            }
        };
        if let Some(key) = edge_work.pop_front() {
            if alive_edges.insert(key) {
                let blk_key = edges[key].to;
                let first = alive_blocks.insert(blk_key);
                for phi_key in ssa.block_phis[blk_key].iter().copied() {
                    recalculate(
                        RecalcKey::Phi(phi_key),
                        &mut var_work,
                        &mut edge_work,
                        &alive_edges,
                    );
                }
                if first {
                    for instr_key in ssa.block_instrs[blk_key].iter().copied() {
                        recalculate(
                            RecalcKey::Instr(instr_key),
                            &mut var_work,
                            &mut edge_work,
                            &alive_edges,
                        );
                    }
                }
                recalculate(
                    RecalcKey::Terminator(blk_key),
                    &mut var_work,
                    &mut edge_work,
                    &alive_edges,
                );
            }
        } else if let Some(key) = var_work.pop_front() {
            for phi_key in ssa.var_phi_uses[key].iter() {
                if alive_blocks.contains(ssa.phi_defs[phi_key].0) {
                    recalculate(
                        RecalcKey::Phi(phi_key),
                        &mut var_work,
                        &mut edge_work,
                        &alive_edges,
                    );
                }
            }
            for instr_key in ssa.var_instr_uses[key].iter() {
                if alive_blocks.contains(ssa.instr_defs[instr_key].0) {
                    recalculate(
                        RecalcKey::Instr(instr_key),
                        &mut var_work,
                        &mut edge_work,
                        &alive_edges,
                    );
                }
            }
            for blk_key in ssa.var_terminator_uses[key].iter() {
                if alive_blocks.contains(blk_key) {
                    recalculate(
                        RecalcKey::Terminator(blk_key),
                        &mut var_work,
                        &mut edge_work,
                        &alive_edges,
                    );
                }
            }
        } else {
            break;
        }
    }

    // let mut replaced_vars = ssa.var_defs.view_map(|_, _| None);
    // for (phi_key, phi) in ssa.phis.iter() {
    //     let block = ssa.phi_defs[phi_key].0;
    //     if !alive_blocks.contains(block) {
    //         continue;
    //     }

    //     let res = phi
    //         .values
    //         .iter()
    //         .filter(|(from_key, op)| {
    //             let edge = Edge {
    //                 from: Some(**from_key),
    //                 to: block,
    //             };
    //             alive_edges.contains(edges_by_blocks[&edge])
    //         })
    //         .map(|(_, op)| match op {
    //             Operand::Var(var_id) => Some(*var_id),
    //             _ => None,
    //         })
    //         .all_equal_value();
    //     if let Ok(Some(var)) = res {
    //         replaced_vars[phi.res] = Some(var);
    //     }
    // }
    alive_blocks
        .iter()
        .map(|blk_key| {
            let resolve_operand = |op: &Operand| match op {
                Operand::Var(var_id) => match &var_facts[*var_id] {
                    Fact::Unknown => panic!(),
                    Fact::Any => domain::Operand::Var(ssa.var_defs[*var_id].bind.name.clone()),
                    Fact::I64(int) => domain::Operand::I64(
                        domain::Integer::try_from(format!("{}", *int)).unwrap(),
                    ),
                    Fact::Bool(b) => domain::Operand::Bool(*b),
                },
                Operand::I64(int) => {
                    domain::Operand::I64(domain::Integer::try_from(format!("{}", *int)).unwrap())
                }
                Operand::Bool(b) => domain::Operand::Bool(*b),
            };
            let mut instructions = Vec::new();
            for phi_key in ssa.block_phis[blk_key].iter().copied() {
                let phi = &ssa.phis[phi_key];
                if var_facts[phi.res].is_concrete() {
                    continue;
                }

                let ssa_instr = domain::SsaInstruction::Phi(domain::Phi {
                    incoming: phi
                        .values
                        .iter()
                        .sorted_by(|a, b| Ord::cmp(a.0, b.0))
                        .filter_map(|(from_key, op)| {
                            let edge = Edge {
                                from: Some(*from_key),
                                to: blk_key,
                            };
                            if !alive_edges.contains(edges_by_blocks[&edge]) {
                                None
                            } else {
                                Some(domain::PhiIncomingItem {
                                    pred: ssa.cfg.blocks[*from_key].name.clone(),
                                    value: resolve_operand(op),
                                })
                            }
                        })
                        .collect(),
                    op: json!("phi"),
                    results: [ssa.var_defs[phi.res].bind.clone()],
                });
                instructions.push(ssa_instr);
            }
            for instr_key in ssa.block_instrs[blk_key].iter().copied() {
                let instr = &ssa.instrs[instr_key];
                let ssa_instr = match instr {
                    Instr::Scalar(scalar) => {
                        if var_facts[scalar.res].is_concrete() {
                            continue;
                        }
                        domain::Instruction::Scalar(domain::Scalar {
                            args: scalar.args.iter().map(resolve_operand).collect(),
                            op: scalar.op,
                            results: [ssa.var_defs[scalar.res].bind.clone()],
                        })
                    }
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
                name: ssa.cfg.blocks[blk_key].name.clone(),
                terminator,
            }
        })
        .collect()
}

enum RecalcKey {
    Instr(InstrId),
    Phi(PhiId),
    Terminator(BlockId),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Edge {
    from: Option<BlockId>,
    to: BlockId,
}

#[derive(Clone, PartialEq, Eq)]
enum Fact {
    Unknown,
    Any,
    I64(i64),
    Bool(bool),
}
impl Fact {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (_, Fact::Any) => Fact::Any,
            (Fact::Any, _) => Fact::Any,
            (Fact::Unknown, f) => f,
            (f, Fact::Unknown) => f,
            (Fact::I64(i1), Fact::I64(i2)) => {
                if i1 == i2 {
                    Fact::I64(i1)
                } else {
                    Fact::Any
                }
            }
            (Fact::Bool(b1), Fact::Bool(b2)) => {
                if b1 == b2 {
                    Fact::Bool(b1)
                } else {
                    Fact::Any
                }
            }
            (_, _) => Fact::Any,
        }
    }

    fn unwrap_int(&self) -> i64 {
        match self {
            Fact::I64(integer) => *integer,
            _ => panic!(),
        }
    }
    fn unwrap_bool(&self) -> bool {
        match self {
            Fact::Bool(b) => *b,
            _ => panic!(),
        }
    }
    fn wrap_int(int: i64) -> Self {
        Fact::I64(int)
    }
    fn wrap_bool(b: bool) -> Self {
        Fact::Bool(b)
    }
    fn is_concrete(&self) -> bool {
        match self {
            Fact::I64(_) | Fact::Bool(_) => true,
            _ => false,
        }
    }
}
