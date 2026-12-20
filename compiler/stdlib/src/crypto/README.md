# @std/crypto

SHA-256/384/512 digests, HMAC, HKDF, PBKDF2, hex helpers, OS entropy, AES-GCM encryption, and Ed25519 signatures over `ByteBuffer`.

```rnx
import { Hasher, HashAlgorithm, sha256HexText } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";

let h = new Hasher(HashAlgorithm.Sha256);
h.update(ByteBuffer.fromString("ab"));
h.update(ByteBuffer.fromString("c"));
println!(h.finishHex() == sha256HexText("abc"));
```

Read the [overview](/docs/@std/crypto/overview) or open the [API reference](/docs/@std/crypto/api).
