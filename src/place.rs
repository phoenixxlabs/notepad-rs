//! Where Notepad keeps what it keeps, and what an administrator has switched off.
//!
//! **Portable.** With a file called `notepad-rs.portable` beside the program, everything stays in a
//! `data` folder beside it too: the session and the version history, and the settings as a file
//! (`data\settings.dat`: a registry hive that only this program loads, so the code that reads and
//! writes settings is the same). Nothing goes into the registry or the user's profile, and the taskbar's
//! list is left alone. A portable Notepad is no part of an installed one: its windows are its own.
//!
//! **Policies.** Values under `Software\Policies\PhoenixxLabs\notepad-rs`, in HKEY_LOCAL_MACHINE or
//! HKEY_CURRENT_USER (the machine's word wins), switch parts of Notepad off for everybody they apply
//! to. They are read once, when Notepad starts. docs/policy has the templates for Group Policy.

use super::*;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The file beside the program that makes it portable.
pub const MARKER: &str = "notepad-rs.portable";

/// File > Check for updates: the one thing that goes on the network.
pub const NO_UPDATES: u32 = 1;
/// The version history: nothing is written, and the window does not open.
pub const NO_HISTORY: u32 = 2;
/// The recent files in the taskbar's list.
pub const NO_JUMP_LIST: u32 = 4;
/// File > Print and Page setup.
pub const NO_PRINT: u32 = 8;

pub const POLICIES: [(&str, u32); 4] = [
    ("DisableUpdateCheck", NO_UPDATES),
    ("DisableVersionHistory", NO_HISTORY),
    ("DisableJumpList", NO_JUMP_LIST),
    ("DisablePrinting", NO_PRINT),
];

pub struct Place {
    pub portable: bool,
    /// The folder the session and the history are in.
    pub data: PathBuf,
    /// Portable: the settings file, loaded as a registry key (0 if it could not be).
    hive: usize,
    /// Portable: a number of the program's folder, which its windows carry. 0 for an installed Notepad.
    pub tag: usize,
    pub policy: u32,
}

static PLACE: OnceLock<Place> = OnceLock::new();

pub fn get() -> &'static Place {
    PLACE.get_or_init(find)
}

/// A number for a folder that is the same however its name is written in capitals.
pub fn tag_of(dir: &[u16]) -> usize {
    let mut h = 0x811C9DC5u32;
    for &c in dir {
        h = (h ^ findbar::fold(c) as u32).wrapping_mul(0x01000193);
    }
    (h | 1) as usize
}

fn find() -> Place {
    use std::os::windows::ffi::OsStrExt;
    let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
    if let Some(dir) = dir.filter(|d| d.join(MARKER).is_file()) {
        let data = dir.join("data");
        let _ = std::fs::create_dir_all(&data);
        let file: Vec<u16> = data.join("settings.dat").as_os_str().encode_wide().chain(Some(0)).collect();
        let mut hive: HKEY = null_mut();
        // (on a stick that can't be written to this fails: then the settings are the usual ones, and
        // none is kept. Never the registry: a portable Notepad leaves the computer as it found it.)
        if unsafe { RegLoadAppKeyW(file.as_ptr(), &mut hive, KEY_ALL_ACCESS, 0, 0) } != 0 {
            hive = null_mut();
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        return Place { portable: true, data, hive: hive as usize, tag: tag_of(&wide), policy: policies() };
    }
    Place { portable: false, data: session::local_appdata().join("notepad-rs"), hive: 0, tag: 0, policy: policies() }
}

/// The key the settings are values of: the root and the path under it. None when there is nowhere to
/// keep them.
pub fn settings() -> Option<(HKEY, Vec<u16>)> {
    let p = get();
    match (p.portable, p.hive) {
        (true, 0) => None,
        (true, hive) => Some((hive as HKEY, vec![0])),
        _ => Some((HKEY_CURRENT_USER, w(&reg_key()))),
    }
}

fn read(root: HKEY, key: &[u16], value: &str) -> Option<u32> {
    let (mut v, mut cb) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(root, key.as_ptr(), w(value).as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as *mut c_void, &mut cb)
    };
    (r == 0).then_some(v)
}

/// What the machine says, and where it says nothing, what is said for the user.
fn decide(machine: Option<u32>, user: Option<u32>) -> bool {
    machine.or(user).is_some_and(|v| v != 0)
}

