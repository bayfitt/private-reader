//! Single-use hybrid transport for the per-node WireGuard PSK.
//! The registration signature binds the fresh X-Wing key via its nonce.
//! The AEAD binds the exact signed lease. Neither suffix enters a UDP frame.
#![forbid(unsafe_code)]
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use control_proto::entitlement::{self, DurableLease, PathGrant, PathRecoveryRequest};
use control_proto::punch::{self, Claim, Paths, Routes};
use control_proto::{
    EndpointLease, Error, InviteRejected, Key, MAX_FRAME, Message, RegisterRequest, peer_wire,
};
use sha2::{Digest, Sha256};
use x_wing::{
    CIPHERTEXT_SIZE, Ciphertext, DecapsulationKeyRejectNonContrib as Private, Decapsulator,
    ENCAPSULATION_KEY_SIZE, Encapsulate, EncapsulationKey, KeyExport, TryDecapsulate,
};
use zeroize::{Zeroize, Zeroizing};

const SEALED: usize = 24 + 32 + 16;
const OFFER: &[u8] = b"Private Reader / registration / X-Wing-06 / v1\0";
fn commitment(key: &[u8]) -> Key {
    Sha256::new()
        .chain_update(OFFER)
        .chain_update(key)
        .finalize()
        .into()
}
fn cache_key(device_secret: &Key) -> Zeroizing<Key> {
    Zeroizing::new(
        Sha256::new()
            .chain_update(b"Private Reader / lease cache / v1\0")
            .chain_update(device_secret)
            .finalize()
            .into(),
    )
}
fn suffix(bytes: &[u8], len: usize) -> Result<(&[u8], &[u8]), Error> {
    if bytes.len() > MAX_FRAME || bytes.len() < 69 + len {
        return Err(Error::Format);
    }
    Ok(bytes.split_at(bytes.len() - len))
}
fn wrap(key: &Key, aad: &[u8], psk: &Key) -> Result<Vec<u8>, Error> {
    let mut nonce = [0u8; 24];
    getrandom::fill(&mut nonce).map_err(|_| Error::Identity)?;
    let sealed = XChaCha20Poly1305::new(key.into())
        .encrypt((&nonce).into(), Payload { msg: psk, aad })
        .map_err(|_| Error::Format)?;
    Ok([nonce.as_slice(), &sealed].concat())
}
fn unwrap_key(key: &Key, aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Key>, Error> {
    if sealed.len() != SEALED {
        return Err(Error::Format);
    }
    let nonce: &[u8; 24] = sealed[..24].try_into().map_err(|_| Error::Format)?;
    let plain = Zeroizing::new(
        XChaCha20Poly1305::new(key.into())
            .decrypt(
                nonce.into(),
                Payload {
                    msg: &sealed[24..],
                    aad,
                },
            )
            .map_err(|_| Error::Signature)?,
    );
    let key: Key = plain.as_slice().try_into().map_err(|_| Error::Format)?;
    if key == [0; 32] {
        return Err(Error::Identity);
    }
    Ok(Zeroizing::new(key))
}

pub struct Offer(Private);
pub struct VerifiedOffer {
    request: RegisterRequest,
    key: EncapsulationKey,
}
pub struct Session {
    pub lease: EndpointLease,
    pub psk: Zeroizing<Key>,
    signed: Vec<u8>,
    routes: Option<(Paths, Vec<u8>)>,
    entitlement: Option<Vec<u8>>,
}
impl Offer {
    pub fn start(mut request: RegisterRequest, signer: &Key) -> Result<(Self, Vec<u8>), Error> {
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *seed).map_err(|_| Error::Identity)?;
        let secret = Private::from(*seed);
        let key = secret.encapsulation_key().to_bytes();
        request.nonce = commitment(&key);
        let mut signed = request.sign(signer)?;
        signed.extend_from_slice(&key);
        if signed.len() > MAX_FRAME {
            return Err(Error::Format);
        }
        Ok((Self(secret), signed))
    }

    /// Attach only observations from the same sockets that will send WireGuard.
    /// The broker verifies both the signed registration and its unique nonce.
    pub fn with_paths(
        &self,
        offer: &[u8],
        signer: &Key,
        paths: Paths,
        now: u64,
    ) -> Result<Vec<u8>, Error> {
        if !paths.valid() {
            return Err(Error::Identity);
        }
        let proof = Claim {
            nonce: commitment(&self.0.encapsulation_key().to_bytes()),
            paths,
            expires: now.checked_add(punch::LIFETIME).ok_or(Error::Expired)?,
        }
        .sign(signer)?;
        punch::attach(offer, &proof)
    }

    pub fn finish(
        self,
        data: &[u8],
        pin: &Key,
        mut request: RegisterRequest,
        now: u64,
    ) -> Result<Session, Error> {
        let (data, proof) = punch::split(data)?;
        let (signed, rest) = suffix(data, CIPHERTEXT_SIZE + SEALED)?;
        let lease = EndpointLease::verify(signed, pin)?;
        request.nonce = commitment(&self.0.encapsulation_key().to_bytes());
        lease.check(&request, now)?;
        let routes = Session::verified_routes(proof, pin, &lease, signed, now)?;
        let (ct, sealed) = rest.split_at(CIPHERTEXT_SIZE);
        let ct = Ciphertext::try_from(ct).map_err(|_| Error::Format)?;
        let mut shared = self.0.try_decapsulate(&ct).map_err(|_| Error::Signature)?;
        let psk = unwrap_key(&shared.0, signed, sealed);
        shared.zeroize();
        Ok(Session {
            lease,
            psk: psk?,
            signed: signed.to_vec(),
            routes,
            entitlement: None,
        })
    }

    /// Verify that a signed invite rejection belongs to this authenticated
    /// registration offer. A rejection is meaningful only when this request
    /// actually carried an invite.
    pub fn invite_rejected(&self, data: &[u8], signer: &Key, mut request: RegisterRequest) -> bool {
        if request.invite.is_none() {
            return false;
        }
        request.nonce = commitment(&self.0.encapsulation_key().to_bytes());
        let Ok(rejected) = InviteRejected::verify(data, signer) else {
            return false;
        };
        rejected.hub == request.hub
            && rejected.machine == request.machine
            && rejected.node == request.node
            && rejected.nonce == request.nonce
    }
}
impl VerifiedOffer {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let (signed, key) = suffix(bytes, ENCAPSULATION_KEY_SIZE)?;
        let request = RegisterRequest::parse(signed)?;
        if request.nonce != commitment(key) {
            return Err(Error::Signature);
        }
        let key = EncapsulationKey::try_from(key).map_err(|_| Error::Format)?;
        Ok(Self { request, key })
    }
    pub fn parse_with_paths(bytes: &[u8], now: u64) -> Result<(Self, Option<Claim>), Error> {
        let (body, proof) = punch::split(bytes)?;
        let offer = Self::parse(body)?;
        let claim = proof
            .map(|bytes| Claim::verify(bytes, &offer.request.machine))
            .transpose()?;
        if let Some(claim) = claim {
            claim.check(&offer.request.nonce, now)?;
        }
        Ok((offer, claim))
    }
    pub fn request(&self) -> RegisterRequest {
        self.request
    }
    pub fn respond(self, lease: EndpointLease, signer: &Key, root: &Key) -> Result<Vec<u8>, Error> {
        lease.check(&self.request, lease.issued)?;
        let psk = Zeroizing::new(
            peer_wire::device_psk(root, &lease.hub, &lease.node).map_err(|_| Error::Identity)?,
        );
        let mut reply = lease.sign(signer)?;
        let (ct, mut shared) = self.key.encapsulate();
        let sealed = wrap(&shared.0, &reply, &psk);
        shared.zeroize();
        reply.extend_from_slice(&ct);
        reply.extend_from_slice(&sealed?);
        if reply.len() > MAX_FRAME {
            return Err(Error::Format);
        }
        Ok(reply)
    }
}
impl Session {
    fn verified_routes(
        proof: Option<&[u8]>,
        pin: &Key,
        lease: &EndpointLease,
        signed_lease: &[u8],
        now: u64,
    ) -> Result<Option<(Paths, Vec<u8>)>, Error> {
        let Some(proof) = proof else { return Ok(None) };
        if proof.get(4) == Some(&<PathGrant as Message>::PURPOSE) {
            let grant = PathGrant::verify(proof, pin)?;
            let request = PathRecoveryRequest {
                machine: grant.machine,
                node: grant.node,
                hub: grant.hub,
                lease_hash: grant.lease_hash,
                nonce: grant.nonce,
                issued: grant.issued,
                expires: grant.expires,
                paths: grant.paths,
            };
            if grant.machine != lease.machine
                || grant.node != lease.node
                || grant.hub != lease.hub
                || grant.lease_hash != entitlement::lease_hash(signed_lease)
            {
                return Err(Error::Identity);
            }
            return match grant.check(&request, now) {
                Ok(()) => Ok(Some((grant.paths, proof.to_vec()))),
                Err(Error::Expired) => Ok(None),
                Err(error) => Err(error),
            };
        }
        let routes = Routes::verify(proof, pin)?;
        if routes.nonce != lease.nonce
            || routes.hub != lease.hub
            || routes.node != lease.node
            || routes.expires != lease.expires
            || !routes.paths.valid()
        {
            return Err(Error::Identity);
        }
        if routes.expires <= now {
            return Ok(None);
        }
        Ok(Some((routes.paths, proof.to_vec())))
    }
    pub fn observed_paths(&self) -> Paths {
        self.routes
            .as_ref()
            .map(|(paths, _)| *paths)
            .unwrap_or_default()
    }
    /// Only the issuer can add a changed public UDP port or address.
    pub fn coordinated(&self) -> bool {
        self.routes.is_some()
    }

