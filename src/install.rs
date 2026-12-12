//! Notepad puts itself on the computer, and takes itself off again. No other program is needed.
//!
//! **The setup window.** A copy of the program with `setup` in its name (`notepad-rs-setup.exe`), or
//! `notepad-rs.exe --setup`, opens a small window instead of the editor: Install, Replace Windows
//! Notepad (and put it back), Uninstall. It installs for the one user.
//!
//! **The command line**, for scripts and deployment tools:
//!
//! ```text
//! notepad-rs.exe --install   [--all-users] [--system-notepad] [--quiet]
//! notepad-rs.exe --uninstall [--all-users] [--quiet]
//! ```
//!
//! - For the one user (the default) it goes to `%LOCALAPPDATA%\Programs\notepad-rs`, with everything in
//!   HKEY_CURRENT_USER: no administrator is needed.
//! - `--all-users` puts it in `%ProgramFiles%\notepad-rs`, with everything in HKEY_LOCAL_MACHINE. That
//!   needs an administrator: without `--quiet` Windows asks for one, with it the exit code is 5.
//! - `--system-notepad` also makes it the Notepad that Windows starts. The redirect of `notepad.exe` is
//!   one value of the machine's: for that value alone Windows asks for an administrator.
//! - `--quiet` shows nothing. What was done goes to stdout and to `%TEMP%\notepad-rs-install.log`.
//!
//! Exit codes: 0 done, 1 failed, 2 the command line is wrong, 5 an administrator is needed.
//!
//! What is installed: the program, a Start menu shortcut, "Open with" for text files, `notepad-rs` for
//! Win+R, its place in Windows' "Default apps" page (where the user can choose it for text files: a
//! program may not make itself the default), and the entry in Settings > Apps that removes it again.
//! Removing it puts Windows Notepad back
//! first (if that fails, nothing is removed: a redirect to a program that is gone would leave Windows
//! with no Notepad at all), closes the Notepads that are open (they keep their notes and never ask),
//! and leaves the notes and the settings where they are.
//!
//! With NOTEPAD_RS_PROFILE set this is a rehearsal: the folder and the shortcut carry the profile's
//! name, every registry value goes under the profile's own key instead of where Windows looks, and
//! "all users" is a folder under %LOCALAPPDATA%\Machine. The tests run that way, as an installation is
//! not something to try out on the real thing.

use super::*;
use jumplist::{Com, Guid, vt};
use std::path::{Path, PathBuf};

const DONE: i32 = 0;
const FAILED: i32 = 1;
const BAD_ARGS: i32 = 2;
const NEEDS_ADMIN: i32 = 5;

const EXTENSIONS: [&str; 4] = [".txt", ".log", ".ini", ".md"];
const CLASSES: &str = "Software\\Classes\\";
const APP_PATHS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\";
const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\";
const REDIRECT: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\notepad.exe";
const USAGE: &str = "notepad-rs.exe --install [--all-users] [--system-notepad] [--quiet]\nnotepad-rs.exe --uninstall [--all-users] [--quiet]\nnotepad-rs.exe --setup\n";

/// Where Windows keeps the programs that can be chosen as a default (for its "Default apps" page).
const REGISTERED: &str = "Software\\RegisteredApplications";

