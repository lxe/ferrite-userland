use smb2::client::tree::{DirectoryEntry, FileInfo, RenameOptions};
use smb2::msg::query_info::InfoType;
use smb2::msg::read::{ReadRequest, ReadResponse, SMB2_CHANNEL_NONE};
use smb2::msg::set_info::SetInfoRequest;
use smb2::msg::write::{WriteRequest, WriteResponse};
use smb2::pack::{FileTime, ReadCursor, Unpack};
use smb2::types::{Command, CreditCharge, Dialect, FileId};
use smb2::{ClientConfig, Error as SmbError, ErrorKind, FileTimes, SmbClient, Tree};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// Linux FUSE 7.31 opcodes
const FUSE_LOOKUP: u32 = 1;
const FUSE_FORGET: u32 = 2;
const FUSE_GETATTR: u32 = 3;
const FUSE_SETATTR: u32 = 4;
const FUSE_MKDIR: u32 = 9;
const FUSE_UNLINK: u32 = 10;
const FUSE_RMDIR: u32 = 11;
const FUSE_RENAME: u32 = 12;
const FUSE_OPEN: u32 = 14;
const FUSE_READ: u32 = 15;
const FUSE_WRITE: u32 = 16;
const FUSE_STATFS: u32 = 17;
const FUSE_RELEASE: u32 = 18;
const FUSE_FSYNC: u32 = 20;
const FUSE_FLUSH: u32 = 25;
const FUSE_INIT: u32 = 26;
const FUSE_OPENDIR: u32 = 27;
const FUSE_READDIR: u32 = 28;
const FUSE_RELEASEDIR: u32 = 29;
const FUSE_FSYNCDIR: u32 = 30;
const FUSE_ACCESS: u32 = 34;
const FUSE_CREATE: u32 = 35;
const FUSE_DESTROY: u32 = 38;
const FUSE_RENAME2: u32 = 45;

const FATTR_SIZE: u32 = 1 << 3;
const FATTR_ATIME: u32 = 1 << 4;
const FATTR_MTIME: u32 = 1 << 5;
const FATTR_ATIME_NOW: u32 = 1 << 7;
const FATTR_MTIME_NOW: u32 = 1 << 8;

const FUSE_BIG_WRITES: u32 = 1 << 5;
const FUSE_MAX_PAGES: u32 = 1 << 22;

const FILE_END_OF_FILE_INFORMATION: u8 = 20;

const ATTR_TTL: Duration = Duration::from_secs(5);
const DIR_TTL: Duration = Duration::from_secs(5);
const NEG_TTL: Duration = Duration::from_secs(3);
const STATFS_TTL: Duration = Duration::from_secs(10);

pub struct SmbMountInfo {
    pub dialect: String,
    pub encrypted: bool,
    pub compression: bool,
}

pub struct ActiveMountHandle {
    pub mount_point: PathBuf,
    pub info: SmbMountInfo,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ActiveMountHandle {
    pub fn unmount(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = umount_path(&self.mount_point);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        let _ = std::fs::remove_dir(&self.mount_point);
    }
}

pub fn format_dialect(d: Dialect) -> String {
    match d {
        Dialect::Smb2_0_2 => "SMB 2.0.2".into(),
        Dialect::Smb2_1 => "SMB 2.1".into(),
        Dialect::Smb3_0 => "SMB 3.0".into(),
        Dialect::Smb3_0_2 => "SMB 3.0.2".into(),
        Dialect::Smb3_1_1 => "SMB 3.1.1".into(),
    }
}

pub fn build_client_config(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    domain: &str,
    guest: bool,
) -> ClientConfig {
    let addr = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut cfg = ClientConfig::default();
    cfg.addr = addr;
    cfg.timeout = Duration::from_secs(12);
    cfg.auto_reconnect = true;
    cfg.compression = true;
    if guest {
        cfg.username = String::new();
        cfg.password = String::new();
        cfg.domain = String::new();
    } else {
        cfg.username = username.to_string();
        cfg.password = password.to_string();
        cfg.domain = domain.to_string();
    }
    cfg
}

pub async fn connect_smb_client(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    domain: &str,
    guest: bool,
) -> Result<(SmbClient, SmbMountInfo), String> {
    let cfg = build_client_config(host, port, username, password, domain, guest);
    let client = match SmbClient::connect(cfg.clone()).await {
        Ok(c) => c,
        Err(e) if guest => {
            // Some servers reject null/anonymous sessions but allow named "Guest"
            let mut named_guest = cfg;
            named_guest.username = "Guest".into();
            SmbClient::connect(named_guest)
                .await
                .map_err(|e2| format!("SMB connect failed: {e} (Guest fallback: {e2})"))?
        }
        Err(e) => return Err(format!("SMB connect failed: {e}")),
    };
    let info = match client.params() {
        Some(p) => SmbMountInfo {
            dialect: format_dialect(p.dialect),
            encrypted: p.cipher.is_some(),
            compression: p.compression_supported,
        },
        None => SmbMountInfo {
            dialect: "SMB 3.x".into(),
            encrypted: false,
            compression: false,
        },
    };
    Ok((client, info))
}

pub fn umount_path(path: &Path) -> Result<(), String> {
    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| "invalid mount path".to_string())?;
    let rc = unsafe { libc::umount2(c_path.as_ptr(), libc::MNT_DETACH) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EINVAL) || err.raw_os_error() == Some(libc::ENOENT) {
        return Ok(());
    }
    Err(format!("umount {}: {err}", path.display()))
}

