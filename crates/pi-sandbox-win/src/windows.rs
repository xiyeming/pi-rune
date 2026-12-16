//! Windows AppContainer sandbox launch.
//!
//! Grants the AppContainer SID access to only the requested paths (workspace, `~/.pi`, guard
//! extension and permissions file) via `icacls`, then launches pi with `SECURITY_CAPABILITIES`
//! through `CreateProcessW` and `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`. A Job Object with
//! kill-on-close keeps the child tree from outliving the helper.

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, LocalFree, HANDLE, HLOCAL, DUPLICATE_SAME_ACCESS,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{PSID, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_HANDLE,
};
use windows_sys::Win32::System::Environment::SetEnvironmentVariableW;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JobObjectExtendedLimitInformation,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, UpdateProcThreadAttribute, WaitForSingleObject,
    CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES,
    STARTUPINFOEXW,
};

const PROFILE_NAME: &str = "PiRuneSandbox";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn os_wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Standard Windows command-line quoting (CommandLineToArgvW rules).
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|ch| matches!(ch, ' ' | '\t' | '"' | '\n')) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(other);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

struct Spec {
    allow_network: bool,
    cwd: PathBuf,
    temp: Option<PathBuf>,
    grant_rw: Vec<PathBuf>,
    grant_ro: Vec<PathBuf>,
    grant_ro_file: Vec<PathBuf>,
    command: Vec<OsString>,
}

fn parse_args(args: &[OsString]) -> Result<Spec, String> {
    let mut spec = Spec {
        allow_network: false,
        cwd: std::env::current_dir().map_err(|error| error.to_string())?,
        temp: None,
        grant_rw: Vec::new(),
        grant_ro: Vec::new(),
        grant_ro_file: Vec::new(),
        command: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        let mut value = || {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("missing value after {text}"))
        };
        match text.as_ref() {
            "--allow-network" => {
                spec.allow_network = value()?.to_string_lossy() == "1";
            }
            "--cwd" => spec.cwd = PathBuf::from(value()?),
            "--temp" => spec.temp = Some(PathBuf::from(value()?)),
            "--grant-rw" => spec.grant_rw.push(PathBuf::from(value()?)),
            "--grant-ro" => spec.grant_ro.push(PathBuf::from(value()?)),
            "--grant-ro-file" => spec.grant_ro_file.push(PathBuf::from(value()?)),
            "--" => {
                spec.command = iter.cloned().collect();
                break;
            }
            other => return Err(format!("unknown helper argument {other:?}")),
        }
    }
    if spec.command.is_empty() {
        return Err("missing command after --".to_owned());
    }
    Ok(spec)
}

fn last_error(what: &str) -> String {
    let code = unsafe { GetLastError() };
    format!("{what} failed (Win32 error {code})")
}

fn profile_sid() -> Result<(PSID, String), String> {
    let name = wide(PROFILE_NAME);
    let display = wide("pi-rune sandbox");
    let desc = wide("Sandboxed pi child process for pi-rune");
    let mut sid: PSID = std::ptr::null_mut();
    let mut hr = unsafe {
        DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid)
    };
    if hr < 0 || sid.is_null() {
        hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                display.as_ptr(),
                desc.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 || sid.is_null() {
            // The profile may already exist (for example after a crash).
            hr = unsafe {
                DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid)
            };
            if hr < 0 || sid.is_null() {
                return Err(format!("CreateAppContainerProfile failed (HRESULT 0x{:08x})", hr as u32));
            }
        }
    }
    let mut raw: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut raw) } == 0 {
        return Err(last_error("ConvertSidToStringSidW"));
    }
    let mut len = 0usize;
    unsafe {
        while *raw.add(len) != 0 {
            len += 1;
        }
    }
    let sid_text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(raw, len) });
    unsafe { LocalFree(raw as HLOCAL) };
    Ok((sid, sid_text))
}