const CLSID_LINK: Guid = Guid(0x00021401, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_LINK: Guid = Guid(0x000214f9, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_FILE: Guid = Guid(0x0000010b, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

enum Fail {
    /// An administrator is needed, and nobody has been asked yet.
    Admin,
    /// Windows asked for one, and the answer was no.
    Declined,
    Other(String),
}

/// A part of the registry: everything is written under `base` of `root`.
struct Reg {
    root: HKEY,
    base: String,
}

impl Reg {
    fn key(&self, path: &str) -> Vec<u16> {
        w(&format!("{}{}", self.base, path))
    }

    fn set(&self, path: &str, name: &str, ty: REG_VALUE_TYPE, data: &[u8]) -> Result<(), Fail> {
        let r = unsafe {
            RegSetKeyValueW(self.root, self.key(path).as_ptr(), w(name).as_ptr(), ty, data.as_ptr() as *const c_void, data.len() as u32)
        };
        match r {
            0 => Ok(()),
            5 => Err(Fail::Admin),
            e => Err(Fail::Other(format!("The registry refused {path} (error {e})."))),
        }
    }

    fn text(&self, path: &str, name: &str, value: &str) -> Result<(), Fail> {
        let v = w(value);
        self.set(path, name, REG_SZ, unsafe { core::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) })
    }

    fn number(&self, path: &str, name: &str, value: u32) -> Result<(), Fail> {
        self.set(path, name, REG_DWORD, &value.to_le_bytes())
    }

    fn get(&self, path: &str, name: &str) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut cb = 2048u32;
        let r = unsafe {
            RegGetValueW(
                self.root,
                self.key(path).as_ptr(),
                w(name).as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut cb,
            )
        };
        (r == 0).then(|| String::from_utf16_lossy(&buf[..unsafe { wlen(buf.as_ptr()) }]))
    }

    /// Take a key away with all that is under it. A key that is not there is no error.
    fn remove(&self, path: &str) -> Result<(), Fail> {
        match unsafe { RegDeleteTreeW(self.root, self.key(path).as_ptr()) } {
            0 | 2 | 3 => Ok(()),
            5 => Err(Fail::Admin),
            e => Err(Fail::Other(format!("{path} could not be removed (error {e})."))),
        }
    }

    fn remove_value(&self, path: &str, name: &str) -> Result<(), Fail> {
        match unsafe { RegDeleteKeyValueW(self.root, self.key(path).as_ptr(), w(name).as_ptr()) } {
            0 | 2 | 3 => Ok(()),
            5 => Err(Fail::Admin),
            e => Err(Fail::Other(format!("{path} could not be changed (error {e})."))),
        }
    }
}

struct Plan {
    all: bool,
    system: bool,
    /// Nobody is there to answer: Windows must not ask for an administrator.
    quiet: bool,
    rehearsal: bool,
    /// `notepad-rs`, or `notepad-rs-<profile>` for a rehearsal.
    name: String,
    /// The folder the program goes in.
    dir: PathBuf,
    /// The Start menu shortcut.
    menu: PathBuf,
    /// The registry of who it is installed for: the user's, or the machine's.
    scope: Reg,
    /// The machine's, where the redirect of notepad.exe is.
    machine: Reg,
}

impl Plan {
    fn exe(&self) -> PathBuf {
        self.dir.join("notepad-rs.exe")
    }
}

/// The profile of a rehearsal, and the name things carry: `notepad-rs`, or `notepad-rs-<profile>`.
fn naming() -> (Option<String>, String) {
    let profile = std::env::var("NOTEPAD_RS_PROFILE").ok().filter(|p| !p.is_empty());
    let name = match &profile {
        Some(p) => format!("notepad-rs-{p}"),
        None => "notepad-rs".to_string(),
    };
    (profile, name)
}

/// The registry of the machine or of the user; for a rehearsal, a key of the profile's that stands for it.
fn registry(machine: bool) -> Reg {
    match naming() {
        (Some(_), name) => {
            Reg { root: HKEY_CURRENT_USER, base: format!("Software\\{name}\\Install\\{}\\", if machine { "Machine" } else { "User" }) }
        }
        _ => Reg { root: if machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER }, base: String::new() },
    }
}

fn plan(all: bool, system: bool, quiet: bool) -> Result<Plan, Fail> {
    let (profile, name) = naming();
    let folder = |var: &str| {
        std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| Fail::Other(format!("%{var}% is not set.")))
    };
    let (dir, menu) = if all {
        match &profile {
            // a rehearsal has its machine in a folder of its own: never Program Files
            Some(_) => {
                let machine = folder("LOCALAPPDATA")?.join("Machine");
                (machine.join("Program Files").join(&name), machine.join("ProgramData"))
            }
            None => (folder("ProgramFiles")?.join(&name), folder("ProgramData")?),
        }
    } else {
        (folder("LOCALAPPDATA")?.join("Programs").join(&name), folder("APPDATA")?)
    };
    let menu = menu.join("Microsoft\\Windows\\Start Menu\\Programs").join(format!("{name}.lnk"));
    Ok(Plan { all, system, quiet, rehearsal: profile.is_some(), name, dir, menu, scope: registry(all), machine: registry(true) })
}

fn show(p: &Path) -> String {
    p.display().to_string()
}

fn wide(p: &Path) -> Vec<u16> {
    show(p).encode_utf16().collect()
}

/// Is `value` (a path, or a path in quotes) this file?
fn points_at(value: &str, exe: &Path) -> bool {
    let a: Vec<u16> = value.trim().trim_matches('"').encode_utf16().collect();
    eq_path(&a, &wide(exe))
}

fn io(all: bool, what: &str, e: std::io::Error) -> Fail {
    // (where an administrator is needed, being refused means there was none)
    if all && e.kind() == std::io::ErrorKind::PermissionDenied { Fail::Admin } else { Fail::Other(format!("{what}: {e}")) }
}

/// Where an older copy is put when it can't be written over.
fn aside(exe: &Path, n: u32) -> PathBuf {
    exe.with_file_name(format!("notepad-rs.old{n}.exe"))
}

/// Copy the program to `to`. A Notepad that is running from there can't be written over, but it can be
/// moved aside: it goes on as it is, and the next one started is the new one.
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    for n in 0..8 {
        let _ = std::fs::remove_file(aside(to, n)); // (those no longer running)
    }
    let done = match std::fs::copy(from, to) {
        Ok(_) => Ok(()),
        Err(e) if to.exists() => {
            let spare = (0..8).map(|n| aside(to, n)).find(|a| !a.exists()).ok_or(e)?;
            std::fs::rename(to, &spare)?;
            std::fs::copy(from, to).map(|_| ())
        }
        Err(e) => Err(e),
    };
    if done.is_ok() {
        // A copy takes the "this came from the Internet" mark of a downloaded setup along with it, and
        // Windows would then warn about the installed program each time it is started. Whoever ran the
        // setup has said yes to it already: the installed copy is the same file, unmarked.
        let mut mark = to.as_os_str().to_owned();
        mark.push(":Zone.Identifier");
        let _ = std::fs::remove_file(mark);
    }
    done
}

