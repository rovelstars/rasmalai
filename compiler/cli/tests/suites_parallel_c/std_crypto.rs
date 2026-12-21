use std::process::Command;

fn rnx() -> String {
    env!("CARGO_BIN_EXE_rnx").to_string()
}

fn run_backend(dir: &std::path::Path, src: &str, backend: Option<&str>) -> std::process::Output {
    let prog = dir.join("main.rnx");
    std::fs::write(&prog, src).unwrap();
    let mut cmd = Command::new(rnx());
    cmd.arg("run").env("NO_COLOR", "1");
    if let Some(b) = backend {
        cmd.arg("--backend").arg(b);
    }
    cmd.arg(&prog);
    cmd.output().unwrap()
}

fn expect_backends(tag: &str, src: &str, want: &str) {
    for backend in [Some("interpreter"), Some("cranelift"), Some("llvm")] {
        let dir = crate::scratch::dir(&format!("crypto-{tag}-{}", backend.unwrap()));
        let out = run_backend(&dir, src, backend);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{tag} {:?} failed: {stderr}", backend);
        assert_eq!(stdout, want, "{tag} {:?} stdout mismatch", backend);
    }
}

const M56: &str = "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const M112: &str = "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";

fn fips_src() -> String {
    format!(
        r#"import {{ sha256HexText, sha384Hex, sha512Hex }} from "@std/crypto";
import {{ ByteBuffer }} from "@std/bytes";
fn Main(): Int {{
    println!(sha256HexText(""));
    println!(sha256HexText("abc"));
    println!(sha256HexText("{M56}"));
    println!(sha256HexText("{M112}"));
    println!(sha384Hex(ByteBuffer.fromString("")));
    println!(sha384Hex(ByteBuffer.fromString("abc")));
    println!(sha384Hex(ByteBuffer.fromString("{M56}")));
    println!(sha384Hex(ByteBuffer.fromString("{M112}")));
    println!(sha512Hex(ByteBuffer.fromString("")));
    println!(sha512Hex(ByteBuffer.fromString("abc")));
    println!(sha512Hex(ByteBuffer.fromString("{M56}")));
    println!(sha512Hex(ByteBuffer.fromString("{M112}")));
    return 0;
}}
"#
    )
}

#[test]
fn crypto_fips1804_vectors_all_backends() {
    let want = concat!(
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1\n",
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1\n",
        "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b\n",
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7\n",
        "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6b0455a8520bc4e6f5fe95b1fe3c8452b\n",
        "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712fcc7c71a557e2db966c3e9fa91746039\n",
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e\n",
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f\n",
        "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c33596fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445\n",
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909\n",
    );
    expect_backends("fips", &fips_src(), want);
}

const STREAMING: &str = r#"import { Hasher, HashAlgorithm, sha256Hex, sha384Hex, sha512Hex } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn pattern(n: Int): ByteBuffer {
    let out = ByteBuffer.allocate(n);
    let i = 0;
    while i < n {
        out.writeUInt8(i, i % 251);
        i = i + 1;
    }
    return out;
}
fn streamed(alg: HashAlgorithm, data: ByteBuffer, split: Int): String {
    let h = new Hasher(alg);
    h.update(data.slice(0, split));
    h.update(data.slice(split, data.length()));
    return h.finishHex();
}
fn Main(): Int {
    let data = pattern(260);
    println!(streamed(HashAlgorithm.Sha256, data, 55) == sha256Hex(data));
    println!(streamed(HashAlgorithm.Sha256, data, 56) == sha256Hex(data));
    println!(streamed(HashAlgorithm.Sha256, data, 63) == sha256Hex(data));
    println!(streamed(HashAlgorithm.Sha256, data, 64) == sha256Hex(data));
    println!(streamed(HashAlgorithm.Sha256, data, 65) == sha256Hex(data));
    println!(streamed(HashAlgorithm.Sha384, data, 111) == sha384Hex(data));
    println!(streamed(HashAlgorithm.Sha384, data, 112) == sha384Hex(data));
    println!(streamed(HashAlgorithm.Sha384, data, 127) == sha384Hex(data));
    println!(streamed(HashAlgorithm.Sha384, data, 128) == sha384Hex(data));
    println!(streamed(HashAlgorithm.Sha512, data, 111) == sha512Hex(data));
    println!(streamed(HashAlgorithm.Sha512, data, 112) == sha512Hex(data));
    println!(streamed(HashAlgorithm.Sha512, data, 127) == sha512Hex(data));
    println!(streamed(HashAlgorithm.Sha512, data, 128) == sha512Hex(data));
    println!(streamed(HashAlgorithm.Sha512, data, 129) == sha512Hex(data));
    let h = new Hasher(HashAlgorithm.Sha256);
    h.update(ByteBuffer.fromString("abc"));
    let first = h.finishHex();
    h.update(ByteBuffer.fromString("abc"));
    println!(first == h.finishHex());
    h.update(ByteBuffer.fromString("abc"));
    h.reset();
    println!(h.finishHex());
    return 0;
}
"#;

