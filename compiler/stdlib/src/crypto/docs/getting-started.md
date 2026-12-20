---
title: Getting started with @std/crypto
description: Hash a buffer, stream a digest, verify an HMAC, draw random bytes, encrypt with AES-GCM, and sign with Ed25519.
section: Getting started
order: 10
---

# Getting started with @std/crypto

SHA-256, SHA-384, and SHA-512 turn bytes into a fixed-size digest. Reach for `@std/crypto` when a file, frame, or token needs a fingerprint, a MAC, or derived key bytes. Hashing needs no capability; only `randomBytes` draws OS entropy and needs the `random` capability from `@std/random`.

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

`hmacSha256` authenticates a message under a key; `verifyHmac` checks a MAC and answers `false` instead of throwing on a mismatch. `randomBytes` draws fresh bytes from the operating system.

```rnx
import { hmacSha256, verifyHmac, randomBytes, HashAlgorithm, toHex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = ByteBuffer.fromString("secret");
let data = ByteBuffer.fromString("payload");
let mac = hmacSha256(key, data);
println!(verifyHmac(HashAlgorithm.Sha256, key, data, mac));
println!(toHex(mac));
println!(randomBytes(8).length());
```

The first line prints `true`. The second prints the MAC as hex, which differs on every key and message. The third prints `8`. `hkdf` and `pbkdf2` derive key bytes from input material, a salt, and caller-chosen parameters; see the API reference for their `Result` errors.

## Encrypt with AES-GCM

`generateAesGcmKey` draws a 32-byte key and `generateAesGcmNonce` a 12-byte nonce from OS entropy. `aesGcmEncrypt` returns the ciphertext and tag separately; `aesGcmDecrypt` checks the tag before releasing any plaintext. Never reuse a nonce under the same key.

```rnx
import { aesGcmEncrypt, aesGcmDecrypt, generateAesGcmKey, generateAesGcmNonce } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let key = generateAesGcmKey();
let nonce = generateAesGcmNonce();
let sealed = aesGcmEncrypt(key, nonce, ByteBuffer.fromString("abc"), ByteBuffer.fromString("ctx")).unwrap();
println!(aesGcmDecrypt(key, nonce, sealed.ciphertext, sealed.tag, ByteBuffer.fromString("ctx")).unwrap().readString(0, 3));
```

That prints `abc`. Keys are 16 or 32 bytes (AES-128 or AES-256); the `ring` backend has no AES-192, so a 24-byte key returns `Err`.

## Sign with Ed25519

`ed25519GenerateKey` returns a pair of raw bytes: the 32-byte seed secret key and the 32-byte public key. Signing is deterministic, and `ed25519Verify` never throws.

```rnx
import { ed25519GenerateKey, ed25519Sign, ed25519Verify } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let pair = ed25519GenerateKey().unwrap();
let msg = ByteBuffer.fromString("abc");
let sig = ed25519Sign(pair.secretKey, msg).unwrap();
println!(ed25519Verify(pair.publicKey, msg, sig));
println!(ed25519Verify(pair.publicKey, ByteBuffer.fromString("abd"), sig));
```

That prints `true` and then `false`.
