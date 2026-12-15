//! The vault: one folder outside every repo, holding one encrypted file per project and environment.
//! The key lives in the OS keychain, or in `HUSH_KEY`; while `HUSH_KEY` is set the keychain is never touched.

use std::collections::BTreeMap;
use std::fs::{self, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::crypto::{self, MasterKey};
use crate::names::check_path_name;

pub type Secrets = BTreeMap<String, Zeroizing<String>>;
pub type Usage = BTreeMap<String, u64>;

const FORMAT: u32 = 1;
const USAGE_FILE: &str = "usage.hush";
const USAGE_AAD: &str = "hush/v1/usage";
const USAGE_LOCK_TRIES: u32 = 10;
const USAGE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

#[derive(Serialize, Deserialize)]
struct Meta {
    version: u32,
    key_id: String,
}

#[derive(Default)]
pub struct SecretBuf(Zeroizing<Vec<u8>>);

impl SecretBuf {
    pub fn into_inner(self) -> Zeroizing<Vec<u8>> {
        self.0
    }

    pub fn read_from(mut reader: impl io::Read) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut out = SecretBuf::default();
        let mut chunk = Zeroizing::new(vec![0u8; 64 * 1024]);
        loop {
            match reader.read(&mut chunk[..]) {
                Ok(0) => return Ok(out.into_inner()),
                Ok(n) => out.write_all(&chunk[..n])?,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for SecretBuf {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let needed = self.0.len() + bytes.len();
        if needed > self.0.capacity() {
            let mut bigger = Zeroizing::new(Vec::with_capacity(needed.max(2 * self.0.capacity()).max(64)));
            bigger.extend_from_slice(&self.0);
            self.0 = bigger;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn to_json(secrets: &Secrets, pretty: bool) -> Result<Zeroizing<Vec<u8>>> {
    let view: BTreeMap<&str, &str> = secrets.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut out = SecretBuf::default();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &view)?;
    } else {
        serde_json::to_writer(&mut out, &view)?;
    }
    Ok(out.into_inner())
}

pub fn dotenv_line(name: &str, value: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(name.len() + 2 * value.len() + 3));
    out.push_str(name);
    out.push_str("=\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn from_json(plain: &[u8]) -> Option<Secrets> {
    let raw: BTreeMap<String, &RawValue> = serde_json::from_slice(plain).ok()?;
    raw.into_iter()
        .map(|(name, value)| Some((name, json_string(value.get())?)))
        .collect()
}

fn names_from_json(plain: &[u8]) -> Option<Vec<String>> {
    let raw: BTreeMap<String, &RawValue> = serde_json::from_slice(plain).ok()?;
    for value in raw.values() {
        let s = value.get();
        if !(s.len() >= 2 && s.starts_with('"') && s.ends_with('"')) {
            return None;
        }
    }
    Some(raw.into_keys().collect())
}

fn json_string(raw: &str) -> Option<Zeroizing<String>> {
    let body = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = Zeroizing::new(String::with_capacity(body.len()));
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next()? {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let high = hex4(&mut chars)?;
                if (0xD800..0xDC00).contains(&high) {
                    if (chars.next()?, chars.next()?) != ('\\', 'u') {
                        return None;
                    }
                    let low = hex4(&mut chars)?;
                    if !(0xDC00..0xE000).contains(&low) {
                        return None;
                    }
                    char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00))?
                } else {
                    char::from_u32(high)?
                }
            }
            _ => return None,
        });
    }
    Some(out)
}

fn hex4(chars: &mut std::str::Chars) -> Option<u32> {
    (0..4).try_fold(0, |n, _| Some(n * 16 + chars.next()?.to_digit(16)?))
}

pub fn home() -> Result<PathBuf> {
    home_from(std::env::var_os("HUSH_HOME"))
}

fn home_from(var: Option<std::ffi::OsString>) -> Result<PathBuf> {
    match var {
        Some(p) => {
            ensure!(
                !p.to_string_lossy().trim().is_empty(),
                "HUSH_HOME is set but empty; unset it or point it at the vault folder"
            );
            Ok(PathBuf::from(p))
        }
        None => Ok(dirs::data_dir()
            .context("cannot find the user data folder; set HUSH_HOME")?
            .join("hush")),
    }
}

