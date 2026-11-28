use crate::{
    domain::{CfgUnit, FunctionalUnit},
    passes::{Cfg2SsaPass, CsePass, DcePass, SccpPass, Ssa2FuncPass},
    CfgForm, FuncForm, SirPass,
};

pub struct PipelinePass;

impl SirPass for PipelinePass {
    type In = CfgForm;

    type Out = FuncForm;

    fn perform(input: CfgUnit) -> FunctionalUnit {
        let ssa = Cfg2SsaPass::perform(input);
        let ssa = SccpPass::perform(ssa);
        let ssa = DcePass::perform(ssa);
        let ssa = CsePass::perform(ssa);
        Ssa2FuncPass::perform(ssa)
    }
}
