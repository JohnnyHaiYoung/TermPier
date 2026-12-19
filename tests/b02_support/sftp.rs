//! In-memory SFTP v3 server handler used by the in-process SSH test double.
//! It exposes a static, read-only virtual filesystem; no host files are read
//! or written and all fixtures are synthetic.

use super::ServerState;
use russh_sftp::protocol::{
    Attrs, File, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode, Version,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SftpFixtureKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Clone, Debug)]
pub struct SftpFixture {
    pub name: String,
    pub kind: SftpFixtureKind,
    pub size: u64,
    pub mode: u32,
    pub mtime: u32,
}

impl SftpFixture {
    pub fn file(name: &str, size: u64, mode: u32) -> Self {
        Self {
            name: name.to_string(),
            kind: SftpFixtureKind::File,
            size,
            mode,
            mtime: 1_700_000_000,
        }
    }
    pub fn dir(name: &str, mode: u32) -> Self {
        Self {
            name: name.to_string(),
            kind: SftpFixtureKind::Dir,
            size: 4096,
            mode,
            mtime: 1_700_000_000,
        }
    }
    pub fn symlink(name: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: SftpFixtureKind::Symlink,
            size: 7,
            mode: 0o777,
            mtime: 1_700_000_000,
        }
    }
    pub fn other(name: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: SftpFixtureKind::Other,
            size: 0,
            mode: 0o644,
            mtime: 1_700_000_000,
        }
    }
    pub fn with_mtime(mut self, mtime: u32) -> Self {
        self.mtime = mtime;
        self
    }
    fn type_bits(&self) -> u32 {
        match self.kind {
            SftpFixtureKind::File => 0o100000,
            SftpFixtureKind::Dir => 0o040000,
            SftpFixtureKind::Symlink => 0o120000,
            SftpFixtureKind::Other => 0o010000,
        }
    }
    fn attrs(&self) -> FileAttributes {
        FileAttributes {
            size: Some(self.size),
            uid: None,
            user: None,
            gid: None,
            group: None,
            permissions: Some(self.type_bits() | (self.mode & 0o7777)),
            atime: None,
            mtime: Some(self.mtime),
        }
    }
}

/// One scripted READDIR page for R04-F pagination regressions.
#[derive(Clone, Debug)]
pub enum SftpScriptPage {
    /// A NAME response containing these entries (may contain only . and ..).
    Entries(Vec<SftpFixture>),
    PermissionDenied,
    NoSuchFile,
    Failure,
}

#[derive(Clone, Debug)]
pub struct SftpTestFs {
    pub home: String,
    dirs: BTreeMap<String, Vec<SftpFixture>>,
    denied: HashSet<String>,
    delays: Arc<Mutex<HashMap<String, Duration>>>,
    paged: BTreeMap<String, u32>,
    scripted: BTreeMap<String, Vec<SftpScriptPage>>,
    pub init_delay_ms: u64,
}

impl Default for SftpTestFs {
    fn default() -> Self {
        let mut fs = Self {
            home: "/home/dev".to_string(),
            dirs: BTreeMap::new(),
            denied: HashSet::new(),
            delays: Arc::new(Mutex::new(HashMap::new())),
            paged: BTreeMap::new(),
            scripted: BTreeMap::new(),
            init_delay_ms: 0,
        };
        fs.dir(
            "/home/dev",
            vec![
                SftpFixture::dir("src", 0o755),
                SftpFixture::file("readme.txt", 42, 0o644).with_mtime(1_700_123_456),
                SftpFixture::file("空格 文件.txt", 7, 0o600),
                SftpFixture::file(".hidden", 3, 0o600),
                SftpFixture::symlink("link-to-src"),
            ],
        );
        fs.dir(
            "/home/dev/src",
            vec![
                SftpFixture::file("main.rs", 1234, 0o644),
                SftpFixture::dir("nested", 0o755),
            ],
        );
        fs.dir("/home/dev/src/nested", vec![]);
        fs
    }
}

