use std::collections::{HashMap, HashSet};

use crate::{
    domain::{self, Binding, CfgBlock, Identifier, ScalarOp, SsaBlock},
    map::{BitMap, BlockId, InstrId, PhiId, VarId, VecMap, ViewMap},
};

pub trait SomeBlock {
    fn name(&self) -> &Identifier;
    fn terminator(&self) -> &domain::Terminator;
}
impl SomeBlock for CfgBlock {
    fn name(&self) -> &Identifier {
        &self.name
    }

    fn terminator(&self) -> &domain::Terminator {
        &self.terminator
    }
}
impl SomeBlock for SsaBlock {
    fn name(&self) -> &Identifier {
        &self.name
    }

    fn terminator(&self) -> &domain::Terminator {
        &self.terminator
    }
}

pub struct CfgTree<B: SomeBlock> {
    pub by_name: HashMap<Identifier, BlockId>,
    pub blocks: VecMap<BlockId, B>,
    pub preds: ViewMap<BlockId, BitMap<BlockId>>,
    pub succs: ViewMap<BlockId, BitMap<BlockId>>,
    pub postorder: Vec<BlockId>,
}
impl<B: SomeBlock> CfgTree<B> {
    #[allow(dead_code)]
    pub fn postorder(&self) -> impl Iterator<Item = BlockId> + use<'_, B> {
        self.postorder.iter().copied()
    }
    pub fn reverse_postorder(&self) -> impl Iterator<Item = BlockId> + use<'_, B> {
        self.postorder.iter().copied().rev()
    }

    pub fn new(blocks_vec: Vec<B>, entry: &Identifier) -> Self {
        let len = blocks_vec.len();
        let mut blocks = VecMap::with_capacity(len);
        let mut by_name = HashMap::with_capacity(len);

        for block in blocks_vec {
            let name = block.name().clone();
            let key = blocks.insert(block);
            by_name.insert(name, key);
        }

        let mut preds = blocks.bitmaps_zeros();
        let mut succs = blocks.bitmaps_zeros();

        for (key, block) in blocks.iter() {
            match block.terminator() {
                domain::Terminator::Jump(jump) => {
                    let target = by_name[&jump.target];
                    succs[key].insert(target);
                    preds[target].insert(key);
                }
                domain::Terminator::Branch(branch) => {
                    let then_key = by_name[&branch.then];
                    succs[key].insert(then_key);
                    preds[then_key].insert(key);

                    let else_key = by_name[&branch.else_];
                    succs[key].insert(else_key);
                    preds[else_key].insert(key);
                }
                domain::Terminator::Exit(_) => {}
            }
        }

        fn dfs(
            key: BlockId,
            succs: &ViewMap<BlockId, BitMap<BlockId>>,
            marks: &mut BitMap<BlockId>,
            postorder: &mut Vec<BlockId>,
        ) {
            if marks.insert(key) {
                for succ_key in succs[key].iter() {
                    dfs(succ_key, succs, marks, postorder)
                }
                postorder.push(key);
            }
        }

        let mut marks = blocks.bitmap_zeros();
        let mut postorder = Vec::with_capacity(len);
        dfs(by_name[entry], &succs, &mut marks, &mut postorder);
        Self {
            by_name,
            blocks,
            preds,
            succs,
            postorder,
        }
    }
}