pub async fn mount_smb_share(
    host: &str,
    port: u16,
    share: &str,
    username: &str,
    password: &str,
    domain: &str,
    guest: bool,
    mount_point: PathBuf,
    rt_handle: tokio::runtime::Handle,
) -> Result<ActiveMountHandle, String> {
    let (mut client, mut info) =
        connect_smb_client(host, port, username, password, domain, guest).await?;
    let tree = client
        .connect_share(share)
        .await
        .map_err(|e| format!("failed to connect share '{share}': {e}"))?;
    if tree.encrypt_data {
        info.encrypted = true;
    }

    // Ensure mountpoint exists and is clean
    let _ = umount_path(&mount_point);
    std::fs::create_dir_all(&mount_point)
        .map_err(|e| format!("mkdir {}: {e}", mount_point.display()))?;

    // Open /dev/fuse directly — zero libfuse3/fusermount3 dependency
    let fuse_dev = CString::new("/dev/fuse").unwrap();
    let fd_raw = unsafe { libc::open(fuse_dev.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd_raw < 0 {
        return Err(format!(
            "open /dev/fuse failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let fuse_fd = unsafe { OwnedFd::from_raw_fd(fd_raw) };

    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let source = CString::new(format!("//{host}/{share}")).unwrap();
    let target = CString::new(mount_point.to_string_lossy().as_bytes())
        .map_err(|_| "invalid mount path".to_string())?;
    let fstype = CString::new("fuse.ferrite-netfs").unwrap();
    let opts = CString::new(format!(
        "fd={},rootmode=40000,user_id={},group_id={}",
        fuse_fd.as_raw_fd(),
        uid,
        gid
    ))
    .unwrap();

    let rc = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
            opts.as_ptr() as *const libc::c_void,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("mount FUSE at {}: {err}", mount_point.display()));
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let mp_clone = mount_point.clone();

    let join = std::thread::Builder::new()
        .name(format!("fuse-{host}-{share}"))
        .spawn(move || {
            let mut server = FuseSmbServer::new(client, tree, uid, gid);
            server.run(fuse_fd, stop_worker, rt_handle);
            let _ = umount_path(&mp_clone);
        })
        .map_err(|e| format!("spawn FUSE worker: {e}"))?;

    Ok(ActiveMountHandle {
        mount_point,
        info,
        stop,
        join: Some(join),
    })
}

#[derive(Clone)]
struct CachedAttr {
    info: FileInfo,
    fetched: Instant,
}

struct OpenHandle {
    path: String,
    file_id: FileId,
    writable: bool,
    size: u64,
}

struct OpenDir {
    entries: Vec<(u64, String, u32)>, // (ino, name, d_type)
}

#[derive(Clone)]
struct CachedDir {
    entries: Vec<(u64, String, u32)>,
    names: HashSet<String>,
    fetched: Instant,
}

struct FuseSmbServer {
    client: SmbClient,
    tree: Tree,
    uid: u32,
    gid: u32,
    next_ino: u64,
    next_fh: u64,
    ino_to_path: HashMap<u64, String>,
    path_to_ino: HashMap<String, u64>,
    attr_cache: HashMap<u64, CachedAttr>,
    dir_cache: HashMap<u64, CachedDir>,
    neg_cache: HashMap<String, Instant>,
    statfs_cache: Option<(Vec<u8>, Instant)>,
    open_files: HashMap<u64, OpenHandle>,
    open_dirs: HashMap<u64, OpenDir>,
    max_read: usize,
    max_write: usize,
}

impl FuseSmbServer {
    fn new(client: SmbClient, tree: Tree, uid: u32, gid: u32) -> Self {
        let (max_read, max_write) = client
            .params()
            .map(|p| {
                (
                    (p.max_read_size as usize).clamp(65536, 1024 * 1024),
                    (p.max_write_size as usize).clamp(65536, 1024 * 1024),
                )
            })
            .unwrap_or((1024 * 1024, 1024 * 1024));

        let mut ino_to_path = HashMap::new();
        let mut path_to_ino = HashMap::new();
        ino_to_path.insert(1, String::new());
        path_to_ino.insert(String::new(), 1);

        Self {
            client,
            tree,
            uid,
            gid,
            next_ino: 2,
            next_fh: 1,
            ino_to_path,
            path_to_ino,
            attr_cache: HashMap::new(),
            dir_cache: HashMap::new(),
            neg_cache: HashMap::new(),
            statfs_cache: None,
            open_files: HashMap::new(),
            open_dirs: HashMap::new(),
            max_read,
            max_write,
        }
    }

    fn intern_path(&mut self, path: &str) -> u64 {
        let norm = path.trim_matches('/').to_string();
        if let Some(&ino) = self.path_to_ino.get(&norm) {
            return ino;
        }
        let ino = self.next_ino;
        self.next_ino += 1;
        self.ino_to_path.insert(ino, norm.clone());
        self.path_to_ino.insert(norm, ino);
        ino
    }

    fn join_path(&self, parent_ino: u64, name: &str) -> Option<String> {
        let parent = self.ino_to_path.get(&parent_ino)?;
        if parent.is_empty() {
            Some(name.to_string())
        } else {
            Some(format!("{parent}/{name}"))
        }
    }

    fn cache_attr(&mut self, ino: u64, info: FileInfo) {
        self.attr_cache.insert(
            ino,
            CachedAttr {
                info,
                fetched: Instant::now(),
            },
        );
    }

    fn invalidate_ino(&mut self, ino: u64) {
        self.attr_cache.remove(&ino);
        self.dir_cache.remove(&ino);
    }

    fn invalidate_path(&mut self, path: &str) {
        let norm = path.trim_matches('/');
        self.neg_cache.remove(norm);
        if let Some(&ino) = self.path_to_ino.get(norm) {
            self.attr_cache.remove(&ino);
            self.dir_cache.remove(&ino);
        }
    }

    fn run(&mut self, fuse_fd: OwnedFd, stop: Arc<AtomicBool>, rt: tokio::runtime::Handle) {
        let fd = fuse_fd.as_raw_fd();
        let mut buf = vec![0u8; 1024 * 1024 + 4096];

        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
                    _ => break,
                }
            }
            let n = n as usize;
            if n < 40 {
                continue;
            }
            let opcode = rd_u32(&buf, 4);
            let unique = rd_u64(&buf, 8);
            let nodeid = rd_u64(&buf, 16);
            let arg = &buf[40..n];

            if opcode == FUSE_DESTROY {
                let _ = rt.block_on(self.close_all_handles());
                send_reply(fd, unique, 0, &[]);
                break;
            }
            if opcode == FUSE_FORGET {
                continue;
            }

            let reply = rt.block_on(self.dispatch(opcode, nodeid, arg));
            match reply {
                Ok(body) => send_reply(fd, unique, 0, &body),
                Err(errno) => send_reply(fd, unique, -errno, &[]),
            }
        }

        let _ = rt.block_on(self.close_all_handles());
        let _ = rt.block_on(self.client.disconnect_share(&self.tree));
    }

    async fn close_all_handles(&mut self) {
        let handles: Vec<OpenHandle> = self.open_files.drain().map(|(_, v)| v).collect();
        for h in handles {
            let conn = self.client.connection_mut();
            let _ = self.tree.close_handle(conn, h.file_id).await;
        }
        self.open_dirs.clear();
    }

    async fn stat_fresh(&mut self, ino: u64) -> Result<FileInfo, i32> {
        if let Some(c) = self.attr_cache.get(&ino) {
            if c.fetched.elapsed() < ATTR_TTL {
                return Ok(c.info.clone());
            }
        }
        let path = self.ino_to_path.get(&ino).cloned().ok_or(libc::ENOENT)?;
        if path.is_empty() {
            // Root of share
            let info = match self.client.stat(&mut self.tree, "").await {
                Ok(mut f) => {
                    f.is_directory = true;
                    f
                }
                Err(_) => {
                    let mut f = FileInfo::default();
                    f.is_directory = true;
                    f
                }
            };
            self.cache_attr(1, info.clone());
            return Ok(info);
        }
        let info = self
            .client
            .stat(&mut self.tree, &path)
            .await
            .map_err(smb_err_to_errno)?;
        self.cache_attr(ino, info.clone());
        Ok(info)
    }

    async fn dispatch(&mut self, opcode: u32, nodeid: u64, arg: &[u8]) -> Result<Vec<u8>, i32> {
        match opcode {
            FUSE_INIT => {
                let mut out = Vec::with_capacity(64);
                put_u32(&mut out, 7); // major
                put_u32(&mut out, 31); // minor
                put_u32(&mut out, self.max_read as u32);
                put_u32(&mut out, FUSE_BIG_WRITES | FUSE_MAX_PAGES);
                put_u16(&mut out, 16); // max_background
                put_u16(&mut out, 12); // congestion_threshold
                put_u32(&mut out, self.max_write as u32);
                put_u32(&mut out, 1); // time_gran
                put_u16(&mut out, 256); // max_pages (1 MiB)
                put_u16(&mut out, 0);
                out.resize(64, 0);
                Ok(out)
            }
            FUSE_GETATTR => {
                let info = self.stat_fresh(nodeid).await?;
                Ok(encode_attr_out(nodeid, &info, self.uid, self.gid))
            }
            FUSE_LOOKUP => {
                let name = parse_cstr(arg).ok_or(libc::EINVAL)?;
                let child_path = self.join_path(nodeid, name).ok_or(libc::ENOENT)?;

                // Fast path 1: warm attr_cache (populated by FUSE_OPENDIR list_directory)
                if let Some(&ino) = self.path_to_ino.get(&child_path) {
                    if let Some(c) = self.attr_cache.get(&ino) {
                        if c.fetched.elapsed() < ATTR_TTL {
                            return Ok(encode_entry_out(ino, &c.info, self.uid, self.gid));
                        }
                    }
                }

                // Fast path 2: parent directory listing is fresh and does not contain `name`
                if let Some(dc) = self.dir_cache.get(&nodeid) {
                    if dc.fetched.elapsed() < DIR_TTL && !dc.names.contains(name) {
                        return Err(libc::ENOENT);
                    }
                }

                // Fast path 3: negative lookup cache (e.g. .hidden, .directory, autorun.inf)
                if let Some(&ts) = self.neg_cache.get(&child_path) {
                    if ts.elapsed() < NEG_TTL {
                        return Err(libc::ENOENT);
                    }
                }

                let info = match self.client.stat(&mut self.tree, &child_path).await {
                    Ok(info) => info,
                    Err(e) => {
                        let errno = smb_err_to_errno(e);
                        if errno == libc::ENOENT {
                            self.neg_cache.insert(child_path, Instant::now());
                        }
                        return Err(errno);
                    }
                };
                self.neg_cache.remove(&child_path);
                let ino = self.intern_path(&child_path);
                self.cache_attr(ino, info.clone());
                Ok(encode_entry_out(ino, &info, self.uid, self.gid))
            }
            FUSE_OPENDIR => {
                let list = if let Some(dc) = self.dir_cache.get(&nodeid) {
                    if dc.fetched.elapsed() < DIR_TTL {
                        dc.entries.clone()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };

                let list = if !list.is_empty() {
                    list
                } else {
                    let path = self.ino_to_path.get(&nodeid).cloned().ok_or(libc::ENOENT)?;
                    let entries = self
                        .client
                        .list_directory(&mut self.tree, &path)
                        .await
                        .map_err(smb_err_to_errno)?;
                    let mut list = Vec::with_capacity(entries.len() + 2);
                    let mut names = HashSet::with_capacity(entries.len());
                    list.push((nodeid, ".".to_string(), libc::DT_DIR as u32));
                    list.push((1, "..".to_string(), libc::DT_DIR as u32));
                    for e in entries {
                        if e.name == "." || e.name == ".." {
                            continue;
                        }
                        let child_path = if path.is_empty() {
                            e.name.clone()
                        } else {
                            format!("{path}/{}", e.name)
                        };
                        self.neg_cache.remove(&child_path);
                        let ino = self.intern_path(&child_path);
                        let finfo = dir_entry_to_file_info(&e);
                        let dtype = if e.is_directory {
                            libc::DT_DIR as u32
                        } else {
                            libc::DT_REG as u32
                        };
                        self.cache_attr(ino, finfo);
                        names.insert(e.name.clone());
                        list.push((ino, e.name, dtype));
                    }
                    self.dir_cache.insert(
                        nodeid,
                        CachedDir {
                            entries: list.clone(),
                            names,
                            fetched: Instant::now(),
                        },
                    );
                    list
                };

                let fh = self.next_fh;
                self.next_fh += 1;
                self.open_dirs.insert(fh, OpenDir { entries: list });
                Ok(encode_open_out(fh, 0))
            }
            FUSE_READDIR => {
                if arg.len() < 20 {
                    return Err(libc::EINVAL);
                }
                let fh = rd_u64(arg, 0);
                let offset = rd_u64(arg, 8) as usize;
                let max_size = rd_u32(arg, 16) as usize;
                let dir = self.open_dirs.get(&fh).ok_or(libc::EBADF)?;
                let mut out = Vec::new();
                for (idx, (ino, name, dtype)) in dir.entries.iter().enumerate().skip(offset) {
                    let nb = name.as_bytes();
                    let ent_len = (24 + nb.len() + 7) & !7;
                    if out.len() + ent_len > max_size {
                        break;
                    }
                    put_u64(&mut out, *ino);
                    put_u64(&mut out, (idx + 1) as u64);
                    put_u32(&mut out, nb.len() as u32);
                    put_u32(&mut out, *dtype);
                    out.extend_from_slice(nb);
                    while out.len() % 8 != 0 {
                        out.push(0);
                    }
                }
                Ok(out)
            }
            FUSE_RELEASEDIR => {
                if arg.len() >= 8 {
                    let fh = rd_u64(arg, 0);
                    self.open_dirs.remove(&fh);
                }
                Ok(Vec::new())
            }
            FUSE_OPEN => {
                if arg.len() < 4 {
                    return Err(libc::EINVAL);
                }
                let flags = rd_u32(arg, 0) as i32;
                let path = self.ino_to_path.get(&nodeid).cloned().ok_or(libc::ENOENT)?;
                let want_write = (flags & libc::O_ACCMODE) != libc::O_RDONLY;
                let (file_id, size) = {
                    let conn = self.client.connection_mut();
                    if want_write {
                        self.tree
                            .open_file_readwrite(conn, &path)
                            .await
                            .map_err(smb_err_to_errno)?
                    } else {
                        self.tree
                            .open_file(conn, &path)
                            .await
                            .map_err(smb_err_to_errno)?
                    }
                };
                let fh = self.next_fh;
                self.next_fh += 1;
                self.open_files.insert(
                    fh,
                    OpenHandle {
                        path,
                        file_id,
                        writable: want_write,
                        size,
                    },
                );
                Ok(encode_open_out(fh, 0))
            }
            FUSE_CREATE => {
                if arg.len() < 16 {
                    return Err(libc::EINVAL);
                }
                let name = parse_cstr(&arg[16..]).ok_or(libc::EINVAL)?;
                let child_path = self.join_path(nodeid, name).ok_or(libc::ENOENT)?;
                let (file_id, size) = {
                    let conn = self.client.connection_mut();
                    self.tree
                        .open_file_readwrite(conn, &child_path)
                        .await
                        .map_err(smb_err_to_errno)?
                };
                self.invalidate_ino(nodeid);
                self.neg_cache.remove(&child_path);
                let ino = self.intern_path(&child_path);
                let info = self
                    .client
                    .stat(&mut self.tree, &child_path)
                    .await
                    .unwrap_or_else(|_| {
                        let mut f = FileInfo::default();
                        f.size = size;
                        f
                    });
                self.cache_attr(ino, info.clone());
                let fh = self.next_fh;
                self.next_fh += 1;
                self.open_files.insert(
                    fh,
                    OpenHandle {
                        path: child_path,
                        file_id,
                        writable: true,
                        size: info.size,
                    },
                );
                let mut out = encode_entry_out(ino, &info, self.uid, self.gid);
                out.extend_from_slice(&encode_open_out(fh, 0));
                Ok(out)
            }
            FUSE_READ => {
                if arg.len() < 20 {
                    return Err(libc::EINVAL);
                }
                let fh = rd_u64(arg, 0);
                let offset = rd_u64(arg, 8);
                let size = rd_u32(arg, 16) as usize;
                let file_id = self.open_files.get(&fh).ok_or(libc::EBADF)?.file_id;
                let data = self.smb_read_at(file_id, offset, size).await?;
                Ok(data)
            }
            FUSE_WRITE => {
                if arg.len() < 40 {
                    return Err(libc::EINVAL);
                }
                let fh = rd_u64(arg, 0);
                let offset = rd_u64(arg, 8);
                let size = rd_u32(arg, 16) as usize;
                let data = &arg[40..arg.len().min(40 + size)];
                let (file_id, path) = {
                    let h = self.open_files.get(&fh).ok_or(libc::EBADF)?;
                    if !h.writable {
                        return Err(libc::EBADF);
                    }
                    (h.file_id, h.path.clone())
                };
                let written = self.smb_write_at(file_id, offset, data).await?;
                if let Some(h) = self.open_files.get_mut(&fh) {
                    h.size = h.size.max(offset + written as u64);
                }
                self.invalidate_ino(nodeid);
                self.invalidate_path(&path);
                let mut out = Vec::with_capacity(8);
                put_u32(&mut out, written as u32);
                put_u32(&mut out, 0);
                Ok(out)
            }
            FUSE_FLUSH | FUSE_FSYNC | FUSE_FSYNCDIR => {
                if opcode != FUSE_FSYNCDIR && arg.len() >= 8 {
                    let fh = rd_u64(arg, 0);
                    if let Some(h) = self.open_files.get(&fh) {
                        if h.writable {
                            let _ = self.client.flush_file(&self.tree, h.file_id).await;
                        }
                    }
                }
                Ok(Vec::new())
            }
            FUSE_RELEASE => {
                if arg.len() >= 8 {
                    let fh = rd_u64(arg, 0);
                    if let Some(h) = self.open_files.remove(&fh) {
                        let conn = self.client.connection_mut();
                        let _ = self.tree.close_handle(conn, h.file_id).await;
                    }
                }
                Ok(Vec::new())
            }
            FUSE_SETATTR => {
                if arg.len() < 88 {
                    return Err(libc::EINVAL);
                }
                let valid = rd_u32(arg, 0);
                let fh = rd_u64(arg, 8);
                let new_size = rd_u64(arg, 16);
                let atime_s = rd_u64(arg, 32);
                let mtime_s = rd_u64(arg, 40);
                let atime_ns = rd_u32(arg, 56);
                let mtime_ns = rd_u32(arg, 60);
                let path = self.ino_to_path.get(&nodeid).cloned().ok_or(libc::ENOENT)?;

                if (valid & FATTR_SIZE) != 0 {
                    self.smb_truncate(&path, fh, new_size).await?;
                }
                if (valid & (FATTR_ATIME | FATTR_MTIME | FATTR_ATIME_NOW | FATTR_MTIME_NOW)) != 0 {
                    let mut times = FileTimes::new();
                    if (valid & FATTR_ATIME_NOW) != 0 {
                        times = times.set_accessed(FileTime::from_system_time(SystemTime::now()));
                    } else if (valid & FATTR_ATIME) != 0 {
                        times = times.set_accessed(unix_to_filetime(atime_s, atime_ns));
                    }
                    if (valid & FATTR_MTIME_NOW) != 0 {
                        times = times.set_modified(FileTime::from_system_time(SystemTime::now()));
                    } else if (valid & FATTR_MTIME) != 0 {
                        times = times.set_modified(unix_to_filetime(mtime_s, mtime_ns));
                    }
                    let _ = self.client.set_times(&self.tree, &path, times).await;
                }
                self.invalidate_ino(nodeid);
                let info = self.stat_fresh(nodeid).await?;
                Ok(encode_attr_out(nodeid, &info, self.uid, self.gid))
            }
            FUSE_MKDIR => {
                if arg.len() < 8 {
                    return Err(libc::EINVAL);
                }
                let name = parse_cstr(&arg[8..]).ok_or(libc::EINVAL)?;
                let child_path = self.join_path(nodeid, name).ok_or(libc::ENOENT)?;
                self.client
                    .create_directory(&self.tree, &child_path)
                    .await
                    .map_err(smb_err_to_errno)?;
                self.invalidate_ino(nodeid);
                self.neg_cache.remove(&child_path);
                let ino = self.intern_path(&child_path);
                let info = self
                    .client
                    .stat(&mut self.tree, &child_path)
                    .await
                    .unwrap_or_else(|_| {
                        let mut f = FileInfo::default();
                        f.is_directory = true;
                        f
                    });
                self.cache_attr(ino, info.clone());
                Ok(encode_entry_out(ino, &info, self.uid, self.gid))
            }
            FUSE_UNLINK => {
                let name = parse_cstr(arg).ok_or(libc::EINVAL)?;
                let child_path = self.join_path(nodeid, name).ok_or(libc::ENOENT)?;
                self.client
                    .delete_file(&self.tree, &child_path)
                    .await
                    .map_err(smb_err_to_errno)?;
                self.invalidate_ino(nodeid);
                self.invalidate_path(&child_path);
                Ok(Vec::new())
            }
            FUSE_RMDIR => {
                let name = parse_cstr(arg).ok_or(libc::EINVAL)?;
                let child_path = self.join_path(nodeid, name).ok_or(libc::ENOENT)?;
                self.client
                    .delete_directory(&self.tree, &child_path)
                    .await
                    .map_err(smb_err_to_errno)?;
                self.invalidate_ino(nodeid);
                self.invalidate_path(&child_path);
                Ok(Vec::new())
            }
            FUSE_RENAME | FUSE_RENAME2 => {
                let hdr_len = if opcode == FUSE_RENAME2 { 16 } else { 8 };
                if arg.len() < hdr_len {
                    return Err(libc::EINVAL);
                }
                let newdir = rd_u64(arg, 0);
                let rest = &arg[hdr_len..];
                let old_name = parse_cstr(rest).ok_or(libc::EINVAL)?;
                let after = old_name.len() + 1;
                if after >= rest.len() {
                    return Err(libc::EINVAL);
                }
                let new_name = parse_cstr(&rest[after..]).ok_or(libc::EINVAL)?;
                let old_path = self.join_path(nodeid, old_name).ok_or(libc::ENOENT)?;
                let new_path = self.join_path(newdir, new_name).ok_or(libc::ENOENT)?;
                self.client
                    .rename_with(
                        &self.tree,
                        &old_path,
                        &new_path,
                        RenameOptions::new().replace_if_exists(true),
                    )
                    .await
                    .map_err(smb_err_to_errno)?;
                if let Some(ino) = self.path_to_ino.remove(&old_path) {
                    self.ino_to_path.insert(ino, new_path.clone());
                    self.path_to_ino.insert(new_path.clone(), ino);
                    self.invalidate_ino(ino);
                }
                self.invalidate_ino(nodeid);
                self.invalidate_ino(newdir);
                self.neg_cache.remove(&new_path);
                Ok(Vec::new())
            }
            FUSE_ACCESS => Ok(Vec::new()),
            FUSE_STATFS => {
                if let Some((ref cached, ts)) = self.statfs_cache {
                    if ts.elapsed() < STATFS_TTL {
                        return Ok(cached.clone());
                    }
                }
                let fs = self
                    .client
                    .fs_info(&mut self.tree)
                    .await
                    .map_err(smb_err_to_errno)?;
                let bsize = (fs.bytes_per_sector as u64)
                    .saturating_mul(fs.sectors_per_unit as u64)
                    .max(4096);
                let blocks = fs.total_bytes / bsize;
                let bfree = fs.total_free_bytes / bsize;
                let bavail = fs.free_bytes / bsize;
                let mut out = Vec::with_capacity(80);
                put_u64(&mut out, blocks);
                put_u64(&mut out, bfree);
                put_u64(&mut out, bavail);
                put_u64(&mut out, 0); // files
                put_u64(&mut out, 0); // ffree
                put_u32(&mut out, bsize as u32);
                put_u32(&mut out, 255); // namelen
                put_u32(&mut out, bsize as u32);
                out.resize(80, 0);
                self.statfs_cache = Some((out.clone(), Instant::now()));
                Ok(out)
            }
            _ => Err(libc::ENOSYS),
        }
    }

    async fn smb_read_at(&mut self, file_id: FileId, offset: u64, len: usize) -> Result<Vec<u8>, i32> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(len.min(self.max_read));
        let mut cur_off = offset;
        let mut remaining = len;
        let tree_id = Some(self.tree.tree_id);

        while remaining > 0 {
            let chunk = remaining.min(self.max_read) as u32;
            let charge = CreditCharge((((chunk as u64) + 65535) / 65536).max(1) as u16);
            let req = ReadRequest {
                padding: 0,
                flags: 0,
                length: chunk,
                offset: cur_off,
                file_id,
                minimum_count: 0,
                channel: SMB2_CHANNEL_NONE,
                remaining_bytes: 0,
                read_channel_info: Vec::new(),
            };
            let frame = match self
                .client
                .connection()
                .execute_with_credits(Command::Read, &req, tree_id, charge)
                .await
            {
                Ok(f) => f,
                Err(e) if is_eof_error(&e) => break,
                Err(e) => return Err(smb_err_to_errno(e)),
            };
            let mut cursor = ReadCursor::new(&frame.body);
            let resp = ReadResponse::unpack(&mut cursor).map_err(|_| libc::EIO)?;
            if resp.data.is_empty() {
                break;
            }
            let got = resp.data.len();
            out.extend_from_slice(&resp.data);
            cur_off += got as u64;
            remaining = remaining.saturating_sub(got);
            if got < chunk as usize {
                break;
            }
        }
        Ok(out)
    }

    async fn smb_write_at(&mut self, file_id: FileId, offset: u64, data: &[u8]) -> Result<usize, i32> {
        if data.is_empty() {
            return Ok(0);
        }
        let mut total = 0usize;
        let tree_id = Some(self.tree.tree_id);

        while total < data.len() {
            let chunk_len = (data.len() - total).min(self.max_write);
            let charge = CreditCharge((((chunk_len as u64) + 65535) / 65536).max(1) as u16);
            let req = WriteRequest {
                data_offset: 64 + 48,
                offset: offset + total as u64,
                file_id,
                channel: SMB2_CHANNEL_NONE,
                remaining_bytes: 0,
                write_channel_info_offset: 0,
                write_channel_info_length: 0,
                flags: 0,
                data: data[total..total + chunk_len].to_vec(),
            };
            let frame = self
                .client
                .connection()
                .execute_with_credits(Command::Write, &req, tree_id, charge)
                .await
                .map_err(smb_err_to_errno)?;
            let mut cursor = ReadCursor::new(&frame.body);
            let resp = WriteResponse::unpack(&mut cursor).map_err(|_| libc::EIO)?;
            let n = resp.count as usize;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }

    async fn smb_truncate(&mut self, path: &str, fh: u64, new_size: u64) -> Result<(), i32> {
        let (file_id, temp_open) = if let Some(h) = self.open_files.get(&fh) {
            if h.writable {
                (h.file_id, false)
            } else {
                let conn = self.client.connection_mut();
                let (fid, _) = self
                    .tree
                    .open_file_readwrite(conn, path)
                    .await
                    .map_err(smb_err_to_errno)?;
                (fid, true)
            }
        } else {
            let conn = self.client.connection_mut();
            let (fid, _) = self
                .tree
                .open_file_readwrite(conn, path)
                .await
                .map_err(smb_err_to_errno)?;
            (fid, true)
        };

        let req = SetInfoRequest {
            info_type: InfoType::File,
            file_info_class: FILE_END_OF_FILE_INFORMATION,
            additional_information: 0,
            file_id,
            buffer: new_size.to_le_bytes().to_vec(),
        };
        let res = self
            .client
            .connection()
            .execute(Command::SetInfo, &req, Some(self.tree.tree_id))
            .await;

        if temp_open {
            let conn = self.client.connection_mut();
            let _ = self.tree.close_handle(conn, file_id).await;
        } else if let Some(h) = self.open_files.get_mut(&fh) {
            h.size = new_size;
        }
        res.map(|_| ()).map_err(smb_err_to_errno)
    }
}

fn dir_entry_to_file_info(e: &DirectoryEntry) -> FileInfo {
    let mut f = FileInfo::default();
    f.size = e.size;
    f.is_directory = e.is_directory;
    f.created = e.created;
    f.modified = e.modified;
    f.accessed = e.modified;
    f.changed = e.modified;
    f.attributes = e.attributes;
    f.reparse_tag = e.reparse_tag;
    f
}

fn is_eof_error(e: &SmbError) -> bool {
    let s = e.to_string();
    s.contains("END_OF_FILE") || s.contains("0xC0000011") || s.contains("EndOfFile")
}

fn smb_err_to_errno(e: SmbError) -> i32 {
    match e.kind() {
        ErrorKind::NotFound => libc::ENOENT,
        ErrorKind::AccessDenied | ErrorKind::AuthRequired | ErrorKind::SigningRequired => {
            libc::EACCES
        }
        ErrorKind::AlreadyExists => libc::EEXIST,
        ErrorKind::IsADirectory => libc::EISDIR,
        ErrorKind::NotADirectory => libc::ENOTDIR,
        ErrorKind::DiskFull => libc::ENOSPC,
        ErrorKind::SharingViolation => libc::EBUSY,
        ErrorKind::TimedOut => libc::ETIMEDOUT,
        ErrorKind::ConnectionLost | ErrorKind::SessionExpired => libc::ENOTCONN,
        _ => {
            let msg = e.to_string();
            if msg.contains("DIRECTORY_NOT_EMPTY") {
                libc::ENOTEMPTY
            } else {
                libc::EIO
            }
        }
    }
}

fn filetime_to_unix(ft: FileTime) -> (u64, u32) {
    match ft.to_system_time() {
        Some(st) => match st.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs(), d.subsec_nanos()),
            Err(_) => (0, 0),
        },
        None => (0, 0),
    }
}

