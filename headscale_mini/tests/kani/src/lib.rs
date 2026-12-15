#[path = "../../../src/slots.rs"]
mod slots;

#[path = "../../../reader-kem/src/lib.rs"]
mod reader_kem;

#[cfg(kani)]
mod rendezvous {
    use control_proto::{
        MAX_FRAME,
        punch::{self, Claim, Paths},
    };

    /// Arbitrary frame size (including one byte oversized), extension tag
    /// present, and every possible two-byte inner length. The split routine
    /// never reads the opaque message bodies or interprets their signatures.
    #[kani::proof]
    #[kani::unwind(6)]
    fn signed_path_frame_bounds() {
        let len: usize = kani::any();
        kani::assume(len <= MAX_FRAME + 1);
        let inner: u16 = kani::any();
        let mut buf = [0u8; MAX_FRAME + 1];
        buf[..4].copy_from_slice(b"RVP1");
        buf[4..6].copy_from_slice(&inner.to_be_bytes());
        let n = inner as usize;
        let parts = punch::split(&buf[..len]);
        if len < 4 {
            assert!(matches!(parts, Ok((_, None))));
        } else if n < 69 || len < 6 + n + 69 || len > MAX_FRAME {
            assert!(parts.is_err());
        } else {
            let (body, Some(signature)) = parts.unwrap() else {
                unreachable!()
            };
            assert_eq!(body.len(), n);
            assert_eq!(body.len() + signature.len() + 6, len);
            assert!(signature.len() >= 69);
        }
    }

    /// Exercise the actual expiration check across all u64 clocks and test
    /// mismatches between the offer and the phone's signed path claim.
    #[kani::proof]
    #[kani::unwind(35)]
    fn signed_path_expiry_never_wraps() {
        let now = kani::any::<u64>();
        let expires = kani::any::<u64>();
        let same = kani::any::<bool>();
        let claim = Claim {
            nonce: [1; 32],
            expires,
            paths: Paths::default(),
        };
        let expected = if same { [1; 32] } else { [2; 32] };
        assert_eq!(
            claim.check(&expected, now).is_ok(),
            same && now < expires && expires <= now.saturating_add(punch::LIFETIME + 15)
        );
    }
}
