use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

pub fn request_cancel() {
    CANCEL_FLAG.store(true, Ordering::SeqCst);
}

pub fn reset_cancel() {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    CANCEL_FLAG.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressPayload {
    pub operation: String,
    pub current: usize,
    pub total: usize,
    pub current_file: String,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchExtractResult {
    pub archives_processed: usize,
    pub total_files_extracted: usize,
    pub errors: Vec<String>,
}

/// Split a completed archive file into `<path>.001`, `<path>.002`, ... chunks of `chunk_bytes` each,
/// removing the original unsplit file on success. Returns the number of volumes written.
pub fn split_file_into_volumes(archive_path: &Path, chunk_bytes: u64) -> Result<usize, String> {
    if chunk_bytes == 0 {
        return Ok(1);
    }
    let meta = std::fs::metadata(archive_path).map_err(|e| e.to_string())?;
    if meta.len() <= chunk_bytes {
        return Ok(1);
    }

    let mut src = File::open(archive_path).map_err(|e| e.to_string())?;
    let mut part_idx = 1usize;
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        if is_cancelled() {
            return Err("Operation cancelled by user.".to_string());
        }
        let mut remaining = chunk_bytes;
        let part_path = PathBuf::from(format!("{}.{:03}", archive_path.to_string_lossy(), part_idx));
        let mut part_file: Option<File> = None;

        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = src.read(&mut buf[..to_read]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if part_file.is_none() {
                part_file = Some(File::create(&part_path).map_err(|e| e.to_string())?);
            }
            part_file
                .as_mut()
                .unwrap()
                .write_all(&buf[..n])
                .map_err(|e| e.to_string())?;
            remaining -= n as u64;
        }

        if part_file.is_none() {
            break;
        }
        part_idx += 1;
    }

    drop(src);
    let _ = std::fs::remove_file(archive_path);
    Ok(part_idx - 1)
}

/// Zero-copy virtual reader over one or more sequential volume files (e.g. `.7z.001`, `.7z.002`,
/// `.7z.003`, `.zip.001`, `.zip.002`, or `.z01` + `.z02` + `.zip`).
pub struct MultiVolumeReader {
    files: Vec<File>,
    offsets: Vec<u64>,
    total_len: u64,
    pos: u64,
}

impl MultiVolumeReader {
    pub fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut files = Vec::with_capacity(paths.len());
        let mut offsets = Vec::with_capacity(paths.len());
        let mut total = 0u64;
        for p in paths {
            let f = File::open(p)?;
            let len = f.metadata()?.len();
            offsets.push(total);
            total = total.saturating_add(len);
            files.push(f);
        }
        Ok(Self {
            files,
            offsets,
            total_len: total,
            pos: 0,
        })
    }

    pub fn total_len(&self) -> u64 {
        self.total_len
    }

    fn locate(&self, offset: u64) -> Option<(usize, u64)> {
        if offset >= self.total_len || self.files.is_empty() {
            return None;
        }
        let idx = match self.offsets.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        Some((idx, offset - self.offsets[idx]))
    }
}

impl Read for MultiVolumeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }
        let mut total_read = 0usize;
        while total_read < buf.len() && self.pos < self.total_len {
            let Some((idx, local_off)) = self.locate(self.pos) else {
                break;
            };
            let f = &mut self.files[idx];
            f.seek(SeekFrom::Start(local_off))?;
            let n = f.read(&mut buf[total_read..])?;
            if n == 0 {
                break;
            }
            total_read += n;
            self.pos += n as u64;
        }
        Ok(total_read)
    }
}

impl Seek for MultiVolumeReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let next: i128 = match style {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => (self.total_len as i128) + (n as i128),
            SeekFrom::Current(n) => (self.pos as i128) + (n as i128),
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

/// Detect whether `archive_path` belongs to a multi-part split archive (`.001`/`.002`/`.003` or
/// `.z01`/`.z02` + `.zip`) and return `(ordered_volume_paths, effective_lowercase_filename)`.
pub fn resolve_archive_volumes(archive_path: &str) -> Result<(Vec<PathBuf>, String), String> {
    let path = Path::new(archive_path);
    if !path.exists() {
        return Err(format!("Archive does not exist: {}", archive_path));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let raw_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("Invalid archive filename: {}", archive_path))?;

    // Case 1: Numeric split volumes (e.g. archive.7z.001, archive.zip.001, archive.tar.gz.001)
    if let Some((base_name, ext)) = raw_name.rsplit_once('.') {
        if ext.len() >= 2 && ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_digit()) {
            let width = ext.len();
            let mut volumes = Vec::new();
            for idx in 1..=9999usize {
                let candidate = parent.join(format!("{}.{:0width$}", base_name, idx, width = width));
                if candidate.exists() && candidate.is_file() {
                    volumes.push(candidate);
                } else {
                    break;
                }
            }
            if !volumes.is_empty() {
                return Ok((volumes, base_name.to_lowercase()));
            }
        }
    }

    // Case 2: PKZIP split volumes (archive.z01, archive.z02, ..., archive.zip)
    let lower = raw_name.to_lowercase();
    let z_split_stem: Option<String> = if lower.ends_with(".zip") {
        let stem = &raw_name[..raw_name.len() - 4];
        let first_z = parent.join(format!("{}.z01", stem));
        if first_z.exists() {
            Some(stem.to_string())
        } else {
            None
        }
    } else if let Some((stem, ext)) = raw_name.rsplit_once('.') {
        let ext_lower = ext.to_lowercase();
        if ext_lower.starts_with('z')
            && ext_lower.len() >= 3
            && ext_lower[1..].chars().all(|c| c.is_ascii_digit())
        {
            Some(stem.to_string())
        } else {
            None
        }
    } else {
        None
    };

