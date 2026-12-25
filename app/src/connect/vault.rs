//! OS credential store for Jellyfin tokens and Seerr sessions. Tests use a memory vault.
use std::{io, sync::Arc};

const MAX_LABEL_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum VaultKey {
    Jellyfin { server_id: String, user_id: String },
    Seerr,
}

impl VaultKey {
    pub(crate) fn new(server_id: &str, user_id: &str) -> io::Result<Self> {
        if !crate::jellyfin::valid_id(server_id) || !crate::jellyfin::valid_id(user_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid Jellyfin account identifier",
            ));
        }
        Ok(Self::Jellyfin {
            server_id: server_id.to_owned(),
            user_id: user_id.to_owned(),
        })
    }

    pub(crate) fn account_id(&self) -> String {
        match self {
            Self::Jellyfin { server_id, user_id } => format!("{server_id}:{user_id}"),
            Self::Seerr => "seerr:sessions:v1".into(),
        }
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub(crate) fn windows_target(&self) -> String {
        format!("{}:{}", crate::ID.product, self.macos_account())
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn macos_service(&self) -> &'static str {
        crate::ID.product
    }

    pub(crate) fn macos_account(&self) -> String {
        match self {
            Self::Jellyfin { .. } => format!("jellyfin:{}", self.account_id()),
            Self::Seerr => self.account_id(),
        }
    }

    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn from_macos_account(account: &str) -> io::Result<Self> {
        if account == "seerr:sessions:v1" {
            return Ok(Self::Seerr);
        }
        let Some(rest) = account.strip_prefix("jellyfin:") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unrecognized credential entry",
            ));
        };
        let Some((server_id, user_id)) = rest.split_once(':') else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Malformed Jellyfin credential entry",
            ));
        };
        Self::new(server_id, user_id)
    }
}

pub(crate) trait Vault: Send + Sync {
    /// Persist session data only, never a password.
    fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()>;

    /// Load a previously stored session token, or `Ok(None)` if absent.
    fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>>;

    /// Delete a stored token if present. Missing entries succeed.
    fn delete_token(&self, key: &VaultKey) -> io::Result<()>;

    /// Enumerate all FinSeerr-owned Jellyfin keys in the OS store so Forget All
    /// removes any unindexed credentials beyond the metadata cap.
    fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
        Ok(Vec::new())
    }

    /// Whether this vault can persist session tokens on this platform.
    fn supported(&self) -> bool;

    /// Human-readable store name for UI copy.
    fn backend_name(&self) -> &'static str;
}

#[cfg(windows)]
pub(crate) fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, uniquely borrowed mutable reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct JellyfinVaultEntry {
    address: String,
    token: String,
}

pub(crate) fn encode_jellyfin_secret(address: &str, token: &str) -> io::Result<String> {
    let address = crate::jellyfin::normalize_address(address).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Jellyfin server address",
        )
    })?;
    if !crate::jellyfin::valid_id(token) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Jellyfin session token",
        ));
    }
    serde_json::to_string(&JellyfinVaultEntry {
        address,
        token: token.to_owned(),
    })
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Encoding error"))
}

pub(crate) fn decode_jellyfin_secret(raw: &str) -> io::Result<(String, String)> {
    let entry: JellyfinVaultEntry = serde_json::from_str(raw).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "Invalid Jellyfin session token")
    })?;
    if crate::jellyfin::normalize_address(&entry.address).as_ref() != Ok(&entry.address)
        || !crate::jellyfin::valid_id(&entry.token)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Jellyfin session token",
        ));
    }
    Ok((entry.address, entry.token))
}

pub(crate) fn platform_vault_name() -> &'static str {
    #[cfg(windows)]
    {
        "Windows Credential Manager"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain"
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        "your OS credential store"
    }
}

pub(crate) fn platform_vault_supported() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

pub(crate) fn default_vault() -> Arc<dyn Vault> {
    #[cfg(test)]
    {
        // Never touch the real Windows Credential Manager or macOS Keychain in tests.
        Arc::new(MemoryVault::new())
    }
    #[cfg(all(not(test), windows))]
    {
        Arc::new(windows_vault::WindowsVault)
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        Arc::new(macos_vault::MacKeychainVault)
    }
    #[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
    {
        Arc::new(UnsupportedVault)
    }
}

