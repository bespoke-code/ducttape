//! The MCP settings of Claude Code and OpenCode. Their files are only read
//! here; the tools write them with their own commands.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use stitch_application::{AgentRegistry, ServerCommand};

/// The name of the entry in the settings of an agent.
const ENTRY: &str = "ducttape";

/// Claude Code, with the entry for all projects of the user.
#[derive(Clone, Debug)]
pub struct ClaudeCode {
    program: Option<PathBuf>,
    settings: PathBuf,
}

/// OpenCode, with the entry in its global settings.
#[derive(Clone, Debug)]
pub struct OpenCode {
    program: Option<PathBuf>,
    folder: PathBuf,
}

/// The path of this program, without links. An agent starts it from there.
pub fn this_program() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| format!("ducttape does not know its own path: {error}"))
}

impl ClaudeCode {
    pub fn locate() -> Self {
        let folder = variable("CLAUDE_CONFIG_DIR").or_else(|| variable("HOME"));
        Self {
            program: program("claude"),
            settings: folder.unwrap_or_default().join(".claude.json"),
        }
    }
}

impl OpenCode {
    pub fn locate() -> Self {
        let folder = variable("XDG_CONFIG_HOME")
            .unwrap_or_else(|| variable("HOME").unwrap_or_default().join(".config"));
        Self {
            program: program("opencode"),
            folder: folder.join("opencode"),
        }
    }
}

impl AgentRegistry for ClaudeCode {
    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn is_installed(&self) -> bool {
        self.program.is_some()
    }

    fn registered(&self) -> Result<Option<ServerCommand>, String> {
        let settings = read(&self.settings)?;
        Ok(claude_command(&settings["mcpServers"][ENTRY]))
    }

    fn register(&self, command: &ServerCommand, old: Option<&ServerCommand>) -> Result<(), String> {
        let add = |command: &ServerCommand| {
            let mut arguments = vec!["mcp", "add", "--scope", "user", ENTRY, "--"];
            arguments.extend(command.iter().map(String::as_str));
            run(self.program.as_deref(), &arguments)
        };
        // Claude Code does not replace an entry.
        if let Some(old) = old {
            let remove = ["mcp", "remove", "--scope", "user", ENTRY];
            run(self.program.as_deref(), &remove)?;
            return add(command).inspect_err(|_| {
                let _ = add(old);
            });
        }
        add(command)
    }

    fn project_entries(&self) -> Result<Vec<(String, ServerCommand)>, String> {
        let settings = read(&self.settings)?;
        let projects = settings["projects"].as_object();
        Ok(projects
            .into_iter()
            .flatten()
            .filter_map(|(folder, project)| {
                let command = claude_command(&project["mcpServers"][ENTRY])?;
                Some((folder.clone(), command))
            })
            .collect())
    }
}

impl AgentRegistry for OpenCode {
    fn name(&self) -> &'static str {
        "OpenCode"
    }

    fn is_installed(&self) -> bool {
        self.program.is_some()
    }

    fn registered(&self) -> Result<Option<ServerCommand>, String> {
        for file in ["opencode.jsonc", "opencode.json"] {
            let settings = read(&self.folder.join(file))?;
            let entry = &settings["mcp"]["servers"][ENTRY];
            if !entry.is_null() {
                return Ok(Some(texts(&entry["command"])));
            }
        }
        Ok(None)
    }

    fn register(&self, command: &ServerCommand, _: Option<&ServerCommand>) -> Result<(), String> {
        let mut arguments = vec!["mcp", "add", ENTRY, "--global", "--"];
        arguments.extend(command.iter().map(String::as_str));
        run(self.program.as_deref(), &arguments)
    }
}

/// An entry that is there but starts no program gives an empty command.
fn claude_command(entry: &Value) -> Option<ServerCommand> {
    if entry.is_null() {
        return None;
    }
    let program = entry["command"].as_str().map(str::to_owned);
    Some(program.into_iter().chain(texts(&entry["args"])).collect())
}

fn texts(list: &Value) -> Vec<String> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).map(str::to_owned).collect()
}

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn program(name: &str) -> Option<PathBuf> {
    find_program(&search_path(), name).filter(|program| answers(program))
}

/// False for a program that is there but does not start.
fn answers(program: &Path) -> bool {
    run(Some(program), &["--version"])
        .inspect_err(|error| log::warn!("{}: {error}", program.display()))
        .is_ok()
}

/// PATH, then the folders where the agents install themselves. An app that
/// starts from the Finder or a dock does not get the PATH of the shell.
fn search_path() -> OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    with_install_folders(&path, variable("HOME").as_deref())
}

fn with_install_folders(path: &OsStr, home: Option<&Path>) -> OsString {
    let in_home = [".local/bin", ".opencode/bin", ".bun/bin", ".npm-global/bin"];
    let folders = std::env::split_paths(path)
        .chain(
            home.into_iter()
                .flat_map(|home| in_home.map(|bin| home.join(bin))),
        )
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    std::env::join_paths(folders).unwrap_or_else(|_| path.to_owned())
}

fn find_program(path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
}

/// The settings in `path`, or null without the file.
fn read(path: &Path) -> Result<Value, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&plain_json(&text)).map_err(|error| format!("{}: {error}", path.display()))
}

/// JSON without the comments and trailing commas that OpenCode allows.
fn plain_json(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let length = if next == '"' {
            let mut escaped = false;
            let end = rest[1..].find(|letter| {
                let ends = letter == '"' && !escaped;
                escaped = letter == '\\' && !escaped;
                ends
            });
            end.map_or(rest.len(), |end| end + 2)
        } else if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        } else if rest.starts_with("/*") {
            rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
            continue;
        } else {
            if matches!(next, '}' | ']') {
                let end = plain.trim_end().len();
                if plain[..end].ends_with(',') {
                    plain.truncate(end - 1);
                }
            }
            next.len_utf8()
        };
        plain.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    plain
}

