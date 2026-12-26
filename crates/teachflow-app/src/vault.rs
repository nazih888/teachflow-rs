//! Saved sign-ins.
//!
//! The user does not have to remember a login for every site. Teachflow keeps
//! them in one encrypted file, `<home>/.teachflow/vault/signins.json`, and the
//! agent may use one on the site it belongs to after the user said so once.
//!
//! How it is kept safe:
//!  - The file is encrypted and authenticated with a 32-byte key. The key is
//!    in the system keyring when there is one (`secret-tool`, part of GNOME
//!    Keyring) and otherwise in `key` next to the file, readable by the user
//!    only.
//!  - The encryption is built from SHA-256 (which the project already uses):
//!    keys and the stream of the cipher come from HMAC-SHA256. It is a sound
//!    way to do it without adding a cryptography library, and the file format
//!    says which method it is, so that a standard one can take over later.
//!  - The agent can never read this folder: the file policy and the terminal
//!    refuse it, and commands in the sandbox do not see it.
//!  - Passwords leave this module only to be typed into the site they belong
//!    to, and are never part of a session, a log or a message to the chat.

use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use teachflow_core::credentials::SignInMaterial;
use teachflow_core::desktop::same_site;
use teachflow_core::types::{made_up_person, password_from_bytes, short_id};

const METHOD: &str = "sha256-ctr+hmac-sha256";
const SERVICE: &str = "Teachflow";
const KEY_NAME: &str = "signins-key";
/// More than anybody needs, and a bound on the size of the file.
const MAX_SIGN_INS: usize = 500;

// ---------------------------------------------------------------------------
// The cipher, from SHA-256 alone
// ---------------------------------------------------------------------------

/// HMAC-SHA256 (RFC 2104).
pub fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut padded = [0u8; BLOCK];
    if key.len() > BLOCK {
        padded[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        padded[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    for byte in padded {
        inner.update([byte ^ 0x36]);
        outer.update([byte ^ 0x5c]);
    }
    inner.update(message);
    outer.update(inner.finalize());
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Independent keys for encrypting and for authenticating, from one secret.
fn sub_keys(key: &[u8; 32], salt: &[u8]) -> ([u8; 32], [u8; 32]) {
    let mut a = b"teachflow-signins/enc".to_vec();
    a.extend_from_slice(salt);
    let mut b = b"teachflow-signins/mac".to_vec();
    b.extend_from_slice(salt);
    (hmac(key, &a), hmac(key, &b))
}

fn keystream(enc_key: &[u8; 32], nonce: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut counter: u32 = 0;
    while out.len() < len {
        let mut block = nonce.to_vec();
        block.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&hmac(enc_key, &block));
        counter = counter.wrapping_add(1);
    }
    out.truncate(len);
    out
}

/// Encrypt and authenticate. The tag covers the salt, the nonce and the text,
/// so that a changed byte anywhere is noticed.
pub fn seal(key: &[u8; 32], salt: &[u8], nonce: &[u8], plain: &[u8]) -> (Vec<u8>, [u8; 32]) {
    let (enc, mac) = sub_keys(key, salt);
    let stream = keystream(&enc, nonce, plain.len());
    let sealed: Vec<u8> = plain.iter().zip(stream).map(|(a, b)| a ^ b).collect();
    let mut covered = salt.to_vec();
    covered.extend_from_slice(nonce);
    covered.extend_from_slice(&sealed);
    (sealed, hmac(&mac, &covered))
}

/// Decrypt, or say that this was not made with this key or was changed.
pub fn open_sealed(key: &[u8; 32], salt: &[u8], nonce: &[u8], sealed: &[u8], tag: &[u8; 32]) -> Result<Vec<u8>, String> {
    let (enc, mac) = sub_keys(key, salt);
    let mut covered = salt.to_vec();
    covered.extend_from_slice(nonce);
    covered.extend_from_slice(sealed);
    let expected = hmac(&mac, &covered);
    let difference = expected.iter().zip(tag).fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if difference != 0 {
        return Err("the saved sign-ins cannot be opened with this key (the file was changed, or the key is gone)".into());
    }
    let stream = keystream(&enc, nonce, sealed.len());
    Ok(sealed.iter().zip(stream).map(|(a, b)| a ^ b).collect())
}

// ---------------------------------------------------------------------------
// What is saved
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub id: String,
    /// The site it belongs to, as an origin: `https://marrakech-food.ma`.
    pub origin: String,
    /// What the user sees in the list.
    pub label: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub first_name: String,
    #[serde(default)]
    pub last_name: String,
    /// Teachflow made this login during a task.
    #[serde(default)]
    pub made_up: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_used: Option<DateTime<Utc>>,
}

/// A saved sign-in without its password, for lists and for the chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInView {
    pub id: String,
    pub origin: String,
    pub label: String,
    pub username: String,
    pub email: String,
    pub made_up: bool,
    pub created_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
}

