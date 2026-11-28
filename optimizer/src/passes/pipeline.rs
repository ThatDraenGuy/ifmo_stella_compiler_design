use crate::{
    domain::{CfgUnit, FunctionalUnit, SsaUnit},
    passes::{Cfg2SsaPass, CsePass, DcePass, SccpPass, Ssa2FuncPass},
    CfgForm, FuncForm, SirPass, SsaForm,
};

pub struct PipelinePass;

impl SirPass for PipelinePass {
    type In = CfgForm;

    type Out = FuncForm;

    fn perform(input: CfgUnit) -> FunctionalUnit {
        let ssa = Cfg2SsaPass::perform(input);
        let ssa = SsaPipelinePass::perform(ssa);
        Ssa2FuncPass::perform(ssa)
    }
}

pub struct SsaPipelinePass;

impl SirPass for SsaPipelinePass {
    type In = SsaForm;

    type Out = SsaForm;

    fn perform(ssa: SsaUnit) -> SsaUnit {
        let ssa = SccpPass::perform(ssa);
        let ssa = DcePass::perform(ssa);
        CsePass::perform(ssa)
    }
}