    if let Some(stem) = z_split_stem {
        let mut volumes = Vec::new();
        for idx in 1..=999usize {
            let candidate = parent.join(format!("{}.z{:02}", stem, idx));
            if candidate.exists() && candidate.is_file() {
                volumes.push(candidate);
            } else {
                break;
            }
        }
        let final_zip = parent.join(format!("{}.zip", stem));
        if !volumes.is_empty() && final_zip.exists() && final_zip.is_file() {
            volumes.push(final_zip);
            return Ok((volumes, format!("{}.zip", stem.to_lowercase())));
        }
    }

    Ok((vec![path.to_path_buf()], lower))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed_size: u64,
    pub modified: String,
    pub ratio: String,
    pub is_encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityReport {
    pub is_safe: bool,
    pub threat_level: String, // "safe", "warning", "critical"
    pub total_entries: usize,
    pub total_uncompressed_bytes: u64,
    pub total_compressed_bytes: u64,
    pub overall_ratio: String,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePreview {
    pub path: String,
    pub preview_type: String, // "text", "image", "binary"
    pub text_content: Option<String>,
    pub base64_content: Option<String>,
    pub size: u64,
    pub is_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkResult {
    pub algorithm: String,
    pub data_size_mb: f64,
    pub compress_time_ms: u128,
    pub decompress_time_ms: u128,
    pub compress_speed_mb_s: f64,
    pub decompress_speed_mb_s: f64,
    pub compressed_size_bytes: usize,
    pub ratio_percent: f64,
}

fn format_ratio(uncompressed: u64, compressed: u64) -> String {
    if uncompressed == 0 {
        return "0%".to_string();
    }
    let ratio = (compressed as f64 / uncompressed as f64) * 100.0;
    format!("{:.1}%", ratio)
}

fn format_date(dt: Option<zip::DateTime>) -> String {
    if let Some(t) = dt {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year(),
            t.month(),
            t.day(),
            t.hour(),
            t.minute()
        )
    } else {
        "Unknown".to_string()
    }
}

pub fn list_archive(archive_path: &str) -> Result<Vec<ArchiveEntry>, String> {
    list_archive_with_password(archive_path, None)
}

pub fn list_archive_with_password(
    archive_path: &str,
    password: Option<&str>,
) -> Result<Vec<ArchiveEntry>, String> {
    let (volumes, file_name) = resolve_archive_volumes(archive_path)?;

    if file_name.ends_with(".zip") {
        list_zip(&volumes)
    } else if file_name.ends_with(".rar") {
        list_rar(archive_path, password)
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        list_tar_gz(&volumes)
    } else if file_name.ends_with(".tar.zst") || file_name.ends_with(".tzst") {
        list_tar_zst(&volumes)
    } else if file_name.ends_with(".tar") {
        list_tar(&volumes)
    } else if file_name.ends_with(".7z") {
        list_7z(&volumes, password)
    } else {
        // Fallback: try zip, then 7z, then tar
        if let Ok(entries) = list_zip(&volumes) {
            Ok(entries)
        } else if let Ok(entries) = list_7z(&volumes, password) {
            Ok(entries)
        } else if let Ok(entries) = list_tar(&volumes) {
            Ok(entries)
        } else {
            Err("Unsupported archive format or corrupt file.".to_string())
        }
    }
}

fn list_zip(volumes: &[PathBuf]) -> Result<Vec<ArchiveEntry>, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("Invalid ZIP archive: {}", e))?;
    let mut entries = Vec::new();

    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|e| e.to_string())?;
        let entry_path = file.name().to_string();
        let name = Path::new(&entry_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&entry_path)
            .to_string();

        let is_dir = file.is_dir();
        let size = file.size();
        let compressed_size = file.compressed_size();
        let modified = format_date(file.last_modified());
        let ratio = format_ratio(size, compressed_size);
        let is_encrypted = file.encrypted();

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size,
            modified,
            ratio,
            is_encrypted,
        });
    }

    Ok(entries)
}

fn list_tar(volumes: &[PathBuf]) -> Result<Vec<ArchiveEntry>, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let entry = entry_res.map_err(|e| e.to_string())?;
        let path_buf = entry.path().map_err(|e| e.to_string())?.into_owned();
        let entry_path = path_buf.to_string_lossy().replace('\\', "/");
        let name = path_buf.file_name().and_then(|s| s.to_str()).unwrap_or(&entry_path).to_string();
        let is_dir = entry.header().entry_type().is_dir();
        let size = entry.header().size().unwrap_or(0);
        let mtime = entry.header().mtime().unwrap_or(0);

        let modified = if mtime > 0 {
            chrono::DateTime::from_timestamp(mtime as i64, 0)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "Unknown".to_string())
        } else {
            "Unknown".to_string()
        };

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size: size,
            modified,
            ratio: "100.0%".to_string(),
            is_encrypted: false,
        });
    }

    Ok(entries)
}

fn list_tar_gz(volumes: &[PathBuf]) -> Result<Vec<ArchiveEntry>, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(reader);
    let mut archive = tar::Archive::new(gz);
    let mut entries = Vec::new();

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let entry = entry_res.map_err(|e| e.to_string())?;
        let path_buf = entry.path().map_err(|e| e.to_string())?.into_owned();
        let entry_path = path_buf.to_string_lossy().replace('\\', "/");
        let name = path_buf.file_name().and_then(|s| s.to_str()).unwrap_or(&entry_path).to_string();
        let is_dir = entry.header().entry_type().is_dir();
        let size = entry.header().size().unwrap_or(0);
        let mtime = entry.header().mtime().unwrap_or(0);

        let modified = if mtime > 0 {
            chrono::DateTime::from_timestamp(mtime as i64, 0)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "Unknown".to_string())
        } else {
            "Unknown".to_string()
        };

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size: 0,
            modified,
            ratio: "-".to_string(),
            is_encrypted: false,
        });
    }

    Ok(entries)
}