fn read_meta(home: &Path) -> Result<Option<Meta>> {
    let path = home.join("vault.toml");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let meta: Meta = toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
    ensure!(
        meta.version == FORMAT,
        "the vault uses format {}, which this hush does not know; update hush",
        meta.version
    );
    Ok(Some(meta))
}

fn require_meta(home: &Path) -> Result<Meta> {
    read_meta(home)?.with_context(|| format!("no hush vault at {}; run `hush setup` first", home.display()))
}

pub fn require_vault(home: &Path) -> Result<()> {
    require_meta(home).map(|_| ())
}

fn env_key() -> Result<Option<MasterKey>> {
    key_from(std::env::var("HUSH_KEY"))
}

fn key_from(var: Result<String, std::env::VarError>) -> Result<Option<MasterKey>> {
    match var {
        Ok(s) => {
            let s = Zeroizing::new(s);
            ensure!(
                !s.trim().is_empty(),
                "HUSH_KEY is set but empty; unset it to use the OS keychain, or set it to the vault key"
            );
            Ok(Some(
                crypto::decode_key(&s).context("HUSH_KEY is not a valid hush key")?,
            ))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("HUSH_KEY is not valid text"),
    }
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
    };
    #[cfg(not(unix))]
    let made = fs::create_dir_all(path);
    made.with_context(|| format!("creating {}", path.display()))
}

pub struct SetupOutcome {
    pub created_vault: bool,
    pub new_key: bool,
    pub key_from_env: bool,
}

pub fn setup(home: &Path, recovered: Option<MasterKey>) -> Result<SetupOutcome> {
    let meta = read_meta(home)?;
    if meta.is_none() {
        match &recovered {
            None => refuse_orphaned_files(home)?,
            Some(r) => check_recovered_key(home, r)?,
        }
    }
    let mut new_key = false;
    let key_from_env;
    let key = if let Some(k) = env_key()? {
        ensure!(
            recovered.is_none(),
            "HUSH_KEY is set; unset it to restore a key into the OS keychain"
        );
        key_from_env = true;
        k
    } else {
        key_from_env = false;
        match (keychain::load()?, recovered) {
            (Some(existing), Some(r)) => {
                ensure!(
                    existing[..] == r[..],
                    "the OS keychain already holds a different hush key; hush will not overwrite it"
                );
                existing
            }
            (Some(existing), None) => existing,
            (None, Some(r)) => {
                if let Some(m) = &meta {
                    ensure!(
                        crypto::key_id(&r) == m.key_id,
                        "that recovery key does not match the vault at {}",
                        home.display()
                    );
                }
                keychain::store(&r)?;
                r
            }
            (None, None) => {
                ensure!(
                    meta.is_none(),
                    "the vault at {} exists but its key is not in the OS keychain; run `hush setup --recover` with your recovery key",
                    home.display()
                );
                let k = crypto::new_key();
                keychain::store(&k)?;
                new_key = true;
                k
            }
        }
    };

    if let Some(m) = meta {
        ensure!(
            crypto::key_id(&key) == m.key_id,
            "the hush key does not match the vault at {} (key {}, vault {})",
            home.display(),
            crypto::key_id(&key),
            m.key_id
        );
        return Ok(SetupOutcome {
            created_vault: false,
            new_key,
            key_from_env,
        });
    }
    create_private_dir(&home.join("projects"))?;
    let meta = toml::to_string(&Meta {
        version: FORMAT,
        key_id: crypto::key_id(&key),
    })?;
    write_new_meta(home, &meta)?;
    Ok(SetupOutcome {
        created_vault: true,
        new_key,
        key_from_env,
    })
}

fn secret_files(home: &Path) -> Result<Vec<(String, String, PathBuf)>> {
    let projects = home.join("projects");
    let entries = match fs::read_dir(&projects) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", projects.display())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let project = entry.file_name().to_string_lossy().into_owned();
        for f in fs::read_dir(entry.path())? {
            let path = f?.path();
            if let Some(env) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".hush"))
            {
                out.push((project.clone(), env.to_owned(), path));
            }
        }
    }
    Ok(out)
}

fn refuse_orphaned_files(home: &Path) -> Result<()> {
    ensure!(
        secret_files(home)?.is_empty(),
        "{} holds encrypted secrets but vault.toml is missing; restore vault.toml from your copy of the vault, or run `hush setup --recover` with your recovery key",
        home.join("projects").display()
    );
    Ok(())
}

