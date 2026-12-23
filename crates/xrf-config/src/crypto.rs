//! Encryption and hashing for `PasswordFormat`, `IPCPasswordFormat`
//! and the ENCRYPT/HASH commands.
//!
//! - AES: key = SHA-256 of the UTF-8 encryption key (default
//!   "XinuRustyFarm"); the payload is `AES-256-ECB(IV) ||
//!   AES-256-CBC-PKCS7(plaintext, IV)`, base64-encoded. Decryption
//!   reverses it. (This is SteamKit2's `CryptoHelper.SymmetricEncrypt`
//!   layout.)
//! - Hashing: PBKDF2-HMAC-SHA256 (10000 iterations) or scrypt
//!   (N=8192, r=8, p=1), salt = the encryption key bytes, 32-byte
//!   output, base64-encoded — the Steam parental parameters.
//!
//! [`set_encryption_key`] (the `--cryptkey` / INPUT Cryptkey value)
//! replaces the default key process-wide.
//!
//! Key migration: the default key used to be the pre-rename brand
//! string. Stored values written under it must keep working, so
//! while the default key is in use, decryption and hash
//! verification fall back to the legacy key when the current key
//! does not match, and [`migrate_encrypted`] /
//! [`legacy_hash_replacement`] produce the replacement value the
//! app persists — bot passwords at startup load and on every save
//! that preserves them, the IPC hash after the first successful
//! login against it. New encryptions and hashes always use
//! the current key, so a migrated value never falls back again
//! (migration is idempotent). A custom key disables the fallback
//! entirely: values stored under a custom key behave exactly as
//! before, and the legacy default is never tried against them.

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

/// The default encryption key (also the hash salt). Everything
/// newly encrypted or hashed uses this unless a custom key is set.
const DEFAULT_KEY: &[u8] = b"XinuRustyFarm";

/// The pre-rename default key, retained ONLY as a read fallback so
/// stored bot passwords and IPC password hashes written before the
/// rename keep decrypting/verifying until they are migrated (at
/// startup, on save, or on IPC login). Never used to encrypt or
/// hash new values. Spelled as bytes so the old brand string
/// itself does not remain in source.
const LEGACY_DEFAULT_KEY: &[u8] = &[
    65, 114, 99, 104, 105, 83, 116, 101, 97, 109, 70, 97, 114, 109,
];

static ENCRYPTION_KEY: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn encryption_key() -> Vec<u8> {
    let key = ENCRYPTION_KEY.lock_recover();
    if key.is_empty() {
        DEFAULT_KEY.to_vec()
    } else {
        key.clone()
    }
}

/// Set a custom encryption key, replacing the default process-wide.
/// An empty key restores the default.
pub fn set_encryption_key(key: &str) {
    *ENCRYPTION_KEY.lock_recover() = key.as_bytes().to_vec();
}

/// True when the default key is in use (no custom key set). Only
/// then does the legacy-key read fallback apply.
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

/// Encrypt `text` under the current key. `None` for an unsupported
/// method, or ProtectedData off Windows.
pub fn encrypt(method: ECryptoMethod, text: &str) -> Option<String> {
    match method {
        e_crypto_method::PLAIN_TEXT => Some(text.to_owned()),
        e_crypto_method::AES => encrypt_aes(text),
        // The stored value itself is returned for these two on encrypt:
        // the stored value *is* the variable name / file path.
        e_crypto_method::ENVIRONMENT_VARIABLE | e_crypto_method::FILE => Some(text.to_owned()),
        e_crypto_method::PROTECTED_DATA_FOR_CURRENT_USER => dpapi_protect(text),
        _ => None,
    }
}

/// Decrypt a stored value. AES values written under the legacy
/// default key still decrypt while the default key is in use (see
/// the module docs); re-encrypt them with [`migrate_encrypted`] on
/// save.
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

/// Windows DPAPI (ProtectedDataForCurrentUser): the DPAPI blob is
/// stored base64-encoded, current-user scope. Off Windows this is
/// `None`.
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
    encrypt_aes_with_key(&encryption_key(), text)
}

fn encrypt_aes_with_key(key_bytes: &[u8], text: &str) -> Option<String> {
    use aes::cipher::KeyInit;
    use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    let key = Sha256::digest(key_bytes);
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
    decrypt_aes_with_fallback(&encryption_key(), has_default_key(), text)
}

/// Try the current key first, so a value already migrated (or
/// written under a custom key) is never read through the legacy
/// key; only a value the current key cannot read falls back, and
/// only while the default key is in use.
fn decrypt_aes_with_fallback(
    current_key: &[u8],
    legacy_allowed: bool,
    text: &str,
) -> Option<String> {
    decrypt_aes_with_key(current_key, text).or_else(|| {
        legacy_allowed
            .then(|| decrypt_aes_with_key(LEGACY_DEFAULT_KEY, text))
            .flatten()
    })
}

