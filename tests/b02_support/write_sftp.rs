//! Mutable in-memory SFTP server handler for B04b transfer tests.
//! No host filesystem is touched; all paths/data are synthetic.

use super::ServerState;
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString,
    Status, StatusCode, Version,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
enum WriteNodeKind {
    Dir,
    File,
    Symlink,
}

#[derive(Clone, Debug)]
struct WriteNode {
    kind: WriteNodeKind,
    data: Vec<u8>,
    mode: u32,
    mtime: u32,
    link_target: String,
}

#[derive(Clone, Debug)]
pub struct WriteSftpFs {
    nodes: BTreeMap<String, WriteNode>,
    pub fail_rename: HashSet<String>,
    pub fail_write_prefixes: Vec<String>,
    pub fail_read_prefixes: Vec<String>,
    pub write_delay_ms: u64,
    pub read_delay_ms: u64,
    pub delete_delay_ms: u64,
    pub advertise_posix_rename: bool,
}

impl Default for WriteSftpFs {
    fn default() -> Self {
        let mut fs = Self {
            nodes: BTreeMap::new(),
            fail_rename: HashSet::new(),
            fail_write_prefixes: Vec::new(),
            fail_read_prefixes: Vec::new(),
            write_delay_ms: 0,
            read_delay_ms: 0,
            delete_delay_ms: 0,
            advertise_posix_rename: true,
        };
        for path in ["/", "/home", "/home/dev"] {
            fs.nodes.insert(
                path.to_string(),
                WriteNode {
                    kind: WriteNodeKind::Dir,
                    data: Vec::new(),
                    mode: 0o755,
                    mtime: 1_700_000_000,
                    link_target: String::new(),
                },
            );
        }
        fs
    }
}