fn list_tar_zst(volumes: &[PathBuf]) -> Result<Vec<ArchiveEntry>, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let zst = zstd::Decoder::new(reader).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(zst);
    let mut entries = Vec::new();

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let entry = entry_res.map_err(|e| e.to_string())?;
        let path_buf = entry.path().map_err(|e| e.to_string())?.into_owned();
        let entry_path = path_buf.to_string_lossy().replace('\\', "/");
        let name = path_buf.file_name().and_then(|s| s.to_str()).unwrap_or(&entry_path).to_string();
        let is_dir = entry.header().entry_type().is_dir();
        let size = entry.header().size().unwrap_or(0);
        let mtime = entry.header().mtime().unwrap_or(0);

        let modified = if mtime > 0 {
            chrono::DateTime::from_timestamp(mtime as i64, 0)
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "Unknown".to_string())
        } else {
            "Unknown".to_string()
        };

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size: 0,
            modified,
            ratio: "-".to_string(),
            is_encrypted: false,
        });
    }

    Ok(entries)
}

fn list_7z(volumes: &[PathBuf], password: Option<&str>) -> Result<Vec<ArchiveEntry>, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| format!("Failed to open 7z volumes: {}", e))?;
    let total_len = reader.total_len();
    let pwd = match password {
        Some(p) if !p.is_empty() => sevenz_rust::Password::from(p),
        _ => sevenz_rust::Password::empty(),
    };
    let reader = sevenz_rust::SevenZReader::new(reader, total_len, pwd)
        .map_err(|e| format!("Failed to read 7z (password may be required): {}", e))?;

    let mut entries = Vec::new();
    for entry in reader.archive().files.iter() {
        let entry_path = entry.name().to_string();
        let name = Path::new(&entry_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&entry_path)
            .to_string();

        let is_dir = entry.is_directory();
        let size = entry.size();
        let compressed_size = entry.compressed_size;
        let ratio = format_ratio(size, compressed_size);
        let is_encrypted = entry.has_stream() && entry.is_anti_item();

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size,
            modified: "Archive time".to_string(),
            ratio,
            is_encrypted,
        });
    }

    Ok(entries)
}

fn list_rar(archive_path: &str, password: Option<&str>) -> Result<Vec<ArchiveEntry>, String> {
    let builder = match password {
        Some(p) if !p.is_empty() => unrar::Archive::with_password(archive_path, p),
        _ => unrar::Archive::new(archive_path),
    };
    let mut archive = builder
        .open_for_listing()
        .map_err(|e| format!("Failed to open RAR archive: {:?}", e))?;

    let mut entries = Vec::new();
    while let Some(header) = archive.read_header().map_err(|e| format!("{:?}", e))? {
        let entry = header.entry();
        let raw_filename = entry.filename.as_path().to_string_lossy();
        let entry_path = raw_filename.replace('\\', "/");
        let name = Path::new(&entry_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&entry_path)
            .to_string();

        let is_dir = entry.is_directory();
        let size = entry.unpacked_size;
        let compressed_size = size;
        let is_encrypted = entry.is_encrypted();

        entries.push(ArchiveEntry {
            path: entry_path,
            name,
            is_dir,
            size,
            compressed_size,
            modified: "RAR Archive".to_string(),
            ratio: "-".to_string(),
            is_encrypted,
        });

        archive = header.skip().map_err(|e| format!("{:?}", e))?;
    }

    Ok(entries)
}

pub fn analyze_security(archive_path: &str) -> Result<SecurityReport, String> {
    let entries = list_archive(archive_path)?;
    let mut findings = Vec::new();
    let mut total_uncompressed: u64 = 0;
    let mut total_compressed: u64 = 0;
    let mut threat_level = "safe".to_string();

    let suspicious_extensions = [
        ".exe", ".scr", ".bat", ".cmd", ".vbs", ".ps1", ".jar", ".msi", ".dll", ".pif", ".cpl",
    ];

    for entry in &entries {
        total_uncompressed += entry.size;
        total_compressed += entry.compressed_size;

        // 1. Path Traversal check
        if entry.path.contains("..") || entry.path.starts_with('/') || entry.path.starts_with('\\') || entry.path.contains(':') {
            findings.push(format!(
                "⚠️ Path Traversal risk: '{}' attempts directory traversal or absolute path.",
                entry.path
            ));
            threat_level = "critical".to_string();
        }

        // 2. Suspicious executable check
        let lower = entry.name.to_lowercase();
        for ext in &suspicious_extensions {
            if lower.ends_with(ext) {
                findings.push(format!("⚠️ Executable binary detected: '{}'", entry.name));
                if threat_level != "critical" {
                    threat_level = "warning".to_string();
                }
            }
        }
    }

    // 3. Zip Bomb check
    if total_compressed > 0 {
        let ratio = total_uncompressed as f64 / total_compressed as f64;
        if ratio > 100.0 && total_uncompressed > 500 * 1024 * 1024 {
            findings.push(format!(
                "🚨 Possible Zip Bomb detected! Compression ratio is {:.1}:1 (Uncompressed: {:.2} GB vs Compressed: {:.2} MB)",
                ratio,
                total_uncompressed as f64 / (1024.0 * 1024.0 * 1024.0),
                total_compressed as f64 / (1024.0 * 1024.0)
            ));
            threat_level = "critical".to_string();
        }
    }

    if findings.is_empty() {
        findings.push("Archive structure is clean. No path traversals or dangerous patterns detected.".to_string());
    }

    let overall_ratio = format_ratio(total_uncompressed, total_compressed);

    Ok(SecurityReport {
        is_safe: threat_level == "safe",
        threat_level,
        total_entries: entries.len(),
        total_uncompressed_bytes: total_uncompressed,
        total_compressed_bytes: total_compressed,
        overall_ratio,
        findings,
    })
}

