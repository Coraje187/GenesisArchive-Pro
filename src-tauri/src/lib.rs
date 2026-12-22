pub mod archive;

pub use archive::{ArchiveEntry, BatchExtractResult, BenchmarkResult, FilePreview, ProgressPayload, SecurityReport};
use tauri::Emitter;

#[tauri::command]
fn cancel_operation() {
    archive::request_cancel();
}

#[tauri::command]
fn list_archive(archive_path: String, password: Option<String>) -> Result<Vec<ArchiveEntry>, String> {
    archive::list_archive_with_password(&archive_path, password.as_deref())
}

#[tauri::command]
fn get_security_report(archive_path: String) -> Result<SecurityReport, String> {
    archive::analyze_security(&archive_path)
}

#[tauri::command]
fn get_file_preview(archive_path: String, file_inside: String, max_bytes: Option<usize>) -> Result<FilePreview, String> {
    let limit = max_bytes.unwrap_or(256 * 1024);
    archive::get_file_preview(&archive_path, &file_inside, limit)
}

#[tauri::command]
async fn extract_archive(
    app: tauri::AppHandle,
    archive_path: String,
    destination: String,
    selected_files: Option<Vec<String>>,
    password: Option<String>,
) -> Result<usize, String> {
    archive::reset_cancel();
    tauri::async_runtime::spawn_blocking(move || {
        let cb = |current: usize, total: usize, file: &str| {
            let pct = if total > 0 { ((current * 100) / total).min(100) as u8 } else { 0 };
            let _ = app.emit(
                "archive-progress",
                ProgressPayload {
                    operation: "Extracting".to_string(),
                    current,
                    total,
                    current_file: file.to_string(),
                    percent: pct,
                },
            );
        };
        archive::extract_archive_with_options(
            &archive_path,
            &destination,
            selected_files,
            password.as_deref(),
            Some(&cb),
        )
    })
    .await
    .map_err(|e| format!("Extraction task failed: {}", e))?
}

#[tauri::command]
async fn extract_here(
    app: tauri::AppHandle,
    archive_path: String,
    password: Option<String>,
) -> Result<(usize, String), String> {
    archive::reset_cancel();
    tauri::async_runtime::spawn_blocking(move || {
        let cb = |current: usize, total: usize, file: &str| {
            let pct = if total > 0 { ((current * 100) / total).min(100) as u8 } else { 0 };
            let _ = app.emit(
                "archive-progress",
                ProgressPayload {
                    operation: "Extracting Here".to_string(),
                    current,
                    total,
                    current_file: file.to_string(),
                    percent: pct,
                },
            );
        };
        archive::extract_here(&archive_path, password.as_deref(), Some(&cb))
    })
    .await
    .map_err(|e| format!("Extract Here task failed: {}", e))?
}

#[tauri::command]
async fn extract_multiple_archives(
    app: tauri::AppHandle,
    archive_paths: Vec<String>,
    destination: String,
    create_subfolders: Option<bool>,
    password: Option<String>,
) -> Result<BatchExtractResult, String> {
    archive::reset_cancel();
    tauri::async_runtime::spawn_blocking(move || {
        let cb = |current: usize, total: usize, file: &str| {
            let pct = if total > 0 { ((current * 100) / total).min(100) as u8 } else { 0 };
            let _ = app.emit(
                "archive-progress",
                ProgressPayload {
                    operation: "Batch Extracting".to_string(),
                    current,
                    total,
                    current_file: file.to_string(),
                    percent: pct,
                },
            );
        };
        archive::extract_multiple_archives_with_options(
            archive_paths,
            &destination,
            create_subfolders.unwrap_or(true),
            password.as_deref(),
            Some(&cb),
        )
    })
    .await
    .map_err(|e| format!("Batch extraction task failed: {}", e))?
}

#[tauri::command]
async fn create_archive(
    app: tauri::AppHandle,
    output_path: String,
    format: String,
    source_paths: Vec<String>,
    compression_level: Option<u32>,
    password: Option<String>,
    split_size_mb: Option<u64>,
) -> Result<usize, String> {
    archive::reset_cancel();
    let _ = app.emit(
        "archive-progress",
        ProgressPayload {
            operation: "Creating Archive".to_string(),
            current: 0,
            total: source_paths.len().max(1),
            current_file: output_path.clone(),
            percent: 15,
        },
    );
    let res = tauri::async_runtime::spawn_blocking(move || {
        archive::create_archive_with_options(
            &output_path,
            &format,
            source_paths,
            compression_level.unwrap_or(3),
            password.as_deref(),
            split_size_mb,
        )
    })
    .await
    .map_err(|e| format!("Create archive task failed: {}", e))?;
    let _ = app.emit(
        "archive-progress",
        ProgressPayload {
            operation: "Creating Archive".to_string(),
            current: 1,
            total: 1,
            current_file: "Done".to_string(),
            percent: 100,
        },
    );
    res
}