impl SftpTestFs {
    pub fn with_home(home: &str) -> Self {
        Self {
            home: normalize(home),
            dirs: BTreeMap::new(),
            denied: HashSet::new(),
            delays: Arc::new(Mutex::new(HashMap::new())),
            paged: BTreeMap::new(),
            scripted: BTreeMap::new(),
            init_delay_ms: 0,
        }
    }
    /// Replaces the entries returned for one existing directory.
    pub fn dir(&mut self, path: &str, entries: Vec<SftpFixture>) -> &mut Self {
        self.dirs.insert(normalize(path), entries);
        self
    }
    pub fn deny(&mut self, path: &str) -> &mut Self {
        self.denied.insert(normalize(path));
        self
    }
    /// Synthetic directory served 128 entries per READDIR page; no host files
    /// are materialised, so large-directory tests remain cheap and bounded.
    pub fn paged_dir(&mut self, path: &str, total: u32) -> &mut Self {
        let path = normalize(path);
        self.dirs.entry(path.clone()).or_default();
        self.paged.insert(path, total);
        self
    }
    /// Scripted READDIR pages: lets tests place only-dot pages, arbitrary
    /// names, errors and lookahead pages at exact wire boundaries.
    pub fn scripted_dir(&mut self, path: &str, pages: Vec<SftpScriptPage>) -> &mut Self {
        let path = normalize(path);
        self.dirs.entry(path.clone()).or_default();
        self.scripted.insert(path, pages);
        self
    }
    /// Artificial delay between subsystem acceptance and SFTP INIT handling.
    pub fn init_delay(&mut self, delay: Duration) -> &mut Self {
        self.init_delay_ms = delay.as_millis() as u64;
        self
    }
    /// Artificial READDIR delay for the old-request isolation tests.
    pub fn delay(&mut self, path: &str, delay: Duration) -> &mut Self {
        self.delays.lock().unwrap().insert(normalize(path), delay);
        self
    }
    fn delay_for(&self, path: &str) -> Duration {
        self.delays
            .lock()
            .unwrap()
            .get(&normalize(path))
            .copied()
            .unwrap_or_default()
    }
    pub fn is_dir(&self, path: &str) -> bool {
        let path = normalize(path);
        path == "/"
            || self.dirs.contains_key(&path)
            || self
                .dirs
                .keys()
                .any(|key| key.starts_with(&format!("{path}/")))
    }
    pub fn resolve(&self, raw: &str) -> String {
        if raw.is_empty() || raw == "." {
            return self.home.clone();
        }
        if raw.starts_with('/') {
            normalize(raw)
        } else {
            normalize(&format!("{}/{}", self.home.trim_end_matches('/'), raw))
        }
    }
    fn is_denied(&self, path: &str) -> bool {
        self.denied
            .iter()
            .any(|denied| path == denied || path.starts_with(&format!("{denied}/")))
    }
    fn dir_attrs(&self, mtime: u32) -> FileAttributes {
        FileAttributes {
            size: Some(4096),
            uid: None,
            user: None,
            gid: None,
            group: None,
            permissions: Some(0o040755),
            atime: None,
            mtime: Some(mtime),
        }
    }
    fn entries(&self, path: &str) -> Vec<SftpFixture> {
        self.dirs.get(&normalize(path)).cloned().unwrap_or_default()
    }
    fn attrs_for(&self, path: &str) -> Result<FileAttributes, StatusCode> {
        let path = normalize(path);
        if self.is_denied(&path) {
            return Err(StatusCode::PermissionDenied);
        }
        if self.is_dir(&path) {
            return Ok(self.dir_attrs(1_700_000_000));
        }
        let (parent, name) = split_parent(&path);
        if let Some(entry) = self
            .entries(&parent)
            .into_iter()
            .find(|entry| entry.name == name)
        {
            return Ok(entry.attrs());
        }
        Err(StatusCode::NoSuchFile)
    }
}

fn split_parent(path: &str) -> (String, String) {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) => ("/".to_string(), trimmed[1..].to_string()),
        Some(index) => (
            trimmed[..index].to_string(),
            trimmed[index + 1..].to_string(),
        ),
        None => ("/".to_string(), trimmed.to_string()),
    }
}

fn normalize(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    format!("/{}", parts.join("/"))
}

pub(super) struct TestSftpHandler {
    fs: Arc<SftpTestFs>,
    state: Arc<Mutex<ServerState>>,
    open: HashMap<Vec<u8>, String>,
    finished: HashSet<Vec<u8>>,
    paged_pages: HashMap<Vec<u8>, usize>,
    scripted_pages: HashMap<Vec<u8>, usize>,
    next_handle: u64,
}