/// Write the shortcut `lnk` that starts `exe`.
fn shortcut(exe: &Path, lnk: &Path) -> Result<(), String> {
    type SetText = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
    unsafe {
        let co_init: unsafe extern "system" fn(*const c_void, u32) -> i32 =
            transmute(sys_proc("ole32.dll", b"CoInitializeEx\0").ok_or("no COM")?);
        let create: jumplist::Create = transmute(sys_proc("ole32.dll", b"CoCreateInstance\0").ok_or("no COM")?);
        co_init(null(), 2);
        let link = jumplist::make(create, &CLSID_LINK, &IID_LINK).ok_or("The shell makes no shortcuts.")?;
        let set_path: SetText = vt(link.0, 20);
        let set_tip: SetText = vt(link.0, 7);
        if set_path(link.0, w(&show(exe)).as_ptr()) < 0 {
            return Err("The shortcut took no path.".into());
        }
        set_tip(link.0, w("A fast Notepad that never asks to save").as_ptr());
        let query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 = vt(link.0, 0);
        let mut file = Com(null_mut());
        if query(link.0, &IID_FILE, &mut file.0) < 0 || file.0.is_null() {
            return Err("The shortcut can't be saved.".into());
        }
        let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 = vt(file.0, 6);
        let hr = save(file.0, w(&show(lnk)).as_ptr(), 1);
        if hr < 0 {
            return Err(format!("The shortcut could not be written ({hr:#x})."));
        }
    }
    Ok(())
}

/// The version that is installed, if one is.
fn installed(p: &Plan) -> Option<String> {
    p.scope.get(&format!("{UNINSTALL}{}", p.name), "DisplayVersion").filter(|_| p.exe().is_file())
}

/// Does `notepad.exe` start this program?
fn replaced(p: &Plan) -> bool {
    p.machine.get(REDIRECT, "Debugger").is_some_and(|d| points_at(&d, &p.exe()))
}

/// Make every program that starts `notepad.exe` get this one (`on`), or stop doing so. It is one value
/// of the machine's. Where it can't be written, Windows asks for an administrator, who changes that
/// value and nothing else: the rest is the user's own and is done as the user.
fn redirect(p: &Plan, on: bool) -> Result<(), Fail> {
    let exe = p.exe();
    let direct = if on {
        p.machine.text(REDIRECT, "Debugger", &format!("\"{}\"", show(&exe)))
    } else if replaced(p) {
        p.machine.remove_value(REDIRECT, "Debugger")
    } else {
        Ok(())
    };
    match direct {
        Err(Fail::Admin) if !p.quiet && !p.all => {
            match elevated(&format!("--redirect {} \"{}\"", if on { "on" } else { "off" }, show(&exe))) {
                Some(DONE) => Ok(()),
                Some(_) => Err(Fail::Other("The redirect of notepad.exe could not be changed.".into())),
                None => Err(Fail::Declined),
            }
        }
        other => other,
    }
}

/// `--redirect on|off <program>`: the one thing the administrator is asked for. The exit code.
fn redirect_only(on: bool, exe: &str) -> i32 {
    let exe = Path::new(exe);
    let machine = registry(true);
    // never to notepad.exe itself, which would be a redirect to itself, and never to nothing
    let ours = exe.is_absolute() && exe.file_name().is_some_and(|n| !n.eq_ignore_ascii_case("notepad.exe"));
    let done = if !ours {
        Err(Fail::Other(String::new()))
    } else if on {
        if exe.is_file() { machine.text(REDIRECT, "Debugger", &format!("\"{}\"", show(exe))) } else { Err(Fail::Other(String::new())) }
    } else if machine.get(REDIRECT, "Debugger").is_some_and(|d| points_at(&d, exe)) {
        machine.remove_value(REDIRECT, "Debugger")
    } else {
        Ok(())
    };
    match done {
        Ok(()) => DONE,
        Err(Fail::Admin) => NEEDS_ADMIN,
        Err(_) => FAILED,
    }
}

/// Give Windows its Notepad back: the redirect and Win+R's `notepad`, where they are this program's.
fn give_back(p: &Plan, said: &mut String) -> Result<(), Fail> {
    let (exe, s) = (p.exe(), &p.scope);
    if replaced(p) {
        redirect(p, false)?;
        said.push_str("system Notepad: no longer\n");
    }
    let (paths, kept) = (format!("{APP_PATHS}notepad.exe"), format!("Software\\{}\\AppPathsBackup", p.name));
    if s.get(&paths, "").is_some_and(|d| points_at(&d, &exe)) {
        match s.get(&kept, "Default") {
            Some(old) => {
                s.text(&paths, "", &old)?;
                match s.get(&kept, "Path") {
                    Some(dir) => s.text(&paths, "Path", &dir)?,
                    None => s.remove_value(&paths, "Path")?,
                }
            }
            None => s.remove(&paths)?,
        }
        s.remove(&kept)?;
    }
    Ok(())
}

