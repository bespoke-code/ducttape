//! The `ducttape` command: a link to the program in a folder of the PATH.

use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use stitch_application::CommandInstaller;

const NAME: &str = "ducttape";
const PROGRAM_IN_BUNDLE: &str = "ducttape.app/Contents/MacOS/ducttape";

type Link = fn(program: &Path, link: &Path) -> Result<(), String>;

#[derive(Clone, Debug)]
pub struct CommandLink {
    program: Result<PathBuf, String>,
    /// Where terminals look for commands.
    folders: Vec<PathBuf>,
    link: PathBuf,
    /// Makes the link in a folder that this user cannot write.
    as_administrator: Option<Link>,
}

impl CommandLink {
    /// `program` is this program, without links in its path.
    pub fn new(program: Result<PathBuf, String>) -> Self {
        let macos = cfg!(target_os = "macos");
        // Terminals on macOS do not look in a folder of the user.
        let folder = if macos {
            PathBuf::from("/usr/local/bin")
        } else {
            let home = std::env::var_os("HOME").unwrap_or_default();
            Path::new(&home).join(".local/bin")
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self {
            program,
            link: folder.join(NAME),
            folders: std::env::split_paths(&path).chain([folder]).collect(),
            as_administrator: macos.then_some(link_as_administrator as Link),
        }
    }
}

impl CommandInstaller for CommandLink {
    fn is_installed(&self) -> bool {
        let Ok(program) = &self.program else {
            return false;
        };
        let mut commands = self.folders.iter().map(|folder| folder.join(NAME));
        commands.any(|command| command.canonicalize().is_ok_and(|found| found == *program))
    }

    fn install(&self) -> Result<(), String> {
        let program = self.program.as_ref().map_err(Clone::clone)?;
        if self.is_installed() {
            return Ok(());
        }
        if is_temporary(program) {
            return Err("Move ducttape to Applications and open it there first".to_owned());
        }
        if self.link.symlink_metadata().is_ok() && !is_ours(&self.link) {
            return Err(format!("{} already exists", self.link.display()));
        }
        match (link_as_user(program, &self.link), self.as_administrator) {
            (Err(error), Some(link)) if error.kind() == io::ErrorKind::PermissionDenied => {
                link(program, &self.link)
            }
            (result, _) => result.map_err(|error| format!("{}: {error}", self.link.display())),
        }
    }
}

/// macOS runs a downloaded app from a random folder until the user moves it.
/// That folder and the disk image go away, and a link to them would break.
fn is_temporary(program: &Path) -> bool {
    let path = program.to_string_lossy();
    path.contains("/AppTranslocation/") || path.starts_with("/Volumes/ducttape")
}

/// True for a link to a copy of the app. Nothing else is ever replaced.
fn is_ours(link: &Path) -> bool {
    link.read_link()
        .is_ok_and(|to| to.ends_with(PROGRAM_IN_BUNDLE))
}

fn link_as_user(program: &Path, link: &Path) -> io::Result<()> {
    if let Some(folder) = link.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if is_ours(link) {
        std::fs::remove_file(link)?;
    }
    symlink(program, link)
}

/// The same as [`link_as_user`]. It looks again at what is there, because the
/// user can take long to type the password, and `ln` replaces nothing.
const LINK_SCRIPT: &str = r#"umask 022
mkdir -p "${2%/*}" || exit
case "$(readlink "$2")" in */ducttape.app/Contents/MacOS/ducttape) rm "$2" || exit ;; esac
if [ -e "$2" ] || [ -L "$2" ]; then echo "$2 already exists" >&2; exit 1; fi
ln -s "$1" "$2""#;

