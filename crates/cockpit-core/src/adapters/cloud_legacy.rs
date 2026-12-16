//! Import only Cockpit's two conventional files, never an IPC-supplied path.
use super::cloud::Cloud;
use crate::config::Config;
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::*;

const UNSAFE_FILE: &str = "Expected a regular, unlinked Cockpit key file.";
const RETAINED: &str = "The original key file was kept. Check the provider and retry the import.";

impl Cloud {
    fn legacy_path(self, home: &Path) -> PathBuf {
        home.join(".config")
            .join("cockpit")
            .join("keys")
            .join(format!("{}.key", self.id()))
    }

    pub fn legacy_exists(self, home: &Path) -> bool {
        fs::symlink_metadata(self.legacy_path(home)).is_ok_and(|m| m.is_file() && m.len() > 0)
    }

    fn open_legacy(self, home: &Path, cleanup: bool) -> Result<(File, String), &'static str> {
        let path = self.legacy_path(home);
        for dir in path.ancestors().skip(1).take(3) {
            let meta = fs::symlink_metadata(dir).map_err(|_| UNSAFE_FILE)?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(UNSAFE_FILE);
            }
        }
        let mut options = OpenOptions::new();
        options
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if cleanup {
            options.access_mode(FILE_GENERIC_READ | DELETE);
        }
        let file = options
            .open(path)
            .map_err(|_| "Could not open the original key file exclusively.")?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is live and the buffer is a valid output struct.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)
                != 0
            || info.nNumberOfLinks != 1
            || info.nFileSizeHigh != 0
            || info.nFileSizeLow > 4096
        {
            return Err(UNSAFE_FILE);
        }
        let mut contents = String::new();
        (&file)
            .take(4097)
            .read_to_string(&mut contents)
            .map_err(|_| UNSAFE_FILE)?;
        Ok((file, contents))
    }

    pub(crate) fn legacy_go_key(self, home: &Path) -> Result<String, &'static str> {
        if self != Self::Go {
            return Err("Expected a Go profile.");
        }
        let (_, raw) = self.open_legacy(home, false)?;
        let key = raw.trim_start_matches('\u{feff}').trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Invalid Go key file.");
        }
        Ok(key.into())
    }

    pub async fn import(self, home: &Path) -> Result<(), &'static str> {
        let (_, contents) = self.open_legacy(home, false)?;
        self.connect(contents.trim_start_matches('\u{feff}')).await
    }

    // Called only after the user requested migration and a live daemon refresh succeeded.
    pub fn finish_import(self, home: &Path) -> Result<(), &'static str> {
        let cfg = Config::load(Config::default_path(home)).map_err(|_| RETAINED)?;
        let profile = cfg.providers.get(self.id()).ok_or(RETAINED)?;
        if !profile.enabled
            || profile.transport != "openai_compat"
            || Self::bound(self.id(), profile.base_url.as_deref()) != Some(self)
            || profile.api_key_env.is_some()
            || profile.api_key_file.is_some()
        {
            return Err(RETAINED);
        }
        let (file, contents) = self.open_legacy(home, true)?;
        let stored = self.read()?;
        if contents.trim_start_matches('\u{feff}').trim() != stored {
            return Err("The key file changed. It has not been removed.");
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: delete the same exclusively held file we just compared, never
        // a second lookup by name. Windows removes this link at handle close.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&disposition).cast(),
                std::mem::size_of_val(&disposition) as u32,
            )
        };
        if ok == 0 {
            return Err(RETAINED);
        }
        Ok(())
    }
}
