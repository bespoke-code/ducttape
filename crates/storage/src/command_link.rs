//! The `ducttape` command: a link to the program in a folder of the PATH.

use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use stitch_domain::{CommandStatus, CoreError, CoreResult, TerminalCommand};

const NAME: &str = "ducttape";
const PROGRAM_IN_BUNDLE: &str = "ducttape.app/Contents/MacOS/ducttape";

type AsAdministrator = fn(change: &Change, target: &Path, link: &Path) -> Result<(), String>;

/// What the shell of an administrator does with a link, `$2`, to `$1`. It
/// looks again at what is there, because the user can take long to type the
/// password.
struct Change {
    script: &'static str,
    prompt: &'static str,
}

/// The same as [`link_as_user`]. `ln` replaces nothing.
const INSTALL: Change = Change {
    script: r#"umask 022
mkdir -p "${2%/*}" || exit
case "$(readlink "$2")" in */ducttape.app/Contents/MacOS/ducttape) rm "$2" || exit ;; esac
if [ -e "$2" ] || [ -L "$2" ]; then echo "$2 already exists" >&2; exit 1; fi
ln -s "$1" "$2""#,
    prompt: "ducttape wants to install its command.",
};

/// Only a link has a target, so this never removes a file or a folder.
const UNINSTALL: Change = Change {
    script: r#"if [ "$(readlink "$2")" != "$1" ]; then echo "$2 changed" >&2; exit 1; fi
rm "$2""#,
    prompt: "ducttape wants to uninstall its command.",
};

/// The path of this program. The installers link to it, so the window and the
/// link must give the same path.
pub fn this_program() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| format!("ducttape does not know its own path: {error}"))
}

#[derive(Clone, Debug)]
pub struct CommandLink {
    program: Result<PathBuf, String>,
    /// Where terminals look for commands.
    folders: Vec<PathBuf>,
    link: PathBuf,
    /// Changes the link in a folder that this user cannot write.
    as_administrator: Option<AsAdministrator>,
}

impl CommandLink {
    /// `program` comes from [`this_program`].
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
            as_administrator: macos.then_some(change_as_administrator as AsAdministrator),
        }
    }

    /// Where the link goes, if it is a link to this program.
    fn target(&self) -> Option<PathBuf> {
        let program = self.program.as_ref().ok()?;
        let target = self.link.read_link().ok()?;
        (self.link.canonicalize().ok()? == *program).then_some(target)
    }

    fn program(&self) -> CoreResult<&PathBuf> {
        let program = self.program.as_ref();
        program.map_err(|error| CoreError::InvalidValue(error.clone()))
    }

    /// Asks for an administrator if this user was not allowed to make the change.
    fn finish(&self, tried: io::Result<()>, change: &Change, target: &Path) -> CoreResult<()> {
        let result = match (tried, self.as_administrator) {
            (Err(error), Some(make)) if error.kind() == io::ErrorKind::PermissionDenied => {
                make(change, target, &self.link)
            }
            (result, _) => result.map_err(|error| error.to_string()),
        };
        result.map_err(|message| self.error(message))
    }

    fn error(&self, message: String) -> CoreError {
        CoreError::Io {
            path: self.link.display().to_string(),
            message,
        }
    }
}

impl TerminalCommand for CommandLink {
    fn status(&self) -> CoreResult<CommandStatus> {
        let program = self.program()?;
        let mut commands = self.folders.iter().map(|folder| folder.join(NAME));
        Ok(if self.target().is_some() {
            CommandStatus::Linked
        } else if commands.any(|file| file.canonicalize().is_ok_and(|found| found == *program)) {
            CommandStatus::Packaged
        } else if self.link.symlink_metadata().is_ok() && !is_ours(&self.link) {
            CommandStatus::Occupied(self.link.clone())
        } else {
            CommandStatus::Missing
        })
    }

    fn program_stays(&self) -> bool {
        !self.program.as_deref().is_ok_and(is_temporary)
    }

    fn link(&self) -> CoreResult<()> {
        let program = self.program()?;
        self.finish(link_as_user(program, &self.link), &INSTALL, program)
    }

