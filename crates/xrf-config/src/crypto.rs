//! ASF's `ArchiCryptoHelper` (execution-plan items 6+9): the exact
//! encryption and hashing schemes ASF uses for `PasswordFormat`,
//! `IPCPasswordFormat` and the ENCRYPT/HASH commands.
//!
//! - AES: key = SHA-256 of the UTF-8 encryption key (default
//!   "ArchiSteamFarm"); the payload is `AES-256-ECB(IV) ||
//!   AES-256-CBC-PKCS7(plaintext, IV)`, base64-encoded. Decryption
//!   reverses it. (This is SteamKit2's `CryptoHelper.SymmetricEncrypt`
//!   layout, which ASF wraps.)
//! - Hashing: PBKDF2-HMAC-SHA256 (10000 iterations) or scrypt
//!   (N=8192, r=8, p=1), salt = the encryption key bytes, 32-byte
//!   output, base64-encoded — ASF's Steam parental parameters.
//!
//! The default encryption key matches ASF's; `SetEncryptionKey` (ASF's
//! `--cryptkey` / INPUT Cryptkey) replaces it process-wide.

use std::sync::Mutex;

use aes::Aes256;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use cbc::{Decryptor, Encryptor};
use ecb::{Decryptor as EcbDecryptor, Encryptor as EcbEncryptor};
use sha2::{Digest, Sha256};

use crate::{e_crypto_method, e_hashing_method, ECryptoMethod, EHashingMethod, MutexExt};

type Aes256CbcEnc = Encryptor<Aes256>;
type Aes256CbcDec = Decryptor<Aes256>;
type Aes256EcbEnc = EcbEncryptor<Aes256>;
type Aes256EcbDec = EcbDecryptor<Aes256>;

static ENCRYPTION_KEY: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn encryption_key() -> Vec<u8> {
    let key = ENCRYPTION_KEY.lock_recover();
    if key.is_empty() {
        b"ArchiSteamFarm".to_vec()
    } else {
        key.clone()
    }
}

/// ASF's `ArchiCryptoHelper.SetEncryptionKey`.
pub fn set_encryption_key(key: &str) {
    *ENCRYPTION_KEY.lock_recover() = key.as_bytes().to_vec();
}

/// True when the default ASF key is in use (ASF's `HasDefaultCryptKey`).
pub fn has_default_key() -> bool {
    ENCRYPTION_KEY.lock_recover().is_empty()
}

/// Bytes from the operating system RNG, or `None` when it is
/// unavailable. The old implementation read `/dev/urandom` only
/// and silently returned ZEROS elsewhere — on Windows every AES
/// encryption used a deterministic all-zero IV. Callers that need
/// unpredictability (the AES IV above all) fail closed on `None`
/// instead of encrypting with a known IV; decryption is unchanged
/// (the IV travels inside the payload), so ciphertexts written
/// before this fix still decrypt.
pub fn os_random_bytes(len: usize) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        // BCryptGenRandom with BCRYPT_USE_SYSTEM_PREFERRED_RNG.
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                algorithm: *mut core::ffi::c_void,
                buffer: *mut u8,
                length: u32,
                flags: u32,
            ) -> i32;
        }
        let mut buf = vec![0u8; len];
        let status = unsafe {
            BCryptGenRandom(
                core::ptr::null_mut(),
                buf.as_mut_ptr(),
                len as u32,
                0x0000_0002,
            )
        };
        if status == 0 {
            Some(buf)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        let mut buf = vec![0u8; len];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut buf))
            .ok()
            .map(|()| buf)
    }
}

/// ASF's `ArchiCryptoHelper.Encrypt`. `None` mirrors ASF's null
/// (unsupported method, or ProtectedData off Windows).
pub fn encrypt(method: ECryptoMethod, text: &str) -> Option<String> {
    match method {
        e_crypto_method::PLAIN_TEXT => Some(text.to_owned()),
        e_crypto_method::AES => encrypt_aes(text),
        // ASF returns the reference itself for these two on encrypt:
        // the stored value *is* the variable name / file path.
        e_crypto_method::ENVIRONMENT_VARIABLE | e_crypto_method::FILE => Some(text.to_owned()),
        e_crypto_method::PROTECTED_DATA_FOR_CURRENT_USER => dpapi_protect(text),
        _ => None,
    }
}

