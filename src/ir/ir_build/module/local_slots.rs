//! NeoVM has 255 local slots per frame. A lowered function can use many
//! more temporaries sequentially, especially after inlining storage helpers.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub(super) fn compact(function: &mut Function) {
    let count = function.local_count;
    // The first seven slots already use one-byte opcodes. Saturation means
    // distinct virtual locals may have the same index, so preserve the error.
    if count <= 7 || count == u16::MAX {
        return;
    }
    let [block] = function.basic_blocks.as_mut_slice() else {
        return;
    };
    let Some((slots, width)) = allocate(&block.instructions, usize::from(count)) else {
        return;
    };
    for instruction in &mut block.instructions {
        if let Instruction::LoadLocal(id) | Instruction::StoreLocal(id) = instruction {
            *id = slots[*id];
        }
    }
    function.local_count = width;
}

fn allocate(code: &[Instruction], count: usize) -> Option<(Vec<usize>, u16)> {
    use Instruction::{
        Abort, AbortMsg, EndTry, Jump, JumpIf, Label, LoadLocal, Return, ReturnDefault, ReturnVoid,
        StoreLocal, Throw, Try,
    };
    let mut jumps = HashMap::<usize, Vec<usize>>::new();
    let mut catches = std::collections::HashSet::new();
    let mut uses = vec![0usize; count];
    let mut reads = vec![Vec::new(); count];
    let mut ranges = vec![(usize::MAX, 0); count];
    for (pc, instr) in code.iter().enumerate() {
        match instr {
            LoadLocal(id) | StoreLocal(id) => {
                let range = ranges.get_mut(*id)?;
                uses[*id] += 1;
                range.0 = range.0.min(pc);
                range.1 = pc;
                if matches!(instr, LoadLocal(_)) {
                    reads[*id].push(pc);
                }
            }
            Jump { target } | JumpIf { target } | EndTry { target } => {
                jumps.entry(*target).or_default().push(pc);
            }
            Try { catch_target } => {
                catches.insert(*catch_target);
            }
            _ => {}
        }
    }

    // Walk backwards from every use to all reaching stores. A branch can
    // skip a store, a loop can carry a value beyond its last textual use,
    // and a read before any store must still see the frame's initial null.
    // Keep a single conservative interval per local, including dead stores.
    let mut visited = vec![usize::MAX; code.len()];
    let mut budget = code.len().saturating_mul(256);
    for (id, mut work) in reads.into_iter().enumerate() {
        while let Some(pc) = work.pop() {
            if visited[pc] == id {
                continue;
            }
            budget = budget.checked_sub(1)?;
            visited[pc] = id;
            let (lo, hi) = &mut ranges[id];
            *lo = (*lo).min(pc);
            *hi = (*hi).max(pc);
            match &code[pc] {
                StoreLocal(dst) if *dst == id => continue,
                Label(label) => {
                    // Exceptions can arrive from any protected instruction.
                    // Preserve every local live on entry to a handler.
                    if catches.contains(label) {
                        *lo = 0;
                        *hi = code.len();
                        break;
                    }
                    if let Some(sources) = jumps.get(label) {
                        work.extend(sources);
                    }
                }
                _ => {}
            }
            if pc > 0
                && !matches!(
                    code[pc - 1],
                    Jump { .. }
                        | EndTry { .. }
                        | Return
                        | ReturnVoid
                        | ReturnDefault(_)
                        | Abort
                        | AbortMsg
                        | Throw
                )
            {
                work.push(pc - 1);
            }
        }
    }
    let mut order: Vec<_> = ranges
        .into_iter()
        .enumerate()
        .filter(|(_, (lo, _))| *lo != usize::MAX)
        .collect();
    order.sort_unstable_by_key(|(id, (lo, _))| (*lo, *id));
    let mut active = BinaryHeap::<Reverse<(usize, usize)>>::new();
    let mut free = BinaryHeap::new();
    let mut width = 0;
    let mut slots = vec![0; count];
    for (id, (lo, hi)) in order {
        while let Some(&Reverse((end, slot))) = active.peek() {
            if end >= lo {
                break;
            }
            active.pop();
            free.push(Reverse(slot));
        }
        let slot = match free.pop() {
            Some(Reverse(slot)) => slot,
            None => {
                width += 1;
                width - 1
            }
        };
        slots[id] = slot;
        active.push(Reverse((hi, slot)));
    }
    // LDLOC0..6 and STLOC0..6 save one byte per access. Give them to
    // the busiest physical slots, counting every virtual local they host.
    if width > 7 {
        let mut frequency = vec![0; width];
        for (&slot, accesses) in slots.iter().zip(uses) {
            frequency[slot] += accesses;
        }
        let mut order: Vec<_> = (0..width).collect();
        order.sort_unstable_by_key(|&slot| (Reverse(frequency[slot]), slot));
        let mut rank = vec![0; width];
        for (index, slot) in order.into_iter().enumerate() {
            rank[slot] = index;
        }
        for slot in &mut slots {
            *slot = rank[*slot];
        }
    }
    Some((slots, u16::try_from(width).ok()?))
}

#[cfg(test)]
mod tests {
    use super::{
        allocate,
        Instruction::{EndTry, JumpIf, Label, LoadLocal, StoreLocal, Try},
    };

    #[test]
    fn short_opcodes_go_to_frequently_accessed_slots() {
        let mut code: Vec<_> = (0..9).map(StoreLocal).collect();
        code.extend((0..9).map(LoadLocal));
        code.extend([LoadLocal(8), LoadLocal(8), LoadLocal(7)]);
        let (slots, width) = allocate(&code, 9).unwrap();
        assert_eq!(width, 9);
        assert_eq!(&slots[7..], &[1, 0]);
        assert_eq!(&slots[..7], &[2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn sequential_temporaries_fit_but_live_values_do_not_overlap() {
        let sequential: Vec<_> = (0..500)
            .flat_map(|i| [StoreLocal(i), LoadLocal(i)])
            .collect();
        assert_eq!(allocate(&sequential, 500).unwrap().1, 1);
        let simultaneous: Vec<_> = (0..256)
            .map(StoreLocal)
            .chain((0..256).map(LoadLocal))
            .collect();
        assert_eq!(allocate(&simultaneous, 256).unwrap().1, 256);
    }

    #[test]
    fn preserve_branch_defaults_loop_carried_values_and_catch_inputs() {
        for code in [
            vec![
                StoreLocal(0),
                JumpIf { target: 1 },
                StoreLocal(1),
                Label(1),
                LoadLocal(1),
            ],
            vec![
                StoreLocal(0),
                Label(1),
                LoadLocal(0),
                StoreLocal(1),
                JumpIf { target: 1 },
            ],
            vec![
                StoreLocal(0),
                Try { catch_target: 1 },
                StoreLocal(1),
                EndTry { target: 2 },
                Label(1),
                LoadLocal(1),
                Label(2),
            ],
        ] {
            let (slots, _) = allocate(&code, 2).unwrap();
            assert_ne!(slots[0], slots[1]);
        }
        assert!(allocate(&[LoadLocal(1)], 1).is_none());
    }
}
