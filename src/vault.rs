//! The vault: one folder outside every repo, holding one encrypted file per project and environment.
//! The key lives in the OS keychain, or in `HUSH_KEY`; while `HUSH_KEY` is set the keychain is never touched.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::crypto::{self, MasterKey};
use crate::names::check_path_name;

pub type Secrets = BTreeMap<String, String>;

const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Meta {
    version: u32,
    key_id: String,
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

fn create_private_dir(path: &Path) -> Result<()> {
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
        let secrets =
            serde_json::from_slice(&plain).map_err(|_| anyhow::anyhow!("{} holds invalid data", file.display()))?;
        Ok(Some(secrets))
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
        let plain = Zeroizing::new(serde_json::to_vec(&secrets)?);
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
            .update("demo", "dev", |s| Ok(s.insert("A".into(), "1".into())))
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
            .update("demo", "dev", |s| Ok(s.insert("A".into(), "1".into())))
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
            .update("demo", "dev", |s| Ok(s.insert("A".into(), "1".into())))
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
                        s.insert(name.clone(), value.clone());
                        Ok(())
                    })
                    .unwrap();
                expected.insert(name.clone(), value.clone());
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