/// ASF's `ArchiCryptoHelper.Decrypt`.
pub fn decrypt(method: ECryptoMethod, text: &str) -> Option<String> {
    match method {
        e_crypto_method::PLAIN_TEXT => Some(text.to_owned()),
        e_crypto_method::AES => decrypt_aes(text),
        e_crypto_method::ENVIRONMENT_VARIABLE => std::env::var(text).ok().filter(|v| !v.is_empty()),
        e_crypto_method::FILE => crate::read_string_capped(std::path::Path::new(text), 64 * 1024)
            .ok()
            .map(|v| v.trim().to_owned()),
        e_crypto_method::PROTECTED_DATA_FOR_CURRENT_USER => dpapi_unprotect(text),
        _ => None,
    }
}

/// Windows DPAPI (ProtectedDataForCurrentUser): ASF stores the
/// DPAPI blob base64-encoded, current-user scope. Off Windows
/// this is `None`, exactly like ASF.
#[cfg(windows)]
fn dpapi_transform(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }
    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            description: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut core::ffi::c_void,
            prompt_struct: *mut core::ffi::c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut core::ffi::c_void,
            prompt_struct: *mut core::ffi::c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    let input_blob = DataBlob {
        cb_data: u32::try_from(input.len()).ok()?,
        pb_data: input.as_ptr() as *mut u8,
    };
    let mut output_blob = DataBlob {
        cb_data: 0,
        pb_data: core::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input_blob,
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output_blob,
            )
        } else {
            CryptUnprotectData(
                &input_blob,
                core::ptr::null_mut(),
                core::ptr::null(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output_blob,
            )
        }
    };
    if ok == 0 || output_blob.pb_data.is_null() {
        return None;
    }
    let out = unsafe {
        std::slice::from_raw_parts(output_blob.pb_data, output_blob.cb_data as usize).to_vec()
    };
    unsafe {
        LocalFree(output_blob.pb_data as *mut core::ffi::c_void);
    }
    Some(out)
}

fn dpapi_protect(text: &str) -> Option<String> {
    #[cfg(windows)]
    {
        dpapi_transform(text.as_bytes(), true).map(|blob| BASE64.encode(blob))
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        None
    }
}

fn dpapi_unprotect(text: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let blob = BASE64.decode(text).ok()?;
        String::from_utf8(dpapi_transform(&blob, false)?).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        None
    }
}

fn encrypt_aes(text: &str) -> Option<String> {
    use aes::cipher::KeyInit;
    use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    let key = Sha256::digest(encryption_key());
    // Fail closed: no OS randomness, no encryption — never a
    // deterministic IV.
    let iv = os_random_bytes(16)?;
    let mut iv_block = aes::Block::clone_from_slice(&iv);
    Aes256EcbEnc::new_from_slice(&key)
        .ok()?
        .encrypt_block_mut(&mut iv_block);
    let encrypted_text = Aes256CbcEnc::new_from_slices(&key, &iv)
        .ok()?
        .encrypt_padded_vec_mut::<Pkcs7>(text.as_bytes());
    let mut out = Vec::with_capacity(16 + encrypted_text.len());
    out.extend_from_slice(iv_block.as_slice());
    out.extend_from_slice(&encrypted_text);
    Some(BASE64.encode(out))
}

fn decrypt_aes(text: &str) -> Option<String> {
    use aes::cipher::KeyInit;
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let key = Sha256::digest(encryption_key());
    let data = BASE64.decode(text).ok()?;
    if data.len() <= 16 {
        return None;
    }
    let (enc_iv, enc_text) = data.split_at(16);
    let mut iv_block = aes::Block::clone_from_slice(enc_iv);
    Aes256EcbDec::new_from_slice(&key)
        .ok()?
        .decrypt_block_mut(&mut iv_block);
    let plain = Aes256CbcDec::new_from_slices(&key, iv_block.as_slice())
        .ok()?
        .decrypt_padded_vec_mut::<Pkcs7>(enc_text)
        .ok()?;
    String::from_utf8(plain).ok()
}