fn run(program: Option<&Path>, arguments: &[&str]) -> Result<(), String> {
    let program = program.ok_or("the program is not installed")?;
    let output = Command::new(program)
        .args(arguments.iter().map(OsString::from))
        // An agent from npm is a script that needs `node`.
        .env("PATH", search_path())
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let said = [output.stderr, output.stdout].concat();
    Err(String::from_utf8_lossy(&said).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use stitch_application::{ensure_registered, Registration};

    use super::*;

    fn command(program: &str) -> ServerCommand {
        vec![program.to_owned(), "mcp".to_owned()]
    }

    /// A program that writes down its arguments, one call per line.
    fn recorder(folder: &Path) -> (PathBuf, impl Fn() -> Vec<String>) {
        let program = folder.join("tool");
        let calls = folder.join("calls");
        let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display());
        // A shell writes the file: a child process that another test starts at
        // the same time would hold a copy of a file open for writing here,
        // and Linux does not run a program that is open for writing.
        let written = Command::new("/bin/sh")
            .args(["-c", r#"printf %s "$1" > "$2" && chmod 755 "$2""#, "sh"])
            .arg(&script)
            .arg(&program)
            .status()
            .unwrap();
        assert!(written.success());
        let read = move || {
            let calls = fs::read_to_string(&calls).unwrap_or_default();
            calls.lines().map(str::to_owned).collect()
        };
        (program, read)
    }

    #[test]
    fn claude_code_replaces_only_the_entry_of_the_user() {
        let folder = tempfile::tempdir().unwrap();
        let (program, calls) = recorder(folder.path());
        let claude = ClaudeCode {
            program: Some(program),
            settings: folder.path().join(".claude.json"),
        };
        assert_eq!(claude.registered(), Ok(None));
        let settings = r#"{
            "mcpServers": {"ducttape": {"command": "/old", "args": ["mcp"]}},
            "projects": {"/work": {"mcpServers": {"ducttape": {"command": "/a", "args": ["mcp"]}}},
                         "/home": {}}
        }"#;
        fs::write(&claude.settings, settings).unwrap();
        assert_eq!(claude.registered(), Ok(Some(command("/old"))));
        assert_eq!(
            claude.project_entries(),
            Ok(vec![("/work".to_owned(), command("/a"))])
        );
        claude
            .register(&command("/new"), Some(&command("/old")))
            .unwrap();
        assert_eq!(
            calls(),
            [
                "mcp remove --scope user ducttape",
                "mcp add --scope user ducttape -- /new mcp"
            ]
        );
    }

    #[test]
    fn opencode_settings_can_have_comments() {
        let folder = tempfile::tempdir().unwrap();
        let (program, calls) = recorder(folder.path());
        let opencode = OpenCode {
            program: Some(program),
            folder: folder.path().to_owned(),
        };
        assert_eq!(opencode.registered(), Ok(None));
        let settings = r#"{
            // The server, "quoted"
            "note": "http://a/*b*/ \"c\" ,}",
            "mcp": {"servers": {"ducttape": { /* old */
                "command": ["/new", "mcp",], },
            }},
        }"#;
        fs::write(folder.path().join("opencode.jsonc"), settings).unwrap();
        assert_eq!(
            ensure_registered(&opencode, &command("/new")),
            Ok(Registration::UpToDate)
        );
        assert!(calls().is_empty());
        let plain: Value = serde_json::from_str(&plain_json(settings)).unwrap();
        assert_eq!(plain["note"], "http://a/*b*/ \"c\" ,}");

        // The program ran but saved nothing.
        assert!(ensure_registered(&opencode, &command("/newer")).is_err());
        assert_eq!(calls(), ["mcp add ducttape --global -- /newer mcp"]);
    }

    #[test]
    fn broken_settings_are_an_error_and_stay_untouched() {
        let folder = tempfile::tempdir().unwrap();
        let (program, calls) = recorder(folder.path());
        let claude = ClaudeCode {
            program: Some(program),
            settings: folder.path().join(".claude.json"),
        };
        fs::write(&claude.settings, "{\"mcpServers\": ").unwrap();
        assert!(ensure_registered(&claude, &command("/new")).is_err());
        assert!(calls().is_empty());
    }

    #[test]
    fn a_program_is_found_in_the_folders_of_the_path() {
        let folder = tempfile::tempdir().unwrap();
        let (program, _) = recorder(folder.path());
        let path = std::env::join_paths([Path::new("/nowhere"), folder.path()]).unwrap();
        assert_eq!(find_program(&path, "tool"), Some(program));
        assert_eq!(find_program(&path, "other"), None);
    }

    #[test]
    fn a_program_outside_the_path_is_found_after_those_in_it() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        let (installed, _) = recorder(&bin);
        let path = with_install_folders(OsStr::new("/nowhere"), Some(home.path()));
        assert_eq!(find_program(&path, "tool"), Some(installed.clone()));

        assert!(answers(&installed));
        fs::write(&installed, "#!/bin/sh\nexit 1\n").unwrap();
        assert!(!answers(&installed));

        let first = tempfile::tempdir().unwrap();
        let (preferred, _) = recorder(first.path());
        let path = with_install_folders(first.path().as_os_str(), Some(home.path()));
        assert_eq!(find_program(&path, "tool"), Some(preferred));
    }
}
