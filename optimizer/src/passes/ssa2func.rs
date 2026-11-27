use serde_json::json;

use crate::{
    domain::{
        self, Binding, Expression, FunctionalCallable, FunctionalUnit, FunctionalUnitProfile,
        Identifier, LocalFunction, SsaBlock, SsaCallable, SsaUnit,
    },
    map::BlockId,
    passes::common::*,
    FuncForm, SirPass, SsaForm,
};

pub struct Ssa2FuncPass;

impl SirPass for Ssa2FuncPass {
    type In = SsaForm;

    type Out = FuncForm;

    fn perform(input: SsaUnit) -> FunctionalUnit {
        FunctionalUnit {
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
                        let body = convert_to_func(blocks, &entry, &params);
                        FunctionalCallable::Function {
                            body,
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
                        let body = convert_to_func(blocks, &entry, &params);
                        FunctionalCallable::Routine { body, name, params }
                    }
                })
                .collect(),
            exports: input.exports,
            form: json!("functional"),
            format: json!("stella-ir"),
            frames: input.frames,
            layouts: input.layouts,
            profile: FunctionalUnitProfile::try_from(String::from(input.profile)).unwrap(),
            version: json!("1"),
        }
    }
}

fn convert_to_func(blocks: Vec<SsaBlock>, entry: &Identifier, params: &[Binding]) -> Expression {
    let ssa = SsaData::new(blocks, params, entry);
    let entry = ssa.cfg.by_name[entry];
    let dom = DomTree::new(&ssa.cfg, entry);

    fn convert_body(ssa: &SsaData, dom: &DomTree, blk_key: BlockId) -> Expression {
        let instrs = &ssa.block_instrs[blk_key];
        let terminator = &ssa.block_terminators[blk_key];

        let create_operand = |op: &Operand| match op {
            Operand::Var(var_key) => domain::Operand::Var(ssa.var_defs[*var_key].bind.name.clone()),
            Operand::I64(int) => {
                domain::Operand::I64(domain::Integer::try_from(format!("{}", *int)).unwrap())
            }
            Operand::Bool(b) => domain::Operand::Bool(*b),
        };
        let create_jump = |to: BlockId| Expression::Jump {
            args: ssa.block_phis[to]
                .iter()
                .copied()
                .map(|phi_key| {
                    let phi = &ssa.phis[phi_key];
                    create_operand(&phi.values[&blk_key])
                })
                .collect(),
            op: json!("jump"),
            target: ssa.cfg.blocks[to].name.clone(),
        };

        let mut last = match terminator {
            Terminator::Jump(jump) => create_jump(jump.to),
            Terminator::Branch(branch) => Expression::If {
                condition: create_operand(&branch.condition),
                op: json!("if"),
                else_: Box::new(create_jump(branch.else_)),
                then: Box::new(create_jump(branch.then)),
            },
            Terminator::Exit(exit) => Expression::Exit(exit.orig.clone()),
        };

        let children = &dom.children[blk_key];
        if !children.is_empty() {
            last = Expression::Letrec {
                body: Box::new(last),
                functions: children
                    .iter()
                    .map(|child_key| convert_blk(ssa, dom, child_key))
                    .collect(),
                op: json!("letrec"),
            };
        }

        for instr_key in instrs.iter().rev().copied() {
            let instr = &ssa.instrs[instr_key];
            let instr_def = &ssa.instr_defs[instr_key].1;
            last = match instr {
                Instr::Scalar(_scalar) => Expression::Let {
                    body: Box::new(last),
                    instruction: instr_def.clone(),
                    op: json!("let"),
                },
                Instr::Dynamic(dynamic) => {
                    if dynamic.res.is_empty() {
                        Expression::Do {
                            body: Box::new(last),
                            instruction: instr_def.clone(),
                            op: json!("do"),
                        }
                    } else {
                        Expression::Let {
                            body: Box::new(last),
                            instruction: instr_def.clone(),
                            op: json!("let"),
                        }
                    }
                }
            };
        }

        last
    }

    fn convert_blk(ssa: &SsaData, dom: &DomTree, blk_key: BlockId) -> LocalFunction {
        let params = ssa.block_phis[blk_key]
            .iter()
            .copied()
            .map(|phi_key| {
                let phi = &ssa.phis[phi_key];
                ssa.var_defs[phi.res].bind.clone()
            })
            .collect();

        LocalFunction {
            body: convert_body(ssa, dom, blk_key),
            name: ssa.cfg.blocks[blk_key].name.clone(),
            params,
        }
    }

    Expression::Letrec {
        body: Box::new(Expression::Jump {
            args: vec![], //у entry-блока нет предшественников
            op: json!("jump"),
            target: ssa.cfg.blocks[entry].name.clone(),
        }),
        functions: vec![convert_blk(&ssa, &dom, entry)],
        op: json!("letrec"),
    }
}
