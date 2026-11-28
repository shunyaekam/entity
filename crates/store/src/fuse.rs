//! A read-only FUSE view of the lenses. Folders are computed on read; files are symlinks to the real file.
use crate::db::Index;
use crate::lens::{self, Entry};
use fuser::{FileAttr, FileType, Filesystem, MountOption, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry, Request};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const TTL: Duration = Duration::from_secs(5);

struct Node {
    path: String,
    link: Option<String>,
}

pub struct Lens {
    idx: Index,
    node: String,
    nodes: Vec<Node>,
    ids: HashMap<String, u64>,
    cache: HashMap<u64, (Instant, Vec<Entry>)>,
    uid: u32,
    gid: u32,
}

impl Lens {
    pub fn new(idx: Index, node: &str) -> Self {
        let mut l = Lens {
            idx,
            node: node.into(),
            nodes: vec![],
            ids: HashMap::new(),
            cache: HashMap::new(),
            uid: unsafe { libc::getuid() },
            gid: unsafe { libc::getgid() },
        };
        l.ino("", None); // ino 1 = root
        l
    }

    fn ino(&mut self, path: &str, link: Option<String>) -> u64 {
        if let Some(&i) = self.ids.get(path) {
            self.nodes[i as usize - 1].link = link;
            return i;
        }
        self.nodes.push(Node { path: path.into(), link });
        let i = self.nodes.len() as u64;
        self.ids.insert(path.into(), i);
        i
    }

    fn get(&self, ino: u64) -> Option<&Node> {
        self.nodes.get((ino as usize).checked_sub(1)?)
    }

    fn attr(&self, ino: u64) -> Option<FileAttr> {
        let n = self.get(ino)?;
        let (kind, perm, size) = match &n.link {
            Some(t) => (FileType::Symlink, 0o777, t.len() as u64),
            None => (FileType::Directory, 0o555, 0),
        };
        let t = SystemTime::now();
        Some(FileAttr {
            ino,
            size,
            blocks: 0,
            atime: t,
            mtime: t,
            ctime: t,
            crtime: t,
            kind,
            perm,
            nlink: if n.link.is_some() { 1 } else { 2 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        })
    }

    fn entries(&mut self, ino: u64) -> Option<Vec<Entry>> {
        if let Some((at, es)) = self.cache.get(&ino) {
            if at.elapsed() < TTL {
                return Some(es.clone());
            }
        }
        let path = self.get(ino)?.path.clone();
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let es = lens::list(&self.idx, &self.node, &segs).ok()??;
        self.cache.insert(ino, (Instant::now(), es.clone()));
        Some(es)
    }
}

impl Filesystem for Lens {
    fn lookup(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let (Some(name), Some(p)) = (name.to_str(), self.get(parent).map(|n| n.path.clone())) else {
            return reply.error(libc::ENOENT);
        };
        let child = format!("{p}/{name}");
        let found = match self.entries(parent).and_then(|es| es.into_iter().find(|e| e.name() == name)) {
            Some(Entry::Link(_, target)) => Some(Some(target)),
            Some(Entry::Dir(_)) => Some(None),
            // any name under by/text is a search folder
            None if p == "/by/text" => Some(None),
            None => None,
        };
        match found {
            Some(link) => {
                let ino = self.ino(&child, link);
                reply.entry(&TTL, &self.attr(ino).unwrap(), 0)
            }
            None => reply.error(libc::ENOENT),
        }
    }

    fn getattr(&mut self, _req: &Request<'_>, ino: u64, _fh: Option<u64>, reply: ReplyAttr) {
        match self.attr(ino) {
            Some(a) => reply.attr(&TTL, &a),
            None => reply.error(libc::ENOENT),
        }
    }

    fn readlink(&mut self, _req: &Request<'_>, ino: u64, reply: ReplyData) {
        match self.get(ino).and_then(|n| n.link.as_ref()) {
            Some(t) => reply.data(t.as_bytes()),
            None => reply.error(libc::EINVAL),
        }
    }

    fn readdir(&mut self, _req: &Request<'_>, ino: u64, _fh: u64, offset: i64, mut reply: ReplyDirectory) {
        let Some(es) = self.entries(ino) else { return reply.error(libc::ENOENT) };
        let base = self.get(ino).map(|n| n.path.clone()).unwrap_or_default();
        let mut all = vec![(ino, FileType::Directory, ".".to_string()), (ino, FileType::Directory, "..".to_string())];
        for e in es {
            let (name, link) = match e {
                Entry::Dir(n) => (n, None),
                Entry::Link(n, t) => (n, Some(t)),
            };
            let kind = if link.is_some() { FileType::Symlink } else { FileType::Directory };
            let child = self.ino(&format!("{base}/{name}"), link);
            all.push((child, kind, name));
        }
        for (i, (ino, kind, name)) in all.into_iter().enumerate().skip(offset.max(0) as usize) {
            if reply.add(ino, i as i64 + 1, kind, name) {
                break;
            }
        }
        reply.ok()
    }
}

pub fn mount(idx: Index, node: &str, at: &Path) -> anyhow::Result<()> {
    let opts = [MountOption::RO, MountOption::FSName("entity".into()), MountOption::Subtype("entity-store".into())];
    eprintln!("mounted lenses at {} (unmount: fusermount3 -u {})", at.display(), at.display());
    fuser::mount2(Lens::new(idx, node), at, &opts)?;
    Ok(())
}
