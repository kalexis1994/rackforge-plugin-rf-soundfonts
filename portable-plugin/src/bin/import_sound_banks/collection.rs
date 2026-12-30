//! Read only named files from a directory or an untrusted ZIP. Archive paths
//! never become output paths on the filesystem.
use super::{Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

enum Source {
    Directory(PathBuf),
    Archive(ZipArchive<File>),
}

pub struct Collection {
    source: Source,
    files: BTreeMap<String, (String, u64)>,
}

pub fn resolve(parent: &str, name: &str) -> Result<String> {
    let name = name.replace('\\', "/");
    ensure!(
        !name.starts_with('/') && !name.contains([':', '\0']),
        "Invalid path {name}"
    );
    let mut parts = Vec::new();
    for segment in parent.split('/').chain(name.split('/')) {
        match segment {
            "" | "." => {}
            ".." => {
                ensure!(parts.pop().is_some(), "Path escapes collection: {name}");
            }
            _ => parts.push(segment),
        }
    }
    ensure!(!parts.is_empty(), "Empty path");
    Ok(parts.join("/"))
}

impl Collection {
    pub fn open(path: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut add = |name: String, size: u64| -> Result<()> {
            let path = resolve("", &name)?;
            ensure!(
                files.len() < 65536 && name.len() < 1024,
                "Collection index too large"
            );
            ensure!(
                files.insert(path.to_lowercase(), (name, size)).is_none(),
                "Duplicate path {path}"
            );
            Ok(())
        };
        let source = if path.is_dir() {
            let mut pending = vec![path.to_owned()];
            while let Some(dir) = pending.pop() {
                for entry in fs::read_dir(dir)? {
                    let entry = entry?;
                    let kind = entry.file_type()?;
                    if kind.is_dir() {
                        pending.push(entry.path())
                    } else if kind.is_file() {
                        let name = entry
                            .path()
                            .strip_prefix(path)?
                            .to_str()
                            .ok_or_else(|| anyhow::anyhow!("Invalid file name"))?
                            .replace('\\', "/");
                        add(name, entry.metadata()?.len())?;
                    }
                }
            }
            Source::Directory(path.to_owned())
        } else {
            let mut archive = ZipArchive::new(File::open(path)?)?;
            ensure!(archive.len() <= 65536, "Too many ZIP entries");
            for index in 0..archive.len() {
                let file = archive.by_index(index)?;
                ensure!(
                    file.enclosed_name().is_some()
                        && !file.is_symlink()
                        && !file.name().split(['/', '\\']).any(|p| p == ".."),
                    "Unsafe entry {}",
                    file.name()
                );
                if file.is_file() {
                    add(file.name().to_owned(), file.size())?;
                }
            }
            Source::Archive(archive)
        };
        Ok(Self { source, files })
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.files.keys()
    }

    pub fn entry(&self, key: &str) -> Result<&(String, u64)> {
        self.files
            .get(key)
            .ok_or_else(|| anyhow::anyhow!("Missing file {key}"))
    }

    pub fn copy(&mut self, key: &str, limit: u64, writer: &mut impl Write) -> Result<()> {
        let (path, size) = self.entry(key)?.clone();
        ensure!(size <= limit, "{path} exceeds the available bank budget");
        let mut input: Box<dyn Read + '_> = match &mut self.source {
            Source::Directory(root) => Box::new(File::open(root.join(&path))?),
            Source::Archive(archive) => Box::new(archive.by_name(&path)?),
        };
        let copied = io::copy(&mut input.by_ref().take(size + 1), writer)?;
        ensure!(copied == size, "Invalid length for {path}");
        Ok(())
    }
}
