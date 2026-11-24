use std::collections::HashMap;

use serde_json::json;

use crate::{
    domain::*,
    map::{BitMap, BlockId, VarId, VecMap, ViewMap},
    passes::common::{CfgTree, DomTree, IdentifierProvider},
    CfgForm, SirPass, SsaForm,
};

pub struct Cfg2SsaPass;

impl SirPass for Cfg2SsaPass {
    type In = CfgForm;
    type Out = SsaForm;

    fn perform(input: CfgUnit) -> SsaUnit {
        SsaUnit {
            callables: input
                .callables
                .into_iter()
                .map(|callable| match callable {
                    CfgCallable::Function {
                        blocks,
                        entry,
                        locals,
                        name,
                        params,
                        result,
                    } => {
                        let ssa_blocks = convert_to_ssa(blocks, &entry, locals, params.clone());
                        SsaCallable::Function {
                            blocks: ssa_blocks,
                            entry,
                            name,
                            params,
                            result,
                        }
                    }
                    CfgCallable::Routine {
                        blocks,
                        entry,
                        locals,
                        name,
                        params,
                    } => {
                        let ssa_blocks = convert_to_ssa(blocks, &entry, locals, params.clone());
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
            form: json!("ssa"),
            format: json!("stella-ir"),
            frames: input.frames,
            layouts: input.layouts,
            profile: SsaUnitProfile::try_from(String::from(input.profile)).unwrap(),
            version: json!("1"),
        }
    }
}

fn convert_to_ssa(
    blocks: Vec<CfgBlock>,
    entry: &Identifier,
    locals: Vec<Binding>,
    params: Vec<Binding>,
) -> Vec<SsaBlock> {
    let cfg = CfgTree::new(blocks, entry);
    let entry = cfg.by_name[entry];
    let dom = DomTree::new(&cfg, entry);
    let vars = Vars::new(locals, params, &cfg);

    //блок -> phi в его начале
    let mut blk_ssa_data = cfg.blocks.view_map(|_, _| SsaBlockData::default());
    //переменная -> блоки с её phi
    let mut var_phis = vars.vars.view_map(|_, _| cfg.blocks.bitmap_zeros());

    for (key, _bind) in vars.vars.iter() {
        let phis = &mut var_phis[key];
        let defs = &vars.defs[key];
        let mut work = cfg.blocks.work_queue(defs.iter());
        while let Some(blk) = work.pop_front() {
            for front in dom.frontiers[blk].iter() {
                if phis.insert(front) {
                    blk_ssa_data[front].phis.insert(key, PhiData::default());
                    if !defs.contains(front) {
                        work.push_back(front);
                    }
                }
            }
        }
    }

    fn rename_vars(
        blk: BlockId,
        cfg: &CfgTree<CfgBlock>,
        dom: &DomTree,
        vars: &Vars,
        blk_ssa_data: &mut ViewMap<BlockId, SsaBlockData>,
        name_counters: &mut ViewMap<VarId, UndoCounter>,
        name_provider: &mut IdentifierProvider<'_, VarId>,
    ) {
        //сохранить счётчики
        for (_, counter) in name_counters.iter_mut() {
            counter.save();
        }

        //вспомогательные функции
        fn rename_id_read(
            id: &Identifier,
            vars: &Vars,
            name_counters: &mut ViewMap<VarId, UndoCounter>,
            name_provider: &mut IdentifierProvider<'_, VarId>,
        ) -> Identifier {
            let idx = name_counters[vars.by_name[id]].get();
            if idx == 0 {
                id.clone()
            } else {
                name_provider.get(id.as_str(), idx)
            }
        }
        fn rename_id_write(
            id: &Identifier,
            vars: &Vars,
            name_counters: &mut ViewMap<VarId, UndoCounter>,
            name_provider: &mut IdentifierProvider<'_, VarId>,
        ) -> Identifier {
            name_provider.provide(id.as_str(), name_counters[vars.by_name[id]].get_mut())
        }
        fn rename_operand(
            arg: &Operand,
            vars: &Vars,
            name_counters: &mut ViewMap<VarId, UndoCounter>,
            name_provider: &mut IdentifierProvider<'_, VarId>,
        ) -> Operand {
            match arg {
                Operand::Var(id) => rename_id_read(id, vars, name_counters, name_provider).into(),
                Operand::I64(int) => int.clone().into(),
                Operand::Bool(b) => (*b).into(),
            }
        }
        fn rename_args(
            args: &[Operand],
            vars: &Vars,
            name_counters: &mut ViewMap<VarId, UndoCounter>,
            name_provider: &mut IdentifierProvider<'_, VarId>,
        ) -> Vec<Operand> {
            args.iter()
                .map(|arg| rename_operand(arg, vars, name_counters, name_provider))
                .collect()
        }

        //заполнить номера в результатах phi
        for (var_key, phi) in blk_ssa_data[blk].phis.iter_mut() {
            let var_def = &vars.vars[*var_key].bind;
            phi.res = Some(Binding {
                name: rename_id_write(&var_def.name, vars, name_counters, name_provider),
                type_: var_def.type_,
            })
        }

        //заполнить номера в чтениях и записях
        for instr in &cfg.blocks[blk].instructions {
            let new_instr: Instruction = match instr {
                Instruction::Scalar(scalar) => Scalar {
                    args: rename_args(&scalar.args, vars, name_counters, name_provider),
                    op: scalar.op,
                    results: [Binding {
                        name: rename_id_write(
                            &scalar.results[0].name,
                            vars,
                            name_counters,
                            name_provider,
                        ),
                        type_: scalar.results[0].type_,
                    }],
                }
                .into(),
                Instruction::Call(call) => Call {
                    args: rename_args(&call.args, vars, name_counters, name_provider),
                    callee: call.callee.clone(),
                    op: call.op.clone(),
                    results: [Binding {
                        name: rename_id_write(
                            &call.results[0].name,
                            vars,
                            name_counters,
                            name_provider,
                        ),
                        type_: call.results[0].type_,
                    }],
                }
                .into(),
                Instruction::Run(run) => Run {
                    args: rename_args(&run.args, vars, name_counters, name_provider),
                    op: run.op.clone(),
                    results: [Binding {
                        name: rename_id_write(
                            &run.results[0].name,
                            vars,
                            name_counters,
                            name_provider,
                        ),
                        type_: run.results[0].type_,
                    }],
                    target: run.target.clone(),
                }
                .into(),
                Instruction::Runtime(runtime) => Runtime {
                    args: rename_args(&runtime.args, vars, name_counters, name_provider),
                    attributes: runtime.attributes.clone(),
                    name: runtime.name.clone(),
                    op: runtime.op.clone(),
                    results: runtime
                        .results
                        .iter()
                        .map(|binding| Binding {
                            name: rename_id_write(
                                &binding.name,
                                vars,
                                name_counters,
                                name_provider,
                            ),
                            type_: binding.type_,
                        })
                        .collect(),
                }
                .into(),
            };
            blk_ssa_data[blk].instructions.push(new_instr);
        }
        blk_ssa_data[blk].terminator = Some(match &cfg.blocks[blk].terminator {
            Terminator::Jump(jump) => jump.clone().into(),
            Terminator::Branch(branch) => Branch {
                args: [rename_operand(
                    &branch.args[0],
                    vars,
                    name_counters,
                    name_provider,
                )],
                else_: branch.else_.clone(),
                op: branch.op.clone(),
                then: branch.then.clone(),
            }
            .into(),
            Terminator::Exit(exit) => <Terminator as From<Exit>>::from(match exit {
                Exit::Return(return_) => Return {
                    args: [rename_operand(
                        &return_.args[0],
                        vars,
                        name_counters,
                        name_provider,
                    )],
                    op: return_.op.clone(),
                }
                .into(),
                Exit::Tail(tail) => Tail {
                    args: rename_args(&tail.args, vars, name_counters, name_provider),
                    op: tail.op.clone(),
                    target: tail.target.clone(),
                }
                .into(),
                Exit::TailEntry(tail_entry) => TailEntry {
                    args: rename_args(&tail_entry.args, vars, name_counters, name_provider),
                    op: tail_entry.op.clone(),
                    signature: tail_entry.signature.clone(),
                }
                .into(),
                Exit::Resume(resume) => Resume {
                    args: [rename_operand(
                        &resume.args[0],
                        vars,
                        name_counters,
                        name_provider,
                    )],
                    op: resume.op.clone(),
                }
                .into(),
                Exit::Fail(fail) => Fail {
                    error: fail.error.clone(),
                    op: fail.op.clone(),
                }
                .into(),
            }),
        });

        //заполнить аргумент phi наследников
        for succ in cfg.succs[blk].iter() {
            for (var_key, phi) in blk_ssa_data[succ].phis.iter_mut() {
                let var_id = &vars.vars[*var_key].bind.name;
                if name_counters[*var_key].get() == 0 && !vars.vars[*var_key].is_param {
                    //dead phi
                    phi.args.push(PhiArg::Dead);
                } else {
                    phi.args.push(PhiArg::Item(PhiIncomingItem {
                        pred: cfg.blocks[blk].name.clone(),
                        value: Operand::Var(rename_id_read(
                            var_id,
                            vars,
                            name_counters,
                            name_provider,
                        )),
                    }));
                }
            }
        }

        //переименовать в детях
        for child in dom.children[blk].iter() {
            rename_vars(
                child,
                cfg,
                dom,
                vars,
                blk_ssa_data,
                name_counters,
                name_provider,
            );
        }

        //восстановить счётчики
        for (_, stack) in name_counters.iter_mut() {
            stack.rollback();
        }
    }

    let mut name_counters = vars.vars.view_map(|_, _| UndoCounter::new());
    let mut name_provider = IdentifierProvider::new(&vars.by_name);
    rename_vars(
        entry,
        &cfg,
        &dom,
        &vars,
        &mut blk_ssa_data,
        &mut name_counters,
        &mut name_provider,
    );

    cfg.reverse_postorder()
        .map(|blk| {
            let ssa_data = &mut blk_ssa_data[blk];
            let mut instructions = Vec::new();
            for (_var_key, phi) in ssa_data.phis.drain() {
                if phi.args.iter().all(|arg| matches!(arg, PhiArg::Item(_))) {
                    instructions.push(SsaInstruction::Phi(Phi {
                        incoming: phi.args.into_iter().map(PhiArg::unwrap_item).collect(),
                        op: serde_json::Value::String("phi".to_owned()),
                        results: [phi.res.unwrap()],
                    }));
                }
            }
            for instr in ssa_data.instructions.drain(..) {
                instructions.push(SsaInstruction::Instruction(instr));
            }
            return SsaBlock {
                instructions,
                name: cfg.blocks[blk].name.clone(),
                terminator: ssa_data.terminator.take().unwrap(),
            };
        })
        .collect()
}

#[derive(Default)]
struct SsaBlockData {
    phis: HashMap<VarId, PhiData>,
    instructions: Vec<Instruction>,
    terminator: Option<Terminator>,
}

enum PhiArg {
    Dead,
    Item(PhiIncomingItem),
}
impl PhiArg {
    fn unwrap_item(self) -> PhiIncomingItem {
        match self {
            PhiArg::Dead => panic!(),
            PhiArg::Item(item) => item,
        }
    }
}

#[derive(Default)]
struct PhiData {
    res: Option<Binding>,
    args: Vec<PhiArg>,
}

struct UndoCounter {
    curr: usize,
    checkpoints: Vec<usize>,
}
impl UndoCounter {
    pub fn new() -> Self {
        Self {
            curr: 0,
            checkpoints: Vec::new(),
        }
    }

    pub fn get(&self) -> usize {
        self.curr
    }
    pub fn get_mut(&mut self) -> &mut usize {
        &mut self.curr
    }

    pub fn save(&mut self) {
        self.checkpoints.push(self.curr);
    }
    pub fn rollback(&mut self) {
        if let Some(len) = self.checkpoints.pop() {
            self.curr = len;
        }
    }
}

struct Vars {
    by_name: HashMap<Identifier, VarId>,
    vars: VecMap<VarId, VarDef>,
    defs: ViewMap<VarId, BitMap<BlockId>>,
}
struct VarDef {
    bind: Binding,
    is_param: bool,
}
impl Vars {
    fn new(locals: Vec<Binding>, params: Vec<Binding>, cfg: &CfgTree<CfgBlock>) -> Self {
        let len = locals.len() + params.len();
        let mut by_name = HashMap::with_capacity(len);
        let mut vars = VecMap::with_capacity(len);
        for bind in locals {
            let name = bind.name.clone();
            let key = vars.insert(VarDef {
                bind,
                is_param: false,
            });
            by_name.insert(name, key);
        }
        for bind in params {
            let name = bind.name.clone();
            let key = vars.insert(VarDef {
                bind,
                is_param: true,
            });
            by_name.insert(name, key);
        }

        let mut defs = vars.view_map(|_key, _var| cfg.blocks.bitmap_zeros());
        for (blk_key, blk) in cfg.blocks.iter() {
            for instr in &blk.instructions {
                let results: &[Binding] = match instr {
                    Instruction::Scalar(scalar) => &scalar.results,
                    Instruction::Call(call) => &call.results,
                    Instruction::Run(run) => &run.results,
                    Instruction::Runtime(runtime) => &runtime.results,
                };
                for res in results {
                    let key = by_name[&res.name];
                    defs[key].insert(blk_key);
                }
            }
        }

        Self {
            by_name,
            vars,
            defs,
        }
    }
}
