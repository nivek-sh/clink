//! Looks for new releases on GitHub and installs them with the release's own setup program.
//!
//! Downloads are checked before anything runs: the SHA-256 of the setup program must match
//! `SHA256SUMS.txt`, and official builds also require that file's minisign signature to verify
//! against the release key embedded at build time (`keys/minisign.pub`).

use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};

use super::state::{DaemonState, UpdateInfo, UpdateProgress};
use crate::app::{APP_ID, REPOSITORY, VERSION};
use crate::config::ConfigStore;
use crate::platform::windows::{spawn_detached_with_args, to_wide};

/// Overrides the "latest release" API URL, for testing against a local server.
pub const RELEASES_API_ENV: &str = "CLINK_RELEASES_API";
/// Overrides the base URL release assets are downloaded from (`<base>/<tag>/<asset>`).
pub const RELEASES_DOWNLOAD_ENV: &str = "CLINK_RELEASES_DOWNLOAD";

/// minisign public key of official releases, embedded by `build.rs` from `keys/minisign.pub`.
const RELEASE_PUBLIC_KEY: Option<&str> = option_env!("CLINK_RELEASE_PUBLIC_KEY");

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(3600);
const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";

/// Name of the setup program in release `tag`.
pub fn setup_asset(tag: &str) -> String {
    format!("{APP_ID}-{tag}-setup.exe")
}

/// Check for updates now and then, while the user allows it.
pub fn spawn_checker(config: ConfigStore, state: Arc<DaemonState>) {
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        // By now the setup program of an earlier update has finished.
        tokio::task::spawn_blocking(remove_downloaded_updates);
        loop {
            let wait = if config.current().check_for_updates {
                let state = Arc::clone(&state);
                match tokio::task::spawn_blocking(move || check_now(&state)).await {
                    Ok(Ok(())) => CHECK_INTERVAL,
                    _ => RETRY_INTERVAL,
                }
            } else {
                RETRY_INTERVAL
            };
            tokio::time::sleep(wait).await;
        }
    });
}

/// Ask GitHub for the newest release and record it in `state` if it is newer than this build.
pub fn check_now(state: &DaemonState) -> io::Result<()> {
    let api = std::env::var(RELEASES_API_ENV)
        .unwrap_or_else(|_| format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"));
    let body = http_get(&api)?;
    let release: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let tag = release["tag_name"]
        .as_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "release without tag_name"))?;
    let newer = is_newer(tag, VERSION);
    state.set_update(newer.then(|| {
        UpdateInfo {
            tag: tag.to_string(),
            notes_url: release["html_url"]
                .as_str()
                .map_or_else(crate::app::repository_url, str::to_string),
        }
    }));
    Ok(())
}

/// Check now on behalf of the user, reporting progress in `state`.
pub fn check_in_background(state: Arc<DaemonState>) {
    std::thread::spawn(move || {
        state.set_update_progress(UpdateProgress::Checking);
        state.set_update_progress(match check_now(&state) {
            Ok(()) if state.update().is_none() => UpdateProgress::UpToDate,
            Ok(()) => UpdateProgress::Idle,
            Err(err) => UpdateProgress::Failed(format!("Could not check for updates: {err}")),
        });
    });
}

/// Download, verify and start the setup program of the available update. The setup program
/// closes this daemon (keeping open questions) and starts the new version.
pub fn install_in_background(state: Arc<DaemonState>) {
    let Some(update) = state.update() else {
        return;
    };
    std::thread::spawn(move || {
        state.set_update_progress(UpdateProgress::Downloading);
        if let Err(err) = download_and_run(&update.tag) {
            state.set_update_progress(UpdateProgress::Failed(format!(
                "The update to {} failed: {err}",
                update.tag
            )));
        }
    });
}

