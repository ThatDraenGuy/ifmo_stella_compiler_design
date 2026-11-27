use std::path::Path;

use anyhow::anyhow;
use insta::{assert_snapshot, glob};
use stellac_optimizer::{domain::StellaIR, passes::Ssa2FuncPass, SirPass};

use crate::utils::wrap_test;

#[test]
fn test_ssa2func() {
    glob!("inputs/*.sir", |input_path| {
        let res = perform_test(input_path).unwrap();
        assert_snapshot!(res)
    })
}

fn perform_test(input_path_abs: &Path) -> Result<String, anyhow::Error> {
    wrap_test(input_path_abs, |ir| {
        let StellaIR::SsaUnit(ssa) = ir else {
            return Err(anyhow!("Non SSA input"));
        };
        let func = Ssa2FuncPass::perform(ssa);
        Ok(StellaIR::FunctionalUnit(func))
    })
}