fn unix_to_filetime(secs: u64, nsec: u32) -> FileTime {
    let st = UNIX_EPOCH + Duration::new(secs, nsec);
    FileTime::from_system_time(st)
}

fn encode_attr(out: &mut Vec<u8>, ino: u64, info: &FileInfo, uid: u32, gid: u32) {
    let (atime_s, atime_ns) = filetime_to_unix(info.accessed);
    let (mtime_s, mtime_ns) = filetime_to_unix(info.modified);
    let (ctime_s, ctime_ns) = filetime_to_unix(info.changed);
    let mode: u32 = if info.is_directory {
        libc::S_IFDIR | 0o755
    } else {
        libc::S_IFREG | 0o644
    };
    let nlink: u32 = if info.is_directory { 2 } else { 1 };
    let blocks = (info.size + 511) / 512;

    put_u64(out, ino);
    put_u64(out, info.size);
    put_u64(out, blocks);
    put_u64(out, atime_s);
    put_u64(out, mtime_s);
    put_u64(out, ctime_s);
    put_u32(out, atime_ns);
    put_u32(out, mtime_ns);
    put_u32(out, ctime_ns);
    put_u32(out, mode);
    put_u32(out, nlink);
    put_u32(out, uid);
    put_u32(out, gid);
    put_u32(out, 0); // rdev
    put_u32(out, 4096); // blksize
    put_u32(out, 0); // flags
}

