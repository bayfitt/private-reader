#!/usr/bin/env python3
"""Mint isolated, *disposable* test invites. The output must stay private.

A fresh kit is required on each full run. Pass the signing script to mint three single-use APKs. Nothing is deployed.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys


def run(*args):
    proc = sp.run(args, check=True, capture_output=True, text=True)
    return proc.stdout.strip()


def provision(path, build, mint, golden, script=None):
    os.umask(0o077)
    path.mkdir(mode=0o700)
    admin,probe=build/"asterinas",build/"arti-probe"
    keys,broker=path/"keys",path/"reader"
    shutil.copyfile(golden,path/"golden.json")
    shutil.copy2(mint,path/"mint")
    root=path/"root"
    run(mint,"new-root",root)
    node=run(admin,"hub-init",keys)
    run(admin,"init",broker)
    initial=run(mint,"new-discovery",path/"provision.auth")
    cfg={"hub_key":node,"endpoint":"10.0.2.2:51820","sync_bind":"10.0.2.15:9000",
         "sync_hub":"10.0.2.2:51820","discovery":[initial]}
    config=broker/"config.json"
    config.write_text(json.dumps(cfg))
    run(admin,"pair-hub",broker,keys)
    run(admin,"check-pair",broker,keys)
    run(probe,"provision-onion",broker)
    tokens=set()
    secrets=set()
    for name in ("native","arm64-v8a","x86_64","wrong"):
        args=[admin,broker,root,"1",path/name,"[2001:db8:421::1]:51820","10.0.2.2:51820"]
        if script is None or name=="native":
            run(mint,"issue",*args)
        else:
            env=os.environ.copy()
            env["GPU_READER_ABI"]="arm64-v8a" if name=="arm64-v8a" else "x86_64"
            if name=="arm64-v8a":
                env["GPU_READER_TARGET_DIR"]=str(Path(env["GPU_READER_TARGET_DIR"]).parent/"arm")
            sp.run([script,*args],env=env,check=True)
            apk,=(path/name).glob("*.apk")
            import zipfile
            with zipfile.ZipFile(apk) as z:
                assert z.read("assets/bootstrap.json")==(path/name/"bootstrap.json").read_bytes()
        item=path/name/"bootstrap.json"
        run(mint,"check",item)
        bundle=json.loads(item.read_bytes())
        assert bundle["max_uses"]==1 and bundle["token"] and bundle["discovery_key"]
        serial = hashlib.sha256(("reader-"+bundle["token"]).encode("ascii")).hexdigest()[:24].upper()
        assert bundle["serial"] == serial
        if script is not None and name != "native":
            assert apk.name.endswith("-"+serial+".apk")
        tokens.add(bundle["token"])
        secrets.add(bundle["discovery_key"])
    assert len(tokens)==len(secrets)==4
    # Remove only the final discovery pubkey. This APK retains its valid
    # signed bundle and unused pre-auth token, isolating Tor authorization.
    cfg=json.loads(config.read_text())
    assert len(set(cfg["discovery"]))==5
    cfg["discovery"]=cfg["discovery"][1:-1]
    config.write_text(json.dumps(cfg))
    run(admin,"check",broker)
    run(admin,"pack-raw",broker,path/"reader.slots")
    print("Fresh kit: four distinct signed invitations, one intentionally absent discovery key")


if __name__=="__main__":
    provision(*(Path(p).resolve() for p in sys.argv[1:]))