pub fn get_file_preview(archive_path: &str, file_inside: &str, max_bytes: usize) -> Result<FilePreview, String> {
    let (volumes, file_name) = resolve_archive_volumes(archive_path)?;

    let mut buffer = Vec::new();
    let mut file_size: u64 = 0;

    if file_name.ends_with(".zip") {
        let reader = MultiVolumeReader::open(&volumes).map_err(|e| e.to_string())?;
        let mut archive = zip::ZipArchive::new(reader).map_err(|e| e.to_string())?;
        let mut target = archive.by_name(file_inside).map_err(|e| format!("Entry not found: {}", e))?;
        file_size = target.size();
        let mut limited = (&mut target).take(max_bytes as u64);
        limited.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        let reader = MultiVolumeReader::open(&volumes).map_err(|e| e.to_string())?;
        let gz = flate2::read::GzDecoder::new(reader);
        let mut archive = tar::Archive::new(gz);
        for entry_res in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry_res.map_err(|e| e.to_string())?;
            let p = entry.path().map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            if p == file_inside {
                file_size = entry.header().size().unwrap_or(0);
                let mut limited = (&mut entry).take(max_bytes as u64);
                limited.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
                break;
            }
        }
    } else {
        return Err("Previews currently supported for ZIP and TAR.GZ archives directly in-memory.".to_string());
    }

    if buffer.is_empty() {
        return Err("File is empty or could not be read.".to_string());
    }

    let is_truncated = (buffer.len() as u64) < file_size;
    let ext = Path::new(file_inside)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    // Check if image
    let image_exts = ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico"];
    if image_exts.contains(&ext.as_str()) {
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            _ => "image/png",
        };
        // Simple base64 encoding
        const BASE64_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b64 = String::new();
        for chunk in buffer.chunks(3) {
            let b0 = chunk[0];
            let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };

            b64.push(BASE64_ALPHABET[(b0 >> 2) as usize] as char);
            b64.push(BASE64_ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                b64.push(BASE64_ALPHABET[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                b64.push('=');
            }
            if chunk.len() > 2 {
                b64.push(BASE64_ALPHABET[(b2 & 0x3f) as usize] as char);
            } else {
                b64.push('=');
            }
        }

        return Ok(FilePreview {
            path: file_inside.to_string(),
            preview_type: "image".to_string(),
            text_content: None,
            base64_content: Some(format!("data:{};base64,{}", mime, b64)),
            size: file_size,
            is_truncated,
        });
    }

    // Try text utf-8
    match String::from_utf8(buffer.clone()) {
        Ok(text) => Ok(FilePreview {
            path: file_inside.to_string(),
            preview_type: "text".to_string(),
            text_content: Some(text),
            base64_content: None,
            size: file_size,
            is_truncated,
        }),
        Err(_) => {
            // Hex preview for binary
            let hex_preview: Vec<String> = buffer
                .chunks(16)
                .take(32)
                .map(|chunk| {
                    let hex: Vec<String> = chunk.iter().map(|b| format!("{:02X}", b)).collect();
                    let ascii: String = chunk
                        .iter()
                        .map(|&b| if b >= 32 && b <= 126 { b as char } else { '.' })
                        .collect();
                    format!("{:48}  |{}|", hex.join(" "), ascii)
                })
                .collect();

            Ok(FilePreview {
                path: file_inside.to_string(),
                preview_type: "binary".to_string(),
                text_content: Some(hex_preview.join("\n")),
                base64_content: None,
                size: file_size,
                is_truncated,
            })
        }
    }
}

pub fn extract_archive(
    archive_path: &str,
    destination: &str,
    selected_files: Option<Vec<String>>,
) -> Result<usize, String> {
    extract_archive_with_options(archive_path, destination, selected_files, None, None)
}