fn download_and_run(tag: &str) -> io::Result<()> {
    let base = std::env::var(RELEASES_DOWNLOAD_ENV)
        .unwrap_or_else(|_| format!("https://github.com/{REPOSITORY}/releases/download"));
    let url = |asset: &str| format!("{base}/{tag}/{asset}");

    let checksums = http_get(&url(CHECKSUMS_ASSET))?;
    if let Some(key) = RELEASE_PUBLIC_KEY {
        let signature = http_get(&url(&format!("{CHECKSUMS_ASSET}.minisig")))
            .map_err(|err| io::Error::other(format!("the release is not signed ({err})")))?;
        verify_signature(key, &checksums, &signature)?;
    }
    let asset = setup_asset(tag);
    let expected = expected_hash(&String::from_utf8_lossy(&checksums), &asset)
        .ok_or_else(|| io::Error::other(format!("{CHECKSUMS_ASSET} does not list {asset}")))?;
    let setup = http_get(&url(&asset))?;
    if sha256_hex(&setup) != expected {
        return Err(io::Error::other(format!(
            "{asset} does not match its checksum"
        )));
    }

    let dir = std::env::temp_dir().join(format!("{}{tag}", update_dir_prefix()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&asset);
    std::fs::write(&path, &setup)?;
    run_setup(&path)
}

fn update_dir_prefix() -> String {
    format!("{APP_ID}-update-")
}

/// Delete setup programs downloaded by earlier updates.
fn remove_downloaded_updates() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(&update_dir_prefix())
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn run_setup(path: &Path) -> io::Result<()> {
    // Silent, keeping the current choices (such as Start with Windows).
    spawn_detached_with_args(path, &["/S", "/UPDATE"])
}

/// Verify the minisign `signature` of `data` with the base64 public key `key`.
pub fn verify_signature(key: &str, data: &[u8], signature: &[u8]) -> io::Result<()> {
    let invalid = |what: &str, err: minisign_verify::Error| {
        io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {err}"))
    };
    let key = minisign_verify::PublicKey::from_base64(key.trim())
        .map_err(|err| invalid("invalid release key", err))?;
    let signature = minisign_verify::Signature::decode(&String::from_utf8_lossy(signature))
        .map_err(|err| invalid("invalid signature", err))?;
    key.verify(data, &signature, false)
        .map_err(|err| invalid("the signature of the checksums does not verify", err))
}

/// The SHA-256 that a `sha256sum`-style `checksums` file lists for `asset`.
pub fn expected_hash(checksums: &str, asset: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == asset).then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether release `tag` (e.g. `v1.2.0`) is newer than `current` (e.g. `1.1.3`). Prereleases
/// and unparsable tags never are.
pub fn is_newer(tag: &str, current: &str) -> bool {
    fn parse(version: &str) -> Option<(u64, u64, u64)> {
        let version = version.trim().trim_start_matches('v');
        if version.contains(['-', '+']) {
            return None;
        }
        let mut parts = version.split('.').map(|part| part.parse::<u64>().ok());
        let parsed = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(parsed)
    }
    match (parse(tag), parse(current)) {
        (Some(tag), Some(current)) => tag > current,
        _ => false,
    }
}

/// Fetch `url` (http or https) and return the body of a 200 response.
pub fn http_get(url: &str) -> io::Result<Vec<u8>> {
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported URL",
        ));
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host,
            port.parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid port"))?,
        ),
        None => (authority, if secure { 443 } else { 80 }),
    };

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
    let check = |handle: *mut core::ffi::c_void| {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(handle))
        }
    };
    let ok = |result: i32| {
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };

    unsafe {
        let agent = to_wide(&format!("{APP_ID}/{VERSION}"));
        let session = check(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        ok(WinHttpSetTimeouts(
            session.0, 15_000, 15_000, 30_000, 60_000,
        ))?;
        let connection = check(WinHttpConnect(session.0, to_wide(host).as_ptr(), port, 0))?;
        let request = check(WinHttpOpenRequest(
            connection.0,
            to_wide("GET").as_ptr(),
            to_wide(path).as_ptr(),
            null(),
            null(),
            null(),
            if secure { WINHTTP_FLAG_SECURE } else { 0 },
        ))?;
        let headers = to_wide("Accept: application/vnd.github+json, application/octet-stream\r\n");
        ok(WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            u32::MAX,
            null(),
            0,
            0,
            0,
        ))?;
        ok(WinHttpReceiveResponse(request.0, null_mut()))?;

        let mut status: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        ok(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        ))?;
        if status != 200 {
            return Err(io::Error::other(format!("{url} answered HTTP {status}")));
        }

        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            ok(WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            ))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// install.ps1 must trust the same release key as the updater built into clink.exe.
    #[test]
    fn install_script_trusts_the_embedded_release_key() {
        let script =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.ps1"))
                .unwrap();
        let line = script
            .lines()
            .find(|line| line.starts_with("$ReleasePublicKey = '"))
            .expect("install.ps1 sets $ReleasePublicKey");
        let key = line
            .trim_start_matches("$ReleasePublicKey = '")
            .trim_end_matches('\'');
        assert_eq!(key, RELEASE_PUBLIC_KEY.unwrap_or_default());
    }

    #[test]
    fn only_newer_stable_releases_count() {
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("v2.0.0", "1.9.9"));
        assert!(!is_newer("v1.0.0", "1.0.0"));
        assert!(!is_newer("v0.9.0", "1.0.0"));
        assert!(!is_newer("v1.1.0-beta.1", "1.0.0"));
        assert!(!is_newer("latest", "1.0.0"));
    }

    #[test]
    fn checksums_are_found_by_asset_name() {
        let sums = "ABC123  clink-mcp-v1.0.0-setup.exe\ndef456 *install.ps1\n";
        assert_eq!(
            expected_hash(sums, "clink-mcp-v1.0.0-setup.exe").as_deref(),
            Some("abc123")
        );
        assert_eq!(
            expected_hash(sums, "install.ps1").as_deref(),
            Some("def456")
        );
        assert_eq!(expected_hash(sums, "other.exe"), None);
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn signatures_from_another_key_or_over_other_data_are_rejected() {
        let (key, data, signature) = test_signature();
        verify_signature(key, data, signature.as_bytes()).unwrap();
        assert!(verify_signature(key, b"tampered", signature.as_bytes()).is_err());
        assert!(verify_signature("not a key", data, signature.as_bytes()).is_err());
    }

    fn test_signature() -> (&'static str, &'static [u8], String) {
        let keys = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        let data: &'static [u8] = b"abc  clink-mcp-v1.0.0-setup.exe\n";
        let signature = minisign::sign(None, &keys.sk, std::io::Cursor::new(data), None, None)
            .unwrap()
            .to_string();
        let key: &'static str = Box::leak(keys.pk.to_base64().into_boxed_str());
        (key, data, signature)
    }
}