#[tauri::command]
fn pick_archive_file() -> Option<String> {
    let file = rfd::FileDialog::new()
        .add_filter(
            "All Supported Archives (*.rar, *.zip, *.7z, *.001, *.z01, *.tar...)",
            &[
                "rar", "zip", "7z", "tar", "gz", "tgz", "zst", "tzst",
                "001", "002", "003", "z01", "z02",
                "RAR", "ZIP", "7Z", "TAR", "GZ", "TGZ", "ZST", "TZST",
                "Z01", "Z02",
            ],
        )
        .add_filter("Split / Multi-Part Archives (*.001, *.z01)", &["001", "002", "003", "z01", "z02"])
        .add_filter("WinRAR Archives (*.rar)", &["rar", "RAR"])
        .add_filter("ZIP Archives (*.zip)", &["zip", "ZIP"])
        .add_filter("7-Zip Archives (*.7z)", &["7z", "7Z"])
        .add_filter("Tar Archives (*.tar, *.tar.gz, *.tar.zst)", &["tar", "gz", "tgz", "zst", "tzst"])
        .add_filter("All Files (*.*)", &["*"])
        .pick_file();

    file.map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn pick_multiple_archive_files() -> Vec<String> {
    let files = rfd::FileDialog::new()
        .add_filter(
            "All Supported Archives (*.rar, *.zip, *.7z, *.001, *.z01, *.tar...)",
            &[
                "rar", "zip", "7z", "tar", "gz", "tgz", "zst", "tzst",
                "001", "002", "003", "z01", "z02",
                "RAR", "ZIP", "7Z", "TAR", "GZ", "TGZ", "ZST", "TZST",
                "Z01", "Z02",
            ],
        )
        .add_filter("All Files (*.*)", &["*"])
        .pick_files();

    match files {
        Some(paths) => paths.into_iter().map(|p| p.to_string_lossy().to_string()).collect(),
        None => Vec::new(),
    }
}

#[tauri::command]
fn pick_source_files() -> Vec<String> {
    let files = rfd::FileDialog::new().pick_files();
    match files {
        Some(paths) => paths.into_iter().map(|p| p.to_string_lossy().to_string()).collect(),
        None => Vec::new(),
    }
}

#[tauri::command]
fn pick_source_folder() -> Option<String> {
    rfd::FileDialog::new().pick_folder().map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn pick_destination_folder() -> Option<String> {
    rfd::FileDialog::new().pick_folder().map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn pick_save_archive(default_name: String, format: String) -> Option<String> {
    let ext = match format.to_lowercase().as_str() {
        "zip" => "zip",
        "tar.gz" => "tar.gz",
        "tar.zst" => "tar.zst",
        "7z" => "7z",
        _ => "zip",
    };

    let mut dialog = rfd::FileDialog::new()
        .set_file_name(&format!("{}.{}", default_name, ext));

    if ext == "zip" {
        dialog = dialog.add_filter("ZIP Archive (*.zip)", &["zip"]);
    } else if ext == "tar.gz" {
        dialog = dialog.add_filter("Gzipped Tar (*.tar.gz)", &["tar.gz", "tgz"]);
    } else if ext == "tar.zst" {
        dialog = dialog.add_filter("Zstandard Tar (*.tar.zst)", &["tar.zst", "tzst"]);
    } else if ext == "7z" {
        dialog = dialog.add_filter("7-Zip Archive (*.7z)", &["7z"]);
    }

    dialog.save_file().map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn run_benchmark(data_size_mb: Option<f64>) -> Vec<BenchmarkResult> {
    archive::benchmark_compression(data_size_mb.unwrap_or(20.0))
}

#[tauri::command]
fn get_initial_archive_path() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let candidate = &args[1];
        let p = std::path::Path::new(candidate);
        if p.exists() && p.is_file() {
            return Some(candidate.clone());
        }
    }
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            cancel_operation,
            list_archive,
            get_security_report,
            get_file_preview,
            extract_archive,
            extract_here,
            extract_multiple_archives,
            create_archive,
            pick_archive_file,
            pick_multiple_archive_files,
            pick_source_files,
            pick_source_folder,
            pick_destination_folder,
            pick_save_archive,
            run_benchmark,
            get_initial_archive_path,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