fn install(p: &Plan, said: &mut String) -> Result<(), Fail> {
    let me = std::env::current_exe().map_err(|e| Fail::Other(format!("Where am I? {e}")))?;
    let exe = p.exe();
    let admin = p.all && !p.rehearsal;
    std::fs::create_dir_all(&p.dir).map_err(|e| io(admin, "The folder could not be made", e))?;
    if !eq_path(&wide(&me), &wide(&exe)) {
        put(&me, &exe).map_err(|e| io(admin, "The program could not be copied", e))?;
    }
    said.push_str(&format!("program: {}\n", show(&exe)));

    if let Some(dir) = p.menu.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io(admin, "The Start menu could not be written to", e))?;
    }
    shortcut(&exe, &p.menu).map_err(Fail::Other)?;
    said.push_str(&format!("shortcut: {}\n", show(&p.menu)));

    // "Open with" for text files
    let s = &p.scope;
    let open = format!("\"{}\" \"%1\"", show(&exe));
    let app = format!("{CLASSES}Applications\\notepad-rs.exe");
    s.text(&format!("{app}\\shell\\open\\command"), "", &open)?;
    s.text(&app, "FriendlyAppName", "Notepad (Rust)")?;
    s.text(&format!("{CLASSES}NotepadRs.Text"), "", "Text Document")?;
    s.text(&format!("{CLASSES}NotepadRs.Text\\shell\\open\\command"), "", &open)?;
    s.text(&format!("{CLASSES}NotepadRs.Text\\DefaultIcon"), "", &format!("\"{}\",0", show(&exe)))?;
    for ext in EXTENSIONS {
        s.text(&format!("{app}\\SupportedTypes"), ext, "")?;
        s.set(&format!("{CLASSES}{ext}\\OpenWithProgids"), "NotepadRs.Text", REG_NONE, &[])?;
    }
    // Win+R
    s.text(&format!("{APP_PATHS}notepad-rs.exe"), "", &show(&exe))?;
    // and Windows' "Default apps" page, where the user can choose it for text files (a program may
    // not make itself the default: only the user can)
    let can = format!("Software\\{}\\Capabilities", p.name);
    s.text(&can, "ApplicationName", "notepad-rs")?;
    s.text(&can, "ApplicationDescription", "A fast Notepad that never asks to save")?;
    for ext in EXTENSIONS {
        s.text(&format!("{can}\\FileAssociations"), ext, "NotepadRs.Text")?;
    }
    s.text(REGISTERED, &p.name, &can)?;
    // Settings > Apps
    let u = format!("{UNINSTALL}{}", p.name);
    let scope = if p.all { " --all-users" } else { "" };
    s.text(&u, "DisplayName", "notepad-rs")?;
    s.text(&u, "DisplayVersion", update::VERSION)?;
    s.text(&u, "Publisher", "PhoenixxLabs")?;
    s.text(&u, "URLInfoAbout", "https://phoenixxlabs.com/notepad")?;
    s.text(&u, "InstallLocation", &show(&p.dir))?;
    s.text(&u, "DisplayIcon", &show(&exe))?;
    s.text(&u, "UninstallString", &format!("\"{}\" --uninstall{scope}", show(&exe)))?;
    s.text(&u, "QuietUninstallString", &format!("\"{}\" --uninstall{scope} --quiet", show(&exe)))?;
    s.number(&u, "NoModify", 1)?;
    s.number(&u, "NoRepair", 1)?;
    s.number(&u, "EstimatedSize", std::fs::metadata(&exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0))?;
    said.push_str(&format!("registered for: {}\n", if p.all { "all users" } else { "this user" }));

    if p.system {
        replace_notepad(p, said)?;
    }
    Ok(())
}

fn replace_notepad(p: &Plan, said: &mut String) -> Result<(), Fail> {
    let exe = p.exe();
    let s = &p.scope;
    // every program that starts notepad.exe gets this one (first: it is the part that can be refused)
    redirect(p, true)?;
    // and `notepad` in Win+R, keeping what it was
    let (paths, kept) = (format!("{APP_PATHS}notepad.exe"), format!("Software\\{}\\AppPathsBackup", p.name));
    if s.get(&kept, "Default").is_none()
        && let Some(old) = s.get(&paths, "").filter(|old| !points_at(old, &exe))
    {
        s.text(&kept, "Default", &old)?;
        if let Some(dir) = s.get(&paths, "Path") {
            s.text(&kept, "Path", &dir)?;
        }
    }
    s.text(&paths, "", &show(&exe))?;
    s.text(&paths, "Path", &show(&p.dir))?;
    said.push_str("system Notepad: yes\n");
    Ok(())
}

