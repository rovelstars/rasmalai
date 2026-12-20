use super::collections::*;

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
fn buffer_bytes(buf: *mut u8) -> Vec<u8> {
    if buf.is_null() {
        return Vec::new();
    }
    bytes_state(buf).data.clone()
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
fn buffer_from(bytes: &[u8]) -> *mut u8 {
    let out = bytes_alloc_impl(bytes.len() as i64);
    if !bytes.is_empty() {
        bytes_state(out).data.copy_from_slice(bytes);
    }
    out
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
fn aes_gcm_algorithm(key_len: usize) -> Option<&'static ring::aead::Algorithm> {
    match key_len {
        16 => Some(&ring::aead::AES_128_GCM),
        32 => Some(&ring::aead::AES_256_GCM),
        _ => None,
    }
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
fn ed25519_keypair_from_seed(seed: &[u8]) -> Option<ring::signature::Ed25519KeyPair> {
    if seed.len() != ring::signature::ED25519_PUBLIC_KEY_LEN {
        return None;
    }
    let mut pkcs8 = Vec::with_capacity(48);
    pkcs8.extend_from_slice(&[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ]);
    pkcs8.extend_from_slice(seed);
    ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&pkcs8).ok()
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_aes_gcm_encrypt(key: *mut u8, nonce: *mut u8, plaintext: *mut u8, aad: *mut u8, has_aad: i64) -> *mut u8 {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey};
    let key_bytes = buffer_bytes(key);
    let nonce_bytes = buffer_bytes(nonce);
    if nonce_bytes.len() != ring::aead::NONCE_LEN {
        return core::ptr::null_mut();
    }
    let Some(algorithm) = aes_gcm_algorithm(key_bytes.len()) else {
        return core::ptr::null_mut();
    };
    let unbound = match UnboundKey::new(algorithm, &key_bytes) {
        Ok(found) => found,
        Err(_) => return core::ptr::null_mut(),
    };
    let less_safe = LessSafeKey::new(unbound);
    let nonce_array: [u8; ring::aead::NONCE_LEN] = nonce_bytes.as_slice().try_into().unwrap();
    let nonce = Nonce::assume_unique_for_key(nonce_array);
    let aad_bytes;
    let aad_slice: &[u8] = if has_aad != 0 {
        aad_bytes = buffer_bytes(aad);
        &aad_bytes
    } else {
        &[]
    };
    let mut in_out = buffer_bytes(plaintext);
    if less_safe
        .seal_in_place_append_tag(nonce, Aad::from(aad_slice), &mut in_out)
        .is_err()
    {
        return core::ptr::null_mut();
    }
    buffer_from(&in_out)
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_aes_gcm_decrypt(key: *mut u8, nonce: *mut u8, ciphertext: *mut u8, tag: *mut u8, aad: *mut u8, has_aad: i64) -> *mut u8 {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey};
    let key_bytes = buffer_bytes(key);
    let nonce_bytes = buffer_bytes(nonce);
    let tag_bytes = buffer_bytes(tag);
    if nonce_bytes.len() != ring::aead::NONCE_LEN || tag_bytes.len() != 16 {
        return core::ptr::null_mut();
    }
    let Some(algorithm) = aes_gcm_algorithm(key_bytes.len()) else {
        return core::ptr::null_mut();
    };
    let unbound = match UnboundKey::new(algorithm, &key_bytes) {
        Ok(found) => found,
        Err(_) => return core::ptr::null_mut(),
    };
    let less_safe = LessSafeKey::new(unbound);
    let nonce_array: [u8; ring::aead::NONCE_LEN] = nonce_bytes.as_slice().try_into().unwrap();
    let nonce = Nonce::assume_unique_for_key(nonce_array);
    let aad_bytes;
    let aad_slice: &[u8] = if has_aad != 0 {
        aad_bytes = buffer_bytes(aad);
        &aad_bytes
    } else {
        &[]
    };
    let mut in_out = buffer_bytes(ciphertext);
    in_out.extend_from_slice(&tag_bytes);
    let plaintext_len = match less_safe.open_in_place(nonce, Aad::from(aad_slice), &mut in_out) {
        Ok(plaintext) => plaintext.len(),
        Err(_) => return core::ptr::null_mut(),
    };
    in_out.truncate(plaintext_len);
    buffer_from(&in_out)
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_generate() -> *mut u8 {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = match ring::signature::Ed25519KeyPair::generate_pkcs8(&rng) {
        Ok(found) => found,
        Err(_) => return core::ptr::null_mut(),
    };
    let key_pair = match ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()) {
        Ok(found) => found,
        Err(_) => return core::ptr::null_mut(),
    };
    let pkcs8_bytes = pkcs8.as_ref();
    if pkcs8_bytes.len() != 83
        || pkcs8_bytes[48..51] != [0x81, 0x21, 0x00]
    {
        return core::ptr::null_mut();
    }
    let seed = &pkcs8_bytes[16..48];
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(seed);
    out.extend_from_slice(key_pair.public_key().as_ref());
    buffer_from(&out)
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_public(secret: *mut u8) -> *mut u8 {
    use ring::signature::KeyPair;
    let seed = buffer_bytes(secret);
    let Some(key_pair) = ed25519_keypair_from_seed(&seed) else {
        return core::ptr::null_mut();
    };
    buffer_from(key_pair.public_key().as_ref())
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_sign(secret: *mut u8, message: *mut u8) -> *mut u8 {
    use ring::signature::KeyPair;
    let seed = buffer_bytes(secret);
    let Some(key_pair) = ed25519_keypair_from_seed(&seed) else {
        return core::ptr::null_mut();
    };
    let message_bytes = buffer_bytes(message);
    buffer_from(key_pair.sign(&message_bytes).as_ref())
}

#[cfg(all(
    not(feature = "freestanding"),
    not(target_arch = "wasm32"),
    not(reactor_stub)
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_verify(public: *mut u8, message: *mut u8, signature: *mut u8) -> i64 {
    let public_bytes = buffer_bytes(public);
    let message_bytes = buffer_bytes(message);
    let signature_bytes = buffer_bytes(signature);
    if public_bytes.len() != ring::signature::ED25519_PUBLIC_KEY_LEN
        || signature_bytes.len() != 64
    {
        return 0;
    }
    let key = ring::signature::UnparsedPublicKey::new(
        &ring::signature::ED25519,
        &public_bytes,
    );
    if key.verify(&message_bytes, &signature_bytes).is_ok() {
        1
    } else {
        0
    }
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_aes_gcm_encrypt(_key: *mut u8, _nonce: *mut u8, _plaintext: *mut u8, _aad: *mut u8, _has_aad: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_aes_gcm_decrypt(_key: *mut u8, _nonce: *mut u8, _ciphertext: *mut u8, _tag: *mut u8, _aad: *mut u8, _has_aad: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_generate() -> *mut u8 {
    core::ptr::null_mut()
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_public(_secret: *mut u8) -> *mut u8 {
    core::ptr::null_mut()
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_sign(_secret: *mut u8, _message: *mut u8) -> *mut u8 {
    core::ptr::null_mut()
}

#[cfg(any(
    feature = "freestanding",
    target_arch = "wasm32",
    reactor_stub
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_ed25519_verify(_public: *mut u8, _message: *mut u8, _signature: *mut u8) -> i64 {
    0
}