    pub fn is_durable(&self) -> bool {
        self.entitlement.is_some()
    }

    pub fn valid_until(&self) -> u64 {
        if self.is_durable() {
            u64::MAX
        } else {
            self.lease.expires
        }
    }

    pub fn entitlement_bytes(&self) -> Option<&[u8]> {
        self.entitlement.as_deref()
    }

    /// Bind a fresh broker response to this exact signed legacy lease.
    pub fn apply_entitlement(
        &mut self,
        raw: &[u8],
        pin: &Key,
        nonce: &Key,
        now: u64,
    ) -> Result<(), Error> {
        let grant = DurableLease::verify(raw, pin)?;
        grant.check(
            &self.lease.machine,
            &self.lease.node,
            &self.lease.hub,
            &entitlement::lease_hash(&self.signed),
            nonce,
            now,
        )?;
        self.entitlement = Some(raw.to_vec());
        Ok(())
    }

    /// Verify a durable entitlement restored beside a legacy-compatible lease.
    pub fn restore_entitlement(&mut self, raw: &[u8], pin: &Key, now: u64) -> Result<(), Error> {
        let grant = DurableLease::verify(raw, pin)?;
        grant.check(
            &self.lease.machine,
            &self.lease.node,
            &self.lease.hub,
            &entitlement::lease_hash(&self.signed),
            &grant.nonce,
            now,
        )?;
        self.entitlement = Some(raw.to_vec());
        Ok(())
    }