pub struct DomTree {
    #[allow(dead_code)]
    pub dominators: ViewMap<BlockId, BitMap<BlockId>>,
    #[allow(dead_code)]
    pub idoms: ViewMap<BlockId, Option<BlockId>>,
    pub children: ViewMap<BlockId, BitMap<BlockId>>,
    pub frontiers: ViewMap<BlockId, BitMap<BlockId>>,
}
impl DomTree {
    pub fn new<B: SomeBlock>(cfg: &CfgTree<B>, entry: BlockId) -> Self {
        let mut dominators = cfg.blocks.bitmaps_ones();
        dominators[entry].clear();
        dominators[entry].insert(entry);

        let mut work = cfg.blocks.work_queue(cfg.reverse_postorder());
        while let Some(key) = work.pop_front() {
            let mut doms = dominators[key].clone();
            for pred in cfg.preds[key].iter() {
                doms.intersection_inplace(&dominators[pred]);
            }
            doms.insert(key);
            if doms != dominators[key] {
                dominators[key] = doms;
                for succ in cfg.succs[key].iter() {
                    work.push_back(succ);
                }
            }
        }

        //ребёнок в дереве доминаторов
        let mut children = cfg.blocks.bitmaps_zeros();
        let idoms = cfg.blocks.view_map(|key, _| {
            let mut doms = dominators[key].clone();
            doms.remove(key);
            for dom in doms.iter() {
                let dom_doms = &dominators[dom];
                //если доминаторы доминатора содержат все строгие доминаторы текущей ноды
                if doms == dom_doms.intersection(&doms) {
                    children[dom].insert(key);
                    return Some(dom);
                }
            }
            //нет непосредственного доминатора - только для entry-блока
            None
        });

        let mut frontiers = cfg.blocks.bitmaps_zeros();
        fn compute_df<B: SomeBlock>(
            key: BlockId,
            tree: &CfgTree<B>,
            idoms: &ViewMap<BlockId, Option<BlockId>>,
            children: &ViewMap<BlockId, BitMap<BlockId>>,
            frontiers: &mut ViewMap<BlockId, BitMap<BlockId>>,
        ) {
            for succ in tree.succs[key].iter() {
                if matches!(idoms[succ], Some(idom) if idom != key) {
                    frontiers[key].insert(succ);
                }
            }
            for child in children[key].iter() {
                compute_df(child, tree, idoms, children, frontiers);
                let mut frontier = frontiers[key].clone();
                for front in frontiers[child].iter() {
                    if matches!(idoms[front], Some(idom) if idom != key) {
                        frontier.insert(front);
                    }
                }
                frontiers[key] = frontier;
            }
        }
        compute_df(entry, cfg, &idoms, &children, &mut frontiers);
        Self {
            dominators,
            idoms,
            children,
            frontiers,
        }
    }
}