/// macOS asks for the password of an administrator.
fn link_as_administrator(program: &Path, link: &Path) -> Result<(), String> {
    const ASK: &str = r#"on run {code, program, link}
    do shell script "/bin/sh -c " & quoted form of code & " sh " & quoted form of program & " " & quoted form of link with prompt "ducttape wants to install its command." with administrator privileges
end run"#;
    /// AppleScript ends with this error number when the user cancels.
    const CANCELED: &str = "(-128)";
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", ASK, LINK_SCRIPT])
        .args([program, link])
        .output()
        .map_err(|error| format!("cannot ask for the password: {error}"))?;
    let said = String::from_utf8_lossy(&output.stderr);
    if output.status.success() || said.contains(CANCELED) {
        return Ok(());
    }
    Err(said.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A program in `folder`, and its command that is not installed yet.
    fn command(folder: &Path) -> CommandLink {
        let folder = folder.canonicalize().unwrap();
        let program = folder.join("program");
        fs::write(&program, "").unwrap();
        let bin = folder.join("new/bin");
        CommandLink {
            program: Ok(program),
            link: bin.join(NAME),
            folders: vec![folder.join("nowhere"), bin],
            as_administrator: None,
        }
    }

    #[test]
    fn an_installed_command_starts_this_program() {
        let folder = tempfile::tempdir().unwrap();
        let command = command(folder.path());
        assert!(!command.is_installed());
        command.install().unwrap();
        assert!(command.is_installed());
        assert_eq!(command.link.read_link().ok(), command.program.clone().ok());
        assert_eq!(command.install(), Ok(()));
    }

    #[test]
    fn a_package_that_has_the_program_in_the_path_needs_no_link() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = command(folder.path());
        let program = folder.path().canonicalize().unwrap().join(NAME);
        fs::write(&program, "").unwrap();
        command.folders.push(program.parent().unwrap().to_owned());
        command.program = Ok(program);
        assert!(command.is_installed());
        command.install().unwrap();
        assert!(!command.link.exists());
    }

    type Way<'a> = dyn Fn(&Path, &Path) -> bool + 'a;

    /// The script of the administrator, run by this user.
    fn link_with_script(program: &Path, link: &Path) -> bool {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", LINK_SCRIPT, "sh"]).args([program, link]);
        shell.output().unwrap().status.success()
    }

    #[test]
    fn only_a_link_to_a_copy_of_the_app_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let command = command(folder.path());
        let program = command.program.clone().unwrap();
        let link = &command.link;
        let by_user = |_: &Path, _: &Path| command.install().is_ok();
        let link_as_user = |program: &Path, link: &Path| link_as_user(program, link).is_ok();
        let ways: [&Way; 3] = [&by_user, &link_as_user, &link_with_script];
        for install in ways {
            assert!(install(&program, link), "nothing is there");
            assert_eq!(link.read_link().unwrap(), program);

            fs::remove_file(link).unwrap();
            fs::write(link, "other").unwrap();
            assert!(!install(&program, link));
            assert_eq!(fs::read_to_string(link).unwrap(), "other");
            fs::remove_file(link).unwrap();

            fs::create_dir(link).unwrap();
            assert!(!install(&program, link));
            fs::remove_dir(link).expect("the folder is still empty");

            let other = folder.path().join("other");
            fs::write(&other, "other").unwrap();
            for (target, replaced) in [
                (other.clone(), false),
                (folder.path().join("gone"), false),
                (folder.path().to_owned(), false),
                (folder.path().join(PROGRAM_IN_BUNDLE), true),
            ] {
                symlink(&target, link).unwrap();
                assert_eq!(install(&program, link), replaced, "{target:?}");
                let now = if replaced { &program } else { &target };
                assert_eq!(link.read_link().unwrap(), *now);
                fs::remove_file(link).unwrap();
            }
            assert_eq!(fs::read_to_string(&other).unwrap(), "other");
        }
    }

    #[test]
    fn a_program_that_macos_will_move_gets_no_link() {
        let folder = tempfile::tempdir().unwrap();
        for program in [
            "/Volumes/ducttape/ducttape.app/Contents/MacOS/ducttape",
            "/private/var/folders/x/AppTranslocation/y/d/ducttape.app/Contents/MacOS/ducttape",
        ] {
            let mut command = command(folder.path());
            command.program = Ok(PathBuf::from(program));
            assert!(command.install().is_err());
            assert!(command.link.symlink_metadata().is_err());
        }
    }

    #[test]
    fn a_folder_of_the_system_needs_an_administrator() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = command(folder.path());
        let bin = command.link.parent().unwrap().to_owned();
        fs::create_dir_all(&bin).unwrap();
        let allow = |mode| fs::set_permissions(&bin, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o555);
        if fs::write(bin.join("probe"), "").is_ok() {
            return; // The system administrator can write everywhere.
        }
        assert!(command.install().is_err());
        command.as_administrator = Some(|_, _| Ok(()));
        assert_eq!(command.install(), Ok(()), "the user canceled");
        assert!(!command.is_installed());
        command.as_administrator = Some(|program, link| {
            fs::set_permissions(link.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
            link_as_user(program, link).map_err(|error| error.to_string())
        });
        command.install().unwrap();
        assert!(command.is_installed());
    }
}