pub fn extract_archive_with_options(
    archive_path: &str,
    destination: &str,
    selected_files: Option<Vec<String>>,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<usize, String> {
    if is_cancelled() {
        return Err("Operation cancelled by user.".to_string());
    }
    let dest_dir = Path::new(destination);
    if !dest_dir.exists() {
        std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    }

    let (volumes, file_name) = resolve_archive_volumes(archive_path)?;

    if file_name.ends_with(".zip") {
        extract_zip(&volumes, dest_dir, selected_files, password, progress)
    } else if file_name.ends_with(".rar") {
        extract_rar(archive_path, dest_dir, selected_files, password, progress)
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        extract_tar_gz(&volumes, dest_dir, selected_files)
    } else if file_name.ends_with(".tar.zst") || file_name.ends_with(".tzst") {
        extract_tar_zst(&volumes, dest_dir, selected_files)
    } else if file_name.ends_with(".tar") {
        extract_tar(&volumes, dest_dir, selected_files)
    } else if file_name.ends_with(".7z") {
        extract_7z(&volumes, dest_dir, password, progress)
    } else {
        Err("Unsupported archive format for extraction.".to_string())
    }
}

/// 1-click "Extract Here": extracts right beside the archive into `<parent>/<archive_stem>/`.
pub fn extract_here(
    archive_path: &str,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<(usize, String), String> {
    let (volumes, eff_name) = resolve_archive_volumes(archive_path)?;
    let parent = volumes[0].parent().unwrap_or_else(|| Path::new("."));
    let stem = strip_archive_extension(&eff_name);
    let safe_stem = stem.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let target_dir = parent.join(if safe_stem.is_empty() { "extracted" } else { &safe_stem });
    let target_str = target_dir.to_string_lossy().to_string();
    let count = extract_archive_with_options(archive_path, &target_str, None, password, progress)?;
    Ok((count, target_str))
}

fn strip_archive_extension(eff_name: &str) -> &str {
    eff_name
        .strip_suffix(".tar.gz")
        .or_else(|| eff_name.strip_suffix(".tar.zst"))
        .or_else(|| eff_name.strip_suffix(".tgz"))
        .or_else(|| eff_name.strip_suffix(".tzst"))
        .or_else(|| eff_name.strip_suffix(".zip"))
        .or_else(|| eff_name.strip_suffix(".7z"))
        .or_else(|| eff_name.strip_suffix(".rar"))
        .or_else(|| eff_name.strip_suffix(".tar"))
        .unwrap_or(eff_name)
}

/// Extract multiple archives in one batch (e.g. `pack1.zip`, `pack2.zip`, `pack3.zip` or
/// `mod1.7z`, `mod2.7z`). Automatically deduplicates sibling split volumes (`foo.7z.001`,
/// `foo.7z.002`, `foo.7z.003`) so each multi-part archive is extracted once.
pub fn extract_multiple_archives(
    archive_paths: Vec<String>,
    destination: &str,
    create_subfolders: bool,
) -> Result<BatchExtractResult, String> {
    extract_multiple_archives_with_options(archive_paths, destination, create_subfolders, None, None)
}

pub fn extract_multiple_archives_with_options(
    archive_paths: Vec<String>,
    destination: &str,
    create_subfolders: bool,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<BatchExtractResult, String> {
    use std::collections::HashSet;

    if archive_paths.is_empty() {
        return Err("No archive files provided.".to_string());
    }

    let base_dest = Path::new(destination);
    if !base_dest.exists() {
        std::fs::create_dir_all(base_dest).map_err(|e| e.to_string())?;
    }

    let mut seen_volume_sets: HashSet<Vec<PathBuf>> = HashSet::new();
    let mut unique_jobs: Vec<(Vec<PathBuf>, String)> = Vec::new();
    let mut errors = Vec::new();

    for raw_path in archive_paths {
        match resolve_archive_volumes(&raw_path) {
            Ok((volumes, eff_name)) => {
                if seen_volume_sets.insert(volumes.clone()) {
                    unique_jobs.push((volumes, eff_name));
                }
            }
            Err(e) => errors.push(format!("{}: {}", raw_path, e)),
        }
    }

    let total_jobs = unique_jobs.len().max(1);
    let mut archives_processed = 0usize;
    let mut total_files_extracted = 0usize;

    for (idx, (volumes, eff_name)) in unique_jobs.into_iter().enumerate() {
        if is_cancelled() {
            errors.push("Batch extraction cancelled by user.".to_string());
            break;
        }
        if let Some(cb) = progress {
            cb(idx, total_jobs, &eff_name);
        }

        let target_dir = if create_subfolders {
            let folder_stem = strip_archive_extension(&eff_name);
            let safe_stem = folder_stem
                .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
            base_dest.join(if safe_stem.is_empty() { "extracted" } else { &safe_stem })
        } else {
            base_dest.to_path_buf()
        };

        let first_vol = volumes[0].to_string_lossy().to_string();
        match extract_archive_with_options(
            &first_vol,
            &target_dir.to_string_lossy(),
            None,
            password,
            None,
        ) {
            Ok(n) => {
                archives_processed += 1;
                total_files_extracted += n;
            }
            Err(e) => {
                errors.push(format!("{}: {}", first_vol, e));
            }
        }
        if let Some(cb) = progress {
            cb(idx + 1, total_jobs, &eff_name);
        }
    }

    Ok(BatchExtractResult {
        archives_processed,
        total_files_extracted,
        errors,
    })
}

fn sanitize_path(base: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.contains('\0') {
        return Err("Invalid null byte in archive entry path!".to_string());
    }
    let cleaned = relative.replace('\\', "/");
    if cleaned.starts_with('/') {
        return Err(format!("Absolute path traversal attempt prevented: {}", relative));
    }
    let mut out = base.to_path_buf();
    for comp in Path::new(&cleaned).components() {
        match comp {
            std::path::Component::Normal(part) => {
                let s = part.to_string_lossy();
                // Reject Windows drive prefixes (e.g. "C:") even on Unix hosts
                if s.contains(':') {
                    return Err(format!("Drive prefix traversal attempt prevented: {}", relative));
                }
                out.push(part);
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                return Err(format!("Directory traversal attempt prevented: {}", relative));
            }
        }
    }
    if !out.starts_with(base) {
        return Err("Directory traversal attempt prevented!".to_string());
    }
    Ok(out)
}

fn is_safe_tar_entry_type(entry_type: tar::EntryType) -> bool {
    entry_type.is_file() || entry_type.is_dir()
}

fn extract_zip(
    volumes: &[PathBuf],
    dest_dir: &Path,
    selected: Option<Vec<String>>,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<usize, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| e.to_string())?;
    let total = archive.len();
    let mut count = 0;

    let filter_set: Option<std::collections::HashSet<String>> =
        selected.map(|list| list.into_iter().collect());

    for i in 0..total {
        if is_cancelled() {
            return Err("Operation cancelled by user.".to_string());
        }
        let mut entry = match password {
            Some(pwd) if !pwd.is_empty() => archive
                .by_index_decrypt(i, pwd.as_bytes())
                .map_err(|e| format!("PASSWORD_REQUIRED: Invalid password or decrypt error: {}", e))?,
            _ => match archive.by_index(i) {
                Ok(f) => f,
                Err(zip::result::ZipError::UnsupportedArchive(msg))
                    if msg.to_lowercase().contains("password") || msg.to_lowercase().contains("encrypt") =>
                {
                    return Err("PASSWORD_REQUIRED: This ZIP archive is password-protected.".to_string());
                }
                Err(e) => return Err(e.to_string()),
            },
        };
        let entry_name = entry.name().to_string();

        if let Some(ref set) = filter_set {
            if !set.contains(&entry_name) {
                continue;
            }
        }
        if let Some(cb) = progress {
            cb(i + 1, total.max(1), &entry_name);
        }

        let out_path = sanitize_path(dest_dir, &entry_name)?;

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                if !parent.exists() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            let mut outfile = File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut outfile).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    Ok(count)
}

fn extract_tar_gz(
    volumes: &[PathBuf],
    dest_dir: &Path,
    selected: Option<Vec<String>>,
) -> Result<usize, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(reader);
    let mut archive = tar::Archive::new(gz);
    let mut count = 0;

    let filter_set: Option<std::collections::HashSet<String>> =
        selected.map(|list| list.into_iter().collect());

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let etype = entry.header().entry_type();
        if !is_safe_tar_entry_type(etype) {
            return Err("Refusing to extract unsafe TAR symlink/hardlink/device entry!".to_string());
        }
        let path = entry.path().map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");

        if let Some(ref set) = filter_set {
            if !set.contains(&path) {
                continue;
            }
        }

        let out_path = sanitize_path(dest_dir, &path)?;
        if etype.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out_path.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            entry.unpack(&out_path).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    Ok(count)
}

fn extract_tar_zst(
    volumes: &[PathBuf],
    dest_dir: &Path,
    selected: Option<Vec<String>>,
) -> Result<usize, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let zst = zstd::Decoder::new(reader).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(zst);
    let mut count = 0;

    let filter_set: Option<std::collections::HashSet<String>> =
        selected.map(|list| list.into_iter().collect());

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let etype = entry.header().entry_type();
        if !is_safe_tar_entry_type(etype) {
            return Err("Refusing to extract unsafe TAR symlink/hardlink/device entry!".to_string());
        }
        let path = entry.path().map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");

        if let Some(ref set) = filter_set {
            if !set.contains(&path) {
                continue;
            }
        }

        let out_path = sanitize_path(dest_dir, &path)?;
        if etype.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out_path.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            entry.unpack(&out_path).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    Ok(count)
}

