//! Forge tokens in the OS credential store: generic credentials in Windows Credential Manager,
//! generic passwords in the macOS Keychain, and Secret Service items on Linux, with a `0600` file
//! fallback there when no keyring answers and the user allowed it
//! (`credential_store_linux.rs`). Shared by the app and `bb` (which includes this file by path),
//! so both read and write tokens the same way. It depends on nothing in the crate for that
//! reason.

/// The store's name, for messages. Only `bb` names it, so the app sees it as unused.
#[allow(dead_code)]
pub const STORE_NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "the macOS Keychain"
} else if cfg!(target_os = "linux") {
    "the system keyring (Secret Service)"
} else {
    "the system credential store"
};

/// A Linux write's error when no keyring answers and file storage was not allowed; callers match
/// on it to ask for permission.
#[allow(dead_code)]
pub const NEEDS_FILE_PERMISSION: &str =
    "no keyring is running; storing the token in a file needs permission";

/// Where a token is stored. Only Linux has a second place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    Keyring,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    File,
}

/// The target the app's Bitbucket token lookup reads.
pub const BITBUCKET_TARGET: &str = "bashboard:bitbucket.org";
/// The user name is informational; the reader ignores it.
pub const BITBUCKET_USER: &str = "x-bitbucket-api-token-auth";
/// Azure DevOps tokens are stored per organization under this prefix plus the lowercased
/// organization name, since a PAT is scoped to one organization.
pub const AZURE_DEVOPS_PREFIX: &str = "bashboard:dev.azure.com/";
/// The user name is informational; the reader ignores it.
pub const AZURE_DEVOPS_USER: &str = "x-azure-devops-pat";
/// Credential Manager rejects a blob over `CRED_MAX_CREDENTIAL_BLOB_SIZE`. The Keychain has no
/// such limit, but `clean_token` applies it everywhere so the platforms accept the same tokens.
pub const MAX_TOKEN_BYTES: usize = 2560;

/// The first line of the input, trimmed; rejects an empty or oversized token.
pub fn clean_token(raw: &str) -> Result<String, String> {
    let token = raw.lines().next().unwrap_or("").trim();
    if token.is_empty() {
        return Err("the token is empty".into());
    }
    if token.len() > MAX_TOKEN_BYTES {
        return Err(format!("the token is over {MAX_TOKEN_BYTES} bytes"));
    }
    Ok(token.to_string())
}

/// The target an organization's Azure DevOps PAT lives under. The name is lowercased because
/// organization names are case-insensitive; an empty name, or one with a `/`, whitespace, or a
/// control character, could not be an organization and would make the target ambiguous.
pub fn azure_devops_target(org: &str) -> Result<String, String> {
    let org = org.trim();
    if org.is_empty() {
        return Err("the organization name is empty".into());
    }
    if org
        .chars()
        .any(|c| c == '/' || c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "\"{org}\" is not a valid organization name (no slashes, spaces, or control characters)"
        ));
    }
    Ok(format!("{AZURE_DEVOPS_PREFIX}{}", org.to_lowercase()))
}

