//! What a client gives no builder, whoever has its code: where Windows keeps passwords and keys, and
//! files that are named as a store of either.
//!
//! The builder never packs any of it, so refusing it costs a build nothing. It is refused on the PC
//! being read as well because the source is public: anyone can change a builder to ask for more, and
//! a person can be talked into reading a code out to them. The builder goes by the same names for
//! what it leaves out of an installer, so the two cannot come to differ.
//!
//! This goes by names. It keeps a store of passwords where it is, and does not make a PC safe to pair
//! with someone who is not trusted, since an app's own files can hold anything.

/// Files that are named for what they hold.
const CREDENTIAL_FILE_NAMES: &[&str] = &[
    ".dockercfg",
    ".env",
    ".git-credentials",
    ".htpasswd",
    ".netrc",
    ".npmrc",
    ".pgpass",
    ".pypirc",
    "_netrc",
    "cookies",
    "credentials",
    "credentials.json",
    "credentials.xml",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    "key3.db",
    "key4.db",
    "local state",
    "login data",
    "logins.csv",
    "logins.json",
    "passwd.txt",
    "password.txt",
    "passwords.csv",
    "passwords.txt",
    "secret.json",
    "secrets.json",
    "secrets.yaml",
    "secrets.yml",
    "token.json",
    "tokens.json",
    "wallet.dat",
    "web data",
    "login data for account",
];
/// What SQLite keeps beside a database as it writes, which holds what the database does. So
/// `Login Data-journal` is as much a store of passwords as `Login Data` is.
const DATABASE_SIDE_FILES: &[&str] = &["-journal", "-shm", "-wal"];
/// Extensions of what holds a private key or a store of passwords, whatever it is called. A VPN's
/// profile usually has its keys in it, and one that does not is nothing an app needs to start.
const CREDENTIAL_FILE_EXTENSIONS: &[&str] = &[
    "jks", "kdb", "kdbx", "keystore", "ovpn", "p12", "pfx", "ppk",
];
const ENV_FILE_PREFIX: &str = ".env.";
/// `.env.example` and the like are what a project shows others, not what it uses.
const ENV_FILE_EXAMPLES: &[&str] = &["defaults", "dist", "example", "sample", "template"];
/// `.env.production` and the rest of its kind, as a short name has it: `ENV~1.PRO`.
const ENV_FILE_STEM: &str = "env";

/// The hives of `System32\config` that hold a PC's passwords and secrets. Each file Windows keeps
/// beside one, for its log or a backup, counts as it does.
const SECRET_HIVES: &[&str] = &["sam", "security"];
/// A domain controller's passwords, wherever a copy of them is.
const DIRECTORY_DATABASES: &[&str] = &["ntds.dit", "adamntds.dit"];
/// What Windows locks secrets with, and what it keeps locked: an account's master keys, its saved
/// passwords and private keys, a PIN's keys, Wi-Fi keys, and passwords a domain's policy left behind.
const MICROSOFT_STORES: &[&str] = &[
    "Protect",
    "Credentials",
    "Vault",
    "Crypto",
    "Ngc",
    "Wlansvc",
    "Group Policy",
];
const MICROSOFT: &str = "Microsoft";
/// The folders that Windows' own `Microsoft` folder is in. Anywhere else, the name is an app's.
const DATA_FOLDERS: &[&str] = &["Roaming", "Local", "LocalLow", "ProgramData", "System32"];
/// At the root of a drive, what Windows keeps of its memory and of older copies of the drive.
const ROOT_STORES: &[&str] = &[
    "System Volume Information",
    "hiberfil.sys",
    "pagefile.sys",
    "swapfile.sys",
];
/// In Windows' own folder: its memory as it was when it crashed, and a domain's passwords.
const WINDOWS_STORES: &[&str] = &["MEMORY.DMP", "Minidump", "LiveKernelReports", "NTDS"];
/// What a setup nobody sat at was told, which can have an administrator's password in it.
const SETUP_ANSWERS: &[&str] = &[
    "autounattend.xml",
    "sysprep.inf",
    "sysprep.xml",
    "unattend.xml",
    "unattended.xml",
];
const WINDOWS_FOLDERS: &[&str] = &["Windows", "WINNT"];
/// Where an upgrade leaves the Windows before it: `Windows.old`, or `Windows.old.000`.
const OLD_WINDOWS: &str = "windows.old";