#[test]
fn crypto_hasher_streaming_boundaries_and_reset() {
    let want = "true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n";
    expect_backends("streaming", STREAMING, want);
}

const HMAC: &str = r#"import { hmac, sign, verify, SignAlgorithm, toHex, HashAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn rep(b: Int, n: Int): ByteBuffer {
    let out = ByteBuffer.allocate(n);
    let i = 0;
    while i < n {
        out.writeUInt8(i, b);
        i = i + 1;
    }
    return out;
}
fn Main(): Int {
    println!(toHex(sign(SignAlgorithm.HmacSha256, rep(11, 20), ByteBuffer.fromString("Hi There"))));
    println!(toHex(hmac(HashAlgorithm.Sha256, ByteBuffer.fromString("Jefe"), ByteBuffer.fromString("what do ya want for nothing?")).unwrap()));
    println!(toHex(hmac(HashAlgorithm.Sha512, rep(170, 20), rep(221, 50)).unwrap()));
    println!(toHex(hmac(HashAlgorithm.Sha384, rep(170, 131), ByteBuffer.fromString("Test Using Larger Than Block-Size Key - Hash Key First")).unwrap()));
    println!(toHex(hmac(HashAlgorithm.Sha512, rep(170, 131), ByteBuffer.fromString("This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.")).unwrap()));
    let key = ByteBuffer.fromString("key");
    let data = ByteBuffer.fromString("abc");
    let mac = sign(SignAlgorithm.HmacSha256, key, data);
    println!(verify(SignAlgorithm.HmacSha256, key, mac, data));
    println!(verify(SignAlgorithm.HmacSha256, key, sign(SignAlgorithm.HmacSha256, key, ByteBuffer.fromString("abd")), data));
    println!(verify(SignAlgorithm.HmacSha256, key, ByteBuffer.allocate(4), data));
    return 0;
}
"#;

#[test]
fn crypto_hmac_rfc4231_vectors() {
    let want = concat!(
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7\n",
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843\n",
        "fa73b0089d56a284efb0f0756c890be9b1b5dbdd8ee81a3655f83e33b2279d39bf3e848279a722c806b485a47e67c807b946a337bee8942674278859e13292fb\n",
        "4ece084485813e9088d2c63a041bc5b44f9ef1012a2b588f3cd11f05033ac4c60c2ef6ab4030fe8296248df163f44952\n",
        "e37b6a775dc87dbaa4dfa9f96e5e3ffddebd71f8867289865df5a32d20cdc944b6022cac3c4982b10d5eeb55c3e4de15134676fb6de0446065c97440fa8c6a58\n",
        "true\nfalse\nfalse\n",
    );
    expect_backends("hmac", HMAC, want);
}

