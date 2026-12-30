//! Split a collection into user-selected, independently playable libraries.
mod collection;
use anyhow::{Context, Result, ensure};
use collection::{Collection, resolve};
use std::{
    collections::BTreeSet,
    env,
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MIB: u64 = 1 << 20;
const BANK_BYTES: u64 = 16 * 1024 * MIB;

fn dependencies(source: &mut Collection, key: &str) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::from([key.to_string()]);
    let parent = key.rsplit_once('/').map_or("", |(dir, _)| dir);
    if key.ends_with(".nki") || key.ends_with(".nkm") {
        let mut map = Vec::new();
        source.copy(key, 2 * MIB, &mut map)?;
        if map.get(12..16) == Some(b"hsin") {
            let doc = rf_soundfonts::kontakt5::instrument::read(&map, key)?;
            for zone in doc.zones {
                files.insert(resolve(parent, &zone.sample)?.to_lowercase());
            }
            return Ok(files);
        }
    }
    let prefix = if parent.is_empty() {
        String::new()
    } else {
        format!("{parent}/")
    };
    for path in source.names().filter(|path| path.starts_with(&prefix)) {
        if matches!(
            extension(path),
            "wav" | "wave" | "flac" | "png" | "jpg" | "jpeg" | "tga" | "sfzh" | "inc" | "txt"
        ) {
            files.insert(path.clone());
        }
    }
    Ok(files)
}

fn extension(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let (Some(input), Some(output), None) = (args.next(), args.next(), args.next()) else {
        anyhow::bail!("Usage: import_sound_banks <collection.zip or folder> <new output folder>")
    };
    let mut source = Collection::open(&input)?;
    let keys = source
        .names()
        .filter(|name| {
            !name.starts_with("__macosx/")
                && matches!(
                    extension(name),
                    "nki" | "nkm" | "rfinstrument" | "sfz" | "rfbank" | "sf2"
                )
        })
        .cloned()
        .collect::<Vec<_>>();
    ensure!(!keys.is_empty(), "No supported instruments found");
    ensure!(keys.len() <= 1024, "Too many instruments");
    std::fs::create_dir_all(&output).context("Cannot create output folder")?;
    let mut total = 0u64;
    for (index, key) in keys.iter().enumerate() {
        let name = source.entry(key)?.0.replace('\\', "/");
        let stem = name.rsplit('/').next().unwrap().rsplit_once('.').unwrap().0;
        let direct = matches!(extension(key), "sf2" | "rfbank");
        if extension(key) == "sf2" {
            ensure!(
                source.entry(key)?.1 <= 224 * MIB,
                "{name} exceeds the resident SF2 limit"
            );
        }
        let suffix = if direct { extension(key) } else { "rfbank" };
        let target = output.join(format!("{:03} {stem}.{suffix}", index + 1));
        let files = if direct {
            BTreeSet::from([key.clone()])
        } else {
            dependencies(&mut source, key)?
        };
        ensure!(files.len() <= 8192, "Too many samples for {name}");
        let mut size = 0u64;
        for path in &files {
            let bytes = source.entry(path)?.1;
            ensure!(
                bytes <= BANK_BYTES - size,
                "{name} exceeds the active bank budget"
            );
            size += bytes;
        }
        total += size;
        ensure!(
            total <= 16 * 1024 * MIB,
            "Expanded collection exceeds 16 GiB"
        );
        if target.exists() {
            println!("Skipping existing {}", target.display());
            continue;
        }
        let mut out = BufWriter::new(File::create_new(&target)?);
        if direct {
            source.copy(key, BANK_BYTES, &mut out)?;
        } else {
            let mut archive = ZipWriter::new(&mut out);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for path in files {
                archive.start_file(source.entry(&path)?.0.replace('\\', "/"), options)?;
                source.copy(&path, BANK_BYTES, &mut archive)?;
            }
            archive.finish()?;
        }
        out.flush()?;
        ensure!(
            out.get_ref().metadata()?.len() <= BANK_BYTES,
            "Bank exceeds memory budget"
        );
        println!("{}/{} {}", index + 1, keys.len(), target.display());
    }
    Ok(())
}