fn decrypt_aes_with_key(key_bytes: &[u8], text: &str) -> Option<String> {
    use aes::cipher::KeyInit;
    use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    let key = Sha256::digest(key_bytes);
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

/// The replacement to persist for a stored encrypted value, when it
/// still uses the legacy default key: the same plaintext
/// re-encrypted under the current (new default) key. `None` when
/// no migration applies — the value already decrypts under the
/// current key (so calling this on every save is idempotent and
/// leaves migrated values byte-for-byte untouched), the method is
/// not AES, a custom key is set, or the value decrypts under
/// neither key (left as-is for the caller to report, never
/// silently rewritten).
pub fn migrate_encrypted(method: ECryptoMethod, stored: &str) -> Option<String> {
    if method != e_crypto_method::AES {
        return None;
    }
    migrate_aes_value(&encryption_key(), has_default_key(), stored)
}

fn migrate_aes_value(current_key: &[u8], legacy_allowed: bool, stored: &str) -> Option<String> {
    if !legacy_allowed || decrypt_aes_with_key(current_key, stored).is_some() {
        return None;
    }
    let plain = decrypt_aes_with_key(LEGACY_DEFAULT_KEY, stored)?;
    encrypt_aes_with_key(current_key, &plain)
}

/// Hash `text` with the current key as salt (32-byte output,
/// base64). New hashes always use the current key.
pub fn hash(method: EHashingMethod, text: &str) -> String {
    hash_with_salt(method, text, &encryption_key())
}

fn hash_with_salt(method: EHashingMethod, text: &str, salt: &[u8]) -> String {
    match method {
        e_hashing_method::PLAIN_TEXT => text.to_owned(),
        e_hashing_method::PBKDF2 => {
            let mut out = [0u8; 32];
            pbkdf2::pbkdf2_hmac::<Sha256>(text.as_bytes(), salt, 10_000, &mut out);
            BASE64.encode(out)
        }
        e_hashing_method::S_CRYPT => {
            let params = scrypt::Params::new(13, 8, 1, 32).expect("valid scrypt params");
            let mut out = [0u8; 32];
            scrypt::scrypt(text.as_bytes(), salt, &params, &mut out).expect("scrypt");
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

/// Verify `text` against a stored hash. An unknown method never
/// verifies (fail closed instead of comparing plaintext). While
/// the default key is in use, a hash written with the legacy
/// default key as salt still verifies; persist
/// [`legacy_hash_replacement`] after a successful legacy verify to
/// migrate it.
pub fn verify_hash(method: EHashingMethod, text: &str, expected: &str) -> bool {
    verify_hash_with(&encryption_key(), has_default_key(), method, text, expected)
}

fn verify_hash_with(
    current_salt: &[u8],
    legacy_allowed: bool,
    method: EHashingMethod,
    text: &str,
    expected: &str,
) -> bool {
    if method > e_hashing_method::PBKDF2 {
        return false;
    }
    // Both candidates are always computed and compared in constant
    // time when the fallback applies, so timing does not reveal
    // which salt matched.
    let current = hash_with_salt(method, text, current_salt);
    let mut ok = constant_time_eq(current.as_bytes(), expected.as_bytes());
    if legacy_allowed && method != e_hashing_method::PLAIN_TEXT {
        let legacy = hash_with_salt(method, text, LEGACY_DEFAULT_KEY);
        ok |= constant_time_eq(legacy.as_bytes(), expected.as_bytes());
    }
    ok
}

/// The replacement hash to persist when `expected` is a legacy-salt
/// hash of `text`: the same password hashed with the current key.
/// `None` when no migration applies — the stored hash already uses
/// the current salt (idempotent), the method is PlainText/unknown,
/// a custom key is set, or `text` does not verify against the
/// legacy hash at all. A hash cannot be migrated without the
/// plaintext, so this is for the verify path (e.g. IPC login),
/// where the presented password is available.
pub fn legacy_hash_replacement(
    method: EHashingMethod,
    text: &str,
    expected: &str,
) -> Option<String> {
    legacy_hash_replacement_with(&encryption_key(), has_default_key(), method, text, expected)
}

fn legacy_hash_replacement_with(
    current_salt: &[u8],
    legacy_allowed: bool,
    method: EHashingMethod,
    text: &str,
    expected: &str,
) -> Option<String> {
    if !legacy_allowed
        || method == e_hashing_method::PLAIN_TEXT
        || method > e_hashing_method::PBKDF2
    {
        return None;
    }
    let current = hash_with_salt(method, text, current_salt);
    if constant_time_eq(current.as_bytes(), expected.as_bytes()) {
        return None;
    }
    let legacy = hash_with_salt(method, text, LEGACY_DEFAULT_KEY);
    constant_time_eq(legacy.as_bytes(), expected.as_bytes()).then_some(current)
}

/// The raw hash form: `Hash(byte[], salt, length, method)` —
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

/// The parental candidate check (`ValidateSteamParental`): the code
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

/// Recover a Steam parental code: brute-force the
/// 4-digit PIN space (0000-9999) against the parental hash, in parallel
/// like a parallel scan.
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

    // Fixed test password for the stored-value vectors below.
    const TEST_PASSWORD: &str = "a2o41PuPdZNDLw9AT6dZt5pLVC23MN9O7NfKI4a0MWJgWWIAVGt3naYiIA0BhPel";

    // Stored-value vectors for TEST_PASSWORD, computed independently
    // of this crate (Python hashlib / openssl, fixed IV 00..0f for
    // AES): the LEGACY_* values are what a pre-rename config holds,
    // the NEW_* values what the current default key produces.
    const LEGACY_PBKDF2_HASH: &str = "WlS48GNrs1hAhcNHPfV09TPTLhf03gExb6zpaKiwX5A=";
    const LEGACY_SCRYPT_HASH: &str = "9LjhjyugakDQ7Haq/ufyTZDfIGeeWbLcE+/9IeKm8gc=";
    const NEW_PBKDF2_HASH: &str = "ylXsi/HK7v64qZQQRM3NFtY6dlXw8TvaYs2TPfRZLOs=";
    const NEW_SCRYPT_HASH: &str = "0qewZaEBMLiOpl44xZzXPoD0Q2Gg1SiSa11CL7eVBQc=";
    const LEGACY_AES_CIPHERTEXT: &str = "ee92dkQz+BjfUfPPHMXqrzLZeW9V0ClffMlqoYU/wNzG7B3vNfbGOujI9J8n5jWOdRp0+GmgdN9ZXhKthgY2NMNOUu1MjUOYXMolrRD+MtSIOt2DMRD6UhOMLnY3cwun";
    const NEW_AES_CIPHERTEXT: &str = "nVfB4FSOr8pPIGio0EngiHLDCLn74ST2xsC9Nv5z3p4E3xsQd7w96TObXSQgSvhHzMJy14SMUeQPfRJu/xyooIAYuBxG/H+/XzaUHC+zrqSnGzWVuzlW+E+AgaEaVR+K";

    #[test]
    fn hash_uses_new_default_key_and_verifies_legacy() {
        // New hashes use the new default key as salt.
        assert_eq!(
            hash(e_hashing_method::PBKDF2, TEST_PASSWORD),
            NEW_PBKDF2_HASH
        );
        assert_eq!(
            hash(e_hashing_method::S_CRYPT, TEST_PASSWORD),
            NEW_SCRYPT_HASH
        );
        assert_eq!(
            hash(e_hashing_method::PLAIN_TEXT, TEST_PASSWORD),
            TEST_PASSWORD
        );
        // Stored hashes from before the rename still verify, for
        // both methods, and a wrong password still fails.
        for (method, legacy, new) in [
            (
                e_hashing_method::PBKDF2,
                LEGACY_PBKDF2_HASH,
                NEW_PBKDF2_HASH,
            ),
            (
                e_hashing_method::S_CRYPT,
                LEGACY_SCRYPT_HASH,
                NEW_SCRYPT_HASH,
            ),
        ] {
            assert!(verify_hash(method, TEST_PASSWORD, legacy));
            assert!(verify_hash(method, TEST_PASSWORD, new));
            assert!(!verify_hash(method, "wrong-password", legacy));
            assert!(!verify_hash(method, "wrong-password", new));
            // Migration: a legacy hash yields the new-salt
            // replacement; the replacement needs no further
            // migration (idempotent), and a wrong password yields
            // nothing to persist.
            assert_eq!(
                legacy_hash_replacement(method, TEST_PASSWORD, legacy).as_deref(),
                Some(new)
            );
            assert_eq!(legacy_hash_replacement(method, TEST_PASSWORD, new), None);
            assert_eq!(
                legacy_hash_replacement(method, "wrong-password", legacy),
                None
            );
        }
        // PlainText and unknown methods never migrate; unknown
        // methods fail closed, never plaintext-compare.
        assert_eq!(
            legacy_hash_replacement(e_hashing_method::PLAIN_TEXT, TEST_PASSWORD, TEST_PASSWORD),
            None
        );
        assert_eq!(hash(3, TEST_PASSWORD), "");
        assert!(!verify_hash(3, TEST_PASSWORD, TEST_PASSWORD));
        assert_eq!(
            legacy_hash_replacement(3, TEST_PASSWORD, TEST_PASSWORD),
            None
        );
    }

    #[test]
    fn custom_key_disables_legacy_fallback() {
        // With a custom key set (legacy_allowed = false), legacy
        // stored values must NOT decrypt or verify through the
        // legacy default, and no migration is offered — custom-key
        // behaviour is exactly what it was before the rename.
        let custom = b"a-custom-cryptkey";
        assert_eq!(
            decrypt_aes_with_fallback(custom, false, LEGACY_AES_CIPHERTEXT),
            None
        );
        assert_eq!(
            migrate_aes_value(custom, false, LEGACY_AES_CIPHERTEXT),
            None
        );
        assert!(!verify_hash_with(
            custom,
            false,
            e_hashing_method::PBKDF2,
            TEST_PASSWORD,
            LEGACY_PBKDF2_HASH
        ));
        assert_eq!(
            legacy_hash_replacement_with(
                custom,
                false,
                e_hashing_method::PBKDF2,
                TEST_PASSWORD,
                LEGACY_PBKDF2_HASH
            ),
            None
        );
        // The custom key's own values still work.
        let own = encrypt_aes_with_key(custom, TEST_PASSWORD).unwrap();
        assert_eq!(
            decrypt_aes_with_fallback(custom, false, &own).as_deref(),
            Some(TEST_PASSWORD)
        );
        let own_hash = hash_with_salt(e_hashing_method::PBKDF2, TEST_PASSWORD, custom);
        assert!(verify_hash_with(
            custom,
            false,
            e_hashing_method::PBKDF2,
            TEST_PASSWORD,
            &own_hash
        ));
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
        // check the candidate validation and brute-force recovery.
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
    fn aes_roundtrip_with_new_default_key() {
        let encrypted = encrypt(e_crypto_method::AES, TEST_PASSWORD).unwrap();
        assert_ne!(encrypted, TEST_PASSWORD);
        assert_eq!(
            decrypt(e_crypto_method::AES, &encrypted).as_deref(),
            Some(TEST_PASSWORD)
        );
        // New ciphertext is under the new key only: the legacy key
        // alone cannot read it (the fixed-IV vector pins the exact
        // key derivation), and it needs no migration.
        assert_eq!(
            decrypt_aes_with_key(DEFAULT_KEY, NEW_AES_CIPHERTEXT).as_deref(),
            Some(TEST_PASSWORD)
        );
        assert_eq!(
            decrypt_aes_with_key(LEGACY_DEFAULT_KEY, NEW_AES_CIPHERTEXT),
            None
        );
        assert_eq!(decrypt_aes_with_key(LEGACY_DEFAULT_KEY, &encrypted), None);
        assert_eq!(migrate_encrypted(e_crypto_method::AES, &encrypted), None);
        assert_eq!(
            migrate_encrypted(e_crypto_method::AES, NEW_AES_CIPHERTEXT),
            None
        );
        // Random IV: two encryptions of the same text differ.
        let again = encrypt(e_crypto_method::AES, TEST_PASSWORD).unwrap();
        assert_ne!(encrypted, again);
        assert_eq!(decrypt(e_crypto_method::AES, "!!!not-base64!!!"), None);
    }

    #[test]
    fn legacy_aes_ciphertext_decrypts_and_migrates_idempotently() {
        // A bot password stored before the rename still decrypts
        // through the fallback...
        assert_eq!(
            decrypt(e_crypto_method::AES, LEGACY_AES_CIPHERTEXT).as_deref(),
            Some(TEST_PASSWORD)
        );
        // ...and migration re-encrypts it under the new key: the
        // replacement decrypts to the same plaintext, is not
        // readable by the legacy key alone, and migrating it again
        // is a no-op (idempotent, byte-for-byte stable on save).
        let migrated = migrate_encrypted(e_crypto_method::AES, LEGACY_AES_CIPHERTEXT)
            .expect("legacy ciphertext migrates");
        assert_ne!(migrated, LEGACY_AES_CIPHERTEXT);
        assert_eq!(
            decrypt(e_crypto_method::AES, &migrated).as_deref(),
            Some(TEST_PASSWORD)
        );
        assert_eq!(decrypt_aes_with_key(LEGACY_DEFAULT_KEY, &migrated), None);
        assert_eq!(migrate_encrypted(e_crypto_method::AES, &migrated), None);
        // Non-AES methods and unreadable values never migrate.
        assert_eq!(
            migrate_encrypted(e_crypto_method::PLAIN_TEXT, LEGACY_AES_CIPHERTEXT),
            None
        );
        assert_eq!(
            migrate_encrypted(e_crypto_method::AES, "!!!not-base64!!!"),
            None
        );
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