const KDF: &str = r#"import { deriveKey, DeriveAlgorithm, pbkdf2, toHex, HashAlgorithm } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn rep(b: Int, n: Int): ByteBuffer {
    let out = ByteBuffer.allocate(n);
    let i = 0;
    while i < n {
        out.writeUInt8(i, b);
        i = i + 1;
    }
    return out;
}
fn seq(a: Int, n: Int): ByteBuffer {
    let out = ByteBuffer.allocate(n);
    let i = 0;
    while i < n {
        out.writeUInt8(i, a + i);
        i = i + 1;
    }
    return out;
}
fn Main(): Int {
    println!(toHex(deriveKey(DeriveAlgorithm.Hkdf, rep(11, 22), seq(0, 13), seq(240, 10), 42).unwrap()));
    println!(toHex(deriveKey(DeriveAlgorithm.Hkdf, rep(11, 22), null, ByteBuffer.allocate(0), 42).unwrap()));
    println!(toHex(deriveKey(DeriveAlgorithm.Hkdf, rep(11, 22), seq(0, 13), seq(240, 10), 32).unwrap()));
    println!(deriveKey(DeriveAlgorithm.Hkdf, rep(11, 22), null, ByteBuffer.allocate(0), 0).isErr());
    println!(deriveKey(DeriveAlgorithm.Hkdf, rep(11, 22), null, ByteBuffer.allocate(0), 8161).isErr());
    println!(toHex(pbkdf2(HashAlgorithm.Sha256, ByteBuffer.fromString("password"), ByteBuffer.fromString("salt"), 1, 32).unwrap()));
    println!(toHex(pbkdf2(HashAlgorithm.Sha256, ByteBuffer.fromString("password"), ByteBuffer.fromString("salt"), 2, 32).unwrap()));
    println!(toHex(pbkdf2(HashAlgorithm.Sha256, ByteBuffer.fromString("password"), ByteBuffer.fromString("salt"), 1, 64).unwrap()));
    println!(toHex(pbkdf2(HashAlgorithm.Sha384, ByteBuffer.fromString("password"), ByteBuffer.fromString("salt"), 2, 48).unwrap()));
    println!(toHex(pbkdf2(HashAlgorithm.Sha512, ByteBuffer.fromString("password"), ByteBuffer.fromString("salt"), 1, 64).unwrap()));
    println!(pbkdf2(HashAlgorithm.Sha256, ByteBuffer.fromString("p"), ByteBuffer.fromString("s"), 0, 32).isErr());
    println!(pbkdf2(HashAlgorithm.Sha256, ByteBuffer.fromString("p"), ByteBuffer.fromString("s"), 1, 0).isErr());
    return 0;
}
"#;

#[test]
fn crypto_hkdf_rfc5869_and_pbkdf2_vectors() {
    let want = concat!(
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865\n",
        "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8\n",
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf\n",
        "true\ntrue\n",
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b\n",
        "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43\n",
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b4dbf3a2f3dad3377264bb7b8e8330d4efc7451418617dabef683735361cdc18c\n",
        "54f775c6d790f21930459162fc535dbf04a939185127016a04176a0730c6f1f4fb48832ad1261baadd2cedd50814b1c8\n",
        "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252c02d470a285a0501bad999bfe943c08f050235d7d68b1da55e63f73b60a57fce\n",
        "true\ntrue\n",
    );
    expect_backends("kdf", KDF, want);
}

const HEX_AND_EQUAL: &str = r#"import { fromHex, toHex, timingSafeEqual, sha256 } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn Main(): Int {
    println!(toHex(ByteBuffer.fromArray([0, 15, 16, 255])));
    println!(toHex(fromHex("0aFF10").unwrap()));
    println!(timingSafeEqual(fromHex(toHex(sha256(ByteBuffer.fromString("abc")))).unwrap(), sha256(ByteBuffer.fromString("abc"))));
    println!(fromHex("abc").isErr());
    println!(fromHex("zz").isErr());
    println!(fromHex("0a ff").isErr());
    println!(fromHex("0x12").isErr());
    println!(fromHex("").unwrap().length());
    println!(timingSafeEqual(ByteBuffer.fromString("abc"), ByteBuffer.fromString("abc")));
    println!(timingSafeEqual(ByteBuffer.fromString("abc"), ByteBuffer.fromString("abd")));
    println!(timingSafeEqual(ByteBuffer.fromString("abc"), ByteBuffer.fromString("ab")));
    println!(timingSafeEqual(ByteBuffer.allocate(0), ByteBuffer.allocate(0)));
    return 0;
}
"#;

#[test]
fn crypto_hex_round_trip_errors_and_timing_safe_equal() {
    let want = "000f10ff\n0aff10\ntrue\ntrue\ntrue\ntrue\ntrue\n0\ntrue\nfalse\nfalse\ntrue\n";
    expect_backends("hex", HEX_AND_EQUAL, want);
}

