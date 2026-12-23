//! The sandbox of Windows, with mandatory integrity labels and no administrator rights: the command
//! runs at low integrity, so it writes only where a low label says it may, and the folders holding
//! credentials carry a label it cannot read past. Programs of normal integrity are not affected.
//! The network is not restricted.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetSecurityDescriptorSacl, SetTokenInformation, TokenIntegrityLevel, ACL, LABEL_SECURITY_INFORMATION,
    SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Low integrity: may write.
const WRITABLE_FOLDER: &str = "S:(ML;OICI;NW;;;LW)";
const WRITABLE_FILE: &str = "S:(ML;;NW;;;LW)";
/// Medium integrity that lower processes can neither read nor write.
const SECRET_FOLDER: &str = "S:(ML;OICI;NRNW;;;ME)";
const SECRET_FILE: &str = "S:(ML;;NRNW;;;ME)";
/// What a folder without a label counts as.
const PLAIN_FOLDER: &str = "S:(ML;OICI;NW;;;ME)";
const SE_GROUP_INTEGRITY: u32 = 0x20;

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

/// The label of a path as SDDL, empty when it has none.
fn label_of(path: &Path) -> String {
    let mut descriptor = null_mut();
    let mut sacl: *mut ACL = null_mut();
    // SAFETY: the path is null-terminated; what the calls allocate is freed with LocalFree.
    unsafe {
        let read = GetNamedSecurityInfoW(
            wide(path).as_ptr(), SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION,
            null_mut(), null_mut(), null_mut(), &mut sacl, &mut descriptor,
        );
        if read != ERROR_SUCCESS {
            return String::new();
        }
        let mut text: *mut u16 = null_mut();
        let mut said = String::new();
        if ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, SDDL_REVISION_1, LABEL_SECURITY_INFORMATION, &mut text, null_mut()) != 0 {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            said = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
        }
        LocalFree(descriptor.cast());
        said
    }
}

fn set_label(path: &Path, sddl: &str) -> Result<(), String> {
    let mut descriptor = null_mut();
    let mut sacl: *mut ACL = null_mut();
    let (mut present, mut defaulted) = (0, 0);
    // SAFETY: the SACL points into the descriptor, which is freed only after its use.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(sddl).as_ptr(), SDDL_REVISION_1, &mut descriptor, null_mut()) == 0 {
            return Err("the label could not be made".into());
        }
        let done = if GetSecurityDescriptorSacl(descriptor, &mut present, &mut sacl, &mut defaulted) == 0 {
            Err("the label could not be read".to_string())
        } else {
            match SetNamedSecurityInfoW(wide(path).as_ptr(), SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, null_mut(), null_mut(), null(), sacl) {
                ERROR_SUCCESS => Ok(()),
                code => Err(format!("{}: Windows error {code}", path.display())),
            }
        };
        LocalFree(descriptor.cast());
        done
    }
}

/// Labelling walks everything below, so it is done once.
fn labelled(path: &Path, sddl: &str) -> Result<(), String> {
    let wanted = sddl.trim_start_matches("S:");
    let have = label_of(path);
    // As Windows writes it back: the same level and policy, whatever the flags of inheritance.
    let level = |s: &str| s.rsplit(';').next().unwrap_or_default().trim_end_matches(')').to_string();
    if !have.is_empty() && level(&have) == level(wanted) && have.contains("NR") == wanted.contains("NR") {
        return Ok(());
    }
    set_label(path, sddl)
}

/// The record of what was made writable, to take it back.
fn record(home: &Path) -> PathBuf {
    home.join(".stabia").join("sandbox-labels.txt")
}

pub(super) fn make_writable(home: &Path, path: &Path) -> Result<(), String> {
    labelled(path, if path.is_dir() { WRITABLE_FOLDER } else { WRITABLE_FILE })?;
    let text = std::fs::read_to_string(record(home)).unwrap_or_default();
    let name = path.display().to_string();
    if !text.lines().any(|l| l == name) {
        let _ = std::fs::create_dir_all(home.join(".stabia"));
        std::fs::write(record(home), format!("{text}{name}\n")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn hide(path: &Path) -> Result<(), String> {
    labelled(path, if path.is_dir() { SECRET_FOLDER } else { SECRET_FILE })
}

/// Gives back the usual label to everything the sandbox made writable.
pub fn restore(home: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for line in std::fs::read_to_string(record(home)).unwrap_or_default().lines() {
        let path = Path::new(line);
        if path.exists() {
            if let Err(e) = set_label(path, PLAIN_FOLDER) {
                problems.push(e);
            }
        }
    }
    if problems.is_empty() {
        let _ = std::fs::remove_file(record(home));
    }
    problems
}

/// Lowers this process, and what it starts, to low integrity. There is no way back.
pub(super) fn lower_self() -> Result<(), String> {
    // SAFETY: the handles and the SID are checked, then released.
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &mut token) == 0 {
            return Err("the process token could not be opened".into());
        }
        let mut sid = null_mut();
        if ConvertStringSidToSidW(wide("S-1-16-4096").as_ptr(), &mut sid) == 0 {
            CloseHandle(token);
            return Err("the low integrity identifier could not be made".into());
        }
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid, Attributes: SE_GROUP_INTEGRITY } };
        let size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + GetLengthSid(sid);
        let set = SetTokenInformation(token, TokenIntegrityLevel, (&label as *const TOKEN_MANDATORY_LABEL).cast(), size);
        LocalFree(sid.cast());
        CloseHandle(token);
        if set == 0 {
            return Err("the process could not be lowered".into());
        }
    }
    Ok(())
}

/// What this process starts ends with it.
pub(super) fn end_children_with_me() -> Result<(), String> {
    // SAFETY: the job handle is deliberately left open: closing it is what ends the job.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job == 0 {
            return Err("no job object".into());
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            return Err("the job object could not be set".into());
        }
    }
    Ok(())
}