impl WriteSftpFs {
    pub fn add_dir(&mut self, path: &str) -> &mut Self {
        let path = normalize(path);
        self.ensure_parents(&path);
        self.nodes.entry(path).or_insert_with(|| WriteNode {
            kind: WriteNodeKind::Dir,
            data: Vec::new(),
            mode: 0o755,
            mtime: 1_700_000_000,
            link_target: String::new(),
        });
        self
    }
    pub fn add_file(&mut self, path: &str, data: &[u8], mode: u32) -> &mut Self {
        let path = normalize(path);
        self.ensure_parents(&path);
        self.nodes.insert(
            path,
            WriteNode {
                kind: WriteNodeKind::File,
                data: data.to_vec(),
                mode,
                mtime: 1_700_123_456,
                link_target: String::new(),
            },
        );
        self
    }
    pub fn add_symlink(&mut self, path: &str, target: &str) -> &mut Self {
        let path = normalize(path);
        self.ensure_parents(&path);
        self.nodes.insert(
            path,
            WriteNode {
                kind: WriteNodeKind::Symlink,
                data: Vec::new(),
                mode: 0o777,
                mtime: 1_700_000_000,
                link_target: target.to_string(),
            },
        );
        self
    }
    pub fn fail_rename(&mut self, path: &str) -> &mut Self {
        self.fail_rename.insert(normalize(path));
        self
    }
    pub fn fail_writes_under(&mut self, prefix: &str) -> &mut Self {
        self.fail_write_prefixes.push(normalize(prefix));
        self
    }
    pub fn fail_reads_under(&mut self, prefix: &str) -> &mut Self {
        self.fail_read_prefixes.push(normalize(prefix));
        self
    }
    pub fn write_delay_ms(&mut self, delay: u64) -> &mut Self {
        self.write_delay_ms = delay;
        self
    }
    pub fn read_delay_ms(&mut self, delay: u64) -> &mut Self {
        self.read_delay_ms = delay;
        self
    }
    pub fn delete_delay_ms(&mut self, delay: u64) -> &mut Self {
        self.delete_delay_ms = delay;
        self
    }
    pub fn advertise_posix_rename(&mut self, advertise: bool) -> &mut Self {
        self.advertise_posix_rename = advertise;
        self
    }
    pub fn mode(&self, path: &str) -> Option<u32> {
        self.nodes.get(&normalize(path)).map(|node| node.mode)
    }
    pub fn remove_node(&mut self, path: &str) -> bool {
        self.nodes.remove(&normalize(path)).is_some()
    }
    pub fn file_data(&self, path: &str) -> Option<Vec<u8>> {
        self.nodes
            .get(&normalize(path))
            .and_then(|node| (node.kind == WriteNodeKind::File).then(|| node.data.clone()))
    }
    pub fn exists(&self, path: &str) -> bool {
        self.nodes.contains_key(&normalize(path))
    }
    pub fn paths(&self) -> Vec<String> {
        self.nodes.keys().cloned().collect()
    }
    fn ensure_parents(&mut self, path: &str) {
        let mut current = String::new();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            current.push('/');
            current.push_str(part);
            self.nodes
                .entry(current.clone())
                .or_insert_with(|| WriteNode {
                    kind: WriteNodeKind::Dir,
                    data: Vec::new(),
                    mode: 0o755,
                    mtime: 1_700_000_000,
                    link_target: String::new(),
                });
        }
    }
    fn resolve(&self, raw: &str) -> String {
        if raw.is_empty() || raw == "." {
            return "/home/dev".to_string();
        }
        if raw.starts_with('/') {
            normalize(raw)
        } else {
            normalize(&format!("/home/dev/{raw}"))
        }
    }
    fn attrs(&self, path: &str) -> Result<FileAttributes, StatusCode> {
        let path = normalize(path);
        let Some(node) = self.nodes.get(&path) else {
            return Err(StatusCode::NoSuchFile);
        };
        let (type_bits, size) = match node.kind {
            WriteNodeKind::Dir => (0o040000u32, 4096u64),
            WriteNodeKind::File => (0o100000, node.data.len() as u64),
            WriteNodeKind::Symlink => (0o120000, node.link_target.len() as u64),
        };
        Ok(FileAttributes {
            size: Some(size),
            uid: None,
            user: None,
            gid: None,
            group: None,
            permissions: Some(type_bits | (node.mode & 0o7777)),
            atime: None,
            mtime: Some(node.mtime),
        })
    }
    fn is_dir(&self, path: &str) -> bool {
        self.nodes
            .get(&normalize(path))
            .is_some_and(|node| node.kind == WriteNodeKind::Dir)
    }
    fn children(&self, dir: &str) -> Vec<(String, FileAttributes)> {
        let dir = normalize(dir);
        let prefix = if dir == "/" {
            "/".to_string()
        } else {
            format!("{dir}/")
        };
        self.nodes
            .iter()
            .filter_map(|(path, _)| {
                let rest = path.strip_prefix(&prefix)?;
                if rest.is_empty() || rest.contains('/') {
                    return None;
                }
                Some((rest.to_string(), self.attrs(path).ok()?))
            })
            .collect()
    }
    fn parent(path: &str) -> Option<String> {
        let path = normalize(path);
        if path == "/" {
            return None;
        }
        let (parent, _) = path.rsplit_once('/')?;
        Some(if parent.is_empty() {
            "/".to_string()
        } else {
            parent.to_string()
        })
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

fn take_sftp_string(data: &mut &[u8]) -> Option<String> {
    if data.len() < 4 {
        return None;
    }
    let len = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if data.len() < 4 + len {
        return None;
    }
    let bytes = data[4..4 + len].to_vec();
    *data = &data[4 + len..];
    String::from_utf8(bytes).ok()
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

struct WriteHandle {
    path: String,
    is_dir: bool,
    finished: bool,
}

pub(super) struct TestWriteSftpHandler {
    fs: Arc<Mutex<WriteSftpFs>>,
    state: Arc<Mutex<ServerState>>,
    handles: HashMap<Vec<u8>, WriteHandle>,
    next_handle: u64,
}

impl TestWriteSftpHandler {
    pub(super) fn new(fs: Arc<Mutex<WriteSftpFs>>, state: Arc<Mutex<ServerState>>) -> Self {
        Self {
            fs,
            state,
            handles: HashMap::new(),
            next_handle: 0,
        }
    }
    fn handle_key(&mut self) -> Vec<u8> {
        self.next_handle += 1;
        format!("h-{}", self.next_handle).into_bytes()
    }
    fn path_for(&self, path: &str) -> String {
        self.fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolve(path)
    }
    fn attrs(&self, id: u32, path: &str) -> Result<Attrs, StatusCode> {
        let attrs = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .attrs(path)?;
        Ok(Attrs { id, attrs })
    }
}

impl russh_sftp::server::Handler for TestWriteSftpHandler {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .advertise_posix_rename
        {
            version
                .extensions
                .insert("posix-rename@openssh.com".to_string(), "1".to_string());
        }
        Ok(version)
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        let _ = self.attrs(id, &resolved)?;
        Ok(Name {
            id,
            files: vec![File::dummy(resolved)],
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        self.attrs(id, &resolved)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        self.attrs(id, &resolved)
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let Some(handle) = self.handles.get(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        let path = handle.path.clone();
        self.attrs(id, &path)
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        if !self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_dir(&resolved)
        {
            return Err(StatusCode::NoSuchFile);
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sftp_opendirs += 1;
        let key = self.handle_key();
        self.handles.insert(
            key.clone(),
            WriteHandle {
                path: resolved,
                is_dir: true,
                finished: false,
            },
        );
        Ok(Handle {
            id,
            handle: SftpHandle::from(key.as_slice()),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let Some(state) = self.handles.get_mut(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        if !state.is_dir {
            return Err(StatusCode::Failure);
        }
        if state.finished {
            return Err(StatusCode::Eof);
        }
        state.finished = true;
        let path = state.path.clone();
        let entries = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .children(&path);
        let files = entries
            .into_iter()
            .map(|(name, attrs)| File {
                filename: SftpString::from(name),
                longname: String::new(),
                attrs,
            })
            .collect::<Vec<_>>();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sftp_readdirs += 1;
        Ok(Name { id, files })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles.remove(handle.as_bytes());
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sftp_closes += 1;
        Ok(ok_status(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let resolved = self.path_for(&filename.to_string());
        let key = self.handle_key();
        {
            let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
            let exists = fs.nodes.get(&resolved).cloned();
            let read = pflags.contains(OpenFlags::READ);
            let write = pflags.contains(OpenFlags::WRITE);
            let create = pflags.contains(OpenFlags::CREATE);
            if let Some(node) = &exists {
                if node.kind == WriteNodeKind::Dir {
                    return Err(StatusCode::Failure);
                }
                if create && pflags.contains(OpenFlags::EXCLUDE) {
                    return Err(StatusCode::Failure);
                }
                if write && pflags.contains(OpenFlags::TRUNCATE) {
                    if let Some(node) = fs.nodes.get_mut(&resolved) {
                        node.data.clear();
                    }
                }
                if !read && !write {
                    return Err(StatusCode::Failure);
                }
            } else {
                if !create || !write {
                    return Err(StatusCode::NoSuchFile);
                }
                let Some(parent) = WriteSftpFs::parent(&resolved) else {
                    return Err(StatusCode::Failure);
                };
                if !fs.is_dir(&parent) {
                    return Err(StatusCode::NoSuchFile);
                }
                fs.nodes.insert(
                    resolved.clone(),
                    WriteNode {
                        kind: WriteNodeKind::File,
                        data: Vec::new(),
                        mode: attrs.permissions.map(|p| p & 0o7777).unwrap_or(0o644),
                        mtime: 1_700_123_456,
                        link_target: String::new(),
                    },
                );
            }
        }
        self.handles.insert(
            key.clone(),
            WriteHandle {
                path: resolved,
                is_dir: false,
                finished: false,
            },
        );
        Ok(Handle {
            id,
            handle: SftpHandle::from(key.as_slice()),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let Some(handle) = self.handles.get(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        let path = handle.path.clone();
        let delay = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_delay_ms;
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        if fs.fail_read_prefixes.iter().any(|p| path.starts_with(p)) {
            return Err(StatusCode::Failure);
        }
        let Some(node) = fs.nodes.get(&path) else {
            return Err(StatusCode::NoSuchFile);
        };
        let data: Vec<u8> = if offset >= node.data.len() as u64 {
            Vec::new()
        } else {
            let start = offset as usize;
            let end = (start + len as usize).min(node.data.len());
            node.data[start..end].to_vec()
        };
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let Some(handle) = self.handles.get(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        let path = handle.path.clone();
        let delay = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_delay_ms;
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        if fs.fail_write_prefixes.iter().any(|p| path.starts_with(p)) {
            return Err(StatusCode::Failure);
        }
        let Some(node) = fs.nodes.get_mut(&path) else {
            return Err(StatusCode::NoSuchFile);
        };
        if node.kind != WriteNodeKind::File {
            return Err(StatusCode::Failure);
        }
        let start = offset as usize;
        let end = start + data.len();
        if node.data.len() < end {
            node.data.resize(end, 0);
        }
        node.data[start..end].copy_from_slice(&data);
        Ok(ok_status(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        if fs.nodes.contains_key(&resolved) {
            return Err(StatusCode::Failure);
        }
        let Some(parent) = WriteSftpFs::parent(&resolved) else {
            return Err(StatusCode::Failure);
        };
        if !fs.is_dir(&parent) {
            return Err(StatusCode::NoSuchFile);
        }
        fs.nodes.insert(
            resolved,
            WriteNode {
                kind: WriteNodeKind::Dir,
                data: Vec::new(),
                mode: 0o755,
                mtime: 1_700_000_000,
                link_target: String::new(),
            },
        );
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        let delay = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .delete_delay_ms;
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = fs.nodes.get(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        if node.kind != WriteNodeKind::Dir {
            return Err(StatusCode::Failure);
        }
        if !fs.children(&resolved).is_empty() {
            return Err(StatusCode::Failure);
        }
        fs.nodes.remove(&resolved);
        Ok(ok_status(id))
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        let resolved = self.path_for(&filename.to_string());
        let delay = self
            .fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .delete_delay_ms;
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = fs.nodes.get(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        if node.kind == WriteNodeKind::Dir {
            return Err(StatusCode::Failure);
        }
        fs.nodes.remove(&resolved);
        Ok(ok_status(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        let old = self.path_for(&oldpath.to_string());
        let new = self.path_for(&newpath.to_string());
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        if fs.fail_rename.contains(&old) {
            return Err(StatusCode::Failure);
        }
        let Some(node) = fs.nodes.get(&old).cloned() else {
            return Err(StatusCode::NoSuchFile);
        };
        if fs.nodes.contains_key(&new) {
            return Err(StatusCode::Failure);
        }
        let Some(parent) = WriteSftpFs::parent(&new) else {
            return Err(StatusCode::Failure);
        };
        if !fs.is_dir(&parent) {
            return Err(StatusCode::NoSuchFile);
        }
        if node.kind == WriteNodeKind::Dir {
            let prefix = format!("{old}/");
            let moved: Vec<(String, WriteNode)> = fs
                .nodes
                .iter()
                .filter(|(path, _)| *path == &old || path.starts_with(&prefix))
                .map(|(path, node)| (path.clone(), node.clone()))
                .collect();
            for (path, node) in moved {
                fs.nodes.remove(&path);
                let suffix = path.strip_prefix(&old).unwrap_or("");
                fs.nodes.insert(format!("{new}{suffix}"), node);
            }
        } else {
            fs.nodes.remove(&old);
            fs.nodes.insert(new, node);
        }
        Ok(ok_status(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let resolved = self.path_for(&path.to_string());
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = fs.nodes.get_mut(&resolved) else {
            return Err(StatusCode::NoSuchFile);
        };
        if node.kind == WriteNodeKind::Symlink {
            return Err(StatusCode::Failure);
        }
        if let Some(perms) = attrs.permissions {
            node.mode = perms & 0o7777;
        }
        if let Some(mtime) = attrs.mtime {
            if !node.kind.eq(&WriteNodeKind::Dir) {
                node.mtime = mtime;
            }
        }
        Ok(ok_status(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        if request != "posix-rename@openssh.com"
            || !self
                .fs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .advertise_posix_rename
        {
            return Err(StatusCode::OpUnsupported);
        }
        let mut rest = data.as_slice();
        let Some(old_raw) = take_sftp_string(&mut rest) else {
            return Err(StatusCode::Failure);
        };
        let Some(new_raw) = take_sftp_string(&mut rest) else {
            return Err(StatusCode::Failure);
        };
        let old = self.path_for(&old_raw);
        let new = self.path_for(&new_raw);
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let Some(node) = fs.nodes.get(&old).cloned() else {
            return Err(StatusCode::NoSuchFile);
        };
        if let Some(existing) = fs.nodes.get(&new) {
            if existing.kind == WriteNodeKind::Dir
                && (node.kind != WriteNodeKind::Dir || !fs.children(&new).is_empty())
            {
                return Err(StatusCode::Failure);
            }
            fs.nodes.remove(&new);
        }
        let Some(parent) = WriteSftpFs::parent(&new) else {
            return Err(StatusCode::Failure);
        };
        if !fs.is_dir(&parent) {
            return Err(StatusCode::NoSuchFile);
        }
        if node.kind == WriteNodeKind::Dir {
            let prefix = format!("{old}/");
            let moved: Vec<(String, WriteNode)> = fs
                .nodes
                .iter()
                .filter(|(path, _)| *path == &old || path.starts_with(&prefix))
                .map(|(path, n)| (path.clone(), n.clone()))
                .collect();
            for (path, n) in moved {
                fs.nodes.remove(&path);
                let suffix = path.strip_prefix(&old).unwrap_or("");
                fs.nodes.insert(format!("{new}{suffix}"), n);
            }
        } else {
            fs.nodes.remove(&old);
            fs.nodes.insert(new, node);
        }
        Ok(Packet::Status(ok_status(id)))
    }
}