/// Ask every Notepad that runs from `exe` to close, and wait for them (a few seconds at most). Nothing
/// is lost by it: a Notepad that closes keeps every note in its session, and never asks.
fn close_running(exe: &Path) {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject};
    let (cls, want) = (w("NotepadRs"), wide(exe));
    unsafe {
        let mut windows = Vec::new();
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, cls.as_ptr(), null());
            if h.is_null() {
                break;
            }
            windows.push(h);
        }
        let mut closing: Vec<HANDLE> = Vec::new();
        for h in windows {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == 0 || pid == GetCurrentProcessId() {
                continue;
            }
            // (to ask where it runs from, and to wait for it)
            let process = OpenProcess(0x0010_1000, 0, pid);
            if process.is_null() {
                continue;
            }
            let mut name = [0u16; 1024];
            let mut n = 1024u32;
            if QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut n) != 0 && eq_path(&name[..n as usize], &want) {
                PostMessageW(h, WM_CLOSE, 0, 0);
                closing.push(process);
            } else {
                CloseHandle(process);
            }
        }
        let until = GetTickCount64() + 8000;
        for process in closing {
            WaitForSingleObject(process, until.saturating_sub(GetTickCount64()) as u32);
            CloseHandle(process);
        }
    }
}

fn uninstall(p: &Plan, said: &mut String) -> Result<(), Fail> {
    let exe = p.exe();
    let s = &p.scope;
    // Windows gets its Notepad back before anything is removed: if that can't be done, nothing is.
    give_back(p, said)?;
    s.remove(&format!("{CLASSES}Applications\\notepad-rs.exe"))?;
    s.remove(&format!("{CLASSES}NotepadRs.Text"))?;
    for ext in EXTENSIONS {
        s.remove_value(&format!("{CLASSES}{ext}\\OpenWithProgids"), "NotepadRs.Text")?;
    }
    s.remove(&format!("{APP_PATHS}notepad-rs.exe"))?;
    s.remove_value(REGISTERED, &p.name)?;
    s.remove(&format!("Software\\{}\\Capabilities", p.name))?;
    s.remove(&format!("{UNINSTALL}{}", p.name))?;
    let admin = p.all && !p.rehearsal;
    match std::fs::remove_file(&p.menu) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(admin, "The shortcut could not be removed", e)),
        _ => {}
    }
    if !p.rehearsal {
        jumplist::clear(); // the taskbar's list of this program
    }
    // The program: its own files and no others, and the folder if that leaves it empty.
    close_running(&exe);
    let me = std::env::current_exe().ok();
    let inside = me.as_ref().and_then(|m| m.parent()).is_some_and(|d| eq_path(&wide(d), &wide(&p.dir)));
    if inside {
        // (this is one of them and is running: a command prompt does it a moment after it has ended)
        use std::os::windows::process::CommandExt;
        let line = format!(
            "/d /c ping -n 3 127.0.0.1 >nul & del /f /q \"{}\" \"{}\" & rmdir \"{}\"",
            show(&exe),
            show(&p.dir.join("notepad-rs.old?.exe")),
            show(&p.dir)
        );
        let away = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let _ = std::process::Command::new("cmd.exe")
            .raw_arg(line)
            .current_dir(away)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn();
    } else {
        // (a Notepad that has just closed, or its spell checker, may hold the file a moment longer)
        let mut tries = 30;
        loop {
            match std::fs::remove_file(&exe) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) if tries > 0 => {
                    tries -= 1;
                    unsafe { Sleep(100) };
                }
                Err(e) => return Err(io(admin, "notepad-rs is still open. Close it and uninstall again", e)),
                Ok(()) => break,
            }
        }
        for n in 0..8 {
            let _ = std::fs::remove_file(aside(&exe, n));
        }
        let _ = std::fs::remove_dir(&p.dir);
    }
    said.push_str(&format!("removed: {}\n", show(&p.dir)));
    Ok(())
}

/// Start this again as an administrator (Windows asks), and wait for it. Its exit code, or None if
/// nobody said yes.
fn elevated(args: &str) -> Option<i32> {
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    let exe = w(&show(&std::env::current_exe().ok()?));
    let (verb, args) = (w("runas"), w(&format!("{args} --elevated")));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        // (the setup window goes on painting while Windows asks)
        while MsgWaitForMultipleObjects(1, &info.hProcess, 0, INFINITE, QS_ALLINPUT) != WAIT_OBJECT_0 {
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Some(code as i32)
    }
}

/// Open the page of Windows' settings where this program can be chosen for text files. Windows lets
/// no program make itself the default: the user chooses there. False if the page could not be opened
/// (and in a rehearsal, which opens nothing).
fn default_apps(p: &Plan) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    if p.rehearsal {
        return false;
    }
    if compat::build() < compat::WIN10 {
        let mut dir = [0u16; 512];
        let len =
            unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
        if len == 0 || len >= dir.len() {
            return false;
        }
        let control = w(&format!(r"{}\control.exe", String::from_utf16_lossy(&dir[..len])));
        return unsafe {
            ShellExecuteW(
                null_mut(),
                w("open").as_ptr(),
                control.as_ptr(),
                w("/name Microsoft.DefaultPrograms").as_ptr(),
                null(),
                SW_SHOWNORMAL,
            ) as usize
                > 32
        };
    }
    let link = w(&format!("ms-settings:defaultapps?registeredApp{}={}", if p.all { "Machine" } else { "User" }, p.name));
    unsafe { ShellExecuteW(null_mut(), w("open").as_ptr(), link.as_ptr(), null(), null(), SW_SHOWNORMAL) as usize > 32 }
}