const RANDOM_AND_REALM: &str = r#"import { randomBytes, fillRandomBytes, timingSafeEqual } from "@std/crypto";
import { verifySha256, sha256Hex } from "@std/realm";
import { ByteBuffer } from "@std/bytes";
fn Main(): Int {
    println!(randomBytes(0).length());
    println!(randomBytes(16).length());
    println!(randomBytes(33).length());
    let buf = ByteBuffer.allocate(16);
    fillRandomBytes(buf);
    println!(timingSafeEqual(buf, ByteBuffer.allocate(16)));
    println!(sha256Hex(ByteBuffer.fromString("abc")));
    println!(verifySha256(ByteBuffer.fromString("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    println!(verifySha256(ByteBuffer.fromString("abc"), "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
    println!(verifySha256(ByteBuffer.fromString("abc"), "  ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  "));
    println!(verifySha256(ByteBuffer.fromString("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae"));
    println!(verifySha256(ByteBuffer.fromString("abc"), "not-a-digest"));
    return 0;
}
"#;

#[test]
fn crypto_random_bytes_and_realm_sha256_regression() {
    let want = concat!(
        "0\n16\n33\nfalse\n",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
        "true\ntrue\ntrue\nfalse\nfalse\n",
    );
    expect_backends("randomrealm", RANDOM_AND_REALM, want);
}

const FONTHASH: &str = r#"import { FontHash } from "@std/app/fonts";
import { ByteBuffer } from "@std/bytes";
fn Main(): Int {
    println!(FontHash.sha256(ByteBuffer.fromString("")));
    println!(FontHash.sha256(ByteBuffer.fromString("abc")));
    println!(FontHash.sha256Text("The quick brown fox jumps over the lazy dog"));
    return 0;
}
"#;

#[test]
fn crypto_app_fonthash_delegation_regression() {
    let want = concat!(
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
        "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592\n",
    );
    expect_backends("fonthash", FONTHASH, want);
}

const AES_GCM: &str = r#"import { encrypt, decrypt, CipherAlgorithm, generateKey, KeyAlgorithm, generateAesGcmNonce, fromHex, toHex, timingSafeEqual } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn zeros(n: Int): ByteBuffer {
    return ByteBuffer.allocate(n);
}
fn flip(b: ByteBuffer, i: Int): ByteBuffer {
    let out = b.slice(0, b.length());
    out.writeUInt8(i, out.readUInt8(i) ^ 1);
    return out;
}
fn Main(): Int {
    let iv = zeros(12);
    let pt16 = zeros(16);
    let out128 = encrypt(CipherAlgorithm.AesGcm, zeros(16), iv, pt16, null).unwrap();
    println!(toHex(out128.ciphertext));
    println!(toHex(out128.tag));
    let out256 = encrypt(CipherAlgorithm.AesGcm, zeros(32), iv, pt16, null).unwrap();
    println!(toHex(out256.ciphertext));
    println!(toHex(out256.tag));
    let empty = encrypt(CipherAlgorithm.AesGcm, zeros(16), iv, zeros(0), null).unwrap();
    println!(empty.ciphertext.length());
    println!(toHex(empty.tag));
    println!(timingSafeEqual(decrypt(CipherAlgorithm.AesGcm, zeros(16), iv, out128.ciphertext, out128.tag, null).unwrap(), pt16));
    let aadOut = encrypt(CipherAlgorithm.AesGcm, fromHex("000102030405060708090a0b0c0d0e0f").unwrap(), fromHex("000102030405060708090a0b").unwrap(), ByteBuffer.fromString("hello"), ByteBuffer.fromString("header")).unwrap();
    println!(toHex(aadOut.ciphertext));
    println!(toHex(aadOut.tag));
    println!(decrypt(CipherAlgorithm.AesGcm, fromHex("000102030405060708090a0b0c0d0e0f").unwrap(), fromHex("000102030405060708090a0b").unwrap(), aadOut.ciphertext, aadOut.tag, ByteBuffer.fromString("header")).unwrap().readString(0, 5));
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), iv, flip(out128.ciphertext, 0), out128.tag, null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), iv, out128.ciphertext, flip(out128.tag, 15), null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), iv, flip(aadOut.ciphertext, 0), aadOut.tag, ByteBuffer.fromString("header")).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, fromHex("000102030405060708090a0b0c0d0e0f").unwrap(), fromHex("000102030405060708090a0b").unwrap(), aadOut.ciphertext, aadOut.tag, ByteBuffer.fromString("HEADER")).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), flip(iv, 0), out128.ciphertext, out128.tag, null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(32), iv, out128.ciphertext, out128.tag, null).isErr());
    println!(encrypt(CipherAlgorithm.AesGcm, zeros(24), iv, pt16, null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(24), iv, out128.ciphertext, out128.tag, null).isErr());
    println!(encrypt(CipherAlgorithm.AesGcm, zeros(15), iv, pt16, null).isErr());
    println!(encrypt(CipherAlgorithm.AesGcm, zeros(16), zeros(11), pt16, null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), zeros(13), out128.ciphertext, out128.tag, null).isErr());
    println!(decrypt(CipherAlgorithm.AesGcm, zeros(16), iv, out128.ciphertext, zeros(15), null).isErr());
    let key = generateKey(KeyAlgorithm.AesGcm256);
    let nonce = generateAesGcmNonce();
    println!(key.length());
    println!(nonce.length());
    let sealed = encrypt(CipherAlgorithm.AesGcm, key, nonce, ByteBuffer.fromString("hello world"), null).unwrap();
    println!(decrypt(CipherAlgorithm.AesGcm, key, nonce, sealed.ciphertext, sealed.tag, null).unwrap().readString(0, 11));
    return 0;
}
"#;