/// The name after `prefix` in a target, or `None` when the target does not start with the prefix
/// (compared case-insensitively, as Credential Manager matches target names) or nothing follows
/// it.
pub fn name_from_target(target: &str, prefix: &str) -> Option<String> {
    let head = target.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &target[prefix.len()..];
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Overwrites a secret's bytes before freeing them. Best effort: copies made before this
/// (an IPC buffer, a reallocation) are out of reach.
pub fn wipe(secret: String) {
    let mut bytes = secret.into_bytes();
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference. Volatile so the writes are not
        // optimized away as dead stores before the free.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// A credential blob as UTF-8, or as UTF-16LE (what `cmdkey` and most Windows tools write).
#[cfg(windows)]
pub fn decode_blob(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let text = if bytes.len() % 2 == 0 && bytes.iter().skip(1).step_by(2).any(|&b| b == 0) {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        String::from_utf8(bytes.to_vec()).ok()?
    };
    // Exact text: a database password may begin or end with spaces. Token callers trim through
    // `read_token`.
    let text = text.trim_end_matches('\0').to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_ENUMERATE_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
        CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The stored blob's text, or `None` when nothing is stored or it is empty.
    pub fn read(target: &str) -> Option<String> {
        let wide = wide(target);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and outlives the call; on success `cred` points to a
        // CREDENTIALW that CredFree releases below, after the blob is copied out.
        unsafe {
            CredReadW(PCWSTR(wide.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).ok()?;
            let c = &*cred;
            let mut blob = if c.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            CredFree(cred as *const _);
            let text = super::decode_blob(&blob);
            blob.fill(0);
            text
        }
    }

    /// Whether a credential is stored under the target, without copying its blob out.
    pub fn exists(target: &str) -> bool {
        let wide = wide(target);
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: as in `read`; the credential is freed without being read.
        unsafe {
            if CredReadW(PCWSTR(wide.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).is_err() {
                return false;
            }
            CredFree(cred as *const _);
        }
        true
    }

    /// The names of the generic credentials whose target starts with `prefix`. Only target
    /// names are copied out, never a blob. Empty when none match or the enumeration fails.
    pub fn list_targets(prefix: &str) -> Vec<String> {
        let filter = wide(&format!("{prefix}*"));
        let mut count: u32 = 0;
        let mut creds: *mut *mut CREDENTIALW = std::ptr::null_mut();
        let mut names = Vec::new();
        // SAFETY: `filter` is NUL-terminated and outlives the call; on success `creds` points to
        // `count` credential pointers, released by one CredFree after the names are copied out.
        unsafe {
            if CredEnumerateW(
                PCWSTR(filter.as_ptr()),
                Some(CRED_ENUMERATE_FLAGS(0)),
                &mut count,
                &mut creds,
            )
            .is_err()
            {
                return names;
            }
            for c in std::slice::from_raw_parts(creds, count as usize) {
                let name = (**c).TargetName;
                if !name.is_null() {
                    names.push(String::from_utf16_lossy(name.as_wide()));
                }
            }
            CredFree(creds as *const _);
        }
        names
    }

    pub fn write(target: &str, user: &str, blob: &[u8]) -> Result<(), String> {
        let mut target = wide(target);
        let mut user = wide(user);
        let mut blob = blob.to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            UserName: PWSTR(user.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: the strings are NUL-terminated and the blob has the stated size; all three
        // outlive the call, and CredWriteW copies them.
        let result = unsafe { CredWriteW(&cred, 0) };
        blob.fill(0);
        result.map_err(|e| format!("could not store the credential: {e}"))
    }

    /// Returns false when no credential was stored under the target.
    pub fn delete(target: &str) -> Result<bool, String> {
        let target = wide(target);
        // SAFETY: `target` is NUL-terminated and outlives the call.
        match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
            Err(e) => Err(format!("could not remove the credential: {e}")),
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    /// Every item shares this service; the target is the account.
    const KEYCHAIN_SERVICE: &str = "bashboard";
    /// `errSecItemNotFound`.
    const ITEM_NOT_FOUND: i32 = -25300;

    /// The stored password's text, or `None` when nothing is stored or it is empty.
    pub fn read(target: &str) -> Option<String> {
        let mut bytes = get_generic_password(KEYCHAIN_SERVICE, target).ok()?;
        let text = std::str::from_utf8(&bytes)
            .ok()
            .map(str::to_string)
            .filter(|t| !t.is_empty());
        bytes.fill(0);
        text
    }

    /// The accounts of the items under the service, attributes only: loading data could
    /// raise an access prompt.
    fn accounts(account: Option<&str>, limit: Limit) -> Vec<String> {
        let mut search = ItemSearchOptions::new();
        search
            .class(ItemClass::generic_password())
            .service(KEYCHAIN_SERVICE)
            .load_attributes(true)
            .limit(limit);
        if let Some(account) = account {
            search.account(account);
        }
        // No match is an errSecItemNotFound error, as is any other failure: none listed.
        let Ok(results) = search.search() else {
            return Vec::new();
        };
        results
            .iter()
            .filter_map(|r| r.simplify_dict()?.remove("acct"))
            .collect()
    }

    /// Whether an item is stored under the target, without reading its password.
    pub fn exists(target: &str) -> bool {
        !accounts(Some(target), Limit::Max(1)).is_empty()
    }

    /// The targets whose name starts with `prefix`, matched as `name_from_target` does.
    pub fn list_targets(prefix: &str) -> Vec<String> {
        accounts(None, Limit::All)
            .into_iter()
            .filter(|a| {
                a.get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            })
            .collect()
    }

    /// `user` is not stored: a label or comment would join the match query that
    /// `set_generic_password` reuses to update an existing item, so a changed one would fail.
    pub fn write(target: &str, _user: &str, blob: &[u8]) -> Result<(), String> {
        set_generic_password(KEYCHAIN_SERVICE, target, blob)
            .map_err(|e| format!("could not store the credential: {e}"))
    }

    /// Returns false when no item was stored under the target.
    pub fn delete(target: &str) -> Result<bool, String> {
        match delete_generic_password(KEYCHAIN_SERVICE, target) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(false),
            Err(e) => Err(format!("could not remove the credential: {e}")),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    const UNSUPPORTED: &str = "storing a token is not supported on this platform";

    pub fn read(_target: &str) -> Option<String> {
        None
    }

    pub fn exists(_target: &str) -> bool {
        false
    }

    pub fn list_targets(_prefix: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn write(_target: &str, _user: &str, _blob: &[u8]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn delete(_target: &str) -> Result<bool, String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(target_os = "linux")]
#[path = "credential_store_linux.rs"]
mod imp;

#[cfg(target_os = "linux")]
#[allow(unused_imports)]
pub use imp::{
    file_store_exists, file_store_path, keyring_available, list_located, location,
    move_file_tokens_to_keyring, write_with,
};

pub use imp::{delete, read};

/// A stored token, trimmed: hand-pasted tokens can carry a stray newline or space, which `read`
/// keeps because it also serves passwords.
#[allow(dead_code)]
pub fn read_token(target: &str) -> Option<String> {
    let raw = read(target)?;
    let token = raw.trim().to_string();
    wipe(raw);
    (!token.is_empty()).then_some(token)
}
// The app asks `location` and `list_located` instead; the tests use these.
#[allow(unused_imports)]
pub use imp::{exists, list_targets};

/// The one store these platforms have, so every token is in the keyring and there is nothing to
/// move.
#[cfg(not(target_os = "linux"))]
mod single {
    use super::{Location, imp};

    pub fn write_with(
        target: &str,
        user: &str,
        blob: &[u8],
        _allow_file: bool,
    ) -> Result<Location, String> {
        imp::write(target, user, blob).map(|()| Location::Keyring)
    }

    pub fn location(target: &str) -> Option<Location> {
        imp::exists(target).then_some(Location::Keyring)
    }

    pub fn list_located(prefix: &str) -> Vec<(String, Location)> {
        imp::list_targets(prefix)
            .into_iter()
            .map(|t| (t, Location::Keyring))
            .collect()
    }

    pub fn move_file_tokens_to_keyring() -> Result<usize, String> {
        Ok(0)
    }

    pub fn keyring_available() -> bool {
        true
    }

    /// Only `bb` asks: to it, an existing file is the user's permission to write there.
    #[allow(dead_code)]
    pub fn file_store_exists() -> bool {
        false
    }

    pub fn file_store_path() -> Option<std::path::PathBuf> {
        None
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(unused_imports)]
pub use single::{
    file_store_exists, file_store_path, keyring_available, list_located, location,
    move_file_tokens_to_keyring, write_with,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn blobs_decode_either_encoding() {
        assert_eq!(decode_blob(b"fake-token"), Some("fake-token".into()));
        let utf16: Vec<u8> = "fake-token"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(decode_blob(&utf16), Some("fake-token".into()));
        assert_eq!(decode_blob(b""), None);
        assert_eq!(decode_blob(b" pass word "), Some(" pass word ".into()));
    }

    #[test]
    fn token_cleaning() {
        assert_eq!(clean_token("abc\r\n").unwrap(), "abc");
        assert_eq!(clean_token("  abc  \nignored").unwrap(), "abc");
        assert!(clean_token("").is_err());
        assert!(clean_token("  \r\n").is_err());
        assert!(clean_token(&"a".repeat(MAX_TOKEN_BYTES)).is_ok());
        assert!(clean_token(&"a".repeat(MAX_TOKEN_BYTES + 1)).is_err());
    }

    #[test]
    fn azure_devops_targets() {
        assert_eq!(
            azure_devops_target("Contoso").unwrap(),
            "bashboard:dev.azure.com/contoso"
        );
        assert_eq!(
            azure_devops_target("  my-org ").unwrap(),
            "bashboard:dev.azure.com/my-org"
        );
        for bad in ["", "   ", "a/b", "a b", "a\tb", "a\x07b", "org/"] {
            assert!(
                azure_devops_target(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn names_come_back_from_targets() {
        let p = AZURE_DEVOPS_PREFIX;
        assert_eq!(
            name_from_target("bashboard:dev.azure.com/contoso", p),
            Some("contoso".into())
        );
        assert_eq!(
            name_from_target("Bashboard:Dev.Azure.com/contoso", p),
            Some("contoso".into())
        );
        assert_eq!(name_from_target(p, p), None);
        assert_eq!(name_from_target("bashboard:bitbucket.org", p), None);
        assert_eq!(name_from_target("short", p), None);
        // A multi-byte character straddling the prefix length must not panic.
        assert_eq!(name_from_target("bashboard:dev.azure.com\u{e9}", p), None);
    }

    #[test]
    fn listing_an_unused_prefix_is_empty() {
        assert!(list_targets("bashboard:test-never-stored-prefix/").is_empty());
    }

    #[test]
    fn missing_credentials() {
        let target = "bashboard:test-never-stored.invalid";
        assert!(!exists(target));
        assert_eq!(read(target), None);
    }
}
