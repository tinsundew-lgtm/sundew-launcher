"""Sign exact UTF-8 manifest bytes with Ed25519; never writes the private key to disk.
Requires Python 3.11+ and cryptography (see UPDATE-SIGNING.md).
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tomllib

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey

ASSET = "LimeCraft-launcher-windows-x64.exe"
ROOT = Path(__file__).resolve().parent.parent


def anchor():
    source = (ROOT / "src" / "core" / "self_update.rs").read_text(encoding="utf-8")
    matches = re.findall(r'const\s+TRUSTED_UPDATE_KEY_HEX\s*:\s*&str\s*=\s*"([^"]*)"\s*;', source)
    if len(matches) != 1 or not re.fullmatch(r"[0-9a-f]{64}", matches[0]):
        raise ValueError("Configure and independently verify TRUSTED_UPDATE_KEY_HEX first; refusing unsigned/unanchored release")
    return bytes.fromhex(matches[0])


def manifest_bytes(payload, version):
    return json.dumps({"schema": "limecraft-update-v1", "version": version,
                       "artifact": ASSET, "size": len(payload),
                       "sha256": hashlib.sha256(payload).hexdigest()},
                      separators=(",", ":"), ensure_ascii=True).encode("utf-8")


def verify(payload, raw, signature, public, version):
    if not 0 < len(payload) <= 200 * 1024 * 1024 or len(raw) > 4096:
        raise ValueError("Invalid payload/manifest size")
    Ed25519PublicKey.from_public_bytes(public).verify(signature, raw)
    # Signer emits a single deterministic encoding; updater verifies exact signed bytes.
    if raw != manifest_bytes(payload, version):
        raise ValueError("Manifest does not match expected artifact, version, size and SHA256")


def self_test():
    # Public RFC 8032 vector, not a release key. No random keys are generated.
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"))
    public = key.public_key().public_bytes_raw()
    payload = b"MZtest update"
    raw = manifest_bytes(payload, "v2.0.0")
    signature = key.sign(raw)
    verify(payload, raw, signature, public, "v2.0.0")
    for args in [(payload + b"x", raw, signature, public, "v2.0.0"),
                 (payload, raw, signature, public, "v3.0.0"),
                 (payload, raw + b"\n", signature, public, "v2.0.0"),
                 (payload, raw, bytes(64), public, "v2.0.0")]:
        try:
            verify(*args)
        except Exception:
            continue
        raise AssertionError("Tampered update accepted")
    print("Signing format self-test passed (public RFC test vector only)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifact", type=Path)
    parser.add_argument("--verify", action="store_true", help="Verify existing sidecars; no private key needed")
    parser.add_argument("--public-key", type=Path, help="Print raw hex from PUBLIC Ed25519 PEM only")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    if args.public_key:
        public = serialization.load_pem_public_key(args.public_key.read_bytes())
        if not isinstance(public, Ed25519PublicKey):
            raise ValueError("Not an Ed25519 public key")
        print(public.public_bytes_raw().hex())
        return
    if args.artifact is None or args.artifact.name != ASSET:
        raise ValueError(f"--artifact must name {ASSET}")
    public = anchor()
    with (ROOT / "Cargo.toml").open("rb") as file:
        version = "v" + tomllib.load(file)["package"]["version"]
    if not re.fullmatch(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version):
        raise ValueError("Only canonical stable vMAJOR.MINOR.PATCH releases may be signed")
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ.get("GITHUB_REF_NAME") != version:
        raise ValueError("Git tag must equal Cargo.toml version")
    payload = args.artifact.read_bytes()
    manifest_file = args.artifact.with_name(ASSET + ".manifest.json")
    signature_file = args.artifact.with_name(ASSET + ".manifest.sig")
    if args.verify:
        raw = manifest_file.read_bytes()
        text = signature_file.read_text(encoding="ascii")
        if not re.fullmatch(r"[0-9a-f]{128}", text):
            raise ValueError("Signature must be 128 lowercase hex characters, no newline")
        signature = bytes.fromhex(text)
    else:
        pem = os.environ.pop("LIMECRAFT_UPDATE_SIGNING_KEY", "")
        if not pem:
            raise ValueError("Missing LIMECRAFT_UPDATE_SIGNING_KEY secret (unencrypted Ed25519 PKCS#8 PEM)")
        private = serialization.load_pem_private_key(pem.encode("ascii"), password=None)
        del pem
        if not isinstance(private, Ed25519PrivateKey) or private.public_key().public_bytes_raw() != public:
            raise ValueError("Signing key does not match the reviewed, pinned public key")
        raw = manifest_bytes(payload, version)
        signature = private.sign(raw)
        del private
    verify(payload, raw, signature, public, version)
    if not args.verify:
        manifest_file.write_bytes(raw)
        signature_file.write_bytes(signature.hex().encode("ascii"))
    print(f"Verified Ed25519 manifest: {version}, {len(payload)} bytes, {ASSET}")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        # Do not print key material or cryptography parser details.
        print(f"Update signing failed: {type(error).__name__}" if not isinstance(error, ValueError)
              else f"Update signing failed: {error}", file=sys.stderr)
        sys.exit(1)
