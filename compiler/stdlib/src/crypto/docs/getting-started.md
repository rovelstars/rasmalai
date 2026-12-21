---
title: Getting started with @std/crypto
description: Hash a buffer, stream a digest, verify an HMAC, draw random bytes, encrypt with AES-GCM, and sign with Ed25519.
section: Getting started
order: 10
---

# Getting started with @std/crypto

SHA-256, SHA-384, and SHA-512 turn bytes into a fixed-size digest. Reach for `@std/crypto` when a file, frame, or token needs a fingerprint, a MAC, or derived key bytes. Hashing needs no capability; only the random functions (`randomBytes`, `generateKey`, `randomUUID`) draw OS entropy and need the `random` capability from `@std/random`.

## One-shot digests

`sha256` returns 32 raw bytes. `sha256Hex` returns the same digest as 64 lowercase hex characters, and `sha256HexText` hashes the UTF-8 bytes of a string.

```rnx
import { sha256Hex, sha256HexText, sha384Hex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

println!(sha256Hex(ByteBuffer.fromString("abc")));
println!(sha256HexText("abc"));
println!(sha384Hex(ByteBuffer.fromString("abc")));
```

Run with `rnx run src/main.rnx`; this prints the SHA-256 of `abc` twice (`ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`) and then the 96-character SHA-384 of `abc`.

## Streaming with Hasher

Feed a `Hasher` in pieces when the input arrives in chunks. `finishHex` returns the digest and resets the state for the next input.

```rnx
import { Hasher, HashAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let h = new Hasher(HashAlgorithm.Sha512);
h.update(ByteBuffer.fromString("ab"));
h.update(ByteBuffer.fromString("c"));
println!(h.finishHex());
```

That prints the SHA-512 of `abc`. Splitting at any byte, including inside a 128-byte block, gives the same digest as the one-shot form.

## MACs, derivation, and entropy

`sign` with `SignAlgorithm.HmacSha256` authenticates a message under a key; `verify` checks a MAC and answers `false` instead of throwing on a mismatch. `randomBytes` draws fresh bytes from the operating system, and `randomUUID` formats sixteen such bytes as a version 4 UUID.

```rnx
import { sign, verify, SignAlgorithm, randomBytes, randomUUID, toHex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = ByteBuffer.fromString("secret");
let data = ByteBuffer.fromString("payload");
let mac = sign(SignAlgorithm.HmacSha256, key, data);
println!(verify(SignAlgorithm.HmacSha256, key, mac, data));
println!(toHex(mac));
println!(randomBytes(8).length());
println!(randomUUID().length());
```

The first line prints `true`. The second prints the MAC as hex, which differs on every key and message. The third prints `8`, and the fourth prints `36`. `deriveKey` (HKDF with SHA-256) and `pbkdf2` derive key bytes from input material, a salt, and caller-chosen parameters; see the API reference for their `Result` errors.

## Encrypt with AES-GCM

`generateKey(KeyAlgorithm.AesGcm256)` draws a 32-byte key and `generateAesGcmNonce` a 12-byte nonce from OS entropy. `encrypt` with `CipherAlgorithm.AesGcm` returns the ciphertext and tag separately; `decrypt` checks the tag before releasing any plaintext. Never reuse a nonce under the same key.

```rnx
import { encrypt, decrypt, CipherAlgorithm, generateKey, KeyAlgorithm, generateAesGcmNonce } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = generateKey(KeyAlgorithm.AesGcm256);
let nonce = generateAesGcmNonce();
let sealed = encrypt(CipherAlgorithm.AesGcm, key, nonce, ByteBuffer.fromString("abc"), ByteBuffer.fromString("ctx")).unwrap();
println!(decrypt(CipherAlgorithm.AesGcm, key, nonce, sealed.ciphertext, sealed.tag, ByteBuffer.fromString("ctx")).unwrap().readString(0, 3));
```

That prints `abc`. Keys are 16 or 32 bytes (AES-128 or AES-256); the `ring` backend has no AES-192, so a 24-byte key returns `Err`.

## Sign with Ed25519

`generateEd25519KeyPair` returns a pair of raw bytes in an `Ed25519KeyPair` record: the 32-byte seed `secret` and the 32-byte `publicKey`. Signing goes through `sign` with `SignAlgorithm.Ed25519` and is deterministic; `verify` never throws.

```rnx
import { generateEd25519KeyPair, sign, verify, SignAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let pair = generateEd25519KeyPair().unwrap();
let msg = ByteBuffer.fromString("abc");
let sig = sign(SignAlgorithm.Ed25519, pair.secret, msg);
println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, msg));
println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, ByteBuffer.fromString("abd")));
```

That prints `true` and then `false`.
