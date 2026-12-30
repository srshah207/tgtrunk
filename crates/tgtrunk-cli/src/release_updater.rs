//! Verified GitHub release-bundle updater with SHA-256 checks and backup rollback.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use minisign_verify::{PublicKey, Signature};
use self_update::http::header::ACCEPT;
use sha2::{Digest, Sha256};

const HASH_CHUNK_BYTES: usize = 64 * 1024;
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
const CHECKSUMS_SIG_ASSET_NAME: &str = "SHA256SUMS.txt.minisig";
/// Release Minisign Ed25519 public key (private key and passphrase live only in GitHub Actions Secrets).
pub const RELEASE_MINISIGN_PUBLIC_KEY: &str =
    "RWTKtHUHKRDASO6pF9AyrMNW3vSMLjEX8EavpAcugZpwnA6Gg1YT4+V3";
const BACKUP_DIR_NAME: &str = ".tgtrunk-update-backup";
const BACKUP_MARKER_FILE: &str = ".tgtrunk-backup";
const STAGED_DIR_NAME: &str = ".tgtrunk-update-staged";

/// Metadata for a newer platform release bundle published on GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // Consumed by the Settings updater flow in Task 11.
pub struct AvailableRelease {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub download_url: String,
    pub checksums_url: String,
    pub checksums_sig_url: String,
    pub release_notes: String,
}

/// Returns the platform executable filename expected inside release bundles.
pub fn executable_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "tgtrunk.exe"
    }
    #[cfg(target_os = "macos")]
    {
        "tgtrunk"
    }
    #[cfg(target_os = "linux")]
    {
        "tgtrunk"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "tgtrunk"
    }
}

/// Returns non-OS shared libraries that must sit beside the executable in a static-TDLib bundle.
pub fn required_tdlib_libs() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[]
    }
    #[cfg(target_os = "macos")]
    {
        &[]
    }
    #[cfg(target_os = "linux")]
    {
        // Static TDLib still links LLVM libc++/libc++abi dynamically; release.yml bundles both with $ORIGIN RPATH.
        &["libc++.so.1", "libc++abi.so.1"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        &[]
    }
}

/// Returns the sibling `<install-dir-name>.bak` backup directory path.
pub fn backup_dir_for(install_dir: &Path) -> PathBuf {
    match (install_dir.parent(), install_dir.file_name()) {
        (Some(parent), Some(name)) => {
            let mut backup_name = name.to_os_string();
            backup_name.push(".bak");
            parent.join(backup_name)
        }
        _ => install_dir.join(BACKUP_DIR_NAME),
    }
}