impl SignIn {
    pub fn view(&self) -> SignInView {
        SignInView {
            id: self.id.clone(),
            origin: self.origin.clone(),
            label: self.label.clone(),
            username: self.username.clone(),
            email: self.email.clone(),
            made_up: self.made_up,
            created_at: self.created_at,
            last_used: self.last_used,
        }
    }

    /// "sara@mail.com", for sentences like "Sign in as …".
    pub fn who(&self) -> String {
        if !self.email.is_empty() {
            self.email.clone()
        } else if !self.username.is_empty() {
            self.username.clone()
        } else {
            self.label.clone()
        }
    }

    pub fn material(&self) -> SignInMaterial {
        SignInMaterial {
            origin: self.origin.clone(),
            username: self.username.clone(),
            email: self.email.clone(),
            password: self.password.clone(),
            first_name: self.first_name.clone(),
            last_name: self.last_name.clone(),
            made_up: self.made_up,
        }
    }
}

/// What the user types into the card or into the settings.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewSignIn {
    pub origin: String,
    pub label: String,
    pub username: String,
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SealedFile {
    method: String,
    salt: String,
    nonce: String,
    tag: String,
    data: String,
}

// ---------------------------------------------------------------------------
// The key
// ---------------------------------------------------------------------------

fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    // The system's random generator. Without one the sign-ins would be
    // predictable, so rather stop.
    getrandom::getrandom(&mut out).expect("this system has no random number generator");
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect()
}

/// `0600`, the user's own file only.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = path.with_extension("part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&part)?.write_all(bytes)?;
    std::fs::rename(&part, path)
}

/// The key in the system keyring, through `secret-tool` (GNOME Keyring).
struct Keyring;

impl Keyring {
    fn available() -> bool {
        cfg!(target_os = "linux") && crate_on_path("secret-tool")
    }

    fn run(args: &[&str], input: Option<&str>) -> Option<String> {
        use std::io::Write;
        let mut command = std::process::Command::new("secret-tool");
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().ok()?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(text.as_bytes()).ok()?;
        }
        let output = child.wait_with_output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn get() -> Option<[u8; 32]> {
        let text = Self::run(&["lookup", "service", SERVICE, "key", KEY_NAME], None)?;
        from_hex(&text).and_then(|b| <[u8; 32]>::try_from(b).ok())
    }

    fn store(key: &[u8; 32]) -> bool {
        let stored = Self::run(
            &["store", "--label", "Teachflow saved sign-ins", "service", SERVICE, "key", KEY_NAME],
            Some(&hex(key)),
        );
        stored.is_some()
    }
}

fn crate_on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyPlace {
    /// GNOME Keyring or a compatible one.
    Keyring,
    /// A file that only the user can read.
    File,
    /// Made for this run only: nothing is written to disk.
    Memory,
}

// ---------------------------------------------------------------------------
// The vault
// ---------------------------------------------------------------------------

pub struct Vault {
    dir: PathBuf,
    key: [u8; 32],
    key_place: KeyPlace,
    memory: bool,
    /// A run that keeps its sign-ins in memory only (the command line).
    held: std::sync::Mutex<Vec<SignIn>>,
}