/// Optional actions from the standalone installer's completion screen.
/// Neither action should re-enter installation or open the maintenance window.
fn integration(types: bool) -> i32 {
    let Ok(p) = plan(false, false, false) else { return FAILED };
    if installed(&p).is_none() {
        return FAILED;
    }
    if types {
        if !default_apps(&p) {
            msgbox(
                null_mut(),
                "Right-click a text file, then Open with > Choose another app > Notepad (Rust) > Always.",
                MB_ICONINFORMATION,
            );
        }
        return DONE;
    }
    let restore = replaced(&p);
    let question = if restore {
        "Restore Windows Notepad for Win+R and programs that start notepad.exe?"
    } else {
        "Use notepad-rs instead of Windows Notepad for Win+R and programs that start notepad.exe? This affects all users."
    };
    if msgbox(null_mut(), question, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) != IDYES {
        return DONE;
    }
    let mut log = String::new();
    let result = if restore { give_back(&p, &mut log) } else { replace_notepad(&p, &mut log) };
    match result {
        Ok(()) => DONE,
        Err(Fail::Declined) => DONE,
        Err(_) => {
            msgbox(null_mut(), "Could not change the Windows Notepad setting. Check administrator access.", MB_ICONWARNING);
            FAILED
        }
    }
}

// ---- the setup window ------------------------------------------------------------------------------------

const S_INSTALL: i32 = 101;
const S_REPLACE: i32 = 102;
const S_REMOVE: i32 = 103;
const S_OPEN: i32 = 104;
const S_STATE: i32 = 105;
const S_ICON: i32 = 106;
const S_TITLE: i32 = 107;
const S_TYPES: i32 = 108;
const BS_COMMANDLINK: u32 = 0xE;
const BS_DEFCOMMANDLINK: u32 = 0xF;
const BCM_SETNOTE: u32 = 0x1609;
const BCM_SETSHIELD: u32 = 0x160C;
const STM_SETICON: u32 = 0x170;
const SS_ICON: u32 = 3;

static mut TITLE_FONT: HFONT = null_mut();
static mut BUSY: bool = false;

/// What the three buttons say, for what is on the computer now.
fn refresh(h: HWND) {
    let Ok(p) = plan(false, false, false) else { return };
    let (have, swapped) = (installed(&p), replaced(&p));
    let label = |id: i32, text: &str, note: &str| unsafe {
        SetDlgItemTextW(h, id, w(text).as_ptr());
        SendDlgItemMessageW(h, id, BCM_SETNOTE, 0, w(note).as_ptr() as isize);
    };
    match &have {
        Some(v) if v == update::VERSION => {
            label(S_INSTALL, "Install again", &format!("Version {v} is installed. This puts a fresh copy in its place."))
        }
        Some(v) => label(S_INSTALL, "Update", &format!("Version {v} is installed. This replaces it with version {}.", update::VERSION)),
        None => label(S_INSTALL, "Install", "Puts notepad-rs in your Start menu. No administrator is needed."),
    }
    if swapped {
        label(S_REPLACE, "Put Windows Notepad back", "Programs that start \"notepad\" get Windows Notepad again.");
    } else {
        label(
            S_REPLACE,
            "Replace Windows Notepad",
            "Win+R and programs that start \"notepad\" then get notepad-rs. Windows asks for an administrator. Uninstalling puts Windows Notepad back.",
        );
    }
    label(S_REMOVE, "Uninstall", "Removes notepad-rs and puts Windows Notepad back. Notes are kept.");
    unsafe {
        SendDlgItemMessageW(h, S_REPLACE, BCM_SETSHIELD, 0, 1);
        EnableWindow(GetDlgItem(h, S_REMOVE), have.is_some() as i32);
        EnableWindow(GetDlgItem(h, S_OPEN), have.is_some() as i32);
        EnableWindow(GetDlgItem(h, S_TYPES), have.is_some() as i32);
    }
}

