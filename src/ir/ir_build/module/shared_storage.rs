//! Share repeated specializations of Solidity storage helpers before physical
//! slot allocation. Compare complete IR (including storage paths and calls),
//! abstracting only local numbers, captured inputs and branch labels.
use super::*;
use std::collections::{BTreeMap, HashSet};
use Instruction::{
    CallFunction, Depth, EndTry, Jump, JumpIf, Label, LoadLocal, LoadParameter, Return,
    ReturnDefault, ReturnVoid, StoreLocal, StoreParameter, Try,
};

struct Site {
    function: usize,
    start: usize,
    end: usize,
    scope: StorageSite,
}

#[derive(Default)]
struct Body {
    // Source positions remain valid even when an inner call is outlined.
    edits: BTreeMap<usize, (usize, Vec<Instruction>)>,
    entries: HashSet<usize>,
    last_use: HashMap<usize, usize>,
    edges: Vec<(usize, usize)>,
}

fn target(op: &Instruction) -> Option<usize> {
    match op {
        Jump { target } | JumpIf { target } | EndTry { target } => Some(*target),
        Try { catch_target } => Some(*catch_target),
        _ => None,
    }
}

impl Body {
    fn render(&self, code: &[Instruction], start: usize, end: usize) -> Vec<Instruction> {
        let mut result = Vec::new();
        let mut pc = start;
        while pc < end {
            if let Some((after, replacement)) = self.edits.get(&pc) {
                result.extend_from_slice(replacement);
                pc = *after;
            } else {
                if !matches!(&code[pc], Label(l) if self.entries.contains(l)) {
                    result.push(code[pc].clone());
                }
                pc += 1;
            }
        }
        result
    }

    fn candidate(
        &self,
        code: &[Instruction],
        site: &Site,
    ) -> Option<(Vec<Instruction>, Vec<Instruction>, u16)> {
        let inside = |pc: usize| (site.start..site.end).contains(&pc);
        if self
            .edges
            .iter()
            .any(|&(from, to)| inside(from) != inside(to))
        {
            return None;
        }
        let mut ops = self.render(code, site.start, site.end);
        let mut captures = Vec::new();
        let mut slots = HashMap::new();
        let mut labels = HashMap::new();
        for op in &mut ops {
            match op {
                LoadLocal(id) if *id < site.scope.first_local => {
                    let input = LoadLocal(*id);
                    let index = captures
                        .iter()
                        .position(|i| i == &input)
                        .unwrap_or_else(|| {
                            captures.push(input);
                            captures.len() - 1
                        });
                    *op = LoadParameter(index);
                }
                LoadLocal(id) | StoreLocal(id) => {
                    // Shared scratch slots and any other escaping write
                    // must retain the caller's frame.
                    if *id < site.scope.first_local || *self.last_use.get(id)? >= site.end {
                        return None;
                    }
                    let next = slots.len();
                    *id = *slots.entry(*id).or_insert(next);
                }
                Label(id)
                | Jump { target: id }
                | JumpIf { target: id }
                | Try { catch_target: id }
                | EndTry { target: id } => {
                    let next = labels.len();
                    *id = *labels.entry(*id).or_insert(next);
                }
                Return | ReturnDefault(_) | ReturnVoid | Depth | LoadParameter(_)
                | StoreParameter(_) => return None,
                _ => {}
            }
        }
        if captures.len() > 255 || ops.len() < 24 + captures.len() * 4 {
            return None;
        }
        ops.push(if site.scope.result {
            Return
        } else {
            ReturnVoid
        });
        Some((ops, captures, slots.len().try_into().ok()?))
    }
}

pub(super) fn outline(functions: &mut Vec<Function>, mut marks: HashMap<String, Vec<StorageSite>>) {
    // Process shorter bodies first. Thus a parent can call an already
    // shared child, without passing through its private temporaries.
    let mut by_size = BTreeMap::<usize, Vec<Site>>::new();
    let mut bodies = HashMap::new();
    for (index, function) in functions.iter().enumerate() {
        let Some(sites) = marks.remove(&function.name) else {
            continue;
        };
        let [block] = function.basic_blocks.as_slice() else {
            continue;
        };
        if sites.is_empty() || function.local_count == u16::MAX {
            continue;
        }
        let code = &block.instructions;
        let mut body = Body::default();
        let mut labels = HashMap::new();
        for (pc, op) in code.iter().enumerate() {
            match op {
                Label(l) => {
                    labels.insert(*l, pc);
                }
                LoadLocal(i) | StoreLocal(i) => {
                    body.last_use.insert(*i, pc);
                }
                _ => {}
            }
        }
        for (pc, op) in code.iter().enumerate() {
            if let Some(to) = target(op).and_then(|l| labels.get(&l)) {
                body.edges.push((pc, *to));
            }
        }
        for scope in sites {
            body.entries.insert(scope.entry);
            let (Some(&start), Some(&exit)) = (labels.get(&scope.entry), labels.get(&scope.exit))
            else {
                continue;
            };
            let end = exit + 1 + usize::from(scope.result);
            if end <= code.len() && end >= start + 25 {
                by_size.entry(end - start).or_default().push(Site {
                    function: index,
                    start,
                    end,
                    scope,
                });
            }
        }
        bodies.insert(index, body);
    }

    let mut helpers = Vec::new();
    for sites in by_size.into_values().filter(|s| s.len() > 1) {
        let mut groups = HashMap::new();
        let mut variants: Vec<Vec<(Site, Vec<Instruction>)>> = Vec::new();
        for site in sites {
            let code = &functions[site.function].basic_blocks[0].instructions;
            let Some((ops, captures, locals)) = bodies[&site.function].candidate(code, &site)
            else {
                continue;
            };
            let key = (ops, captures.len(), locals);
            let id = *groups.entry(key).or_insert_with(|| {
                variants.push(Vec::new());
                variants.len() - 1
            });
            variants[id].push((site, captures));
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_unstable_by_key(|(_, id)| *id);
        for ((instructions, arg_count, local_count), id) in groups {
            if variants[id].len() < 2 {
                continue;
            }
            let name = format!("#storage:{}", helpers.len());
            let has_result = matches!(instructions.last(), Some(Return));
            for (site, mut args) in variants[id].drain(..) {
                args.push(CallFunction {
                    name: name.clone(),
                    arg_count,
                });
                if let Some(body) = bodies.get_mut(&site.function) {
                    body.edits.insert(site.start, (site.end, args));
                }
            }
            helpers.push(Function {
                name,
                kind: FunctionKind::Regular,
                parameters: vec![ValueType::Any; arg_count],
                returns: vec![ValueType::Any; usize::from(has_result)],
                basic_blocks: vec![BasicBlock { instructions }],
                local_count,
            });
        }
    }
    for (index, body) in bodies {
        let code = &mut functions[index].basic_blocks[0].instructions;
        *code = body.render(code, 0, code.len());
    }
    functions.extend(helpers);
}