/// ASF's `ArchiCryptoHelper.Hash` (32-byte output, base64).
pub fn hash(method: EHashingMethod, text: &str) -> String {
    match method {
        e_hashing_method::PLAIN_TEXT => text.to_owned(),
        e_hashing_method::PBKDF2 => {
            let mut out = [0u8; 32];
            pbkdf2::pbkdf2_hmac::<Sha256>(text.as_bytes(), &encryption_key(), 10_000, &mut out);
            BASE64.encode(out)
        }
        e_hashing_method::S_CRYPT => {
            let params = scrypt::Params::new(13, 8, 1, 32).expect("valid scrypt params");
            let mut out = [0u8; 32];
            scrypt::scrypt(text.as_bytes(), &encryption_key(), &params, &mut out).expect("scrypt");
            BASE64.encode(out)
        }
        // Unknown method: never fall back to plaintext. The empty
        // string cannot match a stored password hash, and config
        // loading rejects the format outright (see GlobalConfig).
        _ => String::new(),
    }
}

/// Constant-time equality for secrets and secret hashes. Both sides
/// are hashed first so neither content nor length leaks through the
/// comparison loop (a plain `==` returns at the first difference).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let da = Sha256::digest(a);
    let db = Sha256::digest(b);
    let mut diff = 0u8;
    for i in 0..da.len() {
        diff |= da[i] ^ db[i];
    }
    diff == 0
}

/// ASF's `ArchiCryptoHelper.VerifyHash`. An unknown method never
/// verifies (fail closed instead of comparing plaintext).
pub fn verify_hash(method: EHashingMethod, text: &str, expected: &str) -> bool {
    method <= e_hashing_method::PBKDF2
        && constant_time_eq(hash(method, text).as_bytes(), expected.as_bytes())
}

/// ASF's `ArchiCryptoHelper.Hash(byte[], salt, length, method)`: the raw
/// form used for Steam parental codes — password is the PIN's digit
/// bytes, salt and output length come from the account's parental
/// settings (PBKDF2-HMAC-SHA256 x10000 or scrypt N=8192/r=8/p=1).
pub fn hash_parental(
    method: EHashingMethod,
    password: &[u8],
    salt: &[u8],
    out_len: usize,
) -> Vec<u8> {
    // A zero/huge stored-hash length is malformed input, not a
    // KDF job (pbkdf2/scrypt both reject empty output).
    if out_len == 0 || out_len > 255 {
        return Vec::new();
    }
    match method {
        e_hashing_method::PBKDF2 => {
            let mut out = vec![0u8; out_len];
            pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, 10_000, &mut out);
            out
        }
        e_hashing_method::S_CRYPT => {
            // Audit-5 parental panic: out_len comes from Steam's
            // stored hash length (attacker/corruption-controlled
            // in the worst case); invalid params or a scrypt
            // failure must yield no match, never panic the bot
            // thread resolving parental state.
            let Ok(params) = scrypt::Params::new(13, 8, 1, out_len) else {
                return Vec::new();
            };
            let mut out = vec![0u8; out_len];
            if scrypt::scrypt(password, salt, &params, &mut out).is_err() {
                return Vec::new();
            }
            out
        }
        _ => Vec::new(),
    }
}

/// ASF's parental candidate check in `ValidateSteamParental`: the code
/// must be all digits and hash to the stored parental password hash.
pub fn parental_code_matches(
    code: &str,
    password_hash: &[u8],
    salt: &[u8],
    method: EHashingMethod,
) -> bool {
    // Audit-5: an empty stored hash must never match (the KDF of
    // length 0 is empty, and empty == empty).
    !password_hash.is_empty()
        && !code.is_empty()
        && code.bytes().all(|b| b.is_ascii_digit())
        && constant_time_eq(
            &hash_parental(method, code.as_bytes(), salt, password_hash.len()),
            password_hash,
        )
}

