---
title: Hashes, MACs, and key derivation
description: SHA-256/384/512 digests, HMAC, HKDF, PBKDF2, hex helpers, OS entropy, AES-GCM, and Ed25519 over ByteBuffer.
section: Overview
order: 0
---

# Hashes, MACs, key derivation, AES-GCM, and Ed25519

`@std/crypto` hashes bytes with SHA-256, SHA-384, and SHA-512 (FIPS 180-4), authenticates them with HMAC (RFC 2104), derives keys with HKDF (RFC 5869) and PBKDF2 (RFC 8018), draws OS entropy through `@std/random`, encrypts with AES-GCM (NIST SP 800-38D), and signs with Ed25519 (RFC 8032). Hashing and the KDFs are pure computation and need no capability; the random functions need the `random` capability that `@std/random` declares. AES-GCM and Ed25519 run in the runtime over the `ring` crate; on targets without that backend (freestanding, wasm) they return `Err` instead of a made-up answer.

## Digests

`digest(algorithm, data)` returns a `Result`; the `sha256`, `sha384`, and `sha512` one-shots return raw bytes directly, and the `...Hex` forms return lowercase hex. `sha256HexText` hashes the UTF-8 bytes of a string.

```rnx
import { sha256HexText, sha512Hex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

println!(sha256HexText("abc"));
println!(sha512Hex(ByteBuffer.fromString("abc")));
```

The first line prints `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`.

## Streaming

`Hasher` hashes a stream fed in pieces. `finish` returns the digest and resets the state, so one hasher can hash the next input right away.

```rnx
import { Hasher, HashAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let h = new Hasher(HashAlgorithm.Sha256);
h.update(ByteBuffer.fromString("ab"));
h.update(ByteBuffer.fromString("c"));
println!(h.finishHex());
```

Pieces may split the input at any byte, including inside a block. The result matches the one-shot digest of the concatenated input.

## HMAC and key derivation

`hmac` takes a `HashAlgorithm`; `hmacSha256` is the common case. `verifyHmac` never throws: a bad MAC is a failed check. `hkdf` and `pbkdf2` take their salt, info, iteration count, and output length from the caller and return a `Result` for out-of-range parameters.

```rnx
import { hmacSha256, verifyHmac, HashAlgorithm, toHex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = ByteBuffer.fromString("key");
let data = ByteBuffer.fromString("abc");
let mac = hmacSha256(key, data);
println!(verifyHmac(HashAlgorithm.Sha256, key, data, mac));
println!(toHex(mac).length());
```

That prints `true` and `64`.

## Hex and random bytes

`toHex` and `fromHex` convert between bytes and hex text; `fromHex` returns a `Result` and accepts upper- and lowercase. `randomBytes` and `fillRandomBytes` draw from the operating system through `@std/random`, never silently fall back to predictable bytes, and throw on entropy failure: on a target with no entropy source (freestanding builds, where every draw returns 0) they detect three zero draws in a row and throw `crypto: no entropy source available on this target` instead of filling the buffer with zeros.

```rnx
import { fromHex, toHex, randomBytes } from "@std/crypto";

println!(toHex(fromHex("0aFF").unwrap()));
println!(randomBytes(16).length());
```

Keys from `randomBytes` are raw bytes in a `ByteBuffer`. Storing, rotating, and wiping them is your program's job; buffer contents are not zeroed on drop. For seeded streams that replay in tests, use `Rng` from `@std/random` instead.

## AES-GCM encryption

`aesGcmEncrypt(key, nonce, plaintext, aad)` returns the ciphertext and its 16-byte tag as separate buffers in an `AesGcmCiphertext`. Keys are 16 bytes (AES-128) or 32 bytes (AES-256); a 24-byte AES-192 key is rejected because the `ring` backend offers only those two sizes. The nonce is exactly 12 bytes and must never be reused under the same key: reuse collapses GCM's security for that key. Draw a fresh one per message with `generateAesGcmNonce`, and a fresh key with `generateAesGcmKey` when you need one. The optional AAD is authenticated but not encrypted. `aesGcmDecrypt` returns `Err` on any authentication failure and releases no plaintext.

```rnx
import { aesGcmEncrypt, aesGcmDecrypt, generateAesGcmKey, generateAesGcmNonce } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = generateAesGcmKey();
let nonce = generateAesGcmNonce();
let sealed = aesGcmEncrypt(key, nonce, ByteBuffer.fromString("abc"), null).unwrap();
println!(aesGcmDecrypt(key, nonce, sealed.ciphertext, sealed.tag, null).unwrap().readString(0, 3));
```

That prints `abc`.

## Ed25519 signatures

`ed25519GenerateKey` returns an `Ed25519KeyPair`: a 32-byte seed secret key and the matching 32-byte public key. `ed25519PublicKey` derives the public key from a seed, `ed25519Sign` returns a deterministic 64-byte signature, and `ed25519Verify` answers `true` or `false` without throwing, so a bad signature is a failed check.

```rnx
import { ed25519GenerateKey, ed25519Sign, ed25519Verify } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let pair = ed25519GenerateKey().unwrap();
let msg = ByteBuffer.fromString("abc");
let sig = ed25519Sign(pair.secretKey, msg).unwrap();
println!(ed25519Verify(pair.publicKey, msg, sig));
```

That prints `true`. Keep the seed secret; the public key is safe to publish.

## Guide

[Getting started](getting-started) runs the digest, streaming, and random paths end to end.