    pub fn recovery_request(
        &self,
        signer: &Key,
        paths: Paths,
        now: u64,
    ) -> Result<(PathRecoveryRequest, Vec<u8>), Error> {
        if !paths.valid() || paths.empty() {
            return Err(Error::Identity);
        }
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| Error::Identity)?;
        let request = PathRecoveryRequest {
            machine: self.lease.machine,
            node: self.lease.node,
            hub: self.lease.hub,
            lease_hash: entitlement::lease_hash(&self.signed),
            nonce,
            issued: now,
            expires: now
                .checked_add(entitlement::PATH_LIFETIME)
                .ok_or(Error::Expired)?,
            paths,
        };
        Ok((request, request.sign(signer)?))
    }

    pub fn apply_path_grant(
        &mut self,
        raw: &[u8],
        pin: &Key,
        request: &PathRecoveryRequest,
        now: u64,
    ) -> Result<Paths, Error> {
        let grant = PathGrant::verify(raw, pin)?;
        grant.check(request, now)?;
        self.routes = Some((grant.paths, raw.to_vec()));
        Ok(grant.paths)
    }

    /// Cache only the signed lease and a device-wrapped key after a successful dial.
    pub fn cache(&self, device: &Key) -> Result<Vec<u8>, Error> {
        let mut data = self.signed.clone();
        data.extend_from_slice(&wrap(&cache_key(device), &self.signed, &self.psk)?);
        match &self.routes {
            Some((_, proof)) => punch::attach(&data, proof),
            None => Ok(data),
        }
    }
    pub fn restore(
        bytes: &[u8],
        pin: &Key,
        device: &Key,
        expected: RegisterRequest,
        now: u64,
    ) -> Result<Self, Error> {
        Self::restore_with_entitlement(bytes, None, pin, device, expected, now)
    }

    pub fn restore_with_entitlement(
        bytes: &[u8],
        entitlement_bytes: Option<&[u8]>,
        pin: &Key,
        device: &Key,
        mut expected: RegisterRequest,
        now: u64,
    ) -> Result<Self, Error> {
        let (bytes, proof) = punch::split(bytes)?;
        let (signed, sealed) = suffix(bytes, SEALED)?;
        let lease = EndpointLease::verify(signed, pin)?;
        expected.nonce = lease.nonce;
        lease.check_identity(&expected)?;
        if entitlement_bytes.is_none() {
            lease.check(&expected, now)?;
        } else {
            lease.check_durable(&expected, now)?;
        }
        let psk = unwrap_key(&cache_key(device), signed, sealed)?;
        let routes = Self::verified_routes(proof, pin, &lease, signed, now)?;
        let mut session = Self {
            lease,
            psk,
            routes,
            signed: signed.to_vec(),
            entitlement: None,
        };
        if let Some(entitlement_bytes) = entitlement_bytes {
            session.restore_entitlement(entitlement_bytes, pin, now)?;
        }
        Ok(session)
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    fn prove_suffix_bounds(suffix_len: usize) {
        let frame_len: usize = kani::any();
        kani::assume(frame_len <= MAX_FRAME + 1);
        let frame = [0u8; MAX_FRAME + 1];
        let result = suffix(&frame[..frame_len], suffix_len);
        let minimum = 69 + suffix_len;

        if frame_len > MAX_FRAME || frame_len < minimum {
            assert!(result.is_err());
        } else {
            let (body, suffix) = result.expect("bounded suffix is present");
            assert_eq!(suffix.len(), suffix_len);
            assert_eq!(body.len(), frame_len - suffix_len);
            assert!(body.len() >= 69);
            // The response and the disk cache share one wrapped-key layout.
            // Check the downstream sub-slices without modelling the cipher.
            if suffix_len == CIPHERTEXT_SIZE + SEALED || suffix_len == SEALED {
                let (ct, sealed) = suffix.split_at(suffix_len - SEALED);
                assert!(ct.is_empty() || ct.len() == CIPHERTEXT_SIZE);
                let (nonce, ciphertext_and_tag) = sealed.split_at(24);
                let (key, tag) = ciphertext_and_tag.split_at(32);
                assert_eq!((nonce.len(), key.len(), tag.len()), (24, 32, 16));
            }
        }
    }

    #[kani::proof]
    fn x_wing_public_key_suffix_is_bounded() {
        assert_eq!(ENCAPSULATION_KEY_SIZE, 1216);
        assert!(69 + ENCAPSULATION_KEY_SIZE <= MAX_FRAME);
        prove_suffix_bounds(ENCAPSULATION_KEY_SIZE);
    }

    #[kani::proof]
    fn x_wing_ciphertext_and_sealed_key_suffix_is_bounded() {
        assert_eq!(CIPHERTEXT_SIZE, 1120);
        assert_eq!(SEALED, 72);
        assert!(69 + CIPHERTEXT_SIZE + SEALED <= MAX_FRAME);
        prove_suffix_bounds(CIPHERTEXT_SIZE + SEALED);
    }

    #[kani::proof]
    fn cached_lease_sealed_key_suffix_is_bounded() {
        assert_eq!(SEALED, 72);
        assert!(69 + SEALED <= MAX_FRAME);
        prove_suffix_bounds(SEALED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_request(invite: Option<Key>, node: Key) -> (Key, RegisterRequest) {
        let machine_secret = [0x21; 32];
        let request = RegisterRequest {
            machine: control_proto::public(&machine_secret),
            node,
            hub: [0x44; 32],
            nonce: [0; 32],
            invite,
        };
        (machine_secret, request)
    }

    #[test]
    fn signed_invite_rejection_is_bound_to_one_offer_and_request() {
        let (machine_secret, request) = test_request(Some([0x55; 32]), [0x33; 32]);
        let (offer, offer_bytes) = Offer::start(request, &machine_secret).unwrap();
        let offered = VerifiedOffer::parse(&offer_bytes).unwrap().request();
        let signer = [0x66; 32];
        let pin = control_proto::public(&signer);
        let response = InviteRejected {
            hub: offered.hub,
            machine: offered.machine,
            node: offered.node,
            nonce: offered.nonce,
        }
        .sign(&signer)
        .unwrap();

        assert!(offer.invite_rejected(&response, &pin, request));

        let (other_offer, other_bytes) = Offer::start(request, &machine_secret).unwrap();
        let other = VerifiedOffer::parse(&other_bytes).unwrap().request();
        assert_ne!(offered.nonce, other.nonce);
        assert!(!other_offer.invite_rejected(&response, &pin, request));

        let (other_machine_secret, other_request) = test_request(Some([0x55; 32]), [0x34; 32]);
        let (other_node_offer, _) = Offer::start(other_request, &other_machine_secret).unwrap();
        assert!(!other_node_offer.invite_rejected(&response, &pin, other_request));

        let mut tampered = response.clone();
        let signature_byte = tampered.len() - 1;
        tampered[signature_byte] ^= 1;
        assert!(!offer.invite_rejected(&tampered, &pin, request));

        let (no_invite_secret, no_invite_request) = test_request(None, [0x33; 32]);
        let (no_invite_offer, _) = Offer::start(no_invite_request, &no_invite_secret).unwrap();
        assert!(!no_invite_offer.invite_rejected(&response, &pin, no_invite_request));
    }

    #[test]
    fn signed_mobile_paths_are_bound_to_one_fresh_offer() {
        let (device, request) = test_request(Some([0x55; 32]), [0x33; 32]);
        let (offer, raw) = Offer::start(request, &device).unwrap();
        let mut paths = Paths::default();
        paths.add("192.0.2.1:49122".parse().unwrap()).unwrap();
        paths.add("[2001:db8::5]:58104".parse().unwrap()).unwrap();
        let extended = offer.with_paths(&raw, &device, paths, 100).unwrap();
        let (_, proof) = VerifiedOffer::parse_with_paths(&extended, 101).unwrap();
        assert_eq!(proof.unwrap().paths, paths);
        assert!(VerifiedOffer::parse_with_paths(&extended, 120).is_err());
        assert!(offer.with_paths(&raw, &device, paths, u64::MAX).is_err());
        let forged = offer.with_paths(&raw, &[7; 32], paths, 100).unwrap();
        assert!(VerifiedOffer::parse_with_paths(&forged, 101).is_err());
        let (_, fresh) = Offer::start(request, &device).unwrap();
        let spliced = punch::attach(&fresh, punch::split(&extended).unwrap().1.unwrap()).unwrap();
        assert!(VerifiedOffer::parse_with_paths(&spliced, 101).is_err());
        assert!(
            VerifiedOffer::parse_with_paths(&raw, 101)
                .unwrap()
                .1
                .is_none()
        );
    }

    #[test]
    fn signed_route_survives_sealing_and_rejects_tampering_or_cross_lease_reuse() {
        let (device, request) = test_request(None, [0x33; 32]);
        let (offer, raw) = Offer::start(request, &device).unwrap();
        let verified = VerifiedOffer::parse(&raw).unwrap();
        let req = verified.request();
        let signer = [0x66; 32];
        let pin = control_proto::public(&signer);
        let lease = EndpointLease {
            machine: req.machine,
            node: req.node,
            hub: req.hub,
            nonce: req.nonce,
            assigned: [100, 64, 0, 2],
            endpoint: "192.0.2.20:51820".parse().unwrap(),
            issued: 101,
            expires: 200,
        };
        let mut paths = Paths::default();
        paths.add("192.0.2.20:52777".parse().unwrap()).unwrap();
        let routes = Routes {
            hub: req.hub,
            node: req.node,
            nonce: req.nonce,
            expires: lease.expires,
            paths,
        };
        let reply = verified.respond(lease, &signer, &[0x12; 32]).unwrap();
        let extended = punch::attach(&reply, &routes.sign(&signer).unwrap()).unwrap();
        let received = offer.finish(&extended, &pin, request, 102).unwrap();
        assert!(received.coordinated());
        let mut cache = received.cache(&device).unwrap();
        let restored = Session::restore(&cache, &pin, &device, request, 150).unwrap();
        assert_eq!(restored.observed_paths(), paths);
        assert_eq!(*received.psk, *restored.psk);
        assert!(Session::restore(&cache, &pin, &device, request, 200).is_err());
        let body = punch::split(&cache).unwrap().0;
        for altered in [
            Routes {
                hub: [3; 32],
                ..routes
            },
            Routes {
                node: [4; 32],
                ..routes
            },
            Routes {
                nonce: [5; 32],
                ..routes
            },
            Routes {
                expires: 201,
                ..routes
            },
        ] {
            let wrong = punch::attach(body, &altered.sign(&signer).unwrap()).unwrap();
            assert!(Session::restore(&wrong, &pin, &device, request, 150).is_err());
        }
        *cache.last_mut().unwrap() ^= 1;
        assert!(Session::restore(&cache, &pin, &device, request, 150).is_err());
    }
}