/// ASF's `ArchiCryptoHelper.RecoverSteamParentalCode`: brute-force the
/// 4-digit PIN space (0000-9999) against the parental hash, in parallel
/// like ASF's `AsParallel` scan.
///
/// Concurrent recoveries of the SAME (hash, salt, method) are
/// deduped process-wide (audit-4): the scan is 10,000 KDF
/// evaluations, and two bots on one account (or two callers racing
/// one bot) used to each run the full brute-force. The first
/// caller scans; the others wait for and share its result.
/// Completed results stay cached (bounded) for the process life:
/// a parental hash does not change its PIN.
pub fn recover_parental_code(
    password_hash: &[u8],
    salt: &[u8],
    method: EHashingMethod,
) -> Option<String> {
    if password_hash.is_empty() || password_hash.len() > 255 {
        return None;
    }
    type Slot = std::sync::Arc<(Mutex<Option<Option<String>>>, std::sync::Condvar)>;
    type Key = (Vec<u8>, Vec<u8>, EHashingMethod);
    static RECOVERIES: Mutex<Option<std::collections::HashMap<Key, Slot>>> = Mutex::new(None);
    let key: Key = (password_hash.to_vec(), salt.to_vec(), method);
    let (slot, is_scanner) = {
        let mut map = RECOVERIES.lock_recover();
        let map = map.get_or_insert_with(std::collections::HashMap::new);
        if let Some(slot) = map.get(&key) {
            (std::sync::Arc::clone(slot), false)
        } else {
            // Bound the completed-result cache: evict finished
            // entries (never an in-flight scan) past 32 keys.
            if map.len() >= 32 {
                map.retain(|_, slot| slot.0.lock_recover().is_none());
            }
            let slot: Slot = std::sync::Arc::new((Mutex::new(None), std::sync::Condvar::new()));
            map.insert(key.clone(), std::sync::Arc::clone(&slot));
            (slot, true)
        }
    };
    if !is_scanner {
        let (lock, condvar) = &*slot;
        let mut state = lock.lock_recover();
        while state.is_none() {
            state = condvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        return state.clone().flatten();
    }
    let scanned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        recover_parental_code_scan(password_hash, salt, method)
    }));
    let result = scanned.as_ref().ok().cloned().flatten();
    {
        let (lock, condvar) = &*slot;
        *lock.lock_recover() = Some(result.clone());
        condvar.notify_all();
    }
    if scanned.is_err() {
        // Audit-5: a panicked scan (e.g. thread spawn failure)
        // must not poison the cache with a permanent None — the
        // PIN did not change, but the failure may be transient.
        // Evict our slot so the next caller rescans; waiters
        // already holding it still get the None above.
        let mut map = RECOVERIES.lock_recover();
        if let Some(map) = map.as_mut() {
            if map
                .get(&key)
                .is_some_and(|current| std::sync::Arc::ptr_eq(current, &slot))
            {
                map.remove(&key);
            }
        }
    }
    result
}

