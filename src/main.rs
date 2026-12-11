//! Native launcher of an XFileConverter folder (`xfc-cli.exe`).
//!
//! It has no logic of its own: it finds the folder from its own path, reads
//! `state/launch.ptr` (written by the manager), and starts the Python launcher:
//!
//! ```text
//! <python> -I -c "<launch shim>" <core src> <manager src> -- <entry id> <args…>
//! ```
//!
//! with `XFC_ROOT` set. The pointer file is a header line, the interpreter, core `src` and
//! manager `src` (relative to the folder unless absolute), then `entry <launcher> <entry id>`
//! lines; the stub picks the entry id by its own file name. See xfc-docs
//! `design/distribution.md` (P4, P5) and the launcher design in xfc-manager.
//!
//! On Windows the stub waits for the launcher and passes its exit code on; Ctrl+C is left to
//! the child, and a job object ends the child if the stub is killed. Elsewhere it `exec`s
//! (the folders there use a shell script; the Unix path exists for tests).

#![cfg_attr(feature = "windowed", windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const SHIM: &str = "import sys;sys.path[0:0]=[sys.argv.pop(1),sys.argv.pop(1)];\
                    from xfc_manager.launch import main;main()";
const DOCS: &str = "https://xfileconverter.github.io/xfc-docs/modules/";

struct Pointer {
    python: PathBuf,
    core: PathBuf,
    manager: PathBuf,
    entries: Vec<(String, String)>, // (launcher name, entry id)
}

fn resolve(root: &Path, stored: &str) -> PathBuf {
    let p = PathBuf::from(stored.replace('/', std::path::MAIN_SEPARATOR_STR));
    if p.is_absolute() { p } else { root.join(p) }
}

fn parse_pointer(root: &Path, text: &str) -> Option<Pointer> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    if lines.len() < 4 || lines[1..4].iter().any(|l| l.trim().is_empty()) {
        return None;
    }
    let entries = lines[4..]
        .iter()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            match (parts.next(), parts.next(), parts.next()) {
                (Some("entry"), Some(name), Some(id)) => Some((name.to_string(), id.to_string())),
                _ => None,
            }
        })
        .collect();
    Some(Pointer {
        python: resolve(root, lines[1].trim()),
        core: resolve(root, lines[2].trim()),
        manager: resolve(root, lines[3].trim()),
        entries,
    })
}

/// The folder and the launcher name (file stem) of this executable.
fn locate() -> Result<(PathBuf, String), String> {
    let exe = std::env::current_exe().map_err(|e| format!("can't find my own path: {e}"))?;
    // symlinks matter on Unix; on Windows, canonicalize would add a \\?\ prefix
    #[cfg(not(windows))]
    let exe = exe.canonicalize().unwrap_or(exe);
    let name = exe
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or("my own file name is unreadable")?;
    let root = exe
        .parent()
        .ok_or("my own folder is unknown")?
        .to_path_buf();
    Ok((root, name))
}

fn command(root: &Path, name: &str) -> Result<Command, String> {
    let ptr_file = root.join("state").join("launch.ptr");
    let damaged = || {
        format!(
            "{} is missing or damaged. See \"Repairing a folder\" in {DOCS}",
            ptr_file.display()
        )
    };
    let text = std::fs::read_to_string(&ptr_file).map_err(|_| damaged())?;
    let ptr = parse_pointer(root, &text).ok_or_else(damaged)?;
    let entry = ptr
        .entries
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, id)| id.clone())
        .ok_or_else(|| format!("{} names no entry point for {name}", ptr_file.display()))?;
    let python = if cfg!(feature = "windowed") {
        let w = ptr.python.with_file_name("pythonw.exe");
        if w.is_file() { w } else { ptr.python }
    } else {
        ptr.python
    };
    let mut cmd = Command::new(python);
    cmd.arg("-I")
        .arg("-c")
        .arg(SHIM)
        .arg(&ptr.core)
        .arg(&ptr.manager)
        .arg("--")
        .arg(&entry);
    cmd.args(std::env::args_os().skip(1).collect::<Vec<OsString>>());
    cmd.env("XFC_ROOT", root);
    Ok(cmd)
}

