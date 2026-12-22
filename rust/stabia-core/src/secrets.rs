//! How API keys are written to disk: never in clear.
//!
//! On Windows they are sealed with DPAPI (bound to the user account) plus a secret of Stabia's
//! own, so that a generic tool decrypting the account's DPAPI data does not open them. Elsewhere
//! with ChaCha20-Poly1305, under a key made from the machine and a random file only the owner
//! can read.
//!
//! What this cannot do: a program built on purpose, running as the same user, can repeat what
//! Stabia does. Only a password typed at every start would prevent that.

use once_cell::sync::OnceCell;
use sha2::{Digest, Sha256};

const PREFIX: &str = "enc1:";
const APPLICATION: &[u8] = b"Stabia/secrets/v1 \xc2\xb7 IA AGENT";

pub fn is_sealed(stored: &str) -> bool {
    stored.starts_with(PREFIX)
}

/// The random part, made once per installation.
fn salt() -> Result<Vec<u8>, String> {
    use std::io::Write;
    let dir = dirs::home_dir().ok_or("no home folder")?.join(".stabia");
    let path = dir.join("secret.salt");
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if !path.is_file() {
        std::fs::create_dir_all(&dir).map_err(fail)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let fresh = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()].map(uuid::Uuid::into_bytes).concat();
        match options.open(&path) {
            Ok(mut file) => file.write_all(&fresh).map_err(fail)?,
            // Another process made it first.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(fail(e)),
        }
    }
    let salt = std::fs::read(&path).map_err(fail)?;
    if salt.len() < 32 {
        return Err(format!("{} is damaged", path.display()));
    }
    Ok(salt)
}

fn master() -> Result<&'static [u8; 32], String> {
    static MASTER: OnceCell<[u8; 32]> = OnceCell::new();
    MASTER.get_or_try_init(|| {
        let mut hash = Sha256::new();
        hash.update(APPLICATION);
        hash.update(salt()?);
        if cfg!(not(windows)) {
            hash.update(std::fs::read("/etc/machine-id").unwrap_or_default());
        }
        Ok(hash.finalize().into())
    })
}

pub fn seal(secret: &str) -> Result<String, String> {
    let bytes = platform::seal(master()?, secret.as_bytes()).ok_or("the key could not be encrypted")?;
    Ok(format!("{PREFIX}{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

/// Text that was never sealed is taken as it is: a key typed by hand.
pub fn open(stored: &str) -> Result<String, String> {
    let Some(hex) = stored.strip_prefix(PREFIX) else {
        return Ok(stored.to_string());
    };
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    bytes
        .and_then(|b| platform::open(master().ok()?, &b))
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(|| "a saved key belongs to another account or computer: add it again".to_string())
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct Blob {
        length: u32,
        data: *mut u8,
    }

    type Crypt = unsafe extern "system" fn(*const Blob, *const u16, *const Blob, *mut c_void, *mut c_void, u32, *mut Blob) -> i32;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(i: *const Blob, d: *const u16, e: *const Blob, r: *mut c_void, p: *mut c_void, f: u32, o: *mut Blob) -> i32;
        fn CryptUnprotectData(i: *const Blob, d: *const u16, e: *const Blob, r: *mut c_void, p: *mut c_void, f: u32, o: *mut Blob) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    const NO_UI: u32 = 0x1;

    fn blob(bytes: &[u8]) -> Option<Blob> {
        Some(Blob { length: u32::try_from(bytes.len()).ok()?, data: bytes.as_ptr().cast_mut() })
    }

    fn call(function: Crypt, entropy: &[u8], input: &[u8]) -> Option<Vec<u8>> {
        let (source, extra) = (blob(input)?, blob(entropy)?);
        let mut out = Blob { length: 0, data: null_mut() };
        // SAFETY: `source` and `extra` point at slices alive for the whole call, which only reads
        // them; on success `out` is a buffer of `length` bytes that we copy and then free.
        unsafe {
            if function(&source, null(), &extra, null_mut(), null_mut(), NO_UI, &mut out) == 0 {
                return None;
            }
            let bytes = std::slice::from_raw_parts(out.data, out.length as usize).to_vec();
            LocalFree(out.data.cast());
            Some(bytes)
        }
    }

    pub fn seal(entropy: &[u8; 32], input: &[u8]) -> Option<Vec<u8>> {
        call(CryptProtectData, entropy, input)
    }

    pub fn open(entropy: &[u8; 32], input: &[u8]) -> Option<Vec<u8>> {
        call(CryptUnprotectData, entropy, input)
    }
}

#[cfg(not(windows))]
mod platform {
    use chacha20poly1305::aead::{Aead, KeyInit};
    use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
    use sha2::{Digest, Sha256};

    pub fn seal(key: &[u8; 32], input: &[u8]) -> Option<Vec<u8>> {
        let nonce = Sha256::digest(uuid::Uuid::new_v4().as_bytes());
        let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
        let sealed = cipher.encrypt(Nonce::from_slice(&nonce[..12]), input).ok()?;
        Some([&nonce[..12], &sealed].concat())
    }

    pub fn open(key: &[u8; 32], input: &[u8]) -> Option<Vec<u8>> {
        let (nonce, sealed) = input.split_at_checked(12)?;
        ChaCha20Poly1305::new(Key::from_slice(key)).decrypt(Nonce::from_slice(nonce), sealed).ok()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sealed_key_shows_nothing_and_opens_only_intact() {
        let sealed = super::seal("sk-very-secret").unwrap();
        assert!(super::is_sealed(&sealed) && !sealed.contains("secret"));
        assert_ne!(sealed, super::seal("sk-very-secret").unwrap(), "never the same twice");
        assert_eq!(super::open(&sealed).unwrap(), "sk-very-secret");
        let mut broken = sealed.clone();
        broken.truncate(sealed.len() - 2);
        assert!(super::open(&broken).is_err());
        assert_eq!(super::open("typed by hand").unwrap(), "typed by hand");
    }
}