fn recover_parental_code_scan(
    password_hash: &[u8],
    salt: &[u8],
    method: EHashingMethod,
) -> Option<String> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(16);
    let found = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let chunk = 10_000usize.div_ceil(workers);
    let mut handles = Vec::new();
    for w in 0..workers {
        let start = w * chunk;
        let end = (start + chunk).min(10_000);
        if start >= end {
            break;
        }
        let found = std::sync::Arc::clone(&found);
        let stop = std::sync::Arc::clone(&stop);
        let hash = password_hash.to_vec();
        let salt = salt.to_vec();
        handles.push(std::thread::spawn(move || {
            for n in start..end {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let code = format!("{n:04}");
                if parental_code_matches(&code, &hash, &salt, method) {
                    *found.lock_recover() = Some(code);
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    return;
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let result = found.lock_recover().clone();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // ASF's own test password from ArchiSteamFarm.Tests/ArchiCryptoHelper.cs
    const TEST_PASSWORD: &str = "a2o41PuPdZNDLw9AT6dZt5pLVC23MN9O7NfKI4a0MWJgWWIAVGt3naYiIA0BhPel";

    #[test]
    fn hash_matches_xrf_test_vectors() {
        // Expected values are ASF's CanHash DataRows.
        assert_eq!(
            hash(e_hashing_method::PBKDF2, TEST_PASSWORD),
            "WlS48GNrs1hAhcNHPfV09TPTLhf03gExb6zpaKiwX5A="
        );
        assert_eq!(
            hash(e_hashing_method::S_CRYPT, TEST_PASSWORD),
            "9LjhjyugakDQ7Haq/ufyTZDfIGeeWbLcE+/9IeKm8gc="
        );
        assert_eq!(
            hash(e_hashing_method::PLAIN_TEXT, TEST_PASSWORD),
            TEST_PASSWORD
        );
        assert!(verify_hash(
            e_hashing_method::PBKDF2,
            TEST_PASSWORD,
            "WlS48GNrs1hAhcNHPfV09TPTLhf03gExb6zpaKiwX5A="
        ));
        // Unknown methods fail closed, never plaintext-compare.
        assert_eq!(hash(3, TEST_PASSWORD), "");
        assert!(!verify_hash(3, TEST_PASSWORD, TEST_PASSWORD));
    }

    #[test]
    fn constant_time_eq_matches_equality() {
        assert!(constant_time_eq(b"s3cret", b"s3cret"));
        assert!(constant_time_eq(b"", b""));
        assert!(!constant_time_eq(b"s3cret", b"s3creu"));
        assert!(!constant_time_eq(b"s3cret", b"s3cret-longer"));
        assert!(!constant_time_eq(b"", b"x"));
    }

    #[test]
    fn parental_hash_verify_and_recover() {
        // Build a parental hash for PIN 0007 the way Steam does, then
        // check ASF's candidate validation and brute-force recovery.
        // (A low PIN keeps the debug-build scan short; recovery scans
        // the full 0000-9999 space in production.)
        let salt = b"parental-salt".to_vec();
        for method in [e_hashing_method::PBKDF2, e_hashing_method::S_CRYPT] {
            let stored = hash_parental(method, b"0007", &salt, 32);
            assert_eq!(stored.len(), 32);
            assert!(parental_code_matches("0007", &stored, &salt, method));
            assert!(!parental_code_matches("0421", &stored, &salt, method));
            assert!(!parental_code_matches("420", &stored, &salt, method));
            assert!(!parental_code_matches("abcd", &stored, &salt, method));
        }
        let stored = hash_parental(e_hashing_method::PBKDF2, b"0007", &salt, 32);
        assert_eq!(
            recover_parental_code(&stored, &salt, e_hashing_method::PBKDF2).as_deref(),
            Some("0007")
        );
        assert_eq!(
            recover_parental_code(&[], &salt, e_hashing_method::PBKDF2),
            None
        );
    }

    #[test]
    fn audit5_parental_malformed_hash_never_panics() {
        for method in [e_hashing_method::PBKDF2, e_hashing_method::S_CRYPT] {
            assert!(!parental_code_matches("0007", &[], b"salt", method));
            assert!(!parental_code_matches("0007", &[0u8; 256], b"salt", method));
            assert_eq!(recover_parental_code(&[0u8; 256], b"salt", method), None);
        }
    }

    #[test]
    fn concurrent_parental_recovery_is_deduped() {
        // Audit-4: concurrent recoveries of the same hash share
        // one brute-force scan instead of each running their own.
        let salt = b"dedup-salt".to_vec();
        let stored = hash_parental(e_hashing_method::PBKDF2, b"0007", &salt, 32);
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let stored = stored.clone();
                let salt = salt.clone();
                std::thread::spawn(move || {
                    recover_parental_code(&stored, &salt, e_hashing_method::PBKDF2)
                })
            })
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap().as_deref(), Some("0007"));
        }
    }

    #[test]
    fn os_random_bytes_are_unpredictable() {
        let a = os_random_bytes(16).expect("OS RNG");
        let b = os_random_bytes(16).expect("OS RNG");
        assert_eq!(a.len(), 16);
        assert_ne!(a, b);
        assert_ne!(a, vec![0u8; 16]);
    }

    #[test]
    fn aes_roundtrip_like_asf() {
        let encrypted = encrypt(e_crypto_method::AES, TEST_PASSWORD).unwrap();
        assert_ne!(encrypted, TEST_PASSWORD);
        assert_eq!(
            decrypt(e_crypto_method::AES, &encrypted).as_deref(),
            Some(TEST_PASSWORD)
        );
        // Random IV: two encryptions of the same text differ.
        let again = encrypt(e_crypto_method::AES, TEST_PASSWORD).unwrap();
        assert_ne!(encrypted, again);
        assert_eq!(decrypt(e_crypto_method::AES, "!!!not-base64!!!"), None);
    }
}

/// Keyed digest for memoizing a verified secret without storing it:
/// HMAC-style SHA-256 over (key, domain, value). The key is a
/// per-process random secret held by the caller.
pub fn keyed_digest(key: &[u8], domain: &str, value: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(key);
    hasher.update([0u8]);
    hasher.update(domain.as_bytes());
    hasher.update([0u8]);
    hasher.update(value.as_bytes());
    hasher.finalize().into()
}