/// Parses a `sha256sum` manifest and returns the lowercase hex digest matching `asset_name`.
pub fn parse_sha256_manifest(manifest: &str, asset_name: &str) -> Option<String> {
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let digest = parts.next()?;
        let rest = parts.next()?.trim_start();
        let file_name = rest.strip_prefix('*').unwrap_or(rest).trim();
        if digest.len() == 64
            && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            && file_name.eq_ignore_ascii_case(asset_name)
        {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

/// Queries GitHub Releases for a newer bundle targeting this OS/arch.
#[allow(dead_code)] // Consumed by the Settings updater flow in Task 11.
pub fn check_latest_release(
    repo_owner: &str,
    repo_name: &str,
    current_version: &str,
) -> Result<Option<AvailableRelease>> {
    let releases = self_update::backends::github::ReleaseList::configure()
        .repo_owner(repo_owner)
        .repo_name(repo_name)
        .build()
        .context("failed to configure GitHub release query")?
        .fetch()
        .context("failed to fetch GitHub releases")?;
    let target = self_update::get_target();

    let Some(release) = select_latest_newer_release(releases.into_vec(), current_version) else {
        return Ok(None);
    };

    let Some(asset) = release
        .assets()
        .iter()
        .find(|a| a.name().contains(target) && a.name().ends_with(".zip"))
        .cloned()
        .or_else(|| release.asset_for(target, Some(".zip")))
    else {
        return Ok(None);
    };
    let checksums_asset = release
        .assets()
        .iter()
        .find(|a| a.name().eq_ignore_ascii_case(CHECKSUMS_ASSET_NAME))
        .context("latest release is missing SHA256SUMS.txt; refusing unverified update")?;
    let checksums_sig_asset = release
        .assets()
        .iter()
        .find(|a| a.name().eq_ignore_ascii_case(CHECKSUMS_SIG_ASSET_NAME))
        .context("latest release is missing SHA256SUMS.txt.minisig; refusing unverified update")?;

    let version = release.version().to_owned();
    let tag = if version.starts_with('v') {
        version.clone()
    } else {
        format!("v{version}")
    };
    Ok(Some(AvailableRelease {
        version,
        tag,
        asset_name: asset.name().to_owned(),
        download_url: asset.download_url().to_owned(),
        checksums_url: checksums_asset.download_url().to_owned(),
        checksums_sig_url: checksums_sig_asset.download_url().to_owned(),
        release_notes: release.body().unwrap_or_default().to_owned(),
    }))
}

#[allow(dead_code)] // Consumed by check_latest_release (Settings updater flow in Task 11).
fn normalize_version(version: &str) -> &str {
    version.strip_prefix('v').unwrap_or(version)
}

fn is_prerelease_version(version: &str) -> bool {
    version
        .split('+')
        .next()
        .is_some_and(|base| base.contains('-'))
}

#[allow(dead_code)] // Consumed by check_latest_release (Settings updater flow in Task 11).
fn select_latest_newer_release(
    releases: Vec<self_update::update::Release>,
    current_version: &str,
) -> Option<self_update::update::Release> {
    let current = normalize_version(current_version);
    let current_is_prerelease = is_prerelease_version(current);
    let mut best: Option<self_update::update::Release> = None;
    for candidate in releases {
        let candidate_ver = normalize_version(candidate.version());
        if !current_is_prerelease && is_prerelease_version(candidate_ver) {
            continue;
        }
        let baseline = best
            .as_ref()
            .map_or(current, |selected| normalize_version(selected.version()));
        if self_update::version::bump_is_greater(baseline, candidate_ver).unwrap_or(false) {
            best = Some(candidate);
        }
    }
    best
}

/// Verifies a `SHA256SUMS.txt` manifest against a prehashed Minisign signature (`allow_legacy = false`)
/// and optionally binds the signed `trusted_comment` to `tag:<expected_tag>` (anti-downgrade).
pub fn verify_manifest_signature_for_tag(
    manifest_bytes: &[u8],
    signature_text: &str,
    public_key: &str,
    expected_tag: Option<&str>,
) -> Result<()> {
    let trimmed_key = public_key.trim();
    if trimmed_key.is_empty() {
        bail!("release Minisign public key is not configured; refusing unverified update");
    }
    let pk = if trimmed_key.contains('\n') {
        PublicKey::decode(trimmed_key)
    } else {
        PublicKey::from_base64(trimmed_key)
    }
    .context("invalid release Minisign public key")?;

    let trimmed_sig = signature_text.trim();
    if trimmed_sig.is_empty() {
        bail!("release manifest signature ({CHECKSUMS_SIG_ASSET_NAME}) is missing");
    }
    let sig = Signature::decode(trimmed_sig)
        .context("failed to decode Minisign signature for SHA256SUMS.txt")?;

    // Reject legacy unhashed `"Ed"` signatures so large manifests remain streaming-safe and strict.
    pk.verify(manifest_bytes, &sig, false)
        .context("Minisign signature verification failed for SHA256SUMS.txt")?;
    if let Some(tag) = expected_tag {
        let needle = format!("tag:{tag}");
        if !sig
            .trusted_comment()
            .split('\t')
            .any(|part| part.trim() == needle)
        {
            bail!(
                "Minisign trusted comment does not match expected release tag '{tag}' (possible replay/downgrade)"
            );
        }
    }
    Ok(())
}

/// Verifies a `SHA256SUMS.txt` manifest against a prehashed Minisign signature (`allow_legacy = false`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn verify_manifest_signature(
    manifest_bytes: &[u8],
    signature_text: &str,
    public_key: &str,
) -> Result<()> {
    verify_manifest_signature_for_tag(manifest_bytes, signature_text, public_key, None)
}

/// Streams `path` in bounded chunks and verifies its SHA-256 digest matches `expected_hex`.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("invalid expected SHA-256 checksum '{expected_hex}'");
    }

    let mut file = File::open(path).with_context(|| {
        format!(
            "failed to open '{}' for checksum verification",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK_BYTES];
    loop {
        let read = file.read(&mut buf).with_context(|| {
            format!(
                "failed to read '{}' for checksum verification",
                path.display()
            )
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let actual = hex::encode(hasher.finalize());
    if actual != expected {
        bail!(
            "SHA-256 checksum mismatch for '{}': expected {expected}, got {actual}",
            path.display()
        );
    }
    Ok(())
}

/// Downloads a release zip and its checksum manifest, verifies SHA-256, and stages the bundle.
#[allow(dead_code)] // Consumed by the Settings updater flow in Task 11.
pub fn download_and_verify_bundle(
    release: &AvailableRelease,
    install_dir: &Path,
) -> Result<PathBuf> {
    let current = normalize_version(env!("CARGO_PKG_VERSION"));
    let target_ver = normalize_version(&release.version);
    if !self_update::version::bump_is_greater(current, target_ver).unwrap_or(false) {
        bail!(
            "refusing update downgrade or replay: target '{target_ver}' is not newer than '{current}'"
        );
    }
    fs::create_dir_all(install_dir).with_context(|| {
        format!(
            "failed to prepare install directory '{}'",
            install_dir.display()
        )
    })?;
    // Keep downloads on the same filesystem as install_dir for atomic renames.
    let download_dir = tempfile::Builder::new()
        .prefix(".tgtrunk-download-")
        .tempdir_in(install_dir)
        .context("failed to create temporary download directory")?;

    let mut checksums_buf = Vec::new();
    self_update::Download::from_url(&release.checksums_url)
        .request_header(ACCEPT, "application/octet-stream")
        .download_to(&mut checksums_buf)
        .context("failed to download SHA256SUMS.txt")?;
    let mut sig_buf = Vec::new();
    self_update::Download::from_url(&release.checksums_sig_url)
        .request_header(ACCEPT, "application/octet-stream")
        .download_to(&mut sig_buf)
        .context("failed to download SHA256SUMS.txt.minisig")?;
    let sig_text =
        String::from_utf8(sig_buf).context("SHA256SUMS.txt.minisig is not valid UTF-8")?;
    verify_manifest_signature_for_tag(
        &checksums_buf,
        &sig_text,
        RELEASE_MINISIGN_PUBLIC_KEY,
        Some(&release.tag),
    )?;
    let manifest = String::from_utf8(checksums_buf).context("SHA256SUMS.txt is not valid UTF-8")?;
    let expected_hex =
        parse_sha256_manifest(&manifest, &release.asset_name).with_context(|| {
            format!(
                "asset '{}' not found in {CHECKSUMS_ASSET_NAME}",
                release.asset_name
            )
        })?;

    let asset_file_name = Path::new(&release.asset_name)
        .file_name()
        .context("release asset name must not be empty or a directory")?;
    let zip_path = download_dir.path().join(asset_file_name);
    let mut zip_file = File::create(&zip_path)
        .with_context(|| format!("failed to create '{}'", zip_path.display()))?;
    self_update::Download::from_url(&release.download_url)
        .request_header(ACCEPT, "application/octet-stream")
        .download_to(&mut zip_file)
        .with_context(|| format!("failed to download release asset '{}'", release.asset_name))?;
    drop(zip_file);

    let staged_dir = install_dir.join(STAGED_DIR_NAME);
    verify_and_extract_bundle(&zip_path, &expected_hex, &staged_dir)?;
    let daemon_exe = crate::daemon_client::daemon_executable_name();
    if !staged_dir.join(daemon_exe).is_file() {
        let _ = fs::remove_dir_all(&staged_dir);
        bail!(
            "release bundle '{}' is missing daemon executable '{daemon_exe}'",
            release.asset_name
        );
    }
    Ok(staged_dir)
}

/// Verifies a bundle zip's checksum, extracts it into `staged_dir`, validates contents, and swaps.
#[allow(dead_code)] // Consumed by tests and updater orchestration.
pub fn verify_and_swap_bundle(
    zip_path: &Path,
    expected_sha256: &str,
    install_dir: &Path,
    staged_dir: &Path,
    backup_dir: &Path,
) -> Result<()> {
    verify_and_extract_bundle(zip_path, expected_sha256, staged_dir)?;
    swap_install_dir_with_backup(install_dir, staged_dir, backup_dir)
}

/// Atomically swaps a validated staged bundle into `install_dir`, backing up replaced files.
pub fn swap_install_dir_with_backup(
    install_dir: &Path,
    staged_dir: &Path,
    backup_dir: &Path,
) -> Result<()> {
    let bundle_files = validate_and_list_bundle(staged_dir)?;
    fs::create_dir_all(install_dir).with_context(|| {
        format!(
            "failed to prepare install directory '{}'",
            install_dir.display()
        )
    })?;
    if backup_dir.exists() {
        ensure_owned_backup_dir(backup_dir)?;
        fs::remove_dir_all(backup_dir)
            .with_context(|| format!("failed to clear old backup '{}'", backup_dir.display()))?;
    }
    fs::create_dir_all(backup_dir).with_context(|| {
        format!(
            "failed to create backup directory '{}'",
            backup_dir.display()
        )
    })?;
    // Mark ownership so future swaps/cleanups never delete an unrelated sibling .bak folder.
    let marker_path = backup_dir.join(BACKUP_MARKER_FILE);
    fs::write(&marker_path, b"tgtrunk-backup\n")
        .with_context(|| format!("failed to write backup marker '{}'", marker_path.display()))?;

    if let Err(err) =
        replace_files_with_rollback(install_dir, staged_dir, backup_dir, &bundle_files)
    {
        let _ = fs::remove_dir_all(backup_dir);
        return Err(err);
    }
    let _ = fs::remove_dir_all(staged_dir);
    Ok(())
}

/// Deletes the update backup directory once the updated binary starts cleanly.
#[allow(dead_code)] // Consumed by the Settings updater flow in Task 11.
pub fn cleanup_backup_if_healthy(backup_dir: &Path) -> Result<()> {
    if !backup_dir.exists() {
        return Ok(());
    }
    ensure_owned_backup_dir(backup_dir)?;
    fs::remove_dir_all(backup_dir)
        .with_context(|| format!("failed to remove update backup '{}'", backup_dir.display()))
}

/// Restores the previous executable and `TDLib` libraries from `backup_dir` into `install_dir`.
pub fn rollback_from_backup(install_dir: &Path, backup_dir: &Path) -> Result<()> {
    if !backup_dir.is_dir() {
        bail!("no update backup found at '{}'", backup_dir.display());
    }
    if !backup_dir.join(BACKUP_MARKER_FILE).is_file() {
        bail!(
            "refusing to roll back from '{}': missing {BACKUP_MARKER_FILE} marker",
            backup_dir.display()
        );
    }
    let backup_files: Vec<OsString> = validate_and_list_bundle(backup_dir)?
        .into_iter()
        .filter(|name| name != BACKUP_MARKER_FILE)
        .collect();
    // Move active files aside so Windows NTFS allows replacing a running executable.
    let discard_dir = tempfile::Builder::new()
        .prefix(".tgtrunk-rollback-")
        .tempdir_in(install_dir)
        .context("failed to create temporary rollback directory")?;

    replace_files_with_rollback(install_dir, backup_dir, discard_dir.path(), &backup_files)?;
    let _ = fs::remove_dir_all(backup_dir);
    Ok(())
}

fn ensure_owned_backup_dir(backup_dir: &Path) -> Result<()> {
    if backup_dir.join(BACKUP_MARKER_FILE).is_file() {
        return Ok(());
    }
    let is_empty = backup_dir.is_dir()
        && fs::read_dir(backup_dir)
            .with_context(|| {
                format!(
                    "failed to inspect backup directory '{}'",
                    backup_dir.display()
                )
            })?
            .next()
            .is_none();
    if is_empty {
        return Ok(());
    }
    bail!(
        "refusing to remove '{}': missing {BACKUP_MARKER_FILE} marker",
        backup_dir.display()
    );
}

/// Rejects zip-slip paths (`..`, absolute, drive prefixes) and symlink entries before extraction.
pub fn validate_zip_no_zip_slip(zip_path: &Path) -> Result<()> {
    let file = File::open(zip_path)
        .with_context(|| format!("failed to open '{}' for zip inspection", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("failed to read zip archive '{}'", zip_path.display()))?;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .with_context(|| format!("failed reading zip entry {i}"))?;
        let name = entry
            .name()
            .with_context(|| format!("failed reading zip entry {i} name"))?
            .into_owned();
        if entry.enclosed_name().is_none() {
            bail!("refusing unsafe zip entry path '{name}'");
        }
        if entry.is_symlink() {
            bail!("refusing symlink entry '{name}' in release zip");
        }
    }
    Ok(())
}

fn verify_and_extract_bundle(
    zip_path: &Path,
    expected_sha256: &str,
    staged_dir: &Path,
) -> Result<()> {
    verify_file_sha256(zip_path, expected_sha256)?;
    validate_zip_no_zip_slip(zip_path)?;
    if staged_dir.exists() {
        fs::remove_dir_all(staged_dir)
            .with_context(|| format!("failed to clear staging dir '{}'", staged_dir.display()))?;
    }
    fs::create_dir_all(staged_dir)
        .with_context(|| format!("failed to create staging dir '{}'", staged_dir.display()))?;

    let extract_result = self_update::Extract::from_source(zip_path)
        .archive(self_update::ArchiveKind::Zip)
        .extract_into(staged_dir)
        .context("failed to extract release bundle zip")
        .and_then(|()| validate_and_list_bundle(staged_dir).map(|_| ()));
    if let Err(err) = extract_result {
        let _ = fs::remove_dir_all(staged_dir);
        return Err(err);
    }
    Ok(())
}

fn validate_and_list_bundle(dir: &Path) -> Result<Vec<OsString>> {
    let exe_name = executable_name();
    if !dir.join(exe_name).is_file() {
        bail!(
            "bundle at '{}' is missing executable '{exe_name}'",
            dir.display()
        );
    }
    for lib in required_tdlib_libs() {
        if !dir.join(lib).is_file() {
            bail!(
                "bundle at '{}' is missing required TDLib library '{lib}'",
                dir.display()
            );
        }
    }

    let mut files = Vec::new();
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to list bundle directory '{}'", dir.display()))?
    {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            let path = entry.path();
            let meta = fs::metadata(&path).with_context(|| {
                format!("bundle contains dangling symlink '{}'", path.display())
            })?;
            if meta.is_file() {
                files.push(entry.file_name());
            }
        } else if file_type.is_file() {
            files.push(entry.file_name());
        }
    }
    files.sort();
    Ok(files)
}

fn replace_files_with_rollback(
    dest_dir: &Path,
    src_dir: &Path,
    prev_dir: &Path,
    file_names: &[OsString],
) -> Result<()> {
    let mut backed_up = Vec::with_capacity(file_names.len());
    let mut installed = Vec::with_capacity(file_names.len());

    for name in file_names {
        let dest_path = dest_dir.join(name);
        let src_path = src_dir.join(name);
        let prev_path = prev_dir.join(name);

        if dest_path.exists() {
            if let Err(err) = fs::rename(&dest_path, &prev_path) {
                rollback_moves(dest_dir, src_dir, prev_dir, &installed, &backed_up);
                return Err(err).with_context(|| {
                    format!(
                        "failed to back up '{}' to '{}'",
                        dest_path.display(),
                        prev_path.display()
                    )
                });
            }
            backed_up.push(name.clone());
        }

        if let Err(err) = fs::rename(&src_path, &dest_path) {
            rollback_moves(dest_dir, src_dir, prev_dir, &installed, &backed_up);
            return Err(err).with_context(|| {
                format!(
                    "failed to move '{}' to '{}'",
                    src_path.display(),
                    dest_path.display()
                )
            });
        }
        installed.push(name.clone());
    }
    Ok(())
}

fn rollback_moves(
    dest_dir: &Path,
    src_dir: &Path,
    prev_dir: &Path,
    installed: &[OsString],
    backed_up: &[OsString],
) {
    for name in installed.iter().rev() {
        let _ = fs::rename(dest_dir.join(name), src_dir.join(name));
    }
    for name in backed_up.iter().rev() {
        let _ = fs::rename(prev_dir.join(name), dest_dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Write;

    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;

    use super::*;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(bytes).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn seed_install(install_dir: &Path, exe_bytes: &[u8], lib_bytes: &[u8]) {
        fs::write(install_dir.join(executable_name()), exe_bytes).expect("write exe");
        for lib in required_tdlib_libs() {
            fs::write(install_dir.join(lib), lib_bytes).expect("write tdlib lib");
        }
    }

    #[test]
    fn parse_sha256_manifest_matches_asset_case_insensitively() {
        let hash = "ABCDEF0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789";
        let manifest = format!(
            "# release checksums\n\
             0000000000000000000000000000000000000000000000000000000000000000  other.zip\n\
             {hash}  tgtrunk-0.2.0-x86_64-pc-windows-msvc.zip\n"
        );
        assert_eq!(
            parse_sha256_manifest(&manifest, "TGTRUNK-0.2.0-X86_64-PC-WINDOWS-MSVC.ZIP"),
            Some(hash.to_ascii_lowercase())
        );

        let binary_mode = format!("{hash} *tgtrunk-0.2.0-linux.zip\n");
        assert_eq!(
            parse_sha256_manifest(&binary_mode, "tgtrunk-0.2.0-linux.zip"),
            Some(hash.to_ascii_lowercase())
        );

        assert_eq!(parse_sha256_manifest(&manifest, "missing.zip"), None);
        assert_eq!(
            parse_sha256_manifest("not-a-hash  tgtrunk.zip\n", "tgtrunk.zip"),
            None
        );

        let crlf_manifest = format!(
            "{hash}  tgtrunk-0.1.0-alpha.2-x86_64-unknown-linux-gnu.zip\r\n\
             {hash}  tgtrunk-0.1.0-alpha.2-x86_64-pc-windows-msvc.zip\r\n"
        );
        assert_eq!(
            parse_sha256_manifest(
                &crlf_manifest,
                "tgtrunk-0.1.0-alpha.2-x86_64-pc-windows-msvc.zip"
            ),
            Some(hash.to_ascii_lowercase())
        );
    }

    #[test]
    fn verify_and_swap_bundle_rejects_bad_checksum_without_touching_install() {
        let root = tempfile::tempdir().expect("tempdir");
        let install_dir = root.path().join("install");
        let staged_dir = root.path().join("staged");
        let backup_dir = root.path().join("backup");
        fs::create_dir_all(&install_dir).expect("create install dir");

        seed_install(&install_dir, b"old-exe", b"old-tdlib");
        let zip_path = root.path().join("bundle.zip");
        let mut entries: Vec<(&str, &[u8])> = vec![(executable_name(), b"new-exe")];
        for lib in required_tdlib_libs() {
            entries.push((lib, b"new-tdlib"));
        }
        write_zip(&zip_path, &entries);

        let wrong_hash = "0".repeat(64);
        let err = verify_and_swap_bundle(
            &zip_path,
            &wrong_hash,
            &install_dir,
            &staged_dir,
            &backup_dir,
        )
        .expect_err("bad checksum must fail");
        assert!(err.to_string().to_ascii_lowercase().contains("checksum"));

        assert_eq!(
            fs::read(install_dir.join(executable_name())).expect("read exe"),
            b"old-exe"
        );
        for lib in required_tdlib_libs() {
            assert_eq!(
                fs::read(install_dir.join(lib)).expect("read tdlib lib"),
                b"old-tdlib"
            );
        }
        assert!(
            !backup_dir.exists(),
            "backup must not be created on rejection"
        );
    }

    #[test]
    fn verify_and_swap_bundle_rejects_missing_tdlib_lib_and_swaps_valid_bundle_with_backup_and_rollback()
     {
        let root = tempfile::tempdir().expect("tempdir");
        let install_dir = root.path().join("install");
        let staged_dir = root.path().join("staged");
        let backup_dir = root.path().join("backup");
        fs::create_dir_all(&install_dir).expect("create install dir");
        seed_install(&install_dir, b"old-exe", b"old-tdlib");

        // Incomplete bundle missing required TDLib shared library must fail without touching install.
        if !required_tdlib_libs().is_empty() {
            let incomplete_zip = root.path().join("incomplete.zip");
            write_zip(&incomplete_zip, &[(executable_name(), b"new-exe")]);
            let incomplete_hash = sha256_hex(&fs::read(&incomplete_zip).expect("read zip"));
            let err = verify_and_swap_bundle(
                &incomplete_zip,
                &incomplete_hash,
                &install_dir,
                &staged_dir,
                &backup_dir,
            )
            .expect_err("missing tdlib library must fail");
            assert!(err.to_string().contains(required_tdlib_libs()[0]));
            assert_eq!(
                fs::read(install_dir.join(executable_name())).expect("read exe"),
                b"old-exe"
            );
            for lib in required_tdlib_libs() {
                assert_eq!(
                    fs::read(install_dir.join(lib)).expect("read lib"),
                    b"old-tdlib"
                );
            }
            assert!(!backup_dir.exists());
        }

        // Valid bundle swaps atomically and retains backup for rollback.
        let valid_zip = root.path().join("valid.zip");
        let mut entries: Vec<(&str, &[u8])> = vec![(executable_name(), b"new-exe")];
        for lib in required_tdlib_libs() {
            entries.push((lib, b"new-tdlib"));
        }
        write_zip(&valid_zip, &entries);
        let valid_hash = sha256_hex(&fs::read(&valid_zip).expect("read zip"));

        verify_and_swap_bundle(
            &valid_zip,
            &valid_hash,
            &install_dir,
            &staged_dir,
            &backup_dir,
        )
        .expect("valid bundle swap must succeed");

        assert_eq!(
            fs::read(install_dir.join(executable_name())).expect("read new exe"),
            b"new-exe"
        );
        for lib in required_tdlib_libs() {
            assert_eq!(
                fs::read(install_dir.join(lib)).expect("read new lib"),
                b"new-tdlib"
            );
        }
        assert!(backup_dir.is_dir(), "backup dir must exist after swap");

        // Rollback restores original executable and TDLib libraries.
        rollback_from_backup(&install_dir, &backup_dir).expect("rollback must succeed");
        assert_eq!(
            fs::read(install_dir.join(executable_name())).expect("read restored exe"),
            b"old-exe"
        );
        for lib in required_tdlib_libs() {
            assert_eq!(
                fs::read(install_dir.join(lib)).expect("read restored lib"),
                b"old-tdlib"
            );
        }

        // Re-swap and verify cleanup_backup_if_healthy deletes backup dir.
        verify_and_swap_bundle(
            &valid_zip,
            &valid_hash,
            &install_dir,
            &staged_dir,
            &backup_dir,
        )
        .expect("second valid swap must succeed");
        assert!(backup_dir.exists());
        cleanup_backup_if_healthy(&backup_dir).expect("cleanup must succeed");
        assert!(!backup_dir.exists());
    }

    #[test]
    fn backup_dir_for_returns_sibling_bak_and_falls_back_when_no_file_name() {
        let nested = Path::new("apps").join("tgtrunk");
        assert_eq!(
            backup_dir_for(&nested),
            Path::new("apps").join("tgtrunk.bak")
        );
        assert_eq!(
            backup_dir_for(Path::new("tgtrunk")),
            PathBuf::from("tgtrunk.bak")
        );
        assert_eq!(
            backup_dir_for(Path::new(".")),
            Path::new(".").join(BACKUP_DIR_NAME)
        );
        #[cfg(unix)]
        assert_eq!(
            backup_dir_for(Path::new("/")),
            Path::new("/").join(BACKUP_DIR_NAME)
        );
        #[cfg(windows)]
        assert_eq!(
            backup_dir_for(Path::new(r"C:\")),
            Path::new(r"C:\").join(BACKUP_DIR_NAME)
        );
    }

    fn make_release(version: &str) -> self_update::update::Release {
        self_update::update::Release::builder()
            .version(version)
            .name(format!("v{version}"))
            .build()
            .expect("build release")
    }

    #[test]
    fn select_latest_newer_release_picks_highest_non_prerelease_semver() {
        let releases = vec![
            make_release("0.3.0-alpha.1"),
            make_release("0.2.0"),
            make_release("0.4.0"),
        ];
        let picked = select_latest_newer_release(releases, "0.1.0").expect("should pick v0.4.0");
        assert_eq!(picked.version(), "0.4.0");

        let with_v_prefix = vec![
            make_release("0.4.0"),
            make_release("0.2.0"),
            make_release("0.5.0-rc.1"),
        ];
        let picked_v =
            select_latest_newer_release(with_v_prefix, "v0.1.0").expect("should pick v0.4.0");
        assert_eq!(picked_v.version(), "0.4.0");

        let none_newer = vec![
            make_release("0.1.0"),
            make_release("0.0.9"),
            make_release("0.2.0-beta.1"),
        ];
        assert!(select_latest_newer_release(none_newer, "0.1.0").is_none());

        let with_build_metadata = vec![make_release("0.2.0+build-1")];
        let picked_meta = select_latest_newer_release(with_build_metadata, "0.1.0")
            .expect("build metadata with hyphen is not a prerelease");
        assert_eq!(picked_meta.version(), "0.2.0+build-1");
    }

    #[test]
    fn select_latest_newer_release_allows_monotonic_prerelease_upgrades_for_alpha_users() {
        let upgrade = vec![make_release("0.1.0-alpha.2")];
        let picked = select_latest_newer_release(upgrade, "0.1.0-alpha.1")
            .expect("alpha.1 must upgrade to alpha.2");
        assert_eq!(picked.version(), "0.1.0-alpha.2");

        let downgrade = vec![make_release("0.1.0-alpha.1")];
        assert!(select_latest_newer_release(downgrade, "0.1.0-alpha.2").is_none());

        let equal = vec![make_release("0.1.0-alpha.2")];
        assert!(select_latest_newer_release(equal, "0.1.0-alpha.2").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn swap_and_rollback_preserve_symlinked_tdlib_lib_and_reject_dangling_symlink() {
        use std::os::unix::fs::symlink;

        let libs = required_tdlib_libs();
        if libs.is_empty() {
            return;
        }
        let lib_name = libs[0];
        let versioned_name = format!("{lib_name}.1.8.0");

        let root = tempfile::tempdir().expect("tempdir");
        let install_dir = root.path().join("install");
        let staged_dir = root.path().join("staged");
        let backup_dir = backup_dir_for(&install_dir);
        fs::create_dir_all(&install_dir).expect("create install dir");
        fs::create_dir_all(&staged_dir).expect("create staged dir");
        seed_install(&install_dir, b"old-exe", b"old-tdlib");

        fs::write(staged_dir.join(executable_name()), b"new-exe").expect("write staged exe");
        fs::write(staged_dir.join(&versioned_name), b"new-tdlib").expect("write versioned lib");
        symlink(&versioned_name, staged_dir.join(lib_name)).expect("symlink tdlib lib");
        for extra in &libs[1..] {
            fs::write(staged_dir.join(extra), b"new-tdlib").expect("write extra required lib");
        }

        swap_install_dir_with_backup(&install_dir, &staged_dir, &backup_dir)
            .expect("swap with symlinked tdlib lib must succeed");
        assert_eq!(
            fs::read(install_dir.join(lib_name)).expect("read symlinked lib after swap"),
            b"new-tdlib"
        );
        assert!(
            backup_dir.is_dir(),
            "sibling .bak dir must exist after swap"
        );

        rollback_from_backup(&install_dir, &backup_dir).expect("rollback must succeed");
        assert_eq!(
            fs::read(install_dir.join(lib_name)).expect("read lib after rollback"),
            b"old-tdlib"
        );

        fs::create_dir_all(&staged_dir).expect("recreate staged dir");
        fs::write(staged_dir.join(executable_name()), b"new-exe").expect("write staged exe");
        for lib in libs {
            fs::write(staged_dir.join(lib), b"new-tdlib").expect("write staged lib");
        }
        symlink("missing.so", staged_dir.join("extra.so")).expect("create dangling symlink");
        let err = swap_install_dir_with_backup(&install_dir, &staged_dir, &backup_dir)
            .expect_err("dangling symlink must be rejected");
        assert!(
            err.to_string().contains("dangling symlink"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn backup_marker_protects_unowned_backup_dir_from_swap_cleanup_and_rollback() {
        let root = tempfile::tempdir().expect("tempdir");
        let install_dir = root.path().join("install");
        let staged_dir = root.path().join("staged");
        let backup_dir = backup_dir_for(&install_dir);
        fs::create_dir_all(&install_dir).expect("create install dir");
        fs::create_dir_all(&staged_dir).expect("create staged dir");
        fs::create_dir_all(&backup_dir).expect("create unowned backup dir");

        seed_install(&install_dir, b"old-exe", b"old-tdlib");
        seed_install(&staged_dir, b"new-exe", b"new-tdlib");
        let user_file = backup_dir.join("user-file.txt");
        fs::write(&user_file, b"keep me").expect("write unrelated user file");

        let swap_err = swap_install_dir_with_backup(&install_dir, &staged_dir, &backup_dir)
            .expect_err("swap must refuse to remove unowned backup dir");
        assert!(
            swap_err.to_string().contains(".tgtrunk-backup"),
            "unexpected swap error: {swap_err}"
        );
        assert_eq!(
            fs::read(&user_file).expect("user file preserved"),
            b"keep me"
        );
        assert_eq!(
            fs::read(install_dir.join(executable_name())).expect("install exe untouched"),
            b"old-exe"
        );
        assert!(staged_dir.exists(), "staged dir untouched on refusal");

        let cleanup_err = cleanup_backup_if_healthy(&backup_dir)
            .expect_err("cleanup must refuse to remove unowned backup dir");
        assert!(
            cleanup_err.to_string().contains(".tgtrunk-backup"),
            "unexpected cleanup error: {cleanup_err}"
        );
        assert_eq!(
            fs::read(&user_file).expect("user file preserved"),
            b"keep me"
        );

        let rollback_err = rollback_from_backup(&install_dir, &backup_dir)
            .expect_err("rollback must refuse unowned backup dir");
        assert!(
            rollback_err.to_string().contains(".tgtrunk-backup"),
            "unexpected rollback error: {rollback_err}"
        );
        assert_eq!(
            fs::read(&user_file).expect("user file preserved"),
            b"keep me"
        );

        // An empty sibling dir without the marker is safe to replace and gets marked.
        fs::remove_file(&user_file).expect("remove user file");
        swap_install_dir_with_backup(&install_dir, &staged_dir, &backup_dir)
            .expect("swap into empty backup dir must succeed");
        assert!(
            backup_dir.join(".tgtrunk-backup").is_file(),
            "swap must write .tgtrunk-backup marker"
        );

        rollback_from_backup(&install_dir, &backup_dir).expect("rollback with marker must succeed");
        assert!(
            !install_dir.join(".tgtrunk-backup").exists(),
            "rollback must not copy .tgtrunk-backup marker into install_dir"
        );
        assert!(!backup_dir.exists());
    }

    // Official test vectors published in `minisign-verify` 0.3.2 (`src/lib.rs`).
    const TEST_ED25519_PK: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const TEST_ED25519_PREHASHED_SIG: &str = "untrusted comment: signature from minisign secret key\n\
        RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
        trusted comment: timestamp:1556193335\tfile:test\n\
        y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
    const TEST_ED25519_LEGACY_SIG: &str = "untrusted comment: signature from minisign secret key\n\
        RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=\n\
        trusted comment: timestamp:1555779966\tfile:test\n\
        QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";

    #[test]
    fn verify_manifest_signature_accepts_valid_prehashed_ed25519_signature() {
        verify_manifest_signature(b"test", TEST_ED25519_PREHASHED_SIG, TEST_ED25519_PK)
            .expect("valid prehashed signature must pass");
    }

    #[test]
    fn verify_manifest_signature_rejects_tampered_manifest_and_empty_key_and_missing_sig() {
        let tampered =
            verify_manifest_signature(b"tampered", TEST_ED25519_PREHASHED_SIG, TEST_ED25519_PK)
                .expect_err("tampered manifest must fail");
        assert!(
            tampered
                .to_string()
                .to_ascii_lowercase()
                .contains("signature")
        );

        let missing_sig = verify_manifest_signature(b"test", "", TEST_ED25519_PK)
            .expect_err("missing signature must fail");
        assert!(
            missing_sig
                .to_string()
                .to_ascii_lowercase()
                .contains("signature")
        );

        let unconfigured_key = verify_manifest_signature(b"test", TEST_ED25519_PREHASHED_SIG, "")
            .expect_err("empty public key must fail closed");
        assert!(
            unconfigured_key
                .to_string()
                .to_ascii_lowercase()
                .contains("public key")
        );
    }

    #[test]
    fn verify_manifest_signature_rejects_legacy_unhashed_ed_signature() {
        let err = verify_manifest_signature(b"test", TEST_ED25519_LEGACY_SIG, TEST_ED25519_PK)
            .expect_err("legacy unhashed Ed signature must be rejected");
        let msg = err.to_string().to_ascii_lowercase();
        assert!(
            msg.contains("legacy") || msg.contains("algorithm") || msg.contains("signature"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn verify_manifest_signature_for_tag_rejects_mismatched_trusted_comment() {
        let err = verify_manifest_signature_for_tag(
            b"test",
            TEST_ED25519_PREHASHED_SIG,
            TEST_ED25519_PK,
            Some("v9.9.9"),
        )
        .expect_err("wrong tag in trusted comment must fail closed");
        assert!(err.to_string().contains("trusted comment"));
    }

    #[test]
    fn validate_zip_no_zip_slip_rejects_parent_traversal() {
        let root = tempfile::tempdir().expect("tempdir");
        let bad_zip = root.path().join("slip.zip");
        write_zip(&bad_zip, &[("../evil.exe", b"nope")]);
        let err = validate_zip_no_zip_slip(&bad_zip).expect_err("zip-slip must be rejected");
        assert!(err.to_string().contains("unsafe zip entry"));
    }
}