fn check_recovered_key(home: &Path, key: &MasterKey) -> Result<()> {
    let files = secret_files(home)?;
    for (project, env, path) in &files {
        let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if crypto::open(key, &Vault::aad(project, env), &data).is_ok() {
            return Ok(());
        }
    }
    ensure!(
        files.is_empty(),
        "that recovery key opens none of the {} encrypted files in {}; check the key and try again. Nothing was stored",
        files.len(),
        home.join("projects").display()
    );
    Ok(())
}

fn write_new_meta(home: &Path, meta: &str) -> Result<()> {
    let path = home.join("vault.toml");
    let mut tmp = NamedTempFile::new_in(home).context("creating a temporary file in the vault")?;
    tmp.write_all(meta.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(&path).map_err(|e| {
        if e.error.kind() == ErrorKind::AlreadyExists {
            anyhow::anyhow!(
                "{} appeared while hush setup was running; run `hush setup` again to check it",
                path.display()
            )
        } else {
            anyhow::Error::new(e.error).context(format!("writing {}", path.display()))
        }
    })?;
    Ok(())
}

fn project_dir(home: &Path, project: &str) -> Result<PathBuf> {
    check_path_name("project", project)?;
    Ok(home.join("projects").join(project))
}

pub fn project_exists(home: &Path, project: &str) -> Result<bool> {
    Ok(project_dir(home, project)?.is_dir())
}

pub fn create_project(home: &Path, project: &str) -> Result<bool> {
    require_vault(home)?;
    let dir = project_dir(home, project)?;
    if dir.is_dir() {
        return Ok(false);
    }
    create_private_dir(&dir)?;
    Ok(true)
}

fn lock_project(dir: &Path) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))
        .context("opening the project lock")?;
    lock.lock().context("waiting for the project lock")?;
    Ok(lock)
}

pub fn delete_project(home: &Path, project: &str) -> Result<()> {
    let dir = project_dir(home, project)?;
    ensure!(dir.is_dir(), "no project '{project}' in the vault");
    let mut lock = lock_project(&dir)?;
    lock.write_all(b"deleted")
        .and_then(|()| lock.sync_all())
        .context("marking the project as deleted")?;
    for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if entry.file_name() == ".lock" {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        }
        .with_context(|| format!("deleting {}", path.display()))?;
    }
    drop(lock);
    fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))
}

pub fn projects(home: &Path) -> Result<Vec<(String, Vec<String>)>> {
    require_vault(home)?;
    let mut out = Vec::new();
    for entry in fs::read_dir(home.join("projects")).context("reading the projects folder")? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() || check_path_name("project", &name).is_err() {
            continue;
        }
        let mut envs = Vec::new();
        for f in fs::read_dir(entry.path())? {
            let f = f?.file_name().to_string_lossy().into_owned();
            if let Some(env) = f.strip_suffix(".hush")
                && check_path_name("environment", env).is_ok()
            {
                envs.push(env.to_owned());
            }
        }
        envs.sort();
        out.push((name, envs));
    }
    out.sort();
    Ok(out)
}

pub struct Vault {
    home: PathBuf,
    key: MasterKey,
}

impl Vault {
    pub fn open(home: PathBuf) -> Result<Vault> {
        let meta = require_meta(&home)?;
        let key = match env_key()? {
            Some(k) => k,
            None => keychain::load()?.context(
                "no hush key in the OS keychain; run `hush setup --recover` with your recovery key, or set HUSH_KEY",
            )?,
        };
        ensure!(
            crypto::key_id(&key) == meta.key_id,
            "the hush key does not match the vault at {} (key {}, vault {})",
            home.display(),
            crypto::key_id(&key),
            meta.key_id
        );
        Ok(Vault { home, key })
    }

    pub fn key(&self) -> &MasterKey {
        &self.key
    }

    fn paths(&self, project: &str, env: &str) -> Result<(PathBuf, PathBuf)> {
        check_path_name("environment", env)?;
        let dir = project_dir(&self.home, project)?;
        ensure!(
            dir.is_dir(),
            "no project '{project}' in the vault; create it with `hush init` in its repo or `hush project create {project}`"
        );
        let file = dir.join(format!("{env}.hush"));
        Ok((dir, file))
    }