impl Vault {
    /// Open the vault under `home/.teachflow/vault`, making it the first time.
    /// `use_keyring` can be turned off, for tests and for people who prefer
    /// the file.
    pub fn open(home: &Path, use_keyring: bool) -> Self {
        let dir = home.join(teachflow_core::permissions::STATE_DIR).join(teachflow_core::permissions::VAULT_DIR);
        let _ = std::fs::create_dir_all(&dir);
        let key_file = dir.join("key");
        // The key of an existing file has to be found where it was put.
        let file_exists = key_file.exists();
        let (key, key_place) = if use_keyring && Keyring::available() {
            match Keyring::get() {
                Some(key) => (key, KeyPlace::Keyring),
                None if !file_exists => {
                    let fresh: [u8; 32] = random_bytes(32).try_into().unwrap();
                    if Keyring::store(&fresh) {
                        (fresh, KeyPlace::Keyring)
                    } else {
                        (Self::file_key(&key_file), KeyPlace::File)
                    }
                }
                None => (Self::file_key(&key_file), KeyPlace::File),
            }
        } else {
            (Self::file_key(&key_file), KeyPlace::File)
        };
        Self { dir, key, key_place, memory: false, held: std::sync::Mutex::new(Vec::new()) }
    }

    /// A vault that lives in memory only, for `--mock` and tests.
    pub fn in_memory() -> Self {
        Self { dir: PathBuf::new(), key: random_bytes(32).try_into().unwrap(), key_place: KeyPlace::Memory, memory: true, held: std::sync::Mutex::new(Vec::new()) }
    }