fn extract_tar(
    volumes: &[PathBuf],
    dest_dir: &Path,
    selected: Option<Vec<String>>,
) -> Result<usize, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(reader);
    let mut count = 0;

    let filter_set: Option<std::collections::HashSet<String>> =
        selected.map(|list| list.into_iter().collect());

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let etype = entry.header().entry_type();
        if !is_safe_tar_entry_type(etype) {
            return Err("Refusing to extract unsafe TAR symlink/hardlink/device entry!".to_string());
        }
        let path = entry.path().map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");

        if let Some(ref set) = filter_set {
            if !set.contains(&path) {
                continue;
            }
        }

        let out_path = sanitize_path(dest_dir, &path)?;
        if etype.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out_path.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            entry.unpack(&out_path).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    Ok(count)
}

fn extract_7z(
    volumes: &[PathBuf],
    dest_dir: &Path,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<usize, String> {
    let reader = MultiVolumeReader::open(volumes).map_err(|e| format!("Failed to open 7z volumes: {}", e))?;
    let pwd = match password {
        Some(p) if !p.is_empty() => sevenz_rust::Password::from(p),
        _ => sevenz_rust::Password::empty(),
    };
    let mut count = 0usize;
    let extract_fn = |entry: &sevenz_rust::SevenZArchiveEntry, reader: &mut dyn Read, _: &PathBuf| {
        if is_cancelled() {
            return Err(sevenz_rust::Error::other("Operation cancelled by user."));
        }
        let out_path = sanitize_path(dest_dir, entry.name())
            .map_err(|e| sevenz_rust::Error::other(e))?;
        if entry.is_directory() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| sevenz_rust::Error::other(e.to_string()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| sevenz_rust::Error::other(e.to_string()))?;
            }
            let mut outfile = File::create(&out_path)
                .map_err(|e| sevenz_rust::Error::other(e.to_string()))?;
            std::io::copy(reader, &mut outfile)
                .map_err(|e| sevenz_rust::Error::other(e.to_string()))?;
            count += 1;
            if let Some(cb) = progress {
                cb(count, count, entry.name());
            }
        }
        Ok(true)
    };

    let res = if password.map(|p| !p.is_empty()).unwrap_or(false) {
        sevenz_rust::decompress_with_extract_fn_and_password(reader, dest_dir, pwd, extract_fn)
    } else {
        sevenz_rust::decompress_with_extract_fn(reader, dest_dir, extract_fn)
    };
    res.map_err(|e| {
        let msg = e.to_string();
        if msg.to_lowercase().contains("password") || msg.to_lowercase().contains("decrypt") {
            format!("PASSWORD_REQUIRED: {}", msg)
        } else {
            format!("Failed to extract 7z archive: {}", msg)
        }
    })?;
    Ok(count)
}

fn extract_rar(
    archive_path: &str,
    dest_dir: &Path,
    _selected: Option<Vec<String>>,
    password: Option<&str>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<usize, String> {
    let builder = match password {
        Some(p) if !p.is_empty() => unrar::Archive::with_password(archive_path, p),
        _ => unrar::Archive::new(archive_path),
    };
    let mut archive = builder
        .open_for_processing()
        .map_err(|e| format!("Failed to open RAR archive: {:?}", e))?;
    let mut count = 0;
    while let Some(header) = archive.read_header().map_err(|e| format!("{:?}", e))? {
        if is_cancelled() {
            return Err("Operation cancelled by user.".to_string());
        }
        let entry_name = header.entry().filename.to_string_lossy().to_string();
        let out_path = sanitize_path(dest_dir, &entry_name)?;
        if header.entry().is_directory() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            archive = header.skip().map_err(|e| format!("{:?}", e))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            archive = header.extract_to(&out_path).map_err(|e| format!("{:?}", e))?;
            count += 1;
            if let Some(cb) = progress {
                cb(count, count, &entry_name);
            }
        }
    }
    Ok(count)
}

pub fn create_archive(
    output_path: &str,
    format: &str,
    source_paths: Vec<String>,
    compression_level: u32,
) -> Result<usize, String> {
    create_archive_with_options(output_path, format, source_paths, compression_level, None, None)
}

pub fn create_archive_with_options(
    output_path: &str,
    format: &str,
    source_paths: Vec<String>,
    compression_level: u32,
    password: Option<&str>,
    split_size_mb: Option<u64>,
) -> Result<usize, String> {
    let count = match format.to_lowercase().as_str() {
        "zip" => create_zip(output_path, source_paths, compression_level, password)?,
        "tar.gz" | "tgz" => create_tar_gz(output_path, source_paths, compression_level)?,
        "tar.zst" | "tzst" => create_tar_zst(output_path, source_paths, compression_level)?,
        "7z" => create_7z(output_path, source_paths)?,
        _ => return Err(format!("Unsupported format: {}", format)),
    };

    if let Some(mb) = split_size_mb {
        if mb > 0 {
            let chunk_bytes = mb.saturating_mul(1024 * 1024);
            split_file_into_volumes(Path::new(output_path), chunk_bytes)?;
        }
    }

    Ok(count)
}