fn icacls(args: &[String]) -> bool {
    Command::new("icacls")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn grant_dir(path: &Path, sid: &str, rights: &str) -> bool {
    let Some(text) = path.to_str() else { return false };
    icacls(&[
        text.to_owned(),
        "/grant".to_owned(),
        format!("*{sid}:{rights}"),
        "/T".to_owned(),
        "/C".to_owned(),
        "/Q".to_owned(),
    ])
}

fn grant_file(path: &Path, sid: &str, rights: &str) -> bool {
    let Some(text) = path.to_str() else { return false };
    icacls(&[
        text.to_owned(),
        "/grant".to_owned(),
        format!("*{sid}:{rights}"),
        "/C".to_owned(),
        "/Q".to_owned(),
    ])
}

fn remove_grant(path: &Path, sid: &str, recursive: bool) -> bool {
    let Some(text) = path.to_str() else { return false };
    let mut args = vec![
        text.to_owned(),
        "/remove:g".to_owned(),
        format!("*{sid}"),
        "/C".to_owned(),
        "/Q".to_owned(),
    ];
    if recursive {
        args.push("/T".to_owned());
    }
    icacls(&args)
}

fn cleanup(spec: &Spec, sid: &str) {
    for path in &spec.grant_rw {
        let _ = remove_grant(path, sid, true);
    }
    for path in &spec.grant_ro {
        let _ = remove_grant(path, sid, true);
    }
    for path in &spec.grant_ro_file {
        let _ = remove_grant(path, sid, false);
    }
}

fn duplicate_std(kind: STD_HANDLE, name: &str) -> Result<HANDLE, String> {
    let source = unsafe { GetStdHandle(kind) };
    if source.is_null() || source == INVALID_HANDLE_VALUE {
        return Err(format!("helper has no {name} handle"));
    }
    let mut target: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            source,
            GetCurrentProcess(),
            &mut target,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(last_error(&format!("DuplicateHandle({name})")));
    }
    Ok(target)
}

fn capability_sids() -> Vec<PSID> {
    let mut out = Vec::new();
    // internetClient + privateNetworkClientServer
    for text in ["S-1-15-3-1", "S-1-15-3-2"] {
        let wide_text = wide(text);
        let mut sid: PSID = std::ptr::null_mut();
        if unsafe { ConvertStringSidToSidW(wide_text.as_ptr(), &mut sid) } != 0 && !sid.is_null() {
            out.push(sid);
        }
    }
    out
}

fn set_env(name: &str, value: &str) {
    let name = wide(name);
    let value = wide(value);
    unsafe {
        SetEnvironmentVariableW(name.as_ptr(), value.as_ptr());
    }
}

pub fn run(args: &[OsString]) -> i32 {
    match run_inner(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("pi-sandbox-win: {error}");
            1
        }
    }
}

fn run_inner(args: &[OsString]) -> Result<i32, String> {
    let spec = parse_args(args)?;
    let (app_sid, sid_text) = profile_sid()?;
    let mut granted = true;
    for path in &spec.grant_rw {
        if !grant_dir(path, &sid_text, "(OI)(CI)M") {
            granted = false;
            break;
        }
    }
    if granted {
        for path in &spec.grant_ro {
            if !grant_dir(path, &sid_text, "(OI)(CI)RX") {
                granted = false;
                break;
            }
        }
    }
    if granted {
        for path in &spec.grant_ro_file {
            if !grant_file(path, &sid_text, "R") {
                granted = false;
                break;
            }
        }
    }
    if !granted {
        cleanup(&spec, &sid_text);
        return Err("icacls failed to grant the AppContainer access to the sandbox paths".to_owned());
    }
    let result = launch_child(&spec, app_sid);
    cleanup(&spec, &sid_text);
    result
}