    fn file_key(path: &Path) -> [u8; 32] {
        if let Some(key) = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| from_hex(&t))
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
        {
            return key;
        }
        let fresh: [u8; 32] = random_bytes(32).try_into().unwrap();
        if let Err(e) = write_private(path, hex(&fresh).as_bytes()) {
            tracing::warn!("cannot keep the key of the saved sign-ins: {e}");
        }
        fresh
    }

    pub fn key_place(&self) -> KeyPlace {
        self.key_place
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join("signins.json")
    }

    fn load(&self) -> Result<Vec<SignIn>, String> {
        if self.memory {
            return Ok(self.held.lock().unwrap_or_else(|p| p.into_inner()).clone());
        }
        let path = self.path();
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(Vec::new());
        };
        let file: SealedFile =
            serde_json::from_slice(&bytes).map_err(|_| "the file of the saved sign-ins is damaged".to_string())?;
        let decode = |t: &str| base64::engine::general_purpose::STANDARD.decode(t).map_err(|_| "the file of the saved sign-ins is damaged".to_string());
        let (salt, nonce, tag, data) = (decode(&file.salt)?, decode(&file.nonce)?, decode(&file.tag)?, decode(&file.data)?);
        let tag: [u8; 32] = tag.try_into().map_err(|_| "the file of the saved sign-ins is damaged".to_string())?;
        let plain = open_sealed(&self.key, &salt, &nonce, &data, &tag)?;
        serde_json::from_slice(&plain).map_err(|_| "the file of the saved sign-ins is damaged".to_string())
    }

    fn save(&self, sign_ins: &[SignIn]) -> Result<(), String> {
        if self.memory {
            *self.held.lock().unwrap_or_else(|p| p.into_inner()) = sign_ins.to_vec();
            return Ok(());
        }
        let salt = random_bytes(16);
        let nonce = random_bytes(16);
        let plain = serde_json::to_vec(sign_ins).map_err(|e| e.to_string())?;
        let (sealed, tag) = seal(&self.key, &salt, &nonce, &plain);
        let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let file = SealedFile {
            method: METHOD.into(),
            salt: encode(&salt),
            nonce: encode(&nonce),
            tag: encode(&tag),
            data: encode(&sealed),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        write_private(&self.path(), &bytes).map_err(|e| format!("cannot save the sign-ins: {e}"))
    }

    /// All of them, without passwords. A vault that cannot be opened gives an
    /// empty list and a note for the log; the agent is told that there are no
    /// saved sign-ins rather than being handed an error.
    pub fn list(&self) -> Vec<SignInView> {
        match self.load() {
            Ok(list) => list.iter().map(SignIn::view).collect(),
            Err(e) => {
                tracing::warn!("{e}");
                Vec::new()
            }
        }
    }

    pub fn problem(&self) -> Option<String> {
        self.load().err()
    }

    /// The saved sign-ins that belong to this site, the one used last first.
    pub fn for_site(&self, origin: &str) -> Vec<SignIn> {
        let mut found: Vec<SignIn> = self
            .load()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| same_site(&s.origin, origin))
            .collect();
        found.sort_by(|a, b| b.last_used.cmp(&a.last_used).then(b.created_at.cmp(&a.created_at)));
        found
    }

    pub fn get(&self, id: &str) -> Option<SignIn> {
        self.load().ok()?.into_iter().find(|s| s.id == id)
    }

    pub fn add(&self, new: NewSignIn) -> Result<SignInView, String> {
        let origin = origin_for(&new.origin)?;
        if new.password.is_empty() {
            return Err("a sign-in needs a password".into());
        }
        if new.username.trim().is_empty() && new.email.trim().is_empty() {
            return Err("give the user name or the e-mail address".into());
        }
        let mut list = self.load()?;
        if list.len() >= MAX_SIGN_INS {
            return Err("there are too many saved sign-ins; remove some first".into());
        }
        let who = if !new.email.trim().is_empty() { new.email.trim().to_string() } else { new.username.trim().to_string() };
        let sign_in = SignIn {
            id: format!("li-{}", short_id()),
            label: if new.label.trim().is_empty() { who } else { new.label.trim().to_string() },
            origin,
            username: new.username.trim().to_string(),
            email: new.email.trim().to_string(),
            password: new.password,
            first_name: new.first_name.trim().to_string(),
            last_name: new.last_name.trim().to_string(),
            made_up: false,
            created_at: Utc::now(),
            last_used: None,
        };
        list.push(sign_in.clone());
        self.save(&list)?;
        Ok(sign_in.view())
    }

    /// Change one. Fields that are left out stay as they are; an empty
    /// password keeps the old one.
    pub fn change(&self, id: &str, new: NewSignIn) -> Result<SignInView, String> {
        let mut list = self.load()?;
        let at = list.iter().position(|s| s.id == id).ok_or("this sign-in is not saved any more")?;
        let origin = if new.origin.trim().is_empty() { list[at].origin.clone() } else { origin_for(&new.origin)? };
        let item = &mut list[at];
        item.origin = origin;
        if !new.label.trim().is_empty() {
            item.label = new.label.trim().to_string();
        }
        item.username = new.username.trim().to_string();
        item.email = new.email.trim().to_string();
        if !new.password.is_empty() {
            item.password = new.password;
        }
        if !new.first_name.trim().is_empty() {
            item.first_name = new.first_name.trim().to_string();
        }
        if !new.last_name.trim().is_empty() {
            item.last_name = new.last_name.trim().to_string();
        }
        if item.username.is_empty() && item.email.is_empty() {
            return Err("give the user name or the e-mail address".into());
        }
        let view = item.view();
        self.save(&list)?;
        Ok(view)
    }

    pub fn remove(&self, id: &str) -> bool {
        let Ok(mut list) = self.load() else { return false };
        let before = list.len();
        list.retain(|s| s.id != id);
        list.len() != before && self.save(&list).is_ok()
    }

    /// Note that it was used, so that it comes first next time.
    pub fn touch(&self, id: &str) {
        if let Ok(mut list) = self.load() {
            if let Some(item) = list.iter_mut().find(|s| s.id == id) {
                item.last_used = Some(Utc::now());
                let _ = self.save(&list);
            }
        }
    }

    /// Make a new login for a site: a made-up name, a user name and a strong
    /// password. The e-mail address is the user's own, when they gave one.
    pub fn make_up(&self, origin: &str, email: &str) -> Result<SignIn, String> {
        let origin = origin_for(origin)?;
        let seed = random_bytes(16);
        let (first, last, tag) = made_up_person(&seed);
        let site = teachflow_core::desktop::site_host(&origin);
        let base = site.split('.').next().unwrap_or("user").replace('-', "");
        let mut list = self.load()?;
        let taken: Vec<String> = list.iter().filter(|s| same_site(&s.origin, &origin)).map(|s| s.username.to_lowercase()).collect();
        let mut username = format!("{first}.{last}.{}", &tag[tag.len().saturating_sub(4)..]).to_lowercase();
        username.retain(|c| c.is_ascii_alphanumeric() || c == '.');
        while taken.contains(&username) {
            username.push_str(&format!("{}", seed[3] % 9));
        }
        let sign_in = SignIn {
            id: format!("li-{}", short_id()),
            label: if email.trim().is_empty() { format!("{username} (made by Teachflow)") } else { email.trim().to_string() },
            origin,
            username,
            email: email.trim().to_string(),
            password: password_from_bytes(&random_bytes(24)),
            first_name: first,
            last_name: last,
            made_up: true,
            created_at: Utc::now(),
            last_used: None,
        };
        let _ = base;
        list.push(sign_in.clone());
        self.save(&list)?;
        Ok(sign_in)
    }

    /// Change the password of one, for a site that made the user choose.
    pub fn set_password(&self, id: &str, password: &str) -> Result<(), String> {
        if password.is_empty() {
            return Err("the password is empty".into());
        }
        let mut list = self.load()?;
        let item = list.iter_mut().find(|s| s.id == id).ok_or("this sign-in is not saved any more")?;
        item.password = password.to_string();
        self.save(&list)
    }
}