fn create_zip(
    output_path: &str,
    source_paths: Vec<String>,
    _level: u32,
    password: Option<&str>,
) -> Result<usize, String> {
    let file = File::create(output_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let mut options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o755);
    if let Some(pwd) = password {
        if !pwd.is_empty() {
            options = options.with_aes_encryption(zip::AesMode::Aes256, pwd);
        }
    }

    let mut count = 0;

    for src in source_paths {
        let src_path = Path::new(&src);
        if !src_path.exists() {
            continue;
        }

        let base_dir = src_path.parent().unwrap_or(src_path);

        if src_path.is_file() {
            let rel_name = src_path.file_name().unwrap().to_string_lossy().replace('\\', "/");
            zip.start_file(rel_name, options).map_err(|e| e.to_string())?;
            let mut f = File::open(src_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
            count += 1;
        } else {
            for entry in WalkDir::new(src_path) {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let rel = path
                    .strip_prefix(base_dir)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");

                if path.is_file() {
                    zip.start_file(rel, options).map_err(|e| e.to_string())?;
                    let mut f = File::open(path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut f, &mut zip).map_err(|e| e.to_string())?;
                    count += 1;
                } else if !rel.is_empty() {
                    zip.add_directory(rel, options).map_err(|e| e.to_string())?;
                }
            }
        }
    }

    zip.finish().map_err(|e| e.to_string())?;
    Ok(count)
}

fn create_tar_gz(output_path: &str, source_paths: Vec<String>, level: u32) -> Result<usize, String> {
    let file = File::create(output_path).map_err(|e| e.to_string())?;
    let enc = flate2::write::GzEncoder::new(file, flate2::Compression::new(level.min(9)));
    let mut tar = tar::Builder::new(enc);
    let mut count = 0;

    for src in source_paths {
        let src_path = Path::new(&src);
        if !src_path.exists() {
            continue;
        }

        if src_path.is_file() {
            let rel_name = src_path.file_name().unwrap().to_string_lossy();
            let mut f = File::open(src_path).map_err(|e| e.to_string())?;
            tar.append_file(&*rel_name, &mut f).map_err(|e| e.to_string())?;
            count += 1;
        } else {
            let base_name = src_path.file_name().unwrap().to_string_lossy();
            tar.append_dir_all(&*base_name, src_path).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    tar.finish().map_err(|e| e.to_string())?;
    Ok(count)
}

fn create_tar_zst(output_path: &str, source_paths: Vec<String>, level: u32) -> Result<usize, String> {
    let file = File::create(output_path).map_err(|e| e.to_string())?;
    let enc = zstd::Encoder::new(file, level.min(22) as i32).map_err(|e| e.to_string())?.auto_finish();
    let mut tar = tar::Builder::new(enc);
    let mut count = 0;

    for src in source_paths {
        let src_path = Path::new(&src);
        if !src_path.exists() {
            continue;
        }

        if src_path.is_file() {
            let rel_name = src_path.file_name().unwrap().to_string_lossy();
            let mut f = File::open(src_path).map_err(|e| e.to_string())?;
            tar.append_file(&*rel_name, &mut f).map_err(|e| e.to_string())?;
            count += 1;
        } else {
            let base_name = src_path.file_name().unwrap().to_string_lossy();
            tar.append_dir_all(&*base_name, src_path).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    tar.finish().map_err(|e| e.to_string())?;
    Ok(count)
}

fn create_7z(output_path: &str, source_paths: Vec<String>) -> Result<usize, String> {
    if let Some(first) = source_paths.first() {
        let p = Path::new(first);
        sevenz_rust::compress_to_path(p, output_path)
            .map_err(|e| format!("Failed to create 7z: {}", e))?;
        Ok(1)
    } else {
        Err("No source files specified".to_string())
    }
}

pub fn benchmark_compression(data_size_mb: f64) -> Vec<BenchmarkResult> {
    let size_bytes = (data_size_mb * 1024.0 * 1024.0) as usize;
    // Generate realistic repetitive sample data (HTML/JSON like text)
    let pattern = b"{\"user\":{\"id\":1024,\"name\":\"GenesisArchive Tester\",\"action\":\"compress\",\"speed\":\"blazing_fast\",\"metadata\":[\"winrar_killer\",\"zstandard_turbo\",\"open_source_freedom\"]},\n";
    let mut sample_data = Vec::with_capacity(size_bytes);
    while sample_data.len() < size_bytes {
        sample_data.extend_from_slice(pattern);
    }
    sample_data.truncate(size_bytes);

    let mut results = Vec::new();

    // 1. Zstandard (Level 3 - Default fast)
    {
        let start_c = std::time::Instant::now();
        let mut compressed = Vec::new();
        let mut encoder = zstd::Encoder::new(&mut compressed, 3).unwrap();
        encoder.write_all(&sample_data).unwrap();
        encoder.finish().unwrap();
        let compress_time = start_c.elapsed().as_millis();

        let start_d = std::time::Instant::now();
        let mut decompressed = Vec::new();
        let mut decoder = zstd::Decoder::new(Cursor::new(&compressed)).unwrap();
        decoder.read_to_end(&mut decompressed).unwrap();
        let decompress_time = start_d.elapsed().as_millis();

        let comp_s = (data_size_mb / (compress_time.max(1) as f64 / 1000.0)).round();
        let decomp_s = (data_size_mb / (decompress_time.max(1) as f64 / 1000.0)).round();
        let ratio = (compressed.len() as f64 / size_bytes as f64) * 100.0;

        results.push(BenchmarkResult {
            algorithm: "Zstandard (zstd - Level 3)".to_string(),
            data_size_mb,
            compress_time_ms: compress_time,
            decompress_time_ms: decompress_time,
            compress_speed_mb_s: comp_s,
            decompress_speed_mb_s: decomp_s,
            compressed_size_bytes: compressed.len(),
            ratio_percent: ratio,
        });
    }

    // 2. Standard Deflate / Gzip (Level 6 - WinRAR/Zip default)
    {
        let start_c = std::time::Instant::now();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
        encoder.write_all(&sample_data).unwrap();
        let compressed = encoder.finish().unwrap();
        let compress_time = start_c.elapsed().as_millis();

        let start_d = std::time::Instant::now();
        let mut decoder = flate2::read::GzDecoder::new(Cursor::new(&compressed));
        let mut decompressed = Vec::new();
        decoder.read_to_end(&mut decompressed).unwrap();
        let decompress_time = start_d.elapsed().as_millis();

        let comp_s = (data_size_mb / (compress_time.max(1) as f64 / 1000.0)).round();
        let decomp_s = (data_size_mb / (decompress_time.max(1) as f64 / 1000.0)).round();
        let ratio = (compressed.len() as f64 / size_bytes as f64) * 100.0;

        results.push(BenchmarkResult {
            algorithm: "Standard Deflate/Gzip (WinRAR style - Level 6)".to_string(),
            data_size_mb,
            compress_time_ms: compress_time,
            decompress_time_ms: decompress_time,
            compress_speed_mb_s: comp_s,
            decompress_speed_mb_s: decomp_s,
            compressed_size_bytes: compressed.len(),
            ratio_percent: ratio,
        });
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_split_zip_and_split_7z_and_batch_deduplicates() {
        let base = std::env::temp_dir().join(format!("genesis_archive_split_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let sample_file = src_dir.join("hello.txt");
        let payload = "GenesisArchive Pro multi-part test payload!\n".repeat(40);
        std::fs::write(&sample_file, &payload).unwrap();

        // 1. Create a real ZIP, split it into .zip.001, .zip.002, .zip.003
        let full_zip = base.join("bundle.zip");
        create_archive(
            full_zip.to_str().unwrap(),
            "zip",
            vec![sample_file.to_string_lossy().to_string()],
            3,
        )
        .unwrap();
        let zip_bytes = std::fs::read(&full_zip).unwrap();
        let chunk = (zip_bytes.len() / 3).max(1);
        std::fs::write(base.join("split.zip.001"), &zip_bytes[..chunk]).unwrap();
        std::fs::write(base.join("split.zip.002"), &zip_bytes[chunk..chunk * 2]).unwrap();
        std::fs::write(base.join("split.zip.003"), &zip_bytes[chunk * 2..]).unwrap();

        // Opening from part .002 must automatically resolve all 3 volumes
        let zip_entries = list_archive(base.join("split.zip.002").to_str().unwrap()).unwrap();
        assert_eq!(zip_entries.len(), 1);
        let zip_out = base.join("out_zip");
        let n_zip = extract_archive(
            base.join("split.zip.002").to_str().unwrap(),
            zip_out.to_str().unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(n_zip, 1);
        assert_eq!(std::fs::read_to_string(zip_out.join("hello.txt")).unwrap(), payload);

        // 2. Create a real 7z, split it into .7z.001, .7z.002, .7z.003
        let full_7z = base.join("bundle.7z");
        create_archive(
            full_7z.to_str().unwrap(),
            "7z",
            vec![sample_file.to_string_lossy().to_string()],
            3,
        )
        .unwrap();
        let sz_bytes = std::fs::read(&full_7z).unwrap();
        let sz_chunk = (sz_bytes.len() / 3).max(1);
        std::fs::write(base.join("split.7z.001"), &sz_bytes[..sz_chunk]).unwrap();
        std::fs::write(base.join("split.7z.002"), &sz_bytes[sz_chunk..sz_chunk * 2]).unwrap();
        std::fs::write(base.join("split.7z.003"), &sz_bytes[sz_chunk * 2..]).unwrap();

        let sz_entries = list_archive(base.join("split.7z.001").to_str().unwrap()).unwrap();
        assert_eq!(sz_entries.len(), 1);
        let sz_out = base.join("out_7z");
        let n_7z = extract_archive(
            base.join("split.7z.001").to_str().unwrap(),
            sz_out.to_str().unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(n_7z, 1);
        assert_eq!(std::fs::read_to_string(sz_out.join("hello.txt")).unwrap(), payload);

        // 3. Batch extract: passing split.zip.001 + split.zip.002 + split.7z.001 + split.7z.003
        // should deduplicate to 2 archives and extract both cleanly into subfolders!
        let batch_out = base.join("out_batch");
        let batch_res = extract_multiple_archives(
            vec![
                base.join("split.zip.001").to_string_lossy().to_string(),
                base.join("split.zip.002").to_string_lossy().to_string(),
                base.join("split.7z.001").to_string_lossy().to_string(),
                base.join("split.7z.003").to_string_lossy().to_string(),
            ],
            batch_out.to_str().unwrap(),
            true,
        )
        .unwrap();
        assert_eq!(batch_res.archives_processed, 2);
        assert_eq!(batch_res.total_files_extracted, 2);
        assert!(batch_res.errors.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn encrypted_zip_and_extract_here_roundtrip() {
        let base = std::env::temp_dir().join(format!("genesis_archive_enc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src = base.join("secret.txt");
        let secret_body = "Top secret GenesisArchive Pro AES-256 payload!";
        std::fs::write(&src, secret_body).unwrap();

        let enc_zip = base.join("locked.zip");
        create_archive_with_options(
            enc_zip.to_str().unwrap(),
            "zip",
            vec![src.to_string_lossy().to_string()],
            3,
            Some("my-strong-pass"),
            None,
        )
        .unwrap();

        // Extracting without password must fail with PASSWORD_REQUIRED
        let err = extract_here(enc_zip.to_str().unwrap(), None, None).unwrap_err();
        assert!(err.contains("PASSWORD_REQUIRED"), "Expected PASSWORD_REQUIRED, got: {}", err);

        // Extracting with correct password via extract_here must succeed into base/locked/
        let (count, out_dir) = extract_here(enc_zip.to_str().unwrap(), Some("my-strong-pass"), None).unwrap();
        assert_eq!(count, 1);
        assert_eq!(std::fs::read_to_string(Path::new(&out_dir).join("secret.txt")).unwrap(), secret_body);

        let _ = std::fs::remove_dir_all(&base);
    }
}