impl TestSftpHandler {
    pub(super) fn new(fs: Arc<SftpTestFs>, state: Arc<Mutex<ServerState>>) -> Self {
        Self {
            fs,
            state,
            open: HashMap::new(),
            finished: HashSet::new(),
            paged_pages: HashMap::new(),
            scripted_pages: HashMap::new(),
            next_handle: 1,
        }
    }
}

impl russh_sftp::server::Handler for TestSftpHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let resolved = self.fs.resolve(&path.to_string());
        self.fs.attrs_for(&resolved)?;
        Ok(Name {
            id,
            files: vec![File::dummy(resolved)],
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let resolved = self.fs.resolve(&path.to_string());
        Ok(Attrs {
            id,
            attrs: self.fs.attrs_for(&resolved)?,
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let resolved = self.fs.resolve(&path.to_string());
        let attrs = self.fs.attrs_for(&resolved)?;
        if !attrs.is_dir() {
            return Err(StatusCode::Failure);
        }
        self.state.lock().unwrap().sftp_opendirs += 1;
        self.next_handle += 1;
        let handle_key = format!("dir-{}", self.next_handle).into_bytes();
        self.open.insert(handle_key.clone(), resolved);
        Ok(Handle {
            id,
            handle: SftpHandle::from(handle_key.as_slice()),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let key = handle.as_bytes().to_vec();
        let Some(path) = self.open.get(&key).cloned() else {
            return Err(StatusCode::Failure);
        };
        if let Some(pages) = self.fs.scripted.get(&path).cloned() {
            let page = *self.scripted_pages.get(&key).unwrap_or(&0);
            if page >= pages.len() {
                return Err(StatusCode::Eof);
            }
            self.scripted_pages.insert(key, page + 1);
            return match &pages[page] {
                SftpScriptPage::Entries(rows) => {
                    let files = rows
                        .iter()
                        .map(|row| File {
                            filename: SftpString::from(row.name.clone()),
                            longname: String::new(),
                            attrs: row.attrs(),
                        })
                        .collect::<Vec<_>>();
                    self.state.lock().unwrap().sftp_readdirs += 1;
                    Ok(Name { id, files })
                }
                SftpScriptPage::PermissionDenied => Err(StatusCode::PermissionDenied),
                SftpScriptPage::NoSuchFile => Err(StatusCode::NoSuchFile),
                SftpScriptPage::Failure => Err(StatusCode::Failure),
            };
        }
        if let Some(total) = self.fs.paged.get(&path).copied() {
            let page = *self.paged_pages.get(&key).unwrap_or(&0);
            let start = page.saturating_mul(128);
            let total = total as usize;
            if start >= total {
                return Err(StatusCode::Eof);
            }
            let end = (start + 128).min(total);
            let files = (start..end)
                .map(|index| {
                    let name = format!("sample-{index:05}.log");
                    let item = SftpFixture::file(&name, 22, 0o644);
                    File {
                        filename: SftpString::from(name),
                        longname: String::new(),
                        attrs: item.attrs(),
                    }
                })
                .collect::<Vec<_>>();
            self.paged_pages.insert(key, page + 1);
            self.state.lock().unwrap().sftp_readdirs += 1;
            return Ok(Name { id, files });
        }
        // First READDIR returns all entries; the next one reports EOF as the
        // protocol expects. This mirrors a small OpenSSH directory response.
        if !self.finished.insert(key) {
            return Err(StatusCode::Eof);
        }
        let delay = self.fs.delay_for(&path);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let files = self
            .fs
            .entries(&path)
            .into_iter()
            .map(|entry| File {
                filename: SftpString::from(entry.name.clone()),
                longname: String::new(),
                attrs: entry.attrs(),
            })
            .collect::<Vec<_>>();
        self.state.lock().unwrap().sftp_readdirs += 1;
        Ok(Name { id, files })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        let key = handle.as_bytes().to_vec();
        self.open.remove(&key);
        self.finished.remove(&key);
        self.paged_pages.remove(&key);
        self.scripted_pages.remove(&key);
        self.state.lock().unwrap().sftp_closes += 1;
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".to_string(),
            language_tag: "en-US".to_string(),
        })
    }
}
