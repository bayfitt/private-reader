//! Published deterministic test inputs only. See tests/crypto/verify.sh.
//! These functions and test keys never enter the production broker.
#![forbid(unsafe_code)]
// The ACVP fixtures include expanded keys. The broker only uses seeds.
#![allow(deprecated)]
use ml_kem::{
    ExpandedKeyEncoding, FromSeed, MlKem768, Seed,
    kem::{Decapsulate, KeyExport, TryKeyInit},
    ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey, ExpandedDecapsulationKey},
};
use serde_json::Value;
use std::{env, fs, path::PathBuf};
use x_wing::{DecapsulationKeyRejectNonContrib, Decapsulator, TryDecapsulate};

fn load(name: &str) -> Value {
    let path = PathBuf::from(env::var_os("READER_KATS").unwrap()).join(format!("{name}.json"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn hexfield(v: &Value, name: &str) -> Vec<u8> {
    hex::decode(v[name].as_str().unwrap()).unwrap()
}
fn cases(file: &str, expected: usize, mut verify: impl FnMut(&Value, &Value)) {
    let root = load(file);
    let mut n = 0;
    for group in root["testGroups"].as_array().unwrap() {
        if group["parameterSet"]
            .as_str()
            .is_some_and(|s| !s.contains("768"))
        {
            continue;
        }
        for case in group["tests"].as_array().unwrap() {
            verify(group, case);
            n += 1;
        }
    }
    assert_eq!(n, expected, "{file} count");
    eprintln!("{file}: {n} vectors passed");
}

fn keygen(seed: &[u8], v: &Value) {
    let (dk, ek) = MlKem768::from_seed(&Seed::try_from(seed).unwrap());
    assert_eq!(ek.to_bytes().as_slice(), hexfield(v, "ek"));
    assert_eq!(dk.to_expanded_bytes().as_slice(), hexfield(v, "dk"));
}

fn encaps(ek: &EncapsulationKey, v: &Value, name: &str) {
    let m = hexfield(v, "m").as_slice().try_into().unwrap();
    let (ct, ss) = ek.encapsulate_deterministic(&m);
    assert_eq!(ct.as_slice(), hexfield(v, "c"));
    assert_eq!(ss.as_slice(), hexfield(v, name));
}

fn expanded(v: &Value) -> Option<DecapsulationKey> {
    let key = ExpandedDecapsulationKey::try_from(hexfield(v, "dk").as_slice()).ok()?;
    DecapsulationKey::from_expanded(&key).ok()
}

#[test]
#[ignore = "run tests/crypto/verify.sh for pinned vectors"]
fn mlkem768_acvp() {
    cases("keyGen", 25, |_, v| {
        keygen(&[hexfield(v, "d"), hexfield(v, "z")].concat(), v)
    });
    cases("encapDecap", 35, |g, v| {
        match g["function"].as_str().unwrap() {
            "encapsulation" => encaps(
                &EncapsulationKey::new_from_slice(&hexfield(v, "ek")).unwrap(),
                v,
                "k",
            ),
            "decapsulation" => {
                let ct = Ciphertext::try_from(hexfield(v, "c").as_slice()).unwrap();
                assert_eq!(
                    expanded(g).unwrap().decapsulate(&ct).as_slice(),
                    hexfield(v, "k")
                );
            }
            _ => panic!("unexpected ACVP function"),
        }
    });
}

#[test]
#[ignore = "run tests/crypto/verify.sh for pinned vectors"]
fn mlkem768_wycheproof() {
    cases("mlkem_768_keygen_seed_test", 100, |_, v| {
        assert_eq!(v["result"], "valid");
        keygen(&hexfield(v, "seed"), v);
    });
    cases(
        "mlkem_768_encaps_test",
        265,
        |_, v| match EncapsulationKey::new_from_slice(&hexfield(v, "ek")) {
            Ok(ek) => {
                assert_eq!(v["result"], "valid");
                encaps(&ek, v, "K");
            }
            Err(_) => assert_eq!(v["result"], "invalid"),
        },
    );
    for (file, n) in [
        ("mlkem_768_test", 201),
        ("mlkem_768_semi_expanded_decaps_test", 9),
    ] {
        cases(file, n, |_, v| {
            let dk = if let Some(seed) = v["seed"].as_str() {
                Seed::try_from(hex::decode(seed).unwrap().as_slice())
                    .ok()
                    .map(|seed| MlKem768::from_seed(&seed).0)
            } else {
                expanded(v)
            };
            let c = Ciphertext::try_from(hexfield(v, "c").as_slice());
            if let (Some(dk), Ok(c)) = (dk, c) {
                assert_eq!(v["result"], "valid");
                assert_eq!(
                    dk.encapsulation_key().to_bytes().as_slice(),
                    hexfield(v, "ek")
                );
                assert_eq!(dk.decapsulate(&c).as_slice(), hexfield(v, "K"));
            } else {
                assert_eq!(v["result"], "invalid");
            }
        });
    }
}

#[test]
#[ignore = "run tests/crypto/verify.sh for pinned vectors"]
fn dalek_wycheproof() {
    cases("x25519_test", 518, |_, v| {
        // The primitives return raw bytes even for zero output. Policy
        // rejection at the X-Wing boundary is tested below.
        assert!(v["result"] == "valid" || v["result"] == "acceptable");
        let private = hexfield(v, "private").try_into().unwrap();
        let public = hexfield(v, "public").try_into().unwrap();
        let ss = hexfield(v, "shared");
        assert_eq!(x25519_v2::x25519(private, public).as_slice(), ss);
        assert_eq!(x25519_v3::x25519(private, public).as_slice(), ss);
    });
}

#[test]
#[ignore = "run tests/crypto/verify.sh for pinned vectors"]
fn xwing_known_answers_and_noncontributory() {
    let list = load("xwing");
    assert_eq!(list.as_array().unwrap().len(), 3);
    for v in list.as_array().unwrap() {
        let seed: [u8; 32] = hexfield(v, "seed").try_into().unwrap();
        let dk = DecapsulationKeyRejectNonContrib::from(seed);
        let ek = dk.encapsulation_key();
        assert_eq!(dk.to_bytes().as_slice(), hexfield(v, "sk"));
        assert_eq!(ek.to_bytes().as_slice(), hexfield(v, "pk"));
        let (mut ct, ss) =
            ek.encapsulate_deterministic(&hexfield(v, "eseed").as_slice().try_into().unwrap());
        assert_eq!(ct.as_slice(), hexfield(v, "ct"));
        assert_eq!(ss.as_slice(), hexfield(v, "ss"));
        assert_eq!(dk.try_decapsulate(&ct).unwrap(), ss);
        ct[1088..].fill(0);
        assert!(dk.try_decapsulate(&ct).is_err());
    }
}