fn report(message: &str) {
    #[cfg(all(windows, feature = "windowed"))]
    win::message_box(message);
    #[cfg(not(all(windows, feature = "windowed")))]
    eprintln!("xfc: {message}");
}

fn main() -> ExitCode {
    let result = locate()
        .and_then(|(root, name)| command(&root, &name))
        .and_then(run);
    match result {
        Ok(code) => code,
        Err(message) => {
            report(&message);
            ExitCode::from(1)
        }
    }
}

#[cfg(not(windows))]
fn run(mut cmd: Command) -> Result<ExitCode, String> {
    use std::os::unix::process::CommandExt;
    let err = cmd.exec(); // only returns on failure
    Err(format!("can't start {:?}: {err}", cmd.get_program()))
}

#[cfg(windows)]
fn run(mut cmd: Command) -> Result<ExitCode, String> {
    win::ignore_ctrl_c();
    let job = win::kill_on_close_job();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("can't start {:?}: {e}", cmd.get_program()))?;
    if let Some(job) = job {
        win::assign(job, &child);
    }
    let status = child
        .wait()
        .map_err(|e| format!("waiting for the launcher failed: {e}"))?;
    // Windows exit codes are 32 bits; ExitCode::from takes a u8, so exit directly
    std::process::exit(status.code().unwrap_or(1));
}

#[cfg(windows)]
mod win {
    //! The few Win32 calls the stub needs, declared by hand (no dependencies).
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut core::ffi::c_void;
    type Bool = i32;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimit {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        counts: [u64; 6],
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimit {
        basic: BasicLimit,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> Bool>,
            add: Bool,
        ) -> Bool;
        fn CreateJobObjectW(attributes: *const core::ffi::c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const core::ffi::c_void,
            len: u32,
        ) -> Bool;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
    }

    unsafe extern "system" fn handled(_ctrl_type: u32) -> Bool {
        1 // the child got the same Ctrl+C / Ctrl+Break and decides; the stub keeps waiting
    }

    pub fn ignore_ctrl_c() {
        // a handler, not SetConsoleCtrlHandler(NULL, TRUE): that would be inherited by the child
        unsafe { SetConsoleCtrlHandler(Some(handled), 1) };
    }

    pub fn kill_on_close_job() -> Option<Handle> {
        unsafe {
            let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info = ExtendedLimit::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const ExtendedLimit as *const core::ffi::c_void,
                core::mem::size_of::<ExtendedLimit>() as u32,
            );
            if ok == 0 { None } else { Some(job) }
        }
    }

    pub fn assign(job: Handle, child: &std::process::Child) {
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as Handle) };
    }

    #[cfg(feature = "windowed")]
    pub fn message_box(text: &str) {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(hwnd: Handle, text: *const u16, caption: *const u16, flags: u32) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide("XFileConverter"));
        unsafe { MessageBoxW(core::ptr::null_mut(), t.as_ptr(), c.as_ptr(), 0x10) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_parsing() {
        let root = Path::new("root");
        let text = "# header\r\nruntime/python-3.13.18/python.exe\r\nmodules/xfc/core/0.4.0/src\r\n\
                    /abs/manager/src\r\nentry xfc-cli entry.cli\r\nentry xfc-gui entry.gui\r\n";
        let p = parse_pointer(root, text).unwrap();
        assert_eq!(
            p.python,
            root.join("runtime")
                .join("python-3.13.18")
                .join("python.exe")
        );
        assert_eq!(
            p.core,
            root.join("modules")
                .join("xfc")
                .join("core")
                .join("0.4.0")
                .join("src")
        );
        if cfg!(not(windows)) {
            assert_eq!(p.manager, PathBuf::from("/abs/manager/src"));
        }
        assert_eq!(
            p.entries[1],
            ("xfc-gui".to_string(), "entry.gui".to_string())
        );
        assert!(parse_pointer(root, "# header\nonly\ntwo\n").is_none());
        assert!(parse_pointer(root, "# header\na\n\nc\n").is_none());
    }
}