#[test]
fn crypto_aes_gcm_vectors_tamper_and_bad_lengths() {
    let want = concat!(
        "0388dace60b6a392f328c2b971b2fe78\n",
        "ab6e47d42cec13bdf53a67b21257bddf\n",
        "cea7403d4d606b6e074ec5d3baf39d18\n",
        "d0d1c8a799996bf0265b98b5d48ab919\n",
        "0\n58e2fccefa7e3061367f1d57a4e7455a\ntrue\n",
        "fb09cba209\n01cd0198d8dcb2b386c537513af51f24\nhello\n",
        "true\ntrue\ntrue\ntrue\ntrue\ntrue\n",
        "true\ntrue\ntrue\ntrue\ntrue\ntrue\n",
        "32\n12\nhello world\n",
    );
    expect_backends("aesgcm", AES_GCM, want);
}

const ED25519: &str = r#"import { generateEd25519KeyPair, sign, verify, SignAlgorithm, fromHex, toHex, timingSafeEqual } from "@std/crypto";
import { ByteBuffer } from "@std/bytes";
fn flip(b: ByteBuffer, i: Int): ByteBuffer {
    let out = b.slice(0, b.length());
    out.writeUInt8(i, out.readUInt8(i) ^ 1);
    return out;
}
fn signFails(secret: ByteBuffer, msg: ByteBuffer): Bool {
    try {
        sign(SignAlgorithm.Ed25519, secret, msg);
        return false;
    } catch (e) {
        return true;
    }
}
fn Main(): Int {
    let secret1 = fromHex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap();
    let pub1 = fromHex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a").unwrap();
    println!(toHex(pub1));
    let sig1 = sign(SignAlgorithm.Ed25519, secret1, ByteBuffer.allocate(0));
    println!(toHex(sig1));
    println!(verify(SignAlgorithm.Ed25519, pub1, sig1, ByteBuffer.allocate(0)));
    let secret2 = fromHex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb").unwrap();
    let pub2 = fromHex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c").unwrap();
    let msg2 = fromHex("72").unwrap();
    println!(toHex(pub2));
    let sig2 = sign(SignAlgorithm.Ed25519, secret2, msg2);
    println!(toHex(sig2));
    println!(verify(SignAlgorithm.Ed25519, pub2, sig2, msg2));
    println!(verify(SignAlgorithm.Ed25519, pub2, sig2, ByteBuffer.fromString("x")));
    println!(verify(SignAlgorithm.Ed25519, pub1, sig2, msg2));
    println!(verify(SignAlgorithm.Ed25519, pub2, flip(sig2, 0), msg2));
    println!(verify(SignAlgorithm.Ed25519, pub2, flip(sig2, 63), msg2));
    println!(timingSafeEqual(sign(SignAlgorithm.Ed25519, secret2, msg2), sig2));
    println!(verify(SignAlgorithm.Ed25519, ByteBuffer.allocate(31), sig2, msg2));
    println!(verify(SignAlgorithm.Ed25519, pub2, ByteBuffer.allocate(63), msg2));
    println!(verify(SignAlgorithm.Ed25519, pub2, ByteBuffer.allocate(0), msg2));
    println!(signFails(ByteBuffer.allocate(31), msg2));
    println!(signFails(ByteBuffer.allocate(33), msg2));
    println!(signFails(ByteBuffer.allocate(0), msg2));
    let pair = generateEd25519KeyPair().unwrap();
    println!(pair.secret.length());
    println!(pair.publicKey.length());
    let msg = ByteBuffer.fromString("abc");
    let sig = sign(SignAlgorithm.Ed25519, pair.secret, msg);
    println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, msg));
    println!(sig.length());
    println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, msg));
    println!(verify(SignAlgorithm.Ed25519, pair.publicKey, sig, ByteBuffer.fromString("abd")));
    return 0;
}
"#;

#[test]
fn crypto_ed25519_rfc8032_vectors_and_round_trip() {
    let want = concat!(
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a\n",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b\n",
        "true\n",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c\n",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00\n",
        "true\nfalse\nfalse\nfalse\nfalse\ntrue\n",
        "false\nfalse\nfalse\ntrue\ntrue\ntrue\n",
        "32\n32\ntrue\n64\ntrue\nfalse\n",
    );
    expect_backends("ed25519", ED25519, want);
}