fn launch_child(spec: &Spec, app_sid: PSID) -> Result<i32, String> {
    let stdin = duplicate_std(STD_INPUT_HANDLE, "stdin")?;
    let stdout = duplicate_std(STD_OUTPUT_HANDLE, "stdout")?;
    let stderr = duplicate_std(STD_ERROR_HANDLE, "stderr")?;
    let close_std = || {
        unsafe {
            CloseHandle(stdin);
            CloseHandle(stdout);
            CloseHandle(stderr);
        }
    };
    if let Some(temp) = &spec.temp {
        std::fs::create_dir_all(temp).map_err(|error| format!("{}: {error}", temp.display()))?;
        if let Some(text) = temp.to_str() {
            set_env("TEMP", text);
            set_env("TMP", text);
            set_env("TMPDIR", text);
        }
    }
    let cap_sids = if spec.allow_network { capability_sids() } else { Vec::new() };
    let mut cap_attrs: Vec<SID_AND_ATTRIBUTES> = cap_sids
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES { Sid: *sid, Attributes: 0x4 })
        .collect();
    let mut sec_caps = SECURITY_CAPABILITIES {
        AppContainerSid: app_sid,
        Capabilities: if cap_attrs.is_empty() {
            std::ptr::null_mut()
        } else {
            cap_attrs.as_mut_ptr()
        },
        CapabilityCount: cap_attrs.len() as u32,
        Reserved: 0,
    };
    let mut size: usize = 0;
    unsafe {
        let _ = InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
    }
    if size == 0 {
        close_std();
        return Err("InitializeProcThreadAttributeList returned no size".to_owned());
    }
    let mut attr_buf: Vec<usize> = vec![0; size.div_ceil(std::mem::size_of::<usize>())];
    let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    if unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut size) } == 0 {
        close_std();
        return Err(last_error("InitializeProcThreadAttributeList"));
    }
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            &sec_caps as *const SECURITY_CAPABILITIES as *const c_void,
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if updated == 0 {
        let error = last_error("UpdateProcThreadAttribute");
        unsafe { DeleteProcThreadAttributeList(attr_list) };
        close_std();
        return Err(error);
    }

    let command_line = spec
        .command
        .iter()
        .map(|arg| quote_arg(&arg.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    let mut cmd_wide = wide(&command_line);
    let cwd_wide = os_wide(spec.cwd.as_os_str());
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin;
    startup.StartupInfo.hStdOutput = stdout;
    startup.StartupInfo.hStdError = stderr;
    startup.lpAttributeList = attr_list;

    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmd_wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
            std::ptr::null(),
            cwd_wide.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    };
    unsafe { DeleteProcThreadAttributeList(attr_list) };
    close_std();
    if created == 0 {
        return Err(last_error("CreateProcessW(AppContainer)"));
    }

    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if !job.is_null() {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            AssignProcessToJobObject(job, process.hProcess);
            ResumeThread(process.hThread);
        }
    }
    unsafe {
        WaitForSingleObject(process.hProcess, INFINITE);
    }
    let mut code: u32 = 0;
    unsafe {
        GetExitCodeProcess(process.hProcess, &mut code);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        if !job.is_null() {
            CloseHandle(job);
        }
    }
    let _ = &mut sec_caps;
    let _ = &mut cap_attrs;
    let _ = &cap_sids;
    Ok(code as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_windows_arguments() {
        assert_eq!(quote_arg("pi"), "pi");
        assert_eq!(quote_arg("hello world"), "\"hello world\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("C:\\Program Files\\pi\\"), "\"C:\\Program Files\\pi\\\\\"");
    }

    #[test]
    fn parses_helper_arguments() {
        let args: Vec<OsString> = [
            "--allow-network", "1", "--cwd", "C:\\work", "--grant-rw", "C:\\work", "--",
            "pi.exe", "--mode", "rpc",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let spec = parse_args(&args).expect("spec");
        assert!(spec.allow_network);
        assert_eq!(spec.cwd, PathBuf::from("C:\\work"));
        assert_eq!(spec.grant_rw, vec![PathBuf::from("C:\\work")]);
        assert_eq!(spec.command.len(), 3);
        assert_eq!(spec.command[0], OsString::from("pi.exe"));
    }
}
