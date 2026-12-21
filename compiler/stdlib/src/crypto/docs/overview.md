---
title: Hashes, MACs, and key derivation
description: SHA-256/384/512 digests, HMAC, HKDF, PBKDF2, hex helpers, OS entropy, AES-GCM, and Ed25519 over ByteBuffer.
section: Overview
order: 0
---

# Hashes, MACs, key derivation, AES-GCM, and Ed25519

`@std/crypto` hashes bytes with SHA-256, SHA-384, and SHA-512 (FIPS 180-4), authenticates them with HMAC (RFC 2104), derives keys with HKDF (RFC 5869) and PBKDF2 (RFC 8018), draws OS entropy through `@std/random`, encrypts with AES-GCM (NIST SP 800-38D), and signs with Ed25519 (RFC 8032). Hashing and the KDFs are pure computation and need no capability; the random functions need the `random` capability that `@std/random` declares. AES-GCM and Ed25519 run in the runtime over the `ring` crate; on targets without that backend (freestanding, wasm) they return `Err` instead of a made-up answer.

Primary names follow WebCrypto's subtle verbs (`digest`, `encrypt`, `decrypt`, `sign`, `verify`, `generateKey`, `deriveKey`) with synchronous, raw-key signatures. There are no `CryptoKey` objects, no `importKey` or `exportKey`, no RSA, and no `Promise` wrapping: keys are raw `ByteBuffer` bytes and algorithm choices are enums such as `CipherAlgorithm.AesGcm` and `SignAlgorithm.Ed25519`. Older per-algorithm names remain as deprecated aliases.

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

`hmac` takes a `HashAlgorithm` for any of the three hashes. The common case goes through `sign` and `verify` with `SignAlgorithm.HmacSha256`; `verify` never throws, so a bad MAC is a failed check. `deriveKey(DeriveAlgorithm.Hkdf, ...)` is HKDF with SHA-256, while `pbkdf2` keeps its own name and iteration count. Both take their salt, info, iterations, and output length from the caller and return a `Result` for out-of-range parameters.

```rnx
import { sign, verify, SignAlgorithm, toHex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = ByteBuffer.fromString("key");
let data = ByteBuffer.fromString("abc");
let mac = sign(SignAlgorithm.HmacSha256, key, data);
println!(verify(SignAlgorithm.HmacSha256, key, mac, data));
println!(toHex(mac).length());
```

That prints `true` and `64`.

## Hex and random bytes

`toHex` and `fromHex` convert between bytes and hex text; `fromHex` returns a `Result` and accepts upper- and lowercase. `randomBytes` and `fillRandomBytes` draw from the operating system through `@std/random`, never silently fall back to predictable bytes, and throw on entropy failure: on a target with no entropy source (freestanding builds, where every draw returns 0) they detect three zero draws in a row and throw `crypto: no entropy source available on this target` instead of filling the buffer with zeros. `randomUUID` draws its sixteen bytes the same way and formats them as an RFC 4122 version 4 UUID.

```rnx
import { fromHex, toHex, randomBytes, randomUUID } from "@std/crypto";

println!(toHex(fromHex("0aFF").unwrap()));
println!(randomBytes(16).length());
println!(randomUUID().length());
```

Keys from `randomBytes` are raw bytes in a `ByteBuffer`. Storing, rotating, and wiping them is your program's job; buffer contents are not zeroed on drop. For seeded streams that replay in tests, use `Rng` from `@std/random` instead.

## AES-GCM encryption

`encrypt(CipherAlgorithm.AesGcm, key, nonce, plaintext, aad)` returns the ciphertext and its 16-byte tag as separate buffers in an `AesGcmCiphertext`. Keys are 16 bytes (AES-128) or 32 bytes (AES-256); a 24-byte AES-192 key is rejected because the `ring` backend offers only those two sizes. The nonce is exactly 12 bytes and must never be reused under the same key: reuse collapses GCM's security for that key. Draw a fresh one per message with `generateAesGcmNonce`, and a fresh key with `generateKey(KeyAlgorithm.AesGcm256)` when you need one. The optional AAD is authenticated but not encrypted. `decrypt` returns `Err` on any authentication failure and releases no plaintext.

```rnx
import { encrypt, decrypt, CipherAlgorithm, generateKey, KeyAlgorithm, generateAesGcmNonce } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = generateKey(KeyAlgorithm.AesGcm256);
let nonce = generateAesGcmNonce();
let sealed = encrypt(CipherAlgorithm.AesGcm, key, nonce, ByteBuffer.fromString("abc"), null).unwrap();
println!(decrypt(CipherAlgorithm.AesGcm, key, nonce, sealed.ciphertext, sealed.tag, null).unwrap().readString(0, 3));
```

That prints `abc`.

## Ed25519 signatures

`generateEd25519KeyPair` returns an `Ed25519KeyPair` record: a 32-byte seed `secret` and the matching 32-byte `publicKey`. It keeps its own name instead of folding into `generateKey`, because a pair is not a single raw key. Signing and verifying go through `sign` and `verify` with `SignAlgorithm.Ed25519`: `sign` returns a deterministic 64-byte signature (and throws on a bad key or a missing backend), while `verify` answers `true` or `false` without throwing, so a bad signature is a failed check.

```rnx
import { generateEd25519KeyPair, sign, verify, SignAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let pair = generateEd25519KeyPair().unwrap();
let msg = ByteBuffer.fromString("abc");
let sig = sign(SignAlgorithm.Ed25519, pair.secret, msg);
println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, msg));
```

That prints `true`. Keep the seed secret; the public key is safe to publish.

## Async variants

`encryptAsync`, `decryptAsync`, `signAsync`, `verifyAsync`, `deriveKeyAsync`, and `pbkdf2Async` take the same parameters as their sync primaries and return a `Promise` for the same result type. Each runs the sync primary on a pooled thread from `@std/sync`, so awaiting one does not block the caller's thread on CPU-heavy work. A `Result` from the sync primary stays a `Result` payload inside the promise; a throw from `sign` rejects instead. On targets where thread spawning is unavailable (freestanding, wasm), the spawn fails and the variant runs the sync primary inline, settling the same way.

```rnx
import { encryptAsync, decryptAsync, CipherAlgorithm, AesGcmCiphertext, generateKey, KeyAlgorithm, generateAesGcmNonce } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = generateKey(KeyAlgorithm.AesGcm256);
let nonce = generateAesGcmNonce();
let r: Result<Result<AesGcmCiphertext, String>, String> = encryptAsync(CipherAlgorithm.AesGcm, key, nonce, ByteBuffer.fromString("abc"), null).wait();
let sealed = r.unwrap().unwrap();
let opened: Result<ByteBuffer, String> = decryptAsync(CipherAlgorithm.AesGcm, key, nonce, sealed.ciphertext, sealed.tag, null).wait().unwrap();
println!(opened.unwrap().length());
```

That prints `3`.

## Guide

[Getting started](getting-started) runs the digest, streaming, and random paths end to end.
