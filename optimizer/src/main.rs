use std::io::{read_to_string, stdin};

use anyhow::anyhow;
use clap::{Parser, ValueEnum};
use stellac_optimizer::{domain::StellaIR, passes::*, SirPass};

#[derive(Parser, Debug)]
struct Args {
    mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Mode {
    Ssa,
    Sccp,
    Dce,
    Cse,
    LowerFunctional,
    PipelineFunctional,
}

fn main() -> Result<(), anyhow::Error> {
    let args = Args::parse();
    let input = read_to_string(stdin())?;
    let ir: StellaIR = serde_json::from_str(input.trim())?;

    let ir = match args.mode {
        Mode::Ssa => {
            if let StellaIR::CfgUnit(cfg) = ir {
                StellaIR::SsaUnit(Cfg2SsaPass::perform(cfg))
            } else {
                return Err(anyhow!("Expected CFG input for CFG->SSA mode"));
            }
        }
        Mode::Sccp => {
            if let StellaIR::SsaUnit(ssa) = ir {
                StellaIR::SsaUnit(SccpPass::perform(ssa))
            } else {
                return Err(anyhow!("Expected SSA input for SCCP pass"));
            }
        }
        Mode::Dce => {
            if let StellaIR::SsaUnit(ssa) = ir {
                StellaIR::SsaUnit(DcePass::perform(ssa))
            } else {
                return Err(anyhow!("Expected SSA input for DCE pass"));
            }
        }
        Mode::Cse => {
            if let StellaIR::SsaUnit(ssa) = ir {
                StellaIR::SsaUnit(CsePass::perform(ssa))
            } else {
                return Err(anyhow!("Expected SSA input for CSE pass"));
            }
        }
        Mode::LowerFunctional => {
            if let StellaIR::SsaUnit(ssa) = ir {
                StellaIR::FunctionalUnit(Ssa2FuncPass::perform(ssa))
            } else {
                return Err(anyhow!("Expected SSA input for SSA->Func mode"));
            }
        }
        Mode::PipelineFunctional => {
            if let StellaIR::CfgUnit(cfg) = ir {
                StellaIR::FunctionalUnit(PipelinePass::perform(cfg))
            } else {
                return Err(anyhow!("Expected CFG input for pipeline mode"));
            }
        }
    };

    let output = serde_json::to_string(&ir)?;
    println!("{}", output);
    Ok(())
}