pub struct SsaData {
    pub cfg: CfgTree<SsaBlock>,
    pub block_instrs: ViewMap<BlockId, Vec<InstrId>>,
    pub block_phis: ViewMap<BlockId, Vec<PhiId>>,
    pub block_terminators: ViewMap<BlockId, Terminator>,
    pub var_by_name: HashMap<Identifier, VarId>,
    pub var_defs: VecMap<VarId, VarDef>,
    pub var_instr_uses: ViewMap<VarId, BitMap<InstrId>>,
    pub var_phi_uses: ViewMap<VarId, BitMap<PhiId>>,
    pub var_terminator_uses: ViewMap<VarId, BitMap<BlockId>>,
    pub instr_defs: VecMap<InstrId, (BlockId, domain::Instruction)>,
    pub instrs: ViewMap<InstrId, Instr>,
    pub phi_defs: VecMap<PhiId, (BlockId, domain::Phi)>,
    pub phis: ViewMap<PhiId, Phi>,
}
impl SsaData {
    pub fn new(blocks_vec: Vec<SsaBlock>, params: &[domain::Binding], entry: &Identifier) -> Self {
        let mut cfg = CfgTree::new(blocks_vec, entry);

        let mut var_by_name = HashMap::new();
        let mut var_defs = VecMap::new();
        for param in params {
            let key = var_defs.insert(VarDef {
                src: VarSource::Param,
                bind: param.clone(),
            });
            var_by_name.insert(param.name.clone(), key);
        }
        let mut instr_defs = VecMap::new();
        let mut phi_defs = VecMap::new();
        let mut block_phis = cfg.blocks.view_map(|_, _| Vec::new());
        let mut block_instrs = cfg.blocks.view_map(|_, _| Vec::new());
        for (blk_key, block) in cfg.blocks.iter_mut() {
            for instr in block.instructions.drain(..) {
                match instr {
                    domain::SsaInstruction::Instruction(instruction) => {
                        let result_binds = match &instruction {
                            domain::Instruction::Scalar(scalar) => {
                                vec![scalar.results[0].clone()]
                            }
                            domain::Instruction::Call(call) => vec![call.results[0].clone()],
                            domain::Instruction::Run(run) => vec![run.results[0].clone()],
                            domain::Instruction::Runtime(runtime) => {
                                runtime.results.iter().map(|b| b.clone()).collect()
                            }
                        };
                        let instr_key = instr_defs.insert((blk_key, instruction));
                        block_instrs[blk_key].push(instr_key);
                        for res_bind in result_binds {
                            let var_key = var_defs.insert(VarDef {
                                src: VarSource::Instr(instr_key),
                                bind: res_bind.clone(),
                            });
                            var_by_name.insert(res_bind.name, var_key);
                        }
                    }
                    domain::SsaInstruction::Phi(phi) => {
                        let res_bind = phi.results[0].clone();
                        let phi_key = phi_defs.insert((blk_key, phi));
                        block_phis[blk_key].push(phi_key);
                        let var_key = var_defs.insert(VarDef {
                            src: VarSource::Phi(phi_key),
                            bind: res_bind.clone(),
                        });
                        var_by_name.insert(res_bind.name, var_key);
                    }
                }
            }
        }

        let resolve_operand = |op: &domain::Operand| match op {
            domain::Operand::Var(identifier) => Operand::Var(var_by_name[identifier]),
            domain::Operand::I64(integer) => Operand::I64(integer.as_str().parse().unwrap()),
            domain::Operand::Bool(b) => Operand::Bool(*b),
        };

        let mut var_instr_uses = var_defs.view_map(|_, _| instr_defs.bitmap_zeros());
        let instrs = instr_defs.view_map(|key, instr| {
            let resolve_args =
                |args: &[domain::Operand], var_instr_uses: &mut ViewMap<VarId, BitMap<InstrId>>| {
                    args.iter()
                        .map(|op| {
                            let op = resolve_operand(op);
                            if let Operand::Var(var_key) = &op {
                                var_instr_uses[*var_key].insert(key);
                            }
                            op
                        })
                        .collect()
                };
            match &instr.1 {
                domain::Instruction::Scalar(scalar) => Instr::Scalar(Scalar {
                    op: scalar.op,
                    args: resolve_args(&scalar.args, &mut var_instr_uses),
                    res: var_by_name[&scalar.results[0].name],
                }),
                _ => {
                    let (args, res) = match &instr.1 {
                        domain::Instruction::Call(call) => (
                            resolve_args(&call.args, &mut var_instr_uses),
                            vec![var_by_name[&call.results[0].name]],
                        ),
                        domain::Instruction::Run(run) => (
                            resolve_args(&run.args, &mut var_instr_uses),
                            vec![var_by_name[&run.results[0].name]],
                        ),
                        domain::Instruction::Runtime(runtime) => (
                            resolve_args(&runtime.args, &mut var_instr_uses),
                            runtime
                                .results
                                .iter()
                                .map(|b| var_by_name[&b.name])
                                .collect(),
                        ),
                        _ => unreachable!(),
                    };
                    Instr::Dynamic(Dynamic { args, res })
                }
            }
        });

        let mut var_phi_uses = var_defs.view_map(|_, _| phi_defs.bitmap_zeros());
        let phis = phi_defs.view_map(|key, phi| Phi {
            values: phi
                .1
                .incoming
                .iter()
                .map(|item| {
                    let block = cfg.by_name[&item.pred];
                    let op = resolve_operand(&item.value);
                    if let Operand::Var(var_key) = &op {
                        var_phi_uses[*var_key].insert(key);
                    }
                    (block, op)
                })
                .collect(),
            res: var_by_name[&phi.1.results[0].name],
        });

        let mut var_terminator_uses = var_defs.view_map(|_, _| cfg.blocks.bitmap_zeros());
        let block_terminators = cfg.blocks.view_map(|key, block| {
            let mut resolve_arg = |arg: &domain::Operand| {
                let op = resolve_operand(arg);
                if let Operand::Var(var_key) = &op {
                    var_terminator_uses[*var_key].insert(key);
                }
                op
            };
            match &block.terminator {
                domain::Terminator::Jump(jump) => Jump {
                    to: cfg.by_name[&jump.target],
                }
                .into(),
                domain::Terminator::Branch(branch) => Branch {
                    condition: resolve_arg(&branch.args[0]),
                    then: cfg.by_name[&branch.then],
                    else_: cfg.by_name[&branch.else_],
                }
                .into(),
                domain::Terminator::Exit(exit) => Exit {
                    args: match exit {
                        domain::Exit::Return(return_) => vec![resolve_arg(&return_.args[0])],
                        domain::Exit::Tail(tail) => tail.args.iter().map(resolve_arg).collect(),
                        domain::Exit::TailEntry(tail_entry) => {
                            tail_entry.args.iter().map(resolve_arg).collect()
                        }
                        domain::Exit::Resume(resume) => vec![resolve_arg(&resume.args[0])],
                        domain::Exit::Fail(_fail) => vec![],
                    },
                    orig: exit.clone(),
                }
                .into(),
            }
        });

        Self {
            cfg,
            block_terminators,
            var_by_name,
            var_defs,
            var_instr_uses,
            var_phi_uses,
            var_terminator_uses,
            instr_defs,
            phi_defs,
            instrs,
            phis,
            block_instrs,
            block_phis,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Jump {
    pub to: BlockId,
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub condition: Operand,
    pub then: BlockId,
    pub else_: BlockId,
}

#[derive(Clone, Debug)]
pub struct Exit {
    pub args: Vec<Operand>,
    pub orig: domain::Exit,
}

#[derive(Clone, Debug)]
pub enum Terminator {
    Jump(Jump),
    Branch(Branch),
    Exit(Exit),
}
impl From<Jump> for Terminator {
    fn from(value: Jump) -> Self {
        Self::Jump(value)
    }
}
impl From<Branch> for Terminator {
    fn from(value: Branch) -> Self {
        Self::Branch(value)
    }
}
impl From<Exit> for Terminator {
    fn from(value: Exit) -> Self {
        Self::Exit(value)
    }
}

#[derive(Clone, Debug)]
pub struct Scalar {
    pub op: ScalarOp,
    pub args: Vec<Operand>,
    pub res: VarId,
}

#[derive(Clone, Debug)]
pub struct Dynamic {
    pub args: Vec<Operand>,
    pub res: Vec<VarId>,
}

#[derive(Clone, Debug)]
pub enum Instr {
    Scalar(Scalar),
    Dynamic(Dynamic),
}

#[derive(Clone, Debug)]
pub struct Phi {
    pub values: HashMap<BlockId, Operand>,
    pub res: VarId,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Operand {
    Var(VarId),
    I64(i64),
    Bool(bool),
}

#[derive(Clone, Debug)]
pub enum VarSource {
    Param,
    Instr(InstrId),
    Phi(PhiId),
}

#[derive(Clone, Debug)]
pub struct VarDef {
    pub src: VarSource,
    pub bind: Binding,
}

pub struct IdentifierProvider<'a, V> {
    present: &'a HashMap<Identifier, V>,
    added: HashSet<Identifier>,
}
impl<'a, V> IdentifierProvider<'a, V> {
    pub fn new(present: &'a HashMap<Identifier, V>) -> Self {
        Self {
            present,
            added: HashSet::new(),
        }
    }

    pub fn provide(&mut self, base: &str, idx: &mut usize) -> Identifier {
        loop {
            *idx += 1;
            let id = Identifier::try_from(format!("{}_{}", base, *idx)).unwrap();
            if self.present.contains_key(&id) || self.added.contains(&id) {
                continue;
            }
            self.added.insert(id.clone());
            return id;
        }
    }
    pub fn get(&self, base: &str, idx: usize) -> Identifier {
        Identifier::try_from(format!("{}_{}", base, idx)).unwrap()
    }
}