    fn unlink(&self) -> CoreResult<()> {
        let target = self
            .target()
            .ok_or_else(|| self.error("not a link to this program".to_owned()))?;
        self.finish(std::fs::remove_file(&self.link), &UNINSTALL, &target)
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

/// macOS asks for the password of an administrator.
fn change_as_administrator(change: &Change, target: &Path, link: &Path) -> Result<(), String> {
    const ASK: &str = r#"on run {code, message, target, link}
    do shell script "/bin/sh -c " & quoted form of code & " sh " & quoted form of target & " " & quoted form of link with prompt message with administrator privileges
end run"#;
    /// AppleScript ends with this error number when the user cancels.
    const CANCELED: &str = "(-128)";
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", ASK, change.script, change.prompt])
        .args([target, link])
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

    use stitch_testkit::contracts::terminal_command_contract;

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
    fn a_link_keeps_the_contract() {
        let folder = tempfile::tempdir().unwrap();
        terminal_command_contract(&command(folder.path()));
    }

    #[test]
    fn the_program_of_a_package_is_the_command_and_stays() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = command(folder.path());
        let program = folder.path().canonicalize().unwrap().join(NAME);
        fs::write(&program, "").unwrap();
        command.folders.push(program.parent().unwrap().to_owned());
        command.program = Ok(program.clone());
        assert_eq!(command.status(), Ok(CommandStatus::Packaged));
        // Even if the program is where the link would be.
        command.link = program.clone();
        assert_eq!(command.status(), Ok(CommandStatus::Packaged));
        assert!(command.unlink().is_err());
        assert!(program.exists());
    }

    type Way<'a> = dyn Fn(&Path, &Path) -> bool + 'a;

    /// The script of the administrator, run by this user.
    fn run_script(change: &Change, target: &Path, link: &Path) -> bool {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", change.script, "sh"]).args([target, link]);
        shell.output().unwrap().status.success()
    }

    #[test]
    fn uninstalling_removes_only_a_link_to_this_program() {
        let folder = tempfile::tempdir().unwrap();
        let command = command(folder.path());
        let program = command.program.clone().unwrap();
        let link = &command.link;
        let by_user = |_: &Path, _: &Path| command.unlink().is_ok();
        let script = |target: &Path, link: &Path| run_script(&UNINSTALL, target, link);
        let ways: [&Way; 2] = [&by_user, &script];
        for uninstall in ways {
            assert!(!uninstall(&program, link), "nothing is there");
            command.link().unwrap();
            let neighbor = link.with_file_name("neighbor");
            fs::write(&neighbor, "").unwrap();
            assert_eq!(command.status(), Ok(CommandStatus::Linked));
            assert!(uninstall(&program, link));
            assert!(link.symlink_metadata().is_err());
            assert!(program.exists() && neighbor.exists());

            fs::write(link, "other").unwrap();
            assert!(!uninstall(&program, link));
            assert_eq!(fs::read_to_string(link).unwrap(), "other");
            fs::remove_file(link).unwrap();

            fs::create_dir(link).unwrap();
            assert!(!uninstall(&program, link));
            fs::remove_dir(link).unwrap();

            for target in [
                neighbor,
                folder.path().join("gone"),
                folder.path().to_owned(),
            ] {
                symlink(&target, link).unwrap();
                assert!(!uninstall(&program, link));
                assert_eq!(link.read_link().unwrap(), target);
                fs::remove_file(link).unwrap();
            }
        }
    }

    #[test]
    fn only_a_link_to_a_copy_of_the_app_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let command = command(folder.path());
        let program = command.program.clone().unwrap();
        let link = &command.link;
        let by_user = |_: &Path, _: &Path| command.link().is_ok();
        let link_as_user = |program: &Path, link: &Path| link_as_user(program, link).is_ok();
        let script = |program: &Path, link: &Path| run_script(&INSTALL, program, link);
        let ways: [&Way; 3] = [&by_user, &link_as_user, &script];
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
    fn a_program_that_macos_will_move_does_not_stay() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = command(folder.path());
        assert!(command.program_stays());
        for program in [
            "/Volumes/ducttape/ducttape.app/Contents/MacOS/ducttape",
            "/private/var/folders/x/AppTranslocation/y/d/ducttape.app/Contents/MacOS/ducttape",
        ] {
            command.program = Ok(PathBuf::from(program));
            assert!(!command.program_stays());
        }
    }

    #[test]
    fn another_file_occupies_the_place_of_the_link() {
        let folder = tempfile::tempdir().unwrap();
        let command = command(folder.path());
        fs::create_dir_all(command.link.parent().unwrap()).unwrap();
        symlink(folder.path().join(PROGRAM_IN_BUNDLE), &command.link).unwrap();
        assert_eq!(command.status(), Ok(CommandStatus::Missing));
        fs::remove_file(&command.link).unwrap();
        symlink("/gone", &command.link).unwrap();
        let occupied = CommandStatus::Occupied(command.link.clone());
        assert_eq!(command.status(), Ok(occupied));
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
        assert!(command.link().is_err());
        command.as_administrator = Some(|_, _, _| Ok(()));
        assert_eq!(command.link(), Ok(()), "the user canceled");
        assert_eq!(command.status(), Ok(CommandStatus::Missing));
        command.as_administrator = Some(|change, target, link| {
            let bin = link.parent().unwrap();
            fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
            let done = run_script(change, target, link);
            fs::set_permissions(bin, fs::Permissions::from_mode(0o555)).unwrap();
            done.then_some(()).ok_or_else(|| "failed".to_owned())
        });
        command.link().unwrap();
        assert_eq!(command.status(), Ok(CommandStatus::Linked));
        command.unlink().unwrap();
        assert_eq!(command.status(), Ok(CommandStatus::Missing));
        allow(0o755);
    }
}
