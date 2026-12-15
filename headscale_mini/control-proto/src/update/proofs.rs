//! Model checks of the production decoder and update path.
//! The signature verdict is symbolic. Cryptography itself is outside this model.
use super::*;
use crate::{decode_envelope, RegisterRequest, MAX_FRAME};

#[kani::proof]
fn expiration_cannot_wrap() {
    let now: u64 = kani::any();
    let expires: u64 = kani::any();
    let expected = expires > now && u128::from(expires) <= u128::from(now) + u128::from(TTL);
    assert_eq!(fresh(expires, now).is_ok(), expected);
}

#[kani::proof]
fn page_indices_and_shift_are_bounded() {
    let total: u16 = kani::any();
    let page: u8 = kani::any();
    let entries: usize = kani::any();
    if let Ok((n, i, count)) = page_layout(total, page, entries) {
        assert!(count > 0 && count <= 32 && i < count);
        assert!((1u32 << i) != 0);
        assert!(n <= MAX_PEERS && entries <= PER_PAGE);
        assert!(i * PER_PAGE + entries <= n);
        assert_eq!(i * PER_PAGE + entries == n, i + 1 == count);
        assert!(entries == PER_PAGE || i + 1 == count);
    }
}

fn frame<const N: usize>() -> ([u8; N], usize) {
    let n: usize = kani::any();
    kani::assume(n <= N);
    (kani::any(), n)
}

#[kani::proof]
#[kani::unwind(36)]
fn registration_postcard() {
    let bytes: [u8; 230] = kani::any();
    let n = if kani::any::<bool>() { 198 } else { 230 };
    let result = decode_envelope::<RegisterRequest>(&bytes[..n], &[0; 32], |_, _, _| Ok(()));
    if let Ok(m) = result {
        assert_eq!(
            n,
            5 + 4 * 32 + 1 + 32 * usize::from(m.invite.is_some()) + 64
        );
        assert_eq!(bytes[4], RegisterRequest::PURPOSE);
    }
}

#[kani::proof]
#[kani::unwind(36)]
fn signed_update_postcard() {
    let (bytes, n) = frame::<MAX_DATAGRAM>();
    let result = decode_envelope::<SignedPeerUpdate>(&bytes[..n], &[0; 32], |_, _, _| Ok(()));
    if let Ok(m) = result {
        assert!(m.entries.len() <= PER_PAGE);
        assert_eq!(bytes[4], UPDATE);
    }
}

fn receiver(seq: u64) -> Receiver {
    Receiver {
        broker: [1; 32],
        hub: [2; 32],
        boot: [3; 32],
        seq,
        valid_until: 0,
        pending: None,
    }
}

#[kani::proof]
#[kani::unwind(36)]
fn rejected_signature_never_applies() {
    let (bytes, n) = frame::<MAX_FRAME>();
    let mut rx = receiver(kani::any());
    let before = rx.sequence();
    let rejected = decode_envelope(&bytes[..n], &rx.broker, |_, _, _| Err(Error::Signature));
    assert!(rx
        .accept_checked(rejected, kani::any(), |_| panic!(
            "unauthenticated installation"
        ))
        .is_err());
    assert_eq!(rx.sequence(), before);
    assert!(rx.pending.is_none());
}

// One whole snapshot with zero peers is the revocation path. Check the
// apply boundary, including every u64 watermark, expiry and clock value.
#[kani::proof]
#[kani::unwind(36)]
fn single_page_revocation() {
    let mut rx = receiver(kani::any());
    let before = rx.sequence();
    let now: u64 = kani::any();
    let seq: u64 = kani::any();
    let expires: u64 = kani::any();
    let signed: bool = kani::any();
    let boot: Key = kani::any();
    let hub: Key = kani::any();
    let installed: bool = kani::any();
    let verified = if signed {
        Ok(SignedPeerUpdate {
            boot,
            hub,
            seq,
            expires_unix: expires,
            total: 0,
            page: 0,
            entries: heapless::Vec::new(),
        })
    } else {
        Err(Error::Signature)
    };
    let allowed = signed
        && boot == rx.boot
        && hub == rx.hub
        && seq > before
        && expires > now
        && u128::from(expires) <= u128::from(now) + u128::from(TTL);
    let mut called = false;
    let result = rx.accept_checked(verified, now, |entries| {
        assert!(entries.is_empty());
        called = true;
        if installed {
            Ok(())
        } else {
            Err(Error::Format)
        }
    });
    assert_eq!(called, allowed);
    assert_eq!(result == Ok(true), allowed && installed);
    assert_eq!(
        rx.sequence(),
        if allowed && installed { seq } else { before }
    );
}

#[kani::proof]
#[kani::unwind(36)]
fn renewal_cannot_replace_or_roll_back_a_snapshot() {
    let seq: u64 = kani::any();
    let before: u64 = kani::any();
    let mut rx = receiver(seq);
    rx.valid_until = before;
    let now: u64 = kani::any();
    let expires_unix: u64 = kani::any();
    let expected: Key = kani::any();
    let lease = Renewal {
        hub: kani::any(),
        boot: kani::any(),
        seq: kani::any(),
        table: kani::any(),
        expires_unix,
    };
    let same = seq != 0
        && seq == lease.seq
        && lease.boot == rx.boot
        && lease.hub == rx.hub
        && expected == lease.table;
    let allowed = same
        && expires_unix > before
        && expires_unix > now
        && u128::from(expires_unix) <= u128::from(now) + u128::from(TTL);
    assert_eq!(rx.renew_checked(lease, now, expected).is_ok(), allowed);
    assert_eq!(rx.valid_until, if allowed { expires_unix } else { before });
    assert_eq!(rx.seq, seq);
}
