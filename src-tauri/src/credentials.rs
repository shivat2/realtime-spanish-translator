use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    ptr::{null_mut, NonNull},
    slice,
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
        },
    },
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Deepgram,
    #[serde(rename = "openai")]
    OpenAi,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatus {
    pub from_environment: bool,
    pub in_windows: bool,
    pub windows_error: Option<String>,
}

impl CredentialStatus {
    pub fn available(&self) -> bool {
        self.from_environment || self.in_windows
    }
}

impl Provider {
    fn env_name(self) -> &'static str {
        match self {
            Self::Deepgram => "DEEPGRAM_API_KEY",
            Self::OpenAi => "OPENAI_API_KEY",
        }
    }

    fn target(self) -> &'static str {
        match self {
            Self::Deepgram => "com.steks.spanish-call-assistant/deepgram",
            Self::OpenAi => "com.steks.spanish-call-assistant/openai",
        }
    }

    fn environment_key(self) -> Option<String> {
        std::env::var(self.env_name())
            .ok()
            .filter(|key| !key.trim().is_empty())
    }

    pub fn status(self) -> CredentialStatus {
        let stored = read(self.target());
        CredentialStatus {
            from_environment: self.environment_key().is_some(),
            in_windows: matches!(&stored, Ok(Some(_))),
            windows_error: stored.err().map(|error| error.to_string()),
        }
    }

    /// Process environment and dotenv values retain their development precedence.
    pub fn key(self) -> Result<String> {
        if let Some(key) = self.environment_key() {
            return Ok(key);
        }
        read(self.target())?.ok_or_else(|| {
            anyhow!(
            "{} is missing. Configure it in the local environment or Windows Credential Manager.",
            self.env_name()
        )
        })
    }

    pub fn store_environment_key(self) -> Result<()> {
        let key = self
            .environment_key()
            .ok_or_else(|| anyhow!("{} is missing from the local environment.", self.env_name()))?;
        write(self.target(), &key)
    }

    pub fn remove_stored_key(self) -> Result<()> {
        delete(self.target())
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct OsCredential(NonNull<CREDENTIALW>);

impl Drop for OsCredential {
    fn drop(&mut self) {
        // CredReadW returns one allocation owned by the caller.
        unsafe { CredFree(self.0.as_ptr().cast()) }
    }
}

fn read(target: &str) -> Result<Option<String>> {
    let target = wide(target);
    let mut credential = null_mut();
    // The name is NUL-terminated and the out pointer stays live through the call.
    match unsafe {
        CredReadW(
            PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            0,
            &mut credential,
        )
    } {
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
        Err(error) => return Err(windows_error("read", error)),
        Ok(()) => {}
    }
    let credential = OsCredential(
        NonNull::new(credential).ok_or_else(|| anyhow!("Windows returned an empty credential."))?,
    );
    // The record and its blob are valid until CredFree. Copy only the bounded payload.
    let record = unsafe { credential.0.as_ref() };
    if record.CredentialBlobSize == 0 {
        return Ok(None);
    }
    ensure!(
        !record.CredentialBlob.is_null()
            && record.CredentialBlobSize <= CRED_MAX_CREDENTIAL_BLOB_SIZE,
        "Windows returned an invalid credential."
    );
    let bytes =
        unsafe { slice::from_raw_parts(record.CredentialBlob, record.CredentialBlobSize as usize) };
    ensure!(
        bytes.len().is_multiple_of(2),
        "Windows returned an invalid credential encoding."
    );
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let key = String::from_utf16(&units)
        .map_err(|_| anyhow!("Windows returned an invalid credential encoding."))?;
    let key = key.trim_matches('\0').trim();
    Ok((!key.is_empty()).then(|| key.to_owned()))
}

fn write(target: &str, secret: &str) -> Result<()> {
    let mut target = wide(target);
    let mut blob: Vec<_> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
    ensure!(
        !blob.is_empty() && blob.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize,
        "API key is outside the supported credential size."
    );
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // Both buffers outlive this synchronous call, which copies the credential.
    unsafe { CredWriteW(&credential, 0) }.map_err(|error| windows_error("save", error))
}

fn delete(target: &str) -> Result<()> {
    let target = wide(target);
    // Only the app's exact target and generic credential type are removed.
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
        Err(error) => Err(windows_error("remove", error)),
    }
}

fn windows_error(operation: &str, error: windows::core::Error) -> anyhow::Error {
    anyhow!(
        "Could not {operation} the key in Windows Credential Manager (0x{:08X}).",
        error.code().0 as u32
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Writes and removes a disposable entry in Windows Credential Manager"]
    fn credential_manager_round_trip() {
        let target = format!("TechnicalCallAssistant/test/{}", uuid::Uuid::new_v4());
        let result = (|| -> Result<bool> {
            let initially_absent = read(&target)?.is_none();
            write(&target, "dummy key · Δ")?;
            let saved = read(&target)?.as_deref() == Some("dummy key · Δ");
            write(&target, "rotated dummy key")?;
            let rotated = read(&target)?.as_deref() == Some("rotated dummy key");
            Ok(initially_absent && saved && rotated)
        })();
        delete(&target).expect("test credential cleanup");
        assert!(result.expect("write, read, and rotate test credential"));
        assert!(read(&target).expect("read after cleanup").is_none());
    }
}