    fn aad(project: &str, env: &str) -> String {
        format!("hush/v1/{project}/{env}")
    }

    pub fn read(&self, project: &str, env: &str) -> Result<Option<Secrets>> {
        let (_, file) = self.paths(project, env)?;
        let data = match fs::read(&file) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let plain = crypto::open(&self.key, &Self::aad(project, env), &data)
            .with_context(|| format!("reading {}", file.display()))?;
        let secrets = from_json(&plain).with_context(|| format!("{} holds invalid data", file.display()))?;
        Ok(Some(secrets))
    }

    pub fn read_names(&self, project: &str, env: &str) -> Result<Option<Vec<String>>> {
        let (_, file) = self.paths(project, env)?;
        let data = match fs::read(&file) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let plain = crypto::open(&self.key, &Self::aad(project, env), &data)
            .with_context(|| format!("reading {}", file.display()))?;
        let names = names_from_json(&plain).with_context(|| format!("{} holds invalid data", file.display()))?;
        Ok(Some(names))
    }

    pub fn update<T>(&self, project: &str, env: &str, change: impl FnOnce(&mut Secrets) -> Result<T>) -> Result<T> {
        let (dir, file) = self.paths(project, env)?;
        let lock = lock_project(&dir)?;
        ensure!(
            lock.metadata()?.len() == 0,
            "project '{project}' is being deleted, or an earlier `hush project delete {project}` did not finish; nothing was written"
        );

        let mut secrets = self.read(project, env)?.unwrap_or_default();
        let out = change(&mut secrets)?;
        let plain = to_json(&secrets, false)?;
        let sealed = crypto::seal(&self.key, &Self::aad(project, env), &plain)?;

        let mut tmp = NamedTempFile::new_in(&dir).context("creating a temporary file in the vault")?;
        tmp.write_all(&sealed)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&file)
            .map_err(|e| e.error)
            .with_context(|| format!("replacing {}", file.display()))?;
        drop(lock);
        Ok(out)
    }

    pub fn remove(&self, project: &str, env: &str, name: &str) -> Result<()> {
        self.update(project, env, |s| {
            s.remove(name)
                .map(drop)
                .with_context(|| format!("no secret {name} in {project}/{env}"))
        })
    }

    pub fn last_used(&self) -> Result<Usage> {
        let path = self.home.join(USAGE_FILE);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Usage::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(crypto::open(&self.key, USAGE_AAD, &data)
            .ok()
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default())
    }

    pub fn record_use<'a>(&self, project: &str, env: &str, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.change_usage(|usage| {
            for name in names {
                usage.insert(usage_key(project, env, name), now);
            }
        })
    }

    pub fn forget_use<'a>(&self, project: &str, env: &str, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
        self.change_usage(|usage| {
            for name in names {
                usage.remove(&usage_key(project, env, name));
            }
        })
    }

    fn change_usage(&self, change: impl FnOnce(&mut Usage)) -> Result<()> {
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.home.join("usage.lock"))
            .context("opening the usage lock")?;
        let mut tries = 0;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if tries < USAGE_LOCK_TRIES => {
                    tries += 1;
                    std::thread::sleep(USAGE_LOCK_WAIT);
                }
                Err(TryLockError::WouldBlock) => bail!("another hush is updating the usage file"),
                Err(TryLockError::Error(e)) => return Err(e).context("locking the usage file"),
            }
        }
        let mut usage = self.last_used()?;
        change(&mut usage);
        self.drop_missing(&mut usage);
        let sealed = crypto::seal(&self.key, USAGE_AAD, &serde_json::to_vec(&usage)?)?;
        let mut tmp = NamedTempFile::new_in(&self.home).context("creating a temporary file in the vault")?;
        tmp.write_all(&sealed)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.home.join(USAGE_FILE))
            .map_err(|e| e.error)
            .context("replacing the usage file")?;
        drop(lock);
        Ok(())
    }

    fn drop_missing(&self, usage: &mut Usage) {
        let mut present: BTreeMap<(String, String), bool> = BTreeMap::new();
        usage.retain(|key, _| {
            let mut parts = key.splitn(3, '/');
            let (Some(project), Some(env), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
                return false;
            };
            *present.entry((project.to_owned(), env.to_owned())).or_insert_with(|| {
                check_path_name("environment", env).is_ok()
                    && project_dir(&self.home, project).is_ok_and(|dir| dir.join(format!("{env}.hush")).is_file())
            })
        });
    }
}

