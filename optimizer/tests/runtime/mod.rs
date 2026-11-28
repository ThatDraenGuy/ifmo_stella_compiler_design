use std::{
    fs::{self, read_to_string},
    process::Command,
};

use anyhow::anyhow;
use itertools::Itertools;
use pathdiff::diff_paths;
use serde::Deserialize;
use serde_json::{json, Value};
use stellac_optimizer::{
    domain::StellaIR,
    passes::{PipelinePass, Ssa2FuncPass, SsaPipelinePass},
    SirPass,
};

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Arg {
    Bool,
    I64,
}
impl Arg {
    fn options(&self) -> Vec<Value> {
        match self {
            Arg::Bool => vec![json!({ "bool": true }), json!({ "bool": false })],
            Arg::I64 => (0..5)
                .into_iter()
                .map(|num| {
                    let num_str = format!("{}", num);
                    json!({ "i64": num_str })
                })
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct Req {
    entry: String,
    args: Vec<Arg>,
}

fn enumerate(req: &Req) -> Vec<Value> {
    let options = req.args.iter().map(Arg::options);
    options
        .multi_cartesian_product()
        .map(|args| json!({ "entry": &req.entry, "args": args }))
        .collect()
}

#[test]
pub fn test_runtime() -> Result<(), anyhow::Error> {
    let project_root = env!("CARGO_MANIFEST_DIR");
    for entry in fs::read_dir("tests/runtime/inputs")? {
        let input_path_abs = entry?.path().canonicalize()?;
        if input_path_abs.extension().and_then(|s| s.to_str()) == Some("sir") {
            let tempdir = tempfile::tempdir_in(project_root)?;

            let req_path_abs = input_path_abs.with_extension("json");
            let req_str = read_to_string(req_path_abs)?;
            let req: Req = serde_json::from_str(&req_str)?;
            let arg_sets = enumerate(&req);

            let input_path = diff_paths(input_path_abs, project_root).unwrap();

            let json_input_abs = tempdir.path().join("input.json");
            let json_input = diff_paths(json_input_abs, project_root).unwrap();

            let json_output_abs = tempdir.path().join("output.json");
            let json_output = diff_paths(json_output_abs, project_root).unwrap();

            let json_req_abs = tempdir.path().join("request.json");
            let json_req = diff_paths(json_req_abs, project_root).unwrap();

            let cmd_res = Command::new("./stella")
                .arg("ir-convert")
                .arg(&input_path)
                .arg("--from")
                .arg("sir")
                .arg("--to")
                .arg("json")
                .arg("-o")
                .arg(&json_input)
                .current_dir(project_root)
                .output()?;
            println!("{}", str::from_utf8(&cmd_res.stderr)?);
            if !cmd_res.status.success() {
                return Err(anyhow!(str::from_utf8(&cmd_res.stderr)?.to_owned()));
            }

            let input = read_to_string(&json_input)?;

            let ir: StellaIR = serde_json::from_str(&input)?;
            let ir = match ir {
                StellaIR::CfgUnit(cfg) => StellaIR::FunctionalUnit(PipelinePass::perform(cfg)),
                StellaIR::SsaUnit(ssa) => {
                    StellaIR::FunctionalUnit(Ssa2FuncPass::perform(SsaPipelinePass::perform(ssa)))
                }
                _ => {
                    return Err(anyhow!("Unexpected sir type"));
                }
            };

            let result_json = serde_json::to_string(&ir)?;
            fs::write(&json_output, result_json)?;

            for arg_set in arg_sets {
                let arg_str = arg_set.to_string();
                println!(
                    "Testing {} on input {}",
                    input_path.file_name().unwrap().to_str().unwrap(),
                    &arg_str
                );

                fs::write(&json_req, arg_str)?;

                let orig_cmd_res = Command::new("./stella")
                    .arg("ir-run")
                    .arg(&json_input)
                    .arg("--from")
                    .arg("json")
                    .arg("--request")
                    .arg(&json_req)
                    .current_dir(project_root)
                    .output()?;
                if !orig_cmd_res.status.success() {
                    return Err(anyhow!(str::from_utf8(&orig_cmd_res.stderr)?.to_owned()));
                }
                let expected = String::from_utf8(orig_cmd_res.stdout)?;

                let opti_cmd_res = Command::new("./stella")
                    .arg("ir-run")
                    .arg(&json_output)
                    .arg("--from")
                    .arg("json")
                    .arg("--request")
                    .arg(&json_req)
                    .current_dir(project_root)
                    .output()?;
                if !opti_cmd_res.status.success() {
                    return Err(anyhow!(str::from_utf8(&opti_cmd_res.stderr)?.to_owned()));
                }
                let actual = String::from_utf8(opti_cmd_res.stdout)?;

                if expected != actual {
                    return Err(anyhow!(
                        "Result mismatch!\nExpected: {}\nActual : {}",
                        expected,
                        actual
                    ));
                }
            }
        }
    }
    Ok(())
}