fn policies() -> u32 {
    // (The same key whatever NOTEPAD_RS_PROFILE says: a profile is no way round an administrator.)
    let key = w("Software\\Policies\\PhoenixxLabs\\notepad-rs");
    // A profile can switch more off for itself, never less: `Policies` under its own settings key.
    // That is where the tests write, as only an administrator can write the real ones.
    let own = std::env::var("NOTEPAD_RS_PROFILE").ok().filter(|p| !p.is_empty()).map(|_| w(&format!("{}\\Policies", reg_key())));
    let mut bits = 0;
    for (value, bit) in POLICIES {
        let more = own.as_ref().is_some_and(|k| read(HKEY_CURRENT_USER, k, value).is_some_and(|v| v != 0));
        if more || decide(read(HKEY_LOCAL_MACHINE, &key, value), read(HKEY_CURRENT_USER, &key, value)) {
            bits |= bit;
        }
    }
    bits
}

/// Has an administrator switched this off?
pub fn forbids(what: u32) -> bool {
    get().policy & what != 0
}

/// What to say when somebody asks for it all the same.
pub const SWITCHED_OFF: &str = "Switched off by your administrator";

/// `--helper where`: says on stdout where this Notepad keeps things, a line each.
pub fn helper() {
    use std::io::Write;
    let p = get();
    let settings = match settings() {
        None => "nowhere (the folder can't be written to)".to_string(),
        Some(_) if p.portable => p.data.join("settings.dat").display().to_string(),
        Some((_, key)) => format!("HKEY_CURRENT_USER\\{}", String::from_utf16_lossy(&key[..key.len() - 1])),
    };
    let off: Vec<&str> = POLICIES.iter().filter(|(_, bit)| p.policy & bit != 0).map(|(name, _)| *name).collect();
    let said = format!(
        "mode: {}\ndata: {}\nsettings: {}\npolicies: {}\n",
        if p.portable { "portable" } else { "installed" },
        p.data.display(),
        settings,
        if off.is_empty() { "none".to_string() } else { off.join(", ") }
    );
    let _ = std::io::stdout().write_all(said.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_has_the_last_word() {
        assert!(!decide(None, None));
        assert!(decide(None, Some(1)));
        assert!(decide(Some(1), None));
        assert!(decide(Some(1), Some(0)));
        assert!(!decide(Some(0), Some(1)), "the machine says no: the user's yes does not count");
        assert!(!decide(None, Some(0)));
    }

    #[test]
    fn a_folder_has_one_number() {
        let u = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(tag_of(&u(r"E:\Tools\Notepad")), tag_of(&u(r"e:\tools\NOTEPAD")));
        assert_ne!(tag_of(&u(r"E:\Tools\Notepad")), tag_of(&u(r"E:\Tools\Notepad2")));
        assert_ne!(tag_of(&u("")), 0, "and it is never the 0 of an installed Notepad");
    }

    #[test]
    fn the_templates_for_group_policy_name_them_all() {
        let admx = include_str!("../docs/policy/notepad-rs.admx");
        let adml = include_str!("../docs/policy/en-US/notepad-rs.adml");
        for (name, _) in POLICIES {
            assert!(admx.contains(&format!("valueName=\"{name}\"")), "{name} is not in the .admx");
            assert!(
                adml.contains(&format!("<string id=\"{name}\">")) && adml.contains(&format!("<string id=\"{name}_Help\">")),
                "{name} has no text"
            );
        }
        assert_eq!(admx.matches("<policy name=").count(), POLICIES.len(), "and no policy is there that Notepad does not read");
        assert_eq!(admx.matches(r#"key="Software\Policies\PhoenixxLabs\notepad-rs""#).count(), POLICIES.len());
        // every text the .admx asks for is in the .adml
        for part in admx.split("$(string.").skip(1) {
            let id = &part[..part.find(')').unwrap()];
            assert!(adml.contains(&format!("<string id=\"{id}\">")), "{id} has no text");
        }
    }

    #[test]
    fn each_policy_is_its_own() {
        let mut all = 0;
        for (name, bit) in POLICIES {
            assert!(name.starts_with("Disable"));
            assert_eq!(bit.count_ones(), 1);
            assert_eq!(all & bit, 0);
            all |= bit;
        }
    }
}