/// One of the three buttons.
fn act(h: HWND, what: i32) {
    unsafe {
        if BUSY {
            return;
        }
        BUSY = true;
        let old = SetCursor(LoadCursorW(null_mut(), IDC_WAIT));
        SetDlgItemTextW(h, S_STATE, w("Working...").as_ptr());
        UpdateWindow(h);
        let mut said = String::new();
        let result = plan(false, false, false).and_then(|mut p| match what {
            S_INSTALL => install(&p, &mut said).map(|()| "notepad-rs is installed. It is in the Start menu."),
            S_REPLACE if replaced(&p) => give_back(&p, &mut said).map(|()| "Windows Notepad is back."),
            S_REPLACE => {
                p.system = true;
                install(&p, &mut said)
                    .map(|()| "notepad-rs is now the Notepad that Windows starts. For a double click on a text file too, press Text files.")
            }
            _ => uninstall(&p, &mut said).map(|()| "notepad-rs is removed. Your notes and settings are still where they were."),
        });
        let text = match result {
            Ok(done) => done.to_string(),
            Err(Fail::Other(why)) => why,
            Err(Fail::Admin | Fail::Declined) => "Not done: an administrator has to say yes to that.".to_string(),
        };
        SetCursor(old);
        SetDlgItemTextW(h, S_STATE, w(&text).as_ptr());
        refresh(h);
        BUSY = false;
    }
}

unsafe extern "system" fn setup_proc(h: HWND, m: u32, wp: WPARAM, _: LPARAM) -> isize {
    unsafe {
        match m {
            WM_INITDIALOG => {
                let inst = GetModuleHandleW(null());
                let icon = |cx: i32, cy: i32| LoadImageW(inst, 1 as PCWSTR, IMAGE_ICON, GetSystemMetrics(cx), GetSystemMetrics(cy), 0);
                let big = icon(SM_CXICON, SM_CYICON);
                SendMessageW(h, WM_SETICON, 1, big as isize);
                SendMessageW(h, WM_SETICON, 0, icon(SM_CXSMICON, SM_CYSMICON) as isize);
                SendDlgItemMessageW(h, S_ICON, STM_SETICON, big as usize, 0);
                // the name, larger than the rest
                let base = SendMessageW(h, WM_GETFONT, 0, 0) as HFONT;
                let mut lf: LOGFONTW = zeroed();
                if GetObjectW(base as HGDIOBJ, size_of::<LOGFONTW>() as i32, &mut lf as *mut _ as *mut c_void) != 0 {
                    lf.lfHeight = lf.lfHeight * 3 / 2;
                    lf.lfWeight = 600;
                    TITLE_FONT = CreateFontIndirectW(&lf);
                    SendDlgItemMessageW(h, S_TITLE, WM_SETFONT, TITLE_FONT as usize, 1);
                }
                refresh(h);
                1
            }
            WM_COMMAND => {
                match (wp & 0xFFFF) as i32 {
                    id @ (S_INSTALL | S_REPLACE | S_REMOVE) => act(h, id),
                    S_TYPES => {
                        let said = match plan(false, false, false) {
                            Ok(p) if default_apps(&p) => "Windows' settings are open: choose notepad-rs for .txt there.",
                            _ => "Right-click a text file, then Open with > Choose another app > Notepad (Rust) > Always.",
                        };
                        SetDlgItemTextW(h, S_STATE, w(said).as_ptr());
                    }
                    S_OPEN => {
                        if let Ok(p) = plan(false, false, false) {
                            let _ = std::process::Command::new(p.exe()).spawn();
                        }
                        EndDialog(h, 0);
                    }
                    IDCANCEL if !BUSY => {
                        EndDialog(h, 0);
                    }
                    _ => {}
                }
                1
            }
            WM_DESTROY => {
                if !TITLE_FONT.is_null() {
                    DeleteObject(TITLE_FONT as HGDIOBJ);
                    TITLE_FONT = null_mut();
                }
                0
            }
            _ => 0,
        }
    }
}

/// The setup window, until it is closed.
fn setup() -> i32 {
    use dlg::{C_BUTTON, C_STATIC};
    let about = format!("Version {}. A fast Notepad that never asks you to save.", update::VERSION);
    dlg::Tmpl::new("notepad-rs Setup", 262, 206)
        .item(C_STATIC, S_ICON as u16, "", [10, 9, 21, 20], SS_ICON, 0)
        .item(C_STATIC, S_TITLE as u16, "notepad-rs", [40, 7, 210, 14], 0, 0)
        .item(C_STATIC, 0xFFFF, &about, [40, 22, 214, 9], 0, 0)
        .item(C_BUTTON, S_INSTALL as u16, "Install", [7, 40, 248, 32], WS_TABSTOP | BS_DEFCOMMANDLINK, 0)
        .item(C_BUTTON, S_REPLACE as u16, "Replace Windows Notepad", [7, 74, 248, 42], WS_TABSTOP | BS_COMMANDLINK, 0)
        .item(C_BUTTON, S_REMOVE as u16, "Uninstall", [7, 118, 248, 32], WS_TABSTOP | BS_COMMANDLINK, 0)
        .item(C_STATIC, S_STATE as u16, "", [12, 156, 240, 18], 0, 0)
        .item(C_BUTTON, S_TYPES as u16, "&Text files...", [7, 184, 62, 15], WS_TABSTOP, 0)
        .item(C_BUTTON, S_OPEN as u16, "&Open notepad-rs", [124, 184, 72, 15], WS_TABSTOP, 0)
        .item(C_BUTTON, IDCANCEL as u16, "Close", [200, 184, 55, 15], WS_TABSTOP, 0)
        .run(null_mut(), Some(setup_proc), 0);
    DONE
}

