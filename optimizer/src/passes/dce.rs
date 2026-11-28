use std::iter::empty;

use crate::{
    domain::{self, Binding, Identifier, ScalarOp, SsaBlock, SsaCallable, SsaUnit},
    map::{InstrId, PhiId, WorkQueue},
    passes::common::*,
    SirPass, SsaForm,
};

pub struct DcePass;

impl SirPass for DcePass {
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
                        let ssa_blocks = perform_dce(blocks, &params, &entry);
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
                        let ssa_blocks = perform_dce(blocks, &params, &entry);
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

fn perform_dce(ssa_blocks: Vec<SsaBlock>, params: &[Binding], entry: &Identifier) -> Vec<SsaBlock> {
    let ssa = SsaData::new(ssa_blocks, params, entry);

    let mut dce_roots = ssa.instr_defs.bitmap_zeros();
    for (key, instr) in ssa.instrs.iter() {
        match instr {
            Instr::Scalar(scalar) => {
                if matches!(scalar.op, ScalarOp::Div | ScalarOp::Rem)
                    && !matches!(&scalar.args[1], Operand::I64(int) if *int != 0)
                {
                    // div/rem, второй аргумент которого не является ненулевым литералом
                    // (т.е. литерально равен нулю или равен переменной, которая может быть равна нулю потенциально)
                    dce_roots.insert(key);
                }
            }
            Instr::Dynamic(_dynamic) => {
                dce_roots.insert(key);
            }
        }
    }

    let mut alive_instrs = ssa.instr_defs.bitmap_zeros();
    let mut alive_phis = ssa.phi_defs.bitmap_zeros();
    let mut instr_work = ssa.instr_defs.work_queue(dce_roots.iter());
    let mut phi_work = ssa.phi_defs.work_queue(empty());

    let add_work =
        |op: &Operand, instr_work: &mut WorkQueue<InstrId>, phi_work: &mut WorkQueue<PhiId>| {
            if let Operand::Var(var) = op {
                match ssa.var_defs[*var].src {
                    VarSource::Param => {}
                    VarSource::Instr(instr_key) => {
                        instr_work.push_back(instr_key);
                    }
                    VarSource::Phi(phi_key) => {
                        phi_work.push_back(phi_key);
                    }
                }
            }
        };

    for (_blk_key, terminator) in ssa.block_terminators.iter() {
        match terminator {
            Terminator::Jump(_jump) => {}
            Terminator::Branch(branch) => {
                add_work(&branch.condition, &mut instr_work, &mut phi_work)
            }
            Terminator::Exit(exit) => {
                for arg in &exit.args {
                    add_work(arg, &mut instr_work, &mut phi_work);
                }
            }
        }
    }
    loop {
        if let Some(key) = instr_work.pop_front() {
            if alive_instrs.insert(key) {
                match &ssa.instrs[key] {
                    Instr::Scalar(scalar) => {
                        for arg in &scalar.args {
                            add_work(arg, &mut instr_work, &mut phi_work);
                        }
                    }
                    Instr::Dynamic(dynamic) => {
                        for arg in &dynamic.args {
                            add_work(arg, &mut instr_work, &mut phi_work);
                        }
                    }
                }
            }
        } else if let Some(key) = phi_work.pop_front() {
            if alive_phis.insert(key) {
                for (_, op) in &ssa.phis[key].values {
                    add_work(op, &mut instr_work, &mut phi_work);
                }
            }
        } else {
            break;
        }
    }

    let mut blk_instrs = ssa.cfg.blocks.view_map(|_, _| Vec::new());
    for (phi_key, (blk_key, def)) in ssa.phi_defs.drain() {
        if alive_phis.contains(phi_key) {
            blk_instrs[blk_key].push(domain::SsaInstruction::Phi(def));
        }
    }
    for (instr_key, (blk_key, def)) in ssa.instr_defs.drain() {
        if alive_instrs.contains(instr_key) {
            blk_instrs[blk_key].push(domain::SsaInstruction::Instruction(def));
        }
    }

    let mut result = Vec::new();
    for (key, block) in ssa.cfg.blocks.drain() {
        result.push(SsaBlock {
            instructions: blk_instrs[key].clone(),
            name: block.name,
            terminator: block.terminator,
        });
    }
    result
}
