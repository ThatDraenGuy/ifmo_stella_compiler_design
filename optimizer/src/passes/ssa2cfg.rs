use std::collections::HashMap;

use serde_json::json;

use crate::{
    domain::{
        self, Binding, CfgBlock, CfgCallable, CfgUnit, CfgUnitProfile, Identifier, SsaBlock,
        SsaCallable, SsaUnit,
    },
    map::{BlockId, VarId},
    passes::common::*,
    CfgForm, SirPass, SsaForm,
};

pub struct Ssa2CfgPass;

impl SirPass for Ssa2CfgPass {
    type In = SsaForm;

    type Out = CfgForm;

    fn perform(input: SsaUnit) -> CfgUnit {
        CfgUnit {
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
                        let (cfg_blocks, locals) = convert_to_cfg(blocks, &entry, &params);
                        CfgCallable::Function {
                            blocks: cfg_blocks,
                            entry,
                            locals,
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
                        let (cfg_blocks, locals) = convert_to_cfg(blocks, &entry, &params);
                        CfgCallable::Routine {
                            blocks: cfg_blocks,
                            entry,
                            locals,
                            name,
                            params,
                        }
                    }
                })
                .collect(),
            exports: input.exports,
            form: json!("cfg"),
            format: json!("stella-ir"),
            frames: input.frames,
            layouts: input.layouts,
            profile: CfgUnitProfile::try_from(String::from(input.profile)).unwrap(),
            version: json!("1"),
        }
    }
}

fn convert_to_cfg(
    blocks: Vec<SsaBlock>,
    entry: &Identifier,
    params: &[Binding],
) -> (Vec<CfgBlock>, Vec<Binding>) {
    let ssa = SsaData::new(blocks, params, entry);

    let mut addons = ssa.cfg.blocks.view_map(|_, _| HashMap::new());
    for (blk_key, phis) in ssa.block_phis.iter() {
        for phi_key in phis.iter().copied() {
            let phi = &ssa.phis[phi_key];
            for (from_key, op) in &phi.values {
                addons[*from_key]
                    .entry(blk_key)
                    .or_insert_with(Vec::new)
                    .push(VarCopy {
                        target: phi.res,
                        source: op.clone(),
                    });
            }
        }
    }

    let mut blocks = Vec::new();
    let mut locals: Vec<_> = ssa
        .var_defs
        .iter()
        .filter(|(_key, def)| !matches!(&def.src, VarSource::Param))
        .map(|(_key, def)| def.bind.clone())
        .collect();

    let mut tmp_idx = 0;
    let mut blk_idx = 0;
    let mut tmp_name_provider = IdentifierProvider::new(&ssa.var_by_name);
    let mut blk_name_provider = IdentifierProvider::new(&ssa.cfg.by_name);

    let resolve_operand = |op: &Operand| match op {
        Operand::Var(var_key) => domain::Operand::Var(ssa.var_defs[*var_key].bind.name.clone()),
        Operand::I64(int) => {
            domain::Operand::I64(domain::Integer::try_from(format!("{}", *int)).unwrap())
        }
        Operand::Bool(b) => domain::Operand::Bool(*b),
    };
    for (blk_key, def) in ssa.cfg.blocks.iter() {
        let mut instructions: Vec<_> = ssa.block_instrs[blk_key]
            .iter()
            .map(|instr_key| ssa.instr_defs[*instr_key].1.clone())
            .collect();

        let mut terminator = def.terminator.clone();

        let mut add_copies = |to: BlockId, target_instructions: &mut Vec<domain::Instruction>| {
            let to_copy: Vec<_> = addons[blk_key][&to]
                .iter()
                .map(|copy| {
                    let tmp_bind = Binding {
                        name: tmp_name_provider.provide("tmp", &mut tmp_idx),
                        type_: ssa.var_defs[copy.target].bind.type_,
                    };
                    target_instructions.push(domain::Instruction::Scalar(domain::Scalar {
                        args: vec![resolve_operand(&copy.source)],
                        op: domain::ScalarOp::Copy,
                        results: [tmp_bind.clone()],
                    }));
                    locals.push(tmp_bind.clone());
                    (tmp_bind, copy.target)
                })
                .collect();
            for (tmp_bind, target) in to_copy {
                target_instructions.push(domain::Instruction::Scalar(domain::Scalar {
                    args: vec![domain::Operand::Var(tmp_bind.name)],
                    op: domain::ScalarOp::Copy,
                    results: [ssa.var_defs[target].bind.clone()],
                }));
            }
        };

        if addons[blk_key].len() > 0 {
            //если переход условный, то создаём промежуточные блоки для копирований и переписываем переход
            //иначе записываем копирования в конец текущего блока
            if let domain::Terminator::Branch(branch) = terminator {
                let mut get_branch_target = |target: Identifier| {
                    let to = ssa.cfg.by_name[&target];
                    //если добавлять нечего, то не создаём
                    if addons[blk_key].get(&to).is_some() {
                        let new_blk_name = blk_name_provider.provide("cpblk", &mut blk_idx);
                        let mut new_blk_instructions = Vec::new();
                        let new_blk_terminator = domain::Terminator::Jump(domain::Jump {
                            op: json!("jump"),
                            target: ssa.cfg.blocks[to].name.clone(),
                        });
                        add_copies(to, &mut new_blk_instructions);

                        blocks.push(CfgBlock {
                            instructions: new_blk_instructions,
                            name: new_blk_name.clone(),
                            terminator: new_blk_terminator,
                        });
                        new_blk_name
                    } else {
                        target
                    }
                };
                terminator = domain::Terminator::Branch(domain::Branch {
                    args: branch.args,
                    op: branch.op,
                    else_: get_branch_target(branch.else_),
                    then: get_branch_target(branch.then),
                });
            } else {
                //добавить в конец
                add_copies(
                    ssa.cfg.succs[blk_key].iter().next().unwrap(),
                    &mut instructions,
                );
            }
        }
        let cfg_block = CfgBlock {
            instructions,
            name: def.name.clone(),
            terminator,
        };
        blocks.push(cfg_block);
    }
    (blocks, locals)
}

struct VarCopy {
    target: VarId,
    source: Operand,
}