/// The most of a long name that a short one starts with, before its `~`.
const SHORT_PREFIX: usize = 6;
/// How much of the long name is left when Windows makes the rest of that from a checksum.
const HASHED_PREFIX: usize = 2;
const CHECKSUM_DIGITS: usize = 4;
const SHORT_EXTENSION: usize = 3;

/// Whether a file's name alone says it holds credentials.
pub fn is_credential_file_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let database = DATABASE_SIDE_FILES
        .iter()
        .find_map(|side| name.strip_suffix(side))
        .unwrap_or(&name);
    if CREDENTIAL_FILE_NAMES.contains(&database) {
        return true;
    }
    if let Some(kind) = name.strip_prefix(ENV_FILE_PREFIX) {
        return !ENV_FILE_EXAMPLES.contains(&kind);
    }
    has_credential_extension(&name)
}

/// Whether `name` is that of a credential file, or a short name that could be one's. Windows opens
/// `Login Data` as `LOGIND~1` too, and a short name does not say which long one it is for, so what
/// could be one is taken for one.
pub fn may_be_credential_file(name: &str) -> bool {
    if is_credential_file_name(name) {
        return true;
    }
    let Some(short) = ShortName::of(name) else {
        return false;
    };
    short.is_for_stem(ENV_FILE_STEM)
        || CREDENTIAL_FILE_EXTENSIONS
            .iter()
            .any(|extension| short.extension == first(extension, SHORT_EXTENSION))
        || CREDENTIAL_FILE_NAMES.iter().any(|long| {
            short.is_for(long)
                || DATABASE_SIDE_FILES
                    .iter()
                    .any(|side| short.is_for(&format!("{long}{side}")))
        })
}

/// Whether a path, as its names below a drive's root, is where Windows keeps passwords, keys, or
/// what was in memory. That is a folder or a file, and everything below it.
pub fn holds_windows_secrets(names: &[&str]) -> bool {
    is_secret_hive(names)
        || names.iter().any(|name| is_any(name, DIRECTORY_DATABASES))
        || names.windows(3).any(|three| {
            is_any(three[0], DATA_FOLDERS)
                && may_be(three[1], MICROSOFT)
                && is_any(three[2], MICROSOFT_STORES)
        })
        || names.first().is_some_and(|name| {
            is_any(name, ROOT_STORES) || (names.len() == 1 && is_any(name, SETUP_ANSWERS))
        })
        || below_windows(names).is_some_and(|below| {
            below
                .first()
                .is_some_and(|name| is_any(name, WINDOWS_STORES))
                || below.iter().any(|name| is_any(name, SETUP_ANSWERS))
        })
}