pub fn usage_key(project: &str, env: &str, name: &str) -> String {
    format!("{project}/{env}/{name}")
}

#[cfg(test)]
pub(crate) mod freed_memory {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) const MARKER: &str = "qx7-secret-marker-9f3b";
    static FREED_WITH_MARKER: AtomicUsize = AtomicUsize::new(0);

    struct ScanOnFree;

    unsafe impl GlobalAlloc for ScanOnFree {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            if block.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()) {
                FREED_WITH_MARKER.fetch_add(1, Ordering::SeqCst);
            }
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOC: ScanOnFree = ScanOnFree;

    pub(crate) fn freed_with_marker() -> usize {
        FREED_WITH_MARKER.load(Ordering::SeqCst)
    }

    pub(crate) fn secret(repeats: usize, tail: &str) -> Zeroizing<String> {
        let mut s = Zeroizing::new(String::with_capacity(repeats * MARKER.len() + tail.len()));
        for _ in 0..repeats {
            s.push_str(MARKER);
        }
        s.push_str(tail);
        s
    }

    struct SmallReads<'a>(&'a [u8]);

    impl io::Read for SmallReads<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let n = out.len().min(100).min(self.0.len());
            out[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn a_dotenv_line_leaves_no_freed_copy_of_its_value() {
        let value = secret(1, "\n\"$\\\n\"$\\");
        drop(dotenv_line("NAME", &value));
        drop(value);
        assert_eq!(freed_with_marker(), 0);
    }

    #[test]
    fn no_freed_block_still_holds_a_secret_value() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("projects").join("demo")).unwrap();
        let vault = Vault {
            home: home.path().to_path_buf(),
            key: crypto::new_key(),
        };
        vault
            .update("demo", "dev", |s| {
                s.insert("PLAIN".into(), secret(20, ""));
                s.insert("ESCAPED".into(), secret(1, "\n\"$\\\u{1}/é😀"));
                Ok(())
            })
            .unwrap();
        let secrets = vault.read("demo", "dev").unwrap().unwrap();
        assert_eq!(secrets["ESCAPED"].as_str(), secret(1, "\n\"$\\\u{1}/é😀").as_str());
        drop(to_json(&secrets, true).unwrap());
        drop(secrets);

        let input = secret(400, "");
        let read = SecretBuf::read_from(SmallReads(input.as_bytes())).unwrap();
        assert_eq!(&read[..], input.as_bytes());
        drop(read);
        drop(input);

        assert_eq!(freed_with_marker(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_hush_home_or_hush_key_is_an_error() {
        for empty in ["", "  ", "\t"] {
            let e = home_from(Some(empty.into())).unwrap_err();
            assert!(e.to_string().contains("HUSH_HOME"), "{e}");
            let e = key_from(Ok(empty.into())).err().unwrap();
            assert!(e.to_string().contains("HUSH_KEY"), "{e}");
        }
        assert_eq!(home_from(Some("x".into())).unwrap(), PathBuf::from("x"));
        assert!(key_from(Err(std::env::VarError::NotPresent)).unwrap().is_none());
        assert!(key_from(Ok("00".repeat(32))).unwrap().is_some());
    }

    #[test]
    fn a_new_key_is_refused_next_to_existing_secrets() {
        let home = tempfile::tempdir().unwrap();
        refuse_orphaned_files(home.path()).unwrap();
        let project = home.path().join("projects").join("demo");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(".lock"), "").unwrap();
        refuse_orphaned_files(home.path()).unwrap();
        fs::write(project.join("dev.hush"), "x").unwrap();
        let e = refuse_orphaned_files(home.path()).unwrap_err().to_string();
        assert!(e.contains("vault.toml") && e.contains("--recover"), "{e}");
    }

    #[test]
    fn a_recovery_key_must_open_the_existing_secrets() {
        let home = tempfile::tempdir().unwrap();
        let key = crypto::new_key();
        check_recovered_key(home.path(), &key).unwrap();
        fs::create_dir_all(home.path().join("projects").join("demo")).unwrap();
        let vault = Vault {
            home: home.path().to_path_buf(),
            key: crypto::new_key(),
        };
        vault
            .update("demo", "dev", |s| Ok(s.insert("A".into(), Zeroizing::new("1".into()))))
            .unwrap();
        fs::write(home.path().join("projects").join("demo").join("prod.hush"), "damaged").unwrap();
        let e = check_recovered_key(home.path(), &key).unwrap_err().to_string();
        assert!(e.contains("opens none of the 2 encrypted files"), "{e}");
        check_recovered_key(home.path(), &vault.key).unwrap();
    }

    #[test]
    fn deleting_a_project_waits_for_its_lock_and_turns_later_writers_away() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("projects").join("demo");
        fs::create_dir_all(&dir).unwrap();
        let vault = Vault {
            home: home.path().to_path_buf(),
            key: crypto::new_key(),
        };
        vault
            .update("demo", "dev", |s| Ok(s.insert("A".into(), Zeroizing::new("1".into()))))
            .unwrap();
        let writer = fs::OpenOptions::new().write(true).open(dir.join(".lock")).unwrap();
        writer.lock().unwrap();
        let deleting = std::thread::spawn({
            let home = home.path().to_path_buf();
            move || delete_project(&home, "demo")
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            !deleting.is_finished() && dir.join("dev.hush").exists(),
            "delete did not wait for the project lock"
        );
        writer.unlock().unwrap();
        deleting.join().unwrap().unwrap();
        assert!(!dir.exists());
        writer.lock().unwrap();
        assert!(
            writer.metadata().unwrap().len() > 0,
            "a waiting writer cannot tell the project is gone"
        );
        drop(writer);

        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".lock"), "deleted").unwrap();
        let e = vault.update("demo", "dev", |_| Ok(())).unwrap_err().to_string();
        assert!(e.contains("being deleted"), "{e}");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "a writer touched a deleted project"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_delete_that_fails_partway_keeps_turning_writers_away() {
        use std::os::windows::fs::OpenOptionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("projects").join("demo");
        fs::create_dir_all(&dir).unwrap();
        let vault = Vault {
            home: home.path().to_path_buf(),
            key: crypto::new_key(),
        };
        vault
            .update("demo", "dev", |s| Ok(s.insert("A".into(), Zeroizing::new("1".into()))))
            .unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join("dev.hush"))
            .unwrap();
        assert!(delete_project(home.path(), "demo").is_err());
        drop(held);
        let before = fs::read(dir.join("dev.hush")).unwrap();
        let e = vault.update("demo", "dev", |_| Ok(())).unwrap_err().to_string();
        assert!(e.contains("being deleted"), "{e}");
        assert_eq!(fs::read(dir.join("dev.hush")).unwrap(), before);
        delete_project(home.path(), "demo").unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn last_use_is_sealed_and_forgets_secrets_that_are_gone() {
        let home = tempfile::tempdir().unwrap();
        for project in ["web", "api"] {
            fs::create_dir_all(home.path().join("projects").join(project)).unwrap();
        }
        let vault = Vault {
            home: home.path().to_path_buf(),
            key: crypto::new_key(),
        };
        for (project, name) in [("web", "STRIPE_KEY"), ("web", "DB_URL"), ("api", "TOKEN")] {
            vault
                .update(
                    project,
                    "dev",
                    |s| Ok(s.insert(name.into(), Zeroizing::new("v".into()))),
                )
                .unwrap();
        }
        assert!(vault.last_used().unwrap().is_empty());
        vault.record_use("web", "dev", ["STRIPE_KEY", "DB_URL"]).unwrap();
        vault.record_use("api", "dev", ["TOKEN"]).unwrap();
        let used = vault.last_used().unwrap();
        assert_eq!(
            used.keys().collect::<Vec<_>>(),
            ["api/dev/TOKEN", "web/dev/DB_URL", "web/dev/STRIPE_KEY"]
        );
        assert!(used.values().all(|t| *t > 1_700_000_000));
        let on_disk = fs::read(home.path().join(USAGE_FILE)).unwrap();
        assert!(crypto::open(&vault.key, "hush/v1/web/dev", &on_disk).is_err());
        assert!(!on_disk.windows(6).any(|w| w == b"DB_URL"));

        vault.forget_use("web", "dev", ["DB_URL"]).unwrap();
        delete_project(home.path(), "api").unwrap();
        vault.record_use("web", "dev", ["STRIPE_KEY"]).unwrap();
        assert_eq!(
            vault.last_used().unwrap().keys().collect::<Vec<_>>(),
            ["web/dev/STRIPE_KEY"]
        );

        fs::write(home.path().join(USAGE_FILE), "damaged").unwrap();
        assert!(vault.last_used().unwrap().is_empty());
        vault.record_use("web", "dev", ["STRIPE_KEY"]).unwrap();
        assert_eq!(vault.last_used().unwrap().len(), 1);
    }

    #[test]
    fn vault_toml_is_never_overwritten() {
        let home = tempfile::tempdir().unwrap();
        write_new_meta(home.path(), "first").unwrap();
        assert!(write_new_meta(home.path(), "second").is_err());
        assert_eq!(fs::read_to_string(home.path().join("vault.toml")).unwrap(), "first");
        assert_eq!(
            fs::read_dir(home.path()).unwrap().count(),
            1,
            "temporary file left behind"
        );
    }

    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_missing_secret_service_points_to_hush_key() {
        let cause = || Box::new(std::io::Error::other("org.freedesktop.DBus.Error.ServiceUnknown"));
        for (e, linux) in [
            (keyring::Error::PlatformFailure(cause()), keychain::NO_SECRET_SERVICE),
            (keyring::Error::NoStorageAccess(cause()), keychain::KEYRING_LOCKED),
        ] {
            let message = format!("{:#}", keychain::failed(e, "reading the hush key"));
            assert!(message.contains("ServiceUnknown"), "{message}");
            if cfg!(target_os = "linux") {
                assert!(message.starts_with(linux), "{message}");
            } else {
                assert!(message.starts_with("reading the hush key: "), "{message}");
            }
        }
        let message = format!(
            "{:#}",
            keychain::failed(keyring::Error::BadEncoding(vec![0xff]), "reading the hush key")
        );
        assert!(message.starts_with("reading the hush key: "), "{message}");
    }

    #[test]
    fn json_strings_decode_like_serde_json() {
        for raw in [
            r#""""#,
            r#""\ud83d\ude00 \u00e9 \/ \b\f\n\r\t \" \\""#,
            r#""\ud83d""#,
            r#""\ude00""#,
            r#""\ud83d\u0041""#,
            r#""\ud83dx""#,
            r#""\x""#,
            r#""\u12g4""#,
            "1",
            "{}",
        ] {
            assert_eq!(
                json_string(raw).as_deref().map(String::as_str),
                serde_json::from_str::<String>(raw).ok().as_deref(),
                "{raw}"
            );
        }
    }

    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    fn seeded() -> ProptestConfig {
        ProptestConfig {
            cases: 24,
            rng_seed: RngSeed::Fixed(3),
            failure_persistence: None,
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(seeded())]

        #[test]
        fn any_string_round_trips_through_the_vault_json(
            value in "(?s).{0,40}",
            escapes in r#"(\\["\\/bfnrt]|\\u[0-9a-fA-F]{4}|[^"\\\x00-\x1f]){0,20}"#,
        ) {
            let raw = serde_json::to_string(&value).unwrap();
            prop_assert_eq!(json_string(&raw), Some(Zeroizing::new(value.clone())));
            let raw = format!("\"{escapes}\"");
            prop_assert_eq!(json_string(&raw), serde_json::from_str::<String>(&raw).ok().map(Zeroizing::new));
            let secrets: Secrets = [
                ("A".to_owned(), Zeroizing::new(value.clone())),
                ("B_2".to_owned(), Zeroizing::new(escapes)),
            ]
            .into();
            let plain: BTreeMap<&str, &str> = secrets.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            prop_assert_eq!(&to_json(&secrets, false).unwrap()[..], &serde_json::to_vec(&plain).unwrap()[..]);
            prop_assert_eq!(&to_json(&secrets, true).unwrap()[..], &serde_json::to_vec_pretty(&plain).unwrap()[..]);
            prop_assert_eq!(from_json(&serde_json::to_vec(&plain).unwrap()), Some(secrets));
        }

        #[test]
        fn updates_read_back_as_one_map_and_never_reach_the_disk_in_plaintext(
            writes in proptest::collection::vec(("[A-Z_][A-Z0-9_]{0,8}", "[^\u{0}]{8,40}"), 1..6),
        ) {
            let home = tempfile::tempdir().unwrap();
            fs::create_dir_all(home.path().join("projects").join("demo")).unwrap();
            let vault = Vault {
                home: home.path().to_path_buf(),
                key: crypto::new_key(),
            };
            let mut expected = Secrets::new();
            for (name, value) in &writes {
                vault
                    .update("demo", "dev", |s| {
                        s.insert(name.clone(), Zeroizing::new(value.clone()));
                        Ok(())
                    })
                    .unwrap();
                expected.insert(name.clone(), Zeroizing::new(value.clone()));
            }
            prop_assert_eq!(vault.read("demo", "dev").unwrap(), Some(expected));

            let file = home.path().join("projects").join("demo").join("dev.hush");
            let on_disk = fs::read(&file).unwrap();
            for (_, value) in &writes {
                prop_assert!(!on_disk.windows(value.len()).any(|w| w == value.as_bytes()));
            }
            let refused = vault.update("demo", "dev", |s| -> Result<()> {
                s.clear();
                bail!("refused")
            });
            prop_assert!(refused.is_err());
            prop_assert_eq!(fs::read(&file).unwrap(), on_disk);
        }
    }
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod keychain {
    use super::*;

    const SERVICE: &str = "hush";
    const ACCOUNT: &str = "vault-key";

    #[cfg(windows)]
    fn credential() -> keyring::Result<keyring::windows::WinCredential> {
        keyring::windows::WinCredential::new_with_target(None, SERVICE, ACCOUNT)
    }

    #[cfg(target_os = "macos")]
    fn credential() -> keyring::Result<keyring::macos::MacCredential> {
        keyring::macos::MacCredential::new_with_target(None, SERVICE, ACCOUNT)
    }

    #[cfg(target_os = "linux")]
    fn credential() -> keyring::Result<keyring::secret_service::SsCredential> {
        keyring::secret_service::SsCredential::new_with_target(None, SERVICE, ACCOUNT)
    }

    fn entry() -> Result<keyring::Entry> {
        let credential = credential().map_err(|e| failed(e, "opening the OS keychain"))?;
        Ok(keyring::Entry::new_with_credential(Box::new(credential)))
    }

    pub const NO_SECRET_SERVICE: &str = "cannot reach a Secret Service keyring (it needs a D-Bus session and a running keyring such as GNOME Keyring or KWallet); set HUSH_KEY to the vault key instead, see https://github.com/GabrielEzerzer/hush#machines-without-a-keychain";

    pub const KEYRING_LOCKED: &str = "the Secret Service keyring is locked, its unlock prompt was dismissed, or there is no default keyring; unlock or create one and run the command again, or set HUSH_KEY, see https://github.com/GabrielEzerzer/hush#machines-without-a-keychain";

    pub fn failed(e: keyring::Error, doing: &'static str) -> anyhow::Error {
        let context = match e {
            keyring::Error::PlatformFailure(_) if cfg!(target_os = "linux") => NO_SECRET_SERVICE,
            keyring::Error::NoStorageAccess(_) if cfg!(target_os = "linux") => KEYRING_LOCKED,
            _ => doing,
        };
        anyhow::Error::new(e).context(context)
    }

    pub fn load() -> Result<Option<MasterKey>> {
        match entry()?.get_password() {
            Ok(s) => {
                let s = Zeroizing::new(s);
                Ok(Some(
                    crypto::decode_key(&s).context("the hush key in the OS keychain is corrupt")?,
                ))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(failed(e, "reading the hush key from the OS keychain")),
        }
    }

    pub fn store(key: &MasterKey) -> Result<()> {
        entry()?
            .set_password(&crypto::encode_key(key))
            .map_err(|e| failed(e, "saving the hush key to the OS keychain"))?;
        let back = load()?.context("the OS keychain did not keep the hush key")?;
        ensure!(
            back[..] == key[..],
            "the OS keychain returned a different key than the one saved"
        );
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod keychain {
    use super::*;

    pub fn load() -> Result<Option<MasterKey>> {
        Ok(None)
    }

    pub fn store(_: &MasterKey) -> Result<()> {
        bail!("hush has no OS keychain support on this platform; set HUSH_KEY to a vault key (64 hex digits) instead")
    }
}