pub(super) fn validate_token(key: &VaultKey, token: &str) -> io::Result<()> {
    if matches!(key, VaultKey::Seerr) {
        return crate::seerr::saved::validate(token);
    }
    decode_jellyfin_secret(token).map(drop)
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(super) fn sanitize_label(label: &str, fallback: &str) -> String {
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        fallback.chars().take(MAX_LABEL_CHARS).collect()
    } else {
        cleaned
    }
}

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
struct UnsupportedVault;

#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
impl Vault for UnsupportedVault {
    fn save_token(&self, _: &VaultKey, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Stay signed in requires Windows Credential Manager or macOS Keychain",
        ))
    }

    fn load_token(&self, _: &VaultKey) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn delete_token(&self, _: &VaultKey) -> io::Result<()> {
        Ok(())
    }

    fn supported(&self) -> bool {
        false
    }

    fn backend_name(&self) -> &'static str {
        platform_vault_name()
    }
}

#[cfg(windows)]
pub(super) mod windows_vault {
    use super::{Vault, VaultKey, sanitize_label, validate_token};
    use std::{ffi::c_void, io, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_NOT_FOUND, GetLastError},
        Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
            CredEnumerateW, CredFree, CredReadW, CredWriteW,
        },
    };

    pub(crate) struct WindowsVault;

    struct CredGuard(*mut CREDENTIALW);

    impl Drop for CredGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CredReadW` and is uniquely owned here.
                unsafe {
                    let cred = &*self.0;
                    if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0 {
                        let slice = std::slice::from_raw_parts_mut(
                            cred.CredentialBlob,
                            cred.CredentialBlobSize as usize,
                        );
                        super::zeroize_bytes(slice);
                    }
                    CredFree(self.0 as *const c_void);
                }
            }
        }
    }

    fn to_wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    fn last_win32_error(fallback: &'static str) -> io::Error {
        // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
        let code = unsafe { GetLastError() };
        if code != 0 {
            io::Error::from_raw_os_error(code as i32)
        } else {
            io::Error::other(fallback)
        }
    }

    impl Vault for WindowsVault {
        fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            validate_token(key, token)?;
            let mut target = to_wide_nul(&key.windows_target());
            let label = sanitize_label(account_label, &key.account_id());
            let mut user = to_wide_nul(&label);
            let mut comment = to_wide_nul("FinSeerr session");
            let mut blob = token.as_bytes().to_vec();
            let blob_len = u32::try_from(blob.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "Session token is too large")
            })?;
            let cred = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Comment: comment.as_mut_ptr(),
                CredentialBlobSize: blob_len,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                UserName: user.as_mut_ptr(),
                ..Default::default()
            };
            // SAFETY: All pointers in `cred` stay valid for the synchronous call;
            // unused fields are zero-initialized via `Default`.
            let ok = unsafe { CredWriteW(&cred, 0) };
            let error = if ok == 0 {
                Some(last_win32_error(
                    "Could not save session token in Windows Credential Manager",
                ))
            } else {
                None
            };
            super::zeroize_bytes(&mut blob);
            match error {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let target = to_wide_nul(&key.windows_target());
            let mut raw: *mut CREDENTIALW = ptr::null_mut();
            // SAFETY: `target` is NUL-terminated UTF-16 and `raw` is a valid out-pointer.
            let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(None);
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let guard = CredGuard(raw);
            if guard.0.is_null() {
                return Ok(None);
            }
            // SAFETY: `CredReadW` succeeded and `guard` owns this allocation until drop.
            let cred = unsafe { &*guard.0 };
            if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token was empty",
                ));
            }
            // SAFETY: `CredentialBlob` is readable for `CredentialBlobSize` bytes.
            let bytes = unsafe {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
            };
            let token = std::str::from_utf8(bytes)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Stored session token was not valid UTF-8",
                    )
                })?
                .to_owned();
            validate_token(key, &token)?;
            Ok(Some(token))
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let target = to_wide_nul(&key.windows_target());
            // SAFETY: `target` is NUL-terminated UTF-16.
            let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(());
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(())
        }

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows Credential Manager is disabled in tests",
                ));
            }
            let filter = to_wide_nul(&format!("{}:jellyfin:*", crate::ID.product));
            let mut count: u32 = 0;
            let mut creds: *mut *mut CREDENTIALW = ptr::null_mut();
            // SAFETY: `filter` is NUL-terminated UTF-16; `count` and `creds` are valid out-pointers.
            let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
                let code = unsafe { GetLastError() };
                if code == ERROR_NOT_FOUND {
                    return Ok(Vec::new());
                }
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            struct CredArrayGuard {
                ptr: *mut *mut CREDENTIALW,
                count: usize,
            }
            impl Drop for CredArrayGuard {
                fn drop(&mut self) {
                    if !self.ptr.is_null() {
                        // SAFETY: `self.ptr` was allocated by `CredEnumerateW` with `self.count` items.
                        unsafe {
                            let entries = std::slice::from_raw_parts(self.ptr, self.count);
                            for &entry in entries {
                                if !entry.is_null() {
                                    let cred = &*entry;
                                    if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0
                                    {
                                        let blob = std::slice::from_raw_parts_mut(
                                            cred.CredentialBlob,
                                            cred.CredentialBlobSize as usize,
                                        );
                                        super::zeroize_bytes(blob);
                                    }
                                }
                            }
                            CredFree(self.ptr as *const c_void);
                        }
                    }
                }
            }
            let guard = CredArrayGuard {
                ptr: creds,
                count: count as usize,
            };
            if guard.ptr.is_null() || guard.count == 0 {
                return Ok(Vec::new());
            }
            let prefix = format!("{}:", crate::ID.product);
            let mut keys = Vec::new();
            // SAFETY: `guard.ptr` points to `guard.count` valid `*mut CREDENTIALW` pointers.
            let entries = unsafe { std::slice::from_raw_parts(guard.ptr, guard.count) };
            for &entry in entries {
                if entry.is_null() {
                    continue;
                }
                // SAFETY: `entry` is non-null and owned by `guard`.
                let target_ptr = unsafe { (*entry).TargetName };
                if target_ptr.is_null() {
                    continue;
                }
                let mut len = 0usize;
                // SAFETY: `TargetName` is a NUL-terminated UTF-16 string.
                while unsafe { *target_ptr.add(len) } != 0 {
                    len += 1;
                }
                // SAFETY: `len` UTF-16 units precede the NUL terminator.
                let wide = unsafe { std::slice::from_raw_parts(target_ptr, len) };
                let Ok(target) = String::from_utf16(wide) else {
                    continue;
                };
                if let Some(account) = target.strip_prefix(&prefix)
                    && let Ok(key @ VaultKey::Jellyfin { .. }) =
                        VaultKey::from_macos_account(account)
                    && !keys.contains(&key)
                {
                    keys.push(key);
                }
            }
            Ok(keys)
        }

        fn supported(&self) -> bool {
            true
        }

        fn backend_name(&self) -> &'static str {
            "Windows Credential Manager"
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) mod macos_vault {
    use super::{Vault, VaultKey, sanitize_label, validate_token};
    use std::{ffi::c_void, io, ptr};

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFMutableDictionaryRef = *mut c_void;
    type CFIndex = isize;
    type CFTypeID = usize;
    type OSStatus = i32;

    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const ERR_SEC_SUCCESS: OSStatus = 0;
    const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;
    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        static kCFBooleanTrue: CFTypeRef;

        fn CFArrayGetTypeID() -> CFTypeID;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
        fn CFDictionaryGetTypeID() -> CFTypeID;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> CFTypeRef;
        fn CFDictionaryCreateMutable(
            allocator: CFAllocatorRef,
            capacity: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFMutableDictionaryRef;
        fn CFDictionarySetValue(
            the_dict: CFMutableDictionaryRef,
            key: *const c_void,
            value: *const c_void,
        );
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut u8,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFDataGetTypeID() -> CFTypeID;
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFStringRef;
        static kSecClassGenericPassword: CFStringRef;
        static kSecAttrService: CFStringRef;
        static kSecAttrAccount: CFStringRef;
        static kSecAttrLabel: CFStringRef;
        static kSecAttrAccessible: CFStringRef;
        static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFStringRef;
        static kSecValueData: CFStringRef;
        static kSecReturnAttributes: CFStringRef;
        static kSecReturnData: CFStringRef;
        static kSecMatchLimit: CFStringRef;
        static kSecMatchLimitOne: CFStringRef;
        static kSecMatchLimitAll: CFStringRef;

        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
        fn SecItemUpdate(query: CFDictionaryRef, attributes_to_update: CFDictionaryRef)
        -> OSStatus;
        fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
    }

    pub(crate) struct MacKeychainVault;

    struct CfOwned(CFTypeRef);

    impl CfOwned {
        fn new(ptr: CFTypeRef) -> io::Result<Self> {
            if ptr.is_null() {
                Err(io::Error::other("CoreFoundation allocation failed"))
            } else {
                Ok(Self(ptr))
            }
        }

        fn as_ptr(&self) -> CFTypeRef {
            self.0
        }
    }

    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned CoreFoundation object.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct CfDict(CFMutableDictionaryRef);

    impl CfDict {
        fn new(capacity: CFIndex) -> io::Result<Self> {
            // SAFETY: Passing null allocator and CoreFoundation's standard type callbacks.
            let ptr = unsafe {
                CFDictionaryCreateMutable(
                    ptr::null(),
                    capacity,
                    (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                    (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
                )
            };
            if ptr.is_null() {
                Err(io::Error::other(
                    "Could not create macOS Keychain query dictionary",
                ))
            } else {
                Ok(Self(ptr))
            }
        }

        fn set(&mut self, key: CFTypeRef, value: CFTypeRef) {
            // SAFETY: `self.0` is a live mutable CFDictionary; `key` and `value` are valid CF types.
            unsafe { CFDictionarySetValue(self.0, key, value) };
        }

        fn as_ref(&self) -> CFDictionaryRef {
            self.0.cast_const()
        }
    }

    impl Drop for CfDict {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned CFMutableDictionaryRef.
                unsafe { CFRelease(self.0.cast_const()) };
            }
        }
    }

    fn cf_string(text: &str) -> io::Result<CfOwned> {
        let len = CFIndex::try_from(text.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "Keychain string is too large")
        })?;
        // SAFETY: `text` bytes are valid UTF-8 for `len` bytes.
        let ptr = unsafe {
            CFStringCreateWithBytes(ptr::null(), text.as_ptr(), len, CF_STRING_ENCODING_UTF8, 0)
        };
        CfOwned::new(ptr)
    }

    fn cf_data(bytes: &[u8]) -> io::Result<CfOwned> {
        let len = CFIndex::try_from(bytes.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "Keychain value is too large")
        })?;
        // SAFETY: `bytes` is readable for `len` bytes.
        let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), len) };
        CfOwned::new(ptr)
    }

    fn base_query(key: &VaultKey) -> io::Result<CfDict> {
        let service = cf_string(key.macos_service())?;
        let account = cf_string(&key.macos_account())?;
        let mut dict = CfDict::new(6)?;
        // SAFETY: Security framework constants are valid CFStringRef globals.
        unsafe {
            dict.set(kSecClass, kSecClassGenericPassword);
            dict.set(kSecAttrService, service.as_ptr());
            dict.set(kSecAttrAccount, account.as_ptr());
        }
        Ok(dict)
    }

    fn keychain_error(status: OSStatus) -> io::Error {
        io::Error::other(format!("macOS Keychain error ({status})"))
    }

    fn extract_cf_string(raw: CFTypeRef) -> Option<String> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(raw) != CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: Type ID was verified to be CFString.
        let len = unsafe { CFStringGetLength(raw) };
        if len < 0 {
            return None;
        }
        // SAFETY: `len >= 0` is a valid CFString length.
        let max_bytes = unsafe { CFStringGetMaximumSizeForEncoding(len, CF_STRING_ENCODING_UTF8) };
        if max_bytes < 0 {
            return None;
        }
        let buf_len = usize::try_from(max_bytes.checked_add(1)?).ok()?;
        if buf_len == 0 || buf_len > 16 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; buf_len];
        // SAFETY: `buf` has capacity `buf_len` for UTF-8 C string output.
        let ok = unsafe {
            CFStringGetCString(
                raw,
                buf.as_mut_ptr(),
                CFIndex::try_from(buf_len).ok()?,
                CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
    }

    fn collect_jellyfin_key_from_dict(dict: CFTypeRef, keys: &mut Vec<VaultKey>) {
        if dict.is_null() {
            return;
        }
        // SAFETY: `dict` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
            return;
        }
        // SAFETY: Type ID was verified to be CFDictionary; `kSecAttrAccount` is a valid key.
        let account_raw = unsafe { CFDictionaryGetValue(dict, kSecAttrAccount) };
        if let Some(account) = extract_cf_string(account_raw)
            && let Ok(key @ VaultKey::Jellyfin { .. }) = VaultKey::from_macos_account(&account)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }

    impl Vault for MacKeychainVault {
        fn save_token(&self, key: &VaultKey, account_label: &str, token: &str) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            validate_token(key, token)?;
            let mut add = base_query(key)?;
            let label_text = format!(
                "FinSeerr ({})",
                sanitize_label(account_label, &key.account_id())
            );
            let label = cf_string(&label_text)?;
            let data = cf_data(token.as_bytes())?;
            // SAFETY: Security framework constants are valid CFStringRef globals.
            unsafe {
                add.set(kSecAttrLabel, label.as_ptr());
                add.set(
                    kSecAttrAccessible,
                    kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                );
                add.set(kSecValueData, data.as_ptr());
            }
            // SAFETY: `add` is a valid Keychain attributes dictionary.
            let status = unsafe { SecItemAdd(add.as_ref(), ptr::null_mut()) };
            if status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            if status == ERR_SEC_DUPLICATE_ITEM {
                let query = base_query(key)?;
                let mut update = CfDict::new(3)?;
                // SAFETY: Security framework constants are valid CFStringRef globals.
                unsafe {
                    update.set(kSecAttrLabel, label.as_ptr());
                    update.set(
                        kSecAttrAccessible,
                        kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                    );
                    update.set(kSecValueData, data.as_ptr());
                }
                // SAFETY: Both dictionaries are valid Keychain dictionaries.
                let update_status = unsafe { SecItemUpdate(query.as_ref(), update.as_ref()) };
                return if update_status == ERR_SEC_SUCCESS {
                    Ok(())
                } else {
                    Err(keychain_error(update_status))
                };
            }
            Err(keychain_error(status))
        }

        fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let mut query = base_query(key)?;
            // SAFETY: CoreFoundation and Security globals are valid CFTypeRef constants.
            unsafe {
                query.set(kSecReturnData, kCFBooleanTrue);
                query.set(kSecMatchLimit, kSecMatchLimitOne);
            }
            let mut result: CFTypeRef = ptr::null();
            // SAFETY: `query` is a valid dictionary and `result` receives a retained CFTypeRef.
            let status = unsafe { SecItemCopyMatching(query.as_ref(), &mut result) };
            if status == ERR_SEC_ITEM_NOT_FOUND {
                return Ok(None);
            }
            if status != ERR_SEC_SUCCESS {
                return Err(keychain_error(status));
            }
            let owned = CfOwned::new(result)?;
            // SAFETY: `owned` is a non-null CoreFoundation object.
            if unsafe { CFGetTypeID(owned.as_ptr()) != CFDataGetTypeID() } {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unexpected macOS Keychain item type",
                ));
            }
            // SAFETY: Type ID was verified to be CFData.
            let len = unsafe { CFDataGetLength(owned.as_ptr()) };
            if len <= 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token was empty",
                ));
            }
            // SAFETY: Type ID was verified to be CFData and `len > 0`.
            let ptr = unsafe { CFDataGetBytePtr(owned.as_ptr()) };
            if ptr.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored session token had no bytes",
                ));
            }
            // SAFETY: `ptr` is readable for `len` bytes while `owned` is alive.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            let token = std::str::from_utf8(bytes)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Stored session token was not valid UTF-8",
                    )
                })?
                .to_owned();
            validate_token(key, &token)?;
            Ok(Some(token))
        }

        fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let query = base_query(key)?;
            // SAFETY: `query` is a valid Keychain query dictionary.
            let status = unsafe { SecItemDelete(query.as_ref()) };
            if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
                Ok(())
            } else {
                Err(keychain_error(status))
            }
        }

        fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
            if cfg!(test) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "macOS Keychain is disabled in tests",
                ));
            }
            let service = cf_string(crate::ID.product)?;
            let mut query = CfDict::new(4)?;
            // SAFETY: CoreFoundation and Security framework globals are valid CFTypeRef constants.
            unsafe {
                query.set(kSecClass, kSecClassGenericPassword);
                query.set(kSecAttrService, service.as_ptr());
                query.set(kSecReturnAttributes, kCFBooleanTrue);
                query.set(kSecMatchLimit, kSecMatchLimitAll);
            }
            let mut result: CFTypeRef = ptr::null();
            // SAFETY: `query` is a valid dictionary and `result` receives a retained CFTypeRef.
            let status = unsafe { SecItemCopyMatching(query.as_ref(), &mut result) };
            if status == ERR_SEC_ITEM_NOT_FOUND {
                return Ok(Vec::new());
            }
            if status != ERR_SEC_SUCCESS {
                return Err(keychain_error(status));
            }
            let owned = CfOwned::new(result)?;
            let mut keys = Vec::new();
            // SAFETY: `owned` is a non-null CoreFoundation object.
            let type_id = unsafe { CFGetTypeID(owned.as_ptr()) };
            // SAFETY: Checking against CoreFoundation type IDs.
            if unsafe { type_id == CFArrayGetTypeID() } {
                // SAFETY: Type ID was verified to be CFArray.
                let count = unsafe { CFArrayGetCount(owned.as_ptr()) };
                for idx in 0..count {
                    // SAFETY: `idx` is within `0..count`.
                    let item = unsafe { CFArrayGetValueAtIndex(owned.as_ptr(), idx) };
                    collect_jellyfin_key_from_dict(item, &mut keys);
                }
            } else {
                collect_jellyfin_key_from_dict(owned.as_ptr(), &mut keys);
            }
            Ok(keys)
        }

        fn supported(&self) -> bool {
            true
        }

        fn backend_name(&self) -> &'static str {
            "macOS Keychain"
        }
    }
}

#[cfg(test)]
pub(crate) struct MemoryVault {
    entries: std::sync::Mutex<std::collections::HashMap<VaultKey, String>>,
    fail_writes: std::sync::atomic::AtomicBool,
    fail_deletes: std::sync::atomic::AtomicBool,
    supported: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl MemoryVault {
    pub(crate) fn new() -> Self {
        Self {
            entries: Default::default(),
            fail_writes: std::sync::atomic::AtomicBool::new(false),
            fail_deletes: std::sync::atomic::AtomicBool::new(false),
            supported: std::sync::atomic::AtomicBool::new(true),
        }
    }

    pub(crate) fn set_fail_writes(&self, fail: bool) {
        self.fail_writes
            .store(fail, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn set_fail_deletes(&self, fail: bool) {
        self.fail_deletes
            .store(fail, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn get_raw(&self, key: &VaultKey) -> Option<String> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    pub(crate) fn insert_raw(&self, key: VaultKey, value: String) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, value);
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
impl Vault for MemoryVault {
    fn save_token(&self, key: &VaultKey, _: &str, token: &str) -> io::Result<()> {
        if self.fail_writes.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::other("Simulated vault write failure"));
        }
        validate_token(key, token)?;
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), token.to_owned());
        Ok(())
    }

    fn load_token(&self, key: &VaultKey) -> io::Result<Option<String>> {
        let Some(token) = self.get_raw(key) else {
            return Ok(None);
        };
        validate_token(key, &token)?;
        Ok(Some(token))
    }

    fn delete_token(&self, key: &VaultKey) -> io::Result<()> {
        if self.fail_deletes.load(std::sync::atomic::Ordering::Acquire) {
            return Err(io::Error::other("Simulated vault delete failure"));
        }
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        Ok(())
    }

    fn list_jellyfin_keys(&self) -> io::Result<Vec<VaultKey>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter(|k| matches!(k, VaultKey::Jellyfin { .. }))
            .cloned()
            .collect())
    }

    fn supported(&self) -> bool {
        self.supported.load(std::sync::atomic::Ordering::Acquire)
    }

    fn backend_name(&self) -> &'static str {
        platform_vault_name()
    }
}