/// Whether a path is one of [`SECRET_HIVES`] in Windows' `System32\config` (including under
/// `Windows.old\Windows\...`) or legacy `Windows\repair`, as its log, TxR/CLFS file, 8.3 short
/// name, or backup in `RegBack`.
fn is_secret_hive(names: &[&str]) -> bool {
    let tail_has_secret = |tail: &[&str]| {
        tail.iter().any(|name| {
            // Refuse 8.3 short names (e.g. `SAM~1.LOG`, `SECURI~1.LOG`) inside hive folders.
            if name.contains('~') {
                return true;
            }
            // Split on `.` and `{` so TxR logs like `SAM{<guid>}.TM.blf` are caught too.
            let stem = name
                .split(['.', '{'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            SECRET_HIVES.contains(&stem.as_str())
        })
    };
    names.windows(2).enumerate().any(|(index, pair)| {
        let in_config = index >= 1
            && pair[0].eq_ignore_ascii_case("System32")
            && pair[1].eq_ignore_ascii_case("config");
        let in_repair = WINDOWS_FOLDERS
            .iter()
            .any(|windows| pair[0].eq_ignore_ascii_case(windows))
            && pair[1].eq_ignore_ascii_case("repair");
        (in_config || in_repair) && tail_has_secret(&names[index + 2..])
    })
}

/// The names below Windows' own folder, or below that of the Windows before an upgrade.
fn below_windows<'a>(names: &'a [&'a str]) -> Option<&'a [&'a str]> {
    let (first, rest) = names.split_first()?;
    if is_any(first, WINDOWS_FOLDERS) {
        return Some(rest);
    }
    let is_old = first
        .get(..OLD_WINDOWS.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(OLD_WINDOWS))
        || may_be(first, OLD_WINDOWS);
    let (windows, below) = rest.split_first()?;
    (is_old && is_any(windows, WINDOWS_FOLDERS)).then_some(below)
}

fn is_any(name: &str, longs: &[&str]) -> bool {
    longs.iter().any(|long| may_be(name, long))
}

/// Whether `name` is `long`, or a short name that could be for it.
fn may_be(name: &str, long: &str) -> bool {
    name.eq_ignore_ascii_case(long) || ShortName::of(name).is_some_and(|short| short.is_for(long))
}

fn has_credential_extension(lowercase_name: &str) -> bool {
    lowercase_name
        .rsplit_once('.')
        .is_some_and(|(stem, extension)| {
            !stem.is_empty() && CREDENTIAL_FILE_EXTENSIONS.contains(&extension)
        })
}

/// A name in the form Windows gives a file beside its own, for programs that take eight letters and
/// three: the start of the long name, `~` and a number, and the start of its extension. When four
/// files have come to the same one, it is two letters and a checksum instead.
struct ShortName {
    before_tilde: String,
    extension: String,
}

impl ShortName {
    fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
        let (before_tilde, number) = stem.rsplit_once('~')?;
        let is_one = !before_tilde.is_empty()
            && !number.is_empty()
            && number.chars().all(|digit| digit.is_ascii_digit());
        is_one.then(|| Self {
            before_tilde: before_tilde.to_owned(),
            extension: extension.to_owned(),
        })
    }

    fn is_for(&self, long: &str) -> bool {
        // Windows drops the dots a name starts with, and every space, before it shortens it.
        let long = long
            .trim_start_matches('.')
            .replace(' ', "")
            .to_ascii_lowercase();
        let (stem, extension) = long.rsplit_once('.').unwrap_or((&long, ""));
        self.extension == first(extension, SHORT_EXTENSION) && self.is_for_stem(stem)
    }

    fn is_for_stem(&self, long_stem: &str) -> bool {
        let long_stem = long_stem.replace('.', "");
        if first(&long_stem, SHORT_PREFIX).starts_with(&self.before_tilde) {
            return true;
        }
        self.before_tilde
            .strip_prefix(first(&long_stem, HASHED_PREFIX))
            .is_some_and(|checksum| {
                checksum.len() == CHECKSUM_DIGITS
                    && checksum.chars().all(|digit| digit.is_ascii_hexdigit())
            })
    }
}

/// The first `count` letters of a name, or all of a shorter one.
fn first(name: &str, count: usize) -> &str {
    name.char_indices()
        .nth(count)
        .map_or(name, |(at, _)| &name[..at])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::names_of;

    fn is_kept_back(path: &str) -> bool {
        names_of(path).is_some_and(|names| holds_windows_secrets(&names))
    }

    #[test]
    fn a_store_of_passwords_is_known_by_its_long_name_and_by_its_short_one() {
        // The short names here are what NTFS gave files of the long ones.
        for name in [
            "Login Data",
            "LOGIN DATA-journal",
            "Cookies-wal",
            ".env",
            ".env.production",
            "logins.json",
            "key4.db",
            "vault.KDBX",
            "work.ovpn",
            "LOGIND~1",
            "logind~12",
            "ENV~1",
            "ENV~1.PRO",
            "CREDEN~1.JSO",
            "LOGINS~1.JSO",
            "KEY4~1.DB-",
            "A5D1B~1.KEY",
            "LO12AF~5",
        ] {
            assert!(may_be_credential_file(name), "{name}");
        }
        for name in [
            "app.exe",
            "settings.json",
            ".env.example",
            "id_rsa.pub",
            "cacert.pem",
            "server.key",
            "Login Data.txt",
            "PROGRA~1",
            "SETTIN~1.JSO",
            "LOGINS~1.EXE",
            "backup~",
            "~1",
            "notes~old.txt",
            "",
        ] {
            assert!(!may_be_credential_file(name), "{name}");
        }
        assert!(
            !is_credential_file_name("LOGIND~1"),
            "what is packed goes by long names, which a listing gives"
        );
    }

    #[test]
    fn where_windows_keeps_secrets_is_kept_back_with_everything_below_it() {
        for path in [
            r"Windows\System32\config\SAM",
            r"Windows.old\Windows\System32\config\RegBack\SECURITY",
            r"Windows\repair\sam",
            r"Windows\NTDS",
            r"Windows\NTDS\ntds.dit",
            r"Backup\ntds.dit",
            r"Users\me\AppData\Roaming\Microsoft\Protect",
            r"Users\me\AppData\Roaming\Microsoft\Protect\S-1-5-21-1\0a1b",
            r"users\ME\appdata\roaming\MICROSOFT\protect\CREDHIST",
            r"Users\me\AppData\Local\Microsoft\Credentials\DFBE70A7",
            r"Users\me\AppData\Local\Microsoft\Vault",
            r"Users\me\AppData\Roaming\Microsoft\Crypto\RSA",
            r"ProgramData\Microsoft\Crypto\RSA\MachineKeys\x",
            r"ProgramData\Microsoft\Wlansvc\Profiles\Interfaces",
            r"ProgramData\Microsoft\Group Policy\History",
            r"Windows\System32\Microsoft\Protect\S-1-5-18\User",
            r"Windows\System32\config\systemprofile\AppData\Local\Microsoft\Vault",
            r"Windows\ServiceProfiles\LocalService\AppData\Local\Microsoft\Ngc",
            r"Windows.old\Users\me\AppData\Roaming\Microsoft\Protect",
            r"Users\me\AppData\Roaming\MICROS~1\CREDEN~1\x",
            r"PROGRA~3\MICROS~1\GROUPP~1",
            r"System Volume Information\{x}",
            r"SYSTEM~1",
            r"hiberfil.sys",
            r"pagefile.sys",
            r"Windows\MEMORY.DMP",
            r"Windows\Minidump\1.dmp",
            r"Windows\LIVEKE~1\x.dmp",
            r"unattend.xml",
            r"Windows\Panther\unattend.xml",
            r"Windows\Panther\Unattend\UNATTE~1.XML",
            r"Windows\System32\sysprep\sysprep.xml",
            r"Windows.old\Windows\Panther\unattend.xml",
            r"Windows.old.000\Windows\Panther\unattend.xml",
        ] {
            assert!(is_kept_back(path), "{path}");
        }
    }

    #[test]
    fn what_a_build_reads_is_not_kept_back() {
        for path in [
            "",
            "Windows",
            r"Windows\System32",
            r"Windows\System32\config",
            r"Windows\System32\config\SOFTWARE",
            r"Windows\System32\config\SYSTEM",
            r"Windows\System32\Tasks\Acme",
            r"Windows.old",
            r"Windows.old\Windows\System32\config\SOFTWARE",
            r"Users\me\NTUSER.DAT",
            r"Users\me\AppData\Local\Microsoft",
            r"Users\me\AppData\Local\Microsoft\Windows\UsrClass.dat",
            r"Users\me\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Acme.lnk",
            r"Users\me\AppData\Roaming\Microsoft\Word",
            r"Users\me\AppData\Roaming\Acme\Crypto\settings.ini",
            r"ProgramData\Acme\Vault\data.bin",
            r"Program Files\Acme\Protect\app.exe",
            r"Program Files\Microsoft\Crypto\app.exe",
            r"Program Files\Acme\config\SAM.dat",
            r"Program Files\Acme\unattend.xml",
            r"Program Files\Acme\Minidump\x.dmp",
            r"PROGRA~1\Acme\app.exe",
            r"PROGRA~2\COMMON~1\Acme\lib.dll",
        ] {
            assert!(!is_kept_back(path), "{path}");
        }
    }
}