/// If this process was started to install or uninstall: do it, and give the exit code.
pub fn run() -> Option<i32> {
    use std::io::Write;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let removing = match args.first().map(String::as_str) {
        Some("--install") => false,
        Some("--uninstall") => true,
        Some("--setup") => return Some(setup()),
        Some("--default-apps") => return Some(integration(true)),
        Some("--windows-notepad") => return Some(integration(false)),
        Some("--redirect") => {
            return Some(match (args.get(1).map(String::as_str), args.get(2)) {
                (Some(way @ ("on" | "off")), Some(exe)) => redirect_only(way == "on", exe),
                _ => BAD_ARGS,
            });
        }
        // a copy called "...setup...", started by itself, is the setup window
        None => {
            let named =
                std::env::current_exe().ok().and_then(|me| me.file_stem().map(|s| s.to_string_lossy().to_lowercase().contains("setup")));
            return (named == Some(true)).then(setup);
        }
        _ => return None,
    };
    let (mut all, mut system, mut quiet, mut second) = (false, false, false, false);
    let mut wrong = None;
    for a in &args[1..] {
        match a.as_str() {
            "--all-users" => all = true,
            "--system-notepad" if !removing => system = true,
            "--quiet" => quiet = true,
            "--elevated" => second = true,
            other => wrong = Some(other.to_string()),
        }
    }
    let mut said = String::new();
    let admin = || (NEEDS_ADMIN, "This needs an administrator.".to_string());
    let (code, why) = match wrong {
        Some(what) => (BAD_ARGS, format!("{what} is not something this understands.\n\n{USAGE}")),
        None => match plan(all, system, quiet).and_then(|p| if removing { uninstall(&p, &mut said) } else { install(&p, &mut said) }) {
            Ok(()) => (DONE, String::new()),
            Err(Fail::Other(why)) => (FAILED, why),
            // Windows asks for an administrator, unless nobody is there to answer
            Err(Fail::Admin) if !quiet && !second => match elevated(&args.join(" ")) {
                Some(code) => return Some(code), // (that one has said how it went)
                None => admin(),
            },
            Err(Fail::Admin | Fail::Declined) => admin(),
        },
    };
    let what = if removing { "uninstall" } else { "install" };
    said.push_str(&match code {
        DONE => format!("{what}: done\n"),
        _ => format!("{what}: failed ({code})\n{why}\n"),
    });
    let _ = std::io::stdout().write_all(said.as_bytes());
    let _ = std::fs::write(std::env::temp_dir().join("notepad-rs-install.log"), &said);
    if !quiet {
        let text = match (code, removing) {
            (DONE, false) => "notepad-rs is installed. It is in the Start menu.".to_string(),
            (DONE, true) => "notepad-rs is removed. Your notes and settings are still where they were.".to_string(),
            _ => why,
        };
        msgbox(null_mut(), &text, if code == DONE { MB_ICONINFORMATION } else { MB_ICONWARNING });
    }
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_path_it_is() {
        let exe = Path::new(r"C:\Program Files\notepad-rs\notepad-rs.exe");
        assert!(points_at(r#""C:\Program Files\notepad-rs\notepad-rs.exe""#, exe));
        assert!(points_at(r"c:\program files\NOTEPAD-RS\notepad-rs.exe", exe));
        assert!(!points_at(r"C:\Program Files\WindowsApps\Notepad\Notepad.exe", exe));
        assert!(!points_at("", exe));
        assert_eq!(aside(exe, 3), Path::new(r"C:\Program Files\notepad-rs\notepad-rs.old3.exe"));
    }

    #[test]
    fn a_plan_is_for_one_or_for_all() {
        // (the folders come from the environment, as they are for whoever runs it)
        let user = plan(false, false, true).ok().unwrap();
        assert!(user.dir.ends_with(format!("Programs\\{}", user.name)) && user.menu.extension().is_some_and(|e| e == "lnk"));
        let all = plan(true, true, true).ok().unwrap();
        assert!(all.all && all.system && all.dir != user.dir && all.menu != user.menu);
        assert_eq!(all.exe().file_name().unwrap(), "notepad-rs.exe", "never notepad.exe: the redirect would be to itself");
    }

    #[test]
    fn the_redirect_is_never_to_notepad_itself_or_to_nothing() {
        // (each of these is refused before the registry is touched)
        assert_eq!(redirect_only(true, r"C:\Windows\System32\notepad.exe"), FAILED);
        assert_eq!(redirect_only(true, r"C:\Windows\System32\NOTEPAD.EXE"), FAILED);
        assert_eq!(redirect_only(true, "notepad-rs.exe"), FAILED, "not a whole path");
        assert_eq!(redirect_only(true, r"C:\nowhere at all\notepad-rs.exe"), FAILED, "not there");
        assert_eq!(redirect_only(false, r"relative\notepad-rs.exe"), FAILED);
    }
}
