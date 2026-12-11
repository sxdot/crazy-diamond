//! Unpacking finished archives: zip, 7z, rar, tar (plain, .gz, .xz, .zst, .bz2), single
//! compressed files (.gz, .xz, .zst, .bz2), .cab and .iso. Runs off the UI thread.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    SevenZ,
    Rar,
    Tar,
    TarGz,
    TarXz,
    TarZst,
    TarBz2,
    Gz,
    Xz,
    Zst,
    Bz2,
    Cab,
    Iso,
}

/// The archive kind of a file name, and the name without its archive ending.
pub fn kind_of(name: &str) -> Option<(Kind, String)> {
    let lower = name.to_ascii_lowercase();
    const ENDINGS: &[(&str, Kind)] = &[
        (".tar.gz", Kind::TarGz),
        (".tgz", Kind::TarGz),
        (".tar.xz", Kind::TarXz),
        (".txz", Kind::TarXz),
        (".tar.zst", Kind::TarZst),
        (".tar.zstd", Kind::TarZst),
        (".tzst", Kind::TarZst),
        (".tar.bz2", Kind::TarBz2),
        (".tbz2", Kind::TarBz2),
        (".tbz", Kind::TarBz2),
        (".tar", Kind::Tar),
        (".zip", Kind::Zip),
        (".7z", Kind::SevenZ),
        (".rar", Kind::Rar),
        (".cab", Kind::Cab),
        (".iso", Kind::Iso),
        (".gz", Kind::Gz),
        (".xz", Kind::Xz),
        (".zst", Kind::Zst),
        (".bz2", Kind::Bz2),
    ];
    let (end, kind) = ENDINGS.iter().find(|(e, _)| lower.ends_with(e))?;
    // Only the first part of a multi-part RAR opens the set.
    if *kind == Kind::Rar
        && let Some(n) = lower.strip_suffix(".rar").and_then(|s| s.rsplit_once(".part")).map(|(_, n)| n)
        && n.chars().all(|c| c.is_ascii_digit())
        && n.trim_start_matches('0') != "1"
    {
        return None;
    }
    let stem = name[..name.len() - end.len()].to_string();
    Some((*kind, stem))
}

