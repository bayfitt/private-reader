// SPDX-License-Identifier: MPL-2.0
// TSYNC is a bounded model of the two-phase install. The action proof
// executes Chain::evaluate and Filter::run directly from Asterinas.
// Scheduling, lock correctness, and thread publication are out of scope.
use alloc::sync::Arc;

const MAX_PATH: usize = 3;
#[cfg(kani)]
const THREADS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BoundedChain {
    ids: [u8; MAX_PATH],
    len: u8,
}

fn can_sync_to(candidate: &BoundedChain, caller: &BoundedChain) -> bool {
    usize::from(candidate.len) <= usize::from(caller.len)
        && (0..candidate.len)
            .all(|index| candidate.ids[usize::from(index)] == caller.ids[usize::from(index)])
}

// Independent oracle: pop the caller's trailing filters until depths match,
// then walk both paths back toward the root comparing each shared identity.
fn pop_back_to_root_prefix(candidate: &BoundedChain, caller: &BoundedChain) -> bool {
    if candidate.len > caller.len {
        return false;
    }
    let mut candidate_len = candidate.len;
    let mut caller_len = caller.len;
    while caller_len > candidate_len {
        caller_len -= 1;
    }
    while candidate_len != 0 {
        candidate_len -= 1;
        caller_len -= 1;
        if candidate.ids[usize::from(candidate_len)] != caller.ids[usize::from(caller_len)] {
            return false;
        }
    }
    true
}

#[cfg(kani)]
fn apply_tsync(
    caller: &BoundedChain,
    threads: &mut [BoundedChain; THREADS],
    added_filter: u8,
) -> Option<usize> {
    for (index, thread) in threads.iter().enumerate() {
        if !can_sync_to(thread, caller) {
            return Some(index);
        }
    }

    if usize::from(caller.len) == MAX_PATH {
        return Some(THREADS);
    }
    let mut next = *caller;
    next.ids[usize::from(next.len)] = added_filter;
    next.len += 1;
    for thread in threads.iter_mut() {
        *thread = next;
    }
    None
}

#[cfg(kani)]
fn symbolic_chain(max_len: u8) -> BoundedChain {
    let ids: [u8; MAX_PATH] = kani::any();
    for id in ids {
        kani::assume(id < 4);
    }
    let len: u8 = kani::any();
    kani::assume(len <= max_len);
    BoundedChain { ids, len }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(8)]
fn tsync_is_append_only_on_success_and_atomic_on_divergence() {
    let caller = symbolic_chain((MAX_PATH - 1) as u8);
    let mut threads = [
        symbolic_chain((MAX_PATH - 1) as u8),
        symbolic_chain((MAX_PATH - 1) as u8),
        symbolic_chain((MAX_PATH - 1) as u8),
    ];

    let mut compatible = true;
    let mut first_divergent = THREADS;
    for index in 0..THREADS {
        let model = can_sync_to(&threads[index], &caller);
        let independent = pop_back_to_root_prefix(&threads[index], &caller);
        assert_eq!(model, independent);
        if !independent {
            compatible = false;
            if first_divergent == THREADS {
                first_divergent = index;
            }
        }
    }

    let previous = threads;
    let outcome = apply_tsync(&caller, &mut threads, 4);
    if compatible {
        assert_eq!(outcome, None);
        let mut expected = caller;
        expected.ids[usize::from(expected.len)] = 4;
        expected.len += 1;
        for index in 0..THREADS {
            assert_eq!(threads[index], expected);
            assert!(pop_back_to_root_prefix(&previous[index], &threads[index]));
        }
    } else {
        assert_eq!(outcome, Some(first_divergent));
        assert_eq!(threads, previous);
    }
}

// Identical return instructions in distinct allocations must not satisfy
// the ancestry check just because their contents match.
fn constant_filter(k: u32) -> Arc<Filter> {
    Arc::new(Filter {
        insns: vec![Insn {
            code: BPF_RET_K,
            jt: 0,
            jf: 0,
            k,
        }],
    })
}

// Enumerate every ordered pair of paths through three levels over four
// distinct Arc allocations. The two-phase transition is proved separately.
#[cfg(all(test, not(kani)))]
#[test]
fn model_prefix_matches_kernel_arc_identity() {
    let arena = [
        constant_filter(ALLOW),
        constant_filter(ALLOW),
        constant_filter(ALLOW),
        constant_filter(ALLOW),
    ];
    let mut paths = Vec::new();
    for len in 0..=MAX_PATH {
        for mut bits in 0..4usize.pow(len as u32) {
            let mut model = BoundedChain {
                ids: [0; MAX_PATH],
                len: len as u8,
            };
            let mut chain = Chain::default();
            for index in 0..len {
                let id = bits % 4;
                model.ids[index] = id as u8;
                chain.filters.push(arena[id].clone());
                bits /= 4;
            }
            paths.push((model, chain));
        }
    }
    assert_eq!(paths.len(), 85);
    for (left, a) in &paths {
        for (right, b) in &paths {
            assert_eq!(a.can_sync_to(b), can_sync_to(left, right));
            assert_eq!(a.can_sync_to(b), pop_back_to_root_prefix(left, right));
        }
    }
}

#[cfg(kani)]
fn restriction_level(verdict: u32) -> u8 {
    match verdict & ACTION {
        ALLOW => 0,
        ERRNO => 1,
        KILL_THREAD => 2,
        KILL_PROCESS => 3,
        _ => 3,
    }
}

#[cfg(kani)]
#[kani::proof]
#[kani::unwind(5)]
fn appending_a_valid_filter_verdict_never_relaxes_the_chain() {
    let actions: [u32; 3] = kani::any();
    for action in actions {
        kani::assume(valid_action(action));
    }
    let mut chain = Chain::default();
    chain.filters.push(constant_filter(actions[0]));
    chain.filters.push(constant_filter(actions[1]));
    let before = chain.evaluate(&[0; 64]);
    chain.filters.push(constant_filter(actions[2]));
    let after = chain.evaluate(&[0; 64]);
    assert!(restriction_level(after) >= restriction_level(before));
}
