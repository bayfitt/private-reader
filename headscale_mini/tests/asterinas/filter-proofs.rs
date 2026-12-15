// SPDX-License-Identifier: MPL-2.0
// Appended to a temporary copy of the unmodified Asterinas filter module.
// No cfg replacements, disabled assertions or stubs.
extern crate alloc;

#[kani::proof]
fn jumps_are_forward_and_in_range() {
    let pc: usize = kani::any();
    let offset: usize = kani::any();
    let count: usize = kani::any();
    let mathematical = pc as u128 + 1 + offset as u128;
    let target = checked_target(pc, offset, count);
    assert_eq!(target.is_some(), mathematical < count as u128);
    if let Some(dest) = target {
        assert!(pc < dest && dest < count);
        assert_eq!(dest as u128, mathematical);
    }
}

#[kani::proof]
fn action_set_is_closed() {
    let value: u32 = kani::any();
    assert_eq!(
        valid_action(value),
        matches!(
            value,
            0 | 0x8000_0000 | 0x7fff_0000 | 0x0005_0000..=0x0005_ffff
        )
    );
}

// Fixed lengths keep the SAT problems separate. Unaligned frames have
// their own proof. All bytes and all 64 syscall data bytes are symbolic.
fn verify_program<const N: usize>() {
    let bytes: [u8; N] = kani::any();
    let data: [u8; 64] = kani::any();
    if let Ok(filter) = Filter::new(&bytes) {
        let verdict = filter.run(&data);
        assert!(valid_action(verdict));
        assert!(
            filter
                .insns
                .iter()
                .any(|insn| insn.code == BPF_RET_K && insn.k == verdict)
        );
    }
}

#[kani::proof]
#[kani::unwind(2)]
fn one_instruction() {
    verify_program::<8>()
}

#[kani::proof]
#[kani::unwind(3)]
fn two_instructions() {
    verify_program::<16>()
}

#[kani::proof]
#[kani::unwind(4)]
fn three_instructions() {
    verify_program::<24>()
}

#[kani::proof]
#[kani::unwind(2)]
fn incomplete_or_empty() {
    let bytes: [u8; 24] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len() && (len == 0 || !len.is_multiple_of(8)));
    assert!(Filter::new(&bytes[..len]).is_err());
}

use alloc::vec;

// The instruction array is a known-valid cBPF rule. This bypasses parsing so
// this harness isolates the production interpreter's conditional rule path.
fn syscall_rule(number: u32, action: u32) -> Filter {
    Filter {
        insns: vec![
            Insn {
                code: BPF_LD_W_ABS,
                jt: 0,
                jf: 0,
                k: 0,
            },
            Insn {
                code: BPF_JMP_JEQ_K,
                jt: 0,
                jf: 1,
                k: number,
            },
            Insn {
                code: BPF_RET_K,
                jt: 0,
                jf: 0,
                k: action,
            },
            Insn {
                code: BPF_RET_K,
                jt: 0,
                jf: 0,
                k: SECCOMP_RET_ALLOW,
            },
        ],
    }
}

#[kani::proof]
#[kani::unwind(5)]
fn real_filter_rule_evaluates_syscall_number() {
    let number = kani::any::<u32>();
    let mut data = [0; 64];
    data[..4].copy_from_slice(&number.to_ne_bytes());
    let filter = syscall_rule(42, SECCOMP_RET_ERRNO | 13);
    let expected = if number == 42 {
        SECCOMP_RET_ERRNO | 13
    } else {
        SECCOMP_RET_ALLOW
    };
    assert_eq!(filter.run(&data), expected);
}