fn encode_attr_out(ino: u64, info: &FileInfo, uid: u32, gid: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(104);
    put_u64(&mut out, 5); // attr_valid (5s)
    put_u32(&mut out, 0); // attr_valid_nsec
    put_u32(&mut out, 0); // dummy
    encode_attr(&mut out, ino, info, uid, gid);
    out
}

fn encode_entry_out(ino: u64, info: &FileInfo, uid: u32, gid: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    put_u64(&mut out, ino);
    put_u64(&mut out, 1); // generation
    put_u64(&mut out, 5); // entry_valid (5s)
    put_u64(&mut out, 5); // attr_valid (5s)
    put_u32(&mut out, 0);
    put_u32(&mut out, 0);
    encode_attr(&mut out, ino, info, uid, gid);
    out
}

fn encode_open_out(fh: u64, flags: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    put_u64(&mut out, fh);
    put_u32(&mut out, flags);
    put_u32(&mut out, 0);
    out
}

fn send_reply(fd: i32, unique: u64, error: i32, body: &[u8]) {
    let total = 16 + body.len();
    let mut packet = Vec::with_capacity(total);
    put_u32(&mut packet, total as u32);
    packet.extend_from_slice(&error.to_le_bytes());
    put_u64(&mut packet, unique);
    packet.extend_from_slice(body);
    let _ = unsafe { libc::write(fd, packet.as_ptr() as *const libc::c_void, packet.len()) };
}

fn parse_cstr(b: &[u8]) -> Option<&str> {
    let nul = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    std::str::from_utf8(&b[..nul]).ok()
}

fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