/// Turn what the user typed into an origin: `marrakech-food.ma` →
/// `https://marrakech-food.ma`.
pub fn origin_for(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("name the site, for example example.com".into());
    }
    let full = if typed.contains("://") { typed.to_string() } else { format!("https://{typed}") };
    let url = url::Url::parse(&full).map_err(|_| format!("'{typed}' is not a web address"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!("'{typed}' is not a web address"));
    }
    Ok(url.origin().ascii_serialization())
}

/// Is this folder the vault itself?
pub fn is_vault_dir(home: &Path, path: &Path) -> bool {
    path.starts_with(home.join(teachflow_core::permissions::STATE_DIR).join(teachflow_core::permissions::VAULT_DIR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cipher_round_trips_and_notices_every_change() {
        let key = [7u8; 32];
        let (salt, nonce) = (b"0123456789abcdef", b"fedcba9876543210");
        let plain = "sara@mail.com\npässwörd!".as_bytes();
        let (sealed, tag) = seal(&key, salt, nonce, plain);
        assert_ne!(sealed, plain);
        assert_eq!(open_sealed(&key, salt, nonce, &sealed, &tag).unwrap(), plain);
        let mut changed = sealed.clone();
        changed[0] ^= 1;
        assert!(open_sealed(&key, salt, nonce, &changed, &tag).is_err());
        let mut other_key = key;
        other_key[0] ^= 1;
        assert!(open_sealed(&other_key, salt, nonce, &sealed, &tag).is_err());
        assert!(open_sealed(&key, b"x123456789abcdef", nonce, &sealed, &tag).is_err());
    }

    #[test]
    fn hmac_matches_the_textbook_example() {
        // RFC 4231, test case 2.
        assert_eq!(
            hex(&hmac(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn sign_ins_are_saved_encrypted_and_found_by_site() {
        let home = tempfile::tempdir().unwrap();
        let vault = Vault::open(home.path(), false);
        let added = vault
            .add(NewSignIn {
                origin: "Marrakech-food.ma/login".into(),
                email: "sara@mail.com".into(),
                password: "hunter2-secret".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(added.origin, "https://marrakech-food.ma");
        assert_eq!(added.label, "sara@mail.com");
        let file = std::fs::read_to_string(vault.path()).unwrap();
        assert!(!file.contains("hunter2-secret") && !file.contains("sara@mail.com"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(vault.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Opened again with the key next to it.
        let again = Vault::open(home.path(), false);
        assert_eq!(again.list().len(), 1);
        let found = again.for_site("https://www.marrakech-food.ma/account");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].password, "hunter2-secret");
        assert!(again.for_site("https://evil-marrakech-food.ma").is_empty());
        // The list never carries the password.
        assert!(!serde_json::to_string(&again.list()).unwrap().contains("hunter2"));
        assert!(again.remove(&added.id) && again.list().is_empty());
    }

    #[test]
    fn a_new_login_is_strong_and_made_for_its_site() {
        let vault = Vault::in_memory();
        let made = vault.make_up("https://shop.example", "").unwrap();
        assert!(made.made_up);
        assert!(made.password.chars().count() >= 16);
        assert!(made.password.chars().any(|c| c.is_ascii_uppercase()));
        assert!(made.password.chars().any(|c| c.is_ascii_lowercase()));
        assert!(made.password.chars().any(|c| c.is_ascii_digit()));
        assert!(made.username.contains('.'), "{}", made.username);
        assert!(made.email.is_empty());
        let other = vault.make_up("https://shop.example", "me@mail.com").unwrap();
        assert_ne!(other.username, made.username);
        assert_eq!(other.email, "me@mail.com");
        assert!(vault.set_password(&made.id, "chosen-by-me").is_ok());
        assert_eq!(vault.get(&made.id).unwrap().password, "chosen-by-me");
        assert!(vault.add(NewSignIn { origin: "x.ma".into(), username: "a".into(), ..Default::default() }).is_err());
    }
}