/// A path inside an archive, made safe to join onto the target folder (no `..`, no root).
fn safe(rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    let mut out = PathBuf::new();
    for c in Path::new(&rel).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn write_file(dir: &Path, rel: &str, mut from: impl Read) -> Result<()> {
    let Some(rel) = safe(rel) else { return Ok(()) };
    let to = dir.join(rel);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = File::create(&to).with_context(|| to.display().to_string())?;
    io::copy(&mut from, &mut out)?;
    Ok(())
}

fn open(path: &Path) -> Result<BufReader<File>> {
    Ok(BufReader::new(File::open(path).with_context(|| path.display().to_string())?))
}

fn untar(reader: impl Read, dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    archive.set_preserve_permissions(false);
    // `unpack` refuses entries that would land outside `dir`.
    archive.unpack(dir)?;
    Ok(())
}

/// Unpack `archive` and return the folder (or, for a single compressed file, the file) made.
pub fn extract(archive: &Path, into_folder: bool) -> Result<PathBuf> {
    let name = archive.file_name().and_then(|n| n.to_str()).ok_or_else(|| anyhow!("no file name"))?;
    let (kind, stem) = kind_of(name).ok_or_else(|| anyhow!("{name} is not an archive Crazy Diamond can open"))?;
    let parent = archive.parent().unwrap_or(Path::new("."));
    let single = matches!(kind, Kind::Gz | Kind::Xz | Kind::Zst | Kind::Bz2);
    if single {
        let out = free_name(&parent.join(&stem));
        let r = open(archive)?;
        let file_name = out.file_name().unwrap().to_string_lossy().into_owned();
        match kind {
            Kind::Gz => write_file(parent, &file_name, flate2::read::MultiGzDecoder::new(r))?,
            Kind::Xz => write_file(parent, &file_name, liblzma::read::XzDecoder::new_multi_decoder(r))?,
            Kind::Zst => write_file(parent, &file_name, zstd::stream::read::Decoder::new(r)?)?,
            Kind::Bz2 => write_file(parent, &file_name, bzip2::read::MultiBzDecoder::new(r))?,
            _ => unreachable!(),
        }
        return Ok(out);
    }
    let dir = if into_folder { free_name(&parent.join(&stem)) } else { parent.to_path_buf() };
    std::fs::create_dir_all(&dir)?;
    let result = unpack(kind, archive, &dir);
    if result.is_err() && into_folder {
        // Don't leave an empty folder behind.
        let _ = std::fs::remove_dir(&dir);
    }
    result.map(|()| dir)
}

fn unpack(kind: Kind, archive: &Path, dir: &Path) -> Result<()> {
    match kind {
        Kind::Zip => {
            let mut zip = zip::ZipArchive::new(open(archive)?)?;
            for i in 0..zip.len() {
                let mut f = zip.by_index(i)?;
                let Some(rel) = f.enclosed_name() else { continue };
                let to = dir.join(rel);
                if f.is_dir() {
                    std::fs::create_dir_all(&to)?;
                } else {
                    if let Some(p) = to.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    io::copy(&mut f, &mut File::create(&to)?)?;
                }
            }
        }
        Kind::SevenZ => sevenz_rust2::decompress_file(archive, dir).map_err(|e| anyhow!("7z: {e}"))?,
        Kind::Rar => {
            let mut rar = unrar::Archive::new(archive).open_for_processing().map_err(|e| anyhow!("rar: {e}"))?;
            while let Some(header) = rar.read_header().map_err(|e| anyhow!("rar: {e}"))? {
                rar = if header.entry().is_file() {
                    header.extract_with_base(dir).map_err(|e| anyhow!("rar: {e}"))?
                } else {
                    header.skip().map_err(|e| anyhow!("rar: {e}"))?
                };
            }
        }
        Kind::Tar => untar(open(archive)?, dir)?,
        Kind::TarGz => untar(flate2::read::MultiGzDecoder::new(open(archive)?), dir)?,
        Kind::TarXz => untar(liblzma::read::XzDecoder::new_multi_decoder(open(archive)?), dir)?,
        Kind::TarZst => untar(zstd::stream::read::Decoder::new(open(archive)?)?, dir)?,
        Kind::TarBz2 => untar(bzip2::read::MultiBzDecoder::new(open(archive)?), dir)?,
        Kind::Cab => {
            let mut cab = cab::Cabinet::new(File::open(archive)?)?;
            let names: Vec<String> = cab
                .folder_entries()
                .flat_map(|f| f.file_entries().map(|e| e.name().to_string()).collect::<Vec<_>>())
                .collect();
            for n in names {
                let r = cab.read_file(&n)?;
                write_file(dir, &n, r)?;
            }
        }
        Kind::Iso => iso::extract(archive, dir)?,
        _ => bail!("not a folder archive"),
    }
    Ok(())
}

/// `path`, or `path (2)`, `path (3)`… if that is taken.
fn free_name(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (base, ext) = match name.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() && path.is_file() => (b.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    (2..)
        .map(|n| path.with_file_name(format!("{base} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

/// After a download finishes: unpack it when the user turned that on.
pub fn on_completed(item: &prism_core::model::DownloadItem) {
    let a = crate::app::app();
    let d = a.core.settings().downloads;
    if !d.auto_extract || kind_of(&item.file_name).is_none() {
        return;
    }
    run(item.path(), d.extract_to_folder, d.delete_after_extract);
}

/// Unpack in the background, then report.
pub fn run(path: PathBuf, into_folder: bool, delete_after: bool) {
    let a = crate::app::app();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    a.main.set_message(format!("Extracting {name}…").into());
    a.rt.spawn_blocking(move || {
        let msg = match extract(&path, into_folder) {
            Ok(out) => {
                if delete_after && let Err(e) = trash::delete(&path) {
                    tracing::warn!("could not trash {}: {e}", path.display());
                }
                format!("Extracted {name} to {}", out.display())
            }
            Err(e) => format!("Could not extract {name}: {e:#}"),
        };
        let _ = slint::invoke_from_event_loop(move || {
            crate::app::app().main.set_message(msg.clone().into());
            crate::app::notify("Extraction", &msg);
        });
    });
}

/// A small ISO 9660 reader (with Joliet long names), enough to copy every file out.
mod iso {
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};
    use std::path::Path;

    use anyhow::{Result, bail};

    const SECTOR: u64 = 2048;

    struct Iso {
        file: File,
        joliet: bool,
    }

    impl Iso {
        fn sector(&mut self, lba: u64, len: usize) -> Result<Vec<u8>> {
            let mut buf = vec![0; len];
            self.file.seek(SeekFrom::Start(lba * SECTOR))?;
            self.file.read_exact(&mut buf)?;
            Ok(buf)
        }
    }

    fn u32le(b: &[u8]) -> u64 {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
    }

    pub fn extract(path: &Path, dir: &Path) -> Result<()> {
        let mut iso = Iso { file: File::open(path)?, joliet: false };
        // Volume descriptors from sector 16: prefer Joliet (type 2 with UCS-2 escape) for names.
        let mut root: Option<(u64, u64)> = None;
        for n in 16..64 {
            let d = iso.sector(n, 2048)?;
            if &d[1..6] != b"CD001" {
                bail!("not an ISO 9660 image (UDF-only discs are not supported)");
            }
            let rec = &d[156..190];
            match d[0] {
                1 if root.is_none() => root = Some((u32le(&rec[2..]), u32le(&rec[10..]))),
                2 if d[88] == 0x25 && d[89] == 0x2f && matches!(d[90], 0x40 | 0x43 | 0x45) => {
                    root = Some((u32le(&rec[2..]), u32le(&rec[10..])));
                    iso.joliet = true;
                }
                255 => break,
                _ => {}
            }
        }
        let Some((lba, len)) = root else { bail!("no volume descriptor") };
        walk(&mut iso, lba, len, dir, "", 0)
    }

    fn walk(iso: &mut Iso, lba: u64, len: u64, dir: &Path, prefix: &str, depth: u32) -> Result<()> {
        if depth > 32 {
            return Ok(());
        }
        let data = iso.sector(lba, len.min(16 << 20) as usize)?;
        let mut at = 0usize;
        while at < data.len() {
            let rl = data[at] as usize;
            if rl == 0 {
                // Records don't cross sectors: skip to the next one.
                at = (at / 2048 + 1) * 2048;
                continue;
            }
            let r = &data[at..(at + rl).min(data.len())];
            at += rl;
            if r.len() < 34 {
                continue;
            }
            let (elba, elen, flags, nl) = (u32le(&r[2..]), u32le(&r[10..]), r[25], r[32] as usize);
            let raw = &r[33..(33 + nl).min(r.len())];
            if raw == [0] || raw == [1] {
                continue; // . and ..
            }
            let name = if iso.joliet {
                let units: Vec<u16> = raw.chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(raw).into_owned()
            };
            let mut name = name.split(';').next().unwrap_or_default().to_string();
            if !iso.joliet && name.ends_with('.') {
                name.pop();
            }
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if flags & 2 != 0 {
                walk(iso, elba, elen, dir, &rel, depth + 1)?;
            } else {
                iso.file.seek(SeekFrom::Start(elba * SECTOR))?;
                let reader = (&iso.file).take(elen);
                super::write_file(dir, &rel, reader)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn kinds() {
        assert_eq!(kind_of("a.tar.gz"), Some((Kind::TarGz, "a".into())));
        assert_eq!(kind_of("A.TGZ"), Some((Kind::TarGz, "A".into())));
        assert_eq!(kind_of("a.tar.zst").unwrap().0, Kind::TarZst);
        assert_eq!(kind_of("log.txt.xz"), Some((Kind::Xz, "log.txt".into())));
        assert_eq!(kind_of("disc.iso").unwrap().0, Kind::Iso);
        assert_eq!(kind_of("set.part1.rar").unwrap().0, Kind::Rar);
        assert_eq!(kind_of("set.part2.rar"), None);
        assert_eq!(kind_of("movie.mp4"), None);
        assert_eq!(safe("../etc/passwd"), None);
        assert_eq!(safe("/abs"), None);
        assert_eq!(safe("a/b.txt"), Some(PathBuf::from("a/b.txt")));
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cd-extract-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn tar_bytes() -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        let data = b"hello";
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "dir/hello.txt", &data[..]).unwrap();
        b.into_inner().unwrap()
    }

    #[test]
    fn tar_family_and_single_files() {
        let d = tmp("tar");
        let tar = tar_bytes();
        std::fs::write(d.join("a.tar"), &tar).unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar).unwrap();
        std::fs::write(d.join("b.tgz"), gz.finish().unwrap()).unwrap();
        std::fs::write(d.join("c.tar.zst"), zstd::encode_all(&tar[..], 3).unwrap()).unwrap();
        let mut xz = liblzma::write::XzEncoder::new(Vec::new(), 6);
        xz.write_all(&tar).unwrap();
        std::fs::write(d.join("d.tar.xz"), xz.finish().unwrap()).unwrap();
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
        bz.write_all(&tar).unwrap();
        std::fs::write(d.join("e.tbz2"), bz.finish().unwrap()).unwrap();
        for (f, stem) in [("a.tar", "a"), ("b.tgz", "b"), ("c.tar.zst", "c"), ("d.tar.xz", "d"), ("e.tbz2", "e")] {
            let out = extract(&d.join(f), true).unwrap_or_else(|e| panic!("{f}: {e:#}"));
            assert_eq!(out, d.join(stem));
            assert_eq!(std::fs::read(out.join("dir/hello.txt")).unwrap(), b"hello", "{f}");
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"plain").unwrap();
        std::fs::write(d.join("note.txt.gz"), gz.finish().unwrap()).unwrap();
        let out = extract(&d.join("note.txt.gz"), true).unwrap();
        assert_eq!(std::fs::read(out).unwrap(), b"plain");
    }

    #[test]
    fn zip_files() {
        let d = tmp("zip");
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file("x/y.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"zip!").unwrap();
        std::fs::write(d.join("p.zip"), z.finish().unwrap().into_inner()).unwrap();
        let out = extract(&d.join("p.zip"), true).unwrap();
        assert_eq!(std::fs::read(out.join("x/y.txt")).unwrap(), b"zip!");
    }

    #[test]
    fn seven_z() {
        let d = tmp("7z");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/s.txt"), b"seven").unwrap();
        sevenz_rust2::compress_to_path(d.join("src"), d.join("s.7z")).unwrap();
        let out = extract(&d.join("s.7z"), true).unwrap();
        assert_eq!(std::fs::read(out.join("s.txt")).unwrap(), b"seven");
    }
}
